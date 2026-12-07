//! Audit destinations: where an organization's audit log is delivered
//! besides its webhooks (`crate::audit_stream` delivers), with each one's
//! state, last error and a test entry.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::{Page, required};
use crate::audit_stream::{Destination, DestinationConfig};
use crate::auth::OrgAccess;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_destinations, create_destination))
    .routes(routes!(get_destination, update_destination, delete_destination))
    .routes(routes!(test_destination))
}

/// Where a destination's delivery stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
  /// Nothing waits, or what waits is on its way.
  Delivering,
  /// The last attempt failed; it is tried again with a growing wait.
  Failing,
  /// Switched off, by hand or by the server (`pausedReason`): nothing is
  /// queued for it until it is switched on again.
  Paused,
}

/// Why the server switched a destination off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PausedReason {
  /// It failed for three days on end.
  Failing,
  /// More entries waited for it than a destination may hold.
  OverCap,
}

/// A stretch of the log a destination did not get.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryGap {
  /// `paused` (switched off by hand), `failing` or `over_cap`.
  pub reason: String,
  pub starts_at: DateTime<Utc>,
  /// Absent while it stays off.
  pub ends_at: Option<DateTime<Utc>>,
  /// Entries that waited for it and were dropped when it was paused.
  pub dropped: i64,
}

/// An object or batch a destination took.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveredBatch {
  /// The object's key, for a bucket.
  pub object_key: Option<String>,
  pub entries: i32,
  pub delivered_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditDestination {
  pub id: Uuid,
  pub name: String,
  /// Where it delivers; its secret is never shown.
  pub config: DestinationConfig,
  pub enabled: bool,
  pub state: DeliveryState,
  /// Set when the server switched it off.
  pub paused_reason: Option<PausedReason>,
  /// Entries waiting to be delivered.
  pub pending: i64,
  pub last_error: Option<String>,
  pub failing_since: Option<DateTime<Utc>>,
  pub next_attempt_at: DateTime<Utc>,
  pub last_delivered_at: Option<DateTime<Utc>>,
  /// The last few objects or batches delivered, newest first.
  pub recent: Vec<DeliveredBatch>,
  /// The last few stretches of the log it did not get, newest first.
  pub gaps: Vec<DeliveryGap>,
  pub created_at: DateTime<Utc>,
}

async fn load(state: &AppState, org: Uuid, only: Option<Uuid>) -> ApiResult<Vec<AuditDestination>> {
  let rows = sqlx::query!(
    r#"SELECT d.id, d.name, d.config, d.enabled, d.last_error, d.failing_since, d.next_attempt_at,
              d.last_delivered_at, d.created_at, d.paused_reason,
              (SELECT count(*) FROM audit_deliveries x WHERE x.destination_id = d.id
                 AND (d.dropped_through IS NULL OR x.entry_id > d.dropped_through)) AS "pending!"
       FROM audit_destinations d WHERE d.org_id = $1 AND d.deleted_at IS NULL AND ($2::uuid IS NULL OR d.id = $2)
       ORDER BY lower(d.name)"#,
    org,
    only,
  )
  .fetch_all(&state.db)
  .await?;
  let mut listed = Vec::with_capacity(rows.len());
  for row in rows {
    let recent = sqlx::query_as!(
      DeliveredBatch,
      "SELECT object_key, entries, delivered_at FROM audit_batches
       WHERE destination_id = $1 AND delivered_at IS NOT NULL ORDER BY delivered_at DESC LIMIT 5",
      row.id
    )
    .fetch_all(&state.db)
    .await?;
    let gaps = sqlx::query_as!(
      DeliveryGap,
      "SELECT reason, starts_at, ends_at, dropped FROM audit_destination_gaps
       WHERE destination_id = $1 ORDER BY starts_at DESC LIMIT 5",
      row.id
    )
    .fetch_all(&state.db)
    .await?;
    listed.push(AuditDestination {
      id: row.id,
      name: row.name,
      config: serde_json::from_value(row.config).map_err(anyhow::Error::from)?,
      enabled: row.enabled,
      state: if !row.enabled {
        DeliveryState::Paused
      } else if row.failing_since.is_some() {
        DeliveryState::Failing
      } else {
        DeliveryState::Delivering
      },
      paused_reason: match row.paused_reason.as_deref() {
        Some("failing") => Some(PausedReason::Failing),
        Some("over_cap") => Some(PausedReason::OverCap),
        _ => None,
      },
      pending: row.pending,
      last_error: row.last_error,
      failing_since: row.failing_since,
      next_attempt_at: row.next_attempt_at,
      last_delivered_at: row.last_delivered_at,
      recent,
      gaps,
      created_at: row.created_at,
    });
  }
  Ok(listed)
}

