#![cfg(test)]

//! `ferricheck run` end to end, on real sockets: the control plane with
//! its background loops, a runner, ferridriver, and the CLI binary shipping
//! a spec suite and a feature suite from a directory and following them to
//! their verdicts.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ferricheck_runner::RunnerConfig;
use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::AsyncBufReadExt as _;
use tokio_util::sync::CancellationToken;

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

/// A pool of the test's own: the listener, the runner and the background
/// loops each hold a connection, more than sqlx's shared test pools allow.
async fn system<F, Fut>(connect: PgConnectOptions, test: F)
where
  F: FnOnce(PgPool) -> Fut,
  Fut: Future<Output = ()>,
{
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  test(pool.clone()).await;
  pool.close().await;
}

fn ferridriver() -> PathBuf {
  std::env::var_os("FERRICHECK_FERRIDRIVER").map_or_else(|| "ferridriver".into(), Into::into)
}

fn write(root: &Path, path: &str, text: &str) {
  let path = root.join(path);
  std::fs::create_dir_all(path.parent().unwrap()).unwrap();
  std::fs::write(path, text).unwrap();
}

/// A spec suite: a serial group, a test that fails once and passes on its
/// retry, one reading a secret, and one that fails for good, kept apart so
/// a run can leave it out.
fn spec_suite(root: &Path) {
  write(root, "ferridriver.toml", "[test]\ntestDir = \"tests\"\nretries = 1\n");
  write(root, "tests/helper.ts", "export const double = (n: number) => n * 2;\n");
  write(
    root,
    "tests/math.spec.ts",
    r"import { test, expect } from '@ferridriver/test';
import { double } from './helper';

test('doubles', async () => {
  expect(double(2)).toBe(4);
});

test('passes on its retry', async ({}, info) => {
  expect(info.retry).toBe(1);
});

test('reads its secret', async () => {
  console.log('greeting is ' + process.env.GREETING);
  expect(process.env.GREETING).toBe('hello-secret-value');
});

test.describe.serial('checkout', () => {
  test('adds to cart', async () => {});
  test('pays', async () => {});
});
",
  );
  write(
    root,
    "tests/broken.spec.ts",
    r"import { test, expect } from '@ferridriver/test';

test('is broken', async () => {
  expect(1).toBe(2);
});
",
  );
}

/// A feature suite with a scenario outline.
fn feature_suite(root: &Path) {
  write(
    root,
    "ferridriver.toml",
    "[test]\nfeatures = [\"features/**/*.feature\"]\nsteps = [\"features/steps/**/*.ts\"]\n",
  );
  write(
    root,
    "features/math.feature",
    "Feature: Math

  Scenario: adding
    Given the number 1
    When I add 1
    Then the result is 2

  Scenario Outline: doubling
    Given the number <n>
    When I add <n>
    Then the result is <r>

    Examples:
      | n | r |
      | 1 | 2 |
      | 2 | 4 |
",
  );
  write(
    root,
    "features/steps/math.ts",
    r"Given('the number {int}', (world, n) => {
  world.value = n;
});
When('I add {int}', (world, n) => {
  world.value += n;
});
Then('the result is {int}', (world, r) => {
  if (world.value !== r) throw new Error(`expected ${r}, got ${world.value}`);
});
",
  );
}

struct Cli {
  url: String,
  org: String,
  key: String,
}

struct Ran {
  code: i32,
  stdout: String,
  stderr: String,
}

impl Cli {
  fn command(&self, dir: &Path, args: &[&str], ci: &[(&str, String)]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"));
    command
      .arg("run")
      .args(args)
      .current_dir(dir)
      .env("FERRICHECK_URL", &self.url)
      .env("FERRICHECK_ORG", &self.org)
      .env("FERRICHECK_API_KEY", &self.key)
      .env("FERRICHECK_PROJECT", "web")
      .env("FERRICHECK_FERRIDRIVER", ferridriver())
      .env_remove("GITHUB_ACTIONS")
      .env_remove("GITLAB_CI")
      .env_remove("BUILDKITE")
      .env_remove("GITHUB_TOKEN");
    for (name, value) in ci {
      command.env(name, value);
    }
    command
  }

  async fn run(&self, dir: &Path, args: &[&str]) -> Ran {
    self.run_in_ci(dir, args, &[]).await
  }

