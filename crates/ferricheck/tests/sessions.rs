#![cfg(test)]

//! `ferricheck session` against a control plane: `open` waits through
//! refusals as long as it is told to, under one idempotency key, and `end
//! --all` ends by label; and a runner killed outright takes its sessions'
//! browsers with it.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::sync::Mutex;

const ORIGIN: &str = "http://localhost:3000";

fn config(storage: &Path) -> ServerConfig {
  ServerConfig {
    database_url: "postgres://unused".to_owned(),
    database_pool: 8,
    database_background_pool: 4,
    database_claim_pool: 2,
    database_statement_timeout_seconds: 30,
    database_background_statement_timeout_seconds: 300,
    database_idle_transaction_timeout_seconds: 60,
    session_url: None,
    bind: "127.0.0.1:0".parse().unwrap(),
    public_url: ORIGIN.parse().unwrap(),

    releases_url: "https://example.com/releases".parse().unwrap(),
    cli_release: None,
    build_sha: None,
    secret_key: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".to_owned(),
    secret_keys_previous: String::new(),
    storage: format!("file://{}", storage.display()),
    smtp_url: None,
    email: Email::Off,
    mail_from: "ferricheck <alerts@example.com>".to_owned(),
    invitation_seconds: 604_800,
    ai_provider: None,
    ai_api_key: None,
    anthropic_api_key: None,
    openai_api_key: None,
    bedrock_region: None,
    bedrock_access_key_id: None,
    bedrock_secret_access_key: None,
    bedrock_session_token: None,
    bedrock_bearer_token: None,
    ai_model: "test".to_owned(),
    ai_base_url: None,
    ai_url: "https://api.anthropic.com".parse().unwrap(),
    ai_agent_model: "test".to_owned(),
    ai_triage_model: "test-triage".to_owned(),
    ai_agent_effort: ferricheck_server::ai::messages::Effort::Low,
    ai_diagnosis_effort: ferricheck_server::ai::messages::Effort::Low,
    retention_days: 90,
    run_detail_days: 30,
    github_client_id: None,
    github_client_secret: None,
    google_client_id: None,
    google_client_secret: None,
    oauth_test_base: None,
    vendor_test_base: None,
    edition: Edition::SelfHosted,
    admin_email: None,
    admin_password: None,
    stripe_secret_key: None,
    stripe_webhook_secret: None,
    stripe_pro_price: None,
    stripe_pro_usage_price: None,
    stripe_team_price: None,
    stripe_team_usage_price: None,
    stripe_agent_price: None,
    stripe_trial_days: 14,
    sales_contact: None,
    stripe_api_base: "https://api.stripe.com".parse().unwrap(),
    twilio: ferricheck_server::config::TwilioConfig::default(),
    signup: Signup::Open,
    trust_proxy: false,
    auth_attempts: 20,
    allow_private_egress: true,
    egress: EgressConfig::default(),
    dns_resolver: None,
    internal_url: None,
    recording_max_minutes: 15,
    recording_idle_seconds: 300,
    role: Role::All,
    runner_image: None,
    tunnel_image: None,
    runner_prune_days: 7,
    min_runner_version: None,
    min_tunnel_version: None,
    operator_org: None,
    public_locations: Vec::new(),
    operator_api_key: None,
    operator_heartbeat_url: None,
    runs_jobs: false,
    metrics_token: None,
    metrics_bind: None,
    sandbox_image: None,
  }
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  address
}

async fn cli(url: &str, args: &[&str]) -> (i32, Value, String) {
  let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"))
    .args(args)
    .args(["--output", "json"])
    .env("FERRICHECK_URL", url)
    .env("FERRICHECK_ORG", "acme")
    .env("FERRICHECK_API_KEY", "fck_test")
    .env_remove("FERRICHECK_OUTPUT")
    .output()
    .await
    .expect("running ferricheck");
  let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
  let document = serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap_or(Value::Null);
  (
    output.status.code().unwrap_or(-1),
    document,
    String::from_utf8_lossy(&output.stderr).into_owned(),
  )
}

