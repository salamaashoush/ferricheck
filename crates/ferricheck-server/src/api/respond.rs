//! Acknowledging and resolving an incident from where its page arrived:
//! a link in an email, a push notification or a chat message. A link sent
//! to a person acts as them without a session, while they may still
//! respond in the incident's project; a link in a chat room names nobody,
//! so it only shows the incident and whoever opens it responds signed in,
//! through the project's own routes.

use axum::extract::State;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{self, ProjectAction};
use crate::api::{audit, incidents};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(view, respond))
}

/// How long a link works, unless the incident is resolved first.
const LIFETIME_DAYS: i64 = 14;

/// A new link for `incident`, acting as `user` when there is one, as the
/// URL of its page in the web app.
pub async fn issue<'e, E>(executor: E, state: &AppState, incident: Uuid, user: Option<Uuid>) -> sqlx::Result<String>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let token = crate::crypto::new_token("fcp");
  sqlx::query!(
    "INSERT INTO respond_tokens (token_hash, incident_id, user_id, expires_at) VALUES ($1, $2, $3, $4)",
    crate::crypto::hash_token(&token),
    incident,
    user,
    Utc::now() + Duration::days(LIFETIME_DAYS),
  )
  .execute(executor)
  .await?;
  Ok(state.config.link(&format!("/respond/{token}")))
}

/// What a link stands for: the incident as it is now, and whom it acts as.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RespondLink {
  pub incident_id: Uuid,
  pub title: String,
  pub severity: String,
  /// `open`, `acknowledged` or `resolved`.
  pub status: String,
  pub opened_at: DateTime<Utc>,
  pub acknowledged_at: Option<DateTime<Utc>>,
  pub acknowledged_by: Option<String>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub organization: String,
  pub org_slug: String,
  pub project: String,
  pub project_slug: String,
  /// The incident's page.
  pub url: String,
  /// Whom the link acts as; null for a link in a chat room, which asks
  /// whoever opens it to sign in.
  pub person: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
  Refused,
  Shown,
}

struct Found {
  link: RespondLink,
  user: Option<Uuid>,
  org_id: Uuid,
  project_id: Uuid,
}

/// A link stops working once its incident is resolved, its organization is
/// being deleted or its project was deleted, as well as when it expires;
/// `resolved` lets the request that resolved it show the result.
async fn find(state: &AppState, token: &str, resolved: Resolved) -> ApiResult<Found> {
  let row = sqlx::query!(
    r#"SELECT t.user_id, i.id, i.title, i.severity, i.status, i.opened_at, i.acknowledged_at, i.resolved_at,
              a.name AS "acknowledged_by?", o.id AS org_id, o.name AS organization, o.slug AS org_slug,
              p.id AS project_id, p.name AS project, p.slug AS project_slug, u.name AS "person?"
       FROM respond_tokens t
       JOIN incidents i ON i.id = t.incident_id
       JOIN organizations o ON o.id = i.org_id AND o.deletion_requested_at IS NULL
       JOIN projects p ON p.id = i.project_id AND p.deleted_at IS NULL
       LEFT JOIN users a ON a.id = i.acknowledged_by
       LEFT JOIN users u ON u.id = t.user_id
       WHERE t.token_hash = $1 AND t.expires_at > now() AND ($2 OR i.resolved_at IS NULL)"#,
    crate::crypto::hash_token(token),
    resolved == Resolved::Shown,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("link"))?;
  Ok(Found {
    user: row.user_id,
    org_id: row.org_id,
    project_id: row.project_id,
    link: RespondLink {
      incident_id: row.id,
      url: state
        .config
        .link(&format!("/{}/{}/incidents/{}", row.org_slug, row.project_slug, row.id)),
      title: row.title,
      severity: row.severity,
      status: row.status,
      opened_at: row.opened_at,
      acknowledged_at: row.acknowledged_at,
      acknowledged_by: row.acknowledged_by,
      resolved_at: row.resolved_at,
      organization: row.organization,
      org_slug: row.org_slug,
      project: row.project,
      project_slug: row.project_slug,
      person: row.person,
    },
  })
}

