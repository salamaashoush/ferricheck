//! What an incident tool sends back: someone acknowledged or resolved, in
//! `PagerDuty`, Jira Service Management or incident.io, the alert a channel
//! opened there. Each is verified the way the tool signs (`PagerDuty`'s
//! `X-PagerDuty-Signature`, incident.io's Standard Webhooks headers, and
//! for JSM, whose outgoing webhooks are not signed, a bearer token the
//! integration sends as a header), then matched to the incident by the
//! key the channel gave the alert. The tool is not told back what it said.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::Sha256;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::change_events::{CHANGE_SOURCE_SECRET_PURPOSE, ChangeEventKind, ChangeEventSourceProvider};
use crate::api::{audit, incidents};
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::notify::channels::ChannelConfig;
use crate::state::AppState;

const INBOUND_CHANGES_SOURCE_QUOTA: Quota = Quota::per_minute("inbound-changes-source", 120);
const INBOUND_CHANGES_ORG_QUOTA: Quota = Quota::per_minute("inbound-changes-org", 120);

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(receive))
    .routes(routes!(receive_change_event))
}

/// How far a Standard Webhooks timestamp may be from now.
const TOLERANCE_SECONDS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
  Acknowledge,
  Resolve,
}

/// What a tool's request says happened, once it is known to be the tool's.
#[derive(Debug, PartialEq, Eq)]
pub struct Said {
  pub action: Action,
  /// The key the channel gave the alert there.
  pub key: String,
  /// Who did it there, when the tool says.
  pub by: Option<String>,
}

fn hmac_matches(key: &[u8], parts: &[&[u8]], candidate: &[u8]) -> bool {
  let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
    return false;
  };
  for part in parts {
    mac.update(part);
  }
  mac.verify_slice(candidate).is_ok()
}

fn header<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
  headers.get(name).and_then(|value| value.to_str().ok())
}

fn text(value: &Value) -> Option<String> {
  value.as_str().map(str::to_owned).filter(|s| !s.is_empty())
}

