//! The public API, as a customer's tooling calls it.

use std::time::Duration;

use anyhow::Context as _;
use reqwest::{Method, StatusCode, header::HeaderMap};
use serde_json::{Value, json};

use crate::stack::PUBLIC_URL;

pub struct Answer {
  pub status: StatusCode,
  pub body: Value,
  pub headers: HeaderMap,
}

impl Answer {
  pub fn ok(self, what: &str) -> anyhow::Result<Value> {
    anyhow::ensure!(self.status.is_success(), "{what}: {} {}", self.status, self.body);
    Ok(self.body)
  }

  pub fn retry_after(&self) -> Duration {
    let seconds = self
      .headers
      .get("retry-after")
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.parse().ok())
      .unwrap_or(1);
    Duration::from_secs(seconds)
  }
}

/// Requests the API's rate limit refused, across every scenario so far.
pub static RATE_LIMITED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// An organization of the scenario's own, reached with an API key.
#[derive(Clone)]
pub struct Org {
  http: reqwest::Client,
  pub base: url::Url,
  pub slug: String,
  pub key: String,
  pub project: String,
}

impl Org {
  /// Signs up a fresh account and organization on `plan`, and makes an
  /// admin key.
  pub async fn create(base: &url::Url, name: &str, database_url: &str, plan: &str) -> anyhow::Result<Self> {
    let http = reqwest::Client::builder()
      .pool_max_idle_per_host(64)
      .timeout(Duration::from_secs(120))
      .build()?;
    let id = uuid::Uuid::now_v7().simple().to_string();
    let signup = http
      .post(base.join("api/v1/auth/signup")?)
      .json(&json!({ "name": "Salama", "email": format!("load-{id}@example.com"),
                     "password": "correct horse battery", "organization": format!("{name} {id}") }))
      .send()
      .await?;
    let cookie = signup
      .headers()
      .get("set-cookie")
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.split(';').next())
      .map(str::to_owned)
      .context("signing up set no cookie")?;
    // Signing up makes the account; the organization and its first project
    // are made as onboarding makes them.
    let made: Value = http
      .post(base.join("api/v1/orgs")?)
      .header("cookie", &cookie)
      .header("origin", PUBLIC_URL)
      .json(&json!({ "name": format!("{name} {id}"), "project": { "name": "Web", "slug": "web" } }))
      .send()
      .await?
      .json()
      .await?;
    let slug = made["slug"]
      .as_str()
      .with_context(|| format!("making the organization: {made}"))?
      .to_owned();
    set_plan(database_url, &slug, plan).await?;
    let created: Value = http
      .post(base.join(&format!("api/v1/orgs/{slug}/api-keys"))?)
      .header("cookie", &cookie)
      .header("origin", PUBLIC_URL)
      .json(&json!({ "name": "load", "role": "admin" }))
      .send()
      .await?
      .json()
      .await?;
    let key = created["token"]
      .as_str()
      .with_context(|| format!("creating a key: {created}"))?
      .to_owned();
    let mut org = Self {
      http,
      base: base.clone(),
      slug,
      key,
      project: String::new(),
    };
    let projects = org.get("projects").await?.ok("projects")?;
    projects["items"][0]["slug"]
      .as_str()
      .context("no project")?
      .clone_into(&mut org.project);
    Ok(org)
  }

  /// The same organization reached through another address.
  pub fn at(&self, base: &url::Url) -> Self {
    Self {
      base: base.clone(),
      ..self.clone()
    }
  }

  /// `rest` inside the organization's project.
  pub fn in_project(&self, rest: &str) -> String {
    format!("projects/{}/{rest}", self.project)
  }

  pub fn path(&self, path: &str) -> String {
    format!("api/v1/orgs/{}/{path}", self.slug)
  }

  /// A request, asked again when the API's rate limit refuses it, as a
  /// client honouring `Retry-After` does; the refusals are counted.
  pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Answer> {
    loop {
      let mut request = self
        .http
        .request(method.clone(), self.base.join(&self.path(path))?)
        .bearer_auth(&self.key);
      if let Some(body) = body {
        request = request.json(body);
      }
      let response = request.send().await.with_context(|| format!("calling {path}"))?;
      let status = response.status();
      let headers = response.headers().clone();
      let text = response.text().await?;
      let answer = Answer {
        status,
        body: serde_json::from_str(&text).unwrap_or(Value::String(text)),
        headers,
      };
      if status == StatusCode::TOO_MANY_REQUESTS && answer.body["error"]["code"] == "rate_limited" {
        RATE_LIMITED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(answer.retry_after()).await;
        continue;
      }
      return Ok(answer);
    }
  }

  pub async fn get(&self, path: &str) -> anyhow::Result<Answer> {
    self.send(Method::GET, path, None).await
  }

  pub async fn post(&self, path: &str, body: Value) -> anyhow::Result<Answer> {
    self.send(Method::POST, path, Some(&body)).await
  }

  /// A private location and the key its runners join it with: (id, slug, key).
  pub async fn location(&self, name: &str) -> anyhow::Result<(String, String, String)> {
    let location = self
      .post("locations", json!({ "name": name }))
      .await?
      .ok("creating a location")?;
    let id = location["id"].as_str().context("location id")?.to_owned();
    let slug = location["slug"].as_str().context("location slug")?.to_owned();
    let key = self
      .post(&format!("locations/{id}/keys"), json!({ "name": name }))
      .await?
      .ok("creating a location key")?;
    let key = key["token"].as_str().context("location key")?.to_owned();
    Ok((id, slug, key))
  }

  /// Waits until `count` runners at the location have called in.
  pub async fn wait_runners(&self, location: &str, count: usize) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_mins(3);
    loop {
      let runners = self
        .get(&format!("locations/{location}/runners"))
        .await?
        .ok("runners")?;
      // Online, and every browser asked for its version: until then a
      // runner does not say it can host a browser job.
      let online = runners["items"].as_array().map_or(0, |all| {
        all
          .iter()
          .filter(|r| r["online"] == true && r["capabilities"]["browsersProbed"] == true)
          .count()
      });
      if online >= count {
        return Ok(());
      }
      anyhow::ensure!(
        tokio::time::Instant::now() < deadline,
        "{online} of {count} runners came online"
      );
      tokio::time::sleep(Duration::from_secs(1)).await;
    }
  }
}

/// A plan with room for the scenario: sessions, tunnels, short intervals.
async fn set_plan(database_url: &str, slug: &str, plan: &str) -> anyhow::Result<()> {
  let pool = sqlx::PgPool::connect(database_url).await?;
  sqlx::query!(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     SELECT id, nullif($1, 'free') FROM organizations WHERE slug = $2
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan",
    plan,
    slug
  )
  .execute(&pool)
  .await?;
  pool.close().await;
  Ok(())
}
