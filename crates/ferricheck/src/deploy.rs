//! `ferricheck deploy`: syncs the checks declared in a file to a project.
//!
//! The file is TOML in the API's own shape, so nothing is translated:
//!
//! ```toml
//! project = "storefront"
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
//! `project` is required: the file is that project's configuration. A
//! `--project` or `FERRICHECK_PROJECT` given beside it must name the same
//! one.
//!
//! A browser check's `scriptFile` is read relative to the declaration and
//! sent as `script`. `ferricheck export` writes this file from a project, and
//! `ferricheck test` runs it without deploying.
//!
//! One declaration can monitor several environments of the project. Its
//! `[variables]` are the project's, each `[environments.NAME.variables]`
//! overrides them for that environment, and `deploy --environment staging`
//! (or `environment = "staging"` in the file) deploys the checks to run in
//! staging, beside and apart from the same checks in production:
//!
//! ```toml
//! [variables]
//! BASE_URL = "https://example.com"
//!
//! [environments.staging.variables]
//! BASE_URL = "https://staging.example.com"
//! ```
//!
//! The project's alert routes and maintenance windows are declared beside
//! its checks, each with a key, and kept like them: a deploy updates the
//! ones of its keys and removes the keyed ones the file no longer lists.
//! Channels and escalation policies are named as the organization names
//! them; routes and windows narrow by tags, the same in every environment:
//!
//! ```toml
//! [[alerts.route]]
//! key = "on-call"
//! policy = "Primary on call"
//! tags = ["checkout"]
//!
//! [[maintenance]]
//! key = "weekly-deploy"
//! name = "Weekly deploy"
//! startsAt = 2026-11-03T22:00:00Z
//! endsAt = 2026-11-03T22:30:00Z
//! recurrence = "weekly"
//! timezone = "Europe/Berlin"
//! ```

