//! What status pages do on their own when incidents open and resolve:
//! each component following the incident's check drafts or publishes a
//! report, as it is set to, and an automatic report nobody has touched
//! resolves itself once its incidents are resolved.

use std::collections::BTreeMap;

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::changed;
use super::reports::{
  ComponentImpact, ImpactInput, NewReport, ReportKind, ReportState, Update, add_update, link, open_report,
};

struct Follower {
  id: Uuid,
  page: Uuid,
  org: Uuid,
  name: String,
  publish: bool,
  impact: ComponentImpact,
  cooldown_minutes: i32,
  first_message: String,
  notify: bool,
}

/// `Card payments` or `Card payments and Refunds`: the components a report
/// is about, as its messages name them.
fn names(components: &[&Follower]) -> String {
  let names: Vec<&str> = components.iter().map(|c| c.name.as_str()).collect();
  match names.as_slice() {
    [] => String::new(),
    [one] => (*one).to_owned(),
    [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
  }
}

fn fill(template: &str, fallback: String, components: &[&Follower]) -> String {
  let template = template.trim();
  if template.is_empty() {
    fallback
  } else {
    template.replace("{component}", &names(components))
  }
}

/// The components of every page that follow the incident's check and act
/// on its incidents.
async fn followers(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<Vec<Follower>> {
  let rows = sqlx::query!(
    r#"SELECT sc.id, sc.page_id, p.org_id, sc.name, sc.automation, sc.automation_impact, sc.cooldown_minutes,
              sc.first_message, sc.automation_notify
       FROM incidents i
       JOIN status_component_checks cc ON cc.check_id = i.check_id
       JOIN status_components sc ON sc.id = cc.component_id
       JOIN status_pages p ON p.id = sc.page_id
       WHERE i.id = $1 AND sc.automation <> 'off'
       ORDER BY sc.page_id, sc.position"#,
    incident,
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(
    rows
      .into_iter()
      .map(|row| Follower {
        id: row.id,
        page: row.page_id,
        org: row.org_id,
        name: row.name,
        publish: row.automation == "publish",
        impact: row.automation_impact.parse().unwrap_or(ComponentImpact::PartialOutage),
        cooldown_minutes: row.cooldown_minutes,
        first_message: row.first_message,
        notify: row.automation_notify,
      })
      .collect(),
  )
}

/// When an incident opens: on each page with components following its
/// check, join the open report already covering one of them, reopen an
/// automatic one that resolved within the cool-down, or write a new one.
/// A page has one draft or published report per outage, never one per
/// failing check.
pub(crate) async fn incident_opened(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  let followers = followers(tx, incident).await?;
  let mut by_page: BTreeMap<Uuid, Vec<&Follower>> = BTreeMap::new();
  for follower in &followers {
    by_page.entry(follower.page).or_default().push(follower);
  }
  for (page, components) in by_page {
    let ids: Vec<Uuid> = components.iter().map(|c| c.id).collect();
    let org = components[0].org;
    let open = sqlx::query_scalar!(
      r#"SELECT r.id FROM status_reports r JOIN status_report_components rc ON rc.report_id = r.id
         WHERE r.page_id = $1 AND r.resolved_at IS NULL AND r.kind = 'incident' AND rc.component_id = ANY($2)
         ORDER BY r.id DESC LIMIT 1"#,
      page,
      &ids,
    )
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(report) = open {
      link(tx, report, &[incident]).await?;
      changed(tx, org, page).await?;
      continue;
    }
    let cooldown = components.iter().map(|c| c.cooldown_minutes).max().unwrap_or(0);
    let impacts: Vec<ImpactInput> = components
      .iter()
      .map(|c| ImpactInput {
        component_id: c.id,
        impact: c.impact,
      })
      .collect();
    let first = fill(
      &components[0].first_message,
      format!("We are investigating problems with {}.", names(&components)),
      &components,
    );
    let notify = components.iter().all(|c| c.notify);
    let recent = sqlx::query_scalar!(
      r#"SELECT r.id FROM status_reports r
         WHERE r.page_id = $1 AND r.automatic AND NOT r.draft AND r.kind = 'incident'
           AND r.resolved_at > now() - make_interval(mins => $3)
           AND EXISTS (SELECT 1 FROM status_report_updates u, jsonb_array_elements(u.impacts) e
                       WHERE u.report_id = r.id AND (e ->> 'componentId')::uuid = ANY($2))
         ORDER BY r.resolved_at DESC LIMIT 1"#,
      page,
      &ids,
      cooldown,
    )
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(report) = recent {
      link(tx, report, &[incident]).await?;
      sqlx::query!("UPDATE status_reports SET resolved_at = NULL WHERE id = $1", report)
        .execute(&mut **tx)
        .await?;
      add_update(
        tx,
        report,
        &Update {
          state: ReportState::Investigating,
          message: &first,
          impacts: Some(&impacts),
          notify,
          author: None,
          by_person: false,
        },
      )
      .await?;
      changed(tx, org, page).await?;
      continue;
    }
    let new = NewReport {
      kind: ReportKind::Incident,
      title: format!("Problems with {}", names(&components)),
      state: ReportState::Investigating,
      message: first,
      impacts,
      incidents: vec![incident],
      notify,
      // Publishing is opted into per component: one that only drafts keeps
      // the whole report a draft.
      draft: !components.iter().all(|c| c.publish),
      automatic: true,
      author: None,
      starts_at: None,
      ends_at: None,
    };
    open_report(tx, page, &new).await?;
    changed(tx, org, page).await?;
  }
  Ok(())
}

/// When an incident resolves: each automatic report it is linked to whose
/// incidents are all resolved says so and closes, or, still a draft that
/// never went out, is deleted.
pub(crate) async fn incident_resolved(tx: &mut Transaction<'_, Postgres>, incident: Uuid) -> sqlx::Result<()> {
  // Locked first, and read in a statement of its own: a statement that
  // waits for the lock still reads with the snapshot it began with, so two
  // of a report's incidents resolving together would each see the other
  // open and neither would close the report.
  sqlx::query!(
    "SELECT r.id FROM status_report_incidents ri JOIN status_reports r ON r.id = ri.report_id
     WHERE ri.incident_id = $1 AND r.automatic AND r.resolved_at IS NULL ORDER BY r.id FOR UPDATE OF r",
    incident,
  )
  .fetch_all(&mut **tx)
  .await?;
  let reports = sqlx::query!(
    r#"SELECT r.id, r.page_id, r.draft, p.org_id FROM status_report_incidents ri
       JOIN status_reports r ON r.id = ri.report_id JOIN status_pages p ON p.id = r.page_id
       WHERE ri.incident_id = $1 AND r.automatic AND r.resolved_at IS NULL
         AND NOT EXISTS (SELECT 1 FROM status_report_incidents other JOIN incidents i ON i.id = other.incident_id
                         WHERE other.report_id = r.id AND i.status <> 'resolved')"#,
    incident,
  )
  .fetch_all(&mut **tx)
  .await?;
  for report in reports {
    if report.draft {
      sqlx::query!("DELETE FROM status_reports WHERE id = $1", report.id)
        .execute(&mut **tx)
        .await?;
      changed(tx, report.org_id, report.page_id).await?;
      continue;
    }
    let components = sqlx::query!(
      r#"SELECT sc.name, sc.last_message, sc.automation_notify FROM status_report_components rc
         JOIN status_components sc ON sc.id = rc.component_id
         WHERE rc.report_id = $1 ORDER BY sc.position"#,
      report.id,
    )
    .fetch_all(&mut **tx)
    .await?;
    let names: Vec<String> = components.iter().map(|c| c.name.clone()).collect();
    let joined = match names.as_slice() {
      [] => "Everything".to_owned(),
      [one] => one.clone(),
      [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let template = components.first().map_or("", |c| c.last_message.as_str()).trim();
    let message = if template.is_empty() {
      format!(
        "{joined} {} working normally again.",
        if names.len() == 1 { "is" } else { "are" }
      )
    } else {
      template.replace("{component}", &joined)
    };
    let notify = components.iter().all(|c| c.automation_notify);
    add_update(
      tx,
      report.id,
      &Update {
        state: ReportState::Resolved,
        message: &message,
        impacts: None,
        notify,
        author: None,
        by_person: false,
      },
    )
    .await?;
    changed(tx, report.org_id, report.page_id).await?;
  }
  Ok(())
}
