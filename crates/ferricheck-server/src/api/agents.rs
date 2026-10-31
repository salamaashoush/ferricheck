//! Connected agents: the consent a person gives an MCP client, and the
//! grants that consent leaves behind.
//!
//! The authorization endpoint (`api/authorize.rs`) parks a checked request
//! and sends the browser to the web app, which reads it here, lets the
//! signed-in person pick an organization and scopes, and approves or denies
//! it. Approval is held to the organization's two-factor and single sign-on
//! policies as any session is, and to what the person's role allows. Each
//! grant and revocation is audited and announced to the web app.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit::{self, Scope as AuditScope};
use crate::auth::{Actor, Auth, Client, OrgAccess, SessionMethod};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::oauth_client::{self, Kind};
use crate::scopes::{Scope, Scopes};
use crate::state::AppState;

/// Authorization codes.
pub const CODE_PREFIX: &str = "fcod";
const CODE_LIFETIME_SECONDS: f64 = 60.0;

/// What a client is offered when it asks for nothing in particular, and
/// what the MCP endpoint's challenge names: every tool it serves.
pub const MCP_SCOPES: [Scope; 5] = [
  Scope::ChecksRead,
  Scope::ChecksWrite,
  Scope::RunsTrigger,
  Scope::IncidentsRead,
  Scope::IncidentsWrite,
];

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(request))
    .routes(routes!(approve))
    .routes(routes!(deny))
    .routes(routes!(list))
    .routes(routes!(revoke))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentClient {
  pub id: String,
  pub name: String,
  pub uri: Option<String>,
  /// The host serving the client's metadata document, which vouches for
  /// its name; `null` for a client that registered itself, whose name is
  /// only its own claim.
  pub host: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentOrganization {
  pub slug: String,
  pub name: String,
  pub role: String,
  /// The scopes the person may grant here: no more than their role holds.
  pub allowed: Vec<Scope>,
}

/// An agent asking for access, as the consent screen shows it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizationRequest {
  pub id: Uuid,
  pub client: ConsentClient,
  pub redirect_uri: String,
  /// Where the browser goes back to.
  pub redirect_host: String,
  /// The redirect stays on this computer (a loopback address or an app's
  /// own scheme), which any program there could be listening on.
  pub local: bool,
  /// What the client asked for.
  pub scopes: Vec<Scope>,
  pub expires_at: DateTime<Utc>,
  pub organizations: Vec<ConsentOrganization>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
  /// The organization's slug.
  pub org: String,
  pub scopes: Vec<Scope>,
}

/// Where the browser goes next: back to the client.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentAnswer {
  pub redirect_to: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentUser {
  pub id: Uuid,
  pub name: String,
  pub email: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedAgent {
  pub id: Uuid,
  pub client_id: String,
  pub client_name: String,
  /// As for [`ConsentClient::host`].
  pub client_host: Option<String>,
  pub redirect_host: String,
  pub scopes: Vec<Scope>,
  /// Who authorized it.
  pub user: AgentUser,
  pub mine: bool,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
}

fn scopes_of(names: &[String]) -> Vec<Scope> {
  names.iter().filter_map(|name| name.parse().ok()).collect()
}

fn document_host(client_id: &str) -> Option<String> {
  oauth_client::is_document(client_id)
    .then(|| url::Url::parse(client_id).ok()?.host_str().map(str::to_owned))
    .flatten()
}

/// The highest role a membership holds anywhere, its projects included.
/// The most a person holds anywhere in the organization, which bounds what
/// they may grant an agent: a guest made admin of one project grants an
/// admin's scopes, which reach no further than that project.
async fn highest(state: &AppState, org: Uuid, user: Uuid, role: &str) -> ApiResult<Role> {
  let role: Role = role.parse()?;
  let reach = crate::access::person_reach(&state.db, org, user, role).await?;
  Ok(crate::access::highest(role, &reach))
}

/// `uri` with `params` added to its query, as an authorization response
/// goes back to the client (RFC 9207's `iss` included by the callers).
pub(crate) fn redirect_with(uri: &str, params: &[(&str, &str)]) -> String {
  match url::Url::parse(uri) {
    Ok(mut url) => {
      url.query_pairs_mut().extend_pairs(params);
      url.to_string()
    },
    Err(_) => uri.to_owned(),
  }
}

const EXPIRED: &str = "this authorization request expired or was already answered; start again from your agent";

#[utoipa::path(get, path = "/api/v1/oauth/requests/{id}", tag = "agents",
  params(("id" = Uuid, Path)), responses((status = 200, body = AuthorizationRequest)))]
