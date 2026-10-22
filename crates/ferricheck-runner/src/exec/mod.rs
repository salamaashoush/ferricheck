//! Executors: one per kind of check, plus exploration for the AI author.
//! Recordings have their own loop in `crate::recorder`.

pub mod accessibility;
pub mod browser;
pub mod dns;
pub mod evidence;
pub mod http;
pub mod live;
pub mod multistep;
pub mod net;
pub mod perf;
pub mod ssl;
pub mod suite;
pub mod tcp;
#[cfg(test)]
pub(crate) mod testing;

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use ferricheck_core::protocol::{RunDetail, Task};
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
}

#[derive(Debug)]
pub struct LocalFile {
  pub name: String,
  pub path: PathBuf,
  pub content_type: &'static str,
  pub kind: ferricheck_core::protocol::ArtifactKind,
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
  /// Scratch space; each job gets a directory removed when it ends.
  pub work_dir: PathBuf,
}

pub async fn execute(
  task: &Task,
  secrets: &Secrets,
  ctx: &Context,
  job: uuid::Uuid,
  capture: ferricheck_core::capture::CaptureDirective,
  live: Option<tokio::sync::watch::Sender<Vec<ferricheck_core::protocol::LiveStep>>>,
  trace: Option<&ferricheck_core::TraceContext>,
) -> Outcome {
  match task {
    Task::Check { spec } => {
      let timeout = Duration::from_millis(u64::from(spec.timeout_ms));
      match &spec.config {
        CheckConfig::Http(config) => http::run(config, secrets, timeout, ctx, trace).await,
        CheckConfig::Tcp(config) => tcp::run(config, secrets, timeout, ctx).await,
        CheckConfig::Browser(config) => {
          let extras = browser::Extras { capture, live, trace };
          browser::run(config, secrets, timeout, ctx, job, extras).await
        },
        CheckConfig::Performance(config) => perf::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Accessibility(config) => accessibility::run(config, secrets, timeout, ctx, job, capture).await,
        CheckConfig::Dns(config) => dns::run(config, secrets, timeout, ctx).await,
        CheckConfig::Ssl(config) => ssl::run(config, secrets, timeout, ctx).await,
        CheckConfig::Multistep(config) => multistep::run(config, secrets, timeout, ctx, trace).await,
        CheckConfig::Heartbeat(_) => {
          Outcome::platform_error(0, "heartbeat checks are judged by the control plane".to_owned())
        },
      }
    },
    Task::Explore { url, browser } => browser::explore(url, *browser, ctx, job).await,
    Task::Record(_) => Outcome::platform_error(0, "a recording is not run as a check".to_owned()),
    Task::Suite(_) => Outcome::platform_error(0, "a suite unit is not run as a check".to_owned()),
  }
}