/// What the stand-in control plane was asked.
#[derive(Default)]
struct Asked {
  opens: Vec<(Option<String>, Value)>,
  ends: Vec<Value>,
  refusals: usize,
  /// Refuse for the plan's quota rather than for want of room.
  quota: bool,
}

type Shared = Arc<Mutex<Asked>>;

/// A control plane that refuses `refusals` opens for want of room, asking
/// to be left a second each time, then opens the session.
fn stand_in(asked: Shared) -> Router {
  Router::new()
    .route(
      "/api/v1/orgs/acme/locations",
      get(|| async {
        let office = json!({ "id": "0192a3b4-0000-7000-8000-00000000000a", "slug": "office" });
        Json(json!({ "items": [office], "nextCursor": null }))
      }),
    )
    .route(
      "/api/v1/orgs/acme/projects/web/sessions",
      post(
        |State(asked): State<Shared>, headers: HeaderMap, Json(body): Json<Value>| async move {
          let mut asked = asked.lock().unwrap();
          let key = headers
            .get("idempotency-key")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
          asked.opens.push((key, body));
          if asked.opens.len() <= asked.refusals {
            let error = if asked.quota {
              json!({ "code": "quota_exceeded",
                      "message": "at most 5 sessions can be open at once on your plan; end one first" })
            } else {
              json!({ "code": "no_capacity",
                      "message": "no runner at this location can start a browser session now" })
            };
            return (
              StatusCode::TOO_MANY_REQUESTS,
              [("retry-after", "1")],
              Json(json!({ "error": error })),
            );
          }
          (
            StatusCode::CREATED,
            [("retry-after", "0")],
            Json(
              json!({ "id": "0192a3b4-0000-7000-8000-0000000000b1", "status": "queued", "kind": "cdp",
                       "connect": { "endpoint": "cdp", "url": "ws://localhost/cdp?token=fcb_x",
                                    "expiresAt": "2026-10-31T12:00:00Z" } }),
            ),
          )
        },
      ),
    )
    .route(
      "/api/v1/orgs/acme/projects/web/sessions/{id}",
      get(|UrlPath(id): UrlPath<String>| async move {
        Json(json!({ "id": id, "status": "live", "kind": "cdp", "idleSeconds": 300 }))
      }),
    )
    .route(
      "/api/v1/orgs/acme/projects/web/sessions/end",
      post(|State(asked): State<Shared>, Json(body): Json<Value>| async move {
        asked.lock().unwrap().ends.push(body);
        Json(json!({ "ended": ["0192a3b4-0000-7000-8000-0000000000b1"] }))
      }),
    )
    .with_state(asked)
}

