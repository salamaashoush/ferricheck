//! SCIM 2.0 provisioning (RFC 7643 resources, RFC 7644 protocol) for one
//! organization, authenticated by a SCIM token the organization's admins
//! issue. Users are memberships: creating one adds a person to the
//! organization (making their account when there is none), `active: false`
//! suspends the membership, and deleting it removes them. Either way out
//! revokes the API keys they made and the agents they connected in the
//! organization, and refuses their sessions here; sessions are not of one
//! organization, so the person stays signed in to the others. Groups are
//! kept as the provider sends them; the organization's group roles turn
//! membership in them into access.
//!
//! Only addresses in a domain the organization has verified are accepted:
//! a token must not be able to provision, rename or lock out an account the
//! organization does not own the address of. A token cannot outrank whoever
//! made it, as an API key cannot: it changes an owner only while its maker
//! is an owner, since rewriting an owner's address would hand the account
//! to whoever reads mail there.

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::network::{Departure, Teller};
use crate::api::orgs::{cut_off, ensure_another_owner, leave};
use crate::api::sso::apply_group_roles;
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::{Client, OrgAccess, bearer};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::{Json, Path, Query};
use crate::limiter::{self, Quota};
use crate::state::AppState;

pub const SCIM_TOKEN_PREFIX: &str = "fcscim";
const SCIM_ORG_QUOTA: Quota = Quota::per_minute("scim", 300);
const SCIM_IP_QUOTA: Quota = Quota::per_minute("scim-ip", 600);
const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const CONTENT_TYPE: &str = "application/scim+json";
const MAX_COUNT: i64 = 200;

// Tokens, managed by the organization's admins through the JSON API. -------

pub fn tokens_router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_tokens, create_token))
    .routes(routes!(revoke_token))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScimToken {
  pub id: Uuid,
  pub name: String,
  pub prefix: String,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScimTokenCreated {
  pub token: ScimToken,
  /// Shown once.
  pub secret: String,
  /// The SCIM base URL to give the identity provider.
  pub base_url: String,
}

/// List SCIM tokens.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/scim-tokens", tag = "scim", params(("org" = String, Path)),
  responses((status = 200, body = Page<ScimToken>)))]
async fn list_tokens(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<ScimToken>>> {
  access.require(OrgAction::SsoManage)?;
  let tokens = sqlx::query_as!(
    ScimToken,
    "SELECT id, name, prefix, created_at, last_used_at FROM scim_tokens
     WHERE org_id = $1 AND revoked_at IS NULL ORDER BY id DESC",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(tokens)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ScimTokenInput {
  pub name: String,
}

/// Create a SCIM token.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/scim-tokens", tag = "scim", params(("org" = String, Path)),
  request_body = ScimTokenInput, responses((status = 201, body = ScimTokenCreated)))]
async fn create_token(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ScimTokenInput>,
) -> ApiResult<(StatusCode, Json<ScimTokenCreated>)> {
  access.require(OrgAction::SsoManage)?;
  let name = required("name", &input.name, 80)?;
  let secret = new_token(SCIM_TOKEN_PREFIX);
  let prefix: String = secret.chars().take(12).collect();
  let mut tx = state.db.begin().await?;
  let token = sqlx::query_as!(
    ScimToken,
    "INSERT INTO scim_tokens (org_id, name, prefix, token_hash, created_by) VALUES ($1, $2, $3, $4, $5)
     RETURNING id, name, prefix, created_at, last_used_at",
    access.org_id,
    name,
    prefix,
    hash_token(&secret),
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "scim_token.created",
    token.id,
    json!({ "name": token.name }),
  )
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(ScimTokenCreated {
      token,
      secret,
      base_url: state.config.link("/scim/v2"),
    }),
  ))
}

/// Revoke a SCIM token.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/scim-tokens/{id}", tag = "scim",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_token(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::SsoManage)?;
  let mut tx = state.db.begin().await?;
  let by_owner = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM memberships m WHERE m.org_id = t.org_id AND m.user_id = t.created_by
                      AND m.role = 'owner' AND m.suspended_at IS NULL) AS "by_owner!"
       FROM scim_tokens t WHERE t.id = $1 AND t.org_id = $2 AND t.revoked_at IS NULL FOR UPDATE OF t"#,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("SCIM token"))?;
  // An owner's token can change owners; taking it away is an owner's to do.
  if by_owner {
    access.require(OrgAction::OwnersManage)?;
  }
  sqlx::query!("UPDATE scim_tokens SET revoked_at = now() WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "scim_token.revoked", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

// The protocol. -------------------------------------------------------------

pub fn router() -> axum::Router<AppState> {
  axum::Router::new()
    .route("/scim/v2/ServiceProviderConfig", get(service_provider_config))
    .route("/scim/v2/ResourceTypes", get(resource_types))
    .route("/scim/v2/Schemas", get(schemas))
    .route("/scim/v2/Users", get(list_users).post(create_user))
    .route(
      "/scim/v2/Users/{id}",
      get(get_user).put(replace_user).patch(patch_user).delete(delete_user),
    )
    .route("/scim/v2/Groups", get(list_groups).post(create_group))
    .route(
      "/scim/v2/Groups/{id}",
      get(get_group)
        .put(replace_group)
        .patch(patch_group)
        .delete(delete_group),
    )
}

/// An error in SCIM's own shape (RFC 7644 section 3.12).
#[derive(Debug)]
pub struct ScimError {
  status: StatusCode,
  scim_type: Option<&'static str>,
  detail: String,
  retry_after: Option<u64>,
}

impl ScimError {
  fn new(status: StatusCode, scim_type: Option<&'static str>, detail: impl Into<String>) -> Self {
    Self {
      status,
      scim_type,
      detail: detail.into(),
      retry_after: None,
    }
  }

  fn rate_limited(retry_after: u64) -> Self {
    Self {
      status: StatusCode::TOO_MANY_REQUESTS,
      scim_type: None,
      detail: format!("rate limit exceeded; retry after {retry_after} s"),
      retry_after: Some(retry_after),
    }
  }

  fn invalid(detail: impl Into<String>) -> Self {
    Self::new(StatusCode::BAD_REQUEST, Some("invalidValue"), detail)
  }

  fn not_found(what: &str) -> Self {
    Self::new(StatusCode::NOT_FOUND, None, format!("{what} not found"))
  }
}

impl From<ApiError> for ScimError {
  fn from(error: ApiError) -> Self {
    match error {
      ApiError::Conflict(detail) => Self::new(StatusCode::CONFLICT, Some("uniqueness"), detail),
      ApiError::ConflictOn { message, .. } => Self::new(StatusCode::CONFLICT, None, message),
      ApiError::NotFound(what) => Self::not_found(what),
      ApiError::BadRequest(detail) | ApiError::Unprocessable(detail) | ApiError::Invalid { message: detail, .. } => {
        Self::invalid(detail)
      },
      ApiError::Unauthenticated => Self::new(StatusCode::UNAUTHORIZED, None, "a valid SCIM token is required"),
      ApiError::Forbidden(detail) => Self::new(StatusCode::FORBIDDEN, None, detail),
      ApiError::PaymentRequired { message, .. } => Self::new(StatusCode::PAYMENT_REQUIRED, None, message),
      ApiError::RateLimited(retry_after) => Self::rate_limited(retry_after),
      ApiError::Internal(error) => {
        tracing::error!(error = ?error, "SCIM request failed");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, None, "internal error")
      },
      other => Self::new(StatusCode::BAD_REQUEST, None, other.to_string()),
    }
  }
}

