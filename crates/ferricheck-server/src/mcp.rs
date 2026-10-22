//! An MCP endpoint (`/mcp`) for coding agents. It holds no logic of its
//! own: every tool forwards to the HTTP API in-process with the caller's
//! `Authorization` header, so an agent can do exactly what its API key
//! could do over HTTP, and nothing else.

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use axum::Router;
use axum::body::Body;
use http::{Method, Request, header};
use http_body_util::BodyExt;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_router};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

#[derive(Clone)]
pub struct Mcp {
  api: Router,
  tool_router: rmcp::handler::server::router::tool::ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListChecks {
  /// `passing`, `degraded`, `failing`, `pending` or `paused`.
  pub status: Option<String>,
  /// Matches check names.
  pub q: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Id {
  pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListIncidents {
  /// `open` or `resolved`; omit for all.
  pub status: Option<String>,
}

/// The API's own schemas, so an agent sees the real shape of a check
/// instead of being pointed at `/api/docs`, which it cannot fetch.
static API_SCHEMAS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
  serde_json::to_value(crate::api::openapi())
    .ok()
    .and_then(|doc| doc["components"]["schemas"].as_object().cloned())
    .unwrap_or_default()
});

/// Copies an API schema and every schema it references into the tool's
/// definitions and points at it.
fn api_schema(generator: &mut SchemaGenerator, name: &str) -> Schema {
  let path = generator
    .settings()
    .definitions_path
    .trim_start_matches('#')
    .trim_end_matches('/')
    .to_owned();
  let prefix = format!("#{path}/");
  let mut pending = vec![name.to_owned()];
  while let Some(next) = pending.pop() {
    if generator.definitions().contains_key(&next) {
      continue;
    }
    let Some(schema) = API_SCHEMAS.get(&next) else {
      continue;
    };
    let mut schema = schema.clone();
    retarget(&mut schema, &prefix, &mut pending);
    generator.definitions_mut().insert(next, schema);
  }
  Schema::new_ref(format!("{prefix}{name}"))
}

/// Rewrites `#/components/schemas/X` references to the tool's definitions,
/// collecting each `X` on the way.
fn retarget(value: &mut Value, prefix: &str, found: &mut Vec<String>) {
  match value {
    Value::Object(map) => {
      if let Some(Value::String(target)) = map.get_mut("$ref")
        && let Some(name) = target.strip_prefix("#/components/schemas/").map(str::to_owned)
      {
        *target = format!("{prefix}{name}");
        found.push(name);
      }
      for nested in map.values_mut() {
        retarget(nested, prefix, found);
      }
    },
    Value::Array(items) => {
      for nested in items {
        retarget(nested, prefix, found);
      }
    },
    _ => {},
  }
}

/// The top-level properties an API schema accepts, following `$ref` and
/// the `allOf`/`oneOf` a flattened field becomes. `schema` is a schema or
/// the name of one.
fn property_names(schema: &Value, names: &mut std::collections::BTreeSet<String>) {
  let resolved = match schema {
    Value::String(name) => API_SCHEMAS.get(name),
    Value::Object(map) => match map.get("$ref").and_then(Value::as_str) {
      Some(target) => target
        .strip_prefix("#/components/schemas/")
        .and_then(|name| API_SCHEMAS.get(name)),
      None => Some(schema),
    },
    _ => None,
  };
  let Some(schema) = resolved else {
    return;
  };
  if let Some(properties) = schema["properties"].as_object() {
    names.extend(properties.keys().cloned());
  }
  for combinator in ["allOf", "oneOf", "anyOf"] {
    for part in schema[combinator].as_array().into_iter().flatten() {
      property_names(part, names);
    }
  }
}

/// A JSON value passed to the API as it is, described by the API's schema.
macro_rules! api_value {
  ($name:ident = $schema:literal) => {
    #[derive(Debug, Deserialize)]
    #[serde(transparent)]
    pub struct $name(pub Value);

    impl JsonSchema for $name {
      fn inline_schema() -> bool {
        true
      }

      fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed($schema)
      }

      fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        api_schema(generator, $schema)
      }
    }
  };
}