#[tokio::test]
async fn session_open_waits_for_room_and_end_ends_by_label() {
  let asked = Shared::default();
  asked.lock().unwrap().refusals = 2;
  let url = format!("http://{}", serve(stand_in(asked.clone())).await);
  let open = [
    "session",
    "open",
    "--kind",
    "cdp",
    "--location",
    "office",
    "--project",
    "web",
    "--detach",
    "--label",
    "ci_run=1234",
    "--label",
    "branch=main",
    "--browser-file",
    "signed-in",
    "--timeout",
    "20",
  ];
  let started = std::time::Instant::now();
  let (code, document, stderr) = cli(&url, &open).await;
  assert_eq!(code, 0, "{document} {stderr}");
  assert_eq!(
    document["data"]["connect"]["url"], "ws://localhost/cdp?token=fcb_x",
    "{document}"
  );
  assert!(
    started.elapsed() >= Duration::from_secs(2),
    "it waited as long as it was asked"
  );
  assert!(stderr.matches("trying again in 1 s").count() == 2, "{stderr}");
  {
    let asked_now = asked.lock().unwrap();
    assert_eq!(asked_now.opens.len(), 3, "two refusals, then the session");
    let keys: Vec<&Option<String>> = asked_now.opens.iter().map(|(key, _)| key).collect();
    assert!(
      keys[0].is_some() && keys.iter().all(|key| *key == keys[0]),
      "one key for every attempt: {keys:?}"
    );
    let body = &asked_now.opens[2].1;
    assert_eq!(body["labels"], json!({ "ci_run": "1234", "branch": "main" }));
    assert_eq!(body["browserFile"], "signed-in");
    assert_eq!(body["record"], true);
  }

  // Out of time, it gives up with why.
  asked.lock().unwrap().refusals = usize::MAX;
  let short = [
    "session",
    "open",
    "--kind",
    "cdp",
    "--location",
    "office",
    "--project",
    "web",
    "--detach",
    "--timeout",
    "2",
  ];
  let (code, document, _) = cli(&url, &short).await;
  assert_ne!(code, 0, "{document}");
  assert_eq!(document["error"]["code"], "no_capacity", "{document}");
  // A plan's quota is told as itself, so CI knows to end a session.
  asked.lock().unwrap().quota = true;
  let (code, document, _) = cli(&url, &short).await;
  assert_ne!(code, 0, "{document}");
  assert_eq!(document["error"]["code"], "quota_exceeded", "{document}");
  assert!(
    document["error"]["message"].as_str().unwrap().contains("end one first"),
    "{document}"
  );

  let (code, document, stderr) = cli(
    &url,
    &["session", "end", "--all", "--label", "ci_run=1234", "--project", "web"],
  )
  .await;
  assert_eq!(code, 0, "{document} {stderr}");
  assert_eq!(document["data"]["ended"].as_array().unwrap().len(), 1, "{document}");
  assert_eq!(asked.lock().unwrap().ends, [json!({ "labels": { "ci_run": "1234" } })]);
  let (code, _, stderr) = cli(&url, &["session", "end", "--all", "--project", "web"]).await;
  assert_ne!(code, 0, "ending everything names a label: {stderr}");
}

/// Whether `pid` runs. A zombie has exited, but `kill -0` answers for it
/// until something reaps it, and an orphan can wait long for that: in a
/// container whose first process is not an init, forever.
fn running(pid: u32) -> bool {
  std::process::Command::new("ps")
    .args(["-o", "stat=", "-p", &pid.to_string()])
    .output()
    .is_ok_and(|output| {
      let state = String::from_utf8_lossy(&output.stdout);
      let state = state.trim();
      !state.is_empty() && !state.starts_with('Z')
    })
}

