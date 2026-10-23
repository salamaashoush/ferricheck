//! Where checks run. Public locations are run by the platform; a private
//! location is a set of runners an organization runs itself, typically
//! inside its own network.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::{BrowserBuild, Capabilities, is_outdated};
use ferricheck_core::{BrowserName, Isolation, JobKind, Resource, Role, TlsOptions};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{non_empty, slugify};
use crate::auth::{Actor, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::engine::locations::CONTROL_PLANE_VERSION;
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

pub const RUNNER_TOKEN_PREFIX: &str = "fcr";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .routes(routes!(list_runners, create_runner))
    .routes(routes!(revoke_runner))
    .routes(routes!(queue))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Location {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub region: String,
  pub private: bool,
  /// Runners seen in the last two minutes.
  pub runners_online: i64,
  /// Runners not revoked, online or not.
  pub runners_total: i64,
  /// Jobs waiting for a runner right now.
  pub queued: i64,
  /// Jobs the online runners run at once, and how many they are running.
  pub slots: i64,
  pub in_flight: i64,
  /// When a runner here last called in.
  pub last_seen_at: Option<DateTime<Utc>>,
  /// The ferricheck versions the online runners run, oldest first.
  pub versions: Vec<String>,
  /// Online runners older than the control plane.
  pub outdated_runners: i64,
  /// Private locations: the CA bundle and client certificate checks here
  /// use when they set none of their own.
  pub tls: TlsOptions,
  /// Private locations: minutes without a runner online before admins are
  /// told; absent when they are not.
  pub offline_alert_minutes: Option<i32>,
  /// Since when the location has been reported offline.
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
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1) AS "e!""#,
    schedule.timezone
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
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
  queued: i64,
  slots: i64,
  in_flight: i64,
  last_seen_at: Option<DateTime<Utc>>,
  online_versions: Vec<String>,
  tls: serde_json::Value,
  offline_alert_minutes: Option<i32>,
  offline_alerted_at: Option<DateTime<Utc>>,
  minimum_schedule: serde_json::Value,
  desired_minimum: i32,
  isolation: String,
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
    Self {
      id: row.id,
      slug: row.slug,
      name: row.name,
      region: row.region,
      private: row.private,
      runners_online: row.runners_online,
      runners_total: row.runners_total,
      queued: row.queued,
      slots: row.slots,
      in_flight: row.in_flight,
      last_seen_at: row.last_seen_at,
      versions,
      outdated_runners: i64::try_from(outdated).unwrap_or(i64::MAX),
      tls: serde_json::from_value(row.tls).unwrap_or_default(),
      offline_alert_minutes: row.offline_alert_minutes.filter(|_| row.private),
      offline_since: row.offline_alerted_at,
      minimum_schedule: serde_json::from_value(row.minimum_schedule).unwrap_or(MinimumSchedule {
        timezone: "UTC".to_owned(),
        windows: Vec::new(),
      }),
      desired_minimum: row.desired_minimum,
      isolation: row.isolation.parse().unwrap_or(Isolation::Sandbox),
    }
  }
}

