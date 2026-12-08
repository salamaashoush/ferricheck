//! `ferricheck-server operator`: who runs the platform. Staff, and a role in
//! the operator's organization (`FERRICHECK_OPERATOR_ORG`), are granted here
//! and nowhere else: it runs where the control plane's database is, so
//! granting takes the host, not an account. Only a verified address is
//! granted, and every change is in the operator's audit log.

use ferricheck_core::Role;
use ferricheck_server::crypto::Crypto;
use ferricheck_server::engine::operator::{self, Change, Mailer, Operator};
use serde_json::Value;

use ferricheck_cli_common::output::{Output, table};

#[derive(Debug, clap::Args)]
pub struct OperatorArgs {
  #[arg(long, env = "DATABASE_URL", global = true, hide_env_values = true)]
  database_url: Option<String>,
  /// The operator's organization, as the control plane names it.
  #[arg(long, env = "FERRICHECK_OPERATOR_ORG", global = true)]
  operator_org: Option<String>,
  /// Seals the mail an owner is sent when a change leaves the network
  /// allowlist with no recovery code an owner holds.
  #[arg(long, env = "FERRICHECK_SECRET_KEY", global = true, hide_env_values = true)]
  secret_key: Option<String>,
  #[arg(
    long,
    env = "FERRICHECK_SECRET_KEYS_PREVIOUS",
    global = true,
    default_value = "",
    hide_env_values = true
  )]
  secret_keys_previous: String,
  /// Where that mail's links point.
  #[arg(
    long,
    env = "FERRICHECK_PUBLIC_URL",
    global = true,
    default_value = "http://localhost:3000"
  )]
  public_url: url::Url,
  /// Whether email is enabled on this server (`off` verifies unverified
  /// addresses when granting staff/roles).
  #[arg(
    long = "email",
    id = "email_mode",
    env = "FERRICHECK_EMAIL",
    value_enum,
    global = true,
    default_value_t = ferricheck_server::config::Email::Required
  )]
  email_mode: ferricheck_server::config::Email,
  #[command(subcommand)]
  command: OperatorCommand,
}

#[derive(Debug, clap::Subcommand)]
enum OperatorCommand {
  /// Make an account staff, give it a role in the operator's organization,
  /// or both.
  #[command(after_help = "Examples:
  ferricheck-server operator grant ops@example.com --staff --role owner
  ferricheck-server operator grant oncall@example.com --role member")]
  Grant(Grant),
  /// Take staff away from an account, its place in the operator's
  /// organization, or both.
  #[command(after_help = "Examples:
  ferricheck-server operator revoke ops@example.com --staff --role
  ferricheck-server operator revoke someone@example.com --staff")]
  Revoke(Revoke),
  /// Everyone who is staff or has a role in the operator's organization.
  List,
}

#[derive(Debug, clap::Args)]
struct Grant {
  email: String,
  /// Staff: every organization's plan, public locations, the admin page.
  #[arg(long)]
  staff: bool,
  /// The role to hold in the operator's organization.
  #[arg(long, value_parser = ["owner", "admin", "member", "viewer"])]
  role: Option<String>,
  /// Mark an unverified email address as verified before granting.
  #[arg(long)]
  verify: bool,
}

#[derive(Debug, clap::Args)]
struct Revoke {
  email: String,
  #[arg(long)]
  staff: bool,
  /// Take away the account's place in the operator's organization.
  #[arg(long)]
  role: bool,
}

fn crypto(secret_key: Option<&str>, previous: &str) -> anyhow::Result<Crypto> {
  let secret_key = secret_key.ok_or_else(|| {
    anyhow::anyhow!(
      "FERRICHECK_SECRET_KEY seals the mail owners are sent when a change leaves them without a recovery code"
    )
  })?;
  Crypto::new(secret_key, previous)
}

