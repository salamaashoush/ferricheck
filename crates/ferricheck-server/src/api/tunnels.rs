//! Tunnels: an agent inside a customer's network (`ferricheck tunnel`)
//! connects out to the control plane, and jobs naming the tunnel reach
//! hosts on that network through it (see `crate::tunnel`).
//!
//! A tunnel belongs to a project. Its agents start with one of its keys,
//! each shown once and stored hashed; a key pins the tunnel, so several
//! agents with any of its keys form a pool, and a second key lets the
//! first be rotated without an outage. Its allowlist says what it may
//! reach: the control plane refuses anything else before routing, and the
//! agent checks again on the addresses it resolves. How many tunnels may
//! have an agent connected at once is the plan's.
//!
//! Status is computed here from the agents' live sockets and the last
//! quarter hour's traffic, so every screen, the CLI and the offline alert
//! (`engine::tunnels`) say the same thing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::mux::{Control, Handlers, Streams, drive, splice};
use ferricheck_core::protocol::is_outdated;
use ferricheck_core::tunnel::{
  AGENT_PROTOCOL, AgentMessage, Allowlist, Halves, JOB_STREAMS, MAX_MESSAGE, Opened, Refusal, answer, refuse_open,
  unless_abandoned,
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
use crate::api::locations::{Patch, VersionStatus};
use crate::api::runner::JobToken;
use crate::api::types::{Cursor, Page, ProjectFacet, required};
use crate::auth::{Opener, OrgAccess, ProjectAccess, Within};
use crate::crypto::{hash_token, new_token};
use crate::engine::locations::CONTROL_PLANE_VERSION;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;
use crate::tunnel::{Axum, Crossed, JobMeta, MAX_TARGETS, SOCKET_QUEUE, StreamKey};

pub const TUNNEL_KEY_PREFIX: &str = "fct";
/// An agent's sockets renew their rows this often; older rows belong to a
/// replica that went away.
pub const LIVE: &str = "90 seconds";
const MAX_SOCKETS: i16 = 8;
/// A tunnel whose connections fail this often over the last quarter hour,
/// out of at least [`DEGRADED_MIN_CONNECTIONS`], reads degraded.
pub const DEGRADED_SHARE: f64 = 0.2;
pub const DEGRADED_MIN_CONNECTIONS: i64 = 5;
/// An agent opens its sockets one after another when it starts or comes
/// back, so it is short of them only once it has been connected this long.
const RAMP: &str = "30 seconds";
/// Checks a refusal to delete a tunnel names.
const NAMED_IN_REFUSAL: usize = 5;

/// How to bring an agent up to date, wherever it runs.
pub const AGENT_UPGRADE: &str = concat!(
  "Upgrade it to ferricheck ",
  env!("CARGO_PKG_VERSION"),
  ": pull the new image or install the new binary, and start it again with a tunnel key in FERRICHECK_TUNNEL_KEY."
);

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org))
    .routes(routes!(list, create))
    .routes(routes!(create_ephemeral))
    .routes(routes!(close_ephemeral))
    .routes(routes!(get_tunnel, update, delete))
    .routes(routes!(install))
    .routes(routes!(list_agents))
    .routes(routes!(disconnect_agent))
    .routes(routes!(list_keys, create_key))
    .routes(routes!(revoke_key))
    .routes(routes!(streams))
}

/// The agents' sockets and goodbyes, the runners' job sockets and the
/// links between replicas, outside the request timeout.
pub fn sockets() -> axum::Router<AppState> {
  axum::Router::new()
    .route("/tunnel/v1/socket", axum::routing::get(agent_socket))
    .route("/tunnel/v1/goodbye", axum::routing::post(agent_goodbye))
    .route("/runner/v1/jobs/{job}/tunnel", axum::routing::get(job_socket))
    .route("/internal/v1/tunnels/link", axum::routing::get(link_socket))
}

// ── the API ──

/// How a tunnel stands, from its agents' sockets and its recent traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStatus {
  /// An agent holds a socket, and every agent holds the sockets it asked
  /// for.
  Online,
  /// Connected, but an agent connected for 30 seconds holds fewer sockets
  /// than it asked for, or over a fifth of the last 15 minutes' connections
  /// (at least 5) ended unreachable or timed out.
  Degraded,
  /// Had an agent, has none now.
  Offline,
  /// No agent ever connected.
  NeverConnected,
  /// An ephemeral tunnel whose run ended.
  Closed,
}

/// What went through the tunnel in the last hour.
#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRecent {
  pub connections: i64,
  /// Connections that did not reach their target, refused ones included.
  pub failed: i64,
  /// Refused because the allowlist does not cover the target.
  pub refused: i64,
  /// Asked for while no agent was connected.
  pub no_agent: i64,
  pub bytes_up: i64,
  pub bytes_down: i64,
}

/// The suite run an ephemeral tunnel was opened for.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelSuiteRun {
  pub id: Uuid,
  /// The suite the run belongs to, whose page holds it.
  pub suite_id: Uuid,
  pub branch: Option<String>,
  pub commit: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tunnel {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub name: String,
  pub description: String,
  /// What it may reach: `host:ports` entries, such as `localhost:3000`,
  /// `*.corp.example.com:443`, `10.0.0.0/8:*` or `[fd00::/8]:443`.
  pub allowlist: Vec<String>,
  /// Opened by `ferricheck run --tunnel` for one run.
  pub ephemeral: bool,
  pub status: TunnelStatus,
  /// Checks go through it, so being offline matters: an unused tunnel's
  /// status is shown calmly and never alerts.
  pub attention: bool,
  /// Agents holding a socket now.
  pub agents_online: i64,
  /// Sockets those agents hold, and the sum of the sockets they asked for.
  pub sockets: i64,
  pub sockets_wanted: i64,
  /// Online agents, connected for 30 seconds, holding fewer sockets than
  /// they asked for.
  pub short_agents: i64,
  /// Online agents older than the control plane.
  pub outdated_agents: i64,
  /// Connections in the last 15 minutes, and the share that ended
  /// unreachable or timed out, which [`TunnelStatus::Degraded`] reads.
  pub window_connections: i64,
  pub failure_share: f64,
  pub recent: TunnelRecent,
  /// Checks that send their traffic through it.
  pub checks: i64,
  /// Keys that were not revoked.
  pub keys: i64,
  /// Minutes without an agent, while checks use it, before admins are
  /// told; absent when the alert is off.
  pub offline_alert_minutes: Option<i32>,
  /// When the offline alert went out, until an agent returns.
  pub offline_alerted_at: Option<DateTime<Utc>>,
  /// When an agent last connected.
  pub last_connected_at: Option<DateTime<Utc>>,
  /// When the last agent left, while none is connected.
  pub offline_since: Option<DateTime<Utc>>,
  /// The oldest agent version the operator lets connect
  /// (`FERRICHECK_MIN_TUNNEL_VERSION`), when set.
  pub min_agent_version: Option<String>,
  /// The suite run an ephemeral tunnel carried.
  pub suite_run: Option<TunnelSuiteRun>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  /// An ephemeral tunnel whose run ended.
  pub closed_at: Option<DateTime<Utc>>,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  name: String,
  description: String,
  allowlist: Vec<String>,
  ephemeral: bool,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  closed_at: Option<DateTime<Utc>>,
  offline_alert_minutes: Option<i32>,
  offline_alerted_at: Option<DateTime<Utc>>,
  last_connected_at: Option<DateTime<Utc>>,
  last_left_at: Option<DateTime<Utc>>,
  checks: i64,
  keys: i64,
  agents_online: i64,
  sockets: i64,
  sockets_wanted: i64,
  short_agents: i64,
  versions: Vec<String>,
  window_connections: i64,
  window_failed: i64,
  hour_connections: i64,
  hour_failed: i64,
  hour_refused: i64,
  hour_no_agent: i64,
  hour_up: i64,
  hour_down: i64,
  suite_run_id: Option<Uuid>,
  suite_id: Option<Uuid>,
  suite_branch: Option<String>,
  suite_commit: Option<String>,
}

