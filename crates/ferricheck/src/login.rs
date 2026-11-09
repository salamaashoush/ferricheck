//! `ferricheck login`, `logout` and `whoami`: a person signs the CLI in,
//! picking the organizations and the scopes on the same consent screen an
//! MCP client gets, and the grant shows among their connected agents as the
//! CLI on this machine. Commands act in the organization `login --org`
//! chose, or the only one ticked, unless `--org` names another.
//!
//! The browser flow is the authorization code grant with PKCE and a
//! loopback redirect on a port the system picks (RFC 8252). Where no
//! browser can open (an SSH session, a machine with no display) the device
//! authorization grant (RFC 8628) shows a code to type in a browser
//! elsewhere. Tokens are for the API's resource (RFC 8707), which `/mcp`
//! refuses, and are kept by `credentials.rs`.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngExt as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::credentials::{self, Login, Store};
use crate::output::Output;
use crate::remote::{Remote, unix_now};

/// The CLI's client id, which the control plane seeds.
pub const CLIENT_ID: &str = "ferricheck-cli";
/// How long the browser has to come back.
const WAIT: Duration = Duration::from_mins(10);
/// What the CLI asks for when told nothing: everything but `admin`. The
/// consent screen ticks no more than the person's role and the
/// organization's policy allow.
const DEFAULT_SCOPES: &[&str] = &[
  "checks:read",
  "checks:write",
  "projects:write",
  "runs:trigger",
  "suites:run",
  "sessions:run",
  "incidents:read",
  "incidents:write",
  "alerting:read",
  "alerting:write",
  "status_pages:read",
  "status_pages:write",
  "secrets:write",
  "tunnels:write",
  "visual:approve",
];

#[derive(Debug, clap::Args)]
pub struct LoginArgs {
  /// The control plane's URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  url: url::Url,
  /// Sign in with a code typed into a browser on any device, for SSH
  /// sessions and machines with no browser. Chosen by itself when no
  /// browser can open here.
  #[arg(long, conflicts_with = "no_browser")]
  device: bool,
  /// Print the sign-in link rather than opening a browser; the CLI still
  /// waits for the browser on this machine to come back.
  #[arg(long)]
  no_browser: bool,
  /// The scopes to ask for, comma-separated; every scope but `admin` when
  /// left out. The consent screen offers no more than your role and the
  /// organization's agent policy allow.
  #[arg(long = "scope", value_name = "SCOPE", value_delimiter = ',')]
  scopes: Vec<String>,
  /// How this machine is named among your connected agents; its host name
  /// when left out.
  #[arg(long, env = "FERRICHECK_DEVICE_NAME")]
  device_name: Option<String>,
  /// The organization commands act in when they name none, one of those
  /// ticked in the browser. Needed to have one when several are ticked;
  /// with one ticked, that one.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct LogoutArgs {
  /// The control plane's URL; the one last signed in to when left out.
  #[arg(long, env = "FERRICHECK_URL")]
  url: Option<url::Url>,
  /// An organization of the login to end, which ends it in every
  /// organization it acts in; its server's default when left out.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: Option<String>,
  /// Sign out of every organization on every server.
  #[arg(long, conflicts_with_all = ["url", "org"])]
  all: bool,
}

#[derive(Debug, clap::Args)]
pub struct WhoamiArgs {
  #[command(flatten)]
  remote: Remote,
}

/// What the server says about signing in to it.
struct Discovered {
  resource: String,
  issuer: String,
  authorization_endpoint: String,
}

async fn discover(http: &reqwest::Client, base: &url::Url) -> anyhow::Result<Discovered> {
  let get = |path: &str| {
    let url = base.join(path);
    async move {
      let url = url?;
      let response = http
        .get(url.clone())
        .send()
        .await
        .with_context(|| format!("reaching {url}"))?;
      if !response.status().is_success() {
        bail!(
          "{url} answered {}; is this a ferricheck control plane?",
          response.status()
        );
      }
      anyhow::Ok(response.json::<Value>().await?)
    }
  };
  let resource = get(".well-known/oauth-protected-resource/api").await?;
  let issuer = resource["authorization_servers"][0]
    .as_str()
    .context("the server names no authorization server")?
    .to_owned();
  let server = get(".well-known/oauth-authorization-server").await?;
  if server["issuer"].as_str() != Some(issuer.as_str()) {
    bail!("the server's authorization server metadata names another issuer");
  }
  Ok(Discovered {
    resource: resource["resource"]
      .as_str()
      .context("the server names no resource")?
      .to_owned(),
    authorization_endpoint: server["authorization_endpoint"]
      .as_str()
      .context("the server names no authorization endpoint")?
      .to_owned(),
    issuer,
  })
}

