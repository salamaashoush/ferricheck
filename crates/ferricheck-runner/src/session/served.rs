//! The browser every session runs: Chromium served by `ferridriver browser
//! serve` on loopback behind a token. A `cdp` session hands clients that
//! endpoint; an `mcp` session adds `ferridriver mcp` over HTTP connected to
//! the browser, on loopback behind a token of its own; a recording adds a
//! ferridriver session host connected to it, whose recorder writes the
//! steps. The live view and the replay watch whatever page was opened
//! last, through `DevTools` connections of the runner's own.

use std::path::PathBuf;
use std::time::Duration;

use ferricheck_core::SessionKind;
use ferricheck_core::session::SessionTask;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::bridge::Endpoint;
use super::ferridriver::session_token;
use super::tether::{self, Tether};
use super::{CHILDREN, registry};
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
  /// A recording's recorder, on the same browser.
  pub(crate) recorder: Option<super::ferridriver::Session>,
  /// Each process above, ended if the runner goes first.
  tethers: Vec<Tether>,
  /// The process groups of the browser and the MCP server, when they run
  /// outside a sandbox, so ending one ends what it launched.
  groups: Vec<crate::groups::Group>,
  /// The browser's `DevTools` WebSocket, token included, as the runner
  /// reaches it.
  pub(crate) cdp_url: String,
  /// The same endpoint as the session's own processes reach it: inside its
  /// sandbox when it has one.
  pub(crate) inside_url: String,
  /// What clients of the session connect to; none for a live view alone.
  endpoint: Option<Endpoint>,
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

