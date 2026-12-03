//! `ferricheck session`: a browser on one of the organization's runners,
//! for a suite that runs where CI does but takes its browser from a pool,
//! or for an agent. `open` prints the connect URL and keeps the session
//! alive while it runs, waiting for room when the location has none; `end`
//! ends one, or every one of the caller's carrying some labels.

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;
use crate::trigger::LONG_POLL_SECONDS;

#[derive(Debug, clap::Args)]
pub struct SessionArgs {
  #[command(subcommand)]
  command: SessionCommand,
}

#[derive(Debug, clap::Subcommand)]
enum SessionCommand {
  /// Open a browser session and print its connect URL on stdout. Keeps the
  /// session alive until interrupted, then ends it; with `--detach`, prints
  /// and exits, leaving it to end when unused or at `session end`. When the
  /// location has no room, or the plan's sessions are all in use, it waits
  /// as long as the control plane asks before trying again, until
  /// `--timeout`.
  #[command(after_help = "Examples:
  ferricheck session open --kind cdp --location eu-west
  ferricheck session open --kind cdp --location office --detach --output json --label ci_run=1234
  ferricheck session open --kind mcp --location eu-west --name 'checkout agent'
  ferricheck session open --kind cdp --location eu-west --tunnel office --browser-file signed-in
  ferricheck session open --kind cdp --location eu-west --tunnel http://127.0.0.1:3000
  ferricheck session open --kind mcp --location eu-west --profile shop-admin --proxy http://proxy.example.com:8080 --proxy-credentials PROXY_LOGIN")]
  Open(OpenArgs),
  /// End a session: its browser closes and its connections drop. With
  /// `--all`, ends every open session of these credentials' carrying each
  /// `--label`, the clean-up after a pipeline that was killed.
  #[command(after_help = "Examples:
  ferricheck session end 0192a3b4-0000-7000-8000-000000000000
  ferricheck session end --all --label ci_run=1234")]
  End(EndArgs),
  /// The project's browser profiles: sign-ins a session starts from and
  /// writes back when it ends, so the next one starts signed in.
  #[command(subcommand)]
  Profiles(ProfilesCommand),
}

#[derive(Debug, clap::Subcommand)]
enum ProfilesCommand {
  /// List the project's profiles: what each holds, and the session
  /// writing it now.
  List(ProfilesArgs),
  /// Make an empty profile; a session naming one the project lacks makes
  /// it too.
  Create(ProfileNamed),
  /// Rename a profile.
  Rename(ProfileRenamed),
  /// Forget every cookie and origin a profile holds.
  Clear(ProfileNamed),
  /// Delete a profile.
  Delete(ProfileNamed),
}

