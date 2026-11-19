//! Moving checks to another project of the organization. A check takes its
//! history with it (runs, incidents, tests, screenshot baselines, status
//! page components), so its evidence stays in one place, and its old URL
//! resolves to the new one. What it runs with comes from the target: its
//! environment maps by name, its tunnel is one of the target's, and its
//! values are the target's from then on.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::checks::{Check, Scheduled, hold_schedules, hold_usable, load, tunnel_in};
use crate::api::{audit, browser_files};
use crate::auth::{ProjectAccess, resolve_project};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::engine::results::check_source;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(move_checks))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
  pub checks: Vec<Uuid>,
  /// The project they move to, by slug or id.
  pub to: String,
  /// This project's environments by name, each to the target's it maps to,
  /// or `null` to run without one. One not named maps to the target's
  /// environment of the same name, or to none.
  #[serde(default)]
  pub environments: BTreeMap<String, Option<String>>,
  /// The target's tunnel, by name or id, for the checks going through one
  /// here.
  pub tunnel: Option<String>,
  /// Answer what would happen without moving anything.
  #[serde(default)]
  pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MoveOutcome {
  Moves,
  /// Moves, and something about it changes (see `warnings`).
  Warns,
  /// Cannot move (see `refused`); nothing in the set moves.
  Refused,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckMove {
  pub id: Uuid,
  pub name: String,
  pub outcome: MoveOutcome,
  /// The target's environment it runs in.
  pub environment: Option<String>,
  /// The target's tunnel it goes through.
  pub tunnel: Option<String>,
  pub warnings: Vec<String>,
  pub refused: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovePlan {
  /// The target's slug.
  pub to: String,
  /// Whether the checks moved: false for a dry run.
  pub moved: bool,
  pub checks: Vec<CheckMove>,
  /// What changes for the whole set.
  pub notes: Vec<String>,
}

/// Where one check is going, worked out before anything is written.
struct Planned {
  check: Check,
  environment: Option<(Uuid, String)>,
  tunnel: Option<(Uuid, String)>,
  warnings: Vec<String>,
  refused: Option<String>,
}

/// Move checks to another project.
///
/// Moves checks to another project, all of them or none: one refused (a
/// browser file, tunnel or location the target lacks, or a check deploy
/// manages) keeps the whole set where it is. The caller needs to be a
/// member of both projects. A dry run answers the same plan and writes
/// nothing.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/move", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path)), request_body = MoveRequest,
  responses((status = 200, body = MovePlan)))]
