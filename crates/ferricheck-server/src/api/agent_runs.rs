//! The built-in agent's runs (`crate::agent`): starting an author run,
//! reading a run with its transcript and what it proposes, cancelling it,
//! taking its browser over and handing it back, deciding its proposals,
//! starting an incident's run by hand, and a project's agent settings.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{BrowserName, ColorScheme, Geolocation, Viewport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::agent::{self, AgentSessionOptions, Autonomy, Budget, Kind, NewRun, Settings};
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet, non_empty};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org))
    .routes(routes!(list, start))
    .routes(routes!(get_run))
    .routes(routes!(cancel))
    .routes(routes!(take_over))
    .routes(routes!(hand_back))
    .routes(routes!(approve))
    .routes(routes!(reject))
    .routes(routes!(start_incident))
    .routes(routes!(get_settings, put_settings))
}

/// What a run has used of its budget.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentUsed)]
pub struct Used {
  pub turns: i32,
  /// Wall-clock seconds, not counting time spent waiting on a person.
  pub seconds: i64,
  /// Model cost in millionths of a US dollar.
  pub cost_micros: i64,
}

/// One entry of a run's transcript, as the run page shows it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentTranscriptEntry)]
pub struct TranscriptEntry {
  /// `brief` (what the run was given), `text` (the agent's words),
  /// `thinking`, `tool_call` or `tool_result`.
  pub kind: String,
  pub text: Option<String>,
  /// The tool, for a call.
  pub tool: Option<String>,
  pub input: Option<Value>,
  /// Pairs a call with its result.
  pub call_id: Option<String>,
  pub is_error: bool,
}

/// What a run did or proposes with a tool that changes something.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentAction {
  pub id: Uuid,
  pub tool: String,
  pub summary: String,
  pub input: Value,
  /// For a check: `{ before, after }`.
  pub diff: Option<Value>,
  /// `pending`, `done`, `rejected` or `failed`.
  pub status: String,
  /// Carried out without a person, as the project's autonomy allowed.
  pub autonomous: bool,
  pub result: Option<Value>,
  pub error: Option<String>,
  pub decided_by: Option<String>,
  pub decided_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub kind: Kind,
  /// `queued`, `running`, `paused` (a person has the browser), `succeeded`,
  /// `failed`, `stopped` (at its budget or the plan's credit) or `cancelled`.
  pub status: String,
  /// Why a run that is over stopped: `completed`, `impossible`,
  /// `incomplete`, `turns`, `minutes`, `dollars`, `allowance`, `cancelled`,
  /// `refused` or `error`.
  pub stop_reason: Option<String>,
  pub summary: Option<String>,
  pub goal: Option<String>,
  pub url: Option<String>,
  pub location_id: Option<Uuid>,
  /// The project's tunnel the run's browser leaves through, if any.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tunnel_id: Option<Uuid>,
  /// Browser and emulation options the run's session opens with, if any.
  #[serde(default, skip_serializing_if = "AgentSessionOptions::is_empty")]
  pub session_options: AgentSessionOptions,
  /// Optional JSON Schema validating the structured `data` output of a `task` run.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_schema: Option<Value>,
  pub incident_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  /// The run's browser: an ordinary session, live while the run works.
  pub session_id: Option<Uuid>,
  /// Variables the agent may have typed, by name.
  pub credentials: Vec<String>,
  pub autonomy: Autonomy,
  pub model: String,
  pub budget: Budget,
  pub used: Used,
  pub cancel_requested: bool,
  pub created_by: Option<String>,
  /// `web`, `api`, `mcp`, `cli` or `system`.
  pub created_via: String,
  pub created_at: DateTime<Utc>,
  pub started_at: Option<DateTime<Utc>>,
  pub finished_at: Option<DateTime<Utc>>,
  pub updated_at: DateTime<Utc>,
  /// What the run found, for an incident's: category, confidence,
  /// evidence; and the tests it ran.
  pub result: Option<Value>,
  /// Proposals waiting on a person.
  pub pending_actions: i64,
  /// The conversation, on a single run's answer.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub transcript: Option<Vec<TranscriptEntry>>,
  /// What it did and proposes, on a single run's answer.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub actions: Option<Vec<AgentAction>>,
}