async fn locations(state: &AppState, org: Uuid, only: Option<Uuid>) -> ApiResult<Vec<Location>> {
  let rows = sqlx::query_as!(
    LocationRow,
    r#"SELECT l.id, l.slug, l.name, l.region, l.org_id IS NOT NULL AS "private!",
              coalesce(h.online, 0) AS "runners_online!", coalesce(h.total, 0) AS "runners_total!",
              (SELECT count(*) FROM jobs j WHERE j.location_id = l.id AND j.status = 'queued'
                 AND (l.org_id IS NOT NULL OR j.org_id = $1)) AS "queued!",
              coalesce(h.slots, 0) AS "slots!", coalesce(h.in_flight, 0) AS "in_flight!", h.last_seen_at,
              coalesce(h.versions, '{}') AS "online_versions!", l.tls, l.offline_alert_minutes, l.offline_alerted_at,
              l.minimum_schedule, pool_desired_minimum(l.minimum_schedule, now()) AS "desired_minimum!",
              l.isolation
       FROM locations l
       LEFT JOIN LATERAL (
         SELECT count(*) FILTER (WHERE r.last_seen_at > now() - interval '2 minutes') AS online,
                count(*) AS total,
                sum(r.slots) FILTER (WHERE r.last_seen_at > now() - interval '2 minutes')::bigint AS slots,
                sum(r.in_flight) FILTER (WHERE r.last_seen_at > now() - interval '2 minutes')::bigint AS in_flight,
                max(r.last_seen_at) AS last_seen_at,
                array_agg(r.version) FILTER (WHERE r.last_seen_at > now() - interval '2 minutes'
                                              AND r.version IS NOT NULL) AS versions
         FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
       ) h ON true
       WHERE (l.org_id IS NULL OR l.org_id = $1) AND l.id <> $2 AND ($3::uuid IS NULL OR l.id = $3)
       ORDER BY l.org_id NULLS FIRST, l.name"#,
    org,
    CONTROL_PLANE_LOCATION,
    only,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(Location::from).collect())
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Location>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Location>>> {
  Ok(Json(locations(&state, access.org_id, None).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct LocationInput {
  pub name: String,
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

#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path)),
  request_body = LocationInput, responses((status = 201, body = Location)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<LocationInput>,
) -> ApiResult<(StatusCode, Json<Location>)> {
  access.require(Role::Admin)?;
  if input.public && !matches!(access.actor, Actor::User { is_staff: true, .. }) {
    return Err(ApiError::Forbidden("only staff can add public locations"));
  }
  let name = non_empty("name", &input.name, 60)?;
  let slug = slugify(input.slug.as_deref().unwrap_or(&name));
  if slug.is_empty() {
    return Err(ApiError::Unprocessable("the slug needs a letter or digit".to_owned()));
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
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "location.created",
    id,
    json!({ "name": name, "public": input.public, "isolation": isolation }),
  )
  .await?;
  publish(&mut *tx, access.org_id, "location.updated", json!({ "locationId": id })).await?;
  tx.commit().await?;
  let location = locations(&state, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("location"))?;
  Ok((StatusCode::CREATED, Json(location)))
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

impl<T: Copy> Patch<T> {
  fn value(self) -> Option<T> {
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
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = LocationPatch, responses((status = 200, body = Location)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(changes): Json<LocationPatch>,
) -> ApiResult<Json<Location>> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let private = owned_location(&state, &access, id).await?;
  let name = changes
    .name
    .as_deref()
    .map(|name| non_empty("name", name, 60))
    .transpose()?;
  let region = changes.region.as_deref().map(str::trim);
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
  sqlx::query!(
    "UPDATE locations SET name = coalesce($2, name), region = coalesce($3, region), tls = coalesce($4, tls),
                          offline_alert_minutes = CASE WHEN $5 THEN $6 ELSE offline_alert_minutes END,
                          minimum_schedule = coalesce($7, minimum_schedule), isolation = coalesce($8, isolation)
     WHERE id = $1",
    id,
    name,
    region,
    tls,
    changes.offline_alert_minutes != Patch::Keep,
    changes.offline_alert_minutes.value(),
    schedule,
    isolation.map(Isolation::as_str),
  )
  .execute(&mut *tx)
  .await?;
  // Work already waiting takes the pool's new rule, so the sweep of work no
  // worker can run and the autoscaling signal read it as the claim does.
  if let Some(isolation) = isolation {
    sqlx::query!(
      "UPDATE jobs SET isolation = $2
       WHERE location_id = $1 AND status = 'queued' AND job_runs_customer_code(kind, browser)",
      id,
      isolation.as_str(),
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "location.updated",
    id,
    json!({
      "name": name,
      "region": region,
      "tls": tls.is_some(),
      "offlineAlertMinutes": changes.offline_alert_minutes.value(),
      "minimumSchedule": changes.minimum_schedule,
      "isolation": isolation,
    }),
  )
  .await?;
  publish(&mut *tx, access.org_id, "location.updated", json!({ "locationId": id })).await?;
  tx.commit().await?;
  let location = locations(&state, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("location"))?;
  Ok(Json(location))
}

/// A private location's TLS defaults, checked, each secret they name one
/// the organization has.
async fn valid_tls(state: &AppState, org: Uuid, mut tls: TlsOptions) -> ApiResult<serde_json::Value> {
  tls.validate("tls").map_err(|e| match e.field() {
    Some(field) => ApiError::invalid(field, e.to_string()),
    None => ApiError::Unprocessable(e.to_string()),
  })?;
  let wanted: Vec<String> = tls.secret_names().into_iter().collect();
  let known = sqlx::query_scalar!(
    r#"SELECT name AS "name!" FROM secrets WHERE org_id = $1 AND project_id IS NULL AND name = ANY($2)
       UNION SELECT name FROM variables WHERE org_id = $1 AND project_id IS NULL AND name = ANY($2)"#,
    org,
    &wanted,
  )
  .fetch_all(&state.db)
  .await?;
  if let Some(missing) = wanted.iter().find(|name| !known.contains(name)) {
    return Err(ApiError::invalid(
      "tls",
      format!("{missing} is not an organization secret or variable; add it under Secrets first"),
    ));
  }
  Ok(serde_json::to_value(&tls).map_err(anyhow::Error::from)?)
}

/// Whether the caller may manage the location; true when it is private.
async fn owned_location(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<bool> {
  let row = sqlx::query!(
    "SELECT org_id FROM locations WHERE id = $1 AND id <> $2",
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

/// Removes the location from every check that used it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM locations WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "location.deleted", id, json!({})).await?;
  publish(&mut *tx, access.org_id, "location.updated", json!({ "locationId": id })).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Runner {
  pub id: Uuid,
  pub name: String,
  pub version: Option<String>,
  /// Older than the control plane.
  pub outdated: bool,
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
  pub created_at: DateTime<Utc>,
  /// What it last said it can do: job kinds, browsers, slots per resource,
  /// labels, isolation, platform. Absent for a runner of the first
  /// protocol, which takes any job.
  pub capabilities: Option<Capabilities>,
  /// The runner protocol it speaks.
  pub protocol: i16,
}

struct RunnerRow {
  id: Uuid,
  name: String,
  version: Option<String>,
  ferridriver_version: Option<String>,
  browsers: serde_json::Value,
  capacity: i32,
  slots: i32,
  in_flight: i32,
  online: bool,
  last_seen_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  capabilities: Option<serde_json::Value>,
  protocol: i16,
}

impl From<RunnerRow> for Runner {
  fn from(row: RunnerRow) -> Self {
    Self {
      outdated: row
        .version
        .as_deref()
        .is_some_and(|version| is_outdated(version, CONTROL_PLANE_VERSION)),
      id: row.id,
      name: row.name,
      version: row.version,
      ferridriver_version: row.ferridriver_version,
      browsers: serde_json::from_value(row.browsers).unwrap_or_default(),
      capacity: row.capacity,
      slots: row.slots,
      in_flight: row.in_flight,
      online: row.online,
      last_seen_at: row.last_seen_at,
      created_at: row.created_at,
      capabilities: row.capabilities.and_then(|value| serde_json::from_value(value).ok()),
      protocol: row.protocol,
    }
  }
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/runners", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<Runner>)))]
async fn list_runners(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Vec<Runner>>> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, id).await?;
  let runners = sqlx::query_as!(
    RunnerRow,
    r#"SELECT id, name, version, ferridriver_version, browsers, capacity, slots, in_flight,
              coalesce(last_seen_at > now() - interval '2 minutes', false) AS "online!", last_seen_at, created_at,
              capabilities, protocol
       FROM runners WHERE location_id = $1 AND revoked_at IS NULL ORDER BY name"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(runners.into_iter().map(Runner::from).collect()))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RunnerInput {
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerCreated {
  pub runner: Runner,
  /// Shown once. Start the runner with `FERRICHECK_RUNNER_TOKEN=<token>`.
  pub token: String,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations/{id}/runners", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RunnerInput, responses((status = 201, body = RunnerCreated)))]
async fn create_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<RunnerInput>,
) -> ApiResult<(StatusCode, Json<RunnerCreated>)> {
  let (_, location) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, location).await?;
  let name = non_empty("name", &input.name, 60)?;
  let token = new_token(RUNNER_TOKEN_PREFIX);
  let mut tx = state.db.begin().await?;
  let runner = sqlx::query_as!(
    RunnerRow,
    r#"INSERT INTO runners (location_id, name, token_hash) VALUES ($1, $2, $3)
       RETURNING id, name, version, ferridriver_version, browsers, capacity, slots, in_flight, false AS "online!",
                 last_seen_at, created_at, capabilities, protocol"#,
    location,
    name,
    hash_token(&token),
  )
  .fetch_one(&mut *tx)
  .await
  .map(Runner::from)?;
  audit::record(
    &mut *tx,
    &access,
    "runner.created",
    runner.id,
    json!({ "name": runner.name, "location": location }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(RunnerCreated { runner, token })))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/runners/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let location = sqlx::query_scalar!("SELECT location_id FROM runners WHERE id = $1", id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("runner"))?;
  owned_location(&state, &access, location).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("UPDATE runners SET revoked_at = now() WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "runner.revoked", id, json!({})).await?;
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
  /// Whether any runner here has said it can run this work, or one of the
  /// first protocol, which takes anything, is online. Work no runner can
  /// run is settled as unrunnable shortly after it falls due.
  pub satisfiable: bool,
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
                  AND CASE WHEN r.capabilities IS NULL THEN r.last_seen_at > now() - interval '2 minutes'
                           ELSE job_fits(r.capabilities, j.kind, j.resource, j.browser, j.browsers, j.labels,
                                         j.isolation, true) END
              ) AS "satisfiable!"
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

/// What is waiting at a location for a runner, by requirement. At a public
/// location, only this organization's work.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/queue", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<QueueDepth>)))]
async fn queue(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Vec<QueueDepth>>> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let visible = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM locations WHERE id = $1 AND id <> $3 AND (org_id IS NULL OR org_id = $2)) AS "e!""#,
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
  Ok(Json(
    rows
      .into_iter()
      .map(QueueDepth::try_from)
      .collect::<Result<_, _>>()
      .map_err(anyhow::Error::from)?,
  ))
}