/// Get the incident a respond link names.
///
/// The incident a link stands for. It needs no session: the link is the
/// credential, and it shows no more than the page it arrived in. The token
/// rides in the path, which the request log redacts.
#[utoipa::path(get, path = "/api/v1/respond/{token}", tag = "incidents", params(("token" = String, Path)),
  responses((status = 200, body = RespondLink), (status = 404)))]
async fn view(
  State(state): State<AppState>,
  client: crate::auth::Client,
  Path(token): Path<String>,
) -> ApiResult<Json<RespondLink>> {
  let found = find(&state, &token, Resolved::Refused).await?;
  inside(&state, &found, &client, "GET").await?;
  Ok(Json(found.link))
}

/// Refuses a link opened from outside its organization's allowlist: it
/// acts as a person, so it is member access.
async fn inside(state: &AppState, found: &Found, client: &crate::auth::Client, method: &str) -> ApiResult<()> {
  if crate::network::admits(state, found.org_id, client.ip).await? {
    return Ok(());
  }
  let actor = audit::Actor {
    user: found.user,
    key: None,
    method: "link",
    client: Some(client),
  };
  Err(
    crate::network::refuse(
      state,
      found.org_id,
      client.ip,
      actor,
      Some("/api/v1/respond/{token}"),
      method,
    )
    .await?,
  )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RespondInput {
  /// `acknowledge` or `resolve`.
  pub action: String,
  /// What fixed it, when resolving.
  #[serde(default)]
  pub note: Option<String>,
}

/// Refuses someone paged who may no longer respond in the project: no
/// longer a member, suspended, or below the role responding takes.
pub(crate) async fn may_respond(state: &AppState, org: Uuid, project: Uuid, user: Uuid) -> ApiResult<()> {
  let role = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 AND suspended_at IS NULL",
    org,
    user,
  )
  .fetch_optional(&state.db)
  .await?
  .and_then(|role| role.parse::<ferricheck_core::Role>().ok())
  .ok_or(ApiError::Forbidden("you are no longer a member of the organization"))?;
  let reach = access::person_reach(&state.db, org, user, role).await?;
  if !reach.grant_in(project).is_some_and(|(held, extra)| {
    held.at_least(ProjectAction::IncidentsRespond.role()) || extra.contains(ProjectAction::IncidentsRespond)
  }) {
    return Err(ApiError::Forbidden(ProjectAction::IncidentsRespond.denial()));
  }
  Ok(())
}

/// Respond to an incident by link.
///
/// Acknowledges or resolves the incident as the person the link was sent
/// to, while they may still respond in its project.
#[utoipa::path(post, path = "/api/v1/respond/{token}", tag = "incidents", params(("token" = String, Path)),
  request_body = RespondInput, responses((status = 200, body = RespondLink), (status = 403), (status = 409)))]
async fn respond(
  State(state): State<AppState>,
  client: crate::auth::Client,
  Path(token): Path<String>,
  Json(input): Json<RespondInput>,
) -> ApiResult<Json<RespondLink>> {
  let found = find(&state, &token, Resolved::Refused).await?;
  inside(&state, &found, &client, "POST").await?;
  let Some(user) = found.user else {
    return Err(ApiError::Forbidden(
      "this link was posted to a room and acts as nobody: sign in to respond",
    ));
  };
  may_respond(&state, found.org_id, found.project_id, user).await?;
  let actor = audit::Actor {
    user: Some(user),
    key: None,
    method: "link",
    client: None,
  };
  let mut tx = state.db.begin().await?;
  match input.action.as_str() {
    "acknowledge" => incidents::acknowledge(&mut tx, found.link.incident_id, &actor).await?,
    "resolve" => {
      let note = incidents::resolve_note(input.note)?;
      incidents::resolve(
        &mut tx,
        found.link.incident_id,
        &actor,
        &note,
        incidents::Resolution::Fixed,
      )
      .await?;
    },
    _ => return Err(ApiError::invalid("action", "acknowledge or resolve")),
  }
  tx.commit().await?;
  Ok(Json(find(&state, &token, Resolved::Shown).await?.link))
}
