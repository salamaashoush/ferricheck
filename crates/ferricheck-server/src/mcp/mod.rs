//! An MCP endpoint (`/mcp`) for coding agents. It holds no logic of its
//! own: every tool forwards to the HTTP API in-process with the caller's
//! `Authorization` header, so an agent can do exactly what its API key, or
//! the OAuth access token a person granted it (`api/authorize.rs`), could
//! do over HTTP, and nothing else.
//!
//! A person's grant may name several organizations, so every tool takes an
//! `org`, needed when the credentials reach more than one. `/mcp/{org}` and
//! `/mcp/{org}/{project}` serve the same tools narrowed to one organization,
//! or one project, without the arguments they fix.
//!
//! It keeps no state between requests, so any replica answers any call: a
//! client on a protocol older than 2026-07-28 still sends `initialize`, is
//! answered without a session id, and its later calls need none. Results
//! carry `structuredContent` described by each tool's `outputSchema`, with
//! the same JSON as text for older clients; API failures come back as
//! `isError` results the model can act on; artifacts come as links the
//! agent fetches with its key rather than inline.

mod client;
mod params;
mod schema;
mod tools;

use std::sync::{Arc, LazyLock};

use axum::Router;
use base64::Engine as _;
use http::Method;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{
  CallToolResponse, ContentBlock, GetPromptRequestParams, GetPromptResponse, GetPromptResult, Implementation,
  JsonObject, ListPromptsResult, ListResourceTemplatesResult, Prompt, PromptArgument, PromptMessage,
  ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, ResourceContents, ResourceTemplate, Role,
  ServerCapabilities, ServerConfig, Tool,
};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{Value, json};

use self::client::{
  Failure, WARNINGS, for_version, is_valid_artifact_name, percent_decode_path_segment, percent_encode_path_segment,
  plain, tool_allowed,
};
pub use self::client::{offered_scopes, tool_route};
pub use self::params::*;
use self::schema::{compact_description, compact_input_schema, compact_output_schema, strip_metadata};
use self::tools::{parse_toolsets, toolset_of};
use crate::auth::McpEndpoint;
use crate::resource::McpScope;
use crate::scopes::{Need, Scope};

#[derive(Clone)]
pub struct Mcp {
  api: Router,
  /// The public URL artifact links start with.
  base: Arc<str>,
  tool_router: ToolRouter<Self>,
}

/// The organization a tool call names with its `org` argument, which every
/// tool takes and [`Mcp::call_tool`] lifts off before the tool reads the
/// rest.
#[derive(Debug, Clone)]
pub(super) struct NamedOrg(pub(super) Option<String>);

const ORG_ARGUMENT: &str = "The organization, by slug, from `list_organizations`; needed when the \
  connection reaches more than one.";

/// Built once per process and shared across `tools()`, `project_tools()`,
/// `TAKE_PROJECT`, and incoming MCP HTTP services.
static TOOL_ROUTER: LazyLock<ToolRouter<Mcp>> = LazyLock::new(Mcp::tool_router);

static TOOLS_ROOT: LazyLock<Vec<Tool>> = LazyLock::new(|| {
  TOOL_ROUTER
    .list_all()
    .into_iter()
    .map(|tool| scoped(tool, &McpScope::default()))
    .collect()
});

static TOOLS_ORG: LazyLock<Vec<Tool>> = LazyLock::new(|| {
  let scope = McpScope {
    org: Some(String::new()),
    project: None,
  };
  TOOL_ROUTER
    .list_all()
    .into_iter()
    .map(|tool| scoped(tool, &scope))
    .collect()
});

static TOOLS_PROJECT: LazyLock<Vec<Tool>> = LazyLock::new(|| {
  let scope = McpScope {
    org: Some(String::new()),
    project: Some(String::new()),
  };
  TOOL_ROUTER
    .list_all()
    .into_iter()
    .map(|tool| scoped(tool, &scope))
    .collect()
});

/// Slimmed wire views of the tool lists (default `tools/list` without
/// `?verbose=true` / `?compact=false`): removes giant `$defs` trees from
/// `outputSchema` while keeping valid `"type": "object"` schemas and full
/// `inputSchema`.
static TOOLS_ROOT_SLIM: LazyLock<Vec<Tool>> = LazyLock::new(|| TOOLS_ROOT.iter().cloned().map(slim_tool).collect());
static TOOLS_ORG_SLIM: LazyLock<Vec<Tool>> = LazyLock::new(|| TOOLS_ORG.iter().cloned().map(slim_tool).collect());
static TOOLS_PROJECT_SLIM: LazyLock<Vec<Tool>> =
  LazyLock::new(|| TOOLS_PROJECT.iter().cloned().map(slim_tool).collect());

/// Ultra-compact wire views for `?compact=true`: slims `outputSchema`,
/// strips nested prose descriptions inside `inputSchema.$defs`, and trims
/// verbose tool descriptions to their first concise sentence.
static TOOLS_ROOT_COMPACT: LazyLock<Vec<Tool>> =
  LazyLock::new(|| TOOLS_ROOT.iter().cloned().map(compact_tool).collect());
static TOOLS_ORG_COMPACT: LazyLock<Vec<Tool>> = LazyLock::new(|| TOOLS_ORG.iter().cloned().map(compact_tool).collect());
static TOOLS_PROJECT_COMPACT: LazyLock<Vec<Tool>> =
  LazyLock::new(|| TOOLS_PROJECT.iter().cloned().map(compact_tool).collect());

fn slim_tool(mut tool: Tool) -> Tool {
  if let Some(output) = tool.output_schema.as_ref() {
    tool.output_schema = Some(compact_output_schema(output));
  }
  tool
}

fn compact_tool(mut tool: Tool) -> Tool {
  tool = slim_tool(tool);
  tool.input_schema = compact_input_schema(&tool.input_schema);
  if let Some(desc) = tool.description.as_deref() {
    tool.description = Some(compact_description(desc).into());
  }
  tool
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaMode {
  /// Default wire mode: slim `outputSchema` (no `$defs`), full `inputSchema`.
  Slim,
  /// `?compact=true`: slim `outputSchema`, stripped `$defs` prose in `inputSchema`, concise descriptions.
  Compact,
  /// `?verbose=true` or `?compact=false`: full OpenAPI-derived `outputSchema` with `$defs`.
  Verbose,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListQuery {
  toolsets: Option<Vec<&'static str>>,
  mode: SchemaMode,
}

fn parse_list_query(query: Option<&str>) -> ListQuery {
  let mut saw_toolsets = false;
  let mut all_toolsets = false;
  let mut merged_toolsets: Vec<&'static str> = Vec::new();
  let mut compact: Option<bool> = None;
  let mut verbose = false;
  if let Some(raw) = query {
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
      match key.as_ref() {
        "toolsets" | "toolset" => {
          if value.split(',').any(|token| !token.trim().is_empty()) {
            saw_toolsets = true;
            match parse_toolsets(&value) {
              None => all_toolsets = true,
              Some(sets) => merged_toolsets.extend(sets),
            }
          }
        },
        "compact" => {
          compact = parse_bool_param(&value);
        },
        "verbose" => {
          verbose = parse_bool_param(&value).unwrap_or(false);
        },
        _ => {},
      }
    }
  }
  let toolsets = if !saw_toolsets || all_toolsets {
    None
  } else {
    merged_toolsets.sort_unstable();
    merged_toolsets.dedup();
    Some(merged_toolsets)
  };
  let mode = if verbose || compact == Some(false) {
    SchemaMode::Verbose
  } else if compact == Some(true) {
    SchemaMode::Compact
  } else {
    SchemaMode::Slim
  };
  ListQuery { toolsets, mode }
}

fn parse_bool_param(value: &str) -> Option<bool> {
  match value.trim().to_ascii_lowercase().as_str() {
    "1" | "true" | "yes" => Some(true),
    "0" | "false" | "no" => Some(false),
    _ => None,
  }
}

/// The tools that take a `project`, which a project's endpoint fills in.
static TAKE_PROJECT: LazyLock<Vec<String>> = LazyLock::new(|| {
  TOOL_ROUTER
    .list_all()
    .into_iter()
    .filter(|tool| {
      tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|properties| properties.contains_key("project"))
    })
    .map(|tool| tool.name.into_owned())
    .collect()
});

/// The endpoint a request came in on: `/mcp`, or one narrowed below it.
pub(super) fn endpoint(parts: &http::request::Parts) -> McpEndpoint {
  parts.extensions.get::<McpEndpoint>().cloned().unwrap_or_default()
}

/// Lifts `org` off a call's arguments and fills in the project an endpoint
/// fixes, refusing an argument that names another.
fn narrow(name: &str, arguments: &mut Option<JsonObject>, scope: &McpScope) -> Result<NamedOrg, Failure> {
  let arguments = arguments.get_or_insert_with(JsonObject::new);
  let named = match arguments.remove("org") {
    None | Some(Value::Null) => None,
    Some(Value::String(org)) => Some(org),
    Some(_) => {
      return Err(Failure {
        field: Some("org".to_owned()),
        ..Failure::new("invalid", "org is an organization's slug")
      });
    },
  };
  if let (Some(fixed), Some(named)) = (&scope.org, &named)
    && fixed != named
  {
    return Err(Failure {
      field: Some("org".to_owned()),
      ..Failure::new("invalid", format!("this endpoint acts in {fixed} alone"))
    });
  }
  if let Some(fixed) = &scope.project
    && TAKE_PROJECT.iter().any(|tool| tool == name)
  {
    match arguments.get("project") {
      None | Some(Value::Null) => {
        arguments.insert("project".to_owned(), Value::String(fixed.clone()));
      },
      Some(Value::String(named)) if named == fixed => {},
      Some(_) => {
        return Err(Failure {
          field: Some("project".to_owned()),
          ..Failure::new("invalid", format!("this endpoint acts in the project {fixed} alone"))
        });
      },
    }
  }
  Ok(NamedOrg(named))
}

/// A tool as an endpoint narrowed to `scope` lists it: with `org` unless
/// the endpoint fixes the organization, without `project` where it fixes
/// the project.
fn scoped(mut tool: Tool, scope: &McpScope) -> Tool {
  let mut schema = (*tool.input_schema).clone();
  let mut value = Value::Object(schema);
  strip_metadata(&mut value);
  schema = value.as_object().cloned().unwrap_or_default();
  if let Some(Value::Object(properties)) = schema.get_mut("properties") {
    if scope.org.is_none() {
      properties.insert(
        "org".to_owned(),
        json!({ "type": ["string", "null"], "description": ORG_ARGUMENT }),
      );
    }
    if scope.project.is_some() {
      properties.remove("project");
    }
  }
  if scope.project.is_some()
    && let Some(Value::Array(required)) = schema.get_mut("required")
  {
    required.retain(|name| name != "project");
  }
  tool.input_schema = Arc::new(schema);
  tool
}

