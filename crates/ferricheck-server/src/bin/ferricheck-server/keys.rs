//! `ferricheck-server keys`: the operator's view of encryption at rest.
//! Rotating `FERRICHECK_SECRET_KEY` is two deploys: add the new key to
//! `FERRICHECK_SECRET_KEYS_PREVIOUS` everywhere, then make it the active key
//! and the old one previous. Every replica then rewraps data keys under the
//! new one; this command says when nothing is left under the old key, so it
//! can be dropped from configuration.

use serde_json::Value;

use ferricheck_cli_common::output::{Output, table};

#[derive(Debug, clap::Args)]
pub struct KeysArgs {
  #[command(subcommand)]
  command: KeysCommand,
}

#[derive(Debug, clap::Subcommand)]
enum KeysCommand {
  /// Data keys per operator key, TOTP secrets still under an earlier key,
  /// and organizations moving values off a retired data key.
  Status(StatusArgs),
}

#[derive(Debug, clap::Args)]
struct StatusArgs {
  #[arg(long, env = "DATABASE_URL")]
  database_url: String,
  #[arg(long, env = "FERRICHECK_SECRET_KEY", hide_env_values = true)]
  secret_key: String,
  #[arg(
    long,
    env = "FERRICHECK_SECRET_KEYS_PREVIOUS",
    default_value = "",
    hide_env_values = true
  )]
  secret_keys_previous: String,
}

pub async fn run(args: KeysArgs, out: Output) -> anyhow::Result<Value> {
  let KeysCommand::Status(args) = args.command;
  let pool = sqlx::PgPool::connect(&args.database_url).await?;
  let crypto = ferricheck_server::crypto::Crypto::new(&args.secret_key, &args.secret_keys_previous)?;
  let status = ferricheck_server::engine::encryption::status(&pool, &crypto).await?;
  out.line(format!("Active operator key {}.", status.active));
  let rows: Vec<Vec<String>> = status
    .data_keys
    .iter()
    .map(|(id, count)| {
      let role = if *id == status.active {
        "active"
      } else if status.missing.contains(id) {
        "not configured"
      } else {
        "previous"
      };
      vec![id.clone(), role.to_owned(), count.to_string()]
    })
    .collect();
  if !rows.is_empty() {
    out.line(table(&["OPERATOR KEY", "", "DATA KEYS"], &rows));
  }
  if status.stale_totp_secrets > 0 {
    out.line(format!(
      "{} TOTP secrets are still under an earlier key.",
      status.stale_totp_secrets
    ));
  }
  if status.stale_push_keys > 0 {
    out.line(format!(
      "{} web push keys are still under an earlier key.",
      status.stale_push_keys
    ));
  }
  for (org, left) in &status.rotations {
    out.line(format!("{org} is moving {left} values to its new data key."));
  }
  let done = status.data_keys.iter().all(|(id, _)| *id == status.active)
    && status.stale_totp_secrets == 0
    && status.stale_push_keys == 0;
  out.line(if done {
    "Nothing is under an earlier operator key; it can leave FERRICHECK_SECRET_KEYS_PREVIOUS."
  } else {
    "Some values are still under an earlier operator key; keep it in FERRICHECK_SECRET_KEYS_PREVIOUS."
  });
  Ok(serde_json::to_value(status)?)
}