fn random_text(bytes: usize) -> String {
  let mut buffer = vec![0_u8; bytes];
  rand::rng().fill(&mut buffer[..]);
  URL_SAFE_NO_PAD.encode(buffer)
}

/// The machine's name, as `hostname` prints it.
fn host_name() -> String {
  std::process::Command::new("hostname")
    .output()
    .ok()
    .and_then(|output| String::from_utf8(output.stdout).ok())
    .map(|name| name.trim().to_owned())
    .filter(|name| !name.is_empty())
    .unwrap_or_else(|| "this computer".to_owned())
}

/// Whether a browser could open on this machine: not over SSH, and on
/// Linux only with a display.
fn browser_here(env: impl Fn(&str) -> Option<String>) -> bool {
  if env("SSH_CONNECTION").is_some() || env("SSH_TTY").is_some() {
    return false;
  }
  if cfg!(target_os = "linux") {
    return env("DISPLAY").is_some() || env("WAYLAND_DISPLAY").is_some();
  }
  true
}

fn open_browser(url: &str) -> bool {
  let mut command = if cfg!(target_os = "macos") {
    std::process::Command::new("open")
  } else if cfg!(windows) {
    let mut command = std::process::Command::new("cmd");
    command.args(["/C", "start", ""]);
    command
  } else {
    std::process::Command::new("xdg-open")
  };
  command
    .arg(url)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

/// Tokens as the token endpoint answers them.
struct Tokens {
  access: String,
  refresh: Option<String>,
  expires_in: i64,
}

impl Tokens {
  fn of(body: &Value) -> anyhow::Result<Self> {
    Ok(Self {
      access: body["access_token"]
        .as_str()
        .context("the server answered without an access token")?
        .to_owned(),
      refresh: body["refresh_token"].as_str().map(str::to_owned),
      expires_in: body["expires_in"].as_i64().unwrap_or(3600),
    })
  }
}

async fn token_request(http: &reqwest::Client, base: &url::Url, form: &[(&str, &str)]) -> anyhow::Result<Value> {
  let response = http
    .post(base.join("api/v1/oauth/token")?)
    .form(form)
    .send()
    .await
    .context("reaching the control plane")?;
  let status = response.status();
  let body: Value = response.json().await.unwrap_or(Value::Null);
  if status.is_success() {
    Ok(body)
  } else {
    Err(
      OAuthRefusal {
        code: body["error"].as_str().unwrap_or("error").to_owned(),
        description: body["error_description"].as_str().unwrap_or_default().to_owned(),
      }
      .into(),
    )
  }
}

#[derive(Debug)]
struct OAuthRefusal {
  code: String,
  description: String,
}

impl std::fmt::Display for OAuthRefusal {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    if self.description.is_empty() {
      f.write_str(&self.code)
    } else {
      write!(f, "{} ({})", self.description, self.code)
    }
  }
}

impl std::error::Error for OAuthRefusal {}

/// What the loopback listener heard: the query of the browser's redirect.
type Callback = HashMap<String, String>;

const SIGNED_IN: &str = "<!doctype html><meta charset=utf-8><title>ferricheck</title>\
  <body style=\"font:16px system-ui;margin:4rem auto;max-width:32rem\">\
  <h1 style=\"font-size:1.25rem\">Signed in</h1><p>The ferricheck CLI has its login. You can close this tab \
  and go back to the terminal.</p>";
const NOT_SIGNED_IN: &str = "<!doctype html><meta charset=utf-8><title>ferricheck</title>\
  <body style=\"font:16px system-ui;margin:4rem auto;max-width:32rem\">\
  <h1 style=\"font-size:1.25rem\">Not signed in</h1><p>The terminal says why. You can close this tab.</p>";

