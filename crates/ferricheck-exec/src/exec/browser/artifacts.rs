//! Trace loading, evidence assembly, HAR/trace/screenshot retention, network
//! log serialization, and script metric budget evaluation.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use ferricheck_core::browser::{BrowserFileKind, JobFile};
use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::check_api::{self, ScriptMetric, ScriptNote};
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{ArtifactKind, TestOutcome};
use ferricheck_core::suite::{ForwardedEvent, Listing, TestKey};
use ferricheck_core::{BrowserConfig, RunStatus, ScriptStyle};
use ferridriver_trace::model::{TraceModel, TraceSource};
use rustc_hash::{FxBuildHasher, FxHashMap};
use uuid::Uuid;

use super::config::{
  CONTEXT_EXTENSION, FERRIDRIVER_CONFIG, RECORDED_HAR, REPLAY, STORAGE_STATE, TLS_CA_BUNDLE, TLS_CLIENT_CERT,
  TLS_CLIENT_KEY, WEB_BOT_AUTH_KEY, bot_auth_is_https, bot_auth_key_material, create_secrets_dir, write_secret_file,
};
use super::{CONSOLE_IN_ROW, job_dir};
use crate::exec::evidence::{self, TestTrace};
use crate::exec::files::JobFiles;
use crate::exec::stream::{self, Attachment};
use crate::exec::{Context, LocalFile, Outcome, Owner};
use crate::secrets::Secrets;

/// One test's trace as the run uses it.
struct View<'a> {
  test: &'a Collected,
  model: &'a TraceModel,
  /// The kept trace's artifact name, for frames to point into.
  artifact: Option<String>,
  offset_ms: f64,
  snapshot: Option<String>,
}

/// Reads every test's trace into the run's evidence, keeps what the
/// directive says to keep, each file for the test attempt it came from,
/// and writes the network log beside the run.
pub(super) async fn assemble(
  outcome: &mut Outcome,
  collected: &[Collected],
  style: ScriptStyle,
  capture: CaptureDirective,
  secrets: &Secrets,
  out: &Path,
) {
  let failed = outcome.status != RunStatus::Passed;
  let traces = load_traces(collected).await;
  let views = keep_traces(
    collected,
    &traces,
    capture.trace.keeps(failed),
    secrets,
    out,
    &mut outcome.files,
  )
  .await;
  let test_traces: Vec<TestTrace<'_>> = views
    .iter()
    .map(|view| TestTrace {
      title: &view.test.outcome.title,
      model: view.model,
      artifact: view.artifact.as_deref(),
      offset_ms: view.offset_ms,
      error: view.test.error.as_deref(),
      page_snapshot: view.snapshot.as_deref(),
      plain: style == ScriptStyle::Script,
    })
    .collect();
  let evidence = evidence::read(&test_traces, secrets);

  if let Some(failing) = views.iter().find(|view| view.test.outcome.status != "passed") {
    let message = failing.test.error.clone().unwrap_or_default();
    let snapshot = views.iter().find_map(|view| view.snapshot.as_deref());
    let verdict = evidence::verdict(&evidence.steps, &message, snapshot, secrets);
    if !evidence.steps.is_empty() {
      outcome.error = Some(verdict.summary.clone());
    }
    outcome.detail.verdict = Some(verdict);
  }

  if capture.video.keeps(failed) {
    keep_each(collected, &["video"], Kept::Video, &mut outcome.files);
  }
  let photographed =
    capture.screenshot.keeps(failed) && keep_each(collected, SCREENSHOTS, Kept::Screenshot, &mut outcome.files) > 0;
  if capture.har.keeps(failed) {
    keep_hars(collected, secrets, out, &mut outcome.files).await;
  }
  if failed && evidence.frames.is_empty() && !photographed && capture.screenshot != Keep::Never {
    if let Some(shot) = last_frame(collected, &traces, out).await {
      outcome.files.push(shot);
    }
    outcome.detail.capture_note =
      Some("The trace of this run was not kept, so only its last screenshot is.".to_owned());
  }

  let mut console = script_console(collected);
  console.extend(evidence.console);
  let mut network_log = NetworkLog {
    entries: evidence.network,
    console,
    frames: evidence.frames,
  };
  if let Some(file) = write_network_log(out, &network_log).await {
    outcome.files.push(file);
  }
  network_log.console.truncate(CONSOLE_IN_ROW);
  outcome.detail.console = network_log.console;
  (outcome.detail.metrics, outcome.detail.notes) = recorded(collected, secrets);
  outcome.detail.steps = evidence.steps;
  outcome.detail.page_errors = evidence.page_errors;
  outcome.detail.counts = Some(evidence.counts);
}

