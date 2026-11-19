//! The browser every session runs. Chromium is served by `ferridriver
//! browser serve` on loopback behind a token. A `cdp` session hands clients
//! that endpoint; an `mcp` session adds `ferridriver mcp` over HTTP
//! connected to the browser, on loopback behind a token of its own; a
//! recording adds a ferridriver session host connected to it, whose
//! recorder writes the steps. The live view and the replay watch whatever
//! page was opened last, through `DevTools` connections of the runner's
//! own.
//!
//! Firefox and `WebKit` serve no `DevTools` endpoint, and `browser serve`
//! serves Chromium alone, so the process a client or the live view drives
//! launches the browser itself, through the job's proxy as `browser serve`
//! would: `ferridriver mcp` for an `mcp` session, a ferridriver session host
//! for a live view session, a recording included. The live view and the
//! replay go through that process with scripts (`engine`).

use std::path::PathBuf;
use std::time::Duration;

use ferricheck_core::session::SessionTask;
use ferricheck_core::{BrowserName, SessionKind};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::bridge::Endpoint;
use super::ferridriver::{Bind, session_token};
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
  /// The session host: a recording's recorder, on the same browser, or
  /// the host that launched a Firefox or `WebKit` live view session's.
  pub(crate) host: Option<super::ferridriver::Session>,
  /// The runner's ends of the pipes on each process's input: a process
  /// ends when its pipe closes, with the runner if it goes first.
  ties: Vec<std::io::PipeWriter>,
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
  /// The MCP server a `WebKit` live view session is watched through, which
  /// no client reaches.
  view: Option<Endpoint>,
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

/// The Chromium switches an operator may give every session's browser. A
/// switch outside the list could undo what the runner sets up for a
/// session (its `DevTools` endpoint and token, its egress proxy, the
/// device's window and agent) or a protection a page is held to
/// (Chromium's sandbox, the same-origin policy), and Chromium has too many
/// switches to list the harmful ones instead.
const OPERATOR_SWITCHES: [&str; 1] = ["--site-per-process"];

/// The operator's switches for every session's browser, checked against
/// [`OPERATOR_SWITCHES`], without repeats.
pub(crate) fn operator_switches(given: &[String]) -> anyhow::Result<Vec<String>> {
  let mut switches: Vec<String> = Vec::new();
  for switch in given
    .iter()
    .map(|switch| switch.trim())
    .filter(|switch| !switch.is_empty())
  {
    if !OPERATOR_SWITCHES.contains(&switch) {
      anyhow::bail!(
        "{switch} is not a switch session browsers may be given; the ones they may are {}",
        OPERATOR_SWITCHES.join(", ")
      );
    }
    if !switches.iter().any(|kept| kept == switch) {
      switches.push(switch.to_owned());
    }
  }
  Ok(switches)
}

