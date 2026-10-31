//! `ferricheck trigger`: runs checks now, typically every check tagged
//! `smoke` right after a deploy, and with `--wait` fails when any run fails,
//! so a CI job can gate on the result.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::{Idempotency, Remote};

#[derive(Debug, clap::Args)]
pub struct TriggerArgs {
  /// Run the project's checks carrying this tag; repeat it to require
  /// several tags.
  #[arg(long = "tag", value_name = "TAG")]
  tags: Vec<String>,
  /// Also run this check, by id; repeat for more.
  #[arg(long = "check", value_name = "ID")]
  checks: Vec<uuid::Uuid>,
  /// Run every check of the project.
  #[arg(long)]
  all: bool,
  #[command(flatten)]
  project: ProjectArg,
  /// Run only from this location, by slug; repeat for more.
  #[arg(long = "location", value_name = "SLUG")]
  locations: Vec<String>,
  /// Wait for every run and exit non-zero when any fails.
  #[arg(long)]
  wait: bool,
  /// How long `--wait` waits before giving up.
  #[arg(long, value_name = "SECONDS", default_value_t = 600)]
  timeout: u64,
  #[command(flatten)]
  remote: Remote,
  #[command(flatten)]
  idempotency: Idempotency,
}

/// The longest the control plane holds a request open for an answer.
pub const LONG_POLL_SECONDS: u64 = 25;

/// A control plane that answers a long poll at once (one too old to know
/// it) is asked again no sooner than this.
pub const MIN_POLL: Duration = Duration::from_secs(1);

pub async fn run(args: TriggerArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let body = json!({
    "tags": args.tags,
    "checks": args.checks,
    "all": args.all,
    "locations": args.locations,
  });
  let mut batch = args
    .remote
    .send_keyed(
      Method::POST,
      &projects::path(&project, "batches"),
      &body,
      &args.idempotency.key(),
    )
    .await?;
  let id = batch["id"]
    .as_str()
    .context("the control plane returned no batch")?
    .to_owned();
  let total = runs(&batch).len();
  out.line(format!(
    "batch {id} in {project}: {total} {} queued",
    plural(total, "run")
  ));
  if !args.wait {
    return Ok(batch);
  }

  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  let mut shown = HashSet::new();
  loop {
    for run in runs(&batch) {
      let job = run["jobId"].as_str().unwrap_or_default().to_owned();
      if !matches!(run["status"].as_str(), Some("queued" | "running")) && shown.insert(job) {
        out.line(line(run));
      }
    }
    let count = |field: &str| batch[field].as_u64().unwrap_or(0);
    match batch["status"].as_str() {
      Some("passed") => {
        out.line(format!("{} passed", count("passed")));
        return Ok(batch);
      },
      Some("failed") => {
        let message = format!("{} of {total} {} failed", count("failed"), plural(total, "run"));
        return Err(Failure::new("runs_failed", message).with_data(batch).into());
      },
      _ => {},
    }
    let now = tokio::time::Instant::now();
    if now >= deadline {
      let message = format!(
        "gave up after {} seconds with {} of {total} {} unfinished",
        args.timeout,
        count("pending"),
        plural(total, "run")
      );
      return Err(Failure::new("timeout", message).with_data(batch).into());
    }
    let seconds = (deadline - now).as_secs().clamp(1, LONG_POLL_SECONDS);
    batch = args
      .remote
      .send(
        Method::GET,
        &projects::path(&project, &format!("batches/{id}?waitSeconds={seconds}")),
        None,
      )
      .await?;
    if now.elapsed() < MIN_POLL && batch["status"] == "pending" {
      tokio::time::sleep(MIN_POLL).await;
    }
  }
}

fn runs(batch: &Value) -> &[Value] {
  batch["runs"].as_array().map_or(&[], Vec::as_slice)
}

fn plural(n: usize, word: &str) -> String {
  if n == 1 { word.to_owned() } else { format!("{word}s") }
}

/// `failed    Checkout (office) 812 ms: expected 200, got 503 (run 0192...)`
fn line(run: &Value) -> String {
  let status = run["status"].as_str().unwrap_or("unknown");
  let duration = run["durationMs"]
    .as_i64()
    .map(|ms| format!(" {ms} ms"))
    .unwrap_or_default();
  let error = run["error"]
    .as_str()
    .map(|error| format!(": {error}"))
    .unwrap_or_default();
  let id = run["runId"]
    .as_str()
    .filter(|_| !matches!(status, "passed" | "degraded"))
    .map(|id| format!(" (run {id})"))
    .unwrap_or_default();
  format!(
    "{status:<9} {} ({}){duration}{error}{id}",
    run["checkName"].as_str().unwrap_or("?"),
    run["location"].as_str().unwrap_or("?"),
  )
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::line;

  #[test]
  fn lines_say_what_failed_and_where() {
    let passed = json!({ "status": "passed", "checkName": "Home", "location": "office", "durationMs": 120,
                         "runId": "0192a" });
    assert_eq!(line(&passed), "passed    Home (office) 120 ms");
    let failed = json!({ "status": "failed", "checkName": "Checkout", "location": "eu", "durationMs": 812,
                         "error": "expected 200, got 503", "runId": "0192b" });
    assert_eq!(
      line(&failed),
      "failed    Checkout (eu) 812 ms: expected 200, got 503 (run 0192b)"
    );
    let cancelled = json!({ "status": "cancelled", "checkName": "Login", "location": "office",
                            "error": "No runner took it" });
    assert_eq!(line(&cancelled), "cancelled Login (office): No runner took it");
  }
}
