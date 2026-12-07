//! Share links: a run, a suite run, an incident or a session's recording,
//! readable by someone outside the organization who holds the link. The
//! token is unguessable and kept as its hash; a link expires when its
//! creator said, within the plan's longest, and can be revoked.
//!
//! The link's page (`/shared/{token}` in the web app) opens it with
//! `GET /api/v1/shared`, which sets a cookie named for the link on the
//! API's paths. That cookie speaks for exactly the routes that read the
//! object, on the same handlers the signed-in page reads, so what the page
//! shows and what those handlers redact is the same; every other route,
//! and every write, ignores it.

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::Page;
use crate::auth::{Actor, Client, ProjectAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::limiter::{self, Quota};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_links, create_link))
    .routes(routes!(revoke_link))
    .routes(routes!(open_link))
}

pub const TOKEN_PREFIX: &str = "fcsh";
/// The cookies a link's page carries, one per link opened.
const COOKIE_PREFIX: &str = "fc_share_";
/// The most share cookies one request is looked at for.
const MAX_COOKIES: usize = 8;
const DEFAULT_DAYS: u32 = 7;
/// Opens of links from one address, a minute.
const OPENS: Quota = Quota::per_minute("share_open", 60);
/// Requests for one link's object, a minute.
const READS: Quota = Quota::per_minute("share", 600);

/// What a link shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareKind {
  Run,
  SuiteRun,
  Incident,
  /// An ended session's recording.
  Session,
}

impl ShareKind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Run => "run",
      Self::SuiteRun => "suite_run",
      Self::Incident => "incident",
      Self::Session => "session",
    }
  }

  fn parse(text: &str) -> Option<Self> {
    match text {
      "run" => Some(Self::Run),
      "suite_run" => Some(Self::SuiteRun),
      "incident" => Some(Self::Incident),
      "session" => Some(Self::Session),
      _ => None,
    }
  }

  /// Whether a route, by its template below the project, reads this kind
  /// of object: the routes its signed-in page reads, and only those.
  fn reads(self, route: &str) -> bool {
    match self {
      Self::Run => matches!(
        route,
        "runs/{id}"
          | "runs/{id}/context"
          | "runs/{id}/network"
          | "runs/{id}/tests"
          | "runs/{id}/traffic"
          | "runs/{id}/artifacts/{name}"
          | "runs/{id}/artifacts/{name}/entries/{entry}"
      ),
      Self::SuiteRun => matches!(
        route,
        "suite-runs/{id}"
          | "suite-runs/{id}/results"
          | "suite-runs/{id}/results/{result}"
          | "suite-runs/{id}/results/{result}/artifacts/{name}"
          | "suite-runs/{id}/tests"
          | "suite-runs/{id}/units/{unit}/events"
          | "suite-runs/{id}/visual"
          | "suite-runs/{id}/visual/{comparison}/images/{kind}"
      ),
      Self::Incident => matches!(route, "incidents/{id}" | "incidents/{id}/postmortem"),
      Self::Session => matches!(
        route,
        "sessions/{id}"
          | "sessions/{id}/replay"
          | "sessions/{id}/replay/frames/{n}"
          | "sessions/{id}/console"
          | "sessions/{id}/network"
          | "sessions/{id}/timeline"
      ),
    }
  }
}

/// Whether a request is one a link to `kind` `object` answers: a read of
/// one of its routes, naming that object.
fn covers(kind: ShareKind, object: Uuid, method: &axum::http::Method, template: &str, id: Option<&str>) -> bool {
  let read = *method == axum::http::Method::GET || *method == axum::http::Method::HEAD;
  let Some(route) = template.strip_prefix("/api/v1/orgs/{org}/projects/{project}/") else {
    return false;
  };
  read && kind.reads(route) && id.and_then(|id| id.parse::<Uuid>().ok()) == Some(object)
}

