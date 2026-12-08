//! Organization-scoped Prometheus exposition endpoint (`/api/v1/orgs/{org}/metrics`).
//!
//! Exports live synthetic check health, last run durations, and Service Level
//! Objective (SLO) targets, attainment, error budgets, and burn rates for every
//! project the authenticated caller can read.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::OrgAccess;
use crate::engine::slos::{SloRow, evaluate_slo_from_db};
use crate::error::ApiResult;
use crate::state::AppState;

/// Standard Prometheus text exposition format 0.0.4 media type.
pub const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

const METRICS_CACHE_TTL: Duration = Duration::from_secs(15);
const METRICS_CACHE_MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MetricsCacheKey {
  org_id: Uuid,
  /// Order-independent digest of reachable project IDs (`None` = unrestricted org scope).
  reachable_hash: Option<[u8; 16]>,
}

impl MetricsCacheKey {
  fn new(org_id: Uuid, reachable: Option<&[Uuid]>) -> Self {
    let reachable_hash = reachable.map(|projects| {
      let mut sorted = projects.to_vec();
      sorted.sort_unstable();
      sorted.dedup();
      let mut hasher = Sha256::new();
      for id in sorted {
        hasher.update(id.as_bytes());
      }
      let digest = hasher.finalize();
      let mut out = [0_u8; 16];
      out.copy_from_slice(&digest[..16]);
      out
    });
    Self { org_id, reachable_hash }
  }
}

struct CachedMetrics {
  body: String,
  expires_at: Instant,
}

struct MetricsCache {
  ttl: Duration,
  max_entries: usize,
  entries: Mutex<HashMap<MetricsCacheKey, CachedMetrics>>,
}

impl MetricsCache {
  fn new(ttl: Duration, max_entries: usize) -> Self {
    Self {
      ttl,
      max_entries: max_entries.max(1),
      entries: Mutex::new(HashMap::new()),
    }
  }

  fn get(&self, key: MetricsCacheKey) -> Option<String> {
    self.get_at(key, Instant::now())
  }

  fn get_at(&self, key: MetricsCacheKey, now: Instant) -> Option<String> {
    let mut entries = self.entries.lock();
    if let Some(cached) = entries.get(&key) {
      if now < cached.expires_at {
        return Some(cached.body.clone());
      }
      entries.remove(&key);
    }
    None
  }

  fn insert(&self, key: MetricsCacheKey, body: String) {
    self.insert_at(key, body, Instant::now());
  }

  fn insert_at(&self, key: MetricsCacheKey, body: String, now: Instant) {
    let mut entries = self.entries.lock();
    if entries.len() >= self.max_entries && !entries.contains_key(&key) {
      entries.retain(|_, value| now < value.expires_at);
      if entries.len() >= self.max_entries
        && let Some(oldest_key) = entries
          .iter()
          .min_by_key(|(_, value)| value.expires_at)
          .map(|(k, _)| *k)
      {
        entries.remove(&oldest_key);
      }
    }
    entries.insert(
      key,
      CachedMetrics {
        body,
        expires_at: now + self.ttl,
      },
    );
  }
}

static METRICS_CACHE: OnceLock<MetricsCache> = OnceLock::new();

fn metrics_cache() -> &'static MetricsCache {
  METRICS_CACHE.get_or_init(|| MetricsCache::new(METRICS_CACHE_TTL, METRICS_CACHE_MAX_ENTRIES))
}

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(org_metrics))
}

/// One live check/location state sample for Prometheus exposition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckMetricSample {
  pub check_id: Uuid,
  pub project: String,
  pub check: String,
  pub kind: String,
  pub location: String,
  pub status: String,
  pub last_duration_ms: i32,
}

/// One burn-rate rule sample for an SLO.
#[derive(Debug, Clone, PartialEq)]
pub struct SloBurnRateSample {
  pub rule: String,
  pub burn_rate: f64,
}

