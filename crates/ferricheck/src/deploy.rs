//! `ferricheck deploy`: syncs the checks declared in a file to a project.
//!
//! The file is TOML in the API's own shape, so nothing is translated:
//!
//! ```toml
//! project = "default"
//!
//! [[check]]
//! key = "home"
//! name = "Home page"
//! kind = "http"
//! intervalSeconds = 300
//! locations = ["local"]
//! config = { url = "https://example.com/" }
//!
//! [[check]]
//! key = "signup"
//! name = "Sign-up journey"
//! kind = "browser"
//! intervalSeconds = 600
//! locations = ["local"]
//! config = { scriptFile = "checks/signup.test.ts" }
//! ```
//!
//! A browser check's `scriptFile` is read relative to the declaration and
//! sent as `script`.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::Value;

#[derive(Debug, clap::Args)]
pub struct DeployArgs {
  /// The declaration.
  #[arg(short, long, default_value = "ferricheck.toml")]
  file: PathBuf,
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  url: url::Url,
  /// An API key with the member role or above.
  #[arg(long, env = "FERRICHECK_API_KEY", hide_env_values = true)]
  api_key: String,
  /// The organization's slug.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: String,
  /// Show what would change without changing it.
  #[arg(long)]
  dry_run: bool,
  /// Keep checks the file no longer declares instead of deleting them.
  #[arg(long)]
  no_prune: bool,
}

/// Reads the declaration and inlines script files.
pub fn load(file: &Path) -> anyhow::Result<Value> {
  let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
  let table: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
  let mut declaration = serde_json::to_value(table)?;
  let base = file.parent().unwrap_or_else(|| Path::new("."));
  let checks = declaration
    .get_mut("check")
    .and_then(Value::as_array_mut)
    .map(std::mem::take)
    .unwrap_or_default();
  let mut resolved = Vec::with_capacity(checks.len());
  for mut check in checks {
    if let Some(config) = check.get_mut("config").and_then(Value::as_object_mut)
      && let Some(path) = config.remove("scriptFile")
    {
      let path = path.as_str().context("scriptFile must be a path")?;
      let script = std::fs::read_to_string(base.join(path)).with_context(|| format!("reading the script {path}"))?;
      config.insert("script".to_owned(), Value::String(script));
    }
    resolved.push(check);
  }
  let project = declaration
    .get("project")
    .and_then(Value::as_str)
    .unwrap_or("default")
    .to_owned();
  Ok(serde_json::json!({ "project": project, "checks": resolved }))
}

pub async fn run(args: DeployArgs) -> anyhow::Result<()> {
  let mut body = load(&args.file)?;
  body["dryRun"] = Value::Bool(args.dry_run);
  body["prune"] = Value::Bool(!args.no_prune);
  let url = args.url.join(&format!("api/v1/orgs/{}/deploy", args.org))?;
  let response = reqwest::Client::new()
    .post(url)
    .bearer_auth(&args.api_key)
    .json(&body)
    .send()
    .await
    .context("reaching the control plane")?;
  let status = response.status();
  let result: Value = response.json().await.context("reading the answer")?;
  if !status.is_success() {
    bail!(
      "{}",
      result["error"]["message"].as_str().unwrap_or("the deploy was refused")
    );
  }
  let list = |field: &str| -> Vec<String> {
    result[field]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .map(str::to_owned)
      .collect()
  };
  for (field, mark) in [("created", '+'), ("updated", '~'), ("deleted", '-'), ("unchanged", '=')] {
    for key in list(field) {
      println!("{mark} {key}");
    }
  }
  let (created, updated, deleted) = (list("created").len(), list("updated").len(), list("deleted").len());
  let verb = if args.dry_run { "would change" } else { "changed" };
  println!("{verb}: {created} created, {updated} updated, {deleted} deleted");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn inlines_script_files() {
    let dir = std::env::temp_dir().join(format!("ferricheck-deploy-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("checks")).unwrap();
    std::fs::write(dir.join("checks/signup.test.ts"), "test('x', async () => {});\n").unwrap();
    std::fs::write(
      dir.join("ferricheck.toml"),
      r#"project = "web"
[[check]]
key = "signup"
name = "Sign-up"
kind = "browser"
intervalSeconds = 600
locations = ["local"]
config = { scriptFile = "checks/signup.test.ts" }
"#,
    )
    .unwrap();
    let body = load(&dir.join("ferricheck.toml")).unwrap();
    assert_eq!(body["project"], "web");
    assert_eq!(body["checks"][0]["config"]["script"], "test('x', async () => {});\n");
    assert!(body["checks"][0]["config"].get("scriptFile").is_none());
    std::fs::remove_dir_all(dir).ok();
  }
}