/// The browser flow: a loopback listener for the redirect, PKCE, and the
/// code redeemed for tokens.
async fn browser(
  http: &reqwest::Client,
  args: &LoginArgs,
  found: &Discovered,
  scopes: &str,
  device_name: &str,
  open: bool,
) -> anyhow::Result<Tokens> {
  // RFC 8252 section 8.3: the IP literal, never `localhost`, which may
  // resolve elsewhere.
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
    .await
    .context("listening on the loopback interface for the browser's answer")?;
  let redirect = format!("http://{}/callback", listener.local_addr()?);
  let verifier = random_text(48);
  let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
  let state = random_text(24);
  let mut link = url::Url::parse(&found.authorization_endpoint)?;
  link
    .query_pairs_mut()
    .append_pair("response_type", "code")
    .append_pair("client_id", CLIENT_ID)
    .append_pair("redirect_uri", &redirect)
    .append_pair("code_challenge", &challenge)
    .append_pair("code_challenge_method", "S256")
    .append_pair("state", &state)
    .append_pair("scope", scopes)
    .append_pair("resource", &found.resource)
    .append_pair("device_name", device_name);
  let (heard, mut answered) = tokio::sync::mpsc::channel::<Callback>(1);
  let app = axum::Router::new().route(
    "/callback",
    axum::routing::get(move |axum::extract::Query(query): axum::extract::Query<Callback>| {
      let heard = heard.clone();
      async move {
        let ok = query.contains_key("code");
        let _ = heard.send(query).await;
        axum::response::Html(if ok { SIGNED_IN } else { NOT_SIGNED_IN })
      }
    }),
  );
  let server = tokio::spawn(async move { axum::serve(listener, app).await });
  if open && open_browser(link.as_str()) {
    eprintln!("Opened your browser to sign in. If it did not open, go to:\n\n  {link}\n");
  } else {
    eprintln!("Open this link in a browser on this machine to sign in:\n\n  {link}\n");
  }
  let query = tokio::time::timeout(WAIT, answered.recv())
    .await
    .context("the browser did not come back within ten minutes; run `ferricheck login` again")?
    .context("the loopback listener stopped")?;
  server.abort();
  if query.get("state") != Some(&state) {
    bail!("the browser came back with another sign-in's state; run `ferricheck login` again");
  }
  // RFC 9207: the answer names the server it came from.
  if query.get("iss").is_some_and(|iss| *iss != found.issuer) {
    bail!("the answer came from another authorization server");
  }
  if let Some(error) = query.get("error") {
    bail!(
      "not signed in: {}",
      query.get("error_description").map_or(error.as_str(), String::as_str)
    );
  }
  let code = query.get("code").context("the browser came back without a code")?;
  let body = token_request(
    http,
    &args.url,
    &[
      ("grant_type", "authorization_code"),
      ("client_id", CLIENT_ID),
      ("code", code),
      ("code_verifier", &verifier),
      ("redirect_uri", &redirect),
      ("resource", &found.resource),
    ],
  )
  .await?;
  Tokens::of(&body)
}

/// The device flow: a code to type elsewhere, and polls until the person
/// answers.
async fn device(
  http: &reqwest::Client,
  args: &LoginArgs,
  found: &Discovered,
  scopes: &str,
  device_name: &str,
) -> anyhow::Result<Tokens> {
  let response = http
    .post(args.url.join("api/v1/oauth/device")?)
    .form(&[
      ("client_id", CLIENT_ID),
      ("scope", scopes),
      ("resource", found.resource.as_str()),
      ("device_name", device_name),
    ])
    .send()
    .await
    .context("reaching the control plane")?;
  let status = response.status();
  let started: Value = response.json().await.unwrap_or(Value::Null);
  if !status.is_success() {
    bail!(
      "the server would not start a device sign-in: {}",
      started["error_description"].as_str().unwrap_or("refused")
    );
  }
  let device_code = started["device_code"].as_str().context("no device code")?.to_owned();
  let user_code = started["user_code"].as_str().context("no user code")?;
  let verification = started["verification_uri"].as_str().context("no verification URI")?;
  eprintln!(
    "To sign in, open {verification} in a browser on any device and enter the code\n\n  {user_code}\n\nor go straight to {}\n",
    started["verification_uri_complete"].as_str().unwrap_or(verification)
  );
  let mut interval = Duration::from_secs(started["interval"].as_u64().unwrap_or(5));
  let deadline = tokio::time::Instant::now() + Duration::from_secs(started["expires_in"].as_u64().unwrap_or(600));
  loop {
    tokio::time::sleep(interval).await;
    if tokio::time::Instant::now() > deadline {
      bail!("the code expired before it was entered; run `ferricheck login --device` again");
    }
    let polled = token_request(
      http,
      &args.url,
      &[
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("client_id", CLIENT_ID),
        ("device_code", &device_code),
        ("resource", &found.resource),
      ],
    )
    .await;
    match polled {
      Ok(body) => return Tokens::of(&body),
      Err(error) => match error
        .downcast_ref::<OAuthRefusal>()
        .map(|refusal| refusal.code.as_str())
      {
        Some("authorization_pending") => {},
        // RFC 8628 section 3.5: five seconds more, from now on.
        Some("slow_down") => interval += Duration::from_secs(5),
        Some("access_denied") => bail!("the sign-in was declined in the browser"),
        _ => return Err(error.context("signing in")),
      },
    }
  }
}