/// `PagerDuty` v3: `v1=<hex>` signatures, comma separated while a secret
/// rotates, each the HMAC-SHA256 of the raw body.
pub fn pagerduty(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<Option<Said>, &'static str> {
  let signatures = header(headers, "x-pagerduty-signature").ok_or("no X-PagerDuty-Signature header")?;
  let signed = signatures
    .split(',')
    .filter_map(|part| part.trim().strip_prefix("v1="))
    .filter_map(|hex_sig| hex::decode(hex_sig).ok())
    .any(|sig| hmac_matches(secret.as_bytes(), &[body], &sig));
  if !signed {
    return Err("the signature does not match the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let event = &payload["event"];
  let action = match event["event_type"].as_str() {
    Some("incident.acknowledged") => Action::Acknowledge,
    Some("incident.resolved") => Action::Resolve,
    _ => return Ok(None),
  };
  Ok(text(&event["data"]["incident_key"]).map(|key| Said {
    action,
    key,
    by: text(&event["agent"]["summary"]),
  }))
}

/// JSM's outgoing webhook, sending the channel's secret as
/// `Authorization: Bearer <secret>`.
pub fn jsm(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<Option<Said>, &'static str> {
  let given = header(headers, "authorization")
    .and_then(|value| value.strip_prefix("Bearer "))
    .ok_or("no Authorization: Bearer header")?;
  // Comparing MACs of both rather than the strings keeps the time taken
  // independent of how much of the token matches.
  let expected = {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"jsm").unwrap_or_else(|_| unreachable!());
    mac.update(secret.trim().as_bytes());
    mac.finalize().into_bytes()
  };
  if !hmac_matches(b"jsm", &[given.trim().as_bytes()], &expected) {
    return Err("the bearer token is not the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let action = match payload["action"].as_str() {
    Some("Acknowledge") => Action::Acknowledge,
    Some("Close") => Action::Resolve,
    _ => return Ok(None),
  };
  Ok(text(&payload["alert"]["alias"]).map(|key| Said {
    action,
    key,
    by: text(&payload["alert"]["username"]),
  }))
}

/// incident.io, signed as Standard Webhooks: `v1,<base64>` per secret over
/// `"<webhook-id>.<webhook-timestamp>.<body>"`, with a `whsec_` secret.
pub fn incident_io(secret: &str, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Option<Said>, &'static str> {
  let id = header(headers, "webhook-id").ok_or("no webhook-id header")?;
  let stamp = header(headers, "webhook-timestamp").ok_or("no webhook-timestamp header")?;
  let at: i64 = stamp.parse().map_err(|_| "webhook-timestamp is not a time")?;
  if (now - at).abs() > TOLERANCE_SECONDS {
    return Err("webhook-timestamp is too far from now");
  }
  let key = secret
    .trim()
    .strip_prefix("whsec_")
    .and_then(|encoded| STANDARD.decode(encoded).ok())
    .unwrap_or_else(|| secret.trim().as_bytes().to_vec());
  let signed = header(headers, "webhook-signature")
    .ok_or("no webhook-signature header")?
    .split(' ')
    .filter_map(|part| part.strip_prefix("v1,"))
    .filter_map(|encoded| STANDARD.decode(encoded).ok())
    .any(|sig| hmac_matches(&key, &[id.as_bytes(), b".", stamp.as_bytes(), b".", body], &sig));
  if !signed {
    return Err("the signature does not match the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let kind = payload["event_type"].as_str().unwrap_or_default();
  let data = &payload[kind];
  Ok(match kind {
    "public_escalation.escalation_status_updated_v1" | "private_escalation.escalation_status_updated_v1"
      if data["escalation"]["status"] == "acked" =>
    {
      data["escalation"]["related_alerts"]
        .as_array()
        .and_then(|alerts| alerts.iter().find_map(|alert| text(&alert["deduplication_key"])))
        .map(|key| Said {
          action: Action::Acknowledge,
          key,
          by: text(&data["actor"]["user"]["name"]),
        })
    },
    "public_alert.alert_resolved_v1" | "private_alert.alert_resolved_v1" => {
      text(&data["deduplication_key"]).map(|key| Said {
        action: Action::Resolve,
        key,
        by: None,
      })
    },
    _ => None,
  })
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Received {
  /// What it did: `acknowledged`, `resolved`, or `ignored` for an event it
  /// does not act on, an alert it did not open, or an incident already
  /// past that.
  pub outcome: String,
}

fn ignored() -> Json<Received> {
  Json(Received {
    outcome: "ignored".to_owned(),
  })
}

/// Receive an incident tool's event.
///
/// Receives what `PagerDuty`, Jira Service Management or incident.io sends
/// back for the alerts a channel opened there. Answers 401 to a request it
/// cannot verify, and 200 to the rest, so the tool does not retry an event
/// it has no use for.
#[utoipa::path(post, path = "/api/v1/inbound/{channel}", tag = "alerting", params(("channel" = Uuid, Path)),
  request_body(content = Object, description = "The tool's own webhook body, as it signed it"),
  responses((status = 200, body = Received), (status = 401), (status = 404)))]
async fn receive(
  State(state): State<AppState>,
  Path(channel): Path<Uuid>,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<(StatusCode, Json<Received>)> {
  let row = sqlx::query!(
    "SELECT org_id, name, config FROM alert_channels WHERE id = $1 AND deleted_at IS NULL",
    channel
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state
    .keys
    .open_json(row.org_id, crate::crypto::Purpose::Channel, &row.config)
    .await?;
  let secret = config.inbound_secret().ok_or(ApiError::NotFound("channel"))?;
  let (said, tool) = match &config {
    ChannelConfig::Pagerduty { .. } => (pagerduty(secret, &headers, &body), "PagerDuty"),
    ChannelConfig::Jsm { .. } => (jsm(secret, &headers, &body), "Jira Service Management"),
    ChannelConfig::IncidentIo { .. } => (
      incident_io(secret, &headers, &body, Utc::now().timestamp()),
      "incident.io",
    ),
    _ => return Err(ApiError::NotFound("channel")),
  };
  let said = said.map_err(|why| ApiError::InvalidToken(why.to_owned()))?;
  sqlx::query!("UPDATE alert_channels SET inbound_at = now() WHERE id = $1", channel)
    .execute(&state.db)
    .await?;
  let Some(said) = said else {
    return Ok((StatusCode::OK, ignored()));
  };
  let Ok(incident) = said.key.parse::<Uuid>() else {
    return Ok((StatusCode::OK, ignored()));
  };
  let mut tx = state.db.begin().await?;
  let status = sqlx::query_scalar!(
    "SELECT status FROM incidents WHERE id = $1 AND org_id = $2 FOR UPDATE",
    incident,
    row.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  let due = match (said.action, status.as_deref()) {
    (Action::Acknowledge, Some("open")) => "acknowledged",
    (Action::Resolve, Some("open" | "acknowledged")) => "resolved",
    _ => return Ok((StatusCode::OK, ignored())),
  };
  let actor = audit::Actor {
    user: None,
    key: None,
    method: "inbound",
    client: None,
  };
  let note = match &said.by {
    Some(by) => format!("In {tool}, by {by}"),
    None => format!("In {tool}"),
  };
  match said.action {
    Action::Acknowledge => {
      incidents::acknowledge(&mut tx, incident, &actor).await?;
      // The entry it just made carries no author: say where it came from.
      sqlx::query!(
        "UPDATE incident_events SET body = $2
         WHERE incident_id = $1 AND kind = 'acknowledged' AND author_id IS NULL AND coalesce(body, '') = ''
           AND created_at = now()",
        incident,
        note,
      )
      .execute(&mut *tx)
      .await?;
    },
    Action::Resolve => incidents::resolve(&mut tx, incident, &actor, &note, incidents::Resolution::Fixed).await?,
  }
  sqlx::query!(
    "UPDATE notifications SET status = 'not_sent', response_excerpt = $3
     WHERE incident_id = $1 AND channel_id = $2 AND event = $4 AND status = 'pending' AND attempts = 0",
    incident,
    channel,
    format!("{tool} said so first"),
    due,
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::OK,
    Json(Received {
      outcome: due.to_owned(),
    }),
  ))
}

const MAX_CHANGE_TITLE_LEN: usize = 200;
const MAX_CHANGE_VERSION_LEN: usize = 128;
const MAX_CHANGE_ENV_LEN: usize = 64;
const MAX_CHANGE_SHA_LEN: usize = 64;
const MAX_CHANGE_URL_LEN: usize = 2_048;
const MAX_CHANGE_SOURCE_LEN: usize = 64;
const MAX_CHANGE_METADATA_BYTES: usize = 16 * 1024;

/// Failure returned while verifying or parsing an inbound change-event webhook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeWebhookError {
  /// Signature or shared token was missing or did not match.
  Unauthorized(&'static str),
  /// Request body was not valid JSON or missed required fields.
  InvalidPayload(&'static str),
}

/// Normalized change event extracted from a verified inbound webhook delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChangeEvent {
  pub kind: ChangeEventKind,
  pub title: String,
  pub version: Option<String>,
  pub environment: Option<String>,
  pub commit_sha: Option<String>,
  pub url: Option<String>,
  pub source: String,
  pub metadata: Value,
  pub occurred_at: Option<DateTime<Utc>>,
}

/// Outcome of an inbound change-event webhook delivery.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEventReceived {
  /// `recorded` when a change event was stored, or `ignored` when the event
  /// was valid and signed but not a recordable state transition.
  pub outcome: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub change_event_id: Option<Uuid>,
}

fn hmac_sha1_matches(key: &[u8], body: &[u8], candidate: &[u8]) -> bool {
  let Ok(mut mac) = <Hmac<Sha1> as KeyInit>::new_from_slice(key) else {
    return false;
  };
  mac.update(body);
  mac.verify_slice(candidate).is_ok()
}

/// Constant-time shared-secret equality over arbitrary lengths using HMAC-SHA256.
fn constant_time_secret_eq(expected: &str, given: &str) -> bool {
  let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(b"ferricheck-secret-eq") else {
    return false;
  };
  mac.update(expected.as_bytes());
  let digest = mac.finalize().into_bytes();
  hmac_matches(b"ferricheck-secret-eq", &[given.as_bytes()], &digest)
}

fn verify_sha256_header(
  secret: &str,
  headers: &HeaderMap,
  header_name: &str,
  body: &[u8],
  require_prefix: bool,
) -> Result<(), &'static str> {
  let raw = header(headers, header_name).ok_or("missing webhook signature header")?;
  let hex_sig = if require_prefix {
    raw
      .trim()
      .strip_prefix("sha256=")
      .ok_or("signature header must start with sha256=")?
  } else {
    let trimmed = raw.trim();
    trimmed.strip_prefix("sha256=").unwrap_or(trimmed)
  };
  let decoded = hex::decode(hex_sig).map_err(|_| "webhook signature is not valid hex")?;
  if !hmac_matches(secret.as_bytes(), &[body], &decoded) {
    return Err("webhook signature does not match the source signing secret");
  }
  Ok(())
}

fn clip_chars(value: &str, max: usize) -> String {
  let trimmed = value.trim();
  if trimmed.chars().count() <= max {
    return trimmed.to_owned();
  }
  trimmed.chars().take(max).collect()
}

fn first_non_empty_line(value: &str) -> Option<&str> {
  value.lines().map(str::trim).find(|line| !line.is_empty())
}

fn sanitize_http_url(raw: Option<String>) -> Option<String> {
  let url = raw?;
  let trimmed = url.trim();
  if trimmed.is_empty() || trimmed.chars().count() > MAX_CHANGE_URL_LEN {
    return None;
  }
  let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
    trimmed.to_owned()
  } else if !trimmed.contains("://") && trimmed.contains('.') {
    format!("https://{trimmed}")
  } else {
    return None;
  };
  let parsed = url::Url::parse(&candidate).ok()?;
  matches!(parsed.scheme(), "http" | "https").then_some(candidate)
}

fn parse_rfc3339(value: &Value) -> Option<DateTime<Utc>> {
  value
    .as_str()
    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
    .map(|dt| dt.with_timezone(&Utc))
}

fn parse_epoch_millis(value: &Value) -> Option<DateTime<Utc>> {
  value
    .as_i64()
    .filter(|ms| *ms > 0)
    .and_then(DateTime::from_timestamp_millis)
}

fn is_hex_sha(value: &str) -> bool {
  let len = value.len();
  (7..=40).contains(&len) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sanitize_metadata(value: Value) -> Value {
  if !value.is_object() {
    return json!({});
  }
  if value.to_string().len() > MAX_CHANGE_METADATA_BYTES {
    return json!({ "truncated": true });
  }
  value
}

fn parse_github_deployment_status(payload: &Value, repo: Option<&str>) -> Option<ParsedChangeEvent> {
  let ds = &payload["deployment_status"];
  let state = ds["state"].as_str()?;
  if !matches!(state, "success" | "failure") {
    return None;
  }
  let deployment = &payload["deployment"];
  let environment = text(&deployment["environment"]);
  let sha = text(&deployment["sha"]);
  let git_ref = text(&deployment["ref"]).filter(|r| sha.as_deref() != Some(r.as_str()));
  let label = repo.unwrap_or("repository");
  let title = match environment.as_deref() {
    Some(env) => format!("Deployment {state}: {label} ({env})"),
    None => format!("Deployment {state}: {label}"),
  };
  let url = sanitize_http_url(
    text(&ds["target_url"])
      .or_else(|| text(&ds["environment_url"]))
      .or_else(|| text(&payload["repository"]["html_url"])),
  );
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version: git_ref,
    environment,
    commit_sha: sha,
    url,
    source: "github".to_owned(),
    metadata: json!({
      "event": "deployment_status",
      "state": state,
      "repository": repo,
      "creator": text(&ds["creator"]["login"]),
    }),
    occurred_at: parse_rfc3339(&ds["updated_at"]).or_else(|| parse_rfc3339(&ds["created_at"])),
  })
}

fn parse_github_release(payload: &Value, repo: Option<&str>) -> Option<ParsedChangeEvent> {
  if payload["action"].as_str() != Some("published") {
    return None;
  }
  let release = &payload["release"];
  let tag = text(&release["tag_name"]);
  let name = text(&release["name"]);
  let title = match (name, tag.as_deref(), repo) {
    (Some(name), _, Some(repo)) => format!("{repo}: {name}"),
    (Some(name), _, None) => name,
    (None, Some(tag), Some(repo)) => format!("Release {tag} ({repo})"),
    (None, Some(tag), None) => format!("Release {tag}"),
    (None, None, Some(repo)) => format!("Release published ({repo})"),
    (None, None, None) => "GitHub release published".to_owned(),
  };
  let commit_sha = text(&release["target_commitish"]).filter(|s| is_hex_sha(s));
  let url = sanitize_http_url(text(&release["html_url"]).or_else(|| text(&payload["repository"]["html_url"])));
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version: tag,
    environment: None,
    commit_sha,
    url,
    source: "github".to_owned(),
    metadata: json!({
      "event": "release",
      "repository": repo,
      "prerelease": release["prerelease"].as_bool().unwrap_or(false),
    }),
    occurred_at: parse_rfc3339(&release["published_at"]).or_else(|| parse_rfc3339(&release["created_at"])),
  })
}

