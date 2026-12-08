//! Carrying a run on. Every replica runs the loop: it claims a due run with
//! `FOR UPDATE SKIP LOCKED` and a lease it renews while it works, and takes
//! one step at a time, each committed before the next: a model call, or one
//! tool call. A replica that stops leaves the lease to lapse and another
//! takes the run on from its last committed step. A tool call is marked
//! running before it starts, and one found running is repeated only where
//! that is safe: with the same idempotency key, which the API answers
//! with the first call's result, or for a read; a browser action that may
//! have happened is answered as interrupted instead.
//!
//! The model is called outside any transaction, on the background pool.
//! The request keeps one prefix for the whole run (the system prompt and
//! the tools, frozen in the row when first sent, with an explicit cache
//! breakpoint after them), caches the conversation's tail automatically,
//! and lets the API clear old tool results (snapshots above all) once the
//! prompt grows, which keeps the transcript append-only on our side.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::browser::Browser;
use super::inproc::{Inproc, ToolResult};
use super::tools::{self, Class, Gate};
use super::{Autonomy, Kind};
use crate::ai::messages::{Effort, Provider, Raw, StopReason};
use crate::ai::{Caller, Feature, Recorded};
use crate::api::audit;
use crate::events::{EventKind, publish};
use crate::state::AppState;

/// This process, as the holder of the leases it takes.
static REPLICA: LazyLock<Uuid> = LazyLock::new(Uuid::now_v7);
const LEASE_SECONDS: f64 = 60.0;
const RENEW_EVERY: Duration = Duration::from_secs(20);
/// Runs one replica carries at once.
const RUNNING: usize = 8;
/// Room for a turn's thinking and a whole script in a tool call.
const MAX_TOKENS: u32 = 16_000;
/// The most of one tool result the model reads; a page's snapshot past it
/// is cut, with a note that it was.
const MAX_RESULT_CHARS: usize = 24_000;
/// Model calls that fail in a row before the run gives up.
const MODEL_FAILURES: u32 = 3;
const CONTEXT_BETA: &str = "context-management-2025-06-27";
/// Tombstone replacing compacted older `browser_snapshot` / `browser_screenshot`
/// tool-result payloads in outbound model requests.
const COMPACTED_SNAPSHOT_TOMBSTONE: &str =
  "[snapshot omitted to save context; re-call browser_snapshot without track (or with a new track key) if needed]";
/// Most recent tool results preserved verbatim during client-side compaction.
const KEEP_RECENT_TOOL_RESULTS: usize = 4;
/// Serialized char threshold for client-side snapshot compaction on providers
/// without Anthropic's server-side `context_management` clearing.
const NON_ANTHROPIC_COMPACT_CHAR_BUDGET: usize = 64_000;
/// High safety ceiling for Anthropic runs (preserves prompt caching normally).
const ANTHROPIC_SAFETY_CHAR_BUDGET: usize = 400_000;

/// Starts the loop in this replica. Returns a handle tracked by
/// [`crate::engine::BackgroundTasks`] so in-flight agent workers finish their
/// current step and release their leases cooperatively on shutdown.
#[must_use]
pub fn spawn(state: &AppState) -> tokio::task::JoinHandle<()> {
  let state = state.background();
  tokio::spawn(async move {
    let mut workers = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      tokio::select! {
        biased;
        () = state.shutdown.cancelled() => break,
        Some(_) = workers.join_next(), if !workers.is_empty() => {},
        _ = tick.tick() => {
          while workers.try_join_next().is_some() {}
          if state.routes().is_none() {
            continue;
          }
          while workers.len() < RUNNING && !state.shutdown.is_cancelled() {
            match claim(&state).await {
              Ok(Some(id)) => {
                let state = state.clone();
                workers.spawn(async move {
                  drive(&state, id).await;
                });
              },
              Ok(None) => break,
              Err(error) => {
                tracing::warn!(%error, "could not claim an agent run");
                break;
              },
            }
          }
        },
      }
    }
    while workers.join_next().await.is_some() {}
  })
}

/// Takes the run that is due longest, if one is.
async fn claim(state: &AppState) -> sqlx::Result<Option<Uuid>> {
  let mut tx = state.db.begin().await?;
  let claimed = sqlx::query!(
    "UPDATE agent_runs SET lease_until = now() + make_interval(secs => $2), lease_holder = $1,
            status = CASE WHEN status = 'queued' THEN 'running' ELSE status END,
            started_at = coalesce(started_at, now()), updated_at = now()
     WHERE id = (SELECT id FROM agent_runs
                 WHERE status IN ('queued', 'running') AND next_step_at <= now() AND paused_at IS NULL
                   AND (lease_until IS NULL OR lease_until < now())
                 ORDER BY next_step_at LIMIT 1 FOR UPDATE SKIP LOCKED)
     RETURNING id, org_id, project_id",
    *REPLICA,
    LEASE_SECONDS,
  )
  .fetch_optional(&mut *tx)
  .await?;
  let Some(run) = claimed else {
    return Ok(None);
  };
  publish(
    &mut *tx,
    run.org_id,
    Some(run.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run.id, "status": "running" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Some(run.id))
}

/// Steps the run until it is over, waits, or the lease is lost.
async fn drive(state: &AppState, id: Uuid) {
  let lost = CancellationToken::new();
  let renewing = {
    let (state, lost) = (state.clone(), lost.clone());
    tokio::spawn(async move {
      loop {
        tokio::time::sleep(RENEW_EVERY).await;
        let kept = sqlx::query!(
          "UPDATE agent_runs SET lease_until = now() + make_interval(secs => $3)
           WHERE id = $1 AND lease_holder = $2 AND lease_until IS NOT NULL",
          id,
          *REPLICA,
          LEASE_SECONDS,
        )
        .execute(&state.db)
        .await;
        if !matches!(kept, Ok(done) if done.rows_affected() == 1) {
          lost.cancel();
          return;
        }
      }
    })
  };
  let outcome: anyhow::Result<()> = async {
    let mut driver = Driver::load(state, id).await?;
    loop {
      if state.shutdown.is_cancelled() {
        return Ok(());
      }
      let next = tokio::select! {
        next = driver.step() => next?,
        () = lost.cancelled() => return Ok(()),
      };
      match next {
        Next::Continue => {},
        Next::Wait(wait) => {
          sqlx::query!(
            "UPDATE agent_runs SET next_step_at = now() + make_interval(secs => $2) WHERE id = $1",
            id,
            wait.as_secs_f64(),
          )
          .execute(&state.db)
          .await?;
          return Ok(());
        },
        Next::Done => return Ok(()),
      }
    }
  }
  .await;
  renewing.abort();
  if let Err(error) = outcome {
    tracing::warn!(error = %format!("{error:#}"), run = %id, "an agent run failed");
    if let Ok(driver) = Driver::load(state, id).await {
      let _ = driver
        .finish(
          Over::Failed,
          "error",
          &format!("The run stopped on an error: {error:#}"),
        )
        .await;
    }
  }
  let _ = sqlx::query!(
    "UPDATE agent_runs SET lease_until = NULL, lease_holder = NULL WHERE id = $1 AND lease_holder = $2",
    id,
    *REPLICA,
  )
  .execute(&state.db)
  .await;
}

enum Next {
  Continue,
  /// Nothing to do for this long; the lease is let go.
  Wait(Duration),
  Done,
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
  Succeeded,
  Failed,
  Stopped,
  Cancelled,
}

impl Over {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Succeeded => "succeeded",
      Self::Failed => "failed",
      Self::Stopped => "stopped",
      Self::Cancelled => "cancelled",
    }
  }
}

/// One tool call of the last assistant turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
  id: String,
  name: String,
  input: Value,
  /// `pending`, `running` or `done`.
  state: String,
  #[serde(default)]
  content: String,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  images: Vec<(String, String)>,
  #[serde(default)]
  is_error: bool,
}

/// The run as stored, read afresh at every step.
struct Row {
  status: String,
  autonomy: String,
  model: String,
  goal: Option<String>,
  url: Option<String>,
  location_id: Option<Uuid>,
  credentials: Vec<String>,
  incident_id: Option<Uuid>,
  check_id: Option<Uuid>,
  session_id: Option<Uuid>,
  turns: i32,
  max_turns: i32,
  max_seconds: i32,
  max_micros: i64,
  spent_micros: i64,
  waited_ms: i64,
  started_at: Option<DateTime<Utc>>,
  system: Option<String>,
  tools: Option<Value>,
  messages: Value,
  pending: Value,
  notes: Value,
  result: Option<Value>,
  cancel_requested: bool,
  paused: bool,
}

struct Driver {
  state: AppState,
  id: Uuid,
  org: Uuid,
  project: Uuid,
  org_slug: String,
  project_slug: String,
  kind: Kind,
  tunnel_id: Option<Uuid>,
  session_options: super::AgentSessionOptions,
  output_schema: Option<Value>,
  session_id: Option<Uuid>,
  key: Option<Uuid>,
  inproc: Option<Inproc>,
  browser: Option<Browser>,
  failures: u32,
}

impl Driver {
  async fn load(state: &AppState, id: Uuid) -> anyhow::Result<Self> {
    let row = sqlx::query!(
      "SELECT r.org_id, r.project_id, r.kind, o.slug AS org_slug, p.slug AS project_slug
       FROM agent_runs r JOIN organizations o ON o.id = r.org_id JOIN projects p ON p.id = r.project_id
       WHERE r.id = $1",
      id
    )
    .fetch_one(&state.db)
    .await?;
    let key = super::key_of(&state.db, id).await?;
    let inproc = match (state.routes(), key) {
      (Some(app), Some(key)) => Some(Inproc::new(app, key)),
      _ => None,
    };
    let session = sqlx::query_scalar!("SELECT session_id FROM agent_runs WHERE id = $1", id)
      .fetch_one(&state.db)
      .await?;
    let (tunnel_id, session_options) = super::load_session_options(&state.db, id).await?;
    let output_schema = super::load_output_schema(&state.db, id).await?;
    Ok(Self {
      state: state.clone(),
      id,
      org: row.org_id,
      project: row.project_id,
      tunnel_id,
      session_options,
      output_schema,
      session_id: session,
      browser: session.map(|session| Browser::new(&row.org_slug, &row.project_slug, session)),
      org_slug: row.org_slug,
      project_slug: row.project_slug,
      kind: Kind::parse(&row.kind).ok_or_else(|| anyhow::anyhow!("a run of an unknown kind"))?,
      key,
      inproc,
      failures: 0,
    })
  }