api_value!(CheckInputValue = "CheckInput");
api_value!(DeployCheckValue = "DeployCheck");
api_value!(CheckConfigValue = "CheckConfig");

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateCheck {
  /// `projectId` comes from `list_projects` and `locations` from
  /// `list_locations`.
  pub check: CheckInputValue,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Deploy {
  /// The project's slug.
  pub project: String,
  /// Declared checks, each with a stable `key`.
  pub checks: Vec<DeployCheckValue>,
  /// Report the changes without making them.
  #[serde(default)]
  pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TestCheck {
  /// The definition to try: its `kind` and `config`.
  pub definition: CheckConfigValue,
  /// Where it runs: a location id from `list_locations`.
  pub location_id: String,
  /// Resolves `{{SECRET}}` names as this project's checks would.
  pub project_id: Option<String>,
  pub timeout_ms: Option<u32>,
  /// Values for `{{NAME}}` in this test only, by name, over any secret of
  /// the same name. Redacted from the result like secrets.
  #[serde(default)]
  pub env: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateCheck {
  pub id: String,
  /// The `version` the edit starts from, as `get_check` returned it. If the
  /// check changed since, the update fails instead of overwriting the newer
  /// edit.
  pub version: Option<i32>,
  pub name: Option<String>,
  pub project_id: Option<String>,
  pub enabled: Option<bool>,
  pub interval_seconds: Option<u32>,
  pub timeout_ms: Option<u32>,
  pub retries: Option<u8>,
  pub degraded_ms: Option<u32>,
  pub failure_threshold: Option<u8>,
  pub recovery_threshold: Option<u8>,
  /// Seconds a failed attempt waits before its retry, up to 600.
  pub retry_delay_seconds: Option<u32>,
  /// `fixed`, `linear` or `exponential`: how the wait grows per retry.
  pub retry_backoff: Option<String>,
  /// Retry a failed attempt from another of the check's locations.
  pub retry_elsewhere: Option<bool>,
  /// `critical`, `major` or `minor`: the severity of incidents it opens.
  pub severity: Option<String>,
  /// Locations that must be failing before an incident opens.
  pub location_quorum: Option<u8>,
  /// `parallel` or `round_robin`.
  pub run_strategy: Option<String>,
  pub tags: Option<Vec<String>>,
  /// Location ids from `list_locations`.
  pub locations: Option<Vec<String>>,
  /// Keys of the check's `config` to set, shaped as `create_check` describes
  /// for its kind; `null` removes a key. The kind cannot change.
  pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MuteCheck {
  pub id: String,
  /// How long to stay quiet; omit to unmute.
  pub minutes: Option<u32>,
  /// Why, shown on the check while it is muted, e.g. a known flaky
  /// dependency and who is fixing it.
  pub reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResolveIncident {
  pub id: String,
  /// Added to the timeline.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TriggerChecks {
  #[serde(default)]
  pub tags: Vec<String>,
  /// Check ids.
  #[serde(default)]
  pub checks: Vec<String>,
  /// Only checks in this project, by slug.
  pub project: Option<String>,
  /// Only from these locations, by slug.
  #[serde(default)]
  pub locations: Vec<String>,
}

fn failure(message: impl Into<String>) -> ErrorData {
  ErrorData::invalid_request(message.into(), None)
}

impl Mcp {
  async fn call(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<Value>,
  ) -> Result<Value, ErrorData> {
    let auth = parts
      .headers
      .get(header::AUTHORIZATION)
      .cloned()
      .ok_or_else(|| failure("send an API key: Authorization: Bearer fck_..."))?;
    let mut request = Request::builder()
      .method(method)
      .uri(path)
      .header(header::AUTHORIZATION, auth);
    let body = match body {
      Some(body) => {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
      },
      None => Body::empty(),
    };
    let request = request.body(body).map_err(|e| failure(e.to_string()))?;
    let response = self
      .api
      .clone()
      .oneshot(request)
      .await
      .map_err(|e| failure(e.to_string()))?;
    let status = response.status();
    let bytes = response
      .into_body()
      .collect()
      .await
      .map_err(|e| failure(e.to_string()))?
      .to_bytes();
    let value: Value = if bytes.is_empty() {
      Value::Null
    } else {
      serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    if !status.is_success() {
      return Err(failure(
        value["error"]["message"].as_str().unwrap_or(status.as_str()).to_owned(),
      ));
    }
    Ok(value)
  }

  /// The organization an API key belongs to.
  async fn org(&self, parts: &http::request::Parts) -> Result<String, ErrorData> {
    let who = self.call(parts, Method::GET, "/api/v1/whoami", None).await?;
    who["org"]
      .as_str()
      .map(str::to_owned)
      .ok_or_else(|| failure("the MCP endpoint takes an API key, not a session"))
  }

  /// Loads the check, applies `change` to its full input and stores it with
  /// `PUT`, so the update is validated exactly as one from the web app. The
  /// loaded `version` goes along, so an edit made in between is refused
  /// rather than overwritten.
  async fn update(
    &self,
    parts: &http::request::Parts,
    id: &str,
    change: impl FnOnce(&mut Value),
  ) -> Result<Value, ErrorData> {
    let org = self.org(parts).await?;
    let path = format!("/api/v1/orgs/{org}/checks/{id}");
    let check = self.call(parts, Method::GET, &path, None).await?;
    // Every field the API takes, read from its own schema: a hand-kept
    // list fell behind each new setting, and a field left out of a PUT is
    // reset to its default.
    let mut input = json!({});
    let mut fields = std::collections::BTreeSet::new();
    property_names(&Value::String("CheckInput".into()), &mut fields);
    if fields.is_empty() {
      return Err(failure("the API schema has no CheckInput"));
    }
    for field in fields {
      if let Some(value) = check.get(&field) {
        input[field] = value.clone();
      }
    }
    change(&mut input);
    self.call(parts, Method::PUT, &path, Some(input)).await
  }

  fn json(value: &Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(
      serde_json::to_string_pretty(value).unwrap_or_default(),
    )])
  }
}

fn query(pairs: &[(&str, Option<&str>)]) -> String {
  let encoded: Vec<String> = pairs
    .iter()
    .filter_map(|(key, value)| {
      value.map(|v| {
        format!(
          "{key}={}",
          url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
        )
      })
    })
    .collect();
  if encoded.is_empty() {
    String::new()
  } else {
    format!("?{}", encoded.join("&"))
  }
}

#[tool_router]
impl Mcp {
  #[tool(
    description = "List the organization's checks with their current status and last-day uptime.",
    annotations(read_only_hint = true)
  )]
  async fn list_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListChecks>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let path = format!(
      "/api/v1/orgs/{org}/checks{}",
      query(&[("status", p.status.as_deref()), ("q", p.q.as_deref())])
    );
    let checks = self.call(&parts, Method::GET, &path, None).await?;
    let summary: Vec<Value> = checks
      .as_array()
      .into_iter()
      .flatten()
      .map(|c| json!({ "id": c["id"], "name": c["name"], "kind": c["kind"], "status": c["status"], "uptime24h": c["uptime24h"], "openIncident": c["openIncident"] }))
      .collect();
    Ok(Self::json(&Value::Array(summary)))
  }

  #[tool(
    description = "A check's definition, per-location state, last-day stats and recent runs.",
    annotations(read_only_hint = true)
  )]
  async fn get_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let check = self
      .call(
        &parts,
        Method::GET,
        &format!("/api/v1/orgs/{org}/checks/{}", p.id),
        None,
      )
      .await?;
    let stats = self
      .call(
        &parts,
        Method::GET,
        &format!("/api/v1/orgs/{org}/checks/{}/stats?window=24h", p.id),
        None,
      )
      .await?;
    let runs = self
      .call(
        &parts,
        Method::GET,
        &format!("/api/v1/orgs/{org}/checks/{}/runs?limit=10", p.id),
        None,
      )
      .await?;
    Ok(Self::json(
      &json!({ "check": check, "stats24h": stats["total"], "recentRuns": runs["items"] }),
    ))
  }

  #[tool(description = "Run a check now from each of its locations; returns the queued job ids.")]
  async fn run_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let queued = self
      .call(
        &parts,
        Method::POST,
        &format!("/api/v1/orgs/{org}/checks/{}/run", p.id),
        Some(json!({})),
      )
      .await?;
    Ok(Self::json(&queued))
  }

  #[tool(
    description = "A run's full result: error, assertions or test outcomes, timings, artifacts and any AI diagnosis.",
    annotations(read_only_hint = true)
  )]
  async fn get_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(&parts, Method::GET, &format!("/api/v1/orgs/{org}/runs/{}", p.id), None)
        .await?,
    ))
  }

  #[tool(
    description = "Ask the model what went wrong with a failed run: users affected, check drift, network or flaky."
  )]
  async fn diagnose_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(
          &parts,
          Method::POST,
          &format!("/api/v1/orgs/{org}/runs/{}/diagnose", p.id),
          None,
        )
        .await?,
    ))
  }

  #[tool(description = "List incidents, newest first.", annotations(read_only_hint = true))]
  async fn list_incidents(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListIncidents>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let path = format!(
      "/api/v1/orgs/{org}/incidents{}",
      query(&[("status", p.status.as_deref())])
    );
    Ok(Self::json(&self.call(&parts, Method::GET, &path, None).await?["items"]))
  }

  #[tool(description = "An incident with its timeline.", annotations(read_only_hint = true))]
  async fn get_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(
          &parts,
          Method::GET,
          &format!("/api/v1/orgs/{org}/incidents/{}", p.id),
          None,
        )
        .await?,
    ))
  }

  #[tool(description = "Acknowledge an open incident, telling the team and PagerDuty someone is on it.")]
  async fn acknowledge_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let path = format!("/api/v1/orgs/{org}/incidents/{}/acknowledge", p.id);
    Ok(Self::json(&self.call(&parts, Method::POST, &path, None).await?))
  }

  #[tool(description = "Close an incident by hand. If the check still fails, its next failures open a new one.")]
  async fn resolve_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ResolveIncident>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let path = format!("/api/v1/orgs/{org}/incidents/{}/resolve", p.id);
    Ok(Self::json(
      &self
        .call(&parts, Method::POST, &path, Some(json!({ "note": p.note })))
        .await?,
    ))
  }

  #[tool(description = "Create a check. Try the definition with test_check first; the first run starts at once.")]
  async fn create_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateCheck>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(
          &parts,
          Method::POST,
          &format!("/api/v1/orgs/{org}/checks"),
          Some(p.check.0),
        )
        .await?,
    ))
  }

  #[tool(
    description = "Change a check's settings. Fields left out keep their value; `config` keys are merged into the current config. Validated exactly as an edit in the web app."
  )]
  async fn update_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateCheck>,
  ) -> Result<CallToolResult, ErrorData> {
    let UpdateCheck { id, config, .. } = &p;
    let updated = self
      .update(&parts, id, |input| {
        let fields = [
          ("version", p.version.map(Value::from)),
          ("name", p.name.clone().map(Value::from)),
          ("projectId", p.project_id.clone().map(Value::from)),
          ("enabled", p.enabled.map(Value::from)),
          ("intervalSeconds", p.interval_seconds.map(Value::from)),
          ("timeoutMs", p.timeout_ms.map(Value::from)),
          ("retries", p.retries.map(Value::from)),
          ("degradedMs", p.degraded_ms.map(Value::from)),
          ("failureThreshold", p.failure_threshold.map(Value::from)),
          ("recoveryThreshold", p.recovery_threshold.map(Value::from)),
          ("retryDelaySeconds", p.retry_delay_seconds.map(Value::from)),
          ("retryBackoff", p.retry_backoff.clone().map(Value::from)),
          ("retryElsewhere", p.retry_elsewhere.map(Value::from)),
          ("severity", p.severity.clone().map(Value::from)),
          ("locationQuorum", p.location_quorum.map(Value::from)),
          ("runStrategy", p.run_strategy.clone().map(Value::from)),
          ("tags", p.tags.clone().map(Value::from)),
          ("locations", p.locations.clone().map(Value::from)),
        ];
        for (field, value) in fields {
          if let Some(value) = value {
            input[field] = value;
          }
        }
        if let (Some(changes), Some(current)) = (config, input["config"].as_object_mut()) {
          for (key, value) in changes {
            if value.is_null() {
              current.remove(key);
            } else {
              current.insert(key.clone(), value.clone());
            }
          }
        }
      })
      .await?;
    Ok(Self::json(&updated))
  }

  #[tool(description = "Pause a check: it stops running until resumed.")]
  async fn pause_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let updated = self
      .update(&parts, &p.id, |input| input["enabled"] = Value::Bool(false))
      .await?;
    Ok(Self::json(&updated))
  }

  #[tool(description = "Resume a paused check; it runs again at once.")]
  async fn resume_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let updated = self
      .update(&parts, &p.id, |input| input["enabled"] = Value::Bool(true))
      .await?;
    Ok(Self::json(&updated))
  }

  #[tool(description = "Silence a check's notifications for a while. It keeps running and recording.")]
  async fn mute_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MuteCheck>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let until = p
      .minutes
      .filter(|minutes| *minutes > 0)
      .map(|minutes| chrono::Utc::now() + chrono::Duration::minutes(i64::from(minutes)));
    self
      .call(
        &parts,
        Method::POST,
        &format!("/api/v1/orgs/{org}/checks/{}/mute", p.id),
        Some(json!({ "until": until, "reason": p.reason })),
      )
      .await?;
    Ok(Self::json(
      &json!({ "id": p.id, "mutedUntil": until, "muteReason": p.reason }),
    ))
  }

  #[tool(
    description = "Run an unsaved definition once from one location, without saving it. Returns a job id; poll get_job until its status is `done` or `cancelled`."
  )]
  async fn test_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TestCheck>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let mut body = p.definition.0;
    if !body.is_object() {
      return Err(failure("`definition` is an object with `kind` and `config`"));
    }
    body["locationId"] = Value::from(p.location_id);
    body["projectId"] = p.project_id.map_or(Value::Null, Value::from);
    body["timeoutMs"] = p.timeout_ms.map_or(Value::Null, Value::from);
    body["env"] = p
      .env
      .into_iter()
      .map(|(name, value)| json!({ "name": name, "value": value }))
      .collect();
    let queued = self
      .call(
        &parts,
        Method::POST,
        &format!("/api/v1/orgs/{org}/checks/test"),
        Some(body),
      )
      .await?;
    Ok(Self::json(&json!({ "jobId": queued["id"] })))
  }

  #[tool(
    description = "A job's state. A test's `result` holds its report once `status` is `done`; a run job points at its run.",
    annotations(read_only_hint = true)
  )]
  async fn get_job(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(&parts, Method::GET, &format!("/api/v1/orgs/{org}/jobs/{}", p.id), None)
        .await?,
    ))
  }

  #[tool(
    description = "Run many checks now as one batch, by tags (a check needs all of them), ids, project or locations. Paused checks run only when listed by id. Poll get_batch for the verdict."
  )]
  async fn trigger_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TriggerChecks>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let body = json!({ "tags": p.tags, "checks": p.checks, "project": p.project, "locations": p.locations });
    Ok(Self::json(
      &self
        .call(&parts, Method::POST, &format!("/api/v1/orgs/{org}/batches"), Some(body))
        .await?,
    ))
  }

  #[tool(
    description = "A batch's verdict: `pending` until every run settles, then `passed` or `failed`, with each run's status and error.",
    annotations(read_only_hint = true)
  )]
  async fn get_batch(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(
          &parts,
          Method::GET,
          &format!("/api/v1/orgs/{org}/batches/{}", p.id),
          None,
        )
        .await?,
    ))
  }

  #[tool(
    description = "The organization's projects, with their ids and slugs.",
    annotations(read_only_hint = true)
  )]
  async fn list_projects(
    &self,
    Extension(parts): Extension<http::request::Parts>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(&parts, Method::GET, &format!("/api/v1/orgs/{org}/projects"), None)
        .await?,
    ))
  }

  #[tool(
    description = "Locations checks can run from, with their ids, slugs and how many runners are online.",
    annotations(read_only_hint = true)
  )]
  async fn list_locations(
    &self,
    Extension(parts): Extension<http::request::Parts>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    Ok(Self::json(
      &self
        .call(&parts, Method::GET, &format!("/api/v1/orgs/{org}/locations"), None)
        .await?,
    ))
  }

  #[tool(
    description = "Sync a project's declared checks (create, update, delete by key), as `ferricheck deploy` does. Use dry_run first."
  )]
  async fn deploy(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Deploy>,
  ) -> Result<CallToolResult, ErrorData> {
    let org = self.org(&parts).await?;
    let checks: Vec<Value> = p.checks.into_iter().map(|check| check.0).collect();
    let body = json!({ "project": p.project, "checks": checks, "dryRun": p.dry_run });
    Ok(Self::json(
      &self
        .call(&parts, Method::POST, &format!("/api/v1/orgs/{org}/deploy"), Some(body))
        .await?,
    ))
  }
}

