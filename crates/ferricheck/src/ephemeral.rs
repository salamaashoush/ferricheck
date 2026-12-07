//! `ferricheck run --tunnel` without a name: a tunnel opened from this
//! machine for one run, so the pool's workers reach the app a developer
//! runs here with no agent to install and no token to keep. It reaches only
//! the hosts the suite's config names (its `baseURL` and `webServer`
//! entries, such as `localhost:3000`), the agent enforcing that list
//! itself, and it is closed when the run ends. The config's web servers
//! start here, as they would for a local run, and the workers start none.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, bail};
use reqwest::Method;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::output::Output;
use crate::remote::Remote;

/// How long the agent has to connect before the run is given up on.
const CONNECT: Duration = Duration::from_secs(30);
/// How long a web server has to answer when its config names no timeout.
const SERVER_START: Duration = Duration::from_mins(1);

/// A `webServer` entry of the suite's config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebServer {
  pub command: Option<String>,
  /// Where it answers once it is up.
  pub url: url::Url,
  pub cwd: Option<String>,
  pub env: Vec<(String, String)>,
  pub timeout: Duration,
}

/// What an ephemeral tunnel reaches, and the web servers behind it.
#[derive(Debug, Default)]
pub struct Scope {
  pub entries: Vec<String>,
  pub servers: Vec<WebServer>,
}

/// The `baseURL` and `webServer` entries of a resolved config, as
/// `ferridriver config --resolved --json` prints it.
fn read_scope(config: &Value, extra: &[String]) -> anyhow::Result<Scope> {
  let test = &config["test"];
  let mut urls: Vec<url::Url> = Vec::new();
  let base_urls = [
    &test["baseUrl"],
    &test["baseURL"],
    &test["use"]["baseUrl"],
    &test["use"]["baseURL"],
    &test["browser"]["use"]["baseUrl"],
    &test["browser"]["use"]["baseURL"],
  ];
  for base in base_urls.into_iter().filter_map(Value::as_str) {
    urls.push(
      base
        .parse()
        .with_context(|| format!("the config's baseURL `{base}` is not a URL"))?,
    );
  }
  let servers = match &test["webServer"] {
    Value::Array(servers) => servers.clone(),
    Value::Null => Vec::new(),
    server => vec![server.clone()],
  };
  let mut parsed = Vec::with_capacity(servers.len());
  for server in &servers {
    let url: url::Url = match (server["url"].as_str(), server["port"].as_u64()) {
      (Some(url), _) => url
        .parse()
        .with_context(|| format!("the webServer url `{url}` is not a URL"))?,
      (None, Some(port)) => format!("http://localhost:{port}/").parse()?,
      (None, None) => bail!("a webServer entry names neither url nor port"),
    };
    urls.push(url.clone());
    parsed.push(WebServer {
      command: server["command"].as_str().map(str::to_owned),
      url,
      cwd: server["cwd"].as_str().map(str::to_owned),
      env: server["env"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect(),
      timeout: server["timeout"].as_u64().map_or(SERVER_START, Duration::from_millis),
    });
  }
  let mut entries: Vec<String> = urls.iter().filter_map(ferricheck_core::tunnel::entry_for_url).collect();
  entries.extend(extra.iter().map(|entry| entry.trim().to_owned()));
  entries.sort();
  entries.dedup();
  if entries.is_empty() {
    bail!("the suite's config names no baseURL or webServer for the tunnel to reach; give `--tunnel-allow host:port`");
  }
  ferricheck_core::tunnel::Allowlist::parse(&entries).map_err(|error| anyhow::anyhow!("--tunnel-allow {error}"))?;
  Ok(Scope {
    entries,
    servers: parsed,
  })
}

/// What the suite in `dir` reaches on this machine, from its config.
pub async fn scope(ferridriver: &Path, dir: &Path, config: Option<&Path>, extra: &[String]) -> anyhow::Result<Scope> {
  let mut command = tokio::process::Command::new(ferridriver);
  command
    .current_dir(dir)
    .args(["config", "--resolved", "--json", "--no-inherit"])
    .stdin(Stdio::null())
    .env("NO_COLOR", "1");
  if let Some(config) = config {
    command.arg("-c").arg(config);
  }
  let output = command
    .output()
    .await
    .with_context(|| format!("running {}", ferridriver.display()))?;
  if !output.status.success() {
    bail!(
      "`ferridriver config` failed ({}):\n{}",
      output.status,
      String::from_utf8_lossy(&output.stderr).trim()
    );
  }
  let resolved: Value = serde_json::from_slice(&output.stdout).context("reading ferridriver's resolved config")?;
  read_scope(&resolved, extra)
}

/// Whether something answers at `url`'s host and port.
async fn answers(url: &url::Url) -> bool {
  let Some(host) = url.host_str() else {
    return false;
  };
  let Some(port) = url.port_or_known_default() else {
    return false;
  };
  let Ok(addresses) = tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await else {
    return false;
  };
  let addresses: Vec<SocketAddr> = addresses.collect();
  for address in addresses {
    if tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(address))
      .await
      .is_ok_and(|connected| connected.is_ok())
    {
      return true;
    }
  }
  false
}