  async fn row(&self) -> sqlx::Result<Row> {
    sqlx::query_as!(
      Row,
      r#"SELECT status, autonomy, model, goal, url, location_id, credentials, incident_id, check_id, session_id,
                turns, max_turns, max_seconds, max_micros, spent_micros, waited_ms, started_at, system, tools,
                messages, pending, notes, result,
                cancel_requested_at IS NOT NULL AS "cancel_requested!", paused_at IS NOT NULL AS "paused!"
         FROM agent_runs WHERE id = $1"#,
      self.id
    )
    .fetch_one(&self.state.db)
    .await
  }

  fn inproc(&self) -> anyhow::Result<&Inproc> {
    self
      .inproc
      .as_ref()
      .ok_or_else(|| anyhow::anyhow!("the run's key is gone"))
  }

  /// Writes what changed and tells the web app.
  async fn save(&self, changes: Value) -> sqlx::Result<()> {
    let mut tx = self.state.db.begin().await?;
    sqlx::query!(
      "UPDATE agent_runs SET
         messages = coalesce($2, messages), pending = coalesce($3, pending), notes = coalesce($4, notes),
         turns = coalesce($5, turns), system = coalesce($6, system), tools = coalesce($7, tools),
         result = coalesce($8, result), waited_ms = waited_ms + coalesce($9::bigint, 0), updated_at = now()
       WHERE id = $1",
      self.id,
      changes.get("messages"),
      changes.get("pending"),
      changes.get("notes"),
      changes["turns"].as_i64().and_then(|turns| i32::try_from(turns).ok()),
      changes["system"].as_str(),
      changes.get("tools"),
      changes.get("result"),
      changes["waitedMs"].as_i64(),
    )
    .execute(&mut *tx)
    .await?;
    publish(
      &mut *tx,
      self.org,
      Some(self.project),
      EventKind::AgentRunUpdated,
      json!({ "agentRunId": self.id }),
    )
    .await?;
    tx.commit().await
  }

  async fn step(&mut self) -> anyhow::Result<Next> {
    let row = self.row().await?;
    if !matches!(row.status.as_str(), "queued" | "running") {
      return Ok(Next::Done);
    }
    if row.cancel_requested {
      self
        .finish(Over::Cancelled, "cancelled", "Cancelled by a person.")
        .await?;
      return Ok(Next::Done);
    }
    if row.paused {
      return Ok(Next::Done);
    }
    let mut pending: Vec<Pending> = <Vec<Pending> as Deserialize>::deserialize(&row.pending).unwrap_or_default();
    if let Some(at) = pending.iter().position(|call| call.state != "done") {
      self.call_tool(&row, &mut pending, at).await?;
      return Ok(Next::Continue);
    }
    if !pending.is_empty() {
      return self.answer_tools(&row, &pending).await;
    }
    let messages = row.messages.as_array().cloned().unwrap_or_default();
    if messages.is_empty() {
      self.begin(&row).await?;
      return Ok(Next::Continue);
    }
    self.turn(&row).await
  }

  /// The first turn: the frozen prefix, and what this run is about.
  async fn begin(&mut self, row: &Row) -> anyhow::Result<()> {
    let system = match self.kind {
      Kind::Author => super::prompts::AUTHOR_SYSTEM.as_str(),
      Kind::Incident => super::prompts::INCIDENT_SYSTEM.as_str(),
      Kind::Task => super::prompts::TASK_SYSTEM.as_str(),
    };
    let first = match self.kind {
      Kind::Author => author_brief(row, self.tunnel_id),
      Kind::Incident => self.incident_brief(row).await?,
      Kind::Task => task_brief(row, self.tunnel_id, self.output_schema.as_ref()),
    };
    self
      .save(json!({
        "system": system,
        "tools": tools::definitions(self.kind),
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": first }] }],
      }))
      .await?;
    Ok(())
  }

  /// What an incident run starts from: the incident, the one-call
  /// diagnosis of the run that opened it, and a routing hint about other
  /// open incidents from the triage model.
  async fn incident_brief(&self, row: &Row) -> anyhow::Result<String> {
    let incident = row
      .incident_id
      .ok_or_else(|| anyhow::anyhow!("an incident run without its incident"))?;
    let found = sqlx::query!(
      "SELECT i.number, i.title, i.first_run_id, i.check_id, c.name AS \"check_name?\"
       FROM incidents i LEFT JOIN checks c ON c.id = i.check_id WHERE i.id = $1",
      incident
    )
    .fetch_one(&self.state.db)
    .await?;
    let mut brief = format!(
      "Incident INC-{} ({incident}): {}\nCheck: {} ({})\nRun that opened it: {}\nLocation id for test_check: {}\n",
      found.number,
      found.title,
      found.check_name.as_deref().unwrap_or("none"),
      found.check_id.map_or_default(|id| id.to_string()),
      found.first_run_id.map_or_default(|id| id.to_string()),
      row
        .location_id
        .map_or_else(|| "none".to_owned(), |location| location.to_string()),
    );
    if let Some(tunnel) = self.tunnel_id {
      let _ = writeln!(brief, "Tunnel id for test_check: {tunnel}");
    }
    if let Some(run) = found.first_run_id {
      match crate::api::runs::diagnose_run(&self.state, self.org, run, None).await {
        Ok(diagnosis) => {
          let _ = write!(
            brief,
            "\nOne-call diagnosis of that run, a first reading to check rather than trust: {:?} at confidence {:.2}: \
             {}\n",
            diagnosis.category, diagnosis.confidence, diagnosis.summary
          );
        },
        Err(error) => {
          let _ = write!(brief, "\nNo diagnosis of that run: {error}\n");
        },
      }
    }
    if let Some(hint) = self.route(incident).await {
      let _ = write!(brief, "\nTriage of the other open incidents: {hint}\n");
    }
    let changes = crate::ai::recent_change_events(&self.state.db, self.org, self.project).await;
    if !changes.is_empty() {
      let _ = writeln!(brief, "\nRecent project change events (last 24h):");
      for change in changes.iter().take(5) {
        let _ = write!(brief, "- [{}] {} ({})", change.kind, change.title, change.created_at);
        if let Some(version) = &change.version {
          let _ = write!(brief, " version={version}");
        }
        if let Some(environment) = &change.environment {
          let _ = write!(brief, " env={environment}");
        }
        if let Some(summary) = &change.summary {
          let _ = write!(brief, " — {summary}");
        }
        let _ = writeln!(brief);
      }
    }
    if !row.credentials.is_empty() {
      let _ = write!(
        brief,
        "\nVariables you may type with fill_secret: {}\n",
        row.credentials.join(", ")
      );
    }
    Ok(brief)
  }

  /// A small call on the triage model: is this incident one with another
  /// already open? A call of its own, never a change of the run's model.
  async fn route(&self, incident: Uuid) -> Option<String> {
    let others = sqlx::query!(
      // The project's own: the run's key reaches no other, so an incident
      // elsewhere would be a lead it cannot follow.
      "SELECT o.id, o.number, o.title, o.opened_at FROM incidents o JOIN incidents i ON i.id = $1
       WHERE o.project_id = i.project_id AND o.id <> i.id AND o.status <> 'resolved' AND o.parent_id IS NULL
       ORDER BY o.id DESC LIMIT 20",
      incident
    )
    .fetch_all(&self.state.db)
    .await
    .ok()?;
    if others.is_empty() {
      return None;
    }
    let this = sqlx::query!("SELECT number, title, opened_at FROM incidents WHERE id = $1", incident)
      .fetch_one(&self.state.db)
      .await
      .ok()?;
    let listed: Vec<String> = others
      .iter()
      .map(|other| {
        format!(
          "{} INC-{} opened {}: {}",
          other.id, other.number, other.opened_at, other.title
        )
      })
      .collect();
    let prompt = format!(
      "New incident INC-{} opened {}: {}\n\nOther open incidents:\n{}",
      this.number,
      this.opened_at,
      this.title,
      listed.join("\n")
    );
    let key = self.state.billing.agent_allowance(&self.state, self.org).await.ok()?;
    let answer = self
      .state
      .ai
      .triage(
        &Caller {
          org: self.org,
          project: self.project,
          feature: Feature::Triage,
          subject: self.id,
        },
        &key,
        &prompt,
      )
      .await
      .ok()?;
    Some(answer)
  }