/// One live SLO evaluation sample for Prometheus exposition.
#[derive(Debug, Clone, PartialEq)]
pub struct SloMetricSample {
  pub slo_id: Uuid,
  pub project: String,
  pub slo: String,
  pub target_ratio: f64,
  pub attainment_ratio: f64,
  pub error_budget_remaining_ratio: f64,
  pub burn_rates: Vec<SloBurnRateSample>,
}

#[derive(sqlx::FromRow)]
struct CheckStateRow {
  check_id: Uuid,
  project: String,
  check_name: String,
  kind: String,
  location: String,
  status: String,
  last_duration_ms: i32,
}

#[derive(sqlx::FromRow)]
struct OrgSloRow {
  id: Uuid,
  org_id: Uuid,
  project_id: Uuid,
  project_slug: String,
  name: String,
  description: String,
  check_ids: Vec<Uuid>,
  sli_kind: String,
  latency_threshold_ms: Option<i32>,
  target_pct: f64,
  window_days: i32,
  burn_rate_rules: serde_json::Value,
  min_runs_for_alert: i32,
  enabled: bool,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
}

impl OrgSloRow {
  fn into_parts(self) -> (String, SloRow) {
    let project_slug = self.project_slug;
    let row = SloRow {
      id: self.id,
      org_id: self.org_id,
      project_id: self.project_id,
      name: self.name,
      description: self.description,
      check_ids: self.check_ids,
      sli_kind: self.sli_kind,
      latency_threshold_ms: self.latency_threshold_ms,
      target_pct: self.target_pct,
      window_days: self.window_days,
      burn_rate_rules: self.burn_rate_rules,
      min_runs_for_alert: self.min_runs_for_alert,
      enabled: self.enabled,
      created_at: self.created_at,
      updated_at: self.updated_at,
    };
    (project_slug, row)
  }
}

/// Escapes a Prometheus label value according to the 0.0.4 text format:
/// backslashes (`\`), double quotes (`"`), and newlines (`\n`).
#[must_use]
pub fn escape_label_value(value: &str) -> String {
  let mut escaped = String::with_capacity(value.len());
  for ch in value.chars() {
    match ch {
      '\\' => escaped.push_str("\\\\"),
      '"' => escaped.push_str("\\\""),
      '\n' => escaped.push_str("\\n"),
      other => escaped.push(other),
    }
  }
  escaped
}

/// Maps a persisted check status string to its `ferricheck_check_up` gauge value:
/// `1` for passing/passed, `0.5` for degraded, `0` for failing/failed/error.
#[must_use]
pub fn check_up_value(status: &str) -> f64 {
  match status {
    "passed" | "passing" => 1.0,
    "degraded" => 0.5,
    _ => 0.0,
  }
}

fn write_header(out: &mut String, name: &str, help: &str) {
  let _ = writeln!(out, "# HELP {name} {help}");
  let _ = writeln!(out, "# TYPE {name} gauge");
}

fn write_sample(out: &mut String, name: &str, labels: &[(&str, &str)], value: f64) {
  let normalized = if !value.is_finite() || value == 0.0 { 0.0 } else { value };
  let _ = write!(out, "{name}{{");
  for (index, (key, val)) in labels.iter().enumerate() {
    if index > 0 {
      out.push(',');
    }
    let _ = write!(out, "{key}=\"{}\"", escape_label_value(val));
  }
  let _ = writeln!(out, "}} {normalized}");
}

