//! A `cdp` or `mcp` session: Chromium served by `ferridriver browser
//! serve` on loopback behind a token, and for `mcp`, `ferridriver mcp` over
//! HTTP connected to that browser, on loopback behind a token of its own.
//! The live view watches and drives whatever page was opened last, through
//! a `DevTools` connection of the runner's own.

use std::path::PathBuf;
use std::time::Duration;

use ferricheck_core::SessionKind;
use ferricheck_core::recording::RunnerEvent;
use ferricheck_core::session::SessionTask;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::bridge::Endpoint;
use super::ferridriver::session_token;
use super::{CHILDREN, Driver, Live, Shared, registry};
use crate::exec::Context;
use crate::exec::browser::{command, job_dir};
use crate::secrets::Secrets;

/// Time for the browser, or the MCP server, to start and say where it is.
const STARTUP: Duration = Duration::from_secs(90);
/// Time a process has to end after it is asked to, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Lines of a process's output kept to say why it did not start.
const KEPT_LINES: usize = 20;

pub(crate) struct Served {
  registry: PathBuf,
  browser: Option<Child>,
  mcp: Option<Child>,
  /// The browser's `DevTools` WebSocket, token included, as the runner
  /// reaches it.
  cdp_url: String,
  endpoint: Endpoint,
  /// Answers the job's egress proxy for every page, when it has one.
  credentials: Option<super::credentials::Credentials>,
}

/// A process's output, line by line from both its streams, read for as
/// long as it runs so it never blocks on a full pipe.
fn lines(child: &mut Child) -> mpsc::Receiver<String> {
  let (sender, receiver) = mpsc::channel(64);
  follow(child.stdout.take(), sender.clone());
  follow(child.stderr.take(), sender);
  receiver
}

fn follow(stream: Option<impl AsyncRead + Unpin + Send + 'static>, sender: mpsc::Sender<String>) {
  let Some(stream) = stream else {
    return;
  };
  tokio::spawn(async move {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
      // Nobody listens once the process started; the rest is dropped.
      let _ = sender.try_send(line);
    }
  });
}

