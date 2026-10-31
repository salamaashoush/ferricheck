//! `ferricheck locations`: where checks run, which projects a private
//! location runs the work of, and the keys runners join one with. The same
//! API the web app's location pages use.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct LocationsArgs {
  #[command(subcommand)]
  command: LocationsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum LocationsCommand {
  /// List the organization's locations and the shared ones: status, runners
  /// online of total, and the versions those runners run.
  #[command(after_help = "Examples:
  ferricheck locations list
  ferricheck locations list --output json")]
  List(ListArgs),
  /// Show which projects a location runs the work of, or set it: every
  /// project, or the ones named. Limiting it is refused while checks of a
  /// project left out run there.
  #[command(after_help = "Examples:
  ferricheck locations projects office
  ferricheck locations projects office --project payments --project storefront
  ferricheck locations projects office --all")]
  Projects(ProjectsArgs),
  /// The keys runners join a private location with.
  Keys(KeysArgs),
}

#[derive(Debug, clap::Args)]
struct ProjectsArgs {
  /// The location's ID (its slug) or UUID.
  location: String,
  /// Let every project use it.
  #[arg(long, conflicts_with = "projects")]
  all: bool,
  /// A project that may use it, by slug; repeat for more. The ones named
  /// replace those chosen before.
  #[arg(long = "project", value_name = "PROJECT")]
  projects: Vec<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ListArgs {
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
  /// List a location's keys that were not revoked.
  #[command(after_help = "Examples:
  ferricheck locations keys list office")]
  List(KeyListArgs),
  /// Create a key and print it, once. Start runners with
  /// `FERRICHECK_LOCATION_KEY` set to it; each process registers as a
  /// runner of its own.
  #[command(after_help = "Examples:
  ferricheck locations keys create office --name k8s
  ferricheck locations keys create office --name gpu-pool --label gpu --label region:eu")]
  Create(KeyCreateArgs),
  /// Revoke a key, by name or id: no runner can register with it again.
  /// Runners that already joined keep working unless `--disconnect` removes
  /// them too.
  #[command(after_help = "Examples:
  ferricheck locations keys revoke office k8s
  ferricheck locations keys revoke office k8s --disconnect")]
  Revoke(KeyRevokeArgs),
}

#[derive(Debug, clap::Args)]
struct KeyListArgs {
  /// The location's ID (its slug) or UUID.
  location: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct KeyCreateArgs {
  /// The location's ID (its slug) or UUID.
  location: String,
  /// What the key is for, such as the deployment that holds it.
  #[arg(long)]
  name: String,
  /// A label every runner joining with the key carries; repeat for more.
  #[arg(long = "label", value_name = "LABEL")]
  labels: Vec<String>,
  /// When the key stops letting runners register, as RFC 3339
  /// (`2027-01-31T00:00:00Z`); runners that joined keep working.
  #[arg(long, value_name = "TIME")]
  expires_at: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct KeyRevokeArgs {
  /// The location's ID (its slug) or UUID.
  location: String,
  /// The key's name or id.
  key: String,
  /// Also remove the runners that joined with the key, as after a leak.
  #[arg(long)]
  disconnect: bool,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: LocationsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    LocationsCommand::List(args) => list(&args.remote, out).await,
    LocationsCommand::Projects(args) => projects(args, out).await,
    LocationsCommand::Keys(keys) => match keys.command {
      KeysCommand::List(args) => list_keys(args, out).await,
      KeysCommand::Create(args) => create_key(args, out).await,
      KeysCommand::Revoke(args) => revoke_key(args, out).await,
    },
  }
}

/// The location whose slug or id is `wanted`.
pub async fn find(remote: &Remote, wanted: &str) -> anyhow::Result<Value> {
  let all = remote.send(Method::GET, "locations", None).await?;
  all
    .as_array()
    .into_iter()
    .flatten()
    .find(|location| location["slug"] == wanted || location["id"] == wanted)
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("there is no location `{wanted}`")).into())
}

pub fn id(entry: &Value) -> anyhow::Result<&str> {
  entry["id"].as_str().context("the control plane answered without an id")
}

