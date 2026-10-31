//! Tunnels: an agent inside a customer's network (`ferricheck tunnel`)
//! connects out to the control plane, and jobs naming the tunnel reach
//! hosts on that network through it (see `crate::tunnel`).
//!
//! A tunnel belongs to a project. Its token, shown once and stored hashed,
//! is what its agents present; several agents with one token form a pool.
//! Its allowlist says what it may reach: the control plane refuses anything
//! else before routing, and the agent checks again on the addresses it
//! resolves. How many tunnels may have an agent connected at once is the
//! plan's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::mux::{Control, Handlers, Streams, drive, splice};
use ferricheck_core::tunnel::{
  AgentMessage, Allowlist, Halves, JOB_STREAMS, MAX_MESSAGE, Opened, Refusal, answer, refuse_open, unless_abandoned,
};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::runner::JobToken;
use crate::auth::ProjectAccess;
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;
use crate::tunnel::{Axum, Crossed, JobMeta, MAX_TARGETS, SOCKET_QUEUE, StreamKey};

pub const TUNNEL_TOKEN_PREFIX: &str = "fct";
/// An agent's connections renew their rows this often; older rows belong
/// to a replica that went away.
const LIVE: &str = "90 seconds";
const MAX_CONNECTIONS: i16 = 8;
const RECENT_STREAMS: i64 = 200;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(create_ephemeral))
    .routes(routes!(close_ephemeral))
    .routes(routes!(get_tunnel, update, delete))
    .routes(routes!(rotate))
    .routes(routes!(streams))
}

/// The agents' sockets, the runners' job sockets and the links between
/// replicas, outside the request timeout.
pub fn sockets() -> axum::Router<AppState> {
  axum::Router::new()
    .route("/tunnel/v1/socket", axum::routing::get(agent_socket))
    .route("/runner/v1/jobs/{job}/tunnel", axum::routing::get(job_socket))
    .route("/internal/v1/tunnels/link", axum::routing::get(link_socket))
}

// ── the API ──

/// An agent with connections open, one per connection it keeps.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelAgent {
  pub agent_id: Uuid,
  pub hostname: Option<String>,
  pub version: Option<String>,
  /// Where it connects from.
  pub address: Option<String>,
  pub connections: i64,
  pub connected_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tunnel {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub name: String,
  /// What it may reach: `host:ports` entries, such as `localhost:3000`,
  /// `*.corp.example.com:443`, `10.0.0.0/8:*` or `[fd00::/8]:443`.
  pub allowlist: Vec<String>,
  /// Opened by `ferricheck run --tunnel` for one run.
  pub ephemeral: bool,
  /// An agent is connected.
  pub connected: bool,
  pub agents: Vec<TunnelAgent>,
  /// Checks that send their traffic through it.
  pub checks: i64,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  pub token_rotated_at: DateTime<Utc>,
  /// An ephemeral tunnel whose run ended.
  pub closed_at: Option<DateTime<Utc>>,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  name: String,
  allowlist: Vec<String>,
  ephemeral: bool,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  token_rotated_at: DateTime<Utc>,
  closed_at: Option<DateTime<Utc>>,
  checks: i64,
  agents: serde_json::Value,
}

impl From<Row> for Tunnel {
  fn from(row: Row) -> Self {
    let agents: Vec<TunnelAgent> = serde_json::from_value::<Vec<serde_json::Value>>(row.agents)
      .unwrap_or_default()
      .into_iter()
      .filter_map(|agent| {
        Some(TunnelAgent {
          agent_id: agent["agentId"].as_str()?.parse().ok()?,
          hostname: agent["hostname"].as_str().map(str::to_owned),
          version: agent["version"].as_str().map(str::to_owned),
          address: agent["address"].as_str().map(str::to_owned),
          connections: agent["connections"].as_i64().unwrap_or(0),
          connected_at: serde_json::from_value(agent["connectedAt"].clone()).ok()?,
        })
      })
      .collect();
    Self {
      id: row.id,
      project_id: row.project_id,
      project_slug: row.project_slug,
      name: row.name,
      allowlist: row.allowlist,
      ephemeral: row.ephemeral,
      connected: !agents.is_empty(),
      agents,
      checks: row.checks,
      created_at: row.created_at,
      updated_at: row.updated_at,
      token_rotated_at: row.token_rotated_at,
      closed_at: row.closed_at,
    }
  }
}

