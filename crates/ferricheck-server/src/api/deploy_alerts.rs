//! The alert routes and maintenance windows a deploy file declares for its
//! project. Each has a key, as a check does: a deploy creates or updates
//! the project's route or window of that key and, with `prune`, removes
//! the project's keyed ones the file no longer declares. Routes and
//! windows made in the web app have no key and are never touched, until
//! an export hands them to the file.
//!
//! They belong to the project, not to the environment a deploy runs its
//! checks in, so deploying one file to each environment declares the same
//! ones every time. That is also why a file narrows them by tags and never
//! names a check: a check's key names one check in each environment.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::alert_routes::{self, RouteInput, ValidRoute, route_data};
use crate::api::audit;
use crate::api::maintenance::{self, Recurrence, Valid, WindowInput};
use crate::api::owner::Owner;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The project's alerting in a deploy file: `[[alerts.route]]`.
#[derive(Debug, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeployAlerts {
  #[serde(default)]
  pub routes: Vec<DeployRoute>,
}

impl DeployAlerts {
  pub(crate) fn is_empty(&self) -> bool {
    self.routes.is_empty()
  }
}

/// A route of the project, sending to a channel or an escalation policy by
/// name so a file reads the same in every organization.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployRoute {
  /// Stable identity across deploys: `^[a-z0-9][a-z0-9_-]*$`.
  pub key: String,
  /// One of the organization's channels, by name; or `policy`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub channel: Option<String>,
  /// One of the organization's escalation policies, by name.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub policy: Option<String>,
  /// `infrastructure` for the project's tunnels; incidents when omitted.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub subject: Option<String>,
  /// Only the project's checks carrying any of these; every check without.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tags: Vec<String>,
  /// Only incidents of these severities; every one when omitted.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub severities: Option<Vec<String>>,
  /// Defaults to `opened` and `resolved`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub events: Option<Vec<String>>,
}

/// A maintenance window of the project: `[[maintenance]]`.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployWindow {
  /// Stable identity across deploys: `^[a-z0-9][a-z0-9_-]*$`.
  pub key: String,
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  /// Only the project's checks carrying any of these; every check without.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tags: Vec<String>,
  #[serde(default)]
  pub recurrence: Recurrence,
  /// IANA name; UTC when omitted.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone: Option<String>,
}

/// What a deploy did to one kind of object, by key.
#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
pub struct Changes {
  pub created: Vec<String>,
  pub updated: Vec<String>,
  pub unchanged: Vec<String>,
  pub deleted: Vec<String>,
}

impl Changes {
  fn changed(&self) -> bool {
    !(self.created.is_empty() && self.updated.is_empty() && self.deleted.is_empty())
  }
}

/// The declaration's routes and windows, validated before anything is
/// written.
pub(crate) struct Prepared {
  routes: Vec<(String, RouteInput, ValidRoute)>,
  windows: Vec<(String, WindowInput, Valid)>,
}

fn keys<'a>(kind: &str, keys: impl Iterator<Item = &'a str>) -> ApiResult<()> {
  let mut seen = BTreeSet::new();
  for key in keys {
    if !crate::api::deploy::valid_key(key) {
      return Err(ApiError::Unprocessable(format!(
        "{kind} {key}: {key} is not a valid key"
      )));
    }
    if !seen.insert(key) {
      return Err(ApiError::Unprocessable(format!("{kind} key {key} is declared twice")));
    }
  }
  Ok(())
}

/// The organization's channels or escalation policies by name; a name two
/// of them share cannot be named.
async fn by_name(state: &AppState, org: Uuid, policies: bool) -> ApiResult<BTreeMap<String, Option<Uuid>>> {
  let rows = if policies {
    sqlx::query!("SELECT id, name FROM escalation_policies WHERE org_id = $1", org)
      .fetch_all(&state.db)
      .await?
      .into_iter()
      .map(|row| (row.name, row.id))
      .collect::<Vec<_>>()
  } else {
    sqlx::query!(
      "SELECT id, name FROM alert_channels WHERE org_id = $1 AND deleted_at IS NULL",
      org
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.name, row.id))
    .collect()
  };
  let mut named = BTreeMap::new();
  for (name, id) in rows {
    named
      .entry(name)
      .and_modify(|shared: &mut Option<Uuid>| *shared = None)
      .or_insert(Some(id));
  }
  Ok(named)
}