fn parse_github_workflow_run(payload: &Value, repo: Option<&str>) -> Option<ParsedChangeEvent> {
  let action = payload["action"].as_str();
  if action.is_some() && action != Some("completed") {
    return None;
  }
  let run = &payload["workflow_run"];
  if run["conclusion"].as_str() != Some("success") {
    return None;
  }
  let name = text(&run["display_title"])
    .or_else(|| text(&run["name"]))
    .unwrap_or_else(|| "Workflow run succeeded".to_owned());
  let title = match repo {
    Some(repo) => format!("{repo}: {name}"),
    None => name,
  };
  let url = sanitize_http_url(text(&run["html_url"]).or_else(|| text(&payload["repository"]["html_url"])));
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version: text(&run["head_branch"]),
    environment: None,
    commit_sha: text(&run["head_sha"]),
    url,
    source: "github".to_owned(),
    metadata: json!({
      "event": "workflow_run",
      "conclusion": "success",
      "repository": repo,
      "workflow": text(&run["name"]),
    }),
    occurred_at: parse_rfc3339(&run["updated_at"]),
  })
}

fn parse_github_push(payload: &Value, repo: Option<&str>) -> Option<ParsedChangeEvent> {
  if payload["deleted"].as_bool().unwrap_or(false) {
    return None;
  }
  let after = text(&payload["after"]);
  if after.as_deref().is_some_and(|sha| sha.bytes().all(|b| b == b'0')) {
    return None;
  }
  let branch = text(&payload["ref"]).map(|r| r.strip_prefix("refs/heads/").unwrap_or(&r).to_owned());
  let commit_msg =
    text(&payload["head_commit"]["message"]).and_then(|msg| first_non_empty_line(&msg).map(str::to_owned));
  let title = match (commit_msg, branch.as_deref(), repo) {
    (Some(msg), _, Some(repo)) => format!("{repo}: {msg}"),
    (Some(msg), _, None) => msg,
    (None, Some(branch), Some(repo)) => format!("Push to {repo}@{branch}"),
    (None, Some(branch), None) => format!("Push to {branch}"),
    (None, None, Some(repo)) => format!("Push to {repo}"),
    (None, None, None) => "GitHub push".to_owned(),
  };
  let commit_sha = after.or_else(|| text(&payload["head_commit"]["id"]));
  let url = sanitize_http_url(
    text(&payload["compare"])
      .or_else(|| text(&payload["head_commit"]["url"]))
      .or_else(|| text(&payload["repository"]["html_url"])),
  );
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version: branch,
    environment: None,
    commit_sha,
    url,
    source: "github".to_owned(),
    metadata: json!({
      "event": "push",
      "repository": repo,
      "pusher": text(&payload["pusher"]["name"]),
    }),
    occurred_at: parse_rfc3339(&payload["head_commit"]["timestamp"]),
  })
}