struct RunRow {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  kind: String,
  status: String,
  stop_reason: Option<String>,
  summary: Option<String>,
  goal: Option<String>,
  url: Option<String>,
  location_id: Option<Uuid>,
  incident_id: Option<Uuid>,
  check_id: Option<Uuid>,
  session_id: Option<Uuid>,
  credentials: Vec<String>,
  autonomy: String,
  model: String,
  max_turns: i32,
  max_seconds: i32,
  max_micros: i64,
  turns: i32,
  spent_micros: i64,
  waited_ms: i64,
  cancel_requested: bool,
  created_by: Option<String>,
  created_via: String,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  finished_at: Option<DateTime<Utc>>,
  updated_at: DateTime<Utc>,
  result: Option<Value>,
  pending_actions: i64,
  messages: Option<Value>,
}

impl RunRow {
  fn into_run(self, with_detail: bool) -> AgentRun {
    let end = self.finished_at.unwrap_or_else(Utc::now);
    let seconds = self.started_at.map_or(0, |started| {
      ((end - started).num_milliseconds() - self.waited_ms).max(0) / 1000
    });
    let micros = |micros: i64| u32::try_from(micros / 10_000).unwrap_or(u32::MAX);
    AgentRun {
      id: self.id,
      project_id: self.project_id,
      project_slug: self.project_slug,
      kind: Kind::parse(&self.kind).unwrap_or(Kind::Author),
      status: self.status,
      stop_reason: self.stop_reason,
      summary: self.summary,
      goal: self.goal,
      url: self.url,
      location_id: self.location_id,
      tunnel_id: None,
      session_options: AgentSessionOptions::default(),
      output_schema: None,
      incident_id: self.incident_id,
      check_id: self.check_id,
      session_id: self.session_id,
      credentials: self.credentials,
      autonomy: Autonomy::parse(&self.autonomy),
      model: self.model,
      budget: Budget {
        turns: u32::try_from(self.max_turns).unwrap_or(0),
        minutes: u32::try_from(self.max_seconds / 60).unwrap_or(0),
        cents: micros(self.max_micros),
      },
      used: Used {
        turns: self.turns,
        seconds,
        cost_micros: self.spent_micros,
      },
      cancel_requested: self.cancel_requested,
      created_by: self.created_by,
      created_via: self.created_via,
      created_at: self.created_at,
      started_at: self.started_at,
      finished_at: self.finished_at,
      updated_at: self.updated_at,
      result: self.result.map(|mut result| {
        // The tests' definitions are the harness's bookkeeping.
        if let Some(result) = result.as_object_mut() {
          result.remove("tests");
        }
        result
      }),
      pending_actions: self.pending_actions,
      transcript: with_detail.then(|| transcript(self.messages.as_ref())),
      actions: None,
    }
  }
}

/// The conversation as the run page reads it: the agent's words, its tool
/// calls and their results, in order. Thinking the API returns empty is
/// left out.
fn transcript(messages: Option<&Value>) -> Vec<TranscriptEntry> {
  let entry = |kind: &str| TranscriptEntry {
    kind: kind.to_owned(),
    text: None,
    tool: None,
    input: None,
    call_id: None,
    is_error: false,
  };
  let mut entries = Vec::new();
  for (index, message) in messages.and_then(Value::as_array).into_iter().flatten().enumerate() {
    let role = message["role"].as_str().unwrap_or_default();
    for block in message["content"].as_array().into_iter().flatten() {
      match block["type"].as_str() {
        Some("text") => entries.push(TranscriptEntry {
          text: block["text"].as_str().map(str::to_owned),
          ..entry(if index == 0 && role == "user" { "brief" } else { "text" })
        }),
        Some("thinking") => {
          if let Some(text) = block["thinking"].as_str().filter(|text| !text.trim().is_empty()) {
            entries.push(TranscriptEntry {
              text: Some(text.to_owned()),
              ..entry("thinking")
            });
          }
        },
        Some("tool_use") => entries.push(TranscriptEntry {
          tool: block["name"].as_str().map(str::to_owned),
          input: Some(block["input"].clone()),
          call_id: block["id"].as_str().map(str::to_owned),
          ..entry("tool_call")
        }),
        Some("tool_result") => entries.push(TranscriptEntry {
          text: block["content"]
            .as_str()
            .map(|text| ferricheck_core::text::clip(text, 4000)),
          call_id: block["tool_use_id"].as_str().map(str::to_owned),
          is_error: block["is_error"].as_bool().unwrap_or(false),
          ..entry("tool_result")
        }),
        _ => {},
      }
    }
  }
  entries
}

