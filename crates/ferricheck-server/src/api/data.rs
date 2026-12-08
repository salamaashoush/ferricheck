//! What an organization keeps and for how long, and everything it has as
//! one file: retention and capture held under the plan's limits, and a
//! JSON Lines export of every record.

use axum::extract::State;
use axum::response::Response;
use chrono::Utc;
use futures::TryStreamExt;
use serde::Serialize;
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::json_lines;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::plans::{self, Allowance, DataControls, Limits};
use crate::state::AppState;

/// A download streams from one statement, which lasts as long as the
/// download does.
pub const EXPORT_TIMEOUT: &str = "1h";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_controls, set_controls))
    .routes(routes!(export))
}

/// An organization's plan and data controls, as stored.
pub async fn load<'e, E>(executor: E, org: Uuid) -> sqlx::Result<(String, DataControls)>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let row = sqlx::query!(
    "SELECT plan, run_retention_days, artifact_retention_days, video_retention_days, audit_retention_days,
            trace_capture, video_capture, session_replays
     FROM organizations WHERE id = $1",
    org
  )
  .fetch_one(executor)
  .await?;
  let days = |value: Option<i32>| value.and_then(|days| u32::try_from(days).ok());
  Ok((
    row.plan,
    DataControls {
      run_retention_days: days(row.run_retention_days),
      artifact_retention_days: days(row.artifact_retention_days),
      video_retention_days: days(row.video_retention_days),
      audit_retention_days: days(row.audit_retention_days),
      trace_capture: row.trace_capture.as_deref().and_then(Allowance::parse),
      video_capture: row.video_capture.as_deref().and_then(Allowance::parse),
      session_replays: row.session_replays,
    },
  ))
}

/// The plan's limits narrowed by the organization's own controls.
/// Callers with [`AppState`] should prefer [`effective_for`] so self-hosted
/// installs respect `plans_enabled` and `retention_days`.
pub async fn effective<'e, E>(executor: E, org: Uuid) -> sqlx::Result<Limits>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let (plan, controls) = load(executor, org).await?;
  let limits = if cfg!(feature = "cloud") {
    plans::limits(&plan)
  } else {
    plans::unrestricted(90)
  };
  Ok(limits.narrowed(&controls))
}

/// The organization's effective limits under `state`, narrowed by its own
/// data controls.
pub async fn effective_for<'e, E>(state: &AppState, executor: E, org: Uuid) -> sqlx::Result<Limits>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let (plan, controls) = load(executor, org).await?;
  Ok(state.effective_limits(&plan).narrowed(&controls))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DataSettings {
  /// What the organization chose; `null` fields take the plan's limit.
  pub controls: DataControls,
  /// What the plan allows at most.
  pub plan: Limits,
  /// What applies: the plan narrowed by the controls, and runs by the
  /// server's own retention too.
  pub effective: Limits,
}

async fn settings(state: &AppState, org: Uuid) -> ApiResult<DataSettings> {
  let (plan, controls) = load(&state.db, org).await?;
  let limits = state.effective_limits(&plan).detail_on(state.config.detail_days());
  let mut effective = limits.narrowed(&controls);
  effective.retention_days = effective.retention_days.min(state.config.retention_days);
  effective.run_detail_days = effective.run_detail_days.min(effective.retention_days);
  Ok(DataSettings {
    controls,
    plan: limits,
    effective,
  })
}

/// Get the data controls.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/data-controls", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = DataSettings)))]
async fn get_controls(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<DataSettings>> {
  Ok(Json(settings(&state, access.org_id).await?))
}

/// Replace the data controls.
///
/// Replaces the organization's data controls. A shorter artifact retention
/// also brings forward the expiry of artifacts already kept, counted from
/// the run that kept them; shorter run and audit retention apply at the
/// next hourly maintenance.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/data-controls", tag = "organizations", params(("org" = String, Path)),
  request_body = DataControls, responses((status = 200, body = DataSettings)))]