fn parse_github_event(headers: &HeaderMap, payload: &Value) -> Option<ParsedChangeEvent> {
  let event_name = header(headers, "x-github-event").map(str::trim).or_else(|| {
    if payload.get("deployment_status").is_some() {
      Some("deployment_status")
    } else if payload.get("release").is_some() {
      Some("release")
    } else if payload.get("workflow_run").is_some() {
      Some("workflow_run")
    } else if payload.get("after").is_some() && payload.get("ref").is_some() {
      Some("push")
    } else {
      None
    }
  })?;
  let repo = text(&payload["repository"]["full_name"]);
  match event_name {
    "deployment_status" => parse_github_deployment_status(payload, repo.as_deref()),
    "release" => parse_github_release(payload, repo.as_deref()),
    "workflow_run" => parse_github_workflow_run(payload, repo.as_deref()),
    "push" => parse_github_push(payload, repo.as_deref()),
    _ => None,
  }
}

fn parse_gitlab_event(headers: &HeaderMap, payload: &Value) -> Option<ParsedChangeEvent> {
  let kind = payload["object_kind"]
    .as_str()
    .or_else(|| match header(headers, "x-gitlab-event").map(str::trim) {
      Some("Deployment Hook") => Some("deployment"),
      Some("Pipeline Hook") => Some("pipeline"),
      _ => None,
    })?;
  let project = text(&payload["project"]["path_with_namespace"]).or_else(|| text(&payload["project"]["name"]));

  match kind {
    "deployment" => {
      let status = payload["status"].as_str()?;
      if !matches!(status, "success" | "failed") {
        return None;
      }
      let environment = text(&payload["environment"]);
      let label = project.as_deref().unwrap_or("project");
      let title = match environment.as_deref() {
        Some(env) => format!("Deployment {status}: {label} ({env})"),
        None => format!("Deployment {status}: {label}"),
      };
      let commit_sha = text(&payload["sha"]).or_else(|| text(&payload["short_sha"]));
      let url = sanitize_http_url(
        text(&payload["deployable_url"])
          .or_else(|| text(&payload["commit_url"]))
          .or_else(|| text(&payload["project"]["web_url"])),
      );
      Some(ParsedChangeEvent {
        kind: ChangeEventKind::Deploy,
        title,
        version: text(&payload["ref"]),
        environment,
        commit_sha,
        url,
        source: "gitlab".to_owned(),
        metadata: json!({
          "event": "deployment",
          "status": status,
          "project": project,
          "commitTitle": text(&payload["commit_title"]),
        }),
        occurred_at: parse_rfc3339(&payload["status_changed_at"]),
      })
    },
    "pipeline" => {
      let attrs = &payload["object_attributes"];
      if attrs["status"].as_str() != Some("success") {
        return None;
      }
      let git_ref = text(&attrs["ref"]);
      let commit_title = text(&payload["commit"]["title"])
        .or_else(|| text(&payload["commit"]["message"]).and_then(|m| first_non_empty_line(&m).map(str::to_owned)));
      let title = match (commit_title, project.as_deref(), git_ref.as_deref()) {
        (Some(msg), Some(proj), _) => format!("{proj}: {msg}"),
        (Some(msg), None, _) => msg,
        (None, Some(proj), Some(r)) => format!("Pipeline succeeded: {proj} ({r})"),
        (None, Some(proj), None) => format!("Pipeline succeeded: {proj}"),
        (None, None, Some(r)) => format!("Pipeline succeeded ({r})"),
        (None, None, None) => "GitLab pipeline succeeded".to_owned(),
      };
      let commit_sha = text(&attrs["sha"]).or_else(|| text(&payload["commit"]["id"]));
      let url = sanitize_http_url(
        text(&attrs["url"])
          .or_else(|| text(&payload["commit"]["url"]))
          .or_else(|| text(&payload["project"]["web_url"])),
      );
      Some(ParsedChangeEvent {
        kind: ChangeEventKind::Deploy,
        title,
        version: git_ref,
        environment: None,
        commit_sha,
        url,
        source: "gitlab".to_owned(),
        metadata: json!({
          "event": "pipeline",
          "status": "success",
          "project": project,
          "pipelineId": attrs["id"],
        }),
        occurred_at: parse_rfc3339(&attrs["finished_at"]),
      })
    },
    _ => None,
  }
}

fn parse_vercel_event(payload: &Value) -> Option<ParsedChangeEvent> {
  let event_type = payload["type"].as_str()?;
  if !matches!(event_type, "deployment.succeeded" | "deployment.ready") {
    return None;
  }
  let inner = &payload["payload"];
  let deployment = &inner["deployment"];
  let name = text(&deployment["name"])
    .or_else(|| text(&inner["name"]))
    .unwrap_or_else(|| "Vercel project".to_owned());
  let environment = text(&inner["target"]).or_else(|| text(&deployment["target"]));
  let title = match environment.as_deref() {
    Some(env) => format!("Vercel deployment ready: {name} ({env})"),
    None => format!("Vercel deployment ready: {name}"),
  };
  let meta = &deployment["meta"];
  let commit_sha = text(&meta["githubCommitSha"])
    .or_else(|| text(&meta["gitlabCommitSha"]))
    .or_else(|| text(&meta["bitbucketCommitSha"]))
    .or_else(|| text(&meta["gitCommitSha"]));
  let version = text(&meta["githubCommitRef"])
    .or_else(|| text(&meta["gitlabCommitRef"]))
    .or_else(|| text(&meta["gitCommitRef"]));
  let url = sanitize_http_url(text(&inner["links"]["deployment"]).or_else(|| text(&deployment["url"])));
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version,
    environment,
    commit_sha,
    url,
    source: "vercel".to_owned(),
    metadata: json!({
      "event": event_type,
      "deploymentId": text(&deployment["id"]),
      "projectId": text(&inner["project"]["id"]),
    }),
    occurred_at: parse_epoch_millis(&payload["createdAt"]),
  })
}