async fn runs(state: &AppState, within: &Within, cursor: &Cursor, incident: Option<Uuid>) -> ApiResult<Page<AgentRun>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    RunRow,
    r#"SELECT r.id, r.project_id, p.slug AS project_slug, r.kind, r.status, r.stop_reason, r.summary, r.goal, r.url,
              r.location_id, r.incident_id, r.check_id, r.session_id, r.credentials, r.autonomy, r.model,
              r.max_turns, r.max_seconds, r.max_micros, r.turns, r.spent_micros,
              r.waited_ms + CASE WHEN r.paused_at IS NULL THEN 0
                ELSE (extract(epoch FROM now() - r.paused_at) * 1000)::bigint END AS "waited_ms!",
              r.cancel_requested_at IS NOT NULL AS "cancel_requested!",
              (SELECT u.name FROM users u WHERE u.id = r.created_by) AS created_by, r.created_via, r.created_at,
              r.started_at, r.finished_at, r.updated_at, r.result,
              (SELECT count(*) FROM agent_actions a WHERE a.run_id = r.id AND a.status = 'pending') AS "pending_actions!",
              NULL::jsonb AS messages
       FROM agent_runs r JOIN projects p ON p.id = r.project_id
       WHERE ($4::uuid IS NULL OR p.org_id = $4) AND p.deleted_at IS NULL
         AND ($1::uuid[] IS NULL OR r.project_id = ANY($1)) AND r.id < $2
         AND ($5::uuid IS NULL OR r.incident_id = $5)
       ORDER BY r.id DESC LIMIT $3"#,
    within.projects(),
    cursor.before(),
    limit + 1,
    within.org(),
    incident,
  )
  .fetch_all(&state.db)
  .await?;
  let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
  let mut options_map = agent::load_session_options_map(&state.db, &ids).await?;
  Ok(Page::from_overfetch(
    rows
      .into_iter()
      .map(|row| {
        let id = row.id;
        let mut run = row.into_run(false);
        if let Some((tunnel_id, session_options)) = options_map.remove(&id) {
          run.tunnel_id = tunnel_id;
          run.session_options = session_options;
        }
        run
      })
      .collect(),
    limit,
    |run| run.id,
  ))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct RunFilter {
  /// Only the runs of this incident.
  pub incident: Option<Uuid>,
}

/// List agent runs.
///
/// The project's runs of the built-in agent, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), Cursor, RunFilter),
  responses((status = 200, body = Page<AgentRun>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(filter): crate::extract::Query<RunFilter>,
) -> ApiResult<Json<Page<AgentRun>>> {
  Ok(Json(
    runs(&state, &Within::project(&access), &cursor, filter.incident).await?,
  ))
}

/// List agent runs across projects.
///
/// The runs of every project the caller reaches, or of those `project`
/// names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/agent-runs", tag = "agent", params(("org" = String, Path), Cursor, ProjectFacet),
  responses((status = 200, body = Page<AgentRun>)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<AgentRun>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(runs(&state, &within, &cursor, None).await?))
}

