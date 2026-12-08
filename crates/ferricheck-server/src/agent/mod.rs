//! The built-in agent: a model working inside the product with the tools a
//! customer's own agent gets. An author run writes a browser check in a
//! live browser and proposes it with a passing run; an incident run works
//! an incident when it opens.
//!
//! A run is a row in `agent_runs` holding the whole conversation, so any
//! replica can carry it on (`run`). It acts through a key of its own: a
//! key holding the run's scopes in its one project, presented in-process
//! only, so everything it does goes through the API's own access checks
//! and audit, naming the run. What it may change on its own is the
//! project's autonomy setting's to decide (`tools::gate`); everything else
//! becomes a proposal a person approves.

pub mod browser;
pub mod inproc;
mod prompts;
mod run;
pub mod tools;

use ferricheck_core::{BrowserConfig, BrowserName, ColorScheme, Geolocation, Viewport};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::auth::ProjectAccess;
use crate::crypto::hash_token;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::scopes::Scope;
use crate::state::AppState;
pub use run::spawn;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = AgentKind)]
pub enum Kind {
  /// Writes a browser check from a goal.
  #[default]
  Author,
  /// Works an incident.
  Incident,
  /// Runs an autonomous goal-driven browser workflow.
  Task,
}

impl Kind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Author => "author",
      Self::Incident => "incident",
      Self::Task => "task",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    match text {
      "author" => Some(Self::Author),
      "incident" => Some(Self::Incident),
      "task" => Some(Self::Task),
      _ => None,
    }
  }

  /// What a run of this kind may do at most, whatever it is allowed to do
  /// on its own: the gate holds back the rest until a person approves.
  const fn scopes(self) -> &'static [Scope] {
    match self {
      Self::Author => &[Scope::ChecksWrite, Scope::SessionsRun],
      Self::Incident => &[
        Scope::ChecksWrite,
        Scope::RunsTrigger,
        Scope::IncidentsWrite,
        Scope::StatusPagesWrite,
        Scope::SessionsRun,
      ],
      Self::Task => &[Scope::ChecksRead, Scope::SessionsRun],
    }
  }
}

/// What the agent may do on its own in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = AgentAutonomy)]
pub enum Autonomy {
  /// Findings and proposals only.
  Suggest,
  /// Also repair and re-run checks.
  Checks,
  /// Also update incidents and publish to status pages.
  Full,
}

impl Autonomy {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Suggest => "suggest",
      Self::Checks => "checks",
      Self::Full => "full",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Self {
    match text {
      "checks" => Self::Checks,
      "full" => Self::Full,
      _ => Self::Suggest,
    }
  }
}

/// How much one run may take before it stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentBudget)]
pub struct Budget {
  /// Model turns.
  pub turns: u32,
  /// Wall-clock minutes, not counting time spent waiting on a person.
  pub minutes: u32,
  /// Model cost in US cents.
  pub cents: u32,
}

/// The most turns a project may give a run.
pub const MAX_TURNS: u32 = 200;
/// The most minutes a project may give a run.
pub const MAX_MINUTES: u32 = 120;

impl Budget {
  /// What a run gets unless its project says otherwise: about three times
  /// the most turns and cost `just ai-eval`'s scenarios took against the
  /// real model (14 turns and $0.16 writing a check, 8 turns and $0.11 on
  /// an incident), and minutes for sites far slower than its.
  #[must_use]
  pub const fn default_for(kind: Kind) -> Self {
    match kind {
      Kind::Author => Self {
        turns: 40,
        minutes: 10,
        cents: 50,
      },
      Kind::Incident => Self {
        turns: 25,
        minutes: 10,
        cents: 35,
      },
      Kind::Task => Self {
        turns: 30,
        minutes: 10,
        cents: 40,
      },
    }
  }

  /// The most a project on `limits` may give one run: its turns and
  /// minutes within the server's bounds and the plan's longest session,
  /// its cents within the plan's monthly credit.
  #[must_use]
  pub fn ceiling(limits: &crate::plans::Limits) -> Self {
    Self {
      turns: MAX_TURNS,
      minutes: (limits.max_session_seconds / 60).clamp(1, MAX_MINUTES),
      cents: limits.agent_monthly_cents.max(1),
    }
  }

  /// This budget held to `ceiling`, each at least one.
  #[must_use]
  pub fn within(self, ceiling: Self) -> Self {
    Self {
      turns: self.turns.clamp(1, ceiling.turns),
      minutes: self.minutes.clamp(1, ceiling.minutes),
      cents: self.cents.clamp(1, ceiling.cents),
    }
  }

  /// Why this budget is beyond `ceiling`, by field.
  #[must_use]
  pub fn excess(self, ceiling: Self) -> Option<(&'static str, String)> {
    if self.turns == 0 || self.turns > ceiling.turns {
      return Some(("turns", format!("from 1 to {} turns", ceiling.turns)));
    }
    if self.minutes == 0 || self.minutes > ceiling.minutes {
      return Some(("minutes", format!("from 1 to {} minutes", ceiling.minutes)));
    }
    if self.cents == 0 || self.cents > ceiling.cents {
      return Some((
        "cents",
        format!("from 1 to {} cents, the plan's agent credit for a month", ceiling.cents),
      ));
    }
    None
  }
}

