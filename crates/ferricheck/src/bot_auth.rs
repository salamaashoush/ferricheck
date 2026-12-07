//! `ferricheck bot-auth`: list, rotate, and revoke a project's RFC 9421 Web
//! Bot Auth Ed25519 signing keys. Uses
//! `/api/v1/orgs/{org}/projects/{project}/bot-auth/keys`.

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct BotAuthArgs {
  #[command(subcommand)]
  command: BotAuthCommand,
}

#[derive(Debug, clap::Subcommand)]
enum BotAuthCommand {
  /// List the project's Web Bot Auth signing keys and public directory URL.
  #[command(after_help = "Examples:
  ferricheck bot-auth list --project storefront
  ferricheck bot-auth list --project storefront --output json")]
  List(ListArgs),
  /// Generate and activate a new Ed25519 signing key, retiring the current active key.
  #[command(after_help = "Examples:
  ferricheck bot-auth rotate --project storefront
  ferricheck bot-auth rotate --grace-hours 48 --project storefront")]
  Rotate(RotateArgs),
  /// Immediately revoke a signing key by its JWK thumbprint or UUID.
  #[command(after_help = "Examples:
  ferricheck bot-auth revoke 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Revoke(RevokeArgs),
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RotateArgs {
  /// Hours the previously active key remains in `retiring` state before expiring (1 to 720, default 24).
  #[arg(long, value_name = "HOURS")]
  grace_hours: Option<i64>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RevokeArgs {
  /// The signing key's RFC 7638 JWK thumbprint or UUID.
  key_id: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: BotAuthArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    BotAuthCommand::List(args) => list(args, out).await,
    BotAuthCommand::Rotate(args) => rotate(args, out).await,
    BotAuthCommand::Revoke(args) => revoke(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn encode_segment(value: &str) -> String {
  url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let response = args
    .remote
    .send(Method::GET, &path(&project, "bot-auth/keys"), None)
    .await?;
  if let Some(dir) = response["directoryUrl"].as_str() {
    out.line(format!("Directory: {dir}"));
  }
  let rows: Vec<Vec<String>> = response["items"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|key| {
      vec![
        text(&key["keyId"]),
        text(&key["state"]),
        text(&key["algorithm"]),
        text(&key["createdAt"]),
        text(&key["expiresAt"]),
        text(&key["revokedAt"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!(
      "No Web Bot Auth signing keys in {project}. Run `ferricheck bot-auth rotate --project {project}` to create one."
    ));
  } else {
    out.line(table(
      &["KEY ID", "STATE", "ALGORITHM", "CREATED", "EXPIRES", "REVOKED"],
      &rows,
    ));
  }
  Ok(response)
}

async fn rotate(args: RotateArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let body = match args.grace_hours {
    Some(hours) => json!({ "gracePeriodHours": hours }),
    None => json!({}),
  };
  let key = args
    .remote
    .send(Method::POST, &path(&project, "bot-auth/keys/rotate"), Some(&body))
    .await?;
  out.line(format!(
    "Activated Web Bot Auth signing key {} ({}).",
    text(&key["keyId"]),
    text(&key["algorithm"]),
  ));
  if let Some(dir) = key["directoryUrl"].as_str() {
    out.line(format!("Directory: {dir}"));
  }
  Ok(key)
}

async fn revoke(args: RevokeArgs, out: Output) -> anyhow::Result<Value> {
  let key_id = args.key_id.trim();
  if key_id.is_empty() {
    return Err(Failure::new("invalid", "key_id must not be empty").into());
  }
  let project = args.project.resolve(&args.remote).await?;
  let encoded = encode_segment(key_id);
  let key = args
    .remote
    .send(
      Method::POST,
      &path(&project, &format!("bot-auth/keys/{encoded}/revoke")),
      None,
    )
    .await?;
  out.line(format!(
    "Revoked Web Bot Auth signing key {} at {}.",
    text(&key["keyId"]),
    text(&key["revokedAt"]),
  ));
  Ok(key)
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;

  #[test]
  fn parses_bot_auth_subcommands() {
    assert!(crate::Cli::try_parse_from(["ferricheck", "bot-auth", "list", "--project", "web"]).is_ok());

    let rotate = crate::Cli::try_parse_from([
      "ferricheck",
      "bot-auth",
      "rotate",
      "--grace-hours",
      "48",
      "--project",
      "web",
    ])
    .unwrap();
    let crate::Command::BotAuth(BotAuthArgs {
      command: BotAuthCommand::Rotate(args),
    }) = rotate.command
    else {
      panic!("expected bot-auth rotate");
    };
    assert_eq!(args.grace_hours, Some(48));

    let revoke = crate::Cli::try_parse_from([
      "ferricheck",
      "bot-auth",
      "revoke",
      "jwk-thumbprint-123",
      "--project",
      "web",
    ])
    .unwrap();
    let crate::Command::BotAuth(BotAuthArgs {
      command: BotAuthCommand::Revoke(args),
    }) = revoke.command
    else {
      panic!("expected bot-auth revoke");
    };
    assert_eq!(args.key_id, "jwk-thumbprint-123");
  }
}
