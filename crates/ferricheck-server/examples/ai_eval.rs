//! The AI features against the real model, through the whole product: a
//! control plane on a database of its own, a runner driving ferridriver,
//! and a site with pages to write checks for and failures to diagnose.
//! Prints each scenario's verdict, repair rounds, time, tokens and cost, so
//! a change to a prompt or an effort level can be judged before and after.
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
  ok: bool,
  rounds: Option<i64>,
  seconds: f64,
  usage: Usage,
  note: String,
}

#[derive(Default, Clone, Copy)]
struct Usage {
  calls: i64,
  input: i64,
  output: i64,
  cache_read: i64,
  cache_write: i64,
  micros: i64,
}

/// Drafts: the scenario, the page it starts on, the goal, and how the
/// draft should end.
const DRAFTS: [(&str, &str, &str, &str); 5] = [
  (
    "static-page",
    "/docs",
    "Check the docs home page shows its Acme Docs heading and links to the installation guide",
    "ready",
  ),
  (
    "contact-form",
    "/contact",
    "Send a message through the contact form and check the page confirms it was sent",
    "ready",
  ),
  (
    "login-journey",
    "/login",
    "Sign in with the account in APP_EMAIL and APP_PASSWORD, open Settings, and check it shows the signed-in email",
    "ready",
  ),
  (
    "slow-search",
    "/search",
    "Search the catalogue for shirt and check at least one shirt is listed in the results",
    "ready",
  ),
  (
    "impossible",
    "/docs",
    "Buy the annual plan with a saved card and download the invoice PDF",
    "failed",
  ),
];

/// Diagnoses: the scenario and the category its failure belongs to.
const DIAGNOSES: [(&str, &str); 4] = [
  ("app-regression", "app_regression"),
  ("check-drift", "check_drift"),
  ("network", "network"),
  ("flaky", "flaky"),
];

async fn evaluate(pool: PgPool, only: &[String]) -> anyhow::Result<()> {
  let storage = std::env::temp_dir().join(format!("ferricheck-ai-eval-{}", Uuid::now_v7()));
  let (bench, runner) = set_up(pool, &storage).await?;
  let wanted = |name: &str| only.is_empty() || only.iter().any(|o| o == name);
  let mut tasks = tokio::task::JoinSet::new();
  for (scenario, path, goal, expected) in DRAFTS.into_iter().filter(|(name, ..)| wanted(name)) {
    let bench = bench.clone();
    tasks.spawn(async move {
      let row = draft(&bench, scenario, path, goal, expected).await;
      failed_as_row(scenario, expected, row)
    });
  }
  for (scenario, expected) in DIAGNOSES.into_iter().filter(|(name, _)| wanted(name)) {
    let bench = bench.clone();
    tasks.spawn(async move {
      let row = diagnosis(&bench, scenario, expected).await;
      failed_as_row(scenario, expected, row)
    });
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
/// runner there and the variables the login draft needs, and the site.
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
    "model {} at {}, draft effort {:?}, diagnosis effort {:?}",
    config.ai_model, config.ai_url, config.ai_draft_effort, config.ai_diagnosis_effort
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
    "UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1",
    api.org
  )
  .execute(&pool)
  .await?;
  let location = api.post("locations", json!({ "name": "Eval" })).await?["id"]
    .as_str()
    .context("location id")?
    .to_owned();
  let token = api
    .post(&format!("locations/{location}/runners"), json!({ "name": "eval" }))
    .await?["token"]
    .as_str()
    .context("runner token")?
    .to_owned();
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
  let shutdown = CancellationToken::new();
  let task = tokio::spawn(ferricheck_runner::run(
    RunnerConfig {
      url: format!("http://{plane}").parse()?,
      location_key: None,
      token: Some(token),
      name: None,
      concurrency: 6,
      browsers: 5,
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
      pool,
      location,
      fixture,
      site,
      reset,
    },
    Runner { shutdown, task },
  ))
}

