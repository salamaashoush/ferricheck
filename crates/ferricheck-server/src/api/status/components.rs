//! A status page's components: names customers understand, each following
//! any number of checks.

use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::changed;
use super::pages::{lock, visible};
use super::public::ComponentStatus;
use super::reports::ComponentImpact;
use crate::extract::{Json, Path};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_components, create_component))
    .routes(routes!(update_component, delete_component))
    .routes(routes!(order_components))
}

const MAX_COMPONENTS: i64 = 100;
const MAX_CHECKS: usize = 50;

/// A check a component follows, as the caller sees it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusComponentCheck {
  pub id: Uuid,
  pub name: String,
  pub kind: String,
  pub project_slug: String,
  /// The check's open incident, if it has one.
  pub incident_id: Option<Uuid>,
  pub incident_number: Option<i32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusComponent {
  pub id: Uuid,
  pub name: String,
  pub description: String,
  pub group_name: String,
  /// The checks it follows in projects the caller reaches.
  pub checks: Vec<StatusComponentCheck>,
  /// Checks it follows in projects the caller does not reach.
  pub hidden_checks: i64,
  pub automation: Automation,
  /// What the public page shows for it now.
  pub status: ComponentStatus,
}

/// What a component does when one of its checks opens an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationMode {
  /// Nothing; a person writes every report.
  Off,
  /// Draft a report for a person to publish.
  Draft,
  /// Publish a report at once.
  Publish,
}

impl AutomationMode {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Off => "off",
      Self::Draft => "draft",
      Self::Publish => "publish",
    }
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
  pub mode: AutomationMode,
  /// What the report says the component suffers: `degraded`,
  /// `partial_outage` or `major_outage`.
  pub impact: ComponentImpact,
  /// A failure within this many minutes of an automatic report resolving
  /// reopens it rather than writing another.
  pub cooldown_minutes: i32,
  /// The report's first update; `{component}` names the components. Empty
  /// for the default.
  pub first_message: String,
  /// The update that resolves it; empty for the default.
  pub last_message: String,
  /// Tell subscribers.
  pub notify: bool,
}

impl Default for Automation {
  fn default() -> Self {
    Self {
      mode: AutomationMode::Draft,
      impact: ComponentImpact::PartialOutage,
      cooldown_minutes: 30,
      first_message: String::new(),
      last_message: String::new(),
      notify: true,
    }
  }
}

