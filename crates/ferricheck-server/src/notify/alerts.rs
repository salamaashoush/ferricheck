//! Who hears about an incident, and when. An incident's routes are its
//! project's and the organization's, each covering every check in its
//! reach, those with its tags, or (a project's) one check; a route sends to
//! a channel or starts an escalation policy.
//!
//! Each matching route becomes an escalation run on the incident, holding a
//! copy of what the route sent to then, so editing or deleting the route or
//! its policy never changes an open incident's paging. Runs page their
//! steps as they come due (`run_escalations`), wait while a mute or
//! maintenance window covers the check, and remember everyone they paged:
//! acknowledgement and resolution go to exactly those.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::api::escalation::{self, Target};
use crate::events::EventKind;

/// Whom a step of a run pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanTarget {
  Channel(Uuid),
  /// Whoever is on call in the schedule when the step pages.
  Schedule(Uuid),
  Member(Uuid),
  /// The organization's owners and admins, by email: where a fallback route
  /// with no channel sends.
  Admins,
}

impl From<Target> for PlanTarget {
  fn from(target: Target) -> Self {
    match target {
      Target::Channel(id) => Self::Channel(id),
      Target::Schedule(id) => Self::Schedule(id),
      Target::Member(id) => Self::Member(id),
    }
  }
}
use crate::events::publish;
use crate::state::AppState;

const BATCH: i64 = 100;

/// What a run pages: one step to a channel for a route that sends to a
/// channel, or a policy's steps as they were when the incident opened.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
  /// Which incident events the route announces.
  pub events: Vec<String>,
  pub steps: Vec<PlanStep>,
  #[serde(default)]
  pub repeat: i16,
  #[serde(default = "thirty")]
  pub repeat_after_minutes: i32,
  #[serde(default)]
  pub ack_timeout_minutes: Option<i32>,
  #[serde(default)]
  pub policy_id: Option<Uuid>,
  #[serde(default)]
  pub policy_name: Option<String>,
}

const fn thirty() -> i32 {
  30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
  pub delay_minutes: i32,
  pub targets: Vec<PlanTarget>,
}

impl Plan {
  fn announces(&self, event: &str) -> bool {
    self.events.iter().any(|e| e == event)
  }

  /// Minutes until the step after `step` of `round`, and where that is; none
  /// once the last step of the last round has paged.
  fn after(&self, round: i16, step: usize) -> Option<(i16, usize, i32)> {
    let first = self.steps.first()?;
    match self.steps.get(step + 1) {
      Some(next) => Some((round, step + 1, next.delay_minutes)),
      None if round < self.repeat => Some((round + 1, 0, self.repeat_after_minutes + first.delay_minutes)),
      None => None,
    }
  }
}

fn decode(error: serde_json::Error) -> sqlx::Error {
  sqlx::Error::Decode(Box::new(error))
}

struct Matched {
  id: Uuid,
  org_id: Uuid,
  channel_id: Option<Uuid>,
  policy_id: Option<Uuid>,
  events: Vec<String>,
}

