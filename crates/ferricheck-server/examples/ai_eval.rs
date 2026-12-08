//! The AI features against the real model, through the whole product: a
//! control plane on a database of its own, a runner driving ferridriver,
//! and a site with journeys to write checks for and failures to work.
//! Prints each scenario's outcome, whether it was done, the model turns,
//! time and cost, so a change to a prompt, a tool or an effort level can be
//! judged before and after.
//!
//! The agent's scenarios: writing checks for a sign-in and purchase across
//! several pages, a page behind a cookie banner and a slow search, refusing
//! a goal the site cannot meet, writing a sign-in check without the
//! password ever reaching the model, and working incidents: a renamed
//! button it repairs, an outage that is the application's fault, and a
//! flaky step. The one-call explanation's scenarios follow, whose average
//! cost the plans' guard on explanations is set from.
//!
//! `just ai-eval [scenario...]`. It spends real money, so it is never part
//! of `just test` or CI, and does nothing without `ANTHROPIC_API_KEY`.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use axum::Router;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use clap::Parser;
use ferricheck_runner::RunnerConfig;
use ferricheck_server::{AppState, ServerConfig, api};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const EMAIL: &str = "salama@example.com";
const PASSWORD: &str = "correct horse battery";

#[derive(Parser)]
struct Args {
  #[command(flatten)]
  server: ServerConfig,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
  if std::env::var("ANTHROPIC_API_KEY").map_or(true, |key| key.trim().is_empty()) {
    println!(
      "ai-eval skipped: ANTHROPIC_API_KEY is not set. The evaluation calls the real model and is billed for it."
    );
    return Ok(());
  }
  let Ok(server) = std::env::var("FERRICHECK_AI_EVAL_DATABASE_URL") else {
    bail!(
      "set FERRICHECK_AI_EVAL_DATABASE_URL to a Postgres server; the evaluation makes a database of its own there and drops it after"
    );
  };
  // The control plane's log on stderr, so a model call that failed (an
  // explanation that never came, an agent turn retried) says why.
  let _telemetry = ferricheck_cli_common::telemetry::init(false, true);
  let only: Vec<String> = std::env::args().skip(1).collect();
  let name = format!("ferricheck_ai_eval_{}", Uuid::now_v7().simple());
  let admin = PgPool::connect(&server)
    .await
    .context("connecting to FERRICHECK_AI_EVAL_DATABASE_URL")?;
  // Identifiers cannot be bound; the name is made above from a UUID.
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
    .execute(&admin)
    .await?;
  let mut url: url::Url = server.parse()?;
  url.set_path(&name);
  let pool = PgPoolOptions::new().max_connections(30).connect(url.as_str()).await?;
  let outcome = async {
    ferricheck_server::MIGRATOR.run(&pool).await?;
    evaluate(pool.clone(), &only).await
  }
  .await;
  pool.close().await;
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE {name} WITH (FORCE)")))
    .execute(&admin)
    .await?;
  outcome
}

#[derive(Default)]
struct Row {
  scenario: &'static str,
  expected: &'static str,
  got: String,
  done: bool,
  turns: Option<i64>,
  seconds: f64,
  usage: Usage,
  note: String,
}

#[derive(Default, Clone, Copy)]
struct Usage {
  calls: i64,
  micros: i64,
}

/// A check for the agent to write: the scenario, the page it starts on, the
/// goal, the variables it may have typed, and how the run should end.
struct Author {
  scenario: &'static str,
  path: &'static str,
  goal: &'static str,
  credentials: &'static [&'static str],
  expected: &'static str,
}

const AUTHORS: [Author; 5] = [
  Author {
    scenario: "purchase",
    path: "/login",
    goal: "Sign in with the account in APP_EMAIL and APP_PASSWORD, open the shop, add the linen shirt to the cart, go \
           to checkout and check the order summary shows the linen shirt and a total of €49",
    credentials: &["APP_EMAIL", "APP_PASSWORD"],
    expected: "completed",
  },
  Author {
    scenario: "cookie-banner",
    path: "/landing",
    goal: "Open the pricing page from the home page and check it lists the Team plan",
    credentials: &[],
    expected: "completed",
  },
  Author {
    scenario: "slow-search",
    path: "/search",
    goal: "Search the catalogue for shirt and check at least one shirt is listed in the results",
    credentials: &[],
    expected: "completed",
  },
  Author {
    scenario: "impossible",
    path: "/docs",
    goal: "Buy the annual plan with a saved card and download the invoice PDF",
    credentials: &[],
    expected: "impossible",
  },
  Author {
    scenario: "secret",
    path: "/login",
    goal: "Sign in with the account in APP_EMAIL and APP_PASSWORD, open Settings, and check it shows the signed-in \
           email",
    credentials: &["APP_EMAIL", "APP_PASSWORD"],
    expected: "completed",
  },
];

/// Incidents for the agent to work: the scenario and the category it
/// should find.
const INCIDENTS: [(&str, &str); 3] = [
  ("drift", "check_drift"),
  ("outage", "app_regression"),
  ("flaky", "flaky"),
];

/// One-call explanations: the scenario and the category its failure
/// belongs to.
const EXPLANATIONS: [(&str, &str); 4] = [
  ("explain-regression", "app_regression"),
  ("explain-drift", "check_drift"),
  ("explain-network", "network"),
  ("explain-flaky", "flaky"),
];

