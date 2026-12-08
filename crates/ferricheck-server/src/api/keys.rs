use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Row as _, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{self, OrgAction};
use crate::api::audit;
use crate::api::projects::{Principal, ProjectGrant};
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::{API_KEY_PREFIX, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::scopes::{Scope, Scopes};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(revoke))
    .routes(routes!(rotate))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiKey {
  pub id: Uuid,
  pub name: String,
  /// The first characters, to tell keys apart.
  pub prefix: String,
  /// The key's organization role: the one it was made with, or what its
  /// scopes amount to; a custom role's base for a key made with one.
  pub role: Role,
  /// The custom role it was made with.
  pub custom_role_id: Option<Uuid>,
  /// Every scope the key holds, those its role or other scopes imply
  /// included. A key made with a role holds those of the most it does in
  /// any project.
  pub scopes: Vec<Scope>,
  /// The key was made with explicit scopes rather than a role.
  pub scoped: bool,
  /// The projects the key is a member of, beyond what its role reaches.
  pub projects: Vec<ProjectGrant>,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
  pub expires_at: Option<DateTime<Utc>>,
}

struct KeyRow {
  id: Uuid,
  name: String,
  prefix: String,
  role: String,
  custom_role_id: Option<Uuid>,
  scopes: Option<Vec<String>>,
  project_ids: Vec<Uuid>,
  project_roles: Vec<String>,
  project_custom_roles: Vec<Uuid>,
  created_at: DateTime<Utc>,
  last_used_at: Option<DateTime<Utc>>,
  expires_at: Option<DateTime<Utc>>,
}

impl KeyRow {
  async fn view(self, db: &sqlx::PgPool, org: Uuid) -> ApiResult<ApiKey> {
    let role: Role = self.role.parse()?;
    let projects = self
      .project_ids
      .iter()
      .zip(&self.project_roles)
      .zip(&self.project_custom_roles)
      .map(|((project_id, role), custom)| {
        Ok(ProjectGrant {
          project_id: *project_id,
          role: role.parse()?,
          custom_role_id: (!custom.is_nil()).then_some(*custom),
        })
      })
      .collect::<Result<Vec<_>, ApiError>>()?;
    let explicit = self
      .scopes
      .as_ref()
      .map(|names| {
        names
          .iter()
          .map(|name| name.parse::<Scope>())
          .collect::<Result<Vec<_>, _>>()
      })
      .transpose()?;
    let custom = access::key_custom(db, self.id).await?;
    let reach = access::key_reach_among(db, org, self.id, role, custom, access::Among::Live).await?;
    Ok(ApiKey {
      id: self.id,
      name: self.name,
      prefix: self.prefix,
      role,
      custom_role_id: self.custom_role_id,
      scopes: access::key_scopes(role, &reach, custom, explicit.as_deref()).list(),
      scoped: explicit.is_some(),
      projects,
      created_at: self.created_at,
      last_used_at: self.last_used_at,
      expires_at: self.expires_at,
    })
  }
}

