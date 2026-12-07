//! Where checks run. Public locations are run by the platform; a private
//! location is a set of runners an organization runs itself, typically
//! inside its own network.
//!
//! Status is computed here, once, so every screen, the CLI and the alerts
//! use the same words. A runner is online while it has called in within
//! the last two minutes; a location is online while any of its runners is.

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::{BrowserBuild, Capabilities, MAX_LABELS, is_outdated, valid_label};
use ferricheck_core::{BrowserName, Isolation, JobKind, Resource, TlsOptions};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::checks::{FirstRun, Scheduled, hold_schedules, sync_schedules};
use crate::api::runner::LOCATION_KEY_PREFIX;
use crate::api::runs::RunSummary;
use crate::api::types::{Cursor, Page, required, slugify};
use crate::auth::{Actor, OrgAccess};
use crate::auth::{ProjectAccess, resolve_project};
use crate::crypto::{hash_token, new_token};
use crate::engine::locations::{CONTROL_PLANE_VERSION, CalledOff, Waiting, call_off, unsupported};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{nudge_runners, publish, wake_location};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub const RUNNER_TOKEN_PREFIX: &str = "fcr";

/// How long a revoked runner stays listed, so a revocation is seen rather
/// than the row vanishing.
const REVOKED_LISTED_DAYS: i32 = 30;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get, update, delete))
    .routes(routes!(get_grant, set_grant))
    .routes(routes!(project_locations))
    .routes(routes!(location_checks))
    .routes(routes!(install))
    .routes(routes!(list_runners))
    .routes(routes!(get_runner, update_runner, remove_runner))
    .routes(routes!(drain_runner))
    .routes(routes!(runner_connections))
    .routes(routes!(runner_runs))
    .routes(routes!(list_keys, create_key))
    .routes(routes!(revoke_key))
    .routes(routes!(queue))
}

/// A location's state, one word for every screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LocationStatus {
  /// No runner here has ever called in.
  NeverConnected,
  /// At least one runner called in within the last two minutes.
  Online,
  /// Runners called in before, none within the last two minutes.
  Offline,
  /// Takes no work: scheduled checks here are skipped, on-demand work is
  /// refused.
  Paused,
}

/// A runner's state, in the same words as a location's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunnerStatus {
  /// Added with a token that was never used.
  NeverConnected,
  /// Called in within the last two minutes.
  Online,
  /// Connected or not, it is offered no work; what it holds it finishes.
  Paused,
  /// Online and asked to stop: it takes no work, finishes what it holds
  /// and exits.
  Draining,
  /// Said goodbye when it stopped.
  Disconnected,
  /// Went silent for two minutes without saying goodbye.
  Lost,
  /// Removed by an admin, with its key or with its location: it can no
  /// longer call in.
  Removed,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Location {
  pub id: Uuid,
  /// The location's identifier in the CLI, `deploy` files and the API. It
  /// never changes.
  pub slug: String,
  pub name: String,
  pub region: String,
  pub private: bool,
  pub status: LocationStatus,
  /// The status needs someone: offline while checks run here or its
  /// offline alert is on, or never connected once that alert went out.
  pub attention: bool,
  /// Runners seen in the last two minutes.
  pub runners_online: i64,
  /// Runners not removed, online or not: one per process for runners that
  /// joined with a key.
  pub runners_total: i64,
  /// Location keys runners can join with, not revoked.
  pub keys: i64,
  /// Jobs waiting for a runner right now.
  pub queued: i64,
  /// Jobs the online runners run at once, and how many they are running.
  pub slots: i64,
  pub in_flight: i64,
  /// When a runner here last called in.
  pub last_seen_at: Option<DateTime<Utc>>,
  /// The ferricheck versions the online runners run, oldest first.
  pub versions: Vec<String>,
  /// Distinct browser engines reported by online runners here (e.g.
  /// `chromium`, `firefox`, `webkit`, `lightpanda`), sorted.
  #[serde(default)]
  pub browsers: Vec<String>,
  /// Distinct `ferridriver` versions reported by online runners here, sorted.
  #[serde(default)]
  pub ferridriver_versions: Vec<String>,
  /// Whether any online runner here advertises Wayland (`wlandr`) display support.
  #[serde(default)]
  pub wland_available: bool,
  /// Online runners older than the control plane.
  pub outdated_runners: i64,
  /// Runners older than the control plane's minimum
  /// (`FERRICHECK_MIN_RUNNER_VERSION`), which are refused work.
  pub unsupported_runners: i64,
  /// The oldest runner version the control plane accepts, when its
  /// operator set one.
  pub min_runner_version: Option<String>,
  /// The labels each runner here carries, one set per distinct
  /// combination, so a check requiring labels can tell whether any runner
  /// here would take it.
  pub runner_labels: Vec<Vec<String>>,
  /// The most jobs the location's runners hold at once; absent for no cap.
  /// Concurrent claims may pass it by one claim's batch.
  pub max_running: Option<i32>,
  /// Jobs offered to or running on the location's runners now (at a
  /// shared location, this organization's).
  pub running: i64,
  /// This organization's checks that run here.
  pub checks: i64,
  /// Of those, the ones with no other location; deleting the location is
  /// refused while there are any.
  pub exclusive_checks: i64,
  /// Private locations: the CA bundle and client certificate checks here
  /// use when they set none of their own.
  pub tls: TlsOptions,
  /// Private locations: minutes without a runner online before admins are
  /// told; absent when they are not.
  pub offline_alert_minutes: Option<i32>,
  /// Since when the location has been reported offline, or as never having
  /// had a runner.
  pub offline_since: Option<DateTime<Utc>>,
  /// The warm floor of workers an autoscaler should keep, by time window.
  pub minimum_schedule: MinimumSchedule,
  /// What the schedule asks for now.
  pub desired_minimum: i32,
  /// The least isolation this pool's workers must give a job that runs
  /// customer code (suites, sessions, and every job with a browser): a
  /// worker isolating less is never offered one. Always `sandbox` on a
  /// public pool, which every organization shares.
  pub isolation: Isolation,
  pub paused_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
  /// Set on a deleted location, listed only when asked for with
  /// `deleted=true`, so history can still name it.
  pub deleted_at: Option<DateTime<Utc>>,
  /// The projects whose work the location runs.
  pub grant: LocationGrant,
}

/// Which projects a location runs the work of: every project, or chosen
/// ones. A project it does not run cannot pick it for a check, a test, a
/// suite run, a session or a draft, and its runners are never offered that
/// project's work.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationGrant {
  /// Every project of the organization: the default, and always so for a
  /// shared location.
  pub all_projects: bool,
  /// Otherwise the projects chosen, those the caller reaches, by name.
  pub projects: Vec<GrantedProject>,
  /// Chosen projects the caller does not reach, counted but not named.
  pub hidden_projects: i64,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GrantedProject {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub archived: bool,
}

/// Workers to keep running whatever the queue, by time window, so a burst
/// of scheduled checks never meets a pool scaled to nothing.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MinimumSchedule {
  /// The IANA time zone the windows are read in.
  pub timezone: String,
  pub windows: Vec<MinimumWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MinimumWindow {
  /// ISO weekdays: 1 is Monday, 7 Sunday.
  pub days: Vec<u8>,
  /// `HH:MM`, inclusive.
  pub start: String,
  /// `HH:MM`, exclusive; `24:00` for the end of the day.
  pub end: String,
  pub workers: u32,
}

const MAX_WINDOWS: usize = 20;

fn minutes(text: &str) -> Option<u32> {
  let (hours, mins) = text.split_once(':')?;
  if hours.len() != 2 || mins.len() != 2 {
    return None;
  }
  let (hours, mins): (u32, u32) = (hours.parse().ok()?, mins.parse().ok()?);
  (mins < 60 && (hours < 24 || (hours == 24 && mins == 0))).then_some(hours * 60 + mins)
}

async fn valid_schedule(state: &AppState, schedule: &MinimumSchedule) -> ApiResult<()> {
  if !crate::api::types::known_time_zone(&state.db, &schedule.timezone).await? {
    return Err(ApiError::invalid(
      "minimumSchedule.timezone",
      "an IANA time zone such as Europe/Berlin or UTC",
    ));
  }
  if schedule.windows.len() > MAX_WINDOWS {
    return Err(ApiError::invalid(
      "minimumSchedule.windows",
      format!("at most {MAX_WINDOWS} windows"),
    ));
  }
  for (at, window) in schedule.windows.iter().enumerate() {
    let field = |name: &str| format!("minimumSchedule.windows.{at}.{name}");
    if window.days.is_empty() || window.days.iter().any(|day| !(1..=7).contains(day)) {
      return Err(ApiError::invalid(
        field("days"),
        "weekdays from 1 (Monday) to 7 (Sunday)",
      ));
    }
    match (minutes(&window.start), minutes(&window.end)) {
      (Some(start), Some(end)) if start < end && start < 24 * 60 => {},
      _ => {
        return Err(ApiError::invalid(
          field("end"),
          "a window runs from HH:MM to a later HH:MM, at most 24:00; split one across midnight in two",
        ));
      },
    }
    if window.workers > 10_000 {
      return Err(ApiError::invalid(field("workers"), "at most 10000 workers"));
    }
  }
  Ok(())
}

struct LocationRow {
  id: Uuid,
  slug: String,
  name: String,
  region: String,
  private: bool,
  runners_online: i64,
  runners_total: i64,
  keys: i64,
  queued: i64,
  slots: i64,
  in_flight: i64,
  last_seen_at: Option<DateTime<Utc>>,
  online_versions: Vec<String>,
  versions: Vec<String>,
  runner_labels: serde_json::Value,
  max_running: Option<i32>,
  running: i64,
  tls: serde_json::Value,
  offline_alert_minutes: Option<i32>,
  offline_alerted_at: Option<DateTime<Utc>>,
  minimum_schedule: serde_json::Value,
  desired_minimum: i32,
  isolation: String,
  paused_at: Option<DateTime<Utc>>,
  deleted_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  ever_connected: bool,
  checks: i64,
  exclusive_checks: i64,
  all_projects: bool,
}