  /// One model turn, within the run's budget and the plan's credit.
  async fn turn(&mut self, row: &Row) -> anyhow::Result<Next> {
    if let Some((reason, why)) = over_budget(row) {
      self.finish(Over::Stopped, reason, &why).await?;
      return Ok(Next::Done);
    }
    let key = match self.state.billing.agent_allowance(&self.state, self.org).await {
      Ok(key) => key,
      Err(crate::ai::Error::RateLimited { retry_after, .. }) => {
        return Ok(Next::Wait(Duration::from_secs(retry_after.max(1))));
      },
      Err(error @ (crate::ai::Error::CreditSpent { .. } | crate::ai::Error::SpendLimit(_))) => {
        self.finish(Over::Stopped, "allowance", &error.to_string()).await?;
        return Ok(Next::Done);
      },
      Err(error) => return Err(error.into()),
    };
    let request = request(row, self.state.ai.agent_effort, key.client.provider());
    let started = Instant::now();
    let reply = match key.client.create_raw(&request, &[CONTEXT_BETA]).await {
      Ok(reply) => {
        self.failures = 0;
        reply
      },
      Err(error) => {
        tracing::warn!(run = %self.id, request_id = error.request_id(), %error, "an agent's model call failed");
        self.failures += 1;
        if !error.retryable() || self.failures >= MODEL_FAILURES {
          self
            .finish(
              Over::Failed,
              "error",
              &format!("The model could not be reached: {error}"),
            )
            .await?;
          return Ok(Next::Done);
        }
        return Ok(Next::Wait(Duration::from_secs(15)));
      },
    };
    self
      .state
      .ai
      .record(
        &Caller {
          org: self.org,
          project: self.project,
          feature: Feature::Agent,
          subject: self.id,
        },
        &Recorded {
          model: &reply.model,
          tokens: reply.tokens(),
          stop: reply.stop_reason.as_ref().map(StopReason::as_str),
          request_id: reply.request_id.as_deref(),
          took: started.elapsed(),
          own: key.own,
          billed: key.billed,
        },
      )
      .await;
    self.take(row, reply).await
  }

  /// Keeps a reply: the turn, the tool calls it asks for, and what its stop
  /// reason means for the run.
  async fn take(&mut self, row: &Row, reply: Raw) -> anyhow::Result<Next> {
    let mut messages = row.messages.as_array().cloned().unwrap_or_default();
    messages.push(json!({ "role": "assistant", "content": reply.content }));
    let calls: Vec<Pending> = reply
      .content
      .iter()
      .filter(|block| block["type"] == "tool_use")
      .map(|block| Pending {
        id: block["id"].as_str().unwrap_or_default().to_owned(),
        name: block["name"].as_str().unwrap_or_default().to_owned(),
        input: block["input"].clone(),
        state: "pending".to_owned(),
        content: String::new(),
        images: Vec::new(),
        is_error: false,
      })
      .collect();
    let text: String = reply
      .content
      .iter()
      .filter(|block| block["type"] == "text")
      .map(|block| block["text"].as_str().unwrap_or_default())
      .collect::<Vec<_>>()
      .join("\n");
    self
      .save(json!({ "messages": messages, "pending": calls, "turns": row.turns + 1 }))
      .await?;
    match reply.stop_reason {
      Some(StopReason::EndTurn) if calls.is_empty() => {
        self.conclude(&text).await?;
        Ok(Next::Done)
      },
      // The server paused a long turn; sending the conversation as it is
      // lets it carry on.
      Some(StopReason::PauseTurn | StopReason::EndTurn) => Ok(Next::Continue),
      Some(StopReason::Other(reason)) if reason == "tool_use" => Ok(Next::Continue),
      Some(StopReason::Refusal) => {
        let why = reply
          .stop_details
          .and_then(|details| details.explanation.or(details.category))
          .unwrap_or_default();
        self
          .finish(Over::Failed, "refused", &format!("The model declined to go on. {why}"))
          .await?;
        Ok(Next::Done)
      },
      Some(StopReason::MaxTokens) => {
        self
          .finish(
            Over::Failed,
            "error",
            "The model's turn ran past its length and was cut off.",
          )
          .await?;
        Ok(Next::Done)
      },
      other => {
        let reason = other.as_ref().map_or("none", StopReason::as_str).to_owned();
        self
          .finish(
            Over::Failed,
            "error",
            &format!("The model stopped for a reason the agent does not handle ({reason})."),
          )
          .await?;
        Ok(Next::Done)
      },
    }
  }

  /// The model ended its turn without calling finish: its last words are
  /// the summary, and what it did decides the outcome.
  async fn conclude(&self, text: &str) -> anyhow::Result<()> {
    let summary = if text.trim().is_empty() {
      "The agent stopped without saying why."
    } else {
      text.trim()
    };
    match self.kind {
      Kind::Author if self.proposed_check().await? => self.finish(Over::Succeeded, "completed", summary).await,
      Kind::Author | Kind::Task => self.finish(Over::Failed, "incomplete", summary).await,
      Kind::Incident => self.finish(Over::Succeeded, "completed", summary).await,
    }
  }

