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

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use ferricheck_core::session::{SessionDisplay, SessionNavigationPolicy, SessionTask};
use ferricheck_core::{BrowserName, SessionKind};
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::bridge::Endpoint;
use super::ferridriver::{Bind, session_token};
use super::{CHILDREN, registry};
use crate::exec::Context;
use crate::exec::browser::{Ferridriver, command, job_dir};
use crate::secrets::Secrets;

/// Time for the browser, or the MCP server, to start and say where it is.
const STARTUP: Duration = Duration::from_secs(90);
/// Time for `wlandr` to open its Wayland socket and HTTP/WS endpoint.
const WLANDR_STARTUP: Duration = Duration::from_secs(15);
/// Time a process has to end after it is asked to, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Lines of a process's output kept to say why it did not start.
const KEPT_LINES: usize = 20;
/// Short Wayland runtime directory inside a sandbox container (well under
/// the 108-byte `AF_UNIX` `sun_path` limit).
const SANDBOX_WLAND_DIR: &str = "/tmp/wland";
const WAYLAND_DISPLAY_NAME: &str = "wayland-0";

pub(crate) struct Served {
  registry: PathBuf,
  browser: Option<Child>,
  mcp: Option<Child>,
  /// The headless Wayland compositor (`wlandr`), stopped LAST so headed
  /// browsers close cleanly before `wl_display` disappears.
  wlandr: Option<Child>,
  /// Per-session `XDG_RUNTIME_DIR` on bare Linux hosts, removed after
  /// `wlandr` stops.
  wland_runtime_dir: Option<PathBuf>,
  /// The session host: a recording's recorder, on the same browser, or
  /// the host that launched a Firefox or `WebKit` live view session's.
  pub(crate) host: Option<super::ferridriver::Session>,
  /// The runner's ends of the pipes on each process's input: a process
  /// ends when its pipe closes, with the runner if it goes first.
  ties: Vec<std::io::PipeWriter>,
  /// The process groups of the browser, MCP server, and `wlandr`, when they
  /// run outside a sandbox, so ending one ends what it launched.
  groups: Vec<crate::groups::Group>,
  /// The browser's `DevTools` WebSocket, token included, as the runner
  /// reaches it.
  pub(crate) cdp_url: String,
  /// The same endpoint as the session's own processes reach it: inside its
  /// sandbox when it has one.
  pub(crate) inside_url: String,
  /// `wlandr`'s WebSocket endpoint (`ws://127.0.0.1:<port>/ws`), as the
  /// runner reaches it (forwarded through the sandbox when sandboxed).
  pub(crate) wland_url: Option<String>,
  /// What clients of the session connect to; none for a live view alone.
  endpoint: Option<Endpoint>,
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

/// The loopback HTTP port `wlandr` prints once listening.
fn wlandr_port(line: &str) -> Option<u16> {
  let rest = line.split("listening on http://127.0.0.1:").nth(1)?;
  let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
  digits.parse().ok().filter(|&port| port != 0)
}

/// Waits until `wlandr` announces both its Wayland socket and its loopback
/// HTTP/WS port, within [`WLANDR_STARTUP`].
async fn wait_for_wlandr(lines: &mut mpsc::Receiver<String>) -> anyhow::Result<u16> {
  let mut seen = Vec::new();
  let mut saw_socket = false;
  let mut port = None;
  let deadline = tokio::time::Instant::now() + WLANDR_STARTUP;
  loop {
    match tokio::time::timeout_at(deadline, lines.recv()).await {
      Ok(Some(line)) => {
        if line.contains("wayland socket:") {
          saw_socket = true;
        }
        if let Some(found) = wlandr_port(&line) {
          port = Some(found);
        }
        if saw_socket && let Some(port) = port {
          return Ok(port);
        }
        if seen.len() < KEPT_LINES && !line.trim().is_empty() {
          seen.push(line);
        }
      },
      Ok(None) => anyhow::bail!("wlandr exited before it started:\n{}", seen.join("\n")),
      Err(_) => anyhow::bail!("wlandr did not start in time:\n{}", seen.join("\n")),
    }
  }
}

/// Resolves whether a session should launch a headed browser on `wlandr`
/// (`true`) or run headless over screencast (`false`).
pub(crate) fn resolve_wayland(
  display: SessionDisplay,
  browser: BrowserName,
  wlandr_available: bool,
) -> anyhow::Result<bool> {
  if browser == BrowserName::Lightpanda {
    return Ok(false);
  }
  match display {
    SessionDisplay::Screencast => Ok(false),
    SessionDisplay::Auto => Ok(wlandr_available),
    SessionDisplay::Wayland => {
      if wlandr_available {
        Ok(true)
      } else {
        anyhow::bail!("this runner cannot host Wayland sessions (wlandr with profile:session is not installed)")
      }
    },
  }
}

/// Applies Wayland compositor environment variables to a browser-launching
/// `ferridriver` command and strips any inherited X11 `DISPLAY`.
pub(super) fn apply_wayland_env(cmd: &mut Ferridriver, runtime_dir: &Path) {
  cmd
    .env("XDG_RUNTIME_DIR", runtime_dir)
    .env("WAYLAND_DISPLAY", WAYLAND_DISPLAY_NAME)
    .env("XDG_SESSION_TYPE", "wayland")
    .env("GDK_BACKEND", "wayland")
    .env("GSK_RENDERER", "cairo")
    .env("MOZ_ENABLE_WAYLAND", "1")
    .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
    .env_remove("DISPLAY");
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
/// window and user agent, Wayland switches when headed on `wlandr`, `WebMCP`
/// when requested or hosting an MCP session, then the operator's.
fn browser_switches(task: &SessionTask, operator: &[String], wayland: bool) -> Vec<String> {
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
  if wayland {
    switches.extend([
      "--arg=--ozone-platform=wayland".to_owned(),
      "--arg=--no-sandbox".to_owned(),
      "--arg=--disable-gpu".to_owned(),
      "--arg=--disable-dev-shm-usage".to_owned(),
    ]);
  }
  if task.enable_webmcp || task.kind == SessionKind::Mcp {
    switches.push("--arg=--enable-features=WebMCP".to_owned());
  }
  switches.extend(operator.iter().map(|switch| format!("--arg={switch}")));
  switches
}

/// Renders a [`SessionNavigationPolicy`] into the `[mcp.browser.policy]` JSON
/// table expected by `ferridriver v0.9.0`.
fn navigation_policy_json(policy: &SessionNavigationPolicy) -> serde_json::Value {
  json!({
    "allowNavigate": policy.allow_hosts,
    "denyNavigate": policy.deny_hosts,
    "blockPrivateNetworks": policy.block_private_networks,
  })
}

/// Optional `mcp.json` config written alongside a Chromium `ferridriver mcp`
/// process when the session specifies a navigation policy.
fn chromium_mcp_config(task: &SessionTask) -> Option<serde_json::Value> {
  task.navigation_policy.as_ref().map(|policy| {
    json!({
      "mcp": {
        "browser": {
          "policy": navigation_policy_json(policy),
        },
      },
    })
  })
}

/// `mcp.json` config written for a non-Chromium (`firefox`/`webkit`) `ferridriver mcp`
/// process, merging the session's navigation policy when present.
fn engine_mcp_config(task: &SessionTask, extra_headers: &[(String, String)], headed: bool) -> serde_json::Value {
  let mut config = super::ferridriver::host_config(task, extra_headers, headed);
  if let Some(policy) = &task.navigation_policy {
    config["mcp"]["browser"]["policy"] = navigation_policy_json(policy);
  }
  config
}

/// Exact `ferridriver mcp` arguments for a Chromium session connected to an
/// already-served browser endpoint, activating `ferridriver v0.9.0` security
/// hardening (`--sandbox strict`, `--frame-untrusted`, `--remote-artifacts`).
fn chromium_mcp_args(inside_url: &str, headed: bool, has_config: bool) -> Vec<String> {
  let mut args = vec!["mcp".to_owned()];
  if has_config {
    args.extend(["--config".to_owned(), "mcp.json".to_owned()]);
  }
  args.extend([
    "--no-inherit".to_owned(),
    "--transport".to_owned(),
    "http".to_owned(),
    "--host".to_owned(),
    "127.0.0.1".to_owned(),
    "--port".to_owned(),
    "0".to_owned(),
    "--sandbox".to_owned(),
    "strict".to_owned(),
    "--frame-untrusted".to_owned(),
    "--remote-artifacts".to_owned(),
  ]);
  if !headed {
    args.push("--headless".to_owned());
  }
  args.extend(["--connect".to_owned(), inside_url.to_owned()]);
  args
}

/// Exact `ferridriver mcp` arguments for a Firefox or `WebKit` session,
/// activating `ferridriver v0.9.0` security hardening.
fn engine_mcp_args(browser: BrowserName, headed: bool) -> Vec<String> {
  vec![
    "mcp".to_owned(),
    "--config".to_owned(),
    "mcp.json".to_owned(),
    "--no-inherit".to_owned(),
    "--transport".to_owned(),
    "http".to_owned(),
    "--host".to_owned(),
    "127.0.0.1".to_owned(),
    "--port".to_owned(),
    "0".to_owned(),
    "--sandbox".to_owned(),
    "strict".to_owned(),
    "--frame-untrusted".to_owned(),
    "--remote-artifacts".to_owned(),
    if headed { "--headed" } else { "--headless" }.to_owned(),
    "--browser".to_owned(),
    browser.as_str().to_owned(),
  ]
}

impl Served {
  /// Starts the session's processes; one that fails to start closes what
  /// it already started.
  pub(crate) async fn start(
    ctx: &Context,
    job: Uuid,
    task: &SessionTask,
    extra_headers: &[(String, String)],
    wlandr_available: bool,
  ) -> anyhow::Result<Self> {
    let use_wayland = resolve_wayland(task.display, task.browser, wlandr_available)?;
    let dir = job_dir(ctx, job);
    tokio::fs::create_dir_all(&dir).await?;
    let mut served = Self {
      registry: registry(ctx, job).await?,
      browser: None,
      mcp: None,
      wlandr: None,
      wland_runtime_dir: None,
      host: None,
      ties: Vec::new(),
      groups: Vec::new(),
      cdp_url: String::new(),
      inside_url: String::new(),
      wland_url: None,
      endpoint: None,
    };
    match served.launch(ctx, job, &dir, task, extra_headers, use_wayland).await {
      Ok(()) => Ok(served),
      Err(error) => {
        served.close().await;
        Err(error)
      },
    }
  }

  /// Launches `wlandr` for a headed Wayland session and returns the
  /// `XDG_RUNTIME_DIR` that browser processes should connect through.
  async fn launch_wlandr(&mut self, ctx: &Context, job: Uuid, dir: &Path) -> anyhow::Result<PathBuf> {
    let (runtime_dir, mut command) = if let Some(container) = &ctx.sandbox {
      let runtime_dir = PathBuf::from(SANDBOX_WLAND_DIR);
      let env = vec![(OsString::from("XDG_RUNTIME_DIR"), OsString::from(SANDBOX_WLAND_DIR))];
      let shell_cmd = format!(
        "mkdir -p -m 700 {SANDBOX_WLAND_DIR} && exec wlandr --profile session --host 127.0.0.1 --port 0 --display {WAYLAND_DISPLAY_NAME} --xwayland off --web-root /nonexistent"
      );
      let args = vec![
        OsString::from("-u"),
        OsString::from("DISPLAY"),
        OsString::from("sh"),
        OsString::from("-c"),
        OsString::from(shell_cmd),
      ];
      let command = container
        .exec(dir, &env, "env", &args)
        .map_err(|error| anyhow::anyhow!("could not prepare wlandr in sandbox: {error}"))?;
      (runtime_dir, command)
    } else {
      let short_id = job.simple().to_string();
      let runtime_dir = std::env::temp_dir().join(format!("fc-wl-{}", &short_id[..12]));
      tokio::fs::create_dir_all(&runtime_dir).await?;
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).await?;
      }
      self.wland_runtime_dir = Some(runtime_dir.clone());
      let mut command = tokio::process::Command::new(&ctx.wlandr);
      #[cfg(unix)]
      command.process_group(0);
      command
        .current_dir(dir)
        .args([
          "--profile",
          "session",
          "--host",
          "127.0.0.1",
          "--port",
          "0",
          "--display",
          WAYLAND_DISPLAY_NAME,
          "--xwayland",
          "off",
          "--web-root",
          "/nonexistent",
        ])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
      (runtime_dir, command)
    };
    let mut child = command
      .spawn()
      .map_err(|error| anyhow::anyhow!("could not start wlandr: {error}"))?;
    let mut output = lines(&mut child);
    self.wlandr = Some(child);
    self.remember(ctx).await;
    let port = wait_for_wlandr(&mut output).await?;
    let wland_inside_url = format!("ws://127.0.0.1:{port}/ws");
    self.wland_url = Some(reached(ctx, &wland_inside_url).await?);
    Ok(runtime_dir)
  }