impl ServerHandler for Mcp {
  async fn call_tool(
    &self,
    request: rmcp::model::CallToolRequestParams,
    mut context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> Result<CallToolResponse, ErrorData> {
    // The audit log names the agent's client beside the key it used. Only
    // what the request itself carries counts: without sessions there is no
    // handshake to fall back on, and rmcp's fallback names itself.
    let client = context.meta.client_info().map(|info| info.name);
    let mut request = request;
    if let Some(parts) = context.extensions.get_mut::<http::request::Parts>() {
      parts.extensions.insert(crate::auth::McpClient(client));
      match narrow(&request.name, &mut request.arguments, &endpoint(parts).0) {
        Ok(named) => {
          parts.extensions.insert(named);
        },
        Err(failure) => return Ok(CallToolResponse::Complete(plain(Err(failure)))),
      }
    }
    let version = context.protocol_version();
    let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
    let (outcome, warnings) = WARNINGS
      .scope(std::cell::RefCell::new(Vec::new()), async {
        let outcome = self.tool_router.call(call).await;
        (outcome, WARNINGS.with(std::cell::RefCell::take))
      })
      .await;
    Ok(match outcome? {
      CallToolResponse::Complete(mut result) => {
        result.content.extend(
          warnings
            .iter()
            .map(|warning| ContentBlock::text(format!("Warning: {warning}"))),
        );
        CallToolResponse::Complete(for_version(result, version.as_ref()))
      },
      other => other,
    })
  }

  /// Only the tools the key's scopes let it call (optionally filtered by
  /// `?toolsets=` and compacted via `?compact=true|false` / `?verbose=true`);
  /// without a key, none.
  async fn list_tools(
    &self,
    _request: Option<rmcp::model::PaginatedRequestParams>,
    context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> Result<rmcp::model::ListToolsResult, ErrorData> {
    let (scopes, scope, query) = match context.extensions.get::<http::request::Parts>() {
      Some(parts) => (
        self.scopes(parts).await,
        endpoint(parts).0,
        parse_list_query(parts.uri.query()),
      ),
      None => (
        None,
        McpScope::default(),
        ListQuery {
          toolsets: None,
          mode: SchemaMode::Slim,
        },
      ),
    };
    let base: &[Tool] = match (query.mode, &scope.org, &scope.project) {
      (SchemaMode::Verbose, _, Some(_)) => &TOOLS_PROJECT,
      (SchemaMode::Verbose, Some(_), None) => &TOOLS_ORG,
      (SchemaMode::Verbose, None, None) => &TOOLS_ROOT,
      (SchemaMode::Compact, _, Some(_)) => &TOOLS_PROJECT_COMPACT,
      (SchemaMode::Compact, Some(_), None) => &TOOLS_ORG_COMPACT,
      (SchemaMode::Compact, None, None) => &TOOLS_ROOT_COMPACT,
      (SchemaMode::Slim, _, Some(_)) => &TOOLS_PROJECT_SLIM,
      (SchemaMode::Slim, Some(_), None) => &TOOLS_ORG_SLIM,
      (SchemaMode::Slim, None, None) => &TOOLS_ROOT_SLIM,
    };
    let tools = base
      .iter()
      .filter(|tool| scopes.is_some_and(|scopes| tool_allowed(&tool.name, scopes)))
      .filter(|tool| match &query.toolsets {
        None => true,
        Some(allowed) => toolset_of(&tool.name).is_some_and(|set| allowed.contains(&set)),
      })
      .cloned()
      .collect();
    Ok(rmcp::model::ListToolsResult::with_all_items(tools))
  }

  fn list_resource_templates(
    &self,
    _request: Option<rmcp::model::PaginatedRequestParams>,
    _context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> impl Future<Output = Result<ListResourceTemplatesResult, ErrorData>> {
    std::future::ready(Ok(ListResourceTemplatesResult::with_all_items(resource_templates())))
  }

  async fn read_resource(
    &self,
    request: ReadResourceRequestParams,
    context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> Result<ReadResourceResponse, ErrorData> {
    let parts = context
      .extensions
      .get::<http::request::Parts>()
      .ok_or_else(|| ErrorData::invalid_params("missing HTTP request context", None))?;
    let target = parse_resource_uri(&request.uri)?;
    let contents = self.fetch_resource_contents(parts, target, request.uri).await?;
    Ok(ReadResourceResponse::Complete(ReadResourceResult::new(vec![contents])))
  }

  fn list_prompts(
    &self,
    _request: Option<rmcp::model::PaginatedRequestParams>,
    _context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> impl Future<Output = Result<ListPromptsResult, ErrorData>> {
    std::future::ready(Ok(ListPromptsResult::with_all_items(prompts())))
  }

  fn get_prompt(
    &self,
    request: GetPromptRequestParams,
    _context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> impl Future<Output = Result<GetPromptResponse, ErrorData>> {
    std::future::ready(render_prompt(&request.name, request.arguments.as_ref()).map(GetPromptResponse::Complete))
  }

  fn get_info(&self) -> ServerConfig {
    ServerConfig::new(
      ServerCapabilities::builder()
        .enable_tools()
        .enable_resources()
        .enable_prompts()
        .build(),
    )
    .with_server_info(Implementation::new("ferricheck", env!("CARGO_PKG_VERSION")))
    .with_instructions(INSTRUCTIONS)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum McpResource {
  RunContext { run_id: String },
  RunNetwork { run_id: String },
  RunArtifact { run_id: String, name: String },
  SessionEvidence { session_id: String },
  AgentRunTranscript { run_id: String },
  Incident { incident_id: String },
}

fn json_resource(uri: String, value: &Value) -> Result<ResourceContents, ErrorData> {
  let text = serde_json::to_string_pretty(value).map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
  Ok(ResourceContents::text(text, uri).with_mime_type("application/json"))
}

impl Mcp {
  async fn fetch_resource_contents(
    &self,
    parts: &http::request::Parts,
    target: McpResource,
    uri: String,
  ) -> Result<ResourceContents, ErrorData> {
    match target {
      McpResource::RunContext { run_id } => {
        let base = self
          .resolve_object_base(parts, &["run"], &run_id, "run")
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        let value = self
          .call(parts, Method::GET, &format!("{base}/runs/{run_id}/context"), None)
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        json_resource(uri, &value)
      },
      McpResource::RunNetwork { run_id } => {
        let base = self
          .resolve_object_base(parts, &["run"], &run_id, "run")
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        let value = self
          .call(parts, Method::GET, &format!("{base}/runs/{run_id}/network"), None)
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        json_resource(uri, &value)
      },
      McpResource::RunArtifact { run_id, name } => self.read_run_artifact(parts, &run_id, &name, uri).await,
      McpResource::SessionEvidence { session_id } => self.read_session_evidence(parts, &session_id, uri).await,
      McpResource::AgentRunTranscript { run_id } => self.read_agent_run_transcript(parts, &run_id, uri).await,
      McpResource::Incident { incident_id } => {
        let base = self
          .resolve_object_base(parts, &["incident"], &incident_id, "incident")
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        let incident = self
          .call(parts, Method::GET, &format!("{base}/incidents/{incident_id}"), None)
          .await
          .map_err(|err| failure_to_mcp_error(&err))?;
        json_resource(uri, &incident)
      },
    }
  }

  async fn read_run_artifact(
    &self,
    parts: &http::request::Parts,
    run_id: &str,
    name: &str,
    uri: String,
  ) -> Result<ResourceContents, ErrorData> {
    let base = self
      .resolve_object_base(parts, &["run"], run_id, "run")
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    let encoded = percent_encode_path_segment(name);
    let (bytes, mime) = self
      .fetch_bytes(parts, &format!("{base}/runs/{run_id}/artifacts/{encoded}"))
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    if is_text_mime(&mime) {
      match String::from_utf8(bytes) {
        Ok(text) => Ok(ResourceContents::text(text, uri).with_mime_type(mime)),
        Err(err) => {
          let b64 = base64::engine::general_purpose::STANDARD.encode(err.into_bytes());
          Ok(ResourceContents::blob(b64, uri).with_mime_type(mime))
        },
      }
    } else {
      let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
      Ok(ResourceContents::blob(b64, uri).with_mime_type(mime))
    }
  }

  async fn read_session_evidence(
    &self,
    parts: &http::request::Parts,
    session_id: &str,
    uri: String,
  ) -> Result<ResourceContents, ErrorData> {
    let base = self
      .resolve_object_base(parts, &["session", "recording"], session_id, "session")
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    let session = self
      .call(parts, Method::GET, &format!("{base}/sessions/{session_id}"), None)
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    let devtools = self
      .call(
        parts,
        Method::GET,
        &format!("{base}/sessions/{session_id}/devtools"),
        None,
      )
      .await
      .ok();
    let console = self
      .call(
        parts,
        Method::GET,
        &format!("{base}/sessions/{session_id}/console?limit=100"),
        None,
      )
      .await
      .ok();
    let network = self
      .call(
        parts,
        Method::GET,
        &format!("{base}/sessions/{session_id}/network?limit=100"),
        None,
      )
      .await
      .ok();
    let timeline = self
      .call(
        parts,
        Method::GET,
        &format!("{base}/sessions/{session_id}/timeline"),
        None,
      )
      .await
      .ok();
    let bundle = json!({
      "sessionId": session_id,
      "status": session["status"],
      "live": devtools.as_ref().and_then(|d| d["live"].as_bool()).unwrap_or(false),
      "session": session,
      "devtools": devtools,
      "console": console,
      "network": network,
      "timeline": timeline,
    });
    json_resource(uri, &bundle)
  }

  async fn read_agent_run_transcript(
    &self,
    parts: &http::request::Parts,
    run_id: &str,
    uri: String,
  ) -> Result<ResourceContents, ErrorData> {
    let base = self
      .resolve_object_base(parts, &["agent_run"], run_id, "agent run")
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    let run = self
      .call(parts, Method::GET, &format!("{base}/agent-runs/{run_id}"), None)
      .await
      .map_err(|err| failure_to_mcp_error(&err))?;
    let payload = json!({
      "runId": run_id,
      "kind": run["kind"],
      "status": run["status"],
      "stopReason": run["stopReason"],
      "summary": run["summary"],
      "used": run["used"],
      "budget": run["budget"],
      "pendingActions": run["pendingActions"],
      "transcript": run["transcript"],
      "actions": run["actions"],
    });
    json_resource(uri, &payload)
  }
}

fn resource_templates() -> Vec<ResourceTemplate> {
  vec![
    ResourceTemplate::new("ferricheck://runs/{run_id}/context", "run-context")
      .with_title("Run Root-Cause Context")
      .with_description(
        "One-call root-cause bundle for a run: consecutive failures, failingSince, lastPass, structural diff, value changes, sibling runs, and attempts.",
      )
      .with_mime_type("application/json"),
    ResourceTemplate::new("ferricheck://runs/{run_id}/network", "run-network")
      .with_title("Run Network & Console Log")
      .with_description("Captured HTTP requests, console messages, and trace frames for a run.")
      .with_mime_type("application/json"),
    ResourceTemplate::new("ferricheck://runs/{run_id}/artifacts/{name}", "run-artifact")
      .with_title("Run Artifact")
      .with_description(
        "Fetch a run artifact (screenshot PNG/JPEG, trace.zip, video.webm, error context, HAR) in-process; returns base64 blob for binary files and UTF-8 text for JSON/text.",
      )
      .with_mime_type("application/octet-stream"),
    ResourceTemplate::new("ferricheck://sessions/{session_id}/evidence", "session-evidence")
      .with_title("Session Evidence Bundle")
      .with_description(
        "Combined live or archived evidence bundle for a browser session: status, live DevTools state, console messages, network requests, and timeline.",
      )
      .with_mime_type("application/json"),
    ResourceTemplate::new("ferricheck://agent-runs/{run_id}/transcript", "agent-run-transcript")
      .with_title("Agent Run Transcript & Actions")
      .with_description(
        "Full conversation transcript, tool calls, budget usage, and proposed/executed actions for a built-in agent run.",
      )
      .with_mime_type("application/json"),
    ResourceTemplate::new("ferricheck://incidents/{incident_id}", "incident-detail")
      .with_title("Incident Detail & Timeline")
      .with_description("Incident state, severity, linked check/runs, status reports, and full timeline events.")
      .with_mime_type("application/json"),
  ]
}

fn parse_resource_uri(uri: &str) -> Result<McpResource, ErrorData> {
  if let Some(rest) = uri.strip_prefix("ferricheck://runs/") {
    let mut segments = rest.splitn(3, '/');
    let run_id = segments.next().unwrap_or_default();
    let kind = segments.next().unwrap_or_default();
    let tail = segments.next();
    if run_id.parse::<uuid::Uuid>().is_err() {
      return Err(ErrorData::invalid_params(
        format!("invalid run_id in resource URI: {uri}"),
        None,
      ));
    }
    return match (kind, tail) {
      ("context", None) => Ok(McpResource::RunContext {
        run_id: run_id.to_owned(),
      }),
      ("network", None) => Ok(McpResource::RunNetwork {
        run_id: run_id.to_owned(),
      }),
      ("artifacts", Some(raw_name)) => {
        let name = percent_decode_path_segment(raw_name)
          .map_err(|()| ErrorData::invalid_params(format!("invalid percent-encoding in artifact name: {uri}"), None))?;
        if !is_valid_artifact_name(&name) {
          return Err(ErrorData::invalid_params(
            format!("invalid artifact name in resource URI: {uri}"),
            None,
          ));
        }
        Ok(McpResource::RunArtifact {
          run_id: run_id.to_owned(),
          name,
        })
      },
      _ => Err(ErrorData::invalid_params(
        format!("unsupported run resource path in URI: {uri}"),
        None,
      )),
    };
  }
  if let Some(rest) = uri.strip_prefix("ferricheck://sessions/") {
    let mut segments = rest.splitn(3, '/');
    let session_id = segments.next().unwrap_or_default();
    let kind = segments.next().unwrap_or_default();
    let tail = segments.next();
    if session_id.parse::<uuid::Uuid>().is_err() {
      return Err(ErrorData::invalid_params(
        format!("invalid session_id in resource URI: {uri}"),
        None,
      ));
    }
    return match (kind, tail) {
      ("evidence", None) => Ok(McpResource::SessionEvidence {
        session_id: session_id.to_owned(),
      }),
      _ => Err(ErrorData::invalid_params(
        format!("unsupported session resource path in URI: {uri}"),
        None,
      )),
    };
  }
  if let Some(rest) = uri.strip_prefix("ferricheck://agent-runs/") {
    let mut segments = rest.splitn(3, '/');
    let run_id = segments.next().unwrap_or_default();
    let kind = segments.next().unwrap_or_default();
    let tail = segments.next();
    if run_id.parse::<uuid::Uuid>().is_err() {
      return Err(ErrorData::invalid_params(
        format!("invalid run_id in resource URI: {uri}"),
        None,
      ));
    }
    return match (kind, tail) {
      ("transcript", None) => Ok(McpResource::AgentRunTranscript {
        run_id: run_id.to_owned(),
      }),
      _ => Err(ErrorData::invalid_params(
        format!("unsupported agent-run resource path in URI: {uri}"),
        None,
      )),
    };
  }
  if let Some(rest) = uri.strip_prefix("ferricheck://incidents/") {
    if rest.contains('/') || rest.parse::<uuid::Uuid>().is_err() {
      return Err(ErrorData::invalid_params(
        format!("invalid incident_id in resource URI: {uri}"),
        None,
      ));
    }
    return Ok(McpResource::Incident {
      incident_id: rest.to_owned(),
    });
  }
  Err(ErrorData::invalid_params(
    format!(
      "unsupported resource URI: {uri}; expected ferricheck://runs/{{run_id}}/(context|network|artifacts/{{name}}), \
       ferricheck://sessions/{{session_id}}/evidence, ferricheck://agent-runs/{{run_id}}/transcript, or \
       ferricheck://incidents/{{incident_id}}"
    ),
    None,
  ))
}

fn is_text_mime(mime: &str) -> bool {
  let lower = mime.to_ascii_lowercase();
  lower.starts_with("text/")
    || lower == "application/json"
    || lower.ends_with("+json")
    || lower.ends_with("+xml")
    || lower == "application/xml"
}

fn failure_to_mcp_error(failure: &Failure) -> ErrorData {
  match failure.code.as_str() {
    "not_found" => ErrorData::resource_not_found(failure.advice(), None),
    "invalid" | "unauthenticated" | "forbidden" | "insufficient_scope" | "denied" => {
      ErrorData::invalid_params(failure.advice(), None)
    },
    _ => ErrorData::internal_error(failure.advice(), None),
  }
}

fn prompts() -> Vec<Prompt> {
  vec![
    Prompt::new(
      "triage-incident",
      Some(
        "Investigate a failing check or open incident end to end: inspect run context, failed network requests, failure screenshot, AI diagnosis, and post root-cause findings.",
      ),
      Some(vec![
        PromptArgument::new("incident_id")
          .with_description("The incident UUID or INC number to triage (optional if run_id is provided).")
          .with_required(false),
        PromptArgument::new("run_id")
          .with_description("A specific failing run UUID to inspect directly (optional if incident_id is provided).")
          .with_required(false),
        PromptArgument::new("project")
          .with_description("Project slug (optional when connected to a project-scoped /mcp/{org}/{project} endpoint).")
          .with_required(false),
      ]),
    )
    .with_title("Triage Incident"),
    Prompt::new(
      "author-browser-check",
      Some("Create, dry-run with test_check, verify, and save or deploy a resilient Playwright/ferridriver browser check."),
      Some(vec![
        PromptArgument::new("url")
          .with_description("The starting http(s) URL of the user journey to monitor.")
          .with_required(true),
        PromptArgument::new("goal")
          .with_description("Plain-language description of what the browser check should verify.")
          .with_required(true),
        PromptArgument::new("project")
          .with_description("Project slug (optional when connected to a project-scoped endpoint).")
          .with_required(false),
      ]),
    )
    .with_title("Author Browser Check"),
    Prompt::new(
      "draft-postmortem",
      Some("Gather an incident's timeline, failing/recovering runs, and follow-ups, then draft a structured blameless postmortem."),
      Some(vec![
        PromptArgument::new("incident_id")
          .with_description("The incident UUID to draft a postmortem for.")
          .with_required(true),
        PromptArgument::new("project")
          .with_description("Project slug (optional when connected to a project-scoped endpoint).")
          .with_required(false),
      ]),
    )
    .with_title("Draft Postmortem"),
    Prompt::new(
      "heal-flaky-suite",
      Some(
        "Inspect failing or flaky suite tests, pull trace /heal-hints, reproduce live with session_snapshot and session_run_script, and produce a verified fix.",
      ),
      Some(vec![
        PromptArgument::new("suite_run_id")
          .with_description("A specific failing suite run UUID to heal (optional if suite_id is provided).")
          .with_required(false),
        PromptArgument::new("suite_id")
          .with_description("A suite UUID from list_suites to inspect flaky/failing tests on its default branch.")
          .with_required(false),
        PromptArgument::new("project")
          .with_description("Project slug (optional when connected to a project-scoped endpoint).")
          .with_required(false),
      ]),
    )
    .with_title("Heal Flaky Suite"),
    Prompt::new(
      "audit-webmcp-site",
      Some(
        "Open a live browser session, discover declared WebMCP tools with session_webmcp_tools, inspect schemas, and author a verified webmcp synthetic check.",
      ),
      Some(vec![
        PromptArgument::new("url")
          .with_description("The target http(s) URL of the site to audit for WebMCP tools.")
          .with_required(true),
        PromptArgument::new("project")
          .with_description("Project slug (optional when connected to a project-scoped endpoint).")
          .with_required(false),
      ]),
    )
    .with_title("Audit WebMCP Site"),
  ]
}

fn prompt_arg(args: Option<&JsonObject>, name: &str) -> Option<String> {
  args
    .and_then(|map| map.get(name))
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|value| !value.is_empty())
    .map(str::to_owned)
}

fn render_prompt(name: &str, args: Option<&JsonObject>) -> Result<GetPromptResult, ErrorData> {
  let project = prompt_arg(args, "project");
  let project_hint = project
    .as_deref()
    .map_or_default(|slug| format!(" in project `{slug}`"));
  let (text, description) = match name {
    "triage-incident" => render_triage_incident(args, &project_hint),
    "author-browser-check" => render_author_browser_check(args, &project_hint)?,
    "draft-postmortem" => render_draft_postmortem(args, &project_hint)?,
    "heal-flaky-suite" => render_heal_flaky_suite(args, &project_hint),
    "audit-webmcp-site" => render_audit_webmcp_site(args, &project_hint)?,
    _ => return Err(ErrorData::invalid_params(format!("unknown prompt: {name}"), None)),
  };
  Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]).with_description(description))
}

fn render_triage_incident(args: Option<&JsonObject>, project_hint: &str) -> (String, &'static str) {
  let incident_id = prompt_arg(args, "incident_id");
  let run_id = prompt_arg(args, "run_id");
  let target = match (incident_id.as_deref(), run_id.as_deref()) {
    (Some(inc), Some(run)) => format!("incident `{inc}` and failing run `{run}`{project_hint}"),
    (Some(inc), None) => format!("incident `{inc}`{project_hint}"),
    (None, Some(run)) => format!("failing run `{run}`{project_hint}"),
    (None, None) => format!("the highest-priority open incident{project_hint}"),
  };
  let text = format!(
    "Triage {target} systematically using Ferricheck's root-cause tools:\n\
     1. If investigating an incident, call `get_incident` (or `list_incidents` with `status: \"open\"`) to get its check id, opening/latest failing run id, severity, and timeline.\n\
     2. Call `get_run_context` on the failing run for the 1-call root-cause bundle (`consecutiveFailures`, `failingSince`, `lastPass`, `diff`, `valueChanges`, `siblings`, `attempts`). Check whether all locations fail or only one, and whether any secret/variable changed since the last pass.\n\
     3. Call `get_run_network` with `failed_only: true` to inspect failing HTTP requests (4xx/5xx/network errors) and console errors without blowing context.\n\
     4. If it is a browser check, call `get_run_screenshot` to visually inspect the failure state inline (or read `ferricheck://runs/{{run_id}}/artifacts/{{name}}`).\n\
     5. Call `diagnose_run` if no AI diagnosis exists yet, and compare against `get_run` details.\n\
     6. Classify the root cause (`app_regression`, `check_drift`, `network`, or `flaky`) with concrete evidence, then post a clear internal summary using `comment_on_incident`. Never modify a check for an `app_regression`; only propose/test a repair via `test_check` + `update_check` when confirmed `check_drift` or flaky timing."
  );
  (
    text,
    "Guided incident triage workflow using Ferricheck root-cause tools",
  )
}

fn render_author_browser_check(
  args: Option<&JsonObject>,
  project_hint: &str,
) -> Result<(String, &'static str), ErrorData> {
  let url =
    prompt_arg(args, "url").ok_or_else(|| ErrorData::invalid_params("missing required prompt argument: url", None))?;
  let goal = prompt_arg(args, "goal")
    .ok_or_else(|| ErrorData::invalid_params("missing required prompt argument: goal", None))?;
  let text = format!(
    "Author and verify a resilient browser check{project_hint} for `{url}`.\n\
     Goal: {goal}\n\n\
     Workflow:\n\
     1. Inspect existing conventions with `list_checks`, `list_locations`, `list_tunnels` (when the target sits behind a tunnel), and `list_variables`. Reuse existing secret/variable names (`{{{{NAME}}}}` / `process.env.NAME`); never hardcode credentials.\n\
     2. If you need to explore the live DOM and confirm resilient accessible locators (`getByRole`, `getByLabel`, `getByText`, avoiding brittle CSS/XPath), open a short browser session with `create_session` (`kind: \"mcp\"`, with optional `tunnel_id` and device/viewport/emulation options), drive navigation/tabs/emulation via `control_session`, inspect live console/network/state with `get_session_evidence`, export recorded actions via `export_session` (`ferridriver`, `playwright`, `rust`, or `gherkin`), and release it with `end_session`.\n\
     3. Draft a Playwright/ferridriver browser check definition (or Gherkin `.feature` check with `style: \"bdd\"` when requested) with clear assertions (`expect(...).toBeVisible()`, response status checks) and test it via `test_check` (passing `tunnel_id` if needed) + `wait_for_job`.\n\
     4. If the dry run fails, inspect `get_job`, console/network logs, or failure screenshot, refine the script, and re-run `test_check` until it passes cleanly.\n\
     5. Once passing, save it with `create_check` (or `deploy` with `dry_run: true` first if managing checks declaratively)."
  );
  Ok((text, "Guided workflow to author, dry-run, and deploy a browser check"))
}

fn render_draft_postmortem(args: Option<&JsonObject>, project_hint: &str) -> Result<(String, &'static str), ErrorData> {
  let incident_id = prompt_arg(args, "incident_id")
    .ok_or_else(|| ErrorData::invalid_params("missing required prompt argument: incident_id", None))?;
  let text = format!(
    "Draft a structured blameless postmortem for incident `{incident_id}`{project_hint}:\n\
     1. Call `get_incident` to gather the full timeline, severity, duration, check id, and linked runs.\n\
     2. Call `get_postmortem` to inspect any existing template, draft, key timeline events, and follow-ups.\n\
     3. Call `get_run_context` on the opening failing run (and `get_run_network` with `failed_only: true` if helpful) to confirm root cause, diff since last pass, value changes, and blast radius across locations (`siblings`).\n\
     4. Write a concise, blameless Markdown postmortem covering: Summary, Customer Impact, Timeline (UTC timestamps), Root Cause, Resolution, What Went Well, and Action Items.\n\
     5. Save it as a draft with `write_postmortem` (`state: \"draft\"`), and record concrete preventative follow-ups with `add_follow_up`."
  );
  Ok((
    text,
    "Guided workflow to gather incident evidence and draft a blameless postmortem",
  ))
}

fn render_heal_flaky_suite(args: Option<&JsonObject>, project_hint: &str) -> (String, &'static str) {
  let suite_run_id = prompt_arg(args, "suite_run_id");
  let suite_id = prompt_arg(args, "suite_id");
  let target = match (suite_run_id.as_deref(), suite_id.as_deref()) {
    (Some(run), Some(suite)) => format!("failing suite run `{run}` of suite `{suite}`{project_hint}"),
    (Some(run), None) => format!("failing suite run `{run}`{project_hint}"),
    (None, Some(suite)) => format!("flaky and failing tests in suite `{suite}`{project_hint}"),
    (None, None) => format!("the highest-impact flaky or failing suite tests{project_hint}"),
  };
  let text = format!(
    "Diagnose and heal {target}:\n\
     1. Gather failing and flaky tests: call `list_failing_tests` (with `include_flaky: true`) on the suite run, or `list_suites` + `list_suite_tests` (`view: \"flaky\"` and `view: \"failing\"`) to pinpoint recurring failures.\n\
     2. Inspect deterministic selector and action heal candidates by fetching `/heal-hints` (`GET /api/v1/orgs/{{org}}/projects/{{project}}/suite-runs/{{suite_run_id}}/results/{{result_id}}/heal-hints`) alongside each attempt's error stack and trace artifacts.\n\
     3. Open a live `mcp` browser session with `create_session` (`kind: \"mcp\"`, using the project's location and `tunnel_id` if needed) at the failing page URL.\n\
     4. Reproduce the failing step in-band using `session_snapshot` (`interactive_only: true`), `session_run_script`, `session_diagnostics`, and `session_screenshot` to confirm whether the root cause is selector drift, missing wait/state synchronization, or a real application regression.\n\
     5. For confirmed test drift or flakiness, update the spec with resilient accessible locators (`getByRole`, `getByLabel`, `getByText`) and web-first assertions, verify with `run_suite_files` or `start_suite_run` (`only_failed: true`) + `wait_for_suite_run`, and close the session with `end_session`. Never mute or mask a real app regression (only use `mute_test` after explicit user approval)."
  );
  (
    text,
    "Guided workflow to diagnose flaky suite tests, pull /heal-hints, reproduce live, and verify a fix",
  )
}

fn render_audit_webmcp_site(
  args: Option<&JsonObject>,
  project_hint: &str,
) -> Result<(String, &'static str), ErrorData> {
  let url =
    prompt_arg(args, "url").ok_or_else(|| ErrorData::invalid_params("missing required prompt argument: url", None))?;
  let text = format!(
    "Audit `{url}` for live WebMCP tools{project_hint} and author a verified `webmcp` synthetic check:\n\
     1. Inspect existing project conventions with `list_checks`, `list_locations`, `list_tunnels` (when the target sits behind a tunnel), and `list_variables`.\n\
     2. Open a live `mcp` browser session with `create_session` (`kind: \"mcp\"`, `url: \"{url}\"`) and wait until it is ready.\n\
     3. Call `session_webmcp_tools` to discover every WebMCP tool (and 3P developer tool) registered on the page and its iframes, recording tool names, descriptions, `inputSchema`, and read-only vs. consequential annotations. Also check `session_snapshot` and `session_diagnostics` for page errors.\n\
     4. Exercise safe read-only tools with `session_webmcp_call` to verify live responses and schemas. Do NOT invoke mutating or `consequential: true` tools without explicit user confirmation.\n\
     5. Draft a `webmcp` synthetic check asserting expected tool discovery and/or read-only tool invocation assertions, verify it with `test_check` + `wait_for_job`, save it via `create_check` once green, and release the browser session with `end_session`."
  );
  Ok((
    text,
    "Guided workflow to discover live WebMCP tools on a site and author a verified webmcp check",
  ))
}

pub const INSTRUCTIONS: &str = "ferricheck runs synthetic checks against websites and APIs, and test suites on \
  its workers. First five minutes: list_organizations and list_projects for the slugs; write a check, try it with test_check and \
  wait_for_job, then create_check; run specs you wrote with run_suite_files (the files inline) and \
  wait_for_suite_run; read what failed with list_failing_tests, or get_run and diagnose_run for a check; fix and \
  run again; ship with deploy, dry_run first. With a shell, `ferricheck login` then `ferricheck run` runs a \
  suite from its directory, node_modules included. list_checks shows what \
  is failing; get_check, get_run, get_run_context (1-call root-cause bundle), get_run_network (failing/slow HTTP calls), \
  and get_run_screenshot (inline failure screenshot) give detail; list_runs pages through a project's or a check's runs, \
  get_check_history through a check's hours, and diagnose_run explains a failed run. MCP resources \
  (ferricheck://runs/{run_id}/context, /network, /artifacts/{name}, ferricheck://sessions/{session_id}/evidence, \
  ferricheck://agent-runs/{run_id}/transcript, ferricheck://incidents/{incident_id}) read run, session, agent-run, and \
  incident evidence in-process. \
  get_session_evidence reads a live or ended session's console, network, timeline, or live state (pages, emulation, \
  and error counts); control_session navigates, switches/opens tabs, or updates runtime emulation on a live session; \
  take_session_control, release_session_control, and answer_session_human_request coordinate live takeover and human requests; \
  in-band browser tools (?toolsets=browser: session_snapshot, session_run_script, session_screenshot, session_search_page, \
  session_diagnostics, session_webmcp_tools, session_webmcp_call, session_run_bdd, session_extract) drive any live `mcp` \
  session directly through `/mcp` without hot-adding a dynamic MCP URL; \
  export_session exports a live or ended recording as ferridriver, playwright, rust, or gherkin code. Everything a project \
  holds is reached through it: every such tool takes `project`, a slug from list_projects. Every tool takes `org`, \
  a slug from list_organizations, which it needs when the credentials reach more than one organization. Work an incident with \
  acknowledge_incident, comment_on_incident, update_incident and resolve_incident (not_an_incident for a false \
  alarm), or open one by hand with open_incident; when several are one outage, update_incident attaches each to \
  the one the team works (parent_id), which stops their paging. list_org_incidents reads every project's, and both lists take \
  INC numbers in search. Tell customers with publish_incident (a status report on a page from list_status_pages, \
  components from get_status_page) and post_status_update; comments stay internal. After an incident, \
  get_postmortem and write_postmortem draft what was learned and add_follow_up records what changes. A \
  project's alert routes (list_alert_routes) and maintenance windows (list_maintenance_windows) come with the \
  organization's, which cover every project and change only at organization level. To write a check, take location \
  ids from list_locations with its project (and tunnel_id from list_tunnels for private hosts), try the definition \
  (including Gherkin browser checks with style \"bdd\") with test_check and wait_for_job, then create_check; change \
  one with update_check. Checks read {{NAME}} and process.env.NAME from variables, plain or secret (list_variables, \
  set_variable, delete_variable), each name from the check's own values, then its environment (list_environments), its \
  project and the organization. trigger_checks runs many checks at once and wait_for_batch returns when they settle. \
  start_suite_run reruns a ferridriver suite `ferricheck run` or run_suite_files shipped (or just its failed \
  tests) across a location's workers; wait_for_suite_run returns its verdict and list_failing_tests what failed. \
  list_suites shows each suite's health on its default branch and list_suite_tests its flaky tests, which \
  mute_test mutes with a reason. create_session opens a browser on a runner and answers with a CDP or MCP URL to \
  drive it directly; end_session releases it. \
  list_visual_changes lists a suite run's or a check's screenshots that changed or are new; review_visual_changes \
  approves or rejects them, and merge_visual_baselines moves a merged branch's baselines onto the default branch, \
  both only after the user approves the plan they answer with first. Tools that \
  start work take an optional idempotency_key: send the same one when retrying a call that timed out, and the work \
  is not done twice. A deploy that would delete checks answers with a plan and a confirmation token instead of \
  deleting them: show the plan to the user and pass the token back only once they approve. Artifacts are links to \
  fetch with the same credentials. Authenticate with an organization API key as a bearer token, or sign in over \
  OAuth and pick the organizations and scopes; only the tools those scopes allow are listed, and a tool refused for \
  a scope names it. /mcp/{org} and /mcp/{org}/{project} serve the same tools narrowed to one organization or one \
  project. Pass ?toolsets=triage|authoring|ci|checks,runs,... and ?compact=true to narrow and slim tool schemas.";

/// Every tool as an agent connected to `/mcp` lists it.
#[must_use]
pub fn tools() -> Vec<Tool> {
  TOOLS_ROOT.clone()
}

/// Every tool as `/mcp/{org}/{project}` lists it, without the arguments the
/// endpoint fixes: what the built-in agent is given, acting in one project.
#[must_use]
pub fn project_tools() -> Vec<Tool> {
  TOOLS_PROJECT.clone()
}

/// Every tool with the route it calls and the scope that route needs, as
/// the docs and `ferricheck skills` describe them.
#[must_use]
pub fn reference() -> Vec<ferricheck_core::tool_doc::ToolDoc> {
  tools()
    .iter()
    .map(|tool| {
      let hints = tool.annotations.as_ref();
      let flag = |get: fn(&rmcp::model::ToolAnnotations) -> Option<bool>| hints.and_then(get);
      let route = tool_route(&tool.name);
      let scope = route.and_then(|(method, path)| match crate::scopes::for_route(method, path) {
        Some(Need::Scope(scope)) => Some(scope.as_str().to_owned()),
        Some(Need::Nothing) => None,
        None => Some(Scope::Admin.as_str().to_owned()),
      });
      let read_only = flag(|a| a.read_only_hint) == Some(true);
      ferricheck_core::tool_doc::ToolDoc {
        name: tool.name.to_string(),
        description: tool.description.as_ref().map(ToString::to_string),
        read_only,
        destructive: !read_only && flag(|a| a.destructive_hint) != Some(false),
        idempotent: flag(|a| a.idempotent_hint) == Some(true),
        input_schema: Value::Object((*tool.input_schema).clone()),
        output_schema: tool
          .output_schema
          .as_ref()
          .map(|schema| Value::Object((**schema).clone())),
        route: route.map(|(method, path)| format!("{method} {path}")),
        scope,
      }
    })
    .collect()
}

/// The `/mcp` service over the given API router. `public_url` is where
/// artifact links point.
#[must_use]
pub fn service(
  api: Router,
  public_url: &str,
  shutdown: &tokio_util::sync::CancellationToken,
) -> StreamableHttpService<Mcp, NeverSessionManager> {
  let tool_router = TOOL_ROUTER.clone();
  let base: Arc<str> = Arc::from(public_url.trim_end_matches('/'));
  StreamableHttpService::new(
    move || {
      Ok(Mcp {
        api: api.clone(),
        base: base.clone(),
        tool_router: tool_router.clone(),
      })
    },
    Arc::new(NeverSessionManager::default()),
    // Host checks defend a local server against DNS rebinding, which works by
    // riding the browser's ambient credentials. This endpoint accepts only a
    // bearer API key, never a cookie, and is served under any public host.
    // Every tool forwards to the API and keeps nothing between calls, so a
    // session held in one replica's memory would only break clients routed
    // to another.
    StreamableHttpServerConfig::default()
      .disable_allowed_hosts()
      .with_legacy_session_mode(false)
      .with_cancellation_token(shutdown.child_token()),
  )
}

#[cfg(test)]
mod tests {
  use rmcp::model::{CallToolResult, ContentBlock, ProtocolVersion, Resource};

  use super::client::{AGENT_BODY_PREVIEW, TOOL_ROUTES, brief_job, brief_previews, session_settled};
  use super::{Mcp, Scope, for_version, tool_allowed};
  use crate::scopes::Scopes;

  #[test]
  fn every_tool_names_its_route_and_scope() {
    let reference = super::reference();
    assert_eq!(reference.len(), super::tools().len());
    for tool in &reference {
      assert!(tool.route.is_some(), "{} names no route", tool.name);
    }
    let create = reference.iter().find(|t| t.name == "create_check").unwrap();
    assert_eq!(create.scope.as_deref(), Some("checks:write"));
    assert!(!create.read_only);
    assert!(reference.iter().find(|t| t.name == "list_checks").unwrap().read_only);
  }

  #[test]
  fn a_session_has_settled_once_it_stops() {
    for status in ["queued", "starting", "live"] {
      assert!(!session_settled(&serde_json::json!({ "status": status })), "{status}");
    }
    for status in ["ended", "cancelled", "failed", "no_runner"] {
      assert!(session_settled(&serde_json::json!({ "status": status })), "{status}");
    }
  }

  /// A finished browser trial hands the agent its steps once, not again as
  /// progress and as the test's raw outcome.
  #[test]
  fn a_finished_job_lists_its_steps_once() {
    let steps = serde_json::json!([{ "title": "Navigate" }]);
    let mut job = serde_json::json!({
      "status": "done",
      "progress": steps,
      "result": {
        "detail": { "steps": steps },
        "results": { "finished": [{ "event": { "outcome": { "status": "passed", "steps": steps } } }] },
      },
    });
    brief_job(&mut job);
    assert!(job.get("progress").is_none(), "{job}");
    assert_eq!(job["result"]["detail"]["steps"], steps);
    let outcome = &job["result"]["results"]["finished"][0]["event"]["outcome"];
    assert!(outcome.get("steps").is_none() && outcome["status"] == "passed", "{job}");
    let mut running = serde_json::json!({ "status": "leased", "progress": steps });
    brief_job(&mut running);
    assert_eq!(running["progress"], steps, "a running job reports how far it got");
  }

  /// A browser trial whose script prints hands the agent that output once,
  /// in the log, which the answer cuts; the page's own console stays.
  #[test]
  fn a_finished_job_prints_its_output_once() {
    let printed = "HOME https://example.com/acme\n- main:";
    let page = serde_json::json!({ "source": "page", "level": "error", "text": "Uncaught TypeError" });
    let mut job = serde_json::json!({
      "status": "done",
      "result": {
        "detail": {
          "log": format!("Running 1 test\n{printed}\n1 passed"),
          "console": [{ "source": "script", "level": "log", "text": printed }, page],
        },
        "results": { "finished": [{ "event": { "outcome": {
          "status": "passed", "stdout": printed, "stderr": "warning",
        } } }] },
      },
    });
    brief_job(&mut job);
    assert_eq!(job["result"]["detail"]["console"], serde_json::json!([page]), "{job}");
    assert!(
      job["result"]["detail"]["log"]
        .as_str()
        .is_some_and(|log| log.contains(printed))
    );
    let outcome = &job["result"]["results"]["finished"][0]["event"]["outcome"];
    assert!(
      outcome.get("stdout").is_none() && outcome.get("stderr").is_none(),
      "{job}"
    );
    assert_eq!(outcome["status"], "passed");
  }

  /// What the server was never set up for is not worth retrying, and the
  /// agent is told so rather than to try again shortly.
  #[test]
  fn a_feature_the_server_lacks_is_not_retried() {
    let advice = super::Failure::new("not_configured", "AI is not configured on this server").advice();
    assert!(advice.contains("will not help"), "{advice}");
    assert!(!advice.contains("try again shortly"), "{advice}");
  }

  /// A test of a page hands the agent the start of its HTML, not 16 KB of
  /// it, wherever a run or a job carries a preview.
  #[test]
  fn agents_get_a_brief_body_preview() {
    let page = "é".repeat(5000);
    let mut job = serde_json::json!({ "result": { "detail": {
      "response": { "bodyPreview": page, "status": 200 },
      "steps": [{ "response": { "bodyPreview": "short" } }],
    } } });
    brief_previews(&mut job);
    let preview = job["result"]["detail"]["response"]["bodyPreview"].as_str().unwrap();
    assert!(preview.len() < AGENT_BODY_PREVIEW + 64, "{}", preview.len());
    let mut step = serde_json::json!({
      "exchange": { "hops": [
        { "status": 302, "headers": [["location", "/next"]] },
        { "status": 200, "headers": [["content-type", "application/json"]] },
      ] },
      "response": { "headers": [["content-type", "application/json"]] },
    });
    brief_previews(&mut step);
    assert_eq!(
      step["exchange"]["hops"][0]["headers"],
      serde_json::json!([["location", "/next"]])
    );
    assert_eq!(
      step["exchange"]["hops"][1]["headers"],
      serde_json::json!([]),
      "the response's own, once"
    );
    assert!(preview.ends_with("more bytes on the run page)"), "{preview}");
    assert_eq!(job["result"]["detail"]["steps"][0]["response"]["bodyPreview"], "short");
  }

  #[test]
  fn older_clients_get_no_resource_links() {
    let result = || {
      let mut result = CallToolResult::structured(serde_json::json!({ "id": "x" }));
      result.content.push(ContentBlock::resource_link(Resource::new(
        "https://ferricheck.example.com/api/v1/orgs/acme/projects/storefront/runs/x/artifacts/trace.zip",
        "trace.zip",
      )));
      result
    };
    let old = for_version(result(), Some(&ProtocolVersion::V_2025_03_26));
    assert_eq!(old.content.len(), 1);
    let current = for_version(result(), Some(&ProtocolVersion::V_2025_06_18));
    assert_eq!(current.content.len(), 2);
    let latest = for_version(result(), Some(&ProtocolVersion::V_2026_07_28));
    assert_eq!(latest.content.len(), 2);
  }

  #[test]
  fn every_tool_describes_its_output() {
    for tool in super::tools() {
      let output = tool
        .output_schema
        .unwrap_or_else(|| panic!("{} has no output schema", tool.name));
      assert_eq!(output["type"], "object", "{}", tool.name);
      assert!(tool.annotations.is_some(), "{} has no annotations", tool.name);
    }
  }

  /// An agent connected the usual way is offered every non-admin scope a tool
  /// needs, so no non-admin tool is out of its reach for want of being asked
  /// for; `admin` is never offered by default on the OAuth challenge.
  #[test]
  fn every_tool_needs_only_a_scope_the_endpoint_offers() {
    let offered = super::offered_scopes();
    for tool in Mcp::tool_router().list_all() {
      let (_, method, path) = TOOL_ROUTES
        .iter()
        .find(|(name, _, _)| *name == tool.name)
        .unwrap_or_else(|| panic!("{} has no route", tool.name));
      if let Some(super::Need::Scope(scope)) = crate::scopes::for_route(method, path)
        && scope != Scope::Admin
      {
        assert!(
          offered.contains(&scope),
          "{} needs {scope}, which is not offered",
          tool.name
        );
      }
    }
    for scope in [
      Scope::SuitesRun,
      Scope::SessionsRun,
      Scope::AlertingWrite,
      Scope::SecretsWrite,
    ] {
      assert!(offered.contains(&scope), "{scope}");
    }
    assert!(!offered.contains(&Scope::Admin), "admin is never offered by default");
  }

  /// A tool missing from the table would be hidden from every key.
  #[test]
  fn every_tool_has_a_route() {
    for tool in Mcp::tool_router().list_all() {
      assert!(
        tool_allowed(&tool.name, Scopes::EVERYTHING),
        "{} has no route",
        tool.name
      );
    }
  }

  #[test]
  fn scopes_decide_which_tools_show() {
    let triage = Scopes::of(&[Scope::IncidentsWrite]);
    assert!(tool_allowed("acknowledge_incident", triage));
    assert!(tool_allowed("list_incidents", triage));
    assert!(!tool_allowed("list_checks", triage));
    assert!(!tool_allowed("deploy", triage));
    let ci = Scopes::of(&[Scope::SuitesRun]);
    assert!(tool_allowed("start_suite_run", ci));
    assert!(tool_allowed("list_failing_tests", ci));
    assert!(!tool_allowed("start_suite_run", Scopes::of(&[Scope::ChecksRead])));
    let runner = Scopes::of(&[Scope::RunsTrigger]);
    assert!(tool_allowed("run_check", runner));
    assert!(tool_allowed("trigger_checks", runner));
    assert!(!tool_allowed("create_check", runner));
    let agent = Scopes::of(&[Scope::SessionsRun]);
    assert!(tool_allowed("create_session", agent));
    assert!(tool_allowed("end_session", agent));
    assert!(tool_allowed("list_sessions", agent));
    assert!(!tool_allowed("create_session", Scopes::of(&[Scope::ChecksWrite])));
    assert!(tool_allowed("list_sessions", Scopes::of(&[Scope::ChecksRead])));
    for drives in ["connect_session", "extend_session", "request_human"] {
      assert!(tool_allowed(drives, agent), "{drives}");
      assert!(
        !tool_allowed(drives, Scopes::of(&[Scope::ChecksRead])),
        "{drives} drives the browser"
      );
    }
    assert!(tool_allowed("get_session", Scopes::of(&[Scope::ChecksRead])));
  }

  /// An agent debugging a failed check reads its tunnel with the scope it
  /// reads checks with.
  #[test]
  fn reading_a_tunnel_needs_checks_read() {
    let reader = Scopes::of(&[Scope::ChecksRead]);
    assert!(tool_allowed("get_tunnel", reader));
    assert!(tool_allowed("list_tunnels", reader));
    assert!(!tool_allowed("get_tunnel", Scopes::of(&[Scope::IncidentsWrite])));
  }

  #[test]
  fn every_tool_belongs_to_a_toolset() {
    for tool in Mcp::tool_router().list_all() {
      assert!(
        super::toolset_of(&tool.name).is_some(),
        "{} is missing from toolset_of",
        tool.name
      );
    }
  }

  #[test]
  fn toolset_query_filtering_and_presets() {
    let triage = super::parse_list_query(Some("toolsets=triage&compact=true"));
    assert_eq!(triage.mode, super::SchemaMode::Compact);
    let sets = triage.toolsets.unwrap();
    for expected in ["browser", "checks", "runs", "incidents", "sessions"] {
      assert!(sets.contains(&expected), "missing {expected} from triage: {sets:?}");
    }
    assert!(!sets.contains(&"alerting"));

    let authoring = super::parse_list_query(Some("toolsets=authoring"));
    assert_eq!(authoring.mode, super::SchemaMode::Slim);
    let sets = authoring.toolsets.unwrap();
    assert_eq!(sets, vec!["browser", "checks", "runs", "secrets", "sessions"]);

    let browser = super::parse_list_query(Some("toolsets=browser"));
    assert_eq!(browser.toolsets.unwrap(), vec!["browser"]);

    let ci = super::parse_list_query(Some("toolsets=ci&verbose=true"));
    assert_eq!(ci.mode, super::SchemaMode::Verbose);
    assert_eq!(ci.toolsets.unwrap(), vec!["runs", "suites", "visual"]);

    let all = super::parse_list_query(Some("toolsets=triage,all&compact=false"));
    assert_eq!(all.mode, super::SchemaMode::Verbose);
    assert!(all.toolsets.is_none());

    // Repeated ?toolsets= parameters merge instead of overwriting.
    let merged = super::parse_list_query(Some("toolsets=checks&toolsets=runs&toolset=incidents"));
    assert_eq!(merged.toolsets.unwrap(), vec!["checks", "incidents", "runs"]);

    // Explicit unknown toolset fails closed to an empty list rather than exposing all tools.
    let unknown = super::parse_list_query(Some("toolsets=nonexistent"));
    assert_eq!(unknown.toolsets, Some(Vec::new()));
    assert_eq!(super::parse_toolsets("bogus,unknown"), Some(Vec::new()));
    assert_eq!(super::parse_toolsets(""), None);
  }

  #[test]
  fn slim_and_compact_schemas_are_valid_and_much_smaller() {
    let verbose_bytes = serde_json::to_vec(&*super::TOOLS_ROOT).unwrap().len();
    let slim_bytes = serde_json::to_vec(&*super::TOOLS_ROOT_SLIM).unwrap().len();
    let compact_bytes = serde_json::to_vec(&*super::TOOLS_ROOT_COMPACT).unwrap().len();
    let triage_compact: Vec<_> = super::TOOLS_PROJECT_COMPACT
      .iter()
      .filter(|tool| {
        let allowed = super::parse_toolsets("triage").unwrap();
        super::toolset_of(&tool.name).is_some_and(|set| allowed.contains(&set))
      })
      .collect();
    let triage_compact_bytes = serde_json::to_vec(&triage_compact).unwrap().len();
    let ci_compact: Vec<_> = super::TOOLS_PROJECT_COMPACT
      .iter()
      .filter(|tool| {
        let allowed = super::parse_toolsets("ci").unwrap();
        super::toolset_of(&tool.name).is_some_and(|set| allowed.contains(&set))
      })
      .collect();
    let ci_compact_bytes = serde_json::to_vec(&ci_compact).unwrap().len();
    eprintln!(
      "MCP tools/list sizes (bytes): verbose_all={verbose_bytes} (~{}k tok), slim_all={slim_bytes} (~{}k tok), compact_all={compact_bytes} (~{}k tok), triage_compact={triage_compact_bytes} (~{}k tok), ci_compact={ci_compact_bytes} (~{}k tok)",
      verbose_bytes / 4000,
      slim_bytes / 4000,
      compact_bytes / 4000,
      triage_compact_bytes / 4000,
      ci_compact_bytes / 4000,
    );

    assert!(
      slim_bytes < verbose_bytes / 2,
      "expected >50% reduction from verbose ({verbose_bytes} B) to slim ({slim_bytes} B)"
    );
    assert!(
      compact_bytes < slim_bytes,
      "expected compact ({compact_bytes} B) < slim ({slim_bytes} B)"
    );
    assert!(
      triage_compact_bytes < compact_bytes,
      "expected triage compact ({triage_compact_bytes} B) < all compact ({compact_bytes} B)"
    );

    // Every slim and compact outputSchema remains a valid JSON Schema object
    // with zero dangling `$defs` or `#/components/` references.
    for list in [&*super::TOOLS_ROOT_SLIM, &*super::TOOLS_ROOT_COMPACT] {
      for tool in list {
        let output = serde_json::to_value(tool.output_schema.as_ref().unwrap()).unwrap();
        assert_eq!(output["type"], "object", "{}", tool.name);
        assert!(output.get("$defs").is_none(), "{} still has $defs", tool.name);
        let serialized = output.to_string();
        assert!(!serialized.contains("#/components/"), "{}", tool.name);
        assert!(!serialized.contains("#/$defs/"), "{}", tool.name);
        jsonschema::meta::validate(&output).unwrap_or_else(|e| panic!("{}: {e}", tool.name));
      }
    }

    // Pause/resume no longer embed the giant Check output schema even in verbose mode.
    for name in ["pause_check", "resume_check"] {
      let tool = super::TOOLS_ROOT.iter().find(|t| t.name == name).unwrap();
      let bytes = serde_json::to_vec(tool.output_schema.as_ref().unwrap()).unwrap().len();
      assert!(bytes < 512, "{name} output schema is still {bytes} bytes");
    }
  }

  #[test]
  fn resource_uri_parsing_and_traversal_guard() {
    let id = "01950000-0000-7000-8000-000000000001";
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://runs/{id}/context")).unwrap(),
      super::McpResource::RunContext { run_id: id.to_owned() }
    );
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://runs/{id}/network")).unwrap(),
      super::McpResource::RunNetwork { run_id: id.to_owned() }
    );
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/failure.png")).unwrap(),
      super::McpResource::RunArtifact {
        run_id: id.to_owned(),
        name: "failure.png".to_owned(),
      }
    );
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://sessions/{id}/evidence")).unwrap(),
      super::McpResource::SessionEvidence {
        session_id: id.to_owned(),
      }
    );
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://agent-runs/{id}/transcript")).unwrap(),
      super::McpResource::AgentRunTranscript { run_id: id.to_owned() }
    );
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://incidents/{id}")).unwrap(),
      super::McpResource::Incident {
        incident_id: id.to_owned(),
      }
    );
    assert!(super::parse_resource_uri(&format!("ferricheck://sessions/{id}/other")).is_err());
    assert!(super::parse_resource_uri("ferricheck://sessions/not-a-uuid/evidence").is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://agent-runs/{id}/other")).is_err());
    assert!(super::parse_resource_uri("ferricheck://agent-runs/not-a-uuid/transcript").is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://incidents/{id}/extra")).is_err());
    assert!(super::parse_resource_uri("ferricheck://incidents/not-a-uuid").is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/../secret")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/a/b.png")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/%2e%2e")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/%2e%2e%2fsecret")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/a%2fb.png")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/a%5cb.png")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/foo%00.png")).is_err());
    assert!(super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/bad%ZZ.png")).is_err());
    assert!(super::parse_resource_uri("ferricheck://runs/not-a-uuid/context").is_err());
    assert!(super::parse_resource_uri("https://example.com/foo").is_err());

    // All 6 templates are advertised.
    let templates = super::resource_templates();
    let uris: Vec<&str> = templates.iter().map(|t| t.uri_template.as_str()).collect();
    assert_eq!(
      uris,
      vec![
        "ferricheck://runs/{run_id}/context",
        "ferricheck://runs/{run_id}/network",
        "ferricheck://runs/{run_id}/artifacts/{name}",
        "ferricheck://sessions/{session_id}/evidence",
        "ferricheck://agent-runs/{run_id}/transcript",
        "ferricheck://incidents/{incident_id}",
      ]
    );

    // RFC 3986 percent-decoding keeps `+` literal and decodes `%20` to space;
    // path-segment encoding turns spaces into `%20` (never `+`).
    assert_eq!(
      super::parse_resource_uri(&format!("ferricheck://runs/{id}/artifacts/step%201+fail.png")).unwrap(),
      super::McpResource::RunArtifact {
        run_id: id.to_owned(),
        name: "step 1+fail.png".to_owned(),
      }
    );
    assert_eq!(
      super::percent_encode_path_segment("step 1+fail.png"),
      "step%201%2Bfail.png"
    );
    assert_eq!(super::percent_encode_path_segment("trace.zip"), "trace.zip");
  }

  #[test]
  fn get_run_screenshot_rejects_non_image_mime_types() {
    let run_id = "01950000-0000-7000-8000-000000000001";
    assert_eq!(
      super::tools::ensure_image_mime("failure.png", run_id, "failure.png", "image/png").unwrap(),
      "image/png"
    );
    assert_eq!(
      super::tools::ensure_image_mime("shot.webp", run_id, "shot.webp", "image/webp").unwrap(),
      "image/webp"
    );
    for (name, mime) in [("trace.zip", "application/zip"), ("video.webm", "video/webm")] {
      let err = super::tools::ensure_image_mime(name, run_id, name, mime).unwrap_err();
      assert_eq!(err.code, "invalid");
      assert!(err.message.contains("not an image"), "{}", err.message);
    }
  }

  #[tokio::test]
  async fn fetch_bytes_enforces_16_mib_cap() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderValue, Request, header};
    use axum::response::Response;
    use axum::routing::get;

    let app = Router::new()
      .route(
        "/too-big-header",
        get(|| async {
          Response::builder()
            .header(header::CONTENT_TYPE, "image/png")
            .header(
              header::CONTENT_LENGTH,
              HeaderValue::from(super::client::MAX_ARTIFACT_BYTES + 1),
            )
            .body(Body::empty())
            .unwrap()
        }),
      )
      .route(
        "/too-big-stream",
        get(|| async {
          let chunk = bytes::Bytes::from(vec![0u8; 1024 * 1024]);
          let stream = futures::stream::iter(std::iter::repeat_n(chunk, 17).map(Ok::<_, std::io::Error>));
          Response::builder()
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(Body::from_stream(stream))
            .unwrap()
        }),
      )
      .route(
        "/ok",
        get(|| async {
          Response::builder()
            .header(header::CONTENT_TYPE, "image/png; charset=binary")
            .body(Body::from(vec![1u8, 2, 3]))
            .unwrap()
        }),
      );
    let mcp = Mcp {
      api: app,
      base: std::sync::Arc::from("https://example.com"),
      tool_router: super::TOOL_ROUTER.clone(),
    };
    let (parts, ()) = Request::builder()
      .header(header::AUTHORIZATION, "Bearer fck_test")
      .body(())
      .unwrap()
      .into_parts();

    let (bytes, mime) = mcp.fetch_bytes(&parts, "/ok").await.unwrap();
    assert_eq!(bytes, vec![1, 2, 3]);
    assert_eq!(mime, "image/png");

    let err = mcp.fetch_bytes(&parts, "/too-big-header").await.unwrap_err();
    assert_eq!(err.code, "invalid");
    assert!(err.message.contains("16 MiB"), "{}", err.message);

    let err = mcp.fetch_bytes(&parts, "/too-big-stream").await.unwrap_err();
    assert_eq!(err.code, "invalid");
    assert!(err.message.contains("16 MiB"), "{}", err.message);
  }

  #[test]
  fn prompts_list_and_render() {
    let listed = super::prompts();
    let names: Vec<&str> = listed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
      names,
      vec![
        "triage-incident",
        "author-browser-check",
        "draft-postmortem",
        "heal-flaky-suite",
        "audit-webmcp-site",
      ]
    );

    let triage = super::render_prompt(
      "triage-incident",
      Some(
        serde_json::json!({ "incident_id": "INC-42", "project": "web" })
          .as_object()
          .unwrap(),
      ),
    )
    .unwrap();
    assert_eq!(triage.messages.len(), 1);
    let rendered = serde_json::to_string(&triage).unwrap();
    assert!(rendered.contains("INC-42"));
    assert!(rendered.contains("get_run_context"));
    assert!(rendered.contains("get_run_network"));
    assert!(rendered.contains("get_run_screenshot"));

    assert!(super::render_prompt("author-browser-check", None).is_err());
    let author = super::render_prompt(
      "author-browser-check",
      Some(
        serde_json::json!({ "url": "https://example.com", "goal": "verify checkout" })
          .as_object()
          .unwrap(),
      ),
    )
    .unwrap();
    assert!(serde_json::to_string(&author).unwrap().contains("test_check"));

    let pm = super::render_prompt(
      "draft-postmortem",
      Some(serde_json::json!({ "incident_id": "inc-1" }).as_object().unwrap()),
    )
    .unwrap();
    assert!(serde_json::to_string(&pm).unwrap().contains("write_postmortem"));

    let heal = super::render_prompt(
      "heal-flaky-suite",
      Some(
        serde_json::json!({ "suite_run_id": "sr-1", "project": "web" })
          .as_object()
          .unwrap(),
      ),
    )
    .unwrap();
    let heal_text = serde_json::to_string(&heal).unwrap();
    assert!(heal_text.contains("heal-hints"));
    assert!(heal_text.contains("session_snapshot"));
    assert!(heal_text.contains("session_run_script"));

    assert!(super::render_prompt("audit-webmcp-site", None).is_err());
    let audit = super::render_prompt(
      "audit-webmcp-site",
      Some(
        serde_json::json!({ "url": "https://shop.example.com" })
          .as_object()
          .unwrap(),
      ),
    )
    .unwrap();
    let audit_text = serde_json::to_string(&audit).unwrap();
    assert!(audit_text.contains("session_webmcp_tools"));
    assert!(audit_text.contains("webmcp"));

    assert!(super::render_prompt("does-not-exist", None).is_err());
  }

  #[test]
  fn new_root_cause_and_session_evidence_tools_have_expected_scopes() {
    let reader = Scopes::of(&[Scope::ChecksRead]);
    for name in [
      "get_run_context",
      "get_run_network",
      "get_run_screenshot",
      "get_session_evidence",
      "export_session",
    ] {
      assert!(tool_allowed(name, reader), "{name} should be allowed for checks:read");
    }
    assert!(tool_allowed("get_session_evidence", Scopes::of(&[Scope::SessionsRun])));
    assert!(tool_allowed("control_session", Scopes::of(&[Scope::SessionsRun])));
    assert!(!tool_allowed("control_session", reader));
    assert!(!tool_allowed("get_run_context", Scopes::of(&[Scope::IncidentsWrite])));
  }

  #[test]
  fn slo_change_event_and_bot_auth_tools_have_expected_scopes_and_toolsets() {
    let reader = Scopes::of(&[Scope::ChecksRead]);
    let writer = Scopes::of(&[Scope::ChecksWrite]);
    let admin = Scopes::of(&[Scope::Admin]);

    for name in ["list_slos", "get_slo", "list_change_events", "list_bot_auth_keys"] {
      assert!(tool_allowed(name, reader), "{name} should be allowed for checks:read");
      assert!(!tool_allowed(name, Scopes::of(&[Scope::IncidentsRead])));
    }
    for name in ["create_slo", "delete_slo", "create_change_event", "delete_change_event"] {
      assert!(tool_allowed(name, writer), "{name} should be allowed for checks:write");
      assert!(
        !tool_allowed(name, reader),
        "{name} must not be allowed for checks:read"
      );
    }
    for name in ["rotate_bot_auth_key", "revoke_bot_auth_key"] {
      assert!(tool_allowed(name, admin), "{name} should be allowed for admin");
      assert!(!tool_allowed(name, writer), "{name} must require admin scope");
    }

    assert_eq!(super::toolset_of("list_slos"), Some("slos"));
    assert_eq!(super::toolset_of("create_change_event"), Some("change_events"));
    assert_eq!(super::toolset_of("list_bot_auth_keys"), Some("bot_auth"));
    assert_eq!(
      super::parse_toolsets("slos,change-events,bot-auth").unwrap(),
      vec!["bot_auth", "change_events", "slos"]
    );
  }

  #[test]
  fn build_session_command_maps_actions_and_validates() {
    let base = |action: &str| super::ControlSession {
      project: "web".to_owned(),
      id: "01950000-0000-7000-8000-000000000001".to_owned(),
      action: action.to_owned(),
      url: None,
      page: None,
      device: None,
      viewport: None,
      color_scheme: None,
      locale: None,
      timezone: None,
      geolocation: None,
      clear_geolocation: None,
      user_agent: None,
    };

    assert!(super::tools::build_session_command(&base("navigate")).is_err());
    let mut nav = base("navigate");
    nav.url = Some("https://example.com".to_owned());
    assert_eq!(
      super::tools::build_session_command(&nav).unwrap(),
      serde_json::json!({ "type": "navigate", "url": "https://example.com" })
    );

    assert_eq!(
      super::tools::build_session_command(&base("go_back")).unwrap(),
      serde_json::json!({ "type": "go_back" })
    );
    assert_eq!(
      super::tools::build_session_command(&base("new_tab")).unwrap(),
      serde_json::json!({ "type": "new_tab" })
    );
    assert!(super::tools::build_session_command(&base("select_page")).is_err());
    assert!(super::tools::build_session_command(&base("close_tab")).is_err());
    let mut close = base("close_tab");
    close.page = Some("target-2".to_owned());
    assert_eq!(
      super::tools::build_session_command(&close).unwrap(),
      serde_json::json!({ "type": "close_page", "page": "target-2" })
    );
    let mut emu = base("set_emulation");
    emu.device = Some("iPhone 15".to_owned());
    emu.color_scheme = Some("dark".to_owned());
    emu.clear_geolocation = Some(true);
    emu.user_agent = Some("Custom/1.0".to_owned());
    assert_eq!(
      super::tools::build_session_command(&emu).unwrap(),
      serde_json::json!({
        "type": "set_emulation",
        "device": "iPhone 15",
        "colorScheme": "dark",
        "clearGeolocation": true,
        "userAgent": "Custom/1.0",
      })
    );
    assert!(super::tools::build_session_command(&base("bogus")).is_err());
  }

  #[test]
  fn browser_and_control_plane_tools_have_expected_scopes_and_toolsets() {
    let sessions = Scopes::of(&[Scope::SessionsRun]);
    let reader = Scopes::of(&[Scope::ChecksRead]);
    let writer = Scopes::of(&[Scope::ChecksWrite]);
    let incidents = Scopes::of(&[Scope::IncidentsWrite]);

    let browser_tools = [
      "session_snapshot",
      "session_run_script",
      "session_screenshot",
      "session_search_page",
      "session_diagnostics",
      "session_webmcp_tools",
      "session_webmcp_call",
      "session_run_bdd",
      "session_extract",
    ];
    for name in browser_tools {
      assert_eq!(super::toolset_of(name), Some("browser"), "{name}");
      assert!(tool_allowed(name, sessions), "{name} should require sessions:run");
      assert!(
        !tool_allowed(name, reader),
        "{name} must not be allowed for checks:read"
      );
      assert!(
        !tool_allowed(name, writer),
        "{name} must not be allowed for checks:write"
      );
      assert_eq!(
        super::tool_route(name),
        Some((
          &http::Method::POST,
          "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp"
        )),
        "{name}"
      );
    }

    assert!(tool_allowed("list_agent_runs", reader));
    assert!(!tool_allowed("list_agent_runs", Scopes::of(&[Scope::IncidentsRead])));
    for name in ["cancel_agent_run", "reject_agent_action", "delete_check"] {
      assert!(tool_allowed(name, writer), "{name} should be allowed for checks:write");
      assert!(
        !tool_allowed(name, reader),
        "{name} must not be allowed for checks:read"
      );
    }
    assert!(tool_allowed("start_incident_agent", incidents));
    assert!(!tool_allowed("start_incident_agent", reader));
    for name in [
      "create_browser_profile",
      "take_session_control",
      "release_session_control",
      "answer_session_human_request",
    ] {
      assert!(tool_allowed(name, sessions), "{name} should require sessions:run");
      assert!(
        !tool_allowed(name, reader),
        "{name} must not be allowed for checks:read"
      );
    }
  }

  #[test]
  fn session_bdd_and_extract_helpers_validate_inputs() {
    let valid_bdd = super::SessionRunBdd {
      project: "web".to_owned(),
      session_id: "01950000-0000-7000-8000-000000000001".to_owned(),
      feature: Some("Feature: Home\n  Scenario: Title\n    Then title is \"Example\"".to_owned()),
      features: None,
      steps: Some(vec!["steps/**/*.ts".to_owned()]),
      tags: Some("@smoke".to_owned()),
      grep: None,
      dry_run: Some(true),
      fail_fast: None,
      strict: Some(true),
      step_timeout_ms: Some(5000),
      world_parameters: Some(serde_json::json!({ "env": "staging" })),
    };
    let built = super::tools::build_session_bdd_args(&valid_bdd).unwrap();
    assert!(built["gherkin"].as_str().unwrap().contains("Feature: Home"));
    assert_eq!(built["steps"], serde_json::json!(["steps/**/*.ts"]));
    assert_eq!(built["step_timeout"], 5000);
    assert_eq!(built["dry_run"], true);

    let both_bdd = super::SessionRunBdd {
      features: Some(vec!["features/*.feature".to_owned()]),
      ..valid_bdd
    };
    assert!(super::tools::build_session_bdd_args(&both_bdd).is_err());

    let empty_bdd = super::SessionRunBdd {
      project: "web".to_owned(),
      session_id: "01950000-0000-7000-8000-000000000001".to_owned(),
      feature: None,
      features: None,
      steps: None,
      tags: None,
      grep: None,
      dry_run: None,
      fail_fast: None,
      strict: None,
      step_timeout_ms: None,
      world_parameters: None,
    };
    assert!(super::tools::build_session_bdd_args(&empty_bdd).is_err());

    let valid_schema = serde_json::json!({
      "type": "object",
      "required": ["title", "price"],
      "properties": {
        "title": { "type": "string" },
        "price": { "type": "number" },
      },
    });
    assert!(super::tools::validate_extraction_schema(&valid_schema).is_ok());
    assert!(super::tools::validate_extraction_schema(&serde_json::json!("not-an-object")).is_err());
    assert!(super::tools::validate_extraction_schema(&serde_json::json!({ "type": 123 })).is_err());
  }

  fn mock_session_mcp_router(init_count: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> axum::Router {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::Response;
    use axum::routing::post;

    let call_count = Arc::new(AtomicUsize::new(0));
    Router::new().route(
      "/api/v1/orgs/acme/projects/web/sessions/{id}/mcp",
      post(move |headers: HeaderMap, body: String| {
        let init_count = init_count.clone();
        let call_count = call_count.clone();
        async move {
          let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
          match payload["method"].as_str().unwrap_or_default() {
            "initialize" => {
              let n = init_count.fetch_add(1, Ordering::SeqCst) + 1;
              Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-session-id", format!("sess-{n}"))
                .body(Body::from(
                  serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 0,
                    "result": { "protocolVersion": "2025-06-18", "capabilities": {} },
                  })
                  .to_string(),
                ))
                .unwrap()
            },
            "notifications/initialized" => Response::builder()
              .status(StatusCode::ACCEPTED)
              .body(Body::empty())
              .unwrap(),
            "tools/call" => mock_session_tool_response(&headers, &payload, &call_count),
            _ => Response::builder()
              .status(StatusCode::BAD_REQUEST)
              .body(Body::empty())
              .unwrap(),
          }
        }
      }),
    )
  }

  fn mock_session_tool_response(
    headers: &axum::http::HeaderMap,
    payload: &serde_json::Value,
    call_count: &std::sync::atomic::AtomicUsize,
  ) -> axum::response::Response {
    use std::sync::atomic::Ordering;

    use axum::body::Body;
    use axum::http::{StatusCode, header};
    use axum::response::Response;

    let n = call_count.fetch_add(1, Ordering::SeqCst) + 1;
    let sid = headers
      .get("mcp-session-id")
      .and_then(|v| v.to_str().ok())
      .unwrap_or_default();
    if n == 2 && sid == "sess-1" {
      return Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
          serde_json::json!({ "error": { "message": "Session not found" } }).to_string(),
        ))
        .unwrap();
    }
    let tool_name = payload["params"]["name"].as_str().unwrap_or_default();
    if tool_name == "screenshot" {
      let sse = format!(
        "event: message\ndata: {}\n\n",
        serde_json::json!({
          "jsonrpc": "2.0",
          "id": 1,
          "result": {
            "content": [
              { "type": "text", "text": "Captured viewport" },
              { "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" },
            ],
            "isError": false,
          },
        })
      );
      return Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(sse))
        .unwrap();
    }
    Response::builder()
      .status(StatusCode::OK)
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(
        serde_json::json!({
          "jsonrpc": "2.0",
          "id": 1,
          "result": {
            "content": [{ "type": "text", "text": format!("ok:{tool_name}:{sid}") }],
            "structuredContent": { "tool": tool_name, "session": sid },
            "isError": false,
          },
        })
        .to_string(),
      ))
      .unwrap()
  }

  #[tokio::test]
  async fn call_session_mcp_performs_handshake_handles_sse_and_retries_forgotten_session() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::{Request, header};

    let session_id = uuid::Uuid::now_v7().to_string();
    let init_count = Arc::new(AtomicUsize::new(0));
    let mcp = Mcp {
      api: mock_session_mcp_router(init_count.clone()),
      base: Arc::from("https://example.com"),
      tool_router: super::TOOL_ROUTER.clone(),
    };
    let (parts, ()) = Request::builder()
      .header(header::AUTHORIZATION, "Bearer fck_test")
      .body(())
      .unwrap()
      .into_parts();

    let first = mcp
      .call_session_mcp(
        &parts,
        "/api/v1/orgs/acme/projects/web",
        &session_id,
        "snapshot",
        serde_json::json!({ "format": "aria" }),
      )
      .await
      .unwrap();
    assert_eq!(first.text, "ok:snapshot:sess-1");
    assert_eq!(init_count.load(Ordering::SeqCst), 1);

    let second = mcp
      .call_session_mcp(
        &parts,
        "/api/v1/orgs/acme/projects/web",
        &session_id,
        "screenshot",
        serde_json::json!({ "full_page": true }),
      )
      .await
      .unwrap();
    assert_eq!(second.text, "Captured viewport");
    assert_eq!(second.images, vec![("image/png".to_owned(), "iVBORw0KGgo=".to_owned())]);
    assert_eq!(init_count.load(Ordering::SeqCst), 2);

    // Different caller credential on the same session path must get its own
    // isolated cache entry and perform its own initialize handshake.
    let (other_parts, ()) = Request::builder()
      .header(header::AUTHORIZATION, "Bearer fck_other_caller")
      .body(())
      .unwrap()
      .into_parts();
    assert_ne!(
      super::client::session_cache_key(&parts, "/api/v1/orgs/acme/projects/web/sessions/1/mcp"),
      super::client::session_cache_key(&other_parts, "/api/v1/orgs/acme/projects/web/sessions/1/mcp")
    );
    let other = mcp
      .call_session_mcp(
        &other_parts,
        "/api/v1/orgs/acme/projects/web",
        &session_id,
        "snapshot",
        serde_json::json!({ "format": "aria" }),
      )
      .await
      .unwrap();
    assert_eq!(other.text, "ok:snapshot:sess-3");
    assert_eq!(init_count.load(Ordering::SeqCst), 3);

    // Forgotten-session retry must NEVER trigger on 401/403, 200 JSON-RPC tool
    // errors mentioning "session", or Ferricheck API errors carrying error.code.
    assert!(super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::NOT_FOUND,
      &serde_json::json!({ "error": { "message": "Session not found" } })
    ));
    assert!(super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::BAD_REQUEST,
      &serde_json::json!({ "error": { "message": "Unknown session id" } })
    ));
    assert!(!super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::NOT_FOUND,
      &serde_json::json!({ "error": { "code": "not_found", "message": "session not found" } })
    ));
    assert!(!super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::FORBIDDEN,
      &serde_json::json!({ "error": { "message": "session forbidden" } })
    ));
    assert!(!super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::UNAUTHORIZED,
      &serde_json::json!({ "error": { "message": "session unauthorized" } })
    ));
    assert!(!super::client::is_forgotten_mcp_session(
      axum::http::StatusCode::OK,
      &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "error": { "message": "page session storage error" } })
    ));
  }
}