/// The caller a share cookie makes of a request its link covers, and the
/// link's budget; none when no live link covers it.
pub(crate) async fn actor(parts: &mut Parts, state: &AppState) -> ApiResult<Option<(Actor, Vec<(String, Quota)>)>> {
  if parts.method != axum::http::Method::GET && parts.method != axum::http::Method::HEAD {
    return Ok(None);
  }
  let jar = CookieJar::from_headers(&parts.headers);
  let tokens: Vec<String> = jar
    .iter()
    .filter(|cookie| cookie.name().starts_with(COOKIE_PREFIX))
    .take(MAX_COOKIES)
    .map(|cookie| cookie.value().to_owned())
    .collect();
  if tokens.is_empty() {
    return Ok(None);
  }
  let Some(template) = parts
    .extensions
    .get::<axum::extract::MatchedPath>()
    .map(|path| path.as_str().to_owned())
  else {
    return Ok(None);
  };
  let params =
    <axum::extract::RawPathParams as axum::extract::FromRequestParts<AppState>>::from_request_parts(parts, state)
      .await
      .ok();
  let id = params.as_ref().and_then(|params| {
    params
      .iter()
      .find(|(name, _)| *name == "id")
      .map(|(_, value)| value.to_owned())
  });
  for token in tokens {
    let Some(link) = sqlx::query!(
      r#"SELECT l.id, l.org_id, l.project_id, l.kind, l.object_id
         FROM share_links l JOIN projects p ON p.id = l.project_id
         WHERE l.token_hash = $1 AND l.revoked_at IS NULL AND l.expires_at > now() AND p.deleted_at IS NULL"#,
      hash_token(&token),
    )
    .fetch_optional(&state.db)
    .await?
    else {
      continue;
    };
    let Some(kind) = ShareKind::parse(&link.kind) else {
      continue;
    };
    if covers(kind, link.object_id, &parts.method, &template, id.as_deref()) {
      return Ok(Some((
        Actor::Share {
          link_id: link.id,
          org_id: link.org_id,
          project_id: link.project_id,
        },
        vec![(format!("share:{}", link.id), READS)],
      )));
    }
  }
  Ok(None)
}

/// Whether a link still opens.
pub(crate) async fn live(db: &sqlx::PgPool, link: Uuid) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM share_links WHERE id = $1 AND revoked_at IS NULL AND expires_at > now()) AS "e!""#,
    link
  )
  .fetch_one(db)
  .await
}

/// Where a link stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareStatus {
  Active,
  Expired,
  Revoked,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareLink {
  pub id: Uuid,
  pub kind: ShareKind,
  pub object_id: Uuid,
  /// What the object is called: the check's name, the suite's, the
  /// incident's title or the session's; none once it is gone.
  pub title: Option<String>,
  pub status: ShareStatus,
  /// The link itself, in the answer that made it and never again.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Who made it: a person's name or an API key's.
  pub created_by: Option<String>,
  pub created_at: DateTime<Utc>,
  pub expires_at: DateTime<Utc>,
  pub revoked_at: Option<DateTime<Utc>>,
  pub revoked_by: Option<String>,
  /// How many times it was opened.
  pub opens: i32,
  pub last_opened_at: Option<DateTime<Utc>>,
}

struct Row {
  id: Uuid,
  kind: String,
  object_id: Uuid,
  title: Option<String>,
  created_by_name: Option<String>,
  created_at: DateTime<Utc>,
  expires_at: DateTime<Utc>,
  revoked_at: Option<DateTime<Utc>>,
  revoked_by: Option<String>,
  opens: i32,
  last_opened_at: Option<DateTime<Utc>>,
}

impl Row {
  fn into_link(self) -> ShareLink {
    let status = if self.revoked_at.is_some() {
      ShareStatus::Revoked
    } else if self.expires_at <= Utc::now() {
      ShareStatus::Expired
    } else {
      ShareStatus::Active
    };
    ShareLink {
      id: self.id,
      kind: ShareKind::parse(&self.kind).unwrap_or(ShareKind::Run),
      object_id: self.object_id,
      title: self.title,
      status,
      url: None,
      created_by: self.created_by_name,
      created_at: self.created_at,
      expires_at: self.expires_at,
      revoked_at: self.revoked_at,
      revoked_by: self.revoked_by,
      opens: self.opens,
      last_opened_at: self.last_opened_at,
    }
  }
}