pub(crate) async fn one(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<AgentRun> {
  let row = sqlx::query_as!(
    RunRow,
    r#"SELECT r.id, r.project_id, p.slug AS project_slug, r.kind, r.status, r.stop_reason, r.summary, r.goal, r.url,
              r.location_id, r.incident_id, r.check_id, r.session_id, r.credentials, r.autonomy, r.model,
              r.max_turns, r.max_seconds, r.max_micros, r.turns, r.spent_micros,
              r.waited_ms + CASE WHEN r.paused_at IS NULL THEN 0
                ELSE (extract(epoch FROM now() - r.paused_at) * 1000)::bigint END AS "waited_ms!",
              r.cancel_requested_at IS NOT NULL AS "cancel_requested!",
              (SELECT u.name FROM users u WHERE u.id = r.created_by) AS created_by, r.created_via, r.created_at,
              r.started_at, r.finished_at, r.updated_at, r.result,
              (SELECT count(*) FROM agent_actions a WHERE a.run_id = r.id AND a.status = 'pending') AS "pending_actions!",
              r.messages AS "messages?"
       FROM agent_runs r JOIN projects p ON p.id = r.project_id
       WHERE r.id = $1 AND r.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("agent run"))?;
  let actions = sqlx::query_as!(
    AgentAction,
    r#"SELECT a.id, a.tool, a.summary, a.input, a.diff, a.status, a.autonomous, a.result, a.error,
              (SELECT u.name FROM users u WHERE u.id = a.decided_by) AS decided_by, a.decided_at, a.created_at
       FROM agent_actions a WHERE a.run_id = $1 ORDER BY a.id"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  let (tunnel_id, session_options) = agent::load_session_options(&state.db, id).await?;
  let output_schema = agent::load_output_schema(&state.db, id).await?;
  let mut run = row.into_run(true);
  run.tunnel_id = tunnel_id;
  run.session_options = session_options;
  run.output_schema = output_schema;
  run.actions = Some(actions);
  Ok(run)
}

/// Get an agent run.
///
/// The run with its transcript and every action it took or proposes.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = AgentRun)))]
async fn get_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<AgentRun>> {
  Ok(Json(one(&state, &access, path.2).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentStartInput)]
pub struct StartInput {
  /// Run kind (`author` by default, or `task` for autonomous goal-driven browser workflows).
  #[serde(default)]
  pub kind: Kind,
  /// What a user should be able to do, in plain words.
  pub goal: String,
  /// Where the journey starts.
  pub url: String,
  /// Where the browser opens and the check is tried.
  pub location_id: Uuid,
  /// Optional JSON Schema (max 64 KiB) that `task` run structured `data` must satisfy on `finish`.
  #[serde(default)]
  pub output_schema: Option<Value>,
  /// Variables the agent may have the runner type into the site, by name:
  /// a password, a one-time code's secret. Their values never reach the
  /// model.
  #[serde(default)]
  pub credentials: Vec<String>,
  /// One of the project's tunnels for the browser to reach hosts on the
  /// tunnel's network.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  /// Browser engine (`chromium` by default, `firefox`, `webkit`, or `lightpanda`).
  #[serde(default)]
  pub browser: Option<BrowserName>,
  /// Device preset from the editor's device list.
  #[serde(default)]
  pub device: Option<String>,
  /// Custom viewport dimensions (200 to 4000 pixels each way), overriding device.
  #[serde(default)]
  pub viewport: Option<Viewport>,
  /// Preferred color scheme (`light` or `dark`).
  #[serde(default)]
  pub color_scheme: Option<ColorScheme>,
  /// BCP 47 locale such as `en-GB`.
  #[serde(default)]
  pub locale: Option<String>,
  /// IANA time zone such as `Europe/Berlin`.
  #[serde(default)]
  pub timezone: Option<String>,
  /// Emulated geolocation.
  #[serde(default)]
  pub geolocation: Option<Geolocation>,
  /// Extra HTTP headers added to every request of the agent's browser session (max 32).
  /// Values may reference project variables or secrets as `{{NAME}}`.
  #[serde(default)]
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  /// Persistent browser profile name (slug) for the agent's session.
  #[serde(default)]
  pub profile: Option<String>,
  /// Start from `profile` without writing state back when the session ends.
  #[serde(default)]
  pub profile_read_only: bool,
  /// Outbound HTTP/SOCKS5 proxy the agent's browser leaves through.
  #[serde(default)]
  pub proxy: Option<crate::api::sessions::ProxyInput>,
  /// Optional browser navigation egress policy enforced by `ferridriver mcp`.
  #[serde(default)]
  pub navigation_policy: Option<ferricheck_core::session::SessionNavigationPolicy>,
  /// Whether Chromium launches with `--enable-features=WebMCP`.
  #[serde(default)]
  pub enable_webmcp: bool,
}

/// Start an agent run
///
/// Starts an author or task agent run: opens a live browser at the location
/// and either authors a synthetic check (`author`) or completes the user's
/// goal with optional JSON Schema-validated output (`task`). Counts against
/// the organization's agent credit, unless it stored its own Anthropic key.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path)), request_body = StartInput,
  responses((status = 202, body = AgentRun),
    (status = 402, description = "`agent_credit_spent`: the month's agent credit is spent"),
    (status = 429, description = "No browser could open: the session quota is reached or no runner has room")))]
async fn start(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<StartInput>,
) -> ApiResult<(StatusCode, Json<AgentRun>)> {
  match input.kind {
    Kind::Author => access.allow(ProjectAction::ChecksEdit)?,
    Kind::Task => access.allow(ProjectAction::SessionsRun)?,
    Kind::Incident => {
      return Err(ApiError::invalid(
        "kind",
        "start an incident run via the incident's agent endpoint",
      ));
    },
  }
  if let Some(schema) = &input.output_schema {
    if input.kind != Kind::Task {
      return Err(ApiError::invalid(
        "outputSchema",
        "outputSchema is only supported for task runs",
      ));
    }
    agent::compile_output_schema(schema).map_err(|msg| ApiError::invalid("outputSchema", msg))?;
  }
  let goal = non_empty("goal", &input.goal, 2000)?;
  let url = url::Url::parse(input.url.trim()).map_err(|e| ApiError::invalid("url", format!("invalid URL: {e}")))?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(ApiError::invalid("url", "the URL must be http or https"));
  }
  if input.credentials.len() > 10 {
    return Err(ApiError::invalid("credentials", "at most 10 variables"));
  }
  let known: Vec<String> = crate::api::variables::resolve(&state.db, access.org_id, Some(access.project_id), None)
    .await?
    .into_iter()
    .map(|value| value.name)
    .collect();
  if let Some(unknown) = input.credentials.iter().find(|name| !known.contains(name)) {
    return Err(ApiError::invalid(
      "credentials",
      format!("{unknown} is not a variable of this project or its organization"),
    ));
  }
  usable_location(&state, &access, input.location_id).await?;
  if let Some(tunnel) = input.tunnel_id {
    validate_tunnel(&state, &access, tunnel).await?;
  }
  let session_options = validate_session_options(&state, &input).await?;
  crate::billing::agent::credit(&state, access.org_id).await?;
  let app = state
    .routes()
    .ok_or_else(|| ApiError::NotConfigured("this server runs no agent".to_owned()))?;
  let mut tx = state.db.begin().await?;
  let (run, key) = agent::insert(
    &mut tx,
    &state,
    (access.org_id, access.project_id),
    &NewRun {
      kind: input.kind,
      goal: Some(goal),
      url: Some(url.as_str().to_owned()),
      location: Some(input.location_id),
      tunnel_id: input.tunnel_id,
      session_options,
      output_schema: input.output_schema,
      credentials: input.credentials,
      incident: None,
      check: None,
      created_by: access.actor.user_id(),
      via: via(&access),
    },
    Some(&access),
  )
  .await?;
  // Nothing claims the run until its browser is open.
  sqlx::query!("UPDATE agent_runs SET next_step_at = 'infinity' WHERE id = $1", run)
    .execute(&mut *tx)
    .await?;
  tx.commit().await?;
  // A run whose browser cannot open now is not kept: the refusal says why,
  // as a session's does.
  let opened = agent::open_browser(&state, app, key, run, &access, input.location_id, url.as_str()).await;
  if let Err(error) = opened {
    sqlx::query!("DELETE FROM agent_runs WHERE id = $1", run)
      .execute(&state.db)
      .await?;
    return Err(error);
  }
  Ok((StatusCode::ACCEPTED, Json(one(&state, &access, run).await?)))
}