async fn request(
  State(state): State<AppState>,
  auth: Auth,
  Path(id): Path<Uuid>,
) -> ApiResult<Json<AuthorizationRequest>> {
  let user = auth.user()?;
  let row = sqlx::query!(
    "SELECT r.id, r.redirect_uri, r.scopes, r.expires_at, c.id AS client_id, c.name, c.uri, c.kind
     FROM oauth_requests r JOIN oauth_clients c ON c.id = r.client_id
     WHERE r.id = $1 AND r.expires_at > now()",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let memberships = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, m.role
       FROM memberships m JOIN organizations o ON o.id = m.org_id AND o.deletion_requested_at IS NULL
       WHERE m.user_id = $1 AND m.suspended_at IS NULL ORDER BY o.name"#,
    user
  )
  .fetch_all(&state.db)
  .await?;
  let mut organizations = Vec::with_capacity(memberships.len());
  for membership in memberships {
    let allowed = Scopes::for_role(highest(&state, membership.id, user, &membership.role).await?).list();
    organizations.push(ConsentOrganization {
      slug: membership.slug,
      name: membership.name,
      role: membership.role,
      allowed,
    });
  }
  let requested = scopes_of(&row.scopes);
  Ok(Json(AuthorizationRequest {
    id: row.id,
    client: ConsentClient {
      host: (row.kind == Kind::MetadataDocument.as_str())
        .then(|| document_host(&row.client_id))
        .flatten(),
      id: row.client_id,
      name: row.name,
      uri: row.uri,
    },
    redirect_host: oauth_client::redirect_host(&row.redirect_uri),
    local: oauth_client::redirect_is_local(&row.redirect_uri),
    redirect_uri: row.redirect_uri,
    scopes: if requested.is_empty() {
      MCP_SCOPES.to_vec()
    } else {
      requested
    },
    expires_at: row.expires_at,
    organizations,
  }))
}

/// A person allowed to grant an approval's scopes in its organization.
struct Consent {
  user: Uuid,
  org: Uuid,
  /// The organization, when its own identity provider signed the session in.
  sso_org: Option<Uuid>,
}

/// Holds an approval to the policies a session meets on its way into the
/// organization (two-factor, single sign-on), and to what the person's
/// role there allows.
async fn consenting(state: &AppState, actor: &Actor, body: &Approval) -> ApiResult<Consent> {
  let Actor::User {
    user_id,
    method,
    sso_org,
    mfa,
    ..
  } = actor
  else {
    return Err(ApiError::Forbidden("only a signed-in person can authorize an agent"));
  };
  let membership = sqlx::query!(
    r#"SELECT o.id, o.require_mfa, m.role, u.email::text AS "email!"
       FROM organizations o
       JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
       JOIN users u ON u.id = m.user_id
       WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
    body.org,
    user_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  let vouched = *method == SessionMethod::Sso && *sso_org == Some(membership.id);
  if membership.require_mfa && !mfa && !vouched {
    return Err(ApiError::MfaRequired);
  }
  if *method != SessionMethod::Sso {
    crate::api::sso::refuse_if_sso_required(state, Some(*user_id), &membership.email).await?;
  }
  if body.scopes.is_empty() {
    return Err(ApiError::invalid("scopes", "pick at least one scope"));
  }
  let ceiling = Scopes::for_role(highest(state, membership.id, *user_id, &membership.role).await?);
  if !ceiling.contains(Scopes::of(&body.scopes)) {
    return Err(ApiError::Forbidden(
      "an agent cannot be granted more than your role allows",
    ));
  }
  Ok(Consent {
    user: *user_id,
    org: membership.id,
    sso_org: vouched.then_some(membership.id),
  })
}

/// Grants the client what the person picked, in one organization, and
/// sends the browser back to it with a single-use code.
#[utoipa::path(post, path = "/api/v1/oauth/requests/{id}/approve", tag = "agents",
  params(("id" = Uuid, Path)), request_body = Approval, responses((status = 200, body = ConsentAnswer)))]
async fn approve(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
  Json(body): Json<Approval>,
) -> ApiResult<Json<ConsentAnswer>> {
  let consent = consenting(&state, &auth.0, &body).await?;
  let user_id = consent.user;
  let mut names: Vec<String> = body.scopes.iter().map(|scope| scope.as_str().to_owned()).collect();
  names.sort_unstable();
  names.dedup();
  let mut tx = state.db.begin().await?;
  let pending = sqlx::query!(
    "DELETE FROM oauth_requests WHERE id = $1 AND expires_at > now()
     RETURNING client_id, redirect_uri, state, code_challenge, resource",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let client_name = sqlx::query_scalar!("SELECT name FROM oauth_clients WHERE id = $1", pending.client_id)
    .fetch_one(&mut *tx)
    .await?;
  let grant = sqlx::query_scalar!(
    "INSERT INTO oauth_grants (org_id, user_id, client_id, client_name, redirect_uri, scopes, resource, sso_org_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    consent.org,
    user_id,
    pending.client_id,
    client_name,
    pending.redirect_uri,
    &names,
    pending.resource,
    consent.sso_org,
  )
  .fetch_one(&mut *tx)
  .await?;
  let code = new_token(CODE_PREFIX);
  sqlx::query!(
    "INSERT INTO oauth_codes (code_hash, grant_id, code_challenge, redirect_uri, expires_at)
     VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))",
    hash_token(&code),
    grant,
    pending.code_challenge,
    pending.redirect_uri,
    CODE_LIFETIME_SECONDS,
  )
  .execute(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    AuditScope::Org(consent.org),
    crate::api::auth::person(user_id, "session", &client),
    "agent.authorized",
    grant,
    json!({
      "clientId": pending.client_id,
      "clientName": client_name,
      "scopes": names,
      "redirectHost": oauth_client::redirect_host(&pending.redirect_uri),
    }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    consent.org,
    None,
    "agent.updated",
    json!({ "grantId": grant }),
  )
  .await?;
  tx.commit().await?;
  let issuer = state.config.issuer();
  let mut params = vec![("code", code.as_str())];
  if let Some(client_state) = pending.state.as_deref() {
    params.push(("state", client_state));
  }
  params.push(("iss", issuer.as_str()));
  Ok(Json(ConsentAnswer {
    redirect_to: redirect_with(&pending.redirect_uri, &params),
  }))
}