async fn rows(state: &AppState, project: Uuid, id: Option<Uuid>) -> ApiResult<Vec<ShareLink>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT l.id, l.kind, l.object_id,
              CASE l.kind
                WHEN 'run' THEN (SELECT c.name FROM runs r JOIN checks c ON c.id = r.check_id WHERE r.id = l.object_id)
                WHEN 'suite_run' THEN (SELECT s.name FROM suite_runs r JOIN suites s ON s.id = r.suite_id
                                       WHERE r.id = l.object_id)
                WHEN 'incident' THEN (SELECT i.title FROM incidents i WHERE i.id = l.object_id)
                ELSE (SELECT coalesce(s.name, s.url) FROM browser_sessions s WHERE s.id = l.object_id)
              END AS title,
              l.created_by_name, l.created_at, l.expires_at, l.revoked_at, l.revoked_by, l.opens,
              l.last_opened_at
       FROM share_links l
       WHERE l.project_id = $1 AND ($2::uuid IS NULL OR l.id = $2)
       ORDER BY l.id DESC"#,
    project,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(Row::into_link).collect())
}

/// List share links.
///
/// The project's share links, newest first, with who made each, when it
/// expires and when it was last opened. A link's token is never listed.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/share-links", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<ShareLink>)))]
async fn list_links(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<ShareLink>>> {
  Ok(Json(Page::all(rows(&state, access.project_id, None).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareInput {
  pub kind: ShareKind,
  /// The run's, suite run's, incident's or session's id.
  pub object_id: Uuid,
  /// Days until it stops opening, within the plan's longest (default 7,
  /// or the plan's longest when that is shorter).
  #[serde(default)]
  pub expires_in_days: Option<u32>,
}

/// Refuses an object the project does not hold, or a session that has no
/// recording to share yet.
async fn shareable(state: &AppState, project: Uuid, kind: ShareKind, id: Uuid) -> ApiResult<()> {
  let found = match kind {
    ShareKind::Run => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM runs r JOIN checks c ON c.id = r.check_id
                        WHERE r.id = $1 AND c.project_id = $2) AS "e!""#,
        id,
        project
      )
      .fetch_one(&state.db)
      .await?
    },
    ShareKind::SuiteRun => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM suite_runs WHERE id = $1 AND project_id = $2) AS "e!""#,
        id,
        project
      )
      .fetch_one(&state.db)
      .await?
    },
    ShareKind::Incident => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND project_id = $2) AS "e!""#,
        id,
        project
      )
      .fetch_one(&state.db)
      .await?
    },
    ShareKind::Session => {
      let session = sqlx::query!(
        "SELECT status, evidence IS NOT NULL AS replay FROM browser_sessions WHERE id = $1 AND project_id = $2",
        id,
        project
      )
      .fetch_optional(&state.db)
      .await?;
      match session {
        Some(session) if crate::api::sessions::OPEN.contains(&session.status.as_str()) => {
          return Err(ApiError::Conflict(
            "a session is shared once it has ended, as its recording".to_owned(),
          ));
        },
        Some(session) if session.replay != Some(true) => {
          return Err(ApiError::Conflict("the session kept no recording to share".to_owned()));
        },
        Some(_) => true,
        None => false,
      }
    },
  };
  if found {
    Ok(())
  } else {
    Err(ApiError::invalid(
      "objectId",
      format!("the project has no such {}", kind.as_str().replace('_', " ")),
    ))
  }
}

/// Share with someone outside the organization.
///
/// Makes a link to a run, a suite run, an incident or an ended session's
/// recording that opens without signing in, read only, until it expires
/// or is revoked. The answer carries the link once; it is stored only as
/// its hash.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/share-links", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), request_body = ShareInput,
  responses((status = 201, body = ShareLink), (status = 409), (status = 422)))]
