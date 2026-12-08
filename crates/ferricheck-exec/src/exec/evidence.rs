//! A browser run's trace, read into what the run page shows: steps with
//! their actions and frames, the requests and console of each, and a
//! verdict that says in one sentence what failed.
//!
//! Times are milliseconds from the start of the run. Every string has had
//! the job's secrets replaced before it is stored here.

use ferricheck_core::detail::{
  ConsoleEntry, ConsoleSource, Counts, FailureKind, Frame, NetworkEntry, PageError, RequestPhases, Step, StepCategory,
  StepError, StepStatus, Verdict,
};
use ferridriver_trace::model::{Action, ScreencastFrame, TraceModel};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use super::whole_ms;
use crate::secrets::Secrets;

/// Request headers that carry the site's credentials whether or not a
/// ferricheck secret is in them.
const CREDENTIAL_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie", "set-cookie"];
const CREDENTIALS: &str = "<secret>credentials</secret>";

/// One test's trace and where it sits in the run.
pub struct TestTrace<'a> {
  pub title: &'a str,
  pub model: &'a TraceModel,
  /// The trace's artifact name when it is kept, so frames can point into it.
  pub artifact: Option<&'a str>,
  /// When the test started, from the run's start.
  pub offset_ms: f64,
  /// The run-level failure ferridriver recorded for the test: the full
  /// message, where an action's own error is often only its first line.
  pub error: Option<&'a str>,
  /// The page's accessibility tree when the test failed.
  pub page_snapshot: Option<&'a str>,
  /// A plain script's test, whose browser calls outside any `test.step`
  /// are steps of their own rather than gathered under its title.
  pub plain: bool,
}

#[derive(Debug, Default)]
pub struct Evidence {
  pub steps: Vec<Step>,
  pub network: Vec<NetworkEntry>,
  pub console: Vec<ConsoleEntry>,
  pub page_errors: Vec<PageError>,
  pub frames: Vec<Frame>,
  pub counts: Counts,
}

/// The file names a test's actions are attributed to, one per script style:
/// actions whose call site is elsewhere (the runner's own screenshot,
/// attachments, the check API) are not the script's and are left out.
const SCRIPT_FILES: [&str; 3] = [
  ferricheck_core::ScriptStyle::Test.file_name(),
  ferricheck_core::ScriptStyle::Script.file_name(),
  ferricheck_core::ScriptStyle::Bdd.file_name(),
];

fn is_script_file(path: &str) -> bool {
  let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
  SCRIPT_FILES.contains(&name)
}