  async fn proposed_check(&self) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM agent_actions WHERE run_id = $1 AND tool = 'create_check'
                        AND status IN ('pending', 'done')) AS "e!""#,
      self.id
    )
    .fetch_one(&self.state.db)
    .await
  }

  /// Every tool call of the turn answered: they go back as one user turn,
  /// with anything a person said meanwhile after them.
  async fn answer_tools(&self, row: &Row, pending: &[Pending]) -> anyhow::Result<Next> {
    let mut content: Vec<Value> = pending.iter().map(tool_result_block).collect();
    for note in row.notes.as_array().into_iter().flatten() {
      if let Some(note) = note.as_str() {
        content.push(json!({ "type": "text", "text": format!("Note from ferricheck: {note}") }));
      }
    }
    let mut messages = row.messages.as_array().cloned().unwrap_or_default();
    messages.push(json!({ "role": "user", "content": content }));
    self
      .save(json!({ "messages": messages, "pending": [], "notes": [] }))
      .await?;
    if let Some(finish) = pending.iter().find(|call| call.name == "finish" && !call.is_error) {
      let summary = finish.input["summary"].as_str().unwrap_or_default();
      match (self.kind, finish.input["outcome"].as_str()) {
        (Kind::Author, Some("check_proposed")) if self.proposed_check().await? => {
          self.finish(Over::Succeeded, "completed", summary).await?;
        },
        (Kind::Author, Some("cannot")) => self.finish(Over::Failed, "impossible", summary).await?,
        (Kind::Author, _) => self.finish(Over::Failed, "incomplete", summary).await?,
        (Kind::Incident, _) => self.finish(Over::Succeeded, "completed", summary).await?,
        (Kind::Task, _) => match finish.input["verdict"].as_str() {
          Some("pass") => self.finish(Over::Succeeded, "completed", summary).await?,
          Some("needs_human") => self.finish(Over::Stopped, "needs_human", summary).await?,
          _ => self.finish(Over::Failed, "failed", summary).await?,
        },
      }
      return Ok(Next::Done);
    }
    Ok(Next::Continue)
  }

  /// Carries out the call at `at`, marked running first and done after.
  async fn call_tool(&mut self, row: &Row, pending: &mut [Pending], at: usize) -> anyhow::Result<()> {
    let interrupted = pending[at].state == "running";
    let result = if interrupted && !tools::repeatable(self.kind, &pending[at].name) {
      ToolResult::error(
        "This call was interrupted when the run moved to another server, and it may or may not have happened. \
         Read what it would have changed again before repeating it.",
      )
    } else {
      "running".clone_into(&mut pending[at].state);
      self.save(json!({ "pending": pending })).await?;
      let started = Instant::now();
      let call = pending[at].clone();
      let result = self.dispatch(row, &call).await;
      let result = match result {
        Ok(result) => result,
        Err(error) => ToolResult::error(format!("The tool failed: {error:#}")),
      };
      if call.name == "request_human" {
        let waited = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        self.save(json!({ "waitedMs": waited })).await?;
      }
      result
    };
    "done".clone_into(&mut pending[at].state);
    pending[at].content = brief(&result.text);
    pending[at].images = result.images;
    pending[at].is_error = result.is_error;
    self.save(json!({ "pending": pending })).await?;
    Ok(())
  }

  /// What a call does, past the gate.
  async fn dispatch(&mut self, row: &Row, call: &Pending) -> anyhow::Result<ToolResult> {
    let Some(class) = tools::class(self.kind, &call.name) else {
      return Ok(ToolResult::error(format!(
        "There is no tool called {} in this run; use the tools you were given.",
        call.name
      )));
    };
    match class {
      Class::Harness => self.harness(row, call).await,
      Class::Browser => self.browse(row, call).await,
      Class::Read | Class::Work | Class::Check | Class::Incident | Class::Customer => {
        let autonomy = Autonomy::parse(&row.autonomy);
        if matches!(class, Class::Check | Class::Incident | Class::Customer)
          && let Some(why) = self.silenced(row).await?
        {
          return Ok(ToolResult::error(why));
        }
        if matches!(call.name.as_str(), "create_check" | "update_check")
          && let Some(why) = untested(row, call)
        {
          return Ok(ToolResult::error(why));
        }
        match tools::gate(self.kind, autonomy, class) {
          Gate::Propose => self.propose(row, call, false).await,
          Gate::Run => {
            let changes = matches!(class, Class::Check | Class::Incident | Class::Customer);
            // Described before it happens, so a check's diff shows what it was.
            let described = if changes { Some(self.describe(call).await) } else { None };
            let mut result = self.mcp(&call.name, &call.input, Some(&call.id)).await?;
            let confirm = result
              .structured
              .as_ref()
              .and_then(|value| value["error"]["confirmation"]["token"].as_str().map(str::to_owned));
            if let Some(token) = confirm {
              // What the API holds for a confirmation waits for a person
              // unless the project lets the agent do everything.
              if autonomy != Autonomy::Full {
                return self.propose(row, call, false).await;
              }
              let mut input = call.input.clone();
              input["confirmation"] = Value::String(token);
              result = self.mcp(&call.name, &input, Some(&call.id)).await?;
            }
            self.remember(row, call, &result).await?;
            if let Some(described) = described.filter(|_| !result.is_error) {
              self.record_action(row, call, true, &result, described).await?;
            }
            Ok(result)
          },
        }
      },
    }
  }

  /// Why the agent takes no action on this incident's check now: it is
  /// muted or in a maintenance window.
  async fn silenced(&self, row: &Row) -> sqlx::Result<Option<String>> {
    let Some(check) = row.check_id.filter(|_| self.kind == Kind::Incident) else {
      return Ok(None);
    };
    let silenced = sqlx::query_scalar!(
      r#"SELECT (coalesce(c.muted_until > now(), false) OR EXISTS (
                SELECT 1 FROM maintenance_windows w
                WHERE w.org_id = c.org_id AND w.starts_at <= now() AND maintenance_active(w, now())
                  AND maintenance_covers(w, c.project_id, c.id, c.tags))) AS "silenced!"
         FROM checks c WHERE c.id = $1"#,
      check
    )
    .fetch_optional(&self.state.db)
    .await?
    .unwrap_or(false);
    Ok(silenced.then(|| {
      "The check is muted or in a maintenance window, so the agent takes no action on it now. Report what you \
       found and finish."
        .to_owned()
    }))
  }

  /// One of ferricheck's tools, through the project's MCP endpoint, with
  /// the call's own idempotency key where the tool takes one.
  async fn mcp(&self, name: &str, input: &Value, call: Option<&str>) -> anyhow::Result<ToolResult> {
    let mut arguments = match input {
      Value::Object(_) => input.clone(),
      _ => json!({}),
    };
    if let Some(call) = call
      && tools::takes_idempotency_key(name)
    {
      arguments["idempotency_key"] = Value::String(format!("agent-{}-{call}", self.id));
    }
    self
      .inproc()?
      .tool(&self.org_slug, &self.project_slug, name, &arguments)
      .await
  }

  /// Keeps what the gate needs to know later: the definitions tried and
  /// whether each passed.
  async fn remember(&self, row: &Row, call: &Pending, result: &ToolResult) -> anyhow::Result<()> {
    let mut memory = row.result.clone().unwrap_or_else(|| json!({}));
    let structured = result.structured.clone().unwrap_or(Value::Null);
    let job = structured["jobId"]
      .as_str()
      .or_else(|| structured["id"].as_str())
      .map(str::to_owned);
    match call.name.as_str() {
      "test_check" if !result.is_error => {
        if let Some(job) = job {
          memory["tests"][job] = json!({ "definition": call.input["definition"], "passed": false });
        }
      },
      "wait_for_job" | "get_job" => {
        let passed = structured["status"] == "done" && structured["result"]["status"] == "passed";
        if let Some(job) = job.filter(|job| passed && memory["tests"].get(job).is_some()) {
          memory["tests"][&job]["passed"] = json!(true);
          memory["lastPassedJob"] = json!(job);
        }
      },
      _ => return Ok(()),
    }
    self.save(json!({ "result": memory })).await?;
    Ok(())
  }

  /// Keeps a proposal for a person, and tells the model it was not done.
  async fn propose(&self, row: &Row, call: &Pending, _autonomous: bool) -> anyhow::Result<ToolResult> {
    let described = self.describe(call).await;
    let action = self
      .record_action(row, call, false, &ToolResult::default(), described)
      .await?;
    Ok(ToolResult::ok(format!(
      "Not carried out. It is proposed to the team as action {action} and waits for a person to approve it. Do not \
       call it again; carry on with the rest of the task, or finish."
    )))
  }

  /// An action of the run: proposed, or carried out on its own.
  async fn record_action(
    &self,
    row: &Row,
    call: &Pending,
    autonomous: bool,
    result: &ToolResult,
    (summary, diff): (String, Option<Value>),
  ) -> anyhow::Result<Uuid> {
    let tested = row
      .result
      .as_ref()
      .and_then(|memory| memory["lastPassedJob"].as_str().map(str::to_owned));
    let mut tx = self.state.db.begin().await?;
    let id = sqlx::query_scalar!(
      "INSERT INTO agent_actions (run_id, org_id, project_id, tool, input, summary, diff, status, autonomous, result)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
      self.id,
      self.org,
      self.project,
      call.name,
      call.input,
      summary,
      diff,
      if autonomous { "done" } else { "pending" },
      autonomous,
      json!({ "testedJob": tested, "outcome": result.structured }),
    )
    .fetch_one(&mut *tx)
    .await?;
    audit::write(
      &mut *tx,
      audit::Scope::Project {
        org: self.org,
        project: self.project,
      },
      audit::Actor {
        user: None,
        key: self.key,
        method: "agent",
        client: None,
      },
      if autonomous {
        "agent_action.done"
      } else {
        "agent_action.proposed"
      },
      id,
      json!({ "runId": self.id, "tool": call.name, "summary": summary }),
    )
    .await?;
    publish(
      &mut *tx,
      self.org,
      Some(self.project),
      EventKind::AgentRunUpdated,
      json!({ "agentRunId": self.id, "actionId": id }),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
  }

  /// A line saying what an action does, and for a check the definition
  /// before and after.
  async fn describe(&self, call: &Pending) -> (String, Option<Value>) {
    let input = &call.input;
    match call.name.as_str() {
      "create_check" => (
        format!(
          "Create the check {}",
          input["check"]["name"].as_str().unwrap_or("(unnamed)")
        ),
        Some(json!({ "before": null, "after": input["check"] })),
      ),
      "update_check" => {
        let id = input["id"].as_str().unwrap_or_default();
        let before = match self.mcp("get_check", &json!({ "id": id }), None).await {
          Ok(result) => result.structured.map_or(Value::Null, |found| found["check"].clone()),
          Err(_) => Value::Null,
        };
        let mut was = json!({});
        let mut will = json!({});
        for (field, value) in input.as_object().into_iter().flatten() {
          if matches!(field.as_str(), "id" | "version" | "idempotency_key") {
            continue;
          }
          if field == "config" {
            for (key, value) in value.as_object().into_iter().flatten() {
              was["config"][key] = before["config"][key].clone();
              will["config"][key] = value.clone();
            }
          } else {
            let camel = camel(field);
            was[&camel] = before[&camel].clone();
            will[&camel] = value.clone();
          }
        }
        (
          format!("Change the check {}", before["name"].as_str().unwrap_or(id)),
          Some(json!({ "before": was, "after": will })),
        )
      },
      "resolve_incident" => (
        format!(
          "Resolve the incident ({})",
          input["resolution"].as_str().unwrap_or("resolved")
        ),
        None,
      ),
      "update_incident" if input.get("parent_id").is_some() => (
        format!(
          "Attach the incident to {}",
          input["parent_id"].as_str().unwrap_or_default()
        ),
        None,
      ),
      "update_incident" => ("Update the incident".to_owned(), None),
      "acknowledge_incident" => ("Acknowledge the incident".to_owned(), None),
      "write_postmortem" => ("Write the postmortem".to_owned(), None),
      "publish_incident" => (
        format!(
          "Publish to the status page {}: {}",
          input["page"].as_str().unwrap_or_default(),
          input["title"].as_str().unwrap_or_default()
        ),
        None,
      ),
      "post_status_update" => ("Post an update on the status page".to_owned(), None),
      other => (format!("Call {other}"), None),
    }
  }

  async fn harness(&mut self, row: &Row, call: &Pending) -> anyhow::Result<ToolResult> {
    match call.name.as_str() {
      "finish" if self.kind == Kind::Task => match validate_task_finish(&call.input, self.output_schema.as_ref()) {
        Ok(task_result) => {
          self.save(json!({ "result": task_result })).await?;
          Ok(ToolResult::ok("Finishing."))
        },
        Err(reason) => Ok(ToolResult::error(format!(
          "finish rejected: {reason}. Fix your arguments and call finish again."
        ))),
      },
      "finish" => Ok(ToolResult::ok("Finishing.")),
      "fill_secret" => self.fill_secret(row, call).await,
      "recent_changes" => self.recent_changes(row).await,
      "report_findings" => self.report_findings(row, call).await,
      other => Ok(ToolResult::error(format!("There is no tool called {other}."))),
    }
  }

  /// The browser, opened the first time the run asks for it.
  async fn browse(&mut self, row: &Row, call: &Pending) -> anyhow::Result<ToolResult> {
    let command_body = tools::session_command(&call.name, &call.input);
    let ferridriver_call = if command_body.is_none() {
      tools::browser_call(&call.name, &call.input)
    } else {
      None
    };
    if command_body.is_none() && ferridriver_call.is_none() {
      return Ok(ToolResult::error(format!("There is no tool called {}.", call.name)));
    }
    let session_id = if let Some(id) = self.session_id.or(row.session_id) {
      if self.browser.is_none() {
        self.browser = Some(Browser::new(&self.org_slug, &self.project_slug, id));
      }
      self.session_id = Some(id);
      id
    } else {
      match self.open_browser(row, None).await {
        Ok(id) => id,
        Err(why) => return Ok(ToolResult::error(why)),
      }
    };
    let inproc = self.inproc()?.clone();
    if let Some(body) = command_body {
      let answer = inproc
        .call(
          Method::POST,
          &format!(
            "/api/v1/orgs/{}/projects/{}/sessions/{session_id}/command",
            self.org_slug, self.project_slug
          ),
          Some(&body),
          &[],
        )
        .await?;
      if !answer.status.is_success() {
        return Ok(ToolResult::error(answer.error()));
      }
      return Ok(ToolResult {
        text: answer.body.to_string(),
        images: Vec::new(),
        structured: Some(answer.body),
        is_error: false,
      });
    }
    let Some((tool, arguments)) = ferridriver_call else {
      return Ok(ToolResult::error(format!("There is no tool called {}.", call.name)));
    };
    let browser = self.browser.as_mut().ok_or_else(|| anyhow::anyhow!("no browser"))?;
    browser.tool(&inproc, tool, arguments).await
  }

  /// Opens the run's browser session at its location.
  async fn open_browser(&mut self, row: &Row, url: Option<&str>) -> Result<Uuid, String> {
    let Some(location) = row.location_id else {
      return Err("this run has no location to open a browser at".to_owned());
    };
    let session = open_session(
      &self.state,
      self.inproc().map_err(|error| error.to_string())?,
      (&self.org_slug, &self.project_slug),
      (location, url, row.max_seconds),
      self.tunnel_id,
      &self.session_options,
    )
    .await
    .map_err(|refused| refused.message)?;
    sqlx::query!("UPDATE agent_runs SET session_id = $2 WHERE id = $1", self.id, session)
      .execute(&self.state.db)
      .await
      .map_err(|error| error.to_string())?;
    self.session_id = Some(session);
    self.browser = Some(Browser::new(&self.org_slug, &self.project_slug, session));
    Ok(session)
  }

  /// Has the runner type a variable into the field: the value goes from
  /// the session's job into the page and nowhere else.
  async fn fill_secret(&mut self, row: &Row, call: &Pending) -> anyhow::Result<ToolResult> {
    let name = call.input["name"].as_str().unwrap_or_default();
    let selector = call.input["selector"].as_str().unwrap_or_default();
    if !row.credentials.iter().any(|allowed| allowed == name) {
      return Ok(ToolResult::error(format!(
        "{name} is not one of the variables this run may type; it may type {}",
        if row.credentials.is_empty() {
          "none".to_owned()
        } else {
          row.credentials.join(", ")
        }
      )));
    }
    let Some(host) = self.site(row).await? else {
      return Ok(ToolResult::error("this run has no site to type a credential on"));
    };
    let Some(session) = row.session_id else {
      return Ok(ToolResult::error("open the page first with browser_navigate"));
    };
    let inproc = self.inproc()?.clone();
    let browser = self.browser.as_mut().ok_or_else(|| anyhow::anyhow!("no browser"))?;
    let focused = browser
      .tool(
        &inproc,
        "run_script",
        json!({ "source": "const field = page.locator(args[0]); await field.fill(''); await field.focus(); return true;",
                "args": [selector] }),
      )
      .await?;
    if focused.is_error {
      return Ok(ToolResult::error(format!(
        "Could not focus {selector}: {}",
        focused.text
      )));
    }
    match crate::api::sessions::fill_secret(&self.state, (self.org, self.project, session), name, &host).await {
      Ok(()) => Ok(ToolResult::ok(format!("Typed {name} into {selector}."))),
      Err(why) => Ok(ToolResult::error(format!("{name} was not typed: {why}"))),
    }
  }

  /// The site a credential may be typed on: the author run's start URL's,
  /// or the incident's check's.
  async fn site(&self, row: &Row) -> sqlx::Result<Option<String>> {
    let url = match (&row.url, row.check_id) {
      (Some(url), _) => Some(url.clone()),
      (None, Some(check)) => sqlx::query_scalar!(
        r#"SELECT coalesce(config->>'url', substring(config->>'script' FROM 'https?://[^''"`\s)]+')) AS "url"
           FROM checks WHERE id = $1"#,
        check
      )
      .fetch_optional(&self.state.db)
      .await?
      .flatten(),
      (None, None) => None,
    };
    Ok(
      url
        .and_then(|url| url::Url::parse(&url).ok())
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase)),
    )
  }

  async fn recent_changes(&self, row: &Row) -> anyhow::Result<ToolResult> {
    let versions = match row.check_id {
      Some(check) => {
        sqlx::query_scalar!(
          r#"SELECT coalesce(jsonb_agg(jsonb_build_object('version', v.version, 'at', v.created_at,
                    'by', coalesce(u.name, k.name), 'definition', v.definition) ORDER BY v.version DESC), '[]')
                  AS "list!"
           FROM check_versions v LEFT JOIN users u ON u.id = v.actor_user LEFT JOIN api_keys k ON k.id = v.actor_key
           WHERE v.check_id = $1 AND v.created_at > now() - interval '14 days'"#,
          check
        )
        .fetch_one(&self.state.db)
        .await?
      },
      None => json!([]),
    };
    let deploys = sqlx::query_scalar!(
      r#"SELECT coalesce(jsonb_agg(jsonb_build_object('action', a.action, 'at', a.created_at,
                  'by', coalesce(a.actor_name, a.actor_key_name), 'data', a.data) ORDER BY a.id DESC), '[]') AS "list!"
         FROM audit_log a
         WHERE a.project_id = $1 AND a.created_at > now() - interval '7 days'
           AND (a.action LIKE 'deploy.%' OR a.action IN ('check.updated', 'check.created', 'check.deleted'))"#,
      self.project
    )
    .fetch_one(&self.state.db)
    .await?;
    let change_events = crate::ai::recent_change_events(&self.state.db, self.org, self.project).await;
    Ok(ToolResult::ok(format_recent_changes_payload(
      &versions,
      &deploys,
      &change_events,
    )))
  }

  /// The findings go on the incident's timeline as the agent's comment.
  async fn report_findings(&self, row: &Row, call: &Pending) -> anyhow::Result<ToolResult> {
    let Some(incident) = row.incident_id else {
      return Ok(ToolResult::error("this run has no incident"));
    };
    let input = &call.input;
    let confidence = input["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    let category = input["category"].as_str().unwrap_or("unknown");
    let body = format!(
      "Agent findings ({}, confidence {:.0}%)\n\n{}\n\nFailed step: {}\nEvidence: {}",
      category.replace('_', " "),
      confidence * 100.0,
      input["summary"].as_str().unwrap_or_default(),
      input["failed_step"].as_str().unwrap_or("not named"),
      input["evidence"].as_str().unwrap_or_default(),
    );
    let posted = self
      .mcp(
        "comment_on_incident",
        &json!({ "id": incident.to_string(), "body": body }),
        Some(&call.id),
      )
      .await?;
    if posted.is_error {
      return Ok(posted);
    }
    let mut memory = row.result.clone().unwrap_or_else(|| json!({}));
    memory["findings"] = json!({ "category": category, "confidence": confidence,
                                 "failedStep": input["failed_step"], "evidence": input["evidence"],
                                 "summary": input["summary"] });
    self.save(json!({ "result": memory })).await?;
    Ok(ToolResult::ok("Posted on the incident's timeline."))
  }

  /// Ends the run: its row, its browser, its key once no proposal waits,
  /// the audit entry naming the run.
  async fn finish(&self, over: Over, reason: &str, summary: &str) -> anyhow::Result<()> {
    if let (Some(inproc), Ok(Some(session))) = (
      &self.inproc,
      sqlx::query_scalar!("SELECT session_id FROM agent_runs WHERE id = $1", self.id)
        .fetch_one(&self.state.db)
        .await,
    ) {
      let _ = inproc
        .call(
          Method::POST,
          &format!(
            "/api/v1/orgs/{}/projects/{}/sessions/{session}/end",
            self.org_slug, self.project_slug
          ),
          None,
          &[],
        )
        .await;
    }
    let mut tx = self.state.db.begin().await?;
    let ended = sqlx::query_scalar!(
      "UPDATE agent_runs SET status = $2, stop_reason = $3, summary = $4, finished_at = now(), updated_at = now(),
              lease_until = NULL, lease_holder = NULL
       WHERE id = $1 AND status IN ('queued', 'running', 'paused') RETURNING id",
      self.id,
      over.as_str(),
      reason,
      ferricheck_core::text::clip(summary, 4000),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if ended.is_none() {
      return Ok(());
    }
    audit::write(
      &mut *tx,
      audit::Scope::Project {
        org: self.org,
        project: self.project,
      },
      audit::Actor {
        user: None,
        key: self.key,
        method: "agent",
        client: None,
      },
      "agent_run.finished",
      self.id,
      json!({ "status": over.as_str(), "reason": reason }),
    )
    .await?;
    super::settle_key(&mut tx, self.id).await?;
    publish(
      &mut *tx,
      self.org,
      Some(self.project),
      EventKind::AgentRunUpdated,
      json!({ "agentRunId": self.id, "status": over.as_str() }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
  }
}

fn format_recent_changes_payload(
  versions: &Value,
  deploys: &Value,
  change_events: &[crate::ai::RecentChangeEvent],
) -> String {
  let mut payload = json!({
    "checkVersions": versions,
    "projectChanges": deploys,
    "changeEvents": change_events,
  });
  crate::ai::scrub(&mut payload);
  payload.to_string()
}

/// Whether a check the call saves was tried: a definition must have passed
/// a test before the run may save it or propose it.
fn untested(row: &Row, call: &Pending) -> Option<String> {
  let config = match call.name.as_str() {
    "create_check" => &call.input["check"]["config"],
    _ => &call.input["config"],
  };
  let script = config["script"].as_str()?;
  let style = config["style"].as_str().unwrap_or("test");
  let passed = row
    .result
    .as_ref()
    .and_then(|memory| memory["tests"].as_object())
    .into_iter()
    .flatten()
    .any(|(_, test)| {
      test["passed"] == true
        && test["definition"]["config"]["script"].as_str() == Some(script)
        && test["definition"]["config"]["style"].as_str().unwrap_or("test") == style
    });
  (!passed).then(|| {
    "Run this exact script and style with test_check and wait_for_job until it passes first; only a script that \
     passed is saved or proposed."
      .to_owned()
  })
}

/// Snake case to camel case, for a check's fields as the API answers them.
fn camel(field: &str) -> String {
  let mut out = String::new();
  let mut upper = false;
  for c in field.chars() {
    if c == '_' {
      upper = true;
    } else if upper {
      out.extend(c.to_uppercase());
      upper = false;
    } else {
      out.push(c);
    }
  }
  out
}

/// Formats a completed tool call as an Anthropic `tool_result` block.
/// Plain-text results keep `"content"` as a string; results carrying inline
/// images (e.g. `browser_screenshot`) emit a multimodal content block array.
fn tool_result_block(call: &Pending) -> Value {
  if call.images.is_empty() {
    return json!({
      "type": "tool_result",
      "tool_use_id": call.id,
      "content": call.content,
      "is_error": call.is_error,
    });
  }
  let mut blocks = Vec::with_capacity(call.images.len() + 1);
  let text = if call.content.is_empty() {
    "Screenshot captured."
  } else {
    call.content.as_str()
  };
  blocks.push(json!({ "type": "text", "text": text }));
  for (media_type, data) in &call.images {
    blocks.push(json!({
      "type": "image",
      "source": {
        "type": "base64",
        "media_type": media_type,
        "data": data,
      }
    }));
  }
  json!({
    "type": "tool_result",
    "tool_use_id": call.id,
    "content": blocks,
    "is_error": call.is_error,
  })
}

/// A tool result as the model reads it, cut where it is very long.
fn brief(text: &str) -> String {
  if text.chars().count() <= MAX_RESULT_CHARS {
    return text.to_owned();
  }
  let kept: String = text.chars().take(MAX_RESULT_CHARS).collect();
  format!("{kept}\n... cut here: the rest is long. Narrow what you read (browser_search_page, a smaller page).")
}

/// Opens a run's browser: an `mcp` session at `location`, as the run's key,
/// on Chromium, for the run's time with room to spare.
/// Which of the run's budgets it has reached, if any, and the sentence
/// that says so.
fn over_budget(row: &Row) -> Option<(&'static str, String)> {
  if row.turns >= row.max_turns {
    return Some((
      "turns",
      format!("Stopped at the run's budget of {} model turns.", row.max_turns),
    ));
  }
  let elapsed = row
    .started_at
    .map_or(0, |started| (Utc::now() - started).num_milliseconds())
    - row.waited_ms;
  if elapsed >= i64::from(row.max_seconds) * 1000 {
    return Some((
      "minutes",
      format!("Stopped at the run's budget of {} minutes.", row.max_seconds / 60),
    ));
  }
  (row.spent_micros >= row.max_micros).then(|| {
    (
      "dollars",
      format!(
        "Stopped at the run's budget of {}.{:02} USD of model cost.",
        row.max_micros / 1_000_000,
        row.max_micros / 10_000 % 100
      ),
    )
  })
}

fn serialized_chars(value: &Value) -> usize {
  serde_json::to_string(value).map_or(0, |text| text.chars().count())
}

/// Replaces bulky older `browser_snapshot` and `browser_screenshot` tool-result
/// payloads with a compact tombstone once `messages` exceeds `char_budget`,
/// while always preserving the most recent `keep_recent_tool_results` tool
/// results, all error results, and exact `tool_use` / `tool_result` pairing.
fn compact_old_snapshots(messages: &mut [Value], keep_recent_tool_results: usize, char_budget: usize) {
  let mut total_chars: usize = messages.iter().map(serialized_chars).sum();
  if total_chars <= char_budget {
    return;
  }

  let mut tool_use_names: HashMap<String, String> = HashMap::new();
  let mut tool_result_positions: Vec<(usize, usize)> = Vec::new();
  for (msg_idx, msg) in messages.iter().enumerate() {
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
      continue;
    };
    match msg.get("role").and_then(Value::as_str) {
      Some("assistant") => {
        for block in blocks {
          if block.get("type").and_then(Value::as_str) == Some("tool_use")
            && let (Some(id), Some(name)) = (
              block.get("id").and_then(Value::as_str),
              block.get("name").and_then(Value::as_str),
            )
          {
            tool_use_names.insert(id.to_owned(), name.to_owned());
          }
        }
      },
      Some("user") => {
        for (block_idx, block) in blocks.iter().enumerate() {
          if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            tool_result_positions.push((msg_idx, block_idx));
          }
        }
      },
      _ => {},
    }
  }

  let compactable_count = tool_result_positions.len().saturating_sub(keep_recent_tool_results);
  let tombstone_chars = serialized_chars(&Value::String(COMPACTED_SNAPSHOT_TOMBSTONE.to_owned()));

  for &(msg_idx, block_idx) in &tool_result_positions[..compactable_count] {
    if total_chars <= char_budget {
      break;
    }
    let Some(block) = messages
      .get_mut(msg_idx)
      .and_then(|msg| msg.get_mut("content"))
      .and_then(Value::as_array_mut)
      .and_then(|blocks| blocks.get_mut(block_idx))
    else {
      continue;
    };
    if block.get("is_error").and_then(Value::as_bool) == Some(true) {
      continue;
    }
    let Some(tool_name) = block
      .get("tool_use_id")
      .and_then(Value::as_str)
      .and_then(|id| tool_use_names.get(id))
      .map(String::as_str)
    else {
      continue;
    };
    if !matches!(tool_name, "browser_snapshot" | "browser_screenshot") {
      continue;
    }
    let Some(content) = block.get_mut("content") else {
      continue;
    };
    if content.as_str() == Some(COMPACTED_SNAPSHOT_TOMBSTONE) {
      continue;
    }
    let before = serialized_chars(content);
    if before <= tombstone_chars && !content.is_array() {
      continue;
    }
    *content = Value::String(COMPACTED_SNAPSHOT_TOMBSTONE.to_owned());
    total_chars = total_chars.saturating_sub(before.saturating_sub(tombstone_chars));
  }
}

/// One turn's request. The system prompt and the conversation so far are
/// cached; old tool results are cleared once the conversation grows, all
/// but those that carry the run's findings and the check it proposes.
fn request(row: &Row, effort: Effort, provider: Provider) -> Value {
  let mut messages = row.messages.as_array().cloned().unwrap_or_default();
  let char_budget = match provider {
    Provider::Anthropic => ANTHROPIC_SAFETY_CHAR_BUDGET,
    Provider::OpenAi | Provider::Bedrock => NON_ANTHROPIC_COMPACT_CHAR_BUDGET,
  };
  compact_old_snapshots(&mut messages, KEEP_RECENT_TOOL_RESULTS, char_budget);
  json!({
    "model": row.model,
    "max_tokens": MAX_TOKENS,
    "system": [{ "type": "text", "text": row.system, "cache_control": { "type": "ephemeral" } }],
    "tools": row.tools,
    "messages": messages,
    "cache_control": { "type": "ephemeral" },
    "output_config": { "effort": effort },
    "context_management": { "edits": [{
      "type": "clear_tool_uses_20250919",
      "trigger": { "type": "input_tokens", "value": 50_000 },
      "keep": { "type": "tool_uses", "value": 6 },
      "clear_at_least": { "type": "input_tokens", "value": 20_000 },
      "exclude_tools": ["report_findings", "finish", "create_check", "update_check"],
    }] },
  })
}

fn author_brief(row: &Row, tunnel_id: Option<Uuid>) -> String {
  let credentials = if row.credentials.is_empty() {
    "none were given".to_owned()
  } else {
    row.credentials.join(", ")
  };
  let tunnel = tunnel_id.map_or_else(String::new, |id| {
    format!("\nTunnel id (pass as tunnel_id in test_check and tunnelId in create_check): {id}")
  });
  format!(
    "Goal: {}\nStart URL: {}\nLocation id for test_check: {}{tunnel}\nBrowser session id for request_human: \
     {}\nVariables you may type with fill_secret: {credentials}\n\nThe browser is open on the start URL. Write the \
     check.",
    row.goal.as_deref().unwrap_or_default(),
    row.url.as_deref().unwrap_or_default(),
    row
      .location_id
      .map_or_else(|| "none".to_owned(), |location| location.to_string()),
    row
      .session_id
      .map_or_else(|| "none".to_owned(), |session| session.to_string()),
  )
}

fn task_brief(row: &Row, tunnel_id: Option<Uuid>, output_schema: Option<&Value>) -> String {
  let credentials = if row.credentials.is_empty() {
    "none were given".to_owned()
  } else {
    row.credentials.join(", ")
  };
  let tunnel = tunnel_id.map_or_else(String::new, |id| format!("\nTunnel id: {id}"));
  let schema_section = output_schema.map_or_else(String::new, |schema| {
    let rendered = serde_json::to_string_pretty(schema).unwrap_or_else(|_| schema.to_string());
    format!(
      "\n\nOutput JSON Schema (your `finish` call's `data` field MUST match this schema):\n```json\n{rendered}\n```"
    )
  });
  format!(
    "Goal: {}\nStart URL: {}{tunnel}\nBrowser session id for request_human: {}\nVariables you may type with \
     fill_secret: {credentials}{schema_section}\n\nThe browser is open on the start URL. Complete the goal and call \
     finish.",
    row.goal.as_deref().unwrap_or_default(),
    row.url.as_deref().unwrap_or_default(),
    row
      .session_id
      .map_or_else(|| "none".to_owned(), |session| session.to_string()),
  )
}

/// Validates the `finish` tool input for a `Kind::Task` run and builds the
/// persisted `{ verdict, summary, data }` result object.
fn validate_task_finish(input: &Value, output_schema: Option<&Value>) -> Result<Value, String> {
  let verdict = input["verdict"]
    .as_str()
    .filter(|v| matches!(*v, "pass" | "fail" | "needs_human"))
    .ok_or_else(|| "verdict must be one of 'pass', 'fail', or 'needs_human'".to_owned())?;
  let summary = input["summary"]
    .as_str()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .ok_or_else(|| "summary must be a non-empty string".to_owned())?;
  let data = input.get("data").cloned().unwrap_or(Value::Null);
  if let Some(schema) = output_schema
    && (verdict == "pass" || !data.is_null())
  {
    super::validate_output_data(schema, &data).map_err(|err| format!("data failed output_schema validation: {err}"))?;
  }
  Ok(json!({
    "verdict": verdict,
    "summary": summary,
    "data": data,
  }))
}

fn build_session_body(
  location: Uuid,
  url: Option<&str>,
  max_seconds: u32,
  idle: u32,
  tunnel_id: Option<Uuid>,
  options: &super::AgentSessionOptions,
) -> Value {
  let host = url
    .and_then(|url| url::Url::parse(url).ok())
    .and_then(|url| url.host_str().map(str::to_owned))
    .unwrap_or_else(|| "agent".to_owned());
  let mut body = json!({
    "locationId": location,
    "kind": "mcp",
    "browser": options.browser.unwrap_or_default().as_str(),
    "url": url,
    "name": format!("Agent: {host}"),
    "maxSeconds": max_seconds,
    "idleSeconds": idle,
  });
  if let Some(tunnel_id) = tunnel_id {
    body["tunnelId"] = json!(tunnel_id);
  }
  if let Some(device) = &options.device {
    body["device"] = json!(device);
  }
  if let Some(viewport) = options.viewport {
    body["viewport"] = json!(viewport);
  }
  if let Some(color_scheme) = options.color_scheme {
    body["colorScheme"] = json!(color_scheme);
  }
  if let Some(locale) = &options.locale {
    body["locale"] = json!(locale);
  }
  if let Some(timezone) = &options.timezone {
    body["timezone"] = json!(timezone);
  }
  if let Some(geolocation) = options.geolocation {
    body["geolocation"] = json!(geolocation);
  }
  if !options.extra_headers.is_empty() {
    body["extraHeaders"] = json!(&options.extra_headers);
  }
  if let Some(profile) = &options.profile {
    body["profile"] = json!(profile);
  }
  if options.profile_read_only {
    body["profileReadOnly"] = json!(true);
  }
  if let Some(proxy) = &options.proxy {
    body["proxy"] = json!(proxy);
  }
  if let Some(navigation_policy) = &options.navigation_policy {
    body["navigationPolicy"] = json!(navigation_policy);
  }
  if options.enable_webmcp {
    body["enableWebmcp"] = json!(true);
  }
  body
}

pub(super) async fn open_session(
  state: &AppState,
  inproc: &Inproc,
  (org, project): (&str, &str),
  (location, url, seconds): (Uuid, Option<&str>, i32),
  tunnel_id: Option<Uuid>,
  options: &super::AgentSessionOptions,
) -> Result<Uuid, Refused> {
  let longest = sqlx::query_scalar!(
    r#"SELECT coalesce(b.plan, 'free') AS "plan!"
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.slug = $1"#,
    org
  )
  .fetch_one(&state.db)
  .await
  .map_or(3600, |plan| state.effective_limits(&plan).max_session_seconds);
  let max_seconds = u32::try_from(seconds).unwrap_or(1800).saturating_add(300).min(longest);
  let idle = 600.min(max_seconds.saturating_sub(1)).max(1);
  let body = build_session_body(location, url, max_seconds, idle, tunnel_id, options);
  let answer = inproc
    .call(
      Method::POST,
      &format!("/api/v1/orgs/{org}/projects/{project}/sessions"),
      Some(&body),
      &[],
    )
    .await
    .map_err(|error| Refused {
      status: 500,
      code: "internal".to_owned(),
      message: error.to_string(),
    })?;
  if !answer.status.is_success() {
    return Err(Refused {
      status: answer.status.as_u16(),
      code: answer.body["error"]["code"]
        .as_str()
        .unwrap_or("unavailable")
        .to_owned(),
      message: format!("the browser could not open: {}", answer.error()),
    });
  }
  answer.body["id"]
    .as_str()
    .and_then(|id| id.parse().ok())
    .ok_or_else(|| Refused {
      status: 500,
      code: "internal".to_owned(),
      message: "the browser could not open".to_owned(),
    })
}

/// Why a run's browser did not open, as the sessions API answered.
#[derive(Debug)]
pub struct Refused {
  pub status: u16,
  pub code: String,
  pub message: String,
}

/// Carries out an approved proposal with the run's key, whether or not the
/// run is still going.
pub(super) async fn carry_out(
  state: &AppState,
  (run, action): (Uuid, Uuid),
  (org, project): (&str, &str),
  tool: &str,
  input: &Value,
) -> anyhow::Result<ToolResult> {
  let key = super::key_of(&state.db, run)
    .await?
    .ok_or_else(|| anyhow::anyhow!("the run's key is gone"))?;
  let app = state
    .routes()
    .ok_or_else(|| anyhow::anyhow!("the server has no routes to call"))?;
  let mut arguments = input.clone();
  if tools::takes_idempotency_key(tool) {
    arguments["idempotency_key"] = Value::String(format!("agent-action-{action}"));
  }
  Inproc::new(app, key).tool(org, project, tool, &arguments).await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn long_results_are_cut_with_a_note() {
    let long = "a".repeat(MAX_RESULT_CHARS + 10);
    let cut = brief(&long);
    assert!(cut.len() < long.len() + 200);
    assert!(cut.ends_with("(browser_search_page, a smaller page)."));
    assert_eq!(brief("short"), "short");
    assert_eq!(camel("interval_seconds"), "intervalSeconds");
  }

  #[test]
  fn formats_plain_and_multimodal_tool_results() {
    let plain = Pending {
      id: "call_1".to_owned(),
      name: "browser_snapshot".to_owned(),
      input: json!({}),
      state: "done".to_owned(),
      content: "button 'Sign in'".to_owned(),
      images: Vec::new(),
      is_error: false,
    };
    assert_eq!(
      tool_result_block(&plain),
      json!({
        "type": "tool_result",
        "tool_use_id": "call_1",
        "content": "button 'Sign in'",
        "is_error": false,
      })
    );

    let shot = Pending {
      id: "call_2".to_owned(),
      name: "browser_screenshot".to_owned(),
      input: json!({ "format": "png" }),
      state: "done".to_owned(),
      content: String::new(),
      images: vec![("image/png".to_owned(), "iVBORw==".to_owned())],
      is_error: false,
    };
    assert_eq!(
      tool_result_block(&shot),
      json!({
        "type": "tool_result",
        "tool_use_id": "call_2",
        "content": [
          { "type": "text", "text": "Screenshot captured." },
          {
            "type": "image",
            "source": {
              "type": "base64",
              "media_type": "image/png",
              "data": "iVBORw=="
            }
          }
        ],
        "is_error": false,
      })
    );
  }

  fn dummy_row(result: Option<Value>) -> Row {
    Row {
      status: "running".to_owned(),
      autonomy: "suggest".to_owned(),
      model: "claude".to_owned(),
      goal: Some("verify checkout".to_owned()),
      url: Some("https://shop.example.com".to_owned()),
      location_id: Some(Uuid::nil()),
      credentials: Vec::new(),
      incident_id: None,
      check_id: None,
      session_id: Some(Uuid::nil()),
      turns: 0,
      max_turns: 40,
      max_seconds: 600,
      max_micros: 500_000,
      spent_micros: 0,
      waited_ms: 0,
      started_at: None,
      system: None,
      tools: None,
      messages: json!([]),
      pending: json!([]),
      notes: json!([]),
      result,
      cancel_requested: false,
      paused: false,
    }
  }

  #[test]
  fn untested_checks_both_script_and_style() {
    let feature = "Feature: Login\n  Scenario: Sign in\n    Given I open https://example.com";
    let row = dummy_row(Some(json!({
      "tests": {
        "job_1": {
          "passed": true,
          "definition": { "kind": "browser", "config": { "script": feature } }
        }
      }
    })));
    let make_call = |tool: &str, config: Value| Pending {
      id: "call_1".to_owned(),
      name: tool.to_owned(),
      input: if tool == "create_check" {
        json!({ "check": { "config": config } })
      } else {
        json!({ "config": config })
      },
      state: "pending".to_owned(),
      content: String::new(),
      images: Vec::new(),
      is_error: false,
    };

    // Omitted style defaults to "test", matching the tested definition.
    assert!(untested(&row, &make_call("create_check", json!({ "script": feature }))).is_none());
    assert!(
      untested(
        &row,
        &make_call("create_check", json!({ "script": feature, "style": "test" }))
      )
      .is_none()
    );
    // Changing style to "bdd" without testing "bdd" must be rejected.
    assert!(
      untested(
        &row,
        &make_call("create_check", json!({ "script": feature, "style": "bdd" }))
      )
      .is_some()
    );
    assert!(
      untested(
        &row,
        &make_call("update_check", json!({ "script": feature, "style": "script" }))
      )
      .is_some()
    );

    let bdd_row = dummy_row(Some(json!({
      "tests": {
        "job_2": {
          "passed": true,
          "definition": { "kind": "browser", "config": { "script": feature, "style": "bdd" } }
        }
      }
    })));
    assert!(
      untested(
        &bdd_row,
        &make_call("create_check", json!({ "script": feature, "style": "bdd" }))
      )
      .is_none()
    );
    assert!(untested(&bdd_row, &make_call("create_check", json!({ "script": feature }))).is_some());
  }

  #[test]
  fn author_brief_mentions_tunnel_id_when_present() {
    let row = dummy_row(None);
    assert!(!author_brief(&row, None).contains("Tunnel id"));
    let tunnel = Uuid::now_v7();
    let brief = author_brief(&row, Some(tunnel));
    assert!(brief.contains(&tunnel.to_string()));
    assert!(brief.contains("tunnel_id"));
    assert!(brief.contains("tunnelId"));
  }

  #[test]
  fn recent_changes_payload_scrubs_secrets_in_versions_deploys_and_change_events() {
    let now = Utc::now();
    let event = crate::ai::RecentChangeEvent {
      kind: "deploy".to_owned(),
      title: "Release v42".to_owned(),
      version: Some("v42".to_owned()),
      environment: Some("prod".to_owned()),
      commit_sha: Some("abc1234".to_owned()),
      url: None,
      source: "api".to_owned(),
      summary: crate::ai::change_event_summary(&json!({
        "apiKey": "sk_live_meta_secret",
        "token": "tok_meta_secret",
        "secret": "sec_meta_secret",
        "password": "pw_meta_secret",
        "release": "v42"
      })),
      occurred_at: now,
      created_at: now,
    };
    let rendered = format_recent_changes_payload(
      &json!([{ "version": 1, "definition": { "basicAuth": { "username": "ops", "password": "version_pw_secret" } } }]),
      &json!([{ "action": "deploy.completed", "data": { "apiKey": "deploy_key_secret", "token": "deploy_tok_secret" } }]),
      &[event],
    );
    for secret in [
      "sk_live_meta_secret",
      "tok_meta_secret",
      "sec_meta_secret",
      "pw_meta_secret",
      "version_pw_secret",
      "deploy_key_secret",
      "deploy_tok_secret",
    ] {
      assert!(
        !rendered.contains(secret),
        "{secret} leaked in recent_changes: {rendered}"
      );
    }
    assert!(rendered.contains("Release v42"), "{rendered}");
    assert!(rendered.contains("[redacted]"), "{rendered}");
  }

  fn tool_turn(id: &str, name: &str, result_content: &Value, is_error: bool) -> [Value; 2] {
    [
      json!({
        "role": "assistant",
        "content": [{ "type": "tool_use", "id": id, "name": name, "input": {} }],
      }),
      json!({
        "role": "user",
        "content": [{
          "type": "tool_result",
          "tool_use_id": id,
          "content": result_content,
          "is_error": is_error,
        }],
      }),
    ]
  }

  #[test]
  fn compact_old_snapshots_compacts_old_bulky_snapshots_and_preserves_recent_and_pairing() {
    let bulky = "x".repeat(600);
    let mut messages = vec![json!({ "role": "user", "content": [{ "type": "text", "text": "start" }] })];
    // 1: old snapshot (should be compacted)
    messages.extend(tool_turn("call_1", "browser_snapshot", &json!(bulky), false));
    // 2: old multimodal screenshot (should be compacted)
    messages.extend(tool_turn(
      "call_2",
      "browser_screenshot",
      &json!([
        { "type": "text", "text": "Screenshot captured." },
        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "A".repeat(800) } }
      ]),
      false,
    ));
    // 3: old non-snapshot tool result (must NOT be compacted)
    messages.extend(tool_turn("call_3", "get_check", &json!("y".repeat(600)), false));
    // 4: old error snapshot (must NOT be compacted)
    messages.extend(tool_turn(
      "call_4",
      "browser_snapshot",
      &json!("err ".repeat(200)),
      true,
    ));
    // 5-8: 4 most recent tool results (must ALL be preserved verbatim)
    messages.extend(tool_turn(
      "call_5",
      "browser_snapshot",
      &json!("recent-5 ".repeat(80)),
      false,
    ));
    messages.extend(tool_turn("call_6", "browser_run_script", &json!("ok"), false));
    messages.extend(tool_turn(
      "call_7",
      "browser_screenshot",
      &json!([{ "type": "text", "text": "recent-7" }]),
      false,
    ));
    messages.extend(tool_turn(
      "call_8",
      "browser_snapshot",
      &json!("recent-8 ".repeat(80)),
      false,
    ));

    // Under budget: nothing changes.
    let mut untouched = messages.clone();
    compact_old_snapshots(&mut untouched, 4, 1_000_000);
    assert_eq!(untouched, messages);

    // Over budget: only call_1 and call_2 are compacted; pairing & recent 4 stay intact.
    compact_old_snapshots(&mut messages, 4, 500);

    let result_by_id = |id: &str| -> &Value {
      messages
        .iter()
        .filter(|m| m["role"] == "user")
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .find(|b| b["type"] == "tool_result" && b["tool_use_id"] == id)
        .unwrap()
    };

    assert_eq!(result_by_id("call_1")["content"], json!(COMPACTED_SNAPSHOT_TOMBSTONE));
    assert_eq!(result_by_id("call_1")["tool_use_id"], json!("call_1"));
    assert_eq!(result_by_id("call_2")["content"], json!(COMPACTED_SNAPSHOT_TOMBSTONE));
    assert_eq!(result_by_id("call_2")["tool_use_id"], json!("call_2"));
    // Non-snapshot and error results untouched.
    assert_eq!(result_by_id("call_3")["content"], json!("y".repeat(600)));
    assert_eq!(result_by_id("call_4")["content"], json!("err ".repeat(200)));
    // Last 4 tool results untouched.
    assert_eq!(result_by_id("call_5")["content"], json!("recent-5 ".repeat(80)));
    assert_eq!(result_by_id("call_6")["content"], json!("ok"));
    assert_eq!(
      result_by_id("call_7")["content"],
      json!([{ "type": "text", "text": "recent-7" }])
    );
    assert_eq!(result_by_id("call_8")["content"], json!("recent-8 ".repeat(80)));

    // Verify 1:1 tool_use / tool_result pairing is completely intact.
    let use_ids: Vec<&str> = messages
      .iter()
      .filter(|m| m["role"] == "assistant")
      .flat_map(|m| m["content"].as_array().into_iter().flatten())
      .filter(|b| b["type"] == "tool_use")
      .map(|b| b["id"].as_str().unwrap())
      .collect();
    let result_ids: Vec<&str> = messages
      .iter()
      .filter(|m| m["role"] == "user")
      .flat_map(|m| m["content"].as_array().into_iter().flatten())
      .filter(|b| b["type"] == "tool_result")
      .map(|b| b["tool_use_id"].as_str().unwrap())
      .collect();
    assert_eq!(use_ids, result_ids);
  }

  #[test]
  fn request_compacts_non_anthropic_earlier_than_anthropic_safety_ceiling() {
    let huge = "z".repeat(20_000);
    let mut messages = vec![json!({ "role": "user", "content": [{ "type": "text", "text": "go" }] })];
    for i in 1..=6 {
      messages.extend(tool_turn(
        &format!("call_{i}"),
        "browser_snapshot",
        &json!(format!("{i}-{huge}")),
        false,
      ));
    }
    let mut row = dummy_row(None);
    row.messages = Value::Array(messages);

    // ~120k chars: exceeds NON_ANTHROPIC_COMPACT_CHAR_BUDGET (64k) but below ANTHROPIC_SAFETY_CHAR_BUDGET (400k).
    let openai_req = request(&row, Effort::Medium, Provider::OpenAi);
    let openai_first_result = &openai_req["messages"][2]["content"][0]["content"];
    assert_eq!(openai_first_result, &json!(COMPACTED_SNAPSHOT_TOMBSTONE));

    let anthropic_req = request(&row, Effort::Medium, Provider::Anthropic);
    let anthropic_first_result = anthropic_req["messages"][2]["content"][0]["content"].as_str().unwrap();
    assert!(anthropic_first_result.starts_with("1-"));
  }

  #[test]
  fn validate_task_finish_validates_output_schema_and_allows_self_correction() {
    let schema = json!({
      "type": "object",
      "required": ["price", "inStock"],
      "properties": {
        "price": { "type": "number" },
        "inStock": { "type": "boolean" }
      }
    });

    // Valid pass with matching data persists { verdict, summary, data }.
    let ok = validate_task_finish(
      &json!({
        "verdict": "pass",
        "summary": "Verified product availability.",
        "data": { "price": 29.5, "inStock": true }
      }),
      Some(&schema),
    )
    .unwrap();
    assert_eq!(ok["verdict"], "pass");
    assert_eq!(ok["summary"], "Verified product availability.");
    assert_eq!(ok["data"], json!({ "price": 29.5, "inStock": true }));

    // Schema mismatch returns a descriptive error so the agent can self-correct.
    let err = validate_task_finish(
      &json!({
        "verdict": "pass",
        "summary": "Extracted price",
        "data": { "price": "not-a-number" }
      }),
      Some(&schema),
    )
    .unwrap_err();
    assert!(err.contains("output_schema validation"), "{err}");

    // Missing data when verdict == "pass" fails schema validation.
    let missing_data =
      validate_task_finish(&json!({ "verdict": "pass", "summary": "Done" }), Some(&schema)).unwrap_err();
    assert!(missing_data.contains("output_schema validation"), "{missing_data}");

    // Failure or needs_human with no data is allowed so the run can stop cleanly.
    let needs_human = validate_task_finish(
      &json!({ "verdict": "needs_human", "summary": "Blocked by CAPTCHA" }),
      Some(&schema),
    )
    .unwrap();
    assert_eq!(needs_human["verdict"], "needs_human");
    assert_eq!(needs_human["data"], Value::Null);

    // Invalid verdict is rejected.
    assert!(validate_task_finish(&json!({ "verdict": "maybe", "summary": "x" }), None).is_err());
  }

  #[test]
  fn task_brief_and_build_session_body_forward_new_options() {
    let row = dummy_row(None);
    let schema = json!({ "type": "object", "required": ["ok"] });
    let brief = task_brief(&row, None, Some(&schema));
    assert!(brief.contains("verify checkout"));
    assert!(brief.contains("Output JSON Schema"));
    assert!(brief.contains("\"required\""));

    let opts = super::super::AgentSessionOptions {
      profile: Some("staging-auth".to_owned()),
      profile_read_only: true,
      proxy: Some(crate::api::sessions::ProxyInput {
        server: "socks5://proxy.internal:1080".to_owned(),
        credentials: Some("SOCKS_AUTH".to_owned()),
      }),
      navigation_policy: Some(ferricheck_core::session::SessionNavigationPolicy {
        allow_hosts: vec!["shop.example.com".to_owned()],
        deny_hosts: vec![],
        block_private_networks: true,
      }),
      enable_webmcp: true,
      ..super::super::AgentSessionOptions::default()
    };
    let body = build_session_body(Uuid::nil(), Some("https://shop.example.com"), 900, 300, None, &opts);
    assert_eq!(body["profile"], "staging-auth");
    assert_eq!(body["profileReadOnly"], true);
    assert_eq!(body["proxy"]["server"], "socks5://proxy.internal:1080");
    assert_eq!(body["proxy"]["credentials"], "SOCKS_AUTH");
    assert_eq!(body["navigationPolicy"]["allowHosts"], json!(["shop.example.com"]));
    assert_eq!(body["navigationPolicy"]["blockPrivateNetworks"], true);
    assert_eq!(body["enableWebmcp"], true);
  }
}