impl ServerHandler for Mcp {
  async fn call_tool(
    &self,
    request: rmcp::model::CallToolRequestParams,
    context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
    let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
    self.tool_router.call(call).await
  }

  fn list_tools(
    &self,
    _request: Option<rmcp::model::PaginatedRequestParams>,
    _context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> impl Future<Output = Result<rmcp::model::ListToolsResult, ErrorData>> + Send {
    std::future::ready(Ok(rmcp::model::ListToolsResult::with_all_items(
      self.tool_router.list_all(),
    )))
  }

  fn get_info(&self) -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
      .with_server_info(Implementation::new("ferricheck", env!("CARGO_PKG_VERSION")))
      .with_instructions(
        "ferricheck runs synthetic checks against websites and APIs. List checks to see what is failing, \
         read a check or run for detail, diagnose failed runs, and acknowledge or resolve incidents. To \
         write a check, take ids from list_projects and list_locations, try the definition with test_check \
         and poll get_job, then create_check; change one with update_check. trigger_checks runs many \
         checks at once and get_batch reports when they settle. Authenticate with an organization API \
         key as a bearer token.",
      )
  }
}

/// The `/mcp` service over the given API router.
#[must_use]
pub fn service(
  api: Router,
  shutdown: &tokio_util::sync::CancellationToken,
) -> StreamableHttpService<Mcp, LocalSessionManager> {
  StreamableHttpService::new(
    move || {
      Ok(Mcp {
        api: api.clone(),
        tool_router: Mcp::tool_router(),
      })
    },
    Arc::new(LocalSessionManager::default()),
    // Host checks defend a local server against DNS rebinding, which works by
    // riding the browser's ambient credentials. This endpoint accepts only a
    // bearer API key, never a cookie, and is served under any public host.
    StreamableHttpServerConfig::default()
      .disable_allowed_hosts()
      .with_cancellation_token(shutdown.child_token()),
  )
}
