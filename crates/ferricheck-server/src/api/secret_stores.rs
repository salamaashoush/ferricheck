//! An organization's external secret stores: Vault and AWS
//! Secrets Manager. A secret variable can name one and a reference in it
//! instead of holding a value; `stores.rs` reads it when a job is claimed.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::variables::VariableAction;
use crate::auth::OrgAccess;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::stores::StoreConfig;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_stores, create_store))
    .routes(routes!(get_store, update_store, delete_store))
    .routes(routes!(test_store))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretStore {
  pub id: Uuid,
  /// Lowercase, as a variable or a declaration names it.
  pub name: String,
  pub config: StoreConfig,
  /// How long a value it gave is reused, in seconds.
  pub cache_seconds: i32,
  /// A Vault token is kept, sealed, rather than a role trusting ferricheck.
  pub has_token: bool,
  /// Secret variables that read from it.
  pub used_by: i64,
  pub last_fetch_at: Option<DateTime<Utc>>,
  /// The store's words when the last fetch failed, until one succeeds.
  pub last_error: Option<String>,
  pub last_error_at: Option<DateTime<Utc>>,
  /// What the store's trust setup accepts: ferricheck's issuer URL, the
  /// subject its tokens for this store carry, and their audience.
  pub issuer: String,
  pub subject: String,
  pub audience: String,
  pub created_at: DateTime<Utc>,
  pub can: Vec<VariableAction>,
}

struct Row {
  id: Uuid,
  name: String,
  config: serde_json::Value,
  cache_seconds: i32,
  has_token: bool,
  used_by: i64,
  last_fetch_at: Option<DateTime<Utc>>,
  last_error: Option<String>,
  last_error_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
}

async fn rows(state: &AppState, access: &OrgAccess, id: Option<Uuid>) -> ApiResult<Vec<SecretStore>> {
  if !access.org_wide() {
    return Err(ApiError::NotFound("secret store"));
  }
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT s.id, s.name, s.config, s.cache_seconds, s.credential IS NOT NULL AS "has_token!",
              (SELECT count(*) FROM variables v WHERE v.store_id = s.id) AS "used_by!",
              s.last_fetch_at, s.last_error, s.last_error_at, s.created_at
       FROM secret_stores s WHERE s.org_id = $1 AND ($2::uuid IS NULL OR s.id = $2) ORDER BY s.name"#,
    access.org_id,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  let editable = access.require(OrgAction::ValuesEdit).is_ok();
  rows
    .into_iter()
    .map(|row| {
      let config: StoreConfig = serde_json::from_value(row.config).map_err(anyhow::Error::from)?;
      Ok(SecretStore {
        subject: crate::issuer::subject(access.org_id, row.id),
        audience: config.audience().to_owned(),
        issuer: crate::issuer::issuer(state),
        id: row.id,
        name: row.name,
        config,
        cache_seconds: row.cache_seconds,
        has_token: row.has_token,
        used_by: row.used_by,
        last_fetch_at: row.last_fetch_at,
        last_error: row.last_error,
        last_error_at: row.last_error_at,
        created_at: row.created_at,
        can: if editable {
          vec![VariableAction::Edit]
        } else {
          Vec::new()
        },
      })
    })
    .collect()
}

async fn one(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<SecretStore> {
  rows(state, access, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("secret store"))
}

/// The organization's secret stores.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/secret-stores", tag = "variables", params(("org" = String, Path)),
  responses((status = 200, body = Vec<SecretStore>)))]
async fn list_stores(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<SecretStore>>> {
  Ok(Json(rows(&state, &access, None).await?))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/secret-stores/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = SecretStore)))]
async fn get_store(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<SecretStore>> {
  Ok(Json(one(&state, &access, path.1).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretStoreInput {
  /// Lowercase letters, digits, dashes and underscores.
  pub name: String,
  pub config: StoreConfig,
  /// A Vault token to keep, sealed, for a Vault that does not trust
  /// ferricheck's tokens.
  #[serde(default)]
  pub token: Option<String>,
  #[serde(default)]
  pub cache_seconds: Option<i32>,
}

fn checked(config: &StoreConfig, token: Option<&str>, cache: Option<i32>) -> ApiResult<()> {
  config
    .validate()
    .map_err(|(field, message)| ApiError::invalid(field, message))?;
  match config {
    StoreConfig::Vault { role: None, .. } if token.is_none_or(str::is_empty) => {
      return Err(ApiError::invalid(
        "config.role",
        "name the JWT role that trusts ferricheck, or give a token",
      ));
    },
    StoreConfig::Aws { .. } if token.is_some() => {
      return Err(ApiError::invalid(
        "token",
        "AWS stores trust ferricheck's tokens; keep no credential",
      ));
    },
    _ => {},
  }
  if cache.is_some_and(|seconds| !(0..=3600).contains(&seconds)) {
    return Err(ApiError::invalid("cacheSeconds", "between 0 and 3600 seconds"));
  }
  Ok(())
}

/// Adds a store. A Vault with a JWT role, or an AWS role, trusts
/// ferricheck's tokens; the answer says what to configure there.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/secret-stores", tag = "variables", params(("org" = String, Path)),
  request_body = SecretStoreInput, responses((status = 201, body = SecretStore)))]
async fn create_store(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<SecretStoreInput>,
) -> ApiResult<(StatusCode, Json<SecretStore>)> {
  access.require(OrgAction::ValuesEdit)?;
  let name = input.name.trim().to_ascii_lowercase();
  if !crate::api::environments::valid_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name like vault-prod: lowercase letters, digits, dashes and underscores",
    ));
  }
  checked(&input.config, input.token.as_deref(), input.cache_seconds)?;
  let credential = match input.token.as_deref().filter(|token| !token.is_empty()) {
    Some(token) => Some(
      state
        .keys
        .seal(access.org_id, Purpose::SecretStore, token.as_bytes())
        .await?,
    ),
    None => None,
  };
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO secret_stores (org_id, name, provider, config, credential, cache_seconds, created_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    access.org_id,
    name,
    input.config.provider(),
    serde_json::to_value(&input.config).map_err(anyhow::Error::from)?,
    credential,
    input.cache_seconds.unwrap_or(300),
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match &error {
    sqlx::Error::Database(db) if db.is_unique_violation() => {
      ApiError::conflict_on("name", "the organization already has a store with that name")
    },
    _ => error.into(),
  })?;
  audit::record(
    &mut *tx,
    &access,
    "secret_store.created",
    &name,
    json!({ "provider": input.config.provider(), "config": input.config }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretStoreChange {
  #[serde(default)]
  pub config: Option<StoreConfig>,
  /// A new Vault token; an empty one keeps none.
  #[serde(default)]
  pub token: Option<String>,
  #[serde(default)]
  pub cache_seconds: Option<i32>,
}

/// Changes where a store is or how ferricheck signs in; values it gave are
/// fetched afresh.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/secret-stores/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = SecretStoreChange,
  responses((status = 200, body = SecretStore)))]