/// List audit destinations.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/audit-destinations", tag = "audit",
  params(("org" = String, Path)), responses((status = 200, body = Page<AuditDestination>)))]
async fn list_destinations(
  State(state): State<AppState>,
  access: OrgAccess,
) -> ApiResult<Json<Page<AuditDestination>>> {
  access.require(OrgAction::AuditRead)?;
  Ok(Json(Page::all(load(&state, access.org_id, None).await?)))
}

/// Get an audit destination.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/audit-destinations/{id}", tag = "audit",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = AuditDestination)))]
async fn get_destination(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<AuditDestination>> {
  access.require(OrgAction::AuditRead)?;
  load(&state, access.org_id, Some(path.1))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("audit destination"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DestinationInput {
  pub name: String,
  pub config: DestinationConfig,
  /// The bucket's secret access key, or the collector's HEC token.
  pub secret: String,
  /// Off queues nothing for it until it is on.
  #[serde(default = "enabled")]
  pub enabled: bool,
}

const fn enabled() -> bool {
  true
}

/// What a destination names, checked: its URL may be reached, and the
/// fields it needs are there.
fn checked(state: &AppState, config: DestinationConfig) -> ApiResult<DestinationConfig> {
  let allow_private = state.config.allow_private_egress;
  match config {
    DestinationConfig::S3 {
      endpoint,
      region,
      bucket,
      prefix,
      path_style,
      access_key_id,
    } => {
      let endpoint = endpoint.map(|url| url.trim().to_owned()).filter(|url| !url.is_empty());
      if let Some(url) = &endpoint {
        crate::egress::check_url(url, allow_private).map_err(|why| ApiError::invalid("config.endpoint", why))?;
        if !url.starts_with("https://") && !allow_private {
          return Err(ApiError::invalid("config.endpoint", "the endpoint must use https"));
        }
      }
      let prefix = prefix.trim().trim_start_matches('/').to_owned();
      Ok(DestinationConfig::S3 {
        endpoint,
        region: required("config.region", &region, 64)?,
        bucket: required("config.bucket", &bucket, 255)?,
        prefix: if prefix.is_empty() || prefix.ends_with('/') {
          prefix
        } else {
          format!("{prefix}/")
        },
        path_style,
        access_key_id: required("config.accessKeyId", &access_key_id, 256)?,
      })
    },
    DestinationConfig::Splunk {
      url,
      index,
      source,
      sourcetype,
    } => {
      let url = required("config.url", &url, 500)?;
      crate::egress::check_url(&url, allow_private).map_err(|why| ApiError::invalid("config.url", why))?;
      if !url.starts_with("https://") && !allow_private {
        return Err(ApiError::invalid("config.url", "the collector must use https"));
      }
      let optional = |value: Option<String>| value.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
      Ok(DestinationConfig::Splunk {
        url,
        index: optional(index),
        source: optional(source),
        sourcetype: optional(sourcetype),
      })
    },
  }
}

/// Add an audit destination.
///
/// From now on every entry of the organization's audit log is delivered
/// there too: to a bucket as one gzipped JSON Lines object an hour, under
/// `{prefix}{yyyy}/{mm}/{dd}/{HH}/`, or to a Splunk HTTP Event Collector in
/// acknowledged batches.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/audit-destinations", tag = "audit",
  params(("org" = String, Path)), request_body = DestinationInput,
  responses((status = 201, body = AuditDestination)))]
async fn create_destination(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<DestinationInput>,
) -> ApiResult<(StatusCode, Json<AuditDestination>)> {
  access.require(OrgAction::AuditDestinationsManage)?;
  let name = required("name", &input.name, 80)?;
  let config = checked(&state, input.config)?;
  let secret = required("secret", &input.secret, 4096)?;
  let sealed = state
    .keys
    .seal(access.org_id, Purpose::AuditDestination, secret.as_bytes())
    .await
    .map_err(ApiError::Internal)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let max = crate::api::data::effective_for(&state, &mut *tx, access.org_id)
    .await?
    .max_audit_destinations;
  let held = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM audit_destinations WHERE org_id = $1 AND deleted_at IS NULL"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if held >= max {
    return Err(ApiError::PaymentRequired {
      code: "plan_limit",
      message: if max == 0 {
        "audit destinations come with the Team and Enterprise plans".to_owned()
      } else {
        format!("your plan allows {max} audit destinations")
      },
    });
  }
  let id = sqlx::query_scalar!(
    "INSERT INTO audit_destinations (org_id, name, kind, config, secret, enabled) VALUES ($1, $2, $3, $4, $5, $6)
     RETURNING id",
    access.org_id,
    name,
    config.kind(),
    serde_json::to_value(&config).map_err(anyhow::Error::from)?,
    sealed,
    input.enabled,
  )
  .fetch_one(&mut *tx)
  .await?;
  if !input.enabled {
    open_gap(&mut tx, id).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "audit_destination.created",
    id,
    json!({ "name": name, "config": config, "enabled": input.enabled }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::ConfigUpdated,
    json!({ "auditDestinationId": id }),
  )
  .await?;
  tx.commit().await?;
  let view = load(&state, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("audit destination"))?;
  Ok((StatusCode::CREATED, Json(view)))
}

/// Opens the stretch of the log a destination switched off does not get.
async fn open_gap(conn: &mut sqlx::PgConnection, destination: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO audit_destination_gaps (destination_id, reason, starts_at) VALUES ($1, 'paused', now())
     ON CONFLICT (destination_id) WHERE ends_at IS NULL DO NOTHING",
    destination
  )
  .execute(conn)
  .await?;
  Ok(())
}