  /// As a CI job whose environment holds `ci`.
  async fn run_in_ci(&self, dir: &Path, args: &[&str], ci: &[(&str, String)]) -> Ran {
    let output = self
      .command(dir, args, ci)
      .output()
      .await
      .expect("running ferricheck run");
    Ran {
      code: output.status.code().unwrap_or(-1),
      stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
      stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
  }
}

/// The run id `ferricheck run` printed.
fn run_id(ran: &Ran) -> String {
  let line = ran
    .stdout
    .lines()
    .find(|line| line.starts_with("suite run "))
    .unwrap_or_else(|| panic!("no suite run in:\n{}\n{}", ran.stdout, ran.stderr));
  line["suite run ".len()..].split([' ', ':']).next().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suites_run_on_the_grid_through_the_cli(_: PgPoolOptions, connect: PgConnectOptions) {
  system(connect, |pool| async move {
    let scratch = std::env::temp_dir().join(format!("ferricheck-run-e2e-{}", uuid::Uuid::now_v7()));
    let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let router = ferricheck_server::api::router(state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });
    let base = format!("http://{address}");
    let http = reqwest::Client::new();
    let api = |path: &str| format!("{base}/api/v1{path}");
    let signup = http
      .post(api("/auth/signup"))
      .header("origin", ORIGIN)
      .json(
        &json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" }),
      )
      .send()
      .await
      .unwrap();
    assert!(signup.status().is_success());
    let cookie = signup.headers()["set-cookie"]
      .to_str()
      .unwrap()
      .split(';')
      .next()
      .unwrap()
      .to_owned();
    let org = http
      .post(api("/orgs"))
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
    let post = |path: String, body: Value| {
      let (http, cookie) = (http.clone(), cookie.clone());
      async move {
        let response = http
          .post(path)
          .header("origin", ORIGIN)
          .header("cookie", cookie)
          .json(&body)
          .send()
          .await
          .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "{status}: {body}");
        body
      }
    };
    post(api(&format!("/orgs/{org}/projects")), json!({ "name": "Web" })).await;
    let location = post(api(&format!("/orgs/{org}/locations")), json!({ "name": "Office" })).await;
    let location = location["id"].as_str().unwrap().to_owned();
    let runner = post(
      api(&format!("/orgs/{org}/locations/{location}/keys")),
      json!({ "name": "grid-1" }),
    )
    .await;
    let key = post(
      api(&format!("/orgs/{org}/api-keys")),
      json!({ "name": "ci", "scopes": ["suites:run"] }),
    )
    .await;
    post(
      api(&format!("/orgs/{org}/variables")),
      json!({ "kind": "secret", "name": "GREETING", "value": "hello-secret-value" }),
    )
    .await;

    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(ferricheck_runner::run(
      RunnerConfig {
        url: base.parse().unwrap(),
        location_key: Some(runner["token"].as_str().unwrap().to_owned()),
        token: None,
        name: Some("grid-1".to_owned()),
        concurrency: 4,
        browsers: 4,
        ferridriver: ferridriver(),
        work_dir: Some(scratch.join("worker")),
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

    let cli = Cli {
      url: base.clone(),
      org: org.clone(),
      key: key["token"].as_str().unwrap().to_owned(),
    };
    let get = |path: String| {
      let (http, cookie) = (http.clone(), cookie.clone());
      async move {
        http
          .get(path)
          .header("cookie", cookie)
          .send()
          .await
          .unwrap()
          .json::<Value>()
          .await
          .unwrap()
      }
    };

    // The specs, leaving the broken file out: the flaky test passes on its
    // retry, so the verdict is a pass.
    let specs = scratch.join("specs");
    spec_suite(&specs);
    let junit = scratch.join("reports/specs.xml");
    let ran = cli
      .run(
        &specs,
        &[
          "--location",
          "office",
          "--unit-seconds",
          "1",
          "--env",
          "GREETING",
          "--timeout",
          "120",
          "--reporter",
          &format!("junit={}", junit.display()),
          // A file filter is a glob under the config's testDir, as for
          // `ferridriver test` itself.
          "--",
          "math.spec.ts",
        ],
      )
      .await;
    assert_eq!(ran.code, 0, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains("listed 5 tests with ferridriver test"),
      "{}",
      ran.stdout
    );
    assert!(
      ran.stdout.contains("retry    tests/math.spec.ts › passes on its retry"),
      "{}",
      ran.stdout
    );
    assert!(
      ran.stdout.contains("flaky    tests/math.spec.ts › passes on its retry"),
      "{}",
      ran.stdout
    );
    assert!(
      ran.stdout.contains("passed: 5 tests: 4 passed, 1 flaky, 0 failed"),
      "{}",
      ran.stdout
    );
    let id = run_id(&ran);
    let run = get(api(&format!("/orgs/{org}/projects/web/suite-runs/{id}"))).await;
    assert_eq!(run["status"], "passed", "{run}");
    let units = run["units"].as_array().unwrap();
    assert_eq!(units.len(), 4, "three tests alone and the serial group whole: {run}");
    assert!(units.iter().all(|unit| unit["status"] == "passed"), "{run}");
    assert!(units.iter().any(|unit| unit["tests"] == 2));
    let tests = get(api(&format!("/orgs/{org}/projects/web/suite-runs/{id}/tests"))).await;
    let flaky: Vec<&Value> = tests["items"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|t| t["outcome"] == "flaky")
      .collect();
    assert_eq!(flaky.len(), 1, "{tests}");
    assert_eq!(
      flaky[0]["attempts"].as_array().unwrap().len(),
      2,
      "both attempts are kept"
    );
    let report = std::fs::read_to_string(&junit).unwrap();
    assert!(report.contains("<testsuites"), "{report}");
    assert_eq!(report.matches("<testcase").count(), 5, "{report}");
    let mut events = String::new();
    for unit in units {
      let lines = http
        .get(api(&format!(
          "/orgs/{org}/projects/web/suite-runs/{id}/units/{}/events",
          unit["id"].as_str().unwrap()
        )))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
      events.push_str(&lines);
    }
    assert!(
      !events.contains("hello-secret-value"),
      "the secret reached the control plane: {events}"
    );
    assert!(events.contains("greeting is <secret>GREETING</secret>"), "{events}");

    // The broken test fails for good: exit 1, and a run of the whole
    // suite again ships nothing it already has.
    let ran = cli
      .run(
        &specs,
        &["--location", "office", "--env", "GREETING", "--timeout", "120"],
      )
      .await;
    assert_eq!(ran.code, 1, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains("failed   tests/broken.spec.ts › is broken"),
      "{}",
      ran.stdout
    );
    assert!(
      ran.stdout.contains("(1 new,"),
      "only the listing is new: {}",
      ran.stdout
    );
    assert!(
      ran.stderr.contains("failed: 6 tests: 4 passed, 1 flaky, 1 failed"),
      "{}",
      ran.stderr
    );

    // From a pull request on GitHub Actions: the commit status and the
    // comment go to a stand-in for GitHub's API with the job's token, and
    // a re-attempt of the build reruns only the test that failed.
    let (github, told) = github_stub().await;
    let event = scratch.join("event.json");
    std::fs::write(
      &event,
      json!({ "pull_request": { "number": 812, "title": "Fix coupon rounding", "head": { "sha": "4f2c1aa9" } },
              "repository": { "default_branch": "main" } })
      .to_string(),
    )
    .unwrap();
    let in_ci = |attempt: u32| {
      vec![
        ("GITHUB_ACTIONS", "true".to_owned()),
        ("GITHUB_REPOSITORY", "acme/web".to_owned()),
        ("GITHUB_RUN_ID", "9001".to_owned()),
        ("GITHUB_JOB", "e2e".to_owned()),
        ("GITHUB_RUN_ATTEMPT", attempt.to_string()),
        ("GITHUB_SHA", "merge-commit".to_owned()),
        ("GITHUB_HEAD_REF", "fix/coupon".to_owned()),
        ("GITHUB_EVENT_NAME", "pull_request".to_owned()),
        ("GITHUB_EVENT_PATH", event.display().to_string()),
        ("GITHUB_API_URL", format!("http://{github}")),
        ("GITHUB_TOKEN", "ghs_stand-in".to_owned()),
      ]
    };
    let args = ["--location", "office", "--env", "GREETING", "--timeout", "120", "--github-status", "--pr-comment"];
    let ran = cli.run_in_ci(&specs, &args, &in_ci(1)).await;
    assert_eq!(ran.code, 1, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran
        .stdout
        .contains("github: commit status failure (ferricheck/acme/web) on 4f2c1aa"),
      "{}",
      ran.stdout
    );
    assert!(ran.stdout.contains("github: commented on pull request #812"), "{}", ran.stdout);
    let attempt_one = run_id(&ran);
    let run = get(api(&format!("/orgs/{org}/projects/web/suite-runs/{attempt_one}"))).await;
    assert_eq!(run["ci"]["commit"], "4f2c1aa9", "the pull request's head, not the merge commit");
    assert_eq!(run["ci"]["pullRequest"], 812);
    assert_eq!(run["ci"]["message"], "Fix coupon rounding");
    assert_eq!(run["ci"]["trigger"], "pull_request");
    {
      let told = told.lock().unwrap();
      let statuses: Vec<&Value> = told
        .iter()
        .filter(|(path, _)| path.as_str() == "POST /repos/acme/web/statuses/4f2c1aa9")
        .map(|(_, body)| body)
        .collect();
      assert_eq!(statuses.len(), 2, "{told:?}");
      assert_eq!(statuses[0]["state"], "pending");
      assert_eq!(statuses[1]["state"], "failure");
      assert!(statuses[1]["context"].as_str().unwrap().starts_with("ferricheck/"), "{told:?}");
      let comment = told
        .iter()
        .find(|(path, _)| path.as_str() == "POST /repos/acme/web/issues/812/comments")
        .map(|(_, body)| body["body"].as_str().unwrap().to_owned())
        .unwrap();
      assert!(comment.contains("- Failed: tests/broken.spec.ts › is broken (new)"), "{comment}");
    }
    let ran = cli.run_in_ci(&specs, &args, &in_ci(2)).await;
    assert_eq!(ran.code, 1, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains("attempt 2 reruns the 1 test that had no final pass before"),
      "{}",
      ran.stdout
    );
    assert!(ran.stderr.contains("failed: 1 test: 0 passed, 0 flaky, 1 failed"), "{}", ran.stderr);
    assert!(
      told
        .lock()
        .unwrap()
        .iter()
        .any(|(path, _)| path.as_str() == "PATCH /repos/acme/web/issues/comments/1"),
      "the comment is edited, not added again"
    );
    let ran = cli.run_in_ci(&specs, &[&args[..], &["--rerun-all"]].concat(), &in_ci(3)).await;
    assert!(ran.stderr.contains("failed: 6 tests"), "--rerun-all runs everything: {}", ran.stderr);

    // CI cancelling the job sends SIGTERM, which cancels the run as by CI.
    let slow = scratch.join("slow");
    write(&slow, "ferridriver.toml", "[test]\ntestDir = \"tests\"\n");
    write(
      &slow,
      "tests/slow.spec.ts",
      "import { test } from '@ferridriver/test';\ntest('waits', async () => { await new Promise((r) => setTimeout(r, 60000)); });\n",
    );
    let mut child = cli
      .command(&slow, &["--location", "office", "--timeout", "120"], &[])
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped())
      .spawn()
      .unwrap();
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let started = loop {
      let line = lines.next_line().await.unwrap().expect("ferricheck run ended before starting its run");
      if let Some(rest) = line.strip_prefix("suite run ") {
        break rest.split(' ').next().unwrap().to_owned();
      }
    };
    let status = std::process::Command::new("kill")
      .args(["-TERM", &child.id().unwrap().to_string()])
      .status()
      .unwrap();
    assert!(status.success());
    let exit = child.wait().await.unwrap();
    assert_eq!(exit.code(), Some(3), "not judged once cancelled");
    let run = get(api(&format!("/orgs/{org}/projects/web/suite-runs/{started}"))).await;
    assert_eq!(run["status"], "cancelled", "{run}");
    assert_eq!(run["stoppedBy"]["kind"], "ci", "{run}");

    // Features, found without --bdd since the directory has no specs.
    let features = scratch.join("features");
    feature_suite(&features);
    let ran = cli
      .run(
        &features,
        &[
          "--location",
          "office",
          "--timeout",
          "120",
          "--reporter",
          "junit=bdd.xml",
        ],
      )
      .await;
    assert_eq!(ran.code, 0, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains("listed 3 tests with ferridriver bdd"),
      "{}",
      ran.stdout
    );
    assert!(ran.stdout.contains("Math › doubling › Example #2"), "{}", ran.stdout);
    let report = std::fs::read_to_string(features.join("bdd.xml")).unwrap();
    assert_eq!(report.matches("<testcase").count(), 3, "{report}");

    // A suite in a directory git ignores, such as generated specs, ships
    // what it lists all the same, and what those files import.
    let repository = scratch.join("repository");
    write(&repository, ".gitignore", "generated/\n");
    let status = std::process::Command::new("git")
      .args(["init", "-q"])
      .arg(&repository)
      .status()
      .unwrap();
    assert!(status.success());
    let generated = repository.join("generated/suite");
    write(&generated, "ferridriver.toml", "[test]\ntestDir = \"tests\"\n");
    write(
      &generated,
      "tests/helper.ts",
      "export const triple = (n: number) => n * 3;\n",
    );
    write(
      &generated,
      "tests/generated.spec.ts",
      r"import { test, expect } from '@ferridriver/test';
import { triple } from './helper';

test('triples', async () => {
  expect(triple(2)).toBe(6);
});

test('triples again', async () => {
  expect(triple(3)).toBe(9);
});
",
    );
    let ran = cli.run(&generated, &["--location", "office", "--timeout", "120"]).await;
    assert_eq!(ran.code, 0, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains("passed: 2 tests: 2 passed, 0 flaky, 0 failed"),
      "{}",
      ran.stdout
    );

    // A suite that does not list cleanly ships nothing.
    write(
      &features,
      "features/broken.feature",
      "Feature: Broken\n\n  Scenario: flies\n    Given I can fly\n",
    );
    let ran = cli.run(&features, &["--bdd", "--location", "office"]).await;
    assert_eq!(ran.code, 1, "{}", ran.stderr);
    assert!(ran.stderr.contains("does not list cleanly"), "{}", ran.stderr);

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(30), worker).await;
    state.shutdown.cancel();
    std::fs::remove_dir_all(&scratch).ok();
  })
  .await;
}

/// A stand-in for GitHub's REST API: it records each request and answers
/// as GitHub does, with rate-limit headers, holding one comment once it
/// is posted.
async fn github_stub() -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
  use axum::extract::{Path as Segments, State};
  use axum::routing::{get, patch, post};
  type Told = std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>;
  let told: Told = std::sync::Arc::default();
  let limited = |body: Value| {
    (
      [("x-ratelimit-remaining", "999"), ("x-ratelimit-reset", "4102444800")],
      axum::Json(body),
    )
  };
  let router = axum::Router::new()
    .route(
      "/repos/acme/web/statuses/{sha}",
      post(move |State(told): State<Told>, Segments(sha): Segments<String>, axum::Json(body): axum::Json<Value>| async move {
        told.lock().unwrap().push((format!("POST /repos/acme/web/statuses/{sha}"), body));
        limited(json!({ "id": 1 }))
      }),
    )
    .route(
      "/repos/acme/web/issues/{number}/comments",
      get(move |State(told): State<Told>, Segments(number): Segments<String>| async move {
        let told = told.lock().unwrap();
        let posted: Vec<Value> = told
          .iter()
          .filter(|(path, _)| path == &format!("POST /repos/acme/web/issues/{number}/comments"))
          .map(|(_, body)| json!({ "id": 1, "body": body["body"] }))
          .collect();
        limited(Value::Array(posted))
      })
      .post(move |State(told): State<Told>, Segments(number): Segments<String>, axum::Json(body): axum::Json<Value>| async move {
        told.lock().unwrap().push((format!("POST /repos/acme/web/issues/{number}/comments"), body));
        limited(json!({ "id": 1 }))
      }),
    )
    .route(
      "/repos/acme/web/issues/comments/{id}",
      patch(move |State(told): State<Told>, Segments(id): Segments<String>, axum::Json(body): axum::Json<Value>| async move {
        told.lock().unwrap().push((format!("PATCH /repos/acme/web/issues/comments/{id}"), body));
        limited(json!({ "id": 1 }))
      }),
    )
    .with_state(told.clone());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, told)
}

