//! The audit log: one row per change, written in the transaction that made
//! it. Each row keeps a snapshot of who acted (name, email, key name), how
//! they authenticated and from where, so it reads the same after the actor
//! is gone. Writing a row also queues it for every webhook subscribed to
//! `audit.recorded` (the stream), for each of the organization's audit
//! destinations (`crate::audit_stream`), and check and deploy changes for
//! the webhooks subscribed to those events, in the same statement.

use axum::extract::State;
use axum::response::Response;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::Postgres;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::types::{Cursor, Page, json_lines};
use crate::auth::{Client, OrgAccess, ProjectAccess};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list))
    .routes(routes!(export))
    .routes(routes!(list_project))
    .routes(routes!(export_project))
}

/// Who an entry names, and how they reached the API.
#[derive(Debug, Clone, Copy)]
pub struct Actor<'a> {
  pub user: Option<Uuid>,
  pub key: Option<Uuid>,
  /// `session`, `api_key`, `mcp`, `password`, `github`, `google`, `sso`, `scim`,
  /// `oidc` (a token a CI job exchanged), `agent` or `system`.
  pub method: &'static str,
  pub client: Option<&'a Client>,
}

impl Actor<'_> {
  pub const SYSTEM: Actor<'static> = Actor {
    user: None,
    key: None,
    method: "system",
    client: None,
  };
}

impl<'a> From<&'a OrgAccess> for Actor<'a> {
  fn from(access: &'a OrgAccess) -> Self {
    Self {
      user: access.actor.user_id(),
      key: access.actor.key_id(),
      method: access.actor.auth_method(access.client.mcp.is_some()),
      client: Some(&access.client),
    }
  }
}

/// Where an entry goes: one organization, or every organization a person
/// belongs to (sign-ins and account changes, which each of them may audit).
#[derive(Debug, Clone, Copy)]
pub enum Scope {
  Org(Uuid),
  /// One organization, about one of its projects.
  Project {
    org: Uuid,
    project: Uuid,
  },
  MemberOrgs(Uuid),
}

/// Who records an entry through [`record`]: an organization route's
/// caller, or a project route's, whose entries are about its project.
pub trait Recorder {
  fn org_access(&self) -> &OrgAccess;
  fn project(&self) -> Option<Uuid>;
}

impl Recorder for OrgAccess {
  fn org_access(&self) -> &OrgAccess {
    self
  }

  fn project(&self) -> Option<Uuid> {
    None
  }
}

impl Recorder for ProjectAccess {
  fn org_access(&self) -> &OrgAccess {
    &self.org
  }

  fn project(&self) -> Option<Uuid> {
    Some(self.project_id)
  }
}

/// The webhook event a change is, beyond the audit stream itself, and the
/// name its target takes in the event's data.
fn event_of(action: &str) -> Option<(&'static str, &'static str)> {
  match action {
    "check.created" => Some(("check.created", "checkId")),
    "check.updated" | "check.muted" => Some(("check.updated", "checkId")),
    "check.deleted" => Some(("check.deleted", "checkId")),
    "checks.deployed" => Some(("deploy.completed", "project")),
    _ => None,
  }
}

/// Appends to the organization's audit log, inside the caller's transaction.
pub async fn record<'e, E>(
  executor: E,
  access: &impl Recorder,
  action: &str,
  target: impl std::fmt::Display,
  data: Value,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let org = access.org_access();
  let scope = match access.project() {
    Some(project) => Scope::Project {
      org: org.org_id,
      project,
    },
    None => Scope::Org(org.org_id),
  };
  write(executor, scope, Actor::from(org), action, target, data).await
}