fn resolve(named: &BTreeMap<String, Option<Uuid>>, kind: &str, name: Option<&str>) -> Result<Option<Uuid>, String> {
  let Some(name) = name else {
    return Ok(None);
  };
  match named.get(name.trim()) {
    Some(Some(id)) => Ok(Some(*id)),
    Some(None) => Err(format!("two {kind}s are named {name}; rename one to route to it")),
    None => Err(format!("no {kind} is named {name}")),
  }
}

pub(crate) async fn prepare(
  state: &AppState,
  access: &ProjectAccess,
  alerts: &DeployAlerts,
  windows: &[DeployWindow],
) -> ApiResult<Prepared> {
  keys("route", alerts.routes.iter().map(|r| r.key.as_str()))?;
  keys("window", windows.iter().map(|w| w.key.as_str()))?;
  let owner = Owner::Project(access);
  let channels = by_name(state, access.org_id, false).await?;
  let policies = by_name(state, access.org_id, true).await?;
  let mut routes = Vec::with_capacity(alerts.routes.len());
  for route in &alerts.routes {
    let fail = |error: &dyn std::fmt::Display| ApiError::Unprocessable(format!("route {}: {error}", route.key));
    let input = RouteInput {
      subject: route.subject.clone(),
      channel_id: resolve(&channels, "channel", route.channel.as_deref()).map_err(|e| fail(&e))?,
      policy_id: resolve(&policies, "escalation policy", route.policy.as_deref()).map_err(|e| fail(&e))?,
      check_id: None,
      tags: route.tags.clone(),
      severities: route.severities.clone(),
      events: route.events.clone(),
    };
    let valid = alert_routes::check_route(state, owner, &input, false)
      .await
      .map_err(|e| fail(&e))?;
    routes.push((route.key.clone(), input, valid));
  }
  let mut declared = Vec::with_capacity(windows.len());
  for window in windows {
    let input = WindowInput {
      name: window.name.clone(),
      starts_at: window.starts_at,
      ends_at: window.ends_at,
      check_ids: Vec::new(),
      tags: window.tags.clone(),
      recurrence: window.recurrence,
      timezone: window.timezone.clone(),
    };
    let valid = maintenance::check_window(state, owner, &input)
      .await
      .map_err(|error| ApiError::Unprocessable(format!("window {}: {error}", window.key)))?;
    declared.push((window.key.clone(), input, valid));
  }
  Ok(Prepared {
    routes,
    windows: declared,
  })
}

fn sorted(values: &[String]) -> Vec<String> {
  let mut values = values.to_vec();
  values.sort_unstable();
  values.dedup();
  values
}

/// Brings the project's keyed routes and windows to the declaration.
/// Changing any takes what changing them in the web app takes: a project
/// admin, and for a key the `alerting:write` scope.
pub(crate) async fn apply(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  prepared: &Prepared,
  prune: bool,
) -> ApiResult<(Changes, Changes)> {
  let routes = apply_routes(tx, access, &prepared.routes, prune).await?;
  let windows = apply_windows(tx, access, &prepared.windows, prune).await?;
  if routes.changed() || windows.changed() {
    access.allow(ProjectAction::AlertsEdit).map_err(|error| match error {
      ApiError::Forbidden(_) => {
        ApiError::Forbidden("this deploy changes alert routes or maintenance windows, which only a project admin can")
      },
      other => other,
    })?;
    Owner::Project(access).changed(&mut **tx).await?;
  }
  Ok((routes, windows))
}