/// Closes the stretch a destination switched on again did not get.
async fn close_gap(conn: &mut sqlx::PgConnection, destination: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE audit_destination_gaps SET ends_at = now() WHERE destination_id = $1 AND ends_at IS NULL",
    destination
  )
  .execute(conn)
  .await?;
  Ok(())
}

/// The config an edit gives a destination, checked: its kind stays, and
/// sending it somewhere else needs its secret given again.
fn edited(
  state: &AppState,
  kind: &str,
  before: &serde_json::Value,
  config: DestinationConfig,
  secret_given: bool,
) -> ApiResult<serde_json::Value> {
  let config = checked(state, config)?;
  if config.kind() != kind {
    return Err(ApiError::invalid(
      "config.kind",
      "a destination keeps its kind; add another",
    ));
  }
  let was = <DestinationConfig as serde::Deserialize>::deserialize(before).map_err(anyhow::Error::from)?;
  if target(&was) != target(&config) && !secret_given {
    return Err(ApiError::invalid(
      "secret",
      "it is sent somewhere else now: give its secret again",
    ));
  }
  Ok(serde_json::to_value(&config).map_err(anyhow::Error::from)?)
}

/// Where a destination's secret is sent: the host it is sent to, and the
/// bucket it signs for.
fn target(config: &DestinationConfig) -> serde_json::Value {
  match config {
    DestinationConfig::S3 {
      endpoint,
      region,
      bucket,
      path_style,
      ..
    } => json!({ "endpoint": endpoint, "region": region, "bucket": bucket, "pathStyle": path_style }),
    DestinationConfig::Splunk { url, .. } => json!({ "url": url }),
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DestinationPatch {
  pub name: Option<String>,
  pub config: Option<DestinationConfig>,
  /// A new secret; the one it has stays otherwise. Needed whenever the
  /// config changes where it is sent: a collector's `url`, a bucket's
  /// `endpoint`, `region`, `bucket` or `pathStyle`.
  pub secret: Option<String>,
  /// Off queues nothing for it until it is on again.
  pub enabled: Option<bool>,
}

/// Update an audit destination.
///
/// Its kind stays; what is waiting is delivered under the new settings.
/// Sending it somewhere else needs its secret again, so the one it holds
/// never goes to a host it was not given for. Switching it on again
/// retries at once.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/audit-destinations/{id}", tag = "audit",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = DestinationPatch,
  responses((status = 200, body = AuditDestination)))]
