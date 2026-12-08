//! In-process HTTP forwarding, route/scope mapping, response shaping, and
//! error translation for MCP tool invocations.

use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Body;
use http::{HeaderValue, Method, Request, header};
use http_body_util::BodyExt;
use rmcp::model::{CallToolResult, ContentBlock, ProtocolVersion, Resource};
use serde_json::{Map, Value, json};
use tokio::time::Instant;
use tower::ServiceExt;

use super::params::{
  ComponentImpact, DEFAULT_WAIT_SECONDS, MAX_TOOL_WAIT_SECONDS, RouteFields, RunSuiteFiles, SuiteFile, WindowFields,
};
use super::schema::property_names;
use super::{Mcp, NamedOrg, endpoint};
use crate::api::wait::MAX_WAIT_SECONDS;
use crate::scopes::{Need, Scope, Scopes};

/// Between asks for a runner with room; each ask already looks for a few
/// seconds.
pub(super) const NO_CAPACITY_RETRY: Duration = Duration::from_secs(1);

/// The manifest of files given inline, and their bytes by digest.
pub(super) fn inline_tree(
  files: &[SuiteFile],
) -> Result<
  (
    ferricheck_core::suite::Manifest,
    std::collections::BTreeMap<String, &[u8]>,
  ),
  Failure,
> {
  let invalid = |message: String| Failure {
    field: Some("files".to_owned()),
    ..Failure::new("invalid", message)
  };
  if files.is_empty() {
    return Err(invalid("give at least one file".to_owned()));
  }
  if files.len() > MAX_INLINE_FILES {
    return Err(invalid(format!(
      "at most {MAX_INLINE_FILES} files; ship a larger suite with `ferricheck run`"
    )));
  }
  let mut blobs = std::collections::BTreeMap::new();
  let mut listed = Vec::with_capacity(files.len());
  let mut total = 0;
  for file in files {
    let bytes = file.content.as_bytes();
    if bytes.len() > MAX_INLINE_FILE {
      return Err(invalid(format!(
        "{} is over {} KiB; ship it with `ferricheck run`",
        file.path,
        MAX_INLINE_FILE / 1024
      )));
    }
    total += bytes.len();
    let digest = ferricheck_core::suite::sha256_hex(bytes);
    listed.push(ferricheck_core::suite::ManifestFile {
      path: file.path.trim_start_matches("./").to_owned(),
      digest: digest.clone(),
      size: bytes.len() as u64,
      executable: false,
    });
    blobs.insert(digest, bytes);
  }
  if total > MAX_INLINE_TOTAL {
    return Err(invalid(format!(
      "the files add up to over {} MiB; ship the suite with `ferricheck run`",
      MAX_INLINE_TOTAL / (1024 * 1024)
    )));
  }
  let manifest = ferricheck_core::suite::Manifest::new(listed);
  manifest.validate().map_err(invalid)?;
  Ok((manifest, blobs))
}

/// What `run_suite_files` takes inline; a larger suite ships with
/// `ferricheck run`.
const MAX_INLINE_FILES: usize = 200;
const MAX_INLINE_FILE: usize = 512 * 1024;
const MAX_INLINE_TOTAL: usize = 4 * 1024 * 1024;

/// Long text a run carries inline (a page snapshot, executor output) is cut
/// to this many characters; the run's own URL has the rest.
const MAX_INLINE_CHARS: usize = 4000;
/// Hard cap on raw artifact bytes read in-process by MCP resources and
/// `get_run_screenshot`, preventing multi-hundred-MiB traces or videos from
/// exhausting server memory.
pub(super) const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;

/// RFC 3986 path-segment percent-encoding: keeps unreserved characters
/// (`A-Za-z0-9-._~`) literal and encodes all other bytes as `%XX` (spaces
/// become `%20`, never `+`).
pub(super) fn percent_encode_path_segment(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for byte in input.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      out.push(char::from(byte));
    } else {
      let _ = write!(out, "%{byte:02X}");
    }
  }
  out
}

/// Strict RFC 3986 percent-decoding for a URI path segment (`+` stays literal
/// `+`, never space). Returns `Err(())` on malformed `%XX` or invalid UTF-8.
pub(super) fn percent_decode_path_segment(input: &str) -> Result<String, ()> {
  let bytes = input.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    if bytes[i] == b'%' {
      if i + 2 >= bytes.len() {
        return Err(());
      }
      let hi = hex_nibble(bytes[i + 1]).ok_or(())?;
      let lo = hex_nibble(bytes[i + 2]).ok_or(())?;
      out.push((hi << 4) | lo);
      i += 3;
    } else {
      out.push(bytes[i]);
      i += 1;
    }
  }
  String::from_utf8(out).map_err(|_| ())
}

const fn hex_nibble(byte: u8) -> Option<u8> {
  match byte {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
  }
}

/// Whether a decoded artifact filename is a plain single path segment with no
/// traversal, directory separators, or NUL bytes.
pub(super) fn is_valid_artifact_name(name: &str) -> bool {
  !name.is_empty()
    && name != "."
    && !name.contains('/')
    && !name.contains('\\')
    && !name.contains("..")
    && !name.contains('\0')
}

/// An API answer other than success, as a tool error the model can act on.
#[derive(Debug)]
pub(super) struct Failure {
  pub(super) code: String,
  pub(super) message: String,
  pub(super) field: Option<String>,
  pub(super) confirmation: Option<Box<Value>>,
  /// The scope an `insufficient_scope` refusal names.
  pub(super) scope: Option<String>,
}

impl Failure {
  pub(super) fn new(code: &str, message: impl Into<String>) -> Self {
    Self {
      code: code.to_owned(),
      message: message.into(),
      field: None,
      confirmation: None,
      scope: None,
    }
  }

  pub(super) fn from_api(status: http::StatusCode, body: &Value) -> Self {
    let error = &body["error"];
    let code = error["code"].as_str().map_or_else(
      || match status.as_u16() {
        401 => "unauthenticated",
        403 => "forbidden",
        404 => "not_found",
        409 => "conflict",
        400 | 422 => "invalid",
        _ => "internal",
      },
      |code| code,
    );
    Self {
      code: code.to_owned(),
      message: error["message"]
        .as_str()
        .map_or_else(|| status.to_string(), str::to_owned),
      field: error["field"].as_str().map(str::to_owned),
      confirmation: error
        .get("confirmation")
        .filter(|c| c.is_object())
        .cloned()
        .map(Box::new),
      scope: error["scope"].as_str().map(str::to_owned),
    }
  }

  /// What went wrong and what to do about it.
  pub(super) fn advice(&self) -> String {
    let message = self.message.trim_end_matches('.');
    match self.code.as_str() {
      "unauthenticated" => "The credentials are missing, revoked or expired. Connect with an organization API key \
                            sent as Authorization: Bearer fck_..., or sign in again over OAuth."
        .to_owned(),
      "forbidden" => {
        format!("{message}. These credentials' role does not allow it; a person with a higher role can do it.")
      },
      "denied" => format!(
        "{message}. A policy refuses it, not the credentials' role; tell the user, who can ask an administrator."
      ),
      "insufficient_scope" => {
        let scope = self.scope.as_deref().unwrap_or("a further");
        format!(
          "The API key or agent token lacks the {scope} scope. An agent signed in over OAuth gets it by \
           connecting again and leaving {scope} ticked on the consent screen, if the person's role and the \
           organization's agent policy allow it; an API key needs a new key that holds it."
        )
      },
      "not_found" => format!("{message}. Check the id: the list_ tools return the ones that exist."),
      "invalid" => match &self.field {
        Some(field) => format!("{field}: {message}. Correct it and call again."),
        None => format!("{message}. Correct the arguments and call again."),
      },
      "confirmation_required" => {
        let confirmation = self.confirmation.as_deref();
        let plan = confirmation.map_or_default(|c| c["plan"].to_string());
        let token = confirmation.and_then(|c| c["token"].as_str()).unwrap_or_default();
        format!(
          "{message}\n\nPlan: {plan}\n\nAsk the user to approve this plan. Once they do, call the tool again with \
           the same arguments and confirmation set to \"{token}\"."
        )
      },
      "not_configured" => format!(
        "{message}. This server was not set up for it, so trying again will not help; tell the user, whose \
         operator can set it up."
      ),
      "rate_limited" | "unavailable" | "internal" => {
        format!("{message}. The server could not do this right now; try again shortly.")
      },
      _ => format!("{message}."),
    }
  }
}

