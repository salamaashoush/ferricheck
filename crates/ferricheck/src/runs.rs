//! `ferricheck runs`: inspect check runs, their root-cause context diffs,
//! sibling runs across locations, and captured network logs.

use std::fmt::Write as _;

use ferricheck_core::detail::NetworkEntry;
use reqwest::Method;
use serde_json::Value;

use crate::output::{Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct RunsArgs {
  #[command(subcommand)]
  command: RunsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum RunsCommand {
  /// List recent runs for a project or a single check, newest first.
  #[command(after_help = "Examples:
  ferricheck runs list --project storefront
  ferricheck runs list --check 0192a3b4-0000-7000-8000-000000000000 --status failures --limit 10")]
  List(ListArgs),
  /// Show one run's summary, assertions, vitals and artifacts.
  #[command(after_help = "Examples:
  ferricheck runs get 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Get(OneRun),
  /// Show a run's root-cause context: diff against the last passing run,
  /// variable changes, retry attempts and sibling runs at other locations.
  #[command(after_help = "Examples:
  ferricheck runs context 0192a3b4-0000-7000-8000-000000000000 --project storefront
  ferricheck runs context 0192a3b4-0000-7000-8000-000000000000 --output json")]
  Context(OneRun),
  /// Show the HTTP requests captured during a browser or performance run.
  #[command(after_help = "Examples:
  ferricheck runs network 0192a3b4-0000-7000-8000-000000000000 --project storefront
  ferricheck runs network 0192a3b4-0000-7000-8000-000000000000 --failed-only")]
  Network(NetworkArgs),
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// Only runs of this check, by id, name or deploy key.
  #[arg(long, value_name = "CHECK")]
  check: Option<String>,
  /// Filter by status: `passed`, `degraded`, `failed`, `error` or `failures`.
  #[arg(long, value_name = "STATUS")]
  status: Option<String>,
  /// Maximum number of runs to return (1 to 200).
  #[arg(long, value_name = "N", default_value_t = 20)]
  limit: u32,
  /// Only runs that passed on a retry after a failed attempt.
  #[arg(long)]
  flaky: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneRun {
  /// The run's id.
  id: uuid::Uuid,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct NetworkArgs {
  /// The run's id.
  id: uuid::Uuid,
  /// Only show failed requests (HTTP 4xx/5xx or network error, excluding
  /// unprompted `/favicon.ico` 404s).
  #[arg(long)]
  failed_only: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: RunsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    RunsCommand::List(args) => list(args, out).await,
    RunsCommand::Get(args) => get(args, out).await,
    RunsCommand::Context(args) => context(args, out).await,
    RunsCommand::Network(args) => network(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn encode(value: &str) -> String {
  url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn list_query(args: &ListArgs) -> String {
  let mut query = vec![format!("limit={}", args.limit.clamp(1, 200))];
  if let Some(status) = &args.status {
    query.push(format!("status={}", encode(status)));
  }
  if args.flaky {
    query.push("flaky=true".to_owned());
  }
  query.join("&")
}

fn first_line(value: &Value) -> String {
  let Some(raw) = value.as_str() else {
    return "-".to_owned();
  };
  let line = raw.lines().next().unwrap_or_default().trim();
  if line.chars().count() > 80 {
    let short: String = line.chars().take(79).collect();
    format!("{short}…")
  } else if line.is_empty() {
    "-".to_owned()
  } else {
    line.to_owned()
  }
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let base = match &args.check {
    Some(wanted) => {
      let id = crate::checks::resolve_id(&args.remote, &project, wanted).await?;
      path(&project, &format!("checks/{id}/runs"))
    },
    None => path(&project, "runs"),
  };
  let query = list_query(&args);
  let page = args.remote.send(Method::GET, &format!("{base}?{query}"), None).await?;
  let rows: Vec<Vec<String>> = page["items"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|run| {
      let mut status = text(&run["status"]);
      if run["flaky"] == true {
        status.push_str(" (flaky)");
      }
      vec![
        text(&run["id"]),
        text(&run["checkName"]),
        status,
        format!("{} ms", run["durationMs"].as_i64().unwrap_or(0)),
        text(&run["startedAt"]),
        text(&run["trigger"]),
        first_line(&run["error"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No matching runs in {project}."));
  } else {
    out.line(table(
      &["ID", "CHECK", "STATUS", "DURATION", "STARTED", "TRIGGER", "ERROR"],
      &rows,
    ));
  }
  Ok(page)
}

async fn get(args: OneRun, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let run = args
    .remote
    .send(Method::GET, &path(&project, &format!("runs/{}", args.id)), None)
    .await?;
  describe_run(&run, out);
  Ok(run)
}

fn describe_run(run: &Value, out: Output) {
  let flaky = if run["flaky"] == true { " (flaky)" } else { "" };
  out.line(format!(
    "{} ({}) — {}{flaky} in {} ms",
    text(&run["checkName"]),
    text(&run["checkKind"]),
    text(&run["status"]),
    run["durationMs"].as_i64().unwrap_or(0),
  ));
  out.line(format!(
    "Run: {}  Check: {}  Started: {}  Trigger: {}  Attempt: {}",
    text(&run["id"]),
    text(&run["checkId"]),
    text(&run["startedAt"]),
    text(&run["trigger"]),
    run["attempt"].as_i64().unwrap_or(0),
  ));
  if let Some(error) = run["error"].as_str() {
    out.line(format!("Error: {error}"));
  }
  let detail = &run["detail"];
  if let Some(summary) = detail["verdict"]["summary"].as_str() {
    out.line(format!("Verdict: {summary}"));
  }
  if let Some(assertions) = detail["assertions"].as_array().filter(|list| !list.is_empty()) {
    let passed = assertions.iter().filter(|a| a["passed"] == true).count();
    out.line(format!("Assertions: {passed}/{} passed", assertions.len()));
  }
  if let Some(vitals) = detail["webVitals"].as_object() {
    let mut parts = Vec::new();
    for (field, label, unit) in [
      ("lcpMs", "LCP", " ms"),
      ("fcpMs", "FCP", " ms"),
      ("ttfbMs", "TTFB", " ms"),
      ("loadMs", "Load", " ms"),
    ] {
      if let Some(val) = vitals.get(field).and_then(Value::as_f64) {
        parts.push(format!("{label} {val:.0}{unit}"));
      }
    }
    if let Some(cls) = vitals.get("cls").and_then(Value::as_f64) {
      parts.push(format!("CLS {cls:.3}"));
    }
    if !parts.is_empty() {
      out.line(format!("Web Vitals: {}", parts.join(", ")));
    }
  }
  if let Some(artifacts) = run["artifacts"].as_array().filter(|list| !list.is_empty()) {
    let names: Vec<&str> = artifacts.iter().filter_map(|a| a["name"].as_str()).collect();
    out.line(format!("Artifacts: {}", names.join(", ")));
  }
  if let Some(runner) = run["provenance"]["runnerName"].as_str() {
    let browser = run["provenance"]["browserName"]
      .as_str()
      .map_or_default(|name| format!("  Browser: {name}"));
    out.line(format!("Runner: {runner}{browser}"));
  }
}

async fn context(args: OneRun, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let ctx = args
    .remote
    .send(Method::GET, &path(&project, &format!("runs/{}/context", args.id)), None)
    .await?;
  describe_context(&ctx, out);
  Ok(ctx)
}

fn describe_context(ctx: &Value, out: Output) {
  let failures = ctx["consecutiveFailures"].as_u64().unwrap_or(0);
  if failures > 0 {
    let since = ctx["failingSince"]
      .as_str()
      .map_or_default(|at| format!(" (since {at})"));
    out.line(format!("Consecutive failures: {failures}{since}"));
  } else {
    out.line("Consecutive failures: 0");
  }
  if let Some(incident) = ctx["incidentId"].as_str() {
    out.line(format!("Incident: {incident}"));
  }
  if let Some(pass) = ctx["lastPass"].as_object() {
    out.line(format!(
      "Last pass: {} at {} ({} ms)",
      pass.get("id").and_then(Value::as_str).unwrap_or("-"),
      pass.get("startedAt").and_then(Value::as_str).unwrap_or("-"),
      pass.get("durationMs").and_then(Value::as_i64).unwrap_or(0),
    ));
  } else {
    out.line("Last pass: none");
  }
  if let (Some(before), Some(now)) = (ctx["lastPassVersion"].as_i64(), ctx["checkVersion"].as_i64())
    && before != now
  {
    out.line(format!("Check definition changed: version {before} -> {now}"));
  }
  describe_diff(&ctx["diff"], out);
  if let Some(changes) = ctx["valueChanges"].as_array().filter(|list| !list.is_empty()) {
    let names: Vec<&str> = changes.iter().filter_map(|c| c["name"].as_str()).collect();
    out.line(format!("Changed variables: {}", names.join(", ")));
  }
  describe_siblings(&ctx["siblings"], out);
  if let Some(attempts) = ctx["attempts"].as_array().filter(|list| list.len() > 1) {
    out.line(format!("Retry chain: {} attempts", attempts.len()));
  }
}

fn describe_diff(diff: &Value, out: Output) {
  if !diff.is_object() {
    return;
  }
  if let Some(http) = diff["http"].as_object() {
    let mut parts = Vec::new();
    let before = http.get("statusBefore").and_then(Value::as_u64);
    let after = http.get("status").and_then(Value::as_u64);
    if before != after {
      parts.push(format!(
        "status {} -> {}",
        before.map_or_else(|| "-".to_owned(), |s| s.to_string()),
        after.map_or_else(|| "-".to_owned(), |s| s.to_string()),
      ));
    }
    if http.get("bodyChanged") == Some(&Value::Bool(true)) {
      parts.push(format!(
        "body changed ({} -> {} B)",
        http.get("bodyBytesBefore").and_then(Value::as_u64).unwrap_or(0),
        http.get("bodyBytes").and_then(Value::as_u64).unwrap_or(0),
      ));
    }
    let changed_headers = http.get("headersChanged").and_then(Value::as_array).map_or(0, Vec::len);
    if changed_headers > 0 {
      parts.push(format!("{changed_headers} header(s) changed"));
    }
    if !parts.is_empty() {
      out.line(format!("HTTP diff: {}", parts.join(", ")));
    }
  }
  if let Some(requests) = diff["requests"].as_object() {
    let changed = requests.get("changed").and_then(Value::as_array);
    let added = requests.get("added").and_then(Value::as_array).map_or(0, Vec::len);
    let removed = requests.get("removed").and_then(Value::as_array).map_or(0, Vec::len);
    if changed.is_some_and(|c| !c.is_empty()) || added > 0 || removed > 0 {
      out.line(format!(
        "Request diff: {} changed, {added} added, {removed} removed",
        changed.map_or(0, Vec::len),
      ));
      for item in changed.into_iter().flatten().take(10) {
        out.line(format!(
          "  {} ({} -> {})",
          text(&item["request"]),
          item["statusBefore"].as_u64().unwrap_or(0),
          item["status"].as_u64().unwrap_or(0),
        ));
      }
    }
  }
  if let Some(steps) = diff["steps"].as_array() {
    let regressions: Vec<&Value> = steps
      .iter()
      .filter(|step| step["status"] != "passed" || step["statusBefore"].as_str().is_some_and(|b| step["status"] != b))
      .collect();
    if !regressions.is_empty() {
      out.line("Step diff:");
      for step in regressions.into_iter().take(10) {
        let before = step["statusBefore"]
          .as_str()
          .map_or_else(String::new, |s| format!(" (was {s})"));
        out.line(format!(
          "  #{} {} — {}{before} ({} ms)",
          step["index"].as_u64().unwrap_or(0),
          text(&step["title"]),
          text(&step["status"]),
          step["durationMs"].as_u64().unwrap_or(0),
        ));
      }
    }
  }
}

fn describe_siblings(siblings: &Value, out: Output) {
  let rows: Vec<Vec<String>> = siblings
    .as_array()
    .into_iter()
    .flatten()
    .map(|sibling| {
      vec![
        text(&sibling["locationId"]),
        text(&sibling["status"]),
        format!("{} ms", sibling["durationMs"].as_i64().unwrap_or(0)),
        first_line(&sibling["error"]),
        text(&sibling["id"]),
      ]
    })
    .collect();
  if !rows.is_empty() {
    out.line("");
    out.line("Sibling runs at other locations:");
    out.line(table(&["LOCATION", "STATUS", "DURATION", "ERROR", "RUN"], &rows));
  }
}

fn is_failed_entry(entry: &Value) -> bool {
  if let Ok(parsed) = serde_json::from_value::<NetworkEntry>(entry.clone()) {
    return parsed.failed();
  }
  let status = entry["status"].as_u64().unwrap_or(0);
  let url = entry["url"].as_str().unwrap_or_default();
  let unprompted_favicon = status == 404 && url::Url::parse(url).is_ok_and(|u| u.path() == "/favicon.ico");
  (status == 0 || status >= 400) && !unprompted_favicon
}

async fn network(args: NetworkArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let mut log = args
    .remote
    .send(Method::GET, &path(&project, &format!("runs/{}/network", args.id)), None)
    .await?;
  if args.failed_only
    && let Some(entries) = log.get_mut("entries").and_then(Value::as_array_mut)
  {
    entries.retain(is_failed_entry);
  }
  let rows: Vec<Vec<String>> = log["entries"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|entry| {
      let status_code = entry["status"].as_u64().unwrap_or(0);
      let mut status = if status_code == 0 {
        "ERR".to_owned()
      } else {
        status_code.to_string()
      };
      if let Some(failure) = entry["failure"].as_str().filter(|f| !f.is_empty()) {
        let _ = write!(status, " ({failure})");
      }
      let duration = entry["durationMs"]
        .as_f64()
        .map_or_else(|| "-".to_owned(), |ms| format!("{ms:.0} ms"));
      let size = entry["sizeBytes"]
        .as_u64()
        .map_or_else(|| "-".to_owned(), |bytes| format!("{bytes} B"));
      vec![status, text(&entry["method"]), duration, size, text(&entry["url"])]
    })
    .collect();
  if rows.is_empty() {
    out.line(if args.failed_only {
      "No failed network requests."
    } else {
      "No network requests."
    });
  } else {
    out.line(table(&["STATUS", "METHOD", "DURATION", "SIZE", "URL"], &rows));
  }
  Ok(log)
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;
  use serde_json::json;

  use super::*;

  #[test]
  fn parses_runs_subcommands() {
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "runs",
      "list",
      "--project",
      "web",
      "--check",
      "0192a3b4-0000-7000-8000-000000000000",
      "--status",
      "failures",
      "--limit",
      "15",
    ])
    .unwrap();
    let crate::Command::Runs(RunsArgs {
      command: RunsCommand::List(list),
    }) = cli.command
    else {
      panic!("expected runs list");
    };
    assert_eq!(list.check.as_deref(), Some("0192a3b4-0000-7000-8000-000000000000"));
    assert_eq!(list.status.as_deref(), Some("failures"));
    assert_eq!(list.limit, 15);
    assert_eq!(list_query(&list), "limit=15&status=failures");

    for action in ["get", "context"] {
      let parsed = crate::Cli::try_parse_from([
        "ferricheck",
        "runs",
        action,
        "0192a3b4-0000-7000-8000-000000000000",
        "--project",
        "web",
      ]);
      assert!(parsed.is_ok(), "failed to parse runs {action}: {:?}", parsed.err());
    }

    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "runs",
      "network",
      "0192a3b4-0000-7000-8000-000000000000",
      "--project",
      "web",
      "--failed-only",
    ])
    .unwrap();
    let crate::Command::Runs(RunsArgs {
      command: RunsCommand::Network(net),
    }) = cli.command
    else {
      panic!("expected runs network");
    };
    assert!(net.failed_only);
  }

  #[test]
  fn failed_only_matches_network_entry_rules() {
    let entry = |url: &str, status: u16| {
      json!({
        "id": "1",
        "method": "GET",
        "url": url,
        "status": status,
        "mimeType": "",
        "startMs": 0,
        "durationMs": 10.0,
      })
    };
    assert!(!is_failed_entry(&entry("https://example.com/api", 200)));
    assert!(!is_failed_entry(&entry("https://example.com/favicon.ico", 404)));
    assert!(is_failed_entry(&entry("https://example.com/api", 404)));
    assert!(is_failed_entry(&entry("https://example.com/api", 502)));
    assert!(is_failed_entry(&entry("https://example.com/api", 0)));
  }
}