/// How a tunnel stands, by the rules [`TunnelStatus`] documents.
#[must_use]
pub fn status_of(
  closed: bool,
  agents_online: i64,
  short_agents: i64,
  window_connections: i64,
  failure_share: f64,
  ever_connected: bool,
) -> TunnelStatus {
  if closed {
    TunnelStatus::Closed
  } else if agents_online > 0 {
    let failing = window_connections >= DEGRADED_MIN_CONNECTIONS && failure_share > DEGRADED_SHARE;
    if short_agents > 0 || failing {
      TunnelStatus::Degraded
    } else {
      TunnelStatus::Online
    }
  } else if ever_connected {
    TunnelStatus::Offline
  } else {
    TunnelStatus::NeverConnected
  }
}

fn share(part: i64, whole: i64) -> f64 {
  let as_float = |count: i64| f64::from(i32::try_from(count).unwrap_or(i32::MAX));
  if whole <= 0 {
    return 0.0;
  }
  as_float(part) / as_float(whole)
}

fn to_tunnel(state: &AppState, row: Row) -> Tunnel {
  let failure_share = share(row.window_failed, row.window_connections);
  let ever = row.last_connected_at.is_some() || row.last_left_at.is_some();
  let status = status_of(
    row.closed_at.is_some(),
    row.agents_online,
    row.short_agents,
    row.window_connections,
    failure_share,
    ever,
  );
  let outdated = row
    .versions
    .iter()
    .filter(|version| is_outdated(version, CONTROL_PLANE_VERSION))
    .count();
  Tunnel {
    id: row.id,
    project_id: row.project_id,
    project_slug: row.project_slug,
    name: row.name,
    description: row.description,
    allowlist: row.allowlist,
    ephemeral: row.ephemeral,
    status,
    attention: !row.ephemeral && row.checks > 0,
    agents_online: row.agents_online,
    sockets: row.sockets,
    sockets_wanted: row.sockets_wanted,
    short_agents: row.short_agents,
    outdated_agents: i64::try_from(outdated).unwrap_or(i64::MAX),
    window_connections: row.window_connections,
    failure_share,
    recent: TunnelRecent {
      connections: row.hour_connections,
      failed: row.hour_failed,
      refused: row.hour_refused,
      no_agent: row.hour_no_agent,
      bytes_up: row.hour_up,
      bytes_down: row.hour_down,
    },
    checks: row.checks,
    keys: row.keys,
    offline_alert_minutes: row.offline_alert_minutes,
    offline_alerted_at: row.offline_alerted_at,
    last_connected_at: row.last_connected_at,
    offline_since: matches!(status, TunnelStatus::Offline)
      .then(|| row.last_left_at.or(row.last_connected_at))
      .flatten(),
    min_agent_version: state.config.min_tunnel_version.clone(),
    suite_run: row.suite_run_id.zip(row.suite_id).map(|(id, suite_id)| TunnelSuiteRun {
      id,
      suite_id,
      branch: row.suite_branch,
      commit: row.suite_commit,
    }),
    created_at: row.created_at,
    updated_at: row.updated_at,
    closed_at: row.closed_at,
  }
}

async fn fetch(state: &AppState, within: &Within, id: Option<Uuid>, filter: &TunnelQuery) -> ApiResult<Vec<Tunnel>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT t.id, t.project_id, p.slug AS project_slug, t.name, t.description, t.allowlist, t.ephemeral,
              t.created_at, t.updated_at, t.closed_at, t.offline_alert_minutes, t.offline_alerted_at,
              t.last_connected_at,
              (SELECT max(coalesce(s.disconnected_at, s.last_seen_at)) FROM tunnel_agent_sessions s
               WHERE s.tunnel_id = t.id) AS last_left_at,
              (SELECT count(*) FROM checks c WHERE c.tunnel_id = t.id) AS "checks!",
              (SELECT count(*) FROM tunnel_keys k WHERE k.tunnel_id = t.id AND k.revoked_at IS NULL) AS "keys!",
              live.agents AS "agents_online!", live.sockets AS "sockets!", live.wanted AS "sockets_wanted!",
              live.short AS "short_agents!", live.versions AS "versions!",
              win.total AS "window_connections!", win.failed AS "window_failed!",
              hour.total AS "hour_connections!", hour.failed AS "hour_failed!", hour.refused AS "hour_refused!",
              hour.no_agent AS "hour_no_agent!", hour.up AS "hour_up!", hour.down AS "hour_down!",
              sr.id AS "suite_run_id?", sr.suite_id AS "suite_id?", sr.branch AS suite_branch,
              sr.commit_sha AS suite_commit
       FROM tunnels t JOIN projects p ON p.id = t.project_id
       CROSS JOIN LATERAL (
         SELECT count(*) AS agents, coalesce(sum(a.sockets), 0)::bigint AS sockets,
                coalesce(sum(s.sockets_wanted), 0)::bigint AS wanted,
                count(*) FILTER (WHERE a.sockets < s.sockets_wanted
                                   AND s.connected_at < now() - $5::text::interval) AS short,
                coalesce(array_agg(s.version) FILTER (WHERE s.version IS NOT NULL), '{}') AS versions
         FROM (SELECT agent_id, count(*) AS sockets FROM tunnel_agents
               WHERE tunnel_id = t.id AND seen_at > now() - $3::text::interval GROUP BY agent_id) a
         JOIN tunnel_agent_sessions s ON s.tunnel_id = t.id AND s.agent_id = a.agent_id
       ) live
       CROSS JOIN LATERAL (
         SELECT coalesce(sum(streams), 0)::bigint AS total,
                coalesce(sum(streams) FILTER (WHERE outcome IN ('unreachable', 'timeout')), 0)::bigint AS failed
         FROM tunnel_streams WHERE tunnel_id = t.id AND last_at > now() - interval '15 minutes'
       ) win
       CROSS JOIN LATERAL (
         SELECT coalesce(sum(streams), 0)::bigint AS total,
                coalesce(sum(streams) FILTER (WHERE outcome <> 'ok'), 0)::bigint AS failed,
                coalesce(sum(streams) FILTER (WHERE outcome = 'refused'), 0)::bigint AS refused,
                coalesce(sum(streams) FILTER (WHERE outcome = 'no_agent'), 0)::bigint AS no_agent,
                coalesce(sum(bytes_up), 0)::bigint AS up, coalesce(sum(bytes_down), 0)::bigint AS down
         FROM tunnel_streams WHERE tunnel_id = t.id AND last_at > now() - interval '1 hour'
       ) hour
       LEFT JOIN LATERAL (
         SELECT r.id, r.suite_id, r.branch, r.commit_sha FROM suite_runs r WHERE r.tunnel_id = t.id AND t.ephemeral
         ORDER BY r.created_at LIMIT 1
       ) sr ON true
       WHERE ($1::uuid[] IS NULL OR t.project_id = ANY($1)) AND ($2::uuid IS NULL OR t.id = $2)
         AND ($6::uuid IS NULL OR p.org_id = $6) AND p.deleted_at IS NULL
         AND ($2::uuid IS NOT NULL OR $4 OR t.closed_at IS NULL)
       ORDER BY t.ephemeral, t.name, p.slug, t.id"#,
    within.projects(),
    id,
    LIVE,
    filter.closed,
    RAMP,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(|row| to_tunnel(state, row)).collect())
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Tunnel> {
  fetch(state, &Within::project(access), Some(id), &TunnelQuery::default())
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

/// List tunnels.
///
/// The project's tunnels, each with its status.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path), TunnelQuery),
  responses((status = 200, body = Page<Tunnel>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(query): Query<TunnelQuery>,
) -> ApiResult<Json<Page<Tunnel>>> {
  Ok(Json(Page::all(
    fetch(&state, &Within::project(&access), None, &query).await?,
  )))
}

/// List tunnels across projects.
///
/// The tunnels of every project the caller reaches, or of those `project`
/// names, each with its status.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/tunnels", tag = "tunnels", params(("org" = String, Path), TunnelQuery, ProjectFacet),
  responses((status = 200, body = Page<Tunnel>)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<TunnelQuery>,
  Query(facet): Query<ProjectFacet>,
) -> ApiResult<Json<Page<Tunnel>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(Page::all(fetch(&state, &within, None, &query).await?)))
}

/// Get a tunnel.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Tunnel)))]
async fn get_tunnel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Tunnel>> {
  Ok(Json(load(&state, &access, path.2).await?))
}

/// A name of lowercase letters, digits, `.`, `_` and `-`, as the CLI and
/// `deploy` files name it.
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

