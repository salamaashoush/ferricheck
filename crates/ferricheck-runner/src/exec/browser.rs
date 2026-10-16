//! Browser checks run as `ferridriver test` in a child process: a crashed
//! or hung browser takes down one run, never the runner, and the child's
//! environment holds only the secrets this job was given.
//!
//! The child can reach any address the runner's network allows, so a
//! public runner must sit in a network that cannot reach anything private.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use ferricheck_core::protocol::{RunDetail, TestOutcome};
use ferricheck_core::{BrowserConfig, BrowserName, RunStatus};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// Time for the browser to start and the report to be written, beyond the
/// check's own timeout.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
const MAX_LOG: usize = 64 * 1024;

#[must_use]
pub fn job_dir(ctx: &Context, job: Uuid) -> PathBuf {
  ctx.work_dir.join(job.to_string())
}

/// The run's ferridriver config. The script's realm reads only its own
/// directory, writes only its output, and sees exactly the secrets the job
/// carries in `process.env`; ferridriver also redacts those from what it
/// records.
fn config_toml(browser: BrowserName, timeout: Duration, secrets: &Secrets) -> String {
  let names = secrets
    .vars()
    .iter()
    .map(|var| format!("{:?}", var.name))
    .collect::<Vec<_>>()
    .join(", ");
  format!(
    r#"[test]
testMatch = ["check.test.ts"]
outputDir = "out"
trace = "retain-on-failure"
screenshot = "only-on-failure"
timeout = {timeout}
workers = 1
retries = 0

[test.browser]
headless = true
browser = "{browser}"

[scripting]
allowEnv = [{names}]

[scripting.permissions]
read = ["."]
write = ["./out"]
net = true
sys = false

[secrets]
env = [{names}]
"#,
    timeout = timeout.as_millis(),
    browser = browser.as_str(),
  )
}

pub(crate) fn command(ctx: &Context, dir: &Path, secrets: &Secrets) -> Command {
  let mut command = Command::new(&ctx.ferridriver);
  command
    .current_dir(dir)
    .env_clear()
    .env("NO_COLOR", "1")
    .env("FERRIDRIVER_NO_INHERIT", "1")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
  // What the browser itself needs to start; nothing else of the runner's.
  for key in [
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "XDG_CACHE_HOME",
    "PLAYWRIGHT_BROWSERS_PATH",
    "DISPLAY",
  ] {
    if let Some(value) = std::env::var_os(key) {
      command.env(key, value);
    }
  }
  for var in secrets.vars() {
    command.env(&var.name, &var.value);
  }
  command
}

pub(crate) struct Finished {
  pub(crate) success: bool,
  pub(crate) stdout: String,
  pub(crate) stderr: String,
}

pub(crate) async fn run_child(mut command: Command, limit: Duration, max_stdout: usize) -> Result<Finished, String> {
  let mut child = command
    .spawn()
    .map_err(|e| format!("could not start ferridriver: {e}"))?;
  let mut stdout = child.stdout.take().ok_or("no stdout")?;
  let mut stderr = child.stderr.take().ok_or("no stderr")?;
  let read = async {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (a, b) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
    a.and(b).map(|_| (out, err))
  };
  let waited = tokio::time::timeout(limit, async {
    let (output, status) = tokio::join!(read, child.wait());
    (output, status)
  })
  .await;
  match waited {
    Ok((Ok((out, err)), Ok(status))) => Ok(Finished {
      success: status.success(),
      stdout: tail(&String::from_utf8_lossy(&out), max_stdout),
      stderr: tail(&String::from_utf8_lossy(&err), MAX_LOG),
    }),
    Ok((Err(error), _) | (_, Err(error))) => Err(format!("ferridriver I/O failed: {error}")),
    Err(_) => {
      let _ = child.kill().await;
      Err(format!("the browser check did not finish within {} s", limit.as_secs()))
    },
  }
}