  async fn launch(
    &mut self,
    ctx: &Context,
    job: Uuid,
    dir: &Path,
    task: &SessionTask,
    extra_headers: &[(String, String)],
    use_wayland: bool,
  ) -> anyhow::Result<()> {
    let wayland_dir = if use_wayland {
      Some(self.launch_wlandr(ctx, job, dir).await?)
    } else {
      None
    };
    if task.browser != BrowserName::Chromium {
      return match task.kind {
        SessionKind::Mcp => {
          self.endpoint = Some(
            self
              .launch_engine(ctx, dir, task, extra_headers, wayland_dir.as_deref())
              .await?,
          );
          Ok(())
        },
        SessionKind::Ferridriver => {
          let host = super::ferridriver::Session::open(
            ctx,
            job,
            task,
            extra_headers,
            &self.registry,
            Bind::Launch,
            wayland_dir.as_deref(),
          )
          .await?;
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
    if let Some(runtime_dir) = wayland_dir.as_deref() {
      serve.arg("--headed");
      apply_wayland_env(&mut serve, runtime_dir);
    }
    serve.args(browser_switches(task, &ctx.session_switches, wayland_dir.is_some()));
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
        self.endpoint = Some(self.launch_chromium_mcp(ctx, dir, task, wayland_dir.is_some()).await?);
      },
      SessionKind::Ferridriver => {},
    }
    if task.recorder {
      self.host = Some(
        super::ferridriver::Session::open(
          ctx,
          job,
          task,
          extra_headers,
          &self.registry,
          Bind::Connect(&self.inside_url),
          wayland_dir.as_deref(),
        )
        .await?,
      );
    }
    Ok(())
  }

  /// Connects `ferridriver mcp` over HTTP to the served Chromium instance.
  async fn launch_chromium_mcp(
    &mut self,
    ctx: &Context,
    dir: &Path,
    task: &SessionTask,
    headed: bool,
  ) -> anyhow::Result<Endpoint> {
    let token = session_token();
    let config = chromium_mcp_config(task);
    if let Some(config) = &config {
      tokio::fs::write(dir.join("mcp.json"), config.to_string()).await?;
    }
    let mut mcp = command(ctx, dir, &Secrets::default());
    mcp
      .env("FERRIDRIVER_MCP_TOKEN", &token)
      .args(chromium_mcp_args(&self.inside_url, headed, config.is_some()));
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

  /// Firefox or `WebKit`, launched by ferridriver's MCP server, which every
  /// client of the session and the live view reach. The page's size and
  /// device come in a config file; the proxy, its credentials included,
  /// as a `FERRIDRIVER_MCP__*` variable, so they are on no command line or
  /// in any file a script could read.
  async fn launch_engine(
    &mut self,
    ctx: &Context,
    dir: &Path,
    task: &SessionTask,
    extra_headers: &[(String, String)],
    wayland_dir: Option<&Path>,
  ) -> anyhow::Result<Endpoint> {
    let token = session_token();
    let headed = wayland_dir.is_some();
    tokio::fs::write(
      dir.join("mcp.json"),
      engine_mcp_config(task, extra_headers, headed).to_string(),
    )
    .await?;
    let mut mcp = command(ctx, dir, &Secrets::default());
    mcp
      .env("FERRIDRIVER_MCP_TOKEN", &token)
      .args(engine_mcp_args(task.browser, headed));
    if let Some(runtime_dir) = wayland_dir {
      apply_wayland_env(&mut mcp, runtime_dir);
    }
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
  /// was killed to end them. Ordered so browsers are signalled before `wlandr`.
  async fn remember(&mut self, ctx: &Context) {
    let pids: Vec<u32> = [&self.mcp, &self.browser, &self.wlandr]
      .into_iter()
      .flatten()
      .filter_map(Child::id)
      .collect();
    // In a sandbox the processes are the container's, which ends with the
    // runner already.
    if ctx.sandbox.is_none() {
      for &pid in &pids {
        if !self.groups.iter().any(|group| group.leader() == pid) {
          self.groups.push(crate::groups::Group::track(pid));
        }
      }
    }
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    let _ = tokio::fs::write(self.registry.join(CHILDREN), list.join(" ")).await;
  }

  /// What clients of the session connect to.
  pub(crate) fn endpoint(&self) -> Option<Endpoint> {
    self.endpoint.clone()
  }

  /// What the live view of a Firefox or `WebKit` session watches through
  /// besides a session host: the clients' MCP server.
  pub(crate) fn view(&self) -> Option<Endpoint> {
    self.endpoint.clone()
  }

  /// Ends the session host, the MCP server, the browser, and `wlandr` LAST
  /// (preventing Chromium `LOG(FATAL)` core dumps on `wl_display` close),
  /// then cleans up any temporary Wayland runtime dir and registry.
  pub(crate) async fn close(mut self) {
    if let Some(host) = self.host.take() {
      host.close().await;
    }
    for child in [self.mcp.take(), self.browser.take(), self.wlandr.take()]
      .into_iter()
      .flatten()
    {
      let group = child
        .id()
        .and_then(|pid| self.groups.iter().position(|group| group.leader() == pid))
        .map(|at| self.groups.swap_remove(at));
      stop(child, group).await;
    }
    self.ties.clear();
    if let Some(runtime_dir) = self.wland_runtime_dir.take() {
      let _ = tokio::fs::remove_dir_all(&runtime_dir).await;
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
    let switches = browser_switches(&task, &["--site-per-process".into()], false);
    assert_eq!(
      switches,
      [
        "--arg=--window-size=390,844",
        "--arg=--user-agent=Mozilla/5.0 (iPhone)",
        "--arg=--force-device-scale-factor=3",
        "--arg=--site-per-process"
      ]
    );
    let wayland_switches = browser_switches(&task, &["--site-per-process".into()], true);
    assert_eq!(
      wayland_switches,
      [
        "--arg=--window-size=390,844",
        "--arg=--user-agent=Mozilla/5.0 (iPhone)",
        "--arg=--force-device-scale-factor=3",
        "--arg=--ozone-platform=wayland",
        "--arg=--no-sandbox",
        "--arg=--disable-gpu",
        "--arg=--disable-dev-shm-usage",
        "--arg=--site-per-process"
      ]
    );
  }

  #[test]
  fn resolves_wayland_by_display_browser_and_availability() {
    assert!(!resolve_wayland(SessionDisplay::Auto, BrowserName::Lightpanda, true).unwrap());
    assert!(!resolve_wayland(SessionDisplay::Wayland, BrowserName::Lightpanda, true).unwrap());
    assert!(!resolve_wayland(SessionDisplay::Wayland, BrowserName::Lightpanda, false).unwrap());
    assert!(!resolve_wayland(SessionDisplay::Screencast, BrowserName::Chromium, true).unwrap());
    assert!(resolve_wayland(SessionDisplay::Auto, BrowserName::Chromium, true).unwrap());
    assert!(!resolve_wayland(SessionDisplay::Auto, BrowserName::Chromium, false).unwrap());
    assert!(resolve_wayland(SessionDisplay::Wayland, BrowserName::Firefox, true).unwrap());
    let err = resolve_wayland(SessionDisplay::Wayland, BrowserName::Chromium, false)
      .unwrap_err()
      .to_string();
    assert_eq!(
      err,
      "this runner cannot host Wayland sessions (wlandr with profile:session is not installed)"
    );
  }

  #[tokio::test]
  async fn waits_for_wlandr_socket_and_port_in_either_order() {
    assert_eq!(wlandr_port("listening on http://127.0.0.1:41234"), Some(41234));
    assert_eq!(wlandr_port("[info] listening on http://127.0.0.1:8080/ws"), Some(8080));
    assert_eq!(wlandr_port("listening on http://127.0.0.1:0"), None);
    assert_eq!(wlandr_port("wayland socket: /tmp/wland/wayland-0"), None);

    let (tx, mut rx) = mpsc::channel(8);
    tx.send("wayland socket: /tmp/wland/wayland-0".to_owned())
      .await
      .unwrap();
    tx.send("listening on http://127.0.0.1:45678".to_owned()).await.unwrap();
    assert_eq!(wait_for_wlandr(&mut rx).await.unwrap(), 45678);

    // Reverse order works too.
    let (tx, mut rx) = mpsc::channel(8);
    tx.send("listening on http://127.0.0.1:54321".to_owned()).await.unwrap();
    tx.send("wayland socket: /tmp/wland/wayland-0".to_owned())
      .await
      .unwrap();
    assert_eq!(wait_for_wlandr(&mut rx).await.unwrap(), 54321);

    // Exits before both lines appear -> error.
    let (tx, mut rx) = mpsc::channel(8);
    tx.send("wayland socket: /tmp/wland/wayland-0".to_owned())
      .await
      .unwrap();
    drop(tx);
    assert!(wait_for_wlandr(&mut rx).await.is_err());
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

  #[test]
  fn mcp_command_args_enable_v090_security_hardening_and_optional_policy_config() {
    let args = chromium_mcp_args("ws://127.0.0.1:9222/abc", false, false);
    assert_eq!(
      args,
      [
        "mcp",
        "--no-inherit",
        "--transport",
        "http",
        "--host",
        "127.0.0.1",
        "--port",
        "0",
        "--sandbox",
        "strict",
        "--frame-untrusted",
        "--remote-artifacts",
        "--headless",
        "--connect",
        "ws://127.0.0.1:9222/abc",
      ]
    );

    let headed_with_policy = chromium_mcp_args("ws://127.0.0.1:9222/abc", true, true);
    assert_eq!(
      headed_with_policy,
      [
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
        "--sandbox",
        "strict",
        "--frame-untrusted",
        "--remote-artifacts",
        "--connect",
        "ws://127.0.0.1:9222/abc",
      ]
    );

    let firefox_args = engine_mcp_args(BrowserName::Firefox, false);
    assert_eq!(
      firefox_args,
      [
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
        "--sandbox",
        "strict",
        "--frame-untrusted",
        "--remote-artifacts",
        "--headless",
        "--browser",
        "firefox",
      ]
    );
    let webkit_headed = engine_mcp_args(BrowserName::Webkit, true);
    assert!(webkit_headed.contains(&"--headed".to_owned()));
    assert!(webkit_headed.contains(&"--sandbox".to_owned()));
    assert!(webkit_headed.contains(&"strict".to_owned()));
    assert!(webkit_headed.contains(&"--frame-untrusted".to_owned()));
    assert!(webkit_headed.contains(&"--remote-artifacts".to_owned()));
  }

  #[test]
  fn webmcp_switch_and_navigation_policy_config_match_ferridriver_v090() {
    let base: SessionTask = serde_json::from_value(serde_json::json!({
      "sessionId": Uuid::nil(),
      "kind": "ferridriver",
      "maxSeconds": 600,
      "idleSeconds": 120,
    }))
    .unwrap();
    assert!(!browser_switches(&base, &[], false).contains(&"--arg=--enable-features=WebMCP".to_owned()));
    assert!(chromium_mcp_config(&base).is_none());

    // Explicit enable_webmcp enables the Chromium feature flag on any session kind.
    let explicit_webmcp = SessionTask {
      enable_webmcp: true,
      ..base.clone()
    };
    assert!(browser_switches(&explicit_webmcp, &[], false).contains(&"--arg=--enable-features=WebMCP".to_owned()));

    // MCP sessions enable WebMCP automatically on Chromium and emit navigation policy config.
    let mcp_with_policy = SessionTask {
      kind: SessionKind::Mcp,
      navigation_policy: Some(SessionNavigationPolicy {
        allow_hosts: vec!["shop.example.com".into(), "*.example.com".into()],
        deny_hosts: vec!["admin.example.com".into()],
        block_private_networks: true,
      }),
      ..base
    };
    assert!(browser_switches(&mcp_with_policy, &[], false).contains(&"--arg=--enable-features=WebMCP".to_owned()));
    let cfg = chromium_mcp_config(&mcp_with_policy).unwrap();
    assert_eq!(
      cfg,
      json!({
        "mcp": {
          "browser": {
            "policy": {
              "allowNavigate": ["shop.example.com", "*.example.com"],
              "denyNavigate": ["admin.example.com"],
              "blockPrivateNetworks": true,
            }
          }
        }
      })
    );

    let engine_cfg = engine_mcp_config(&mcp_with_policy, &[], false);
    assert_eq!(
      engine_cfg["mcp"]["browser"]["policy"],
      json!({
        "allowNavigate": ["shop.example.com", "*.example.com"],
        "denyNavigate": ["admin.example.com"],
        "blockPrivateNetworks": true,
      })
    );
  }
}