async fn create_link(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<ShareInput>,
) -> ApiResult<(StatusCode, Json<ShareLink>)> {
  access.allow(ProjectAction::ShareLinks)?;
  let max = crate::api::data::effective_for(&state, &state.db, access.org_id)
    .await?
    .max_share_link_days;
  let days = match input.expires_in_days {
    Some(0) => return Err(ApiError::invalid("expiresInDays", "a link lasts at least a day")),
    Some(days) if days > max => {
      return Err(ApiError::invalid(
        "expiresInDays",
        format!("your plan keeps a share link open at most {max} days"),
      ));
    },
    Some(days) => days,
    None => DEFAULT_DAYS.min(max),
  };
  shareable(&state, access.project_id, input.kind, input.object_id).await?;
  let token = new_token(TOKEN_PREFIX);
  let by = sqlx::query_scalar!(
    "SELECT coalesce((SELECT name FROM users WHERE id = $1), (SELECT name FROM api_keys WHERE id = $2))",
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&state.db)
  .await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO share_links (org_id, project_id, kind, object_id, token_hash, created_by, api_key_id, created_by_name,
                              expires_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now() + make_interval(days => $9)) RETURNING id",
    access.org_id,
    access.project_id,
    input.kind.as_str(),
    input.object_id,
    hash_token(&token),
    access.actor.user_id(),
    access.actor.key_id(),
    by,
    i32::try_from(days).unwrap_or(i32::MAX),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "share_link.created",
    id,
    json!({ "kind": input.kind, "objectId": input.object_id, "days": days }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    crate::events::EventKind::ProjectUpdated,
    json!({ "shareLinkId": id }),
  )
  .await?;
  tx.commit().await?;
  let mut link = rows(&state, access.project_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("share link"))?;
  link.url = Some(
    state
      .config
      .public_url
      .join(&format!("shared/{token}"))
      .map_err(anyhow::Error::from)?
      .into(),
  );
  Ok((StatusCode::CREATED, Json(link)))
}

/// Revoke a share link.
///
/// The link stops opening at once, and pages already open stop reading.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/share-links/{id}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = ShareLink)))]
async fn revoke_link(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<ShareLink>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ShareLinks)?;
  let by = sqlx::query_scalar!(
    "SELECT coalesce((SELECT name FROM users WHERE id = $1), (SELECT name FROM api_keys WHERE id = $2))",
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&state.db)
  .await?;
  let mut tx = state.db.begin().await?;
  let revoked = sqlx::query_scalar!(
    "UPDATE share_links SET revoked_at = coalesce(revoked_at, now()), revoked_by = coalesce(revoked_by, $3)
     WHERE id = $1 AND project_id = $2 RETURNING id",
    id,
    access.project_id,
    by,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("share link"))?;
  audit::record(&mut *tx, &access, "share_link.revoked", revoked, json!({})).await?;
  crate::events::publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    crate::events::EventKind::ProjectUpdated,
    json!({ "shareLinkId": id }),
  )
  .await?;
  tx.commit().await?;
  rows(&state, access.project_id, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("share link"))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ShareToken {
  /// The token from the link's address.
  pub token: String,
}

/// A name and a slug, as a shared page shows where its object lives.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedPlace {
  pub slug: String,
  pub name: String,
}

/// What a share link opens.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedObject {
  pub kind: ShareKind,
  pub object_id: Uuid,
  pub title: Option<String>,
  pub organization: SharedPlace,
  pub project: SharedPlace,
  /// Who shared it.
  pub shared_by: Option<String>,
  pub expires_at: DateTime<Utc>,
  /// The name of the location a run ran at, which its page names.
  pub location_name: Option<String>,
}

/// Open a share link.
///
/// What a link shares, for its page, which then reads the object through
/// the routes the signed-in page reads, with the cookie this answer sets.
/// An unknown, expired or revoked link is not found.
#[utoipa::path(get, path = "/api/v1/shared", tag = "projects", params(ShareToken),
  responses((status = 200, body = SharedObject), (status = 404)))]