impl From<sqlx::Error> for ScimError {
  fn from(error: sqlx::Error) -> Self {
    ApiError::from(error).into()
  }
}

impl From<anyhow::Error> for ScimError {
  fn from(error: anyhow::Error) -> Self {
    ApiError::Internal(error).into()
  }
}

impl IntoResponse for ScimError {
  fn into_response(self) -> Response {
    let mut body =
      json!({ "schemas": [ERROR_SCHEMA], "status": self.status.as_u16().to_string(), "detail": self.detail });
    if let Some(scim_type) = self.scim_type {
      body["scimType"] = Value::from(scim_type);
    }
    let mut response = respond(self.status, body);
    if let Some(retry_after) = self.retry_after {
      response
        .headers_mut()
        .insert(header::RETRY_AFTER, http::HeaderValue::from(retry_after));
    }
    response
  }
}

type ScimResult<T> = Result<T, ScimError>;

fn respond(status: StatusCode, body: Value) -> Response {
  (status, [(header::CONTENT_TYPE, CONTENT_TYPE)], Json(body)).into_response()
}

/// The organization a SCIM token belongs to.
pub struct Scim {
  org: Uuid,
  token: Uuid,
  /// Whoever made the token is an owner of the organization now.
  by_owner: bool,
  client: Client,
}

impl FromRequestParts<AppState> for Scim {
  type Rejection = ScimError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    #[derive(sqlx::FromRow)]
    struct TokenRow {
      id: Uuid,
      org_id: Uuid,
      last_used_at: Option<DateTime<Utc>>,
      by_owner: bool,
    }

    let client = Client::of(parts, state);
    let ip_key = format!("scim-ip:{}", limiter::address(client.ip));
    let ip_decision = limiter::take(&state.db, &[(ip_key, SCIM_IP_QUOTA)]).await?;
    if !ip_decision.allowed {
      let retry_after = ip_decision.retry_after;
      if let Some(slot) = parts.extensions.get::<limiter::Slot>() {
        slot.fill(ip_decision);
      }
      return Err(ScimError::rate_limited(retry_after));
    }
    let unauthenticated = || ScimError::from(ApiError::Unauthenticated);
    let Some(token) = bearer(parts).filter(|token| token.starts_with(SCIM_TOKEN_PREFIX)) else {
      return Err(unauthenticated());
    };
    // Static SQL with bound token hash; joins organizations to refuse tokens
    // belonging to organizations pending deletion (`deletion_requested_at IS NOT NULL`).
    let row: Option<TokenRow> = sqlx::query_as(
      "SELECT t.id, t.org_id, t.last_used_at,
              EXISTS (SELECT 1 FROM memberships m WHERE m.org_id = t.org_id AND m.user_id = t.created_by
                      AND m.role = 'owner' AND m.suspended_at IS NULL) AS by_owner
       FROM scim_tokens t
       JOIN organizations o ON o.id = t.org_id AND o.deletion_requested_at IS NULL
       WHERE t.token_hash = $1 AND t.revoked_at IS NULL",
    )
    .bind(hash_token(token))
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
      return Err(unauthenticated());
    };
    let decision = limiter::take(&state.db, &[(format!("scim:{}", row.org_id), SCIM_ORG_QUOTA)]).await?;
    let allowed = decision.allowed;
    let retry_after = decision.retry_after;
    if let Some(slot) = parts.extensions.get::<limiter::Slot>() {
      slot.fill(decision);
    }
    if !allowed {
      return Err(ScimError::rate_limited(retry_after));
    }
    if row
      .last_used_at
      .is_none_or(|at| Utc::now() - at > chrono::Duration::minutes(5))
    {
      let db = state.db.clone();
      let id = row.id;
      tokio::spawn(async move {
        let _ = sqlx::query!("UPDATE scim_tokens SET last_used_at = now() WHERE id = $1", id)
          .execute(&db)
          .await;
      });
    }
    let scim = Self {
      org: row.org_id,
      token: row.id,
      by_owner: row.by_owner,
      client,
    };
    if !crate::network::admits(state, scim.org, scim.client.ip).await? {
      let refusal = crate::network::refuse(
        state,
        scim.org,
        scim.client.ip,
        scim.actor(),
        parts
          .extensions
          .get::<axum::extract::MatchedPath>()
          .map(axum::extract::MatchedPath::as_str),
        parts.method.as_str(),
      )
      .await?;
      return Err(refusal.into());
    }
    Ok(scim)
  }
}