async fn fetch(state: &AppState, project: Uuid, id: Option<Uuid>, filter: &TunnelQuery) -> ApiResult<Vec<Tunnel>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT t.id, t.project_id, p.slug AS project_slug, t.name, t.allowlist, t.ephemeral, t.created_at, t.updated_at,
              t.token_rotated_at, t.closed_at,
              (SELECT count(*) FROM checks c WHERE c.tunnel_id = t.id) AS "checks!",
              coalesce((
                SELECT jsonb_agg(jsonb_build_object('agentId', a.agent_id, 'hostname', a.hostname, 'version', a.version,
                                                    'address', a.address, 'connections', a.connections,
                                                    'connectedAt', a.connected_at) ORDER BY a.connected_at)
                FROM (SELECT agent_id, max(hostname) AS hostname, max(version) AS version, max(address) AS address,
                             count(*) AS connections, min(connected_at) AS connected_at
                      FROM tunnel_agents WHERE tunnel_id = t.id AND seen_at > now() - $3::text::interval
                      GROUP BY agent_id) a
              ), '[]') AS "agents!"
       FROM tunnels t JOIN projects p ON p.id = t.project_id
       WHERE t.project_id = $1 AND ($2::uuid IS NULL OR t.id = $2)
         AND ($2::uuid IS NOT NULL OR $4 OR t.closed_at IS NULL)
       ORDER BY t.ephemeral, t.name, t.id"#,
    project,
    id,
    LIVE,
    filter.closed,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(Tunnel::from).collect())
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Tunnel> {
  fetch(state, access.project_id, Some(id), &TunnelQuery::default())
    .await?
    .pop()
    .ok_or(ApiError::NotFound("tunnel"))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TunnelQuery {
  /// Include ephemeral tunnels whose run ended.
  #[serde(default)]
  pub closed: bool,
}

/// The project's tunnels, with the agents connected to each.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path), TunnelQuery),
  responses((status = 200, body = Vec<Tunnel>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(query): Query<TunnelQuery>,
) -> ApiResult<Json<Vec<Tunnel>>> {
  Ok(Json(fetch(&state, access.project_id, None, &query).await?))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Tunnel)))]
async fn get_tunnel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Tunnel>> {
  Ok(Json(load(&state, &access, path.2).await?))
}

/// A name of lowercase letters, digits, `.`, `_` and `-`, as an agent's
/// `--name` takes it.
fn tunnel_name(name: &str) -> ApiResult<String> {
  let name = name.trim().to_ascii_lowercase();
  if ferricheck_core::protocol::valid_label(&name) && !name.contains([':', '/']) {
    Ok(name)
  } else {
    Err(ApiError::invalid(
      "name",
      "a tunnel's name is lowercase letters, digits, dots, underscores and dashes, at most 64, starting with a letter or digit",
    ))
  }
}