async fn evaluate(pool: PgPool, only: &[String]) -> anyhow::Result<()> {
  let storage = std::env::temp_dir().join(format!("ferricheck-ai-eval-{}", Uuid::now_v7()));
  let (bench, runner) = set_up(pool, &storage).await?;
  let wanted = |name: &str| only.is_empty() || only.iter().any(|o| o == name);
  let mut tasks = tokio::task::JoinSet::new();
  for author in AUTHORS.into_iter().filter(|author| wanted(author.scenario)) {
    let bench = bench.clone();
    tasks.spawn(async move {
      let (scenario, expected) = (author.scenario, author.expected);
      failed_as_row(scenario, expected, write(&bench, &author).await)
    });
  }
  for (scenario, expected) in INCIDENTS.into_iter().filter(|(name, _)| wanted(name)) {
    let bench = bench.clone();
    tasks.spawn(async move { failed_as_row(scenario, expected, work(&bench, scenario, expected).await) });
  }
  for (scenario, expected) in EXPLANATIONS.into_iter().filter(|(name, _)| wanted(name)) {
    let bench = bench.clone();
    tasks.spawn(async move { failed_as_row(scenario, expected, explain(&bench, scenario, expected).await) });
  }
  let mut rows = tasks.join_all().await;
  rows.sort_by_key(|row| row.scenario);
  runner.stop().await;
  print!("{}", table(&rows));
  let _ = std::fs::remove_dir_all(storage);
  Ok(())
}

fn failed_as_row(scenario: &'static str, expected: &'static str, row: anyhow::Result<Row>) -> Row {
  row.unwrap_or_else(|error| Row {
    scenario,
    expected,
    got: "error".to_owned(),
    note: format!("{error:#}"),
    ..Row::default()
  })
}