/// What each of `pids` is doing, and on Linux every process still holding
/// the pipe its standard input reads, whose other end the runner held.
fn survivors(pids: &[u32]) -> String {
  let script = r#"
for pid in "$@"; do
  ps -o pid=,ppid=,stat=,wchan:24=,args= -p "$pid" | cut -c1-200
  pipe=$(readlink "/proc/$pid/fd/0" 2>/dev/null) || continue
  case $pipe in pipe:*) ;; *) continue ;; esac
  for fd in /proc/[0-9]*/fd/*; do
    [ "$(readlink "$fd" 2>/dev/null)" = "$pipe" ] || continue
    holder=${fd#/proc/}; holder=${holder%%/*}
    [ "$holder" = "$pid" ] || echo "    $pipe is also open in $holder: $(ps -o args= -p "$holder" | cut -c1-120)"
  done
done"#;
  std::process::Command::new("sh")
    .args(["-c", script, "sh"])
    .args(pids.iter().map(u32::to_string))
    .output()
    .map_or_default(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `pid` and every process under it.
fn tree(pid: u32) -> Vec<u32> {
  let mut all = vec![pid];
  let mut at = 0;
  while at < all.len() {
    let children = std::process::Command::new("pgrep")
      .args(["-P", &all[at].to_string()])
      .output()
      .map_or_default(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    all.extend(children.split_whitespace().filter_map(|pid| pid.parse::<u32>().ok()));
    at += 1;
  }
  all
}

fn ferridriver() -> String {
  std::env::var("FERRICHECK_FERRIDRIVER").unwrap_or_else(|_| "ferridriver".to_owned())
}

async fn request(
  http: &reqwest::Client,
  base: &str,
  cookie: &str,
  method: reqwest::Method,
  path: String,
  body: Value,
) -> (StatusCode, Value) {
  let response = http
    .request(method, format!("{base}/api/v1/orgs/{path}"))
    .header("origin", ORIGIN)
    .header("cookie", cookie)
    .json(&body)
    .send()
    .await
    .unwrap();
  (response.status(), response.json::<Value>().await.unwrap_or(Value::Null))
}

/// A control plane with its loops, a person signed up with a project and a
/// location, and a real runner there.
fn runner_bin() -> std::path::PathBuf {
  static BUILT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
  BUILT
    .get_or_init(|| {
      let cli = Path::new(env!("CARGO_BIN_EXE_ferricheck"));
      let candidate = cli.with_file_name(format!("ferricheck-runner{}", std::env::consts::EXE_SUFFIX));
      if !candidate.exists() {
        let status = std::process::Command::new(env!("CARGO"))
          .args([
            "build",
            "-p",
            "ferricheck-runner",
            "--bin",
            "ferricheck-runner",
            "--locked",
          ])
          .status()
          .unwrap();
        assert!(status.success(), "building ferricheck-runner failed");
      }
      candidate
    })
    .clone()
}

struct Stack {
  pool: sqlx::PgPool,
  scratch: std::path::PathBuf,
  base: String,
  http: reqwest::Client,
  cookie: String,
  org: String,
  location: String,
  work_dir: std::path::PathBuf,
  child: tokio::process::Child,
}

impl Stack {
  async fn start(connect: PgConnectOptions) -> Self {
    let pool = PgPoolOptions::new()
      .max_connections(10)
      .connect_with(connect)
      .await
      .expect("connecting to the test database");
    let scratch = std::env::temp_dir().join(format!("ferricheck-cli-sessions-{}", uuid::Uuid::now_v7()));
    let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let base = format!(
      "http://{}",
      serve(ferricheck_server::api::router(state.clone(), None)).await
    );
    let http = reqwest::Client::new();
    let signup = http
      .post(format!("{base}/api/v1/auth/signup"))
      .header("origin", ORIGIN)
      .json(&json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" }))
      .send()
      .await
      .unwrap();
    let cookie = signup.headers()["set-cookie"]
      .to_str()
      .unwrap()
      .split(';')
      .next()
      .unwrap()
      .to_owned();
    let org = http
      .post(format!("{base}/api/v1/orgs"))
      .header("origin", ORIGIN)
      .header("cookie", &cookie)
      .json(&json!({ "name": "Acme" }))
      .send()
      .await
      .unwrap()
      .json::<Value>()
      .await
      .unwrap()["slug"]
      .as_str()
      .unwrap()
      .to_owned();
    let call = |method, path: String, body| request(&http, &base, &cookie, method, path, body);
    call(
      reqwest::Method::POST,
      format!("{org}/projects"),
      json!({ "name": "Web" }),
    )
    .await;
    let (_, location) = call(
      reqwest::Method::POST,
      format!("{org}/locations"),
      json!({ "name": "Office" }),
    )
    .await;
    let location = location["id"].as_str().unwrap().to_owned();
    let (_, runner) = call(
      reqwest::Method::POST,
      format!("{org}/locations/{location}/keys"),
      json!({ "name": "runner-1" }),
    )
    .await;
    let work_dir = scratch.join("runner");
    let child = tokio::process::Command::new(runner_bin())
      .arg("run")
      .env("FERRICHECK_URL", &base)
      .env("FERRICHECK_LOCATION_KEY", runner["token"].as_str().unwrap())
      .env("FERRICHECK_RUNNER_NAME", "runner-1")
      .env("FERRICHECK_RUNNER_WORK_DIR", &work_dir)
      .env("FERRICHECK_FERRIDRIVER", ferridriver())
      .env("FERRICHECK_ALLOW_PRIVATE_TARGETS", "true")
      .stdout(std::process::Stdio::null())
      .stderr(std::process::Stdio::null())
      .kill_on_drop(true)
      .spawn()
      .unwrap();
    Self {
      pool,
      scratch,
      base,
      http,
      cookie,
      org,
      location,
      work_dir,
      child,
    }
  }

  /// `path` under the organizations' API, as the person signed up.
  async fn call(&self, method: reqwest::Method, path: &str, body: Value) -> (StatusCode, Value) {
    request(&self.http, &self.base, &self.cookie, method, path.to_owned(), body).await
  }

  /// Opens a session, waiting for the runner to have a browser free.
  async fn open(&self, body: Value) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let mut body = body;
    body["locationId"] = json!(self.location);
    loop {
      let (status, created) = self
        .call(
          reqwest::Method::POST,
          &format!("{}/projects/web/sessions", self.org),
          body.clone(),
        )
        .await;
      if status == StatusCode::CREATED {
        return created["id"].as_str().unwrap().to_owned();
      }
      assert!(tokio::time::Instant::now() < deadline, "{created}");
      tokio::time::sleep(Duration::from_millis(500)).await;
    }
  }

  /// The session as the API shows it, waiting up to 10 seconds for it to
  /// change.
  async fn session(&self, id: &str) -> Value {
    self
      .call(
        reqwest::Method::GET,
        &format!("{}/projects/web/sessions/{id}?waitSeconds=10", self.org),
        Value::Null,
      )
      .await
      .1
  }

  async fn job(&self, session: &str) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT id FROM jobs WHERE browser_session_id = $1::uuid")
      .bind(session)
      .fetch_optional(&self.pool)
      .await
      .unwrap()
  }

  /// Kills the runner outright: nothing of it runs to close anything.
  async fn kill_runner(&mut self) {
    let runner_pid = self.child.id().unwrap();
    std::process::Command::new("kill")
      .args(["-KILL", &runner_pid.to_string()])
      .status()
      .unwrap();
    self.child.wait().await.unwrap();
  }
}

/// A runner killed outright, with no chance to close anything, takes its
/// sessions' browsers and their servers with it, a recording's detached
/// session host included.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn no_browser_outlives_a_killed_runner(_: PgPoolOptions, connect: PgConnectOptions) {
  let mut stack = Stack::start(connect).await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
  let session = stack.open(json!({ "kind": "mcp" })).await;
  let pids = loop {
    let shown = stack.session(&session).await;
    let listed = stack
      .job(&session)
      .await
      .and_then(|job| {
        std::fs::read_to_string(
          stack
            .work_dir
            .join("sessions")
            .join(job.to_string())
            .join("children.pid"),
        )
        .ok()
      })
      .unwrap_or_default();
    let pids: Vec<u32> = listed.split_whitespace().filter_map(|pid| pid.parse().ok()).collect();
    if shown["status"] == "live" && pids.len() == 2 {
      break pids;
    }
    assert!(tokio::time::Instant::now() < deadline, "{shown}");
    tokio::time::sleep(Duration::from_millis(250)).await;
  };
  let mut processes: Vec<u32> = pids.iter().flat_map(|pid| tree(*pid)).collect();
  assert!(processes.len() > 2, "the browser runs under its server: {processes:?}");

  // A recording adds a session host, which runs detached from the runner.
  let recording = stack
    .open(json!({ "url": format!("{}/readyz", stack.base), "recorder": true }))
    .await;
  let host = loop {
    let shown = stack.session(&recording).await;
    let host = stack.job(&recording).await.and_then(|job| {
      std::fs::read_dir(stack.work_dir.join("sessions").join(job.to_string()))
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("session-"))
        .find_map(|entry| {
          let descriptor: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
          descriptor["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
        })
    });
    if shown["status"] == "live"
      && let Some(host) = host
    {
      break host;
    }
    assert!(tokio::time::Instant::now() < deadline, "{shown}");
    tokio::time::sleep(Duration::from_millis(250)).await;
  };
  processes.extend(tree(host));
  assert!(processes.iter().all(|pid| running(*pid)));

  stack.kill_runner().await;
  let gone = tokio::time::Instant::now() + Duration::from_secs(30);
  while processes.iter().any(|pid| running(*pid)) {
    if tokio::time::Instant::now() >= gone {
      let left: Vec<u32> = processes.iter().copied().filter(|pid| running(*pid)).collect();
      panic!("{left:?} outlived the runner:\n{}", survivors(&left));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
  std::fs::remove_dir_all(&stack.scratch).ok();
}

/// A session whose runner is killed outright keeps the replay its last
/// checkpoint put up: the frames already up, the pages it visited and its
/// network, readable once the control plane gives the runner up.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_keeps_its_replay_when_its_runner_dies(_: PgPoolOptions, connect: PgConnectOptions) {
  let mut stack = Stack::start(connect).await;
  let id = stack.open(json!({ "url": format!("{}/readyz", stack.base) })).await;
  let org_id: uuid::Uuid = sqlx::query_scalar("SELECT org_id FROM browser_sessions WHERE id = $1::uuid")
    .bind(&id)
    .fetch_one(&stack.pool)
    .await
    .unwrap();
  // The runner checkpoints every 30 seconds.
  let kept = stack
    .scratch
    .join("storage")
    .join(format!("orgs/{org_id}/sessions/{id}"));
  let deadline = tokio::time::Instant::now() + Duration::from_secs(75);
  while !(kept.join("evidence.json.gz").exists() && kept.join("replay-0000.zip").exists()) {
    assert!(
      tokio::time::Instant::now() < deadline,
      "no checkpoint went up: {}",
      stack.session(&id).await
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
  assert_eq!(stack.session(&id).await["status"], "live");

  stack.kill_runner().await;
  // Its lease runs out without the runner to renew it, as 90 seconds would.
  sqlx::query("UPDATE jobs SET lease_until = now() WHERE browser_session_id = $1::uuid")
    .bind(&id)
    .execute(&stack.pool)
    .await
    .unwrap();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
  let ended = loop {
    let shown = stack.session(&id).await;
    if shown["status"] == "failed" {
      break shown;
    }
    assert!(tokio::time::Instant::now() < deadline, "{shown}");
    tokio::time::sleep(Duration::from_millis(500)).await;
  };
  assert_eq!(ended["endedReason"], "runner_lost", "{ended}");
  assert!(ended["replay"]["frames"].as_u64().unwrap_or(0) > 0, "{ended}");

  let sessions = format!("{}/projects/web/sessions/{id}", stack.org);
  let (status, replay) = stack
    .call(reqwest::Method::GET, &format!("{sessions}/replay"), Value::Null)
    .await;
  assert_eq!(status, StatusCode::OK, "{replay}");
  assert!(
    replay["pages"]
      .as_array()
      .unwrap()
      .iter()
      .any(|page| page["url"].as_str().is_some_and(|url| url.ends_with("/readyz"))),
    "{replay}"
  );
  let frame = stack
    .http
    .get(format!("{}/api/v1/orgs/{sessions}/replay/frames/0", stack.base))
    .header("origin", ORIGIN)
    .header("cookie", &stack.cookie)
    .send()
    .await
    .unwrap();
  assert_eq!(frame.status(), StatusCode::OK);
  assert_eq!(&frame.bytes().await.unwrap()[..2], b"\xff\xd8", "a frame is a JPEG");
  let (status, network) = stack
    .call(reqwest::Method::GET, &format!("{sessions}/network"), Value::Null)
    .await;
  assert_eq!(status, StatusCode::OK, "{network}");
  assert!(!network["entries"].as_array().unwrap().is_empty(), "{network}");
  std::fs::remove_dir_all(&stack.scratch).ok();
}