/// Every budget the recorded metrics break, or name and nobody recorded,
/// in one sentence each.
pub(super) fn over_budget(budgets: &[ferricheck_core::MetricBudget], metrics: &[ScriptMetric]) -> Option<String> {
  let breaches: Vec<String> = budgets
    .iter()
    .flat_map(|budget| {
      let recorded: Vec<&ScriptMetric> = metrics.iter().filter(|m| m.name == budget.name).collect();
      if recorded.is_empty() {
        return vec![format!(
          "check.metric(\"{}\") was not recorded, and a budget names it",
          budget.name
        )];
      }
      recorded
        .into_iter()
        .filter_map(|metric| {
          let breach = budget.breach(metric.value, metric.unit.as_deref())?;
          Some(match &metric.test {
            Some(test) => format!("{test}: {breach}"),
            None => breach,
          })
        })
        .collect()
    })
    .collect();
  (!breaches.is_empty()).then(|| breaches.join("; "))
}

/// What the tests recorded through the check API, each named by its test
/// when the run has several. Names and values were redacted with the rest
/// of the event, but as JSON inside a string, whose escapes can hide a
/// secret from that pass, so they are redacted again once parsed.
fn recorded(collected: &[Collected], secrets: &Secrets) -> (Vec<ScriptMetric>, Vec<ScriptNote>) {
  let several = collected.len() > 1;
  let (mut metrics, mut notes) = (Vec::new(), Vec::new());
  for test in collected {
    let title = several.then_some(test.outcome.title.as_str());
    let (test_metrics, test_notes) = check_api::recorded(&test.annotations, title);
    metrics.extend(test_metrics.into_iter().map(|metric| ScriptMetric {
      name: secrets.redact(&metric.name),
      unit: metric.unit.map(|unit| secrets.redact(&unit)),
      ..metric
    }));
    notes.extend(test_notes.into_iter().map(|note| ScriptNote {
      name: secrets.redact(&note.name),
      value: secrets.redact(&note.value),
      ..note
    }));
  }
  (metrics, notes)
}

/// ferridriver's attachment names for the screenshot it takes as a test ends:
/// `screenshot-on-failure` when a test fails, and `screenshot` when a passing
/// test captures under `screenshot: "on"` (ferridriver 0.9+).
const SCREENSHOTS: &[&str] = &["screenshot-on-failure", "screenshot"];

/// What [`keep_each`] keeps of a test's attachments.
#[derive(Clone, Copy)]
enum Kept {
  Video,
  Screenshot,
}

impl Kept {
  const fn stem(self) -> &'static str {
    match self {
      Self::Video => "video",
      Self::Screenshot => "screenshot",
    }
  }

  const fn default_ext(self) -> &'static str {
    match self {
      Self::Video => "webm",
      Self::Screenshot => "png",
    }
  }

  fn content_type(self, ext: &str) -> &'static str {
    match (self, ext) {
      (Self::Video, "mp4") => "video/mp4",
      (Self::Video, _) => "video/webm",
      (Self::Screenshot, "jpeg" | "jpg") => "image/jpeg",
      (Self::Screenshot, _) => "image/png",
    }
  }

  const fn kind(self) -> ArtifactKind {
    match self {
      Self::Video => ArtifactKind::Video,
      Self::Screenshot => ArtifactKind::Screenshot,
    }
  }
}