/// Reads `lines` until `found` picks a value out of one, or the process
/// ends or takes too long, with what it printed for the error.
async fn wait_for(
  lines: &mut mpsc::Receiver<String>,
  what: &str,
  found: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<String> {
  let mut seen = Vec::new();
  let deadline = tokio::time::Instant::now() + STARTUP;
  loop {
    match tokio::time::timeout_at(deadline, lines.recv()).await {
      Ok(Some(line)) => {
        if let Some(value) = found(&line) {
          return Ok(value);
        }
        if seen.len() < KEPT_LINES && !line.trim().is_empty() {
          seen.push(line);
        }
      },
      Ok(None) => anyhow::bail!("{what} exited before it started:\n{}", seen.join("\n")),
      Err(_) => anyhow::bail!("{what} did not start in time:\n{}", seen.join("\n")),
    }
  }
}

/// The `DevTools` endpoint `browser serve` prints as its first line.
fn devtools_endpoint(line: &str) -> Option<String> {
  let line = line.trim();
  (line.starts_with("ws://127.0.0.1:") || line.starts_with("ws://[::1]:")).then(|| line.to_owned())
}

/// The URL `ferridriver mcp` says it listens on.
fn mcp_endpoint(line: &str) -> Option<String> {
  let start = line.find("http://127.0.0.1:")?;
  let url: String = line[start..].chars().take_while(|c| !c.is_whitespace()).collect();
  url.ends_with("/mcp").then_some(url)
}

impl Served {
  /// Starts the session's processes; one that fails to start closes what
  /// it already started.
  pub(crate) async fn start(ctx: &Context, job: Uuid, task: &SessionTask) -> anyhow::Result<Self> {
    let dir = job_dir(ctx, job);
    tokio::fs::create_dir_all(&dir).await?;
    let mut served = Self {
      registry: registry(ctx, job).await?,
      browser: None,
      mcp: None,
      cdp_url: String::new(),
      endpoint: Endpoint::Cdp { url: String::new() },
      credentials: None,
    };
    match served.launch(ctx, &dir, task).await {
      Ok(()) => Ok(served),
      Err(error) => {
        served.close().await;
        Err(error)
      },
    }
  }

  async fn launch(&mut self, ctx: &Context, dir: &std::path::Path, task: &SessionTask) -> anyhow::Result<()> {
    let browser_token = session_token();
    let mut serve = command(ctx, dir, &Secrets::default());
    serve.env("FERRIDRIVER_BROWSER_TOKEN", &browser_token).args([
      "browser",
      "serve",
      "--host",
      "127.0.0.1",
      "--port",
      "0",
    ]);
    if let Some(viewport) = task.viewport {
      serve.arg(format!("--arg=--window-size={},{}", viewport.width, viewport.height));
    }
    if let Some(agent) = &task.user_agent {
      serve.arg(format!("--arg=--user-agent={agent}"));
    }
    // Every context of the browser leaves through the job's proxy, loopback
    // included, so a tunnel reaching `localhost` on its far side works.
    if let Some(egress) = &ctx.egress {
      serve.arg(format!("--arg=--proxy-server={}", egress.server()));
      serve.arg("--arg=--proxy-bypass-list=<-loopback>");
    }
    let mut browser = serve
      .command()
      .and_then(|mut command| command.spawn())
      .map_err(|error| anyhow::anyhow!("could not start ferridriver: {error}"))?;
    let mut output = lines(&mut browser);
    self.browser = Some(browser);
    self.remember().await;
    let inside = wait_for(&mut output, "the browser", devtools_endpoint).await?;
    self.cdp_url = reached(ctx, &inside).await?;
    if let Some(egress) = &ctx.egress {
      self.credentials = Some(super::credentials::arm(&self.cdp_url, &super::local_client()?, egress).await?);
    }
    self.endpoint = Endpoint::Cdp {
      url: self.cdp_url.clone(),
    };
    if task.kind == SessionKind::Mcp {
      let token = session_token();
      let mut mcp = command(ctx, dir, &Secrets::default());
      mcp.env("FERRIDRIVER_MCP_TOKEN", &token).args([
        "mcp",
        "--no-inherit",
        "--transport",
        "http",
        "--host",
        "127.0.0.1",
        "--port",
        "0",
        "--headless",
        "--connect",
        &inside,
      ]);
      let mut child = mcp
        .command()
        .and_then(|mut command| command.spawn())
        .map_err(|error| anyhow::anyhow!("could not start ferridriver's MCP server: {error}"))?;
      let mut output = lines(&mut child);
      self.mcp = Some(child);
      self.remember().await;
      let url = wait_for(&mut output, "the MCP server", mcp_endpoint).await?;
      let url = reached(ctx, &url).await?;
      self.endpoint = Endpoint::Mcp { url, token };
    }
    Ok(())
  }

  /// Notes the processes started, for a runner that starts after this one
  /// was killed to end them.
  async fn remember(&self) {
    let pids: Vec<String> = [&self.browser, &self.mcp]
      .into_iter()
      .flatten()
      .filter_map(Child::id)
      .map(|pid| pid.to_string())
      .collect();
    let _ = tokio::fs::write(self.registry.join(CHILDREN), pids.join(" ")).await;
  }

  /// The live view: the runner's own `DevTools` connection watching the page
  /// opened last and driving it with the person's input.
  pub(crate) async fn live(&self, task: &SessionTask, local: &reqwest::Client) -> anyhow::Result<Live> {
    let (frames_tx, frames) = watch::channel(None);
    let (done_tx, done) = tokio::sync::oneshot::channel();
    let input = super::cdp::watch(
      &self.cdp_url,
      local,
      frames_tx,
      task.url.as_deref(),
      task.viewport,
      done_tx,
    )
    .await?;
    let (notices, updates) = mpsc::unbounded_channel::<(u64, RunnerEvent)>();
    Ok(Live::new(
      task,
      frames,
      Shared::default(),
      (notices, updates),
      Driver::Cdp(input),
      Some(done),
      Some(self.endpoint.clone()),
    ))
  }

  /// Ends the MCP server and the browser, each asked first and killed if
  /// it does not go.
  pub(crate) async fn close(mut self) {
    self.credentials = None;
    for child in [self.mcp.take(), self.browser.take()].into_iter().flatten() {
      stop(child).await;
    }
    let _ = tokio::fs::remove_dir_all(&self.registry).await;
  }
}

/// An endpoint the session's processes printed, as the runner reaches it:
/// through the sandbox when they run in one.
async fn reached(ctx: &Context, inside: &str) -> anyhow::Result<String> {
  match &ctx.sandbox {
    Some(container) => container.reach(inside).await,
    None => Ok(inside.to_owned()),
  }
}

async fn stop(mut child: Child) {
  if let Some(pid) = child.id() {
    super::terminate(pid);
  }
  if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_err() {
    tracing::warn!(pid = child.id(), "a session's process did not end; killing it");
    let _ = child.kill().await;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_where_the_processes_listen() {
    assert_eq!(
      devtools_endpoint("ws://127.0.0.1:52705/7dc0?token=tok123\n").as_deref(),
      Some("ws://127.0.0.1:52705/7dc0?token=tok123")
    );
    assert_eq!(devtools_endpoint("- serving Chromium on 127.0.0.1:52705"), None);
    assert_eq!(
      mcp_endpoint("ferridriver listening on http://127.0.0.1:52713/mcp").as_deref(),
      Some("http://127.0.0.1:52713/mcp")
    );
    assert_eq!(
      mcp_endpoint("- serving MCP over HTTP (cdppipe backend, headless), bearer token required"),
      None
    );
  }
}