impl Scim {
  fn actor(&self) -> audit::Actor<'_> {
    audit::Actor {
      user: None,
      key: None,
      method: "scim",
      client: Some(&self.client),
    }
  }

  /// Refuses a change to a member the token may not touch: one whose
  /// address is outside the organization's verified domains, or an owner
  /// when the token's maker is not one.
  async fn may_change(&self, conn: &mut PgConnection, role: &str, email: &str) -> ScimResult<()> {
    owned_address(conn, self.org, email).await?;
    if role == Role::Owner.as_str() && !self.by_owner {
      return Err(ScimError::new(
        StatusCode::FORBIDDEN,
        None,
        "only a SCIM token an owner made can change an owner",
      ));
    }
    Ok(())
  }
}

async fn service_provider_config(_scim: Scim) -> Response {
  respond(
    StatusCode::OK,
    json!({
      "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
      "patch": { "supported": true },
      "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
      "filter": { "supported": true, "maxResults": MAX_COUNT },
      "changePassword": { "supported": false },
      "sort": { "supported": false },
      "etag": { "supported": false },
      "authenticationSchemes": [{
        "type": "oauthbearertoken",
        "name": "Bearer token",
        "description": "A SCIM token from the organization's settings",
        "primary": true
      }],
    }),
  )
}

async fn resource_types(_scim: Scim) -> Response {
  respond(
    StatusCode::OK,
    json!({
      "schemas": [LIST_SCHEMA],
      "totalResults": 2,
      "Resources": [
        { "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "User", "name": "User",
          "endpoint": "/Users", "schema": USER_SCHEMA },
        { "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "Group", "name": "Group",
          "endpoint": "/Groups", "schema": GROUP_SCHEMA },
      ],
    }),
  )
}

async fn schemas(_scim: Scim) -> Response {
  let attribute = |name: &str, kind: &str, required: bool| {
    json!({ "name": name, "type": kind, "multiValued": false, "required": required, "mutability": "readWrite",
            "returned": "default", "uniqueness": if name == "userName" { "server" } else { "none" } })
  };
  respond(
    StatusCode::OK,
    json!({
      "schemas": [LIST_SCHEMA],
      "totalResults": 2,
      "Resources": [
        { "id": USER_SCHEMA, "name": "User", "attributes": [
            attribute("userName", "string", true), attribute("displayName", "string", false),
            attribute("active", "boolean", false), attribute("externalId", "string", false) ] },
        { "id": GROUP_SCHEMA, "name": "Group", "attributes": [
            attribute("displayName", "string", true), attribute("externalId", "string", false) ] },
      ],
    }),
  )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
  filter: Option<String>,
  start_index: Option<i64>,
  count: Option<i64>,
}

impl ListQuery {
  /// SCIM counts from 1.
  fn offset(&self) -> i64 {
    self.start_index.unwrap_or(1).max(1) - 1
  }

  fn limit(&self) -> i64 {
    self.count.unwrap_or(100).clamp(0, MAX_COUNT)
  }
}

/// `attribute eq "value"`, the one filter identity providers send.
fn parse_filter(filter: &str, allowed: &[&str]) -> ScimResult<(String, String)> {
  let invalid = || {
    ScimError::new(
      StatusCode::BAD_REQUEST,
      Some("invalidFilter"),
      format!("unsupported filter {filter}"),
    )
  };
  let mut parts = filter.trim().splitn(3, ' ');
  let (Some(attribute), Some(op), Some(value)) = (parts.next(), parts.next(), parts.next()) else {
    return Err(invalid());
  };
  if !op.eq_ignore_ascii_case("eq") {
    return Err(invalid());
  }
  let attribute = allowed
    .iter()
    .find(|name| name.eq_ignore_ascii_case(attribute))
    .ok_or_else(invalid)?;
  let value = value
    .trim()
    .strip_prefix('"')
    .and_then(|rest| rest.strip_suffix('"'))
    .ok_or_else(invalid)?
    .replace("\\\"", "\"");
  Ok(((*attribute).to_owned(), value))
}

fn list(resources: Vec<Value>, total: i64, query: &ListQuery) -> Response {
  respond(
    StatusCode::OK,
    json!({
      "schemas": [LIST_SCHEMA],
      "totalResults": total,
      "startIndex": query.offset() + 1,
      "itemsPerPage": resources.len(),
      "Resources": Value::Array(resources),
    }),
  )
}

// Users. --------------------------------------------------------------------

struct UserRow {
  id: Uuid,
  email: String,
  name: String,
  external_id: Option<String>,
  suspended: bool,
  created_at: DateTime<Utc>,
  groups: Value,
}

fn user_resource(state: &AppState, row: &UserRow) -> Value {
  json!({
    "schemas": [USER_SCHEMA],
    "id": row.id,
    "externalId": row.external_id,
    "userName": row.email,
    "displayName": row.name,
    "name": { "formatted": row.name },
    "emails": [{ "value": row.email, "primary": true, "type": "work" }],
    "active": !row.suspended,
    "groups": row.groups,
    "meta": {
      "resourceType": "User",
      "created": row.created_at,
      "location": state.config.link(&format!("/scim/v2/Users/{}", row.id)),
    },
  })
}