/// Appends an entry for `scope`, written as `actor`, and queues it for the
/// webhooks that subscribe to it.
pub async fn write<'e, E>(
  executor: E,
  scope: Scope,
  actor: Actor<'_>,
  action: &str,
  target: impl std::fmt::Display,
  data: Value,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let (org, member, project) = match scope {
    Scope::Org(org) => (Some(org), None, None),
    Scope::Project { org, project } => (Some(org), None, Some(project)),
    Scope::MemberOrgs(user) => (None, Some(user), None),
  };
  let (event, target_field) = event_of(action).unzip();
  let client = actor.client;
  sqlx::query!(
    r#"WITH orgs AS (
         SELECT $1::uuid AS id WHERE $1::uuid IS NOT NULL
         UNION
         SELECT m.org_id FROM memberships m JOIN organizations o ON o.id = m.org_id
         WHERE m.user_id = $2 AND o.deletion_requested_at IS NULL
       ), entry AS (
         INSERT INTO audit_log (org_id, actor_user, actor_key, actor_name, actor_email, actor_key_name, auth_method,
                                mcp_client, user_agent, action, target, data, ip, project_id, agent_run_id)
         SELECT orgs.id, $3, $4, u.name, u.email::text, k.name, $5, $6, $7, $8, $9, $10, $11::text::inet, $14,
                k.agent_run_id
         FROM orgs LEFT JOIN users u ON u.id = $3 LEFT JOIN api_keys k ON k.id = $4
         RETURNING id, org_id, target, data, created_at, audit_entry_json(audit_log) AS entry
       ), streamed AS (
         INSERT INTO audit_deliveries (destination_id, entry_id, hour, entry)
         SELECT d.id, e.id, date_trunc('hour', e.created_at), e.entry
         FROM entry e JOIN audit_destinations d ON d.org_id = e.org_id AND d.deleted_at IS NULL AND d.enabled
       )
       INSERT INTO notifications (org_id, channel_id, event, payload)
       SELECT e.org_id, ch.id, ev.kind,
              jsonb_build_object('type', ev.kind, 'timestamp', e.created_at, 'data',
                CASE WHEN ev.kind = 'audit.recorded' THEN e.entry
                     ELSE e.data || jsonb_build_object($13::text, e.target, 'actor', e.entry->'actor') END)
       FROM entry e
       CROSS JOIN LATERAL (VALUES ('audit.recorded'), ($12::text)) AS ev(kind)
       JOIN alert_channels ch ON ch.org_id = e.org_id AND ch.enabled AND ch.deleted_at IS NULL AND ch.kind = 'webhook'
                             AND ev.kind = ANY(ch.events)
       WHERE ev.kind IS NOT NULL"#,
    org,
    member,
    actor.user,
    actor.key,
    actor.method,
    client.and_then(|c| c.mcp.as_ref()).and_then(|mcp| mcp.0.as_deref()),
    client.and_then(|c| c.user_agent.as_deref()),
    action,
    target.to_string(),
    data,
    client.and_then(|c| c.ip).map(|ip| ip.to_string()),
    event,
    target_field.unwrap_or("target"),
    project,
  )
  .execute(executor)
  .await?;
  Ok(())
}

/// What changed between two JSON documents, as `{ "path": { "before",
/// "after" } }` with dotted paths into nested objects. Arrays compare whole.
#[must_use]
pub fn diff(before: &Value, after: &Value) -> Value {
  fn walk(path: &str, before: &Value, after: &Value, out: &mut Map<String, Value>) {
    match (before, after) {
      (Value::Object(old), Value::Object(new)) => {
        let mut keys: Vec<&String> = old.keys().chain(new.keys()).collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
          let nested = if path.is_empty() {
            key.clone()
          } else {
            format!("{path}.{key}")
          };
          walk(
            &nested,
            old.get(key).unwrap_or(&Value::Null),
            new.get(key).unwrap_or(&Value::Null),
            out,
          );
        }
      },
      _ if before != after => {
        out.insert(path.to_owned(), json!({ "before": before, "after": after }));
      },
      _ => {},
    }
  }
  let mut out = Map::new();
  walk("", before, after, &mut out);
  Value::Object(out)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
  pub id: Uuid,
  pub action: String,
  /// The id or name of what was acted on.
  pub target: String,
  pub data: serde_json::Value,
  /// `user`, `api_key`, `agent` (a run of the built-in agent) or `system`.
  pub actor_kind: String,
  /// The user's or the key's id, kept after either is deleted.
  pub actor_id: Option<Uuid>,
  /// The user's name, or the key's, when the entry was written.
  pub actor_name: Option<String>,
  pub actor_email: Option<String>,
  pub actor_key: Option<String>,
  /// `session`, `api_key`, `mcp`, `password`, `github`, `google`, `sso`, `scim`,
  /// `oidc` (a token a CI job exchanged), `agent` or `system`.
  pub auth_method: String,
  /// The MCP client's name, for changes an agent made through `/mcp`.
  pub mcp_client: Option<String>,
  pub ip: Option<String>,
  pub user_agent: Option<String>,
  /// The project the entry is about, if any.
  pub project_id: Option<Uuid>,
  pub project_slug: Option<String>,
  /// The run of the built-in agent the entry came from.
  pub agent_run_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
}

