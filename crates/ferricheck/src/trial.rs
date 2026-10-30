//! `ferricheck test`: runs the checks a declaration describes once, as
//! tests of unsaved definitions, without deploying them. A CI job runs it
//! before `deploy` so a check that would fail never goes live.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::{Value, json};

use crate::deploy::{Declaration, Declared, read};
use crate::output::{Failure, Output};
use crate::remote::{Idempotency, Remote};
use crate::trigger::{LONG_POLL_SECONDS, MIN_POLL};

#[derive(Debug, clap::Args)]
pub struct TestArgs {
  /// Only checks whose `scriptFile` or key matches one of these globs
  /// (`checks/*.test.ts`, `api-*`); `**` crosses directories.
  #[arg(value_name = "PATTERN")]
  patterns: Vec<String>,
  /// The declaration `deploy` takes.
  #[arg(short, long, default_value = "ferricheck.toml")]
  file: PathBuf,
  /// Only checks carrying this tag; repeat it to require several.
  #[arg(long = "tag", value_name = "TAG")]
  tags: Vec<String>,
  /// Only the check with this key; repeat for more.
  #[arg(long = "check", value_name = "KEY")]
  checks: Vec<String>,
  /// Run from this location, by slug, instead of each check's own; repeat
  /// for more.
  #[arg(long = "location", value_name = "SLUG")]
  locations: Vec<String>,
  /// A value for `{{KEY}}` in this run only, over any secret or variable of
  /// that name, redacted like a secret. `KEY` alone takes the value from the
  /// environment variable `KEY`.
  #[arg(long = "env", value_name = "KEY=VALUE", value_parser = env_pair)]
  env: Vec<(String, String)>,
  /// Run as checks in this environment of the project would, over the
  /// file's `environment`: with its secrets and variables, and the file's
  /// variables for it over both.
  #[arg(long, value_name = "NAME")]
  environment: Option<String>,
  /// How results are printed; `--output json` replaces it with the result
  /// document.
  #[arg(long, value_enum, default_value_t = Reporter::Human)]
  reporter: Reporter,
  /// How long to wait for every test before giving up.
  #[arg(long, value_name = "SECONDS", default_value_t = 600)]
  timeout: u64,
  #[command(flatten)]
  remote: Remote,
  #[command(flatten)]
  idempotency: Idempotency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Reporter {
  /// A line per test as it finishes.
  Human,
  /// One JSON document once every test has finished.
  Json,
  /// `JUnit` XML, which CI systems show as a test report.
  Junit,
}

fn env_pair(text: &str) -> Result<(String, String), String> {
  match text.split_once('=') {
    Some((key, value)) => Ok((key.to_owned(), value.to_owned())),
    None => std::env::var(text)
      .map(|value| (text.to_owned(), value))
      .map_err(|_| format!("`{text}` has no `=VALUE` and no environment variable of that name")),
  }
}

/// One check at one location.
struct Test {
  key: String,
  name: String,
  kind: String,
  location: String,
  job: Option<String>,
  outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq)]
struct Outcome {
  /// `passed`, `degraded`, `failed`, `error`, `cancelled` or `timed_out`.
  status: String,
  duration_ms: Option<u64>,
  error: Option<String>,
  /// Assertions that did not hold, in words.
  failed_assertions: Vec<String>,
}

impl Outcome {
  fn not_run(status: &str, error: String) -> Self {
    Self {
      status: status.to_owned(),
      duration_ms: None,
      error: Some(error),
      failed_assertions: Vec::new(),
    }
  }

  fn passed(&self) -> bool {
    matches!(self.status.as_str(), "passed" | "degraded")
  }

  fn failed(&self) -> bool {
    !self.passed() && self.status != SKIPPED
  }
}

const SKIPPED: &str = "skipped";

