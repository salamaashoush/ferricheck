//! Change events: deployments, configuration changes, feature-flag toggles,
//! and incident markers correlated with synthetic monitoring timelines.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{DEFAULT_LIMIT, MAX_LIMIT, Page, required};
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

const MAX_TITLE_LEN: usize = 200;
const MAX_VERSION_LEN: usize = 128;
const MAX_ENVIRONMENT_LEN: usize = 64;
const MAX_COMMIT_SHA_LEN: usize = 64;
const MAX_URL_LEN: usize = 2_048;
const MAX_SOURCE_LEN: usize = 64;
const MAX_METADATA_BYTES: usize = 16 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_change_events, create_change_event))
    .routes(routes!(delete_change_event))
}

/// Category of a project change event.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeEventKind {
  #[default]
  Deploy,
  Config,
  FeatureFlag,
  Incident,
  Other,
}

impl ChangeEventKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Deploy => "deploy",
      Self::Config => "config",
      Self::FeatureFlag => "feature_flag",
      Self::Incident => "incident",
      Self::Other => "other",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "deploy" => Self::Deploy,
      "config" => Self::Config,
      "feature_flag" => Self::FeatureFlag,
      "incident" => Self::Incident,
      _ => Self::Other,
    }
  }
}

/// A recorded deployment, configuration, feature-flag, or incident change event.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEvent {
  pub id: Uuid,
  pub project_id: Uuid,
  pub kind: ChangeEventKind,
  pub title: String,
  pub version: Option<String>,
  pub environment: Option<String>,
  pub commit_sha: Option<String>,
  pub url: Option<String>,
  pub source: String,
  #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
  pub metadata: serde_json::Value,
  pub occurred_at: DateTime<Utc>,
  pub created_at: DateTime<Utc>,
}

struct ChangeEventRow {
  id: Uuid,
  project_id: Uuid,
  kind: String,
  title: String,
  version: Option<String>,
  environment: Option<String>,
  commit_sha: Option<String>,
  url: Option<String>,
  source: String,
  metadata: serde_json::Value,
  occurred_at: DateTime<Utc>,
  created_at: DateTime<Utc>,
}

impl From<ChangeEventRow> for ChangeEvent {
  fn from(row: ChangeEventRow) -> Self {
    Self {
      id: row.id,
      project_id: row.project_id,
      kind: ChangeEventKind::parse(&row.kind),
      title: row.title,
      version: row.version,
      environment: row.environment,
      commit_sha: row.commit_sha,
      url: row.url,
      source: row.source,
      metadata: row.metadata,
      occurred_at: row.occurred_at,
      created_at: row.created_at,
    }
  }
}

/// Filters for listing project change events.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ChangeEventQuery {
  /// Include events occurring at or after this UTC timestamp.
  pub since: Option<DateTime<Utc>>,
  /// Include events occurring at or before this UTC timestamp.
  pub until: Option<DateTime<Utc>>,
  /// Filter to a single change-event kind.
  pub kind: Option<ChangeEventKind>,
  /// Filter to a single environment name.
  pub environment: Option<String>,
  /// Maximum number of events to return (`1` to `200`, default `50`).
  pub limit: Option<u32>,
}

/// Input payload for recording a project change event.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateChangeEventInput {
  #[serde(default)]
  pub kind: ChangeEventKind,
  pub title: String,
  #[serde(default)]
  pub version: Option<String>,
  #[serde(default)]
  pub environment: Option<String>,
  #[serde(default)]
  pub commit_sha: Option<String>,
  #[serde(default)]
  pub url: Option<String>,
  /// Origin system recording the event (defaults to `"api"`).
  #[serde(default)]
  pub source: Option<String>,
  #[serde(default)]
  #[schema(value_type = Option<std::collections::HashMap<String, serde_json::Value>>)]
  pub metadata: Option<serde_json::Value>,
  /// When the change occurred; defaults to now.
  #[serde(default)]
  pub occurred_at: Option<DateTime<Utc>>,
}

fn optional_trimmed(field: &'static str, value: Option<String>, max: usize) -> ApiResult<Option<String>> {
  let Some(raw) = value else {
    return Ok(None);
  };
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Ok(None);
  }
  if trimmed.chars().count() > max {
    return Err(ApiError::invalid(
      field,
      format!("{field} must be at most {max} characters"),
    ));
  }
  Ok(Some(trimmed.to_owned()))
}

fn checked_url(value: Option<String>) -> ApiResult<Option<String>> {
  let Some(url) = optional_trimmed("url", value, MAX_URL_LEN)? else {
    return Ok(None);
  };
  let parsed = url::Url::parse(&url).map_err(|_| ApiError::invalid("url", "url must be a valid http or https URL"))?;
  if !matches!(parsed.scheme(), "http" | "https") {
    return Err(ApiError::invalid("url", "url must use the http or https scheme"));
  }
  Ok(Some(url))
}

fn checked_metadata(value: Option<serde_json::Value>) -> ApiResult<serde_json::Value> {
  let metadata = value.unwrap_or_else(|| json!({}));
  if !metadata.is_object() {
    return Err(ApiError::invalid("metadata", "metadata must be a JSON object"));
  }
  if metadata.to_string().len() > MAX_METADATA_BYTES {
    return Err(ApiError::invalid("metadata", "metadata must be at most 16 KiB"));
  }
  Ok(metadata)
}