fn description(text: &str) -> ApiResult<String> {
  let text = text.trim();
  if text.chars().count() > 500 {
    return Err(ApiError::invalid(
      "description",
      "a description is at most 500 characters",
    ));
  }
  Ok(text.to_owned())
}

fn alert_minutes(minutes: Option<i32>) -> ApiResult<Option<i32>> {
  match minutes {
    Some(minutes) if !(1..=1440).contains(&minutes) => Err(ApiError::invalid(
      "offlineAlertMinutes",
      "the offline alert waits 1 to 1440 minutes",
    )),
    other => Ok(other),
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInput {
  pub name: String,
  #[serde(default)]
  pub allowlist: Vec<String>,
  #[serde(default)]
  pub description: String,
  /// Minutes without an agent, while checks use the tunnel, before admins
  /// are told: 5 unless given, `null` for no alert.
  #[serde(default)]
  #[schema(value_type = Option<i32>)]
  pub offline_alert_minutes: Patch<i32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelCreated {
  pub tunnel: Tunnel,
  /// The tunnel's first key, named `default`.
  pub key: TunnelKeyCreated,
}

struct Inserted {
  id: Uuid,
  key: Uuid,
  token: String,
}

/// Inserts a tunnel with its first key, `default`.
async fn insert(
  state: &AppState,
  access: &ProjectAccess,
  input: &TunnelInput,
  name: &str,
  list: &Allowlist,
  ephemeral: bool,
) -> ApiResult<Inserted> {
  let description = description(&input.description)?;
  let minutes = match input.offline_alert_minutes {
    Patch::Keep => Some(5),
    Patch::Clear => None,
    Patch::Set(minutes) => alert_minutes(Some(minutes))?,
  };
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO tunnels (org_id, project_id, name, allowlist, ephemeral, description, offline_alert_minutes,
                          created_by, api_key_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     ON CONFLICT (project_id, name) WHERE closed_at IS NULL DO NOTHING
     RETURNING id",
    access.org_id,
    access.project_id,
    name,
    &list.entries(),
    ephemeral,
    description,
    minutes.filter(|_| !ephemeral),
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
  let (key, token) = insert_key(&mut tx, access, id, "default", None).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "change": "created" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Inserted { id, key, token })
}

async fn created(state: &AppState, access: &ProjectAccess, inserted: Inserted) -> ApiResult<TunnelCreated> {
  let tunnel = load(state, access, inserted.id).await?;
  let key = keys(state, inserted.id, Some(inserted.key))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("tunnel key"))?;
  Ok(TunnelCreated {
    tunnel,
    key: TunnelKeyCreated {
      key,
      token: inserted.token,
    },
  })
}

/// Create a tunnel.
///
/// Creates a tunnel and its first key, which is shown once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path)),
  request_body = TunnelInput, responses((status = 201, body = TunnelCreated)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<TunnelInput>,
) -> ApiResult<(StatusCode, Json<TunnelCreated>)> {
  access.allow(ProjectAction::TunnelsEdit)?;
  keys_need_admin(&access)?;
  let name = tunnel_name(&input.name)?;
  let list = allowlist(&input.allowlist)?;
  let inserted = insert(&state, &access, &input, &name, &list, false).await?;
  Ok((StatusCode::CREATED, Json(created(&state, &access, inserted).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EphemeralInput {
  /// What the run's tests reach on the machine opening it, such as
  /// `localhost:3000`.
  pub allowlist: Vec<String>,
}

/// An ephemeral tunnel serves either a suite run (`ferricheck run --tunnel`)
/// or a browser session (`ferricheck session open --tunnel`).
fn allow_ephemeral(access: &ProjectAccess) -> ApiResult<()> {
  if let Err(err) = access.allow(ProjectAction::SuitesRun) {
    access.allow(ProjectAction::SessionsRun).map_err(|_| err)?;
  }
  Ok(())
}

/// Open a tunnel for one run.
///
/// Opens an ephemeral tunnel for one run or session, as
/// `ferricheck run --tunnel` and `ferricheck session open --tunnel` do:
/// scoped to what the run's tests or session reach, its key shown once, and
/// closed when it ends. Refused with 429 when the plan's tunnels are all
/// connected.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral", tag = "tunnels", params(("org" = String, Path), ("project" = String, Path)),
  request_body = EphemeralInput, responses((status = 201, body = TunnelCreated), (status = 429)))]
async fn create_ephemeral(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<EphemeralInput>,
) -> ApiResult<(StatusCode, Json<TunnelCreated>)> {
  allow_ephemeral(&access)?;
  let list = allowlist(&input.allowlist)?;
  if list.is_empty() {
    return Err(ApiError::invalid(
      "allowlist",
      "an ephemeral tunnel reaches at least one host",
    ));
  }
  let limits = state.effective_limits(&org_plan(&state, access.org_id).await?);
  if connected_tunnels(&state.db, access.org_id, None).await? >= limits.max_tunnels {
    return Err(over_quota(limits.max_tunnels));
  }
  let suffix: String = Uuid::now_v7().simple().to_string().chars().rev().take(8).collect();
  let name = format!("run-{suffix}");
  let input = TunnelInput {
    name: name.clone(),
    allowlist: input.allowlist,
    description: String::new(),
    offline_alert_minutes: Patch::Clear,
  };
  let inserted = insert(&state, &access, &input, &name, &list, true).await?;
  Ok((StatusCode::CREATED, Json(created(&state, &access, inserted).await?)))
}

/// Close a tunnel for one run.
///
/// Closes an ephemeral tunnel, as `ferricheck run --tunnel` does when its
/// run ends: its agents are dropped and its keys revoked, and its streams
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
  sqlx::query_scalar!(
    r#"SELECT coalesce(b.plan, 'free') AS "plan!"
       FROM organizations o LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.id = $1"#,
    org
  )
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

/// Refuses anything that answers or revokes a tunnel's key, making a tunnel
/// with its first key included, below the project's admin, whatever custom
/// role allows editing tunnels: an agent holding a key sees every request
/// the project's checks send through it, secrets included. A run's own
/// tunnel is the exception: its name is the run's, which nothing else
/// names, so it carries only the traffic of the run its caller started.
fn keys_need_admin(access: &ProjectAccess) -> ApiResult<()> {
  if access.role.at_least(ferricheck_core::ProjectRole::Admin) {
    Ok(())
  } else {
    Err(ApiError::Forbidden(
      "a tunnel's agents see every request the project's checks send through it, so only an admin manages its keys",
    ))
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
  /// Agents keep working: their key pins the tunnel, and the name they were
  /// started with is shown beside them.
  pub name: Option<String>,
  pub description: Option<String>,
  /// Replaces the allowlist; connected agents are told at once.
  pub allowlist: Option<Vec<String>>,
  /// 1 to 1440 minutes; `null` turns the alert off.
  #[serde(default)]
  #[schema(value_type = Option<i32>)]
  pub offline_alert_minutes: Patch<i32>,
}

/// Update a tunnel.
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
  if tunnel.ephemeral && changes.offline_alert_minutes != Patch::Keep {
    return Err(ApiError::invalid(
      "offlineAlertMinutes",
      "a run's tunnel lasts the run, so it has no offline alert",
    ));
  }
  let name = changes.name.as_deref().map(tunnel_name).transpose()?;
  if name.as_ref().is_some_and(|name| *name != tunnel.name) {
    if tunnel.ephemeral {
      return Err(ApiError::invalid(
        "name",
        "a run's tunnel keeps the name it was opened with",
      ));
    }
    // Later runs and deploys trust a tunnel by its name, so naming one
    // takes what keying it takes.
    keys_need_admin(&access)?;
  }
  let description = changes.description.as_deref().map(description).transpose()?;
  let minutes = alert_minutes(changes.offline_alert_minutes.value())?;
  let entries = changes
    .allowlist
    .as_deref()
    .map(allowlist)
    .transpose()?
    .map(|list| list.entries());
  let mut tx = state.db.begin().await?;
  let updated = sqlx::query!(
    "UPDATE tunnels SET name = coalesce($2, name), allowlist = coalesce($3, allowlist),
                        description = coalesce($4, description),
                        offline_alert_minutes = CASE WHEN $5 THEN $6 ELSE offline_alert_minutes END,
                        updated_at = now()
     WHERE id = $1 AND closed_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM tunnels o WHERE o.project_id = tunnels.project_id AND o.name = $2
                        AND o.id <> $1 AND o.closed_at IS NULL)
     RETURNING name, allowlist, description, offline_alert_minutes",
    id,
    name,
    entries.as_deref(),
    description,
    changes.offline_alert_minutes != Patch::Keep,
    minutes,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::invalid("name", "the project already has a tunnel by that name"))?;
  audit::record(
    &mut *tx,
    &access,
    "tunnel.updated",
    id,
    json!({ "before": { "name": tunnel.name, "allowlist": tunnel.allowlist, "description": tunnel.description,
                        "offlineAlertMinutes": tunnel.offline_alert_minutes },
            "after": { "name": updated.name, "allowlist": updated.allowlist, "description": updated.description,
                       "offlineAlertMinutes": updated.offline_alert_minutes } }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "change": "allowlist" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Delete a tunnel.
///
/// Deletes a tunnel; one a check still sends its traffic through is
/// refused, naming those checks. An ephemeral tunnel is closed instead,
/// keeping its run's streams; whoever opened it may close it.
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
  let mut tx = state.db.begin().await?;
  refuse_in_use(&mut tx, id).await?;
  sqlx::query!("DELETE FROM tunnels WHERE id = $1", id)
    .execute(&mut *tx)
    .await
    .map_err(|error| match &error {
      sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
        ApiError::Conflict("a check or secret store started using this tunnel; move it off first".to_owned())
      },
      _ => error.into(),
    })?;
  audit::record(&mut *tx, &access, "tunnel.deleted", id, json!({ "name": tunnel.name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "change": "deleted" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Refuses deleting a tunnel checks or secret stores go through, naming
/// the first of them.
async fn refuse_in_use(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid) -> ApiResult<()> {
  let stores = sqlx::query_scalar!(
    "SELECT name FROM secret_stores WHERE tunnel_id = $1 ORDER BY name FOR SHARE",
    id
  )
  .fetch_all(&mut **tx)
  .await?;
  if let Some(first) = stores.first() {
    return Err(ApiError::Conflict(match stores.len() {
      1 => format!("the secret store {first} is reached through this tunnel; move it off first"),
      n => format!(
        "{n} secret stores are reached through this tunnel ({}); move them off first",
        stores.join(", ")
      ),
    }));
  }
  let names = sqlx::query_scalar!(
    "SELECT name FROM checks WHERE tunnel_id = $1 ORDER BY name, id FOR SHARE",
    id
  )
  .fetch_all(&mut **tx)
  .await?;
  if names.is_empty() {
    return Ok(());
  }
  let shown: Vec<&str> = names.iter().take(NAMED_IN_REFUSAL).map(String::as_str).collect();
  let more = names.len().saturating_sub(shown.len());
  let listed = if more > 0 {
    format!("{} and {more} more", shown.join(", "))
  } else {
    shown.join(", ")
  };
  let (subject, pronoun) = if names.len() == 1 {
    ("check sends its traffic", "it")
  } else {
    ("checks send their traffic", "them")
  };
  Err(ApiError::Conflict(format!(
    "{} {subject} through this tunnel ({listed}); move {pronoun} off it first",
    names.len()
  )))
}

async fn close(state: &AppState, access: &ProjectAccess, tunnel: &Tunnel) -> ApiResult<StatusCode> {
  let own = opener_of(state, tunnel.id)
    .await?
    .is_some_and(|(_, opener)| Opener::of(&access.actor).opened(opener));
  if own {
    if let Err(err) = allow_ephemeral(access) {
      access.allow(ProjectAction::TunnelsEdit).map_err(|_| err)?;
    }
  } else {
    access.allow(ProjectAction::TunnelsEdit)?;
  }
  let mut tx = state.db.begin().await?;
  let closed = sqlx::query!(
    "UPDATE tunnels SET closed_at = now() WHERE id = $1 AND closed_at IS NULL",
    tunnel.id
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  if closed > 0 {
    sqlx::query!(
      "UPDATE tunnel_keys SET revoked_at = now() WHERE tunnel_id = $1 AND revoked_at IS NULL",
      tunnel.id
    )
    .execute(&mut *tx)
    .await?;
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
      EventKind::TunnelUpdated,
      json!({ "tunnelId": tunnel.id, "change": "closed" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// What the commands that start an agent need from this server.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInstall {
  /// The ferricheck tunnel image agents start from (`FERRICHECK_TUNNEL_IMAGE`
  /// on the control plane, or derived from `FERRICHECK_RUNNER_IMAGE`); absent
  /// when the operator named neither.
  pub image: Option<String>,
  /// The control plane's version; agents older than it are outdated.
  pub version: String,
  /// The oldest agent version allowed to connect, when the operator set one.
  pub min_agent_version: Option<String>,
}

fn resolve_tunnel_image(tunnel_image: Option<&str>, runner_image: Option<&str>) -> Option<String> {
  if let Some(image) = tunnel_image {
    return Some(image.to_owned());
  }
  let runner = runner_image?;
  if runner.contains("ferricheck-runner") {
    Some(runner.replacen("ferricheck-runner", "ferricheck-tunnel", 1))
  } else {
    None
  }
}

/// Get a tunnel's install commands.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/install", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = TunnelInstall)))]
async fn install(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<TunnelInstall>> {
  load(&state, &access, path.2).await?;
  Ok(Json(TunnelInstall {
    image: resolve_tunnel_image(
      state.config.tunnel_image.as_deref(),
      state.config.runner_image.as_deref(),
    ),
    version: CONTROL_PLANE_VERSION.to_owned(),
    min_agent_version: state.config.min_tunnel_version.clone(),
  }))
}

// ── agents ──

/// How an agent stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
  /// Holds a socket now.
  Online,
  /// Said goodbye when it stopped.
  Disconnected,
  /// Its sockets went away without a goodbye.
  Lost,
  /// An admin disconnected it, or revoked its key with its agents.
  Removed,
}

/// One `ferricheck-tunnel` process, from its first socket to its last.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelAgent {
  pub agent_id: Uuid,
  pub status: AgentStatus,
  pub hostname: Option<String>,
  pub version: Option<String>,
  /// `current`, `outdated` (older than the control plane) or
  /// `unsupported` (older than `FERRICHECK_MIN_TUNNEL_VERSION`).
  pub version_status: VersionStatus,
  /// Where it connects from.
  pub address: Option<String>,
  /// Sockets it holds now, and how many it keeps when all is well.
  pub sockets: i64,
  pub sockets_wanted: i16,
  /// Its own `--allow` list, which narrows the tunnel's; absent when none.
  pub allowlist: Option<Vec<String>>,
  /// The `--name` it was started with, when it gave one. The key decides
  /// the tunnel, so this differs from the tunnel's name after a rename.
  pub name_given: Option<String>,
  /// The key it connected with, while the key exists.
  pub key_id: Option<Uuid>,
  pub key_name: Option<String>,
  pub protocol: i16,
  /// When its current stretch of being connected began.
  pub connected_at: DateTime<Utc>,
  pub last_seen_at: DateTime<Utc>,
  pub disconnected_at: Option<DateTime<Utc>>,
  /// `goodbye`, `lost`, `kicked` or `key_revoked`, once it is gone.
  pub reason: Option<String>,
}

struct AgentRow {
  agent_id: Uuid,
  hostname: Option<String>,
  version: Option<String>,
  address: Option<String>,
  sockets: i64,
  sockets_wanted: i16,
  allowlist: Option<Vec<String>>,
  name_given: Option<String>,
  key_id: Option<Uuid>,
  key_name: Option<String>,
  protocol: i16,
  connected_at: DateTime<Utc>,
  last_seen_at: DateTime<Utc>,
  disconnected_at: Option<DateTime<Utc>>,
  reason: Option<String>,
}

/// How an agent reporting `version` stands against the control plane and
/// the operator's minimum.
#[must_use]
pub fn version_status(version: Option<&str>, minimum: Option<&str>) -> VersionStatus {
  match version {
    Some(version) if unsupported(version, minimum).is_some() => VersionStatus::Unsupported,
    Some(version) if is_outdated(version, CONTROL_PLANE_VERSION) => VersionStatus::Outdated,
    _ => VersionStatus::Current,
  }
}

/// Why an agent reporting `version` is refused, when the operator set a
/// minimum (`FERRICHECK_MIN_TUNNEL_VERSION`) it is older than.
#[must_use]
pub fn unsupported(version: &str, minimum: Option<&str>) -> Option<String> {
  let minimum = minimum.filter(|minimum| is_outdated(version, minimum))?;
  Some(format!(
    "this control plane accepts tunnel agents from ferricheck {minimum}, and this one runs {version}. {AGENT_UPGRADE}"
  ))
}

fn to_agent(state: &AppState, row: AgentRow) -> TunnelAgent {
  let status = match row.reason.as_deref() {
    Some("kicked" | "key_revoked") => AgentStatus::Removed,
    _ if row.sockets > 0 => AgentStatus::Online,
    Some("goodbye") => AgentStatus::Disconnected,
    _ => AgentStatus::Lost,
  };
  TunnelAgent {
    agent_id: row.agent_id,
    status,
    version_status: version_status(row.version.as_deref(), state.config.min_tunnel_version.as_deref()),
    hostname: row.hostname,
    version: row.version,
    address: row.address,
    sockets: row.sockets,
    sockets_wanted: row.sockets_wanted,
    allowlist: row.allowlist,
    name_given: row.name_given,
    key_id: row.key_id,
    key_name: row.key_name,
    protocol: row.protocol,
    connected_at: row.connected_at,
    last_seen_at: row.last_seen_at,
    disconnected_at: row.disconnected_at,
    reason: row.reason,
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AgentQuery {
  /// Include agents an admin disconnected or whose key was revoked with
  /// them.
  #[serde(default)]
  pub removed: bool,
}

/// List a tunnel's agents.
///
/// The tunnel's agents: the ones connected, then those that left in the
/// last 30 days, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), AgentQuery),
  responses((status = 200, body = Page<TunnelAgent>)))]
async fn list_agents(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<AgentQuery>,
) -> ApiResult<Json<Page<TunnelAgent>>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  Ok(Json(Page::all(agents(&state, id, query.removed).await?)))
}

pub async fn agents(state: &AppState, tunnel: Uuid, removed: bool) -> sqlx::Result<Vec<TunnelAgent>> {
  let rows = sqlx::query_as!(
    AgentRow,
    r#"SELECT s.agent_id, s.hostname, s.version, s.address, s.sockets_wanted, s.allowlist, s.name_given, s.key_id,
              k.name AS "key_name?", s.protocol, s.connected_at, s.last_seen_at, s.disconnected_at, s.reason,
              (SELECT count(*) FROM tunnel_agents a WHERE a.tunnel_id = s.tunnel_id AND a.agent_id = s.agent_id
                 AND a.seen_at > now() - $2::text::interval) AS "sockets!"
       FROM tunnel_agent_sessions s LEFT JOIN tunnel_keys k ON k.id = s.key_id
       WHERE s.tunnel_id = $1 AND ($3 OR s.reason IS NULL OR s.reason NOT IN ('kicked', 'key_revoked'))
       ORDER BY s.disconnected_at IS NOT NULL, s.reason IN ('kicked', 'key_revoked') NULLS FIRST,
                coalesce(s.disconnected_at, s.connected_at) DESC, s.agent_id"#,
    tunnel,
    LIVE,
    removed,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(|row| to_agent(state, row)).collect())
}

/// Disconnect a tunnel agent.
///
/// Drops one agent: each replica holding its sockets tells it to stop and
/// closes them, and the same process is refused if it tries again. A
/// process started again with a key that works connects as a new agent;
/// revoke the key to keep a host out.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents/{agent}/disconnect", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("agent" = Uuid, Path)),
  responses((status = 204), (status = 404)))]
async fn disconnect_agent(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id, agent) = path;
  let tunnel = manageable(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let hostname = sqlx::query_scalar!(
    "UPDATE tunnel_agent_sessions SET reason = 'kicked', disconnected_at = coalesce(disconnected_at, now())
     WHERE tunnel_id = $1 AND agent_id = $2 AND (reason IS NULL OR reason NOT IN ('kicked', 'key_revoked'))
     RETURNING hostname",
    id,
    agent,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("agent"))?;
  audit::record(
    &mut *tx,
    &access,
    "tunnel.agent_disconnected",
    id,
    json!({ "name": tunnel.name, "agentId": agent, "hostname": hostname }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "change": "agent_disconnected", "agentId": agent }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

// ── keys ──

/// A secret agents start with. Any number of agents can use one; each
/// appears by itself when it connects.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelKey {
  pub id: Uuid,
  pub tunnel_id: Uuid,
  pub name: String,
  /// The key's last four characters, to tell it apart once it is no
  /// longer shown.
  pub last_four: String,
  /// Agents connected with it now.
  pub agents: i64,
  pub created_at: DateTime<Utc>,
  /// Who made it, while that account exists.
  pub created_by: Option<String>,
  /// When an agent last connected with it.
  pub last_used_at: Option<DateTime<Utc>>,
  /// After this no agent can connect with it.
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TunnelKeyCreated {
  pub key: TunnelKey,
  /// Shown once. Start agents with `FERRICHECK_TUNNEL_KEY=<token>`.
  pub token: String,
}

/// List a tunnel's keys.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<TunnelKey>)))]
async fn list_keys(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Page<TunnelKey>>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  Ok(Json(Page::all(keys(&state, id, None).await?)))
}

/// The tunnel's keys that were not revoked, oldest first, or the one named.
async fn keys(state: &AppState, tunnel: Uuid, only: Option<Uuid>) -> ApiResult<Vec<TunnelKey>> {
  Ok(
    sqlx::query_as!(
      TunnelKey,
      r#"SELECT k.id, k.tunnel_id, k.name, k.last_four, k.created_at, u.name AS "created_by?", k.last_used_at,
                k.expires_at,
                (SELECT count(DISTINCT a.agent_id) FROM tunnel_agents a
                 WHERE a.key_id = k.id AND a.seen_at > now() - $3::text::interval) AS "agents!"
         FROM tunnel_keys k LEFT JOIN users u ON u.id = k.created_by
         WHERE k.tunnel_id = $1 AND k.revoked_at IS NULL AND ($2::uuid IS NULL OR k.id = $2)
         ORDER BY k.created_at, k.id"#,
      tunnel,
      only,
      LIVE,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

async fn insert_key(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  tunnel: Uuid,
  name: &str,
  expires_at: Option<DateTime<Utc>>,
) -> ApiResult<(Uuid, String)> {
  let token = new_token(TUNNEL_KEY_PREFIX);
  let last_four = ferricheck_core::text::suffix(&token, 4);
  let id = sqlx::query_scalar!(
    "INSERT INTO tunnel_keys (tunnel_id, name, token_hash, last_four, created_by, expires_at)
     VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    tunnel,
    name,
    hash_token(&token),
    last_four,
    access.actor.user_id(),
    expires_at,
  )
  .fetch_one(&mut **tx)
  .await?;
  audit::record(
    &mut **tx,
    access,
    "tunnel_key.created",
    id,
    json!({ "name": name, "tunnel": tunnel, "expiresAt": expires_at }),
  )
  .await?;
  Ok((id, token))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelKeyInput {
  pub name: String,
  /// Fixed at creation; absent for a key that never expires.
  pub expires_at: Option<DateTime<Utc>>,
}

/// Create a tunnel key.
///
/// A new key for the tunnel, shown once. The others keep working, so agents
/// can be moved onto it before the old one is revoked.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = TunnelKeyInput,
  responses((status = 201, body = TunnelKeyCreated)))]
async fn create_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<TunnelKeyInput>,
) -> ApiResult<(StatusCode, Json<TunnelKeyCreated>)> {
  let (_, _, id) = path;
  let tunnel = manageable(&state, &access, id).await?;
  keys_need_admin(&access)?;
  if tunnel.ephemeral {
    return Err(ApiError::Conflict(
      "a run's tunnel keeps the one key it was opened with".to_owned(),
    ));
  }
  let name = required("name", &input.name, 60)?;
  if input.expires_at.is_some_and(|at| at <= Utc::now()) {
    return Err(ApiError::invalid("expiresAt", "the expiry is in the past"));
  }
  let mut tx = state.db.begin().await?;
  let (key, token) = insert_key(&mut tx, &access, id, &name, input.expires_at).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "keyId": key, "change": "key_created" }),
  )
  .await?;
  tx.commit().await?;
  let key = keys(&state, id, Some(key))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("tunnel key"))?;
  Ok((StatusCode::CREATED, Json(TunnelKeyCreated { key, token })))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RevokeTunnelKeyQuery {
  /// Also drop the agents connected with the key, as after a leak. Without
  /// it they keep their sockets, which makes rotation painless; a socket
  /// they open again is refused.
  #[serde(default)]
  pub disconnect: bool,
}

/// Revoke a tunnel key.
///
/// Revokes the key: no agent can connect with it again. With `disconnect`,
/// the agents connected with it are told to stop.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys/{key}", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("key" = Uuid, Path), RevokeTunnelKeyQuery),
  responses((status = 204)))]
async fn revoke_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Query(query): Query<RevokeTunnelKeyQuery>,
) -> ApiResult<StatusCode> {
  let (_, _, id, key) = path;
  let tunnel = manageable(&state, &access, id).await?;
  keys_need_admin(&access)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "UPDATE tunnel_keys SET revoked_at = now() WHERE id = $1 AND tunnel_id = $2 AND revoked_at IS NULL
     RETURNING name",
    key,
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("tunnel key"))?;
  let removed = if query.disconnect {
    sqlx::query!(
      "UPDATE tunnel_agent_sessions SET reason = 'key_revoked', disconnected_at = coalesce(disconnected_at, now())
       WHERE key_id = $1 AND (reason IS NULL OR reason = 'lost')",
      key
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
  } else {
    0
  };
  audit::record(
    &mut *tx,
    &access,
    "tunnel_key.revoked",
    key,
    json!({ "name": name, "tunnel": id, "agentsDisconnected": removed }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": id, "keyId": key, "change": "key_revoked", "disconnect": query.disconnect }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

// ── traffic ──

/// What a job sent through a tunnel to one target, ending one way.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStream {
  pub id: Uuid,
  pub tunnel_id: Uuid,
  pub job_id: Uuid,
  /// `run`, `trial`, `suite` or `session`.
  pub job_kind: String,
  pub check_id: Option<Uuid>,
  pub check_name: Option<String>,
  pub suite_run_id: Option<Uuid>,
  /// The suite of the suite run, whose page holds it.
  pub suite_id: Option<Uuid>,
  pub session_id: Option<Uuid>,
  /// The check run the job recorded, when it was one.
  pub run_id: Option<Uuid>,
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

/// What matched a traffic filter, by outcome.
#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrafficTotals {
  pub connections: i64,
  /// Connections that did not reach their target.
  pub failed: i64,
  pub bytes_up: i64,
  pub bytes_down: i64,
  pub by_outcome: Vec<OutcomeTotal>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeTotal {
  pub outcome: String,
  pub connections: i64,
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelTraffic {
  pub items: Vec<TunnelStream>,
  pub next_cursor: Option<Uuid>,
  /// Over everything the filter matches, not just this page.
  pub totals: TrafficTotals,
}

const OUTCOMES: [&str; 5] = ["ok", "refused", "unreachable", "no_agent", "timeout"];

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TrafficQuery {
  /// Outcomes to include, comma-separated: `ok`, `refused`, `unreachable`,
  /// `no_agent`, `timeout`.
  pub outcome: Option<String>,
  /// The job kind: `run`, `trial`, `suite` or `session`.
  pub kind: Option<String>,
  /// Part of the target's host.
  pub host: Option<String>,
  /// Only what was last seen after this.
  pub since: Option<DateTime<Utc>>,
  /// One job's traffic.
  pub job: Option<Uuid>,
  pub before: Option<Uuid>,
  pub limit: Option<u32>,
}

fn outcomes(given: Option<&str>) -> ApiResult<Option<Vec<String>>> {
  let Some(given) = given.map(str::trim).filter(|given| !given.is_empty()) else {
    return Ok(None);
  };
  let picked: Vec<String> = given.split(',').map(|one| one.trim().to_owned()).collect();
  if let Some(bad) = picked.iter().find(|one| !OUTCOMES.contains(&one.as_str())) {
    return Err(ApiError::invalid(
      "outcome",
      format!("{bad} is not an outcome: use {}", OUTCOMES.join(", ")),
    ));
  }
  Ok(Some(picked))
}

/// List a tunnel's traffic.
///
/// What jobs sent through the tunnel, newest first, one row per job,
/// target and outcome, with totals over everything the filter matches.
/// Kept 7 days.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/streams", tag = "tunnels",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), TrafficQuery),
  responses((status = 200, body = TunnelTraffic)))]
async fn streams(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<TrafficQuery>,
) -> ApiResult<Json<TunnelTraffic>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  Ok(Json(traffic(&state, Some(id), &query).await?))
}

/// One tunnel's traffic, or with no tunnel, one job's wherever it went.
pub async fn traffic(state: &AppState, tunnel: Option<Uuid>, query: &TrafficQuery) -> ApiResult<TunnelTraffic> {
  let picked = outcomes(query.outcome.as_deref())?;
  let kind = query.kind.as_deref().map(str::trim).filter(|kind| !kind.is_empty());
  let host = query
    .host
    .as_deref()
    .map(str::trim)
    .filter(|host| !host.is_empty())
    .map(str::to_ascii_lowercase);
  let cursor = Cursor {
    before: query.before,
    limit: query.limit,
  };
  let limit = cursor.limit();
  // The page and its totals read one snapshot, so a stream recorded in
  // between cannot count in one and be missing from the other.
  let mut tx = state.db.begin().await?;
  sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
    .execute(&mut *tx)
    .await?;
  let rows = sqlx::query_as!(
    TunnelStream,
    r#"SELECT s.id, s.tunnel_id, s.job_id, s.job_kind, s.check_id, c.name AS "check_name?", s.suite_run_id,
              (SELECT sr.suite_id FROM suite_runs sr WHERE sr.id = s.suite_run_id) AS suite_id, s.session_id, (SELECT r.id FROM runs r WHERE r.job_id = s.job_id LIMIT 1) AS run_id, s.host, s.port,
              s.outcome, s.streams, s.bytes_up, s.bytes_down, s.duration_ms, s.max_duration_ms, s.error, s.first_at,
              s.last_at
       FROM tunnel_streams s LEFT JOIN checks c ON c.id = s.check_id
       WHERE ($1::uuid IS NULL OR s.tunnel_id = $1) AND s.id < $2
         AND ($3::text[] IS NULL OR s.outcome = ANY($3)) AND ($4::text IS NULL OR s.job_kind = $4)
         AND ($5::text IS NULL OR strpos(s.host, $5) > 0) AND ($6::timestamptz IS NULL OR s.last_at > $6)
         AND ($7::uuid IS NULL OR s.job_id = $7)
       ORDER BY s.id DESC LIMIT $8"#,
    tunnel,
    cursor.before(),
    picked.as_deref(),
    kind,
    host.as_deref(),
    query.since,
    query.job,
    limit + 1,
  )
  .fetch_all(&mut *tx)
  .await?;
  let page = Page::from_overfetch(rows, limit, |row| row.id);
  let by_outcome = sqlx::query!(
    r#"SELECT s.outcome, coalesce(sum(s.streams), 0)::bigint AS "connections!",
              coalesce(sum(s.bytes_up), 0)::bigint AS "up!", coalesce(sum(s.bytes_down), 0)::bigint AS "down!"
       FROM tunnel_streams s
       WHERE ($1::uuid IS NULL OR s.tunnel_id = $1)
         AND ($2::text[] IS NULL OR s.outcome = ANY($2)) AND ($3::text IS NULL OR s.job_kind = $3)
         AND ($4::text IS NULL OR strpos(s.host, $4) > 0) AND ($5::timestamptz IS NULL OR s.last_at > $5)
         AND ($6::uuid IS NULL OR s.job_id = $6)
       GROUP BY s.outcome ORDER BY s.outcome"#,
    tunnel,
    picked.as_deref(),
    kind,
    host.as_deref(),
    query.since,
    query.job,
  )
  .fetch_all(&mut *tx)
  .await?;
  tx.commit().await?;
  let mut totals = TrafficTotals::default();
  for row in by_outcome {
    totals.connections += row.connections;
    if row.outcome != "ok" {
      totals.failed += row.connections;
    }
    totals.bytes_up += row.up;
    totals.bytes_down += row.down;
    totals.by_outcome.push(OutcomeTotal {
      outcome: row.outcome,
      connections: row.connections,
    });
  }
  Ok(TunnelTraffic {
    items: page.items,
    next_cursor: page.next_cursor,
    totals,
  })
}

/// Who opened tunnel `id`: the person, the key, and for a key a CI job
/// exchanged, that job.
async fn opener_of(state: &AppState, id: Uuid) -> sqlx::Result<Option<(bool, Opener)>> {
  let row = sqlx::query!(
    "SELECT t.ephemeral, t.created_by, t.api_key_id, k.ci_job FROM tunnels t
     LEFT JOIN api_keys k ON k.id = t.api_key_id WHERE t.id = $1",
    id
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(row.map(|row| {
    (
      row.ephemeral,
      Opener {
        user: row.created_by,
        key: row.api_key_id,
        job: row.ci_job,
      },
    )
  }))
}

/// Whether `caller` may send work through tunnel `id` of `project`: one of
/// the project's, open, and if it is a run's, opened by `caller`.
pub(crate) async fn usable(state: &AppState, project: Uuid, id: Uuid, caller: Opener) -> ApiResult<bool> {
  let open = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM tunnels WHERE id = $1 AND project_id = $2 AND closed_at IS NULL) AS "e!""#,
    id,
    project
  )
  .fetch_one(&state.db)
  .await?;
  Ok(
    open
      && opener_of(state, id)
        .await?
        .is_some_and(|(ephemeral, opener)| !ephemeral || caller.opened(opener)),
  )
}

/// The tunnel a job names, by id or by name in `project`, checked to be
/// one it may use: not closed, in the same project. A name means a tunnel
/// an admin made and keyed; a run's own tunnel is reached only by its id,
/// by whoever opened it ([`Opener::opened`]: a later token of the same CI
/// job too), so no one can stand theirs in for a name others trust.
pub(crate) async fn resolve(state: &AppState, project: Uuid, given: &str, caller: Opener) -> ApiResult<Uuid> {
  let given = given.trim();
  let id = given.parse::<Uuid>().ok();
  let found = sqlx::query_scalar!(
    "SELECT id FROM tunnels WHERE project_id = $1 AND closed_at IS NULL
       AND ((NOT ephemeral AND (id = $2 OR ($2::uuid IS NULL AND name = $3))) OR (ephemeral AND id = $2))",
    project,
    id,
    given.to_ascii_lowercase(),
  )
  .fetch_optional(&state.db)
  .await?;
  match found {
    Some(found) if usable(state, project, found, caller).await? => Ok(found),
    _ => Err(ApiError::invalid(
      "tunnel",
      format!("the project has no tunnel {given}"),
    )),
  }
}

/// A tunnel as something else names it: a check, a run, a suite run or a
/// session.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRef {
  pub id: Uuid,
  pub name: String,
  pub ephemeral: bool,
}

// ── the agent's sockets ──

#[derive(Debug, Deserialize)]
pub struct AgentParams {
  agent: Uuid,
  #[serde(default)]
  connection: i16,
  /// The sockets the agent keeps.
  sockets: Option<i16>,
  /// The name it was started with, recorded only.
  name: Option<String>,
  hostname: Option<String>,
  version: Option<String>,
  protocol: Option<u32>,
  /// Its own allowlist, space-separated.
  allow: Option<String>,
}

pub(crate) struct AgentTunnel {
  pub id: Uuid,
  pub org_id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub allowlist: Vec<String>,
  pub plan: String,
  pub key_id: Uuid,
}

fn client_address(headers: &HeaderMap, state: &AppState, peer: std::net::SocketAddr) -> String {
  if state.config.trust_proxy
    && let Some(forwarded) = crate::auth::forwarded_for(headers)
  {
    return forwarded.to_string();
  }
  peer.ip().to_string()
}

fn bearer(headers: &HeaderMap) -> ApiResult<&str> {
  headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| token.starts_with(&format!("{TUNNEL_KEY_PREFIX}_")))
    .ok_or(ApiError::Unauthenticated)
}

/// Refuses an agent of a protocol before this one, or older than the
/// operator's minimum, with `426` and how to upgrade, so it stops rather
/// than retrying.
fn supported(state: &AppState, params: &AgentParams) -> ApiResult<()> {
  let protocol = params.protocol.unwrap_or(1);
  if protocol < AGENT_PROTOCOL {
    return Err(ApiError::UpgradeRequired(format!(
      "this control plane speaks tunnel agent protocol {AGENT_PROTOCOL}, and this agent speaks {protocol}. {AGENT_UPGRADE}"
    )));
  }
  if let Some(reason) = params
    .version
    .as_deref()
    .and_then(|version| unsupported(version, state.config.min_tunnel_version.as_deref()))
  {
    return Err(ApiError::UpgradeRequired(reason));
  }
  Ok(())
}

/// The agent's own allowlist, as it reported it.
fn own_allowlist(params: &AgentParams) -> ApiResult<Option<Vec<String>>> {
  let Some(given) = params.allow.as_deref().map(str::trim).filter(|given| !given.is_empty()) else {
    return Ok(None);
  };
  let entries: Vec<String> = given.split_whitespace().map(str::to_owned).collect();
  let list = Allowlist::parse(&entries).map_err(|error| ApiError::BadRequest(format!("allow: {error}")))?;
  Ok(Some(list.entries()))
}

/// An agent's socket, named by one of its tunnel's keys. The key decides
/// the tunnel; the name the agent was started with is recorded, so a
/// renamed tunnel keeps its agents.
async fn agent_socket(
  State(state): State<AppState>,
  headers: HeaderMap,
  axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
  Query(params): Query<AgentParams>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  supported(&state, &params)?;
  let token = bearer(&headers)?;
  let tunnel = sqlx::query_as!(
    AgentTunnel,
    r#"SELECT t.id, t.org_id, t.project_id, t.name, t.allowlist,
              coalesce(b.plan, 'free') AS "plan!", k.id AS key_id
       FROM tunnel_keys k JOIN tunnels t ON t.id = k.tunnel_id
       JOIN organizations o ON o.id = t.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN organization_billing b ON b.org_id = o.id
       JOIN projects p ON p.id = t.project_id AND p.deleted_at IS NULL
       WHERE k.token_hash = $1 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())
         AND t.closed_at IS NULL"#,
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
  if let Some(reason) = removed_reason(&state, tunnel.id, params.agent).await? {
    return Err(ApiError::Gone(reason));
  }
  if !(0..MAX_SOCKETS).contains(&params.connection) {
    return Err(ApiError::BadRequest(format!(
      "an agent keeps at most {MAX_SOCKETS} sockets"
    )));
  }
  let wanted = params.sockets.unwrap_or(1);
  if !(1..=MAX_SOCKETS).contains(&wanted) {
    return Err(ApiError::BadRequest(format!(
      "sockets: an agent keeps 1 to {MAX_SOCKETS}"
    )));
  }
  let own = own_allowlist(&params)?;
  let max = state.effective_limits(&tunnel.plan).max_tunnels;
  if connected_tunnels(&state.db, tunnel.org_id, Some(tunnel.id)).await? >= max {
    return Err(over_quota(max));
  }
  let address = client_address(&headers, &state, peer);
  Ok(
    upgrade
      .max_message_size(MAX_MESSAGE + 64)
      .on_upgrade(move |socket| async move {
        let hello = Hello {
          params: &params,
          own: own.as_deref(),
          wanted,
          address: &address,
        };
        if let Err(error) = serve_agent(&state, &tunnel, &hello, socket).await {
          tracing::warn!(tunnel = %tunnel.id, error = %format!("{error:#}"), "tunnel agent connection failed");
        }
      }),
  )
}

/// Why an agent process may not connect again: an admin dropped it, or
/// revoked its key with it.
async fn removed_reason(state: &AppState, tunnel: Uuid, agent: Uuid) -> sqlx::Result<Option<String>> {
  let reason = sqlx::query_scalar!(
    "SELECT reason FROM tunnel_agent_sessions WHERE tunnel_id = $1 AND agent_id = $2
       AND reason IN ('kicked', 'key_revoked')",
    tunnel,
    agent,
  )
  .fetch_optional(&state.db)
  .await?
  .flatten();
  Ok(reason.map(|reason| stop_reason(&reason).to_owned()))
}

/// What an agent is told when it is stopped for `reason`.
#[must_use]
pub fn stop_reason(reason: &str) -> &'static str {
  match reason {
    "key_revoked" => "the key this agent started with was revoked, and its agents with it",
    "deleted" => "the tunnel was deleted",
    "closed" => "the tunnel's run ended",
    _ => "an admin disconnected this agent; start it again to connect as a new agent",
  }
}

struct Hello<'a> {
  params: &'a AgentParams,
  own: Option<&'a [String]>,
  wanted: i16,
  address: &'a str,
}

/// Records the socket, and the agent when it is new or back, under the
/// organization's lock, so two agents of different tunnels cannot both
/// take the plan's last place.
async fn hold(state: &AppState, tunnel: &AgentTunnel, hello: &Hello<'_>) -> anyhow::Result<Option<Uuid>> {
  let params = hello.params;
  let clip = |text: Option<&str>, max: usize| text.map(|text| text.chars().take(max).collect::<String>());
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", tunnel.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let max = state.effective_limits(&tunnel.plan).max_tunnels;
  if connected_tunnels(&mut *tx, tunnel.org_id, Some(tunnel.id)).await? >= max {
    return Ok(None);
  }
  let hostname = clip(params.hostname.as_deref(), 200);
  let version = clip(params.version.as_deref(), 60);
  let opened = sqlx::query_scalar!(
    r#"INSERT INTO tunnel_agent_sessions (tunnel_id, agent_id, key_id, hostname, version, address, name_given,
                                          sockets_wanted, allowlist, protocol)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
       ON CONFLICT (tunnel_id, agent_id) DO UPDATE SET
         key_id = EXCLUDED.key_id, hostname = EXCLUDED.hostname, version = EXCLUDED.version,
         address = EXCLUDED.address, name_given = EXCLUDED.name_given, sockets_wanted = EXCLUDED.sockets_wanted,
         allowlist = EXCLUDED.allowlist, protocol = EXCLUDED.protocol, last_seen_at = now(),
         connected_at = CASE WHEN tunnel_agent_sessions.disconnected_at IS NULL
                             THEN tunnel_agent_sessions.connected_at ELSE now() END,
         disconnected_at = NULL, reason = NULL
       WHERE tunnel_agent_sessions.reason IS NULL OR tunnel_agent_sessions.reason IN ('goodbye', 'lost')
       RETURNING old.disconnected_at IS NOT NULL OR old.agent_id IS NULL AS "opened!""#,
    tunnel.id,
    params.agent,
    tunnel.key_id,
    hostname,
    version,
    hello.address,
    clip(params.name.as_deref(), 64),
    hello.wanted,
    hello.own,
    i16::try_from(params.protocol.unwrap_or(AGENT_PROTOCOL)).unwrap_or(i16::MAX),
  )
  .fetch_optional(&mut *tx)
  .await?;
  let Some(opened) = opened else {
    // Removed between the check and now.
    return Ok(None);
  };
  let row = sqlx::query_scalar!(
    "INSERT INTO tunnel_agents (tunnel_id, agent_id, connection, hostname, version, address, replica, relay_url,
                                key_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    tunnel.id,
    params.agent,
    params.connection,
    hostname,
    version,
    hello.address,
    state.relay.replica,
    state.config.internal_url.as_ref().map(url::Url::as_str),
    tunnel.key_id,
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE tunnel_keys SET last_used_at = now() WHERE id = $1",
    tunnel.key_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!("UPDATE tunnels SET last_connected_at = now() WHERE id = $1", tunnel.id)
    .execute(&mut *tx)
    .await?;
  publish(
    &mut *tx,
    tunnel.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": tunnel.id, "agentId": params.agent,
            "change": if opened { "agent_connected" } else { "agents" } }),
  )
  .await?;
  tx.commit().await?;
  Ok(Some(row))
}