async fn validate_tunnel(state: &AppState, access: &ProjectAccess, tunnel: Uuid) -> ApiResult<()> {
  let usable =
    crate::api::tunnels::usable(state, access.project_id, tunnel, crate::auth::Opener::of(&access.actor)).await?;
  if !usable {
    return Err(ApiError::invalid("tunnelId", "the project has no such tunnel"));
  }
  // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
  let ephemeral: Option<bool> =
    sqlx::query_scalar("SELECT ephemeral FROM tunnels WHERE id = $1 AND project_id = $2 AND closed_at IS NULL")
      .bind(tunnel)
      .bind(access.project_id)
      .fetch_optional(&state.db)
      .await?;
  match ephemeral {
    None => Err(ApiError::invalid("tunnelId", "the project has no such tunnel")),
    Some(true) => Err(ApiError::invalid(
      "tunnelId",
      "use a named tunnel for agent runs; ephemeral tunnels belong to a single CLI session",
    )),
    Some(false) => Ok(()),
  }
}

async fn validate_session_options(state: &AppState, input: &StartInput) -> ApiResult<AgentSessionOptions> {
  let browser = input.browser.unwrap_or_default();
  let device = validate_device(browser, input.device.as_deref())?;
  if let Some(viewport) = input.viewport
    && !((200..=4000).contains(&viewport.width) && (200..=4000).contains(&viewport.height))
  {
    return Err(ApiError::invalid(
      "viewport",
      "the viewport must be between 200 and 4000 pixels each way",
    ));
  }
  let locale = validate_locale(input.locale.as_deref())?;
  let timezone = validate_timezone(state, input.timezone.as_deref()).await?;
  validate_geolocation(input.geolocation)?;
  let extra_headers = ferricheck_core::session::validate_extra_headers(&input.extra_headers)
    .map_err(|message| ApiError::invalid("extraHeaders", message))?;
  let profile = validate_profile(input.profile.as_deref())?;
  let proxy = match &input.proxy {
    Some(proxy) => {
      if input.tunnel_id.is_some() {
        return Err(ApiError::invalid(
          "proxy",
          "a session leaves through a tunnel or a proxy, not both",
        ));
      }
      validate_proxy_input(proxy)?;
      Some(proxy.clone())
    },
    None => None,
  };
  let navigation_policy = input
    .navigation_policy
    .as_ref()
    .map(validate_navigation_policy)
    .transpose()?;
  Ok(AgentSessionOptions {
    browser: input.browser,
    device,
    viewport: input.viewport,
    color_scheme: input.color_scheme,
    locale,
    timezone,
    geolocation: input.geolocation,
    extra_headers,
    profile,
    profile_read_only: input.profile_read_only,
    proxy,
    navigation_policy,
    enable_webmcp: input.enable_webmcp,
  })
}