impl From<LocationRow> for Location {
  fn from(row: LocationRow) -> Self {
    let outdated = row
      .online_versions
      .iter()
      .filter(|version| is_outdated(version, CONTROL_PLANE_VERSION))
      .count();
    let mut versions = row.online_versions;
    versions.sort_by(|a, b| {
      if is_outdated(a, b) {
        std::cmp::Ordering::Less
      } else if is_outdated(b, a) {
        std::cmp::Ordering::Greater
      } else {
        a.cmp(b)
      }
    });
    versions.dedup();
    let status = if row.paused_at.is_some() {
      LocationStatus::Paused
    } else if row.runners_online > 0 {
      LocationStatus::Online
    } else if row.ever_connected {
      LocationStatus::Offline
    } else {
      LocationStatus::NeverConnected
    };
    let offline_alert_minutes = row.offline_alert_minutes.filter(|_| row.private);
    let attention = match status {
      LocationStatus::Offline => row.checks > 0 || offline_alert_minutes.is_some(),
      LocationStatus::NeverConnected => row.offline_alerted_at.is_some(),
      LocationStatus::Online | LocationStatus::Paused => false,
    };
    Self {
      id: row.id,
      slug: row.slug,
      name: row.name,
      region: row.region,
      private: row.private,
      status,
      attention,
      runners_online: row.runners_online,
      runners_total: row.runners_total,
      keys: row.keys,
      queued: row.queued,
      slots: row.slots,
      in_flight: row.in_flight,
      last_seen_at: row.last_seen_at,
      versions,
      browsers: Vec::new(),
      ferridriver_versions: Vec::new(),
      wland_available: false,
      outdated_runners: i64::try_from(outdated).unwrap_or(i64::MAX),
      unsupported_runners: 0,
      min_runner_version: None,
      runner_labels: serde_json::from_value(row.runner_labels).unwrap_or_default(),
      max_running: row.max_running,
      running: row.running,
      checks: row.checks,
      exclusive_checks: row.exclusive_checks,
      tls: serde_json::from_value(row.tls).unwrap_or_default(),
      offline_alert_minutes,
      offline_since: row.offline_alerted_at,
      minimum_schedule: serde_json::from_value(row.minimum_schedule).unwrap_or(MinimumSchedule {
        timezone: "UTC".to_owned(),
        windows: Vec::new(),
      }),
      desired_minimum: row.desired_minimum,
      isolation: row.isolation.parse().unwrap_or(Isolation::Sandbox),
      paused_at: row.paused_at,
      created_at: row.created_at,
      deleted_at: row.deleted_at,
      grant: LocationGrant {
        all_projects: row.all_projects,
        projects: Vec::new(),
        hidden_projects: 0,
      },
    }
  }
}

/// Which of an organization's locations to list.
#[derive(Debug, Clone, Copy, Default)]
struct Listing {
  only: Option<Uuid>,
  deleted: bool,
  /// Only those that run this project's work.
  project: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct OnlineRunnerCapsRow {
  location_id: Uuid,
  browsers: serde_json::Value,
  capabilities: Option<serde_json::Value>,
  ferridriver_version: Option<String>,
}

fn push_browsers(target: &mut std::collections::BTreeSet<String>, value: &serde_json::Value) {
  match value {
    serde_json::Value::Array(items) => {
      for item in items {
        let name = item
          .as_str()
          .or_else(|| item.get("name").and_then(serde_json::Value::as_str));
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
          target.insert(name.to_ascii_lowercase());
        }
      }
    },
    serde_json::Value::Object(map) => {
      for key in map.keys() {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
          target.insert(trimmed.to_ascii_lowercase());
        }
      }
    },
    _ => {},
  }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct LocationRunnerCaps {
  browsers: Vec<String>,
  ferridriver_versions: Vec<String>,
  wland_available: bool,
}

fn collect_runner_capabilities(rows: &[OnlineRunnerCapsRow]) -> rustc_hash::FxHashMap<Uuid, LocationRunnerCaps> {
  #[derive(Default)]
  struct Acc {
    browsers: std::collections::BTreeSet<String>,
    fd_versions: std::collections::BTreeSet<String>,
    wland_available: bool,
  }

  let mut by_location: rustc_hash::FxHashMap<Uuid, Acc> = rustc_hash::FxHashMap::default();
  for row in rows {
    let acc = by_location.entry(row.location_id).or_default();
    push_browsers(&mut acc.browsers, &row.browsers);
    if let Some(caps) = &row.capabilities {
      if let Some(cap_browsers) = caps.get("browsers") {
        push_browsers(&mut acc.browsers, cap_browsers);
      }
      if row.ferridriver_version.is_none()
        && let Some(version) = caps.get("ferridriver").and_then(serde_json::Value::as_str)
      {
        let trimmed = version.trim();
        if !trimmed.is_empty() {
          acc.fd_versions.insert(trimmed.to_owned());
        }
      }
      if caps
        .get("wlandr")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|version| !version.trim().is_empty())
      {
        acc.wland_available = true;
      }
    }
    if let Some(version) = row.ferridriver_version.as_deref() {
      let trimmed = version.trim();
      if !trimmed.is_empty() {
        acc.fd_versions.insert(trimmed.to_owned());
      }
    }
  }
  by_location
    .into_iter()
    .map(|(location_id, acc)| {
      (
        location_id,
        LocationRunnerCaps {
          browsers: acc.browsers.into_iter().collect(),
          ferridriver_versions: acc.fd_versions.into_iter().collect(),
          wland_available: acc.wland_available,
        },
      )
    })
    .collect()
}

async fn load_runner_capabilities(
  db: &sqlx::PgPool,
  location_ids: &[Uuid],
) -> ApiResult<rustc_hash::FxHashMap<Uuid, LocationRunnerCaps>> {
  if location_ids.is_empty() {
    return Ok(rustc_hash::FxHashMap::default());
  }
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let cap_rows = sqlx::query_as::<_, OnlineRunnerCapsRow>(
    "SELECT r.location_id, r.browsers, r.capabilities, r.ferridriver_version
     FROM runners r
     WHERE r.location_id = ANY($1)
       AND r.revoked_at IS NULL
       AND r.last_seen_at > now() - interval '2 minutes'
       AND r.goodbye_at IS NULL",
  )
  .bind(location_ids)
  .fetch_all(db)
  .await?;
  Ok(collect_runner_capabilities(&cap_rows))
}

async fn locations(state: &AppState, access: &OrgAccess, listing: Listing) -> ApiResult<Vec<Location>> {
  let org = access.org_id;
  let rows = sqlx::query_as!(
    LocationRow,
    r#"SELECT l.id, l.slug, l.name, l.region, l.org_id IS NOT NULL AS "private!",
              coalesce(h.online, 0) AS "runners_online!", coalesce(h.total, 0) AS "runners_total!",
              (SELECT count(*) FROM location_keys k WHERE k.location_id = l.id AND k.revoked_at IS NULL) AS "keys!",
              (SELECT count(*) FROM jobs j WHERE j.location_id = l.id AND j.status = 'queued'
                 AND (l.org_id IS NOT NULL OR j.org_id = $1)) AS "queued!",
              coalesce(h.slots, 0) AS "slots!", coalesce(h.in_flight, 0) AS "in_flight!", h.last_seen_at,
              coalesce(h.versions, '{}') AS "online_versions!", coalesce(h.all_versions, '{}') AS "versions!",
              coalesce(h.labels, '[]') AS "runner_labels!", l.max_running,
              (SELECT count(*) FROM jobs j WHERE j.location_id = l.id AND j.status IN ('offered', 'leased')
                 AND (l.org_id IS NOT NULL OR j.org_id = $1)) AS "running!",
              l.tls, l.offline_alert_minutes, l.offline_alerted_at,
              l.minimum_schedule, pool_desired_minimum(l.minimum_schedule, now()) AS "desired_minimum!",
              l.isolation, l.paused_at, l.deleted_at, l.created_at,
              EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.last_seen_at IS NOT NULL)
                OR EXISTS (SELECT 1 FROM location_keys k WHERE k.location_id = l.id AND k.last_used_at IS NOT NULL)
                AS "ever_connected!",
              coalesce(c.checks, 0) AS "checks!", coalesce(c.exclusive, 0) AS "exclusive_checks!",
              l.all_projects
       FROM locations l
       LEFT JOIN LATERAL (
         SELECT count(*) FILTER (WHERE r.online) AS online,
                count(*) AS total,
                sum(r.slots) FILTER (WHERE r.online)::bigint AS slots,
                sum(r.in_flight) FILTER (WHERE r.online)::bigint AS in_flight,
                max(r.last_seen_at) AS last_seen_at,
                array_agg(r.version) FILTER (WHERE r.online AND r.version IS NOT NULL) AS versions,
                array_agg(r.version) FILTER (WHERE r.version IS NOT NULL) AS all_versions,
                (SELECT jsonb_agg(DISTINCT coalesce(s.capabilities->'labels', '[]')) FROM runners s
                 WHERE s.location_id = l.id AND s.revoked_at IS NULL AND s.capabilities IS NOT NULL) AS labels
         FROM (SELECT r.*, r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL AS online
               FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL) r
       ) h ON true
       LEFT JOIN LATERAL (
         SELECT count(*) AS checks,
                count(*) FILTER (WHERE NOT EXISTS (SELECT 1 FROM check_locations o
                                                   WHERE o.check_id = cl.check_id AND o.location_id <> l.id)) AS exclusive
         FROM check_locations cl JOIN checks ch ON ch.id = cl.check_id
         WHERE cl.location_id = l.id AND ch.org_id = $1
       ) c ON true
       WHERE (l.org_id IS NULL OR l.org_id = $1) AND l.id <> $2 AND ($3::uuid IS NULL OR l.id = $3)
         AND (l.deleted_at IS NULL OR $4) AND ($5::uuid IS NULL OR location_grants(l.id, $5))
       ORDER BY l.org_id NULLS FIRST, l.name"#,
    org,
    CONTROL_PLANE_LOCATION,
    listing.only,
    listing.deleted,
    listing.project,
  )
  .fetch_all(&state.db)
  .await?;
  let granted = sqlx::query!(
    r#"SELECT g.location_id, p.id, p.slug, p.name, p.archived_at IS NOT NULL AS "archived!"
       FROM location_projects g JOIN projects p ON p.id = g.project_id
       WHERE g.org_id = $1 AND p.deleted_at IS NULL AND ($2::uuid IS NULL OR g.location_id = $2)
       ORDER BY p.name, p.id"#,
    org,
    listing.only,
  )
  .fetch_all(&state.db)
  .await?;
  let location_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
  let mut runner_caps = load_runner_capabilities(&state.db, &location_ids).await?;
  let minimum = state.config.min_runner_version.as_deref();
  Ok(
    rows
      .into_iter()
      .map(|row| {
        let caps = runner_caps.remove(&row.id).unwrap_or_default();
        let mut location = finish_location(row, caps, minimum);
        if !location.grant.all_projects {
          for project in granted.iter().filter(|project| project.location_id == location.id) {
            if access.role_in(project.id).is_some() {
              location.grant.projects.push(GrantedProject {
                id: project.id,
                slug: project.slug.clone(),
                name: project.name.clone(),
                archived: project.archived,
              });
            } else {
              location.grant.hidden_projects += 1;
            }
          }
        }
        location
      })
      .collect(),
  )
}