#[derive(Debug, clap::Args)]
struct ProfilesArgs {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ProfileNamed {
  /// The profile's name.
  name: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ProfileRenamed {
  /// The profile's name now.
  name: String,
  /// Its new name.
  to: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Kind {
  /// A Chrome `DevTools` Protocol endpoint, for `ferridriver test
  /// --connect`, a `connectUrl`, or Playwright's `connectOverCDP`.
  Cdp,
  /// ferridriver's MCP server for the browser, over HTTP.
  Mcp,
  /// The live view alone, in the web app.
  Ferridriver,
}

impl Kind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Cdp => "cdp",
      Self::Mcp => "mcp",
      Self::Ferridriver => "ferridriver",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Browser {
  Chromium,
  Firefox,
  Webkit,
  Lightpanda,
}

impl Browser {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Chromium => "chromium",
      Self::Firefox => "firefox",
      Self::Webkit => "webkit",
      Self::Lightpanda => "lightpanda",
    }
  }
}

#[derive(Debug, clap::Args)]
struct OpenArgs {
  /// What the session offers.
  #[arg(long, value_enum, default_value_t = Kind::Cdp)]
  kind: Kind,
  /// The browser. Only chromium serves a `cdp` session, so firefox, webkit
  /// and lightpanda take `--kind mcp` or `--kind ferridriver`.
  #[arg(long, value_enum, default_value_t = Browser::Chromium)]
  browser: Browser,
  /// Where the browser runs: a location's slug or id.
  #[arg(long)]
  location: String,
  #[command(flatten)]
  project: ProjectArg,
  /// The page the browser opens on.
  #[arg(long)]
  start_url: Option<String>,
  /// One of the project's tunnels (by name or id), or a local target such
  /// as `http://127.0.0.1:3000` or `localhost:3000` to open an ephemeral
  /// tunnel from this machine for the life of the session.
  #[arg(long, value_name = "TUNNEL_OR_TARGET")]
  tunnel: Option<String>,
  /// What the session is for, shown on the sessions page.
  #[arg(long)]
  name: Option<String>,
  /// How long the session may go unused before it ends; shorter than its
  /// time limit.
  #[arg(long, value_name = "SECONDS")]
  idle_seconds: Option<u32>,
  /// A label to find and end the session by, `key=value`; repeatable.
  #[arg(long = "label", value_name = "KEY=VALUE", value_parser = label)]
  labels: Vec<(String, String)>,
  /// One of the project's storage states for the browser to start from.
  #[arg(long, value_name = "NAME", conflicts_with = "profile")]
  browser_file: Option<String>,
  /// A browser profile to start from and write back when the session
  /// ends; made when the project has none of that name.
  #[arg(long, value_name = "NAME")]
  profile: Option<String>,
  /// Start from the profile and write nothing back.
  #[arg(long, requires = "profile")]
  profile_read_only: bool,
  /// A proxy every connection of the browser leaves through:
  /// `http://host:port` or `socks5://host:port`.
  #[arg(long, value_name = "URL", conflicts_with = "tunnel")]
  proxy: Option<String>,
  /// The secret variable holding the proxy's `user:password`.
  #[arg(long, value_name = "SECRET", requires = "proxy")]
  proxy_credentials: Option<String>,
  /// Keep no replay of the session.
  #[arg(long)]
  no_record: bool,
  /// The most the session may run, up to the plan's limit.
  #[arg(long, value_name = "SECONDS")]
  max_seconds: Option<u32>,
  /// Print the URL and exit, leaving the session open.
  #[arg(long)]
  detach: bool,
  /// How long to wait for room at the location and for the browser to be
  /// ready.
  #[arg(long, value_name = "SECONDS", default_value_t = 60)]
  timeout: u64,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct EndArgs {
  /// The session's id, as `open` printed it.
  #[arg(required_unless_present = "all", conflicts_with = "all")]
  id: Option<uuid::Uuid>,
  /// Every open session of these credentials' that carries each `--label`.
  #[arg(long, requires = "labels")]
  all: bool,
  /// A label the sessions carry, `key=value`; repeatable.
  #[arg(long = "label", value_name = "KEY=VALUE", value_parser = label)]
  labels: Vec<(String, String)>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

fn label(text: &str) -> Result<(String, String), String> {
  text
    .split_once('=')
    .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
    .filter(|(key, _)| !key.is_empty())
    .ok_or_else(|| format!("{text} is not key=value"))
}

fn labels(pairs: &[(String, String)]) -> Value {
  Value::Object(pairs.iter().map(|(key, value)| (key.clone(), json!(value))).collect())
}

pub async fn run(args: SessionArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    SessionCommand::Open(args) => open(args, out).await,
    SessionCommand::Profiles(command) => profiles(command, out).await,
    SessionCommand::End(args) => {
      let project = args.project.resolve(&args.remote).await?;
      if let Some(id) = args.id {
        let ended = args
          .remote
          .send(
            Method::POST,
            &projects::path(&project, &format!("sessions/{id}/end")),
            Some(&json!({})),
          )
          .await?;
        out.line(format!("session {id} is ending"));
        return Ok(ended);
      }
      let ended = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, "sessions/end"),
          Some(&json!({ "labels": labels(&args.labels) })),
        )
        .await?;
      let count = ended["ended"].as_array().map_or(0, Vec::len);
      out.line(match count {
        0 => "no open session of yours carries those labels".to_owned(),
        1 => "1 session is ending".to_owned(),
        n => format!("{n} sessions are ending"),
      });
      Ok(ended)
    },
  }
}