fn validate_device(browser: BrowserName, raw: Option<&str>) -> ApiResult<Option<String>> {
  let Some(name) = raw.map(str::trim).filter(|name| !name.is_empty()) else {
    return Ok(None);
  };
  if !crate::api::editor::is_device(name) {
    return Err(ApiError::invalid("device", format!("no device is called {name}")));
  }
  let is_mobile = crate::api::editor::device(name).is_some_and(|dev| dev.is_mobile);
  if browser == BrowserName::Firefox && is_mobile {
    return Err(ApiError::invalid(
      "device",
      "Firefox has no phone's mobile viewport to emulate; open this device on Chromium or WebKit",
    ));
  }
  Ok(Some(name.to_owned()))
}

fn validate_locale(raw: Option<&str>) -> ApiResult<Option<String>> {
  let Some(locale) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
    return Ok(None);
  };
  if !ferricheck_core::recording::is_bcp47_locale(locale) {
    return Err(ApiError::invalid(
      "locale",
      format!("{locale} is not a locale such as en-GB"),
    ));
  }
  Ok(Some(locale.to_owned()))
}

async fn validate_timezone(state: &AppState, raw: Option<&str>) -> ApiResult<Option<String>> {
  let Some(zone) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
    return Ok(None);
  };
  if zone.len() > 64
    || zone.contains(char::is_whitespace)
    || !crate::api::types::known_time_zone(&state.db, zone).await?
  {
    return Err(ApiError::invalid(
      "timezone",
      format!("{zone} is not a known time zone such as Europe/Berlin"),
    ));
  }
  Ok(Some(zone.to_owned()))
}

fn validate_geolocation(geo: Option<Geolocation>) -> ApiResult<()> {
  let Some(geo) = geo else {
    return Ok(());
  };
  let lat_ok = geo.latitude.is_finite() && (-90.0..=90.0).contains(&geo.latitude);
  let lon_ok = geo.longitude.is_finite() && (-180.0..=180.0).contains(&geo.longitude);
  let acc_ok = geo
    .accuracy
    .is_none_or(|a| a.is_finite() && (0.0..=1_000_000.0).contains(&a));
  if !(lat_ok && lon_ok && acc_ok) {
    return Err(ApiError::invalid(
      "geolocation",
      "latitude must be between -90 and 90, longitude between -180 and 180, and accuracy between 0 and 1000000",
    ));
  }
  Ok(())
}

fn validate_profile(raw: Option<&str>) -> ApiResult<Option<String>> {
  match raw.map(str::trim).filter(|name| !name.is_empty()) {
    Some(name) if crate::api::browser_files::valid_file_name(name) => Ok(Some(name.to_owned())),
    Some(_) => Err(ApiError::invalid(
      "profile",
      "profile name must be letters, digits, hyphens, dots or underscores (at most 64 characters)",
    )),
    None => Ok(None),
  }
}

fn validate_proxy_input(input: &crate::api::sessions::ProxyInput) -> ApiResult<()> {
  let field = "proxy.server";
  let parsed =
    url::Url::parse(input.server.trim()).map_err(|e| ApiError::invalid(field, format!("not a proxy address: {e}")))?;
  if ferricheck_core::session::ProxyScheme::parse(parsed.scheme()).is_none() {
    return Err(ApiError::invalid(
      field,
      "a proxy is http://host:port or socks5://host:port",
    ));
  }
  if !parsed.username().is_empty() || parsed.password().is_some() {
    return Err(ApiError::invalid(
      field,
      "put the proxy's credentials in a secret variable and name it in proxy.credentials",
    ));
  }
  if !matches!(parsed.path(), "" | "/") || parsed.query().is_some() || parsed.fragment().is_some() {
    return Err(ApiError::invalid(field, "a proxy address is host and port alone"));
  }
  if parsed.host_str().is_none() {
    return Err(ApiError::invalid(field, "the proxy address names no host"));
  }
  if parsed.port().is_none() {
    return Err(ApiError::invalid(
      field,
      "name the proxy's port, as in http://proxy.example.com:8080",
    ));
  }
  Ok(())
}