/// The Chromium switches the session's browser starts with: the device's
/// window and user agent, then the operator's.
fn browser_switches(task: &SessionTask, operator: &[String]) -> Vec<String> {
  let mut switches = Vec::new();
  if let Some(viewport) = task.viewport {
    switches.push(format!("--arg=--window-size={},{}", viewport.width, viewport.height));
  }
  if let Some(agent) = &task.user_agent {
    switches.push(format!("--arg=--user-agent={agent}"));
  }
  // Chromium screencasts an emulated screen at its CSS size whatever
  // `Emulation.setDeviceMetricsOverride`'s scale factor and the
  // screencast's size; only a browser drawing at the device's scale sends
  // its device pixels.
  if let Some(screen) = task.screen
    && screen.scale_factor > 1.0
  {
    switches.push(format!("--arg=--force-device-scale-factor={}", screen.scale_factor));
  }
  switches.extend(operator.iter().map(|switch| format!("--arg={switch}")));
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
      host: None,
      ties: Vec::new(),
      groups: Vec::new(),
      cdp_url: String::new(),
      inside_url: String::new(),
      endpoint: None,
      view: None,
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
    if task.browser != BrowserName::Chromium {
      return match task.kind {
        SessionKind::Mcp => {
          self.endpoint = Some(self.launch_engine(ctx, dir, task).await?);
          Ok(())
        },
        // ferridriver 0.7.0's session host hands a WebKit launch's proxy to
        // the browser as a Chromium switch, which WebKit refuses (or, on
        // macOS, ignores), so a WebKit live view leaving through a proxy is
        // watched through the MCP server, which gives each context the
        // proxy. A recording needs the session host's recorder.
        SessionKind::Ferridriver if task.browser == BrowserName::Webkit && ctx.egress.is_some() => {
          if task.recorder {
            anyhow::bail!(
              "a WebKit recording through a proxy, a tunnel or the runner's egress policy needs a ferridriver newer than 0.7.0"
            );
          }
          self.view = Some(self.launch_engine(ctx, dir, task).await?);
          Ok(())
        },
        SessionKind::Ferridriver => {
          let host = super::ferridriver::Session::open(ctx, job, task, &self.registry, Bind::Launch).await?;
          self.host = Some(host);
          Ok(())
        },
        SessionKind::Cdp => anyhow::bail!(
          "a {} session is not a cdp session: only Chromium serves the DevTools Protocol",
          task.browser.as_str()
        ),
      };
    }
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
    serve.args(browser_switches(task, &ctx.session_switches));
    self.ties.extend(serve.tie()?);
    // Every context leaves through the job's proxy, loopback included, and
    // `browser serve` answers its challenges for every client. The variable
    // keeps the credentials off the command line.
    if let Some(egress) = &ctx.egress {
      serve.env("FERRIDRIVER_BROWSER_PROXY", egress.url());
    }
    let mut browser = serve
      .command()
      .and_then(|mut command| command.spawn())
      .map_err(|error| anyhow::anyhow!("could not start ferridriver: {error}"))?;
    let mut output = lines(&mut browser);
    self.browser = Some(browser);
    self.remember(ctx).await;
    self.inside_url = wait_for(&mut output, "the browser", devtools_endpoint).await?;
    self.cdp_url = reached(ctx, &self.inside_url).await?;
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
        self.ties.extend(mcp.tie()?);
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
      self.host =
        Some(super::ferridriver::Session::open(ctx, job, task, &self.registry, Bind::Connect(&self.inside_url)).await?);
    }
    Ok(())
  }

  /// Firefox or `WebKit`, launched by ferridriver's MCP server, which every
  /// client of the session and the live view reach. The page's size and
  /// device come in a config file; the proxy, its credentials included,
  /// as a `FERRIDRIVER_MCP__*` variable, so they are on no command line or
  /// in any file a script could read.
  async fn launch_engine(
    &mut self,
    ctx: &Context,
    dir: &std::path::Path,
    task: &SessionTask,
  ) -> anyhow::Result<Endpoint> {
    let token = session_token();
    tokio::fs::write(dir.join("mcp.json"), super::ferridriver::host_config(task).to_string()).await?;
    let mut mcp = command(ctx, dir, &Secrets::default());
    mcp.env("FERRIDRIVER_MCP_TOKEN", &token).args([
      "mcp",
      "--config",
      "mcp.json",
      "--no-inherit",
      "--transport",
      "http",
      "--host",
      "127.0.0.1",
      "--port",
      "0",
      "--headless",
      "--browser",
      task.browser.as_str(),
    ]);
    if let Some(egress) = &ctx.egress {
      mcp.env("FERRIDRIVER_MCP__BROWSER__PROXY", egress.context_proxy().to_string());
    }
    self.ties.extend(mcp.tie()?);
    let mut child = mcp
      .command()
      .and_then(|mut command| command.spawn())
      .map_err(|error| anyhow::anyhow!("could not start ferridriver's MCP server: {error}"))?;
    let mut output = lines(&mut child);
    self.mcp = Some(child);
    self.remember(ctx).await;
    let url = wait_for(&mut output, "the MCP server", mcp_endpoint).await?;
    let url = reached(ctx, &url).await?;
    Ok(Endpoint::Mcp { url, token })
  }

  /// Notes the processes started, for a runner that starts after this one
  /// was killed to end them.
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
      self.groups.push(crate::groups::Group::track(*pid));
    }
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    let _ = tokio::fs::write(self.registry.join(CHILDREN), list.join(" ")).await;
  }

  /// What clients of the session connect to.
  pub(crate) fn endpoint(&self) -> Option<Endpoint> {
    self.endpoint.clone()
  }

  /// What the live view of a Firefox or `WebKit` session watches through
  /// besides a session host: the clients' MCP server, or one of its own.
  pub(crate) fn view(&self) -> Option<Endpoint> {
    self.view.clone().or_else(|| self.endpoint.clone())
  }

  /// Ends the session host, the MCP server and the browser, each asked
  /// first and killed if it does not go.
  pub(crate) async fn close(mut self) {
    if let Some(host) = self.host.take() {
      host.close().await;
    }
    for child in [self.mcp.take(), self.browser.take()].into_iter().flatten() {
      let group = child
        .id()
        .and_then(|pid| self.groups.iter().position(|group| group.leader() == pid))
        .map(|at| self.groups.swap_remove(at));
      stop(child, group).await;
    }
    self.ties.clear();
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
  use ferricheck_core::session::DeviceScreen;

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
      screen: Some(DeviceScreen {
        scale_factor: 3.0,
        mobile: true,
        touch: true,
      }),
      ..task
    };
    let switches = browser_switches(&task, &["--site-per-process".into()]);
    assert_eq!(
      switches,
      [
        "--arg=--window-size=390,844",
        "--arg=--user-agent=Mozilla/5.0 (iPhone)",
        "--arg=--force-device-scale-factor=3",
        "--arg=--site-per-process"
      ]
    );
  }

  #[test]
  fn an_operator_gives_session_browsers_only_switches_that_keep_them_contained() {
    let given = |switches: &[&str]| operator_switches(&switches.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(
      given(&[" --site-per-process", "", "--site-per-process"]).unwrap(),
      ["--site-per-process"]
    );
    for refused in [
      "--no-sandbox",
      "--remote-debugging-port=9222",
      "--remote-debugging-address=0.0.0.0",
      "--disable-web-security",
      "--proxy-server=direct://",
      "--host-resolver-rules=MAP * 127.0.0.1",
      "--user-agent=Other",
      "--site-per-process=0",
      "-site-per-process",
      "https://example.com",
    ] {
      assert!(given(&[refused]).is_err(), "{refused} was accepted");
    }
    let error = given(&["--no-sandbox"]).unwrap_err().to_string();
    assert!(
      error.contains("--no-sandbox") && error.contains("--site-per-process"),
      "{error}"
    );
  }
}