/// Starts a run for every route covering the incident, or for the
/// organization's fallback route when none does, and pages what is due at
/// once; webhooks subscribed to `incident.opened` hear of it too.
pub async fn incident_opened(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  let mut routes = sqlx::query_as!(
    Matched,
    r#"SELECT r.id AS "id!", r.org_id AS "org_id!", r.channel_id, r.policy_id, r.events AS "events!"
       FROM incidents i
       JOIN alert_routes r ON r.org_id = i.org_id AND r.subject = 'incidents' AND NOT r.fallback
       LEFT JOIN checks c ON c.id = i.check_id
       WHERE i.id = $1
         AND (r.project_id IS NULL OR r.project_id = i.project_id)
         AND (r.check_id IS NULL OR r.check_id = c.id)
         AND (cardinality(r.tags) = 0 OR r.tags && c.tags)
         AND i.severity = ANY(r.severities)
       ORDER BY r.created_at, r.id"#,
    incident,
  )
  .fetch_all(&mut **tx)
  .await?;
  if routes.is_empty() {
    routes = sqlx::query_as!(
      Matched,
      r#"SELECT r.id AS "id!", r.org_id AS "org_id!", r.channel_id, r.policy_id, r.events AS "events!"
         FROM incidents i JOIN alert_routes r ON r.org_id = i.org_id AND r.fallback
         WHERE i.id = $1"#,
      incident,
    )
    .fetch_all(&mut **tx)
    .await?;
  }
  for route in routes {
    let plan = plan_of(tx, &route).await?;
    let first = plan.steps.first().map(|step| step.delay_minutes);
    sqlx::query!(
      "INSERT INTO escalation_runs (incident_id, route_id, plan, due_at)
       VALUES ($1, $2, $3, now() + make_interval(mins => $4))",
      incident,
      route.id,
      serde_json::to_value(&plan).map_err(decode)?,
      first,
    )
    .execute(&mut **tx)
    .await?;
  }
  let subscribed = subscribed(tx, incident, "opened").await?;
  notify(tx, incident, &subscribed, "opened").await?;
  let silenced = silenced(tx, incident).await?;
  let due = sqlx::query_scalar!(
    "SELECT id FROM escalation_runs WHERE incident_id = $1 AND due_at <= now() ORDER BY created_at, id FOR UPDATE",
    incident
  )
  .fetch_all(&mut **tx)
  .await?;
  for run in due {
    advance(tx, run, silenced).await?;
  }
  Ok(())
}

async fn plan_of(tx: &mut Transaction<'_, Postgres>, route: &Matched) -> sqlx::Result<Plan> {
  if let Some(policy) = route.policy_id {
    let found = escalation::fetch(&mut **tx, route.org_id, Some(policy))
      .await
      .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    if let Some(policy) = found.into_iter().next() {
      return Ok(Plan {
        events: route.events.clone(),
        steps: policy
          .steps
          .into_iter()
          .map(|step| PlanStep {
            delay_minutes: i32::try_from(step.delay_minutes).unwrap_or(0),
            targets: step.targets.into_iter().map(PlanTarget::from).collect(),
          })
          .collect(),
        repeat: i16::from(policy.repeat),
        repeat_after_minutes: i32::try_from(policy.repeat_after_minutes).unwrap_or(30),
        ack_timeout_minutes: policy.ack_timeout_minutes.and_then(|m| i32::try_from(m).ok()),
        policy_id: Some(policy.id),
        policy_name: Some(policy.name),
      });
    }
  }
  Ok(Plan {
    events: route.events.clone(),
    steps: vec![PlanStep {
      delay_minutes: 0,
      targets: vec![route.channel_id.map_or(PlanTarget::Admins, PlanTarget::Channel)],
    }],
    repeat: 0,
    repeat_after_minutes: 30,
    ack_timeout_minutes: None,
    policy_id: None,
    policy_name: None,
  })
}

/// Tells everyone the incident's runs paged that it was acknowledged, when
/// their route announces that, and stops the runs until their policy's
/// acknowledgement timeout.
pub async fn incident_acknowledged(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  let mut channels = told(tx, incident, "acknowledged").await?;
  if admins_told(tx, incident, "acknowledged").await? {
    notify_admins(tx, incident, "acknowledged").await?;
  }
  withdraw(tx, incident, "acknowledged before it went out").await?;
  let people = people_told(tx, incident, "acknowledged").await?;
  email_people(tx, incident, &people, "acknowledged").await?;
  channels.extend(subscribed(tx, incident, "acknowledged").await?);
  // A run stopped because the incident is attached to another stays
  // stopped rather than coming back after the timeout: the parent pages.
  sqlx::query!(
    r#"UPDATE escalation_runs SET acknowledged_at = now(), held = false,
         due_at = CASE WHEN stopped_for IS NULL
                       THEN now() + make_interval(mins => (plan->>'ackTimeoutMinutes')::int) END
       WHERE incident_id = $1"#,
    incident
  )
  .execute(&mut **tx)
  .await?;
  notify(tx, incident, &channels, "acknowledged").await
}