/// Each test's first attachment matching any name in `attachments`, named
/// `video.webm` when only one test has one and `video-2.webm` among several,
/// for the attempt it came from. Returns how many it kept.
fn keep_each(collected: &[Collected], attachments: &[&str], kept: Kept, files: &mut Vec<LocalFile>) -> usize {
  let found: Vec<(usize, &Collected, &Attachment)> = collected
    .iter()
    .enumerate()
    .filter_map(|(index, test)| {
      attachments
        .iter()
        .find_map(|name| test.attachment(name))
        .map(|file| (index, test, file))
    })
    .collect();
  let several = found.len() > 1;
  for (index, test, file) in &found {
    let ext = file
      .path
      .extension()
      .and_then(|e| e.to_str())
      .map_or_else(|| kept.default_ext().to_owned(), str::to_ascii_lowercase);
    files.push(LocalFile {
      name: if several {
        format!("{}-{}.{ext}", kept.stem(), index + 1)
      } else {
        format!("{}.{ext}", kept.stem())
      },
      path: file.path.clone(),
      content_type: kept.content_type(&ext),
      kind: kept.kind(),
      owner: Some(test.owner(Some(file))),
    });
  }
  found.len()
}

/// Each test's recorded HAR archive, with the job's secrets and every
/// credential header and cookie taken out of every request and response it
/// holds. An archive that is not JSON cannot be checked, and is not kept.
async fn keep_hars(collected: &[Collected], secrets: &Secrets, out: &Path, files: &mut Vec<LocalFile>) {
  let mut archives = Vec::new();
  for (index, test) in collected.iter().enumerate() {
    let Some(dir) = test.attachments.iter().find_map(|a| a.path.parent()) else {
      continue;
    };
    if let Ok(text) = tokio::fs::read_to_string(dir.join(RECORDED_HAR)).await {
      archives.push((index, test, text));
    }
  }
  let several = archives.len() > 1;
  let jobs = archives.into_iter().map(|(index, test, text)| {
    let name = if several {
      format!("network-{}.har", index + 1)
    } else {
      "network.har".to_owned()
    };
    let target = out.join(&name);
    let secrets = secrets.clone();
    let owner = test.owner(None);
    async move {
      let wrote = tokio::task::spawn_blocking(move || -> Option<()> {
        let mut har: serde_json::Value = serde_json::from_str(&text).ok()?;
        ferridriver_trace::redact::redact_har(&mut har, secrets.redactor());
        let file = std::fs::File::create(&target).ok()?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, &har).ok()?;
        writer.flush().ok()?;
        Some(())
      })
      .await
      .ok()
      .flatten()
      .is_some();
      if wrote {
        Some(LocalFile {
          name: name.clone(),
          path: out.join(&name),
          content_type: "application/json",
          kind: ArtifactKind::Har,
          owner: Some(owner),
        })
      } else {
        tracing::warn!(file = name, "a recorded HAR archive is not JSON; not keeping it");
        None
      }
    }
  });
  for file in futures::future::join_all(jobs).await.into_iter().flatten() {
    files.push(file);
  }
}