/// A project's agent settings.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = AgentSettings)]
pub struct Settings {
  /// An incident opening starts the incident agent.
  pub incidents: bool,
  pub autonomy: Autonomy,
  pub author_budget: Budget,
  pub incident_budget: Budget,
  /// The most the plan lets a run be given.
  pub ceiling: Budget,
}

async fn load_settings(
  db: &sqlx::PgPool,
  project: Uuid,
  limits_for: impl FnOnce(&str) -> crate::plans::Limits,
) -> sqlx::Result<Settings> {
  let row = sqlx::query!(
    "SELECT p.agent_incidents, p.agent_autonomy, p.agent_budgets, o.plan
     FROM projects p JOIN organizations o ON o.id = p.org_id WHERE p.id = $1",
    project
  )
  .fetch_one(db)
  .await?;
  let limits = limits_for(&row.plan);
  let ceiling = Budget::ceiling(&limits);
  let budget = |kind: Kind| {
    <Budget as Deserialize>::deserialize(&row.agent_budgets[kind.as_str()])
      .unwrap_or_else(|_| Budget::default_for(kind))
      .within(ceiling)
  };
  Ok(Settings {
    incidents: row.agent_incidents,
    autonomy: Autonomy::parse(&row.agent_autonomy),
    author_budget: budget(Kind::Author),
    incident_budget: budget(Kind::Incident),
    ceiling,
  })
}

/// A project's settings as stored, each budget the project's own or the
/// default, held to the server's effective limits (`state.effective_limits`).
pub async fn settings_for(state: &AppState, project: Uuid) -> sqlx::Result<Settings> {
  load_settings(&state.db, project, |plan| state.effective_limits(plan)).await
}

/// A project's settings as stored, each budget the project's own or the
/// default, held to the plan. Prefer [`settings_for`] where [`AppState`] is
/// available so self-hosted installs running a `cloud`-compiled binary are not
/// capped at Free plan limits.
pub async fn settings(db: &sqlx::PgPool, project: Uuid) -> sqlx::Result<Settings> {
  load_settings(db, project, |plan| {
    if cfg!(feature = "cloud") {
      crate::plans::limits(plan)
    } else {
      crate::plans::unrestricted(90)
    }
  })
  .await
}

/// Maximum byte length allowed for a `Kind::Task` run's structured `output_schema` (64 KiB).
pub const MAX_OUTPUT_SCHEMA_BYTES: usize = 64 * 1024;

/// Validates an optional structured-output JSON Schema with linear-time regex
/// bounds so untrusted `pattern` / `patternProperties` cannot cause `ReDoS`.
pub fn compile_output_schema(schema: &Value) -> Result<(), String> {
  ferricheck_core::llm_check::compile_bounded_json_schema(schema, MAX_OUTPUT_SCHEMA_BYTES)
    .map(|_| ())
    .map_err(|err| err.replace("schema", "outputSchema"))
}

/// Validates `data` against `schema` using linear-time `jsonschema`, returning
/// concise validation errors so the agent can self-correct before finishing.
pub fn validate_output_data(schema: &Value, data: &Value) -> Result<(), String> {
  ferricheck_core::llm_check::validate_bounded_json_schema(schema, data, MAX_OUTPUT_SCHEMA_BYTES)
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

/// Browser and emulation options an agent run opens its session with.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionOptions {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<BrowserName>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<ColorScheme>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<Geolocation>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  /// Persistent browser profile name (slug) for the session to start from and write back to.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub profile: Option<String>,
  /// Start from `profile` without writing state back when the session ends.
  #[serde(default, skip_serializing_if = "is_false")]
  pub profile_read_only: bool,
  /// Outbound HTTP/SOCKS5 proxy the session's browser leaves through.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<crate::api::sessions::ProxyInput>,
  /// Optional browser navigation egress policy enforced by `ferridriver mcp`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<ferricheck_core::session::SessionNavigationPolicy>,
  /// Whether Chromium launches with `--enable-features=WebMCP`.
  #[serde(default, skip_serializing_if = "is_false")]
  pub enable_webmcp: bool,
}

impl AgentSessionOptions {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.browser.is_none()
      && self.device.is_none()
      && self.viewport.is_none()
      && self.color_scheme.is_none()
      && self.locale.is_none()
      && self.timezone.is_none()
      && self.geolocation.is_none()
      && self.extra_headers.is_empty()
      && self.profile.is_none()
      && !self.profile_read_only
      && self.proxy.is_none()
      && self.navigation_policy.is_none()
      && !self.enable_webmcp
  }
}