impl From<Failure> for CallToolResult {
  fn from(failure: Failure) -> Self {
    let mut error = json!({ "code": failure.code, "message": failure.message });
    if let Some(field) = &failure.field {
      error["field"] = Value::from(field.clone());
    }
    if let Some(confirmation) = &failure.confirmation {
      error["confirmation"] = (**confirmation).clone();
    }
    if let Some(scope) = &failure.scope {
      error["scope"] = Value::from(scope.clone());
    }
    let mut result = Self::error(vec![ContentBlock::text(failure.advice())]);
    result.structured_content = Some(json!({ "error": error }));
    result
  }
}

/// A tool's answer: structured content with its text copy, then any links.
pub(super) fn answer(outcome: Result<(Value, Vec<ContentBlock>), Failure>) -> CallToolResult {
  match outcome {
    Ok((value, links)) => {
      let mut result = CallToolResult::structured(value);
      result.content.extend(links);
      result
    },
    Err(failure) => failure.into(),
  }
}

pub(super) fn plain(outcome: Result<Value, Failure>) -> CallToolResult {
  answer(outcome.map(|value| (value, Vec::new())))
}

/// How much of a response body an agent is handed: enough to see what came
/// back, without a page's HTML filling its context. The run page keeps the
/// runner's whole preview.
pub(super) const AGENT_BODY_PREVIEW: usize = 2048;

/// A finished job or a run as an agent reads it: its steps and its script's
/// output once. `progress` is how a job reports steps while it runs, and a
/// test's raw outcome repeats them; both copies of `detail.steps` go once it
/// is done. What the script printed is in `detail.log`, cut to what an agent
/// reads with a link to the rest, so the raw outcome's `stdout` and
/// `stderr` and the script's lines in `detail.console` go too: left in, they
/// carried the whole output uncut, three times over.
pub(super) fn brief_job(value: &mut Value) {
  if matches!(value["status"].as_str(), Some("done" | "cancelled"))
    && let Some(map) = value.as_object_mut()
  {
    map.remove("progress");
  }
  for path in [&["result", "results"][..], &["detail", "results"], &["results"]] {
    let results = path.iter().try_fold(&mut *value, |at, key| at.get_mut(*key));
    if let Some(Value::Array(finished)) = results.and_then(|results| results.get_mut("finished")) {
      for event in finished {
        if let Some(Value::Object(outcome)) = event.get_mut("event").and_then(|event| event.get_mut("outcome")) {
          for field in ["steps", "stdout", "stderr"] {
            outcome.remove(field);
          }
        }
      }
    }
  }
  for path in [&["result", "detail"][..], &["detail"]] {
    let detail = path.iter().try_fold(&mut *value, |at, key| at.get_mut(*key));
    if let Some(detail) = detail.filter(|detail| detail["log"].is_string())
      && let Some(Value::Array(console)) = detail.get_mut("console")
    {
      console.retain(|line| line["source"] == "page");
    }
  }
  brief_previews(value);
}

/// Cuts every `bodyPreview` in a run or a job down to what an agent reads,
/// saying how much was left out, and empties a redirect hop's headers where
/// they are the response's own, which every step of an exchange repeats.
pub(super) fn brief_previews(value: &mut Value) {
  match value {
    Value::Object(map) => {
      if let Some(headers) = map
        .get("response")
        .and_then(|response| response.get("headers"))
        .cloned()
        && let Some(Value::Array(hops)) = map.get_mut("exchange").and_then(|exchange| exchange.get_mut("hops"))
      {
        for hop in hops {
          if hop.get("headers") == Some(&headers) {
            hop["headers"] = Value::Array(Vec::new());
          }
        }
      }
      for (key, inner) in map.iter_mut() {
        match inner {
          Value::String(text) if key == "bodyPreview" && text.len() > AGENT_BODY_PREVIEW => {
            let mut end = AGENT_BODY_PREVIEW;
            while !text.is_char_boundary(end) {
              end -= 1;
            }
            let left = text.len() - end;
            text.truncate(end);
            let _ = write!(text, "… ({left} more bytes on the run page)");
          },
          _ => brief_previews(inner),
        }
      }
    },
    Value::Array(values) => values.iter_mut().for_each(brief_previews),
    _ => {},
  }
}

/// `path` with the parameters given, encoded, as its query.
pub(super) fn with_query(path: String, params: &[(&str, Option<String>)]) -> String {
  let mut query = url::form_urlencoded::Serializer::new(String::new());
  for (name, value) in params {
    if let Some(value) = value {
      query.append_pair(name, value);
    }
  }
  let query = query.finish();
  if query.is_empty() {
    path
  } else {
    format!("{path}?{query}")
  }
}

/// How long `end_session` waits for the runner to stop the browser.
pub(super) const SESSION_END_WAIT: Duration = Duration::from_secs(15);

/// Whether a session has stopped, one way or another.
pub(super) fn session_settled(session: &Value) -> bool {
  !matches!(session["status"].as_str(), Some("queued" | "starting" | "live"))
}

/// A tool's list as `{ items }`, from a list or from a page of one.
pub(super) fn items(value: Value) -> Value {
  let list = match value {
    Value::Object(mut page) if page.contains_key("items") => page.remove("items").unwrap_or_default(),
    other => other,
  };
  let mut object = Map::new();
  object.insert("items".to_owned(), list);
  Value::Object(object)
}