/// Every test with a readable trace, its kept copy when `keep`, and where
/// it started relative to the first test. Rewriting zips and reading page
/// snapshots run concurrently off the async worker threads.
async fn keep_traces<'a>(
  collected: &'a [Collected],
  traces: &'a [(PathBuf, Option<TraceModel>)],
  keep: bool,
  secrets: &Secrets,
  out: &Path,
  files: &mut Vec<LocalFile>,
) -> Vec<View<'a>> {
  let first = collected.iter().filter_map(|test| test.started_at).min();
  let several = traces.iter().filter(|(_, model)| model.is_some()).count() > 1;
  let jobs = collected
    .iter()
    .zip(traces)
    .enumerate()
    .map(|(index, (test, (_, model)))| {
      let name = if several {
        format!("trace-{}.zip", index + 1)
      } else {
        "trace.zip".to_owned()
      };
      let trace_source = keep.then(|| test.attachment("trace")).flatten();
      let target = out.join(&name);
      let rewrite_secrets = secrets.clone();
      let snapshot_secrets = secrets.clone();
      let snapshot_path = test.attachment("error-context").map(|a| a.path.clone());
      async move {
        let model = model.as_ref()?;
        let rewrite = async {
          let source = trace_source?;
          let src_path = source.path.clone();
          let dst_path = target.clone();
          let ok = tokio::task::spawn_blocking(move || stream::rewrite_trace(&src_path, &dst_path, &rewrite_secrets))
            .await
            .unwrap_or(false);
          ok.then(|| LocalFile {
            name: name.clone(),
            path: target,
            content_type: "application/zip",
            kind: ArtifactKind::Trace,
            owner: Some(test.owner(Some(source))),
          })
        };
        let snapshot = async {
          let path = snapshot_path?;
          let markdown = tokio::fs::read_to_string(path).await.ok()?;
          extract_page_snapshot(&markdown, &snapshot_secrets)
        };
        let (kept_file, snapshot) = tokio::join!(rewrite, snapshot);
        let offset = match (first, test.started_at) {
          (Some(first), Some(this)) => i32::try_from((this - first).num_milliseconds()).unwrap_or(0),
          _ => 0,
        };
        let artifact = kept_file.is_some().then_some(name);
        Some((
          View {
            test,
            model,
            artifact,
            offset_ms: f64::from(offset),
            snapshot,
          },
          kept_file,
        ))
      }
    });
  let mut views = Vec::new();
  for (view, kept_file) in futures::future::join_all(jobs).await.into_iter().flatten() {
    if let Some(file) = kept_file {
      files.push(file);
    }
    views.push(view);
  }
  views
}

/// Extracts the YAML accessibility snapshot from an `error-context` markdown
/// attachment with the job's secrets redacted.
fn extract_page_snapshot(markdown: &str, secrets: &Secrets) -> Option<String> {
  let (_, rest) = markdown.split_once("# Page snapshot")?;
  let (_, rest) = rest.split_once("```yaml\n")?;
  let (snapshot, _) = rest.split_once("```")?;
  Some(secrets.redact(snapshot.trim_end()))
}

/// What the check's own script printed, as console lines.
fn script_console(collected: &[Collected]) -> Vec<ConsoleEntry> {
  collected
    .iter()
    .flat_map(|test| test.stdout.iter())
    .map(|text| ConsoleEntry {
      at_ms: None,
      source: ConsoleSource::Script,
      level: "log".to_owned(),
      text: text.clone(),
      location: None,
    })
    .collect()
}