/// Loads `output_schema` for a single agent run.
pub async fn load_output_schema(db: &sqlx::PgPool, run: Uuid) -> sqlx::Result<Option<Value>> {
  // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
  let row: Option<Option<Value>> = sqlx::query_scalar("SELECT output_schema FROM agent_runs WHERE id = $1")
    .bind(run)
    .fetch_optional(db)
    .await?;
  Ok(row.flatten())
}

#[derive(sqlx::FromRow)]
struct RunSessionOptionsRow {
  id: Uuid,
  tunnel_id: Option<Uuid>,
  session_options: Value,
}

/// Loads `(tunnel_id, session_options)` for a single agent run.
pub async fn load_session_options(db: &sqlx::PgPool, run: Uuid) -> sqlx::Result<(Option<Uuid>, AgentSessionOptions)> {
  // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
  let row: Option<(Option<Uuid>, Value)> =
    sqlx::query_as("SELECT tunnel_id, session_options FROM agent_runs WHERE id = $1")
      .bind(run)
      .fetch_optional(db)
      .await?;
  Ok(row.map_or_else(
    || (None, AgentSessionOptions::default()),
    |(tunnel_id, options)| (tunnel_id, serde_json::from_value(options).unwrap_or_default()),
  ))
}

/// Loads `(tunnel_id, session_options)` for a batch of agent runs.
pub async fn load_session_options_map(
  db: &sqlx::PgPool,
  ids: &[Uuid],
) -> sqlx::Result<FxHashMap<Uuid, (Option<Uuid>, AgentSessionOptions)>> {
  let mut out = FxHashMap::default();
  if ids.is_empty() {
    return Ok(out);
  }
  // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
  let rows: Vec<RunSessionOptionsRow> =
    sqlx::query_as("SELECT id, tunnel_id, session_options FROM agent_runs WHERE id = ANY($1)")
      .bind(ids)
      .fetch_all(db)
      .await?;
  for row in rows {
    out.insert(
      row.id,
      (
        row.tunnel_id,
        serde_json::from_value(row.session_options).unwrap_or_default(),
      ),
    );
  }
  Ok(out)
}

/// Extracts session-compatible browser & emulation options from a check's `BrowserConfig`.
#[must_use]
pub fn session_options_from_browser_config(config: &BrowserConfig) -> AgentSessionOptions {
  let browser = config.targets().first().copied().unwrap_or(config.browser);
  let device = config
    .context
    .device
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty() && crate::api::editor::is_device(name))
    .filter(|name| {
      !(browser == BrowserName::Firefox && crate::api::editor::device(name).is_some_and(|dev| dev.is_mobile))
    })
    .map(str::to_owned);
  let viewport = config.context.viewport.map(|v| Viewport {
    width: v.width.clamp(200, 4000),
    height: v.height.clamp(200, 4000),
  });
  let locale = config
    .context
    .locale
    .as_deref()
    .map(str::trim)
    .filter(|l| !l.is_empty() && ferricheck_core::recording::is_bcp47_locale(l))
    .map(str::to_owned);
  let timezone = config
    .context
    .timezone
    .as_deref()
    .map(str::trim)
    .filter(|tz| !tz.is_empty() && tz.len() <= 64 && !tz.contains(char::is_whitespace))
    .map(str::to_owned);
  let geolocation = config.context.geolocation.filter(|geo| {
    geo.latitude.is_finite()
      && (-90.0..=90.0).contains(&geo.latitude)
      && geo.longitude.is_finite()
      && (-180.0..=180.0).contains(&geo.longitude)
      && geo
        .accuracy
        .is_none_or(|a| a.is_finite() && (0.0..=1_000_000.0).contains(&a))
  });
  let extra_headers =
    ferricheck_core::session::validate_extra_headers(&config.context.extra_headers).unwrap_or_else(|_| {
      config
        .context
        .extra_headers
        .iter()
        .filter(|h| ferricheck_core::session::validate_extra_headers(std::slice::from_ref(h)).is_ok())
        .take(ferricheck_core::session::MAX_EXTRA_HEADERS)
        .map(|h| ferricheck_core::check::Header {
          name: h.name.trim().to_owned(),
          value: h.value.clone(),
        })
        .collect()
    });
  AgentSessionOptions {
    browser: (browser != BrowserName::Chromium).then_some(browser),
    device,
    viewport,
    color_scheme: config.context.color_scheme,
    locale,
    timezone,
    geolocation,
    extra_headers,
    ..AgentSessionOptions::default()
  }
}

/// Loads the tunnel and browser session options configured on `check_id`, if any.
pub async fn check_session_defaults(
  db: &sqlx::PgPool,
  check_id: Uuid,
) -> sqlx::Result<(Option<Uuid>, AgentSessionOptions)> {
  // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
  let row: Option<(String, Option<Uuid>, Value)> =
    sqlx::query_as("SELECT kind, tunnel_id, config FROM checks WHERE id = $1")
      .bind(check_id)
      .fetch_optional(db)
      .await?;
  let Some((kind, tunnel_id, config)) = row else {
    return Ok((None, AgentSessionOptions::default()));
  };
  let options = if kind == "browser" {
    serde_json::from_value::<BrowserConfig>(config)
      .ok()
      .map_or_default(|cfg| session_options_from_browser_config(&cfg))
  } else {
    AgentSessionOptions::default()
  };
  Ok((tunnel_id, options))
}