/// The API route each tool calls (the one needing the most, for a tool
/// that calls several), so `tools/list` can leave out what the key's scopes
/// would refuse. The scope comes from the API's own route table.
pub(super) const TOOL_ROUTES: &[(&str, Method, &str)] = &[
  (
    "list_checks",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks",
  ),
  (
    "get_check",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "run_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/run",
  ),
  (
    "get_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}",
  ),
  (
    "get_run_context",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}/context",
  ),
  (
    "get_run_network",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}/network",
  ),
  (
    "get_run_screenshot",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}/artifacts/{name}",
  ),
  (
    "get_check_values",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/values",
  ),
  (
    "diagnose_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}/diagnose",
  ),
  (
    "list_incidents",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents",
  ),
  (
    "get_incident",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}",
  ),
  (
    "acknowledge_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge",
  ),
  (
    "resolve_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve",
  ),
  (
    "open_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents",
  ),
  (
    "update_incident",
    Method::PATCH,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}",
  ),
  (
    "comment_on_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments",
  ),
  ("list_status_pages", Method::GET, "/api/v1/orgs/{org}/status-pages"),
  (
    "get_postmortem",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem",
  ),
  (
    "write_postmortem",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem",
  ),
  ("list_follow_ups", Method::GET, "/api/v1/orgs/{org}/follow-ups"),
  (
    "add_follow_up",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups",
  ),
  ("get_status_page", Method::GET, "/api/v1/orgs/{org}/status-pages/{id}"),
  (
    "publish_incident",
    Method::POST,
    "/api/v1/orgs/{org}/status-pages/{id}/reports",
  ),
  (
    "post_status_update",
    Method::POST,
    "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates",
  ),
  (
    "create_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks",
  ),
  (
    "update_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "pause_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "resume_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "mute_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/mute",
  ),
  (
    "test_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/test",
  ),
  (
    "get_job",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/jobs/{id}",
  ),
  (
    "wait_for_job",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/jobs/{id}",
  ),
  (
    "trigger_checks",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/batches",
  ),
  (
    "get_batch",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/batches/{id}",
  ),
  (
    "wait_for_batch",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/batches/{id}",
  ),
  ("list_organizations", Method::GET, "/api/v1/orgs/{org}"),
  ("list_projects", Method::GET, "/api/v1/orgs/{org}/projects"),
  ("list_runs", Method::GET, "/api/v1/orgs/{org}/projects/{project}/runs"),
  (
    "get_check_history",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/history",
  ),
  ("get_project", Method::GET, "/api/v1/orgs/{org}/projects/{project}"),
  (
    "get_project_setup",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/setup",
  ),
  (
    "move_checks",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/move",
  ),
  ("list_locations", Method::GET, "/api/v1/orgs/{org}/locations"),
  (
    "list_environments",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/environments",
  ),
  ("list_variables", Method::GET, "/api/v1/orgs/{org}/variables"),
  ("set_variable", Method::POST, "/api/v1/orgs/{org}/variables"),
  ("create_project", Method::POST, "/api/v1/orgs/{org}/projects"),
  (
    "create_environment",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/environments",
  ),
  (
    "rename_environment",
    Method::PATCH,
    "/api/v1/orgs/{org}/projects/{project}/environments/{id}",
  ),
  (
    "delete_environment",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/environments/{id}",
  ),
  ("delete_variable", Method::DELETE, "/api/v1/orgs/{org}/variables/{id}"),
  ("deploy", Method::POST, "/api/v1/orgs/{org}/projects/{project}/deploy"),
  (
    "start_suite_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "run_suite_files",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "list_suite_runs",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "get_suite_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}",
  ),
  (
    "wait_for_suite_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}",
  ),
  (
    "list_failing_tests",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests",
  ),
  (
    "list_suites",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suites",
  ),
  (
    "list_suite_tests",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests",
  ),
  (
    "mute_test",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute",
  ),
  (
    "unmute_test",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute",
  ),
  (
    "create_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions",
  ),
  (
    "list_tunnels",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/tunnels",
  ),
  (
    "get_tunnel",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}",
  ),
  (
    "list_browser_files",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/browser-files",
  ),
  (
    "create_share_link",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/share-links",
  ),
  (
    "list_share_links",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/share-links",
  ),
  (
    "revoke_share_link",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/share-links/{id}",
  ),
  (
    "list_browser_profiles",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/browser-profiles",
  ),
  (
    "clear_browser_profile",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}/clear",
  ),
  (
    "list_sessions",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions",
  ),
  (
    "end_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end",
  ),
  (
    "get_session",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}",
  ),
  (
    "get_session_evidence",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/console",
  ),
  (
    "control_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/command",
  ),
  (
    "export_session",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/export",
  ),
  (
    "connect_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/connect",
  ),
  (
    "extend_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/extend",
  ),
  (
    "request_human",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human",
  ),
  (
    "start_agent_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs",
  ),
  (
    "get_agent_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}",
  ),
  (
    "approve_agent_action",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/approve",
  ),
  (
    "list_visual_changes",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/visual/comparisons",
  ),
  (
    "review_visual_changes",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/visual/review",
  ),
  (
    "merge_visual_baselines",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/visual/merge",
  ),
  ("list_org_incidents", Method::GET, "/api/v1/orgs/{org}/incidents"),
  ("list_channels", Method::GET, "/api/v1/orgs/{org}/channels"),
  (
    "list_escalation_policies",
    Method::GET,
    "/api/v1/orgs/{org}/escalation-policies",
  ),
  ("who_is_on_call", Method::GET, "/api/v1/orgs/{org}/schedules"),
  (
    "create_override",
    Method::POST,
    "/api/v1/orgs/{org}/schedules/{id}/overrides",
  ),
  ("list_deliveries", Method::GET, "/api/v1/orgs/{org}/deliveries"),
  (
    "get_incident_paging",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/paging",
  ),
  (
    "list_alert_routes",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes",
  ),
  (
    "create_alert_route",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes",
  ),
  (
    "update_alert_route",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}",
  ),
  (
    "delete_alert_route",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}",
  ),
  (
    "list_maintenance_windows",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/maintenance",
  ),
  (
    "create_maintenance_window",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/maintenance",
  ),
  (
    "update_maintenance_window",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}",
  ),
  (
    "delete_maintenance_window",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}",
  ),
  ("list_slos", Method::GET, "/api/v1/orgs/{org}/projects/{project}/slos"),
  (
    "get_slo",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/slos/{slo}/status",
  ),
  ("create_slo", Method::POST, "/api/v1/orgs/{org}/projects/{project}/slos"),
  (
    "delete_slo",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/slos/{slo}",
  ),
  (
    "list_change_events",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/change-events",
  ),
  (
    "create_change_event",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/change-events",
  ),
  (
    "delete_change_event",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/change-events/{event}",
  ),
  (
    "list_bot_auth_keys",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys",
  ),
  (
    "rotate_bot_auth_key",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/rotate",
  ),
  (
    "revoke_bot_auth_key",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/{key_id}/revoke",
  ),
  (
    "list_agent_runs",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs",
  ),
  (
    "cancel_agent_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/cancel",
  ),
  (
    "reject_agent_action",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/reject",
  ),
  (
    "start_incident_agent",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/agent",
  ),
  (
    "delete_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/bulk",
  ),
  (
    "create_browser_profile",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/browser-profiles",
  ),
  (
    "take_session_control",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control",
  ),
  (
    "release_session_control",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control",
  ),
  (
    "answer_session_human_request",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human/{request}/answer",
  ),
  (
    "session_snapshot",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_run_script",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_screenshot",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_search_page",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_diagnostics",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_webmcp_tools",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_webmcp_call",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_run_bdd",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
  (
    "session_extract",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp",
  ),
];

/// Every non-admin scope a tool needs, in [`Scope::ALL`] order: what the
/// endpoint's challenge and protected resource metadata name, and what an
/// OAuth client asking for nothing in particular is offered. Admin-only
/// tools require an explicitly granted `admin` key or token and are never
/// auto-offered on the default OAuth challenge.
#[must_use]
pub fn offered_scopes() -> Vec<Scope> {
  let needed: Vec<Scope> = TOOL_ROUTES
    .iter()
    .filter_map(|(_, method, path)| match crate::scopes::for_route(method, path) {
      Some(Need::Scope(scope)) if scope != Scope::Admin => Some(scope),
      _ => None,
    })
    .collect();
  Scope::ALL.into_iter().filter(|scope| needed.contains(scope)).collect()
}

tokio::task_local! {
  /// What the API warned about while a tool ran (`ferricheck-warning`, such
  /// as a project named by a slug it had before), for the tool's answer.
  pub(super) static WARNINGS: std::cell::RefCell<Vec<String>>;
}

/// The API route a tool calls, which decides the scope it needs and where
/// the docs link it to.
#[must_use]
pub fn tool_route(name: &str) -> Option<(&'static Method, &'static str)> {
  TOOL_ROUTES
    .iter()
    .find(|(tool, _, _)| *tool == name)
    .map(|(_, method, path)| (method, *path))
}

/// Whether a key holding `scopes` may call the tool.
pub(super) fn tool_allowed(name: &str, scopes: Scopes) -> bool {
  TOOL_ROUTES
    .iter()
    .find(|(tool, _, _)| *tool == name)
    .and_then(|(_, method, path)| crate::scopes::for_route(method, path))
    .is_some_and(|need| match need {
      Need::Nothing => true,
      Need::Scope(scope) => scopes.allows(scope),
    })
}

