//! A project's setup guide: the six things a new project needs, each done
//! because the thing exists, whoever made it (the web app, the CLI, an
//! agent, a deploy from CI). Only a person's dismissal is stored.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::{OrgAction, ProjectAction};
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(setup))
    .routes(routes!(dismiss, reopen))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SetupStep {
  /// A check, or a suite run.
  Monitor,
  /// A run, or a suite run, that passed.
  WatchItRun,
  /// A channel, or an alert route of the project or the organization.
  HearWhenItFails,
  /// Another member of the organization, or a pending invitation.
  InviteYourTeam,
  /// A trust policy, a suite run, a check a deploy manages, or anything an
  /// API key, an agent or a CI token did in the project.
  ConnectCiOrAnAgent,
  /// A browser session an agent drove, over CDP or MCP, that started.
  GiveAnAgentABrowser,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupItem {
  pub step: SetupStep,
  pub done: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Setup {
  /// The steps the caller may act on, in order; a step they cannot is left
  /// out, so a viewer gets none.
  pub steps: Vec<SetupItem>,
  /// When the caller hid the guide, if they did.
  pub dismissed_at: Option<DateTime<Utc>>,
}

/// Which steps the caller may act on.
fn reachable(access: &ProjectAccess) -> Vec<SetupStep> {
  let edits_checks = access.allow(ProjectAction::ChecksEdit).is_ok();
  let alerts = access.require(OrgAction::ChannelsEdit).is_ok() || access.allow(ProjectAction::AlertsEdit).is_ok();
  let members = access.require(OrgAction::MembersManage).is_ok();
  [
    (SetupStep::Monitor, edits_checks),
    (SetupStep::WatchItRun, edits_checks),
    (SetupStep::HearWhenItFails, alerts),
    (SetupStep::InviteYourTeam, members),
    // A viewer's agent or pipeline could change nothing here.
    (SetupStep::ConnectCiOrAnAgent, edits_checks),
    (
      SetupStep::GiveAnAgentABrowser,
      access.allow(ProjectAction::SessionsRun).is_ok(),
    ),
  ]
  .into_iter()
  .filter_map(|(step, may)| may.then_some(step))
  .collect()
}

/// Get a project's setup guide.
///
/// The steps the caller may act on and whether each is done, read from
/// what the project and its organization hold now, and whether the caller
/// hid the guide.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/setup", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Setup)))]
async fn setup(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Setup>> {
  let row = sqlx::query!(
    r#"SELECT
         EXISTS (SELECT 1 FROM checks WHERE project_id = $1)
           OR EXISTS (SELECT 1 FROM suite_runs WHERE project_id = $1) AS "monitor!",
         EXISTS (SELECT 1 FROM check_stats_hourly h JOIN checks c ON c.id = h.check_id
                 WHERE c.project_id = $1 AND c.org_id = $2 AND h.runs > h.failures + h.degraded)
           OR EXISTS (SELECT 1 FROM suite_runs WHERE project_id = $1 AND status = 'passed') AS "watch_it_run!",
         EXISTS (SELECT 1 FROM alert_channels WHERE org_id = $2 AND deleted_at IS NULL)
           OR EXISTS (SELECT 1 FROM alert_routes WHERE org_id = $2 AND NOT fallback
                      AND (project_id IS NULL OR project_id = $1)) AS "hear_when_it_fails!",
         (SELECT count(*) FROM memberships WHERE org_id = $2 AND suspended_at IS NULL) > 1
           OR EXISTS (SELECT 1 FROM invitations WHERE org_id = $2 AND accepted_at IS NULL AND expires_at > now())
           AS "invite_your_team!",
         EXISTS (SELECT 1 FROM trust_policies WHERE project_id = $1)
           OR EXISTS (SELECT 1 FROM suite_runs WHERE project_id = $1)
           OR EXISTS (SELECT 1 FROM checks WHERE project_id = $1 AND key IS NOT NULL)
           OR EXISTS (SELECT 1 FROM audit_log WHERE org_id = $2 AND project_id = $1
                      AND auth_method IN ('api_key', 'mcp', 'oidc')) AS "connect_ci_or_an_agent!",
         EXISTS (SELECT 1 FROM browser_sessions WHERE project_id = $1 AND kind IN ('cdp', 'mcp')
                 AND started_at IS NOT NULL) AS "give_an_agent_a_browser!",
         (SELECT dismissed_at FROM setup_dismissals WHERE user_id = $3 AND project_id = $1) AS dismissed_at"#,
    access.project_id,
    access.org_id,
    access.actor.user_id(),
  )
  .fetch_one(&state.db)
  .await?;
  let done = |step: SetupStep| match step {
    SetupStep::Monitor => row.monitor,
    SetupStep::WatchItRun => row.watch_it_run,
    SetupStep::HearWhenItFails => row.hear_when_it_fails,
    SetupStep::InviteYourTeam => row.invite_your_team,
    SetupStep::ConnectCiOrAnAgent => row.connect_ci_or_an_agent,
    SetupStep::GiveAnAgentABrowser => row.give_an_agent_a_browser,
  };
  Ok(Json(Setup {
    steps: reachable(&access)
      .into_iter()
      .map(|step| SetupItem { step, done: done(step) })
      .collect(),
    dismissed_at: row.dismissed_at,
  }))
}

/// Hide a project's setup guide.
///
/// For the caller alone; another person still sees it.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/setup/dismissal", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 204)))]
async fn dismiss(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<StatusCode> {
  let user = access
    .actor
    .user_id()
    .ok_or(ApiError::Forbidden("only a person has a setup guide"))?;
  sqlx::query!(
    "INSERT INTO setup_dismissals (user_id, project_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    user,
    access.project_id,
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Show a project's setup guide again.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/setup/dismissal", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 204)))]
async fn reopen(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<StatusCode> {
  let user = access
    .actor
    .user_id()
    .ok_or(ApiError::Forbidden("only a person has a setup guide"))?;
  sqlx::query!(
    "DELETE FROM setup_dismissals WHERE user_id = $1 AND project_id = $2",
    user,
    access.project_id,
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}