/// Stops the incident's escalation without telling anyone, because
/// `parent`, which it was attached to, pages for the outage now: its runs
/// record why and page nobody further, and its delayed pages to people are
/// withdrawn. Whoever was paged already still hears when it resolves.
pub async fn incident_attached(tx: &mut Transaction<'_, Postgres>, incident: Uuid, parent: Uuid) -> sqlx::Result<()> {
  withdraw(tx, incident, "attached to another incident before it went out").await?;
  sqlx::query!(
    "UPDATE escalation_runs SET due_at = NULL, held = false, stopped_for = $2 WHERE incident_id = $1",
    incident,
    parent,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Whether detaching an incident must start fresh escalation runs because no
/// prior paused runs were resumed (e.g. the incident was auto-grouped on
/// creation and never started paging) and the incident is still open.
#[must_use]
fn should_start_escalation_on_detach(resumed_rows: u64, status: Option<&str>, existing_runs: i64) -> bool {
  resumed_rows == 0 && status == Some("open") && existing_runs == 0
}

/// Resumes the escalation attaching stopped, now the incident is its own
/// again: a run of an incident still open pages the step it had reached,
/// and goes on by its plan. If the incident was auto-grouped on creation and
/// therefore never started escalation runs, starts them now if it is still
/// open. One acknowledged or resolved in the meantime stays stopped.
pub async fn incident_detached(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  let resumed = sqlx::query!(
    r#"UPDATE escalation_runs e SET stopped_for = NULL,
         due_at = CASE WHEN i.status = 'open' THEN now() END
       FROM incidents i
       WHERE i.id = e.incident_id AND e.incident_id = $1 AND e.stopped_for IS NOT NULL"#,
    incident,
  )
  .execute(&mut **tx)
  .await?;
  if resumed.rows_affected() == 0 {
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    let row = sqlx::query_as::<_, (String, i64)>(
      "SELECT i.status, (SELECT count(*) FROM escalation_runs e WHERE e.incident_id = i.id)
       FROM incidents i
       WHERE i.id = $1",
    )
    .bind(incident)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((status, existing_runs)) = row
      && should_start_escalation_on_detach(resumed.rows_affected(), Some(status.as_str()), existing_runs)
    {
      incident_opened(tx, incident).await?;
    }
  }
  Ok(())
}

/// Tells everyone the incident's runs paged that it is over, when their
/// route announces that, and ends the runs.
pub async fn incident_resolved(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  let mut channels = told(tx, incident, "resolved").await?;
  if admins_told(tx, incident, "resolved").await? {
    notify_admins(tx, incident, "resolved").await?;
  }
  withdraw(tx, incident, "resolved before it went out").await?;
  let people = people_told(tx, incident, "resolved").await?;
  email_people(tx, incident, &people, "resolved").await?;
  channels.extend(subscribed(tx, incident, "resolved").await?);
  sqlx::query!("DELETE FROM escalation_runs WHERE incident_id = $1", incident)
    .execute(&mut **tx)
    .await?;
  notify(tx, incident, &channels, "resolved").await
}

/// The channels the incident's runs paged whose route announces `event`,
/// and that still take messages.
async fn told(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"SELECT DISTINCT ch.id FROM escalation_runs e
       JOIN escalation_recipients t ON t.run_id = e.id
       JOIN alert_channels ch ON ch.id = t.channel_id AND ch.enabled AND ch.deleted_at IS NULL
       WHERE e.incident_id = $1 AND e.plan->'events' ? $2"#,
    incident,
    event,
  )
  .fetch_all(&mut **tx)
  .await
}

/// The people the incident's runs paged whose route announces `event`.
async fn people_told(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"SELECT DISTINCT t.user_id AS "user_id!" FROM escalation_runs e
       JOIN escalation_recipients t ON t.run_id = e.id AND t.user_id IS NOT NULL
       WHERE e.incident_id = $1 AND e.plan->'events' ? $2"#,
    incident,
    event,
  )
  .fetch_all(&mut **tx)
  .await
}