pub fn read(tests: &[TestTrace<'_>], secrets: &Secrets) -> Evidence {
  let mut evidence = Evidence::default();
  let several = tests.len() > 1;
  for test in tests {
    let frames = frames(test);
    let mut steps = steps(test, &frames, secrets);
    if several {
      let title = secrets.redact(test.title);
      // Actions outside any step are already gathered under the test's name.
      for step in steps.iter_mut().filter(|step| step.title != title) {
        step.title = format!("{title} › {}", step.title);
      }
    }
    for context in &test.model.contexts {
      // Inline `data:` and `blob:` URLs are not requests anyone waited on.
      let requests = context
        .network
        .iter()
        .filter(|entry| !entry.url.starts_with("data:") && !entry.url.starts_with("blob:"));
      for entry in requests {
        let start = context_time(test, entry.start_time.unwrap_or_default());
        evidence.network.push(NetworkEntry {
          id: format!("req-{}", evidence.network.len()),
          method: entry.method.clone(),
          url: secrets.redact(&entry.url),
          status: u16::try_from(entry.status).unwrap_or(0),
          failure: entry.failure.as_deref().map(|failure| secrets.redact(failure)),
          mime_type: entry.mime_type.split(';').next().unwrap_or_default().trim().to_owned(),
          size_bytes: entry.size,
          start_ms: whole_ms(start),
          duration_ms: entry.duration_ms,
          phases: RequestPhases {
            dns: entry.timings.dns,
            connect: entry.timings.connect,
            tls: entry.timings.ssl,
            wait: entry.timings.wait,
            receive: entry.timings.receive,
          },
          protocol: entry.protocol.clone(),
          server_ip: entry.server_ip.clone(),
          step_id: step_at(&steps, start).map(|step| step.id.clone()),
          request_headers: headers(&entry.request_headers, secrets),
          response_headers: headers(&entry.response_headers, secrets),
        });
      }
      for message in &context.console {
        evidence.console.push(ConsoleEntry {
          at_ms: Some(whole_ms(context_time(test, message.time))),
          source: ConsoleSource::Page,
          level: message.message_type.clone(),
          text: secrets.redact(&message.text),
          location: (!message.url.is_empty())
            .then(|| format!("{}:{}", secrets.redact(&message.url), message.line_number)),
        });
      }
      for event in context.events.iter().filter(|event| event.method == "pageError") {
        let error = event.params.pointer("/error/error");
        evidence.page_errors.push(PageError {
          at_ms: Some(whole_ms(context_time(test, event.time))),
          message: secrets.redact(
            error
              .and_then(|e| e.get("message"))
              .and_then(serde_json::Value::as_str)
              .unwrap_or("Uncaught error"),
          ),
          stack: error
            .and_then(|e| e.get("stack"))
            .and_then(serde_json::Value::as_str)
            .map(|stack| secrets.redact(stack)),
        });
      }
    }
    evidence.frames.extend(frames);
    evidence.steps.extend(steps);
  }
  evidence.network.sort_by_key(|entry| entry.start_ms);
  evidence.counts = Counts {
    requests: count(evidence.network.len()),
    failed_requests: count(evidence.network.iter().filter(|e| e.failed()).count()),
    console_errors: count(evidence.console.iter().filter(|c| c.level == "error").count()),
    page_errors: count(evidence.page_errors.len()),
  };
  evidence
}

fn count(n: usize) -> u32 {
  u32::try_from(n).unwrap_or(u32::MAX)
}

/// A trace time (ms from the context's start) as ms from the run's start.
fn context_time(test: &TestTrace<'_>, at: f64) -> f64 {
  test.offset_ms + at
}

fn headers(headers: &[ferridriver_trace::model::Header], secrets: &Secrets) -> Vec<(String, String)> {
  headers
    .iter()
    .map(|header| (header.name.clone(), redact_header(&header.name, &header.value, secrets)))
    .collect()
}

/// A header's value as a network log keeps it: a credential header's is
/// always replaced, since it carries the site's credentials whether or not
/// a secret of ours is in it; any other has the secrets redacted.
#[must_use]
pub fn redact_header(name: &str, value: &str, secrets: &Secrets) -> String {
  if CREDENTIAL_HEADERS
    .iter()
    .any(|header| header.eq_ignore_ascii_case(name))
  {
    CREDENTIALS.to_owned()
  } else {
    secrets.redact(value)
  }
}

fn frames(test: &TestTrace<'_>) -> Vec<Frame> {
  let Some(artifact) = test.artifact else {
    return Vec::new();
  };
  let mut frames: Vec<&ScreencastFrame> = test
    .model
    .contexts
    .iter()
    .flat_map(|context| context.screencast_frames.iter())
    .collect();
  frames.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
  frames
    .into_iter()
    .map(|frame| Frame {
      trace: artifact.to_owned(),
      entry: frame.entry.clone(),
      at_ms: whole_ms(context_time(test, frame.timestamp)),
      width: frame.width,
      height: frame.height,
    })
    .collect()
}

/// The last frame painted by `at_ms`, else the first one after it.
fn frame_at(frames: &[Frame], at_ms: u32) -> Option<Frame> {
  if frames.is_empty() {
    return None;
  }
  let idx = frames.partition_point(|frame| frame.at_ms <= at_ms);
  if idx > 0 {
    Some(frames[idx - 1].clone())
  } else {
    Some(frames[0].clone())
  }
}

fn step_at(steps: &[Step], at_ms: f64) -> Option<&Step> {
  let at = whole_ms(at_ms);
  steps
    .iter()
    .find(|step| at >= step.start_ms && at <= step.start_ms.saturating_add(step.duration_ms))
}

/// The script's own call: a step, or an action whose call site is the script.
fn is_scripts(action: &Action) -> bool {
  (action.class == "Test" && matches!(action.method.as_str(), "step" | "hook"))
    || action.stack.first().is_some_and(|frame| is_script_file(&frame.file))
}

fn steps(test: &TestTrace<'_>, frames: &[Frame], secrets: &Secrets) -> Vec<Step> {
  let actions: Vec<&Action> = test
    .model
    .all_actions()
    .into_iter()
    .filter(|action| is_scripts(action))
    .collect();
  let mut known_ids: FxHashSet<&str> = FxHashSet::with_capacity_and_hasher(actions.len(), FxBuildHasher);
  let mut children_by_parent: FxHashMap<&str, Vec<&Action>> = FxHashMap::default();
  for &action in &actions {
    known_ids.insert(action.call_id.as_str());
    if let Some(parent) = action.parent_id.as_deref() {
      children_by_parent.entry(parent).or_default().push(action);
    }
  }
  let roots: Vec<&Action> = actions
    .iter()
    .copied()
    .filter(|a| a.parent_id.as_deref().is_none_or(|id| !known_ids.contains(id)))
    .collect();
  let build = |action: &Action| step(test, action, &children_by_parent, frames, secrets);

  let mut steps = Vec::new();
  // Browser calls outside any `test.step` are gathered into one step named
  // after the test, so every run reads as steps holding actions.
  let mut loose: Vec<Step> = Vec::new();
  for root in roots {
    if test.plain {
      steps.push(build(root));
    } else if root.class == "Test" {
      if !loose.is_empty() {
        steps.push(group(test.title, std::mem::take(&mut loose), frames, secrets));
      }
      steps.push(build(root));
    } else {
      loose.push(build(root));
    }
  }
  if !loose.is_empty() {
    steps.push(group(test.title, loose, frames, secrets));
  }
  if let Some(error) = test.error {
    attach_failure(&mut steps, error, test.page_snapshot, secrets);
  }
  steps
}

fn group(title: &str, children: Vec<Step>, frames: &[Frame], secrets: &Secrets) -> Step {
  let start = children.iter().map(|c| c.start_ms).min().unwrap_or_default();
  let end = children
    .iter()
    .map(|c| c.start_ms.saturating_add(c.duration_ms))
    .max()
    .unwrap_or_default();
  let status = children
    .iter()
    .map(|c| c.status)
    .find(|s| *s != StepStatus::Passed)
    .unwrap_or(StepStatus::Passed);
  Step {
    id: format!("test@{start}"),
    title: secrets.redact(title),
    category: StepCategory::Step,
    status,
    start_ms: start,
    duration_ms: end.saturating_sub(start),
    line: None,
    error: None,
    frame_before: frame_at(frames, start),
    frame_after: frame_at(frames, end),
    children,
  }
}

fn step(
  test: &TestTrace<'_>,
  action: &Action,
  children_by_parent: &FxHashMap<&str, Vec<&Action>>,
  frames: &[Frame],
  secrets: &Secrets,
) -> Step {
  let start = whole_ms(context_time(test, action.start_time));
  let end = action.end_time.map(|end| whole_ms(context_time(test, end)));
  let children = children_by_parent
    .get(action.call_id.as_str())
    .map_or_else(Vec::new, |children| {
      children
        .iter()
        .map(|child| step(test, child, children_by_parent, frames, secrets))
        .collect()
    });
  let failed_child = children.iter().any(|c| c.status != StepStatus::Passed);
  let status = match (end, &action.error) {
    (None, _) => StepStatus::Interrupted,
    (Some(_), Some(_)) => StepStatus::Failed,
    (Some(_), None) if failed_child => StepStatus::Failed,
    (Some(_), None) => StepStatus::Passed,
  };
  let end = end.unwrap_or_else(|| {
    children
      .iter()
      .map(|c| c.start_ms + c.duration_ms)
      .max()
      .unwrap_or(start)
  });
  Step {
    id: action
      .step_id
      .clone()
      .filter(|_| action.class == "Test")
      .unwrap_or_else(|| action.call_id.clone()),
    title: secrets.redact(&title(action)),
    category: match (action.class.as_str(), action.method.as_str()) {
      ("Test", "hook") => StepCategory::Hook,
      ("Test", _) => StepCategory::Step,
      ("Expect", _) => StepCategory::Expect,
      _ => StepCategory::Action,
    },
    status,
    start_ms: start,
    duration_ms: end.saturating_sub(start),
    line: action
      .stack
      .iter()
      .find(|frame| is_script_file(&frame.file))
      .map(|frame| frame.line),
    error: action.error.as_ref().map(|error| StepError {
      message: secrets.redact(&error.message),
      call_log: action.logs.iter().map(|line| secrets.redact(line)).collect(),
      page_snapshot: None,
    }),
    frame_before: frame_at(frames, start),
    frame_after: frame_at(frames, end),
    children,
  }
}

/// What the script's line did, in the words a person would use.
pub fn title(action: &Action) -> String {
  let target = action.locator();
  let param = |key: &str| action.params.get(key).and_then(serde_json::Value::as_str);
  let on = |verb: &str| match &target {
    Some(target) => format!("{verb} {target}"),
    None => verb.to_owned(),
  };
  match (action.class.as_str(), action.method.as_str()) {
    ("Test", _) => action
      .title
      .strip_prefix("step ")
      .or_else(|| action.title.strip_prefix("hook "))
      .unwrap_or(&action.title)
      .to_owned(),
    ("Expect", matcher) => {
      let words = matcher_words(matcher);
      let negated = action.params.get("isNot").and_then(serde_json::Value::as_bool) == Some(true);
      let words = if negated {
        words.replacen("to ", "not to ", 1)
      } else {
        words
      };
      match &target {
        Some(target) => format!("Expect {target} {words}"),
        None => format!("Expect {words}"),
      }
    },
    (_, "goto") => format!("Navigate to {}", param("url").unwrap_or_default()),
    (_, "fill") => format!(
      "Fill {} into {}",
      serde_json::Value::from(param("value").unwrap_or_default()),
      target.unwrap_or_default()
    ),
    (_, "press") => format!(
      "Press {} on {}",
      param("key").unwrap_or_default(),
      target.unwrap_or_default()
    ),
    (_, "click") => on("Click"),
    (_, "dblclick") => on("Double-click"),
    (_, "hover") => on("Hover"),
    (_, "check") => on("Check"),
    (_, "uncheck") => on("Uncheck"),
    (_, "selectOption") => on("Select an option in"),
    (_, "waitForURL") => format!("Wait for the URL {}", param("url").unwrap_or_default()),
    (_, "waitForSelector" | "waitFor") => on("Wait for"),
    (_, "reload") => "Reload the page".to_owned(),
    _ => match target {
      Some(target) => format!("{} {target}", action.display_title()),
      None => action.display_title().to_owned(),
    },
  }
}

/// `toHaveText` as "to have text", `toHaveURL` as "to have URL".
fn matcher_words(matcher: &str) -> String {
  let chars: Vec<char> = matcher.chars().collect();
  let mut words = String::new();
  for (i, &c) in chars.iter().enumerate() {
    let upper = |at: usize| chars.get(at).is_some_and(char::is_ascii_uppercase);
    if !c.is_ascii_uppercase() || (i > 0 && upper(i - 1)) {
      words.push(c);
    } else if upper(i + 1) {
      words.push(' ');
      words.push(c);
    } else {
      words.push(' ');
      words.push(c.to_ascii_lowercase());
    }
  }
  words
}

/// The deepest failed step receives the test's full error, which carries the
/// expected, received and call log an action's own error leaves out.
fn attach_failure(steps: &mut [Step], error: &str, page_snapshot: Option<&str>, secrets: &Secrets) {
  let Some(failed) = deepest_failure(steps) else { return };
  let message = secrets.redact(error);
  let short = failed.error.as_ref().map_or_default(|e| e.message.clone());
  let call_log = call_log(&message);
  let error = failed.error.get_or_insert_with(|| StepError {
    message: short.clone(),
    call_log: Vec::new(),
    page_snapshot: None,
  });
  if message.starts_with(short.lines().next().unwrap_or_default()) {
    error.message = message;
  }
  if error.call_log.is_empty() {
    error.call_log = call_log;
  }
  error.page_snapshot = page_snapshot.map(|snapshot| secrets.redact(snapshot));
}

fn deepest_failure(steps: &mut [Step]) -> Option<&mut Step> {
  let index = steps.iter().position(|s| s.status != StepStatus::Passed)?;
  let step = &mut steps[index];
  if step.children.iter().any(|c| c.status != StepStatus::Passed) {
    deepest_failure(&mut step.children)
  } else {
    Some(step)
  }
}

fn call_log(message: &str) -> Vec<String> {
  let Some((_, log)) = message.split_once("Call log:") else {
    return Vec::new();
  };
  log
    .lines()
    .map(|line| line.trim().trim_start_matches("- ").trim().to_owned())
    .filter(|line| !line.is_empty())
    .collect()
}

/// The failing step of the run and the action inside it, by position.
fn failure_path(steps: &[Step]) -> Option<(usize, &Step, &Step)> {
  let index = steps.iter().position(|s| s.status != StepStatus::Passed)?;
  let step = &steps[index];
  let mut leaf = step;
  while let Some(child) = leaf.children.iter().find(|c| c.status != StepStatus::Passed) {
    leaf = child;
  }
  Some((index, step, leaf))
}

fn field<'a>(message: &'a str, label: &str) -> Option<&'a str> {
  message
    .lines()
    .find_map(|line| line.trim().strip_prefix(label)?.strip_prefix(':'))
    .map(str::trim)
    .filter(|value| !value.is_empty())
}