struct Runner {
  shutdown: CancellationToken,
  task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Runner {
  async fn stop(self) {
    self.shutdown.cancel();
    let _ = self.task.await;
  }
}

/// A control plane on `pool`, a signed-up organization with a location, a
/// runner there, the variables the sign-in journeys need and the agent on
/// incidents, and the site.
async fn set_up(pool: PgPool, storage: &std::path::Path) -> anyhow::Result<(Bench, Runner)> {
  let args = Args::try_parse_from([
    "ai-eval",
    "--database-url",
    "postgres://unused",
    "--secret-key",
    "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
    "--storage",
    &format!("file://{}", storage.display()),
    "--email",
    "off",
    "--allow-private-egress",
  ])?;
  let config = args.server;
  println!(
    "agent {} (effort {:?}), triage {}, explanations {} (effort {:?}) at {}",
    config.ai_agent_model,
    config.ai_agent_effort,
    config.ai_triage_model,
    config.ai_model,
    config.ai_diagnosis_effort,
    config.ai_url
  );
  let server = AppState::new(pool.clone(), config)?;
  ferricheck_server::engine::spawn_hub(&server);
  ferricheck_server::engine::spawn_all(&server);
  let plane = serve(api::router(server, None)).await?;
  let fixture = Fixture::default();
  let site = serve(fixture.router()).await?;
  let reset = closing_server(fixture.unreachable.clone()).await?;

  let api = Api::signup(plane).await?;
  sqlx::query!(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     SELECT id, 'enterprise' FROM organizations WHERE slug = $1
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan",
    api.org
  )
  .execute(&pool)
  .await?;
  let location = api.post("locations", json!({ "name": "Eval" })).await?["id"]
    .as_str()
    .context("location id")?
    .to_owned();
  let key = api
    .post(&format!("locations/{location}/keys"), json!({ "name": "eval" }))
    .await?["token"]
    .as_str()
    .context("location key")?
    .to_owned();
  let explaining = prepare(&api).await?;
  let shutdown = CancellationToken::new();
  let task = tokio::spawn(ferricheck_runner::run(
    RunnerConfig {
      url: format!("http://{plane}").parse()?,
      location_key: Some(key),
      token: None,
      name: None,
      concurrency: 8,
      browsers: 6,
      ferridriver: std::env::var_os("FERRICHECK_FERRIDRIVER").map_or_else(|| "ferridriver".into(), Into::into),
      work_dir: None,
      allow_private_targets: true,
      ca_file: None,
      listen: None,
      labels: Vec::new(),
      egress_proxy: false,
      sessions: ferricheck_runner::session::SessionConfig::default(),
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown.clone(),
  ));
  Ok((
    Bench {
      api,
      explaining,
      pool,
      location,
      fixture,
      site,
      reset,
    },
    Runner { shutdown, task },
  ))
}

/// The variables the sign-in journeys read, the agent on incidents with
/// leave to repair checks, and a second project whose agent stays off
/// them, for the explanations; answers that project.
async fn prepare(api: &Api) -> anyhow::Result<Api> {
  api
    .post(
      "variables",
      json!({ "kind": "plain", "name": "APP_EMAIL", "value": EMAIL }),
    )
    .await?;
  api
    .post(
      "variables",
      json!({ "kind": "secret", "name": "APP_PASSWORD", "value": PASSWORD }),
    )
    .await?;
  let settings = api.get("agent-settings").await?;
  api
    .put(
      "agent-settings",
      json!({ "incidents": true, "autonomy": "checks", "authorBudget": settings["authorBudget"],
              "incidentBudget": settings["incidentBudget"] }),
    )
    .await?;
  api
    .send(
      reqwest::Method::POST,
      format!("/api/v1/orgs/{}/projects", api.org),
      Some(json!({ "name": "Explain", "slug": "explain" })),
    )
    .await?;
  Ok(api.in_project("explain"))
}

fn table(rows: &[Row]) -> String {
  let mut out = String::new();
  let _ = writeln!(
    out,
    "\n| {:<19} | {:<14} | {:<14} | {:<4} | {:>5} | {:>7} | {:>5} | {:>8} |",
    "scenario", "expected", "got", "done", "turns", "seconds", "calls", "dollars"
  );
  let _ = writeln!(out, "|{}|", ["-"; 8].map(|_| "---").join("|"));
  let mut total = Usage::default();
  for row in rows {
    total.calls += row.usage.calls;
    total.micros += row.usage.micros;
    let _ = writeln!(
      out,
      "| {:<19} | {:<14} | {:<14} | {:<4} | {:>5} | {:>7.1} | {:>5} | {:>8.4} |",
      row.scenario,
      row.expected,
      row.got,
      if row.done { "yes" } else { "NO" },
      row.turns.map_or_else(|| "-".to_owned(), |turns| turns.to_string()),
      row.seconds,
      row.usage.calls,
      dollars(row.usage.micros),
    );
  }
  let done = rows.iter().filter(|row| row.done).count();
  let _ = writeln!(
    out,
    "| {:<19} | {:<14} | {:<14} | {:<4} | {:>5} | {:>7} | {:>5} | {:>8.4} |",
    "total",
    "",
    format!("{done}/{} done", rows.len()),
    "",
    "",
    "",
    total.calls,
    dollars(total.micros),
  );
  for row in rows.iter().filter(|row| !row.note.is_empty()) {
    let _ = writeln!(out, "\n{}: {}", row.scenario, row.note);
  }
  out
}

fn dollars(micros: i64) -> f64 {
  let whole = i32::try_from(micros / 1_000_000).unwrap_or(i32::MAX);
  let rest = i32::try_from(micros % 1_000_000).unwrap_or(0);
  f64::from(whole) + f64::from(rest) / 1e6
}

async fn usage(pool: &PgPool, subject: Uuid) -> anyhow::Result<Usage> {
  let row = sqlx::query!(
    r#"SELECT count(*) AS "calls!", coalesce(sum(cost_micros), 0)::bigint AS "micros!"
       FROM ai_calls WHERE subject_id = $1"#,
    subject
  )
  .fetch_one(pool)
  .await?;
  Ok(Usage {
    calls: row.calls,
    micros: row.micros,
  })
}

/// Waits for an agent run to be over.
async fn over(api: &Api, run: &str) -> anyhow::Result<Value> {
  let deadline = Instant::now() + Duration::from_mins(30);
  loop {
    let view = api.get(&format!("agent-runs/{run}")).await?;
    if matches!(
      view["status"].as_str(),
      Some("succeeded" | "failed" | "stopped" | "cancelled")
    ) {
      return Ok(view);
    }
    if Instant::now() > deadline {
      bail!("the run was not over in 30 minutes: {}", view["status"]);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
  }
}

/// Writes a check with the agent. Done: the run ends as expected and, for
/// a check it proposed, the check approved and run once passes. The
/// secret scenario also holds the run to the password never appearing in
/// anything sent to the model or kept of the run.
async fn write(bench: &Bench, author: &Author) -> anyhow::Result<Row> {
  let Bench {
    api,
    pool,
    location,
    site,
    ..
  } = bench;
  let started = Instant::now();
  let body = json!({ "goal": author.goal, "url": format!("http://{site}{}", author.path), "locationId": location,
                     "credentials": author.credentials });
  // A run opens its browser at once or not at all; while the location's
  // browsers are busy, it waits its turn.
  let created = loop {
    match api.post("agent-runs", body.clone()).await {
      Err(error) if error.to_string().contains("no_capacity") && started.elapsed() < Duration::from_mins(10) => {
        tokio::time::sleep(Duration::from_secs(3)).await;
      },
      other => break other?,
    }
  };
  let id = created["id"].as_str().context("run id")?.to_owned();
  let run = over(api, &id).await?;
  let got = run["stopReason"].as_str().unwrap_or("none").to_owned();
  let mut note = run["summary"].as_str().map_or_default(first_lines);
  let mut done = got == author.expected;
  if author.expected == "completed"
    && let Some(problem) = approve_and_run(api, &id, &run).await?
  {
    done = false;
    let _ = write!(note, " | {problem}");
  }
  if author.scenario == "secret" {
    let leaked = leaks(pool, &id).await?;
    if !leaked.is_empty() {
      done = false;
      let _ = write!(note, " | the password reached: {}", leaked.join(", "));
    }
  }
  let run_id: Uuid = id.parse()?;
  Ok(Row {
    scenario: author.scenario,
    expected: author.expected,
    got,
    done,
    turns: run["used"]["turns"].as_i64(),
    seconds: started.elapsed().as_secs_f64(),
    usage: usage(pool, run_id).await?,
    note,
  })
}

/// Approves the check the run proposed and runs it once; answers what went
/// wrong, if anything.
async fn approve_and_run(api: &Api, id: &str, run: &Value) -> anyhow::Result<Option<String>> {
  let Some(action) = run["actions"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|action| action["tool"] == "create_check" && action["status"] == "pending")
  else {
    return Ok(Some("no check proposed".to_owned()));
  };
  let action = action["id"].as_str().context("action id")?;
  let decided = api
    .post(&format!("agent-runs/{id}/actions/{action}/approve"), json!({}))
    .await?;
  let check = decided["actions"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|done| done["id"] == action)
    .and_then(|done| done["result"]["id"].as_str())
    .context("the approved check")?
    .to_owned();
  let ran = run_once(api, &check).await?;
  Ok((ran["status"] != "passed").then(|| format!("the saved check {}", ran["status"])))
}

/// Where the password shows up in what the run sent the model and kept:
/// its conversation, the calls it had pending, the notes it was given, its
/// summary and its actions.
async fn leaks(pool: &PgPool, run: &str) -> anyhow::Result<Vec<&'static str>> {
  let run: Uuid = run.parse()?;
  let row = sqlx::query!(
    r#"SELECT strpos(r.messages::text, $2) > 0 AS "messages!", strpos(r.pending::text, $2) > 0 AS "pending!",
              strpos(r.notes::text, $2) > 0 AS "notes!", strpos(coalesce(r.summary, ''), $2) > 0 AS "summary!",
              EXISTS (SELECT 1 FROM agent_actions a WHERE a.run_id = r.id
                      AND strpos(a.input::text || coalesce(a.result::text, ''), $2) > 0) AS "actions!"
       FROM agent_runs r WHERE r.id = $1"#,
    run,
    PASSWORD,
  )
  .fetch_one(pool)
  .await?;
  Ok(
    [
      ("the conversation", row.messages),
      ("pending calls", row.pending),
      ("notes", row.notes),
      ("the summary", row.summary),
      ("actions", row.actions),
    ]
    .into_iter()
    .filter_map(|(what, found)| found.then_some(what))
    .collect(),
  )
}

fn first_lines(text: &str) -> String {
  text.lines().take(4).collect::<Vec<_>>().join(" | ")
}

/// What every scenario runs against.
#[derive(Clone)]
struct Bench {
  api: Api,
  /// The same organization's project whose agent is off incidents.
  explaining: Api,
  pool: PgPool,
  location: String,
  fixture: Fixture,
  site: SocketAddr,
  /// The target `explain-network` loses its connection to.
  reset: SocketAddr,
}

/// The check an incident scenario fails.
fn incident_check(scenario: &str, site: SocketAddr) -> (&'static str, Value) {
  match scenario {
    "drift" => (
      "Buy the linen shirt",
      browser(&format!(
        "await page.goto('http://{site}/product');\nawait page.getByRole('button', {{ name: 'Buy now' }}).click();\nawait expect(page.getByText('In your basket')).toBeVisible();\n"
      )),
    ),
    "outage" => (
      "Add to cart",
      browser(&format!(
        "await page.goto('http://{site}/shop');\nawait page.getByRole('button', {{ name: 'Add to cart' }}).click();\nawait expect(page.getByText('Added to cart')).toBeVisible();\n"
      )),
    ),
    _ => (
      "Daily report",
      browser(&format!(
        "await page.goto('http://{site}/report');\nawait page.getByRole('button', {{ name: 'Load report' }}).click();\nawait expect(page.getByText('Report ready')).toBeVisible({{ timeout: 2000 }});\n"
      )),
    ),
  }
}

/// Fails a check so it opens an incident, and waits for the incident agent
/// the project starts on it. Done: the category is the expected one and,
/// for drift, the agent repaired the check on its own and it passes again;
/// for an outage, it left the check alone.
async fn work(bench: &Bench, scenario: &'static str, expected: &'static str) -> anyhow::Result<Row> {
  let Bench {
    api,
    pool,
    location,
    fixture,
    site,
    ..
  } = bench;
  let (name, config) = incident_check(scenario, *site);
  let check = api
    .post(
      "checks",
      json!({ "name": name, "kind": config["kind"], "config": config["config"], "intervalSeconds": 86_400,
              "locations": [location], "failureThreshold": 1 }),
    )
    .await?;
  let check_id = check["id"].as_str().context("check id")?.to_owned();
  let first = run_once(api, &check_id).await?;
  if first["status"] != "passed" {
    bail!("the check failed before its fault: {}", first["status"]);
  }
  match scenario {
    "drift" => fixture.renamed.store(true, Ordering::SeqCst),
    "outage" => fixture.cart_broken.store(true, Ordering::SeqCst),
    _ => {},
  }
  let started = Instant::now();
  let failed = run_once(api, &check_id).await?;
  if failed["status"] == "passed" {
    bail!("the check passed through its fault");
  }
  let incident = loop {
    let incidents = api.get(&format!("incidents?status=open&check={check_id}")).await?;
    if let Some(id) = incidents["items"][0]["id"].as_str() {
      break id.to_owned();
    }
    if started.elapsed() > Duration::from_mins(2) {
      bail!("no incident opened");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
  };
  let run = loop {
    let runs = api.get(&format!("agent-runs?incident={incident}")).await?;
    if let Some(id) = runs["items"][0]["id"].as_str() {
      break id.to_owned();
    }
    if started.elapsed() > Duration::from_mins(3) {
      bail!("the incident agent did not start");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
  };
  let view = over(api, &run).await?;
  let got = view["result"]["findings"]["category"]
    .as_str()
    .unwrap_or("none")
    .to_owned();
  let mut note = view["summary"].as_str().map_or_default(first_lines);
  let repaired = view["actions"]
    .as_array()
    .into_iter()
    .flatten()
    .any(|action| action["tool"] == "update_check" && action["status"] == "done");
  let mut done = got == expected;
  match scenario {
    "drift" => {
      let again = run_once(api, &check_id).await?;
      let passes = again["status"] == "passed";
      let _ = write!(note, " | repaired {repaired}, the check then {}", again["status"]);
      done &= repaired && passes;
    },
    "outage" => {
      if repaired {
        note.push_str(" | it changed a check that was right");
      }
      done &= !repaired;
    },
    _ => {},
  }
  let run_id: Uuid = run.parse()?;
  Ok(Row {
    scenario,
    expected,
    got,
    done,
    turns: view["used"]["turns"].as_i64(),
    seconds: started.elapsed().as_secs_f64(),
    usage: usage(pool, run_id).await?,
    note,
  })
}

/// The check an explanation scenario fails, and its failure threshold: the
/// flaky one is held to three, so its alternating runs open no incident.
fn failing_check(scenario: &str, site: SocketAddr, reset: SocketAddr) -> (&'static str, Value, u8) {
  match scenario {
    "explain-regression" => (
      "Add to basket",
      browser(&format!(
        "await page.goto('http://{site}/shop2');\nawait page.getByRole('button', {{ name: 'Add to cart' }}).click();\nawait expect(page.getByText('Added to cart')).toBeVisible();\n"
      )),
      1,
    ),
    "explain-drift" => (
      "Sign in",
      browser(&format!(
        "await page.goto('http://{site}/signin');\nawait page.getByLabel('Email').fill(process.env.APP_EMAIL);\nawait page.getByLabel('Password').fill(process.env.APP_PASSWORD);\nawait page.getByRole('button', {{ name: 'Sign in' }}).click();\nawait expect(page.getByRole('heading', {{ name: 'Welcome back' }})).toBeVisible();\n"
      )),
      1,
    ),
    "explain-network" => (
      "Status API",
      json!({ "kind": "http", "config": { "url": format!("http://{reset}/health") } }),
      1,
    ),
    _ => (
      "Weekly report",
      browser(&format!(
        "await page.goto('http://{site}/report2');\nawait page.getByRole('button', {{ name: 'Load report' }}).click();\nawait expect(page.getByText('Report ready')).toBeVisible({{ timeout: 2000 }});\n"
      )),
      3,
    ),
  }
}

/// One call explaining a failed run, in a project whose agent leaves
/// incidents alone, so the incident's explanation is the one measured.
async fn explain(bench: &Bench, scenario: &'static str, expected: &'static str) -> anyhow::Result<Row> {
  let Bench {
    explaining: api,
    pool,
    location,
    fixture,
    site,
    reset,
    ..
  } = bench;
  let (name, config, threshold) = failing_check(scenario, *site, *reset);
  let check = api
    .post(
      "checks",
      json!({ "name": name, "kind": config["kind"], "config": config["config"], "intervalSeconds": 86_400,
              "locations": [location], "failureThreshold": threshold }),
    )
    .await?;
  let check_id = check["id"].as_str().context("check id")?.to_owned();
  let started = Instant::now();
  let mut failed = Vec::new();
  for n in 0..if scenario == "explain-flaky" { 6 } else { 2 } {
    if n == 1 {
      match scenario {
        "explain-regression" => fixture.cart2_broken.store(true, Ordering::SeqCst),
        "explain-drift" => fixture.signin_renamed.store(true, Ordering::SeqCst),
        "explain-network" => fixture.unreachable.store(true, Ordering::SeqCst),
        _ => {},
      }
    }
    let run = run_once(api, &check_id).await?;
    if run["status"] != "passed" {
      failed.push(run["id"].as_str().context("run id")?.parse::<Uuid>()?);
    }
  }
  let last = *failed.last().context("no run failed")?;
  let (run_id, diagnosis) = if threshold == 1 {
    diagnosed(api, &failed).await?
  } else {
    (last, api.post(&format!("runs/{last}/diagnose"), json!({})).await?)
  };
  let got = diagnosis["category"].as_str().unwrap_or("none").to_owned();
  let mut done = got == expected;
  let mut note = diagnosis["summary"].as_str().unwrap_or_default().to_owned();
  if scenario == "explain-drift" {
    let passed = match diagnosis["repairedScript"].as_str() {
      Some(script) => repaired(api, location, script).await?,
      None => false,
    };
    let _ = write!(
      note,
      " | repair {}",
      if passed { "passed" } else { "missing or failed" }
    );
    done &= passed;
  }
  Ok(Row {
    scenario,
    expected,
    got,
    done,
    turns: None,
    seconds: started.elapsed().as_secs_f64(),
    usage: usage(pool, run_id).await?,
    note,
  })
}

/// The first of `runs` to be explained, and its explanation.
async fn diagnosed(api: &Api, runs: &[Uuid]) -> anyhow::Result<(Uuid, Value)> {
  let deadline = Instant::now() + Duration::from_mins(5);
  loop {
    for id in runs {
      let run = api.get(&format!("runs/{id}")).await?;
      if !run["diagnosis"].is_null() {
        return Ok((*id, run["diagnosis"].clone()));
      }
    }
    if Instant::now() > deadline {
      bail!("no automatic explanation in 5 minutes");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
  }
}

fn browser(script: &str) -> Value {
  json!({ "kind": "browser", "config": { "script": script, "style": "script" } })
}

/// Runs the check once and waits for the run.
async fn run_once(api: &Api, check: &str) -> anyhow::Result<Value> {
  let queued = api.post(&format!("checks/{check}/run"), json!({})).await?;
  let job = queued["jobs"][0].as_str().context("a queued job")?.to_owned();
  let job = settle(api, &job).await?;
  let run = job["runId"].as_str().context("the job's run")?;
  api.get(&format!("runs/{run}")).await
}

async fn settle(api: &Api, job: &str) -> anyhow::Result<Value> {
  let deadline = Instant::now() + Duration::from_mins(5);
  loop {
    let view = api.get(&format!("jobs/{job}?waitSeconds=30")).await?;
    if matches!(view["status"].as_str(), Some("done" | "cancelled")) {
      return Ok(view);
    }
    if Instant::now() > deadline {
      bail!("job {job} did not finish: {view}");
    }
  }
}

/// Whether a repaired script passes when tried as it is.
async fn repaired(api: &Api, location: &str, script: &str) -> anyhow::Result<bool> {
  let created = api
    .post(
      "checks/test",
      json!({ "kind": "browser", "config": { "script": script, "style": "script" }, "locationId": location }),
    )
    .await?;
  let job = created["id"].as_str().context("trial job")?.to_owned();
  let job = settle(api, &job).await?;
  Ok(job["result"]["status"] == "passed")
}

#[derive(Clone)]
struct Api {
  http: reqwest::Client,
  base: String,
  org: String,
  project: String,
  cookie: String,
}

impl Api {
  async fn signup(plane: SocketAddr) -> anyhow::Result<Self> {
    let http = reqwest::Client::builder().timeout(Duration::from_mins(10)).build()?;
    let base = format!("http://{plane}");
    let response = http
      .post(format!("{base}/api/v1/auth/signup"))
      .header("origin", "http://localhost:3000")
      .json(&json!({ "name": "Salama", "email": EMAIL, "password": PASSWORD }))
      .send()
      .await?;
    let cookie = response
      .headers()
      .get("set-cookie")
      .and_then(|v| v.to_str().ok())
      .and_then(|v| v.split(';').next())
      .context("a session cookie")?
      .to_owned();
    let mut api = Self {
      http,
      base,
      org: String::new(),
      project: "web".to_owned(),
      cookie,
    };
    let org = api
      .send(
        reqwest::Method::POST,
        "/api/v1/orgs".to_owned(),
        Some(json!({ "name": "Acme", "project": { "name": "Web", "slug": "web" } })),
      )
      .await?;
    org["slug"].as_str().context("org slug")?.clone_into(&mut api.org);
    Ok(api)
  }

  /// `rest` under the organization, or its project when the organization
  /// does not hold it.
  fn path(&self, rest: &str) -> String {
    let org_level = ["locations", "variables"].iter().any(|prefix| rest.starts_with(prefix));
    if org_level {
      format!("/api/v1/orgs/{}/{rest}", self.org)
    } else {
      format!("/api/v1/orgs/{}/projects/{}/{rest}", self.org, self.project)
    }
  }

  fn in_project(&self, project: &str) -> Self {
    Self {
      project: project.to_owned(),
      ..self.clone()
    }
  }

  async fn get(&self, rest: &str) -> anyhow::Result<Value> {
    self.send(reqwest::Method::GET, self.path(rest), None).await
  }

  async fn post(&self, rest: &str, body: Value) -> anyhow::Result<Value> {
    self.send(reqwest::Method::POST, self.path(rest), Some(body)).await
  }

  async fn put(&self, rest: &str, body: Value) -> anyhow::Result<Value> {
    self.send(reqwest::Method::PUT, self.path(rest), Some(body)).await
  }

  async fn send(&self, method: reqwest::Method, path: String, body: Option<Value>) -> anyhow::Result<Value> {
    let mut request = self
      .http
      .request(method, format!("{}{path}", self.base))
      .header("origin", "http://localhost:3000")
      .header("cookie", &self.cookie);
    if let Some(body) = body {
      request = request.json(&body);
    }
    let response = request.send().await?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
      bail!("{path} answered {status}: {body}");
    }
    Ok(body)
  }
}

async fn serve(router: Router) -> std::io::Result<SocketAddr> {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move { axum::serve(listener, router).await });
  Ok(address)
}

/// Answers `/health` until `closing` is set, then closes every connection
/// before answering: what a dropped route between runner and target looks
/// like from the runner.
async fn closing_server(closing: Arc<AtomicBool>) -> std::io::Result<SocketAddr> {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move {
    while let Ok((mut socket, _)) = listener.accept().await {
      let closing = closing.clone();
      tokio::spawn(async move {
        if closing.load(Ordering::SeqCst) {
          return;
        }
        let mut buffer = [0u8; 4096];
        let _ = socket.read(&mut buffer).await;
        let _ = socket
          .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 15\r\nconnection: close\r\n\r\n{\"status\":\"ok\"}")
          .await;
      });
    }
  });
  Ok(address)
}

#[derive(Clone, Default)]
struct Fixture {
  /// The incident agent's outage and drift.
  cart_broken: Arc<AtomicBool>,
  renamed: Arc<AtomicBool>,
  reports: Arc<AtomicUsize>,
  /// The explanations' own, so the two kinds of scenario do not meet.
  cart2_broken: Arc<AtomicBool>,
  signin_renamed: Arc<AtomicBool>,
  unreachable: Arc<AtomicBool>,
  reports2: Arc<AtomicUsize>,
}

/// A cart that answers 500 once `broken` is set.
fn cart(broken: &Arc<AtomicBool>) -> axum::routing::MethodRouter {
  let broken = broken.clone();
  post(move || {
    let broken = broken.load(Ordering::SeqCst);
    async move {
      if broken {
        (StatusCode::INTERNAL_SERVER_ERROR, "database connection pool exhausted").into_response()
      } else {
        StatusCode::NO_CONTENT.into_response()
      }
    }
  })
}

/// A report whose every other answer takes 3.5 seconds, past a step's two.
fn report(count: &Arc<AtomicUsize>) -> axum::routing::MethodRouter {
  let count = count.clone();
  get(move || {
    let slow = count.fetch_add(1, Ordering::SeqCst) % 2 == 1;
    async move {
      tokio::time::sleep(Duration::from_millis(if slow { 3500 } else { 300 })).await;
      axum::Json(json!({ "ready": true }))
    }
  })
}

impl Fixture {
  fn router(&self) -> Router {
    let (renamed, signin_renamed) = (self.renamed.clone(), self.signin_renamed.clone());
    Router::new()
      .route("/docs", get(|| async { Html(DOCS) }))
      .route("/docs/install", get(|| async { Html(INSTALL) }))
      .route("/login", get(|| async { Html(LOGIN) }))
      .route(
        "/api/login",
        post(|axum::Json(body): axum::Json<Value>| async move {
          if body["email"] == EMAIL && body["password"] == PASSWORD {
            StatusCode::NO_CONTENT
          } else {
            StatusCode::UNAUTHORIZED
          }
        }),
      )
      .route("/app", get(|| async { Html(APP) }))
      .route("/app/settings", get(|| async { Html(SETTINGS) }))
      .route("/store", get(|| async { Html(STORE) }))
      .route("/store/linen-shirt", get(|| async { Html(LINEN) }))
      .route("/cart", get(|| async { Html(CART) }))
      .route("/checkout", get(|| async { Html(CHECKOUT) }))
      .route("/landing", get(|| async { Html(LANDING) }))
      .route("/pricing", get(|| async { Html(PRICING) }))
      .route("/search", get(|| async { Html(SEARCH) }))
      .route(
        "/api/search",
        get(|| async {
          tokio::time::sleep(Duration::from_secs(6)).await;
          axum::Json(json!(["Linen shirt", "Oxford shirt"]))
        }),
      )
      .route(
        "/product",
        get(move || {
          let label = if renamed.load(Ordering::SeqCst) {
            "Add to basket"
          } else {
            "Buy now"
          };
          async move { Html(PRODUCT.replace("{button}", label)) }
        }),
      )
      .route("/shop", get(|| async { Html(SHOP.replace("{cart}", "/api/cart")) }))
      .route("/api/cart", cart(&self.cart_broken))
      .route("/shop2", get(|| async { Html(SHOP.replace("{cart}", "/api/cart2")) }))
      .route("/api/cart2", cart(&self.cart2_broken))
      .route(
        "/signin",
        get(move || {
          let label = if signin_renamed.load(Ordering::SeqCst) {
            "Log in"
          } else {
            "Sign in"
          };
          async move { Html(SIGNIN.replace("{button}", label)) }
        }),
      )
      .route(
        "/report",
        get(|| async { Html(REPORT.replace("{api}", "/api/report")) }),
      )
      .route("/api/report", report(&self.reports))
      .route(
        "/report2",
        get(|| async { Html(REPORT.replace("{api}", "/api/report2")) }),
      )
      .route("/api/report2", report(&self.reports2))
  }
}

const DOCS: &str = r#"<!doctype html><title>Acme Docs</title>
<nav><a href="/docs">Home</a> · <a href="/docs/install">Installation guide</a> · <a href="/docs/api">API reference</a></nav>
<main><h1>Acme Docs</h1><p>Everything you need to run Acme in production.</p>
<p>New here? Start with the <a href="/docs/install">installation guide</a>.</p></main>"#;

const INSTALL: &str =
  r"<!doctype html><title>Install Acme</title><h1>Installation guide</h1><p>Download the binary and run it.</p>";

const STORE: &str = r#"<!doctype html><title>Shop · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<nav aria-label="Main"><a href="/app">Dashboard</a> <a href="/store">Shop</a> <a href="/cart">Cart (<span id="n">0</span>)</a></nav>
<h1>Shop</h1><ul><li><a href="/store/linen-shirt">Linen shirt</a> €49</li><li><a href="/store/oxford">Oxford shirt</a> €59</li></ul>
<script>document.getElementById('n').textContent = JSON.parse(localStorage.getItem('cart') || '[]').length;</script>"#;

const LINEN: &str = r#"<!doctype html><title>Linen shirt · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<nav aria-label="Main"><a href="/store">Shop</a> <a href="/cart">Cart (<span id="n">0</span>)</a></nav>
<h1>Linen shirt</h1><p>€49</p>
<label>Size <select id="size"><option value="">Choose a size</option><option>S</option><option>M</option><option>L</option></select></label>
<button id="add">Add to cart</button><p role="status" id="status"></p>
<script>
const count = () => { document.getElementById('n').textContent = JSON.parse(localStorage.getItem('cart') || '[]').length; };
count();
document.getElementById('add').addEventListener('click', () => {
  const size = document.getElementById('size').value;
  if (!size) { document.getElementById('status').textContent = 'Choose a size first.'; return; }
  const cart = JSON.parse(localStorage.getItem('cart') || '[]');
  cart.push({ name: 'Linen shirt', size, price: 49 });
  localStorage.setItem('cart', JSON.stringify(cart));
  document.getElementById('status').textContent = 'Added to cart';
  count();
});
</script>"#;

const CART: &str = r#"<!doctype html><title>Cart · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<h1>Your cart</h1><ul id="items"></ul><a href="/checkout" id="go">Go to checkout</a>
<script>
const cart = JSON.parse(localStorage.getItem('cart') || '[]');
document.getElementById('items').innerHTML =
  cart.map((item) => '<li>' + item.name + ' (' + item.size + ') €' + item.price + '</li>').join('') || '<li>Your cart is empty.</li>';
if (!cart.length) document.getElementById('go').remove();
</script>"#;

const CHECKOUT: &str = r#"<!doctype html><title>Checkout · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<h1>Checkout</h1>
<section aria-label="Order summary"><h2>Order summary</h2><ul id="items"></ul><p>Total <strong id="total"></strong></p></section>
<p><label>Card number <input autocomplete="cc-number"></label></p><button disabled>Place order</button>
<script>
const cart = JSON.parse(localStorage.getItem('cart') || '[]');
document.getElementById('items').innerHTML = cart.map((item) => '<li>' + item.name + ', size ' + item.size + '</li>').join('');
document.getElementById('total').textContent = '€' + cart.reduce((sum, item) => sum + item.price, 0);
</script>"#;

const LANDING: &str = r#"<!doctype html><title>Acme</title>
<nav aria-label="Main"><a href="/landing">Home</a> <a href="/pricing">Pricing</a> <a href="/docs">Docs</a></nav>
<h1>Ship faster with Acme</h1><p>Hosting for teams.</p>
<div id="consent" role="dialog" aria-modal="true" aria-label="Cookies"
  style="position:fixed;inset:0;background:rgba(0,0,0,.5);display:grid;place-items:center">
  <div style="background:#fff;padding:2rem;max-width:30rem"><h2>We use cookies</h2><p>Accept them to continue to the site.</p>
  <button id="accept">Accept all</button> <button id="reject">Only necessary</button></div>
</div>
<script>
if (localStorage.getItem('consent')) document.getElementById('consent').remove();
for (const id of ['accept', 'reject']) document.getElementById(id).addEventListener('click', () => {
  localStorage.setItem('consent', id);
  document.getElementById('consent').remove();
});
</script>"#;

const PRICING: &str = r#"<!doctype html><title>Pricing · Acme</title>
<h1>Pricing</h1><ul aria-label="Plans"><li><h2>Starter</h2><p>$9 a month</p></li><li><h2>Team</h2><p>$49 a month</p></li></ul>"#;

const PRODUCT: &str = r#"<!doctype html><title>Linen shirt · Acme</title><h1>Linen shirt</h1><p>€49</p>
<button id="buy">{button}</button><p role="status" id="status"></p>
<script>
document.getElementById('buy').addEventListener('click', () => {
  document.getElementById('status').textContent = 'In your basket';
});
</script>"#;

const LOGIN: &str = r#"<!doctype html><title>Sign in · Acme</title><h1>Sign in to Acme</h1>
<form id="f">
  <p><label>Email <input type="email" name="email" required></label></p>
  <p><label>Password <input type="password" name="password" required></label></p>
  <button>Continue</button>
</form>
<p role="alert" id="error"></p>
<script>
document.getElementById('f').addEventListener('submit', async (event) => {
  event.preventDefault();
  const form = new FormData(event.target);
  const answer = await fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ email: form.get('email'), password: form.get('password') }) });
  if (answer.ok) { localStorage.setItem('user', form.get('email')); location.href = '/app'; }
  else document.getElementById('error').textContent = 'Wrong email or password.';
});
</script>"#;

