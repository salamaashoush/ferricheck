//! Change events: deployments, configuration changes, feature-flag toggles,
//! and incident markers correlated with synthetic monitoring timelines.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{DEFAULT_LIMIT, MAX_LIMIT, Page, required};
use crate::auth::ProjectAccess;
use crate::crypto::Purpose;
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
const MAX_SOURCE_NAME_LEN: usize = 100;
const MAX_METADATA_BYTES: usize = 16 * 1024;

/// Envelope encryption purpose binding inbound change-event webhook signing
/// secrets under the organization's data key (`state.keys`).
pub(crate) const CHANGE_SOURCE_SECRET_PURPOSE: Purpose = Purpose::StatusWebhookSecret;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_change_events, create_change_event))
    .routes(routes!(delete_change_event))
    .routes(routes!(list_change_event_sources, create_change_event_source))
    .routes(routes!(delete_change_event_source))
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

  pub(crate) fn parse(text: &str) -> Self {
    match text {
      "deploy" => Self::Deploy,
      "config" => Self::Config,
      "feature_flag" => Self::FeatureFlag,
      "incident" => Self::Incident,
      _ => Self::Other,
    }
  }
}

/// Inbound webhook provider supported for zero-config change-event ingestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeEventSourceProvider {
  Github,
  Gitlab,
  Vercel,
  Argocd,
  Launchdarkly,
  Generic,
}

impl ChangeEventSourceProvider {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Github => "github",
      Self::Gitlab => "gitlab",
      Self::Vercel => "vercel",
      Self::Argocd => "argocd",
      Self::Launchdarkly => "launchdarkly",
      Self::Generic => "generic",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    match text {
      "github" => Some(Self::Github),
      "gitlab" => Some(Self::Gitlab),
      "vercel" => Some(Self::Vercel),
      "argocd" => Some(Self::Argocd),
      "launchdarkly" => Some(Self::Launchdarkly),
      "generic" => Some(Self::Generic),
      _ => None,
    }
  }
}

/// Configured inbound webhook source that records change events for a project.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEventSource {
  pub id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub provider: ChangeEventSourceProvider,
  pub environment: Option<String>,
  pub enabled: bool,
  /// Public signed webhook endpoint URL to configure in the provider.
  pub webhook_url: String,
  pub created_at: DateTime<Utc>,
  pub last_received_at: Option<DateTime<Utc>>,
}

/// Newly created inbound webhook source, including its one-time signing secret.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedChangeEventSource {
  pub id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub provider: ChangeEventSourceProvider,
  pub environment: Option<String>,
  pub enabled: bool,
  /// Public signed webhook endpoint URL to configure in the provider.
  pub webhook_url: String,
  /// One-time webhook signing secret; never returned again after creation.
  pub signing_secret: String,
  pub created_at: DateTime<Utc>,
  pub last_received_at: Option<DateTime<Utc>>,
}

/// Input payload for creating an inbound change-event webhook source.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateChangeEventSourceInput {
  pub name: String,
  pub provider: ChangeEventSourceProvider,
  #[serde(default)]
  pub environment: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ChangeEventSourceRow {
  id: Uuid,
  project_id: Uuid,
  name: String,
  provider: String,
  environment: Option<String>,
  enabled: bool,
  created_at: DateTime<Utc>,
  last_received_at: Option<DateTime<Utc>>,
}

fn source_webhook_url(state: &AppState, id: Uuid) -> String {
  state.config.link(&format!("/api/v1/inbound/changes/{id}"))
}

fn generate_signing_secret() -> String {
  let bytes: [u8; 32] = rand::rng().random();
  hex::encode(bytes)
}