/// The id of the project's profile called `name`.
async fn profile_id(remote: &Remote, project: &str, name: &str) -> anyhow::Result<String> {
  let all = remote.every(&projects::path(project, "browser-profiles")).await?;
  all
    .as_array()
    .into_iter()
    .flatten()
    .find(|profile| profile["name"] == name)
    .and_then(|profile| profile["id"].as_str().map(str::to_owned))
    .with_context(|| format!("project {project} has no profile {name}"))
}

async fn profiles(command: ProfilesCommand, out: Output) -> anyhow::Result<Value> {
  match command {
    ProfilesCommand::List(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let all = args.remote.every(&projects::path(&project, "browser-profiles")).await?;
      for profile in all.as_array().into_iter().flatten() {
        let summary = &profile["summary"];
        let state = if profile["size"].as_i64().unwrap_or(0) == 0 {
          "empty".to_owned()
        } else {
          format!(
            "{} cookies, {} origins",
            summary["cookies"].as_u64().unwrap_or(0),
            summary["origins"].as_u64().unwrap_or(0)
          )
        };
        let writer = profile["inUseBy"]["sessionId"]
          .as_str()
          .map_or_default(|session| format!(", in use by session {session}"));
        out.line(format!(
          "{}\t{state}{writer}",
          profile["name"].as_str().unwrap_or_default()
        ));
      }
      Ok(all)
    },
    ProfilesCommand::Create(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let made = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, "browser-profiles"),
          Some(&json!({ "name": args.name })),
        )
        .await?;
      out.line(format!("profile {} made in {project}", args.name));
      Ok(made)
    },
    ProfilesCommand::Rename(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let id = profile_id(&args.remote, &project, &args.name).await?;
      let renamed = args
        .remote
        .send(
          Method::PATCH,
          &projects::path(&project, &format!("browser-profiles/{id}")),
          Some(&json!({ "name": args.to })),
        )
        .await?;
      out.line(format!("profile {} is now {}", args.name, args.to));
      Ok(renamed)
    },
    ProfilesCommand::Clear(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let id = profile_id(&args.remote, &project, &args.name).await?;
      let cleared = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, &format!("browser-profiles/{id}/clear")),
          Some(&json!({})),
        )
        .await?;
      out.line(format!("profile {} holds nothing now", args.name));
      Ok(cleared)
    },
    ProfilesCommand::Delete(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let id = profile_id(&args.remote, &project, &args.name).await?;
      args
        .remote
        .send(
          Method::DELETE,
          &projects::path(&project, &format!("browser-profiles/{id}")),
          None,
        )
        .await?;
      out.line(format!("profile {} deleted", args.name));
      Ok(json!({ "deleted": id }))
    },
  }
}

/// Resolves a location by id or slug, preferring the organization's own private
/// location over a public one when both share a slug.
fn find_location_id(entries: &[Value], wanted: &str) -> Option<Value> {
  entries
    .iter()
    .find(|entry| entry["id"] == wanted)
    .or_else(|| {
      entries
        .iter()
        .find(|entry| entry["slug"] == wanted && entry["private"].as_bool().unwrap_or(false))
    })
    .or_else(|| entries.iter().find(|entry| entry["slug"] == wanted))
    .map(|entry| entry["id"].clone())
}