fn allowlist(entries: &[String]) -> ApiResult<Allowlist> {
  Allowlist::parse(entries).map_err(|error| ApiError::invalid("allowlist", error.to_string()))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInput {
  pub name: String,
  #[serde(default)]
  pub allowlist: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelCreated {
  pub tunnel: Tunnel,
  /// Shown once. Start an agent with
  /// `FERRICHECK_TUNNEL_TOKEN=<token> ferricheck tunnel --name <name>`.
  pub token: String,
}

/// Inserts a tunnel with a fresh token. Returns its id and the token.
async fn insert(
  state: &AppState,
  access: &ProjectAccess,
  name: &str,
  list: &Allowlist,
  ephemeral: bool,
) -> ApiResult<(Uuid, String)> {
  let token = new_token(TUNNEL_TOKEN_PREFIX);
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO tunnels (org_id, project_id, name, allowlist, ephemeral, token_hash, created_by, api_key_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
     ON CONFLICT (project_id, name) WHERE closed_at IS NULL DO NOTHING
     RETURNING id",
    access.org_id,
    access.project_id,
    name,
    &list.entries(),
    ephemeral,
    hash_token(&token),
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::invalid("name", format!("the project already has a tunnel called {name}")))?;
  audit::record(
    &mut *tx,
    access,
    "tunnel.created",
    id,
    json!({ "name": name, "projectId": access.project_id, "allowlist": list.entries(), "ephemeral": ephemeral }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "tunnel.updated",
    json!({ "tunnelId": id, "change": "created" }),
  )
  .await?;
  tx.commit().await?;
  Ok((id, token))
}

/// Creates a tunnel and its token, which is shown once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path)),
  request_body = TunnelInput, responses((status = 201, body = TunnelCreated)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<TunnelInput>,
) -> ApiResult<(StatusCode, Json<TunnelCreated>)> {
  access.allow(ProjectAction::TunnelsEdit)?;
  let name = tunnel_name(&input.name)?;
  let list = allowlist(&input.allowlist)?;
  let (id, token) = insert(&state, &access, &name, &list, false).await?;
  let tunnel = load(&state, &access, id).await?;
  Ok((StatusCode::CREATED, Json(TunnelCreated { tunnel, token })))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EphemeralInput {
  /// What the run's tests reach on the machine opening it, such as
  /// `localhost:3000`.
  pub allowlist: Vec<String>,
}

/// Opens an ephemeral tunnel for one run, as `ferricheck run --tunnel`
/// does: scoped to what the run's tests reach, its token shown once, and
/// closed when the run ends. Refused with 429 when the plan's tunnels are
/// all connected.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path)),
  request_body = EphemeralInput, responses((status = 201, body = TunnelCreated), (status = 429)))]
async fn create_ephemeral(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<EphemeralInput>,
) -> ApiResult<(StatusCode, Json<TunnelCreated>)> {
  access.allow(ProjectAction::SuitesRun)?;
  let list = allowlist(&input.allowlist)?;
  if list.is_empty() {
    return Err(ApiError::invalid(
      "allowlist",
      "an ephemeral tunnel reaches at least one host",
    ));
  }
  let limits = crate::plans::limits(&org_plan(&state, access.org_id).await?);
  if connected_tunnels(&state.db, access.org_id, None).await? >= limits.max_tunnels {
    return Err(over_quota(limits.max_tunnels));
  }
  let suffix: String = Uuid::now_v7().simple().to_string().chars().rev().take(8).collect();
  let name = format!("run-{suffix}");
  let (id, token) = insert(&state, &access, &name, &list, true).await?;
  let tunnel = load(&state, &access, id).await?;
  Ok((StatusCode::CREATED, Json(TunnelCreated { tunnel, token })))
}

/// Closes an ephemeral tunnel, as `ferricheck run --tunnel` does when its
/// run ends: its agents are dropped and its token is gone, and its streams
/// stay readable. Whoever opened it, or a project admin, may close it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral/{id}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn close_ephemeral(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let tunnel = load(&state, &access, path.2).await?;
  if !tunnel.ephemeral {
    return Err(ApiError::NotFound("tunnel"));
  }
  close(&state, &access, &tunnel).await
}

async fn org_plan(state: &AppState, org: Uuid) -> sqlx::Result<String> {
  sqlx::query_scalar!("SELECT plan FROM organizations WHERE id = $1", org)
    .fetch_one(&state.db)
    .await
}

/// Tunnels of `org` with an agent connected, `except` one.
async fn connected_tunnels(executor: impl sqlx::PgExecutor<'_>, org: Uuid, except: Option<Uuid>) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"SELECT count(DISTINCT a.tunnel_id) AS "count!" FROM tunnel_agents a JOIN tunnels t ON t.id = a.tunnel_id
       WHERE t.org_id = $1 AND a.seen_at > now() - $2::text::interval AND ($3::uuid IS NULL OR a.tunnel_id <> $3)"#,
    org,
    LIVE,
    except,
  )
  .fetch_one(executor)
  .await
}

fn over_quota(max: i64) -> ApiError {
  ApiError::Busy {
    code: "quota_exceeded",
    message: format!("at most {max} tunnels can have an agent connected at once on your plan; stop one first"),
    retry_after: 30,
  }
}

