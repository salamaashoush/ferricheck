//! How an organization's checks take part in its own observability: the
//! `traceparent` their requests carry, where a run's trace id links to, the
//! OTLP collector that receives a span per run, and where alerts about its
//! private locations go.

use std::collections::BTreeMap;

use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::Json;
use crate::state::AppState;

const MAX_HEADERS: usize = 10;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(get_settings, put_settings))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObservabilitySettings {
  /// HTTP and multistep checks send a W3C `traceparent` with every request,
  /// with a fresh trace id per run.
  pub trace_propagation: bool,
  /// Sent as `tracestate` beside it.
  pub trace_state: Option<String>,
  /// The run page links a run's trace here, `{traceId}` replaced:
  /// `https://tracing.example.com/trace/{traceId}`.
  pub trace_url_template: Option<String>,
  /// Absent when runs are not exported.
  pub otlp: Option<OtlpSettings>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtlpSettings {
  /// An OTLP/HTTP endpoint: a base URL, to which `/v1/traces` is added, or
  /// the full traces URL.
  pub endpoint: String,
  /// The headers sent with each export; their values are write-only.
  pub header_names: Vec<String>,
  /// The latest span sent or being retried.
  pub last_export: Option<Export>,
  /// Export OTLP metrics (`/v1/metrics`) beside run spans.
  pub otlp_export_metrics: bool,
  /// Include step-level child spans in trace exports.
  pub otlp_export_step_spans: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Export {
  /// `pending`, `sent` or `failed`.
  pub status: String,
  pub attempts: i16,
  pub last_error: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObservabilityInput {
  pub trace_propagation: bool,
  #[serde(default)]
  pub trace_state: Option<String>,
  #[serde(default)]
  pub trace_url_template: Option<String>,
  /// `null` stops exporting runs.
  #[serde(default)]
  pub otlp: Option<OtlpInput>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtlpInput {
  pub endpoint: String,
  /// Replaces the stored headers; omit it to keep them.
  #[serde(default)]
  pub headers: Option<BTreeMap<String, String>>,
  /// Export OTLP metrics (`/v1/metrics`) beside run spans; omit to keep the stored value.
  #[serde(default, alias = "exportMetrics")]
  pub otlp_export_metrics: Option<bool>,
  /// Include step-level child spans in trace exports; omit to keep the stored value.
  #[serde(default, alias = "exportStepSpans")]
  pub otlp_export_step_spans: Option<bool>,
}

struct Stored {
  trace_propagation: bool,
  trace_state: Option<String>,
  trace_url_template: Option<String>,
  otlp_endpoint: Option<String>,
  otlp_headers: Option<Vec<u8>>,
  otlp_export_metrics: bool,
  otlp_export_step_spans: bool,
}

async fn load(state: &AppState, org: Uuid) -> ApiResult<ObservabilitySettings> {
  let stored = sqlx::query_as!(
    Stored,
    "SELECT trace_propagation, trace_state, trace_url_template, otlp_endpoint, otlp_headers,
            otlp_export_metrics, otlp_export_step_spans
     FROM org_observability WHERE org_id = $1",
    org,
  )
  .fetch_optional(&state.db)
  .await?;
  let Some(stored) = stored else {
    return Ok(ObservabilitySettings {
      trace_propagation: true,
      trace_state: None,
      trace_url_template: None,
      otlp: None,
    });
  };
  let otlp = match stored.otlp_endpoint {
    Some(endpoint) => {
      let headers: BTreeMap<String, String> = match &stored.otlp_headers {
        Some(sealed) => {
          state
            .keys
            .open_json(org, crate::crypto::Purpose::OtlpHeaders, sealed)
            .await?
        },
        None => BTreeMap::new(),
      };
      let last_export = sqlx::query_as!(
        Export,
        "SELECT status, attempts, last_error, created_at FROM notifications
         WHERE org_id = $1 AND event = 'otlp.span' ORDER BY id DESC LIMIT 1",
        org,
      )
      .fetch_optional(&state.db)
      .await?;
      Some(OtlpSettings {
        endpoint,
        header_names: headers.into_keys().collect(),
        last_export,
        otlp_export_metrics: stored.otlp_export_metrics,
        otlp_export_step_spans: stored.otlp_export_step_spans,
      })
    },
    None => None,
  };
  Ok(ObservabilitySettings {
    trace_propagation: stored.trace_propagation,
    trace_state: stored.trace_state,
    trace_url_template: stored.trace_url_template,
    otlp,
  })
}

/// Get the trace export settings.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/observability", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = ObservabilitySettings)))]
async fn get_settings(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<ObservabilitySettings>> {
  access.require(OrgAction::OrganizationEdit)?;
  Ok(Json(load(&state, access.org_id).await?))
}

fn blank_to_none(value: Option<String>) -> Option<String> {
  value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// A link template: an http(s) URL once `{traceId}` is filled in.
fn valid_template(template: &str) -> Result<(), ApiError> {
  let field = "traceUrlTemplate";
  if !template.contains("{traceId}") {
    return Err(ApiError::invalid(field, "put {traceId} where the trace id goes"));
  }
  let url = url::Url::parse(&template.replace("{traceId}", "0af7651916cd43dd8448eb211c80319c"))
    .map_err(|e| ApiError::invalid(field, format!("not a URL: {e}")))?;
  if matches!(url.scheme(), "http" | "https") {
    Ok(())
  } else {
    Err(ApiError::invalid(field, "the link must be http or https"))
  }
}

/// An endpoint over HTTPS, or plain HTTP to this machine for a collector
/// running beside a self-hosted control plane.
fn valid_endpoint(state: &AppState, endpoint: &str) -> Result<(), ApiError> {
  let field = "otlp.endpoint";
  let url = url::Url::parse(endpoint).map_err(|e| ApiError::invalid(field, format!("not a URL: {e}")))?;
  let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
  if url.scheme() != "https" && !(url.scheme() == "http" && local) {
    return Err(ApiError::invalid(field, "the collector's endpoint must use https"));
  }
  crate::egress::check_url(endpoint, state.config.allow_private_egress).map_err(|e| ApiError::invalid(field, e))
}

fn valid_headers(headers: &BTreeMap<String, String>) -> Result<(), ApiError> {
  let field = "otlp.headers";
  if headers.len() > MAX_HEADERS {
    return Err(ApiError::invalid(field, format!("at most {MAX_HEADERS} headers")));
  }
  for (name, value) in headers {
    if axum::http::HeaderName::from_bytes(name.as_bytes()).is_err() {
      return Err(ApiError::invalid(field, format!("{name} is not a header name")));
    }
    if value.is_empty() || axum::http::HeaderValue::from_str(value).is_err() {
      return Err(ApiError::invalid(
        field,
        format!("the value of {name} is empty or not a header value"),
      ));
    }
  }
  Ok(())
}

/// Replace the trace export settings.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/observability", tag = "organizations", params(("org" = String, Path)),
  request_body = ObservabilityInput, responses((status = 200, body = ObservabilitySettings)))]
async fn put_settings(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ObservabilityInput>,
) -> ApiResult<Json<ObservabilitySettings>> {
  access.require(OrgAction::OrganizationEdit)?;
  let trace_state = blank_to_none(input.trace_state);
  if let Some(value) = &trace_state {
    ferricheck_core::trace::valid_state(value).map_err(|e| ApiError::invalid("traceState", e))?;
  }
  let template = blank_to_none(input.trace_url_template);
  if let Some(template) = &template {
    valid_template(template)?;
  }
  let mut tx = state.db.begin().await?;
  let stored = sqlx::query!(
    "SELECT otlp_headers, otlp_export_metrics, otlp_export_step_spans
     FROM org_observability WHERE org_id = $1 FOR UPDATE",
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  let stored_headers = stored.as_ref().and_then(|row| row.otlp_headers.clone());
  let stored_export_metrics = stored.as_ref().is_some_and(|row| row.otlp_export_metrics);
  let stored_export_step_spans = stored.as_ref().is_none_or(|row| row.otlp_export_step_spans);
  let (endpoint, headers, export_metrics, export_step_spans) = match input.otlp {
    Some(otlp) => {
      let endpoint = otlp.endpoint.trim().to_owned();
      valid_endpoint(&state, &endpoint)?;
      let headers = match otlp.headers {
        Some(headers) => {
          let headers: BTreeMap<String, String> = headers
            .into_iter()
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .filter(|(name, _)| !name.is_empty())
            .collect();
          valid_headers(&headers)?;
          if headers.is_empty() {
            None
          } else {
            Some(
              state
                .keys
                .seal_json(access.org_id, crate::crypto::Purpose::OtlpHeaders, &headers)
                .await?,
            )
          }
        },
        None => stored_headers,
      };
      let export_metrics = otlp.otlp_export_metrics.unwrap_or(stored_export_metrics);
      let export_step_spans = otlp.otlp_export_step_spans.unwrap_or(stored_export_step_spans);
      (Some(endpoint), headers, export_metrics, export_step_spans)
    },
    None => (None, None, false, true),
  };
  sqlx::query!(
    r#"INSERT INTO org_observability (org_id, trace_propagation, trace_state, trace_url_template, otlp_endpoint,
                                      otlp_headers, otlp_export_metrics, otlp_export_step_spans, updated_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
       ON CONFLICT (org_id) DO UPDATE SET
         trace_propagation = EXCLUDED.trace_propagation, trace_state = EXCLUDED.trace_state,
         trace_url_template = EXCLUDED.trace_url_template, otlp_endpoint = EXCLUDED.otlp_endpoint,
         otlp_headers = EXCLUDED.otlp_headers, otlp_export_metrics = EXCLUDED.otlp_export_metrics,
         otlp_export_step_spans = EXCLUDED.otlp_export_step_spans, updated_at = now()"#,
    access.org_id,
    input.trace_propagation,
    trace_state,
    template,
    endpoint,
    headers,
    export_metrics,
    export_step_spans,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "observability.updated",
    &access.slug,
    json!({
      "tracePropagation": input.trace_propagation,
      "traceUrlTemplate": template,
      "otlpEndpoint": endpoint,
      "otlpExportMetrics": export_metrics,
      "otlpExportStepSpans": export_step_spans,
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::ObservabilityUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, access.org_id).await?))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn templates_need_the_trace_id() {
    assert!(valid_template("https://tracing.example.com/trace/{traceId}").is_ok());
    assert!(valid_template("https://tracing.example.com/trace/").is_err());
    assert!(valid_template("javascript:{traceId}").is_err());
    let mut headers = BTreeMap::new();
    headers.insert("x-api-key".to_owned(), "k".to_owned());
    assert!(valid_headers(&headers).is_ok());
    headers.insert("bad header".to_owned(), "v".to_owned());
    assert!(valid_headers(&headers).is_err());
  }

  #[test]
  fn otlp_input_accepts_optional_v2_toggles_and_aliases() {
    let minimal: OtlpInput = serde_json::from_value(json!({ "endpoint": "https://otel.example.com" })).unwrap();
    assert_eq!(minimal.otlp_export_metrics, None);
    assert_eq!(minimal.otlp_export_step_spans, None);

    let canonical: OtlpInput = serde_json::from_value(json!({
      "endpoint": "https://otel.example.com",
      "otlpExportMetrics": true,
      "otlpExportStepSpans": false,
    }))
    .unwrap();
    assert_eq!(canonical.otlp_export_metrics, Some(true));
    assert_eq!(canonical.otlp_export_step_spans, Some(false));

    let aliased: OtlpInput = serde_json::from_value(json!({
      "endpoint": "https://otel.example.com",
      "exportMetrics": true,
      "exportStepSpans": false,
    }))
    .unwrap();
    assert_eq!(aliased.otlp_export_metrics, Some(true));
    assert_eq!(aliased.otlp_export_step_spans, Some(false));
  }
}