pub async fn run(config: &BrowserConfig, secrets: &Secrets, timeout: Duration, ctx: &Context, job: Uuid) -> Outcome {
  let started = Instant::now();
  let dir = job_dir(ctx, job);
  if let Err(error) = prepare(&dir, &config.script, &config_toml(config.browser, timeout, secrets)).await {
    return Outcome::error(elapsed_ms(started), format!("could not prepare the run: {error}"));
  }
  let mut command = command(ctx, &dir, secrets);
  command.args([
    "test",
    "--no-inherit",
    "-c",
    "ferridriver.toml",
    "--reporter",
    "json",
    "--headless",
  ]);
  let finished = match run_child(command, timeout + STARTUP_GRACE, MAX_LOG).await {
    Ok(finished) => finished,
    Err(error) => return Outcome::error(elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  let log = secrets.redact(&format!("{}{}", finished.stdout, finished.stderr));

  let report = match tokio::fs::read(dir.join("out").join("results.json")).await {
    Ok(bytes) => serde_json::from_slice::<Report>(&bytes).map_err(|e| e.to_string()),
    Err(error) => Err(error.to_string()),
  };
  let Ok(report) = report else {
    let reason = if finished.success {
      "ferridriver wrote no report"
    } else {
      "the script could not run"
    };
    let mut outcome = Outcome::error(duration, format!("{reason}\n{}", first_lines(&log, 20)));
    outcome.detail.log = Some(log);
    return outcome;
  };

  let mut tests = Vec::new();
  let mut console = Vec::new();
  for suite in &report.suites {
    collect(suite, "", secrets, &mut tests, &mut console);
  }
  let failure = tests.iter().find(|t| t.status != "passed" && t.status != "skipped");
  let (status, error) = match (tests.is_empty(), failure, report.errors.first()) {
    (_, _, Some(top)) => (RunStatus::Error, Some(secrets.redact(&top.message))),
    (true, _, None) => (RunStatus::Error, Some("the script defines no tests".to_owned())),
    (false, Some(test), None) => (
      RunStatus::Failed,
      Some(format!("{}: {}", test.title, test.error.as_deref().unwrap_or("failed"))),
    ),
    (false, None, None) => (RunStatus::Passed, None),
  };
  let files = artifacts(&dir.join("out")).await;
  Outcome {
    status,
    duration_ms: duration,
    error,
    detail: RunDetail {
      tests,
      console,
      log: Some(log),
      ..RunDetail::default()
    },
    files,
  }
}

async fn prepare(dir: &Path, script: &str, config: &str) -> std::io::Result<()> {
  tokio::fs::create_dir_all(dir).await?;
  tokio::fs::write(dir.join("check.test.ts"), script).await?;
  tokio::fs::write(dir.join("ferridriver.toml"), config).await
}

#[derive(Deserialize)]
struct Report {
  #[serde(default)]
  suites: Vec<Suite>,
  #[serde(default)]
  errors: Vec<ReportError>,
}

#[derive(Deserialize)]
struct Suite {
  title: String,
  #[serde(default)]
  suites: Vec<Suite>,
  #[serde(default)]
  specs: Vec<Spec>,
}

#[derive(Deserialize)]
struct Spec {
  title: String,
  #[serde(default)]
  tests: Vec<SpecTest>,
}

#[derive(Deserialize)]
struct SpecTest {
  #[serde(default)]
  results: Vec<SpecResult>,
}

#[derive(Deserialize)]
struct SpecResult {
  status: String,
  #[serde(default)]
  duration: u64,
  error: Option<ReportError>,
  #[serde(default)]
  stdout: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct ReportError {
  #[serde(default)]
  message: String,
}

fn collect(suite: &Suite, prefix: &str, secrets: &Secrets, tests: &mut Vec<TestOutcome>, console: &mut Vec<String>) {
  // The top suite is the file name, which says nothing to the user.
  let is_file = Path::new(&suite.title)
    .extension()
    .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"));
  let path = if prefix.is_empty() && is_file {
    String::new()
  } else {
    join(prefix, &suite.title)
  };
  for spec in &suite.specs {
    for test in &spec.tests {
      let Some(result) = test.results.last() else { continue };
      for line in &result.stdout {
        if let Some(text) = line["text"].as_str().or_else(|| line.as_str()) {
          console.push(secrets.redact(text.trim_end()));
        }
      }
      tests.push(TestOutcome {
        title: join(&path, &spec.title),
        status: result.status.clone(),
        duration_ms: u32::try_from(result.duration).unwrap_or(u32::MAX),
        error: result.error.as_ref().map(|e| secrets.redact(&e.message)),
      });
    }
  }
  for child in &suite.suites {
    collect(child, &path, secrets, tests, console);
  }
}

fn join(prefix: &str, title: &str) -> String {
  if prefix.is_empty() {
    title.to_owned()
  } else {
    format!("{prefix} › {title}")
  }
}

/// Traces, screenshots and videos, renamed to flat names the control plane
/// accepts.
async fn artifacts(out: &Path) -> Vec<LocalFile> {
  let mut files = Vec::new();
  let mut pending = vec![out.to_path_buf()];
  let mut counts = [0_u32; 3];
  while let Some(dir) = pending.pop() {
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
      continue;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
      let path = entry.path();
      if entry.file_type().await.is_ok_and(|t| t.is_dir()) {
        pending.push(path);
        continue;
      }
      let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
      let (slot, stem, ext, content_type) = match extension.as_deref() {
        Some("zip") => (0, "trace", "zip", "application/zip"),
        Some("png") => (1, "screenshot", "png", "image/png"),
        Some("webm") => (2, "video", "webm", "video/webm"),
        _ => continue,
      };
      counts[slot] += 1;
      files.push(LocalFile {
        name: format!("{stem}-{}.{ext}", counts[slot]),
        path,
        content_type,
      });
    }
  }
  files.sort_by(|a, b| a.name.cmp(&b.name));
  files
}

const EXPLORE: &str = r"
const browser = await BROWSER().launch({ headless: true });
const page = await browser.newPage();
await page.goto(args[0], { waitUntil: 'load' });
const snapshot = await page.locator('body').ariaSnapshot();
const result = { title: await page.title(), url: page.url(), snapshot };
await browser.close();
return result;
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: serde_json::Value,
  #[serde(default)]
  error: serde_json::Value,
}

/// Opens `url` and reports its title and accessibility snapshot, which is
/// what the AI author writes a check from.
pub async fn explore(url: &str, browser: BrowserName, ctx: &Context, job: Uuid) -> Outcome {
  let started = Instant::now();
  if let Err(error) = allowed_target(url, ctx).await {
    return Outcome::failed(0, error, RunDetail::default());
  }
  let dir = job_dir(ctx, job);
  let script = EXPLORE.replace("BROWSER", browser.as_str());
  if let Err(error) = async {
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join("explore.js"), script).await
  }
  .await
  {
    return Outcome::error(0, format!("could not prepare the run: {error}"));
  }
  let mut command = command(ctx, &dir, &Secrets::default());
  command.args(["run", "--no-inherit", "--json", "explore.js", "--", url]);
  let finished = match run_child(command, Duration::from_secs(60), MAX_LOG).await {
    Ok(finished) => finished,
    Err(error) => return Outcome::error(elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  match serde_json::from_str::<RunOutput>(&finished.stdout) {
    Ok(output) if output.status == "ok" => {
      let snapshot = format!(
        "Title: {}\nURL: {}\n\n{}",
        output.value["title"].as_str().unwrap_or(""),
        output.value["url"].as_str().unwrap_or(url),
        output.value["snapshot"].as_str().unwrap_or("")
      );
      Outcome::passed(
        duration,
        RunDetail {
          snapshot: Some(snapshot),
          ..RunDetail::default()
        },
      )
    },
    Ok(output) => Outcome::failed(
      duration,
      format!("could not open the page: {}", output.error),
      RunDetail::default(),
    ),
    Err(_) => Outcome::error(
      duration,
      format!("ferridriver run failed:\n{}", first_lines(&finished.stderr, 20)),
    ),
  }
}

pub(crate) async fn allowed_target(url: &str, ctx: &Context) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
  let host = parsed
    .host_str()
    .ok_or("URL has no host")?
    .trim_matches(['[', ']'])
    .to_owned();
  let port = parsed.port_or_known_default().unwrap_or(443);
  let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
    .await
    .map_err(|e| format!("DNS lookup failed for {host}: {e}"))?
    .collect();
  if addresses.iter().any(|addr| ctx.policy.allows(addr.ip())) {
    Ok(())
  } else {
    Err(format!("{host} resolves only to addresses this runner may not reach"))
  }
}

fn tail(text: &str, max: usize) -> String {
  if text.len() <= max {
    return text.to_owned();
  }
  let mut start = text.len() - max;
  while !text.is_char_boundary(start) {
    start += 1;
  }
  format!("…{}", &text[start..])
}

pub(crate) fn first_lines(text: &str, lines: usize) -> String {
  text
    .lines()
    .filter(|line| !line.trim().is_empty())
    .take(lines)
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_a_playwright_json_report() {
    let report: Report = serde_json::from_value(serde_json::json!({
      "suites": [{
        "title": "check.test.ts",
        "specs": [
          { "title": "home loads", "tests": [{ "results": [{ "status": "passed", "duration": 120, "stdout": [{ "text": "hello s3cr3t-value\n" }] }] }] },
        ],
        "suites": [{
          "title": "checkout",
          "specs": [{ "title": "pays", "tests": [{ "results": [{ "status": "failed", "duration": 900, "error": { "message": "boom" } }] }] }]
        }]
      }],
      "errors": []
    }))
    .unwrap();
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "T".into(),
      value: "s3cr3t-value".into(),
    }]);
    let (mut tests, mut console) = (Vec::new(), Vec::new());
    collect(&report.suites[0], "", &secrets, &mut tests, &mut console);
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0].title, "home loads");
    assert_eq!(tests[1].title, "checkout › pays");
    assert_eq!(tests[1].error.as_deref(), Some("boom"));
    assert_eq!(console, vec!["hello [T]"]);
  }

  #[test]
  fn tails_on_char_boundaries() {
    assert_eq!(tail("héllo", 3), "…llo");
    assert_eq!(tail("abc", 10), "abc");
  }
}