pub async fn login(args: LoginArgs, out: Output) -> anyhow::Result<Value> {
  let http = reqwest::Client::new();
  let found = discover(&http, &args.url).await?;
  let scopes = if args.scopes.is_empty() {
    DEFAULT_SCOPES.join(" ")
  } else {
    args.scopes.join(" ")
  };
  let device_name = args.device_name.clone().unwrap_or_else(host_name);
  let here = browser_here(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
  let tokens = if args.device || (!here && !args.no_browser) {
    device(&http, &args, &found, &scopes, &device_name).await?
  } else {
    browser(&http, &args, &found, &scopes, &device_name, !args.no_browser).await?
  };
  let who: Value = http
    .get(args.url.join("api/v1/whoami")?)
    .bearer_auth(&tokens.access)
    .send()
    .await
    .context("reaching the control plane")?
    .json()
    .await
    .context("reading who the login is")?;
  let orgs: Vec<String> = who["organizations"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|org| org["slug"].as_str().map(str::to_owned))
    .collect();
  anyhow::ensure!(!orgs.is_empty(), "the login names no organization");
  let user = who["user"]["email"].as_str().unwrap_or_default().to_owned();
  let granted: Vec<String> = who["organizations"]
    .as_array()
    .into_iter()
    .flatten()
    .flat_map(|org| org["scopes"].as_array().cloned().unwrap_or_default())
    .filter_map(|scope| scope.as_str().map(str::to_owned))
    .fold(Vec::new(), |mut all, scope| {
      if !all.contains(&scope) {
        all.push(scope);
      }
      all
    });
  let server = credentials::server_key(&args.url);
  let dir = credentials::dir()?;
  let _locked = tokio::task::spawn_blocking({
    let dir = dir.clone();
    move || credentials::lock(&dir)
  })
  .await??;
  if let Some(org) = args.org.as_deref().filter(|org| !orgs.iter().any(|named| named == org)) {
    anyhow::bail!(
      "{org} was not ticked in the browser; this sign-in acts in {}. Sign in again and tick it",
      orgs.join(", ")
    );
  }
  let mut store = Store::load_from(&dir)?;
  store.put(
    &server,
    args.org.as_deref(),
    Login {
      orgs: orgs.clone(),
      resource: found.resource.clone(),
      client_id: CLIENT_ID.to_owned(),
      access_token: tokens.access,
      refresh_token: tokens.refresh,
      expires_at: unix_now() + tokens.expires_in,
      scopes: granted.clone(),
      user: user.clone(),
    },
  );
  let default = store.servers[&server].default.clone();
  store.save_to(&dir)?;
  let acting = match &default {
    Some(org) => format!("Commands act in {org} unless --org names another."),
    None => format!(
      "Commands name the organization with --org ({}); `ferricheck login --org <org>` makes one the default.",
      orgs.join(", ")
    ),
  };
  out.line(format!(
    "Signed in to {} on {server} as {user}, as \"{device_name}\".\n{acting}\nScopes: {}\nCommands use this login when no API key is set; `ferricheck logout` ends it.",
    orgs.join(", "),
    granted.join(", ")
  ));
  Ok(json!({ "url": server, "orgs": orgs, "org": default, "user": user, "scopes": granted, "deviceName": device_name }))
}

pub async fn logout(args: LogoutArgs, out: Output) -> anyhow::Result<Value> {
  let http = reqwest::Client::new();
  let dir = credentials::dir()?;
  let _locked = tokio::task::spawn_blocking({
    let dir = dir.clone();
    move || credentials::lock(&dir)
  })
  .await??;
  let mut store = Store::load_from(&dir)?;
  let chosen: Vec<(String, String)> = if args.all {
    store
      .servers
      .iter()
      .flat_map(|(server, filed)| {
        filed
          .logins
          .iter()
          .filter_map(|login| login.orgs.first().map(|org| (server.clone(), org.clone())))
      })
      .collect()
  } else {
    let server = match &args.url {
      Some(url) => credentials::server_key(url),
      None => store.default.clone().context("not signed in anywhere")?,
    };
    let (org, _) = store.login(&server, args.org.as_deref()).with_context(|| {
      format!(
        "not signed in to {} on {server}",
        args.org.as_deref().unwrap_or("any organization")
      )
    })?;
    vec![(server, org)]
  };
  let mut ended = Vec::new();
  for (server, org) in chosen {
    let Some(login) = store.remove(&server, &org) else {
      continue;
    };
    let orgs = login.orgs.join(", ");
    // Revoking the refresh token ends the whole grant (RFC 7009), in every
    // organization it acts in, so it leaves the person's connected agents
    // too.
    let token = login.refresh_token.as_deref().unwrap_or(&login.access_token);
    let revoked = async {
      let base: url::Url = server.parse()?;
      let response = http
        .post(base.join("api/v1/oauth/revoke")?)
        .form(&[("token", token), ("client_id", login.client_id.as_str())])
        .send()
        .await?;
      anyhow::ensure!(
        response.status().is_success(),
        "the server answered {}",
        response.status()
      );
      anyhow::Ok(())
    }
    .await;
    let told = revoked.is_ok();
    match revoked {
      Ok(()) => out.line(format!("Signed out of {orgs} on {server}.")),
      Err(error) => eprintln!(
        "Signed out of {orgs} on {server} here, but the server could not be told ({error:#}); disconnect it from your account's Connected agents."
      ),
    }
    ended.push(json!({ "url": server, "orgs": login.orgs, "revoked": told }));
  }
  store.save_to(&dir)?;
  Ok(json!({ "ended": ended }))
}

pub async fn whoami(args: WhoamiArgs, out: Output) -> anyhow::Result<Value> {
  let (url, org, source) = args.remote.resolved()?;
  let who = args.remote.whoami().await?;
  let here = who["organizations"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|held| held["slug"] == org.as_str())
    .cloned()
    .unwrap_or(Value::Null);
  let scopes: Vec<&str> = here["scopes"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  let mut lines = vec![
    format!("Server        {}", credentials::server_key(&url)),
    format!("Organization  {org}"),
  ];
  if let Some(email) = who["user"]["email"].as_str() {
    lines.push(format!("Signed in as  {email}"));
  }
  if let Some(client) = who["client"].as_str() {
    lines.push(format!("Client        {client}"));
  }
  lines.push(format!("Credential    {}", source.describe()));
  if let Some(role) = here["role"].as_str() {
    lines.push(format!("Role          {role}"));
  }
  if let Some(refused) = here["refused"].as_str() {
    lines.push(format!("Refused       {refused}"));
  }
  lines.push(format!("Scopes        {}", scopes.join(", ")));
  out.line(lines.join("\n"));
  Ok(json!({
    "url": credentials::server_key(&url),
    "org": org,
    "credential": match source {
      crate::remote::Source::ApiKey => "api_key",
      crate::remote::Source::Federation => "oidc",
      crate::remote::Source::Login => "login",
    },
    "whoami": who,
  }))
}

#[cfg(test)]
mod tests {
  use super::browser_here;

  #[test]
  fn ssh_sessions_and_headless_machines_get_the_device_flow() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
      move |name: &str| {
        vars
          .iter()
          .find(|(key, _)| *key == name)
          .map(|(_, value)| (*value).to_owned())
      }
    };
    assert!(!browser_here(env(&[(
      "SSH_CONNECTION",
      "203.0.113.10 22 198.51.100.1 22"
    )])));
    assert!(!browser_here(env(&[("SSH_TTY", "/dev/pts/1"), ("DISPLAY", ":0")])));
    if cfg!(target_os = "linux") {
      assert!(!browser_here(env(&[])));
      assert!(browser_here(env(&[("WAYLAND_DISPLAY", "wayland-0")])));
    } else {
      assert!(browser_here(env(&[])));
    }
  }
}