fn render_check_metrics(out: &mut String, checks: &[CheckMetricSample]) {
  write_header(
    out,
    "ferricheck_check_up",
    "Current synthetic check health per location (1=passing, 0.5=degraded, 0=failing/error).",
  );
  for sample in checks {
    let check_id = sample.check_id.to_string();
    write_sample(
      out,
      "ferricheck_check_up",
      &[
        ("project", &sample.project),
        ("check_id", &check_id),
        ("check", &sample.check),
        ("kind", &sample.kind),
        ("location", &sample.location),
      ],
      check_up_value(&sample.status),
    );
  }

  write_header(
    out,
    "ferricheck_check_last_duration_seconds",
    "Duration of the most recent synthetic check run in seconds.",
  );
  for sample in checks {
    let check_id = sample.check_id.to_string();
    let seconds = f64::from(sample.last_duration_ms.max(0)) / 1000.0;
    write_sample(
      out,
      "ferricheck_check_last_duration_seconds",
      &[
        ("project", &sample.project),
        ("check_id", &check_id),
        ("check", &sample.check),
        ("kind", &sample.kind),
        ("location", &sample.location),
      ],
      seconds,
    );
  }
}

fn render_slo_metrics(out: &mut String, slos: &[SloMetricSample]) {
  write_header(
    out,
    "ferricheck_slo_target_ratio",
    "Configured Service Level Objective target as a ratio between 0 and 1.",
  );
  for sample in slos {
    let slo_id = sample.slo_id.to_string();
    write_sample(
      out,
      "ferricheck_slo_target_ratio",
      &[("project", &sample.project), ("slo_id", &slo_id), ("slo", &sample.slo)],
      sample.target_ratio,
    );
  }

  write_header(
    out,
    "ferricheck_slo_attainment_ratio",
    "Current Service Level Objective attainment over its rolling window as a ratio between 0 and 1.",
  );
  for sample in slos {
    let slo_id = sample.slo_id.to_string();
    write_sample(
      out,
      "ferricheck_slo_attainment_ratio",
      &[("project", &sample.project), ("slo_id", &slo_id), ("slo", &sample.slo)],
      sample.attainment_ratio,
    );
  }

  write_header(
    out,
    "ferricheck_slo_error_budget_remaining_ratio",
    "Remaining Service Level Objective error budget as a ratio (1=full budget, 0=exhausted, negative=overspent).",
  );
  for sample in slos {
    let slo_id = sample.slo_id.to_string();
    write_sample(
      out,
      "ferricheck_slo_error_budget_remaining_ratio",
      &[("project", &sample.project), ("slo_id", &slo_id), ("slo", &sample.slo)],
      sample.error_budget_remaining_ratio,
    );
  }

  write_header(
    out,
    "ferricheck_slo_burn_rate",
    "Current Service Level Objective long-window error budget burn rate multiplier per rule.",
  );
  for sample in slos {
    let slo_id = sample.slo_id.to_string();
    for rule in &sample.burn_rates {
      write_sample(
        out,
        "ferricheck_slo_burn_rate",
        &[
          ("project", &sample.project),
          ("slo_id", &slo_id),
          ("slo", &sample.slo),
          ("rule", &rule.rule),
        ],
        rule.burn_rate,
      );
    }
  }
}

/// Renders live check and SLO samples in Prometheus 0.0.4 text exposition format.
#[must_use]
pub fn render_prometheus(checks: &[CheckMetricSample], slos: &[SloMetricSample]) -> String {
  let mut out = String::new();
  render_check_metrics(&mut out, checks);
  render_slo_metrics(&mut out, slos);
  out
}