fn parse_argocd_event(payload: &Value) -> Option<ParsedChangeEvent> {
  let status = text(&payload["status"])
    .or_else(|| text(&payload["syncStatus"]))
    .or_else(|| text(&payload["app"]["status"]["sync"]["status"]));
  if status
    .as_deref()
    .is_some_and(|s| s.eq_ignore_ascii_case("running") || s.eq_ignore_ascii_case("progressing"))
  {
    return None;
  }
  let app_name = text(&payload["app"])
    .or_else(|| text(&payload["application"]))
    .or_else(|| text(&payload["app"]["metadata"]["name"]))
    .unwrap_or_else(|| "application".to_owned());
  let environment = text(&payload["environment"])
    .or_else(|| text(&payload["namespace"]))
    .or_else(|| text(&payload["app"]["spec"]["destination"]["namespace"]));
  let revision = text(&payload["revision"])
    .or_else(|| text(&payload["commitSha"]))
    .or_else(|| text(&payload["app"]["status"]["sync"]["revision"]));
  let title = text(&payload["title"])
    .or_else(|| text(&payload["message"]))
    .unwrap_or_else(|| match environment.as_deref() {
      Some(env) => format!("ArgoCD sync: {app_name} ({env})"),
      None => format!("ArgoCD sync: {app_name}"),
    });
  let url = sanitize_http_url(text(&payload["url"]).or_else(|| text(&payload["appUrl"])));
  Some(ParsedChangeEvent {
    kind: ChangeEventKind::Deploy,
    title,
    version: text(&payload["version"]),
    environment,
    commit_sha: revision,
    url,
    source: "argocd".to_owned(),
    metadata: json!({
      "app": app_name,
      "status": status,
    }),
    occurred_at: parse_rfc3339(&payload["occurredAt"]).or_else(|| parse_rfc3339(&payload["timestamp"])),
  })
}

fn parse_launchdarkly_event(payload: &Value) -> ParsedChangeEvent {
  let title = text(&payload["title"])
    .or_else(|| {
      let verb = text(&payload["titleVerb"]);
      let target = text(&payload["target"]["name"]).or_else(|| text(&payload["kind"]));
      match (verb, target) {
        (Some(v), Some(t)) => Some(format!("Feature flag {v}: {t}")),
        (Some(v), None) => Some(format!("Feature flag {v}")),
        (None, Some(t)) => Some(format!("Feature flag changed: {t}")),
        (None, None) => None,
      }
    })
    .unwrap_or_else(|| "LaunchDarkly feature flag changed".to_owned());
  let environment = text(&payload["environment"]).or_else(|| text(&payload["environmentKey"]));
  let url = sanitize_http_url(text(&payload["_links"]["canonical"]["href"]).or_else(|| text(&payload["url"])));
  ParsedChangeEvent {
    kind: ChangeEventKind::FeatureFlag,
    title,
    version: text(&payload["target"]["key"]),
    environment,
    commit_sha: None,
    url,
    source: "launchdarkly".to_owned(),
    metadata: json!({
      "kind": text(&payload["kind"]),
      "titleVerb": text(&payload["titleVerb"]),
      "member": text(&payload["member"]["email"]).or_else(|| text(&payload["member"]["firstName"])),
    }),
    occurred_at: parse_epoch_millis(&payload["date"]).or_else(|| parse_rfc3339(&payload["occurredAt"])),
  }
}

fn parse_generic_event(payload: &Value) -> Result<ParsedChangeEvent, ChangeWebhookError> {
  let title = text(&payload["title"]).ok_or(ChangeWebhookError::InvalidPayload("title is required"))?;
  let kind = payload["kind"]
    .as_str()
    .map_or(ChangeEventKind::Deploy, ChangeEventKind::parse);
  let source = text(&payload["source"]).unwrap_or_else(|| "generic".to_owned());
  let commit_sha = text(&payload["commitSha"]).or_else(|| text(&payload["revision"]));
  let version = text(&payload["version"]);
  let environment = text(&payload["environment"]);
  let url = sanitize_http_url(text(&payload["url"]));
  let occurred_at = parse_rfc3339(&payload["occurredAt"]);
  let metadata = payload
    .get("metadata")
    .cloned()
    .map_or_else(|| json!({}), sanitize_metadata);
  Ok(ParsedChangeEvent {
    kind,
    title,
    version,
    environment,
    commit_sha,
    url,
    source,
    metadata,
    occurred_at,
  })
}

/// Verifies a change-event webhook signature/token and parses the payload for `provider`.
pub fn verify_and_parse_change_event(
  provider: ChangeEventSourceProvider,
  secret: &str,
  headers: &HeaderMap,
  body: &[u8],
) -> Result<Option<ParsedChangeEvent>, ChangeWebhookError> {
  if secret.trim().is_empty() {
    return Err(ChangeWebhookError::Unauthorized(
      "source signing secret is not configured",
    ));
  }
  match provider {
    ChangeEventSourceProvider::Github => {
      verify_sha256_header(secret, headers, "x-hub-signature-256", body, true)
        .map_err(ChangeWebhookError::Unauthorized)?;
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      Ok(parse_github_event(headers, &payload))
    },
    ChangeEventSourceProvider::Gitlab => {
      let token =
        header(headers, "x-gitlab-token").ok_or(ChangeWebhookError::Unauthorized("missing X-Gitlab-Token header"))?;
      if !constant_time_secret_eq(secret, token.trim()) {
        return Err(ChangeWebhookError::Unauthorized(
          "X-Gitlab-Token does not match the source signing secret",
        ));
      }
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      Ok(parse_gitlab_event(headers, &payload))
    },
    ChangeEventSourceProvider::Vercel => {
      let sig_hex = header(headers, "x-vercel-signature")
        .ok_or(ChangeWebhookError::Unauthorized("missing x-vercel-signature header"))?;
      let decoded = hex::decode(sig_hex.trim())
        .map_err(|_| ChangeWebhookError::Unauthorized("x-vercel-signature is not valid hex"))?;
      if !hmac_sha1_matches(secret.as_bytes(), body, &decoded) {
        return Err(ChangeWebhookError::Unauthorized(
          "x-vercel-signature does not match the source signing secret",
        ));
      }
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      Ok(parse_vercel_event(&payload))
    },
    ChangeEventSourceProvider::Argocd => {
      let verified = if header(headers, "x-ferricheck-signature").is_some() {
        verify_sha256_header(secret, headers, "x-ferricheck-signature", body, true).is_ok()
      } else if let Some(bearer) = header(headers, "authorization").and_then(|v| v.strip_prefix("Bearer ")) {
        constant_time_secret_eq(secret, bearer.trim())
      } else {
        return Err(ChangeWebhookError::Unauthorized(
          "missing X-Ferricheck-Signature or Authorization: Bearer header",
        ));
      };
      if !verified {
        return Err(ChangeWebhookError::Unauthorized(
          "signature or bearer token does not match the source signing secret",
        ));
      }
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      Ok(parse_argocd_event(&payload))
    },
    ChangeEventSourceProvider::Launchdarkly => {
      let auth = if header(headers, "x-ld-signature").is_some() {
        verify_sha256_header(secret, headers, "x-ld-signature", body, false)
      } else if header(headers, "x-ferricheck-signature").is_some() {
        verify_sha256_header(secret, headers, "x-ferricheck-signature", body, true)
      } else {
        Err("missing X-LD-Signature or X-Ferricheck-Signature header")
      };
      auth.map_err(ChangeWebhookError::Unauthorized)?;
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      Ok(Some(parse_launchdarkly_event(&payload)))
    },
    ChangeEventSourceProvider::Generic => {
      verify_sha256_header(secret, headers, "x-ferricheck-signature", body, true)
        .map_err(ChangeWebhookError::Unauthorized)?;
      let payload: Value =
        serde_json::from_slice(body).map_err(|_| ChangeWebhookError::InvalidPayload("the body is not JSON"))?;
      parse_generic_event(&payload).map(Some)
    },
  }
}