pub async fn run(args: TestArgs, out: Output) -> anyhow::Result<Value> {
  let declaration = read(&args.file)?;
  let selected: Vec<&Declared> = declaration
    .checks
    .iter()
    .filter(|declared| selects(&args, declared))
    .collect();
  if selected.is_empty() {
    bail!("no check in {} matches", args.file.display());
  }
  let started = Instant::now();
  let mut tests = queue(&args, out, &declaration, &selected).await?;
  wait(&args, out, &mut tests).await?;

  let elapsed = started.elapsed();
  let report = to_json(&tests);
  if out.human() {
    match args.reporter {
      Reporter::Human => {},
      Reporter::Json => println!("{}", serde_json::to_string_pretty(&report)?),
      Reporter::Junit => print!("{}", junit(&declaration.project, &tests, elapsed)),
    }
  }
  let count = |wanted: fn(&Outcome) -> bool| {
    tests
      .iter()
      .filter(|test| test.outcome.as_ref().is_some_and(wanted))
      .count()
  };
  let failed = count(Outcome::failed);
  let total = tests.len();
  if failed > 0 {
    let message = format!("{failed} of {total} {} failed", plural(total, "test"));
    return Err(Failure::new("tests_failed", message).with_data(report).into());
  }
  if args.reporter == Reporter::Human {
    let skipped = count(|o| o.status == SKIPPED);
    let note = if skipped > 0 {
      format!(", {skipped} skipped")
    } else {
      String::new()
    };
    out.line(format!(
      "{} passed{note} in {:.1} s",
      plural_count(total - skipped, "test"),
      elapsed.as_secs_f64()
    ));
  }
  Ok(report)
}

fn show(args: &TestArgs, out: Output, test: &Test) {
  if args.reporter == Reporter::Human && test.outcome.is_some() {
    out.line(line(test));
  }
}

/// Queues a test of each selected check at each of its locations, or at
/// `--location`. A check the control plane refuses becomes an error result.
/// The file's variables count over the control plane's, as they will once
/// the file is deployed.
async fn queue(
  args: &TestArgs,
  out: Output,
  declaration: &Declaration,
  selected: &[&Declared],
) -> anyhow::Result<Vec<Test>> {
  let project = project_id(&args.remote, &declaration.project).await?;
  let environment = args.environment.as_deref().or(declaration.environment.as_deref());
  let environment_id = match environment {
    Some(name) => environment_id(&args.remote, &project, name, declaration).await?,
    None => Value::Null,
  };
  let from_file = declaration.variables_for(environment);
  let locations = location_ids(&args.remote).await?;
  let invocation = args.idempotency.key();
  let env: Vec<Value> = args
    .env
    .iter()
    .map(|(name, value)| json!({ "name": name, "value": value }))
    .collect();
  let mut tests = Vec::new();
  for declared in selected {
    let check = &declared.check;
    let field = |name: &str| check[name].as_str().unwrap_or_default().to_owned();
    let slugs: Vec<String> = if args.locations.is_empty() {
      strings(&check["locations"])
    } else {
      args.locations.clone()
    };
    if slugs.is_empty() {
      bail!("`{}` declares no locations; pass --location", field("key"));
    }
    for slug in slugs {
      let location = locations
        .get(&slug)
        .with_context(|| format!("there is no location `{slug}`"))?;
      let mut test = Test {
        key: field("key"),
        name: field("name"),
        kind: field("kind"),
        location: slug,
        job: None,
        outcome: None,
      };
      if test.kind == "heartbeat" {
        test.outcome = Some(Outcome::not_run(
          SKIPPED,
          "heartbeat checks are tested by pinging them".to_owned(),
        ));
      } else {
        let mut variables = from_file.clone();
        if let Some(own) = check["variables"].as_object() {
          variables.extend(own.clone());
        }
        let body = json!({
          "kind": check["kind"],
          "config": check["config"],
          "locationId": location,
          "projectId": project,
          "environmentId": environment_id,
          "variables": variables,
          "timeoutMs": check["timeoutMs"],
          "env": env,
          "runnerLabels": check.get("runnerLabels").cloned().unwrap_or_else(|| json!([])),
        });
        let key = format!("{invocation}:{}:{}", test.key, test.location);
        match args.remote.send_keyed(Method::POST, "checks/test", &body, &key).await {
          Ok(queued) => test.job = queued["id"].as_str().map(str::to_owned),
          Err(error) => test.outcome = Some(Outcome::not_run("error", format!("{error:#}"))),
        }
      }
      show(args, out, &test);
      tests.push(test);
    }
  }
  Ok(tests)
}