impl Mcp {
  pub(super) async fn send(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<Value>,
    idempotency_key: Option<&str>,
  ) -> Result<Value, Failure> {
    let body = body.map(|body| (Body::from(body.to_string()), "application/json"));
    self.send_body(parts, method, path, body, idempotency_key).await
  }

  pub(super) async fn send_body(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<(Body, &'static str)>,
    idempotency_key: Option<&str>,
  ) -> Result<Value, Failure> {
    let agent = parts.extensions.get::<crate::auth::AgentKey>().copied();
    let auth = parts.headers.get(header::AUTHORIZATION).cloned();
    if agent.is_none() && auth.is_none() {
      return Err(Failure::new("unauthenticated", "no API key was sent"));
    }
    let mut request = Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
      request = request.header(header::AUTHORIZATION, auth);
    }
    if let Some(agent) = agent {
      request = request.extension(agent);
    }
    if let Some(key) = idempotency_key {
      let value =
        HeaderValue::from_str(key).map_err(|_| Failure::new("invalid", "idempotency_key must be printable ASCII"))?;
      request = request.header(crate::api::idempotency::HEADER, value);
    }
    // Always marked, so the API accepts the OAuth access tokens issued for
    // this endpoint, and only on the requests it forwards.
    let client = parts
      .extensions
      .get::<crate::auth::McpClient>()
      .cloned()
      .unwrap_or(crate::auth::McpClient(None));
    request = request.extension(client);
    request = request.extension(endpoint(parts));
    if let Some(value) = parts.headers.get(header::USER_AGENT) {
      request = request.header(header::USER_AGENT, value.clone());
    }
    // The caller's address as the outer request resolved it, never read
    // again from headers the inner request does not carry the same way.
    if let Some(resolved) = parts.extensions.get::<crate::auth::ResolvedClient>() {
      request = request.extension(*resolved);
    }
    let body = match body {
      Some((body, content_type)) => {
        request = request.header(header::CONTENT_TYPE, content_type);
        body
      },
      None => Body::empty(),
    };
    let internal = |error: &dyn std::fmt::Display| Failure::new("internal", error.to_string());
    let request = request.body(body).map_err(|e| internal(&e))?;
    let response = self.api.clone().oneshot(request).await.map_err(|e| internal(&e))?;
    if let Some(warning) = response
      .headers()
      .get(crate::auth::WARNING_HEADER)
      .and_then(|value| value.to_str().ok())
    {
      // Outside a tool call (listing tools) there is no answer to carry it.
      let _ = WARNINGS.try_with(|warnings| {
        let mut warnings = warnings.borrow_mut();
        if !warnings.iter().any(|known| known == warning) {
          warnings.push(warning.to_owned());
        }
      });
    }
    let status = response.status();
    let bytes = response
      .into_body()
      .collect()
      .await
      .map_err(|e| internal(&e))?
      .to_bytes();
    let value: Value = if bytes.is_empty() {
      Value::Null
    } else {
      serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    if !status.is_success() {
      return Err(Failure::from_api(status, &value));
    }
    Ok(value)
  }

  /// Every item of a list, page after page, as one array.
  pub(super) async fn every(&self, parts: &http::request::Parts, path: &str) -> Result<Value, Failure> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
      let joiner = if path.contains('?') { '&' } else { '?' };
      let page_path = match &cursor {
        Some(before) => format!("{path}{joiner}limit=200&before={before}"),
        None => format!("{path}{joiner}limit=200"),
      };
      let mut page = self.call(parts, Method::GET, &page_path, None).await?;
      if let Some(Value::Array(items)) = page.get_mut("items").map(Value::take) {
        all.extend(items);
      }
      match page["nextCursor"].as_str() {
        Some(next) => cursor = Some(next.to_owned()),
        None => return Ok(Value::Array(all)),
      }
    }
  }

  pub(super) async fn call(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<Value>,
  ) -> Result<Value, Failure> {
    self.send(parts, method, path, body, None).await
  }

  /// Fetches raw bytes and Content-Type from an in-process GET route (used
  /// for run artifacts and failure screenshots without JSON parsing).
  pub(super) async fn fetch_bytes(
    &self,
    parts: &http::request::Parts,
    path: &str,
  ) -> Result<(Vec<u8>, String), Failure> {
    let agent = parts.extensions.get::<crate::auth::AgentKey>().copied();
    let auth = parts.headers.get(header::AUTHORIZATION).cloned();
    if agent.is_none() && auth.is_none() {
      return Err(Failure::new("unauthenticated", "no API key was sent"));
    }
    let mut request = Request::builder().method(Method::GET).uri(path);
    if let Some(auth) = auth {
      request = request.header(header::AUTHORIZATION, auth);
    }
    if let Some(agent) = agent {
      request = request.extension(agent);
    }
    let client = parts
      .extensions
      .get::<crate::auth::McpClient>()
      .cloned()
      .unwrap_or(crate::auth::McpClient(None));
    request = request.extension(client);
    request = request.extension(endpoint(parts));
    if let Some(value) = parts.headers.get(header::USER_AGENT) {
      request = request.header(header::USER_AGENT, value.clone());
    }
    if let Some(resolved) = parts.extensions.get::<crate::auth::ResolvedClient>() {
      request = request.extension(*resolved);
    }
    let internal = |error: &dyn std::fmt::Display| Failure::new("internal", error.to_string());
    let request = request.body(Body::empty()).map_err(|e| internal(&e))?;
    let response = self.api.clone().oneshot(request).await.map_err(|e| internal(&e))?;
    let status = response.status();
    let content_type = response
      .headers()
      .get(header::CONTENT_TYPE)
      .and_then(|value| value.to_str().ok())
      .map_or_else(
        || "application/octet-stream".to_owned(),
        |value| value.split(';').next().unwrap_or(value).trim().to_owned(),
      );
    if status.is_success()
      && let Some(len) = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
      && len > MAX_ARTIFACT_BYTES as u64
    {
      return Err(Failure::new(
        "invalid",
        format!(
          "artifact is too large to read inline ({len} bytes; maximum is {} MiB)",
          MAX_ARTIFACT_BYTES / (1024 * 1024)
        ),
      ));
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
      let frame = frame.map_err(|e| internal(&e))?;
      if let Ok(chunk) = frame.into_data() {
        if bytes.len().saturating_add(chunk.len()) > MAX_ARTIFACT_BYTES {
          return Err(Failure::new(
            "invalid",
            format!(
              "artifact exceeds the {} MiB inline read limit",
              MAX_ARTIFACT_BYTES / (1024 * 1024)
            ),
          ));
        }
        bytes.extend_from_slice(&chunk);
      }
    }
    if !status.is_success() {
      let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
      return Err(Failure::from_api(status, &body));
    }
    Ok((bytes, content_type))
  }

  /// Resolves the API project base path (`/api/v1/orgs/{org}/projects/{project}`)
  /// owning `id` for `ferricheck://...` MCP resource reads by querying
  /// `GET /api/v1/orgs/{org}/resolve` across `kinds`.
  pub(super) async fn resolve_object_base(
    &self,
    parts: &http::request::Parts,
    kinds: &[&str],
    id: &str,
    label: &str,
  ) -> Result<String, Failure> {
    let parsed = id
      .parse::<uuid::Uuid>()
      .map_err(|_| Failure::new("invalid", format!("{label} id must be a UUID")))?;
    let scope = endpoint(parts).0;
    if let (Some(org), Some(project)) = (scope.org.as_deref(), scope.project.as_deref()) {
      return Ok(format!("/api/v1/orgs/{org}/projects/{project}"));
    }
    let orgs = if let Some(org) = scope.org {
      vec![org]
    } else {
      self
        .organizations(parts)
        .await?
        .into_iter()
        .filter(|org| org["refused"].is_null())
        .filter_map(|org| org["slug"].as_str().map(str::to_owned))
        .collect()
    };
    if orgs.is_empty() {
      return Err(Failure::new("forbidden", "these credentials reach no organization"));
    }
    let mut last_error: Option<Failure> = None;
    for org in orgs {
      for kind in kinds {
        match self
          .call(
            parts,
            Method::GET,
            &format!("/api/v1/orgs/{org}/resolve?kind={kind}&id={parsed}"),
            None,
          )
          .await
        {
          Ok(resolved) => {
            if let Some(project) = resolved["projectSlug"].as_str() {
              return Ok(format!("/api/v1/orgs/{org}/projects/{project}"));
            }
          },
          Err(error) if error.code == "not_found" => {},
          Err(error) => last_error = Some(error),
        }
      }
    }
    Err(last_error.unwrap_or_else(|| Failure::new("not_found", format!("no {label} {parsed} found"))))
  }

  /// Router that can serve live session MCP endpoints (`/sessions/{id}/mcp`).
  /// In production, `api::router` attaches the full application router (which
  /// includes `sessions::endpoints()`) via `Extension(Arc<Router>)`; standalone
  /// unit tests fall back to `self.api`.
  fn session_router(&self, parts: &http::request::Parts) -> axum::Router {
    parts
      .extensions
      .get::<Arc<axum::Router>>()
      .map_or_else(|| self.api.clone(), |app| (**app).clone())
  }

  async fn post_session_mcp(
    &self,
    parts: &http::request::Parts,
    path: &str,
    mcp_session_id: Option<&str>,
    body: &Value,
  ) -> Result<SessionMcpResponse, Failure> {
    let agent = parts.extensions.get::<crate::auth::AgentKey>().copied();
    let auth = parts.headers.get(header::AUTHORIZATION).cloned();
    if agent.is_none() && auth.is_none() {
      return Err(Failure::new("unauthenticated", "no API key was sent"));
    }
    let mut request = Request::builder()
      .method(Method::POST)
      .uri(path)
      .header(header::ACCEPT, "application/json, text/event-stream")
      .header(header::CONTENT_TYPE, "application/json");
    if let Some(host) = parts.headers.get(header::HOST) {
      request = request.header(header::HOST, host.clone());
    } else {
      request = request.header(header::HOST, "localhost");
    }
    if let Some(auth) = auth {
      request = request.header(header::AUTHORIZATION, auth);
    }
    if let Some(agent) = agent {
      request = request.extension(agent);
    }
    if let Some(session_id) = mcp_session_id {
      let value =
        HeaderValue::from_str(session_id).map_err(|_| Failure::new("internal", "invalid mcp-session-id header"))?;
      request = request.header("mcp-session-id", value);
    }
    let client = parts
      .extensions
      .get::<crate::auth::McpClient>()
      .cloned()
      .unwrap_or(crate::auth::McpClient(None));
    request = request.extension(client);
    request = request.extension(endpoint(parts));
    if let Some(value) = parts.headers.get(header::USER_AGENT) {
      request = request.header(header::USER_AGENT, value.clone());
    }
    if let Some(resolved) = parts.extensions.get::<crate::auth::ResolvedClient>() {
      request = request.extension(*resolved);
    }
    let internal = |error: &dyn std::fmt::Display| Failure::new("internal", error.to_string());
    let request = request.body(Body::from(body.to_string())).map_err(|e| internal(&e))?;
    let response = self
      .session_router(parts)
      .oneshot(request)
      .await
      .map_err(|e| internal(&e))?;
    let status = response.status();
    let returned_session = response
      .headers()
      .get("mcp-session-id")
      .and_then(|value| value.to_str().ok())
      .map(str::to_owned);
    let is_sse = response
      .headers()
      .get(header::CONTENT_TYPE)
      .and_then(|value| value.to_str().ok())
      .is_some_and(|kind| kind.starts_with("text/event-stream"));
    let mut stream = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = stream.frame().await {
      let frame = frame.map_err(|e| internal(&e))?;
      if let Ok(chunk) = frame.into_data() {
        if bytes.len().saturating_add(chunk.len()) > MAX_ARTIFACT_BYTES {
          return Err(Failure::new(
            "invalid",
            format!(
              "session browser response exceeded the {} MiB limit",
              MAX_ARTIFACT_BYTES / (1024 * 1024)
            ),
          ));
        }
        bytes.extend_from_slice(&chunk);
      }
    }
    let parsed = if bytes.is_empty() {
      Value::Null
    } else if is_sse {
      crate::agent::inproc::event_stream_answer(&String::from_utf8_lossy(&bytes)).unwrap_or(Value::Null)
    } else {
      serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok(SessionMcpResponse {
      status,
      body: parsed,
      mcp_session_id: returned_session,
    })
  }

  /// Calls one of ferridriver's MCP tools in-band against a live `mcp` browser
  /// session via `/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp`,
  /// using the JSON-RPC `initialize` + `notifications/initialized` + `tools/call`
  /// handshake with the caller's own credentials.
  pub(super) async fn call_session_mcp(
    &self,
    parts: &http::request::Parts,
    base: &str,
    session_id: &str,
    tool_name: &str,
    arguments: Value,
  ) -> Result<SessionToolOutput, Failure> {
    let parsed_id = session_id.trim().parse::<uuid::Uuid>().map_err(|_| Failure {
      field: Some("session_id".to_owned()),
      ..Failure::new("invalid", "session_id must be a UUID from create_session")
    })?;
    let path = format!("{base}/sessions/{parsed_id}/mcp");
    let cache_key = session_cache_key(parts, &path);
    for attempt in 0..2 {
      let mut mcp_session = SESSION_MCP_IDS.lock().get(&cache_key).cloned();
      let used_cached = mcp_session.is_some();
      if mcp_session.is_none() {
        let init = self
          .post_session_mcp(
            parts,
            &path,
            None,
            &json!({
              "jsonrpc": "2.0",
              "id": 0,
              "method": "initialize",
              "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "ferricheck-mcp", "version": env!("CARGO_PKG_VERSION") },
              },
            }),
          )
          .await?;
        if !init.status.is_success() {
          return Err(session_http_failure(init.status, &init.body));
        }
        if let Some(error) = init.body.get("error") {
          return Err(Failure::new(
            "browser_error",
            error["message"]
              .as_str()
              .unwrap_or("the session's MCP server rejected initialize"),
          ));
        }
        if let Some(id) = init.mcp_session_id {
          let mut cache = SESSION_MCP_IDS.lock();
          if cache.len() >= MAX_CACHED_SESSION_MCP_IDS {
            cache.clear();
          }
          cache.insert(cache_key.clone(), id.clone());
          mcp_session = Some(id);
        }
        let _ = self
          .post_session_mcp(
            parts,
            &path,
            mcp_session.as_deref(),
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
          )
          .await;
      }
      let call = self
        .post_session_mcp(
          parts,
          &path,
          mcp_session.as_deref(),
          &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool_name, "arguments": arguments },
          }),
        )
        .await?;
      if let Some(id) = &call.mcp_session_id {
        let mut cache = SESSION_MCP_IDS.lock();
        if cache.len() >= MAX_CACHED_SESSION_MCP_IDS {
          cache.clear();
        }
        cache.insert(cache_key.clone(), id.clone());
      }
      if used_cached && attempt == 0 && is_forgotten_mcp_session(call.status, &call.body) {
        SESSION_MCP_IDS.lock().remove(&cache_key);
        continue;
      }
      if !call.status.is_success() {
        if call.status == http::StatusCode::GONE {
          SESSION_MCP_IDS.lock().remove(&cache_key);
        }
        return Err(session_http_failure(call.status, &call.body));
      }
      return parse_session_tool_output(&call.body);
    }
    Err(Failure::new(
      "unavailable",
      "the session's browser MCP server did not answer",
    ))
  }

  /// Ships inline files as content-addressed blobs and a manifest, has a
  /// worker list them, and starts the suite run from that listing.
  pub(super) async fn suite_from_files(
    &self,
    parts: &http::request::Parts,
    p: RunSuiteFiles,
  ) -> Result<Value, Failure> {
    let base = self.in_project(parts, &p.project).await?;
    let (manifest, blobs) = inline_tree(&p.files)?;
    let manifest = self.ship(parts, &base, &manifest, &blobs).await?;
    let listing = self
      .list_on_worker(
        parts,
        &base,
        json!({ "manifest": manifest, "mode": p.mode, "config": p.config, "location": p.location }),
      )
      .await?;
    let body = json!({ "manifest": manifest, "listing": listing, "mode": p.mode, "source": p.source,
                       "config": p.config, "environment": p.environment, "location": p.location,
                       "labels": p.labels, "retries": p.retries, "env": p.env });
    self
      .send(
        parts,
        Method::POST,
        &format!("{base}/suite-runs"),
        Some(body),
        p.idempotency_key.as_deref(),
      )
      .await
  }

  /// Uploads the blobs the project lacks and the manifest naming the tree,
  /// answering the manifest's digest.
  pub(super) async fn ship(
    &self,
    parts: &http::request::Parts,
    base: &str,
    manifest: &ferricheck_core::suite::Manifest,
    blobs: &std::collections::BTreeMap<String, &[u8]>,
  ) -> Result<String, Failure> {
    let digests: Vec<&String> = blobs.keys().collect();
    let missing = self
      .call(
        parts,
        Method::POST,
        &format!("{base}/blobs/missing"),
        Some(json!({ "digests": digests })),
      )
      .await?;
    let mut pack = Vec::new();
    for digest in missing["missing"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
    {
      if let Some(bytes) = blobs.get(digest) {
        pack.extend_from_slice(ferricheck_core::suite::pack_header(digest, bytes.len() as u64).as_bytes());
        pack.extend_from_slice(bytes);
      }
    }
    if !pack.is_empty() {
      self
        .send_body(
          parts,
          Method::POST,
          &format!("{base}/blobs"),
          Some((Body::from(pack), "application/octet-stream")),
          None,
        )
        .await?;
    }
    let bytes = manifest.to_bytes();
    let digest = ferricheck_core::suite::sha256_hex(&bytes);
    self
      .send_body(
        parts,
        Method::PUT,
        &format!("{base}/manifests/{digest}"),
        Some((Body::from(bytes), "application/json")),
        None,
      )
      .await?;
    Ok(digest)
  }

  /// Has a worker list the shipped suite, waiting for it, and answers the
  /// listing's digest, or the problems that keep the suite from running.
  pub(super) async fn list_on_worker(
    &self,
    parts: &http::request::Parts,
    base: &str,
    request: Value,
  ) -> Result<String, Failure> {
    let started = self
      .call(parts, Method::POST, &format!("{base}/suite-listings"), Some(request))
      .await?;
    let path = format!("{base}/suite-listings/{}", started["id"].as_str().unwrap_or_default());
    let deadline = Instant::now() + Duration::from_secs(u64::from(MAX_TOOL_WAIT_SECONDS));
    let listing = loop {
      let listing = self
        .call(
          parts,
          Method::GET,
          &format!("{path}?waitSeconds={MAX_WAIT_SECONDS}"),
          None,
        )
        .await?;
      if listing["status"] != "pending" || Instant::now() >= deadline {
        break listing;
      }
    };
    let invalid = |message: String| Failure {
      field: Some("files".to_owned()),
      ..Failure::new("invalid", message)
    };
    let problems: Vec<&str> = listing["problems"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    match (listing["status"].as_str(), listing["listing"].as_str()) {
      (Some("listed"), Some(_)) if !problems.is_empty() => Err(invalid(format!(
        "the suite does not run as listed:\n{}",
        problems.join("\n")
      ))),
      (Some("listed"), Some(_)) if listing["tests"].as_u64().unwrap_or(0) == 0 => {
        Err(invalid("the files hold no tests ferridriver lists".to_owned()))
      },
      (Some("listed"), Some(digest)) => Ok(digest.to_owned()),
      (Some("failed"), _) => Err(invalid(
        listing["error"]
          .as_str()
          .unwrap_or("the suite could not be listed")
          .to_owned(),
      )),
      _ => Err(Failure::new(
        "unavailable",
        "no worker listed the suite in time; a location with a worker that runs suites must be online",
      )),
    }
  }

  /// The organizations the credentials reach, each with what they hold
  /// there (`GET /whoami`), narrowed to the one the endpoint names.
  pub(super) async fn organizations(&self, parts: &http::request::Parts) -> Result<Vec<Value>, Failure> {
    let who = self.call(parts, Method::GET, "/api/v1/whoami", None).await?;
    let Value::Array(orgs) = who["organizations"].clone() else {
      return Err(Failure::new(
        "forbidden",
        "the MCP endpoint takes an organization API key or an OAuth access token, not a session",
      ));
    };
    Ok(match endpoint(parts).0.org {
      Some(fixed) => orgs.into_iter().filter(|org| org["slug"] == fixed.as_str()).collect(),
      None => orgs,
    })
  }

  /// What the credentials may do in any organization the endpoint reaches,
  /// which decides the tools listed; each call is held to its own. `None`
  /// where they hold nothing in any of them, which lists no tool at all.
  pub(super) async fn scopes(&self, parts: &http::request::Parts) -> Option<Scopes> {
    let orgs = self.organizations(parts).await.ok()?;
    if orgs.iter().all(|org| !org["refused"].is_null()) {
      return None;
    }
    let held: Vec<Scope> = orgs
      .iter()
      .flat_map(|org| <Vec<Scope> as serde::Deserialize>::deserialize(&org["scopes"]).unwrap_or_default())
      .collect();
    Some(Scopes::of(&held))
  }

  /// The organization a tool acts in: the one the endpoint names, else the
  /// one the call names, else the only one the credentials reach.
  pub(super) async fn org(&self, parts: &http::request::Parts) -> Result<String, Failure> {
    if let Some(fixed) = endpoint(parts).0.org {
      return Ok(fixed);
    }
    let named = parts.extensions.get::<NamedOrg>().and_then(|named| named.0.clone());
    let slugs: Vec<String> = self
      .organizations(parts)
      .await?
      .iter()
      .filter_map(|org| org["slug"].as_str().map(str::to_owned))
      .collect();
    let org_failure = |code: &str, message: String| Failure {
      field: Some("org".to_owned()),
      ..Failure::new(code, message)
    };
    match (named, slugs.as_slice()) {
      (Some(named), _) if slugs.contains(&named) => Ok(named),
      (Some(named), _) => Err(org_failure(
        "not_found",
        format!(
          "these credentials do not reach {named}; they reach {}",
          slugs.join(", ")
        ),
      )),
      (None, [only]) => Ok(only.clone()),
      (None, []) => Err(Failure::new("forbidden", "these credentials reach no organization")),
      (None, many) => Err(org_failure(
        "invalid",
        format!(
          "these credentials reach several organizations ({}); name one as org",
          many.join(", ")
        ),
      )),
    }
  }

  /// The API path of `project`, a slug or an id, in the organization the
  /// key or token acts in.
  pub(super) async fn in_project(&self, parts: &http::request::Parts, project: &str) -> Result<String, Failure> {
    let named = !project.is_empty()
      && project.len() <= 63
      && project
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !named {
      return Err(Failure {
        field: Some("project".to_owned()),
        ..Failure::new("invalid", "project is a project's slug, from list_projects")
      });
    }
    let org = self.org(parts).await?;
    Ok(format!("/api/v1/orgs/{org}/projects/{project}"))
  }

  /// Where a project's values live, or with none the organization's
  /// shared ones.
  pub(super) async fn values_of(&self, parts: &http::request::Parts, project: Option<&str>) -> Result<String, Failure> {
    match project {
      Some(project) => self.in_project(parts, project).await,
      None => Ok(format!("/api/v1/orgs/{}", self.org(parts).await?)),
    }
  }

  /// The API path of the organization's status page with this address or
  /// id, and the page.
  pub(super) async fn status_page(
    &self,
    parts: &http::request::Parts,
    wanted: &str,
  ) -> Result<(String, Value), Failure> {
    let org = self.org(parts).await?;
    let pages = self.every(parts, &format!("/api/v1/orgs/{org}/status-pages")).await?;
    let wanted = wanted.trim().trim_start_matches("/status/");
    let page = pages
      .as_array()
      .into_iter()
      .flatten()
      .find(|page| page["id"] == wanted || page["slug"] == wanted)
      .cloned()
      .ok_or_else(|| Failure::new("not_found", format!("no status page {wanted}; see list_status_pages")))?;
    let id = page["id"].as_str().unwrap_or_default().to_owned();
    Ok((format!("/api/v1/orgs/{org}/status-pages/{id}"), page))
  }

  /// `[{componentId, impact}]` for components named on the page at `base`.
  pub(super) async fn impacts(
    &self,
    parts: &http::request::Parts,
    base: &str,
    wanted: &[ComponentImpact],
  ) -> Result<Vec<Value>, Failure> {
    if wanted.is_empty() {
      return Ok(Vec::new());
    }
    let components = self.every(parts, &format!("{base}/components")).await?;
    wanted
      .iter()
      .map(|want| {
        components
          .as_array()
          .into_iter()
          .flatten()
          .find(|c| {
            c["name"]
              .as_str()
              .is_some_and(|name| name.eq_ignore_ascii_case(want.component.trim()))
          })
          .map(|c| json!({ "componentId": c["id"], "impact": want.impact }))
          .ok_or_else(|| {
            Failure::new(
              "not_found",
              format!("the page has no component {}; see get_status_page", want.component),
            )
          })
      })
      .collect()
  }

  /// Loads the check, applies `change` to its full input and stores it with
  /// `PUT`, so the update is validated exactly as one from the web app. The
  /// loaded `version` goes along, so an edit made in between is refused
  /// rather than overwritten.
  pub(super) async fn update(
    &self,
    parts: &http::request::Parts,
    project: &str,
    id: &str,
    change: impl FnOnce(&mut Value),
  ) -> Result<Value, Failure> {
    let base = self.in_project(parts, project).await?;
    let path = format!("{base}/checks/{id}");
    let check = self.call(parts, Method::GET, &path, None).await?;
    // Every field the API takes, read from its own schema: a hand-kept
    // list fell behind each new setting, and a field left out of a PUT is
    // reset to its default.
    let mut input = json!({});
    let mut fields = std::collections::BTreeSet::new();
    property_names(&Value::String("CheckInput".into()), &mut fields);
    if fields.is_empty() {
      return Err(Failure::new("internal", "the API schema has no CheckInput"));
    }
    for field in fields {
      if let Some(value) = check.get(&field) {
        input[field] = value.clone();
      }
    }
    change(&mut input);
    self.call(parts, Method::PUT, &path, Some(input)).await
  }

  /// Reads `path` with the API's long poll until `settled` holds or the
  /// tool's wait runs out.
  pub(super) async fn wait(
    &self,
    parts: &http::request::Parts,
    path: &str,
    timeout_seconds: Option<u32>,
    settled: impl Fn(&Value) -> bool,
  ) -> Result<Value, Failure> {
    let budget = timeout_seconds
      .unwrap_or(DEFAULT_WAIT_SECONDS)
      .clamp(1, MAX_TOOL_WAIT_SECONDS);
    self.wait_for(parts, path, budget, settled).await
  }

  /// [`Self::wait`] for up to `budget` seconds.
  pub(super) async fn wait_for(
    &self,
    parts: &http::request::Parts,
    path: &str,
    budget: u32,
    settled: impl Fn(&Value) -> bool,
  ) -> Result<Value, Failure> {
    let deadline = Instant::now() + Duration::from_secs(u64::from(budget));
    loop {
      let left = deadline.saturating_duration_since(Instant::now()).as_secs();
      let seconds = left.clamp(1, u64::from(MAX_WAIT_SECONDS));
      let value = self
        .call(parts, Method::GET, &format!("{path}?waitSeconds={seconds}"), None)
        .await?;
      if settled(&value) || Instant::now() >= deadline {
        return Ok(value);
      }
    }
  }

  /// Gives each artifact under `owner` (`.../projects/{project}/runs/{id}`
  /// or `.../jobs/{id}`) a `url` the agent fetches with its API key, returning
  /// a link to each; inline text past a few thousand characters is cut.
  pub(super) fn links(&self, report: &mut Value, owner: &str) -> Vec<ContentBlock> {
    let owner_url = format!("{}{owner}", self.base);
    let detail = &mut report["detail"];
    for field in ["snapshot", "log"] {
      if let Some(text) = detail.get_mut(field)
        && let Some(long) = text.as_str().filter(|t| t.chars().count() > MAX_INLINE_CHARS)
      {
        let kept: String = long.chars().take(MAX_INLINE_CHARS).collect();
        *text = Value::String(format!("{kept}\n... cut here; GET {owner_url} has all of it."));
      }
    }
    let mut links = Vec::new();
    for artifact in report["artifacts"].as_array_mut().into_iter().flatten() {
      let Some(name) = artifact["name"].as_str().map(str::to_owned) else {
        continue;
      };
      let encoded = percent_encode_path_segment(&name);
      let url = format!("{owner_url}/artifacts/{encoded}");
      let mut link = Resource::new(url.clone(), name.clone())
        .with_description("A run artifact; fetch it with the same API key as a bearer token.");
      if let Some(content_type) = artifact["contentType"].as_str() {
        link = link.with_mime_type(content_type);
      }
      if let Some(size) = artifact["size"].as_u64() {
        link = link.with_size(size);
      }
      links.push(ContentBlock::resource_link(link));
      if artifact["kind"] == "detail" {
        links.push(ContentBlock::resource_link(
          Resource::new(format!("{owner_url}/network"), "network")
            .with_description("Requests, console and film strip as JSON; fetch with the same API key.")
            .with_mime_type("application/json"),
        ));
      }
      artifact["url"] = Value::String(url);
    }
    links
  }

  pub(super) fn job_links(&self, base: &str, mut job: Value) -> (Value, Vec<ContentBlock>) {
    let owner = format!("{base}/jobs/{}", job["id"].as_str().unwrap_or_default());
    let links = if job["result"].is_object() {
      self.links(&mut job["result"], &owner)
    } else {
      Vec::new()
    };
    (job, links)
  }
}

pub(super) fn query(pairs: &[(&str, Option<&str>)]) -> String {
  let encoded: Vec<String> = pairs
    .iter()
    .filter_map(|(key, value)| {
      value.map(|v| {
        format!(
          "{key}={}",
          url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
        )
      })
    })
    .collect();
  if encoded.is_empty() {
    String::new()
  } else {
    format!("?{}", encoded.join("&"))
  }
}

impl Mcp {
  /// The organization's channels and escalation policies.
  pub(super) async fn alert_targets(&self, parts: &http::request::Parts) -> Result<(Value, Value), Failure> {
    let org = self.org(parts).await?;
    let channels = self.every(parts, &format!("/api/v1/orgs/{org}/channels")).await?;
    let policies = self
      .every(parts, &format!("/api/v1/orgs/{org}/escalation-policies"))
      .await?;
    Ok((channels, policies))
  }

  /// A route as the API takes it, its channel or policy found by name or id.
  pub(super) async fn route_body(&self, parts: &http::request::Parts, route: &RouteFields) -> Result<Value, Failure> {
    let (channels, policies) = self.alert_targets(parts).await?;
    let find = |list: &Value, named: Option<&str>, field: &str| -> Result<Value, Failure> {
      let Some(named) = named else {
        return Ok(Value::Null);
      };
      let found: Vec<&Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["id"] == named || target["name"] == named)
        .collect();
      match found.as_slice() {
        [one] => Ok(one["id"].clone()),
        [] => Err(Failure {
          field: Some(field.to_owned()),
          ..Failure::new("invalid", format!("no {field} is named {named}"))
        }),
        _ => Err(Failure {
          field: Some(field.to_owned()),
          ..Failure::new(
            "invalid",
            format!("more than one {field} is named {named}; give its id"),
          )
        }),
      }
    };
    Ok(json!({
      "channelId": find(&channels, route.channel.as_deref(), "channel")?,
      "policyId": find(&policies, route.policy.as_deref(), "policy")?,
      "checkId": route.check_id,
      "tags": route.tags,
      "severities": route.severities,
      "subject": route.subject,
      "events": route.events,
    }))
  }
}