/// Tells people by email at once: news of an incident they were paged for
/// does not wait on their paging rules.
async fn email_people(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  people: &[Uuid],
  event: &str,
) -> sqlx::Result<()> {
  if people.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    "INSERT INTO notifications (org_id, incident_id, user_id, method, event, payload)
     SELECT i.org_id, i.id, person, 'email', $3, '{}'::jsonb FROM incidents i, unnest($2::uuid[]) AS person
     WHERE i.id = $1",
    incident,
    people,
    event,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// A page to a person that was still waiting for its delay is not sent
/// once the incident is acknowledged or resolved.
async fn withdraw(tx: &mut Transaction<'_, Postgres>, incident: Uuid, why: &str) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE notifications SET status = 'not_sent', response_excerpt = $2
     WHERE incident_id = $1 AND user_id IS NOT NULL AND status = 'pending' AND attempts = 0
       AND next_attempt_at > now() AND event IN ('opened', 'escalated', 'reminder')",
    incident,
    why,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Whether a run paged the owners and admins and announces `event`.
async fn admins_told(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM escalation_runs e JOIN escalation_recipients t ON t.run_id = e.id
                     WHERE e.incident_id = $1 AND t.admins AND e.plan->'events' ? $2) AS "x!""#,
    incident,
    event,
  )
  .fetch_one(&mut **tx)
  .await
}

/// One outbox row to the organization's owners and admins, by email.
async fn notify_admins(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO notifications (org_id, incident_id, event, payload) SELECT org_id, id, $2, '{}'::jsonb FROM incidents WHERE id = $1",
    incident,
    event,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Webhooks subscribed to the incident event hear about every check's, as a
/// route covering the organization would send it.
async fn subscribed(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"SELECT ch.id FROM incidents i
       JOIN alert_channels ch ON ch.org_id = i.org_id AND ch.enabled AND ch.deleted_at IS NULL AND ch.kind = 'webhook'
       WHERE i.id = $1 AND ('incident.' || $2) = ANY(ch.events)"#,
    incident,
    event,
  )
  .fetch_all(&mut **tx)
  .await
}

/// Whether a mute or a maintenance window covers the incident's check now.
async fn silenced(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT (coalesce(c.muted_until > now(), false) OR EXISTS (
              SELECT 1 FROM maintenance_windows w
              WHERE w.org_id = i.org_id AND w.starts_at <= now() AND maintenance_active(w, now())
                AND maintenance_covers(w, i.project_id, c.id, c.tags))) AS "silenced!"
       FROM incidents i LEFT JOIN checks c ON c.id = i.check_id
       WHERE i.id = $1"#,
    incident,
  )
  .fetch_one(&mut **tx)
  .await
}