use std::path::{Path, PathBuf};

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{CONFIRMATION_EXIT, Failure, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::{ApiFailure, Idempotency, Remote};

#[derive(Debug, clap::Args)]
pub struct DeployArgs {
  /// The declaration.
  #[arg(short, long, default_value = "ferricheck.toml")]
  file: PathBuf,
  #[command(flatten)]
  remote: Remote,
  #[command(flatten)]
  project: ProjectArg,
  /// Show what would change without changing it.
  #[arg(long)]
  dry_run: bool,
  /// Keep checks the file no longer declares instead of deleting them.
  #[arg(long)]
  no_prune: bool,
  /// Go ahead with a deploy that deletes checks. Without it, such a deploy
  /// changes nothing, prints what it would delete and exits with code 2.
  #[arg(long, short = 'y')]
  yes: bool,
  /// The environment of the project the checks run in, over the file's
  /// `environment`. A deploy changes only the checks in that environment.
  #[arg(long, value_name = "NAME")]
  environment: Option<String>,
  #[command(flatten)]
  change: RecordChangeArgs,
  #[command(flatten)]
  idempotency: Idempotency,
}

#[derive(Debug, Default, clap::Args)]
struct RecordChangeArgs {
  /// Record a deployment change event after a successful non-dry-run deploy.
  #[arg(long)]
  record_change: bool,
  /// Title for the recorded change event (implies `--record-change`).
  #[arg(long, value_name = "TITLE")]
  change_title: Option<String>,
  /// Release version or commit SHA for the recorded change event (implies `--record-change`).
  #[arg(long, value_name = "REV")]
  change_revision: Option<String>,
}

impl RecordChangeArgs {
  const fn enabled(&self) -> bool {
    self.record_change || self.change_title.is_some() || self.change_revision.is_some()
  }
}

/// A declaration with its script files read.
pub struct Declaration {
  pub project: String,
  /// The environment its checks run in, unless a flag says otherwise.
  pub environment: Option<String>,
  /// The project's variables, by name.
  pub variables: Option<Value>,
  /// The project's secrets read from a store, by name: `{ "STRIPE_KEY":
  /// { "store": "vault-prod", "reference": "web/stripe#api_key" } }`.
  pub secrets: Option<Value>,
  /// Each environment's overlay: `{ "staging": { "variables": { ... }, "secrets": { ... } } }`.
  pub environments: Option<Value>,
  pub checks: Vec<Declared>,
  /// The project's alerting as the API takes it: `{ "routes": [...] }`.
  pub alerts: Option<Value>,
  /// The project's maintenance windows.
  pub maintenance: Option<Value>,
  /// The project's Service Level Objectives (`[[slo]]`).
  pub slos: Option<Value>,
}

impl Declaration {
  /// The variables a check in `environment` reads from the file: the
  /// project's, then the environment's over them.
  pub fn variables_for(&self, environment: Option<&str>) -> serde_json::Map<String, Value> {
    let mut values = self
      .variables
      .as_ref()
      .and_then(Value::as_object)
      .cloned()
      .unwrap_or_default();
    if let Some(overlay) = environment.and_then(|name| {
      self
        .environments
        .as_ref()
        .and_then(|environments| environments[name]["variables"].as_object())
    }) {
      values.extend(overlay.clone());
    }
    values
  }
}

pub struct Declared {
  /// The check in the API's shape, its script inlined.
  pub check: Value,
  /// The `scriptFile` it was read from, as the declaration wrote it.
  pub script_file: Option<String>,
}

/// Reads the declaration and inlines script files.
pub fn read(file: &Path) -> anyhow::Result<Declaration> {
  read_inner(file, true)
}

/// Reads the declaration for an offline local dry-run (`ferricheck test
/// --local`), where `project` may be omitted.
pub fn read_local(file: &Path) -> anyhow::Result<Declaration> {
  read_inner(file, false)
}

fn read_inner(file: &Path, require_project: bool) -> anyhow::Result<Declaration> {
  let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
  let table: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
  let mut declaration = json_of(&toml::Value::Table(table));
  let base = file.parent().unwrap_or_else(|| Path::new("."));
  let checks = declaration
    .get_mut("check")
    .and_then(Value::as_array_mut)
    .map_or_default(std::mem::take);
  let mut resolved = Vec::with_capacity(checks.len());
  for mut check in checks {
    let mut script_file = None;
    if let Some(config) = check.get_mut("config").and_then(Value::as_object_mut)
      && let Some(path) = config.remove("scriptFile")
    {
      let path = path.as_str().context("scriptFile must be a path")?;
      let script = std::fs::read_to_string(base.join(path)).with_context(|| format!("reading the script {path}"))?;
      config.insert("script".to_owned(), Value::String(script));
      if path.to_ascii_lowercase().ends_with(".feature") && !config.contains_key("style") {
        config.insert("style".to_owned(), Value::String("bdd".to_owned()));
      }
      script_file = Some(path.to_owned());
    }
    resolved.push(Declared { check, script_file });
  }
  let project = match declaration.get("project") {
    Some(Value::String(project)) if !project.trim().is_empty() => project.trim().to_owned(),
    Some(_) => anyhow::bail!("{}: project is a project's slug", file.display()),
    None if !require_project => "local".to_owned(),
    None => {
      return Err(
        Failure::new(
          "invalid",
          format!(
            "{} names no project; add project = \"<slug>\" at its top (ferricheck projects list shows them)",
            file.display()
          ),
        )
        .into(),
      );
    },
  };
  let environment = match declaration.get("environment") {
    None => None,
    Some(name) => Some(name.as_str().context("environment must be a name")?.to_owned()),
  };
  // The file writes one `[[alerts.route]]` per route, as it does `[[check]]`.
  let alerts = match declaration.get_mut("alerts") {
    None => None,
    Some(Value::Object(alerts)) => {
      if let Some(routes) = alerts.remove("route") {
        alerts.insert("routes".to_owned(), routes);
      }
      Some(Value::Object(alerts.clone()))
    },
    Some(_) => anyhow::bail!("{}: alerts is a table, with [[alerts.route]] in it", file.display()),
  };
  Ok(Declaration {
    project,
    environment,
    variables: declaration.get("variables").cloned(),
    secrets: declaration.get("secrets").cloned(),
    environments: declaration.get("environments").cloned(),
    checks: resolved,
    alerts,
    maintenance: declaration.get("maintenance").cloned(),
    slos: declaration.get("slo").cloned(),
  })
}

/// The file's own fields a deploy request has no use for: they are the
/// command's flags.
const REQUEST_ONLY: [&str; 3] = ["dryRun", "prune", "confirmation"];

/// `ferricheck.toml` as a JSON Schema, from the deploy request's schema in
/// `doc` and the translation `read` makes: a `project` at its top,
/// `[[check]]` for the request's `checks`, `[[alerts.route]]` for its
/// `routes`, and the command's flags left out. The schemas it names are in
/// `$defs`, so the docs render it with nothing else.
pub fn file_schema(doc: &Value) -> anyhow::Result<Value> {
  let schemas = &doc["components"]["schemas"];
  let mut file = schemas["DeployRequest"].clone();
  let properties = file["properties"]
    .as_object_mut()
    .context("the deploy request has no properties")?;
  for key in REQUEST_ONLY {
    properties.remove(key);
  }
  let checks = properties
    .remove("checks")
    .context("the deploy request has no checks")?;
  let slos = properties.remove("slos");
  let mut entries = vec![(
    "project".to_owned(),
    serde_json::json!({
      "type": "string",
      "description": "The project the file deploys into, by slug. A `--project` naming another is refused.",
    }),
  )];
  entries.extend(std::mem::take(properties));
  entries.push((
    "check".to_owned(),
    serde_json::json!({
      "type": "array",
      "items": checks["items"].clone(),
      "description": "One `[[check]]` table per check. A browser check's `config.scriptFile` names a file beside this one, read into `config.script` when deploying.",
    }),
  ));
  if let Some(slos) = slos {
    entries.push((
      "slo".to_owned(),
      serde_json::json!({
        "type": "array",
        "items": slos["items"].clone(),
        "description": "One `[[slo]]` table per Service Level Objective.",
      }),
    ));
  }
  *properties = entries.into_iter().collect();
  file["required"] = serde_json::json!(["project"]);
  file["description"] = Value::String(
    "What `ferricheck deploy` and `ferricheck test` read: a project's checks, values, alert routes and \
     maintenance windows, in TOML."
      .to_owned(),
  );
  let mut defs = serde_json::Map::new();
  collect(&file, schemas, &mut defs);
  if let Some(alerts) = defs.get_mut("DeployAlerts")
    && let Some(properties) = alerts["properties"].as_object_mut()
    && let Some(routes) = properties.remove("routes")
  {
    properties.insert("route".to_owned(), routes);
  }
  let text = serde_json::to_string(&file)?.replace("#/components/schemas/", "#/$defs/");
  let mut file: Value = serde_json::from_str(&text)?;
  let defs = serde_json::to_string(&defs)?.replace("#/components/schemas/", "#/$defs/");
  file["$defs"] = serde_json::from_str(&defs)?;
  Ok(file)
}

/// Every schema `value` names, and every one those name, into `defs`.
fn collect(value: &Value, schemas: &Value, defs: &mut serde_json::Map<String, Value>) {
  match value {
    Value::Object(map) => {
      if let Some(Value::String(reference)) = map.get("$ref")
        && let Some(name) = reference.strip_prefix("#/components/schemas/")
        && !defs.contains_key(name)
      {
        let schema = schemas[name].clone();
        defs.insert(name.to_owned(), schema.clone());
        collect(&schema, schemas, defs);
      }
      for child in map.values() {
        collect(child, schemas, defs);
      }
    },
    Value::Array(items) => items.iter().for_each(|item| collect(item, schemas, defs)),
    _ => {},
  }
}

/// The file as JSON, its dates and times written as the API reads them.
fn json_of(value: &toml::Value) -> Value {
  match value {
    toml::Value::String(s) => Value::String(s.clone()),
    toml::Value::Integer(n) => Value::from(*n),
    toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
    toml::Value::Boolean(b) => Value::Bool(*b),
    toml::Value::Datetime(when) => Value::String(when.to_string()),
    toml::Value::Array(items) => Value::Array(items.iter().map(json_of).collect()),
    toml::Value::Table(table) => Value::Object(table.iter().map(|(k, v)| (k.clone(), json_of(v))).collect()),
  }
}

/// The declaration as the deploy endpoint takes it.
pub fn load(file: &Path) -> anyhow::Result<Value> {
  let declaration = read(file)?;
  let checks: Vec<Value> = declaration.checks.into_iter().map(|declared| declared.check).collect();
  let mut body = serde_json::json!({ "project": declaration.project, "checks": checks });
  for (key, value) in [
    ("environment", declaration.environment.map(Value::String)),
    ("variables", declaration.variables),
    ("secrets", declaration.secrets),
    ("environments", declaration.environments),
    ("alerts", declaration.alerts),
    ("maintenance", declaration.maintenance),
    ("slos", declaration.slos),
  ] {
    if let Some(value) = value {
      body[key] = value;
    }
  }
  Ok(body)
}

pub async fn run(args: DeployArgs, out: Output) -> anyhow::Result<Value> {
  let mut body = load(&args.file)?;
  let project = body
    .as_object_mut()
    .and_then(|body| body.remove("project"))
    .and_then(|project| project.as_str().map(str::to_owned))
    .unwrap_or_default();
  args.project.agrees(&args.file, &project)?;
  let path = projects::path(&project, "deploy");
  if let Some(environment) = &args.environment {
    body["environment"] = Value::String(environment.clone());
  }
  body["dryRun"] = Value::Bool(args.dry_run);
  body["prune"] = Value::Bool(!args.no_prune);
  // One key for the plan and its confirmation: the token is not part of
  // what the key covers, so a rerun after the deploy went through gets its
  // answer back instead of a new plan.
  let key = args.idempotency.key();
  let mut result = match args.remote.send_keyed(Method::POST, &path, &body, &key).await {
    Err(error) if confirmation(&error).is_some() => {
      let confirmation = confirmation(&error).cloned().unwrap_or_default();
      if !args.yes {
        return Err(held(&confirmation, out).into());
      }
      body["confirmation"] = confirmation["token"].clone();
      args.remote.send_keyed(Method::POST, &path, &body, &key).await?
    },
    other => other?,
  };
  let list = |field: &str| -> Vec<String> {
    result[field]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .map(str::to_owned)
      .collect()
  };
  for name in list("environments") {
    out.line(format!("+ environment {name}"));
  }
  for name in list("variables") {
    out.line(format!("~ variable {name}"));
  }
  for (field, mark) in [("created", '+'), ("updated", '~'), ("deleted", '-'), ("unchanged", '=')] {
    for key in list(field) {
      out.line(format!("{mark} {key}"));
    }
  }
  for (kind, field) in [("route", "routes"), ("window", "maintenance"), ("slo", "slos")] {
    for (change, mark) in [("created", '+'), ("updated", '~'), ("deleted", '-')] {
      for key in result[field][change]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
      {
        out.line(format!("{mark} {kind} {key}"));
      }
    }
  }
  let (created, updated, deleted) = (list("created").len(), list("updated").len(), list("deleted").len());
  let verb = if args.dry_run { "would change" } else { "changed" };
  out.line(format!(
    "{verb} in {project}: {created} created, {updated} updated, {deleted} deleted"
  ));
  if !args.dry_run && args.change.enabled() {
    let environment = body["environment"].as_str();
    let payload = build_change_event_payload(
      &project,
      environment,
      args.change.change_title.as_deref(),
      args.change.change_revision.as_deref(),
      created,
      updated,
      deleted,
    );
    let recorded = args
      .remote
      .send(Method::POST, &projects::path(&project, "change-events"), Some(&payload))
      .await
      .context("deploy succeeded, but recording the change event failed")?;
    if let Some(title) = recorded["title"].as_str() {
      out.line(format!("recorded change event: {title}"));
    }
    if let Some(obj) = result.as_object_mut() {
      obj.insert("changeEvent".to_owned(), recorded);
    }
  }
  if out.human()
    && let Ok(described) = args.remote.send(Method::GET, &projects::path(&project, ""), None).await
    && let Some(url) = described["url"].as_str()
  {
    out.line(format!("{url}/checks"));
  }
  Ok(result)
}

/// Builds the `POST .../change-events` payload for `ferricheck deploy --record-change`.
fn build_change_event_payload(
  project: &str,
  environment: Option<&str>,
  title: Option<&str>,
  revision: Option<&str>,
  created: usize,
  updated: usize,
  deleted: usize,
) -> Value {
  let revision = revision.map(str::trim).filter(|s| !s.is_empty());
  let environment = environment.map(str::trim).filter(|s| !s.is_empty());
  let resolved_title = title.map(str::trim).filter(|s| !s.is_empty()).map_or_else(
    || match (environment, revision) {
      (Some(env), Some(rev)) => format!("Deploy {project} ({env}, {rev})"),
      (Some(env), None) => format!("Deploy {project} ({env})"),
      (None, Some(rev)) => format!("Deploy {project} ({rev})"),
      (None, None) => format!("Deploy {project}"),
    },
    str::to_owned,
  );
  let resolved_title: String = resolved_title.chars().take(200).collect();

  let mut payload = json!({
    "kind": "deploy",
    "source": "ferricheck-deploy",
    "title": resolved_title,
    "metadata": {
      "created": created,
      "updated": updated,
      "deleted": deleted,
    },
  });
  if let Some(env) = environment {
    payload["environment"] = Value::String(env.to_owned());
  }
  if let Some(rev) = revision {
    payload["version"] = Value::String(rev.to_owned());
    if (7..=40).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
      payload["commitSha"] = Value::String(rev.to_owned());
    }
  }
  payload
}