#[utoipa::path(post, path = "/api/v1/oauth/requests/{id}/deny", tag = "agents",
  params(("id" = Uuid, Path)), responses((status = 200, body = ConsentAnswer)))]
async fn deny(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> ApiResult<Json<ConsentAnswer>> {
  auth.user()?;
  let pending = sqlx::query!(
    "DELETE FROM oauth_requests WHERE id = $1 AND expires_at > now() RETURNING redirect_uri, state",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let issuer = state.config.issuer();
  let mut params = vec![("error", "access_denied"), ("error_description", "the person declined")];
  if let Some(client_state) = pending.state.as_deref() {
    params.push(("state", client_state));
  }
  params.push(("iss", issuer.as_str()));
  Ok(Json(ConsentAnswer {
    redirect_to: redirect_with(&pending.redirect_uri, &params),
  }))
}

/// Admins see every agent connected to the organization; anyone else sees
/// their own.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/agents", tag = "agents", params(("org" = String, Path)),
  responses((status = 200, body = Vec<ConnectedAgent>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<ConnectedAgent>>> {
  let me = access.actor.user_id();
  let everyone = access.require(OrgAction::KeysManage).is_ok();
  let rows = sqlx::query!(
    r#"SELECT g.id, g.client_id, g.client_name, g.redirect_uri, g.scopes, g.created_at, g.last_used_at,
              u.id AS user_id, u.name AS user_name, u.email::text AS "user_email!"
       FROM oauth_grants g JOIN users u ON u.id = g.user_id
       WHERE g.org_id = $1 AND g.revoked_at IS NULL AND ($2 OR g.user_id = $3)
       ORDER BY g.id DESC"#,
    access.org_id,
    everyone,
    me,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(
    rows
      .into_iter()
      .map(|row| ConnectedAgent {
        id: row.id,
        client_host: document_host(&row.client_id),
        client_id: row.client_id,
        client_name: row.client_name,
        redirect_host: oauth_client::redirect_host(&row.redirect_uri),
        scopes: scopes_of(&row.scopes),
        mine: me == Some(row.user_id),
        user: AgentUser {
          id: row.user_id,
          name: row.user_name,
          email: row.user_email,
        },
        created_at: row.created_at,
        last_used_at: row.last_used_at,
      })
      .collect(),
  ))
}

/// Disconnects an agent at once: its tokens stop working on the next
/// request. Anyone may disconnect their own; an admin, anyone's.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/agents/{id}", tag = "agents",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let owner = sqlx::query_scalar!(
    "SELECT user_id FROM oauth_grants WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("connected agent"))?;
  if access.actor.user_id() != Some(owner) {
    access.require(OrgAction::KeysManage)?;
  }
  let mut tx = state.db.begin().await?;
  if !revoke_grant(&mut tx, id, audit::Actor::from(&access), "revoked").await? {
    return Err(ApiError::NotFound("connected agent"));
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Revokes a grant and every token issued under it, audited as `actor` did
/// it for `reason`. False when it was already revoked.
pub(crate) async fn revoke_grant(
  tx: &mut Transaction<'_, Postgres>,
  grant: Uuid,
  actor: audit::Actor<'_>,
  reason: &str,
) -> sqlx::Result<bool> {
  let Some(row) = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL
     RETURNING org_id, client_id, client_name",
    grant
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(false);
  };
  sqlx::query!(
    "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
    grant
  )
  .execute(&mut **tx)
  .await?;
  audit::write(
    &mut **tx,
    AuditScope::Org(row.org_id),
    actor,
    "agent.revoked",
    grant,
    json!({ "clientId": row.client_id, "clientName": row.client_name, "reason": reason }),
  )
  .await?;
  crate::events::publish(
    &mut **tx,
    row.org_id,
    None,
    "agent.updated",
    json!({ "grantId": grant }),
  )
  .await?;
  Ok(true)
}