/// One outbox row per channel; the notifier assembles the message when it
/// delivers, so the row carries only ids.
async fn notify(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  channels: &[Uuid],
  event: &str,
) -> sqlx::Result<()> {
  let mut channels = channels.to_vec();
  channels.sort_unstable();
  channels.dedup();
  if channels.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    r#"INSERT INTO notifications (org_id, channel_id, incident_id, event, payload)
       SELECT i.org_id, channel, i.id, $3, '{}'::jsonb FROM incidents i, unnest($2::uuid[]) AS channel
       WHERE i.id = $1"#,
    incident,
    &channels,
    event,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

struct Run {
  incident_id: Uuid,
  status: String,
  plan: Value,
  round: i16,
  next_step: i16,
  acknowledged_at: Option<DateTime<Utc>>,
}

/// Pages every step of the run that is due, and schedules the next. Returns
/// whether the incident's timeline changed.
async fn advance(tx: &mut Transaction<'_, Postgres>, run: Uuid, silenced: bool) -> sqlx::Result<bool> {
  let Some(row) = sqlx::query_as!(
    Run,
    "SELECT e.incident_id, i.status, e.plan, e.round, e.next_step, e.acknowledged_at
     FROM escalation_runs e JOIN incidents i ON i.id = e.incident_id WHERE e.id = $1",
    run
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(false);
  };
  let plan: Plan = serde_json::from_value(row.plan).map_err(decode)?;
  let mut changed = false;
  let (mut round, mut step) = (row.round, usize::try_from(row.next_step).unwrap_or(usize::MAX));
  match row.status.as_str() {
    "resolved" => {
      sqlx::query!("DELETE FROM escalation_runs WHERE id = $1", run)
        .execute(&mut **tx)
        .await?;
      return Ok(false);
    },
    "acknowledged" => {
      if let (Some(_), Some(minutes)) = (row.acknowledged_at, plan.ack_timeout_minutes) {
        changed |= unacknowledge(tx, row.incident_id, minutes).await?;
        (round, step) = (0, 0);
      } else {
        sqlx::query!("UPDATE escalation_runs SET due_at = NULL WHERE id = $1", run)
          .execute(&mut **tx)
          .await?;
        return Ok(false);
      }
    },
    _ => {},
  }
  if silenced {
    // Held, not dropped: the page goes out once the window ends.
    sqlx::query!(
      "UPDATE escalation_runs SET held = true, round = $2, next_step = $3, acknowledged_at = NULL,
              due_at = now() + interval '1 minute'
       WHERE id = $1",
      run,
      round,
      i16::try_from(step).unwrap_or(i16::MAX),
    )
    .execute(&mut **tx)
    .await?;
    return Ok(changed);
  }
  let mut due = None;
  while let Some(current) = plan.steps.get(step) {
    changed |= page(tx, run, row.incident_id, &plan, round, step, current).await?;
    let Some((next_round, next_step, delay)) = plan.after(round, step) else {
      step = plan.steps.len();
      break;
    };
    (round, step) = (next_round, next_step);
    if delay > 0 {
      due = Some(delay);
      break;
    }
  }
  sqlx::query!(
    "UPDATE escalation_runs SET held = false, acknowledged_at = NULL, round = $2, next_step = $3,
            due_at = now() + make_interval(mins => $4)
     WHERE id = $1",
    run,
    round,
    i16::try_from(step).unwrap_or(i16::MAX),
    due,
  )
  .execute(&mut **tx)
  .await?;
  Ok(changed)
}

/// An acknowledged incident still open past its policy's timeout is open
/// again, so whoever is paged next can acknowledge it.
async fn unacknowledge(tx: &mut Transaction<'_, Postgres>, incident: Uuid, minutes: i32) -> sqlx::Result<bool> {
  let reopened = sqlx::query!(
    "UPDATE incidents SET status = 'open', acknowledged_at = NULL, acknowledged_by = NULL
     WHERE id = $1 AND status = 'acknowledged'",
    incident
  )
  .execute(&mut **tx)
  .await?;
  if reopened.rows_affected() == 0 {
    return Ok(false);
  }
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, 'unacknowledged', $2)",
    incident,
    format!("Still open {minutes} minutes after it was acknowledged, so paging again"),
  )
  .execute(&mut **tx)
  .await?;
  Ok(true)
}

/// Someone a step pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Recipient {
  Channel(Uuid),
  Person(Uuid),
  Admins,
}