fn finish_location(row: LocationRow, caps: LocationRunnerCaps, minimum: Option<&str>) -> Location {
  let unsupported = row
    .versions
    .iter()
    .filter(|version| unsupported(version, minimum).is_some())
    .count();
  Location {
    browsers: caps.browsers,
    ferridriver_versions: caps.ferridriver_versions,
    wland_available: caps.wland_available,
    unsupported_runners: i64::try_from(unsupported).unwrap_or(i64::MAX),
    min_runner_version: minimum.map(str::to_owned),
    ..Location::from(row)
  }
}

async fn one(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Location> {
  let listing = Listing {
    only: Some(id),
    ..Listing::default()
  };
  locations(state, access, listing)
    .await?
    .pop()
    .ok_or(ApiError::NotFound("location"))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LocationQuery {
  /// Include deleted locations, for naming where past work ran.
  #[serde(default)]
  pub deleted: bool,
}

/// List locations.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path), LocationQuery),
  responses((status = 200, body = Page<Location>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<LocationQuery>,
) -> ApiResult<Json<Page<Location>>> {
  let listing = Listing {
    deleted: query.deleted,
    ..Listing::default()
  };
  Ok(Json(Page::all(locations(&state, &access, listing).await?)))
}

/// The location a path names by its ID or by its slug. A slug is unique per
/// owner, so the organization's own location wins over a public one with
/// the same slug. An ID is returned as given; each route checks it.
pub(crate) async fn location_id(db: &sqlx::PgPool, org: Uuid, key: &str) -> ApiResult<Uuid> {
  if let Ok(id) = Uuid::parse_str(key) {
    return Ok(id);
  }
  sqlx::query_scalar!(
    "SELECT id FROM locations
     WHERE slug = $1 AND (org_id = $2 OR org_id IS NULL) AND deleted_at IS NULL
     ORDER BY org_id IS NULL LIMIT 1",
    key,
    org
  )
  .fetch_optional(db)
  .await?
  .ok_or(ApiError::NotFound("location"))
}

/// Get a location.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 200, body = Location)))]
async fn get(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<Location>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// List a project's locations.
///
/// The locations a project may use: the shared ones and the
/// organization's that run every project's work or were granted to this
/// one. Its check form, suites, sessions and drafts pick from these.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/locations", tag = "locations",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<Location>)))]
async fn project_locations(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<Location>>> {
  let listing = Listing {
    project: Some(access.project_id),
    ..Listing::default()
  };
  Ok(Json(Page::all(locations(&state, &access.org, listing).await?)))
}

/// Get a location's projects.
///
/// Which projects the location runs the work of.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/grant", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")),
  responses((status = 200, body = LocationGrant)))]
async fn get_grant(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<LocationGrant>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  Ok(Json(one(&state, &access, id).await?.grant))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationGrantInput {
  /// Every project of the organization may use the location.
  pub all_projects: bool,
  /// Otherwise the projects that may, by slug or id; none leaves the
  /// location to no project until one is chosen.
  #[serde(default)]
  pub projects: Vec<String>,
}

/// Set a location's projects.
///
/// Sets which projects a private location runs the work of. Narrowing it is
/// refused with `409` while checks of a project it would no longer run use
/// it, naming those projects and how many checks each has here; otherwise
/// the work of those projects queued or running here is called off. A
/// deleted project's grant is kept for its restore, and a shared location
/// always runs every project's work.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/locations/{id}/grant", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")),
  request_body = LocationGrantInput, responses((status = 200, body = LocationGrant), (status = 409)))]
async fn set_grant(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  Json(input): Json<LocationGrantInput>,
) -> ApiResult<Json<LocationGrant>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  if !owned_location(&state, &access, id).await? {
    return Err(ApiError::Unprocessable(
      "a shared location runs the work of every project".to_owned(),
    ));
  }
  if input.all_projects && !input.projects.is_empty() {
    return Err(ApiError::invalid(
      "projects",
      "every project may use it already; name projects only to choose them",
    ));
  }
  let mut chosen: Vec<Uuid> = Vec::with_capacity(input.projects.len());
  for (at, named) in input.projects.iter().enumerate() {
    let project = resolve_project(&state, access.org_id, named.trim())
      .await?
      .ok_or_else(|| ApiError::invalid(format!("projects.{at}"), format!("no project {named}")))?;
    if !chosen.contains(&project.id) {
      chosen.push(project.id);
    }
  }
  let mut tx = state.db.begin().await?;
  let was_all = sqlx::query_scalar!(
    "SELECT all_projects FROM locations WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("location"))?;
  if !input.all_projects {
    refuse_narrowing(&mut tx, id, &chosen).await?;
  }
  sqlx::query!(
    "UPDATE locations SET all_projects = $2 WHERE id = $1",
    id,
    input.all_projects
  )
  .execute(&mut *tx)
  .await?;
  // A deleted project's row stays, whatever the rest becomes, so its
  // restore finds the grant it had; switching to every project makes the
  // rows mean nothing.
  sqlx::query!(
    "DELETE FROM location_projects g USING projects p
     WHERE g.location_id = $1 AND p.id = g.project_id AND ($2 OR (p.deleted_at IS NULL AND NOT (p.id = ANY($3))))",
    id,
    input.all_projects,
    &chosen,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO location_projects (location_id, org_id, project_id) SELECT $1, $2, unnest($3::uuid[])
     ON CONFLICT DO NOTHING",
    id,
    access.org_id,
    &chosen,
  )
  .execute(&mut *tx)
  .await?;
  let called_off = if input.all_projects {
    CalledOff::default()
  } else {
    call_off(
      &mut tx,
      id,
      Waiting::Ungranted,
      "The location no longer runs this project's work.",
    )
    .await?
  };
  audit::record(
    &mut *tx,
    &access,
    "location.grant_changed",
    id,
    json!({ "allProjects": input.all_projects, "projects": chosen, "wasAllProjects": was_all }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": id, "change": "grant" }),
  )
  .await?;
  tx.commit().await?;
  called_off.settle(&state).await?;
  Ok(Json(one(&state, &access, id).await?.grant))
}

/// Refuses a grant that would leave out a project whose checks use the
/// location, naming each with its count of checks here. A deleted project
/// counts too, since its checks come back with it, unless its grant row
/// stays.
async fn refuse_narrowing(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid, chosen: &[Uuid]) -> ApiResult<()> {
  let losing = sqlx::query!(
    r#"SELECT p.name, p.deleted_at IS NOT NULL AS "deleted!", p.archived_at IS NOT NULL AS "archived!",
              count(*) AS "checks!"
       FROM check_locations cl JOIN checks c ON c.id = cl.check_id JOIN projects p ON p.id = c.project_id
       WHERE cl.location_id = $1 AND NOT (p.id = ANY($2))
         AND NOT (p.deleted_at IS NOT NULL
                  AND EXISTS (SELECT 1 FROM location_projects g WHERE g.location_id = $1 AND g.project_id = p.id))
       GROUP BY p.id, p.name, p.deleted_at, p.archived_at
       ORDER BY p.name"#,
    id,
    chosen,
  )
  .fetch_all(&mut **tx)
  .await?;
  if losing.is_empty() {
    return Ok(());
  }
  let named: Vec<String> = losing
    .iter()
    .map(|project| {
      let state = if project.deleted {
        "deleted, "
      } else if project.archived {
        "archived, "
      } else {
        ""
      };
      let checks = if project.checks == 1 { "check" } else { "checks" };
      format!("{} ({state}{} {checks})", project.name, project.checks)
    })
    .collect();
  let many = losing.len() > 1;
  let listed = match named.split_last() {
    Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
    _ => named.concat(),
  };
  Err(ApiError::Conflict(format!(
    "{listed} still {} here; move {} checks to another location before leaving {} out",
    if many { "run" } else { "runs" },
    if many { "their" } else { "its" },
    if many { "them" } else { "it" },
  )))
}

/// Refuses locations a project's work may not use, naming the first: one
/// the organization does not have (deleted, or the control plane's), one
/// that does not run the project's work, and for `work` asked for now, a
/// paused one. `field` is the input that named them.
pub async fn refuse_unusable<'e, E>(executor: E, project: Uuid, ids: &[Uuid], field: &str, work: bool) -> ApiResult<()>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let rows = sqlx::query!(
    r#"SELECT l.name AS "name?", p.name AS project, coalesce(location_grants(l.id, p.id), false) AS "granted!",
              l.paused_at IS NOT NULL AS "paused?"
       FROM unnest($1::uuid[]) AS w(id)
       JOIN projects p ON p.id = $2
       LEFT JOIN locations l ON l.id = w.id AND l.id <> $3 AND (l.org_id IS NULL OR l.org_id = p.org_id)
                            AND l.deleted_at IS NULL
       ORDER BY l.name NULLS FIRST"#,
    ids,
    project,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_all(executor)
  .await?;
  if rows.len() != ids.len() || rows.iter().any(|row| row.name.is_none()) {
    return Err(ApiError::invalid(field, "unknown location"));
  }
  if let Some(row) = rows.iter().find(|row| !row.granted) {
    return Err(ApiError::invalid(
      field,
      format!(
        "{} is not granted to {}; an organization admin can grant it in the location's settings",
        row.name.as_deref().unwrap_or_default(),
        row.project
      ),
    ));
  }
  if work && let Some(row) = rows.iter().find(|row| row.paused == Some(true)) {
    return Err(ApiError::LocationPaused(format!(
      "{} is paused, so it takes no work until an admin resumes it",
      row.name.as_deref().unwrap_or_default()
    )));
  }
  Ok(())
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct LocationInput {
  pub name: String,
  /// Derived from the name when absent. It never changes afterwards.
  pub slug: Option<String>,
  #[serde(default)]
  pub region: String,
  /// Staff only: a location every organization can use.
  #[serde(default)]
  pub public: bool,
  /// The least isolation the pool's workers must give a job that runs
  /// customer code; `process` unless given. A public pool always requires
  /// `sandbox`.
  #[serde(default)]
  pub isolation: Option<Isolation>,
}

/// Create a private location.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path)),
  request_body = LocationInput, responses((status = 201, body = Location)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<LocationInput>,
) -> ApiResult<(StatusCode, Json<Location>)> {
  access.require(OrgAction::LocationsManage)?;
  if input.public && !matches!(access.actor, Actor::User { is_staff: true, .. }) {
    return Err(ApiError::Forbidden("only staff can add public locations"));
  }
  let name = required("name", &input.name, 60)?;
  let slug = slugify(
    input
      .slug
      .as_deref()
      .filter(|slug| !slug.trim().is_empty())
      .unwrap_or(&name),
  );
  if slug.is_empty() {
    return Err(ApiError::invalid("slug", "the ID needs a letter or digit"));
  }
  let isolation = pool_isolation(input.public, input.isolation)?;
  let owner = (!input.public).then_some(access.org_id);
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO locations (org_id, slug, name, region, isolation) VALUES ($1, $2, $3, $4, $5) RETURNING id",
    owner,
    slug,
    name,
    input.region.trim(),
    isolation.as_str(),
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match &error {
    sqlx::Error::Database(db) if db.is_unique_violation() => {
      ApiError::invalid("slug", format!("another location already has the ID {slug}"))
    },
    _ => error.into(),
  })?;
  audit::record(
    &mut *tx,
    &access,
    "location.created",
    id,
    json!({ "name": name, "slug": slug, "public": input.public, "isolation": isolation }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": id, "change": "created" }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

/// The isolation a pool asks for: what its owner chose, never less than a
/// sandbox on a public pool.
fn pool_isolation(public: bool, chosen: Option<Isolation>) -> ApiResult<Isolation> {
  match (public, chosen) {
    (true, Some(Isolation::Process)) => Err(ApiError::invalid(
      "isolation",
      "a public pool runs every organization's code, so it requires sandbox isolation",
    )),
    (true, _) => Ok(Isolation::Sandbox),
    (false, chosen) => Ok(chosen.unwrap_or_default()),
  }
}

/// A field in a patch: absent keeps the stored value, `null` clears it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Patch<T> {
  #[default]
  Keep,
  Clear,
  Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
  }
}

impl<T> Patch<T> {
  /// Whether it was given, and its value if so (none when cleared).
  pub(crate) fn split(self) -> (bool, Option<T>) {
    match self {
      Self::Keep => (false, None),
      Self::Clear => (true, None),
      Self::Set(value) => (true, Some(value)),
    }
  }
}

impl<T: Copy> Patch<T> {
  pub(crate) fn value(self) -> Option<T> {
    match self {
      Self::Set(value) => Some(value),
      Self::Keep | Self::Clear => None,
    }
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationPatch {
  pub name: Option<String>,
  pub region: Option<String>,
  /// Private locations: what checks here use when they set no TLS options
  /// of their own. Each field is usually a secret reference.
  pub tls: Option<TlsOptions>,
  /// Private locations: minutes without a runner online before admins are
  /// told, 2 to 1440; `null` turns the alert off.
  #[serde(default)]
  #[schema(value_type = Option<i32>)]
  pub offline_alert_minutes: Patch<i32>,
  /// The warm floor of workers by time window, which the pool's autoscaling
  /// signal reports as `desiredMinimum`.
  pub minimum_schedule: Option<MinimumSchedule>,
  /// The least isolation the pool's workers must give a job that runs
  /// customer code. A public pool cannot require less than `sandbox`.
  pub isolation: Option<Isolation>,
  /// Pausing skips the location's scheduled checks without alerting,
  /// calls off the work queued there, and refuses on-demand work with
  /// `409 location_paused`. Its runners stay connected and finish what
  /// they hold.
  pub paused: Option<bool>,
  /// The most jobs the location's runners hold at once, 1 to 100000;
  /// `null` removes the cap. Work past it waits in the queue. Concurrent
  /// claims may pass it by one claim's batch.
  #[serde(default)]
  #[schema(value_type = Option<i32>)]
  pub max_running: Patch<i32>,
}

/// Update a location.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), request_body = LocationPatch, responses((status = 200, body = Location)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  Json(changes): Json<LocationPatch>,
) -> ApiResult<Json<Location>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  let private = owned_location(&state, &access, id).await?;
  let name = changes
    .name
    .as_deref()
    .map(|name| required("name", name, 60))
    .transpose()?;
  let region = changes.region.as_deref().map(str::trim);
  valid_limits(&changes, private)?;
  if let Some(schedule) = &changes.minimum_schedule {
    valid_schedule(&state, schedule).await?;
  }
  let isolation = changes
    .isolation
    .map(|chosen| pool_isolation(!private, Some(chosen)))
    .transpose()?;
  let schedule = changes
    .minimum_schedule
    .as_ref()
    .map(serde_json::to_value)
    .transpose()
    .map_err(anyhow::Error::from)?;
  let tls = match changes.tls {
    Some(tls) => Some(valid_tls(&state, access.org_id, tls).await?),
    None => None,
  };
  let mut tx = state.db.begin().await?;
  let was_paused = sqlx::query_scalar!(
    r#"SELECT paused_at IS NOT NULL AS "paused!" FROM locations WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"#,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("location"))?;
  let pausing = changes.paused == Some(true) && !was_paused;
  let resuming = changes.paused == Some(false) && was_paused;
  sqlx::query!(
    "UPDATE locations SET name = coalesce($2, name), region = coalesce($3, region), tls = coalesce($4, tls),
                          offline_alert_minutes = CASE WHEN $5 THEN $6 ELSE offline_alert_minutes END,
                          minimum_schedule = coalesce($7, minimum_schedule), isolation = coalesce($8, isolation),
                          paused_at = CASE WHEN $9 THEN now() WHEN $10 THEN NULL ELSE paused_at END,
                          max_running = CASE WHEN $11 THEN $12 ELSE max_running END,
                          reads = coalesce($13, reads)
     WHERE id = $1",
    id,
    name,
    region,
    tls.as_ref().map(|(tls, _)| tls),
    changes.offline_alert_minutes != Patch::Keep,
    changes.offline_alert_minutes.value(),
    schedule,
    isolation.map(Isolation::as_str),
    pausing,
    resuming,
    changes.max_running != Patch::Keep,
    changes.max_running.value(),
    tls.as_ref().map(|(_, reads)| reads.as_slice()),
  )
  .execute(&mut *tx)
  .await?;
  // A cap raised or removed lets parked runners take what waited behind it.
  if changes.max_running != Patch::Keep {
    wake_location(&mut *tx, id).await?;
  }
  if let Some(isolation) = isolation {
    retarget_queued(&mut tx, id, isolation).await?;
  }
  let (called_off, change) = pause_or_resume(&mut tx, id, pausing, resuming).await?;
  audit::record(
    &mut *tx,
    &access,
    &format!("location.{change}"),
    id,
    json!({
      "name": name,
      "region": region,
      "tls": tls.is_some(),
      "offlineAlertMinutes": changes.offline_alert_minutes.value(),
      "minimumSchedule": changes.minimum_schedule,
      "isolation": isolation,
      "maxRunning": changes.max_running.value(),
      "capRemoved": changes.max_running == Patch::Clear,
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": id, "change": change }),
  )
  .await?;
  tx.commit().await?;
  called_off.settle(&state).await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// The patch's offline alert and cap, each in range, and the settings
/// only a private location has asked of no other.
fn valid_limits(changes: &LocationPatch, private: bool) -> ApiResult<()> {
  if !private && (changes.tls.is_some() || changes.offline_alert_minutes != Patch::Keep) {
    return Err(ApiError::Unprocessable(
      "TLS defaults and offline alerts belong to private locations".to_owned(),
    ));
  }
  if let Patch::Set(minutes) = changes.offline_alert_minutes
    && !(2..=1440).contains(&minutes)
  {
    return Err(ApiError::invalid("offlineAlertMinutes", "between 2 and 1440 minutes"));
  }
  if let Patch::Set(cap) = changes.max_running
    && !(1..=100_000).contains(&cap)
  {
    return Err(ApiError::invalid("maxRunning", "between 1 and 100000 jobs"));
  }
  Ok(())
}

/// Work already waiting takes the pool's new isolation rule, so the sweep
/// of work no worker can run and the autoscaling signal read it as the
/// claim does.
async fn retarget_queued(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  id: Uuid,
  isolation: Isolation,
) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE jobs SET isolation = $2
     WHERE location_id = $1 AND status = 'queued' AND job_runs_customer_code(kind, browser)",
    id,
    isolation.as_str(),
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Pausing calls off the work waiting at the location; resuming wakes its
/// parked runners. Returns what to settle after commit, and the change.
async fn pause_or_resume(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  id: Uuid,
  pausing: bool,
  resuming: bool,
) -> ApiResult<(CalledOff, &'static str)> {
  if pausing {
    let called_off = call_off(
      tx,
      id,
      Waiting::Queued,
      "The location was paused before a runner took this.",
    )
    .await?;
    return Ok((called_off, "paused"));
  }
  if resuming {
    wake_location(&mut **tx, id).await?;
    return Ok((CalledOff::default(), "resumed"));
  }
  Ok((CalledOff::default(), "updated"))
}

/// A private location's TLS defaults, checked, each variable they name one
/// of the organization's own, with the names they read.
async fn valid_tls(state: &AppState, org: Uuid, mut tls: TlsOptions) -> ApiResult<(serde_json::Value, Vec<String>)> {
  tls.validate("tls").map_err(|e| match e.field() {
    Some(field) => ApiError::invalid(field, e.to_string()),
    None => ApiError::Unprocessable(e.to_string()),
  })?;
  let wanted: Vec<String> = tls.secret_names().into_iter().collect();
  let known = sqlx::query_scalar!(
    "SELECT name FROM variables WHERE org_id = $1 AND project_id IS NULL AND name = ANY($2)",
    org,
    &wanted,
  )
  .fetch_all(&state.db)
  .await?;
  if let Some(missing) = wanted.iter().find(|name| !known.contains(name)) {
    return Err(ApiError::invalid(
      "tls",
      format!("{missing} is not one of the organization's own variables; add it under Variables first"),
    ));
  }
  Ok((serde_json::to_value(&tls).map_err(anyhow::Error::from)?, wanted))
}

/// Refuses minting or revoking a location's key below admin, whatever
/// custom role allows managing locations: a runner holding a key is handed
/// the secrets of every check run there, in every project, which only an
/// admin reaches.
fn keys_need_admin(access: &OrgAccess) -> ApiResult<()> {
  if access.role.at_least(ferricheck_core::Role::Admin) {
    Ok(())
  } else {
    Err(ApiError::Forbidden(
      "a location's runners are handed the secrets of every check run there, so only an admin manages its keys",
    ))
  }
}

/// Whether the caller may manage the location; true when it is private.
async fn owned_location(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<bool> {
  let row = sqlx::query!(
    "SELECT org_id FROM locations WHERE id = $1 AND id <> $2 AND deleted_at IS NULL",
    id,
    CONTROL_PLANE_LOCATION
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("location"))?;
  match row.org_id {
    Some(org) if org == access.org_id => Ok(true),
    None if matches!(access.actor, Actor::User { is_staff: true, .. }) => Ok(false),
    None => Err(ApiError::Forbidden("public locations are managed by the platform")),
    Some(_) => Err(ApiError::NotFound("location")),
  }
}

/// Refuses work asked for at a paused location.
pub async fn refuse_paused<'e, E>(executor: E, ids: &[Uuid]) -> ApiResult<()>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let paused = sqlx::query_scalar!(
    "SELECT name FROM locations WHERE id = ANY($1) AND paused_at IS NOT NULL ORDER BY name LIMIT 1",
    ids
  )
  .fetch_optional(executor)
  .await?;
  match paused {
    Some(name) => Err(ApiError::LocationPaused(format!(
      "{name} is paused, so it takes no work until an admin resumes it"
    ))),
    None => Ok(()),
  }
}

/// Refuses to delete a location a check runs nowhere else but at, naming
/// those checks. Every organization's checks count: a public location's too.
async fn refuse_exclusive(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid) -> ApiResult<()> {
  let exclusive = sqlx::query_scalar!(
    r#"SELECT c.name FROM check_locations cl JOIN checks c ON c.id = cl.check_id
       WHERE cl.location_id = $1
         AND NOT EXISTS (SELECT 1 FROM check_locations o WHERE o.check_id = cl.check_id AND o.location_id <> $1)
       ORDER BY c.name"#,
    id
  )
  .fetch_all(&mut **tx)
  .await?;
  if exclusive.is_empty() {
    return Ok(());
  }
  let count = exclusive.len();
  let mut named = exclusive
    .iter()
    .take(NAMED_IN_REFUSAL)
    .cloned()
    .collect::<Vec<_>>()
    .join(", ");
  if count > NAMED_IN_REFUSAL {
    let _ = write!(named, " and {} more", count - NAMED_IN_REFUSAL);
  }
  Err(ApiError::Conflict(format!(
    "{count} {} only here: {named}; move {} to another location first",
    if count == 1 { "check runs" } else { "checks run" },
    if count == 1 { "it" } else { "them" },
  )))
}

/// How many names a refusal spells out before "and N more".
const NAMED_IN_REFUSAL: usize = 5;

/// Delete a location.
///
/// Deletes the location softly: it leaves every check, picker and list,
/// its runners' tokens stop working and the work queued there is called
/// off, while reports, suite runs and sessions keep naming it. Refused
/// with `409` while a check runs only here, naming those checks.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 204), (status = 409)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  owned_location(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Location(id)).await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM locations WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("location"))?;
  refuse_exclusive(&mut tx, id).await?;
  let checks = sqlx::query!(
    r#"DELETE FROM check_locations cl USING checks c
       WHERE cl.location_id = $1 AND c.id = cl.check_id RETURNING c.id, c.org_id, c.project_id"#,
    id
  )
  .fetch_all(&mut *tx)
  .await?;
  for check in &checks {
    sync_schedules(&mut tx, check.id, FirstRun::Spread).await?;
  }
  // Current state, not history: a check no longer runs here, so its state
  // here must not keep it failing.
  sqlx::query!("DELETE FROM check_state WHERE location_id = $1", id)
    .execute(&mut *tx)
    .await?;
  sqlx::query!("DELETE FROM capture_state WHERE location_id = $1", id)
    .execute(&mut *tx)
    .await?;
  remove_runners(&mut tx, access.org_id, Removing::Location(id)).await?;
  sqlx::query!(
    "UPDATE location_keys SET revoked_at = now() WHERE location_id = $1 AND revoked_at IS NULL",
    id
  )
  .execute(&mut *tx)
  .await?;
  let called_off = call_off(&mut tx, id, Waiting::Held, "The location was deleted.").await?;
  sqlx::query!(
    "UPDATE locations SET deleted_at = now(), offline_alerted_at = NULL WHERE id = $1",
    id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "location.deleted",
    id,
    json!({ "name": name, "checks": checks.len() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": id, "change": "deleted" }),
  )
  .await?;
  for check in &checks {
    publish(
      &mut *tx,
      check.org_id,
      Some(check.project_id),
      EventKind::CheckUpdated,
      json!({ "checkId": check.id }),
    )
    .await?;
  }
  tx.commit().await?;
  called_off.settle(&state).await?;
  Ok(StatusCode::NO_CONTENT)
}

/// A check that runs at a location.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationCheck {
  pub id: Uuid,
  pub name: String,
  pub project_id: Uuid,
  pub project_slug: String,
  pub enabled: bool,
  /// It runs nowhere else.
  pub exclusive: bool,
}

/// List a location's checks.
///
/// This organization's checks that run at the location, the ones with no
/// other location first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/checks", tag = "locations",
  params(crate::api::types::Cursor, ("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 200, body = Page<LocationCheck>)))]
async fn location_checks(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<LocationCheck>>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  one(&state, &access, id).await?;
  let checks = sqlx::query_as!(
    LocationCheck,
    r#"SELECT c.id, c.name, c.project_id, p.slug AS project_slug, c.enabled,
              NOT EXISTS (SELECT 1 FROM check_locations o WHERE o.check_id = c.id AND o.location_id <> $1)
                AS "exclusive!"
       FROM check_locations cl JOIN checks c ON c.id = cl.check_id JOIN projects p ON p.id = c.project_id
       WHERE cl.location_id = $1 AND c.org_id = $2 AND ($3::uuid[] IS NULL OR c.project_id = ANY($3))
       ORDER BY 6 DESC, c.name"#,
    id,
    access.org_id,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::after(checks, &cursor, |item| item.id)))
}

/// What the commands that start a runner need from this server.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerInstall {
  /// The ferricheck image runners start from (`FERRICHECK_RUNNER_IMAGE`
  /// on the control plane); absent when the operator named none.
  pub image: Option<String>,
  /// The job image sandboxed runners start a container of per job
  /// (`FERRICHECK_SANDBOX_IMAGE`), when this server knows it.
  pub sandbox_image: Option<String>,
  /// The control plane's version; runners older than it are outdated.
  pub version: String,
}

/// Get a location's install commands.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/install", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 200, body = RunnerInstall)))]
async fn install(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<RunnerInstall>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  owned_location(&state, &access, id).await?;
  Ok(Json(RunnerInstall {
    image: state.config.runner_image.clone(),
    sandbox_image: state.config.sandbox_image.clone(),
    version: CONTROL_PLANE_VERSION.to_owned(),
  }))
}

/// How a runner's version stands against the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VersionStatus {
  Current,
  /// Older than the control plane: it works, and should be upgraded.
  Outdated,
  /// Older than the minimum the operator set: refused work until upgraded.
  Unsupported,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Runner {
  pub id: Uuid,
  pub location_id: Uuid,
  pub name: String,
  pub status: RunnerStatus,
  /// The host it reported when it registered; absent for a runner added
  /// with its own token.
  pub hostname: Option<String>,
  /// It joined with a location key and registered, rather than being
  /// added with a token of its own.
  pub registered: bool,
  /// The key it joined with, while that key exists.
  pub key_id: Option<Uuid>,
  pub key_name: Option<String>,
  pub version: Option<String>,
  /// Older than the control plane.
  pub outdated: bool,
  /// How its version stands: `current`, `outdated` (older than the
  /// control plane) or `unsupported` (older than the minimum the operator
  /// set with `FERRICHECK_MIN_RUNNER_VERSION`, so it is refused work until
  /// upgraded).
  pub version_status: VersionStatus,
  /// What `ferridriver --version` printed on the runner.
  pub ferridriver_version: Option<String>,
  /// The browsers ferridriver can launch there, with their versions.
  pub browsers: Vec<BrowserBuild>,
  /// Jobs it would take now.
  pub capacity: i32,
  /// Jobs it runs at once, and how many it was running when it last called in.
  pub slots: i32,
  pub in_flight: i32,
  pub online: bool,
  pub last_seen_at: Option<DateTime<Utc>>,
  /// When its current connection began, while it is online.
  pub connected_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
  pub paused_at: Option<DateTime<Utc>>,
  /// When it was asked to drain, until it says goodbye.
  pub drain_at: Option<DateTime<Utc>>,
  /// When it was removed.
  pub revoked_at: Option<DateTime<Utc>>,
  /// What it last said it can do: job kinds, browsers, slots per resource,
  /// labels, isolation, platform. Absent until it first calls in.
  pub capabilities: Option<Capabilities>,
  /// The runner protocol it speaks.
  pub protocol: i16,
}

struct RunnerRow {
  id: Uuid,
  location_id: Uuid,
  name: String,
  hostname: Option<String>,
  registered: bool,
  key_id: Option<Uuid>,
  key_name: Option<String>,
  drain_at: Option<DateTime<Utc>>,
  goodbye: bool,
  version: Option<String>,
  ferridriver_version: Option<String>,
  browsers: serde_json::Value,
  capacity: i32,
  slots: i32,
  in_flight: i32,
  online: bool,
  last_seen_at: Option<DateTime<Utc>>,
  connected_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  paused_at: Option<DateTime<Utc>>,
  revoked_at: Option<DateTime<Utc>>,
  capabilities: Option<serde_json::Value>,
  protocol: i16,
}

impl From<RunnerRow> for Runner {
  fn from(row: RunnerRow) -> Self {
    let status = if row.revoked_at.is_some() {
      RunnerStatus::Removed
    } else if row.drain_at.is_some() && row.online {
      RunnerStatus::Draining
    } else if row.paused_at.is_some() {
      RunnerStatus::Paused
    } else if row.online {
      RunnerStatus::Online
    } else if row.goodbye {
      RunnerStatus::Disconnected
    } else if row.last_seen_at.is_some() {
      RunnerStatus::Lost
    } else {
      RunnerStatus::NeverConnected
    };
    Self {
      outdated: row
        .version
        .as_deref()
        .is_some_and(|version| is_outdated(version, CONTROL_PLANE_VERSION)),
      version_status: VersionStatus::Current,
      id: row.id,
      location_id: row.location_id,
      name: row.name,
      status,
      hostname: row.hostname,
      registered: row.registered,
      key_id: row.key_id,
      key_name: row.key_name,
      version: row.version,
      ferridriver_version: row.ferridriver_version,
      browsers: serde_json::from_value(row.browsers).unwrap_or_default(),
      capacity: row.capacity,
      slots: row.slots,
      in_flight: row.in_flight,
      online: row.online && row.revoked_at.is_none(),
      last_seen_at: row.last_seen_at,
      connected_at: row.connected_at.filter(|_| row.online),
      created_at: row.created_at,
      paused_at: row.paused_at,
      drain_at: row.drain_at,
      revoked_at: row.revoked_at,
      capabilities: row.capabilities.and_then(|value| serde_json::from_value(value).ok()),
      protocol: row.protocol,
    }
  }
}

fn to_runner(state: &AppState, row: RunnerRow) -> Runner {
  let refused = row
    .version
    .as_deref()
    .and_then(|version| unsupported(version, state.config.min_runner_version.as_deref()))
    .is_some();
  let runner = Runner::from(row);
  let version_status = if refused {
    VersionStatus::Unsupported
  } else if runner.outdated {
    VersionStatus::Outdated
  } else {
    VersionStatus::Current
  };
  Runner {
    version_status,
    ..runner
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RunnerQuery {
  /// Also list runners removed in the last 30 days, after the others.
  #[serde(default)]
  pub revoked: bool,
}

/// List a location's runners.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/runners", tag = "locations",
  params(crate::api::types::Cursor, ("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug"), RunnerQuery), responses((status = 200, body = Page<Runner>)))]
async fn list_runners(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  Query(query): Query<RunnerQuery>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<Runner>>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  owned_location(&state, &access, id).await?;
  let runners = sqlx::query_as!(
    RunnerRow,
    r#"SELECT r.id, r.location_id, r.name, r.hostname, r.instance IS NOT NULL AS "registered!", r.key_id,
              k.name AS "key_name?", r.drain_at, r.goodbye_at IS NOT NULL AS "goodbye!", r.version,
              r.ferridriver_version, r.browsers, r.capacity, r.slots, r.in_flight,
              coalesce(r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL, false) AS "online!",
              r.last_seen_at, c.connected_at AS "connected_at?", r.created_at, r.paused_at, r.revoked_at,
              r.capabilities, r.protocol
       FROM runners r
       LEFT JOIN runner_connections c ON c.runner_id = r.id AND c.disconnected_at IS NULL
       LEFT JOIN location_keys k ON k.id = r.key_id
       WHERE r.location_id = $1
         AND (r.revoked_at IS NULL OR ($2 AND r.revoked_at > now() - make_interval(days => $3)))
       ORDER BY r.revoked_at IS NOT NULL, r.revoked_at DESC, r.name"#,
    id,
    query.revoked,
    REVOKED_LISTED_DAYS,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::after(
    runners.into_iter().map(|row| to_runner(&state, row)).collect(),
    &cursor,
    |item| item.id,
  )))
}

/// One runner, of a location the caller manages.
async fn runner(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Runner> {
  let row = sqlx::query_as!(
    RunnerRow,
    r#"SELECT r.id, r.location_id, r.name, r.hostname, r.instance IS NOT NULL AS "registered!", r.key_id,
              k.name AS "key_name?", r.drain_at, r.goodbye_at IS NOT NULL AS "goodbye!", r.version,
              r.ferridriver_version, r.browsers, r.capacity, r.slots, r.in_flight,
              coalesce(r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL, false) AS "online!",
              r.last_seen_at, c.connected_at AS "connected_at?", r.created_at, r.paused_at, r.revoked_at,
              r.capabilities, r.protocol
       FROM runners r
       LEFT JOIN runner_connections c ON c.runner_id = r.id AND c.disconnected_at IS NULL
       LEFT JOIN location_keys k ON k.id = r.key_id
       WHERE r.id = $1"#,
    id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("runner"))?;
  owned_location(state, access, row.location_id).await?;
  Ok(to_runner(state, row))
}

/// Get a runner.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runners/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Runner)))]
async fn get_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Runner>> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  Ok(Json(runner(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerPatch {
  pub name: Option<String>,
  /// A paused runner stays connected and finishes what it holds, and is
  /// offered no new work until resumed.
  pub paused: Option<bool>,
}

/// Update a runner.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/runners/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RunnerPatch, responses((status = 200, body = Runner)))]
async fn update_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(changes): Json<RunnerPatch>,
) -> ApiResult<Json<Runner>> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  let current = runner(&state, &access, id).await?;
  if current.revoked_at.is_some() {
    return Err(ApiError::Conflict(
      "the runner was removed; add a new one instead".to_owned(),
    ));
  }
  let name = changes
    .name
    .as_deref()
    .map(|name| required("name", name, 60))
    .transpose()?;
  let pausing = changes.paused == Some(true) && current.paused_at.is_none();
  let resuming = changes.paused == Some(false) && current.paused_at.is_some();
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE runners SET name = coalesce($2, name),
                        paused_at = CASE WHEN $3 THEN now() WHEN $4 THEN NULL ELSE paused_at END
     WHERE id = $1 AND revoked_at IS NULL",
    id,
    name,
    pausing,
    resuming,
  )
  .execute(&mut *tx)
  .await?;
  if resuming {
    wake_location(&mut *tx, current.location_id).await?;
  }
  if pausing || resuming {
    nudge_runners(&mut *tx, &[id]).await?;
  }
  let change = if pausing {
    "paused"
  } else if resuming {
    "resumed"
  } else {
    "renamed"
  };
  audit::record(
    &mut *tx,
    &access,
    &format!("runner.{change}"),
    id,
    json!({ "name": name, "location": current.location_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::RunnerUpdated,
    json!({ "locationId": current.location_id, "runnerId": id, "change": change }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(runner(&state, &access, id).await?))
}

/// Remove a runner.
///
/// Removes the runner: its next call is answered `410 Gone` and the
/// process stops, and the jobs it held go to another runner once their
/// leases lapse. A process holding a key that still works can register
/// again, as a new runner. It stays listed as removed for 30 days.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/runners/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn remove_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  let current = runner(&state, &access, id).await?;
  if current.revoked_at.is_some() {
    return Ok(StatusCode::NO_CONTENT);
  }
  let mut tx = state.db.begin().await?;
  let removed = remove_runners(&mut tx, access.org_id, Removing::Runner(id)).await?;
  for runner in &removed {
    audit::record(
      &mut *tx,
      &access,
      "runner.removed",
      runner.id,
      json!({ "name": runner.name, "location": runner.location_id }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

struct Removed {
  id: Uuid,
  name: String,
  location_id: Uuid,
}

/// Which runners to remove.
#[derive(Debug, Clone, Copy)]
enum Removing {
  Runner(Uuid),
  /// Every runner that joined with the key.
  Key(Uuid),
  /// Every runner at the location, which is being deleted and says so
  /// itself.
  Location(Uuid),
}

/// Removes runners, closing their connections, telling the web app and
/// making their heartbeats answer, so each process learns at once that it
/// must stop.
async fn remove_runners(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  which: Removing,
) -> ApiResult<Vec<Removed>> {
  let (runner, key, location) = match which {
    Removing::Runner(id) => (Some(id), None, None),
    Removing::Key(id) => (None, Some(id), None),
    Removing::Location(id) => (None, None, Some(id)),
  };
  let removed = sqlx::query_as!(
    Removed,
    "UPDATE runners SET revoked_at = now()
     WHERE revoked_at IS NULL AND (id = $1 OR key_id = $2 OR location_id = $3)
     RETURNING id, name, location_id",
    runner,
    key,
    location,
  )
  .fetch_all(&mut **tx)
  .await?;
  if removed.is_empty() {
    return Ok(removed);
  }
  let ids: Vec<Uuid> = removed.iter().map(|runner| runner.id).collect();
  sqlx::query!(
    "UPDATE runner_connections c SET disconnected_at = coalesce(r.last_seen_at, now())
     FROM runners r WHERE r.id = c.runner_id AND c.runner_id = ANY($1) AND c.disconnected_at IS NULL",
    &ids,
  )
  .execute(&mut **tx)
  .await?;
  if !matches!(which, Removing::Location(_)) {
    for runner in &removed {
      publish(
        &mut **tx,
        org,
        None,
        EventKind::RunnerUpdated,
        json!({ "locationId": runner.location_id, "runnerId": runner.id, "change": "removed" }),
      )
      .await?;
    }
  }
  nudge_runners(&mut **tx, &ids).await?;
  Ok(removed)
}

/// Drain a runner.
///
/// Asks the runner to stop: it is offered no more work, finishes what it
/// holds and exits, and its orchestrator may start a replacement.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/runners/{id}/drain", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Runner), (status = 409)))]
async fn drain_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Runner>> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  let current = runner(&state, &access, id).await?;
  if current.revoked_at.is_some() {
    return Err(ApiError::Conflict("the runner was removed".to_owned()));
  }
  if current.drain_at.is_none() {
    let mut tx = state.db.begin().await?;
    sqlx::query!(
      "UPDATE runners SET drain_at = now() WHERE id = $1 AND revoked_at IS NULL AND drain_at IS NULL",
      id
    )
    .execute(&mut *tx)
    .await?;
    nudge_runners(&mut *tx, &[id]).await?;
    audit::record(
      &mut *tx,
      &access,
      "runner.draining",
      id,
      json!({ "name": current.name, "location": current.location_id }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      None,
      EventKind::RunnerUpdated,
      json!({ "locationId": current.location_id, "runnerId": id, "change": "draining" }),
    )
    .await?;
    tx.commit().await?;
  }
  Ok(Json(runner(&state, &access, id).await?))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerConnection {
  pub connected_at: DateTime<Utc>,
  /// When it was last heard from, once it went silent; absent while
  /// connected.
  pub disconnected_at: Option<DateTime<Utc>>,
  /// The ferricheck version it ran.
  pub version: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerConnections {
  /// The last 30 days, newest first, at most 100.
  pub items: Vec<RunnerConnection>,
  /// The share of the last 7 days it was connected, 0 to 1; absent for a
  /// runner that has never connected.
  pub online_share7d: Option<f64>,
}

/// List a runner's connections.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runners/{id}/connections", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = RunnerConnections)))]
async fn runner_connections(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<RunnerConnections>> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  let current = runner(&state, &access, id).await?;
  let items = sqlx::query_as!(
    RunnerConnection,
    "SELECT connected_at, disconnected_at, version FROM runner_connections
     WHERE runner_id = $1 AND coalesce(disconnected_at, now()) > now() - interval '30 days'
     ORDER BY connected_at DESC LIMIT 100",
    id
  )
  .fetch_all(&state.db)
  .await?;
  // Measured from when it was added, when that is less than a week ago, so
  // a new runner connected throughout reads 100%.
  let share = sqlx::query_scalar!(
    r#"SELECT (coalesce(sum(extract(epoch FROM coalesce(c.disconnected_at, now()) - greatest(c.connected_at, w.since))), 0)
               / nullif(extract(epoch FROM now() - w.since), 0))::float8 AS share
       FROM (SELECT greatest(now() - interval '7 days', $2::timestamptz) AS since) w
       LEFT JOIN runner_connections c ON c.runner_id = $1 AND coalesce(c.disconnected_at, now()) > w.since
       GROUP BY w.since"#,
    id,
    current.created_at,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(RunnerConnections {
    items,
    online_share7d: share
      .map(|share| share.clamp(0.0, 1.0))
      .filter(|_| current.last_seen_at.is_some()),
  }))
}

/// List a runner's runs.
///
/// The runner's recent runs in the projects the caller reaches, newest
/// first. A runner serves the whole organization, so this is the one list
/// of runs that crosses projects.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runners/{id}/runs", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path), Cursor), responses((status = 200, body = Page<RunSummary>)))]
async fn runner_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<RunSummary>>> {
  let (_, id) = path;
  access.require(OrgAction::LocationsManage)?;
  runner(&state, &access, id).await?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    RunSummary,
    r#"SELECT r.id, r.check_id, c.name AS check_name, c.project_id, p.slug AS project_slug, r.location_id, r.trigger,
              r.status, r.attempt, r.started_at, r.duration_ms, r.error, r.error_cause, r.in_maintenance, r.flaky
       FROM runs r JOIN checks c ON c.id = r.check_id JOIN projects p ON p.id = c.project_id
       WHERE r.org_id = $1 AND r.runner_id = $2 AND r.id < $3
         AND ($4::uuid[] IS NULL OR c.project_id = ANY($4))
       ORDER BY r.id DESC LIMIT $5"#,
    access.org_id,
    id,
    cursor.before(),
    access.reachable(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

/// A secret runners join a location with. Any number of processes can
/// start with one; each registers as a runner of its own.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationKey {
  pub id: Uuid,
  pub location_id: Uuid,
  pub name: String,
  /// The key's last four characters, to tell it apart once it is no
  /// longer shown.
  pub last_four: String,
  /// Every runner that joins with the key carries these.
  pub labels: Vec<String>,
  /// Runners that joined with it and have not been removed.
  pub runners: i64,
  pub created_at: DateTime<Utc>,
  /// Who made it, while that account exists.
  pub created_by: Option<String>,
  /// When a runner last registered with it.
  pub last_used_at: Option<DateTime<Utc>>,
  /// After this no runner can register with it; runners that already
  /// did keep working.
  pub expires_at: Option<DateTime<Utc>>,
}

/// List a location's keys.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/keys", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 200, body = Page<LocationKey>)))]
async fn list_keys(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<Page<LocationKey>>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  owned_location(&state, &access, id).await?;
  Ok(Json(Page::all(keys(&state, id, None).await?)))
}

/// The location's keys that were not revoked, oldest first, or the one
/// named.
async fn keys(state: &AppState, location: Uuid, only: Option<Uuid>) -> ApiResult<Vec<LocationKey>> {
  Ok(
    sqlx::query_as!(
      LocationKey,
      r#"SELECT k.id, k.location_id, k.name, k.last_four, k.labels, k.created_at, u.name AS "created_by?",
                k.last_used_at, k.expires_at,
                (SELECT count(*) FROM runners r WHERE r.key_id = k.id AND r.revoked_at IS NULL) AS "runners!"
         FROM location_keys k LEFT JOIN users u ON u.id = k.created_by
         WHERE k.location_id = $1 AND k.revoked_at IS NULL AND ($2::uuid IS NULL OR k.id = $2)
         ORDER BY k.created_at, k.id"#,
      location,
      only,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationKeyInput {
  pub name: String,
  #[serde(default)]
  pub labels: Vec<String>,
  /// Fixed at creation; absent for a key that never expires.
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct LocationKeyCreated {
  pub key: LocationKey,
  /// Shown once. Start runners with `FERRICHECK_LOCATION_KEY=<token>`.
  pub token: String,
}

/// Create a location key.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations/{id}/keys", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), request_body = LocationKeyInput,
  responses((status = 201, body = LocationKeyCreated)))]
async fn create_key(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  Json(input): Json<LocationKeyInput>,
) -> ApiResult<(StatusCode, Json<LocationKeyCreated>)> {
  let (_, location) = path;
  let location = location_id(&state.db, access.org_id, &location).await?;
  access.require(OrgAction::LocationsManage)?;
  // A public pool's keys are staff's: the platform's runners join with them.
  if owned_location(&state, &access, location).await? {
    keys_need_admin(&access)?;
  }
  let name = required("name", &input.name, 60)?;
  let mut labels: Vec<String> = input.labels.iter().map(|label| label.trim().to_owned()).collect();
  labels.retain(|label| !label.is_empty());
  if let Some(bad) = labels.iter().find(|label| !valid_label(label)) {
    return Err(ApiError::invalid(
      "labels",
      format!("{bad} is not a valid label: use lowercase letters, digits and :._-/"),
    ));
  }
  labels.sort();
  labels.dedup();
  if labels.len() > MAX_LABELS {
    return Err(ApiError::invalid(
      "labels",
      format!("a key carries at most {MAX_LABELS} labels"),
    ));
  }
  if input.expires_at.is_some_and(|at| at <= Utc::now()) {
    return Err(ApiError::invalid("expiresAt", "the expiry is in the past"));
  }
  let token = new_token(LOCATION_KEY_PREFIX);
  let last_four = ferricheck_core::text::suffix(&token, 4);
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO location_keys (location_id, name, token_hash, last_four, labels, created_by, expires_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    location,
    name,
    hash_token(&token),
    last_four,
    &labels,
    access.actor.user_id(),
    input.expires_at,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "location_key.created",
    id,
    json!({ "name": name, "location": location, "labels": labels, "expiresAt": input.expires_at }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": location, "keyId": id, "change": "key_created" }),
  )
  .await?;
  tx.commit().await?;
  let key = keys(&state, location, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("location key"))?;
  Ok((StatusCode::CREATED, Json(LocationKeyCreated { key, token })))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RevokeKeyQuery {
  /// Also remove the runners that joined with the key, ending their
  /// sessions, as after a leak. Without it they keep working, which makes
  /// rotation painless.
  #[serde(default)]
  pub disconnect: bool,
}

/// Revoke a location key.
///
/// Revokes the key: no runner can register with it again. With
/// `disconnect`, the runners that joined with it are removed too.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/locations/{id}/keys/{key}", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug"), ("key" = Uuid, Path), RevokeKeyQuery),
  responses((status = 204)))]
async fn revoke_key(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<RevokeKeyQuery>,
) -> ApiResult<StatusCode> {
  let (_, location, key) = path;
  let location = location_id(&state.db, access.org_id, &location).await?;
  access.require(OrgAction::LocationsManage)?;
  if owned_location(&state, &access, location).await? {
    keys_need_admin(&access)?;
  }
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "UPDATE location_keys SET revoked_at = now() WHERE id = $1 AND location_id = $2 AND revoked_at IS NULL
     RETURNING name",
    key,
    location,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("location key"))?;
  let removed = if query.disconnect {
    remove_runners(&mut tx, access.org_id, Removing::Key(key)).await?
  } else {
    Vec::new()
  };
  audit::record(
    &mut *tx,
    &access,
    "location_key.revoked",
    key,
    json!({ "name": name, "location": location, "runnersRemoved": removed.len() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::LocationUpdated,
    json!({ "locationId": location, "keyId": key, "change": "key_revoked" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Due work waiting at a location, grouped by what it needs: the signal an
/// autoscaler reads, per pool and requirement.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueDepth {
  pub kind: JobKind,
  pub resource: Resource,
  pub browser: Option<BrowserName>,
  /// Every browser the work launches, when it launches more than one.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub browsers: Vec<BrowserName>,
  pub labels: Vec<String>,
  pub isolation: Isolation,
  /// Higher is taken first: 30 for monitors, 20 for work a person waits
  /// on, 10 for runs triggered from CI.
  pub priority: i16,
  /// Jobs due and not yet taken.
  pub queued: i64,
  /// When the longest-waiting of them fell due.
  pub oldest_due_at: Option<DateTime<Utc>>,
  /// Whether any runner here has said it can run this work. Work no runner
  /// can run is settled as unrunnable shortly after it falls due.
  pub satisfiable: bool,
  /// Held back by the location's cap: its runners hold as many jobs as
  /// `maxRunning` allows, so this waits for one to finish.
  pub capped: bool,
}

pub struct QueueRow {
  pub location_id: Uuid,
  pub kind: String,
  pub resource: String,
  pub browser: Option<String>,
  pub browsers: Vec<String>,
  pub labels: Vec<String>,
  pub isolation: String,
  pub priority: i16,
  pub queued: i64,
  pub oldest_due_at: Option<DateTime<Utc>>,
  pub satisfiable: bool,
  pub capped: bool,
}

impl QueueRow {
  /// The browser the work needs, or each of several joined with commas.
  #[must_use]
  pub fn browser_label(&self) -> String {
    if self.browsers.is_empty() {
      self.browser.clone().unwrap_or_default()
    } else {
      self.browsers.join(",")
    }
  }
}

impl TryFrom<QueueRow> for QueueDepth {
  type Error = ferricheck_core::model::UnknownVariant;

  fn try_from(row: QueueRow) -> Result<Self, Self::Error> {
    Ok(Self {
      kind: row.kind.parse()?,
      resource: row.resource.parse()?,
      browser: row.browser.as_deref().map(str::parse).transpose()?,
      browsers: row.browsers.iter().map(|name| name.parse()).collect::<Result<_, _>>()?,
      labels: row.labels,
      isolation: row.isolation.parse()?,
      priority: row.priority,
      queued: row.queued,
      oldest_due_at: row.oldest_due_at,
      satisfiable: row.satisfiable,
      capped: row.capped,
    })
  }
}

/// Due, queued jobs per location and requirement, for `location` alone or
/// every one, and only `org`'s when given.
pub async fn queue_depth(db: &sqlx::PgPool, location: Option<Uuid>, org: Option<Uuid>) -> sqlx::Result<Vec<QueueRow>> {
  sqlx::query_as!(
    QueueRow,
    r#"SELECT j.location_id, j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation, j.priority,
              count(*) AS "queued!", min(j.scheduled_at) AS oldest_due_at,
              EXISTS (
                SELECT 1 FROM runners r
                WHERE r.location_id = j.location_id AND r.revoked_at IS NULL
                  AND r.capabilities IS NOT NULL
                  AND job_fits(r.capabilities, j.kind, j.resource, j.browser, j.browsers, j.labels,
                               j.isolation, true)
              ) AS "satisfiable!",
              location_room(j.location_id, 1) = 0 AS "capped!"
       FROM jobs j
       WHERE j.status = 'queued' AND j.scheduled_at <= now()
         AND ($1::uuid IS NULL OR j.location_id = $1) AND ($2::uuid IS NULL OR j.org_id = $2)
       GROUP BY j.location_id, j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation, j.priority
       ORDER BY j.location_id, j.priority DESC, count(*) DESC"#,
    location,
    org,
  )
  .fetch_all(db)
  .await
}

/// Get a location's queue.
///
/// What is waiting at a location for a runner, by requirement. At a public
/// location, only this organization's work.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/queue", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")), responses((status = 200, body = Page<QueueDepth>)))]
async fn queue(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<Page<QueueDepth>>> {
  let (_, id) = path;
  let id = location_id(&state.db, access.org_id, &id).await?;
  access.require(OrgAction::LocationsManage)?;
  let visible = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM locations WHERE id = $1 AND id <> $3 AND deleted_at IS NULL
                      AND (org_id IS NULL OR org_id = $2)) AS "e!""#,
    id,
    access.org_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_one(&state.db)
  .await?;
  if !visible {
    return Err(ApiError::NotFound("location"));
  }
  let rows = queue_depth(&state.db, Some(id), Some(access.org_id)).await?;
  Ok(Json(Page::all(
    rows
      .into_iter()
      .map(QueueDepth::try_from)
      .collect::<Result<_, _>>()
      .map_err(anyhow::Error::from)?,
  )))
}

#[cfg(test)]
mod tests {
  use serde_json::json;
  use uuid::Uuid;

  use super::{LocationRunnerCaps, OnlineRunnerCapsRow, collect_runner_capabilities};

  #[test]
  fn runner_capabilities_union_and_sort_browsers_and_ferridriver_versions() {
    let local = Uuid::from_u128(100);
    let eu = Uuid::from_u128(200);
    let us = Uuid::from_u128(300);
    let rows = vec![
      OnlineRunnerCapsRow {
        location_id: local,
        browsers: json!([
          { "name": "webkit", "version": "18.0" },
          { "name": "chromium", "version": "130.0" }
        ]),
        capabilities: Some(json!({
          "browsers": [
            { "name": "chromium", "version": "130.0" },
            { "name": "lightpanda", "version": "0.1.0" }
          ],
          "ferridriver": "0.11.0",
          "wlandr": "0.2.0"
        })),
        ferridriver_version: Some("0.12.0".to_owned()),
      },
      OnlineRunnerCapsRow {
        location_id: local,
        browsers: json!([]),
        capabilities: Some(json!({
          "browsers": { "firefox": "131.0", "chromium": "130.0" },
          "ferridriver": "0.11.0"
        })),
        ferridriver_version: None,
      },
      OnlineRunnerCapsRow {
        location_id: eu,
        browsers: json!(["chromium", "firefox"]),
        capabilities: None,
        ferridriver_version: Some("0.12.0".to_owned()),
      },
      OnlineRunnerCapsRow {
        location_id: us,
        browsers: json!(["chromium"]),
        capabilities: Some(json!({
          "wlandr": "   "
        })),
        ferridriver_version: None,
      },
    ];

    let caps = collect_runner_capabilities(&rows);
    assert_eq!(
      caps[&local],
      LocationRunnerCaps {
        browsers: vec![
          "chromium".to_owned(),
          "firefox".to_owned(),
          "lightpanda".to_owned(),
          "webkit".to_owned(),
        ],
        ferridriver_versions: vec!["0.11.0".to_owned(), "0.12.0".to_owned()],
        wland_available: true,
      }
    );
    assert_eq!(
      caps[&eu],
      LocationRunnerCaps {
        browsers: vec!["chromium".to_owned(), "firefox".to_owned()],
        ferridriver_versions: vec!["0.12.0".to_owned()],
        wland_available: false,
      }
    );
    assert!(!caps[&us].wland_available);
  }
}