/// Reads every queued test, then waits on the first still running (the
/// control plane answers the moment it finishes), until all have settled
/// or `--timeout` runs out.
async fn wait(args: &TestArgs, out: Output, tests: &mut [Test]) -> anyhow::Result<()> {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  loop {
    for test in tests.iter_mut().filter(|test| test.outcome.is_none()) {
      let Some(job) = &test.job else { continue };
      let view = args.remote.send(Method::GET, &format!("jobs/{job}"), None).await?;
      if let Some(outcome) = settled(&view) {
        test.outcome = Some(outcome);
        show(args, out, test);
      }
    }
    if tests.iter().all(|test| test.outcome.is_some()) {
      return Ok(());
    }
    let now = tokio::time::Instant::now();
    if now < deadline
      && let Some(test) = tests.iter_mut().find(|test| test.outcome.is_none())
      && let Some(job) = test.job.clone()
    {
      let seconds = (deadline - now).as_secs().clamp(1, LONG_POLL_SECONDS);
      let view = args
        .remote
        .send(Method::GET, &format!("jobs/{job}?waitSeconds={seconds}"), None)
        .await?;
      if let Some(outcome) = settled(&view) {
        test.outcome = Some(outcome);
        show(args, out, test);
      } else if now.elapsed() < MIN_POLL {
        tokio::time::sleep(MIN_POLL).await;
      }
      continue;
    }
    for test in tests.iter_mut().filter(|test| test.outcome.is_none()) {
      if let Some(job) = &test.job {
        // Withdraws a test still queued; one already running finishes unseen.
        args
          .remote
          .send(Method::POST, &format!("jobs/{job}/cancel"), None)
          .await
          .ok();
      }
      test.outcome = Some(Outcome::not_run(
        "timed_out",
        format!("no result within {} seconds", args.timeout),
      ));
      show(args, out, test);
    }
    return Ok(());
  }
}

fn selects(args: &TestArgs, declared: &Declared) -> bool {
  let check = &declared.check;
  let key = check["key"].as_str().unwrap_or_default();
  let tags = strings(&check["tags"]);
  (args.checks.is_empty() || args.checks.iter().any(|wanted| wanted == key))
    && args
      .tags
      .iter()
      .all(|tag| tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
    && (args.patterns.is_empty()
      || args.patterns.iter().any(|pattern| {
        let pattern = pattern.trim_start_matches("./");
        glob(pattern, key)
          || declared
            .script_file
            .as_deref()
            .is_some_and(|path| glob(pattern, path.trim_start_matches("./")))
      }))
}

/// `*` and `?` stay within a path segment; `**` crosses them.
fn glob(pattern: &str, text: &str) -> bool {
  fn matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
      [] => text.is_empty(),
      [b'*', b'*', rest @ ..] => {
        let rest = rest.strip_prefix(b"/").unwrap_or(rest);
        (0..=text.len()).any(|at| matches(rest, &text[at..]))
      },
      [b'*', rest @ ..] => (0..=text.len())
        .take_while(|&at| at == 0 || text[at - 1] != b'/')
        .any(|at| matches(rest, &text[at..])),
      [b'?', rest @ ..] => text.first().is_some_and(|&c| c != b'/') && matches(rest, &text[1..]),
      [c, rest @ ..] => text.first() == Some(c) && matches(rest, &text[1..]),
    }
  }
  matches(pattern.as_bytes(), text.as_bytes())
}

fn strings(value: &Value) -> Vec<String> {
  value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::to_owned)
    .collect()
}