/// The id of the `listing`'s entry whose slug or id is `wanted`.
async fn resolve(remote: &Remote, listing: &str, wanted: &str, what: &str) -> anyhow::Result<Value> {
  let all = remote.every(listing).await?;
  let entries = all.as_array().map_or(&[][..], Vec::as_slice);
  find_location_id(entries, wanted).with_context(|| format!("there is no {what} {wanted}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TunnelTarget {
  /// An existing tunnel of the project, by name or id.
  Named(String),
  /// An ephemeral tunnel opened from this machine reaching these allowlist entries.
  Ephemeral(Vec<String>),
}

/// Distinguishes a named/UUID project tunnel from a local target (`http://127.0.0.1:3000`,
/// `localhost:3000`, `[::1]:3000`). Project tunnel names and UUIDs never contain `:` or `/`.
fn parse_tunnel_target(raw: &str) -> anyhow::Result<TunnelTarget> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    bail!("--tunnel cannot be empty");
  }
  if !trimmed.contains(':') && !trimmed.contains('/') {
    return Ok(TunnelTarget::Named(trimmed.to_owned()));
  }
  let entry = if trimmed.contains("://") {
    let url = url::Url::parse(trimmed).with_context(|| format!("--tunnel `{trimmed}` is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
      bail!("--tunnel `{trimmed}` must use http:// or https://, or be host:port");
    }
    ferricheck_core::tunnel::entry_for_url(&url).with_context(|| format!("--tunnel `{trimmed}` must include a host"))?
  } else {
    trimmed.to_owned()
  };
  let entries = vec![entry];
  ferricheck_core::tunnel::Allowlist::parse(&entries).map_err(|error| anyhow::anyhow!("--tunnel {error}"))?;
  Ok(TunnelTarget::Ephemeral(entries))
}

async fn open(args: OpenArgs, out: Output) -> anyhow::Result<Value> {
  let remote = &args.remote;
  let target = args.tunnel.as_deref().map(parse_tunnel_target).transpose()?;
  if args.detach && matches!(target, Some(TunnelTarget::Ephemeral(_))) {
    bail!(
      "an ephemeral tunnel closes when this command ends; leave out --detach, or name one of the project's tunnels"
    );
  }
  let project = args.project.resolve(remote).await?;
  let location = resolve(remote, "locations", &args.location, "location").await?;
  let (tunnel, ephemeral) = match target {
    Some(TunnelTarget::Named(name)) => {
      let all = remote.every(&projects::path(&project, "tunnels")).await?;
      let id = all
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["name"] == name.as_str() || entry["id"] == name.as_str())
        .map(|entry| entry["id"].clone())
        .with_context(|| format!("project {project} has no tunnel {name}"))?;
      (Some(id), None)
    },
    Some(TunnelTarget::Ephemeral(entries)) => {
      let ephemeral = crate::ephemeral::open_target(remote, &project, &entries).await?;
      eprintln!(
        "tunnel {} reaches {} from this machine for this session",
        ephemeral.name,
        entries.join(", ")
      );
      (Some(json!(ephemeral.id)), Some(ephemeral))
    },
    None => (None, None),
  };
  let result = open_with_tunnel(&args, &project, location, tunnel, out).await;
  if let Some(ephemeral) = ephemeral {
    ephemeral.close().await;
  }
  result
}

async fn open_with_tunnel(
  args: &OpenArgs,
  project: &str,
  location: Value,
  tunnel: Option<Value>,
  out: Output,
) -> anyhow::Result<Value> {
  let remote = &args.remote;
  let body = json!({ "kind": args.kind.as_str(), "browser": args.browser.as_str(), "locationId": location,
                     "url": args.start_url,
                     "name": args.name.as_deref().unwrap_or("ferricheck session open"),
                     "idleSeconds": args.idle_seconds, "maxSeconds": args.max_seconds, "tunnelId": tunnel,
                     "labels": labels(&args.labels), "browserFile": args.browser_file,
                     "profile": args.profile, "profileReadOnly": args.profile_read_only,
                     "proxy": args.proxy.as_ref().map(|server| json!({ "server": server,
                                                                       "credentials": args.proxy_credentials })),
                     "record": !args.no_record });
  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  let sessions_path = projects::path(project, "sessions");
  let created = tokio::select! {
    created = admitted(remote, &sessions_path, &body, deadline) => created?,
    () = ferricheck_core::shutdown::signal() => {
      return Err(Failure::new("interrupted", "interrupted before the session started").into());
    },
  };
  let id = created["id"]
    .as_str()
    .context("the control plane returned no session")?
    .to_owned();
  let session = tokio::select! {
    session = ready(remote, project, &id, deadline) => session?,
    () = ferricheck_core::shutdown::signal() => {
      let _ = remote
        .send(
          Method::POST,
          &projects::path(project, &format!("sessions/{id}/end")),
          Some(&json!({})),
        )
        .await;
      return Err(Failure::new("interrupted", "interrupted while starting the session").into());
    },
  };
  let url = created["connect"]["url"].as_str().map(str::to_owned);
  match &url {
    // On stdout alone and at once, for a script reading the first line
    // while the session is kept.
    Some(url) if out.human() || !args.detach => crate::output::print(format_args!("{url}\n")),
    _ => {},
  }
  eprintln!(
    "session {id} in {project} is ready ({}); end it with `ferricheck session end {id} --project {project}`",
    args.kind.as_str()
  );
  let mut answer = session;
  answer["connect"] = created["connect"].clone();
  if args.detach {
    return Ok(answer);
  }
  keep(remote, project, &id, &answer).await
}