#[expect(
  clippy::too_many_arguments,
  reason = "artifact collection takes each distinct check output and upload context explicitly"
)]
pub(super) async fn prepare(
  ctx: &Context,
  job: Uuid,
  secrets_dir: &Path,
  check: &BrowserConfig,
  secrets: &Secrets,
  config: &str,
  extension: &str,
  files: &[JobFile],
) -> std::io::Result<JobFiles> {
  let dir = &job_dir(ctx, job);
  tokio::fs::create_dir_all(dir).await?;
  let script = if check.style == ScriptStyle::Bdd {
    std::borrow::Cow::Owned(secrets.render(&check.script))
  } else {
    std::borrow::Cow::Borrowed(check.script.as_str())
  };
  tokio::fs::write(dir.join(check.style.file_name()), script.as_bytes()).await?;
  tokio::fs::write(dir.join(CONTEXT_EXTENSION), extension).await?;
  for file in files {
    let name = match file.kind {
      BrowserFileKind::StorageState => STORAGE_STATE,
      BrowserFileKind::Har => REPLAY,
    };
    tokio::fs::write(dir.join(name), &file.content).await?;
  }
  let has_tls_ca = check.tls.ca_bundle.is_some();
  let has_client_cert = check.tls.client_cert.is_some() && check.tls.client_key.is_some();
  let has_bot_auth = ctx.bot_auth.as_ref().is_some_and(bot_auth_is_https);
  if has_tls_ca || has_client_cert || has_bot_auth {
    create_secrets_dir(secrets_dir).await?;
  }
  if let Some(ca_bundle) = &check.tls.ca_bundle {
    let rendered = secrets.render(ca_bundle);
    write_secret_file(&secrets_dir.join(TLS_CA_BUNDLE), rendered.as_bytes()).await?;
  }
  if let (Some(cert), Some(key)) = (&check.tls.client_cert, &check.tls.client_key) {
    let rendered_cert = secrets.render(cert);
    let rendered_key = secrets.render(key);
    write_secret_file(&secrets_dir.join(TLS_CLIENT_CERT), rendered_cert.as_bytes()).await?;
    write_secret_file(&secrets_dir.join(TLS_CLIENT_KEY), rendered_key.as_bytes()).await?;
  }
  if let Some(bot_auth) = ctx.bot_auth.as_ref().filter(|cfg| bot_auth_is_https(cfg)) {
    let key_material = bot_auth_key_material(bot_auth);
    write_secret_file(&secrets_dir.join(WEB_BOT_AUTH_KEY), key_material.as_bytes()).await?;
  }
  tokio::fs::write(dir.join(FERRIDRIVER_CONFIG), config).await?;
  JobFiles::for_ctx(ctx, job, dir).await
}

async fn load_traces(tests: &[Collected]) -> Vec<(PathBuf, Option<TraceModel>)> {
  let jobs = tests.iter().map(|test| {
    let path = test.attachment("trace").map(|trace| trace.path.clone());
    async move {
      let Some(path) = path else {
        return (PathBuf::new(), None);
      };
      let read = path.clone();
      let model = tokio::task::spawn_blocking(move || TraceModel::load(&TraceSource::open(&read)?))
        .await
        .ok()
        .and_then(|model| model.map_err(|e| tracing::warn!(error = e, "unreadable trace")).ok());
      (path, model)
    }
  });
  futures::future::join_all(jobs).await
}

/// The last frame the browser painted, as the failure's screenshot when the
/// trace itself is not kept.
async fn last_frame(tests: &[Collected], traces: &[(PathBuf, Option<TraceModel>)], out: &Path) -> Option<LocalFile> {
  let ((path, model), test) = traces
    .iter()
    .zip(tests)
    .find(|(_, test)| test.outcome.status != "passed")?;
  let frame = model
    .as_ref()?
    .contexts
    .iter()
    .flat_map(|c| c.screencast_frames.iter())
    .max_by(|a, b| a.timestamp.total_cmp(&b.timestamp))?
    .entry
    .clone();
  let source = path.clone();
  let bytes = tokio::task::spawn_blocking(move || TraceSource::open(&source).and_then(|s| s.read(&frame)))
    .await
    .ok()?
    .ok()??;
  let target = out.join("screenshot.jpeg");
  tokio::fs::write(&target, bytes).await.ok()?;
  Some(LocalFile {
    name: "screenshot.jpeg".to_owned(),
    path: target,
    content_type: "image/jpeg",
    kind: ArtifactKind::Screenshot,
    owner: Some(test.owner(None)),
  })
}

async fn write_network_log(out: &Path, log: &NetworkLog) -> Option<LocalFile> {
  let path = out.join(NETWORK_LOG);
  let json = serde_json::to_vec(log).ok()?;
  let target = path.clone();
  let ok = tokio::task::spawn_blocking(move || -> Option<()> {
    let file = std::fs::File::create(&target).ok()?;
    let mut encoder = flate2::write::GzEncoder::new(std::io::BufWriter::new(file), flate2::Compression::default());
    encoder.write_all(&json).ok()?;
    encoder.flush().ok()?;
    encoder.finish().ok()?;
    Some(())
  })
  .await
  .ok()
  .flatten()
  .is_some();
  ok.then_some(LocalFile {
    name: NETWORK_LOG.to_owned(),
    path,
    content_type: "application/gzip",
    kind: ArtifactKind::Detail,
    owner: None,
  })
}