/// The run's verdict, read from its steps and the error ferridriver gave.
pub fn verdict(steps: &[Step], error: &str, page_snapshot: Option<&str>, secrets: &Secrets) -> Verdict {
  let error = secrets.redact_cow(error);
  let observed = page_snapshot
    .and_then(first_heading)
    .map(|heading| secrets.redact(&heading));
  let Some((index, step, leaf)) = failure_path(steps) else {
    return Verdict {
      kind: classify(&error),
      summary: first_line(&error).to_owned(),
      step_id: None,
      action_id: None,
      request_id: None,
      expected: field(&error, "Expected").map(str::to_owned),
      received: field(&error, "Received").map(str::to_owned),
      line: None,
      observed,
    };
  };
  let message = leaf.error.as_ref().map_or(error.as_ref(), |e| e.message.as_str());
  let kind = classify(message);
  let locator = field(message, "Locator");
  let timeout = field(message, "Timeout");
  let received = field(message, "Received").or_else(|| field(message, "Error"));
  let what = match (kind, locator) {
    (FailureKind::ElementNotFound | FailureKind::Assertion, Some(locator)) if message.contains("toBeVisible") => {
      format!(
        "{locator} was not visible{}",
        timeout.map_or_default(|t| format!(" after {}", seconds(t)))
      )
    },
    (FailureKind::ElementNotFound, Some(locator)) => format!("{locator} was not found"),
    (FailureKind::Assertion, Some(locator)) => match (field(message, "Expected"), field(message, "Received")) {
      (Some(expected), Some(received)) => format!("{locator} showed {received}, expected {expected}"),
      _ => first_line(message).to_owned(),
    },
    (FailureKind::Timeout, _) => format!("{} timed out", leaf.title),
    _ => first_line(message).to_owned(),
  };
  let summary = if leaf.id == step.id && step.category == StepCategory::Action {
    format!("{}: {what}.", leaf.title)
  } else {
    format!("Step {}, {}: {what}.", index + 1, step.title)
  };
  Verdict {
    kind,
    summary: summary.replace("..", "."),
    step_id: Some(step.id.clone()),
    action_id: (leaf.id != step.id).then(|| leaf.id.clone()),
    request_id: None,
    expected: field(message, "Expected").map(str::to_owned),
    received: received.map(str::to_owned),
    line: leaf.line.or(step.line),
    observed,
  }
}