async fn project_id(remote: &Remote, slug: &str) -> anyhow::Result<Value> {
  let projects = remote.send(Method::GET, "projects", None).await?;
  projects
    .as_array()
    .into_iter()
    .flatten()
    .find(|project| project["slug"] == slug)
    .map(|project| project["id"].clone())
    .with_context(|| format!("there is no project `{slug}`"))
}

/// The id of the project's environment `name`. One the file declares but
/// the control plane does not have yet has none: its checks run with the
/// file's values for it alone.
async fn environment_id(
  remote: &Remote,
  project: &Value,
  name: &str,
  declaration: &Declaration,
) -> anyhow::Result<Value> {
  let environments = remote.send(Method::GET, "environments", None).await?;
  let found = environments
    .as_array()
    .into_iter()
    .flatten()
    .find(|environment| environment["projectId"] == *project && environment["name"] == name)
    .map(|environment| environment["id"].clone());
  let declared = declaration
    .environments
    .as_ref()
    .is_some_and(|environments| environments.get(name).is_some());
  match found {
    Some(id) => Ok(id),
    None if declared => Ok(Value::Null),
    None => bail!(
      "project `{}` has no environment `{name}`; declare it under [environments.{name}]",
      declaration.project
    ),
  }
}

/// Location ids by slug; the organization's own location shadows a public
/// one of the same slug, as it does for `deploy`.
async fn location_ids(remote: &Remote) -> anyhow::Result<BTreeMap<String, Value>> {
  let locations = remote.send(Method::GET, "locations", None).await?;
  let mut ids = BTreeMap::new();
  let mut private = HashSet::new();
  for location in locations.as_array().into_iter().flatten() {
    let Some(slug) = location["slug"].as_str() else {
      continue;
    };
    let own = location["private"].as_bool().unwrap_or(false);
    if own || !private.contains(slug) {
      ids.insert(slug.to_owned(), location["id"].clone());
    }
    if own {
      private.insert(slug.to_owned());
    }
  }
  Ok(ids)
}

/// The outcome of a finished job; `None` while it is queued or running.
fn settled(view: &Value) -> Option<Outcome> {
  if !matches!(view["status"].as_str(), Some("done" | "cancelled")) {
    return None;
  }
  let report = &view["result"];
  let status = match (view["status"].as_str(), report["status"].as_str()) {
    (Some("cancelled"), _) | (_, None) => "cancelled",
    (_, Some(status)) => status,
  };
  let failed_assertions = report["detail"]["assertions"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|a| a["passed"] == false)
    .map(describe_assertion)
    .collect();
  let mut error = report["error"].as_str().map(str::to_owned);
  if let (Some(text), Some(line)) = (&mut error, report["detail"]["verdict"]["line"].as_u64()) {
    let _ = write!(text, " (line {line})");
  }
  Some(Outcome {
    status: status.to_owned(),
    // A job that never ran carries a placeholder report with no real time.
    duration_ms: report["durationMs"].as_u64().filter(|_| view["status"] == "done"),
    error,
    failed_assertions,
  })
}

/// `status code is less than 400, got 503`, in the API's own words.
fn describe_assertion(assertion: &Value) -> String {
  let text = |field: &str| assertion[field].as_str().unwrap_or_default().replace('_', " ");
  let mut out = text("source");
  if let Some(property) = assertion["property"].as_str() {
    let _ = write!(out, " {property}");
  }
  let comparison = match assertion["comparison"].as_str().unwrap_or_default() {
    "not_equals" => "does not equal".to_owned(),
    "not_contains" => "does not contain".to_owned(),
    "less_than" => "is less than".to_owned(),
    "greater_than" => "is greater than".to_owned(),
    "is_empty" => "is empty".to_owned(),
    "not_empty" => "is not empty".to_owned(),
    other => other.to_owned(),
  };
  let _ = write!(out, " {comparison}");
  if !matches!(assertion["comparison"].as_str(), Some("is_empty" | "not_empty")) {
    let _ = write!(out, " {}", assertion["target"].as_str().unwrap_or_default());
  }
  let actual = assertion["actual"]
    .as_str()
    .filter(|a| !a.is_empty())
    .unwrap_or("nothing");
  let actual: String = actual.chars().take(200).collect();
  let _ = write!(out, ", got {}", actual.replace('\n', ", "));
  out
}