/// One test's attempt, as the run uses it.
pub(super) struct Collected {
  /// Its finished event's index in the run's results.
  event: usize,
  pub(super) outcome: TestOutcome,
  /// The full error: the outcome's carries the same text, kept here
  /// unflattened for the trace's failing step.
  error: Option<String>,
  pub(super) stdout: Vec<String>,
  pub(super) started_at: Option<chrono::DateTime<chrono::Utc>>,
  attachments: Vec<Attachment>,
  /// What the script recorded through the check API, among the rest.
  annotations: Vec<serde_json::Value>,
}

impl Collected {
  pub(super) fn attachment(&self, name: &str) -> Option<&Attachment> {
    self.attachments.iter().find(|attachment| attachment.name == name)
  }

  pub(super) fn owner(&self, attachment: Option<&Attachment>) -> Owner {
    Owner {
      event: self.event,
      attachment: attachment.map(|attachment| attachment.index),
    }
  }
}

/// Each finished attempt as the run uses it, titled by its listed title
/// path without the file, which says nothing to the user. The events are
/// already redacted.
pub(super) fn collect(listing: &Listing, finished: &[ForwardedEvent]) -> Vec<Collected> {
  let mut by_id = FxHashMap::with_capacity_and_hasher(listing.tests.len(), FxBuildHasher);
  for test in &listing.tests {
    by_id.insert(test.stable_id.as_str(), test);
  }
  finished
    .iter()
    .enumerate()
    .map(|(event, finished)| {
      let outcome = &finished.event["outcome"];
      let listed = finished.stable_id.as_deref().and_then(|id| by_id.get(id).copied());
      let titles: Vec<String> = listed
        .map(|test| test.title_path.iter().skip(1).cloned().collect())
        .or_else(|| TestKey::of_event(&outcome["test_id"], "").map(|key| key.titles))
        .unwrap_or_default();
      // A check on several browsers runs each test once per browser.
      let title = match listed.map(|test| test.project.as_str()).filter(|p| !p.is_empty()) {
        Some(browser) => format!("[{browser}] {}", titles.join(" › ")),
        None => titles.join(" › "),
      };
      let error = outcome["error"]["message"].as_str().map(str::to_owned);
      Collected {
        event,
        outcome: TestOutcome {
          title,
          status: outcome["status"].as_str().unwrap_or("failed").to_owned(),
          duration_ms: outcome["duration_ms"]
            .as_u64()
            .map_or(0, |ms| u32::try_from(ms).unwrap_or(u32::MAX)),
          error: error.clone(),
        },
        error,
        annotations: outcome["annotations"].as_array().cloned().unwrap_or_default(),
        stdout: outcome["stdout"]
          .as_str()
          .unwrap_or_default()
          .lines()
          .map(str::trim_end)
          .filter(|line| !line.is_empty())
          .map(str::to_owned)
          .collect(),
        started_at: outcome["start_time_ms"]
          .as_i64()
          .filter(|ms| *ms > 0)
          .and_then(chrono::DateTime::from_timestamp_millis),
        attachments: stream::attachments(outcome),
      }
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::protocol::EnvVar;

  #[test]
  fn error_context_page_snapshot_heading_is_redacted() {
    let secrets = Secrets::new(vec![EnvVar {
      name: "SESSION_TOKEN".into(),
      value: "tok-super-secret".into(),
      secret: true,
    }]);
    let markdown = "# Page snapshot\n```yaml\n- main:\n  - heading \"Account tok-super-secret\" [level=1]\n```\n";
    let snapshot = extract_page_snapshot(markdown, &secrets).unwrap();
    assert!(!snapshot.contains("tok-super-secret"), "{snapshot}");
    let verdict = evidence::verdict(&[], "failed", Some(&snapshot), &secrets);
    assert_eq!(
      verdict.observed.as_deref(),
      Some("Account <secret>SESSION_TOKEN</secret>")
    );
  }
}