pub(crate) async fn load(db: &sqlx::PgPool, org: Uuid, only: Option<Uuid>) -> ApiResult<Vec<ApiKey>> {
  let keys = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.name, k.prefix, k.role, k.custom_role_id, k.scopes, k.created_at, k.last_used_at, k.expires_at,
              coalesce(array_agg(pm.project_id ORDER BY pm.project_id) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "project_ids!",
              coalesce(array_agg(pm.role ORDER BY pm.project_id) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "project_roles!",
              coalesce(array_agg(coalesce(pm.custom_role_id, '00000000-0000-0000-0000-000000000000'::uuid)
                                 ORDER BY pm.project_id) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "project_custom_roles!"
       FROM api_keys k
       LEFT JOIN project_members pm ON pm.key_id = k.id
         AND EXISTS (SELECT 1 FROM projects p WHERE p.id = pm.project_id AND p.deleted_at IS NULL)
       WHERE k.org_id = $1 AND k.revoked_at IS NULL AND k.oidc_claims IS NULL AND k.agent_run_id IS NULL
         AND ($2::uuid IS NULL OR k.id = $2)
       GROUP BY k.id ORDER BY k.id DESC"#,
    org,
    only,
  )
  .fetch_all(db)
  .await?;
  let mut listed = Vec::with_capacity(keys.len());
  for key in keys {
    listed.push(key.view(db, org).await?);
  }
  Ok(listed)
}

/// List API keys.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/api-keys", tag = "api-keys", params(crate::api::types::Cursor, ("org" = String, Path)),
  responses((status = 200, body = Page<ApiKey>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<ApiKey>>> {
  access.require(OrgAction::KeysManage)?;
  Ok(Json(Page::after(
    load(&state.db, access.org_id, None).await?,
    &cursor,
    |item| item.id,
  )))
}

/// A key has an organization role and, like a person, any number of
/// project memberships; a guest key reaches only those. Explicit scopes
/// limit what it may do further; without them it holds every scope its
/// role and memberships imply, and without a role it takes the one its
/// scopes amount to.
// A field this does not know is refused rather than dropped: a key asked for
// with a limit it misspelled would otherwise reach more than meant.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyInput {
  pub name: String,
  pub role: Option<Role>,
  /// One of the organization's custom roles, in place of `role`.
  pub custom_role_id: Option<Uuid>,
  pub scopes: Option<Vec<Scope>>,
  #[serde(default)]
  pub projects: Vec<ProjectGrant>,
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct KeyCreated {
  pub key: ApiKey,
  /// Shown once.
  pub token: String,
}

/// Create an API key.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/api-keys", tag = "api-keys", params(("org" = String, Path)),
  request_body = KeyInput, responses((status = 201, body = KeyCreated)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<KeyInput>,
) -> ApiResult<(StatusCode, Json<KeyCreated>)> {
  access.require(OrgAction::KeysManage)?;
  let mut tx = state.db.begin().await?;
  let custom = match input.custom_role_id {
    Some(id) => Some(crate::api::roles::org_role(&mut tx, &access, None, Some(id)).await?.1),
    None => None,
  }
  .flatten();
  let named = input.role.or(custom.map(|custom| custom.base));
  let (role, scopes) = match (named, &input.scopes) {
    (None, None) => return Err(ApiError::invalid("scopes", "pick at least one scope")),
    (_, Some(scopes)) if scopes.is_empty() => {
      return Err(ApiError::invalid("scopes", "pick at least one scope"));
    },
    (Some(role), None) => (role, None),
    (None, Some(scopes)) => (Scopes::of(scopes).role(), Some(scopes.clone())),
    (Some(role), Some(scopes)) => (role, Some(scopes.clone())),
  };
  if role == Role::Owner {
    return Err(ApiError::Unprocessable("keys can be admin at most".to_owned()));
  }
  if custom.is_some_and(|custom| custom.base != role) {
    return Err(ApiError::invalid(
      "role",
      "a key made with a custom role takes that role's base",
    ));
  }
  // A key cannot hold more than whoever made it.
  let mine = access::role_scopes(access.role, &access.reach, access.custom);
  let held = match (&scopes, custom) {
    (Some(scopes), _) => Scopes::of(scopes),
    (None, Some(custom)) => access::role_scopes(role, &access::Reach::nothing(), custom.custom()),
    (None, None) => Scopes::for_role(role),
  };
  if (custom.is_none() && !access.role.at_least(role)) || !mine.contains(held) {
    return Err(ApiError::Forbidden("a key cannot outrank its creator"));
  }
  let projects = crate::api::projects::valid_grants(&mut tx, &access, &input.projects).await?;
  let (id, token) = insert(
    &mut tx,
    &access,
    NewKey {
      name: &input.name,
      role,
      custom,
      scopes: scopes.as_deref(),
      projects: &projects,
      expires_at: input.expires_at,
    },
  )
  .await?;
  for grant in &projects {
    crate::api::projects::grant(&mut tx, access.org_id, Principal::Key(id), *grant).await?;
  }
  tx.commit().await?;
  let key = load(&state.db, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("API key"))?;
  Ok((StatusCode::CREATED, Json(KeyCreated { key, token })))
}

pub(crate) struct NewKey<'a> {
  pub name: &'a str,
  pub role: Role,
  pub custom: Option<access::CustomRole>,
  pub scopes: Option<&'a [Scope]>,
  /// The memberships it is made with, for the audit log.
  pub projects: &'a [ProjectGrant],
  pub expires_at: Option<DateTime<Utc>>,
}

/// Makes a key inside `tx` and audits it, answering its id and its token.
pub(crate) async fn insert(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  key: NewKey<'_>,
) -> ApiResult<(Uuid, String)> {
  if key.expires_at.is_some_and(|at| at <= Utc::now()) {
    return Err(ApiError::invalid("expiresAt", "the expiry is in the past"));
  }
  let name = required("name", key.name, 80)?;
  let token = new_token(API_KEY_PREFIX);
  let prefix: String = token.chars().take(10).collect();
  let scope_names: Option<Vec<String>> = key
    .scopes
    .map(|scopes| scopes.iter().map(|scope| scope.as_str().to_owned()).collect());
  let id = sqlx::query_scalar!(
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, custom_role_id, created_by, expires_at, scopes)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    access.org_id,
    name,
    prefix,
    hash_token(&token),
    key.role.as_str(),
    key.custom.map(|custom| custom.id),
    access.actor.user_id(),
    key.expires_at,
    scope_names.as_deref(),
  )
  .fetch_one(&mut **tx)
  .await?;
  audit::record(
    &mut **tx,
    access,
    "api_key.created",
    id,
    json!({ "name": name, "role": key.role, "customRoleId": key.custom.map(|custom| custom.id),
            "scopes": scope_names, "projects": key.projects }),
  )
  .await?;
  Ok((id, token))
}

/// Revoke an API key.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/api-keys/{id}", tag = "api-keys",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::KeysManage)?;
  let mut tx = state.db.begin().await?;
  let key = sqlx::query!(
    "SELECT role, custom_role_id FROM api_keys WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("API key"))?;
  // A key holding more than the caller could give is not theirs to take
  // away.
  let memberships: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query!(
    "SELECT project_id, role, custom_role_id FROM project_members WHERE org_id = $1 AND key_id = $2",
    access.org_id,
    id
  )
  .fetch_all(&mut *tx)
  .await?
  .into_iter()
  .map(|row| (row.project_id, row.role, row.custom_role_id))
  .collect();
  crate::api::roles::may_replace_all(&mut tx, &access, key.role.parse()?, key.custom_role_id, &memberships).await?;
  sqlx::query!("UPDATE api_keys SET revoked_at = now() WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "api_key.revoked", id, json!({})).await?;
  crate::events::publish(
    &mut *tx,
    access.org_id,
    None,
    crate::events::EventKind::AccessUpdated,
    json!({ "keyId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Default overlap grace period (in hours) when rotating an API key.
pub const DEFAULT_ROTATE_GRACE_HOURS: i64 = 24;
/// Minimum allowed overlap grace period (in hours).
pub const MIN_ROTATE_GRACE_HOURS: i64 = 1;
/// Maximum allowed overlap grace period (in hours — 7 days).
pub const MAX_ROTATE_GRACE_HOURS: i64 = 168;

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RotateKeyInput {
  /// Hours the previous key remains valid alongside the new key (`1..=168`,
  /// defaults to `24`).
  pub grace_hours: Option<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyRotated {
  pub key: ApiKey,
  /// Shown once.
  pub token: String,
  pub previous_key_id: Uuid,
  pub previous_key_expires_at: DateTime<Utc>,
}

fn validate_grace_hours(grace_hours: Option<i64>) -> ApiResult<i64> {
  let hours = grace_hours.unwrap_or(DEFAULT_ROTATE_GRACE_HOURS);
  if !(MIN_ROTATE_GRACE_HOURS..=MAX_ROTATE_GRACE_HOURS).contains(&hours) {
    return Err(ApiError::invalid(
      "graceHours",
      format!("must be between {MIN_ROTATE_GRACE_HOURS} and {MAX_ROTATE_GRACE_HOURS} hours"),
    ));
  }
  Ok(hours)
}

/// Computes the replacement key's expiry: preserves the original key's
/// lifetime duration if it had an expiry, or leaves it non-expiring if not.
fn rotated_new_expiry(
  now: DateTime<Utc>,
  old_created_at: DateTime<Utc>,
  old_expires_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
  let old_exp = old_expires_at?;
  let lifetime = old_exp.signed_duration_since(old_created_at);
  if lifetime > Duration::zero() {
    Some(now + lifetime)
  } else if old_exp > now {
    Some(old_exp)
  } else {
    Some(now + Duration::hours(DEFAULT_ROTATE_GRACE_HOURS))
  }
}

/// Computes the previous key's overlap expiry: the earlier of its existing
/// expiry (if any) and `now + grace_hours`.
#[cfg(test)]
fn overlap_expires_at(now: DateTime<Utc>, old_expires_at: Option<DateTime<Utc>>, grace_hours: i64) -> DateTime<Utc> {
  let grace_end = now + Duration::hours(grace_hours);
  match old_expires_at {
    Some(existing) if existing < grace_end => existing,
    _ => grace_end,
  }
}

struct RotatableKey {
  name: String,
  role: Role,
  custom_role_id: Option<Uuid>,
  scopes: Option<Vec<String>>,
  created_by: Option<Uuid>,
  created_at: DateTime<Utc>,
  expires_at: Option<DateTime<Utc>>,
  grants: Vec<ProjectGrant>,
}

/// Locks the target key for rotation, verifies it is active (not revoked or
/// expired), and checks that the caller is allowed to mint an identical copy.
async fn lock_rotatable_key(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  id: Uuid,
  now: DateTime<Utc>,
) -> ApiResult<RotatableKey> {
  // Static parameterized runtime queries so `SQLX_OFFLINE=true` stays valid
  // immediately without regenerating `.sqlx/`.
  let row = sqlx::query(
    "SELECT name, role, custom_role_id, scopes, created_by, created_at, expires_at, revoked_at
     FROM api_keys
     WHERE id = $1 AND org_id = $2 AND oidc_claims IS NULL AND agent_run_id IS NULL
     FOR UPDATE",
  )
  .bind(id)
  .bind(access.org_id)
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("API key"))?;

  let name: String = row.try_get("name")?;
  let role_raw: String = row.try_get("role")?;
  let custom_role_id: Option<Uuid> = row.try_get("custom_role_id")?;
  let scopes: Option<Vec<String>> = row.try_get("scopes")?;
  let created_by: Option<Uuid> = row.try_get("created_by")?;
  let created_at: DateTime<Utc> = row.try_get("created_at")?;
  let expires_at: Option<DateTime<Utc>> = row.try_get("expires_at")?;
  let revoked_at: Option<DateTime<Utc>> = row.try_get("revoked_at")?;

  if revoked_at.is_some() {
    return Err(ApiError::Conflict("API key is already revoked".to_owned()));
  }
  if expires_at.is_some_and(|at| at <= now) {
    return Err(ApiError::Conflict("API key is already expired".to_owned()));
  }

  let role: Role = role_raw.parse()?;
  if role == Role::Owner {
    return Err(ApiError::Unprocessable("keys can be admin at most".to_owned()));
  }
  let explicit_scopes: Option<Vec<Scope>> = scopes
    .as_ref()
    .map(|names| {
      names
        .iter()
        .map(|scope_name| scope_name.parse::<Scope>())
        .collect::<Result<Vec<_>, _>>()
    })
    .transpose()?;
  let custom = match custom_role_id {
    Some(custom_id) => access::custom_role(&mut **tx, access.org_id, custom_id).await?,
    None => None,
  };

  let membership_rows = sqlx::query(
    "SELECT pm.project_id, pm.role, pm.custom_role_id
     FROM project_members pm
     JOIN projects p ON p.id = pm.project_id
     WHERE pm.org_id = $1 AND pm.key_id = $2 AND p.deleted_at IS NULL
     ORDER BY pm.project_id",
  )
  .bind(access.org_id)
  .bind(id)
  .fetch_all(&mut **tx)
  .await?;
  let mut memberships: Vec<(Uuid, String, Option<Uuid>)> = Vec::with_capacity(membership_rows.len());
  let mut grants: Vec<ProjectGrant> = Vec::with_capacity(membership_rows.len());
  for mrow in membership_rows {
    let project_id: Uuid = mrow.try_get("project_id")?;
    let project_role_raw: String = mrow.try_get("role")?;
    let project_custom: Option<Uuid> = mrow.try_get("custom_role_id")?;
    let project_role = project_role_raw.parse()?;
    memberships.push((project_id, project_role_raw, project_custom));
    grants.push(ProjectGrant {
      project_id,
      role: project_role,
      custom_role_id: project_custom,
    });
  }

  crate::api::roles::may_replace_all(tx, access, role, custom_role_id, &memberships).await?;
  let mine = access::role_scopes(access.role, &access.reach, access.custom);
  let held = match (&explicit_scopes, custom) {
    (Some(explicit), _) => Scopes::of(explicit),
    (None, Some(custom)) => access::role_scopes(role, &access::Reach::nothing(), custom.custom()),
    (None, None) => Scopes::for_role(role),
  };
  if (custom.is_none() && !access.role.at_least(role)) || !mine.contains(held) {
    return Err(ApiError::Forbidden("a key cannot outrank its creator"));
  }

  Ok(RotatableKey {
    name,
    role,
    custom_role_id,
    scopes,
    created_by,
    created_at,
    expires_at,
    grants,
  })
}

/// Rotate an API key
///
/// Creates a replacement key with the same role, scopes, and project
/// memberships, and sets the previous key to expire after the overlap grace
/// window (`graceHours`, default 24, range 1–168) so callers can switch over
/// without downtime.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/api-keys/{id}/rotate", tag = "api-keys",
  params(("org" = String, Path), ("id" = Uuid, Path)),
  request_body = RotateKeyInput,
  responses((status = 201, body = KeyRotated)))]
async fn rotate(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  body: Option<Json<RotateKeyInput>>,
) -> ApiResult<(StatusCode, Json<KeyRotated>)> {
  let (_, id) = path;
  access.require(OrgAction::KeysManage)?;
  let grace_hours = validate_grace_hours(body.and_then(|Json(input)| input.grace_hours))?;
  let grace_hours_i32 =
    i32::try_from(grace_hours).map_err(|_| ApiError::invalid("graceHours", "graceHours out of range"))?;

  let now = Utc::now();
  let mut tx = state.db.begin().await?;
  let old = lock_rotatable_key(&mut tx, &access, id, now).await?;

  let new_expires_at = rotated_new_expiry(now, old.created_at, old.expires_at);
  let token = new_token(API_KEY_PREFIX);
  let prefix: String = token.chars().take(10).collect();
  let created_by = old.created_by.or_else(|| access.actor.user_id());

  // Static parameterized runtime queries so `SQLX_OFFLINE=true` stays valid.
  let new_id: Uuid = sqlx::query_scalar(
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, custom_role_id, created_by, expires_at, scopes)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     RETURNING id",
  )
  .bind(access.org_id)
  .bind(&old.name)
  .bind(&prefix)
  .bind(hash_token(&token))
  .bind(old.role.as_str())
  .bind(old.custom_role_id)
  .bind(created_by)
  .bind(new_expires_at)
  .bind(old.scopes.as_deref())
  .fetch_one(&mut *tx)
  .await?;

  for grant in &old.grants {
    crate::api::projects::grant(&mut tx, access.org_id, Principal::Key(new_id), *grant).await?;
  }

  let previous_key_expires_at: Option<DateTime<Utc>> = sqlx::query_scalar(
    "UPDATE api_keys
     SET expires_at = LEAST(
       COALESCE(expires_at, now() + make_interval(hours => $2)),
       now() + make_interval(hours => $2)
     )
     WHERE id = $1
     RETURNING expires_at",
  )
  .bind(id)
  .bind(grace_hours_i32)
  .fetch_one(&mut *tx)
  .await?;
  let previous_key_expires_at =
    previous_key_expires_at.ok_or_else(|| ApiError::Internal(anyhow::anyhow!("rotated API key missing expires_at")))?;

  audit::record(
    &mut *tx,
    &access,
    "api_key.rotated",
    id,
    json!({
      "previousKeyId": id,
      "newKeyId": new_id,
      "graceHours": grace_hours,
      "previousKeyExpiresAt": previous_key_expires_at,
      "name": old.name,
      "role": old.role,
      "customRoleId": old.custom_role_id,
      "scopes": old.scopes,
      "projects": old.grants,
    }),
  )
  .await?;

  crate::events::publish(
    &mut *tx,
    access.org_id,
    None,
    crate::events::EventKind::AccessUpdated,
    json!({ "keyId": new_id, "previousKeyId": id }),
  )
  .await?;

  tx.commit().await?;

  let key = load(&state.db, access.org_id, Some(new_id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("API key"))?;
  Ok((
    StatusCode::CREATED,
    Json(KeyRotated {
      key,
      token,
      previous_key_id: id,
      previous_key_expires_at,
    }),
  ))
}

#[cfg(test)]
mod tests {
  use axum::http::Method;

  use super::*;
  use crate::scopes::{Need, Scope, for_route};

  #[test]
  fn grace_hours_defaults_and_enforces_bounds() {
    assert_eq!(validate_grace_hours(None).unwrap(), DEFAULT_ROTATE_GRACE_HOURS);
    assert_eq!(validate_grace_hours(Some(MIN_ROTATE_GRACE_HOURS)).unwrap(), 1);
    assert_eq!(validate_grace_hours(Some(48)).unwrap(), 48);
    assert_eq!(validate_grace_hours(Some(MAX_ROTATE_GRACE_HOURS)).unwrap(), 168);

    for bad in [0, -1, -24, 169, 1_000] {
      let err = validate_grace_hours(Some(bad)).unwrap_err();
      assert!(
        matches!(err, ApiError::Invalid { ref field, .. } if field == "graceHours"),
        "expected invalid graceHours for {bad}, got {err:?}"
      );
    }
  }

  #[test]
  fn rotated_expiry_preserves_original_duration_or_no_expiry() {
    let created = DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let now = DateTime::parse_from_rfc3339("2026-11-20T12:00:00Z")
      .unwrap()
      .with_timezone(&Utc);

    // Non-expiring keys stay non-expiring.
    assert_eq!(rotated_new_expiry(now, created, None), None);

    // Keys with a 30-day lifetime get a fresh 30-day lifetime from `now`.
    let old_exp = created + Duration::days(30);
    assert_eq!(
      rotated_new_expiry(now, created, Some(old_exp)),
      Some(now + Duration::days(30))
    );

    // Keys with a short 6-hour lifetime preserve that 6-hour lifetime.
    let short_exp = created + Duration::hours(6);
    assert_eq!(
      rotated_new_expiry(now, created, Some(short_exp)),
      Some(now + Duration::hours(6))
    );
  }

  #[test]
  fn overlap_expiry_takes_minimum_of_existing_and_grace_window() {
    let now = DateTime::parse_from_rfc3339("2026-12-08T10:00:00Z")
      .unwrap()
      .with_timezone(&Utc);

    // No previous expiry -> expires at `now + grace_hours`.
    assert_eq!(overlap_expires_at(now, None, 24), now + Duration::hours(24));

    // Existing expiry further out than grace window -> shortened to grace window.
    let far_future = now + Duration::days(30);
    assert_eq!(overlap_expires_at(now, Some(far_future), 24), now + Duration::hours(24));

    // Existing expiry sooner than grace window -> never extended past its original expiry.
    let soon = now + Duration::hours(4);
    assert_eq!(overlap_expires_at(now, Some(soon), 24), soon);
  }

  #[test]
  fn rotate_endpoint_has_valid_openapi_title_and_admin_scope() {
    let path = "/api/v1/orgs/{org}/api-keys/{id}/rotate";
    assert_eq!(for_route(&Method::POST, path), Some(Need::Scope(Scope::Admin)));

    let doc = serde_json::to_value(crate::api::openapi()).unwrap();
    let op = &doc["paths"][path]["post"];
    let title = op["summary"].as_str().expect("rotate operation summary");
    assert_eq!(title, "Rotate an API key");
    assert!(title.split_whitespace().count() <= 5);
    assert!(!title.ends_with('.'));
    assert!(op["responses"].get("201").is_some());
  }
}