#[derive(sqlx::FromRow)]
struct InboundChangeSourceRow {
  org_id: Uuid,
  project_id: Uuid,
  provider: String,
  secret_ciphertext: Vec<u8>,
  environment: Option<String>,
}

async fn store_change_event(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  source_id: Uuid,
  source: &InboundChangeSourceRow,
  event: ParsedChangeEvent,
) -> sqlx::Result<Uuid> {
  let title = clip_chars(&event.title, MAX_CHANGE_TITLE_LEN);
  let version = event.version.map(|v| clip_chars(&v, MAX_CHANGE_VERSION_LEN));
  let environment = event
    .environment
    .or_else(|| source.environment.clone())
    .map(|e| clip_chars(&e, MAX_CHANGE_ENV_LEN));
  let commit_sha = event.commit_sha.map(|s| clip_chars(&s, MAX_CHANGE_SHA_LEN));
  let url = sanitize_http_url(event.url);
  let origin = clip_chars(&event.source, MAX_CHANGE_SOURCE_LEN);
  let metadata = sanitize_metadata(event.metadata);
  let occurred_at = event.occurred_at.unwrap_or_else(Utc::now);

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let event_id = sqlx::query_scalar::<_, Uuid>(
    "INSERT INTO change_events (
       org_id, project_id, kind, title, version, environment, commit_sha, url, source, metadata, occurred_at
     )
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
     RETURNING id",
  )
  .bind(source.org_id)
  .bind(source.project_id)
  .bind(event.kind.as_str())
  .bind(&title)
  .bind(&version)
  .bind(&environment)
  .bind(&commit_sha)
  .bind(&url)
  .bind(&origin)
  .bind(&metadata)
  .bind(occurred_at)
  .fetch_one(&mut **tx)
  .await?;

  publish(
    &mut **tx,
    source.org_id,
    Some(source.project_id),
    EventKind::ConfigUpdated,
    json!({ "changeEventId": event_id, "sourceId": source_id }),
  )
  .await?;
  Ok(event_id)
}

