//! Executors: one per kind of check, plus exploration for the AI author.
//! Recordings have their own loop in `crate::recorder`.

pub mod accessibility;
pub mod audit;
pub mod browser;
pub mod dns;
pub mod evidence;
pub mod files;
pub mod heap;
pub mod http;
pub mod live;
pub mod llm;
pub mod mcp;
pub mod multistep;
pub mod net;
pub mod perf;
pub mod ssl;
pub mod stream;
pub mod tcp;
#[cfg(test)]
pub(crate) mod testing;
pub mod webmcp;

pub use crate::visual;

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use ferricheck_core::protocol::{RunDetail, Task};
use ferricheck_core::suite::UnitResults;
use ferricheck_core::{CheckConfig, ErrorCause, RunStatus};

use crate::secrets::Secrets;

tokio::task_local! {
  /// Cancelled when the control plane takes the job away. A child process
  /// the job started is asked to stop, then killed.
  pub static STOP: tokio_util::sync::CancellationToken;
}

/// How long a child asked to stop has before it is killed: time for
/// ferridriver to close its browser rather than leave it behind.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// A time in milliseconds from a trace, rounded to a whole one.
// The value is clamped to `u32`'s range before the cast, so it can neither
// truncate nor lose a sign; the lints cannot see the clamp.
#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "value is rounded and clamped to 0..=u32::MAX before casting to u32"
)]
pub(crate) fn whole_ms(value: f64) -> u32 {
  value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// What a job produced, before artifacts are uploaded.
#[derive(Debug)]
pub struct Outcome {
  pub status: RunStatus,
  pub duration_ms: u32,
  pub error: Option<String>,
  /// Set on an `error` outcome: whether the check or the runner is to blame.
  pub cause: Option<ErrorCause>,
  pub detail: RunDetail,
  pub files: Vec<LocalFile>,
  /// A browser check's tests and their attempts, each file kept for one
  /// named by its [`LocalFile::owner`].
  pub results: Option<UnitResults>,
}

#[derive(Debug)]
pub struct LocalFile {
  pub name: String,
  pub path: PathBuf,
  pub content_type: &'static str,
  pub kind: ferricheck_core::protocol::ArtifactKind,
  /// The test attempt it was kept for, when it was kept for one.
  pub owner: Option<Owner>,
}

/// Which test attempt a file belongs to: the index of its finished event in
/// [`UnitResults::finished`], and of the attachment it came from when it is
/// one of ferridriver's rather than the runner's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
  pub event: usize,
  pub attachment: Option<usize>,
}

impl Outcome {
  #[must_use]
  pub const fn passed(duration_ms: u32, detail: RunDetail) -> Self {
    Self {
      status: RunStatus::Passed,
      duration_ms,
      error: None,
      cause: None,
      detail,
      files: Vec::new(),
      results: None,
    }
  }

  #[must_use]
  pub const fn failed(duration_ms: u32, error: String, detail: RunDetail) -> Self {
    Self {
      status: RunStatus::Failed,
      duration_ms,
      error: Some(error),
      cause: None,
      detail,
      files: Vec::new(),
      results: None,
    }
  }

  /// The check's own definition kept it from being judged: a script that
  /// does not compile or defines no tests.
  #[must_use]
  pub fn error(duration_ms: u32, error: String) -> Self {
    Self::error_from(ErrorCause::Check, duration_ms, error)
  }

  /// The runner kept the check from being judged: ferridriver would not
  /// start, scratch space could not be written.
  #[must_use]
  pub fn platform_error(duration_ms: u32, error: String) -> Self {
    Self::error_from(ErrorCause::Platform, duration_ms, error)
  }

  #[must_use]
  pub fn error_from(cause: ErrorCause, duration_ms: u32, error: String) -> Self {
    Self {
      status: RunStatus::Error,
      duration_ms,
      error: Some(error),
      cause: Some(cause),
      detail: RunDetail::default(),
      files: Vec::new(),
      results: None,
    }
  }
}

/// Which addresses checks may reach. A runner in a public location must not
/// be a way into its own network; one in a private location exists to reach
/// exactly that.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
  pub allow_private: bool,
}

impl Policy {
  #[must_use]
  pub fn allows(self, ip: IpAddr) -> bool {
    self.allow_private || ferricheck_core::net::is_public(ip)
  }
}