pub(super) fn window_body(window: &WindowFields) -> Value {
  json!({
    "name": window.name,
    "startsAt": window.starts_at,
    "endsAt": window.ends_at,
    "checkIds": window.check_ids,
    "tags": window.tags,
    "recurrence": window.recurrence.as_deref().unwrap_or("none"),
    "timezone": window.timezone,
  })
}

/// Resource links arrived in protocol 2025-06-18; an older client is not
/// sent a content type it cannot read.
pub(super) fn for_version(mut result: CallToolResult, version: Option<&ProtocolVersion>) -> CallToolResult {
  if version.is_some_and(|version| *version < ProtocolVersion::V_2025_06_18) {
    result
      .content
      .retain(|block| !matches!(block, ContentBlock::ResourceLink(_)));
  }
  result
}

/// Bounded in-process cache of `mcp-session-id` headers returned by live
/// session ferridriver MCP endpoints, keyed by `(credential_fingerprint, path)`
/// so separate callers never share stateful `track` diffs or `vars`.
const MAX_CACHED_SESSION_MCP_IDS: usize = 1024;
static SESSION_MCP_IDS: LazyLock<parking_lot::Mutex<rustc_hash::FxHashMap<(String, String), String>>> =
  LazyLock::new(|| parking_lot::Mutex::new(rustc_hash::FxHashMap::default()));