/// "5000ms" as "5.00 s".
fn seconds(timeout: &str) -> String {
  timeout.trim_end_matches("ms").parse::<u32>().map_or_else(
    |_| timeout.to_owned(),
    |ms| format!("{}.{:02} s", ms / 1000, ms % 1000 / 10),
  )
}

fn first_line(text: &str) -> &str {
  text.lines().find(|line| !line.trim().is_empty()).unwrap_or(text).trim()
}

fn first_heading(snapshot: &str) -> Option<String> {
  let at = snapshot.find("heading \"")? + "heading \"".len();
  let rest = &snapshot[at..];
  rest.find('"').map(|end| rest[..end].to_owned())
}

/// What kind of failure an error message describes.
#[must_use]
pub fn classify(message: &str) -> FailureKind {
  let lower = message.to_ascii_lowercase();
  if lower.contains("err_name_not_resolved") || lower.contains("dns") {
    FailureKind::Dns
  } else if lower.contains("err_connection_refused") || lower.contains("err_connection_reset") {
    FailureKind::Connect
  } else if lower.contains("err_cert") || lower.contains("err_ssl") {
    FailureKind::Tls
  } else if lower.contains("net::err_") || lower.contains("page.goto") {
    FailureKind::Navigation
  } else if lower.contains("target crashed") || lower.contains("page crashed") {
    FailureKind::PageCrash
  } else if lower.contains("element(s) not found") || lower.contains("resolved to 0 elements") {
    FailureKind::ElementNotFound
  } else if lower.contains("expect(") {
    FailureKind::Assertion
  } else if lower.contains("timeout") && lower.contains("exceeded") {
    FailureKind::Timeout
  } else {
    FailureKind::ScriptError
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::protocol::EnvVar;
  use ferridriver_trace::model::{
    ActionError, ConsoleMessage, ContextEntry, Header, NetworkEntry as TraceEntry, StackFrame,
  };

  fn at(line: u32) -> Vec<StackFrame> {
    vec![StackFrame {
      file: format!("/work/{}", SCRIPT_FILES[0]),
      line,
      column: 3,
    }]
  }

  fn action(id: &str, parent: Option<&str>, class: &str, method: &str, span: (f64, f64)) -> Action {
    Action {
      call_id: id.into(),
      parent_id: parent.map(Into::into),
      step_id: Some(if class == "Test" {
        format!("test.step@{id}")
      } else {
        id.into()
      }),
      class: class.into(),
      method: method.into(),
      start_time: span.0,
      end_time: Some(span.1),
      stack: at(10),
      ..Action::default()
    }
  }

  const ERROR: &str = "expect(locator).toBeVisible() failed\n\nLocator: getByText('Order confirmed')\nExpected: visible\nTimeout: 5000ms\nError: element(s) not found\n\nCall log:\n  - Expect \"toBeVisible\" getByText('Order confirmed') with timeout 5000ms\n  - waiting for getByText('Order confirmed')";

  fn model() -> TraceModel {
    let mut login = action("call@1", None, "Test", "step", (25.0, 267.0));
    login.title = "step log in".into();
    let mut fill = action("call@4", Some("call@1"), "Locator", "fill", (202.0, 212.0));
    fill.params =
      serde_json::json!({ "selector": "internal:attr=[placeholder=\"Password\"i]", "value": "s3cr3t-value" });
    let mut checkout = action("call@11", None, "Test", "step", (324.0, 5494.0));
    checkout.title = "step check out".into();
    checkout.error = Some(ActionError {
      name: "Error".into(),
      message: "expect(locator).toBeVisible() failed".into(),
    });
    let mut expect = action("call@18", Some("call@11"), "Expect", "toBeVisible", (490.0, 5494.0));
    expect.params = serde_json::json!({ "selector": "internal:text=\"Order confirmed\"i", "isNot": false });
    expect.error = checkout.error.clone();
    expect.stack = at(23);
    let mut screenshot = action("call@19", None, "Page", "screenshot", (5495.0, 5569.0));
    screenshot.stack = vec![StackFrame {
      file: "worker.rs".into(),
      line: 2586,
      column: 1,
    }];
    TraceModel {
      contexts: vec![ContextEntry {
        actions: vec![login, fill, checkout, expect, screenshot],
        network: vec![TraceEntry {
          method: "GET".into(),
          url: "https://shop.example.com/?token=s3cr3t-value".into(),
          status: 200,
          start_time: Some(30.0),
          request_headers: vec![Header {
            name: "Cookie".into(),
            value: "session=abc".into(),
          }],
          ..TraceEntry::default()
        }],
        screencast_frames: vec![
          ScreencastFrame {
            page_id: "page@1".into(),
            entry: "resources/page@1-1.jpeg".into(),
            width: 800,
            height: 450,
            timestamp: 22.0,
          },
          ScreencastFrame {
            page_id: "page@1".into(),
            entry: "resources/page@1-2.jpeg".into(),
            width: 800,
            height: 450,
            timestamp: 526.0,
          },
        ],
        ..ContextEntry::default()
      }],
      has_sources: false,
    }
  }

  fn secrets() -> Secrets {
    Secrets::new(vec![EnvVar {
      name: "APP_PASSWORD".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }])
  }

  fn evidence(model: &TraceModel) -> Evidence {
    read(
      &[TestTrace {
        title: "checkout works",
        model,
        artifact: Some("trace.zip"),
        offset_ms: 0.0,
        error: Some(ERROR),
        page_snapshot: Some("- main:\n  - heading \"Thank you for your order!\" [level=2]"),
        plain: false,
      }],
      &secrets(),
    )
  }

  #[test]
  fn matchers_read_as_words_and_keep_their_acronyms() {
    assert_eq!(matcher_words("toHaveText"), "to have text");
    assert_eq!(matcher_words("toHaveURL"), "to have URL");
    assert_eq!(matcher_words("toBeOK"), "to be OK");
  }

  #[test]
  fn steps_hold_the_scripts_actions_with_frames() {
    let model = model();
    let evidence = evidence(&model);
    let titles: Vec<&str> = evidence.steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
      titles,
      ["log in", "check out"],
      "the runner's own screenshot is not a step"
    );
    let fill = &evidence.steps[0].children[0];
    assert_eq!(
      fill.title,
      "Fill \"<secret>APP_PASSWORD</secret>\" into getByPlaceholder('Password')"
    );
    assert_eq!(fill.category, StepCategory::Action);
    let expect = &evidence.steps[1].children[0];
    assert_eq!(expect.title, "Expect getByText('Order confirmed') to be visible");
    assert_eq!(expect.status, StepStatus::Failed);
    assert_eq!(expect.line, Some(23));
    let error = expect.error.as_ref().unwrap();
    assert!(error.message.contains("Locator: getByText('Order confirmed')"));
    assert_eq!(error.call_log[1], "waiting for getByText('Order confirmed')");
    assert!(error.page_snapshot.is_some());
    assert_eq!(expect.frame_after.as_ref().unwrap().entry, "resources/page@1-2.jpeg");
    assert_eq!(evidence.frames.len(), 2);
  }

  #[test]
  fn steps_of_several_tests_name_their_test_once() {
    let mut goto = action("call@1", None, "Page", "goto", (10.0, 50.0));
    goto.params = serde_json::json!({ "url": "https://shop.example.com/" });
    let loose = TraceModel {
      contexts: vec![ContextEntry {
        actions: vec![goto],
        ..ContextEntry::default()
      }],
      has_sources: false,
    };
    let stepped = model();
    let trace = |title, model| TestTrace {
      title,
      model,
      artifact: None,
      offset_ms: 0.0,
      error: None,
      page_snapshot: None,
      plain: false,
    };
    let evidence = read(
      &[trace("home loads", &loose), trace("checkout works", &stepped)],
      &secrets(),
    );
    let titles: Vec<&str> = evidence.steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
      titles,
      ["home loads", "checkout works › log in", "checkout works › check out"]
    );
  }

  #[test]
  fn requests_are_redacted_and_placed_in_their_step() {
    let model = model();
    let evidence = evidence(&model);
    let request = &evidence.network[0];
    assert_eq!(
      request.url,
      "https://shop.example.com/?token=<secret>APP_PASSWORD</secret>"
    );
    assert_eq!(request.request_headers[0].1, CREDENTIALS);
    assert_eq!(request.step_id.as_deref(), Some("test.step@call@1"));
    assert_eq!(evidence.counts.requests, 1);
  }

  #[test]
  fn the_verdict_names_the_step_and_what_the_page_showed() {
    let model = model();
    let evidence = evidence(&model);
    let verdict = verdict(
      &evidence.steps,
      ERROR,
      Some("- heading \"Thank you for your order!\" [level=2]"),
      &secrets(),
    );
    assert_eq!(verdict.kind, FailureKind::ElementNotFound);
    assert_eq!(
      verdict.summary,
      "Step 2, check out: getByText('Order confirmed') was not visible after 5.00 s."
    );
    assert_eq!(verdict.action_id.as_deref(), Some("call@18"));
    assert_eq!(verdict.observed.as_deref(), Some("Thank you for your order!"));
    assert_eq!(verdict.line, Some(23));
  }

  #[test]
  fn a_text_assertion_says_what_the_page_showed() {
    let message = "expect(locator).toHaveText() failed\n\nLocator: locator('#out')\nExpected: \"Welcome back\"\nReceived: \"Signed up\"\nTimeout: 2000ms";
    let mut step = action("call@1", None, "Locator", "click", (1.0, 2.0));
    step.error = Some(ActionError {
      name: "Error".into(),
      message: message.into(),
    });
    let model = TraceModel {
      contexts: vec![ContextEntry {
        actions: vec![step],
        ..ContextEntry::default()
      }],
      has_sources: false,
    };
    let evidence = read(
      &[TestTrace {
        title: "signs up",
        model: &model,
        artifact: None,
        offset_ms: 0.0,
        error: Some(message),
        page_snapshot: None,
        plain: false,
      }],
      &secrets(),
    );
    let verdict = verdict(&evidence.steps, message, None, &secrets());
    assert_eq!(verdict.kind, FailureKind::Assertion);
    assert_eq!(
      verdict.summary,
      "Step 1, signs up: locator('#out') showed \"Signed up\", expected \"Welcome back\"."
    );
  }

  #[test]
  fn loose_actions_become_one_step_named_after_the_test() {
    let goto = Action {
      params: serde_json::json!({ "url": "https://example.com/" }),
      ..action("call@1", None, "Page", "goto", (5.0, 50.0))
    };
    let model = TraceModel {
      contexts: vec![ContextEntry {
        actions: vec![goto],
        ..ContextEntry::default()
      }],
      has_sources: false,
    };
    let evidence = read(
      &[TestTrace {
        title: "home loads",
        model: &model,
        artifact: None,
        offset_ms: 0.0,
        error: None,
        page_snapshot: None,
        plain: false,
      }],
      &secrets(),
    );
    assert_eq!(evidence.steps.len(), 1);
    assert_eq!(evidence.steps[0].title, "home loads");
    assert_eq!(evidence.steps[0].children[0].title, "Navigate to https://example.com/");
    assert!(
      evidence.steps[0].frame_after.is_none(),
      "no frames without a kept trace"
    );
  }

  #[test]
  fn console_url_network_failure_and_verdict_heading_are_redacted() {
    let model = TraceModel {
      contexts: vec![ContextEntry {
        network: vec![TraceEntry {
          method: "GET".into(),
          url: "https://shop.example.com/api".into(),
          status: 0,
          failure: Some("net::ERR_FAILED for token s3cr3t-value".into()),
          start_time: Some(10.0),
          ..TraceEntry::default()
        }],
        console: vec![ConsoleMessage {
          time: 12.0,
          message_type: "error".into(),
          text: "boom with s3cr3t-value".into(),
          page_id: None,
          url: "https://shop.example.com/app.js?key=s3cr3t-value".into(),
          line_number: 42,
          column_number: 1,
        }],
        ..ContextEntry::default()
      }],
      has_sources: false,
    };
    let secrets = secrets();
    let ev = read(
      &[TestTrace {
        title: "redaction test",
        model: &model,
        artifact: None,
        offset_ms: 0.0,
        error: None,
        page_snapshot: None,
        plain: false,
      }],
      &secrets,
    );
    assert_eq!(
      ev.network[0].failure.as_deref(),
      Some("net::ERR_FAILED for token <secret>APP_PASSWORD</secret>")
    );
    assert_eq!(
      ev.console[0].location.as_deref(),
      Some("https://shop.example.com/app.js?key=<secret>APP_PASSWORD</secret>:42")
    );
    let v = verdict(
      &ev.steps,
      "failed for s3cr3t-value",
      Some("- main:\n  - heading \"Welcome s3cr3t-value\" [level=1]"),
      &secrets,
    );
    assert_eq!(v.observed.as_deref(), Some("Welcome <secret>APP_PASSWORD</secret>"));
    assert_eq!(v.summary, "failed for <secret>APP_PASSWORD</secret>");
  }

  #[test]
  fn classifies_the_common_failures() {
    assert_eq!(classify("page.goto: net::ERR_NAME_NOT_RESOLVED"), FailureKind::Dns);
    assert_eq!(classify("page.goto: net::ERR_CONNECTION_REFUSED"), FailureKind::Connect);
    assert_eq!(classify("page.goto: net::ERR_CERT_DATE_INVALID"), FailureKind::Tls);
    assert_eq!(classify("Test timeout of 30000ms exceeded."), FailureKind::Timeout);
    assert_eq!(classify("expect(received).toBe(expected)"), FailureKind::Assertion);
    assert_eq!(classify("ReferenceError: x is not defined"), FailureKind::ScriptError);
  }

  #[test]
  fn recognizes_bdd_feature_as_script_file() {
    assert!(is_script_file("check.feature"));
    assert!(is_script_file("/work/job/check.feature"));
    assert!(is_script_file("check.test.ts"));
    assert!(is_script_file("check.ts"));
    assert!(!is_script_file("worker.rs"));
  }
}