async fn move_checks(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<MoveRequest>,
) -> ApiResult<Json<MovePlan>> {
  access.allow(ProjectAction::ChecksEdit)?;
  let ids: BTreeSet<Uuid> = request.checks.iter().copied().collect();
  if ids.is_empty() {
    return Err(ApiError::invalid("checks", "name at least one check"));
  }
  if ids.len() > 500 {
    return Err(ApiError::invalid("checks", "move at most 500 checks at once"));
  }
  let target = resolve_project(&state, access.org_id, request.to.trim())
    .await?
    .filter(|target| access.role_in(target.id).is_some())
    .ok_or_else(|| ApiError::invalid("to", "no such project"))?;
  if target.id == access.project_id {
    return Err(ApiError::invalid(
      "to",
      format!("the checks are in {} already", target.slug),
    ));
  }
  if target.archived {
    return Err(crate::auth::archived(&target.slug));
  }
  if !access.may(target.id, ProjectAction::ChecksEdit) {
    return Err(ApiError::Forbidden(
      "moving checks takes being a member of both projects",
    ));
  }
  let target_name = sqlx::query_scalar!("SELECT name FROM projects WHERE id = $1", target.id)
    .fetch_one(&state.db)
    .await?;
  let ours = environments(&state, access.project_id).await?;
  let theirs = environments(&state, target.id).await?;
  let mapping = map_environments(&ours, &theirs, &request.environments, &target_name)?;
  let tunnel = target_tunnel(&state, target.id, &target_name, request.tunnel.as_deref()).await?;

  let mut planned = Vec::with_capacity(ids.len());
  for id in &ids {
    let check = load(&state, access.project_id, *id).await?;
    let environment = check
      .environment_id
      .and_then(|environment| mapping.get(&environment).cloned().flatten());
    let mut plan = Planned {
      environment,
      tunnel: None,
      warnings: Vec::new(),
      refused: None,
      check,
    };
    refusal(&state, &mut plan, target.id, &target_name, tunnel.as_ref()).await?;
    if plan.refused.is_none() {
      warn(&state, &access, &mut plan, target.id, &target_name, &ours).await?;
    }
    planned.push(plan);
  }

  let notes = notes(&state, &access, target.id, &target_name).await?;
  let refused: Vec<String> = planned
    .iter()
    .filter_map(|plan| {
      plan
        .refused
        .as_ref()
        .map(|why| format!("{} cannot move: {why}", plan.check.name))
    })
    .collect();
  if !request.dry_run && !refused.is_empty() {
    return Err(ApiError::Unprocessable(format!(
      "{}; nothing moved",
      refused.join("; ")
    )));
  }
  if !request.dry_run {
    apply(&state, &access, target.id, &target.slug, &planned).await?;
  }
  Ok(Json(MovePlan {
    to: target.slug,
    moved: !request.dry_run,
    checks: planned
      .into_iter()
      .map(|plan| CheckMove {
        id: plan.check.id,
        name: plan.check.name,
        outcome: if plan.refused.is_some() {
          MoveOutcome::Refused
        } else if plan.warnings.is_empty() {
          MoveOutcome::Moves
        } else {
          MoveOutcome::Warns
        },
        environment: plan.environment.map(|(_, name)| name),
        tunnel: plan.tunnel.map(|(_, name)| name),
        warnings: plan.warnings,
        refused: plan.refused,
      })
      .collect(),
    notes,
  }))
}

/// Each of this project's environments to the target's it maps to: the one
/// the request names, none for `null`, else the one of the same name.
fn map_environments(
  ours: &[(Uuid, String)],
  theirs: &[(Uuid, String)],
  named: &BTreeMap<String, Option<String>>,
  target_name: &str,
) -> ApiResult<BTreeMap<Uuid, Option<(Uuid, String)>>> {
  let mut mapping = BTreeMap::new();
  for (id, name) in ours {
    let to = match named.get(name) {
      Some(Some(to)) => Some(
        theirs
          .iter()
          .find(|(_, theirs)| theirs == to)
          .cloned()
          .ok_or_else(|| ApiError::invalid("environments", format!("{target_name} has no environment {to}")))?,
      ),
      Some(None) => None,
      None => theirs.iter().find(|(_, theirs)| theirs == name).cloned(),
    };
    mapping.insert(*id, to);
  }
  Ok(mapping)
}

/// The target's tunnel the request names, by name or id.
async fn target_tunnel(
  state: &AppState,
  target: Uuid,
  target_name: &str,
  named: Option<&str>,
) -> ApiResult<Option<(Uuid, String)>> {
  let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) else {
    return Ok(None);
  };
  sqlx::query!(
    "SELECT id, name FROM tunnels WHERE project_id = $1 AND closed_at IS NULL AND NOT ephemeral
       AND (name = $2 OR id::text = $2)",
    target,
    named,
  )
  .fetch_optional(&state.db)
  .await?
  .map(|row| Some((row.id, row.name)))
  .ok_or_else(|| ApiError::invalid("tunnel", format!("{target_name} has no tunnel {named}")))
}