/// Computes a non-reversible credential fingerprint from the caller's auth
/// header and/or internal `AgentKey` extension so `SESSION_MCP_IDS` entries
/// stay isolated per caller credential.
pub(super) fn session_cache_key(parts: &http::request::Parts, path: &str) -> (String, String) {
  use sha2::{Digest as _, Sha256};

  let mut hasher = Sha256::new();
  if let Some(auth) = parts.headers.get(header::AUTHORIZATION) {
    hasher.update(b"auth:");
    hasher.update(auth.as_bytes());
    hasher.update(b"\0");
  }
  if let Some(agent) = parts.extensions.get::<crate::auth::AgentKey>() {
    hasher.update(b"agent:");
    hasher.update(agent.0.as_bytes());
    hasher.update(b"\0");
  }
  let digest = hasher.finalize();
  let fingerprint = hex::encode(&digest[..16]);
  (fingerprint, path.to_owned())
}

/// Whether a response indicates the upstream `ferridriver mcp` forgot our
/// cached `mcp-session-id`. Restricted strictly to HTTP 404/400 responses that
/// do NOT carry a Ferricheck API `error.code` (never 401/403 and never 200
/// JSON-RPC tool execution errors).
pub(super) fn is_forgotten_mcp_session(status: http::StatusCode, body: &Value) -> bool {
  if body["error"]["code"].is_string() {
    return false;
  }
  match status {
    http::StatusCode::NOT_FOUND => true,
    http::StatusCode::BAD_REQUEST => {
      let msg = body["error"]["message"]
        .as_str()
        .or_else(|| body.as_str())
        .unwrap_or_default();
      msg.to_ascii_lowercase().contains("session")
    },
    _ => false,
  }
}