async fn list(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let locations = remote.send(Method::GET, "locations", None).await?;
  let rows: Vec<Vec<String>> = locations
    .as_array()
    .into_iter()
    .flatten()
    .map(|location| {
      vec![
        text(&location["slug"]),
        text(&location["name"]),
        text(&location["status"]).replace('_', " "),
        format!(
          "{}/{}",
          location["runnersOnline"].as_i64().unwrap_or(0),
          location["runnersTotal"].as_i64().unwrap_or(0)
        ),
        version_spread(&location["versions"]),
        if location["private"] == true {
          "private"
        } else {
          "shared"
        }
        .to_owned(),
        granted(&location["grant"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No locations.");
  } else {
    out.line(table(
      &["ID", "NAME", "STATUS", "RUNNERS", "VERSIONS", "TYPE", "PROJECTS"],
      &rows,
    ));
  }
  Ok(locations)
}

/// `every`, or the slugs of the projects chosen, with a count of those the
/// credentials do not reach.
fn granted(grant: &Value) -> String {
  if grant["allProjects"] != false {
    return "every".to_owned();
  }
  let mut named: Vec<String> = grant["projects"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|project| project["slug"].as_str().map(str::to_owned))
    .collect();
  let hidden = grant["hiddenProjects"].as_i64().unwrap_or(0);
  if hidden > 0 {
    named.push(format!("{hidden} more"));
  }
  if named.is_empty() {
    "none".to_owned()
  } else {
    named.join(",")
  }
}

async fn projects(args: ProjectsArgs, out: Output) -> anyhow::Result<Value> {
  let location = find(&args.remote, &args.location).await?;
  let path = format!("locations/{}/grant", id(&location)?);
  let slug = text(&location["slug"]);
  let grant = if args.all || !args.projects.is_empty() {
    let body = json!({ "allProjects": args.all, "projects": args.projects });
    let grant = args.remote.send(Method::PUT, &path, Some(&body)).await?;
    out.line(format!("{slug} now runs the work of {}.", described(&grant)));
    grant
  } else {
    let grant = args.remote.send(Method::GET, &path, None).await?;
    out.line(format!("{slug} runs the work of {}.", described(&grant)));
    grant
  };
  Ok(grant)
}

fn described(grant: &Value) -> String {
  match granted(grant).as_str() {
    "every" => "every project".to_owned(),
    "none" => "no project".to_owned(),
    some => some.replace(',', ", "),
  }
}

/// `0.9.0`, `0.8.2 to 0.9.0` across the online runners (the API lists them
/// oldest first), or `-` with none online.
fn version_spread(versions: &Value) -> String {
  let versions: Vec<&str> = versions
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  match versions.as_slice() {
    [] => "-".to_owned(),
    [only] => (*only).to_owned(),
    [oldest, .., newest] => format!("{oldest} to {newest}"),
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

async fn list_keys(args: KeyListArgs, out: Output) -> anyhow::Result<Value> {
  let location = find(&args.remote, &args.location).await?;
  let keys = args
    .remote
    .send(Method::GET, &format!("locations/{}/keys", id(&location)?), None)
    .await?;
  let rows: Vec<Vec<String>> = keys
    .as_array()
    .into_iter()
    .flatten()
    .map(|key| {
      vec![
        text(&key["name"]),
        format!("fcl_…{}", key["lastFour"].as_str().unwrap_or_default()),
        labels(&key["labels"]),
        key["runners"].as_i64().unwrap_or(0).to_string(),
        text(&key["lastUsedAt"]),
        key["expiresAt"].as_str().unwrap_or("never").to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("{} has no keys.", text(&location["slug"])));
  } else {
    out.line(table(
      &["NAME", "KEY", "LABELS", "RUNNERS", "LAST USED", "EXPIRES"],
      &rows,
    ));
  }
  Ok(keys)
}

pub fn labels(value: &Value) -> String {
  let labels: Vec<&str> = value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  if labels.is_empty() {
    "-".to_owned()
  } else {
    labels.join(",")
  }
}

async fn create_key(args: KeyCreateArgs, out: Output) -> anyhow::Result<Value> {
  let location = find(&args.remote, &args.location).await?;
  let body = json!({ "name": args.name, "labels": args.labels, "expiresAt": args.expires_at });
  let created = args
    .remote
    .send(Method::POST, &format!("locations/{}/keys", id(&location)?), Some(&body))
    .await?;
  let token = created["token"]
    .as_str()
    .context("the control plane answered without the key")?;
  out.line(format!(
    "Created key {} for {}. It is shown once:\n\n  {token}\n\nStart runners with FERRICHECK_LOCATION_KEY set to it.",
    text(&created["key"]["name"]),
    text(&location["slug"]),
  ));
  Ok(created)
}

async fn revoke_key(args: KeyRevokeArgs, out: Output) -> anyhow::Result<Value> {
  let location = find(&args.remote, &args.location).await?;
  let location_id = id(&location)?;
  let keys = args
    .remote
    .send(Method::GET, &format!("locations/{location_id}/keys"), None)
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
          format!("{} has no key `{}`", text(&location["slug"]), args.key),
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
  let key_id = id(key)?;
  args
    .remote
    .send(
      Method::DELETE,
      &format!("locations/{location_id}/keys/{key_id}?disconnect={}", args.disconnect),
      None,
    )
    .await?;
  out.line(format!(
    "Revoked key {} of {}{}.",
    text(&key["name"]),
    text(&location["slug"]),
    if args.disconnect {
      ", and removed the runners that joined with it"
    } else {
      ""
    }
  ));
  Ok(json!({ "revoked": key, "disconnect": args.disconnect }))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::{granted, version_spread};

  #[test]
  fn the_version_spread_runs_from_oldest_to_newest() {
    assert_eq!(version_spread(&json!([])), "-");
    assert_eq!(version_spread(&json!(["0.9.0"])), "0.9.0");
    assert_eq!(version_spread(&json!(["0.8.2", "0.8.9", "0.9.0"])), "0.8.2 to 0.9.0");
  }

  #[test]
  fn a_grant_reads_as_every_project_or_the_ones_chosen() {
    assert_eq!(
      granted(&json!({ "allProjects": true, "projects": [], "hiddenProjects": 0 })),
      "every"
    );
    assert_eq!(
      granted(&json!({ "allProjects": false, "projects": [], "hiddenProjects": 0 })),
      "none"
    );
    assert_eq!(
      granted(
        &json!({ "allProjects": false, "projects": [{ "slug": "payments" }, { "slug": "web" }],
                       "hiddenProjects": 2 })
      ),
      "payments,web,2 more"
    );
  }
}