fn table(rows: &[Row]) -> String {
  let mut out = String::new();
  let _ = writeln!(
    out,
    "\n{:<15} {:<15} {:<15} {:<4} {:>6} {:>7} {:>5} {:>8} {:>7} {:>9} {:>9} {:>8}",
    "scenario",
    "expected",
    "got",
    "ok",
    "rounds",
    "seconds",
    "calls",
    "input",
    "output",
    "cache rd",
    "cache wr",
    "cost $"
  );
  let mut total = Usage::default();
  for row in rows {
    let u = row.usage;
    total.calls += u.calls;
    total.input += u.input;
    total.output += u.output;
    total.cache_read += u.cache_read;
    total.cache_write += u.cache_write;
    total.micros += u.micros;
    let _ = writeln!(
      out,
      "{:<15} {:<15} {:<15} {:<4} {:>6} {:>7.1} {:>5} {:>8} {:>7} {:>9} {:>9} {:>8.4}",
      row.scenario,
      row.expected,
      row.got,
      if row.ok { "pass" } else { "FAIL" },
      row.rounds.map_or_else(|| "-".to_owned(), |r| r.to_string()),
      row.seconds,
      u.calls,
      u.input,
      u.output,
      u.cache_read,
      u.cache_write,
      cost(u.micros),
    );
  }
  let passed = rows.iter().filter(|row| row.ok).count();
  let _ = writeln!(
    out,
    "{:<15} {:<15} {:<15} {:<4} {:>6} {:>7} {:>5} {:>8} {:>7} {:>9} {:>9} {:>8.4}",
    "total",
    "",
    format!("{passed}/{} passed", rows.len()),
    "",
    "",
    "",
    total.calls,
    total.input,
    total.output,
    total.cache_read,
    total.cache_write,
    cost(total.micros),
  );
  for row in rows.iter().filter(|row| !row.note.is_empty()) {
    let _ = writeln!(out, "\n{}: {}", row.scenario, row.note);
  }
  out
}

fn cost(micros: i64) -> f64 {
  let whole = i32::try_from(micros / 1_000_000).unwrap_or(i32::MAX);
  let rest = i32::try_from(micros % 1_000_000).unwrap_or(0);
  f64::from(whole) + f64::from(rest) / 1e6
}

async fn usage(pool: &PgPool, subject: Uuid) -> anyhow::Result<Usage> {
  let row = sqlx::query!(
    r#"SELECT count(*) AS "calls!", coalesce(sum(input_tokens), 0)::bigint AS "input!",
              coalesce(sum(output_tokens), 0)::bigint AS "output!",
              coalesce(sum(cache_read_tokens), 0)::bigint AS "cache_read!",
              coalesce(sum(cache_write_tokens), 0)::bigint AS "cache_write!",
              coalesce(sum(cost_micros), 0)::bigint AS "micros!"
       FROM ai_calls WHERE subject_id = $1"#,
    subject
  )
  .fetch_one(pool)
  .await?;
  Ok(Usage {
    calls: row.calls,
    input: row.input,
    output: row.output,
    cache_read: row.cache_read,
    cache_write: row.cache_write,
    micros: row.micros,
  })
}