/// List project change events.
///
/// Returns change events recorded for the project, newest first, optionally
/// filtered by time range, kind, and environment.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path), ChangeEventQuery),
  responses((status = 200, body = Page<ChangeEvent>))
)]
async fn list_change_events(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(query): Query<ChangeEventQuery>,
) -> ApiResult<Json<Page<ChangeEvent>>> {
  if let (Some(since), Some(until)) = (query.since, query.until)
    && since > until
  {
    return Err(ApiError::invalid("since", "since must not be after until"));
  }

  let limit = i64::from(query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
  let kind = query.kind.map(ChangeEventKind::as_str);
  let environment = query
    .environment
    .as_deref()
    .map(str::trim)
    .filter(|value| !value.is_empty());

  let rows = sqlx::query_as!(
    ChangeEventRow,
    "SELECT id, project_id, kind, title, version, environment, commit_sha, url, source, metadata, occurred_at,
            created_at
     FROM change_events
     WHERE project_id = $1
       AND org_id = $2
       AND ($3::timestamptz IS NULL OR occurred_at >= $3)
       AND ($4::timestamptz IS NULL OR occurred_at <= $4)
       AND ($5::text IS NULL OR kind = $5)
       AND ($6::text IS NULL OR environment = $6)
     ORDER BY occurred_at DESC, id DESC
     LIMIT $7",
    access.project_id,
    access.org_id,
    query.since,
    query.until,
    kind,
    environment,
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;

  let items: Vec<ChangeEvent> = rows.into_iter().map(ChangeEvent::from).collect();
  Ok(Json(Page::from_overfetch(items, limit, |event| event.id)))
}

/// Record a project change event.
///
/// Records a deployment, configuration change, feature-flag toggle, or
/// incident marker for correlation with monitoring timelines.
#[utoipa::path(
  post,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path)),
  request_body = CreateChangeEventInput,
  responses((status = 201, body = ChangeEvent))
)]
async fn create_change_event(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<CreateChangeEventInput>,
) -> ApiResult<(StatusCode, Json<ChangeEvent>)> {
  access.allow(ProjectAction::ChecksEdit)?;

  let title = required("title", &input.title, MAX_TITLE_LEN)?;
  let version = optional_trimmed("version", input.version, MAX_VERSION_LEN)?;
  let environment = optional_trimmed("environment", input.environment, MAX_ENVIRONMENT_LEN)?;
  let commit_sha = optional_trimmed("commitSha", input.commit_sha, MAX_COMMIT_SHA_LEN)?;
  let url = checked_url(input.url)?;
  let source = optional_trimmed("source", input.source, MAX_SOURCE_LEN)?.unwrap_or_else(|| "api".to_owned());
  let metadata = checked_metadata(input.metadata)?;
  let occurred_at = input.occurred_at.unwrap_or_else(Utc::now);

  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    ChangeEventRow,
    "INSERT INTO change_events (
       org_id, project_id, kind, title, version, environment, commit_sha, url, source, metadata, occurred_at
     )
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
     RETURNING id, project_id, kind, title, version, environment, commit_sha, url, source, metadata, occurred_at,
               created_at",
    access.org_id,
    access.project_id,
    input.kind.as_str(),
    title,
    version,
    environment,
    commit_sha,
    url,
    source,
    metadata,
    occurred_at,
  )
  .fetch_one(&mut *tx)
  .await?;

  audit::record(
    &mut *tx,
    &access,
    "change_event.created",
    &row.title,
    json!({ "changeEventId": row.id, "kind": row.kind, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({ "changeEventId": row.id }),
  )
  .await?;
  tx.commit().await?;

  Ok((StatusCode::CREATED, Json(ChangeEvent::from(row))))
}

/// Delete a project change event.
#[utoipa::path(
  delete,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events/{event}",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path), ("event" = Uuid, Path)),
  responses((status = 204))
)]
async fn delete_change_event(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, event_id) = path;
  access.allow(ProjectAction::ChecksEdit)?;

  let mut tx = state.db.begin().await?;
  let title = sqlx::query_scalar!(
    "DELETE FROM change_events WHERE id = $1 AND project_id = $2 AND org_id = $3 RETURNING title",
    event_id,
    access.project_id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("change event"))?;

  audit::record(
    &mut *tx,
    &access,
    "change_event.deleted",
    &title,
    json!({ "changeEventId": event_id, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({ "changeEventId": event_id }),
  )
  .await?;
  tx.commit().await?;

  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn openapi_routes_are_well_formed() {
    let doc = serde_json::to_value(router().into_openapi()).unwrap();
    let paths = doc["paths"].as_object().unwrap();
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/change-events"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/change-events/{event}"));

    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let text = doc.to_string();
    for (at, _) in text.match_indices("#/components/schemas/") {
      let name: String = text[at + 21..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
      assert!(schemas.contains_key(&name), "dangling $ref to {name}");
    }
  }

  #[test]
  fn url_and_metadata_validation_reject_invalid_inputs() {
    assert!(checked_url(Some("https://github.com/org/repo/releases/tag/v1.2.3".to_owned())).is_ok());
    assert!(checked_url(Some("javascript:alert(1)".to_owned())).is_err());
    assert!(checked_url(Some("not-a-url".to_owned())).is_err());
    assert!(checked_metadata(Some(json!({ "pr": 42 }))).is_ok());
    assert!(checked_metadata(Some(json!(["not", "an", "object"]))).is_err());
  }
}