#[derive(Clone)]
pub struct Context {
  pub policy: Policy,
  pub tls: http::TlsConfigs,
  /// The proxy HTTP, multistep and SSL checks go through, from the
  /// environment the runner started in.
  pub proxies: std::sync::Arc<net::Proxies>,
  /// The `ferridriver` binary that runs browser checks.
  pub ferridriver: PathBuf,
  /// The `wlandr` headless Wayland compositor binary for headed sessions.
  pub wlandr: PathBuf,
  /// Scratch space; each job gets a directory removed when it ends.
  pub work_dir: PathBuf,
  /// The job's egress proxy, when its traffic leaves through one: its
  /// tunnel's, or the runner's policy enforced on every connection.
  pub egress: Option<crate::egress::Settings>,
  /// The job's sandbox, when ferridriver runs in one rather than as a
  /// child of the runner's.
  pub sandbox: Option<std::sync::Arc<dyn crate::hooks::SandboxExec>>,
  /// The operator's Chromium switches for every session's browser.
  pub session_switches: std::sync::Arc<[String]>,
  /// Warm `ferridriver worker` process pool when running under `Isolation::Process`.
  pub worker_pool: Option<std::sync::Arc<dyn crate::worker::WarmWorkerPool>>,
  /// Process-group tracker for tearing down spawned browser process trees.
  pub process_tracker: Option<std::sync::Arc<dyn crate::hooks::ProcessTracker>>,
  /// Opener validating that job-written files stay inside the job directory.
  pub file_opener: std::sync::Arc<dyn crate::hooks::FileOpener>,
  /// RFC 9421 Web Bot Auth signer configuration for outbound HTTP requests.
  pub bot_auth: Option<ferricheck_core::bot_auth::BotAuthSignerConfig>,
}

impl Context {
  /// Builds a local check execution context with standard-library file checks
  /// and no sandbox, worker pool, or egress proxy.
  pub fn local(ferridriver: PathBuf, work_dir: PathBuf, allow_private: bool) -> anyhow::Result<Self> {
    Ok(Self {
      policy: Policy { allow_private },
      tls: http::TlsConfigs::new(&[])?,
      proxies: std::sync::Arc::new(net::Proxies::from_env()),
      ferridriver,
      wlandr: PathBuf::from("wlandr"),
      work_dir,
      egress: None,
      sandbox: None,
      session_switches: std::sync::Arc::from([]),
      worker_pool: None,
      process_tracker: None,
      file_opener: std::sync::Arc::new(crate::hooks::StdFileOpener),
      bot_auth: None,
    })
  }

  /// This context for a job whose ferridriver runs in `container`.
  #[must_use]
  pub fn in_sandbox(&self, container: std::sync::Arc<dyn crate::hooks::SandboxExec>) -> Self {
    Self {
      sandbox: Some(container),
      ..self.clone()
    }
  }

  /// This runner's context for a job whose connections all leave through
  /// `egress`: HTTP-family checks dial it as their proxy, and browsers and
  /// scripts are pointed at it. The proxy applies the reachability policy
  /// on the side the connection leaves from, so nothing is resolved or
  /// refused here first.
  #[must_use]
  pub fn through(&self, egress: &crate::egress::Settings) -> Self {
    Self {
      policy: Policy { allow_private: true },
      proxies: std::sync::Arc::new(net::Proxies::all(&egress.url())),
      egress: Some(egress.clone()),
      ..self.clone()
    }
  }

  /// This runner's context for a job carrying an optional Web Bot Auth signer.
  #[must_use]
  pub fn with_bot_auth(&self, bot_auth: Option<ferricheck_core::bot_auth::BotAuthSignerConfig>) -> Self {
    Self {
      bot_auth,
      ..self.clone()
    }
  }
}

pub async fn execute(
  task: &Task,
  secrets: &Secrets,
  ctx: &Context,
  job: uuid::Uuid,
  extras: browser::Extras<'_>,
) -> Outcome {
  let (capture, trace) = (extras.capture, extras.trace);
  match task {
    Task::Check { spec } => {
      let timeout = Duration::from_millis(u64::from(spec.timeout_ms));
      match &spec.config {
        CheckConfig::Http(config) => http::run(config, secrets, timeout, ctx, trace).await,
        CheckConfig::Tcp(config) => tcp::run(config, secrets, timeout, ctx).await,
        CheckConfig::Browser(config) => browser::run(config, secrets, timeout, ctx, job, extras).await,
        CheckConfig::Performance(config) => perf::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Accessibility(config) => accessibility::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Audit(config) => audit::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Heap(config) => heap::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Mcp(config) => mcp::run(config, secrets, timeout, ctx).await,
        CheckConfig::Llm(config) => llm::run(config, secrets, timeout, ctx).await,
        CheckConfig::Webmcp(config) => webmcp::run(config, secrets, timeout, ctx, job, capture).await,
        // Only a tunnel sets an egress proxy on a DNS check, which asks
        // the runner's own resolver and cannot go through one.
        CheckConfig::Dns(_) if ctx.egress.is_some() => Outcome::error(
          0,
          "a DNS check asks this runner's resolver, so it cannot go through a tunnel".to_owned(),
        ),
        CheckConfig::Dns(config) => dns::run(config, secrets, timeout, ctx).await,
        CheckConfig::Ssl(config) => ssl::run(config, secrets, timeout, ctx).await,
        CheckConfig::Multistep(config) => multistep::run(config, secrets, timeout, ctx, trace).await,
        CheckConfig::Heartbeat(_) => {
          Outcome::platform_error(0, "heartbeat checks are judged by the control plane".to_owned())
        },
      }
    },
    Task::Session(_) => Outcome::platform_error(0, "a session is not run as a check".to_owned()),
    Task::Suite(_) => Outcome::platform_error(0, "a suite unit is not run as a check".to_owned()),
    Task::Listing(_) => Outcome::platform_error(0, "a listing is not run as a check".to_owned()),
  }
}
