//! `ferricheck share`: a link to a run, a suite run, an incident or an
//! ended session's recording that someone outside the organization opens
//! without signing in, read only, until it expires or is revoked.

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::Output;
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct ShareArgs {
  #[command(subcommand)]
  command: ShareCommand,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Kind {
  Run,
  SuiteRun,
  Incident,
  /// An ended session's recording.
  Session,
}

impl Kind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Run => "run",
      Self::SuiteRun => "suite_run",
      Self::Incident => "incident",
      Self::Session => "session",
    }
  }
}

#[derive(Debug, clap::Subcommand)]
enum ShareCommand {
  /// Make a link and print it; it is shown this once.
  #[command(after_help = "Examples:
  ferricheck share create run 0192a3b4-0000-7000-8000-000000000000 --days 3
  ferricheck share create incident 0192a3b4-0000-7000-8000-000000000001 --project storefront")]
  Create(CreateArgs),
  /// The project's links: what each shares, who made it, when it expires
  /// and when it was last opened.
  List(ListArgs),
  /// Stop a link opening, at once.
  Revoke(RevokeArgs),
}

#[derive(Debug, clap::Args)]
struct CreateArgs {
  /// What to share.
  #[arg(value_enum)]
  kind: Kind,
  /// Its id.
  id: uuid::Uuid,
  /// Days the link opens, within the plan's longest (default 7).
  #[arg(long)]
  days: Option<u32>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RevokeArgs {
  /// The link's id, as `share list` prints it.
  id: uuid::Uuid,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: ShareArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    ShareCommand::Create(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let made = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, "share-links"),
          Some(&json!({ "kind": args.kind.as_str(), "objectId": args.id, "expiresInDays": args.days })),
        )
        .await?;
      if let Some(url) = made["url"].as_str() {
        out.line(url);
      }
      Ok(made)
    },
    ShareCommand::List(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let links = args.remote.every(&projects::path(&project, "share-links")).await?;
      for link in links.as_array().into_iter().flatten() {
        let opened = link["lastOpenedAt"]
          .as_str()
          .map_or_else(|| "never opened".to_owned(), |at| format!("last opened {at}"));
        out.line(format!(
          "{}\t{} {}\t{}\tby {}\t{}",
          link["id"].as_str().unwrap_or_default(),
          link["kind"].as_str().unwrap_or_default(),
          link["title"].as_str().unwrap_or("(gone)"),
          link["status"].as_str().unwrap_or_default(),
          link["createdBy"].as_str().unwrap_or("someone"),
          opened,
        ));
      }
      Ok(links)
    },
    ShareCommand::Revoke(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let revoked = args
        .remote
        .send(
          Method::DELETE,
          &projects::path(&project, &format!("share-links/{}", args.id)),
          None,
        )
        .await?;
      out.line(format!("share link {} no longer opens", args.id));
      Ok(revoked)
    },
  }
}