async fn open_link(
  State(state): State<AppState>,
  client: Client,
  jar: CookieJar,
  Query(query): Query<ShareToken>,
) -> ApiResult<(CookieJar, Json<SharedObject>)> {
  let decision = limiter::take(
    &state.db,
    &[(format!("share_open:{}", limiter::address(client.ip)), OPENS)],
  )
  .await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  let token = query.token.trim();
  let mut tx = state.db.begin().await?;
  let link = sqlx::query!(
    r#"UPDATE share_links l SET opens = l.opens + 1, last_opened_at = now()
       FROM projects p, organizations o
       WHERE l.token_hash = $1 AND l.revoked_at IS NULL AND l.expires_at > now()
         AND p.id = l.project_id AND p.deleted_at IS NULL AND o.id = l.org_id AND o.deletion_requested_at IS NULL
       RETURNING l.id, l.org_id, l.project_id, l.kind, l.object_id, l.created_by_name, l.expires_at,
                 l.audited_open_at, p.slug AS project_slug, p.name AS project_name, o.slug AS org_slug,
                 o.name AS org_name"#,
    hash_token(token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("share link"))?;
  let kind = ShareKind::parse(&link.kind).ok_or(ApiError::NotFound("share link"))?;
  // An open is audited at most once an hour per link; every open counts.
  if link
    .audited_open_at
    .is_none_or(|at| Utc::now() - at > chrono::Duration::hours(1))
  {
    sqlx::query!("UPDATE share_links SET audited_open_at = now() WHERE id = $1", link.id)
      .execute(&mut *tx)
      .await?;
    audit::write(
      &mut *tx,
      audit::Scope::Project {
        org: link.org_id,
        project: link.project_id,
      },
      audit::Actor {
        user: None,
        key: None,
        method: "share_link",
        client: Some(&client),
      },
      "share_link.opened",
      link.id,
      json!({ "kind": link.kind, "objectId": link.object_id }),
    )
    .await?;
  }
  tx.commit().await?;
  let title = rows(&state, link.project_id, Some(link.id))
    .await?
    .pop()
    .and_then(|row| row.title);
  let location_name = match kind {
    ShareKind::Run => {
      sqlx::query_scalar!(
        "SELECT l.name FROM runs r JOIN locations l ON l.id = r.location_id WHERE r.id = $1",
        link.object_id
      )
      .fetch_optional(&state.db)
      .await?
    },
    _ => None,
  };
  let max_age = (link.expires_at - Utc::now()).num_seconds().max(0);
  let cookie = Cookie::build((format!("{COOKIE_PREFIX}{}", link.id.simple()), token.to_owned()))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Lax)
    .path("/api")
    .max_age(time::Duration::seconds(max_age))
    .build();
  Ok((
    jar.add(cookie),
    Json(SharedObject {
      kind,
      object_id: link.object_id,
      title,
      organization: SharedPlace {
        slug: link.org_slug,
        name: link.org_name,
      },
      project: SharedPlace {
        slug: link.project_slug,
        name: link.project_name,
      },
      shared_by: link.created_by_name,
      expires_at: link.expires_at,
      location_name,
    }),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::Method;

  #[test]
  fn a_link_covers_its_own_object_s_reads_and_nothing_else() {
    let run = Uuid::now_v7();
    let other = Uuid::now_v7().to_string();
    let path = |route: &str| format!("/api/v1/orgs/{{org}}/projects/{{project}}/{route}");
    let id = run.to_string();
    for route in ["runs/{id}", "runs/{id}/artifacts/{name}", "runs/{id}/context"] {
      assert!(
        covers(ShareKind::Run, run, &Method::GET, &path(route), Some(&id)),
        "{route}"
      );
    }
    assert!(!covers(
      ShareKind::Run,
      run,
      &Method::GET,
      &path("runs/{id}"),
      Some(&other)
    ));
    assert!(!covers(
      ShareKind::Run,
      run,
      &Method::POST,
      &path("runs/{id}/diagnose"),
      Some(&id)
    ));
    assert!(!covers(
      ShareKind::Run,
      run,
      &Method::GET,
      &path("checks/{id}"),
      Some(&id)
    ));
    assert!(!covers(
      ShareKind::Incident,
      run,
      &Method::GET,
      &path("runs/{id}"),
      Some(&id)
    ));
    for route in ["sessions/{id}/socket", "sessions/{id}/cdp", "sessions/{id}/mcp"] {
      assert!(
        !covers(ShareKind::Session, run, &Method::GET, &path(route), Some(&id)),
        "{route}"
      );
    }
    assert!(covers(
      ShareKind::Session,
      run,
      &Method::GET,
      &path("sessions/{id}/replay/frames/{n}"),
      Some(&id)
    ));
    assert!(!covers(
      ShareKind::Run,
      run,
      &Method::GET,
      "/api/v1/orgs/{org}/runs",
      Some(&id)
    ));
  }
}
