//! `ferricheck init`: a `ferricheck.toml` naming the project with one HTTP
//! check, which `ferricheck test` runs and `ferricheck deploy` ships as
//! written. It never overwrites a file.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use anyhow::Context;
use serde_json::{Value, json};

use crate::output::{Failure, Output};
use crate::projects::DECLARATION;

#[derive(Debug, clap::Args)]
pub struct InitArgs {
  /// The project the file deploys into, by slug; `ferricheck projects list`
  /// shows them.
  #[arg(long, env = "FERRICHECK_PROJECT")]
  project: Option<String>,
  /// The address the first check requests. Asked for when left out and
  /// this is a terminal.
  #[arg(long)]
  url: Option<String>,
  /// Where to write the file.
  #[arg(long, short, default_value = DECLARATION)]
  file: PathBuf,
}

/// The file `init` writes: the project, and one HTTP check of `url` every
/// five minutes.
#[must_use]
pub fn declaration(project: &str, url: &url::Url) -> String {
  let name = url.host_str().unwrap_or("Home page");
  format!(
    "project = {project}\n\n[[check]]\nkey = \"home\"\nname = {name}\nkind = \"http\"\nintervalSeconds = 300\nconfig = {{ url = {url} }}\n",
    project = toml::Value::String(project.to_owned()),
    name = toml::Value::String(name.to_owned()),
    url = toml::Value::String(url.to_string()),
  )
}

fn ask_for_url() -> anyhow::Result<String> {
  let mut stderr = std::io::stderr();
  write!(stderr, "Address to monitor: ")?;
  stderr.flush()?;
  let mut line = String::new();
  std::io::stdin().lock().read_line(&mut line)?;
  Ok(line.trim().to_owned())
}

pub fn run(args: InitArgs, out: Output) -> anyhow::Result<Value> {
  let project = args
    .project
    .as_deref()
    .map(str::trim)
    .filter(|p| !p.is_empty())
    .ok_or_else(|| {
      Failure::new(
        "invalid",
        "name the project with --project <slug> or FERRICHECK_PROJECT; `ferricheck projects list` shows them",
      )
    })?;
  if args.file.exists() {
    return Err(
      Failure::new(
        "conflict",
        format!(
          "{} exists; init writes a new file and never replaces one",
          args.file.display()
        ),
      )
      .into(),
    );
  }
  let address = match args.url {
    Some(url) => url,
    None if std::io::stdin().is_terminal() && out.human() => ask_for_url()?,
    None => return Err(Failure::new("invalid", "name the address to monitor with --url").into()),
  };
  let address = if address.contains("://") {
    address
  } else {
    format!("https://{address}")
  };
  let url = url::Url::parse(&address)
    .ok()
    .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
    .ok_or_else(|| Failure::new("invalid", format!("{address} is not a web address")))?;
  let text = declaration(project, &url);
  std::fs::OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&args.file)
    .and_then(|mut file| file.write_all(text.as_bytes()))
    .with_context(|| format!("writing {}", args.file.display()))?;
  if out.human() {
    crate::output::print(format_args!(
      "Wrote {} for project {project}, with one check of {url}.\nNext:\n  ferricheck test\n  ferricheck deploy\n",
      args.file.display()
    ));
  }
  Ok(json!({ "file": args.file, "project": project, "url": url.as_str() }))
}

#[cfg(test)]
mod tests {
  #[test]
  fn the_file_is_one_deploy_reads() {
    let dir = std::env::temp_dir().join(format!("ferricheck-init-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ferricheck.toml");
    let url = url::Url::parse("https://example.com/").unwrap();
    std::fs::write(&file, super::declaration("storefront", &url)).unwrap();
    let body = crate::deploy::load(&file).unwrap();
    assert_eq!(body["project"], "storefront");
    assert_eq!(body["checks"][0]["key"], "home");
    assert_eq!(body["checks"][0]["kind"], "http");
    assert_eq!(body["checks"][0]["name"], "example.com");
    assert_eq!(body["checks"][0]["config"]["url"], "https://example.com/");
  }

  #[test]
  fn it_never_replaces_a_file() {
    let dir = std::env::temp_dir().join(format!("ferricheck-init-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ferricheck.toml");
    std::fs::write(&file, "project = \"mine\"\n").unwrap();
    let args = super::InitArgs {
      project: Some("storefront".to_owned()),
      url: Some("example.com".to_owned()),
      file: file.clone(),
    };
    let refused = super::run(
      args,
      crate::output::Output::new(ferricheck_cli_common::output::Format::Json),
    );
    assert!(refused.unwrap_err().to_string().contains("never replaces one"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "project = \"mine\"\n");

    let fresh = dir.join("new.toml");
    let args = super::InitArgs {
      project: Some("storefront".to_owned()),
      url: Some("example.com".to_owned()),
      file: fresh.clone(),
    };
    let written = super::run(
      args,
      crate::output::Output::new(ferricheck_cli_common::output::Format::Json),
    )
    .unwrap();
    assert_eq!(written["url"], "https://example.com/", "a bare host is https");
    assert!(
      std::fs::read_to_string(&fresh)
        .unwrap()
        .contains("project = \"storefront\"")
    );
  }
}