async fn environments(state: &AppState, project: Uuid) -> ApiResult<Vec<(Uuid, String)>> {
  Ok(
    sqlx::query!(
      "SELECT id, name FROM environments WHERE project_id = $1 ORDER BY name",
      project
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect(),
  )
}

/// Why a check cannot move: deploy owns it, or it needs a browser file, a
/// tunnel or a location the target lacks.
async fn refusal(
  state: &AppState,
  plan: &mut Planned,
  target: Uuid,
  target_name: &str,
  tunnel: Option<&(Uuid, String)>,
) -> ApiResult<()> {
  if let Some(key) = &plan.check.deploy_key {
    plan.refused = Some(format!(
      "deploy manages it as {key}; declare it in the ferricheck.toml of {target_name} and remove it from this project's"
    ));
    return Ok(());
  }
  for (kind, name) in browser_files::named(&plan.check.config) {
    let found = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM browser_files WHERE project_id = $1 AND kind = $2 AND name = $3) AS "e!""#,
      target,
      kind.as_str(),
      name,
    )
    .fetch_one(&state.db)
    .await?;
    if !found {
      plan.refused = Some(format!(
        "it uses the browser file {name}, which {target_name} lacks; add it to the files of {target_name}, under Variables"
      ));
      return Ok(());
    }
  }
  let ungranted = sqlx::query_scalar!(
    "SELECT name FROM locations WHERE id = ANY($1) AND id <> $3 AND NOT location_grants(id, $2) ORDER BY name LIMIT 1",
    &plan.check.locations,
    target,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_optional(&state.db)
  .await?;
  if let Some(location) = ungranted {
    plan.refused = Some(format!(
      "it runs at {location}, which is not granted to {target_name}; pick another location for it or ask an organization admin to grant {target_name} the location"
    ));
    return Ok(());
  }
  if plan.check.tunnel_id.is_some() {
    let Some((id, name)) = tunnel else {
      plan.refused = Some(format!(
        "it goes through a tunnel; pick a tunnel of {target_name} for it"
      ));
      return Ok(());
    };
    if let Err(error) = tunnel_in(state, target, *id, plan.check.config.kind()).await {
      plan.refused = Some(error.to_string());
      return Ok(());
    }
    plan.tunnel = Some((*id, name.clone()));
  }
  Ok(())
}

/// What changes for a check that moves: an environment with no match, and
/// the values it reads that the target does not define.
async fn warn(
  state: &AppState,
  access: &ProjectAccess,
  plan: &mut Planned,
  target: Uuid,
  target_name: &str,
  ours: &[(Uuid, String)],
) -> ApiResult<()> {
  if let Some(from) = plan.check.environment_id
    && plan.environment.is_none()
  {
    let name = ours
      .iter()
      .find(|(id, _)| *id == from)
      .map_or("its environment", |(_, name)| name.as_str());
    plan.warnings.push(format!(
      "{target_name} has no environment matching {name}: it runs without one"
    ));
  }
  let mut wanted = plan.check.config.references();
  wanted.retain(|name| !plan.check.variables.contains_key(name));
  if !wanted.is_empty() {
    let environment = plan.environment.as_ref().map(|(id, _)| *id);
    let known = crate::api::variables::resolve(&state.db, access.org_id, Some(target), environment).await?;
    let missing: Vec<&str> = wanted
      .iter()
      .filter(|name| !known.iter().any(|value| value.name == **name))
      .map(String::as_str)
      .collect();
    if !missing.is_empty() {
      plan.warnings.push(format!(
        "it reads {}, which {target_name} does not define: its runs are not judged until it does",
        missing.join(", ")
      ));
    }
  }
  let windows = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM maintenance_window_checks m JOIN maintenance_windows w ON w.id = m.window_id
       WHERE m.check_id = $1 AND w.project_id = $2"#,
    plan.check.id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if windows > 0 {
    plan.warnings.push(format!(
      "it leaves {windows} of this project's maintenance windows that name it"
    ));
  }
  let routes = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM alert_routes WHERE check_id = $1 AND project_id = $2"#,
    plan.check.id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if routes > 0 {
    plan.warnings.push(format!(
      "{routes} of this project's alert routes name it and are removed"
    ));
  }
  Ok(())
}