/// Forgets a socket; the agent's last one gone without a goodbye leaves it
/// lost.
async fn release(state: &AppState, tunnel: &AgentTunnel, agent: Uuid, row: Uuid) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  // `hold` updates this row before adding a socket, so waiting on its lock
  // lets the check below see a socket the agent reopened meanwhile instead
  // of marking a connected agent lost.
  sqlx::query!(
    "SELECT 1 AS locked FROM tunnel_agent_sessions WHERE tunnel_id = $1 AND agent_id = $2 FOR UPDATE",
    tunnel.id,
    agent,
  )
  .fetch_optional(&mut *tx)
  .await?;
  sqlx::query!("DELETE FROM tunnel_agents WHERE id = $1", row)
    .execute(&mut *tx)
    .await?;
  let lost = sqlx::query!(
    "UPDATE tunnel_agent_sessions s SET disconnected_at = now(), reason = 'lost', last_seen_at = now()
     WHERE s.tunnel_id = $1 AND s.agent_id = $2 AND s.disconnected_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = $1 AND a.agent_id = $2
                       AND a.seen_at > now() - $3::text::interval)",
    tunnel.id,
    agent,
    LIVE,
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  publish(
    &mut *tx,
    tunnel.org_id,
    Some(tunnel.project_id),
    EventKind::TunnelUpdated,
    json!({ "tunnelId": tunnel.id, "agentId": agent, "change": if lost > 0 { "agent_lost" } else { "agents" } }),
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
  hello: &Hello<'_>,
  socket: WebSocket,
) -> anyhow::Result<()> {
  let params = hello.params;
  let Some(row) = hold(state, tunnel, hello).await? else {
    close_with(socket, 1013, "the plan's tunnels are all connected").await;
    return Ok(());
  };
  let (agent, outbox) = state.tunnels.attach(row, tunnel.id, params.agent, Some(tunnel.key_id));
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
  release(state, tunnel, params.agent, row).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Goodbye {
  agent: Uuid,
}

/// An agent stopping on purpose, so its silence reads as disconnected
/// rather than lost. It may come before or after its sockets close.
async fn agent_goodbye(
  State(state): State<AppState>,
  headers: HeaderMap,
  Json(goodbye): Json<Goodbye>,
) -> ApiResult<StatusCode> {
  let token = bearer(&headers)?;
  let mut tx = state.db.begin().await?;
  let said = sqlx::query!(
    "UPDATE tunnel_agent_sessions s SET disconnected_at = now(), reason = 'goodbye', last_seen_at = now()
     FROM tunnel_keys k JOIN tunnels t ON t.id = k.tunnel_id
     WHERE k.token_hash = $1 AND s.tunnel_id = k.tunnel_id AND s.agent_id = $2
       AND (s.reason IS NULL OR s.reason = 'lost')
     RETURNING t.id, t.org_id, t.project_id",
    hash_token(token),
    goodbye.agent,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(tunnel) = said {
    publish(
      &mut *tx,
      tunnel.org_id,
      Some(tunnel.project_id),
      EventKind::TunnelUpdated,
      json!({ "tunnelId": tunnel.id, "agentId": goodbye.agent, "change": "agent_goodbye" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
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
  fn names_are_what_the_cli_takes() {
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

  #[test]
  fn status_follows_sockets_and_failures() {
    assert_eq!(status_of(true, 2, 0, 0, 0.0, true), TunnelStatus::Closed);
    assert_eq!(status_of(false, 0, 0, 0, 0.0, false), TunnelStatus::NeverConnected);
    assert_eq!(status_of(false, 0, 0, 0, 0.0, true), TunnelStatus::Offline);
    assert_eq!(status_of(false, 1, 0, 0, 0.0, true), TunnelStatus::Online);
    assert_eq!(
      status_of(false, 2, 1, 0, 0.0, true),
      TunnelStatus::Degraded,
      "a socket short"
    );
    assert_eq!(
      status_of(false, 1, 0, 4, 1.0, true),
      TunnelStatus::Online,
      "too few connections to judge by"
    );
    assert_eq!(
      status_of(false, 1, 0, 10, 0.2, true),
      TunnelStatus::Online,
      "a fifth exactly"
    );
    assert_eq!(status_of(false, 1, 0, 10, 0.3, true), TunnelStatus::Degraded);
  }

  #[test]
  fn an_old_agent_is_told_how_to_upgrade() {
    let reason = unsupported("0.1.0", Some("0.2.0")).unwrap();
    assert!(reason.contains("from ferricheck 0.2.0"), "{reason}");
    assert!(reason.contains("FERRICHECK_TUNNEL_KEY"), "{reason}");
    assert!(unsupported("0.2.0", Some("0.2.0")).is_none());
    assert_eq!(version_status(Some("0.0.1"), Some("0.0.2")), VersionStatus::Unsupported);
  }
}