fn automation(input: &Automation) -> ApiResult<()> {
  if input.impact == ComponentImpact::Maintenance {
    return Err(ApiError::invalid(
      "automation",
      "a failing check is degraded, a partial outage or a major outage",
    ));
  }
  if !(0..=1440).contains(&input.cooldown_minutes) {
    return Err(ApiError::invalid("automation", "the cool-down is 0 to 1440 minutes"));
  }
  if input.first_message.chars().count() > 2000 || input.last_message.chars().count() > 2000 {
    return Err(ApiError::invalid("automation", "messages are at most 2000 characters"));
  }
  Ok(())
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusComponentInput {
  pub name: String,
  #[serde(default)]
  pub description: String,
  #[serde(default)]
  pub group_name: String,
  /// The checks it follows. Checks in projects the caller does not reach
  /// are not theirs to drop, and stay.
  #[serde(default)]
  pub check_ids: Vec<Uuid>,
  /// Left out, a new component drafts reports and a changed one keeps its
  /// setting.
  pub automation: Option<Automation>,
}

/// The page's components the caller sees, in order: those following no
/// check, and those following at least one check of a project the caller
/// reaches (for a member, any project not waiting in deletion).
pub(crate) async fn components(state: &AppState, access: &OrgAccess, page: Uuid) -> ApiResult<Vec<StatusComponent>> {
  let rows = sqlx::query!(
    r#"SELECT sc.id, sc.name, sc.description, sc.group_name, sc.automation, sc.automation_impact,
              sc.cooldown_minutes, sc.first_message, sc.last_message, sc.automation_notify,
              (SELECT rc.impact FROM status_report_components rc JOIN status_reports r ON r.id = rc.report_id
               WHERE rc.component_id = sc.id AND NOT r.draft
               ORDER BY array_position(ARRAY['major_outage', 'partial_outage', 'degraded', 'maintenance'], rc.impact)
               LIMIT 1) AS impact,
              (SELECT count(*) FROM status_component_checks cc JOIN checks c ON c.id = cc.check_id
               JOIN projects p ON p.id = c.project_id
               WHERE cc.component_id = sc.id
                 AND (p.deleted_at IS NOT NULL OR NOT ($2::uuid[] IS NULL OR c.project_id = ANY($2)))) AS "hidden!",
              (SELECT count(*) FROM status_component_checks cc WHERE cc.component_id = sc.id) AS "all_checks!"
       FROM status_components sc WHERE sc.page_id = $1 ORDER BY sc.position"#,
    page,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  let checks = sqlx::query!(
    r#"SELECT cc.component_id, c.id, c.name, c.kind, p.slug AS project_slug, i.id AS "incident_id?",
              i.number AS "incident_number?"
       FROM status_component_checks cc
       JOIN status_components sc ON sc.id = cc.component_id
       JOIN checks c ON c.id = cc.check_id
       JOIN projects p ON p.id = c.project_id
       LEFT JOIN incidents i ON i.check_id = c.id AND i.status <> 'resolved'
       WHERE sc.page_id = $1 AND p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR c.project_id = ANY($2))
       ORDER BY p.slug, c.name"#,
    page,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  rows
    .into_iter()
    .filter(|row| row.all_checks == 0 || row.hidden < row.all_checks)
    .map(|row| {
      Ok(StatusComponent {
        checks: checks
          .iter()
          .filter(|check| check.component_id == row.id)
          .map(|check| StatusComponentCheck {
            id: check.id,
            name: check.name.clone(),
            kind: check.kind.clone(),
            project_slug: check.project_slug.clone(),
            incident_id: check.incident_id,
            incident_number: check.incident_number,
          })
          .collect(),
        automation: Automation {
          mode: match row.automation.as_str() {
            "off" => AutomationMode::Off,
            "publish" => AutomationMode::Publish,
            _ => AutomationMode::Draft,
          },
          impact: row.automation_impact.parse()?,
          cooldown_minutes: row.cooldown_minutes,
          first_message: row.first_message,
          last_message: row.last_message,
          notify: row.automation_notify,
        },
        status: ComponentStatus::of(row.impact.as_deref().map(str::parse).transpose()?),
        id: row.id,
        name: row.name,
        description: row.description,
        group_name: row.group_name,
        hidden_checks: row.hidden,
      })
    })
    .collect::<ApiResult<_>>()
}

/// List a page's components.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/components", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<StatusComponent>)))]
async fn list_components(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Page<StatusComponent>>> {
  let (_, id) = path;
  visible(&state, &access, id).await?;
  Ok(Json(Page::all(components(&state, &access, id).await?)))
}

/// Checks that `ids` are distinct checks of projects the caller reaches.
async fn reachable_checks(tx: &mut Transaction<'_, Postgres>, access: &OrgAccess, ids: &[Uuid]) -> ApiResult<()> {
  if ids.len() > MAX_CHECKS {
    return Err(ApiError::invalid("checkIds", format!("at most {MAX_CHECKS} checks")));
  }
  let mut distinct = ids.to_vec();
  distinct.sort_unstable();
  distinct.dedup();
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM checks c JOIN projects p ON p.id = c.project_id
       WHERE c.org_id = $1 AND c.id = ANY($2) AND p.deleted_at IS NULL
         AND ($3::uuid[] IS NULL OR c.project_id = ANY($3))"#,
    access.org_id,
    &distinct,
    access.reachable(),
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != distinct.len() {
    return Err(ApiError::invalid("checkIds", "one of the checks does not exist"));
  }
  Ok(())
}

/// Sets the component's checks to `ids`, keeping those the caller does not
/// reach.
async fn set_checks(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  component: Uuid,
  ids: &[Uuid],
) -> ApiResult<()> {
  reachable_checks(tx, access, ids).await?;
  sqlx::query!(
    r#"DELETE FROM status_component_checks cc USING checks c, projects p
       WHERE cc.component_id = $1 AND c.id = cc.check_id AND p.id = c.project_id AND p.deleted_at IS NULL
         AND ($2::uuid[] IS NULL OR c.project_id = ANY($2)) AND NOT (cc.check_id = ANY($3))"#,
    component,
    access.reachable(),
    ids,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO status_component_checks (component_id, check_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
    component,
    ids,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

fn validated(input: &StatusComponentInput) -> ApiResult<(String, String, String)> {
  let name = required("name", &input.name, 100)?;
  let description = input.description.trim().to_owned();
  if description.chars().count() > 500 {
    return Err(ApiError::invalid("description", "at most 500 characters"));
  }
  let group = input.group_name.trim().to_owned();
  if group.chars().count() > 100 {
    return Err(ApiError::invalid("groupName", "at most 100 characters"));
  }
  Ok((name, description, group))
}

/// Add a component.
///
/// Adds a component at the end of the page.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/components", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = StatusComponentInput,
  responses((status = 201, body = Page<StatusComponent>)))]
async fn create_component(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<StatusComponentInput>,
) -> ApiResult<(StatusCode, Json<Page<StatusComponent>>)> {
  let (_, page) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let (name, description, group) = validated(&input)?;
  let automate = input.automation.clone().unwrap_or_default();
  automation(&automate)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  let count = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM status_components WHERE page_id = $1"#,
    page
  )
  .fetch_one(&mut *tx)
  .await?;
  if count >= MAX_COMPONENTS {
    return Err(ApiError::Unprocessable(format!(
      "a page has at most {MAX_COMPONENTS} components"
    )));
  }
  let id = sqlx::query_scalar!(
    r#"INSERT INTO status_components (page_id, name, description, group_name, position, automation, automation_impact,
                                    cooldown_minutes, first_message, last_message, automation_notify)
       VALUES ($1, $2, $3, $4, (SELECT coalesce(max(position) + 1, 0) FROM status_components WHERE page_id = $1),
               $5, $6, $7, $8, $9, $10)
       RETURNING id"#,
    page,
    name,
    description,
    group,
    automate.mode.as_str(),
    automate.impact.as_str(),
    automate.cooldown_minutes,
    automate.first_message.trim(),
    automate.last_message.trim(),
    automate.notify,
  )
  .fetch_one(&mut *tx)
  .await?;
  set_checks(&mut tx, &access, id, &input.check_ids).await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.component_created",
    id,
    json!({ "pageId": page, "name": name, "checks": input.check_ids }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(Page::all(components(&state, &access, page).await?)),
  ))
}

/// One of the page's components, locked for a change.
async fn owned(tx: &mut Transaction<'_, Postgres>, access: &OrgAccess, page: Uuid, id: Uuid) -> ApiResult<()> {
  lock(tx, access.org_id, page).await?;
  sqlx::query_scalar!(
    "SELECT id FROM status_components WHERE id = $1 AND page_id = $2 FOR UPDATE",
    id,
    page
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("component"))?;
  Ok(())
}

/// Replace a component.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/status-pages/{id}/components/{component}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("component" = Uuid, Path)), request_body = StatusComponentInput,
  responses((status = 200, body = Page<StatusComponent>)))]
