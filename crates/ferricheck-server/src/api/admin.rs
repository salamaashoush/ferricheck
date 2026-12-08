//! Operating the install: every organization at a glance, and plans set by
//! hand (Enterprise is sold outside Stripe). Staff only; the first account
//! on an install is staff.

use std::time::Instant;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::types::Page;
use crate::auth::{Actor, Auth};
use crate::config::Signup;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::plans::Plan;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(diagnostics))
    .routes(routes!(organizations))
    .routes(routes!(set_plan))
    .routes(routes!(retry_reports))
}

fn staff(auth: &Auth) -> ApiResult<Uuid> {
  match auth.0 {
    Actor::User {
      user_id,
      is_staff: true,
      ..
    } => Ok(user_id),
    _ => Err(ApiError::Forbidden("staff only")),
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgRow {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  /// The plan was assigned by staff rather than bought.
  pub assigned: bool,
  pub billing_status: Option<String>,
  pub members: i64,
  pub checks: i64,
  pub runs_30d: i64,
  pub created_at: DateTime<Utc>,
}

/// List every organization.
#[utoipa::path(get, path = "/api/v1/admin/organizations", tag = "organizations",
  params(crate::api::types::Cursor), responses((status = 200, body = Page<OrgRow>)))]
async fn organizations(
  State(state): State<AppState>,
  auth: Auth,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<OrgRow>>> {
  staff(&auth)?;
  let rows = sqlx::query_as!(
    OrgRow,
    r#"SELECT o.id, o.slug, o.name, o.plan, o.assigned_plan IS NOT NULL AS "assigned!", o.billing_status,
              o.created_at,
              (SELECT count(*) FROM memberships m WHERE m.org_id = o.id) AS "members!",
              (SELECT count(*) FROM checks c WHERE c.org_id = o.id) AS "checks!",
              (SELECT coalesce(sum(u.jobs), 0)::bigint FROM usage_hourly u
                WHERE u.org_id = o.id AND u.kind = 'run' AND u.hour >= now() - interval '30 days') AS "runs_30d!"
       FROM organizations o ORDER BY o.created_at DESC"#
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::after(rows, &cursor, |item| item.id)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PlanInput {
  /// The plan to assign, whatever a subscription says; `free` assigns
  /// none, so the plan follows the organization's subscription again.
  pub plan: Plan,
}

/// Set an organization's plan.
#[utoipa::path(put, path = "/api/v1/admin/organizations/{id}/plan", tag = "organizations",
  params(("id" = Uuid, Path)), request_body = PlanInput, responses((status = 204)))]
async fn set_plan(
  State(state): State<AppState>,
  auth: Auth,
  client: crate::auth::Client,
  Path(id): Path<Uuid>,
  Json(input): Json<PlanInput>,
) -> ApiResult<StatusCode> {
  let actor = staff(&auth)?;
  let assigned = (input.plan != Plan::Free).then(|| input.plan.as_str());
  let mut tx = state.db.begin().await?;
  let changed = sqlx::query!(
    "UPDATE organizations o SET assigned_plan = $2 FROM organizations old
     WHERE o.id = $1 AND old.id = o.id RETURNING old.plan AS previous, o.plan",
    id,
    assigned,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  crate::api::audit::write(
    &mut *tx,
    crate::api::audit::Scope::Org(id),
    crate::api::auth::person(actor, "session", &client),
    "billing.changed",
    &changed.plan,
    json!({ "from": changed.previous, "assigned": assigned, "by": "staff" }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    id,
    None,
    crate::events::EventKind::BillingUpdated,
    json!({ "plan": changed.plan }),
  )
  .await?;
  tx.commit().await?;
  crate::billing::meter::recompute(&state, id).await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Requeued {
  /// Reports set pending again.
  pub reports: i64,
}

/// Send refused usage reports again.
///
/// Sets every usage report Stripe refused pending again, once what it
/// named (a deleted customer, an inactive meter) is fixed, and every
/// cancellation of a deleted organization's subscription it refused.
#[utoipa::path(post, path = "/api/v1/admin/billing/reports/retry", tag = "organizations",
  responses((status = 200, body = Requeued)))]
async fn retry_reports(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Requeued>> {
  staff(&auth)?;
  let reports = sqlx::query!(
    "UPDATE billing_usage_reports SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?
  .rows_affected();
  sqlx::query!(
    "UPDATE billing_cancellations SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?;
  Ok(Json(Requeued {
    reports: i64::try_from(reports).unwrap_or(i64::MAX),
  }))
}

#[expect(
  clippy::struct_excessive_bools,
  reason = "public JSON API payload exposing independent instance health and capability flags"
)]
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceDiagnostics {
  /// Server version (`CARGO_PKG_VERSION`).
  pub version: String,
  /// Commit SHA this build was produced from (`FERRICHECK_BUILD_SHA`), if set.
  pub build_sha: Option<String>,
  /// Live database ping round-trip latency (`SELECT 1`) in milliseconds.
  pub db_latency_ms: f64,
  /// Count of successfully applied `SQLx` database migrations.
  pub migrations_applied: i64,
  /// Highest applied `SQLx` migration version, if any.
  pub latest_migration_version: Option<i64>,
  /// Artifact storage backend kind (`"s3"`, `"file"`, `"memory"`, or `"other"`).
  pub storage_kind: &'static str,
  /// Whether outbound SMTP email delivery is configured.
  pub email_enabled: bool,
  /// Whether a server-wide AI provider is configured.
  pub ai_configured: bool,
  /// Account signup mode (`"open"` or `"invite"`).
  pub signup_mode: &'static str,
  /// Whether outbound egress permits private and loopback addresses.
  pub allow_private_egress: bool,
  /// Whether custom SSRF egress policy rules are active.
  pub egress_has_custom_policy: bool,
  /// Non-revoked runners registered on this instance.
  pub runners_total: i64,
  /// Non-revoked runners seen within the last 60 seconds.
  pub runners_online: i64,
  /// Jobs currently queued and waiting for a runner.
  pub queued_jobs: i64,
  /// Jobs currently offered to or leased by a runner.
  pub running_jobs: i64,
  /// Total organizations on this instance.
  pub orgs_count: i64,
  /// Active (non-deleted) projects across all organizations.
  pub projects_count: i64,
  /// Total checks across all organizations.
  pub checks_count: i64,
  /// Total Service Level Objectives across all organizations.
  pub slos_count: i64,
  /// Open or acknowledged incidents across all organizations.
  pub open_incidents_count: i64,
}

/// Classifies a `FERRICHECK_STORAGE` URL into a non-secret backend kind without
/// exposing bucket names, paths, endpoints, or credentials.
#[must_use]
pub(crate) fn storage_kind_of(spec: &str) -> &'static str {
  let trimmed = spec.trim_start();
  if trimmed
    .get(..5)
    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("s3://"))
  {
    "s3"
  } else if trimmed
    .get(..7)
    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
  {
    "file"
  } else if trimmed.eq_ignore_ascii_case("memory://") {
    "memory"
  } else {
    "other"
  }
}

fn egress_has_custom_policy(policy: &crate::egress::EgressPolicy) -> bool {
  !policy.allow_cidrs.is_empty()
    || !policy.allow_hosts.is_empty()
    || !policy.deny_cidrs.is_empty()
    || policy.allow_metadata
}

/// Get instance diagnostics
///
/// Live database latency, applied migration state, fleet and queue metrics,
/// and non-secret deployment configuration flags for staff operators.
#[utoipa::path(
  get,
  path = "/api/v1/admin/diagnostics",
  tag = "organizations",
  responses((status = 200, body = InstanceDiagnostics))
)]
async fn diagnostics(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<InstanceDiagnostics>> {
  staff(&auth)?;

  let ping_started = Instant::now();
  // Static SQL with no user input.
  sqlx::query("SELECT 1").execute(&state.db).await?;
  let db_latency_ms = (ping_started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;

  // Static SQL with no user input.
  let (migrations_applied, latest_migration_version): (i64, Option<i64>) =
    sqlx::query_as("SELECT count(*)::bigint, max(version)::bigint FROM _sqlx_migrations WHERE success = true")
      .fetch_one(&state.db)
      .await?;

  // Static SQL with no user input.
  let counts = sqlx::query(
    "SELECT
       (SELECT count(*)::bigint FROM runners WHERE revoked_at IS NULL) AS runners_total,
       (SELECT count(*)::bigint FROM runners
         WHERE revoked_at IS NULL
           AND goodbye_at IS NULL
           AND last_seen_at > now() - interval '60 seconds') AS runners_online,
       (SELECT count(*)::bigint FROM jobs WHERE status = 'queued') AS queued_jobs,
       (SELECT count(*)::bigint FROM jobs WHERE status IN ('offered', 'leased')) AS running_jobs,
       (SELECT count(*)::bigint FROM organizations) AS orgs_count,
       (SELECT count(*)::bigint FROM projects WHERE deleted_at IS NULL) AS projects_count,
       (SELECT count(*)::bigint FROM checks) AS checks_count,
       (SELECT count(*)::bigint FROM slos) AS slos_count,
       (SELECT count(*)::bigint FROM incidents WHERE status <> 'resolved') AS open_incidents_count",
  )
  .fetch_one(&state.db)
  .await?;

  let policy = state.egress.policy();
  let signup_mode = match state.config.signup {
    Signup::Open => "open",
    Signup::Invite => "invite",
  };
  let build_sha = state
    .config
    .build_sha
    .as_deref()
    .map(str::trim)
    .filter(|sha| !sha.is_empty())
    .map(str::to_owned);

  Ok(Json(InstanceDiagnostics {
    version: env!("CARGO_PKG_VERSION").to_owned(),
    build_sha,
    db_latency_ms,
    migrations_applied,
    latest_migration_version,
    storage_kind: storage_kind_of(&state.config.storage),
    email_enabled: state.mailer.configured(),
    ai_configured: state.ai.has_server_key(),
    signup_mode,
    allow_private_egress: policy.allow_private,
    egress_has_custom_policy: egress_has_custom_policy(policy),
    runners_total: counts.try_get("runners_total")?,
    runners_online: counts.try_get("runners_online")?,
    queued_jobs: counts.try_get("queued_jobs")?,
    running_jobs: counts.try_get("running_jobs")?,
    orgs_count: counts.try_get("orgs_count")?,
    projects_count: counts.try_get("projects_count")?,
    checks_count: counts.try_get("checks_count")?,
    slos_count: counts.try_get("slos_count")?,
    open_incidents_count: counts.try_get("open_incidents_count")?,
  }))
}

#[cfg(test)]
mod tests {
  use super::{InstanceDiagnostics, egress_has_custom_policy, storage_kind_of};
  use crate::egress::{EgressPolicy, IpNet};

  #[test]
  fn storage_kind_classifies_without_leaking_paths_or_buckets() {
    assert_eq!(storage_kind_of("s3://private-prod-bucket/artifacts"), "s3");
    assert_eq!(storage_kind_of("  S3://bucket-only"), "s3");
    assert_eq!(storage_kind_of("file:///var/lib/ferricheck/artifacts"), "file");
    assert_eq!(storage_kind_of("file://./data/artifacts"), "file");
    assert_eq!(storage_kind_of("memory://"), "memory");
    assert_eq!(storage_kind_of("https://example.com"), "other");
    assert_eq!(storage_kind_of("🔥://utf8-boundary-test"), "other");
  }

  #[test]
  fn egress_custom_policy_detects_granular_rules_only() {
    assert!(!egress_has_custom_policy(&EgressPolicy::default()));
    assert!(!egress_has_custom_policy(&EgressPolicy::from_allow_private(true)));

    let with_cidr = EgressPolicy {
      allow_cidrs: vec!["10.0.0.0/8".parse::<IpNet>().unwrap()],
      ..EgressPolicy::default()
    };
    assert!(egress_has_custom_policy(&with_cidr));

    let with_host = EgressPolicy {
      allow_hosts: vec!["*.corp.internal".to_owned()],
      ..EgressPolicy::default()
    };
    assert!(egress_has_custom_policy(&with_host));

    let with_deny = EgressPolicy {
      deny_cidrs: vec!["192.168.0.0/16".parse::<IpNet>().unwrap()],
      ..EgressPolicy::default()
    };
    assert!(egress_has_custom_policy(&with_deny));

    let with_metadata = EgressPolicy {
      allow_metadata: true,
      ..EgressPolicy::default()
    };
    assert!(egress_has_custom_policy(&with_metadata));
  }

  #[test]
  fn instance_diagnostics_serializes_camel_case_with_zero_secrets() {
    let payload = InstanceDiagnostics {
      version: "0.1.0".to_owned(),
      build_sha: Some("abc1234".to_owned()),
      db_latency_ms: 1.42,
      migrations_applied: 233,
      latest_migration_version: Some(233),
      storage_kind: "s3",
      email_enabled: true,
      ai_configured: true,
      signup_mode: "invite",
      allow_private_egress: false,
      egress_has_custom_policy: true,
      runners_total: 4,
      runners_online: 3,
      queued_jobs: 2,
      running_jobs: 1,
      orgs_count: 5,
      projects_count: 12,
      checks_count: 84,
      slos_count: 9,
      open_incidents_count: 1,
    };
    let json = serde_json::to_value(&payload).unwrap();
    let obj = json.as_object().unwrap();

    assert_eq!(obj["version"], "0.1.0");
    assert_eq!(obj["buildSha"], "abc1234");
    assert_eq!(obj["dbLatencyMs"], 1.42);
    assert_eq!(obj["migrationsApplied"], 233);
    assert_eq!(obj["latestMigrationVersion"], 233);
    assert_eq!(obj["storageKind"], "s3");
    assert_eq!(obj["emailEnabled"], true);
    assert_eq!(obj["aiConfigured"], true);
    assert_eq!(obj["signupMode"], "invite");
    assert_eq!(obj["allowPrivateEgress"], false);
    assert_eq!(obj["egressHasCustomPolicy"], true);
    assert_eq!(obj["runnersTotal"], 4);
    assert_eq!(obj["runnersOnline"], 3);
    assert_eq!(obj["queuedJobs"], 2);
    assert_eq!(obj["runningJobs"], 1);
    assert_eq!(obj["orgsCount"], 5);
    assert_eq!(obj["projectsCount"], 12);
    assert_eq!(obj["checksCount"], 84);
    assert_eq!(obj["slosCount"], 9);
    assert_eq!(obj["openIncidentsCount"], 1);

    for forbidden in [
      "databaseUrl",
      "secretKey",
      "smtpUrl",
      "anthropicApiKey",
      "openaiApiKey",
      "bedrockBearerToken",
      "storageUrl",
      "allowCidrs",
      "allowHosts",
      "denyCidrs",
    ] {
      assert!(
        !obj.contains_key(forbidden),
        "diagnostics response must never expose {forbidden}"
      );
    }
  }
}