/// A run to start.
#[derive(Debug, Clone)]
pub struct NewRun {
  pub kind: Kind,
  pub goal: Option<String>,
  pub url: Option<String>,
  pub location: Option<Uuid>,
  pub tunnel_id: Option<Uuid>,
  pub session_options: AgentSessionOptions,
  pub output_schema: Option<Value>,
  pub credentials: Vec<String>,
  pub incident: Option<Uuid>,
  pub check: Option<Uuid>,
  pub created_by: Option<Uuid>,
  /// `web`, `api`, `mcp`, `cli` or `system`.
  pub via: &'static str,
}

/// Starts a run in its transaction: the row, its key, the audit entry and
/// the event. Answers the run and its key; the loop picks it up once
/// committed. `who` audits it as whoever asked, or as the system.
pub async fn insert(
  conn: &mut PgConnection,
  state: &AppState,
  (org, project): (Uuid, Uuid),
  new: &NewRun,
  who: Option<&ProjectAccess>,
) -> ApiResult<(Uuid, Uuid)> {
  let settings = settings_for(state, project).await?;
  let budget = match new.kind {
    Kind::Author => settings.author_budget,
    Kind::Incident => settings.incident_budget,
    Kind::Task => Budget::default_for(Kind::Task).within(settings.ceiling),
  };
  let model = state.ai.agent_model_for(org).await?;
  let run = sqlx::query_scalar!(
    "INSERT INTO agent_runs (org_id, project_id, kind, goal, url, location_id, credentials, incident_id, check_id,
                             autonomy, model, max_turns, max_seconds, max_micros, created_by, created_via)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
     ON CONFLICT (incident_id) WHERE created_via = 'system' DO NOTHING
     RETURNING id",
    org,
    project,
    new.kind.as_str(),
    new.goal,
    new.url,
    new.location,
    &new.credentials,
    new.incident,
    new.check,
    settings.autonomy.as_str(),
    model,
    i32::try_from(budget.turns).unwrap_or(i32::MAX),
    i32::try_from(budget.minutes * 60).unwrap_or(i32::MAX),
    i64::from(budget.cents) * 10_000,
    new.created_by,
    new.via,
  )
  .fetch_optional(&mut *conn)
  .await?
  .ok_or_else(|| ApiError::Conflict("the incident's agent already started".to_owned()))?;
  if new.tunnel_id.is_some() || !new.session_options.is_empty() || new.output_schema.is_some() {
    let options_json = serde_json::to_value(&new.session_options).map_err(anyhow::Error::from)?;
    // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
    sqlx::query("UPDATE agent_runs SET tunnel_id = $2, session_options = $3, output_schema = $4 WHERE id = $1")
      .bind(run)
      .bind(new.tunnel_id)
      .bind(options_json)
      .bind(&new.output_schema)
      .execute(&mut *conn)
      .await?;
  }
  // A random token is hashed and dropped: the key is presented by id
  // in-process, never as a bearer.
  let token = crate::crypto::new_token("fck_agent");
  let scopes: Vec<String> = new
    .kind
    .scopes()
    .iter()
    .map(|scope| scope.as_str().to_owned())
    .collect();
  let key = sqlx::query_scalar!(
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, created_by, expires_at, scopes, agent_run_id)
     VALUES ($1, $2, 'agent', $3, 'member', $4, now() + interval '30 days', $5, $6) RETURNING id",
    org,
    format!("ferricheck agent ({} run)", new.kind.as_str()),
    hash_token(&token),
    new.created_by,
    &scopes,
    run,
  )
  .fetch_one(&mut *conn)
  .await?;
  let data = json!({ "kind": new.kind, "goal": new.goal, "url": new.url, "incidentId": new.incident,
                     "tunnelId": new.tunnel_id, "autonomy": settings.autonomy, "budget": budget,
                     "credentials": new.credentials });
  match who {
    Some(access) => audit::record(&mut *conn, access, "agent_run.started", run, data).await?,
    None => {
      audit::write(
        &mut *conn,
        audit::Scope::Project { org, project },
        audit::Actor::SYSTEM,
        "agent_run.started",
        run,
        data,
      )
      .await?;
    },
  }
  publish(
    &mut *conn,
    org,
    Some(project),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run, "status": "queued" }),
  )
  .await?;
  Ok((run, key))
}

