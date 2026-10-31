//! `ferricheck tunnels`: a project's tunnels, their agents, the keys agents
//! start with, and what a tunnel may reach. The same API the web app's
//! tunnel pages use.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct TunnelsArgs {
  #[command(subcommand)]
  command: TunnelsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum TunnelsCommand {
  /// List the project's tunnels: status, agents online, what each reaches
  /// and the checks going through it.
  #[command(after_help = "Examples:
  ferricheck tunnels list --project storefront
  ferricheck tunnels list --output json")]
  List(InProject),
  /// Show one tunnel, by name or id, with its agents.
  #[command(after_help = "Examples:
  ferricheck tunnels get office --project storefront")]
  Get(OneTunnel),
  /// Create a tunnel and print its first key, once. Start an agent inside
  /// the network with `FERRICHECK_TUNNEL_KEY` set to it.
  #[command(after_help = "Examples:
  ferricheck tunnels create office --allow '*.corp.example.com:443' --allow 10.0.0.0/8:5432")]
  Create(CreateArgs),
  /// The keys a tunnel's agents start with.
  Keys(KeysArgs),
  /// Show what a tunnel may reach, or replace it. Connected agents are told
  /// at once.
  #[command(after_help = "Examples:
  ferricheck tunnels allowlist office
  ferricheck tunnels allowlist office --set localhost:3000 --set '*.corp.example.com:443'")]
  Allowlist(AllowlistArgs),
  /// Delete a tunnel. Refused while checks go through it, naming them.
  #[command(after_help = "Examples:
  ferricheck tunnels delete office --project storefront")]
  Delete(OneTunnel),
}