/// Opens the session, asking again whenever the control plane answers
/// that it has no room now, after as long as it says to wait, until
/// `deadline`. One key covers every attempt, so a retry whose first
/// answer was lost holds one place of the quota.
async fn admitted(remote: &Remote, path: &str, body: &Value, deadline: tokio::time::Instant) -> anyhow::Result<Value> {
  let key = uuid::Uuid::now_v7().to_string();
  loop {
    match remote.send_keyed(Method::POST, path, body, &key).await {
      Ok(created) => return Ok(created),
      Err(error) => {
        let Some(refused) = error
          .downcast_ref::<crate::remote::ApiFailure>()
          .filter(|failure| failure.status == reqwest::StatusCode::TOO_MANY_REQUESTS)
        else {
          return Err(error);
        };
        let wait = refused.retry_after.unwrap_or(Duration::from_secs(10));
        if tokio::time::Instant::now() + wait > deadline {
          let code = if refused.code == "quota_exceeded" {
            "quota_exceeded"
          } else {
            "no_capacity"
          };
          return Err(Failure::new(code, format!("{}; gave up waiting after --timeout", refused.message)).into());
        }
        eprintln!("{}; trying again in {} s", refused.message, wait.as_secs());
        tokio::time::sleep(wait).await;
      },
    }
  }
}

/// Waits for the session's browser, failing with why it did not start.
async fn ready(remote: &Remote, project: &str, id: &str, deadline: tokio::time::Instant) -> anyhow::Result<Value> {
  loop {
    let session = remote
      .send(
        Method::GET,
        &projects::path(project, &format!("sessions/{id}?waitSeconds={LONG_POLL_SECONDS}")),
        None,
      )
      .await?;
    match session["status"].as_str() {
      Some("live") => return Ok(session),
      Some("queued" | "starting") if tokio::time::Instant::now() < deadline => {},
      Some("queued" | "starting") => {
        let _ = remote
          .send(
            Method::POST,
            &projects::path(project, &format!("sessions/{id}/end")),
            Some(&json!({})),
          )
          .await;
        return Err(Failure::new("timeout", "the session's browser did not start in time").into());
      },
      _ => {
        let why = session["error"].as_str().unwrap_or("it ended before it started");
        return Err(Failure::new("session_failed", format!("the session did not start: {why}")).into());
      },
    }
  }
}