/// The tunnel, for a caller about to change it: a project admin.
async fn manageable(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Tunnel> {
  access.allow(ProjectAction::TunnelsEdit)?;
  let tunnel = load(state, access, id).await?;
  if tunnel.closed_at.is_some() {
    return Err(ApiError::Conflict("the tunnel's run has ended".to_owned()));
  }
  Ok(tunnel)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelPatch {
  pub name: Option<String>,
  /// Replaces the allowlist; connected agents are told at once.
  pub allowlist: Option<Vec<String>>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = TunnelPatch, responses((status = 200, body = Tunnel)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(changes): Json<TunnelPatch>,
) -> ApiResult<Json<Tunnel>> {
  let (_, _, id) = path;
  let tunnel = manageable(&state, &access, id).await?;
  let name = changes.name.as_deref().map(tunnel_name).transpose()?;
  let entries = changes
    .allowlist
    .as_deref()
    .map(allowlist)
    .transpose()?
    .map(|list| list.entries());
  let mut tx = state.db.begin().await?;
  let updated = sqlx::query!(
    "UPDATE tunnels SET name = coalesce($2, name), allowlist = coalesce($3, allowlist), updated_at = now()
     WHERE id = $1 AND closed_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM tunnels o WHERE o.project_id = tunnels.project_id AND o.name = $2
                        AND o.id <> $1 AND o.closed_at IS NULL)
     RETURNING name, allowlist",
    id,
    name,
    entries.as_deref(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::invalid("name", "the project already has a tunnel by that name"))?;
  audit::record(
    &mut *tx,
    &access,
    "tunnel.updated",
    id,
    json!({ "before": { "name": tunnel.name, "allowlist": tunnel.allowlist },
            "after": { "name": updated.name, "allowlist": updated.allowlist } }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    "tunnel.updated",
    json!({ "tunnelId": id, "change": "allowlist", "name": updated.name, "allowlist": updated.allowlist }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelToken {
  /// Shown once; agents using the previous token are disconnected.
  pub token: String,
}

/// A new token for the tunnel, shown once. Agents holding the old one are
/// disconnected and refused.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/token", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = TunnelToken)))]
async fn rotate(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<TunnelToken>> {
  let (_, _, id) = path;
  let tunnel = manageable(&state, &access, id).await?;
  let token = new_token(TUNNEL_TOKEN_PREFIX);
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE tunnels SET token_hash = $2, token_rotated_at = now(), updated_at = now() WHERE id = $1",
    id,
    hash_token(&token),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "tunnel.token_rotated", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    "tunnel.updated",
    json!({ "tunnelId": id, "change": "token" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(TunnelToken { token }))
}

/// Deletes a tunnel; one a check still sends its traffic through is
/// refused. An ephemeral tunnel is closed instead, keeping its run's
/// streams; whoever opened it may close it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  let tunnel = load(&state, &access, id).await?;
  if tunnel.ephemeral {
    return close(&state, &access, &tunnel).await;
  }
  access.allow(ProjectAction::TunnelsEdit)?;
  if tunnel.checks > 0 {
    return Err(ApiError::Conflict(format!(
      "{} checks send their traffic through this tunnel; move them off it first",
      tunnel.checks
    )));
  }
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM tunnels WHERE id = $1", id)
    .execute(&mut *tx)
    .await
    .map_err(|error| match &error {
      sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
        ApiError::Conflict("a check started using this tunnel; move it off first".to_owned())
      },
      _ => error.into(),
    })?;
  audit::record(&mut *tx, &access, "tunnel.deleted", id, json!({ "name": tunnel.name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    "tunnel.updated",
    json!({ "tunnelId": id, "change": "deleted" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

async fn close(state: &AppState, access: &ProjectAccess, tunnel: &Tunnel) -> ApiResult<StatusCode> {
  let opener = sqlx::query!("SELECT created_by, api_key_id FROM tunnels WHERE id = $1", tunnel.id)
    .fetch_one(&state.db)
    .await?;
  let same_person = access
    .actor
    .user_id()
    .is_some_and(|user| opener.created_by == Some(user) && opener.api_key_id.is_none());
  let same_key = access.actor.key_id().is_some_and(|key| opener.api_key_id == Some(key));
  if !(same_person || same_key) {
    access.allow(ProjectAction::TunnelsEdit)?;
  }
  let mut tx = state.db.begin().await?;
  let closed = sqlx::query!(
    "UPDATE tunnels SET closed_at = now(), token_hash = NULL WHERE id = $1 AND closed_at IS NULL",
    tunnel.id
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  if closed > 0 {
    audit::record(
      &mut *tx,
      access,
      "tunnel.closed",
      tunnel.id,
      json!({ "name": tunnel.name }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(tunnel.project_id),
      "tunnel.updated",
      json!({ "tunnelId": tunnel.id, "change": "closed" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// What a job sent through a tunnel to one target, ending one way.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStream {
  pub job_id: Uuid,
  /// `run`, `trial`, `suite` or `session`.
  pub job_kind: String,
  pub check_id: Option<Uuid>,
  pub suite_run_id: Option<Uuid>,
  pub session_id: Option<Uuid>,
  pub host: String,
  pub port: i32,
  /// `ok`, `refused` (outside the allowlist), `unreachable`, `no_agent`
  /// or `timeout`.
  pub outcome: String,
  /// Connections it stands for.
  pub streams: i32,
  pub bytes_up: i64,
  pub bytes_down: i64,
  pub duration_ms: i64,
  pub max_duration_ms: i32,
  /// Why the last that failed did.
  pub error: Option<String>,
  pub first_at: DateTime<Utc>,
  pub last_at: DateTime<Utc>,
}

/// The tunnel's recent streams, newest first, one per job, target and
/// outcome.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/streams", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<TunnelStream>)))]
async fn streams(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Vec<TunnelStream>>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  let rows = sqlx::query_as!(
    TunnelStream,
    "SELECT job_id, job_kind, check_id, suite_run_id, session_id, host, port, outcome, streams, bytes_up, bytes_down,
            duration_ms, max_duration_ms, error, first_at, last_at
     FROM tunnel_streams WHERE tunnel_id = $1 ORDER BY last_at DESC LIMIT $2",
    id,
    RECENT_STREAMS,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows))
}

/// The tunnel a job names, by id or by name in `project`, checked to be
/// one it may use: not closed, in the same project.
pub(crate) async fn resolve(state: &AppState, project: Uuid, given: &str) -> ApiResult<Uuid> {
  let given = given.trim();
  let id = given.parse::<Uuid>().ok();
  sqlx::query_scalar!(
    "SELECT id FROM tunnels WHERE project_id = $1 AND closed_at IS NULL
       AND (id = $2 OR ($2::uuid IS NULL AND name = $3))",
    project,
    id,
    given.to_ascii_lowercase(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::invalid("tunnel", format!("the project has no tunnel {given}")))
}

// ── the agent's sockets ──

#[derive(Debug, Deserialize)]
pub struct AgentParams {
  name: String,
  agent: Uuid,
  #[serde(default)]
  connection: i16,
  hostname: Option<String>,
  version: Option<String>,
}

struct AgentTunnel {
  id: Uuid,
  org_id: Uuid,
  project_id: Uuid,
  name: String,
  allowlist: Vec<String>,
  plan: String,
}

fn client_address(headers: &HeaderMap, state: &AppState, peer: std::net::SocketAddr) -> String {
  if state.config.trust_proxy
    && let Some(forwarded) = headers
      .get("x-forwarded-for")
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.split(',').next())
  {
    return forwarded.trim().to_owned();
  }
  peer.ip().to_string()
}

/// An agent's connection, named by its tunnel's token. The agent says
/// which tunnel it means, so a token pasted into the wrong agent is
/// refused rather than serving another tunnel's jobs.
async fn agent_socket(
  State(state): State<AppState>,
  headers: HeaderMap,
  axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
  Query(params): Query<AgentParams>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let token = headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| token.starts_with(&format!("{TUNNEL_TOKEN_PREFIX}_")))
    .ok_or(ApiError::Unauthenticated)?;
  let tunnel = sqlx::query_as!(
    AgentTunnel,
    "SELECT t.id, t.org_id, t.project_id, t.name, t.allowlist, o.plan FROM tunnels t
     JOIN organizations o ON o.id = t.org_id AND o.deletion_requested_at IS NULL
     JOIN projects p ON p.id = t.project_id AND p.deleted_at IS NULL
     WHERE t.token_hash = $1 AND t.closed_at IS NULL",
    hash_token(token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  if let Some(slug) = sqlx::query_scalar!(
    "SELECT slug FROM projects WHERE id = $1 AND archived_at IS NOT NULL",
    tunnel.project_id
  )
  .fetch_optional(&state.db)
  .await?
  {
    return Err(crate::auth::archived(&slug));
  }
  if params.name.trim().to_ascii_lowercase() != tunnel.name {
    return Err(ApiError::Conflict(format!(
      "this token is for the tunnel {}, not {}",
      tunnel.name, params.name
    )));
  }
  if !(0..MAX_CONNECTIONS).contains(&params.connection) {
    return Err(ApiError::BadRequest(format!(
      "an agent keeps at most {MAX_CONNECTIONS} connections"
    )));
  }
  let max = crate::plans::limits(&tunnel.plan).max_tunnels;
  if connected_tunnels(&state.db, tunnel.org_id, Some(tunnel.id)).await? >= max {
    return Err(over_quota(max));
  }
  let address = client_address(&headers, &state, peer);
  Ok(
    upgrade
      .max_message_size(MAX_MESSAGE + 64)
      .on_upgrade(move |socket| async move {
        if let Err(error) = serve_agent(&state, &tunnel, &params, &address, socket).await {
          tracing::warn!(tunnel = %tunnel.id, error = %format!("{error:#}"), "tunnel agent connection failed");
        }
      }),
  )
}

/// Records the connection under the organization's lock, so two agents of
/// different tunnels cannot both take the plan's last place.
async fn hold(
  state: &AppState,
  tunnel: &AgentTunnel,
  params: &AgentParams,
  address: &str,
) -> anyhow::Result<Option<Uuid>> {
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", tunnel.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let max = crate::plans::limits(&tunnel.plan).max_tunnels;
  if connected_tunnels(&mut *tx, tunnel.org_id, Some(tunnel.id)).await? >= max {
    return Ok(None);
  }
  let row = sqlx::query_scalar!(
    "INSERT INTO tunnel_agents (tunnel_id, agent_id, connection, hostname, version, address, replica, relay_url)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    tunnel.id,
    params.agent,
    params.connection,
    params
      .hostname
      .as_deref()
      .map(|name| name.chars().take(200).collect::<String>()),
    params
      .version
      .as_deref()
      .map(|version| version.chars().take(60).collect::<String>()),
    address,
    state.relay.replica,
    state.config.internal_url.as_ref().map(url::Url::as_str),
  )
  .fetch_one(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    tunnel.org_id,
    Some(tunnel.project_id),
    "tunnel.updated",
    json!({ "tunnelId": tunnel.id, "change": "agents" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Some(row))
}

async fn release(state: &AppState, tunnel: &AgentTunnel, row: Uuid) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM tunnel_agents WHERE id = $1", row)
    .execute(&mut *tx)
    .await?;
  publish(
    &mut *tx,
    tunnel.org_id,
    Some(tunnel.project_id),
    "tunnel.updated",
    json!({ "tunnelId": tunnel.id, "change": "agents" }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

async fn close_with(mut socket: WebSocket, code: u16, reason: &str) {
  let _ = socket
    .send(Message::Close(Some(CloseFrame {
      code,
      reason: reason.to_owned().into(),
    })))
    .await;
}

async fn serve_agent(
  state: &AppState,
  tunnel: &AgentTunnel,
  params: &AgentParams,
  address: &str,
  socket: WebSocket,
) -> anyhow::Result<()> {
  let Some(row) = hold(state, tunnel, params, address).await? else {
    close_with(socket, 1013, "the plan's tunnels are all connected").await;
    return Ok(());
  };
  let (agent, outbox) = state.tunnels.attach(row, tunnel.id);
  state.tunnels.forget(tunnel.id);
  let config = AgentMessage::Config {
    tunnel: tunnel.id,
    name: tunnel.name.clone(),
    allowlist: tunnel.allowlist.clone(),
  };
  // The queue is empty, so the config goes ahead of any stream.
  agent.send(&config);
  tracing::info!(tunnel = %tunnel.id, agent = %params.agent, connection = params.connection, "tunnel agent connected");
  let handlers = Handlers {
    open: |control: Control| refuse_open(&agent.streams, &control),
    text: |_: String| {},
  };
  tokio::select! {
    () = drive(Axum, socket, agent.streams.clone(), outbox.streams, outbox.config, handlers, agent.closed.clone()) => {},
    () = state.shutdown.cancelled() => {},
  }
  state.tunnels.detach(&agent);
  state.tunnels.forget(tunnel.id);
  tracing::info!(tunnel = %tunnel.id, agent = %params.agent, connection = params.connection, "tunnel agent left");
  release(state, tunnel, row).await
}

// ── the job's socket ──

struct JobRow {
  tunnel_id: Uuid,
  kind: String,
  check_id: Option<Uuid>,
  browser_session_id: Option<Uuid>,
  suite_run_id: Option<Uuid>,
}

/// A running job's tunnel socket: each stream the runner opens is one
/// connection of the job's, to the `host:port` it names, through the
/// tunnel the job names.
async fn job_socket(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let row = sqlx::query_as!(
    JobRow,
    r#"SELECT j.tunnel_id AS "tunnel_id!", j.kind, j.check_id, j.browser_session_id,
              (SELECT u.suite_run_id FROM suite_units u WHERE u.id = j.suite_unit_id) AS suite_run_id
       FROM jobs j JOIN tunnels t ON t.id = j.tunnel_id AND t.closed_at IS NULL
       WHERE j.id = $1 AND j.token_hash = $2 AND j.status = 'leased'"#,
    job,
    token.hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Conflict("the job is not leased with this token, or names no tunnel".to_owned()))?;
  Ok(
    upgrade
      .max_message_size(MAX_MESSAGE + 64)
      .on_upgrade(move |socket| serve_job(state, job, row, socket)),
  )
}

/// What one job socket shares between its connections.
struct JobLink {
  state: AppState,
  job: Uuid,
  tunnel: Uuid,
  meta: Arc<JobMeta>,
  streams: Arc<Streams>,
  /// Targets recorded on their own; past [`MAX_TARGETS`] the rest are one.
  targets: Mutex<FxHashSet<(String, u16)>>,
}

impl JobLink {
  fn key(&self, host: &str, port: u16, outcome: Opened) -> StreamKey {
    let target = (ferricheck_core::tunnel::normalize_host(host), port);
    let mut targets = self.targets.lock();
    let (host, port) = if targets.contains(&target) || targets.len() < MAX_TARGETS {
      targets.insert(target.clone());
      target
    } else {
      ("*".to_owned(), 0)
    };
    StreamKey {
      tunnel: self.tunnel,
      job: self.job,
      host,
      port,
      outcome,
    }
  }

  fn record(&self, host: &str, port: u16, outcome: Opened, crossed: Crossed, error: Option<&str>) {
    let key = self.key(host, port, outcome);
    self.state.tunnels.record(key, &self.meta, crossed, error);
  }
}

async fn serve_job(state: AppState, job: Uuid, row: JobRow, socket: WebSocket) {
  let (out, outgoing) = mpsc::channel(SOCKET_QUEUE);
  let link = Arc::new(JobLink {
    state: state.clone(),
    job,
    tunnel: row.tunnel_id,
    meta: Arc::new(JobMeta {
      kind: row.kind,
      check: row.check_id,
      suite_run: row.suite_run_id,
      session: row.browser_session_id,
    }),
    streams: Streams::new(out, JOB_STREAMS),
    targets: Mutex::default(),
  });
  let stop = tokio_util::sync::CancellationToken::new();
  let (_texts, texts) = mpsc::channel(1);
  let opener = link.clone();
  let handlers = Handlers {
    open: move |control: Control| {
      let Control::StreamConnect { stream, host, port, .. } = control else {
        refuse_open(&opener.streams, &control);
        return;
      };
      let Some(mut halves) = opener.streams.open(stream) else {
        opener
          .streams
          .refuse(stream, "the job has as many connections open as it may");
        return;
      };
      let link = opener.clone();
      tokio::spawn(async move {
        let started = Instant::now();
        match unless_abandoned(&mut halves.1, route(&link, &host, port)).await {
          Some(Err(refusal)) => {
            answer(&halves, Some(&refusal)).await;
            let crossed = Crossed {
              duration: started.elapsed(),
              ..Crossed::default()
            };
            link.record(&host, port, refusal.opened, crossed, Some(&refusal.reason));
          },
          Some(Ok(far)) if answer(&halves, None).await => {
            let pumped = splice(halves, far).await;
            let crossed = Crossed {
              up: pumped.sent,
              down: pumped.received,
              duration: started.elapsed(),
            };
            link.record(&host, port, Opened::Connected, crossed, None);
          },
          None | Some(Ok(_)) => {},
        }
      });
    },
    text: |_: String| {},
  };
  tokio::select! {
    () = drive(Axum, socket, link.streams.clone(), outgoing, texts, handlers, stop.clone()) => {},
    () = while_leased(&state, job) => {},
    () = state.shutdown.cancelled() => {},
  }
}

/// How often a job's socket checks that its job is still running.
const LEASE_CHECK: Duration = Duration::from_secs(15);

/// Resolves once the job is no longer leased: it finished, was taken away,
/// or went to another runner. Its socket ends with it, so a job's token
/// opens no connection after its job.
async fn while_leased(state: &AppState, job: Uuid) {
  let mut withdrawn = state.hub.withdrawn();
  let mut every = tokio::time::interval(LEASE_CHECK);
  loop {
    tokio::select! {
      event = withdrawn.recv() => match event {
        Ok(event) if event.job != job && !event.runner.is_nil() => continue,
        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {},
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
      },
      _ = every.tick() => {},
    }
    let leased = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM jobs WHERE id = $1 AND status = 'leased') AS "e!""#,
      job
    )
    .fetch_one(&state.db)
    .await;
    if matches!(leased, Ok(false)) {
      return;
    }
  }
}

/// Checks a connection against the tunnel's allowlist, as the agent will,
/// and opens it through the tunnel.
async fn route(link: &JobLink, host: &str, port: u16) -> Result<Halves, Refusal> {
  let list = link
    .state
    .tunnels
    .allowlist(&link.state, link.tunnel)
    .await
    .map_err(|error| Refusal::new(Opened::NoAgent, format!("could not read the tunnel: {error}")))?
    .ok_or_else(|| Refusal::new(Opened::NoAgent, "the tunnel was deleted"))?;
  if !list.may_reach(host, port) {
    return Err(Refusal::new(
      Opened::Refused,
      format!("{host}:{port} is not in the tunnel's allowlist"),
    ));
  }
  link
    .state
    .tunnels
    .open(&link.state, link.tunnel, host, port, Some(link.job))
    .await
}

// ── links between replicas ──

/// A link another replica dialled to reach the agents held here. Each
/// stream it opens names its tunnel; this replica opens it on one of that
/// tunnel's connections here and joins the two.
async fn link_socket(
  State(state): State<AppState>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let token = headers
    .get(crate::relay::RELAY_TOKEN_HEADER)
    .and_then(|value| value.to_str().ok())
    .ok_or(ApiError::Unauthenticated)?;
  if !crate::relay::relay_token_valid(&state.crypto, token, state.relay.replica, crate::tunnel::LINK_PURPOSE) {
    return Err(ApiError::Unauthenticated);
  }
  Ok(
    upgrade
      .max_message_size(MAX_MESSAGE + 64)
      .on_upgrade(move |socket| serve_link(state, socket)),
  )
}

async fn serve_link(state: AppState, socket: WebSocket) {
  let (out, outgoing) = mpsc::channel(SOCKET_QUEUE);
  let streams = Streams::new(out, ferricheck_core::tunnel::LINK_STREAMS);
  let opener = streams.clone();
  let tunnels = state.clone();
  let handlers = Handlers {
    open: move |control: Control| {
      let Control::StreamConnect {
        stream,
        host,
        port,
        tunnel: Some(tunnel),
        job,
      } = control
      else {
        refuse_open(&opener, &control);
        return;
      };
      let Some(mut halves) = opener.open(stream) else {
        opener.refuse(stream, "the link is carrying as many connections as it may");
        return;
      };
      let state = tunnels.clone();
      tokio::spawn(async move {
        match unless_abandoned(&mut halves.1, state.tunnels.open_here(tunnel, &host, port, job)).await {
          Some(Err(refusal)) => {
            answer(&halves, Some(&refusal)).await;
          },
          Some(Ok(far)) if answer(&halves, None).await => {
            splice(halves, far).await;
          },
          None | Some(Ok(_)) => {},
        }
      });
    },
    text: |_: String| {},
  };
  let (_texts, texts) = mpsc::channel(1);
  let stop = tokio_util::sync::CancellationToken::new();
  tokio::select! {
    () = drive(Axum, socket, streams.clone(), outgoing, texts, handlers, stop) => {},
    () = state.shutdown.cancelled() => {},
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_are_what_an_agent_s_flag_takes() {
    assert_eq!(tunnel_name(" Office ").unwrap(), "office");
    assert_eq!(tunnel_name("eu-west.lab_2").unwrap(), "eu-west.lab_2");
    for bad in ["", "-office", "has space", "a/b", "a:b", &"x".repeat(65)] {
      assert!(tunnel_name(bad).is_err(), "{bad}");
    }
  }

  #[test]
  fn the_quota_says_what_to_do() {
    let ApiError::Busy { code, message, .. } = over_quota(2) else {
      panic!("a refusal to wait on");
    };
    assert_eq!(code, "quota_exceeded");
    assert!(message.contains("at most 2"));
  }
}
