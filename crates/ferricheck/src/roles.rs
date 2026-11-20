//! `ferricheck roles`: the organization's custom roles, made of the actions
//! the built-in roles are made of.

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct RolesArgs {
  #[command(subcommand)]
  command: RolesCommand,
}

#[derive(Debug, clap::Subcommand)]
enum RolesCommand {
  /// List the custom roles, what each reads as, its actions and who holds
  /// it.
  #[command(after_help = "Examples:
  ferricheck roles list")]
  List(Plain),
  /// Define a role: a name, what it reads as, and the actions it may take
  /// across the organization and in each project it reaches.
  #[command(after_help = "Examples:
  ferricheck roles create Responder --base viewer --project-action checks.run --project-action incidents.respond
  ferricheck roles create Auditor --base guest --org-action audit.read")]
  Create(RoleFields),
  /// Change a role; every holder has the new actions from their next
  /// request. Lists given replace the role's.
  #[command(after_help = "Examples:
  ferricheck roles edit Responder --project-action checks.run")]
  Edit(EditRole),
  /// Delete a role. One in use needs the role its holders move to: admin,
  /// member, viewer or another custom role's name.
  #[command(after_help = "Examples:
  ferricheck roles delete Responder --replacement viewer")]
  Delete(DeleteRole),
}

#[derive(Debug, clap::Args)]
struct Plain {
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RoleFields {
  /// The role's name.
  name: String,
  #[arg(long, default_value = "")]
  description: String,
  /// `viewer` (reads every project open to the organization) or `guest`
  /// (reads only the projects it is given).
  #[arg(long, default_value = "viewer")]
  base: String,
  /// An action across the organization, such as `audit.read`; repeat for
  /// more.
  #[arg(long = "org-action", value_name = "ACTION")]
  org_actions: Vec<String>,
  /// An action in each project the holder reaches, such as `checks.run`;
  /// repeat for more.
  #[arg(long = "project-action", value_name = "ACTION")]
  project_actions: Vec<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct EditRole {
  /// The role's name or id.
  role: String,
  #[arg(long)]
  name: Option<String>,
  #[arg(long)]
  description: Option<String>,
  #[arg(long)]
  base: Option<String>,
  #[arg(long = "org-action", value_name = "ACTION")]
  org_actions: Option<Vec<String>>,
  #[arg(long = "project-action", value_name = "ACTION")]
  project_actions: Option<Vec<String>>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct DeleteRole {
  /// The role's name or id.
  role: String,
  /// Where its holders move: `admin`, `member`, `viewer`, or another
  /// custom role's name or id.
  #[arg(long)]
  replacement: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: RolesArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    RolesCommand::List(args) => list(&args.remote, out).await,
    RolesCommand::Create(args) => {
      let role = args
        .remote
        .send(
          Method::POST,
          "roles",
          Some(
            &json!({ "name": args.name, "description": args.description, "base": args.base,
                        "orgActions": args.org_actions, "projectActions": args.project_actions }),
          ),
        )
        .await?;
      out.line(format!("Created {}.", text(&role["name"])));
      Ok(role)
    },
    RolesCommand::Edit(args) => {
      let found = find(&args.remote, &args.role).await?;
      let mut body = json!({});
      if let Some(name) = args.name {
        body["name"] = json!(name);
      }
      if let Some(description) = args.description {
        body["description"] = json!(description);
      }
      if let Some(base) = args.base {
        body["base"] = json!(base);
      }
      if let Some(actions) = args.org_actions {
        body["orgActions"] = json!(actions);
      }
      if let Some(actions) = args.project_actions {
        body["projectActions"] = json!(actions);
      }
      let role = args
        .remote
        .send(Method::PATCH, &format!("roles/{}", text(&found["id"])), Some(&body))
        .await?;
      out.line(format!("Saved {}.", text(&role["name"])));
      Ok(role)
    },
    RolesCommand::Delete(args) => {
      let found = find(&args.remote, &args.role).await?;
      let replacement = match args.replacement.as_deref() {
        None => None,
        Some(builtin @ ("admin" | "member" | "viewer")) => Some(builtin.to_owned()),
        Some(other) => Some(text(&find(&args.remote, other).await?["id"])),
      };
      let path = match &replacement {
        Some(to) => format!("roles/{}?replacement={to}", text(&found["id"])),
        None => format!("roles/{}", text(&found["id"])),
      };
      args.remote.send(Method::DELETE, &path, None).await?;
      out.line(format!("Deleted {}.", text(&found["name"])));
      Ok(json!({ "deleted": found["id"], "replacement": replacement }))
    },
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

/// The organization's role with this name (any case) or id.
async fn find(remote: &Remote, wanted: &str) -> anyhow::Result<Value> {
  let roles = remote.every("roles").await?;
  roles
    .as_array()
    .into_iter()
    .flatten()
    .find(|role| {
      role["id"] == wanted
        || role["name"]
          .as_str()
          .is_some_and(|name| name.eq_ignore_ascii_case(wanted.trim()))
    })
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("no custom role {wanted}")).into())
}

fn holders(role: &Value) -> i64 {
  ["members", "groups", "invitations", "keys", "projectMembers"]
    .iter()
    .map(|field| role["holders"][field].as_i64().unwrap_or(0))
    .sum()
}

async fn list(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let roles = remote.every("roles").await?;
  let names = |list: &Value| {
    let names: Vec<&str> = list
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    if names.is_empty() {
      "-".to_owned()
    } else {
      names.join(", ")
    }
  };
  let rows: Vec<Vec<String>> = roles
    .as_array()
    .into_iter()
    .flatten()
    .map(|role| {
      vec![
        text(&role["name"]),
        text(&role["base"]),
        names(&role["orgActions"]),
        names(&role["projectActions"]),
        holders(role).to_string(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No custom roles.");
  } else {
    out.line(table(
      &["NAME", "READS AS", "ORGANIZATION", "PROJECTS", "HOLDERS"],
      &rows,
    ));
  }
  Ok(roles)
}