/// A request to the control plane as the person who signed up.
async fn as_owner(
  http: &reqwest::Client,
  method: reqwest::Method,
  url: String,
  cookie: &str,
  body: Option<Value>,
) -> Value {
  let mut request = http
    .request(method, url)
    .header("origin", ORIGIN)
    .header("cookie", cookie);
  if let Some(body) = body {
    request = request.json(&body);
  }
  let response = request.send().await.unwrap();
  let status = response.status();
  let body: Value = response.json().await.unwrap_or(Value::Null);
  assert!(status.is_success(), "{status}: {body}");
  body
}

/// A developer's app on this machine, bound to loopback, counting visits.
async fn local_app() -> (SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
  let visits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let counted = visits.clone();
  let app = axum::Router::new().route(
    "/",
    axum::routing::get(move || {
      let counted = counted.clone();
      async move {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        axum::response::Html("<!doctype html><title>Acme</title><h1 id=\"where\">served by the laptop</h1>")
      }
    }),
  );
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  (address, visits)
}

/// `ferricheck run --tunnel` on a public pool, whose workers may reach no
/// private address: the CLI opens a tunnel scoped to what the suite's
/// config names, the tests reach the app running here through it, and the
/// tunnel is closed when the run ends. The config's web server already
/// answers, so it is used rather than started, and the workers start none.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suites_reach_a_local_app_through_an_ephemeral_tunnel(_: PgPoolOptions, connect: PgConnectOptions) {
  system(connect, |pool| async move {
    let scratch = std::env::temp_dir().join(format!("ferricheck-run-tunnel-{}", uuid::Uuid::now_v7()));
    let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let router = ferricheck_server::api::router(state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });
    let base = format!("http://{address}");
    let api = |path: &str| format!("{base}/api/v1{path}");
    let http = reqwest::Client::new();
    let signup = http
      .post(api("/auth/signup"))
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
      .post(api("/orgs"))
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
    let post = |path: &str, body: Value| as_owner(&http, reqwest::Method::POST, api(path), &cookie, Some(body));
    post(&format!("/orgs/{org}/projects"), json!({ "name": "Web" })).await;
    let location = post(&format!("/orgs/{org}/locations"), json!({ "name": "Cloud" })).await;
    let location = location["id"].as_str().unwrap().to_owned();
    let runner = post(&format!("/orgs/{org}/locations/{location}/keys"), json!({ "name": "grid-1" })).await;
    let key = post(&format!("/orgs/{org}/api-keys"), json!({ "name": "ci", "scopes": ["suites:run"] })).await;
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(ferricheck_runner::run(
      RunnerConfig {
        url: base.parse().unwrap(),
        location_key: Some(runner["token"].as_str().unwrap().to_owned()),
        token: None,
        name: Some("grid-1".to_owned()),
        concurrency: 4,
        browsers: 2,
        ferridriver: ferridriver(),
        work_dir: Some(scratch.join("worker")),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: true,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));

    let (app, visits) = local_app().await;
    let suite = scratch.join("app");
    write(
      &suite,
      "ferridriver.toml",
      &format!(
        "[test]\ntestDir = \"tests\"\nbaseUrl = \"http://localhost:{port}\"\n\n[[test.webServer]]\ncommand = \"exit 1\"\nurl = \"http://localhost:{port}\"\nreuseExistingServer = true\n",
        port = app.port()
      ),
    );
    write(
      &suite,
      "tests/app.spec.ts",
      &format!(
        "import {{ test, expect }} from '@ferridriver/test';
test('reaches the app on the laptop', async ({{ page }}) => {{
  await page.goto('http://localhost:{port}/');
  await expect(page.locator('#where')).toHaveText('served by the laptop');
}});
",
        port = app.port()
      ),
    );
    let cli = Cli {
      url: base.clone(),
      org: org.clone(),
      key: key["token"].as_str().unwrap().to_owned(),
    };
    let ran = cli
      .run(&suite, &["--location", "cloud", "--tunnel", "--timeout", "120"])
      .await;
    assert_eq!(ran.code, 0, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(
      ran.stdout.contains(&format!("reaches localhost:{} from this machine", app.port())),
      "{}",
      ran.stdout
    );
    assert!(ran.stdout.contains("using the web server already at"), "{}", ran.stdout);
    assert!(ran.stdout.contains("passed: 1 test: 1 passed"), "{}", ran.stdout);
    assert!(visits.load(std::sync::atomic::Ordering::SeqCst) >= 1, "the page came from the laptop");

    let id = run_id(&ran);
    let tunnels = as_owner(&http, reqwest::Method::GET, api(&format!("/orgs/{org}/projects/web/tunnels?closed=true")), &cookie, None).await;
    let tunnel = tunnels["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|tunnel| tunnel["ephemeral"] == true)
      .expect("the run's tunnel is listed");
    assert!(tunnel["closedAt"].is_string(), "closed with the run: {tunnel}");
    assert_eq!(tunnel["allowlist"], json!([format!("localhost:{}", app.port())]));
    // Streams are written a few seconds after they end.
    let streams_url = api(&format!("/orgs/{org}/projects/web/tunnels/{}/streams", tunnel["id"].as_str().unwrap()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
      let streams = as_owner(&http, reqwest::Method::GET, streams_url.clone(), &cookie, None).await;
      let recorded = streams["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|stream| stream["suiteRunId"] == id.as_str() && stream["outcome"] == "ok");
      if recorded {
        break;
      }
      assert!(tokio::time::Instant::now() < deadline, "the run's streams were not recorded: {streams}");
      tokio::time::sleep(Duration::from_millis(250)).await;
    }

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(30), worker).await;
    state.shutdown.cancel();
    std::fs::remove_dir_all(&scratch).ok();
  })
  .await;
}

/// A sandboxed runner's config: the job image `FERRICHECK_SANDBOX_IMAGE`
/// (built from `Dockerfile.sandbox`), made through `FERRICHECK_SANDBOX`
/// (`docker` unless told).
fn sandboxed() -> ferricheck_runner::sandbox::SandboxConfig {
  use ferricheck_runner::sandbox::RuntimeKind;
  let runtime = match std::env::var("FERRICHECK_SANDBOX").as_deref() {
    Ok("podman") => RuntimeKind::Podman,
    _ => RuntimeKind::Docker,
  };
  ferricheck_runner::sandbox::SandboxConfig {
    runtime: Some(runtime),
    image: Some(
      std::env::var("FERRICHECK_SANDBOX_IMAGE")
        .expect("the sandbox tests need FERRICHECK_SANDBOX_IMAGE, the job image Dockerfile.sandbox builds"),
    ),
    ..ferricheck_runner::sandbox::SandboxConfig::default()
  }
}

/// A suite on a public pool runs each unit in a sandbox: the unit's tests
/// read their secret, reach the app on this machine through the run's
/// ephemeral tunnel (the sandbox's only way out being the job's proxy),
/// report through the runner, and leave no container behind.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suite_units_run_in_a_sandbox_on_a_public_pool(_: PgPoolOptions, connect: PgConnectOptions) {
  system(connect, |pool| async move {
    let scratch = std::env::temp_dir().join(format!("ferricheck-run-sandbox-{}", uuid::Uuid::now_v7()));
    // Shared into the units' sandboxes, so somewhere a runtime in a VM sees,
    // and not under `target`, whose files ferridriver never takes for tests.
    let work_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("../../data/sandbox-tests")
      .join(uuid::Uuid::now_v7().to_string());
    let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let router = ferricheck_server::api::router(state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });
    let base = format!("http://{address}");
    let api = |path: &str| format!("{base}/api/v1{path}");
    let http = reqwest::Client::new();
    let signup = http
      .post(api("/auth/signup"))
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
      .post(api("/orgs"))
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
    // A public pool is staff's to add, which `ferricheck-server operator grant
    // --staff` makes the only account; signing up does not.
    sqlx::query("UPDATE users SET is_staff = true").execute(&pool).await.unwrap();
    let post = |path: &str, body: Value| as_owner(&http, reqwest::Method::POST, api(path), &cookie, Some(body));
    post(&format!("/orgs/{org}/projects"), json!({ "name": "Web" })).await;
    let location = post(
      &format!("/orgs/{org}/locations"),
      json!({ "name": "Shared grid", "public": true }),
    )
    .await;
    assert_eq!(location["isolation"], "sandbox", "{location}");
    let location = location["id"].as_str().unwrap().to_owned();
    let runner = post(&format!("/orgs/{org}/locations/{location}/keys"), json!({ "name": "grid-1" })).await;
    let key = post(&format!("/orgs/{org}/api-keys"), json!({ "name": "ci", "scopes": ["suites:run"] })).await;
    post(
      &format!("/orgs/{org}/variables"),
      json!({ "kind": "secret", "name": "GREETING", "value": "hello-secret-value" }),
    )
    .await;
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(ferricheck_runner::run(
      RunnerConfig {
        url: base.parse().unwrap(),
        location_key: Some(runner["token"].as_str().unwrap().to_owned()),
        token: None,
        name: Some("grid-1".to_owned()),
        concurrency: 4,
        browsers: 2,
        ferridriver: ferridriver(),
        work_dir: Some(work_dir.clone()),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: false,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: sandboxed(),
      },
      shutdown.clone(),
    ));

    let (app, visits) = local_app().await;
    let suite = scratch.join("app");
    write(
      &suite,
      "ferridriver.toml",
      &format!(
        "[test]\ntestDir = \"tests\"\nbaseUrl = \"http://localhost:{port}\"\n\n[[test.webServer]]\ncommand = \"exit 1\"\nurl = \"http://localhost:{port}\"\nreuseExistingServer = true\n",
        port = app.port()
      ),
    );
    write(
      &suite,
      "tests/app.spec.ts",
      &format!(
        "import {{ test, expect }} from '@ferridriver/test';
test('reaches the app on the laptop', async ({{ page }}) => {{
  await page.goto('http://localhost:{port}/');
  await expect(page.locator('#where')).toHaveText('served by the laptop');
}});

test('reads its secret', async () => {{
  console.log('greeting is ' + process.env.GREETING);
  expect(process.env.GREETING).toBe('hello-secret-value');
}});
",
        port = app.port()
      ),
    );
    let cli = Cli {
      url: base.clone(),
      org: org.clone(),
      key: key["token"].as_str().unwrap().to_owned(),
    };
    let ran = cli
      .run(
        &suite,
        &[
          "--location",
          "shared-grid",
          "--tunnel",
          "--env",
          "GREETING",
          "--unit-seconds",
          "1",
          "--timeout",
          "180",
        ],
      )
      .await;
    assert_eq!(ran.code, 0, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("passed: 2 tests: 2 passed"), "{}", ran.stdout);
    assert!(visits.load(std::sync::atomic::Ordering::SeqCst) >= 1, "the page came from the laptop");

    let id = run_id(&ran);
    let run = as_owner(&http, reqwest::Method::GET, api(&format!("/orgs/{org}/projects/web/suite-runs/{id}")), &cookie, None).await;
    let units = run["units"].as_array().unwrap();
    assert_eq!(units.len(), 2, "{run}");
    let mut events = String::new();
    for unit in units {
      let lines = http
        .get(api(&format!(
          "/orgs/{org}/projects/web/suite-runs/{id}/units/{}/events",
          unit["id"].as_str().unwrap()
        )))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
      events.push_str(&lines);
    }
    assert!(!events.contains("hello-secret-value"), "the secret left the sandbox: {events}");
    assert!(events.contains("greeting is <secret>GREETING</secret>"), "{events}");

    let jobs: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'suite'")
      .fetch_all(&pool)
      .await
      .unwrap();
    assert_eq!(jobs.len(), 2);
    let program = std::env::var("FERRICHECK_SANDBOX").unwrap_or_else(|_| "docker".to_owned());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    for job in jobs {
      loop {
        let output = tokio::process::Command::new(&program)
          .args(["ps", "--all", "--quiet", "--filter", &format!("label=ferricheck.job={job}")])
          .output()
          .await
          .unwrap();
        if output.stdout.trim_ascii().is_empty() {
          break;
        }
        assert!(tokio::time::Instant::now() < deadline, "unit {job} left its container");
        tokio::time::sleep(Duration::from_millis(250)).await;
      }
    }

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(30), worker).await;
    state.shutdown.cancel();
    std::fs::remove_dir_all(&scratch).ok();
    std::fs::remove_dir_all(&work_dir).ok();
  })
  .await;
}

