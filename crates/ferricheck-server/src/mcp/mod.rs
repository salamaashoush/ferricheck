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
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{CallToolResponse, ContentBlock, Implementation, JsonObject, ServerCapabilities, ServerConfig, Tool};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{Value, json};

use self::client::{Failure, WARNINGS, for_version, plain, tool_allowed};
pub use self::client::{offered_scopes, tool_route};
pub use self::params::*;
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

  /// Only the tools the key's scopes let it call; without a key, none.
  async fn list_tools(
    &self,
    _request: Option<rmcp::model::PaginatedRequestParams>,
    context: rmcp::service::RequestContext<rmcp::RoleServer>,
  ) -> Result<rmcp::model::ListToolsResult, ErrorData> {
    let (scopes, scope) = match context.extensions.get::<http::request::Parts>() {
      Some(parts) => (self.scopes(parts).await, endpoint(parts).0),
      None => (None, McpScope::default()),
    };
    let base: &[Tool] = match (&scope.org, &scope.project) {
      (_, Some(_)) => &TOOLS_PROJECT,
      (Some(_), None) => &TOOLS_ORG,
      (None, None) => &TOOLS_ROOT,
    };
    let tools = base
      .iter()
      .filter(|tool| scopes.is_some_and(|scopes| tool_allowed(&tool.name, scopes)))
      .cloned()
      .collect();
    Ok(rmcp::model::ListToolsResult::with_all_items(tools))
  }

  fn get_info(&self) -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
      .with_server_info(Implementation::new("ferricheck", env!("CARGO_PKG_VERSION")))
      .with_instructions(INSTRUCTIONS)
  }
}

pub const INSTRUCTIONS: &str = "ferricheck runs synthetic checks against websites and APIs, and test suites on \
  its workers. First five minutes: list_organizations and list_projects for the slugs; write a check, try it with test_check and \
  wait_for_job, then create_check; run specs you wrote with run_suite_files (the files inline) and \
  wait_for_suite_run; read what failed with list_failing_tests, or get_run and diagnose_run for a check; fix and \
  run again; ship with deploy, dry_run first. With a shell, `ferricheck login` then `ferricheck run` runs a \
  suite from its directory, node_modules included. list_checks shows what \
  is failing; get_check and get_run give detail, list_runs pages through a project's or a check's runs, \
  get_check_history through a check's hours, and diagnose_run explains a failed run. Everything a project \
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
  ids from list_locations with its project, try the definition with test_check and wait_for_job, then \
  create_check; change one with update_check. Checks read {{NAME}} and process.env.NAME from variables, plain or secret (list_variables, \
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
  project.";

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

  /// An agent connected the usual way is offered every scope a tool needs,
  /// so no tool is out of its reach for want of being asked for.
  #[test]
  fn every_tool_needs_only_a_scope_the_endpoint_offers() {
    let offered = super::offered_scopes();
    for tool in Mcp::tool_router().list_all() {
      let (_, method, path) = TOOL_ROUTES
        .iter()
        .find(|(name, _, _)| *name == tool.name)
        .unwrap_or_else(|| panic!("{} has no route", tool.name));
      if let Some(super::Need::Scope(scope)) = crate::scopes::for_route(method, path) {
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
    assert!(!offered.contains(&Scope::Admin), "no tool needs admin");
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
}