/// Maximum inline images forwarded from one in-band session browser tool call.
const MAX_SESSION_IMAGES: usize = 4;
/// Maximum base64 length per forwarded session image (~6 MiB decoded).
const MAX_SESSION_IMAGE_BASE64: usize = 8 * 1024 * 1024;

struct SessionMcpResponse {
  status: http::StatusCode,
  body: Value,
  mcp_session_id: Option<String>,
}

/// Parsed answer from an in-band session ferridriver MCP tool call.
#[derive(Debug, Clone)]
pub(super) struct SessionToolOutput {
  pub(super) text: String,
  /// Inline base64 images as `(mime_type, base64_data)`.
  pub(super) images: Vec<(String, String)>,
  pub(super) structured: Option<Value>,
}

fn session_http_failure(status: http::StatusCode, body: &Value) -> Failure {
  if body["error"].is_object() {
    return Failure::from_api(status, body);
  }
  let code = match status.as_u16() {
    401 => "unauthenticated",
    403 => "forbidden",
    404 => "not_found",
    409 | 410 => "conflict",
    400 | 422 => "invalid",
    429 => "rate_limited",
    502..=504 => "unavailable",
    _ => "internal",
  };
  let message = body
    .as_str()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map_or_else(|| status.to_string(), |s| ferricheck_core::text::clip(s, 500));
  Failure::new(code, message)
}