async fn fetch_users(
  conn: &mut PgConnection,
  org: Uuid,
  id: Option<Uuid>,
  filter: Option<(&str, &str)>,
  offset: i64,
  limit: i64,
) -> sqlx::Result<(Vec<UserRow>, i64)> {
  let (attribute, value) = filter.unzip();
  let rows = sqlx::query_as!(
    UserRow,
    r#"SELECT u.id, u.email::text AS "email!", u.name, m.scim_external_id AS external_id,
              m.suspended_at IS NOT NULL AS "suspended!", m.created_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('value', g.id, 'display', g.display_name) ORDER BY g.display_name)
                        FROM scim_groups g JOIN scim_group_members gm ON gm.group_id = g.id
                        WHERE g.org_id = m.org_id AND gm.user_id = u.id), '[]') AS "groups!"
       FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND ($2::uuid IS NULL OR u.id = $2)
         AND ($3::text IS NULL
              OR ($3 IN ('userName', 'emails.value') AND u.email = $4::text::citext)
              OR ($3 = 'externalId' AND m.scim_external_id = $4))
       ORDER BY m.created_at, u.id OFFSET $5 LIMIT $6"#,
    org,
    id,
    attribute,
    value,
    offset,
    limit,
  )
  .fetch_all(&mut *conn)
  .await?;
  let total = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND ($2::uuid IS NULL OR u.id = $2)
         AND ($3::text IS NULL
              OR ($3 IN ('userName', 'emails.value') AND u.email = $4::text::citext)
              OR ($3 = 'externalId' AND m.scim_external_id = $4))"#,
    org,
    id,
    attribute,
    value,
  )
  .fetch_one(&mut *conn)
  .await?;
  Ok((rows, total))
}

async fn load_user(conn: &mut PgConnection, state: &AppState, org: Uuid, id: Uuid) -> ScimResult<Value> {
  let (mut rows, _) = fetch_users(conn, org, Some(id), None, 0, 1).await?;
  let row = rows.pop().ok_or_else(|| ScimError::not_found("user"))?;
  Ok(user_resource(state, &row))
}

async fn list_users(State(state): State<AppState>, scim: Scim, Query(query): Query<ListQuery>) -> ScimResult<Response> {
  let filter = query
    .filter
    .as_deref()
    .map(|filter| parse_filter(filter, &["userName", "emails.value", "externalId"]))
    .transpose()?;
  let mut conn = state.db.acquire().await?;
  let (rows, total) = fetch_users(
    &mut conn,
    scim.org,
    None,
    filter.as_ref().map(|(a, v)| (a.as_str(), v.as_str())),
    query.offset(),
    query.limit(),
  )
  .await?;
  Ok(list(
    rows.into_iter().map(|row| user_resource(&state, &row)).collect(),
    total,
    &query,
  ))
}

async fn get_user(State(state): State<AppState>, scim: Scim, Path(id): Path<Uuid>) -> ScimResult<Response> {
  let mut conn = state.db.acquire().await?;
  Ok(scim_ok(load_user(&mut conn, &state, scim.org, id).await?))
}

fn scim_ok(body: Value) -> Response {
  respond(StatusCode::OK, body)
}

/// What a User resource asks for, read leniently: providers differ in
/// which of the name fields they send.
#[derive(Debug, Default)]
struct UserFields {
  email: Option<String>,
  name: Option<String>,
  external_id: ExternalId,
  active: Option<bool>,
}

/// The provider's own id for a person: left as it is, or set (to nothing
/// when the provider clears it).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum ExternalId {
  #[default]
  Keep,
  Set(Option<String>),
}

fn user_fields(body: &Value) -> ScimResult<UserFields> {
  let email = body["userName"]
    .as_str()
    .or_else(|| {
      body["emails"]
        .as_array()
        .and_then(|emails| emails.iter().find(|e| e["primary"] == true).or_else(|| emails.first()))
        .and_then(|email| email["value"].as_str())
    })
    .map(|email| email.trim().to_lowercase());
  let name = body["displayName"]
    .as_str()
    .or_else(|| body["name"]["formatted"].as_str())
    .map(str::to_owned)
    .or_else(|| {
      let given = body["name"]["givenName"].as_str().unwrap_or_default();
      let family = body["name"]["familyName"].as_str().unwrap_or_default();
      let joined = format!("{given} {family}").trim().to_owned();
      (!joined.is_empty()).then_some(joined)
    });
  let external_id = match body.get("externalId") {
    None => ExternalId::Keep,
    Some(Value::Null) => ExternalId::Set(None),
    Some(value) => ExternalId::Set(Some(
      value
        .as_str()
        .ok_or_else(|| ScimError::invalid("externalId is a string"))?
        .to_owned(),
    )),
  };
  let active = body.get("active").map(boolean).transpose()?;
  Ok(UserFields {
    email,
    name,
    external_id,
    active,
  })
}

/// Booleans as JSON booleans, or as the strings some providers send.
fn boolean(value: &Value) -> ScimResult<bool> {
  match value {
    Value::Bool(b) => Ok(*b),
    Value::String(s) if s.eq_ignore_ascii_case("true") => Ok(true),
    Value::String(s) if s.eq_ignore_ascii_case("false") => Ok(false),
    _ => Err(ScimError::invalid("active is a boolean")),
  }
}

/// Refuses an address outside the organization's verified domains.
async fn owned_address(conn: &mut PgConnection, org: Uuid, email: &str) -> ScimResult<()> {
  let valid = email.parse::<lettre::Address>().is_ok();
  let domain = email.rsplit_once('@').map_or_default(|(_, domain)| domain);
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM org_domains WHERE org_id = $1 AND domain = $2 AND verified_at IS NOT NULL) AS "e!""#,
    org,
    domain
  )
  .fetch_one(&mut *conn)
  .await?;
  if valid && owned {
    Ok(())
  } else {
    Err(ScimError::invalid(format!(
      "{email} is not in a domain this organization has verified"
    )))
  }
}