/// Export organization metrics
///
/// Exports live check health, latest check durations, and SLO targets,
/// attainment, remaining error budgets, and burn rates across every project
/// the caller can read. Requires `checks:read` scope when authenticated with an
/// API key.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/metrics",
  tag = "organizations",
  params(("org" = String, Path)),
  responses(
    (
      status = 200,
      description = "Prometheus text exposition (version 0.0.4)",
      content_type = "text/plain; version=0.0.4; charset=utf-8",
      body = String
    )
  )
)]
async fn org_metrics(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Response> {
  let reachable: Option<&[Uuid]> = access.reachable();
  let cache_key = MetricsCacheKey::new(access.org_id, reachable);
  if let Some(body) = metrics_cache().get(cache_key) {
    return Ok((StatusCode::OK, [(header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)], body).into_response());
  }

  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let check_rows: Vec<CheckStateRow> = sqlx::query_as(
    "SELECT c.id AS check_id,
            p.slug AS project,
            c.name AS check_name,
            c.kind,
            COALESCE(l.slug, s.location_id::text) AS location,
            s.status,
            s.last_duration_ms
     FROM check_state s
     JOIN checks c ON c.id = s.check_id
     JOIN projects p ON p.id = c.project_id
     LEFT JOIN locations l ON l.id = s.location_id
     WHERE c.org_id = $1
       AND c.enabled
       AND p.deleted_at IS NULL
       AND ($2::uuid[] IS NULL OR p.id = ANY($2))
     ORDER BY p.slug, c.name, c.id, location",
  )
  .bind(access.org_id)
  .bind(reachable)
  .fetch_all(&state.db)
  .await?;

  let checks: Vec<CheckMetricSample> = check_rows
    .into_iter()
    .map(|row| CheckMetricSample {
      check_id: row.check_id,
      project: row.project,
      check: row.check_name,
      kind: row.kind,
      location: row.location,
      status: row.status,
      last_duration_ms: row.last_duration_ms,
    })
    .collect();

  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let slo_rows: Vec<OrgSloRow> = sqlx::query_as(
    "SELECT s.id, s.org_id, s.project_id, p.slug AS project_slug, s.name, s.description,
            s.check_ids, s.sli_kind, s.latency_threshold_ms, s.target_pct, s.window_days,
            s.burn_rate_rules, s.min_runs_for_alert, s.enabled, s.created_at, s.updated_at
     FROM slos s
     JOIN projects p ON p.id = s.project_id
     WHERE s.org_id = $1
       AND s.enabled
       AND p.deleted_at IS NULL
       AND ($2::uuid[] IS NULL OR p.id = ANY($2))
     ORDER BY p.slug, s.name, s.id",
  )
  .bind(access.org_id)
  .bind(reachable)
  .fetch_all(&state.db)
  .await?;

  let now = Utc::now();
  let mut slos = Vec::with_capacity(slo_rows.len());
  for org_slo in slo_rows {
    let (project_slug, slo_row) = org_slo.into_parts();
    let evaluation = evaluate_slo_from_db(&state.db, &slo_row, now).await?;
    slos.push(SloMetricSample {
      slo_id: slo_row.id,
      project: project_slug,
      slo: slo_row.name,
      target_ratio: slo_row.target_pct / 100.0,
      attainment_ratio: evaluation.attainment_pct / 100.0,
      error_budget_remaining_ratio: evaluation.budget_remaining_pct / 100.0,
      burn_rates: evaluation
        .verdicts
        .into_iter()
        .map(|verdict| SloBurnRateSample {
          rule: verdict.rule_name,
          burn_rate: verdict.long_burn_rate,
        })
        .collect(),
    });
  }

  let body = render_prometheus(&checks, &slos);
  metrics_cache().insert(cache_key, body.clone());
  Ok((StatusCode::OK, [(header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)], body).into_response())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn escapes_prometheus_label_values() {
    assert_eq!(escape_label_value("simple-slug_1"), "simple-slug_1");
    assert_eq!(
      escape_label_value("path\\with \"quotes\"\nline2"),
      r#"path\\with \"quotes\"\nline2"#
    );
  }

  #[test]
  fn maps_check_statuses_to_up_values() {
    assert!((check_up_value("passed") - 1.0).abs() < f64::EPSILON);
    assert!((check_up_value("passing") - 1.0).abs() < f64::EPSILON);
    assert!((check_up_value("degraded") - 0.5).abs() < f64::EPSILON);
    assert!((check_up_value("failed") - 0.0).abs() < f64::EPSILON);
    assert!((check_up_value("error") - 0.0).abs() < f64::EPSILON);
  }

  #[test]
  fn renders_checks_and_slos_in_prometheus_exposition_format() {
    let check_id_1 = Uuid::from_u128(1);
    let check_id_2 = Uuid::from_u128(2);
    let check_id_3 = Uuid::from_u128(3);
    let slo_id_1 = Uuid::from_u128(10);

    let checks = vec![
      CheckMetricSample {
        check_id: check_id_1,
        project: "core".to_owned(),
        check: "API \"Health\"\nCheck".to_owned(),
        kind: "http".to_owned(),
        location: "us-east-1".to_owned(),
        status: "passed".to_owned(),
        last_duration_ms: 245,
      },
      CheckMetricSample {
        check_id: check_id_2,
        project: "core".to_owned(),
        check: "Checkout\\Flow".to_owned(),
        kind: "browser".to_owned(),
        location: "eu-west-1".to_owned(),
        status: "degraded".to_owned(),
        last_duration_ms: 1500,
      },
      CheckMetricSample {
        check_id: check_id_3,
        project: "billing".to_owned(),
        check: "Webhook".to_owned(),
        kind: "http".to_owned(),
        location: "us-east-1".to_owned(),
        status: "failed".to_owned(),
        last_duration_ms: 0,
      },
    ];
    let slos = vec![SloMetricSample {
      slo_id: slo_id_1,
      project: "core".to_owned(),
      slo: "Payments Availability".to_owned(),
      target_ratio: 0.999,
      attainment_ratio: 0.9995,
      error_budget_remaining_ratio: 0.5,
      burn_rates: vec![
        SloBurnRateSample {
          rule: "fast_burn".to_owned(),
          burn_rate: 14.4,
        },
        SloBurnRateSample {
          rule: "slow_burn".to_owned(),
          burn_rate: 0.0,
        },
      ],
    }];

    let text = render_prometheus(&checks, &slos);

    assert!(text.contains("# TYPE ferricheck_check_up gauge\n"));
    assert!(text.contains(&format!(
      r#"ferricheck_check_up{{project="core",check_id="{check_id_1}",check="API \"Health\"\nCheck",kind="http",location="us-east-1"}} 1"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_check_up{{project="core",check_id="{check_id_2}",check="Checkout\\Flow",kind="browser",location="eu-west-1"}} 0.5"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_check_up{{project="billing",check_id="{check_id_3}",check="Webhook",kind="http",location="us-east-1"}} 0"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_check_last_duration_seconds{{project="core",check_id="{check_id_1}",check="API \"Health\"\nCheck",kind="http",location="us-east-1"}} 0.245"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_check_last_duration_seconds{{project="core",check_id="{check_id_2}",check="Checkout\\Flow",kind="browser",location="eu-west-1"}} 1.5"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_target_ratio{{project="core",slo_id="{slo_id_1}",slo="Payments Availability"}} 0.999"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_attainment_ratio{{project="core",slo_id="{slo_id_1}",slo="Payments Availability"}} 0.9995"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_error_budget_remaining_ratio{{project="core",slo_id="{slo_id_1}",slo="Payments Availability"}} 0.5"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_burn_rate{{project="core",slo_id="{slo_id_1}",slo="Payments Availability",rule="fast_burn"}} 14.4"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_burn_rate{{project="core",slo_id="{slo_id_1}",slo="Payments Availability",rule="slow_burn"}} 0"#
    )));
  }

  #[test]
  fn distinguishes_duplicate_check_and_slo_names_by_id() {
    let check_a = Uuid::from_u128(101);
    let check_b = Uuid::from_u128(102);
    let slo_a = Uuid::from_u128(201);
    let slo_b = Uuid::from_u128(202);
    let checks = vec![
      CheckMetricSample {
        check_id: check_a,
        project: "billing".to_owned(),
        check: "Webhook".to_owned(),
        kind: "http".to_owned(),
        location: "us-east-1".to_owned(),
        status: "failed".to_owned(),
        last_duration_ms: 100,
      },
      CheckMetricSample {
        check_id: check_b,
        project: "billing".to_owned(),
        check: "Webhook".to_owned(),
        kind: "http".to_owned(),
        location: "us-east-1".to_owned(),
        status: "passed".to_owned(),
        last_duration_ms: 50,
      },
    ];
    let slos = vec![
      SloMetricSample {
        slo_id: slo_a,
        project: "core".to_owned(),
        slo: "Payments Availability".to_owned(),
        target_ratio: 0.999,
        attainment_ratio: 0.9995,
        error_budget_remaining_ratio: 0.5,
        burn_rates: vec![],
      },
      SloMetricSample {
        slo_id: slo_b,
        project: "core".to_owned(),
        slo: "Payments Availability".to_owned(),
        target_ratio: 0.99,
        attainment_ratio: 0.995,
        error_budget_remaining_ratio: 0.5,
        burn_rates: vec![],
      },
    ];

    let text = render_prometheus(&checks, &slos);
    assert!(text.contains(&format!(
      r#"ferricheck_check_up{{project="billing",check_id="{check_a}",check="Webhook",kind="http",location="us-east-1"}} 0"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_check_up{{project="billing",check_id="{check_b}",check="Webhook",kind="http",location="us-east-1"}} 1"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_target_ratio{{project="core",slo_id="{slo_a}",slo="Payments Availability"}} 0.999"#
    )));
    assert!(text.contains(&format!(
      r#"ferricheck_slo_target_ratio{{project="core",slo_id="{slo_b}",slo="Payments Availability"}} 0.99"#
    )));
  }

  #[test]
  fn metrics_cache_serves_hits_within_ttl_isolates_scopes_and_evicts_at_cap() {
    let cache = MetricsCache::new(Duration::from_secs(15), 2);
    let org_a = Uuid::now_v7();
    let org_b = Uuid::now_v7();
    let p1 = Uuid::now_v7();
    let p2 = Uuid::now_v7();
    let t0 = Instant::now();

    let key_all = MetricsCacheKey::new(org_a, None);
    let key_p1_p2 = MetricsCacheKey::new(org_a, Some(&[p1, p2]));
    let key_p2_p1 = MetricsCacheKey::new(org_a, Some(&[p2, p1, p1]));
    let key_empty = MetricsCacheKey::new(org_a, Some(&[]));
    let key_org_b = MetricsCacheKey::new(org_b, None);

    // Order-independent and deduplicated project scope hashing, distinct from None and [].
    assert_eq!(key_p1_p2, key_p2_p1);
    assert_ne!(key_all, key_p1_p2);
    assert_ne!(key_all, key_empty);
    assert_ne!(key_all, key_org_b);

    cache.insert_at(key_all, "body-all".to_owned(), t0);
    assert_eq!(
      cache.get_at(key_all, t0 + Duration::from_secs(14)).as_deref(),
      Some("body-all")
    );
    assert_eq!(cache.get_at(key_p1_p2, t0 + Duration::from_secs(1)), None);

    // Expires cleanly at TTL boundary.
    assert_eq!(cache.get_at(key_all, t0 + Duration::from_secs(15)), None);

    // Bounded capacity evicts oldest entry when full.
    cache.insert_at(key_all, "a".to_owned(), t0);
    cache.insert_at(key_p1_p2, "b".to_owned(), t0 + Duration::from_secs(1));
    cache.insert_at(key_org_b, "c".to_owned(), t0 + Duration::from_secs(2));
    assert_eq!(cache.get_at(key_all, t0 + Duration::from_secs(2)), None);
    assert_eq!(
      cache.get_at(key_p1_p2, t0 + Duration::from_secs(2)).as_deref(),
      Some("b")
    );
    assert_eq!(
      cache.get_at(key_org_b, t0 + Duration::from_secs(2)).as_deref(),
      Some("c")
    );
  }
}
