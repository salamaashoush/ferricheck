//! `ferricheck slos`: list, inspect, create, delete, and evaluate a project's
//! Service Level Objectives (SLOs). Uses `/api/v1/orgs/{org}/projects/{project}/slos`.

use anyhow::Context as _;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct SlosArgs {
  #[command(subcommand)]
  command: SlosCommand,
}

#[derive(Debug, clap::Subcommand)]
enum SlosCommand {
  /// List the project's SLOs.
  #[command(after_help = "Examples:
  ferricheck slos list --project storefront
  ferricheck slos list --project storefront --output json")]
  List(ListArgs),
  /// Show one SLO by id or exact name.
  #[command(after_help = "Examples:
  ferricheck slos get 'Checkout Availability' --project storefront
  ferricheck slos get 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Get(OneSlo),
  /// Create a project SLO over one or more checks.
  #[command(after_help = "Examples:
  ferricheck slos create 'Checkout Availability' --target 99.9 --window-days 28 --check checkout --project storefront
  ferricheck slos create 'API p95 Budget' --sli latency-budget --latency-threshold-ms 500 --target 99.5 --project storefront")]
  Create(CreateArgs),
  /// Delete a project SLO by id or exact name.
  #[command(after_help = "Examples:
  ferricheck slos delete 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Delete(OneSlo),
  /// Evaluate live attainment, error budget, and burn-rate verdicts for an SLO.
  #[command(after_help = "Examples:
  ferricheck slos evaluate 'Checkout Availability' --project storefront
  ferricheck slos evaluate 0192a3b4-0000-7000-8000-000000000000 --output json")]
  Evaluate(OneSlo),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum SliKindArg {
  /// A run is bad when its status is failed or error.
  #[default]
  Availability,
  /// A run is bad when it fails or exceeds the latency threshold.
  #[value(name = "latency_budget", alias = "latency-budget")]
  LatencyBudget,
}

impl SliKindArg {
  const fn as_api_str(self) -> &'static str {
    match self {
      Self::Availability => "availability",
      Self::LatencyBudget => "latency_budget",
    }
  }
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneSlo {
  /// The SLO's id or exact name.
  id: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct CreateArgs {
  /// The SLO's display name.
  name: String,
  /// Optional description of the objective.
  #[arg(long, default_value = "")]
  description: String,
  /// Check id, name, or deploy key covered by this SLO; repeatable.
  #[arg(long = "check", value_name = "CHECK")]
  checks: Vec<String>,
  /// SLI classification mode (`availability` or `latency_budget`).
  #[arg(long = "sli", value_enum, default_value_t = SliKindArg::Availability)]
  sli_kind: SliKindArg,
  /// Latency threshold in milliseconds (required when `--sli latency_budget`).
  #[arg(long, value_name = "MS")]
  latency_threshold_ms: Option<u32>,
  /// Target attainment percentage strictly between 0 and 100 (e.g. `99.9`).
  #[arg(long = "target", alias = "target-pct", value_name = "PCT")]
  target_pct: f64,
  /// Rolling compliance window in days (1 to 90).
  #[arg(long, default_value_t = 28, value_name = "DAYS")]
  window_days: u16,
  /// Minimum judged runs in a rule's long window before alerting.
  #[arg(long, default_value_t = 20, value_name = "RUNS")]
  min_runs_for_alert: u32,
  /// Create the SLO in a disabled state.
  #[arg(long)]
  disabled: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: SlosArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    SlosCommand::List(args) => list(args, out).await,
    SlosCommand::Get(args) => get(args, out).await,
    SlosCommand::Create(args) => create(args, out).await,
    SlosCommand::Delete(args) => delete(args, out).await,
    SlosCommand::Evaluate(args) => evaluate(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn format_pct(value: &Value) -> String {
  value
    .as_f64()
    .map_or_else(|| "-".to_owned(), |pct| format!("{pct:.3}%"))
}

fn build_create_body(args: &CreateArgs, check_ids: &[uuid::Uuid]) -> Value {
  let mut body = json!({
    "name": args.name,
    "description": args.description,
    "checkIds": check_ids,
    "sliKind": args.sli_kind.as_api_str(),
    "targetPct": args.target_pct,
    "windowDays": args.window_days,
    "minRunsForAlert": args.min_runs_for_alert,
    "enabled": !args.disabled,
  });
  if let Some(ms) = args.latency_threshold_ms {
    body["latencyThresholdMs"] = json!(ms);
  }
  body
}

async fn resolve_id(remote: &Remote, project: &str, wanted: &str) -> anyhow::Result<uuid::Uuid> {
  let wanted = wanted.trim();
  if let Ok(id) = wanted.parse::<uuid::Uuid>() {
    return Ok(id);
  }
  let page = remote.send(Method::GET, &path(project, "slos"), None).await?;
  let matches: Vec<&Value> = page["items"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|slo| slo["name"] == wanted)
    .collect();
  match matches.as_slice() {
    [slo] => slo["id"]
      .as_str()
      .and_then(|s| s.parse::<uuid::Uuid>().ok())
      .context("the control plane answered without a valid SLO id"),
    [] => Err(Failure::new("not_found", format!("{project} has no SLO `{wanted}`")).into()),
    _ => Err(
      Failure::new(
        "ambiguous",
        format!("{} SLOs match `{wanted}`; pass the SLO's id", matches.len()),
      )
      .with_data(json!(matches))
      .into(),
    ),
  }
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let page = args.remote.send(Method::GET, &path(&project, "slos"), None).await?;
  let items = page["items"].as_array().cloned().unwrap_or_default();
  let rows: Vec<Vec<String>> = items
    .iter()
    .map(|slo| {
      let sli = match (slo["sliKind"].as_str(), slo["latencyThresholdMs"].as_u64()) {
        (Some("latency_budget"), Some(ms)) => format!("latency <= {ms}ms"),
        (Some(kind), _) => kind.to_owned(),
        (None, _) => "-".to_owned(),
      };
      vec![
        text(&slo["id"]),
        text(&slo["name"]),
        sli,
        format_pct(&slo["targetPct"]),
        format!("{}d", slo["windowDays"].as_u64().unwrap_or(0)),
        slo["checkIds"].as_array().map_or(0, Vec::len).to_string(),
        if slo["enabled"].as_bool().unwrap_or(false) {
          "enabled".to_owned()
        } else {
          "disabled".to_owned()
        },
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No SLOs configured in {project}."));
  } else {
    out.line(table(
      &["ID", "NAME", "SLI", "TARGET", "WINDOW", "CHECKS", "STATE"],
      &rows,
    ));
  }
  Ok(Value::Array(items))
}

fn describe_slo(slo: &Value, out: Output) {
  out.line(format!("{} ({})", text(&slo["name"]), text(&slo["id"])));
  let sli = match (slo["sliKind"].as_str(), slo["latencyThresholdMs"].as_u64()) {
    (Some("latency_budget"), Some(ms)) => format!("latency_budget ({ms} ms)"),
    (Some(kind), _) => kind.to_owned(),
    (None, _) => "-".to_owned(),
  };
  out.line(format!(
    "SLI: {sli}  Target: {}  Window: {}d  Enabled: {}",
    format_pct(&slo["targetPct"]),
    slo["windowDays"].as_u64().unwrap_or(0),
    slo["enabled"].as_bool().unwrap_or(false),
  ));
  if let Some(desc) = slo["description"].as_str().filter(|d| !d.is_empty()) {
    out.line(format!("Description: {desc}"));
  }
  out.line(format!(
    "Checks: {}  Min runs for alert: {}  Burn-rate rules: {}",
    slo["checkIds"].as_array().map_or(0, Vec::len),
    slo["minRunsForAlert"].as_u64().unwrap_or(0),
    slo["burnRateRules"].as_array().map_or(0, Vec::len),
  ));
}

async fn get(args: OneSlo, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  let slo = args
    .remote
    .send(Method::GET, &path(&project, &format!("slos/{id}")), None)
    .await?;
  describe_slo(&slo, out);
  Ok(slo)
}

async fn create(args: CreateArgs, out: Output) -> anyhow::Result<Value> {
  if !args.target_pct.is_finite() || args.target_pct <= 0.0 || args.target_pct >= 100.0 {
    return Err(Failure::new("invalid", "--target must be strictly between 0 and 100").into());
  }
  if args.sli_kind == SliKindArg::LatencyBudget && args.latency_threshold_ms.is_none_or(|ms| ms == 0) {
    return Err(
      Failure::new(
        "invalid",
        "--latency-threshold-ms must be a positive integer when --sli is latency_budget",
      )
      .into(),
    );
  }
  if args.sli_kind == SliKindArg::Availability && args.latency_threshold_ms.is_some() {
    return Err(
      Failure::new(
        "invalid",
        "--latency-threshold-ms is only valid when --sli is latency_budget",
      )
      .into(),
    );
  }

  let project = args.project.resolve(&args.remote).await?;
  let mut check_ids = Vec::with_capacity(args.checks.len());
  for wanted in &args.checks {
    let check_id = crate::checks::resolve_id(&args.remote, &project, wanted).await?;
    check_ids.push(check_id);
  }
  let body = build_create_body(&args, &check_ids);
  let slo = args
    .remote
    .send(Method::POST, &path(&project, "slos"), Some(&body))
    .await?;
  out.line(format!("Created SLO {} ({}).", text(&slo["name"]), text(&slo["id"])));
  describe_slo(&slo, out);
  Ok(slo)
}

async fn delete(args: OneSlo, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  args
    .remote
    .send(Method::DELETE, &path(&project, &format!("slos/{id}")), None)
    .await?;
  out.line(format!("Deleted SLO {id}."));
  Ok(json!({ "deleted": id }))
}

async fn evaluate(args: OneSlo, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  let status = args
    .remote
    .send(Method::GET, &path(&project, &format!("slos/{id}/status")), None)
    .await?;
  let slo = &status["slo"];
  let eval = &status["evaluation"];
  out.line(format!("{} ({})", text(&slo["name"]), text(&slo["id"])));
  out.line(format!(
    "Target: {}  Attainment: {}  Budget remaining: {}  Window: {}d",
    format_pct(&slo["targetPct"]),
    format_pct(&eval["attainmentPct"]),
    format_pct(&eval["budgetRemainingPct"]),
    slo["windowDays"].as_u64().unwrap_or(0),
  ));
  let total = eval["windowCounts"]["total"].as_u64().unwrap_or(0);
  let bad = eval["windowCounts"]["bad"].as_u64().unwrap_or(0);
  let severity = eval["activeSeverity"].as_str().unwrap_or("ok");
  out.line(format!(
    "Runs: {total} total, {bad} bad  Active alert: {severity}  Evaluated: {}",
    text(&status["evaluatedAt"]),
  ));
  if let Some(eta) = eval["exhaustionEtaMinutes"].as_f64() {
    out.line(format!("Budget exhaustion ETA: {eta:.1} min"));
  }
  let rows: Vec<Vec<String>> = eval["verdicts"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|verdict| {
      vec![
        text(&verdict["ruleName"]),
        text(&verdict["severity"]),
        if verdict["firing"].as_bool().unwrap_or(false) {
          "FIRING".to_owned()
        } else {
          "ok".to_owned()
        },
        format!("{:.2}x", verdict["longBurnRate"].as_f64().unwrap_or(0.0)),
        format!("{:.2}x", verdict["shortBurnRate"].as_f64().unwrap_or(0.0)),
        format!(">= {:.2}x", verdict["burnRateThreshold"].as_f64().unwrap_or(0.0)),
      ]
    })
    .collect();
  if !rows.is_empty() {
    out.line(table(
      &["RULE", "SEVERITY", "STATE", "LONG BURN", "SHORT BURN", "THRESHOLD"],
      &rows,
    ));
  }
  Ok(status)
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;

  #[test]
  fn parses_slos_subcommands() {
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "slos",
      "create",
      "Checkout API",
      "--target",
      "99.9",
      "--window-days",
      "30",
      "--sli",
      "latency-budget",
      "--latency-threshold-ms",
      "400",
      "--check",
      "checkout",
      "--project",
      "web",
    ])
    .unwrap();
    let crate::Command::Slos(SlosArgs {
      command: SlosCommand::Create(args),
    }) = cli.command
    else {
      panic!("expected slos create");
    };
    assert_eq!(args.name, "Checkout API");
    assert_eq!(args.sli_kind, SliKindArg::LatencyBudget);
    assert_eq!(args.latency_threshold_ms, Some(400));
    assert!((args.target_pct - 99.9).abs() < f64::EPSILON);
    assert_eq!(args.window_days, 30);
    assert_eq!(args.checks, ["checkout"]);

    let check_id = uuid::Uuid::nil();
    let body = build_create_body(&args, &[check_id]);
    assert_eq!(body["sliKind"], "latency_budget");
    assert_eq!(body["latencyThresholdMs"], 400);
    assert_eq!(body["windowDays"], 30);
    assert_eq!(body["enabled"], true);

    assert!(crate::Cli::try_parse_from(["ferricheck", "slos", "list", "--project", "web"]).is_ok());
    for action in ["get", "delete", "evaluate"] {
      let parsed = crate::Cli::try_parse_from([
        "ferricheck",
        "slos",
        action,
        "0192a3b4-0000-7000-8000-000000000000",
        "--project",
        "web",
      ]);
      assert!(parsed.is_ok(), "failed to parse slos {action}: {:?}", parsed.err());
    }
  }
}