pub async fn run(args: OperatorArgs, out: Output) -> anyhow::Result<Value> {
  let database_url = args
    .database_url
    .ok_or_else(|| anyhow::anyhow!("DATABASE_URL names the control plane's database"))?;
  let org = args.operator_org.as_deref();
  let pool = sqlx::PgPool::connect(&database_url).await?;
  match args.command {
    OperatorCommand::Grant(grant) => {
      let change = Change {
        staff: grant.staff,
        role: grant.role.as_deref().map(role).transpose()?,
      };
      let verify = grant.verify || args.email_mode == ferricheck_server::config::Email::Off;
      let loaded_crypto = if change.role.is_some() {
        Some(crypto(args.secret_key.as_deref(), &args.secret_keys_previous)?)
      } else {
        None
      };
      let mailer = loaded_crypto.as_ref().map(|crypto| Mailer {
        crypto,
        public_url: &args.public_url,
      });
      let operator = operator::grant_with(&pool, mailer, org, grant.email.trim(), change, verify).await?;
      out.line(describe(&operator, org));
      Ok(serde_json::to_value(operator)?)
    },
    OperatorCommand::Revoke(revoke) => {
      let change = Change {
        staff: revoke.staff,
        role: revoke.role.then_some(Role::Member),
      };
      let loaded_crypto = if change.role.is_some() {
        Some(crypto(args.secret_key.as_deref(), &args.secret_keys_previous)?)
      } else {
        None
      };
      let mailer = loaded_crypto.as_ref().map(|crypto| Mailer {
        crypto,
        public_url: &args.public_url,
      });
      let operator = operator::revoke_with(&pool, mailer, org, revoke.email.trim(), change).await?;
      out.line(describe(&operator, org));
      Ok(serde_json::to_value(operator)?)
    },
    OperatorCommand::List => {
      let operators = operator::list_with(&pool, org).await?;
      let rows: Vec<Vec<String>> = operators
        .iter()
        .map(|operator| {
          vec![
            operator.email.clone(),
            if operator.staff { "staff" } else { "" }.to_owned(),
            operator.role.clone().unwrap_or_default(),
          ]
        })
        .collect();
      if rows.is_empty() {
        out.line("Nobody is staff or in the operator's organization.");
      } else {
        out.line(table(&["ACCOUNT", "STAFF", org.unwrap_or("ORG")], &rows));
      }
      Ok(serde_json::to_value(operators)?)
    },
  }
}

fn role(name: &str) -> anyhow::Result<Role> {
  Ok(match name {
    "owner" => Role::Owner,
    "admin" => Role::Admin,
    "member" => Role::Member,
    "viewer" => Role::Viewer,
    other => anyhow::bail!("{other} is not a role in the operator's organization"),
  })
}

fn describe(operator: &Operator, org: Option<&str>) -> String {
  let staff = if operator.staff { "staff" } else { "not staff" };
  match (&operator.role, org) {
    (Some(role), Some(org)) => format!("{} is {staff}, {role} of {org}.", operator.email),
    (None, Some(org)) => format!("{} is {staff}, with no place in {org}.", operator.email),
    _ => format!("{} is {staff}.", operator.email),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use clap::Parser;

  #[derive(Debug, Parser)]
  struct Harness {
    #[command(flatten)]
    operator: OperatorArgs,
  }

  #[test]
  fn grant_and_revoke_email_positional_do_not_collide_with_email_mode_flag() {
    let grant = Harness::try_parse_from([
      "operator",
      "grant",
      "ops@example.com",
      "--staff",
      "--role",
      "owner",
      "--email",
      "off",
    ])
    .expect("operator grant should parse");
    assert_eq!(grant.operator.email_mode, ferricheck_server::config::Email::Off);
    match grant.operator.command {
      OperatorCommand::Grant(g) => {
        assert_eq!(g.email, "ops@example.com");
        assert!(g.staff);
        assert_eq!(g.role.as_deref(), Some("owner"));
      },
      other => panic!("unexpected command: {other:?}"),
    }

    let revoke = Harness::try_parse_from(["operator", "revoke", "ops@example.com", "--staff"])
      .expect("operator revoke should parse");
    match revoke.operator.command {
      OperatorCommand::Revoke(r) => {
        assert_eq!(r.email, "ops@example.com");
        assert!(r.staff);
      },
      other => panic!("unexpected command: {other:?}"),
    }
  }
}