async fn draft(
  bench: &Bench,
  scenario: &'static str,
  path: &str,
  goal: &str,
  expected: &'static str,
) -> anyhow::Result<Row> {
  let Bench {
    api,
    pool,
    location,
    site,
    ..
  } = bench;
  let started = Instant::now();
  let body = json!({ "goal": goal, "url": format!("http://{site}{path}"), "locationId": location });
  // A draft explores in a browser of its own; while the location's are
  // busy, it waits its turn.
  let created = loop {
    match api.post("drafts", body.clone()).await {
      Err(error) if error.to_string().contains("no_capacity") && started.elapsed() < Duration::from_mins(10) => {
        tokio::time::sleep(Duration::from_secs(3)).await;
      },
      other => break other?,
    }
  };
  let id: Uuid = created["id"].as_str().context("draft id")?.parse()?;
  let deadline = Instant::now() + Duration::from_mins(15);
  let settled = loop {
    let draft = api.get(&format!("drafts/{id}")).await?;
    if matches!(draft["status"].as_str(), Some("ready" | "failed")) {
      break draft;
    }
    if Instant::now() > deadline {
      bail!("the draft did not settle in 15 minutes: {draft}");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
  };
  let got = settled["status"].as_str().unwrap_or_default().to_owned();
  let mut note = settled["error"].as_str().map(first_lines).unwrap_or_default();
  if note.is_empty() && got == "ready" && std::env::var_os("FERRICHECK_AI_EVAL_SCRIPTS").is_some() {
    note = settled["script"].as_str().unwrap_or_default().to_owned();
  }
  Ok(Row {
    scenario,
    expected,
    ok: got == expected,
    got,
    rounds: settled["attempts"].as_i64(),
    seconds: started.elapsed().as_secs_f64(),
    usage: usage(pool, id).await?,
    note,
  })
}

fn first_lines(text: &str) -> String {
  text.lines().take(6).collect::<Vec<_>>().join(" | ")
}

/// What every scenario runs against.
#[derive(Clone)]
struct Bench {
  api: Api,
  pool: PgPool,
  location: String,
  fixture: Fixture,
  site: SocketAddr,
  /// The target `network` loses its connection to.
  reset: SocketAddr,
}

/// The check a diagnosis scenario fails, and its failure threshold: the
/// flaky one is held to three, so its alternating runs open no incident.
fn failing_check(scenario: &str, site: SocketAddr, reset: SocketAddr) -> (&'static str, Value, u8) {
  match scenario {
    "app-regression" => (
      "Add to cart",
      browser(&format!(
        "await page.goto('http://{site}/shop');\nawait page.getByRole('button', {{ name: 'Add to cart' }}).click();\nawait expect(page.getByText('Added to cart')).toBeVisible();\n"
      )),
      1,
    ),
    "check-drift" => (
      "Sign in",
      browser(&format!(
        "await page.goto('http://{site}/signin');\nawait page.getByLabel('Email').fill(process.env.APP_EMAIL);\nawait page.getByLabel('Password').fill(process.env.APP_PASSWORD);\nawait page.getByRole('button', {{ name: 'Sign in' }}).click();\nawait expect(page.getByRole('heading', {{ name: 'Welcome back' }})).toBeVisible();\n"
      )),
      1,
    ),
    "network" => (
      "Status API",
      json!({ "kind": "http", "config": { "url": format!("http://{reset}/health") } }),
      1,
    ),
    _ => (
      "Daily report",
      browser(&format!(
        "await page.goto('http://{site}/report');\nawait page.getByRole('button', {{ name: 'Load report' }}).click();\nawait expect(page.getByText('Report ready')).toBeVisible({{ timeout: 2000 }});\n"
      )),
      3,
    ),
  }
}

async fn diagnosis(bench: &Bench, scenario: &'static str, expected: &'static str) -> anyhow::Result<Row> {
  let Bench {
    api,
    pool,
    location,
    fixture,
    site,
    reset,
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
  for n in 0..if scenario == "flaky" { 6 } else { 2 } {
    if n == 1 {
      match scenario {
        "app-regression" => fixture.cart_broken.store(true, Ordering::SeqCst),
        "check-drift" => fixture.renamed.store(true, Ordering::SeqCst),
        "network" => fixture.unreachable.store(true, Ordering::SeqCst),
        _ => {},
      }
    }
    let run = run_once(api, &check_id).await?;
    if run["status"] != "passed" {
      failed.push(run["id"].as_str().context("run id")?.parse::<Uuid>()?);
    }
  }
  let last = *failed.last().context("no run failed")?;
  // The run that opens an incident is diagnosed without asking; with no
  // incident, the last failure is asked about.
  let (run_id, diagnosis) = if threshold == 1 {
    diagnosed(api, &failed).await?
  } else {
    (last, api.post(&format!("runs/{last}/diagnose"), json!({})).await?)
  };
  let got = diagnosis["category"].as_str().unwrap_or("none").to_owned();
  let mut ok = got == expected;
  let mut note = diagnosis["summary"].as_str().unwrap_or_default().to_owned();
  if scenario == "check-drift" {
    let passed = match diagnosis["repairedScript"].as_str() {
      Some(script) => repaired(api, location, script).await?,
      None => false,
    };
    let _ = write!(
      note,
      " | repair {}",
      if passed { "passed" } else { "missing or failed" }
    );
    ok &= passed;
  }
  Ok(Row {
    scenario,
    expected,
    ok,
    got,
    rounds: None,
    seconds: started.elapsed().as_secs_f64(),
    usage: usage(pool, run_id).await?,
    note,
  })
}

/// The first of `runs` to be diagnosed, and its diagnosis.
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
      bail!("no automatic diagnosis in 5 minutes");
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
      format!("/api/v1/orgs/{}/projects/web/{rest}", self.org)
    }
  }

  async fn get(&self, rest: &str) -> anyhow::Result<Value> {
    self.send(reqwest::Method::GET, self.path(rest), None).await
  }

  async fn post(&self, rest: &str, body: Value) -> anyhow::Result<Value> {
    self.send(reqwest::Method::POST, self.path(rest), Some(body)).await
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
  cart_broken: Arc<AtomicBool>,
  renamed: Arc<AtomicBool>,
  unreachable: Arc<AtomicBool>,
  reports: Arc<AtomicUsize>,
}