async fn create_user(State(state): State<AppState>, scim: Scim, Json(body): Json<Value>) -> ScimResult<Response> {
  let fields = user_fields(&body)?;
  let email = fields
    .email
    .clone()
    .ok_or_else(|| ScimError::invalid("userName is required"))?;
  let mut tx = state.db.begin().await?;
  owned_address(&mut tx, scim.org, &email).await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", scim.org)
    .fetch_one(&mut *tx)
    .await?;
  let existing = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", email)
    .fetch_optional(&mut *tx)
    .await?;
  let user = if let Some(user) = existing {
    let member = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM memberships WHERE org_id = $1 AND user_id = $2) AS "e!""#,
      scim.org,
      user
    )
    .fetch_one(&mut *tx)
    .await?;
    if member {
      return Err(ScimError::new(
        StatusCode::CONFLICT,
        Some("uniqueness"),
        format!("{email} is already a member"),
      ));
    }
    crate::api::orgs::ensure_member_capacity(&state, &mut tx, scim.org, false).await?;
    crate::api::auth::claim_unproven(&mut tx, user, scim.actor()).await?;
    user
  } else {
    crate::api::orgs::ensure_member_capacity(&state, &mut tx, scim.org, false).await?;
    let name = fields
      .name
      .clone()
      .filter(|name| !name.trim().is_empty())
      .unwrap_or_else(|| email.split('@').next().unwrap_or_default().to_owned());
    sqlx::query_scalar!(
      "INSERT INTO users (email, name, email_verified_at) VALUES ($1, $2, now()) RETURNING id",
      email,
      name.trim().chars().take(100).collect::<String>(),
    )
    .fetch_one(&mut *tx)
    .await?
  };
  let default_role = sqlx::query_scalar!("SELECT default_role FROM sso_connections WHERE org_id = $1", scim.org)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_else(|| Role::Member.as_str().to_owned());
  sqlx::query!(
    "INSERT INTO memberships (org_id, user_id, role, scim_external_id, suspended_at)
     VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN NULL ELSE now() END)",
    scim.org,
    user,
    default_role,
    match &fields.external_id {
      ExternalId::Set(id) => id.clone(),
      ExternalId::Keep => None,
    },
    fields.active.unwrap_or(true),
  )
  .execute(&mut *tx)
  .await?;
  apply_group_roles(&mut tx, scim.org, user, None).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.user_created",
    &email,
    json!({ "userId": user, "scimToken": scim.token }),
  )
  .await?;
  let resource = load_user(&mut tx, &state, scim.org, user).await?;
  tx.commit().await?;
  Ok(respond(StatusCode::CREATED, resource))
}

/// Applies changes to a provisioned member, suspending or removing access
/// as `active` says.
async fn update_user(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  scim: &Scim,
  user: Uuid,
  fields: UserFields,
) -> ScimResult<()> {
  if fields.active == Some(true) {
    sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", scim.org)
      .fetch_one(&mut **tx)
      .await?;
  } else {
    crate::api::orgs::lock_org(tx, scim.org).await?;
  }
  let membership = sqlx::query!(
    r#"SELECT m.suspended_at IS NOT NULL AS "suspended!", m.role, u.email::text AS "email!"
       FROM memberships m JOIN users u ON u.id = m.user_id WHERE m.org_id = $1 AND m.user_id = $2 FOR UPDATE OF m"#,
    scim.org,
    user
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ScimError::not_found("user"))?;
  scim.may_change(tx, &membership.role, &membership.email).await?;
  if let Some(email) = &fields.email
    && *email != membership.email
  {
    owned_address(tx, scim.org, email).await?;
    sqlx::query!("UPDATE users SET email = $2 WHERE id = $1", user, email)
      .execute(&mut **tx)
      .await?;
  }
  if let Some(name) = fields.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
    sqlx::query!(
      "UPDATE users SET name = $2 WHERE id = $1",
      user,
      name.chars().take(100).collect::<String>()
    )
    .execute(&mut **tx)
    .await?;
  }
  if let ExternalId::Set(external_id) = fields.external_id {
    sqlx::query!(
      "UPDATE memberships SET scim_external_id = $3 WHERE org_id = $1 AND user_id = $2",
      scim.org,
      user,
      external_id
    )
    .execute(&mut **tx)
    .await?;
  }
  match fields.active {
    Some(false) if !membership.suspended => {
      if membership.role == Role::Owner.as_str() {
        ensure_another_owner(tx, Teller::of(state), scim.org, user, Departure::ByOther).await?;
      }
      sqlx::query!(
        "UPDATE memberships SET suspended_at = now() WHERE org_id = $1 AND user_id = $2",
        scim.org,
        user
      )
      .execute(&mut **tx)
      .await?;
      cut_off(tx, scim.org, user).await?;
      audit::write(
        &mut **tx,
        audit::Scope::Org(scim.org),
        scim.actor(),
        "scim.user_deactivated",
        &membership.email,
        json!({ "userId": user, "scimToken": scim.token }),
      )
      .await?;
    },
    Some(true) if membership.suspended => {
      crate::api::orgs::ensure_member_capacity(state, tx, scim.org, false).await?;
      sqlx::query!(
        "UPDATE memberships SET suspended_at = NULL WHERE org_id = $1 AND user_id = $2",
        scim.org,
        user
      )
      .execute(&mut **tx)
      .await?;
      audit::write(
        &mut **tx,
        audit::Scope::Org(scim.org),
        scim.actor(),
        "scim.user_reactivated",
        &membership.email,
        json!({ "userId": user, "scimToken": scim.token }),
      )
      .await?;
    },
    _ => {},
  }
  Ok(())
}

async fn replace_user(
  State(state): State<AppState>,
  scim: Scim,
  Path(id): Path<Uuid>,
  Json(body): Json<Value>,
) -> ScimResult<Response> {
  let mut fields = user_fields(&body)?;
  // A replacement without `active` leaves the person active.
  fields.active = Some(fields.active.unwrap_or(true));
  if fields.external_id == ExternalId::Keep {
    fields.external_id = ExternalId::Set(None);
  }
  let mut tx = state.db.begin().await?;
  update_user(&state, &mut tx, &scim, id, fields).await?;
  let resource = load_user(&mut tx, &state, scim.org, id).await?;
  tx.commit().await?;
  Ok(scim_ok(resource))
}