/// Receive inbound change event
///
/// Receives signed deployment, release, pipeline, or feature-flag webhooks
/// from `GitHub`, `GitLab`, Vercel, `ArgoCD`, `LaunchDarkly`, or generic
/// producers and records normalized project change events.
#[utoipa::path(
  post,
  path = "/api/v1/inbound/changes/{source_id}",
  tag = "change-events",
  params(("source_id" = Uuid, Path)),
  request_body(content = Object, description = "Provider webhook payload as signed by the sender"),
  responses((status = 200, body = ChangeEventReceived), (status = 400), (status = 401), (status = 404))
)]
async fn receive_change_event(
  State(state): State<AppState>,
  Path(source_id): Path<Uuid>,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<(StatusCode, Json<ChangeEventReceived>)> {
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let source = sqlx::query_as::<_, InboundChangeSourceRow>(
    "SELECT s.org_id, s.project_id, s.provider, s.secret_ciphertext, s.environment
     FROM change_event_sources s
     JOIN projects p ON p.id = s.project_id
     JOIN organizations o ON o.id = s.org_id
     WHERE s.id = $1
       AND s.enabled = true
       AND p.deleted_at IS NULL
       AND p.archived_at IS NULL
       AND o.deletion_requested_at IS NULL",
  )
  .bind(source_id)
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("change event source"))?;

  let decision = limiter::take(
    &state.db,
    &[
      (
        format!("inbound-changes-source:{source_id}"),
        INBOUND_CHANGES_SOURCE_QUOTA,
      ),
      (
        format!("inbound-changes-org:{}", source.org_id),
        INBOUND_CHANGES_ORG_QUOTA,
      ),
    ],
  )
  .await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }

  let provider = ChangeEventSourceProvider::parse(&source.provider).ok_or(ApiError::NotFound("change event source"))?;
  let secret_bytes = state
    .keys
    .open(source.org_id, CHANGE_SOURCE_SECRET_PURPOSE, &source.secret_ciphertext)
    .await?;
  let secret = String::from_utf8(secret_bytes)
    .map_err(|_| ApiError::Internal(anyhow::anyhow!("stored change-event signing secret is not valid UTF-8")))?;
  if secret.trim().is_empty() {
    return Err(ApiError::InvalidToken("source signing secret is empty".to_owned()));
  }

  let parsed = verify_and_parse_change_event(provider, &secret, &headers, &body).map_err(|err| match err {
    ChangeWebhookError::Unauthorized(why) => ApiError::InvalidToken(why.to_owned()),
    ChangeWebhookError::InvalidPayload(why) => ApiError::BadRequest(why.to_owned()),
  })?;

  let mut tx = state.db.begin().await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("UPDATE change_event_sources SET last_received_at = now() WHERE id = $1")
    .bind(source_id)
    .execute(&mut *tx)
    .await?;

  let Some(event) = parsed else {
    tx.commit().await?;
    return Ok((
      StatusCode::OK,
      Json(ChangeEventReceived {
        outcome: "ignored".to_owned(),
        change_event_id: None,
      }),
    ));
  };

  let event_id = store_change_event(&mut tx, source_id, &source, event).await?;
  tx.commit().await?;

  Ok((
    StatusCode::OK,
    Json(ChangeEventReceived {
      outcome: "recorded".to_owned(),
      change_event_id: Some(event_id),
    }),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::HeaderValue;

  fn signed(name: &'static str, value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(name, HeaderValue::from_str(value).unwrap());
    headers
  }

  #[test]
  fn pagerduty_signatures_are_checked_against_every_v1() {
    let body = br#"{"event":{"event_type":"incident.acknowledged","agent":{"summary":"Ana Example"},
      "data":{"incident_key":"0190b2a4-7c1e-7d3a-9f00-000000000001"}}}"#;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"pd secret").unwrap();
    mac.update(body);
    let good = hex::encode(mac.finalize().into_bytes());
    let headers = signed("x-pagerduty-signature", &format!("v1=00ff,v1={good}"));
    assert_eq!(
      pagerduty("pd secret", &headers, body).unwrap(),
      Some(Said {
        action: Action::Acknowledge,
        key: "0190b2a4-7c1e-7d3a-9f00-000000000001".to_owned(),
        by: Some("Ana Example".to_owned()),
      })
    );
    assert!(pagerduty("another secret", &headers, body).is_err());
  }

  #[test]
  fn incident_io_checks_the_signature_and_the_time() {
    let secret = format!("whsec_{}", STANDARD.encode([5_u8; 24]));
    let body = br#"{"event_type":"public_alert.alert_resolved_v1",
      "public_alert.alert_resolved_v1":{"deduplication_key":"k1"}}"#;
    let signature = crate::notify::deliver::standard_signature(&[&secret], "msg_1", 1_000, body);
    let mut headers = signed("webhook-signature", &signature);
    headers.insert("webhook-id", HeaderValue::from_static("msg_1"));
    headers.insert("webhook-timestamp", HeaderValue::from_static("1000"));
    assert_eq!(
      incident_io(&secret, &headers, body, 1_100)
        .unwrap()
        .map(|said| said.action),
      Some(Action::Resolve)
    );
    assert!(
      incident_io(&secret, &headers, body, 2_000).is_err(),
      "a replay later is refused"
    );
  }

  #[test]
  fn jsm_takes_the_secret_as_a_bearer_token() {
    let body = br#"{"action":"Close","alert":{"alias":"k2","username":"ana@example.com"}}"#;
    let headers = signed("authorization", "Bearer a long shared secret");
    assert_eq!(
      jsm("a long shared secret", &headers, body)
        .unwrap()
        .map(|said| said.action),
      Some(Action::Resolve)
    );
    assert!(jsm("a different secret", &headers, body).is_err());
  }

  fn sign_sha256_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
  }

  fn sign_sha1_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
  }

  #[test]
  fn github_signature_and_events_are_verified_and_parsed() {
    let secret = "gh-super-secret";
    let body = br#"{
      "deployment_status": { "state": "success", "target_url": "https://app.example.com/deploys/1", "creator": { "login": "octocat" } },
      "deployment": { "sha": "abcdef1234567890", "ref": "v2.1.0", "environment": "production" },
      "repository": { "full_name": "acme/web", "html_url": "https://github.com/acme/web" }
    }"#;
    let mut headers = signed(
      "x-hub-signature-256",
      &format!("sha256={}", sign_sha256_hex(secret, body)),
    );
    headers.insert("x-github-event", HeaderValue::from_static("deployment_status"));

    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::Deploy);
    assert_eq!(event.source, "github");
    assert_eq!(event.environment.as_deref(), Some("production"));
    assert_eq!(event.commit_sha.as_deref(), Some("abcdef1234567890"));
    assert_eq!(event.version.as_deref(), Some("v2.1.0"));
    assert_eq!(event.url.as_deref(), Some("https://app.example.com/deploys/1"));

    // Pending deployment_status is ignored.
    let pending = br#"{"deployment_status":{"state":"pending"},"deployment":{"sha":"abc","environment":"prod"}}"#;
    let mut pending_headers = signed(
      "x-hub-signature-256",
      &format!("sha256={}", sign_sha256_hex(secret, pending)),
    );
    pending_headers.insert("x-github-event", HeaderValue::from_static("deployment_status"));
    assert_eq!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &pending_headers, pending).unwrap(),
      None
    );

    // Release published.
    let rel = br#"{"action":"published","release":{"tag_name":"v3.0.0","name":"Spring Release","target_commitish":"deadbeef1234","html_url":"https://github.com/acme/web/releases/tag/v3.0.0"},"repository":{"full_name":"acme/web"}}"#;
    let mut rel_headers = signed(
      "x-hub-signature-256",
      &format!("sha256={}", sign_sha256_hex(secret, rel)),
    );
    rel_headers.insert("x-github-event", HeaderValue::from_static("release"));
    let rel_event = verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &rel_headers, rel)
      .unwrap()
      .unwrap();
    assert_eq!(rel_event.version.as_deref(), Some("v3.0.0"));
    assert_eq!(rel_event.commit_sha.as_deref(), Some("deadbeef1234"));

    // Workflow run success.
    let wf = br#"{"action":"completed","workflow_run":{"name":"Deploy Prod","display_title":"Deploy main","conclusion":"success","head_sha":"1234567890abcdef","head_branch":"main","html_url":"https://github.com/acme/web/actions/runs/9"},"repository":{"full_name":"acme/web"}}"#;
    let mut wf_headers = signed(
      "x-hub-signature-256",
      &format!("sha256={}", sign_sha256_hex(secret, wf)),
    );
    wf_headers.insert("x-github-event", HeaderValue::from_static("workflow_run"));
    let wf_event = verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &wf_headers, wf)
      .unwrap()
      .unwrap();
    assert_eq!(wf_event.commit_sha.as_deref(), Some("1234567890abcdef"));
    assert!(wf_event.title.contains("Deploy main"));

    // Push event.
    let push = br#"{"ref":"refs/heads/main","after":"0123456789abcdef","compare":"https://github.com/acme/web/compare/a...b","head_commit":{"id":"0123456789abcdef","message":"Fix checkout race\n\nDetails"},"repository":{"full_name":"acme/web"}}"#;
    let mut push_headers = signed(
      "x-hub-signature-256",
      &format!("sha256={}", sign_sha256_hex(secret, push)),
    );
    push_headers.insert("x-github-event", HeaderValue::from_static("push"));
    let push_event = verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &push_headers, push)
      .unwrap()
      .unwrap();
    assert_eq!(push_event.title, "acme/web: Fix checkout race");
    assert_eq!(push_event.version.as_deref(), Some("main"));

    // Tampered body and missing header are rejected.
    let mut tampered = body.to_vec();
    tampered.push(b' ');
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &headers, &tampered),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Github, secret, &HeaderMap::new(), body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }

  #[test]
  fn gitlab_token_and_hooks_are_verified_and_parsed() {
    let secret = "gl-secret-token";
    let deploy_body = br#"{
      "object_kind": "deployment",
      "status": "success",
      "environment": "staging",
      "short_sha": "abc1234",
      "deployable_url": "https://gitlab.example.com/acme/web/-/jobs/42",
      "project": { "path_with_namespace": "acme/web" }
    }"#;
    let headers = signed("x-gitlab-token", secret);
    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Gitlab, secret, &headers, deploy_body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::Deploy);
    assert_eq!(event.source, "gitlab");
    assert_eq!(event.environment.as_deref(), Some("staging"));
    assert_eq!(event.commit_sha.as_deref(), Some("abc1234"));

    let pipe_body = br#"{
      "object_kind": "pipeline",
      "object_attributes": { "id": 77, "ref": "main", "sha": "fedcba987654", "status": "success", "url": "https://gitlab.example.com/acme/web/-/pipelines/77" },
      "commit": { "title": "Release payments" },
      "project": { "path_with_namespace": "acme/web" }
    }"#;
    let pipe_event = verify_and_parse_change_event(ChangeEventSourceProvider::Gitlab, secret, &headers, pipe_body)
      .unwrap()
      .unwrap();
    assert_eq!(pipe_event.commit_sha.as_deref(), Some("fedcba987654"));
    assert_eq!(pipe_event.title, "acme/web: Release payments");

    let wrong = signed("x-gitlab-token", "wrong-token");
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Gitlab, secret, &wrong, deploy_body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(
        ChangeEventSourceProvider::Gitlab,
        secret,
        &HeaderMap::new(),
        deploy_body
      ),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }

  #[test]
  fn vercel_hmac_sha1_and_deployments_are_verified_and_parsed() {
    let secret = "vercel-signing-secret";
    let body = br#"{
      "type": "deployment.succeeded",
      "createdAt": 1765180800000,
      "payload": {
        "target": "production",
        "deployment": {
          "id": "dpl_123",
          "name": "marketing-web",
          "url": "marketing-web-abc.vercel.app",
          "meta": { "githubCommitSha": "998877665544", "githubCommitRef": "main" }
        }
      }
    }"#;
    let headers = signed("x-vercel-signature", &sign_sha1_hex(secret, body));
    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Vercel, secret, &headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::Deploy);
    assert_eq!(event.source, "vercel");
    assert_eq!(event.environment.as_deref(), Some("production"));
    assert_eq!(event.commit_sha.as_deref(), Some("998877665544"));
    assert_eq!(event.url.as_deref(), Some("https://marketing-web-abc.vercel.app"));
    assert!(event.occurred_at.is_some());

    // Tampered and missing signatures rejected.
    let mut bad = body.to_vec();
    bad.push(b'!');
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Vercel, secret, &headers, &bad),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Vercel, secret, &HeaderMap::new(), body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }

  #[test]
  fn argocd_supports_hmac_and_bearer_authentication() {
    let secret = "argo-secret";
    let body = br#"{
      "app": "checkout-api",
      "revision": "c0ffee1234",
      "environment": "prod-us-east",
      "status": "Synced",
      "url": "https://argocd.example.com/applications/checkout-api"
    }"#;
    let hmac_headers = signed(
      "x-ferricheck-signature",
      &format!("sha256={}", sign_sha256_hex(secret, body)),
    );
    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Argocd, secret, &hmac_headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::Deploy);
    assert_eq!(event.source, "argocd");
    assert_eq!(event.commit_sha.as_deref(), Some("c0ffee1234"));
    assert_eq!(event.environment.as_deref(), Some("prod-us-east"));

    let bearer_headers = signed("authorization", &format!("Bearer {secret}"));
    let bearer_event = verify_and_parse_change_event(ChangeEventSourceProvider::Argocd, secret, &bearer_headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(bearer_event.title, event.title);

    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Argocd, "other", &bearer_headers, body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Argocd, secret, &HeaderMap::new(), body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }

  #[test]
  fn launchdarkly_verifies_signature_and_records_feature_flag_event() {
    let secret = "ld-webhook-secret";
    let body = br#"{
      "kind": "flag",
      "title": "Enabled new-checkout-flow in production",
      "titleVerb": "turned on",
      "date": 1765180800000,
      "environment": "production",
      "_links": { "canonical": { "href": "https://app.launchdarkly.com/default/production/features/new-checkout-flow" } }
    }"#;
    let headers = signed("x-ld-signature", &sign_sha256_hex(secret, body));
    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Launchdarkly, secret, &headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::FeatureFlag);
    assert_eq!(event.source, "launchdarkly");
    assert_eq!(event.title, "Enabled new-checkout-flow in production");
    assert_eq!(event.environment.as_deref(), Some("production"));
    assert!(event.occurred_at.is_some());

    // Fallback X-Ferricheck-Signature header also works.
    let fc_headers = signed(
      "x-ferricheck-signature",
      &format!("sha256={}", sign_sha256_hex(secret, body)),
    );
    assert!(verify_and_parse_change_event(ChangeEventSourceProvider::Launchdarkly, secret, &fc_headers, body).is_ok());

    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Launchdarkly, "wrong", &headers, body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Launchdarkly, secret, &HeaderMap::new(), body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }

  #[test]
  fn generic_webhook_verifies_hmac_and_parses_fields() {
    let secret = "generic-secret";
    let body = br#"{
      "kind": "config",
      "title": "Updated CDN cache TTL",
      "source": "terraform",
      "revision": "a1b2c3d4",
      "environment": "production",
      "url": "https://ci.example.com/runs/55",
      "occurredAt": "2026-12-08T10:00:00Z",
      "metadata": { "planId": "pln_9" }
    }"#;
    let headers = signed(
      "x-ferricheck-signature",
      &format!("sha256={}", sign_sha256_hex(secret, body)),
    );
    let event = verify_and_parse_change_event(ChangeEventSourceProvider::Generic, secret, &headers, body)
      .unwrap()
      .unwrap();
    assert_eq!(event.kind, ChangeEventKind::Config);
    assert_eq!(event.title, "Updated CDN cache TTL");
    assert_eq!(event.source, "terraform");
    assert_eq!(event.commit_sha.as_deref(), Some("a1b2c3d4"));
    assert_eq!(event.environment.as_deref(), Some("production"));
    assert_eq!(event.url.as_deref(), Some("https://ci.example.com/runs/55"));
    assert_eq!(event.metadata["planId"], "pln_9");
    assert!(event.occurred_at.is_some());

    // Missing title returns InvalidPayload (400), tampered signature returns Unauthorized (401).
    let no_title = br#"{"kind":"deploy"}"#;
    let no_title_headers = signed(
      "x-ferricheck-signature",
      &format!("sha256={}", sign_sha256_hex(secret, no_title)),
    );
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Generic, secret, &no_title_headers, no_title),
      Err(ChangeWebhookError::InvalidPayload(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Generic, "bad-secret", &headers, body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Generic, secret, &HeaderMap::new(), body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    // Empty or whitespace-only decrypted secrets must always be rejected.
    let empty_sig = signed(
      "x-ferricheck-signature",
      &format!("sha256={}", sign_sha256_hex("", body)),
    );
    assert!(matches!(
      verify_and_parse_change_event(ChangeEventSourceProvider::Generic, "", &empty_sig, body),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
    assert!(matches!(
      verify_and_parse_change_event(
        ChangeEventSourceProvider::Gitlab,
        "   ",
        &signed("x-gitlab-token", ""),
        body
      ),
      Err(ChangeWebhookError::Unauthorized(_))
    ));
  }
}