/// A web server this run started, ended with it.
struct Started {
  child: tokio::process::Child,
  command: String,
}

impl Started {
  async fn stop(mut self) {
    #[cfg(unix)]
    if let Some(pid) = self.child.id() {
      // The command runs under a shell in a process group of its own, so
      // what it started (a dev server under npm) ends with it.
      let _ = tokio::process::Command::new("kill")
        .args(["-TERM", "--", &format!("-{pid}")])
        .status()
        .await;
      if tokio::time::timeout(Duration::from_secs(5), self.child.wait())
        .await
        .is_ok()
      {
        return;
      }
    }
    if let Err(error) = self.child.kill().await {
      tracing::warn!(command = %self.command, %error, "could not stop a web server");
    }
  }
}

async fn start_server(server: &WebServer, dir: &Path, out: Output) -> anyhow::Result<Option<Started>> {
  if answers(&server.url).await {
    out.line(format!("using the web server already at {}", server.url));
    return Ok(None);
  }
  let Some(command) = &server.command else {
    bail!(
      "nothing answers at {} and its webServer entry has no command",
      server.url
    );
  };
  let cwd: PathBuf = server
    .cwd
    .as_ref()
    .map_or_else(|| dir.to_path_buf(), |cwd| dir.join(cwd));
  #[cfg(unix)]
  let mut child = {
    let mut child = tokio::process::Command::new("sh");
    child.args(["-c", command]).process_group(0);
    child
  };
  #[cfg(not(unix))]
  let mut child = {
    let mut child = tokio::process::Command::new("cmd");
    child.args(["/C", command]);
    child
  };
  child
    .current_dir(&cwd)
    .envs(server.env.iter().cloned())
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::inherit())
    .kill_on_drop(true);
  let child = child
    .spawn()
    .with_context(|| format!("starting the web server `{command}`"))?;
  let started = Started {
    child,
    command: command.clone(),
  };
  out.line(format!("starting `{command}` for {}", server.url));
  let deadline = tokio::time::Instant::now() + server.timeout;
  while !answers(&server.url).await {
    if tokio::time::Instant::now() >= deadline {
      started.stop().await;
      bail!(
        "`{command}` did not answer at {} within {} s",
        server.url,
        server.timeout.as_secs()
      );
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  Ok(Some(started))
}

/// A tunnel open for this run, its agent connected, its web servers up.
pub struct Ephemeral {
  remote: Remote,
  project: String,
  pub id: String,
  pub name: String,
  pub skips_web_servers: bool,
  stop: CancellationToken,
  agent: tokio::task::JoinHandle<anyhow::Result<()>>,
  servers: Vec<Started>,
}

/// Opens a tunnel for `project` reaching `scope`, connects an agent for it
/// from this process, and starts the config's web servers.
pub async fn open(remote: &Remote, project: &str, scope: Scope, dir: &Path, out: Output) -> anyhow::Result<Ephemeral> {
  let ephemeral = open_inner(remote, project, &scope.entries, &scope.servers, Some((dir, out))).await?;
  out.line(format!(
    "tunnel {} reaches {} from this machine for the run",
    ephemeral.name,
    scope.entries.join(", ")
  ));
  Ok(ephemeral)
}

/// Opens an ephemeral tunnel for `project` reaching `entries` from this
/// process without printing to stdout (for commands like `session open`
/// whose stdout carries the connect URL alone).
pub async fn open_target(remote: &Remote, project: &str, entries: &[String]) -> anyhow::Result<Ephemeral> {
  open_inner(remote, project, entries, &[], None).await
}

async fn open_inner(
  remote: &Remote,
  project: &str,
  entries: &[String],
  servers: &[WebServer],
  web_server_ctx: Option<(&Path, Output)>,
) -> anyhow::Result<Ephemeral> {
  let created = remote
    .send(
      Method::POST,
      &crate::projects::path(project, "tunnels/ephemeral"),
      Some(&json!({ "allowlist": entries })),
    )
    .await
    .context("opening an ephemeral tunnel")?;
  let id = created["tunnel"]["id"]
    .as_str()
    .context("the control plane returned no tunnel")?
    .to_owned();
  let name = created["tunnel"]["name"].as_str().unwrap_or_default().to_owned();
  let key = created["key"]["token"].as_str().unwrap_or_default().to_owned();
  let stop = CancellationToken::new();
  let mut ephemeral = Ephemeral {
    remote: remote.clone(),
    project: project.to_owned(),
    id,
    name: name.clone(),
    skips_web_servers: !servers.is_empty(),
    stop: stop.clone(),
    agent: tokio::spawn(std::future::ready(Ok(()))),
    servers: Vec::new(),
  };
  let connected = {
    let startup = async {
      let mut agent = ferricheck_runner::tunnel::start(
        ferricheck_runner::tunnel::TunnelConfig {
          url: remote.base()?,
          key,
          name: Some(name),
          connections: 2,
          allow: entries.to_vec(),
          ca_file: None,
          health_addr: None,
        },
        stop.clone(),
      )
      .await?;
      tokio::time::timeout(CONNECT, agent.ready())
        .await
        .context("the tunnel's agent did not connect in time")??;
      ephemeral.agent = tokio::spawn(agent.wait());
      if let Some((dir, out)) = web_server_ctx {
        for server in servers {
          if let Some(started) = start_server(server, dir, out).await? {
            ephemeral.servers.push(started);
          }
        }
      }
      anyhow::Ok(())
    };
    tokio::select! {
      result = startup => result,
      () = ferricheck_core::shutdown::signal() => {
        Err(crate::output::Failure::new("interrupted", "interrupted while opening the tunnel").into())
      },
    }
  };
  if let Err(error) = connected {
    ephemeral.close().await;
    return Err(error);
  }
  Ok(ephemeral)
}

impl Ephemeral {
  /// Closes the tunnel and stops what the run started here.
  pub async fn close(self) {
    if let Err(error) = self
      .remote
      .send(
        Method::DELETE,
        &crate::projects::path(&self.project, &format!("tunnels/ephemeral/{}", self.id)),
        None,
      )
      .await
    {
      tracing::warn!(error = %format!("{error:#}"), "could not close the run's tunnel; it closes itself within the hour");
    }
    self.stop.cancel();
    let _ = self.agent.await;
    for server in self.servers {
      server.stop().await;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_config_names_what_the_tunnel_reaches() {
    let config = json!({ "test": {
      "baseUrl": "http://localhost:3000/app",
      "webServer": [
        { "command": "npm run dev", "url": "http://localhost:3000", "timeout": 5000, "env": { "PORT": "3000" } },
        { "command": "npm run api", "port": 4000 },
      ],
    } });
    let scope = read_scope(&config, &["db.example.com:5432".to_owned()]).unwrap();
    assert_eq!(
      scope.entries,
      ["db.example.com:5432", "localhost:3000", "localhost:4000"]
    );
    assert_eq!(scope.servers.len(), 2);
    assert_eq!(scope.servers[0].timeout, Duration::from_secs(5));
    assert_eq!(scope.servers[0].env, [("PORT".to_owned(), "3000".to_owned())]);
    assert_eq!(scope.servers[1].url.as_str(), "http://localhost:4000/");
    let single = json!({ "test": { "webServer": { "command": "serve", "url": "http://127.0.0.1:8081" } } });
    assert_eq!(read_scope(&single, &[]).unwrap().entries, ["127.0.0.1:8081"]);
    let nothing = json!({ "test": {} });
    assert!(
      read_scope(&nothing, &[]).is_err(),
      "a tunnel reaching nothing is refused"
    );
    assert!(read_scope(&nothing, &["not an entry".to_owned()]).is_err());
  }
}
