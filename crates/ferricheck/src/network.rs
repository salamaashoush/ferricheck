//! `ferricheck network`: the organization's network allowlist, the
//! addresses its members, keys and agents may reach it from.

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct NetworkArgs {
  #[command(subcommand)]
  command: NetworkCommand,
}

#[derive(Debug, clap::Subcommand)]
enum NetworkCommand {
  /// Show the list, and whether it admits the address this command comes
  /// from.
  #[command(after_help = "Examples:
  ferricheck network show")]
  Show(Plain),
  /// Replace the list. Each entry is an address or a CIDR range, with an
  /// optional note after `=`. A list leaving out this command's own
  /// address needs `--confirm`, and a list naming any network is saved
  /// only while an owner holds the organization's recovery code (an owner
  /// takes it, signed in, under Settings, Network).
  #[command(after_help = "Examples:
  ferricheck network set 203.0.113.0/24=Office 2001:db8::/32=VPN")]
  Set(SetArgs),
  /// Clear the list, admitting every address again.
  #[command(after_help = "Examples:
  ferricheck network clear")]
  Clear(Plain),
}

#[derive(Debug, clap::Args)]
struct Plain {
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct SetArgs {
  /// `CIDR` or `CIDR=NOTE`.
  #[arg(required = true, value_name = "CIDR[=NOTE]")]
  entries: Vec<String>,
  /// Save it even though it leaves out the address this command comes
  /// from, ending its access from there.
  #[arg(long)]
  confirm: bool,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: NetworkArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    NetworkCommand::Show(args) => {
      let settings = args.remote.send(Method::GET, "network", None).await?;
      show(&settings, out);
      Ok(settings)
    },
    NetworkCommand::Set(args) => {
      let entries: Vec<Value> = args
        .entries
        .iter()
        .map(|entry| match entry.split_once('=') {
          Some((cidr, note)) => json!({ "cidr": cidr.trim(), "note": note.trim() }),
          None => json!({ "cidr": entry.trim() }),
        })
        .collect();
      save(&args.remote, entries, args.confirm, out).await
    },
    NetworkCommand::Clear(args) => save(&args.remote, Vec::new(), false, out).await,
  }
}

async fn save(remote: &Remote, entries: Vec<Value>, confirm: bool, out: Output) -> anyhow::Result<Value> {
  let settings = remote
    .send(
      Method::PUT,
      "network",
      Some(&json!({ "entries": entries, "confirm": confirm })),
    )
    .await?;
  show(&settings, out);
  if let Some(code) = settings["recoveryCode"].as_str() {
    out.line(format!(
      "\nRecovery code, shown once: {code}\nKeep it outside the networks listed: it reopens this list for an owner it shuts out."
    ));
  }
  Ok(settings)
}

fn show(settings: &Value, out: Output) {
  let rows: Vec<Vec<String>> = settings["entries"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|entry| {
      vec![
        entry["cidr"].as_str().unwrap_or("-").to_owned(),
        entry["note"]
          .as_str()
          .filter(|note| !note.is_empty())
          .unwrap_or("-")
          .to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("Every address is admitted.");
  } else {
    out.line(table(&["NETWORK", "NOTE"], &rows));
  }
  if let Some(address) = settings["yourAddress"].as_str() {
    let inside = if settings["youAreInside"] == true {
      "admitted"
    } else {
      "outside the list"
    };
    out.line(format!("This command came from {address}, {inside}."));
  }
}