#[derive(Debug, Deserialize)]
struct PatchRequest {
  #[serde(default)]
  schemas: Vec<String>,
  #[serde(rename = "Operations", alias = "operations")]
  operations: Vec<PatchOperation>,
}

#[derive(Debug, Deserialize)]
struct PatchOperation {
  op: String,
  path: Option<String>,
  value: Option<Value>,
}

fn check_patch(request: &PatchRequest) -> ScimResult<()> {
  if !request.schemas.is_empty() && !request.schemas.iter().any(|s| s == PATCH_SCHEMA) {
    return Err(ScimError::invalid("a PATCH request carries the PatchOp schema"));
  }
  Ok(())
}

async fn patch_user(
  State(state): State<AppState>,
  scim: Scim,
  Path(id): Path<Uuid>,
  Json(request): Json<PatchRequest>,
) -> ScimResult<Response> {
  check_patch(&request)?;
  let mut fields = UserFields::default();
  for operation in &request.operations {
    let op = operation.op.to_ascii_lowercase();
    if op != "replace" && op != "add" {
      return Err(ScimError::invalid(format!(
        "users take add and replace, not {}",
        operation.op
      )));
    }
    let value = operation.value.clone().unwrap_or(Value::Null);
    // Without a path the value is a partial resource.
    let body = match operation.path.as_deref() {
      None => value,
      Some(path) => {
        let key = match path {
          p if p.eq_ignore_ascii_case("active") => "active",
          p if p.eq_ignore_ascii_case("userName") => "userName",
          p if p.eq_ignore_ascii_case("displayName") => "displayName",
          p if p.eq_ignore_ascii_case("externalId") => "externalId",
          p if p.eq_ignore_ascii_case("name.formatted") => "displayName",
          p if p.eq_ignore_ascii_case("name.givenName") || p.eq_ignore_ascii_case("name.familyName") => continue,
          p if p.to_ascii_lowercase().starts_with("emails") => "emailsValue",
          other => {
            return Err(ScimError::new(
              StatusCode::BAD_REQUEST,
              Some("noTarget"),
              format!("unsupported path {other}"),
            ));
          },
        };
        match key {
          "emailsValue" => json!({ "emails": [{ "value": value.as_str().unwrap_or_default(), "primary": true }] }),
          key => json!({ key: value }),
        }
      },
    };
    let found = user_fields(&body)?;
    fields.email = found.email.or(fields.email);
    fields.name = found.name.or(fields.name);
    if found.external_id != ExternalId::Keep {
      fields.external_id = found.external_id;
    }
    fields.active = found.active.or(fields.active);
  }
  let mut tx = state.db.begin().await?;
  update_user(&state, &mut tx, &scim, id, fields).await?;
  let resource = load_user(&mut tx, &state, scim.org, id).await?;
  tx.commit().await?;
  Ok(scim_ok(resource))
}

async fn delete_user(State(state): State<AppState>, scim: Scim, Path(id): Path<Uuid>) -> ScimResult<Response> {
  let mut tx = state.db.begin().await?;
  crate::api::orgs::lock_org(&mut tx, scim.org).await?;
  let membership = sqlx::query!(
    r#"SELECT m.role, u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND m.user_id = $2 FOR UPDATE OF m"#,
    scim.org,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ScimError::not_found("user"))?;
  scim.may_change(&mut tx, &membership.role, &membership.email).await?;
  if membership.role == Role::Owner.as_str() {
    ensure_another_owner(&mut tx, Teller::of(&state), scim.org, id, Departure::ByOther).await?;
  }
  leave(&mut tx, scim.org, id).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.user_deleted",
    &membership.email,
    json!({ "userId": id, "scimToken": scim.token }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT.into_response())
}

// Groups. -------------------------------------------------------------------

struct GroupRow {
  id: Uuid,
  display_name: String,
  external_id: Option<String>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  members: Value,
}

fn group_resource(state: &AppState, row: &GroupRow) -> Value {
  json!({
    "schemas": [GROUP_SCHEMA],
    "id": row.id,
    "externalId": row.external_id,
    "displayName": row.display_name,
    "members": row.members,
    "meta": {
      "resourceType": "Group",
      "created": row.created_at,
      "lastModified": row.updated_at,
      "location": state.config.link(&format!("/scim/v2/Groups/{}", row.id)),
    },
  })
}

async fn fetch_groups(
  conn: &mut PgConnection,
  org: Uuid,
  id: Option<Uuid>,
  filter: Option<(&str, &str)>,
  offset: i64,
  limit: i64,
) -> sqlx::Result<(Vec<GroupRow>, i64)> {
  let (attribute, value) = filter.unzip();
  let rows = sqlx::query_as!(
    GroupRow,
    r#"SELECT g.id, g.display_name, g.external_id, g.created_at, g.updated_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('value', u.id, 'display', u.email::text) ORDER BY u.email)
                        FROM scim_group_members gm JOIN users u ON u.id = gm.user_id WHERE gm.group_id = g.id), '[]') AS "members!"
       FROM scim_groups g
       WHERE g.org_id = $1 AND ($2::uuid IS NULL OR g.id = $2)
         AND ($3::text IS NULL OR ($3 = 'displayName' AND g.display_name = $4) OR ($3 = 'externalId' AND g.external_id = $4))
       ORDER BY g.display_name OFFSET $5 LIMIT $6"#,
    org,
    id,
    attribute,
    value,
    offset,
    limit,
  )
  .fetch_all(&mut *conn)
  .await?;
  let total = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM scim_groups g
       WHERE g.org_id = $1 AND ($2::uuid IS NULL OR g.id = $2)
         AND ($3::text IS NULL OR ($3 = 'displayName' AND g.display_name = $4) OR ($3 = 'externalId' AND g.external_id = $4))"#,
    org,
    id,
    attribute,
    value,
  )
  .fetch_one(&mut *conn)
  .await?;
  Ok((rows, total))
}