/// The plan and token of a deploy the control plane held for confirming.
fn confirmation(error: &anyhow::Error) -> Option<&Value> {
  error
    .downcast_ref::<ApiFailure>()
    .filter(|api| api.code == "confirmation_required")
    .map(|api| &api.body["error"]["confirmation"])
}

/// Shows what the held deploy would do and fails with code 2.
fn held(confirmation: &Value, out: Output) -> Failure {
  let plan = &confirmation["plan"];
  let deleted: Vec<&str> = plan["deleted"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  for key in &deleted {
    out.line(format!("- {key}"));
  }
  out.line(format!(
    "This deploy deletes {} {} and {} runs. Nothing was changed.",
    deleted.len(),
    if deleted.len() == 1 { "check" } else { "checks" },
    if deleted.len() == 1 { "its" } else { "their" },
  ));
  Failure {
    exit: CONFIRMATION_EXIT,
    ..Failure::new(
      "confirmation_required",
      "this deploy deletes checks; run it again with --yes to go ahead",
    )
    .with_data(json!({
      "status": "confirmation_required",
      "plan": plan,
      "confirmCommand": confirm_command(std::env::args()),
    }))
  }
}

/// This invocation with `--yes`, leaving out any API key given as a flag.
fn confirm_command(args: impl Iterator<Item = String>) -> String {
  let mut kept = Vec::new();
  let mut skip_next = false;
  for arg in args {
    if std::mem::take(&mut skip_next) {
      continue;
    }
    if arg == "--api-key" {
      skip_next = true;
      continue;
    }
    if arg.starts_with("--api-key=") {
      continue;
    }
    kept.push(arg);
  }
  kept.push("--yes".to_owned());
  kept.join(" ")
}

#[derive(Debug, clap::Args)]
pub struct ExportArgs {
  #[command(flatten)]
  project: ProjectArg,
  /// The checks of this environment of the project; without it, the checks
  /// that run in none.
  #[arg(long, value_name = "NAME")]
  environment: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

/// Prints the project's checks, routes and windows as a declaration. The
/// control plane gives each a key on the way out, so deploying the file
/// changes nothing.
pub async fn export(args: ExportArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let body = serde_json::json!({ "environment": args.environment });
  let declaration = args
    .remote
    .send(Method::POST, &projects::path(&project, "export"), Some(&body))
    .await?;
  if out.human() {
    crate::output::print(to_toml(&declaration)?);
  }
  Ok(declaration)
}

/// Written first, in this order, so each check reads top-down; anything
/// else the API returns follows, and `config` comes last as a table.
const LEADING: [&str; 12] = [
  "key",
  "name",
  "kind",
  "enabled",
  "intervalSeconds",
  "timeoutMs",
  "retries",
  "degradedMs",
  "failureThreshold",
  "recoveryThreshold",
  "tags",
  "locations",
];

/// The API's declaration as the file `load` reads back.
pub fn to_toml(declaration: &Value) -> anyhow::Result<String> {
  let project = declaration["project"].as_str().context("the export names no project")?;
  let checks: Vec<toml::Value> = declaration["checks"]
    .as_array()
    .context("the export lists no checks")?
    .iter()
    .filter_map(Value::as_object)
    .map(|check| {
      let leading = LEADING.iter().filter_map(|key| check.get_key_value(*key));
      let rest = check.iter().filter(|(key, _)| !LEADING.contains(&key.as_str()));
      toml::Value::Table(table(leading.chain(rest)))
    })
    .collect();
  let mut file = toml::Table::new();
  file.insert("project".to_owned(), toml::Value::String(project.to_owned()));
  for key in ["environment", "variables", "secrets", "environments"] {
    if let Some(value) = declaration.get(key).and_then(toml_value) {
      file.insert(key.to_owned(), value);
    }
  }
  file.insert("check".to_owned(), toml::Value::Array(checks));
  if let Some(routes) = declaration["alerts"]["routes"]
    .as_array()
    .filter(|routes| !routes.is_empty())
  {
    let mut alerts = toml::Table::new();
    alerts.insert(
      "route".to_owned(),
      toml::Value::Array(routes.iter().filter_map(toml_value).collect()),
    );
    file.insert("alerts".to_owned(), toml::Value::Table(alerts));
  }
  if let Some(windows) = declaration["maintenance"]
    .as_array()
    .filter(|windows| !windows.is_empty())
  {
    file.insert(
      "maintenance".to_owned(),
      toml::Value::Array(windows.iter().filter_map(toml_value).collect()),
    );
  }
  if let Some(slos) = declaration["slos"].as_array().filter(|slos| !slos.is_empty()) {
    const SLO_LEADING: [&str; 9] = [
      "name",
      "description",
      "sliKind",
      "latencyThresholdMs",
      "targetPct",
      "windowDays",
      "minRunsForAlert",
      "enabled",
      "checks",
    ];
    let entries: Vec<toml::Value> = slos
      .iter()
      .filter_map(Value::as_object)
      .map(|slo| {
        let leading = SLO_LEADING.iter().filter_map(|key| slo.get_key_value(*key));
        let rest = slo.iter().filter(|(key, _)| !SLO_LEADING.contains(&key.as_str()));
        toml::Value::Table(table(leading.chain(rest)))
      })
      .collect();
    file.insert("slo".to_owned(), toml::Value::Array(entries));
  }
  Ok(toml::to_string(&file)?)
}

fn table<'a>(entries: impl Iterator<Item = (&'a String, &'a Value)>) -> toml::Table {
  entries
    .filter_map(|(key, value)| Some((key.clone(), toml_value(value)?)))
    .collect()
}

/// TOML has no null: an absent value is left out.
fn toml_value(value: &Value) -> Option<toml::Value> {
  Some(match value {
    Value::Null => return None,
    Value::Bool(b) => toml::Value::Boolean(*b),
    Value::Number(n) => n.as_i64().map_or_else(
      || toml::Value::Float(n.as_f64().unwrap_or_default()),
      toml::Value::Integer,
    ),
    Value::String(s) => toml::Value::String(s.clone()),
    Value::Array(items) => toml::Value::Array(items.iter().filter_map(toml_value).collect()),
    Value::Object(map) => toml::Value::Table(table(map.iter())),
  })
}

#[cfg(test)]
mod tests {

  /// The docs' `ferricheck.toml` reference is this schema: the file's own
  /// keys, none of the command's flags, and every schema it names inside.
  #[test]
  fn the_file_schema_is_the_file_read_writes() {
    let doc = serde_json::to_value(ferricheck_server::api::openapi()).unwrap();
    let file = super::file_schema(&doc).unwrap();
    let keys: Vec<&str> = file["properties"]
      .as_object()
      .unwrap()
      .keys()
      .map(String::as_str)
      .collect();
    assert!(keys.contains(&"project"));
    assert_eq!(file["required"], serde_json::json!(["project"]));
    assert!(keys.contains(&"check") && !keys.contains(&"checks"), "{keys:?}");
    assert!(keys.contains(&"slo") && !keys.contains(&"slos"), "{keys:?}");
    for flag in super::REQUEST_ONLY {
      assert!(!keys.contains(&flag), "{flag} is the command's");
    }
    assert!(file["$defs"]["DeployAlerts"]["properties"].get("route").is_some());
    assert!(file["$defs"].get("DeclaredSlo").is_some());
    let text = file.to_string();
    assert!(!text.contains("#/components/"), "every reference points into $defs");
    for reference in text.split("\"$ref\":\"#/$defs/").skip(1) {
      let name = reference.split('"').next().unwrap();
      assert!(file["$defs"].get(name).is_some(), "{name} is named but not defined");
    }
  }
  use super::*;

  #[test]
  fn the_confirm_command_leaves_out_the_api_key() {
    let args = [
      "ferricheck",
      "deploy",
      "--api-key",
      "fck_secret",
      "--org",
      "acme",
      "--api-key=fck_other",
    ];
    assert_eq!(
      confirm_command(args.into_iter().map(str::to_owned)),
      "ferricheck deploy --org acme --yes"
    );
  }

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

  #[test]
  fn feature_script_file_infers_bdd_style() {
    let dir = std::env::temp_dir().join(format!("ferricheck-deploy-bdd-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("checks")).unwrap();
    std::fs::write(
      dir.join("checks/login.feature"),
      "Feature: Login\n  Scenario: Signs in\n    Given I navigate to \"https://example.com\"\n",
    )
    .unwrap();
    std::fs::write(
      dir.join("checks/EXPLICIT.FEATURE"),
      "Feature: Explicit\n  Scenario: Keeps explicit style\n    Given I navigate to \"https://example.com\"\n",
    )
    .unwrap();
    std::fs::write(
      dir.join("ferricheck.toml"),
      r#"project = "web"
[[check]]
key = "login"
name = "Login"
kind = "browser"
intervalSeconds = 600
locations = ["local"]
config = { scriptFile = "checks/login.feature" }

[[check]]
key = "explicit"
name = "Explicit"
kind = "browser"
intervalSeconds = 600
locations = ["local"]
config = { scriptFile = "checks/EXPLICIT.FEATURE", style = "script" }
"#,
    )
    .unwrap();
    let body = load(&dir.join("ferricheck.toml")).unwrap();
    assert_eq!(body["checks"][0]["config"]["style"], "bdd");
    assert!(
      body["checks"][0]["config"]["script"]
        .as_str()
        .unwrap()
        .starts_with("Feature: Login")
    );
    assert!(body["checks"][0]["config"].get("scriptFile").is_none());
    assert_eq!(body["checks"][1]["config"]["style"], "script");
    std::fs::remove_dir_all(dir).ok();
  }

  #[test]
  fn every_browser_option_is_a_key_of_the_file() {
    let dir = std::env::temp_dir().join(format!("ferricheck-deploy-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("ferricheck.toml"),
      r#"project = "web"
[[check]]
key = "account"
name = "Account"
kind = "browser"
intervalSeconds = 600
locations = ["office"]

[check.config]
script = "test('x', async () => {});"
browsers = ["chromium", "webkit"]
capture = { trace = "on_failure", video = "on_retry", screenshot = "always", har = "on_failure" }

[check.config.context]
locale = "de-DE"
timezone = "Europe/Berlin"
reducedMotion = "reduce"
permissions = ["notifications", "clipboard-read"]
offline = false
userAgent = "AcmeBot/1.0"
storageState = "signed-in"
har = { archive = "checkout.har", notFound = "fallback", url = "**/api/**" }
proxy = { server = "http://proxy.example.com:3128", username = "acme", password = "{{PROXY_PASSWORD}}" }
"#,
    )
    .unwrap();
    let body = load(&dir.join("ferricheck.toml")).unwrap();
    let config = &body["checks"][0]["config"];
    assert_eq!(config["browsers"], serde_json::json!(["chromium", "webkit"]));
    assert_eq!(config["capture"]["har"], "on_failure");
    let context = &config["context"];
    assert_eq!(context["reducedMotion"], "reduce");
    assert_eq!(
      context["permissions"],
      serde_json::json!(["notifications", "clipboard-read"])
    );
    assert_eq!(context["storageState"], "signed-in");
    assert_eq!(context["har"]["notFound"], "fallback");
    assert_eq!(context["proxy"]["password"], "{{PROXY_PASSWORD}}");
    let mut parsed: ferricheck_core::CheckConfig =
      serde_json::from_value(serde_json::json!({ "kind": "browser", "config": config })).unwrap();
    parsed.validate().unwrap();
    std::fs::remove_dir_all(dir).ok();
  }

  #[test]
  fn exports_read_back_as_they_were() {
    let declaration = serde_json::json!({
      "project": "web",
      "environment": "staging",
      "variables": { "BASE_URL": "https://example.com", "TEAM": "web" },
      "secrets": { "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe#api_key" } },
      "environments": {
        "staging": {
          "variables": { "BASE_URL": "https://staging.example.com" },
          "secrets": { "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe-staging#api_key" } }
        },
        "eu": {}
      },
      "checks": [
        { "key": "signup", "name": "Sign-up \"journey\"", "kind": "browser", "enabled": false, "intervalSeconds": 600,
          "timeoutMs": 60000, "retries": 1, "failureThreshold": 2, "recoveryThreshold": 1, "tags": ["smoke"],
          "locations": ["office"],
          "config": { "browser": "chromium", "script": "test('x', async ({ page }) => {\n  await page.goto('https://example.com/');\n});\n",
                      "capture": { "trace": "on_failure", "video": "never" }, "context": { "locale": "de-DE" } } },
        { "key": "api", "name": "API", "kind": "http", "enabled": true, "intervalSeconds": 60, "timeoutMs": 10000,
          "retries": 0, "degradedMs": 800, "failureThreshold": 1, "recoveryThreshold": 1, "tags": [], "locations": ["office", "eu"],
          "variables": { "API_PATH": "/v2" },
          "config": { "url": "https://example.com/{{API_TOKEN}}", "method": "POST", "body": "{\"a\":1.5}",
                      "headers": [{ "name": "X-Acme", "value": "1" }],
                      "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200" }] } },
        { "key": "backups", "name": "Backups", "kind": "heartbeat", "enabled": true, "intervalSeconds": 60,
          "timeoutMs": 10000, "retries": 0, "failureThreshold": 1, "recoveryThreshold": 1, "tags": [], "locations": [],
          "config": { "periodSeconds": 3600, "graceSeconds": null } }
      ]
    });
    let text = to_toml(&declaration).unwrap();
    assert!(text.starts_with("project = \"web\""), "{text}");
    let dir = std::env::temp_dir().join(format!("ferricheck-export-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ferricheck.toml"), &text).unwrap();
    let loaded = load(&dir.join("ferricheck.toml")).unwrap();
    let mut expected = declaration;
    expected["checks"][2]["config"]
      .as_object_mut()
      .unwrap()
      .remove("graceSeconds");
    assert_eq!(loaded, expected, "{text}");
    std::fs::remove_dir_all(dir).ok();
  }

  #[test]
  fn routes_and_windows_read_back_as_they_were() {
    let dir = std::env::temp_dir().join(format!("ferricheck-alerts-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("ferricheck.toml"),
      r##"project = "web"

[[alerts.route]]
key = "on-call"
policy = "Primary on call"
tags = ["checkout"]

[[alerts.route]]
key = "team"
channel = "#web"

[[maintenance]]
key = "weekly-deploy"
name = "Weekly deploy"
startsAt = 2026-11-03T22:00:00Z
endsAt = "2026-11-03T22:30:00Z"
recurrence = "weekly"
timezone = "Europe/Berlin"
"##,
    )
    .unwrap();
    let body = load(&dir.join("ferricheck.toml")).unwrap();
    assert_eq!(body["alerts"]["routes"][0]["policy"], "Primary on call");
    assert_eq!(body["alerts"]["routes"][1]["channel"], "#web");
    assert!(body["alerts"].get("route").is_none());
    assert_eq!(
      body["maintenance"][0]["startsAt"], "2026-11-03T22:00:00Z",
      "a TOML date and time is sent as the API reads it"
    );

    let mut exported = body.clone();
    exported["checks"] = serde_json::json!([]);
    let text = to_toml(&exported).unwrap();
    assert!(text.contains("[[alerts.route]]"), "{text}");
    std::fs::write(dir.join("ferricheck.toml"), &text).unwrap();
    assert_eq!(load(&dir.join("ferricheck.toml")).unwrap(), exported, "{text}");
    std::fs::remove_dir_all(dir).ok();
  }

  #[test]
  fn slos_read_back_as_they_were() {
    let dir = std::env::temp_dir().join(format!("ferricheck-slos-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("ferricheck.toml"),
      r#"project = "web"

[[check]]
key = "api"
name = "API"
kind = "http"
intervalSeconds = 60
locations = ["office"]
config = { url = "https://example.com/health" }

[[slo]]
name = "API Availability"
description = "Core API uptime"
sliKind = "availability"
targetPct = 99.9
windowDays = 30
minRunsForAlert = 10
enabled = true
checks = ["api"]

[[slo]]
name = "Global Latency"
sliKind = "latency_budget"
latencyThresholdMs = 500
targetPct = 99.5
windowDays = 14
minRunsForAlert = 20
enabled = true
"#,
    )
    .unwrap();
    let body = load(&dir.join("ferricheck.toml")).unwrap();
    assert_eq!(body["slos"][0]["name"], "API Availability");
    assert_eq!(body["slos"][0]["checks"], serde_json::json!(["api"]));
    assert_eq!(body["slos"][1]["sliKind"], "latency_budget");
    assert_eq!(body["slos"][1]["latencyThresholdMs"], 500);
    assert!(body.get("slo").is_none());

    let text = to_toml(&body).unwrap();
    assert!(text.contains("[[slo]]"), "{text}");
    std::fs::write(dir.join("ferricheck.toml"), &text).unwrap();
    assert_eq!(load(&dir.join("ferricheck.toml")).unwrap(), body, "{text}");
    std::fs::remove_dir_all(dir).ok();
  }

  #[test]
  fn build_change_event_payload_sets_defaults_and_revision() {
    let default_payload = build_change_event_payload("web", Some("production"), None, None, 2, 1, 0);
    assert_eq!(default_payload["kind"], "deploy");
    assert_eq!(default_payload["source"], "ferricheck-deploy");
    assert_eq!(default_payload["title"], "Deploy web (production)");
    assert_eq!(default_payload["environment"], "production");
    assert!(default_payload.get("version").is_none());
    assert!(default_payload.get("commitSha").is_none());
    assert_eq!(
      default_payload["metadata"],
      json!({ "created": 2, "updated": 1, "deleted": 0 })
    );

    let sha_payload = build_change_event_payload("web", None, Some("Release v2.4.0"), Some("a1b2c3d4e5f6"), 0, 3, 1);
    assert_eq!(sha_payload["title"], "Release v2.4.0");
    assert_eq!(sha_payload["version"], "a1b2c3d4e5f6");
    assert_eq!(sha_payload["commitSha"], "a1b2c3d4e5f6");
    assert!(sha_payload.get("environment").is_none());

    let tag_payload = build_change_event_payload("web", None, None, Some("v2.4.0"), 1, 0, 0);
    assert_eq!(tag_payload["title"], "Deploy web (v2.4.0)");
    assert_eq!(tag_payload["version"], "v2.4.0");
    assert!(tag_payload.get("commitSha").is_none());
  }
}