/// Starts the incident agent on an incident that just opened, if its
/// project turned it on and the organization may spend on its agent.
/// Answers whether it started; once per incident, whichever replica asks.
pub async fn start_for_incident(state: &AppState, org: Uuid, incident: Uuid) -> anyhow::Result<bool> {
  let Some(row) = sqlx::query!(
    r#"SELECT i.project_id AS "project_id!", i.check_id, incident_agent_location(i) AS location, p.agent_incidents
       FROM incidents i JOIN projects p ON p.id = i.project_id
       WHERE i.id = $1 AND i.org_id = $2"#,
    incident,
    org
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(false);
  };
  if !row.agent_incidents || !state.ai.configured(org).await? {
    return Ok(false);
  }
  if let Err(error) = crate::billing::agent::credit(state, org).await {
    tracing::info!(%error, %incident, "the incident agent does not start");
    return Ok(false);
  }
  let (tunnel_id, session_options) = match row.check_id {
    Some(check_id) => check_session_defaults(&state.db, check_id).await?,
    None => (None, AgentSessionOptions::default()),
  };
  let mut tx = state.db.begin().await?;
  let started = insert(
    &mut tx,
    state,
    (org, row.project_id),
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
      created_by: None,
      via: "system",
    },
    None,
  )
  .await;
  match started {
    Ok(_) => {
      tx.commit().await?;
      Ok(true)
    },
    Err(ApiError::Conflict(_)) => Ok(true),
    Err(error) => Err(anyhow::anyhow!("{error}")),
  }
}

/// Opens an author run's browser on its start page as the run, and lets
/// the loop take the run on. The browser is an ordinary session, so the
/// plan's session quota and a location with no room refuse it as they
/// would any.
///
/// # Errors
/// Why the browser could not open, as the sessions API refused it.
pub async fn open_browser(
  state: &AppState,
  app: axum::Router,
  key: Uuid,
  run: Uuid,
  access: &ProjectAccess,
  location: Uuid,
  url: &str,
) -> ApiResult<Uuid> {
  let inproc = inproc::Inproc::new(app, key);
  let seconds = sqlx::query_scalar!("SELECT max_seconds FROM agent_runs WHERE id = $1", run)
    .fetch_one(&state.db)
    .await?;
  let (tunnel_id, session_options) = load_session_options(&state.db, run).await?;
  let session = run::open_session(
    state,
    &inproc,
    (&access.slug, &access.project_slug),
    (location, Some(url), seconds),
    tunnel_id,
    &session_options,
  )
  .await
  .map_err(|refused| match refused.status {
    429 => ApiError::Busy {
      code: if refused.code == "quota_exceeded" {
        "quota_exceeded"
      } else {
        "no_capacity"
      },
      message: refused.message,
      retry_after: 10,
    },
    402 => ApiError::PaymentRequired {
      code: if refused.code == "spend_limit_reached" {
        "spend_limit_reached"
      } else {
        "browser_allowance_reached"
      },
      message: refused.message,
    },
    409 => ApiError::Conflict(refused.message),
    _ => ApiError::Unprocessable(refused.message),
  })?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE agent_runs SET session_id = $2, next_step_at = now() WHERE id = $1",
    run,
    session
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run, "sessionId": session }),
  )
  .await?;
  tx.commit().await?;
  Ok(session)
}

/// The run's key, while it is live.
pub async fn key_of(db: &sqlx::PgPool, run: Uuid) -> sqlx::Result<Option<Uuid>> {
  sqlx::query_scalar!(
    "SELECT id FROM api_keys WHERE agent_run_id = $1 AND revoked_at IS NULL",
    run
  )
  .fetch_optional(db)
  .await
}