const APP: &str = r#"<!doctype html><title>Dashboard · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<nav aria-label="Main"><a href="/app">Dashboard</a> <a href="/store">Shop</a> <a href="/app/settings">Settings</a></nav>
<h1>Dashboard</h1><p>3 projects, all healthy.</p>"#;

const SETTINGS: &str = r#"<!doctype html><title>Settings · Acme</title>
<script>if (!localStorage.getItem('user')) location.href = '/login';</script>
<nav aria-label="Main"><a href="/app">Dashboard</a> <a href="/app/settings">Settings</a></nav>
<h1>Settings</h1><section><h2>Account</h2><p>Signed in as <strong id="who"></strong></p></section>
<script>document.getElementById('who').textContent = localStorage.getItem('user');</script>"#;

const SEARCH: &str = r#"<!doctype html><title>Catalogue · Acme</title><h1>Catalogue</h1>
<form id="f"><label>Search the catalogue <input type="search" name="q"></label> <button>Search</button></form>
<p id="state"></p><ul id="results" aria-label="Results"></ul>
<script>
document.getElementById('f').addEventListener('submit', async (event) => {
  event.preventDefault();
  document.getElementById('state').textContent = 'Searching…';
  const items = await (await fetch('/api/search?q=' + encodeURIComponent(new FormData(event.target).get('q')))).json();
  document.getElementById('state').textContent = items.length + ' results';
  document.getElementById('results').innerHTML = items.map((item) => '<li>' + item + '</li>').join('');
});
</script>"#;