/// The Chromium switches the session's browser starts with: the device's
/// window and user agent, and every context leaving through the job's
/// proxy, loopback included, so a tunnel reaching `localhost` on its far
/// side works.
fn browser_switches(task: &SessionTask, egress: Option<&crate::egress::Settings>) -> Vec<String> {
  let mut switches = Vec::new();
  if let Some(viewport) = task.viewport {
    switches.push(format!("--arg=--window-size={},{}", viewport.width, viewport.height));
  }
  if let Some(agent) = &task.user_agent {
    switches.push(format!("--arg=--user-agent={agent}"));
  }
  if let Some(egress) = egress {
    switches.push(format!("--arg=--proxy-server={}", egress.server()));
    switches.push("--arg=--proxy-bypass-list=<-loopback>".to_owned());
  }
  switches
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
      recorder: None,
      tethers: Vec::new(),
      groups: Vec::new(),
      cdp_url: String::new(),
      inside_url: String::new(),
      endpoint: None,
      credentials: None,
    };
    match served.launch(ctx, job, &dir, task).await {
      Ok(()) => Ok(served),
      Err(error) => {
        served.close().await;
        Err(error)
      },
    }
  }

  async fn launch(
    &mut self,
    ctx: &Context,
    job: Uuid,
    dir: &std::path::Path,
    task: &SessionTask,
  ) -> anyhow::Result<()> {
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
    serve.args(browser_switches(task, ctx.egress.as_ref()));
    let mut browser = serve
      .command()
      .and_then(|mut command| command.spawn())
      .map_err(|error| anyhow::anyhow!("could not start ferridriver: {error}"))?;
    let mut output = lines(&mut browser);
    self.browser = Some(browser);
    self.remember(ctx).await;
    self.inside_url = wait_for(&mut output, "the browser", devtools_endpoint).await?;
    self.cdp_url = reached(ctx, &self.inside_url).await?;
    if let Some(egress) = &ctx.egress {
      self.credentials = Some(super::credentials::arm(&self.cdp_url, &super::local_client()?, egress).await?);
    }
    match task.kind {
      SessionKind::Cdp => {
        self.endpoint = Some(Endpoint::Cdp {
          url: self.cdp_url.clone(),
        });
      },
      SessionKind::Mcp => {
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
          &self.inside_url,
        ]);
        let mut child = mcp
          .command()
          .and_then(|mut command| command.spawn())
          .map_err(|error| anyhow::anyhow!("could not start ferridriver's MCP server: {error}"))?;
        let mut output = lines(&mut child);
        self.mcp = Some(child);
        self.remember(ctx).await;
        let url = wait_for(&mut output, "the MCP server", mcp_endpoint).await?;
        let url = reached(ctx, &url).await?;
        self.endpoint = Some(Endpoint::Mcp { url, token });
      },
      SessionKind::Ferridriver => {},
    }
    if task.recorder {
      let recorder = super::ferridriver::Session::open(ctx, job, task, &self.registry, &self.inside_url).await?;
      if ctx.sandbox.is_none() {
        self.tethers.push(tether::watch(recorder.pid()));
      }
      self.recorder = Some(recorder);
    }
    Ok(())
  }

  /// Notes the processes started, for a runner that starts after this one
  /// was killed to end them, and ties each to this runner's life.
  async fn remember(&mut self, ctx: &Context) {
    let pids: Vec<u32> = [&self.browser, &self.mcp]
      .into_iter()
      .flatten()
      .filter_map(Child::id)
      .collect();
    // In a sandbox the processes are the container's, which ends with the
    // runner already.
    if ctx.sandbox.is_none()
      && let Some(pid) = pids.last()
    {
      self.tethers.push(tether::watch(*pid));
      self.groups.push(crate::groups::Group::track(*pid));
    }
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    let _ = tokio::fs::write(self.registry.join(CHILDREN), list.join(" ")).await;
  }

  /// What clients of the session connect to.
  pub(crate) fn endpoint(&self) -> Option<Endpoint> {
    self.endpoint.clone()
  }

  /// Ends the recorder, the MCP server and the browser, each asked first
  /// and killed if it does not go.
  pub(crate) async fn close(mut self) {
    self.credentials = None;
    if let Some(recorder) = self.recorder.take() {
      recorder.close().await;
    }
    for child in [self.mcp.take(), self.browser.take()].into_iter().flatten() {
      let group = child
        .id()
        .and_then(|pid| self.groups.iter().position(|group| group.leader() == pid))
        .map(|at| self.groups.swap_remove(at));
      stop(child, group).await;
    }
    self.tethers.clear();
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

async fn stop(mut child: Child, group: Option<crate::groups::Group>) {
  match &group {
    Some(group) => group.terminate(),
    None => {
      if let Some(pid) = child.id() {
        super::terminate(pid);
      }
    },
  }
  if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_err() {
    tracing::warn!(pid = child.id(), "a session's process did not end; killing it");
    if let Some(group) = &group {
      group.kill();
    }
    let _ = child.kill().await;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::Viewport;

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

  #[test]
  fn the_browser_starts_as_the_device() {
    let task: SessionTask = serde_json::from_value(serde_json::json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "url": "https://example.com", "recorder": true,
      "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let task = SessionTask {
      viewport: Some(Viewport {
        width: 390,
        height: 844,
      }),
      user_agent: Some("Mozilla/5.0 (iPhone)".into()),
      ..task
    };
    let switches = browser_switches(&task, None);
    assert_eq!(
      switches,
      ["--arg=--window-size=390,844", "--arg=--user-agent=Mozilla/5.0 (iPhone)"]
    );
    let egress = crate::egress::Settings {
      address: "127.0.0.1:4100".parse().unwrap(),
      username: "job".into(),
      password: "secret".into(),
    };
    let proxied = browser_switches(&task, Some(&egress));
    assert!(
      proxied.contains(&"--arg=--proxy-server=http://127.0.0.1:4100".to_owned()),
      "{proxied:?}"
    );
    assert!(proxied.contains(&"--arg=--proxy-bypass-list=<-loopback>".to_owned()));
    assert!(
      proxied.iter().all(|switch| !switch.contains("secret")),
      "the proxy's credentials are answered over DevTools, never on a command line"
    );
  }
}
