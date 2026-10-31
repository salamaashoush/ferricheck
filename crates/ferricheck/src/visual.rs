//! `ferricheck visual`: baselines ferricheck keeps for a project's
//! screenshots. `merge` moves a branch's approved baselines onto the
//! project's default branch, which CI runs once the branch is merged.

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::Output;
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct VisualArgs {
  #[command(subcommand)]
  command: VisualCommand,
}

#[derive(Debug, clap::Subcommand)]
enum VisualCommand {
  /// Move a branch's approved baselines onto the project's default branch,
  /// replacing those of the same screenshots. The branch is left with none.
  #[command(after_help = "Examples:
  ferricheck visual merge --project web --branch feature/checkout --dry-run
  ferricheck visual merge --project web --branch \"$MERGED_BRANCH\"")]
  Merge(MergeArgs),
}

#[derive(Debug, clap::Args)]
struct MergeArgs {
  #[command(flatten)]
  project: ProjectArg,
  /// The branch whose baselines move.
  #[arg(long)]
  branch: String,
  /// Print what would move without moving it.
  #[arg(long)]
  dry_run: bool,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: VisualArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    VisualCommand::Merge(args) => merge(args, out).await,
  }
}

async fn merge(args: MergeArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let body = json!({ "branch": args.branch, "dryRun": args.dry_run });
  let merged = args
    .remote
    .send(Method::POST, &projects::path(&project, "visual/merge"), Some(&body))
    .await?;
  out.line(format!("{} in {project}", merge_line(&merged)));
  Ok(merged)
}

/// `moved 3 baselines from feature/x onto main (1 added, 2 replaced)`.
fn merge_line(merged: &Value) -> String {
  let count = |field: &str| merged[field].as_u64().unwrap_or(0);
  let total = count("added") + count("replaced");
  let (branch, into) = (
    merged["branch"].as_str().unwrap_or("?"),
    merged["into"].as_str().unwrap_or("?"),
  );
  let verb = if merged["dryRun"] == true {
    "would move"
  } else {
    "moved"
  };
  if total == 0 {
    return format!("{branch} has no baselines to merge into {into}");
  }
  format!(
    "{verb} {total} baseline{} from {branch} onto {into} ({} added, {} replaced)",
    if total == 1 { "" } else { "s" },
    count("added"),
    count("replaced")
  )
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::merge_line;

  #[test]
  fn a_merge_reads_as_what_moved() {
    let merged = json!({ "branch": "feature/x", "into": "main", "added": 1, "replaced": 2, "dryRun": false });
    assert_eq!(
      merge_line(&merged),
      "moved 3 baselines from feature/x onto main (1 added, 2 replaced)"
    );
    let dry = json!({ "branch": "feature/x", "into": "main", "added": 1, "replaced": 0, "dryRun": true });
    assert_eq!(
      merge_line(&dry),
      "would move 1 baseline from feature/x onto main (1 added, 0 replaced)"
    );
    let none = json!({ "branch": "feature/x", "into": "main", "added": 0, "replaced": 0 });
    assert_eq!(merge_line(&none), "feature/x has no baselines to merge into main");
  }
}
