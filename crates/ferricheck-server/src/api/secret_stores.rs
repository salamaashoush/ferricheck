//! An organization's external secret stores: Vault, AWS Secrets Manager,
//! GCP Secret Manager, Azure Key Vault and 1Password Connect. A secret
//! variable can name one and a reference in it instead of holding a value;
//! `stores.rs` reads it when a job is claimed.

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
use crate::api::locations::GrantedProject;
use crate::api::types::Page;
use crate::api::variables::VariableAction;
use crate::auth::{OrgAccess, resolve_project};
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::{Json, Path};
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
  /// A Vault or 1Password Connect token is kept, sealed.
  pub has_token: bool,
  /// The project tunnel it is reached through; only that project's
  /// secrets read from it.
  pub tunnel: Option<StoreTunnel>,
  /// The certificate authority its TLS certificate chains to, beside the
  /// public ones.
  pub ca_certificate: Option<String>,
  /// The projects whose secrets may read from it. With none, only the
  /// organization's own secrets do.
  pub projects: Vec<GrantedProject>,
  /// Secret variables that read from it.
  pub used_by: i64,
  pub last_fetch_at: Option<DateTime<Utc>>,
  /// The store's words when the last fetch failed, until one succeeds.
  pub last_error: Option<String>,
  pub last_error_at: Option<DateTime<Utc>>,
  /// What the store's trust setup accepts; absent for 1Password, which
  /// takes a Connect token instead.
  pub trust: Option<StoreTrust>,
  pub created_at: DateTime<Utc>,
  pub can: Vec<VariableAction>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoreTunnel {
  pub id: Uuid,
  pub name: String,
  pub project_slug: String,
  pub project_name: String,
}

/// What a store trusts: ferricheck's issuer URL, the subject its tokens
/// for this store carry, and their audience.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoreTrust {
  pub issuer: String,
  pub subject: String,
  pub audience: String,
}

struct Row {
  id: Uuid,
  name: String,
  config: serde_json::Value,
  cache_seconds: i32,
  has_token: bool,
  tunnel_id: Option<Uuid>,
  tunnel_name: Option<String>,
  project_slug: Option<String>,
  project_name: Option<String>,
  ca_certificate: Option<String>,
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
              s.tunnel_id, t.name AS "tunnel_name?", p.slug AS "project_slug?", p.name AS "project_name?",
              s.ca_certificate,
              (SELECT count(*) FROM variables v WHERE v.store_id = s.id) AS "used_by!",
              s.last_fetch_at, s.last_error, s.last_error_at, s.created_at
       FROM secret_stores s
       LEFT JOIN tunnels t ON t.id = s.tunnel_id
       LEFT JOIN projects p ON p.id = t.project_id
       WHERE s.org_id = $1 AND ($2::uuid IS NULL OR s.id = $2) ORDER BY s.name"#,
    access.org_id,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  let shared = sqlx::query!(
    r#"SELECT g.store_id, p.id, p.slug, p.name, p.archived_at IS NOT NULL AS "archived!"
     FROM secret_store_projects g JOIN projects p ON p.id = g.project_id
     WHERE g.org_id = $1 AND p.deleted_at IS NULL AND ($2::uuid IS NULL OR g.store_id = $2) ORDER BY p.name"#,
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
        projects: shared
          .iter()
          .filter(|project| project.store_id == row.id)
          .map(|project| GrantedProject {
            id: project.id,
            slug: project.slug.clone(),
            name: project.name.clone(),
            archived: project.archived,
          })
          .collect(),
        trust: config.audience().map(|audience| StoreTrust {
          issuer: crate::issuer::issuer(state),
          subject: crate::issuer::subject(access.org_id, row.id),
          audience,
        }),
        tunnel: match (row.tunnel_id, row.tunnel_name, row.project_slug, row.project_name) {
          (Some(id), Some(name), Some(project_slug), Some(project_name)) => Some(StoreTunnel {
            id,
            name,
            project_slug,
            project_name,
          }),
          _ => None,
        },
        ca_certificate: row.ca_certificate,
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

/// List secret stores.
///
/// The organization's secret stores.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/secret-stores", tag = "variables", params(("org" = String, Path)),
  responses((status = 200, body = Page<SecretStore>)))]
async fn list_stores(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<SecretStore>>> {
  Ok(Json(Page::all(rows(&state, &access, None).await?)))
}

/// Get a secret store.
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
  /// ferricheck's tokens; or the Connect token a 1Password store needs.
  #[serde(default)]
  pub token: Option<String>,
  #[serde(default)]
  pub cache_seconds: Option<i32>,
  /// A tunnel of one of the organization's projects, for a store on a
  /// private network; only that project's secrets then read from it.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  /// PEM certificates of the authority the store's certificate chains to,
  /// when it is not a public one.
  #[serde(default)]
  pub ca_certificate: Option<String>,
  /// The projects whose secrets may read from it, by slug or id; none
  /// leaves it to the organization's own secrets.
  #[serde(default)]
  pub projects: Vec<String>,
}