pub(crate) fn validate_navigation_policy(
  policy: &ferricheck_core::session::SessionNavigationPolicy,
) -> ApiResult<ferricheck_core::session::SessionNavigationPolicy> {
  const MAX_POLICY_HOSTS: usize = 100;
  let clean_hosts = |field: &str, hosts: &[String]| -> ApiResult<Vec<String>> {
    let mut out = Vec::with_capacity(hosts.len());
    for host in hosts {
      let trimmed = host.trim();
      if trimmed.is_empty() {
        continue;
      }
      if trimmed.len() > 253 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::invalid(
          field,
          format!("invalid host pattern '{trimmed}' in navigationPolicy"),
        ));
      }
      out.push(trimmed.to_owned());
    }
    if out.len() > MAX_POLICY_HOSTS {
      return Err(ApiError::invalid(
        field,
        format!("at most {MAX_POLICY_HOSTS} host patterns"),
      ));
    }
    Ok(out)
  };
  Ok(ferricheck_core::session::SessionNavigationPolicy {
    allow_hosts: clean_hosts("navigationPolicy.allowHosts", &policy.allow_hosts)?,
    deny_hosts: clean_hosts("navigationPolicy.denyHosts", &policy.deny_hosts)?,
    block_private_networks: policy.block_private_networks,
  })
}

fn via(access: &ProjectAccess) -> &'static str {
  match access.actor.auth_method(access.client.mcp.is_some()) {
    "session" => "web",
    "mcp" => "mcp",
    _ if access
      .client
      .user_agent
      .as_deref()
      .is_some_and(|agent| agent.starts_with("ferricheck/")) =>
    {
      "cli"
    },
    _ => "api",
  }
}

/// A location the project may open a browser at.
async fn usable_location(state: &AppState, access: &ProjectAccess, location: Uuid) -> ApiResult<()> {
  let usable = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM locations WHERE id = $1 AND id <> $3 AND (org_id IS NULL OR org_id = $2)
                      AND deleted_at IS NULL) AS "ok!""#,
    location,
    access.org_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_one(&state.db)
  .await?;
  if usable {
    Ok(())
  } else {
    Err(ApiError::invalid("locationId", "no such location"))
  }
}

async fn changed(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Json<AgentRun>> {
  Ok(Json(one(state, access, id).await?))
}

/// Cancel an agent run.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/cancel", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = AgentRun), (status = 409, description = "The run is over")))]
async fn cancel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<AgentRun>> {
  access
    .allow(ProjectAction::ChecksEdit)
    .or_else(|_| access.allow(ProjectAction::IncidentsRespond))?;
  agent::cancel(&state, &access, path.2).await?;
  changed(&state, &access, path.2).await
}

/// Take an agent run's browser over.
///
/// The run waits, taking no step, while a person uses its browser; take
/// control of the session itself to drive it.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/take-over", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = AgentRun), (status = 409, description = "The run is not under way")))]
async fn take_over(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<AgentRun>> {
  access.allow(ProjectAction::SessionsRun)?;
  agent::pause(&state, &access, path.2).await?;
  changed(&state, &access, path.2).await
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentNoteInput)]
pub struct NoteInput {
  /// What to tell the agent: what was done in the browser, or why a
  /// proposal was rejected.
  #[serde(default)]
  pub note: Option<String>,
}

/// Hand an agent run's browser back.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/hand-back", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = NoteInput,
  responses((status = 200, body = AgentRun), (status = 409, description = "The run is not taken over")))]
async fn hand_back(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<NoteInput>,
) -> ApiResult<Json<AgentRun>> {
  access.allow(ProjectAction::SessionsRun)?;
  agent::resume(&state, &access, path.2, input.note.as_deref()).await?;
  changed(&state, &access, path.2).await
}

/// Approve an agent's proposal.
///
/// Carries the action out with the run's credential, if the person
/// approving may do it themselves; answers what it did.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/approve", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("action" = Uuid, Path)),
  responses((status = 200, body = AgentRun), (status = 409, description = "Decided already")))]
async fn approve(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<Json<AgentRun>> {
  owns(&state, path.2, path.3).await?;
  agent::decide(&state, &access, path.3, true, None).await?;
  changed(&state, &access, path.2).await
}

/// Reject an agent's proposal.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/reject", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("action" = Uuid, Path)),
  request_body = NoteInput,
  responses((status = 200, body = AgentRun), (status = 409, description = "Decided already")))]
