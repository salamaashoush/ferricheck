//! What changed between a run and the last one that passed at the same
//! location: the comparison the run page leads with when something broke.

use serde::{Deserialize, Serialize};

use crate::detail::{NetworkEntry, Step, StepStatus};
use crate::protocol::{RunDetail, Timings};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunDiff {
  /// Top-level steps matched by position and title.
  #[serde(default)]
  pub steps: Vec<StepDiff>,
  /// Absent when either run has no network log.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub requests: Option<RequestDiff>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub http: Option<HttpDiff>,
  /// Accessibility checks: violations that are new since the last pass.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<crate::accessibility::AccessibilityDiff>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StepDiff {
  pub index: u32,
  pub title: String,
  pub status: StepStatus,
  /// `None` when the last pass had no step at this position.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status_before: Option<StepStatus>,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub duration_before_ms: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RequestDiff {
  /// `METHOD url-without-query` of requests this run made that the last
  /// pass did not.
  pub added: Vec<String>,
  pub removed: Vec<String>,
  pub changed: Vec<ChangedRequest>,
  /// Requests made by both runs with the same status.
  pub same: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ChangedRequest {
  pub request: String,
  /// 0 when no response arrived.
  pub status: u16,
  pub status_before: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HttpDiff {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status: Option<u16>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status_before: Option<u16>,
  pub headers_added: Vec<String>,
  pub headers_removed: Vec<String>,
  pub headers_changed: Vec<String>,
  /// Headers that differ on every response (dates, request ids, rate
  /// limit counters), left out of the three lists above.
  pub headers_volatile: Vec<String>,
  pub body_changed: bool,
  pub body_bytes: u64,
  pub body_bytes_before: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timings: Option<Timings>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timings_before: Option<Timings>,
}

/// Header names that change on every response, whatever the server.
#[must_use]
pub fn is_volatile(name: &str) -> bool {
  const EXACT: &[&str] = &[
    "date",
    "age",
    "expires",
    "etag",
    "last-modified",
    "set-cookie",
    "server-timing",
    "report-to",
    "nel",
    "cf-ray",
    "x-served-by",
    "x-timer",
    "x-cache",
    "x-cache-hits",
    "via",
  ];
  const PARTS: &[&str] = &[
    "request-id",
    "requestid",
    "trace",
    "ratelimit",
    "rate-limit",
    "correlation",
  ];
  let name = name.to_ascii_lowercase();
  EXACT.contains(&name.as_str()) || PARTS.iter().any(|part| name.contains(part))
}

fn steps(now: &[Step], before: &[Step]) -> Vec<StepDiff> {
  now
    .iter()
    .enumerate()
    .map(|(index, step)| {
      let matched = before.get(index).filter(|b| b.title == step.title);
      StepDiff {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        title: step.title.clone(),
        status: step.status,
        status_before: matched.map(|b| b.status),
        duration_ms: step.duration_ms,
        duration_before_ms: matched.map(|b| b.duration_ms),
      }
    })
    .collect()
}

fn request_key(entry: &NetworkEntry) -> String {
  let url = entry.url.split(['?', '#']).next().unwrap_or(&entry.url);
  format!("{} {url}", entry.method)
}

#[must_use]
pub fn requests(now: &[NetworkEntry], before: &[NetworkEntry]) -> RequestDiff {
  use std::collections::BTreeMap;
  let index = |entries: &[NetworkEntry]| {
    let mut map: BTreeMap<String, u16> = BTreeMap::new();
    for entry in entries {
      // A request made twice is judged by its worst answer.
      let status = map.entry(request_key(entry)).or_insert(entry.status);
      if entry.failed() {
        *status = entry.status;
      }
    }
    map
  };
  let (now, before) = (index(now), index(before));
  let mut diff = RequestDiff::default();
  for (key, status) in &now {
    match before.get(key) {
      None => diff.added.push(key.clone()),
      Some(before) if before != status => diff.changed.push(ChangedRequest {
        request: key.clone(),
        status: *status,
        status_before: *before,
      }),
      Some(_) => diff.same += 1,
    }
  }
  diff.removed = before.keys().filter(|key| !now.contains_key(*key)).cloned().collect();
  diff
}

fn http(now: &RunDetail, before: &RunDetail) -> Option<HttpDiff> {
  let (response, previous) = (now.response.as_ref(), before.response.as_ref());
  if response.is_none() && previous.is_none() && now.exchange.is_none() {
    return None;
  }
  let headers = |detail: Option<&crate::protocol::ResponseSummary>| {
    detail
      .map(|r| {
        r.headers
          .iter()
          .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
          .collect::<std::collections::BTreeMap<_, _>>()
      })
      .unwrap_or_default()
  };
  let (h_now, h_before) = (headers(response), headers(previous));
  let mut diff = HttpDiff {
    status: response.map(|r| r.status),
    status_before: previous.map(|r| r.status),
    headers_added: Vec::new(),
    headers_removed: Vec::new(),
    headers_changed: Vec::new(),
    headers_volatile: Vec::new(),
    body_changed: response.map(|r| (&r.body_preview, r.body_bytes))
      != previous.map(|r| (&r.body_preview, r.body_bytes)),
    body_bytes: response.map_or(0, |r| r.body_bytes),
    body_bytes_before: previous.map_or(0, |r| r.body_bytes),
    timings: now.timings.clone(),
    timings_before: before.timings.clone(),
  };
  for (name, value) in &h_now {
    let target = match h_before.get(name) {
      None => &mut diff.headers_added,
      Some(old) if old != value => &mut diff.headers_changed,
      Some(_) => continue,
    };
    if is_volatile(name) {
      diff.headers_volatile.push(name.clone());
    } else {
      target.push(name.clone());
    }
  }
  for name in h_before.keys().filter(|name| !h_now.contains_key(*name)) {
    if is_volatile(name) {
      diff.headers_volatile.push(name.clone());
    } else {
      diff.headers_removed.push(name.clone());
    }
  }
  Some(diff)
}

/// `now` against `before`; the network logs when both runs have one.
#[must_use]
pub fn diff(now: &RunDetail, before: &RunDetail, network: Option<(&[NetworkEntry], &[NetworkEntry])>) -> RunDiff {
  RunDiff {
    steps: steps(&now.steps, &before.steps),
    requests: network.map(|(now, before)| requests(now, before)),
    http: http(now, before),
    accessibility: now
      .accessibility
      .as_ref()
      .zip(before.accessibility.as_ref())
      .map(|(now, before)| crate::accessibility::diff(now, before)),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::detail::{RequestPhases, StepCategory};
  use crate::protocol::ResponseSummary;

  fn step(title: &str, status: StepStatus, duration_ms: u32) -> Step {
    Step {
      id: title.into(),
      title: title.into(),
      category: StepCategory::Step,
      status,
      start_ms: 0,
      duration_ms,
      line: None,
      error: None,
      frame_before: None,
      frame_after: None,
      children: vec![],
    }
  }

  fn request(method: &str, url: &str, status: u16) -> NetworkEntry {
    NetworkEntry {
      id: url.into(),
      method: method.into(),
      url: url.into(),
      status,
      failure: None,
      mime_type: String::new(),
      size_bytes: None,
      start_ms: 0,
      duration_ms: 0.0,
      phases: RequestPhases::default(),
      protocol: None,
      server_ip: None,
      step_id: None,
      request_headers: vec![],
      response_headers: vec![],
    }
  }

  #[test]
  fn steps_match_by_position_and_title() {
    let now = [
      step("log in", StepStatus::Passed, 243),
      step("check out", StepStatus::Failed, 5170),
    ];
    let before = [
      step("log in", StepStatus::Passed, 263),
      step("pay", StepStatus::Passed, 191),
    ];
    let diff = steps(&now, &before);
    assert_eq!(diff[0].duration_before_ms, Some(263));
    assert_eq!(diff[1].status_before, None, "a renamed step is not compared");
  }

  #[test]
  fn requests_ignore_the_query_and_keep_the_worst_status() {
    let now = [
      request("GET", "https://a.test/api?x=1", 200),
      request("GET", "https://a.test/api?x=2", 500),
      request("GET", "https://a.test/new.js", 200),
    ];
    let before = [
      request("GET", "https://a.test/api?x=9", 200),
      request("GET", "https://a.test/old.js", 200),
    ];
    let diff = requests(&now, &before);
    assert_eq!(diff.added, ["GET https://a.test/new.js"]);
    assert_eq!(diff.removed, ["GET https://a.test/old.js"]);
    assert_eq!(diff.changed[0].status, 500);
    assert_eq!(diff.changed[0].status_before, 200);
  }

  #[test]
  fn volatile_headers_do_not_count_as_changes() {
    let response = |headers: Vec<(&str, &str)>, body: &str| RunDetail {
      response: Some(ResponseSummary {
        status: 200,
        headers: headers.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
        body_preview: body.into(),
        body_bytes: body.len() as u64,
        cert_expires_at: None,
      }),
      ..RunDetail::default()
    };
    let now = response(
      vec![
        ("Date", "Sat"),
        ("x-github-request-id", "B"),
        ("x-ratelimit-remaining", "57"),
        ("content-type", "text/html"),
      ],
      "{}",
    );
    let before = response(
      vec![
        ("Date", "Fri"),
        ("x-github-request-id", "A"),
        ("x-ratelimit-remaining", "58"),
        ("content-type", "application/json"),
      ],
      "{}",
    );
    let diff = diff(&now, &before, None).http.unwrap();
    assert_eq!(diff.headers_changed, ["content-type"]);
    assert_eq!(diff.headers_volatile.len(), 3);
    assert!(!diff.body_changed);
  }
}