/// Narrows the log. Every filter is optional and they combine.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AuditFilter {
  /// A user's or key's id, or `system`.
  pub actor: Option<String>,
  /// An action (`check.updated`), or every action under a prefix (`check.*`).
  pub action: Option<String>,
  /// What was acted on: the entry's `target`.
  pub target: Option<String>,
  /// Entries at or after this time.
  pub from: Option<DateTime<Utc>>,
  /// Entries before this time.
  pub to: Option<DateTime<Utc>>,
}

/// Narrows the organization's log to some projects' entries.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditProjects {
  /// Only entries about these projects, each by slug or id; repeat it for
  /// more than one.
  #[serde(default)]
  pub project: Vec<String>,
}

/// The filter as query parameters bind it.
struct Bound {
  actor: Option<Uuid>,
  system: bool,
  action: Option<String>,
  prefix: Option<String>,
  target: Option<String>,
  from: Option<DateTime<Utc>>,
  to: Option<DateTime<Utc>>,
}

impl AuditFilter {
  fn bind(self) -> ApiResult<Bound> {
    let (actor, system) = match self.actor.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
      None => (None, false),
      Some("system") => (None, true),
      Some(id) => (
        Some(id.parse().map_err(|_| ApiError::invalid("actor", "an id, or system"))?),
        false,
      ),
    };
    let action = self.action.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
    let (action, prefix) = match action {
      Some(action) if action.ends_with('*') => (None, Some(action.trim_end_matches('*').to_owned())),
      other => (other, None),
    };
    if let (Some(from), Some(to)) = (self.from, self.to)
      && from >= to
    {
      return Err(ApiError::invalid("from", "the range must start before it ends"));
    }
    Ok(Bound {
      actor,
      system,
      action,
      prefix,
      target: self.target.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
      from: self.from,
      to: self.to,
    })
  }
}

/// List audit log entries.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/audit", tag = "audit",
  params(("org" = String, Path), Cursor, AuditFilter, AuditProjects), responses((status = 200, body = Page<AuditEntry>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<AuditFilter>,
  crate::extract::Query(projects): crate::extract::Query<AuditProjects>,
) -> ApiResult<Json<Page<AuditEntry>>> {
  access.require(OrgAction::AuditRead)?;
  let projects = crate::auth::reached_projects(&state, &access, &projects.project).await?;
  Ok(Json(
    entries(&state, access.org_id, projects.as_deref(), &cursor, filter).await?,
  ))
}

/// List a project's audit log entries.
///
/// The organization's log, the entries about this project only.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/audit", tag = "audit",
  params(("org" = String, Path), ("project" = String, Path), Cursor, AuditFilter),
  responses((status = 200, body = Page<AuditEntry>)))]
async fn list_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<AuditFilter>,
) -> ApiResult<Json<Page<AuditEntry>>> {
  access.allow(ProjectAction::AuditRead)?;
  Ok(Json(
    entries(&state, access.org_id, Some(&[access.project_id]), &cursor, filter).await?,
  ))
}

async fn entries(
  state: &AppState,
  org: Uuid,
  projects: Option<&[Uuid]>,
  cursor: &Cursor,
  filter: AuditFilter,
) -> ApiResult<Page<AuditEntry>> {
  let f = filter.bind()?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    AuditEntry,
    r#"SELECT a.id, a.action, a.target, a.data,
              CASE WHEN a.agent_run_id IS NOT NULL THEN 'agent' WHEN a.actor_key IS NOT NULL THEN 'api_key'
                   WHEN a.actor_user IS NOT NULL THEN 'user'
                   ELSE 'system' END AS "actor_kind!",
              coalesce(a.actor_key, a.actor_user) AS actor_id,
              coalesce(a.actor_name, a.actor_key_name) AS actor_name, a.actor_email, a.actor_key_name AS actor_key,
              a.auth_method, a.mcp_client, host(a.ip) AS ip, a.user_agent, a.project_id,
              p.slug AS "project_slug?", a.agent_run_id, a.created_at
       FROM audit_log a
       LEFT JOIN projects p ON p.id = a.project_id
       WHERE a.org_id = $1 AND a.id < $2
         AND ($4::uuid IS NULL OR coalesce(a.actor_user, a.actor_key) = $4)
         AND (NOT $5 OR (a.actor_user IS NULL AND a.actor_key IS NULL))
         AND ($6::text IS NULL OR a.action = $6)
         AND ($7::text IS NULL OR starts_with(a.action, $7))
         AND ($8::text IS NULL OR a.target = $8)
         AND ($9::timestamptz IS NULL OR (a.id >= uuid_floor($9) AND a.created_at >= $9))
         AND ($10::timestamptz IS NULL OR (a.id < uuid_floor($10 + interval '1 millisecond') AND a.created_at < $10))
         AND ($11::uuid[] IS NULL OR a.project_id = ANY($11))
       ORDER BY a.id DESC LIMIT $3"#,
    org,
    cursor.before(),
    limit + 1,
    f.actor,
    f.system,
    f.action,
    f.prefix,
    f.target,
    f.from,
    f.to,
    projects,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Page::from_overfetch(rows, limit, |row| row.id))
}