async fn load_group(conn: &mut PgConnection, state: &AppState, org: Uuid, id: Uuid) -> ScimResult<Value> {
  let (mut rows, _) = fetch_groups(conn, org, Some(id), None, 0, 1).await?;
  let row = rows.pop().ok_or_else(|| ScimError::not_found("group"))?;
  Ok(group_resource(state, &row))
}

async fn list_groups(
  State(state): State<AppState>,
  scim: Scim,
  Query(query): Query<ListQuery>,
) -> ScimResult<Response> {
  let filter = query
    .filter
    .as_deref()
    .map(|filter| parse_filter(filter, &["displayName", "externalId"]))
    .transpose()?;
  let mut conn = state.db.acquire().await?;
  let (rows, total) = fetch_groups(
    &mut conn,
    scim.org,
    None,
    filter.as_ref().map(|(a, v)| (a.as_str(), v.as_str())),
    query.offset(),
    query.limit(),
  )
  .await?;
  Ok(list(
    rows.into_iter().map(|row| group_resource(&state, &row)).collect(),
    total,
    &query,
  ))
}

async fn get_group(State(state): State<AppState>, scim: Scim, Path(id): Path<Uuid>) -> ScimResult<Response> {
  let mut conn = state.db.acquire().await?;
  Ok(scim_ok(load_group(&mut conn, &state, scim.org, id).await?))
}

fn member_ids(value: &Value) -> ScimResult<Vec<Uuid>> {
  let members = match value {
    Value::Array(members) => members.as_slice(),
    Value::Null => &[],
    single => std::slice::from_ref(single),
  };
  members
    .iter()
    .map(|member| {
      member["value"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| ScimError::invalid("a member is { \"value\": \"<user id>\" }"))
    })
    .collect()
}

/// Adds members of the organization to a group; ids of anyone else are
/// skipped, so a provider pushing a group before its users does not fail.
async fn add_members(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  group: Uuid,
  users: &[Uuid],
) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    "INSERT INTO scim_group_members (group_id, user_id)
     SELECT $2, m.user_id FROM memberships m WHERE m.org_id = $1 AND m.user_id = ANY($3)
     ON CONFLICT DO NOTHING RETURNING user_id",
    org,
    group,
    users
  )
  .fetch_all(&mut **tx)
  .await
}

async fn remove_members(
  tx: &mut Transaction<'_, Postgres>,
  group: Uuid,
  users: Option<&[Uuid]>,
) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    "DELETE FROM scim_group_members WHERE group_id = $1 AND ($2::uuid[] IS NULL OR user_id = ANY($2)) RETURNING user_id",
    group,
    users
  )
  .fetch_all(&mut **tx)
  .await
}

/// Recomputes access for everyone a group change touched. What the group
/// holds in projects changed for each of them whatever their role became,
/// so open streams hear of it once for the lot.
async fn resync(tx: &mut Transaction<'_, Postgres>, org: Uuid, users: &[Uuid]) -> ApiResult<()> {
  let mut seen = std::collections::BTreeSet::new();
  for user in users {
    if seen.insert(*user) {
      apply_group_roles(tx, org, *user, None).await?;
    }
  }
  if !seen.is_empty() {
    crate::events::publish(
      &mut **tx,
      org,
      None,
      EventKind::AccessUpdated,
      json!({ "users": seen.len() }),
    )
    .await?;
  }
  Ok(())
}

async fn group_members(tx: &mut Transaction<'_, Postgres>, group: Uuid) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!("SELECT user_id FROM scim_group_members WHERE group_id = $1", group)
    .fetch_all(&mut **tx)
    .await
}

fn display_name(body: &Value) -> ScimResult<String> {
  let name = body["displayName"]
    .as_str()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .ok_or_else(|| ScimError::invalid("displayName is required"))?;
  if name.chars().count() > 256 {
    return Err(ScimError::invalid("displayName is at most 256 characters"));
  }
  Ok(name.to_owned())
}

async fn create_group(State(state): State<AppState>, scim: Scim, Json(body): Json<Value>) -> ScimResult<Response> {
  let name = display_name(&body)?;
  let members = member_ids(&body["members"])?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO scim_groups (org_id, display_name, external_id) VALUES ($1, $2, $3) RETURNING id",
    scim.org,
    name,
    body["externalId"].as_str(),
  )
  .fetch_one(&mut *tx)
  .await?;
  let added = add_members(&mut tx, scim.org, id, &members).await?;
  resync(&mut tx, scim.org, &added).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.group_created",
    &name,
    json!({ "groupId": id, "members": added.len(), "scimToken": scim.token }),
  )
  .await?;
  let resource = load_group(&mut tx, &state, scim.org, id).await?;
  tx.commit().await?;
  Ok(respond(StatusCode::CREATED, resource))
}

async fn owned_group(tx: &mut Transaction<'_, Postgres>, org: Uuid, id: Uuid) -> ScimResult<String> {
  sqlx::query_scalar!(
    "SELECT display_name FROM scim_groups WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    org
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ScimError::not_found("group"))
}

async fn replace_group(
  State(state): State<AppState>,
  scim: Scim,
  Path(id): Path<Uuid>,
  Json(body): Json<Value>,
) -> ScimResult<Response> {
  let name = display_name(&body)?;
  let members = member_ids(&body["members"])?;
  let mut tx = state.db.begin().await?;
  owned_group(&mut tx, scim.org, id).await?;
  sqlx::query!(
    "UPDATE scim_groups SET display_name = $2, external_id = $3, updated_at = now() WHERE id = $1",
    id,
    name,
    body["externalId"].as_str(),
  )
  .execute(&mut *tx)
  .await?;
  let mut touched = remove_members(&mut tx, id, None).await?;
  touched.extend(add_members(&mut tx, scim.org, id, &members).await?);
  resync(&mut tx, scim.org, &touched).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.group_replaced",
    &name,
    json!({ "groupId": id, "scimToken": scim.token }),
  )
  .await?;
  let resource = load_group(&mut tx, &state, scim.org, id).await?;
  tx.commit().await?;
  Ok(scim_ok(resource))
}