/// The alert routes that stop and start applying.
async fn notes(state: &AppState, access: &ProjectAccess, target: Uuid, target_name: &str) -> ApiResult<Vec<String>> {
  let routes = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE project_id = $1 AND check_id IS NULL) AS "ours!",
              count(*) FILTER (WHERE project_id = $2 AND check_id IS NULL) AS "theirs!"
       FROM alert_routes WHERE org_id = $3"#,
    access.project_id,
    target,
    access.org_id,
  )
  .fetch_one(&state.db)
  .await?;
  let mut notes = Vec::new();
  if routes.ours > 0 || routes.theirs > 0 {
    notes.push(format!(
      "Alert routes for this project stop applying to them, and those for {target_name} start."
    ));
  }
  Ok(notes)
}

/// Takes a moving check out of its old project's maintenance windows and
/// alert routes, which name checks of that project only.
async fn leave_alerting(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  source: Uuid,
  check: Uuid,
) -> ApiResult<()> {
  sqlx::query!(
    "DELETE FROM maintenance_window_checks WHERE check_id = $1 AND project_id = $2",
    check,
    source
  )
  .execute(&mut **tx)
  .await?;
  let routes = sqlx::query!(
    "DELETE FROM alert_routes WHERE check_id = $1 AND project_id = $2",
    check,
    source
  )
  .execute(&mut **tx)
  .await?;
  if routes.rows_affected() > 0 {
    publish(&mut **tx, org, Some(source), EventKind::AlertingUpdated, json!({})).await?;
  }
  Ok(())
}

/// Moves every planned check in one transaction.
async fn apply(
  state: &AppState,
  access: &ProjectAccess,
  target: Uuid,
  target_slug: &str,
  planned: &[Planned],
) -> ApiResult<()> {
  let source = access.project_id;
  let mut tx = state.db.begin().await?;
  let moving: Vec<Uuid> = planned.iter().map(|plan| plan.check.id).collect();
  hold_schedules(&mut tx, Scheduled::Checks(&moving)).await?;
  for plan in planned {
    let id = plan.check.id;
    hold_usable(&mut tx, target, &plan.check.locations, "checks").await?;
    leave_alerting(&mut tx, access.org_id, source, id).await?;
    let moved = sqlx::query_scalar!(
      "UPDATE checks SET project_id = $3, environment_id = $4, tunnel_id = $5, version = version + 1, updated_at = now()
       WHERE id = $1 AND project_id = $2 RETURNING id",
      id,
      source,
      target,
      plan.environment.as_ref().map(|(id, _)| *id),
      plan.tunnel.as_ref().map(|(id, _)| *id),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if moved.is_none() {
      return Err(ApiError::Conflict(format!(
        "{} changed project while it was being moved; try again",
        plan.check.name
      )));
    }
    sqlx::query!("UPDATE incidents SET project_id = $2 WHERE check_id = $1", id, target)
      .execute(&mut *tx)
      .await?;
    let tests = sqlx::query_scalar!(
      "UPDATE tests SET project_id = $3 WHERE project_id = $2 AND source = $1 RETURNING id",
      check_source(id),
      source,
      target,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE visual_baselines SET project_id = $2 WHERE test_id = ANY($1)",
      &tests,
      target
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE visual_comparisons SET project_id = $2 WHERE check_id = $1",
      id,
      target
    )
    .execute(&mut *tx)
    .await?;
    let changes = crate::api::check_edits::record_version(&mut tx, id, access).await?;
    let entry = json!({ "name": plan.check.name, "from": access.project_slug, "to": target_slug,
                        "changes": changes });
    audit::record(&mut *tx, access, "check.moved", id, entry.clone()).await?;
    audit::write(
      &mut *tx,
      audit::Scope::Project {
        org: access.org_id,
        project: target,
      },
      audit::Actor::from(&access.org),
      "check.moved",
      id,
      entry,
    )
    .await?;
    for project in [source, target] {
      publish(
        &mut *tx,
        access.org_id,
        Some(project),
        EventKind::CheckUpdated,
        json!({ "checkId": id, "change": "moved", "to": target_slug }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  Ok(())
}