/// `failed    checkout (eu-west) 812 ms: Expected ..., got 503 (job 0192...)`
/// with each failed assertion on a line below.
fn line(test: &Test) -> String {
  let Some(outcome) = &test.outcome else {
    return String::new();
  };
  let duration = outcome.duration_ms.map(|ms| format!(" {ms} ms")).unwrap_or_default();
  let error = outcome.error.as_deref().map(|e| format!(": {e}")).unwrap_or_default();
  let job = test
    .job
    .as_deref()
    .filter(|_| !outcome.passed())
    .map(|id| format!(" (job {id})"))
    .unwrap_or_default();
  let mut out = format!(
    "{:<9} {} ({}){duration}{error}{job}",
    outcome.status.replace('_', " "),
    test.key,
    test.location
  );
  if outcome.failed_assertions.len() > 1 {
    for assertion in &outcome.failed_assertions {
      let _ = write!(out, "\n          {assertion}");
    }
  }
  out
}

fn to_json(tests: &[Test]) -> Value {
  let results: Vec<Value> = tests
    .iter()
    .map(|test| {
      let outcome = test
        .outcome
        .clone()
        .unwrap_or_else(|| Outcome::not_run("timed_out", String::new()));
      json!({
        "key": test.key,
        "name": test.name,
        "kind": test.kind,
        "location": test.location,
        "status": outcome.status,
        "durationMs": outcome.duration_ms,
        "error": outcome.error,
        "failedAssertions": outcome.failed_assertions,
        "jobId": test.job,
      })
    })
    .collect();
  let count = |wanted: fn(&Outcome) -> bool| {
    tests
      .iter()
      .filter(|test| test.outcome.as_ref().is_some_and(wanted))
      .count()
  };
  json!({
    "passed": count(Outcome::passed),
    "failed": count(Outcome::failed),
    "skipped": count(|o| o.status == SKIPPED),
    "results": results,
  })
}

