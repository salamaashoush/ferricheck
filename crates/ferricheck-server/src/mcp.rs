//! An MCP endpoint (`/mcp`) for coding agents. It holds no logic of its
//! own: every tool forwards to the HTTP API in-process with the caller's
//! `Authorization` header, so an agent can do exactly what its API key
//! could do over HTTP, and nothing else.

use std::sync::Arc;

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
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateCheck {
  /// The API's check input: `projectId`, `name`, `kind`, `config`,
  /// `intervalSeconds`, `locations` and the optional fields. See the API
  /// reference at `/api/docs`.
  pub check: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Deploy {
  /// The project's slug.
  pub project: String,
  /// Declared checks, each with a stable `key`; see `ferricheck deploy`.
  pub checks: Vec<Value>,
  /// Report the changes without making them.
  #[serde(default)]
  pub dry_run: bool,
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

  #[tool(description = "Create a check from the API's check input. List checks or read /api/docs for the shape.")]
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
          Some(p.check),
        )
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
    let body = json!({ "project": p.project, "checks": p.checks, "dryRun": p.dry_run });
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
         read a check or run for detail, diagnose failed runs, and acknowledge incidents. Authenticate \
         with an organization API key as a bearer token.",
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