async fn set_controls(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(controls): Json<DataControls>,
) -> ApiResult<Json<DataSettings>> {
  access.require(OrgAction::OrganizationEdit)?;
  let mut tx = state.db.begin().await?;
  let (plan, before) = load(&mut *tx, access.org_id).await?;
  let limits = state.effective_limits(&plan);
  if let Some((field, message)) = controls.excess(&limits) {
    return Err(ApiError::invalid(field, message));
  }
  let days = |value: Option<u32>| value.map(|days| i32::try_from(days).unwrap_or(i32::MAX));
  sqlx::query!(
    "UPDATE organizations SET run_retention_days = $2, artifact_retention_days = $3, audit_retention_days = $4,
            trace_capture = $5, video_capture = $6, video_retention_days = $7, session_replays = $8
     WHERE id = $1",
    access.org_id,
    days(controls.run_retention_days),
    days(controls.artifact_retention_days),
    days(controls.audit_retention_days),
    controls.trace_capture.map(Allowance::as_str),
    controls.video_capture.map(Allowance::as_str),
    days(controls.video_retention_days),
    controls.session_replays,
  )
  .execute(&mut *tx)
  .await?;
  let (now, was) = (limits.narrowed(&controls), limits.narrowed(&before));
  if now.artifact_days < was.artifact_days {
    bring_forward(&mut tx, access.org_id, now.artifact_days, false).await?;
  }
  if now.video_days < was.video_days {
    bring_forward(&mut tx, access.org_id, now.video_days, true).await?;
  }
  let changes = audit::diff(
    &serde_json::to_value(before).map_err(anyhow::Error::from)?,
    &serde_json::to_value(controls).map_err(anyhow::Error::from)?,
  );
  audit::record(
    &mut *tx,
    &access,
    "organization.data_controls_updated",
    &access.slug,
    json!({ "changes": changes }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(settings(&state, access.org_id).await?))
}

/// Brings the expiry of the organization's kept artifacts, or of its videos
/// alone, forward to `days` after the job that kept them. Every artifact
/// key names that job, and its `UUIDv7` id says when it ran.
async fn bring_forward(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  days: u32,
  videos: bool,
) -> sqlx::Result<()> {
  sqlx::query!(
    r#"UPDATE artifact_expiry SET
         expires_at = least(expires_at,
                            uuid_extract_timestamp(substring(key FROM '/([0-9a-f-]{36})/[^/]+$')::uuid)
                              + make_interval(days => $2))
       WHERE starts_with(key, $1) AND substring(key FROM '/([0-9a-f-]{36})/[^/]+$') IS NOT NULL
         AND (NOT $3 OR key ~* '\.(webm|mp4)$')"#,
    format!("orgs/{org}/"),
    i32::try_from(days).unwrap_or(i32::MAX),
    videos,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Export the organization's data.
///
/// Everything the organization holds, as JSON Lines: one record per line,
/// each with a `type` and the columns it is stored with. Credentials stay
/// out: channel configurations, secret values, key and runner token hashes,
/// heartbeat tokens. Artifacts are listed on their runs, not included.
#[expect(
  clippy::too_many_lines,
  reason = "single streaming UNION ALL SQL query exporting every organization table"
)]
#[utoipa::path(get, path = "/api/v1/orgs/{org}/data-export", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, content_type = "application/x-ndjson", body = String)))]
async fn export(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Response> {
  access.require(OrgAction::OrganizationEdit)?;
  audit::record(&state.db, &access, "organization.exported", &access.slug, json!({})).await?;
  let db = state.db.clone();
  let org = access.org_id;
  let lines = async_stream::try_stream! {
    let mut tx = db.begin().await?;
    crate::allow_long(&mut *tx, EXPORT_TIMEOUT).await?;
    // UNION ALL runs its branches in turn and streams each as it goes, so
    // the export is one query that never holds the organization in memory.
    let mut rows = sqlx::query_scalar!(
      r#"SELECT line AS "line!" FROM (
           SELECT (jsonb_build_object('type', 'organization')
                   || (to_jsonb(o) - 'stripe_customer_id' - 'stripe_subscription_id'))::text AS line
           FROM organizations o WHERE o.id = $1
           UNION ALL
           SELECT jsonb_build_object('type', 'member', 'user_id', u.id, 'name', u.name, 'email', u.email,
                                     'role', m.role, 'created_at', m.created_at)::text
           FROM memberships m JOIN users u ON u.id = m.user_id WHERE m.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'invitation') || (to_jsonb(i) - 'org_id' - 'token_hash'))::text
           FROM invitations i WHERE i.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'project') || (to_jsonb(p) - 'org_id'))::text
           FROM projects p WHERE p.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'check', 'locations',
                     (SELECT coalesce(jsonb_agg(cl.location_id), '[]') FROM check_locations cl WHERE cl.check_id = c.id))
                   || (to_jsonb(c) - 'org_id' - 'ping_token'))::text
           FROM checks c WHERE c.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'check_version') || to_jsonb(v))::text
           FROM check_versions v JOIN checks c ON c.id = v.check_id WHERE c.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'environment') || (to_jsonb(e) - 'org_id'))::text
           FROM environments e WHERE e.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'variable') || (to_jsonb(v) - 'org_id' - 'ciphertext'))::text
           FROM variables v WHERE v.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'channel') || (to_jsonb(ch) - 'org_id' - 'config'))::text
           FROM alert_channels ch WHERE ch.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'alert_route') || (to_jsonb(r) - 'org_id'))::text
           FROM alert_routes r WHERE r.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'escalation_policy', 'steps',
                     (SELECT coalesce(jsonb_agg((to_jsonb(s) - 'policy_id') || jsonb_build_object('targets', (SELECT coalesce(jsonb_agg(jsonb_build_object('channel', t.channel_id) ORDER BY t.ordinal), '[]') FROM escalation_targets t WHERE t.policy_id = s.policy_id AND t.position = s.position)) ORDER BY s.position), '[]')
                      FROM escalation_steps s WHERE s.policy_id = p.id))
                   || (to_jsonb(p) - 'org_id'))::text
           FROM escalation_policies p WHERE p.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'maintenance_window', 'check_ids', maintenance_check_ids(w)) || (to_jsonb(w) - 'org_id'))::text
           FROM maintenance_windows w WHERE w.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'status_page',
                     'components', (SELECT coalesce(jsonb_agg((to_jsonb(sc) - 'page_id') || jsonb_build_object('check_ids', (SELECT coalesce(jsonb_agg(cc.check_id ORDER BY cc.check_id), '[]') FROM status_component_checks cc WHERE cc.component_id = sc.id)) ORDER BY sc.position), '[]')
                                    FROM status_components sc WHERE sc.page_id = sp.id),
                     'reports', (SELECT coalesce(jsonb_agg((to_jsonb(r) - 'page_id') || jsonb_build_object('updates', (SELECT coalesce(jsonb_agg(to_jsonb(u) - 'report_id' ORDER BY u.id), '[]') FROM status_report_updates u WHERE u.report_id = r.id)) ORDER BY r.id), '[]')
                                 FROM status_reports r WHERE r.page_id = sp.id))
                   || (to_jsonb(sp) - 'org_id'))::text
           FROM status_pages sp WHERE sp.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'incident',
                     'events', (SELECT coalesce(jsonb_agg(to_jsonb(e) - 'incident_id' ORDER BY e.id), '[]')
                                FROM incident_events e WHERE e.incident_id = i.id))
                   || (to_jsonb(i) - 'org_id'))::text
           FROM incidents i WHERE i.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'api_key') || (to_jsonb(k) - 'org_id' - 'token_hash'))::text
           FROM api_keys k WHERE k.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'location',
                     'runners', (SELECT coalesce(jsonb_agg(to_jsonb(rn) - 'token_hash' - 'location_id' ORDER BY rn.id), '[]')
                                 FROM runners rn WHERE rn.location_id = l.id))
                   || (to_jsonb(l) - 'org_id'))::text
           FROM locations l WHERE l.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'run') || (to_jsonb(r) - 'org_id'))::text
           FROM runs r WHERE r.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', h.kind) || h.hour)::text
           FROM check_history_export h JOIN checks c ON c.id = h.check_id WHERE c.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'suite_run') || (to_jsonb(s) - 'org_id'))::text FROM suite_runs s WHERE s.org_id = $1
           UNION ALL SELECT (jsonb_build_object('type', 'test') || (to_jsonb(t) - 'org_id'))::text FROM tests t WHERE t.org_id = $1
           UNION ALL SELECT (jsonb_build_object('type', 'test_result') || (to_jsonb(tr) - 'org_id'))::text
           FROM test_results tr WHERE tr.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'slo') || (to_jsonb(sl) - 'org_id'))::text
           FROM slos sl WHERE sl.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'change_event') || (to_jsonb(ce) - 'org_id'))::text
           FROM change_events ce WHERE ce.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'change_event_source')
                   || (to_jsonb(ces) - 'org_id' - 'secret_ciphertext'))::text
           FROM change_event_sources ces WHERE ces.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'audit_destination')
                   || (to_jsonb(ad) - 'org_id' - 'secret'))::text
           FROM audit_destinations ad WHERE ad.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'visual_mask') || (to_jsonb(vm) - 'org_id'))::text
           FROM visual_masks vm WHERE vm.org_id = $1
           UNION ALL
           SELECT (jsonb_build_object('type', 'audit') || audit_entry_json(a))::text
           FROM audit_log a WHERE a.org_id = $1
         ) export"#,
      org,
    )
    .fetch(&mut *tx);
    while let Some(line) = rows.try_next().await? {
      yield line;
    }
  };
  let filename = format!("{}-{}.jsonl", access.slug, Utc::now().format("%Y%m%d"));
  Ok(json_lines(&filename, lines))
}