pub(super) fn parse_session_tool_output(body: &Value) -> Result<SessionToolOutput, Failure> {
  if let Some(error) = body.get("error") {
    let message = error["message"]
      .as_str()
      .unwrap_or("the session browser tool call failed");
    return Err(Failure::new("browser_error", message));
  }
  let result = &body["result"];
  if result.is_null() {
    return Err(Failure::new(
      "unavailable",
      "the session's MCP server returned no result",
    ));
  }
  let mut texts = Vec::new();
  let mut images = Vec::new();
  for block in result["content"].as_array().into_iter().flatten() {
    match block["type"].as_str() {
      Some("text") => {
        if let Some(text) = block["text"].as_str() {
          texts.push(text.to_owned());
        }
      },
      Some("resource_link") => {
        if let Some(uri) = block["uri"].as_str() {
          texts.push(format!("[link] {uri}"));
        }
      },
      Some("image") => {
        let mime = block["mimeType"].as_str().unwrap_or("image/png");
        if let Some(data) = block["data"].as_str().filter(|d| !d.is_empty())
          && mime.to_ascii_lowercase().starts_with("image/")
        {
          if data.len() > MAX_SESSION_IMAGE_BASE64 {
            texts.push("[image omitted: exceeds inline size limit]".to_owned());
          } else if images.len() < MAX_SESSION_IMAGES {
            images.push((mime.to_owned(), data.to_owned()));
          }
        }
      },
      _ => {},
    }
  }
  let text = texts.join("\n");
  if result["isError"].as_bool() == Some(true) {
    let message = if text.is_empty() {
      "the browser tool reported an error".to_owned()
    } else {
      text
    };
    return Err(Failure::new("browser_error", message));
  }
  Ok(SessionToolOutput {
    text,
    images,
    structured: result.get("structuredContent").cloned(),
  })
}