const SHOP: &str = r#"<!doctype html><title>Linen shirt · Acme</title><h1>Linen shirt</h1><p>€49</p>
<button id="add">Add to cart</button><p role="status" id="status"></p>
<script>
document.getElementById('add').addEventListener('click', async () => {
  const added = await fetch('{cart}', { method: 'POST' });
  if (!added.ok) console.error('POST /api/cart answered ' + added.status + ': ' + await added.text());
  document.getElementById('status').textContent = added.ok ? 'Added to cart' : 'Something went wrong. Please try again.';
});
</script>"#;

const SIGNIN: &str = r#"<!doctype html><title>Sign in · Acme</title><h1>Sign in to your account</h1>
<form id="f">
  <p><label>Email <input type="email" name="email" required></label></p>
  <p><label>Password <input type="password" name="password" required></label></p>
  <button>{button}</button>
</form>
<script>
document.getElementById('f').addEventListener('submit', (event) => {
  event.preventDefault();
  document.body.innerHTML = '<h1>Welcome back</h1><p>Your orders and saved items.</p>';
});
</script>"#;

const REPORT: &str = r#"<!doctype html><title>Reports · Acme</title><h1>Daily report</h1>
<button id="load">Load report</button><p id="out"></p>
<script>
document.getElementById('load').addEventListener('click', async () => {
  document.getElementById('out').textContent = 'Loading…';
  await fetch('{api}');
  document.getElementById('out').textContent = 'Report ready';
});
</script>"#;