/// `members[value eq "<id>"]`, the path a single removal names.
fn member_in_path(path: &str) -> Option<Uuid> {
  let inner = path.strip_prefix("members[")?.strip_suffix(']')?;
  let (_, value) = parse_filter(inner, &["value"]).ok()?;
  value.parse().ok()
}

async fn patch_group(
  State(state): State<AppState>,
  scim: Scim,
  Path(id): Path<Uuid>,
  Json(request): Json<PatchRequest>,
) -> ScimResult<Response> {
  check_patch(&request)?;
  let mut tx = state.db.begin().await?;
  let mut name = owned_group(&mut tx, scim.org, id).await?;
  let mut touched = Vec::new();
  for operation in &request.operations {
    let op = operation.op.to_ascii_lowercase();
    let value = operation.value.clone().unwrap_or(Value::Null);
    let path = operation.path.as_deref().map(str::trim);
    match (op.as_str(), path) {
      ("add", Some(p)) if p.eq_ignore_ascii_case("members") => {
        touched.extend(add_members(&mut tx, scim.org, id, &member_ids(&value)?).await?);
      },
      ("remove", Some(p)) if p.eq_ignore_ascii_case("members") => {
        let ids = member_ids(&value)?;
        let only = (!ids.is_empty()).then_some(ids.as_slice());
        touched.extend(remove_members(&mut tx, id, only).await?);
      },
      ("remove", Some(p)) if member_in_path(p).is_some() => {
        let member = member_in_path(p).into_iter().collect::<Vec<_>>();
        touched.extend(remove_members(&mut tx, id, Some(&member)).await?);
      },
      ("replace", Some(p)) if p.eq_ignore_ascii_case("members") => {
        touched.extend(remove_members(&mut tx, id, None).await?);
        touched.extend(add_members(&mut tx, scim.org, id, &member_ids(&value)?).await?);
      },
      ("replace", Some(p)) if p.eq_ignore_ascii_case("displayName") => {
        name = display_name(&json!({ "displayName": value }))?;
        touched.extend(group_members(&mut tx, id).await?);
      },
      ("replace", Some(p)) if p.eq_ignore_ascii_case("externalId") => {
        sqlx::query!(
          "UPDATE scim_groups SET external_id = $2 WHERE id = $1",
          id,
          value.as_str()
        )
        .execute(&mut *tx)
        .await?;
      },
      ("replace" | "add", None) => {
        if value.get("displayName").is_some() {
          name = display_name(&value)?;
          touched.extend(group_members(&mut tx, id).await?);
        }
        if let Some(members) = value.get("members") {
          if op == "replace" {
            touched.extend(remove_members(&mut tx, id, None).await?);
          }
          touched.extend(add_members(&mut tx, scim.org, id, &member_ids(members)?).await?);
        }
        if let Some(external) = value.get("externalId") {
          sqlx::query!(
            "UPDATE scim_groups SET external_id = $2 WHERE id = $1",
            id,
            external.as_str()
          )
          .execute(&mut *tx)
          .await?;
        }
      },
      _ => {
        return Err(ScimError::new(
          StatusCode::BAD_REQUEST,
          Some("noTarget"),
          format!("unsupported operation {} {}", operation.op, path.unwrap_or("")),
        ));
      },
    }
  }
  sqlx::query!(
    "UPDATE scim_groups SET display_name = $2, updated_at = now() WHERE id = $1",
    id,
    name
  )
  .execute(&mut *tx)
  .await?;
  resync(&mut tx, scim.org, &touched).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.group_updated",
    &name,
    json!({ "groupId": id, "scimToken": scim.token }),
  )
  .await?;
  let resource = load_group(&mut tx, &state, scim.org, id).await?;
  tx.commit().await?;
  Ok(scim_ok(resource))
}

async fn delete_group(State(state): State<AppState>, scim: Scim, Path(id): Path<Uuid>) -> ScimResult<Response> {
  let mut tx = state.db.begin().await?;
  let name = owned_group(&mut tx, scim.org, id).await?;
  let members = remove_members(&mut tx, id, None).await?;
  sqlx::query!("DELETE FROM scim_groups WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  resync(&mut tx, scim.org, &members).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(scim.org),
    scim.actor(),
    "scim.group_deleted",
    &name,
    json!({ "groupId": id, "scimToken": scim.token }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_the_filters_providers_send() {
    let allowed = ["userName", "externalId"];
    assert_eq!(
      parse_filter("userName eq \"salama@example.com\"", &allowed).unwrap(),
      ("userName".to_owned(), "salama@example.com".to_owned())
    );
    assert_eq!(parse_filter("username EQ \"a\"", &allowed).unwrap().0, "userName");
    assert!(parse_filter("userName co \"a\"", &allowed).is_err());
    assert!(parse_filter("title eq \"a\"", &allowed).is_err());
    assert!(parse_filter("userName eq a", &allowed).is_err());
    assert_eq!(
      member_in_path("members[value eq \"0199c5d6-0000-7000-8000-000000000000\"]"),
      Some("0199c5d6-0000-7000-8000-000000000000".parse().unwrap())
    );
  }

  #[test]
  fn reads_booleans_as_providers_send_them() {
    assert!(boolean(&json!(true)).unwrap());
    assert!(!boolean(&json!("False")).unwrap());
    assert!(boolean(&json!(1)).is_err());
  }
}