/// A page whose banner the test can turn loud.
async fn banner_site(loud: std::sync::Arc<std::sync::atomic::AtomicBool>) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let router = axum::Router::new().route(
    "/",
    axum::routing::get(move || {
      let loud = loud.clone();
      async move {
        let colour = if loud.load(std::sync::atomic::Ordering::SeqCst) {
          "#c2185b"
        } else {
          "#1e3a8a"
        };
        axum::response::Html(format!(
          "<!doctype html><body style=\"margin:0\"><div id=\"banner\" style=\"width:480px;height:120px;background:{colour}\"></div></body>"
        ))
      }
    }),
  );
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  address
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn screenshots_left_to_review_gate_the_run(_: PgPoolOptions, connect: PgConnectOptions) {
  system(connect, |pool| async move {
    let scratch = std::env::temp_dir().join(format!("ferricheck-visual-cli-{}", uuid::Uuid::now_v7()));
    let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let router = ferricheck_server::api::router(state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });
    let base = format!("http://{address}");
    let http = reqwest::Client::new();
    let api = |path: &str| format!("{base}/api/v1{path}");
    let signup = http
      .post(api("/auth/signup"))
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
      .post(api("/orgs"))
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
    let send = |method: reqwest::Method, path: String, body: Option<Value>| {
      let (http, cookie) = (http.clone(), cookie.clone());
      async move {
        let mut request = http
          .request(method, path)
          .header("origin", ORIGIN)
          .header("cookie", cookie);
        if let Some(body) = body {
          request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "{status}: {body}");
        body
      }
    };
    let post = |path: String, body: Value| send(reqwest::Method::POST, path, Some(body));
    post(api(&format!("/orgs/{org}/projects")), json!({ "name": "Web" })).await;
    let location = post(api(&format!("/orgs/{org}/locations")), json!({ "name": "Office" })).await;
    let location = location["id"].as_str().unwrap().to_owned();
    let runner = post(
      api(&format!("/orgs/{org}/locations/{location}/keys")),
      json!({ "name": "grid-1" }),
    )
    .await;
    let key = post(
      api(&format!("/orgs/{org}/api-keys")),
      json!({ "name": "ci", "scopes": ["suites:run"] }),
    )
    .await;
    let project = send(reqwest::Method::GET, api(&format!("/orgs/{org}/projects")), None).await["items"][0]["id"]
      .as_str()
      .unwrap()
      .to_owned();
    send(
      reqwest::Method::PUT,
      api(&format!("/orgs/{org}/projects/{project}/visual/settings")),
      Some(json!({ "baselines": "managed", "branch": "main", "missing": "new" })),
    )
    .await;
    let work_dir = scratch.join("worker");
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(ferricheck_runner::run(
      RunnerConfig {
        url: base.parse().unwrap(),
        location_key: Some(runner["token"].as_str().unwrap().to_owned()),
        token: None,
        name: Some("grid-1".to_owned()),
        concurrency: 2,
        browsers: 2,
        ferridriver: ferridriver(),
        work_dir: Some(work_dir.clone()),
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
    let loud = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let site = banner_site(loud.clone()).await;
    let suite = scratch.join("visual");
    write(
      &suite,
      "ferridriver.toml",
      "[test]\ntestMatch = [\"*.spec.ts\"]\nretries = 0\n",
    );
    write(
      &suite,
      "banner.spec.ts",
      &format!(
        "import {{ test, expect }} from '@ferridriver/test';\n\
         test('banner', async ({{ page }}) => {{\n  await page.goto('http://{site}/');\n  \
         await expect(page.locator('#banner')).toHaveScreenshot('banner.png');\n}});\n"
      ),
    );
    let cli = Cli {
      url: base.clone(),
      org: org.clone(),
      key: key["token"].as_str().unwrap().to_owned(),
    };
    let args = ["--location", "office", "--timeout", "180"];

    // A new screenshot: every test passed, but it waits for review, which
    // fails the command unless told otherwise. The link names the review page.
    let ran = cli.run(&suite, &args).await;
    assert_eq!(ran.code, 1, "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
    let id = run_id(&ran);
    let review = format!("{ORIGIN}/{org}/web/suites/");
    let line = ran
      .stdout
      .lines()
      .find(|line| line.starts_with("screenshots:"))
      .unwrap_or_default();
    assert!(
      line.starts_with(&format!("screenshots: 1 compared, 1 new; 1 to review at {review}"))
        && line.ends_with(&format!("/runs/{id}/visual")),
      "the link is the run's review under its suite:\n{}",
      ran.stdout
    );
    assert!(ran.stderr.contains("1 screenshot needs review"), "{}", ran.stderr);
    let lenient = cli
      .run(&suite, &[&args[..], &["--visual-changes", "pass"]].concat())
      .await;
    assert_eq!(
      lenient.code, 0,
      "stdout:\n{}\nstderr:\n{}",
      lenient.stdout, lenient.stderr
    );

    // Approved, the screenshot is the baseline and the next run is clean.
    let latest = run_id(&lenient);
    let shots = send(
      reqwest::Method::GET,
      api(&format!(
        "/orgs/{org}/projects/web/visual/comparisons?suiteRun={latest}"
      )),
      None,
    )
    .await;
    post(
      api(&format!("/orgs/{org}/projects/web/visual/review")),
      json!({ "comparisons": [shots["items"][0]["id"]], "decision": "approve" }),
    )
    .await;
    let clean = cli.run(&suite, &args).await;
    assert_eq!(clean.code, 0, "stdout:\n{}\nstderr:\n{}", clean.stdout, clean.stderr);
    assert!(clean.stdout.contains("screenshots: 1 compared\n"), "{}", clean.stdout);

    // A change fails its test, so the run; `--visual-changes pass` lets a
    // run through whose only failures are screenshots.
    loud.store(true, std::sync::atomic::Ordering::SeqCst);
    let changed = cli.run(&suite, &args).await;
    assert_eq!(
      changed.code, 1,
      "stdout:\n{}\nstderr:\n{}",
      changed.stdout, changed.stderr
    );
    assert!(
      changed.stdout.contains("1 changed; 1 to review at"),
      "{}",
      changed.stdout
    );
    let passed = cli
      .run(&suite, &[&args[..], &["--visual-changes", "pass"]].concat())
      .await;
    assert_eq!(passed.code, 0, "stdout:\n{}\nstderr:\n{}", passed.stdout, passed.stderr);
    assert!(
      passed
        .stdout
        .contains("the failures are screenshot changes left to review"),
      "{}",
      passed.stdout
    );

    shutdown.cancel();
    worker.await.unwrap().unwrap();
    std::fs::remove_dir_all(&scratch).ok();
  })
  .await;
}