async fn update_destination(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(edit): Json<DestinationPatch>,
) -> ApiResult<Json<AuditDestination>> {
  let id = path.1;
  access.require(OrgAction::AuditDestinationsManage)?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, kind, config, enabled FROM audit_destinations WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL
     FOR NO KEY UPDATE",
    access.org_id,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("audit destination"))?;
  let name = edit
    .name
    .as_deref()
    .map(|name| required("name", name, 80))
    .transpose()?
    .unwrap_or_else(|| before.name.clone());
  let config = match edit.config {
    Some(config) => edited(&state, &before.kind, &before.config, config, edit.secret.is_some())?,
    None => before.config.clone(),
  };
  let sealed = match edit.secret.as_deref() {
    Some(secret) => Some(
      state
        .keys
        .seal(
          access.org_id,
          Purpose::AuditDestination,
          required("secret", secret, 4096)?.as_bytes(),
        )
        .await
        .map_err(ApiError::Internal)?,
    ),
    None => None,
  };
  let enabled = edit.enabled.unwrap_or(before.enabled);
  sqlx::query!(
    "UPDATE audit_destinations SET name = $3, config = $4, secret = coalesce($5, secret), enabled = $6,
            updated_at = now(), next_attempt_at = CASE WHEN $6 AND NOT enabled THEN now() ELSE next_attempt_at END,
            paused_reason = CASE WHEN $6 THEN NULL ELSE paused_reason END,
            attempts = CASE WHEN $6 AND NOT enabled THEN 0 ELSE attempts END,
            failing_since = CASE WHEN $6 AND NOT enabled THEN NULL ELSE failing_since END
     WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL",
    access.org_id,
    id,
    name,
    config,
    sealed,
    enabled,
  )
  .execute(&mut *tx)
  .await?;
  if before.enabled && !enabled {
    open_gap(&mut tx, id).await?;
  } else if enabled && !before.enabled {
    close_gap(&mut tx, id).await?;
  }
  let changes = audit::diff(
    &json!({ "name": before.name, "config": before.config, "enabled": before.enabled }),
    &json!({ "name": name, "config": config, "enabled": enabled }),
  );
  audit::record(
    &mut *tx,
    &access,
    "audit_destination.updated",
    id,
    json!({ "name": name, "changes": changes, "secretChanged": edit.secret.is_some() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::ConfigUpdated,
    json!({ "auditDestinationId": id }),
  )
  .await?;
  tx.commit().await?;
  load(&state, access.org_id, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("audit destination"))
}

/// Delete an audit destination.
///
/// Entries waiting for it are dropped with it, removed by the server a
/// batch at a time; what it delivered stays where it is.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/audit-destinations/{id}", tag = "audit",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_destination(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.1;
  access.require(OrgAction::AuditDestinationsManage)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "UPDATE audit_destinations SET deleted_at = now(), enabled = false
     WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL RETURNING name",
    access.org_id,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("audit destination"))?;
  audit::record(
    &mut *tx,
    &access,
    "audit_destination.deleted",
    id,
    json!({ "name": name }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::ConfigUpdated,
    json!({ "auditDestinationId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
  pub delivered: bool,
  /// What the destination answered.
  pub message: String,
}

/// Send a test entry to an audit destination.
///
/// Sends one entry made for the purpose, at once and outside the queue: an
/// object under `{prefix}test/` for a bucket, one event for Splunk. The
/// answer says what the destination said.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/audit-destinations/{id}/test", tag = "audit",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = TestResult)))]
async fn test_destination(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<TestResult>> {
  let id = path.1;
  access.require(OrgAction::AuditDestinationsManage)?;
  let destination = Destination::of(&state, access.org_id, id)
    .await
    .map_err(ApiError::Internal)?
    .ok_or(ApiError::NotFound("audit destination"))?;
  let entry = json!({
    "id": Uuid::now_v7(),
    "action": "audit_destination.tested",
    "target": id,
    "data": { "test": true },
    "actorKind": "system",
    "createdAt": Utc::now(),
  });
  let outcome = crate::audit_stream::test(&state, &destination, &entry).await;
  let result = match outcome {
    Ok(message) => TestResult {
      delivered: true,
      message,
    },
    Err(error) => TestResult {
      delivered: false,
      message: format!("{error:#}"),
    },
  };
  audit::record(
    &state.db,
    &access,
    "audit_destination.tested",
    id,
    json!({ "delivered": result.delivered, "message": result.message }),
  )
  .await?;
  Ok(Json(result))
}