#[derive(Debug, clap::Args)]
struct InProject {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneTunnel {
  /// The tunnel's name or id.
  tunnel: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct CreateArgs {
  /// Lowercase letters, digits, dots, underscores and dashes.
  name: String,
  /// An allowlist entry (`localhost:3000`, `*.corp.example.com:443`,
  /// `10.0.0.0/8:*`); repeat for more.
  #[arg(long = "allow", value_name = "ENTRY")]
  allow: Vec<String>,
  #[arg(long, default_value = "")]
  description: String,
  /// Minutes without an agent, while checks use the tunnel, before admins
  /// are told; 5 unless given.
  #[arg(long, value_name = "MINUTES", conflicts_with = "no_offline_alert")]
  offline_alert_minutes: Option<i32>,
  /// Never tell anyone the tunnel is offline.
  #[arg(long)]
  no_offline_alert: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct AllowlistArgs {
  /// The tunnel's name or id.
  tunnel: String,
  /// An entry of the new allowlist; repeat for more. The ones given replace
  /// the list.
  #[arg(long = "set", value_name = "ENTRY")]
  set: Vec<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct KeysArgs {
  #[command(subcommand)]
  command: KeysCommand,
}

#[derive(Debug, clap::Subcommand)]
enum KeysCommand {
  /// List a tunnel's keys that were not revoked.
  #[command(after_help = "Examples:
  ferricheck tunnels keys list office")]
  List(OneTunnel),
  /// Create a key and print it, once. The other keys keep working, so move
  /// the agents onto it, then revoke the old one.
  #[command(after_help = "Examples:
  ferricheck tunnels keys create office --name 2026-q4")]
  Create(KeyCreateArgs),
  /// Revoke a key, by name or id: no agent can connect with it again.
  /// Agents connected with it keep their sockets unless `--disconnect`
  /// drops them too.
  #[command(after_help = "Examples:
  ferricheck tunnels keys revoke office default
  ferricheck tunnels keys revoke office default --disconnect")]
  Revoke(KeyRevokeArgs),
}

#[derive(Debug, clap::Args)]
struct KeyCreateArgs {
  /// The tunnel's name or id.
  tunnel: String,
  /// What the key is for, such as the host or quarter it belongs to.
  #[arg(long)]
  name: String,
  /// When the key stops letting agents connect, as RFC 3339
  /// (`2027-01-31T00:00:00Z`).
  #[arg(long, value_name = "TIME")]
  expires_at: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct KeyRevokeArgs {
  /// The tunnel's name or id.
  tunnel: String,
  /// The key's name or id.
  key: String,
  /// Also drop the agents connected with it, as after a leak.
  #[arg(long)]
  disconnect: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: TunnelsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    TunnelsCommand::List(args) => list(args, out).await,
    TunnelsCommand::Get(args) => get(args, out).await,
    TunnelsCommand::Create(args) => create(args, out).await,
    TunnelsCommand::Allowlist(args) => allowlist(args, out).await,
    TunnelsCommand::Delete(args) => delete(args, out).await,
    TunnelsCommand::Keys(keys) => match keys.command {
      KeysCommand::List(args) => list_keys(args, out).await,
      KeysCommand::Create(args) => create_key(args, out).await,
      KeysCommand::Revoke(args) => revoke_key(args, out).await,
    },
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn id(entry: &Value) -> anyhow::Result<&str> {
  entry["id"].as_str().context("the control plane answered without an id")
}

/// The project's tunnel named `wanted` or with that id.
async fn find(remote: &Remote, project: &str, wanted: &str) -> anyhow::Result<Value> {
  let all = remote.send(Method::GET, &path(project, "tunnels"), None).await?;
  let wanted = wanted.trim();
  all
    .as_array()
    .into_iter()
    .flatten()
    .find(|tunnel| tunnel["id"] == wanted || tunnel["name"] == wanted.to_ascii_lowercase().as_str())
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("{project} has no tunnel `{wanted}`")).into())
}

/// `online`, `offline 14m`: the status as the list shows it.
fn status(tunnel: &Value) -> String {
  text(&tunnel["status"]).replace('_', " ")
}

/// `2 (5 of 6 sockets)`, or `-` with none online.
fn agents(tunnel: &Value) -> String {
  let online = tunnel["agentsOnline"].as_i64().unwrap_or(0);
  if online == 0 {
    return "-".to_owned();
  }
  format!(
    "{online} ({} of {} sockets)",
    tunnel["sockets"].as_i64().unwrap_or(0),
    tunnel["socketsWanted"].as_i64().unwrap_or(0)
  )
}

fn entries(value: &Value) -> String {
  let entries: Vec<&str> = value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  if entries.is_empty() {
    "-".to_owned()
  } else {
    entries.join(" ")
  }
}

async fn list(args: InProject, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnels = args.remote.send(Method::GET, &path(&project, "tunnels"), None).await?;
  let rows: Vec<Vec<String>> = tunnels
    .as_array()
    .into_iter()
    .flatten()
    .map(|tunnel| {
      vec![
        text(&tunnel["name"]),
        status(tunnel),
        agents(tunnel),
        entries(&tunnel["allowlist"]),
        tunnel["checks"].as_i64().unwrap_or(0).to_string(),
        if tunnel["ephemeral"] == true { "run" } else { "named" }.to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("{project} has no tunnels."));
  } else {
    out.line(table(&["NAME", "STATUS", "AGENTS", "REACHES", "CHECKS", "TYPE"], &rows));
  }
  Ok(tunnels)
}

async fn get(args: OneTunnel, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  let tunnel_id = id(&tunnel)?;
  let listed = args
    .remote
    .send(
      Method::GET,
      &path(&project, &format!("tunnels/{tunnel_id}/agents")),
      None,
    )
    .await?;
  let recent = &tunnel["recent"];
  out.line(format!(
    "{} is {}. It reaches {}.\n{} checks go through it. Last hour: {} connections, {} failed, {} refused.",
    text(&tunnel["name"]),
    status(&tunnel),
    entries(&tunnel["allowlist"]),
    tunnel["checks"].as_i64().unwrap_or(0),
    recent["connections"].as_i64().unwrap_or(0),
    recent["failed"].as_i64().unwrap_or(0),
    recent["refused"].as_i64().unwrap_or(0),
  ));
  let rows: Vec<Vec<String>> = listed
    .as_array()
    .into_iter()
    .flatten()
    .map(|agent| {
      vec![
        text(&agent["hostname"]),
        text(&agent["status"]),
        text(&agent["version"]),
        format!(
          "{} of {}",
          agent["sockets"].as_i64().unwrap_or(0),
          agent["socketsWanted"].as_i64().unwrap_or(0)
        ),
        text(&agent["keyName"]),
        text(&agent["connectedAt"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No agent has connected yet.");
  } else {
    out.line(String::new());
    out.line(table(&["AGENT", "STATUS", "VERSION", "SOCKETS", "KEY", "SINCE"], &rows));
  }
  Ok(json!({ "tunnel": tunnel, "agents": listed }))
}

async fn create(args: CreateArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let mut body = json!({ "name": args.name, "allowlist": args.allow, "description": args.description });
  if args.no_offline_alert {
    body["offlineAlertMinutes"] = Value::Null;
  } else if let Some(minutes) = args.offline_alert_minutes {
    body["offlineAlertMinutes"] = json!(minutes);
  }
  let created = args
    .remote
    .send(Method::POST, &path(&project, "tunnels"), Some(&body))
    .await?;
  let token = created["key"]["token"]
    .as_str()
    .context("the control plane answered without the key")?;
  out.line(format!(
    "Created tunnel {} in {project}. Its key is shown once:\n\n  {token}\n\nStart an agent inside the network:\n\n  FERRICHECK_URL={} FERRICHECK_TUNNEL_KEY={token} ferricheck tunnel",
    text(&created["tunnel"]["name"]),
    args.remote.base()?.as_str().trim_end_matches('/'),
  ));
  Ok(created)
}

async fn allowlist(args: AllowlistArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  if args.set.is_empty() {
    out.line(format!(
      "{} reaches {}.",
      text(&tunnel["name"]),
      entries(&tunnel["allowlist"])
    ));
    return Ok(tunnel["allowlist"].clone());
  }
  let changed = args
    .remote
    .send(
      Method::PATCH,
      &path(&project, &format!("tunnels/{}", id(&tunnel)?)),
      Some(&json!({ "allowlist": args.set })),
    )
    .await?;
  out.line(format!(
    "{} now reaches {}; its agents were told.",
    text(&changed["name"]),
    entries(&changed["allowlist"])
  ));
  Ok(changed["allowlist"].clone())
}

async fn delete(args: OneTunnel, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  args
    .remote
    .send(
      Method::DELETE,
      &path(&project, &format!("tunnels/{}", id(&tunnel)?)),
      None,
    )
    .await?;
  out.line(format!("Deleted tunnel {}.", text(&tunnel["name"])));
  Ok(json!({ "deleted": tunnel }))
}

async fn list_keys(args: OneTunnel, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  let keys = args
    .remote
    .send(
      Method::GET,
      &path(&project, &format!("tunnels/{}/keys", id(&tunnel)?)),
      None,
    )
    .await?;
  let rows: Vec<Vec<String>> = keys
    .as_array()
    .into_iter()
    .flatten()
    .map(|key| {
      vec![
        text(&key["name"]),
        format!("fct_…{}", key["lastFour"].as_str().unwrap_or_default()),
        key["agents"].as_i64().unwrap_or(0).to_string(),
        text(&key["lastUsedAt"]),
        key["expiresAt"].as_str().unwrap_or("never").to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("{} has no keys.", text(&tunnel["name"])));
  } else {
    out.line(table(&["NAME", "KEY", "AGENTS", "LAST USED", "EXPIRES"], &rows));
  }
  Ok(keys)
}

async fn create_key(args: KeyCreateArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  let body = json!({ "name": args.name, "expiresAt": args.expires_at });
  let created = args
    .remote
    .send(
      Method::POST,
      &path(&project, &format!("tunnels/{}/keys", id(&tunnel)?)),
      Some(&body),
    )
    .await?;
  let token = created["token"]
    .as_str()
    .context("the control plane answered without the key")?;
  out.line(format!(
    "Created key {} for {}. It is shown once:\n\n  {token}\n\nStart agents with FERRICHECK_TUNNEL_KEY set to it, then revoke the key they used before.",
    text(&created["key"]["name"]),
    text(&tunnel["name"]),
  ));
  Ok(created)
}

async fn revoke_key(args: KeyRevokeArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let tunnel = find(&args.remote, &project, &args.tunnel).await?;
  let tunnel_id = id(&tunnel)?;
  let keys = args
    .remote
    .send(Method::GET, &path(&project, &format!("tunnels/{tunnel_id}/keys")), None)
    .await?;
  let matching: Vec<&Value> = keys
    .as_array()
    .into_iter()
    .flatten()
    .filter(|key| key["id"] == args.key.as_str() || key["name"] == args.key.as_str())
    .collect();
  let key = match matching.as_slice() {
    [key] => *key,
    [] => {
      return Err(
        Failure::new(
          "not_found",
          format!("{} has no key `{}`", text(&tunnel["name"]), args.key),
        )
        .into(),
      );
    },
    _ => {
      return Err(
        Failure::new(
          "ambiguous",
          format!("{} keys are named `{}`; revoke one by its id", matching.len(), args.key),
        )
        .with_data(json!(matching))
        .into(),
      );
    },
  };
  args
    .remote
    .send(
      Method::DELETE,
      &path(
        &project,
        &format!("tunnels/{tunnel_id}/keys/{}?disconnect={}", id(key)?, args.disconnect),
      ),
      None,
    )
    .await?;
  out.line(format!(
    "Revoked key {} of {}{}.",
    text(&key["name"]),
    text(&tunnel["name"]),
    if args.disconnect {
      ", and dropped the agents connected with it"
    } else {
      ""
    }
  ));
  Ok(json!({ "revoked": key, "disconnect": args.disconnect }))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::{agents, entries};

  #[test]
  fn agents_read_with_their_sockets() {
    assert_eq!(agents(&json!({ "agentsOnline": 0 })), "-");
    assert_eq!(
      agents(&json!({ "agentsOnline": 2, "sockets": 5, "socketsWanted": 6 })),
      "2 (5 of 6 sockets)"
    );
    assert_eq!(
      entries(&json!(["localhost:3000", "10.0.0.0/8:*"])),
      "localhost:3000 10.0.0.0/8:*"
    );
  }
}