async fn update_component(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
  Json(input): Json<StatusComponentInput>,
) -> ApiResult<Json<Page<StatusComponent>>> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let (name, description, group) = validated(&input)?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  sqlx::query!(
    "UPDATE status_components SET name = $2, description = $3, group_name = $4 WHERE id = $1",
    id,
    name,
    description,
    group,
  )
  .execute(&mut *tx)
  .await?;
  if let Some(automate) = &input.automation {
    automation(automate)?;
    sqlx::query!(
      r#"UPDATE status_components SET automation = $2, automation_impact = $3, cooldown_minutes = $4,
                first_message = $5, last_message = $6, automation_notify = $7
         WHERE id = $1"#,
      id,
      automate.mode.as_str(),
      automate.impact.as_str(),
      automate.cooldown_minutes,
      automate.first_message.trim(),
      automate.last_message.trim(),
      automate.notify,
    )
    .execute(&mut *tx)
    .await?;
  }
  set_checks(&mut tx, &access, id, &input.check_ids).await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.component_updated",
    id,
    json!({ "pageId": page, "name": name, "checks": input.check_ids }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(Page::all(components(&state, &access, page).await?)))
}

/// Delete a component.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/status-pages/{id}/components/{component}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("component" = Uuid, Path)),
  responses((status = 200, body = Page<StatusComponent>)))]
async fn delete_component(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<Json<Page<StatusComponent>>> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  let name = sqlx::query_scalar!("DELETE FROM status_components WHERE id = $1 RETURNING name", id)
    .fetch_one(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.component_deleted",
    id,
    json!({ "pageId": page, "name": name }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(Page::all(components(&state, &access, page).await?)))
}

/// Order a page's components.
///
/// Puts the page's components in the order given. Components the caller
/// does not see keep their place after the component they followed.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/status-pages/{id}/components/order", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = Vec<Uuid>,
  responses((status = 200, body = Page<StatusComponent>)))]