fn junit(project: &str, tests: &[Test], elapsed: Duration) -> String {
  let failures = tests
    .iter()
    .filter(|t| t.outcome.as_ref().is_some_and(|o| o.status == "failed"))
    .count();
  let errors = tests
    .iter()
    .filter(|t| {
      t.outcome
        .as_ref()
        .is_some_and(|o| matches!(o.status.as_str(), "error" | "cancelled" | "timed_out"))
    })
    .count();
  let skipped = tests
    .iter()
    .filter(|t| t.outcome.as_ref().is_some_and(|o| o.status == SKIPPED))
    .count();
  let header = format!(
    r#"tests="{}" failures="{failures}" errors="{errors}" skipped="{skipped}" time="{:.3}""#,
    tests.len(),
    elapsed.as_secs_f64()
  );
  let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
  let _ = writeln!(out, r#"<testsuites name="ferricheck" {header}>"#);
  let _ = writeln!(out, r#"  <testsuite name="{}" {header}>"#, xml(project));
  for test in tests {
    let Some(outcome) = &test.outcome else { continue };
    let time = Duration::from_millis(outcome.duration_ms.unwrap_or(0)).as_secs_f64();
    let _ = write!(
      out,
      r#"    <testcase classname="{}.{}" name="{} ({})" time="{time:.3}""#,
      xml(project),
      xml(&test.kind),
      xml(&test.key),
      xml(&test.location)
    );
    let mut body = outcome.failed_assertions.join("\n");
    if let Some(job) = &test.job {
      let _ = write!(body, "{}job {job}", if body.is_empty() { "" } else { "\n" });
    }
    let message = outcome.error.as_deref().unwrap_or(&outcome.status);
    let element = match outcome.status.as_str() {
      "passed" | "degraded" => None,
      "skipped" => Some("skipped"),
      "failed" => Some("failure"),
      _ => Some("error"),
    };
    match element {
      None => out.push_str(" />\n"),
      Some(element) => {
        let _ = write!(
          out,
          ">\n      <{element} message=\"{}\" type=\"{}\">{}</{element}>\n    </testcase>\n",
          xml(message),
          xml(&outcome.status),
          xml(&body)
        );
      },
    }
  }
  out.push_str("  </testsuite>\n</testsuites>\n");
  out
}

/// Escaped for XML text and attributes; characters XML 1.0 cannot hold
/// at all are dropped.
fn xml(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for c in text.chars() {
    match c {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&apos;"),
      '\n' => out.push_str("&#10;"),
      '\t' | '\r' => out.push(c),
      c if c < ' ' => {},
      c => out.push(c),
    }
  }
  out
}

fn plural(n: usize, word: &str) -> String {
  if n == 1 { word.to_owned() } else { format!("{word}s") }
}

fn plural_count(n: usize, word: &str) -> String {
  format!("{n} {}", plural(n, word))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn globs_match_paths_and_keys() {
    assert!(glob("checks/*.test.ts", "checks/login.test.ts"));
    assert!(!glob("checks/*.test.ts", "checks/flows/login.test.ts"));
    assert!(glob("checks/**/*.test.ts", "checks/flows/login.test.ts"));
    assert!(glob("checks/**/*.test.ts", "checks/login.test.ts"));
    assert!(glob("api-*", "api-health"));
    assert!(glob("api-?ealth", "api-health"));
    assert!(!glob("api-*", "web-home"));
  }

  #[test]
  fn reads_a_finished_test() {
    let view = json!({ "status": "done", "result": { "status": "failed", "durationMs": 812,
      "error": "Expected status code is less than 400, got 503",
      "detail": { "assertions": [
        { "source": "status_code", "comparison": "less_than", "target": "400", "actual": "503", "passed": false },
        { "source": "header", "property": "content-type", "comparison": "contains", "target": "json", "actual": "text/html", "passed": false },
        { "source": "response_time", "comparison": "less_than", "target": "2000", "actual": "812", "passed": true }
      ] } } });
    let outcome = settled(&view).unwrap();
    assert_eq!(outcome.status, "failed");
    assert_eq!(
      outcome.failed_assertions,
      [
        "status code is less than 400, got 503",
        "header content-type contains json, got text/html"
      ]
    );
    assert_eq!(settled(&json!({ "status": "leased" })), None);
    let never_ran = settled(&json!({ "status": "cancelled", "result": { "status": "error", "error": "No runner" } }));
    assert_eq!(never_ran.unwrap().status, "cancelled");
  }

  #[test]
  fn junit_names_each_failure() {
    let test = |key: &str, status: &str, error: Option<&str>| Test {
      key: key.to_owned(),
      name: key.to_owned(),
      kind: "http".to_owned(),
      location: "local".to_owned(),
      job: Some("0192".to_owned()),
      outcome: Some(Outcome {
        status: status.to_owned(),
        duration_ms: Some(1500),
        error: error.map(str::to_owned),
        failed_assertions: Vec::new(),
      }),
    };
    let report = junit(
      "web",
      &[
        test("home", "passed", None),
        test("api", "failed", Some("Expected <200>, got \"503\"")),
      ],
      Duration::from_millis(2500),
    );
    assert!(
      report.contains(r#"<testsuites name="ferricheck" tests="2" failures="1" errors="0" skipped="0" time="2.500">"#),
      "{report}"
    );
    assert!(
      report.contains(r#"<testcase classname="web.http" name="home (local)" time="1.500" />"#),
      "{report}"
    );
    assert!(
      report
        .contains(r#"<failure message="Expected &lt;200&gt;, got &quot;503&quot;" type="failed">job 0192</failure>"#),
      "{report}"
    );
  }

  #[test]
  fn env_values_come_from_the_flag_or_the_environment() {
    assert_eq!(env_pair("A=b=c").unwrap(), ("A".to_owned(), "b=c".to_owned()));
    assert!(env_pair("FERRICHECK_TEST_SURELY_UNSET").is_err());
  }
}