async fn apply_routes(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  declared: &[(String, RouteInput, ValidRoute)],
  prune: bool,
) -> ApiResult<Changes> {
  let owner = Owner::Project(access);
  let mut routes = Changes::default();
  let existing: BTreeMap<String, _> = sqlx::query!(
    r#"SELECT id, key AS "key!", subject, channel_id, policy_id, check_id, tags, severities, events FROM alert_routes
       WHERE project_id = $1 AND key IS NOT NULL FOR UPDATE"#,
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?
  .into_iter()
  .map(|row| (row.key.clone(), row))
  .collect();
  for (key, input, valid) in declared {
    match existing.get(key) {
      Some(row)
        if row.channel_id == input.channel_id
          && row.policy_id == input.policy_id
          && row.check_id.is_none()
          && row.subject == valid.subject
          && row.tags == valid.tags
          && row.severities == valid.severities
          && sorted(&row.events) == sorted(&valid.events) =>
      {
        routes.unchanged.push(key.clone());
      },
      Some(row) => {
        if let Some(route) = alert_routes::replace(tx, owner, row.id, input, valid).await? {
          let mut data = route_data(&route);
          data["deploy"] = json!(true);
          audit::record(&mut **tx, access, "alert_route.updated", route.id, data).await?;
        }
        routes.updated.push(key.clone());
      },
      None => {
        let route = alert_routes::insert(tx, owner, input, valid, Some(key)).await?;
        let mut data = route_data(&route);
        data["deploy"] = json!(true);
        audit::record(&mut **tx, access, "alert_route.created", route.id, data).await?;
        routes.created.push(key.clone());
      },
    }
  }
  let keys: BTreeSet<&str> = declared.iter().map(|(key, ..)| key.as_str()).collect();
  for (key, row) in existing.iter().filter(|(key, _)| prune && !keys.contains(key.as_str())) {
    sqlx::query!("DELETE FROM alert_routes WHERE id = $1", row.id)
      .execute(&mut **tx)
      .await?;
    audit::record(
      &mut **tx,
      access,
      "alert_route.deleted",
      row.id,
      json!({ "key": key, "deploy": true }),
    )
    .await?;
    routes.deleted.push(key.clone());
  }
  Ok(routes)
}

async fn apply_windows(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  declared: &[(String, WindowInput, Valid)],
  prune: bool,
) -> ApiResult<Changes> {
  let owner = Owner::Project(access);
  let mut windows = Changes::default();
  let existing: BTreeMap<String, _> = sqlx::query!(
    r#"SELECT w.id, w.key AS "key!", w.name, w.starts_at, w.ends_at, w.tags, w.recurrence, w.timezone,
              maintenance_check_ids(w) AS "check_ids!"
       FROM maintenance_windows w WHERE w.project_id = $1 AND w.key IS NOT NULL FOR UPDATE"#,
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?
  .into_iter()
  .map(|row| (row.key.clone(), row))
  .collect();
  for (key, input, valid) in declared {
    match existing.get(key) {
      Some(row)
        if row.name == valid.name
          && row.starts_at == input.starts_at
          && row.ends_at == input.ends_at
          && row.tags == valid.tags
          && row.recurrence == input.recurrence.as_str()
          && row.timezone == valid.timezone
          && row.check_ids.is_empty() =>
      {
        windows.unchanged.push(key.clone());
      },
      Some(row) => {
        maintenance::replace(tx, owner, row.id, input, valid).await?;
        audit::record(
          &mut **tx,
          access,
          "maintenance.updated",
          row.id,
          json!({ "name": valid.name, "key": key, "deploy": true }),
        )
        .await?;
        windows.updated.push(key.clone());
      },
      None => {
        let id = maintenance::insert(tx, owner, input, valid, Some(key)).await?;
        audit::record(
          &mut **tx,
          access,
          "maintenance.created",
          id,
          json!({ "name": valid.name, "key": key, "deploy": true }),
        )
        .await?;
        windows.created.push(key.clone());
      },
    }
  }
  let keys: BTreeSet<&str> = declared.iter().map(|(key, ..)| key.as_str()).collect();
  for (key, row) in existing.iter().filter(|(key, _)| prune && !keys.contains(key.as_str())) {
    sqlx::query!("DELETE FROM maintenance_windows WHERE id = $1", row.id)
      .execute(&mut **tx)
      .await?;
    audit::record(
      &mut **tx,
      access,
      "maintenance.deleted",
      row.id,
      json!({ "name": row.name, "key": key, "deploy": true }),
    )
    .await?;
    windows.deleted.push(key.clone());
  }
  Ok(windows)
}

/// The project's routes and windows as a file declares them: its keyed
/// ones, and those made in the web app that a file can declare, which the
/// export hands to the file with a key derived from what each sends to or
/// its name. A route for one check, or a window naming checks, stays the
/// web app's, and so does a one-off window already over.
pub(crate) async fn export(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
) -> ApiResult<(DeployAlerts, Vec<DeployWindow>, Vec<String>)> {
  let mut adopted = Vec::new();
  let rows = sqlx::query!(
    r#"SELECT r.id, r.key, ch.name AS "channel?", p.name AS "policy?", r.subject, r.tags, r.severities, r.events
       FROM alert_routes r
       LEFT JOIN alert_channels ch ON ch.id = r.channel_id
       LEFT JOIN escalation_policies p ON p.id = r.policy_id
       WHERE r.project_id = $1 AND (r.key IS NOT NULL OR r.check_id IS NULL)
       ORDER BY r.created_at, r.id FOR UPDATE OF r"#,
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut taken: BTreeSet<String> = rows.iter().filter_map(|row| row.key.clone()).collect();
  let mut routes = Vec::with_capacity(rows.len());
  for row in rows {
    let key = if let Some(key) = row.key {
      key
    } else {
      let named = row.channel.as_deref().or(row.policy.as_deref()).unwrap_or_default();
      let key = crate::api::deploy::key_from(named, "route", &taken);
      sqlx::query!("UPDATE alert_routes SET key = $2 WHERE id = $1", row.id, key)
        .execute(&mut **tx)
        .await?;
      taken.insert(key.clone());
      adopted.push(format!("route {key}"));
      key
    };
    routes.push(DeployRoute {
      key,
      channel: row.channel,
      policy: row.policy,
      subject: (row.subject != "incidents").then_some(row.subject),
      tags: row.tags,
      severities: (row.severities.len() != alert_routes::SEVERITIES.len()).then_some(row.severities),
      events: Some(row.events),
    });
  }

  let rows = sqlx::query!(
    r#"SELECT w.id, w.key, w.name, w.starts_at, w.ends_at, w.tags, w.recurrence, w.timezone
       FROM maintenance_windows w
       WHERE w.project_id = $1
         AND (w.key IS NOT NULL
              OR (cardinality(maintenance_check_ids(w)) = 0 AND (w.recurrence <> 'none' OR w.ends_at > now())))
       ORDER BY w.starts_at, w.id FOR UPDATE"#,
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut taken: BTreeSet<String> = rows.iter().filter_map(|row| row.key.clone()).collect();
  let mut windows = Vec::with_capacity(rows.len());
  for row in rows {
    let key = if let Some(key) = row.key {
      key
    } else {
      let key = crate::api::deploy::key_from(&row.name, "window", &taken);
      sqlx::query!("UPDATE maintenance_windows SET key = $2 WHERE id = $1", row.id, key)
        .execute(&mut **tx)
        .await?;
      taken.insert(key.clone());
      adopted.push(format!("window {key}"));
      key
    };
    windows.push(DeployWindow {
      key,
      name: row.name,
      starts_at: row.starts_at,
      ends_at: row.ends_at,
      tags: row.tags,
      recurrence: serde_json::from_value(json!(row.recurrence)).map_err(anyhow::Error::from)?,
      timezone: Some(row.timezone).filter(|zone| zone != "UTC"),
    });
  }
  if !adopted.is_empty() {
    Owner::Project(access).changed(&mut **tx).await?;
  }
  Ok((DeployAlerts { routes }, windows, adopted))
}