/// Keeps the session from ending idle until this process is told to stop,
/// then ends it. Fails if the session ends first.
async fn keep(remote: &Remote, project: &str, id: &str, session: &Value) -> anyhow::Result<Value> {
  let path = |rest: &str| projects::path(project, &format!("sessions/{id}{rest}"));
  let idle = session["idleSeconds"].as_u64().unwrap_or(300);
  let mut every = tokio::time::interval(Duration::from_secs((idle / 3).clamp(5, 60)));
  every.tick().await;
  let stop = ferricheck_core::shutdown::signal();
  tokio::pin!(stop);
  loop {
    tokio::select! {
      () = &mut stop => break,
      _ = every.tick() => {
        if let Err(error) = remote.send(Method::POST, &path("/keepalive"), Some(&json!({}))).await {
          let ended = remote.send(Method::GET, &path(""), None).await.ok();
          let reason = ended
            .as_ref()
            .and_then(|session| session["endedReason"].as_str())
            .map_or_else(|| format!("{error:#}"), str::to_owned);
          return Err(Failure::new("session_ended", format!("the session ended: {reason}"))
            .with_data(ended.unwrap_or(Value::Null))
            .into());
        }
      },
    }
  }
  remote.send(Method::POST, &path("/end"), Some(&json!({}))).await
}

#[cfg(test)]
mod tests {
  use clap::{CommandFactory as _, Parser as _};

  use super::{SessionArgs, SessionCommand, TunnelTarget, parse_tunnel_target};

  /// Clap checks a command only when it is run; a flag of `session open`
  /// clashing with the shared `--url` would otherwise surface as a panic.
  #[test]
  fn every_command_is_well_formed() {
    crate::Cli::command().debug_assert();
  }

  #[test]
  fn parses_ephemeral_and_named_tunnel_targets() {
    assert_eq!(
      parse_tunnel_target("office").unwrap(),
      TunnelTarget::Named("office".to_owned())
    );
    assert_eq!(
      parse_tunnel_target("0192a3b4-0000-7000-8000-000000000000").unwrap(),
      TunnelTarget::Named("0192a3b4-0000-7000-8000-000000000000".to_owned())
    );
    assert_eq!(
      parse_tunnel_target("http://127.0.0.1:3000").unwrap(),
      TunnelTarget::Ephemeral(vec!["127.0.0.1:3000".to_owned()])
    );
    assert_eq!(
      parse_tunnel_target("http://localhost:3000/app").unwrap(),
      TunnelTarget::Ephemeral(vec!["localhost:3000".to_owned()])
    );
    assert_eq!(
      parse_tunnel_target("https://dev.local").unwrap(),
      TunnelTarget::Ephemeral(vec!["dev.local:443".to_owned()])
    );
    assert_eq!(
      parse_tunnel_target("localhost:3000").unwrap(),
      TunnelTarget::Ephemeral(vec!["localhost:3000".to_owned()])
    );
    assert_eq!(
      parse_tunnel_target("[::1]:3000").unwrap(),
      TunnelTarget::Ephemeral(vec!["[::1]:3000".to_owned()])
    );
    assert!(parse_tunnel_target("").is_err());
    assert!(parse_tunnel_target("ftp://localhost:21").is_err());
    assert!(parse_tunnel_target("localhost:notaport").is_err());
  }

  #[test]
  fn session_open_accepts_ephemeral_tunnel_flag() {
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "session",
      "open",
      "--location",
      "eu-west",
      "--tunnel",
      "http://127.0.0.1:3000",
    ])
    .unwrap();
    let crate::Command::Session(SessionArgs {
      command: SessionCommand::Open(open),
    }) = cli.command
    else {
      panic!("expected session open");
    };
    assert_eq!(open.tunnel.as_deref(), Some("http://127.0.0.1:3000"));
  }

  #[test]
  fn location_slug_resolution_prefers_private_over_public() {
    let entries = vec![
      serde_json::json!({ "id": "pub-1", "slug": "eu-west", "private": false }),
      serde_json::json!({ "id": "priv-1", "slug": "eu-west", "private": true }),
      serde_json::json!({ "id": "pub-2", "slug": "us-east", "private": false }),
    ];
    assert_eq!(
      super::find_location_id(&entries, "eu-west"),
      Some(serde_json::json!("priv-1"))
    );
    assert_eq!(
      super::find_location_id(&entries, "us-east"),
      Some(serde_json::json!("pub-2"))
    );
    assert_eq!(
      super::find_location_id(&entries, "pub-1"),
      Some(serde_json::json!("pub-1"))
    );
  }
}