async fn reject(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Json(input): Json<NoteInput>,
) -> ApiResult<Json<AgentRun>> {
  owns(&state, path.2, path.3).await?;
  agent::decide(&state, &access, path.3, false, input.note.as_deref()).await?;
  changed(&state, &access, path.2).await
}

/// The action belongs to the run the path names.
async fn owns(state: &AppState, run: Uuid, action: Uuid) -> ApiResult<()> {
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM agent_actions WHERE id = $1 AND run_id = $2) AS "e!""#,
    action,
    run
  )
  .fetch_one(&state.db)
  .await?;
  if owned {
    Ok(())
  } else {
    Err(ApiError::NotFound("agent action"))
  }
}

/// Work an incident with the agent.
///
/// Starts the incident agent on an incident now, whatever the project's
/// setting for incidents opening; a second run of the same incident is
/// started only once the first is over.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/agent", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 202, body = AgentRun), (status = 409, description = "A run of the incident is under way")))]
async fn start_incident(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<(StatusCode, Json<AgentRun>)> {
  access.allow(ProjectAction::IncidentsRespond)?;
  let incident = path.2;
  let row = sqlx::query!(
    r#"SELECT i.check_id, incident_agent_location(i) AS location,
              EXISTS (SELECT 1 FROM agent_runs r WHERE r.incident_id = i.id
                      AND r.status IN ('queued', 'running', 'paused')) AS "busy!"
       FROM incidents i WHERE i.id = $1 AND i.project_id = $2"#,
    incident,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  if row.busy {
    return Err(ApiError::Conflict(
      "the agent is working this incident already".to_owned(),
    ));
  }
  crate::billing::agent::credit(&state, access.org_id).await?;
  let (tunnel_id, session_options) = match row.check_id {
    Some(check_id) => agent::check_session_defaults(&state.db, check_id).await?,
    None => (None, AgentSessionOptions::default()),
  };
  let mut tx = state.db.begin().await?;
  let (run, _) = agent::insert(
    &mut tx,
    &state,
    (access.org_id, access.project_id),
    &NewRun {
      kind: Kind::Incident,
      goal: None,
      url: None,
      location: row.location,
      tunnel_id,
      session_options,
      output_schema: None,
      credentials: Vec::new(),
      incident: Some(incident),
      check: row.check_id,
      created_by: access.actor.user_id(),
      via: via(&access),
    },
    Some(&access),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(one(&state, &access, run).await?)))
}

/// Get the project's agent settings.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/agent-settings", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Settings)))]
async fn get_settings(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Settings>> {
  Ok(Json(agent::settings_for(&state, access.project_id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentSettingsInput)]
pub struct SettingsInput {
  /// An incident opening starts the incident agent.
  pub incidents: bool,
  /// `suggest` (findings and proposals only), `checks` (also repairs and
  /// re-runs checks) or `full` (also updates incidents and publishes to
  /// status pages).
  pub autonomy: Autonomy,
  pub author_budget: Budget,
  pub incident_budget: Budget,
}

/// Change the project's agent settings.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/agent-settings", tag = "agent",
  params(("org" = String, Path), ("project" = String, Path)), request_body = SettingsInput,
  responses((status = 200, body = Settings)))]
async fn put_settings(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<SettingsInput>,
) -> ApiResult<Json<Settings>> {
  access.allow(ProjectAction::ProjectEdit)?;
  let before = agent::settings_for(&state, access.project_id).await?;
  for (field, budget) in [
    ("authorBudget", input.author_budget),
    ("incidentBudget", input.incident_budget),
  ] {
    if let Some((part, why)) = budget.excess(before.ceiling) {
      return Err(ApiError::invalid(format!("{field}.{part}"), why));
    }
  }
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE projects SET agent_incidents = $2, agent_autonomy = $3, agent_budgets = $4 WHERE id = $1",
    access.project_id,
    input.incidents,
    input.autonomy.as_str(),
    json!({ "author": input.author_budget, "incident": input.incident_budget }),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "project.agent_updated",
    access.project_id,
    audit::diff(
      &serde_json::to_value(&before).map_err(anyhow::Error::from)?,
      &json!({ "incidents": input.incidents, "autonomy": input.autonomy,
               "authorBudget": input.author_budget, "incidentBudget": input.incident_budget,
               "ceiling": before.ceiling }),
    ),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ProjectUpdated,
    json!({ "projectId": access.project_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(agent::settings_for(&state, access.project_id).await?))
}