/// Export the audit log.
///
/// The log as JSON Lines, oldest first, one entry per line in the shape the
/// audit stream delivers. Takes the same filters as the list.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/audit/export", tag = "audit",
  params(("org" = String, Path), AuditFilter, AuditProjects),
  responses((status = 200, content_type = "application/x-ndjson", body = String)))]
async fn export(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<AuditFilter>,
  crate::extract::Query(projects): crate::extract::Query<AuditProjects>,
) -> ApiResult<Response> {
  access.require(OrgAction::AuditRead)?;
  let projects = crate::auth::reached_projects(&state, &access, &projects.project).await?;
  let filename = format!("audit-{}-{}.jsonl", access.slug, Utc::now().format("%Y%m%d"));
  export_lines(&state, &access, projects, filter, filename).await
}

/// Export a project's audit log.
///
/// The project's entries as JSON Lines, as the organization's export writes them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/audit/export", tag = "audit",
  params(("org" = String, Path), ("project" = String, Path), AuditFilter),
  responses((status = 200, content_type = "application/x-ndjson", body = String)))]
async fn export_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(filter): Query<AuditFilter>,
) -> ApiResult<Response> {
  access.allow(ProjectAction::AuditRead)?;
  let filename = format!(
    "audit-{}-{}-{}.jsonl",
    access.slug,
    access.project_slug,
    Utc::now().format("%Y%m%d")
  );
  export_lines(&state, &access, Some(vec![access.project_id]), filter, filename).await
}

async fn export_lines(
  state: &AppState,
  access: &impl Recorder,
  projects: Option<Vec<Uuid>>,
  filter: AuditFilter,
  filename: String,
) -> ApiResult<Response> {
  let described = json!({ "actor": filter.actor, "action": filter.action, "target": filter.target,
                          "from": filter.from, "to": filter.to });
  let f = filter.bind()?;
  let org = access.org_access();
  record(&state.db, access, "audit.exported", &org.slug, described).await?;
  let db = state.db.clone();
  let org = org.org_id;
  let lines = async_stream::try_stream! {
    let mut tx = db.begin().await?;
    crate::allow_long(&mut *tx, crate::api::data::EXPORT_TIMEOUT).await?;
    let mut rows = sqlx::query_scalar!(
      r#"SELECT audit_entry_json(a)::text AS "line!" FROM audit_log a
         WHERE a.org_id = $1
           AND ($2::uuid IS NULL OR coalesce(a.actor_user, a.actor_key) = $2)
           AND (NOT $3 OR (a.actor_user IS NULL AND a.actor_key IS NULL))
           AND ($4::text IS NULL OR a.action = $4)
           AND ($5::text IS NULL OR starts_with(a.action, $5))
           AND ($6::text IS NULL OR a.target = $6)
           AND ($7::timestamptz IS NULL OR (a.id >= uuid_floor($7) AND a.created_at >= $7))
           AND ($8::timestamptz IS NULL OR (a.id < uuid_floor($8 + interval '1 millisecond') AND a.created_at < $8))
           AND ($9::uuid[] IS NULL OR a.project_id = ANY($9))
         ORDER BY a.id"#,
      org,
      f.actor,
      f.system,
      f.action,
      f.prefix,
      f.target,
      f.from,
      f.to,
      projects.as_deref(),
    )
    .fetch(&mut *tx);
    while let Some(line) = rows.try_next().await? {
      yield line;
    }
  };
  Ok(json_lines(&filename, lines))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn diffs_name_each_changed_path() {
    let before = json!({ "name": "Health", "config": { "url": "https://a", "method": "GET" }, "tags": ["x"] });
    let after = json!({ "name": "Health", "config": { "url": "https://b", "method": "GET" }, "tags": ["x", "y"],
                        "severity": "major" });
    assert_eq!(
      diff(&before, &after),
      json!({
        "config.url": { "before": "https://a", "after": "https://b" },
        "severity": { "before": null, "after": "major" },
        "tags": { "before": ["x"], "after": ["x", "y"] },
      })
    );
    assert_eq!(diff(&before, &before), json!({}));
  }
}