/// Whom a step reaches, grouped by what each hears: a recipient paged
/// before in this run is reminded, the first step of the first round
/// announces the incident, and later steps escalate it. A schedule reaches
/// whoever is on call in it now; one with nobody is returned apart, by
/// name, for the timeline.
async fn reached<'a>(
  tx: &mut Transaction<'_, Postgres>,
  run: Uuid,
  round: i16,
  step: usize,
  current: &PlanStep,
) -> sqlx::Result<(BTreeMap<&'a str, Vec<(Recipient, String)>>, Vec<String>)> {
  let mut people: Vec<Uuid> = Vec::new();
  let mut nobody = Vec::new();
  let mut channels = Vec::new();
  let mut admins = false;
  for target in &current.targets {
    match *target {
      PlanTarget::Channel(id) => channels.push(id),
      PlanTarget::Member(id) => people.push(id),
      PlanTarget::Admins => admins = true,
      PlanTarget::Schedule(id) => {
        let now = crate::oncall::now(tx).await?;
        match crate::oncall::on_call_at(tx, id, now).await? {
          Some(user) => people.push(user),
          None => nobody.push(
            sqlx::query_scalar!("SELECT name FROM on_call_schedules WHERE id = $1", id)
              .fetch_optional(&mut **tx)
              .await?
              .unwrap_or_default(),
          ),
        }
      },
    }
  }
  let rows = sqlx::query!(
    r#"SELECT ch.id AS "id!", ch.name AS "name!", false AS "person!",
              EXISTS (SELECT 1 FROM escalation_recipients t WHERE t.run_id = $3 AND t.channel_id = ch.id) AS "paged!"
       FROM alert_channels ch
       WHERE ch.id = ANY($1) AND ch.enabled AND ch.deleted_at IS NULL
       UNION ALL
       SELECT u.id, u.name, true,
              EXISTS (SELECT 1 FROM escalation_recipients t WHERE t.run_id = $3 AND t.user_id = u.id)
       FROM users u
       WHERE u.id = ANY($2)
         AND EXISTS (SELECT 1 FROM memberships m JOIN escalation_runs e ON e.id = $3
                     JOIN incidents i ON i.id = e.incident_id WHERE m.user_id = u.id AND m.org_id = i.org_id)
       ORDER BY 2, 1"#,
    &channels,
    &people,
    run,
  )
  .fetch_all(&mut **tx)
  .await?;
  let event = |paged: bool| {
    if paged {
      "reminder"
    } else if round == 0 && step == 0 {
      "opened"
    } else {
      "escalated"
    }
  };
  let mut by_event: BTreeMap<&str, Vec<(Recipient, String)>> = BTreeMap::new();
  if admins {
    let paged = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM escalation_recipients WHERE run_id = $1 AND admins) AS "x!""#,
      run
    )
    .fetch_one(&mut **tx)
    .await?;
    by_event
      .entry(event(paged))
      .or_default()
      .push((Recipient::Admins, "Owners and admins".to_owned()));
  }
  for row in rows {
    let recipient = if row.person {
      Recipient::Person(row.id)
    } else {
      Recipient::Channel(row.id)
    };
    by_event
      .entry(event(row.paged))
      .or_default()
      .push((recipient, row.name));
  }
  for list in by_event.values_mut() {
    list.dedup_by_key(|(recipient, _)| *recipient);
  }
  Ok((by_event, nobody))
}