impl ChangeEventSourceRow {
  fn into_dto(self, state: &AppState) -> ChangeEventSource {
    let webhook_url = source_webhook_url(state, self.id);
    ChangeEventSource {
      id: self.id,
      project_id: self.project_id,
      name: self.name,
      provider: ChangeEventSourceProvider::parse(&self.provider).unwrap_or(ChangeEventSourceProvider::Generic),
      environment: self.environment,
      enabled: self.enabled,
      webhook_url,
      created_at: self.created_at,
      last_received_at: self.last_received_at,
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

/// List change event sources
///
/// Returns configured inbound webhook sources for the project without
/// exposing signing secrets.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events/sources",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path)),
  responses((status = 200, body = Page<ChangeEventSource>))
)]
async fn list_change_event_sources(
  State(state): State<AppState>,
  access: ProjectAccess,
) -> ApiResult<Json<Page<ChangeEventSource>>> {
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let rows = sqlx::query_as::<_, ChangeEventSourceRow>(
    "SELECT id, project_id, name, provider, environment, enabled, created_at, last_received_at
     FROM change_event_sources
     WHERE project_id = $1 AND org_id = $2
     ORDER BY created_at DESC, id DESC",
  )
  .bind(access.project_id)
  .bind(access.org_id)
  .fetch_all(&state.db)
  .await?;

  let items: Vec<ChangeEventSource> = rows.into_iter().map(|row| row.into_dto(&state)).collect();
  Ok(Json(Page::all(items)))
}

/// Create change event source
///
/// Creates an inbound webhook source with a generated 32-byte signing secret
/// returned once in the response.
#[utoipa::path(
  post,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events/sources",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path)),
  request_body = CreateChangeEventSourceInput,
  responses((status = 201, body = CreatedChangeEventSource))
)]
async fn create_change_event_source(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<CreateChangeEventSourceInput>,
) -> ApiResult<(StatusCode, Json<CreatedChangeEventSource>)> {
  access.allow(ProjectAction::ChecksEdit)?;

  let name = required("name", &input.name, MAX_SOURCE_NAME_LEN)?;
  let environment = optional_trimmed("environment", input.environment, MAX_ENVIRONMENT_LEN)?;
  let signing_secret = generate_signing_secret();
  let secret_ciphertext = state
    .keys
    .seal(access.org_id, CHANGE_SOURCE_SECRET_PURPOSE, signing_secret.as_bytes())
    .await?;

  let mut tx = state.db.begin().await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let row = sqlx::query_as::<_, ChangeEventSourceRow>(
    "INSERT INTO change_event_sources (
       org_id, project_id, name, provider, secret_ciphertext, environment
     )
     VALUES ($1, $2, $3, $4, $5, $6)
     RETURNING id, project_id, name, provider, environment, enabled, created_at, last_received_at",
  )
  .bind(access.org_id)
  .bind(access.project_id)
  .bind(&name)
  .bind(input.provider.as_str())
  .bind(&secret_ciphertext)
  .bind(&environment)
  .fetch_one(&mut *tx)
  .await?;

  audit::record(
    &mut *tx,
    &access,
    "change_event_source.created",
    &row.name,
    json!({ "sourceId": row.id, "provider": row.provider, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({ "changeEventSourceId": row.id }),
  )
  .await?;
  tx.commit().await?;

  let dto = row.into_dto(&state);
  Ok((
    StatusCode::CREATED,
    Json(CreatedChangeEventSource {
      id: dto.id,
      project_id: dto.project_id,
      name: dto.name,
      provider: dto.provider,
      environment: dto.environment,
      enabled: dto.enabled,
      webhook_url: dto.webhook_url,
      signing_secret,
      created_at: dto.created_at,
      last_received_at: dto.last_received_at,
    }),
  ))
}

/// Delete change event source
///
/// Permanently deletes an inbound webhook source so future deliveries to its
/// endpoint are rejected.
#[utoipa::path(
  delete,
  path = "/api/v1/orgs/{org}/projects/{project}/change-events/sources/{source}",
  tag = "change-events",
  params(("org" = String, Path), ("project" = String, Path), ("source" = Uuid, Path)),
  responses((status = 204))
)]
async fn delete_change_event_source(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, source_id) = path;
  access.allow(ProjectAction::ChecksEdit)?;

  let mut tx = state.db.begin().await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let name = sqlx::query_scalar::<_, String>(
    "DELETE FROM change_event_sources
     WHERE id = $1 AND project_id = $2 AND org_id = $3
     RETURNING name",
  )
  .bind(source_id)
  .bind(access.project_id)
  .bind(access.org_id)
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("change event source"))?;

  audit::record(
    &mut *tx,
    &access,
    "change_event_source.deleted",
    &name,
    json!({ "sourceId": source_id, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({ "changeEventSourceId": source_id }),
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
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/change-events/sources"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/change-events/sources/{source}"));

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

  #[test]
  fn source_providers_round_trip_and_secrets_are_random_hex() {
    for provider in [
      ChangeEventSourceProvider::Github,
      ChangeEventSourceProvider::Gitlab,
      ChangeEventSourceProvider::Vercel,
      ChangeEventSourceProvider::Argocd,
      ChangeEventSourceProvider::Launchdarkly,
      ChangeEventSourceProvider::Generic,
    ] {
      assert_eq!(ChangeEventSourceProvider::parse(provider.as_str()), Some(provider));
    }
    assert_eq!(ChangeEventSourceProvider::parse("unknown"), None);

    let s1 = generate_signing_secret();
    let s2 = generate_signing_secret();
    assert_eq!(s1.len(), 64);
    assert!(s1.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(s1, s2);
  }
}