/// Lets the run's key go once nothing needs it: the run is over and no
/// proposal of it waits for a person.
pub async fn settle_key(conn: &mut PgConnection, run: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE api_keys k SET revoked_at = now()
     WHERE k.agent_run_id = $1 AND k.revoked_at IS NULL
       AND EXISTS (SELECT 1 FROM agent_runs r WHERE r.id = $1
                   AND r.status IN ('succeeded', 'failed', 'stopped', 'cancelled'))
       AND NOT EXISTS (SELECT 1 FROM agent_actions a WHERE a.run_id = $1 AND a.status = 'pending')",
    run
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// Asks a run to stop. The replica holding it stops at its next step; one
/// nobody holds stops now.
pub async fn cancel(state: &AppState, access: &ProjectAccess, run: Uuid) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "UPDATE agent_runs SET cancel_requested_at = coalesce(cancel_requested_at, now()), paused_at = NULL,
            waited_ms = waited_ms + coalesce((extract(epoch FROM now() - paused_at) * 1000)::bigint, 0),
            next_step_at = now(), updated_at = now()
     WHERE id = $1 AND project_id = $2 AND status IN ('queued', 'running', 'paused') RETURNING status",
    run,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if row.is_none() {
    return Err(refused(&mut tx, access, run, "the run is over").await);
  }
  sqlx::query!(
    "UPDATE agent_runs SET status = 'running' WHERE id = $1 AND status = 'paused'",
    run
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, access, "agent_run.cancelled", run, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run, "cancelRequested": true }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

/// Why a change to a run was not made: a run of another project is not
/// found, whatever state it is in; one of this project's is in the wrong
/// state for it.
async fn refused(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  run: Uuid,
  conflict: &str,
) -> ApiError {
  let here = sqlx::query_scalar!(
    "SELECT id FROM agent_runs WHERE id = $1 AND project_id = $2",
    run,
    access.project_id
  )
  .fetch_optional(&mut **tx)
  .await;
  match here {
    Ok(Some(_)) => ApiError::Conflict(conflict.to_owned()),
    Ok(None) => ApiError::NotFound("agent run"),
    Err(error) => error.into(),
  }
}

/// A person takes the run's browser over: the run waits, taking no step,
/// until it is handed back.
pub async fn pause(state: &AppState, access: &ProjectAccess, run: Uuid) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  let paused = sqlx::query_scalar!(
    "UPDATE agent_runs SET status = 'paused', paused_at = now(), updated_at = now()
     WHERE id = $1 AND project_id = $2 AND status IN ('queued', 'running') RETURNING id",
    run,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if paused.is_none() {
    return Err(refused(&mut tx, access, run, "only a run under way can be taken over").await);
  }
  audit::record(&mut *tx, access, "agent_run.taken_over", run, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run, "status": "paused" }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

/// Hands the browser back: the run carries on, told a person used it and
/// what they said, and that the page may have changed.
pub async fn resume(state: &AppState, access: &ProjectAccess, run: Uuid, note: Option<&str>) -> ApiResult<()> {
  let mut text = "A person took over the browser and has handed it back; the page may have changed, so take a \
                  fresh snapshot before acting."
    .to_owned();
  if let Some(note) = note.map(str::trim).filter(|note| !note.is_empty()) {
    text.push_str(" They wrote: ");
    text.push_str(&ferricheck_core::text::clip(note, 2000));
  }
  let mut tx = state.db.begin().await?;
  let resumed = sqlx::query_scalar!(
    "UPDATE agent_runs SET status = 'running', paused_at = NULL, next_step_at = now(), updated_at = now(),
            waited_ms = waited_ms + coalesce((extract(epoch FROM now() - paused_at) * 1000)::bigint, 0),
            notes = notes || jsonb_build_array($3::text)
     WHERE id = $1 AND project_id = $2 AND status = 'paused' RETURNING id",
    run,
    access.project_id,
    text,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if resumed.is_none() {
    return Err(refused(&mut tx, access, run, "the run is not waiting on a person").await);
  }
  audit::record(&mut *tx, access, "agent_run.handed_back", run, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": run, "status": "running" }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

/// A person approves what they could do themselves; anyone who edits the
/// project's checks or responds to its incidents may reject.
fn may_decide(access: &ProjectAccess, kind: Kind, tool: &str, approve: bool) -> ApiResult<()> {
  if !approve {
    return access
      .allow(ProjectAction::ChecksEdit)
      .or_else(|_| access.allow(ProjectAction::IncidentsRespond));
  }
  match tools::class(kind, tool) {
    Some(tools::Class::Check) => access.allow(ProjectAction::ChecksEdit),
    Some(tools::Class::Incident) => access.allow(ProjectAction::IncidentsRespond),
    Some(tools::Class::Customer) => access.require(OrgAction::StatusReportsPost),
    _ => Err(ApiError::Conflict("the action is not one a person approves".to_owned())),
  }
}

/// What the run is told of a decision, on its next turn.
fn told(action: Uuid, tool: &str, approve: bool, outcome: &Value, note: Option<&str>) -> String {
  match (approve, outcome["status"].as_str()) {
    (true, Some("done")) => format!("A person approved proposal {action} ({tool}) and it was carried out."),
    (true, _) => format!(
      "A person approved proposal {action} ({tool}) but it failed: {}",
      outcome["error"].as_str().unwrap_or("")
    ),
    (false, _) => format!(
      "A person rejected proposal {action} ({tool}){}",
      note.map_or_default(|note| format!(": {}", ferricheck_core::text::clip(note, 1000)))
    ),
  }
}

/// Ends every run of a project that stops, inside `tx`: each is cancelled
/// with its key revoked, and proposals nobody decided are rejected. A step
/// under way finds its run over and stops.
pub async fn stop_project(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  project: Uuid,
  reason: &str,
) -> sqlx::Result<()> {
  let ended = sqlx::query_scalar!(
    r#"WITH ended AS (
         UPDATE agent_runs SET status = 'cancelled', stop_reason = 'cancelled', summary = $2, finished_at = now(),
                updated_at = now(), lease_until = NULL, lease_holder = NULL
         WHERE project_id = $1 AND status IN ('queued', 'running', 'paused') RETURNING id
       ),
       revoked AS (
         UPDATE api_keys SET revoked_at = now() WHERE agent_run_id IN (SELECT id FROM ended) AND revoked_at IS NULL
       )
       SELECT id AS "id!" FROM ended"#,
    project,
    reason,
  )
  .fetch_all(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE agent_actions SET status = 'rejected', error = $2, decided_at = now()
     WHERE project_id = $1 AND status = 'pending'",
    project,
    reason,
  )
  .execute(&mut **tx)
  .await?;
  for run in ended {
    publish(
      &mut **tx,
      org,
      Some(project),
      EventKind::AgentRunUpdated,
      json!({ "agentRunId": run, "status": "cancelled" }),
    )
    .await?;
  }
  Ok(())
}

/// Approves or rejects a proposal. An approved one is carried out at once
/// with the run's key, as the run would have, and only if the person
/// approving could do it themselves.
pub async fn decide(
  state: &AppState,
  access: &ProjectAccess,
  action: Uuid,
  approve: bool,
  note: Option<&str>,
) -> ApiResult<Value> {
  let row = sqlx::query!(
    "SELECT a.run_id, a.tool, a.input, a.status, r.kind, o.slug AS org_slug, p.slug AS project_slug
     FROM agent_actions a JOIN agent_runs r ON r.id = a.run_id
     JOIN organizations o ON o.id = a.org_id JOIN projects p ON p.id = a.project_id
     WHERE a.id = $1 AND a.project_id = $2",
    action,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("agent action"))?;
  if row.status != "pending" {
    return Err(ApiError::Conflict(format!("the action is {} already", row.status)));
  }
  let kind = Kind::parse(&row.kind).ok_or_else(|| anyhow::anyhow!("a run of an unknown kind"))?;
  may_decide(access, kind, &row.tool, approve)?;
  // Claimed first, so two people approving at once carry it out once.
  let claimed = sqlx::query_scalar!(
    "UPDATE agent_actions SET status = $2, decided_by = $3, decided_at = now()
     WHERE id = $1 AND status = 'pending' RETURNING id",
    action,
    if approve { "done" } else { "rejected" },
    access.actor.user_id(),
  )
  .fetch_optional(&state.db)
  .await?;
  if claimed.is_none() {
    return Err(ApiError::Conflict("someone decided the action already".to_owned()));
  }
  let mut outcome = json!({ "status": if approve { "done" } else { "rejected" } });
  if approve {
    let result = run::carry_out(
      state,
      (row.run_id, action),
      (&row.org_slug, &row.project_slug),
      &row.tool,
      &row.input,
    )
    .await;
    let (status, result, error) = match result {
      Ok(result) if !result.is_error => (
        "done",
        result.structured.unwrap_or(json!({ "text": result.text })),
        None,
      ),
      Ok(result) => ("failed", Value::Null, Some(result.text)),
      Err(error) => ("failed", Value::Null, Some(format!("{error:#}"))),
    };
    sqlx::query!(
      "UPDATE agent_actions SET status = $2, result = $3, error = $4 WHERE id = $1",
      action,
      status,
      result,
      error,
    )
    .execute(&state.db)
    .await?;
    outcome = json!({ "status": status, "result": result, "error": error });
  }
  let told = told(action, &row.tool, approve, &outcome, note);
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE agent_runs SET notes = notes || jsonb_build_array($2::text), updated_at = now()
     WHERE id = $1 AND status IN ('queued', 'running', 'paused')",
    row.run_id,
    told,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    if approve {
      "agent_action.approved"
    } else {
      "agent_action.rejected"
    },
    action,
    json!({ "runId": row.run_id, "tool": row.tool, "status": outcome["status"], "note": note }),
  )
  .await?;
  settle_key(&mut tx, row.run_id).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AgentRunUpdated,
    json!({ "agentRunId": row.run_id, "actionId": action }),
  )
  .await?;
  tx.commit().await?;
  Ok(outcome)
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;
  use crate::config::ServerConfig;

  #[tokio::test]
  async fn self_hosted_effective_limits_do_not_cap_agent_budget_at_free_plan() {
    #[derive(clap::Parser)]
    struct Wrapper {
      #[command(flatten)]
      server: ServerConfig,
    }
    let mut config = Wrapper::try_parse_from([
      "ferricheck-server",
      "--database-url",
      "postgres://unused/unused",
      "--secret-key",
      "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      "--storage",
      "file:///tmp/ferricheck-agent-mod-test",
    ])
    .unwrap()
    .server;
    config.stripe_secret_key = None;
    config.plans_enabled = None;
    let pool = sqlx::PgPool::connect_lazy("postgres://unused/unused").unwrap();
    let state = AppState::new(pool, config).unwrap();

    let ceiling = Budget::ceiling(&state.effective_limits("free"));
    assert!(
      ceiling.cents > crate::plans::Plan::Free.limits().agent_monthly_cents,
      "self-hosted agent ceiling ({} cents) must exceed Free plan cap",
      ceiling.cents
    );
  }

  #[test]
  fn inherits_browser_config_options_safely_for_sessions() {
    let config: BrowserConfig = serde_json::from_value(json!({
      "script": "await page.goto('https://example.com');",
      "browser": "webkit",
      "context": {
        "device": "iPhone 15",
        "viewport": { "width": 4096, "height": 844 },
        "colorScheme": "dark",
        "locale": "en-GB",
        "timezone": "Europe/Berlin",
        "geolocation": { "latitude": 52.52, "longitude": 13.405, "accuracy": 20.0 },
        "extraHeaders": [
          { "name": "X-WAF-Bypass", "value": "{{WAF_TOKEN}}" }
        ]
      }
    }))
    .unwrap();
    let opts = session_options_from_browser_config(&config);
    assert_eq!(opts.browser, Some(BrowserName::Webkit));
    assert_eq!(opts.device.as_deref(), Some("iPhone 15"));
    assert_eq!(
      opts.viewport,
      Some(Viewport {
        width: 4000,
        height: 844
      })
    );
    assert_eq!(opts.color_scheme, Some(ColorScheme::Dark));
    assert_eq!(opts.locale.as_deref(), Some("en-GB"));
    assert_eq!(opts.timezone.as_deref(), Some("Europe/Berlin"));
    assert!(opts.geolocation.is_some());
    assert_eq!(opts.extra_headers.len(), 1);
    assert_eq!(opts.extra_headers[0].name, "X-WAF-Bypass");
    assert_eq!(opts.extra_headers[0].value, "{{WAF_TOKEN}}");

    // Mobile device is omitted on Firefox because Firefox cannot emulate mobile viewports.
    let ff: BrowserConfig = serde_json::from_value(json!({
      "script": "await page.goto('https://example.com');",
      "browser": "firefox",
      "context": { "device": "iPhone 15" }
    }))
    .unwrap();
    let ff_opts = session_options_from_browser_config(&ff);
    assert_eq!(ff_opts.browser, Some(BrowserName::Firefox));
    assert!(ff_opts.device.is_none());
  }

  #[test]
  fn kind_task_round_trips_and_has_default_budget() {
    assert_eq!(Kind::Task.as_str(), "task");
    assert_eq!(Kind::parse("task"), Some(Kind::Task));
    assert_eq!(serde_json::to_value(Kind::Task).unwrap(), json!("task"));
    assert_eq!(serde_json::from_value::<Kind>(json!("task")).unwrap(), Kind::Task);
    let budget = Budget::default_for(Kind::Task);
    assert!(budget.turns > 0 && budget.minutes > 0 && budget.cents > 0);
  }

  #[test]
  fn session_options_serializes_profile_proxy_navigation_policy_and_webmcp() {
    let empty = AgentSessionOptions::default();
    assert!(empty.is_empty());
    assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

    let opts = AgentSessionOptions {
      profile: Some("signed-in-admin".to_owned()),
      profile_read_only: true,
      proxy: Some(crate::api::sessions::ProxyInput {
        server: "http://proxy.internal:8080".to_owned(),
        credentials: Some("PROXY_CREDS".to_owned()),
      }),
      navigation_policy: Some(ferricheck_core::session::SessionNavigationPolicy {
        allow_hosts: vec!["*.example.com".to_owned()],
        deny_hosts: vec!["evil.example.com".to_owned()],
        block_private_networks: true,
      }),
      enable_webmcp: true,
      ..AgentSessionOptions::default()
    };
    assert!(!opts.is_empty());
    let wire = serde_json::to_value(&opts).unwrap();
    assert_eq!(wire["profile"], "signed-in-admin");
    assert_eq!(wire["profileReadOnly"], true);
    assert_eq!(wire["proxy"]["server"], "http://proxy.internal:8080");
    assert_eq!(wire["proxy"]["credentials"], "PROXY_CREDS");
    assert_eq!(wire["navigationPolicy"]["allowHosts"], json!(["*.example.com"]));
    assert_eq!(wire["navigationPolicy"]["denyHosts"], json!(["evil.example.com"]));
    assert_eq!(wire["navigationPolicy"]["blockPrivateNetworks"], true);
    assert_eq!(wire["enableWebmcp"], true);

    let round: AgentSessionOptions = serde_json::from_value(wire).unwrap();
    assert_eq!(round, opts);
  }

  #[test]
  fn output_schema_validation_enforces_size_type_and_data_contract() {
    let schema = json!({
      "type": "object",
      "required": ["orderId", "total"],
      "properties": {
        "orderId": { "type": "string", "pattern": "^ORD-[0-9]+$" },
        "total": { "type": "number", "minimum": 0 }
      },
      "additionalProperties": false
    });
    assert!(compile_output_schema(&schema).is_ok());
    assert!(validate_output_data(&schema, &json!({ "orderId": "ORD-42", "total": 19.99 })).is_ok());

    let mismatch = validate_output_data(&schema, &json!({ "orderId": "BAD", "total": -5 })).unwrap_err();
    assert!(mismatch.contains("orderId") || mismatch.contains("ORD"), "{mismatch}");

    assert!(compile_output_schema(&json!("not-a-schema")).is_err());

    let huge = json!({ "description": "x".repeat(MAX_OUTPUT_SCHEMA_BYTES + 128) });
    let err = compile_output_schema(&huge).unwrap_err();
    assert!(err.contains("exceeds maximum size"), "{err}");
  }
}