async fn update_store(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<SecretStoreChange>,
) -> ApiResult<Json<SecretStore>> {
  access.require(OrgAction::ValuesEdit)?;
  let id = path.1;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    r#"SELECT name, provider, config, credential IS NOT NULL AS "has_token!" FROM secret_stores
       WHERE id = $1 AND org_id = $2 FOR UPDATE"#,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret store"))?;
  let previous: StoreConfig = serde_json::from_value(before.config).map_err(anyhow::Error::from)?;
  let config = input.config.unwrap_or(previous);
  let keeps_token = match &input.token {
    Some(token) => !token.is_empty(),
    None => before.has_token,
  };
  checked(&config, keeps_token.then_some("kept"), input.cache_seconds)?;
  if before.provider != config.provider() {
    return Err(ApiError::invalid(
      "config.provider",
      "a store keeps its provider; add another store",
    ));
  }
  let credential = match input.token.as_deref() {
    Some("") => Some(None),
    Some(token) => Some(Some(
      state
        .keys
        .seal(access.org_id, Purpose::SecretStore, token.as_bytes())
        .await?,
    )),
    None => None,
  };
  sqlx::query!(
    "UPDATE secret_stores SET config = $2, cache_seconds = coalesce($3, cache_seconds),
       credential = CASE WHEN $4 THEN $5 ELSE credential END, updated_at = now()
     WHERE id = $1",
    id,
    serde_json::to_value(&config).map_err(anyhow::Error::from)?,
    input.cache_seconds,
    credential.is_some(),
    credential.flatten(),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "secret_store.updated",
    &before.name,
    json!({ "config": config, "token": input.token.as_ref().map(|token| !token.is_empty()) }),
  )
  .await?;
  tx.commit().await?;
  state.stores.forget(id).await;
  Ok(Json(one(&state, &access, id).await?))
}

/// Deletes a store. Refused while a secret variable reads from it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/secret-stores/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)),
  responses((status = 204), (status = 409, description = "Variables read from it")))]
async fn delete_store(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  access.require(OrgAction::ValuesEdit)?;
  let id = path.1;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM secret_stores WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret store"))?;
  let readers = sqlx::query_scalar!(
    r#"SELECT v.name || CASE WHEN p.name IS NULL THEN '' ELSE ' in ' || p.name END AS "reader!"
       FROM variables v LEFT JOIN projects p ON p.id = v.project_id
       WHERE v.store_id = $1 ORDER BY v.name, p.name"#,
    id
  )
  .fetch_all(&mut *tx)
  .await?;
  if let Some(first) = readers.first() {
    let more = match readers.len() {
      1 => String::new(),
      2 => format!(" and {}", readers[1]),
      n => format!(" and {} other variables", n - 1),
    };
    return Err(ApiError::Conflict(format!(
      "{first}{more} read from {name}; give them values of their own or delete them first"
    )));
  }
  sqlx::query!("DELETE FROM secret_stores WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "secret_store.deleted", &name, json!({})).await?;
  tx.commit().await?;
  state.stores.forget(id).await;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoreTest {
  /// A reference to read as well as signing in, such as `web/stripe#api_key`.
  #[serde(default)]
  pub reference: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoreTestResult {
  pub ok: bool,
  /// What happened, in the store's words when it refused.
  pub message: String,
}

/// Signs in to the store and, with a reference, reads it, without keeping
/// or showing the value.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/secret-stores/{id}/test", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = StoreTest,
  responses((status = 200, body = StoreTestResult)))]
async fn test_store(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<StoreTest>,
) -> ApiResult<Json<StoreTestResult>> {
  access.require(OrgAction::ValuesEdit)?;
  let store = one(&state, &access, path.1).await?;
  let reference = input.reference.as_deref().map(str::trim).filter(|r| !r.is_empty());
  Ok(Json(
    match crate::stores::test(&state, access.org_id, store.id, reference).await {
      Ok(()) => StoreTestResult {
        ok: true,
        message: match reference {
          Some(reference) => format!("Signed in to {} and read {reference}.", store.name),
          None => format!("Signed in to {}.", store.name),
        },
      },
      Err(error) => StoreTestResult {
        ok: false,
        message: format!("{error:#}"),
      },
    },
  ))
}