impl Fixture {
  fn router(&self) -> Router {
    let (cart, renamed, reports) = (self.cart_broken.clone(), self.renamed.clone(), self.reports.clone());
    Router::new()
      .route("/docs", get(|| async { Html(DOCS) }))
      .route("/docs/install", get(|| async { Html(INSTALL) }))
      .route("/contact", get(|| async { Html(CONTACT) }))
      .route("/api/contact", post(|| async { StatusCode::NO_CONTENT }))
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
      .route("/search", get(|| async { Html(SEARCH) }))
      .route(
        "/api/search",
        get(|| async {
          tokio::time::sleep(Duration::from_secs(6)).await;
          axum::Json(json!(["Linen shirt", "Oxford shirt"]))
        }),
      )
      .route("/shop", get(|| async { Html(SHOP) }))
      .route(
        "/api/cart",
        post(move || {
          let broken = cart.load(Ordering::SeqCst);
          async move {
            if broken {
              (StatusCode::INTERNAL_SERVER_ERROR, "database connection pool exhausted").into_response()
            } else {
              StatusCode::NO_CONTENT.into_response()
            }
          }
        }),
      )
      .route(
        "/signin",
        get(move || {
          let label = if renamed.load(Ordering::SeqCst) {
            "Log in"
          } else {
            "Sign in"
          };
          async move { Html(SIGNIN.replace("{button}", label)) }
        }),
      )
      .route("/report", get(|| async { Html(REPORT) }))
      .route(
        "/api/report",
        get(move || {
          let slow = reports.fetch_add(1, Ordering::SeqCst) % 2 == 1;
          async move {
            tokio::time::sleep(Duration::from_millis(if slow { 3500 } else { 300 })).await;
            axum::Json(json!({ "ready": true }))
          }
        }),
      )
  }
}

const DOCS: &str = r#"<!doctype html><title>Acme Docs</title>
<nav><a href="/docs">Home</a> · <a href="/docs/install">Installation guide</a> · <a href="/docs/api">API reference</a></nav>
<main><h1>Acme Docs</h1><p>Everything you need to run Acme in production.</p>
<p>New here? Start with the <a href="/docs/install">installation guide</a>.</p></main>"#;

const INSTALL: &str =
  r"<!doctype html><title>Install Acme</title><h1>Installation guide</h1><p>Download the binary and run it.</p>";

const CONTACT: &str = r#"<!doctype html><title>Contact Acme</title><h1>Contact us</h1>
<form id="f">
  <p><label>Name <input name="name" required></label></p>
  <p><label>Email <input type="email" name="email" required></label></p>
  <p><label>Message <textarea name="message" required></textarea></label></p>
  <button>Send message</button>
</form>
<p role="status" id="status"></p>
<script>
document.getElementById('f').addEventListener('submit', async (event) => {
  event.preventDefault();
  const sent = await fetch('/api/contact', { method: 'POST', body: new FormData(event.target) });
  document.getElementById('status').textContent = sent.ok ? 'Thanks! We will reply within one working day.' : 'Sending failed.';
  event.target.hidden = sent.ok;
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
<nav aria-label="Main"><a href="/app">Dashboard</a> <a href="/app/projects">Projects</a> <a href="/app/settings">Settings</a></nav>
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
  const added = await fetch('/api/cart', { method: 'POST' });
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
  await fetch('/api/report');
  document.getElementById('out').textContent = 'Report ready';
});
</script>"#;