/// Queues messages to people: by each method their rules give for the
/// incident's urgency, after the minutes the rule says; a person with no
/// rules is emailed at once.
async fn notify_people(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  people: &[Uuid],
  event: &str,
) -> sqlx::Result<()> {
  if people.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    r#"INSERT INTO notifications (org_id, incident_id, user_id, method, event, payload, next_attempt_at)
       SELECT i.org_id, i.id, person, r.method, $3, '{}'::jsonb, now() + make_interval(mins => r.after_minutes)
       FROM incidents i
       CROSS JOIN unnest($2::uuid[]) AS person
       CROSS JOIN LATERAL (
         SELECT n.method, n.after_minutes FROM notification_rules n
         WHERE n.user_id = person AND n.urgency = CASE WHEN i.severity = 'minor' THEN 'not_urgent' ELSE 'urgent' END
         UNION ALL
         SELECT 'email', 0 WHERE NOT EXISTS (
           SELECT 1 FROM notification_rules n
           WHERE n.user_id = person AND n.urgency = CASE WHEN i.severity = 'minor' THEN 'not_urgent' ELSE 'urgent' END)
       ) r
       WHERE i.id = $1"#,
    incident,
    people,
    event,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Queues one step's messages, notes them on the incident's timeline and
/// remembers whom they went to. Returns whether the timeline gained an
/// entry.
async fn page(
  tx: &mut Transaction<'_, Postgres>,
  run: Uuid,
  incident: Uuid,
  plan: &Plan,
  round: i16,
  step: usize,
  current: &PlanStep,
) -> sqlx::Result<bool> {
  let (by_event, nobody) = reached(tx, run, round, step, current).await?;
  let mut changed = false;
  for schedule in nobody {
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, 'page_failed', $2)",
      incident,
      format!("Nobody was on call in {schedule}"),
    )
    .execute(&mut **tx)
    .await?;
    changed = true;
  }
  for (event, recipients) in &by_event {
    let channels: Vec<Uuid> = recipients
      .iter()
      .filter_map(|(r, _)| {
        if let Recipient::Channel(id) = r {
          Some(*id)
        } else {
          None
        }
      })
      .collect();
    let people: Vec<Uuid> = recipients
      .iter()
      .filter_map(|(r, _)| if let Recipient::Person(id) = r { Some(*id) } else { None })
      .collect();
    let to_admins = recipients.iter().any(|(r, _)| *r == Recipient::Admins);
    sqlx::query!(
      "INSERT INTO escalation_recipients (run_id, channel_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
      run,
      &channels,
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
      "INSERT INTO escalation_recipients (run_id, user_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
      run,
      &people,
    )
    .execute(&mut **tx)
    .await?;
    if to_admins {
      sqlx::query!(
        "INSERT INTO escalation_recipients (run_id, admins) VALUES ($1, true) ON CONFLICT DO NOTHING",
        run
      )
      .execute(&mut **tx)
      .await?;
    }
    if *event == "opened" && !plan.announces("opened") {
      continue;
    }
    notify(tx, incident, &channels, event).await?;
    notify_people(tx, incident, &people, event).await?;
    if to_admins {
      notify_admins(tx, incident, event).await?;
    }
    let names = recipients
      .iter()
      .map(|(_, name)| name.as_str())
      .collect::<Vec<_>>()
      .join(", ");
    let (kind, body) = match *event {
      "escalated" => ("escalated", format!("Paged {names}")),
      "reminder" => ("reminded", format!("Reminded {names}")),
      _ => ("paged", format!("Paged {names}")),
    };
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, $2, $3)",
      incident,
      kind,
      body,
    )
    .execute(&mut **tx)
    .await?;
    changed = true;
  }
  Ok(changed)
}

pub async fn run_escalations(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(10));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = escalate_due(&state).await {
      tracing::error!(%error, "escalation failed");
    }
  }
}

/// Pages the escalation steps that are due. Returns how many runs it looked
/// at.
pub async fn escalate_due(state: &AppState) -> anyhow::Result<usize> {
  let mut tx = state.db.begin().await?;
  let due = sqlx::query!(
    "SELECT e.id, e.incident_id, i.org_id, i.project_id
     FROM escalation_runs e JOIN incidents i ON i.id = e.incident_id
     WHERE e.due_at <= now()
     ORDER BY e.due_at
     LIMIT $1
     FOR UPDATE OF e SKIP LOCKED",
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let count = due.len();
  for row in due {
    let silenced = silenced(&mut tx, row.incident_id).await?;
    if advance(&mut tx, row.id, silenced).await? {
      publish(
        &mut *tx,
        row.org_id,
        Some(row.project_id),
        EventKind::IncidentUpdated,
        json!({ "incidentId": row.incident_id }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  Ok(count)
}

#[cfg(test)]
mod tests {
  use super::should_start_escalation_on_detach;

  #[test]
  fn detach_starts_escalation_only_when_open_and_no_runs_resumed_or_present() {
    assert!(should_start_escalation_on_detach(0, Some("open"), 0));
    assert!(!should_start_escalation_on_detach(1, Some("open"), 1));
    assert!(!should_start_escalation_on_detach(0, Some("open"), 1));
    assert!(!should_start_escalation_on_detach(0, Some("acknowledged"), 0));
    assert!(!should_start_escalation_on_detach(0, Some("resolved"), 0));
    assert!(!should_start_escalation_on_detach(0, None, 0));
  }
}