/// The projects `named`, by slug or id, each once.
async fn chosen_projects(state: &AppState, org: Uuid, named: &[String]) -> ApiResult<Vec<Uuid>> {
  let mut chosen = Vec::with_capacity(named.len());
  for (at, name) in named.iter().enumerate() {
    let project = resolve_project(state, org, name.trim())
      .await?
      .ok_or_else(|| ApiError::invalid(format!("projects.{at}"), format!("no project {name}")))?;
    if !chosen.contains(&project.id) {
      chosen.push(project.id);
    }
  }
  Ok(chosen)
}

/// Shares the store with exactly `chosen` among the live projects. A
/// deleted project's row stays, so its restore finds the store shared as
/// it was.
async fn share(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  store: Uuid,
  chosen: &[Uuid],
) -> ApiResult<()> {
  sqlx::query!(
    "DELETE FROM secret_store_projects g USING projects p
     WHERE g.store_id = $1 AND p.id = g.project_id AND p.deleted_at IS NULL AND NOT (p.id = ANY($2))",
    store,
    chosen,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO secret_store_projects (store_id, org_id, project_id) SELECT $1, $2, unnest($3::uuid[])
     ON CONFLICT DO NOTHING",
    store,
    org,
    chosen,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Tells the web app and the other replicas a store changed: which projects
/// may name it is part of what a variable form offers.
async fn stores_changed(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: Uuid, store: Uuid) -> ApiResult<()> {
  crate::events::publish(
    &mut **tx,
    org,
    None,
    EventKind::ConfigUpdated,
    json!({ "storeId": store }),
  )
  .await?;
  Ok(())
}

fn checked(config: &StoreConfig, token: Option<&str>, cache: Option<i32>) -> ApiResult<()> {
  config
    .validate()
    .map_err(|(field, message)| ApiError::invalid(field, message))?;
  let token = token.filter(|token| !token.is_empty());
  match config {
    StoreConfig::Vault { role: None, .. } if token.is_none() => {
      return Err(ApiError::invalid(
        "config.role",
        "name the JWT role that trusts ferricheck, or give a token",
      ));
    },
    StoreConfig::Onepassword { .. } if token.is_none() => {
      return Err(ApiError::invalid("token", "the Connect server's access token"));
    },
    StoreConfig::Aws { .. } | StoreConfig::Gcp { .. } | StoreConfig::Azure { .. } if token.is_some() => {
      return Err(ApiError::invalid(
        "token",
        "this store trusts ferricheck's tokens; keep no credential",
      ));
    },
    _ => {},
  }
  if cache.is_some_and(|seconds| !(0..=3600).contains(&seconds)) {
    return Err(ApiError::invalid("cacheSeconds", "between 0 and 3600 seconds"));
  }
  Ok(())
}

/// The CA certificate as kept: trimmed, empty as none, and refused unless
/// it holds certificates.
fn ca_certificate(pem: Option<&str>) -> ApiResult<Option<String>> {
  use rustls::pki_types::CertificateDer;
  use rustls::pki_types::pem::PemObject as _;
  let Some(pem) = pem.map(str::trim).filter(|pem| !pem.is_empty()) else {
    return Ok(None);
  };
  let parsed: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(pem.as_bytes()).collect();
  match parsed {
    Ok(certificates) if !certificates.is_empty() && pem.len() <= 65536 => Ok(Some(pem.to_owned())),
    _ => Err(ApiError::invalid(
      "caCertificate",
      "PEM certificates, each between BEGIN CERTIFICATE and END CERTIFICATE",
    )),
  }
}

/// The tunnel a store is reached through: one of the organization's
/// projects' standing tunnels. When the store already has secrets, they
/// must all be that project's, since only its secrets may read through it.
async fn store_tunnel(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  store: Option<Uuid>,
  tunnel: Option<Uuid>,
) -> ApiResult<Option<Uuid>> {
  let Some(tunnel) = tunnel else {
    return Ok(None);
  };
  let found = sqlx::query!(
    r#"SELECT t.project_id, p.name AS "project!" FROM tunnels t JOIN projects p ON p.id = t.project_id
       WHERE t.id = $1 AND t.org_id = $2 AND NOT t.ephemeral AND t.closed_at IS NULL FOR SHARE OF t"#,
    tunnel,
    org
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ApiError::invalid("tunnelId", "no such tunnel in the organization's projects"))?;
  if let Some(store) = store {
    let outside = sqlx::query_scalar!(
      r#"SELECT v.name || CASE WHEN p.name IS NULL THEN ' (every project)' ELSE ' in ' || p.name END AS "reader!"
         FROM variables v LEFT JOIN projects p ON p.id = v.project_id
         WHERE v.store_id = $1 AND v.project_id IS DISTINCT FROM $2 ORDER BY v.name LIMIT 1"#,
      store,
      found.project_id
    )
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(reader) = outside {
      return Err(ApiError::conflict_on(
        "tunnelId",
        format!(
          "{reader} reads from this store, and through {}'s tunnel only {}'s secrets may",
          found.project, found.project
        ),
      ));
    }
  }
  Ok(Some(tunnel))
}

/// Add a secret store.
///
/// Adds a store. A store that trusts ferricheck's tokens answers with what
/// to configure there.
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
  let ca = ca_certificate(input.ca_certificate.as_deref())?;
  let projects = chosen_projects(&state, access.org_id, &input.projects).await?;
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
  let tunnel = store_tunnel(&mut tx, access.org_id, None, input.tunnel_id).await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO secret_stores (org_id, name, provider, config, credential, cache_seconds, tunnel_id, ca_certificate,
                                created_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    access.org_id,
    name,
    input.config.provider(),
    serde_json::to_value(&input.config).map_err(anyhow::Error::from)?,
    credential,
    input.cache_seconds.unwrap_or(300),
    tunnel,
    ca,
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
  share(&mut tx, access.org_id, id, &projects).await?;
  audit::record(
    &mut *tx,
    &access,
    "secret_store.created",
    &name,
    json!({ "provider": input.config.provider(), "config": input.config, "tunnelId": tunnel, "projects": projects }),
  )
  .await?;
  stores_changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretStoreChange {
  /// Where the store is. Given, it replaces `tunnelId` and
  /// `caCertificate` too, which are part of where it is: absent, they are
  /// none.
  #[serde(default)]
  pub config: Option<StoreConfig>,
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  #[serde(default)]
  pub ca_certificate: Option<String>,
  /// A new token; an empty one keeps none. A kept token goes only where it
  /// was given for, so changing the address, tunnel or certificate
  /// authority of a store that keeps one takes the token again.
  #[serde(default)]
  pub token: Option<String>,
  #[serde(default)]
  pub cache_seconds: Option<i32>,
  /// The projects whose secrets may read from it, by slug or id; absent,
  /// unchanged. A project taken off the list stops reading from it at its
  /// next run.
  #[serde(default)]
  pub projects: Option<Vec<String>>,
}

/// Update a secret store.
///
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
    r#"SELECT name, provider, config, credential IS NOT NULL AS "has_token!", tunnel_id, ca_certificate
       FROM secret_stores WHERE id = $1 AND org_id = $2 FOR UPDATE"#,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret store"))?;
  let previous: StoreConfig = serde_json::from_value(before.config).map_err(anyhow::Error::from)?;
  let moved = input.config.is_some();
  let config = input.config.unwrap_or_else(|| previous.clone());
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
  let (tunnel, ca) = if moved {
    (
      store_tunnel(&mut tx, access.org_id, Some(id), input.tunnel_id).await?,
      ca_certificate(input.ca_certificate.as_deref())?,
    )
  } else {
    (before.tunnel_id, before.ca_certificate.clone())
  };
  let redirected =
    config.token_address() != previous.token_address() || tunnel != before.tunnel_id || ca != before.ca_certificate;
  if redirected && before.has_token && input.token.is_none() {
    return Err(ApiError::invalid(
      "token",
      "give the token again: a kept token goes only to the address it was given for",
    ));
  }
  let projects = match &input.projects {
    Some(named) => Some(chosen_projects(&state, access.org_id, named).await?),
    None => None,
  };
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
       credential = CASE WHEN $4 THEN $5 ELSE credential END, tunnel_id = $6, ca_certificate = $7, updated_at = now()
     WHERE id = $1",
    id,
    serde_json::to_value(&config).map_err(anyhow::Error::from)?,
    input.cache_seconds,
    credential.is_some(),
    credential.flatten(),
    tunnel,
    ca,
  )
  .execute(&mut *tx)
  .await?;
  if let Some(projects) = &projects {
    share(&mut tx, access.org_id, id, projects).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "secret_store.updated",
    &before.name,
    json!({ "config": config, "tunnelId": tunnel, "token": input.token.as_ref().map(|token| !token.is_empty()),
            "projects": projects }),
  )
  .await?;
  stores_changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  state.stores.forget(id).await;
  Ok(Json(one(&state, &access, id).await?))
}

/// Delete a secret store.
///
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
  stores_changed(&mut tx, access.org_id, id).await?;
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

/// Test a secret store.
///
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