async fn order_components(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(order): Json<Vec<Uuid>>,
) -> ApiResult<Json<Page<StatusComponent>>> {
  let (_, page) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  let shown: Vec<Uuid> = components(&state, &access, page)
    .await?
    .into_iter()
    .map(|c| c.id)
    .collect();
  let mut given = order.clone();
  given.sort_unstable();
  let mut expected = shown.clone();
  expected.sort_unstable();
  if given != expected {
    return Err(ApiError::invalid("order", "name every component of the page once"));
  }
  let before = sqlx::query_scalar!(
    "SELECT id FROM status_components WHERE page_id = $1 ORDER BY position",
    page
  )
  .fetch_all(&mut *tx)
  .await?;
  let marked = before.into_iter().map(|id| (id, shown.contains(&id)));
  let ordered = keep_hidden(marked, order);
  for (position, id) in ordered.iter().enumerate() {
    sqlx::query!(
      "UPDATE status_components SET position = $2 WHERE id = $1",
      id,
      i32::try_from(position).unwrap_or(i32::MAX),
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "status_page.components_ordered",
    page,
    json!({ "order": ordered }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(Page::all(components(&state, &access, page).await?)))
}

/// `layout` with the items of `before` the caller could not see (`false`
/// beside them) put back, each after the nearest item before it that stays,
/// or first when none does.
fn keep_hidden(before: impl IntoIterator<Item = (Uuid, bool)>, layout: Vec<Uuid>) -> Vec<Uuid> {
  let mut after: Vec<(Option<Uuid>, Uuid)> = Vec::new();
  let mut anchor = None;
  for (id, shown) in before {
    if shown {
      if layout.contains(&id) {
        anchor = Some(id);
      }
    } else {
      after.push((anchor, id));
    }
  }
  let mut out: Vec<Uuid> = Vec::with_capacity(layout.len() + after.len());
  let hidden_after = |anchor: Option<Uuid>, out: &mut Vec<Uuid>, after: &mut Vec<(Option<Uuid>, Uuid)>| {
    let (here, rest): (Vec<_>, Vec<_>) = std::mem::take(after).into_iter().partition(|(a, _)| *a == anchor);
    *after = rest;
    out.extend(here.into_iter().map(|(_, id)| id));
  };
  hidden_after(None, &mut out, &mut after);
  for id in layout {
    out.push(id);
    hidden_after(Some(id), &mut out, &mut after);
  }
  out.extend(after.into_iter().map(|(_, id)| id));
  out
}

/// Refuses to delete checks of `project` a status page shows, naming
/// where, so a component never silently loses what it follows.
pub(crate) async fn refuse_shown(tx: &mut Transaction<'_, Postgres>, project: Uuid, checks: &[Uuid]) -> ApiResult<()> {
  let shown = sqlx::query!(
    r#"SELECT c.name AS check_name, sc.name AS component, p.title AS page
       FROM status_component_checks cc
       JOIN checks c ON c.id = cc.check_id
       JOIN status_components sc ON sc.id = cc.component_id
       JOIN status_pages p ON p.id = sc.page_id
       WHERE cc.check_id = ANY($1) AND c.project_id = $2 ORDER BY c.name, p.title, sc.position"#,
    checks,
    project,
  )
  .fetch_all(&mut **tx)
  .await?;
  if shown.is_empty() {
    return Ok(());
  }
  // Worded like the other refusals of something in use: what uses it,
  // then what to do.
  let mut uses: Vec<(String, Vec<String>)> = Vec::new();
  for row in shown {
    let place = format!("{} on {}", row.component, row.page);
    match uses.last_mut() {
      Some((check, places)) if *check == row.check_name => places.push(place),
      _ => uses.push((row.check_name, vec![place])),
    }
  }
  let listed: Vec<String> = uses
    .iter()
    .map(|(check, places)| format!("{check} is used by {}", and_list(places)))
    .collect();
  let components: usize = uses.iter().map(|(_, places)| places.len()).sum();
  Err(ApiError::Conflict(format!(
    "{}; take {} off {} first",
    listed.join("; "),
    if uses.len() == 1 { "it" } else { "them" },
    if components == 1 {
      "that component"
    } else {
      "those components"
    },
  )))
}

fn and_list(items: &[String]) -> String {
  match items.split_last() {
    Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
    _ => items.concat(),
  }
}

#[cfg(test)]
mod tests {
  use super::keep_hidden;
  use uuid::Uuid;

  #[test]
  fn hidden_components_keep_their_place() {
    let [a, b, c, d] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
    // b is hidden after a; d hidden first.
    let before = vec![(d, false), (a, true), (b, false), (c, true)];
    assert_eq!(keep_hidden(before, vec![c, a]), vec![d, c, a, b]);
  }
}
