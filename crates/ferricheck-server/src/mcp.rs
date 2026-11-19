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

use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use http::{HeaderValue, Method, Request, header};
use http_body_util::BodyExt;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
  CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject, ProtocolVersion, Resource,
  ServerCapabilities, ServerConfig, Tool,
};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_router};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;
use tower::ServiceExt;

use crate::api::wait::MAX_WAIT_SECONDS;
use crate::auth::McpEndpoint;
use crate::resource::McpScope;
use crate::scopes::{Need, Scope, Scopes};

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
struct NamedOrg(Option<String>);

const ORG_ARGUMENT: &str = "The organization, by slug, from `list_organizations`; needed when the \
  connection reaches more than one.";

/// The tools that take a `project`, which a project's endpoint fills in.
static TAKE_PROJECT: LazyLock<Vec<String>> = LazyLock::new(|| {
  Mcp::tool_router()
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
fn endpoint(parts: &http::request::Parts) -> McpEndpoint {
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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListRuns {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Only this check's runs, by id.
  pub check_id: Option<String>,
  /// `passed`, `degraded`, `failed`, `error`, or `failures` for the last two.
  pub status: Option<String>,
  /// Only runs that passed on a retry after a failed attempt.
  pub flaky: Option<bool>,
  /// Only runs from this location, by id from `list_locations`.
  pub location_id: Option<String>,
  /// How many, newest first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the runs before it.
  pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheckHistory {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The check, by id.
  pub check_id: String,
  /// Only runs from this location, by id from `list_locations`.
  pub location_id: Option<String>,
  /// How many hours, newest first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the hours before it;
  /// when left out, the hours from where every run is no longer kept.
  pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListChecks {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `passing`, `degraded`, `failing`, `pending` or `paused`.
  pub status: Option<String>,
  /// Matches check names and tags.
  pub q: Option<String>,
  /// How many, worst first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the checks after it.
  pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Id {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InProject {
  /// The project, by slug, from `list_projects`.
  pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the check is not run twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateSession {
  /// `cdp` for a Chrome `DevTools` Protocol endpoint (Playwright's
  /// `connectOverCDP`, `ferridriver test --connect`, any CDP client), or
  /// `mcp` for ferridriver's MCP tools driving the browser.
  pub kind: String,
  /// `chromium` (the default), `firefox` or `webkit`. Only Chromium serves
  /// the `DevTools` Protocol, so Firefox and `WebKit` take `kind` `mcp`.
  pub browser: Option<String>,
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Where the browser runs: a location id from `list_locations`.
  pub location_id: String,
  /// The page the browser opens on.
  pub url: Option<String>,
  /// What it is for, shown to people on the sessions page.
  pub name: Option<String>,
  /// How long it may go unused before it ends, in seconds.
  pub idle_seconds: Option<u32>,
  /// The most it may run, in seconds, up to the plan's limit.
  pub max_seconds: Option<u32>,
  /// How long to wait for a runner with room and for the browser to be
  /// ready (default 30 seconds).
  pub timeout_seconds: Option<u32>,
  /// One of the project's tunnels, from `list_tunnels`, for the browser
  /// to reach hosts on the tunnel's network, such as an app behind a
  /// firewall.
  pub tunnel_id: Option<String>,
  /// Your own key=value labels to find the session by later, such as
  /// `{"task": "checkout-research"}`.
  #[serde(default)]
  pub labels: std::collections::BTreeMap<String, String>,
  /// One of the project's storage states, from `list_browser_files`, for
  /// the browser to start signed in.
  pub browser_file: Option<String>,
  /// A browser profile, from `list_browser_profiles`, to start from and
  /// write back when the session ends, so your next session starts signed
  /// in as this one ended; made when the project has none of that name.
  /// One session writes a profile at a time.
  pub profile: Option<String>,
  /// Start from the profile and write nothing back, so it can be used
  /// while another session writes it.
  pub profile_read_only: Option<bool>,
  /// A proxy every connection of the browser leaves through,
  /// `http://host:port` or `socks5://host:port`.
  pub proxy: Option<String>,
  /// The name of the project's secret variable holding the proxy's
  /// `user:password`, from `list_variables`.
  pub proxy_credentials: Option<String>,
  /// Keep a replay of what the browser showed and logged (default true).
  pub record: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateShareLink {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `run`, `suite_run`, `incident`, or `session` for an ended session's
  /// recording.
  pub kind: String,
  /// The run's, suite run's, incident's or session's id.
  pub object_id: String,
  /// Days the link opens, within the plan's longest (default 7).
  pub expires_in_days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProfileByName {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The profile's name, from `list_browser_profiles`.
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSessions {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `live` (waiting for a runner, starting or live), `ended` or `failed`;
  /// omit for all.
  pub status: Option<String>,
  /// Only sessions carrying this label, `key=value`.
  pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConnectSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// How long the URL lets a client connect, in seconds (30 to 3600);
  /// never past the session's own end.
  pub ttl_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExtendSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// Seconds to add to its time limit, within the plan's longest session.
  pub seconds: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RequestHuman {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// What the person is to do, such as "Sign in with the code sent to the
  /// on-call phone, then press Done".
  pub instructions: Option<String>,
  /// A request made earlier that is still pending, to keep waiting for it
  /// rather than asking again.
  pub request_id: Option<String>,
  /// How long to wait for the answer (default 300 seconds, at most 900);
  /// still pending then, call again with `request_id`.
  pub timeout_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListOrgIncidents {
  /// Only these projects', by slug from `list_projects`; omit for every
  /// project the credentials reach.
  #[serde(default)]
  pub projects: Vec<String>,
  /// `open`, `acknowledged` or `resolved`; omit for all.
  pub status: Option<String>,
  /// Words in the title, the check's name or the cause, or a number such
  /// as INC-42.
  pub search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateOverride {
  /// The schedule, by its name or id from `who_is_on_call`.
  pub schedule: String,
  /// Who goes on call: someone in the schedule's rotations, by name.
  pub member: String,
  /// RFC 3339.
  pub starts_at: String,
  /// RFC 3339; after `starts_at`.
  pub ends_at: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDeliveries {
  /// Only these projects' deliveries, by slug from `list_projects`; omit
  /// for every project the credentials reach and alerts about none.
  #[serde(default)]
  pub projects: Vec<String>,
  /// Any of `queued`, `retrying`, `delivered`, `failed`, `not_sent`; omit
  /// for all.
  #[serde(default)]
  pub status: Vec<String>,
  /// Only this channel's, by its id from `list_channels`.
  pub channel: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RouteFields {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// A channel's name or id to send to; give this or `policy`.
  pub channel: Option<String>,
  /// An escalation policy's name or id to start; give this or `channel`.
  pub policy: Option<String>,
  /// One of the project's checks; not beside `tags`.
  pub check_id: Option<String>,
  /// Only the project's checks carrying any of these. With neither this nor
  /// `check_id`, the route covers every check in the project.
  #[serde(default)]
  pub tags: Vec<String>,
  /// Only incidents of these severities (`critical`, `major`, `minor`);
  /// every one when omitted.
  pub severities: Option<Vec<String>>,
  /// `infrastructure` for alerts about the project's tunnels, sent to a
  /// channel; incidents when omitted.
  pub subject: Option<String>,
  /// Any of `opened`, `acknowledged`, `resolved`; `opened` and `resolved`
  /// when omitted.
  pub events: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateRoute {
  /// The route's id, from `list_alert_routes`.
  pub id: String,
  #[serde(flatten)]
  pub route: RouteFields,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WindowFields {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub name: String,
  /// RFC 3339; the first occurrence.
  pub starts_at: String,
  pub ends_at: String,
  /// The project's checks it covers. With neither these nor `tags`, the
  /// window covers every check in the project.
  #[serde(default)]
  pub check_ids: Vec<String>,
  #[serde(default)]
  pub tags: Vec<String>,
  /// `none`, `daily` or `weekly`.
  pub recurrence: Option<String>,
  /// IANA name the window repeats in; UTC when omitted.
  pub timezone: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateWindow {
  /// The window's id, from `list_maintenance_windows`.
  pub id: String,
  #[serde(flatten)]
  pub window: WindowFields,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListIncidents {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `open`, `acknowledged` or `resolved`; omit for all.
  pub status: Option<String>,
  /// Words in the title, the check's name or the cause, or a number such
  /// as INC-42.
  pub search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpenIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// What is wrong, in a line.
  pub title: String,
  /// The project's check it concerns, from `list_checks`; its failures
  /// then join this incident.
  pub check_id: Option<String>,
  /// `critical`, `major` or `minor`; the check's, or major, when omitted.
  pub severity: Option<String>,
  /// Who owns it: the user id of someone who reaches the project.
  pub assignee_id: Option<String>,
  /// What is known so far, the first entry on the timeline.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  pub title: Option<String>,
  /// `critical`, `major` or `minor`.
  pub severity: Option<String>,
  /// Who owns it: the user id of someone who reaches the project.
  pub assignee_id: Option<String>,
  /// Leave it without an owner.
  #[serde(default)]
  pub unassign: bool,
  /// Attach it to this open incident (its id, from `list_incidents`, in
  /// any project): it stops paging and is told and written up as part of
  /// that one.
  pub parent_id: Option<String>,
  /// Detach it from the incident it is attached to.
  #[serde(default)]
  pub detach: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatusPageRef {
  /// The page's address (`acme-status` for /status/acme-status) or id, from
  /// `list_status_pages`.
  pub page: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComponentImpact {
  /// The component's name on the page, from `get_status_page`.
  pub component: String,
  /// `degraded`, `partial_outage` or `major_outage`.
  pub impact: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PublishIncident {
  /// The incident's project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// The status page's address or id, from `list_status_pages`.
  pub page: String,
  /// What readers see as the report's title; the incident's when omitted.
  /// Write it for customers, not for the team.
  pub title: Option<String>,
  /// `investigating`, `identified`, `monitoring` or `resolved`.
  pub state: String,
  /// The first update, in plain words for customers.
  pub message: String,
  /// The components affected and how.
  #[serde(default)]
  pub components: Vec<ComponentImpact>,
  /// Tell the page's subscribers; true unless false.
  pub notify: Option<bool>,
  /// Save it unpublished, for a person to review and publish.
  #[serde(default)]
  pub draft: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PostStatusUpdate {
  /// The status page's address or id.
  pub page: String,
  /// The report's id, from `get_status_page` or an incident's `reports`.
  pub report: String,
  /// `investigating`, `identified`, `monitoring` or `resolved`.
  pub state: String,
  /// What readers should know now, in plain words for customers.
  pub message: String,
  /// The components affected now and how; omit to leave them as they are.
  pub components: Option<Vec<ComponentImpact>>,
  /// Tell the page's subscribers; true unless false.
  pub notify: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WritePostmortem {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// The whole document, in Markdown: summary, impact, root cause,
  /// resolution, what went well, what we change.
  pub body: String,
  /// `draft`, `in_review` or `completed`.
  pub state: String,
  /// A short text for customers, published on the incident's status
  /// reports by a person in the app; omit to keep what is there.
  pub public_body: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFollowUps {
  /// Only these projects', by slug from `list_projects`; omit for all.
  #[serde(default)]
  pub projects: Vec<String>,
  /// `open`, `done` or `wont_do`; omit for all.
  pub state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddFollowUp {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// What the team will change.
  pub title: String,
  /// The user id of someone who reaches the project.
  pub owner_id: Option<String>,
  /// When it is due, as YYYY-MM-DD.
  pub due_on: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CommentOnIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// The update, for the team only; never shown on a status page.
  pub body: String,
}

/// The API's own schemas, so an agent sees the real shape of a check
/// instead of being pointed at `/api/docs`, which it cannot fetch.
static API_SCHEMAS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
  serde_json::to_value(crate::api::openapi())
    .ok()
    .and_then(|doc| doc["components"]["schemas"].as_object().cloned())
    .unwrap_or_default()
});

/// The named API schemas and every schema they reference, with references
/// rewritten to start with `prefix`.
fn definitions(mut pending: Vec<String>, prefix: &str, known: impl Fn(&str) -> bool) -> Map<String, Value> {
  let mut found = Map::new();
  while let Some(next) = pending.pop() {
    if found.contains_key(&next) || known(&next) {
      continue;
    }
    let Some(schema) = API_SCHEMAS.get(&next) else {
      continue;
    };
    let mut schema = schema.clone();
    retarget(&mut schema, prefix, &mut pending);
    found.insert(next, schema);
  }
  found
}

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
  let found = definitions(vec![name.to_owned()], &prefix, |next| {
    generator.definitions().contains_key(next)
  });
  generator.definitions_mut().extend(found);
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

/// An output schema: `shape`, an object schema that may reference API
/// schemas as `#/components/schemas/X`, with those carried along in `$defs`.
fn output_shape(mut shape: Value) -> Arc<JsonObject> {
  let mut pending = Vec::new();
  retarget(&mut shape, "#/$defs/", &mut pending);
  let defs = definitions(pending, "#/$defs/", |_| false);
  let mut root = shape.as_object().cloned().unwrap_or_default();
  // The specification requires an object at the root; a flattened API
  // type is an `allOf` without a `type` of its own.
  root.entry("type").or_insert_with(|| Value::String("object".to_owned()));
  if !defs.is_empty() {
    root.insert("$defs".to_owned(), Value::Object(defs));
  }
  Arc::new(root)
}

/// The output schema of a tool answering with the API schema `name`.
fn output(name: &str) -> Arc<JsonObject> {
  output_shape(API_SCHEMAS.get(name).cloned().unwrap_or_else(|| json!({})))
}

/// The output schema of a tool answering with a list of `name`, as
/// `{ "items": [...] }`: structured content is always an object.
fn output_items(name: &str) -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["items"],
    "properties": { "items": { "type": "array", "items": { "$ref": format!("#/components/schemas/{name}") } } },
  }))
}

fn status_page_detail() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["page", "components", "reports"],
    "properties": {
      "page": { "$ref": "#/components/schemas/StatusPage" },
      "components": { "type": "array", "items": { "$ref": "#/components/schemas/StatusComponent" } },
      "reports": { "type": "array", "items": { "$ref": "#/components/schemas/StatusReport" } },
    },
  }))
}

fn tunnel_detail() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["tunnel", "agents"],
    "properties": {
      "tunnel": { "$ref": "#/components/schemas/Tunnel" },
      "agents": { "type": "array", "items": { "$ref": "#/components/schemas/TunnelAgent" } },
    },
  }))
}

fn check_summaries() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["items"],
    "properties": { "items": { "type": "array", "items": {
      "type": "object",
      "required": ["id", "name", "kind", "status"],
      "properties": {
        "id": { "type": "string", "format": "uuid" },
        "name": { "type": "string" },
        "kind": { "type": "string" },
        "status": { "type": "string", "description": "`passing`, `degraded`, `failing`, `pending` or `paused`." },
        "uptime24h": { "type": ["number", "null"] },
        "openIncident": { "type": ["string", "null"], "format": "uuid" },
      },
    } },
    "nextCursor": { "type": ["string", "null"], "description": "Pass as cursor for the next page; null at the end." } },
  }))
}

fn check_overview() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["check", "stats24h", "recentRuns"],
    "properties": {
      "check": { "$ref": "#/components/schemas/Check" },
      "stats24h": { "$ref": "#/components/schemas/Aggregate" },
      "recentRuns": { "type": "array", "items": { "$ref": "#/components/schemas/RunSummary" } },
    },
  }))
}

fn muted() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["id", "mutedUntil"],
    "properties": {
      "id": { "type": "string" },
      "mutedUntil": { "type": ["string", "null"], "format": "date-time" },
    },
  }))
}

fn queued_test() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["jobId"],
    "properties": { "jobId": { "type": "string", "format": "uuid" } },
  }))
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
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `locations` come from `list_locations` with this project.
  pub check: CheckInputValue,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the check is not created twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Deploy {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The environment the checks run in, by name. A deploy manages the
  /// project's checks in that environment only.
  pub environment: Option<String>,
  /// The project's variables to set, by name.
  #[serde(default)]
  pub variables: std::collections::BTreeMap<String, String>,
  /// The project's secrets read from a store, by name: where in which
  /// store, `{ "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe#api_key" } }`.
  /// Never a secret's value.
  #[serde(default)]
  pub secrets: Map<String, Value>,
  /// Environments by name, each with the variables and secrets it sets
  /// over the project's: `{ "staging": { "variables": { "BASE_URL": "..." } } }`.
  #[serde(default)]
  pub environments: Map<String, Value>,
  /// Declared checks, each with a stable `key`.
  pub checks: Vec<DeployCheckValue>,
  /// Report the changes without making them.
  #[serde(default)]
  pub dry_run: bool,
  /// The token a deploy that deletes checks answers with. Pass it only
  /// once the user has approved the plan that came with it.
  pub confirmation: Option<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the deploy is not applied twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TestCheck {
  /// The definition to try: its `kind` and `config`.
  pub definition: CheckConfigValue,
  /// Where it runs: a location id from `list_locations`.
  pub location_id: String,
  /// The project, by slug, from `list_projects`; resolves `{{NAME}}`
  /// secrets and variables as that project's checks would.
  pub project: String,
  /// And as its checks in this environment would; from `list_environments`.
  pub environment_id: Option<String>,
  pub timeout_ms: Option<u32>,
  /// Values for `{{NAME}}` in this test only, by name, over any secret of
  /// the same name. Redacted from the result like secrets.
  #[serde(default)]
  pub env: std::collections::BTreeMap<String, String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the test is not queued twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// An environment of the check's project from `list_environments`; an
  /// empty string runs it with the project's values alone.
  pub environment_id: Option<String>,
  /// Replaces the check's own variable values.
  pub variables: Option<std::collections::BTreeMap<String, String>>,
  /// The `version` the edit starts from, as `get_check` returned it. If the
  /// check changed since, the update fails instead of overwriting the newer
  /// edit.
  pub version: Option<i32>,
  pub name: Option<String>,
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
  /// Labels a runner must carry, every one, to run the check (`gpu`,
  /// `region:eu`); runners carry what they advertise. An empty list lets
  /// any runner at its locations run it.
  pub runner_labels: Option<Vec<String>>,
  /// Keys of the check's `config` to set, shaped as `create_check` describes
  /// for its kind; `null` removes a key. The kind cannot change.
  pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListLocations {
  /// The project, by slug, from `list_projects`: only the locations it may
  /// pick for its checks, tests, suites and sessions. Without it, every
  /// location of the organization and the shared ones.
  pub project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListVariables {
  /// The project, by slug, from `list_projects`: what its checks read, its
  /// own, its environments' and the organization's. Without it, the
  /// organization's own and every project's.
  pub project: Option<String>,
  /// With `project`: one of its environments by name, from
  /// `list_environments`, to list only what checks in it read.
  pub environment: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetVariable {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  /// The value. For a secret, sealed and never shown again; leave out for
  /// one read from `store`.
  #[serde(default)]
  pub value: Option<String>,
  /// Seal it as a secret: redacted from every run, artifact and answer.
  /// The value still passes through this conversation, so when the
  /// organization keeps it in a secret store, name `store` and `reference`
  /// instead and the value never reaches the agent.
  #[serde(default)]
  pub secret: bool,
  /// A secret read from this store of the organization's when a run needs
  /// it, by name.
  pub store: Option<String>,
  /// Where in `store` the value is, such as `web/stripe#api_key`.
  pub reference: Option<String>,
  /// The project, by slug, from `list_projects`; leave out for a variable
  /// every project reads.
  pub project: Option<String>,
  /// With `project`: one of its environments from `list_environments`,
  /// whose checks read this value over the project's.
  pub environment_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateProject {
  /// What people call it.
  pub name: String,
  /// Made from the name when left out.
  pub slug: Option<String>,
  pub description: Option<String>,
  /// What everyone in the organization gets: `member` (the default),
  /// `viewer`, `admin` or `none`, which leaves it to the people added.
  pub default_access: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateEnvironment {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Such as `staging` or `production`.
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenameEnvironment {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The environment's id, from `list_environments`.
  pub id: String,
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteVariable {
  pub name: String,
  /// The project, by slug, from `list_projects`; leave out for one of the
  /// organization's own.
  pub project: Option<String>,
  /// With `project`: the environment it belongs to, from
  /// `list_environments`.
  pub environment_id: Option<String>,
  /// Accept that the checks reading it read a broader value of the name
  /// instead. Without it, a variable checks read is refused, with what they
  /// would read.
  #[serde(default)]
  pub fallback: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MuteCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// How long to stay quiet; omit to unmute.
  pub minutes: Option<u32>,
  /// Why, shown on the check while it is muted, e.g. a known flaky
  /// dependency and who is fixing it.
  pub reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResolveIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Added to the timeline.
  pub note: Option<String>,
  /// It was a false alarm: left out of incident counts and times.
  #[serde(default)]
  pub not_an_incident: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveChecks {
  /// The project the checks are in now, by slug, from `list_projects`.
  pub project: String,
  /// Check ids.
  pub checks: Vec<String>,
  /// The project they move to, by slug. Moving needs member in both.
  pub to: String,
  /// This project's environments by name, each to the target's it maps to,
  /// or null to run without one; unnamed ones map to the target's of the
  /// same name.
  #[serde(default)]
  pub environments: std::collections::BTreeMap<String, Option<String>>,
  /// The target's tunnel, by name, for the checks that go through one.
  pub tunnel: Option<String>,
  /// Answer what would happen, per check, without moving anything. Show
  /// the user the plan's warnings and refusals before moving for real.
  #[serde(default)]
  pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TriggerChecks {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  #[serde(default)]
  pub tags: Vec<String>,
  /// Check ids.
  #[serde(default)]
  pub checks: Vec<String>,
  /// Every check of the project.
  #[serde(default)]
  pub all: bool,
  /// Only from these locations, by slug.
  #[serde(default)]
  pub locations: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the batch is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartSuiteRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Runs the files and tests of this earlier suite run again. Without it,
  /// `manifest` and `listing` name what `ferricheck run` uploaded.
  pub rerun_of: Option<String>,
  /// With `rerun_of`: only the tests without a final pass there.
  #[serde(default)]
  pub only_failed: bool,
  /// The digest of an uploaded manifest of the suite's files.
  pub manifest: Option<String>,
  /// The digest of the uploaded blob holding ferridriver's listing.
  pub listing: Option<String>,
  /// `test` for specs, `bdd` for Cucumber features.
  pub mode: Option<String>,
  /// The suite's directory inside the manifest.
  pub workdir: Option<String>,
  /// One of the project's environments, by name.
  pub environment: Option<String>,
  /// The location, by slug.
  pub location: Option<String>,
  #[serde(default)]
  pub labels: Vec<String>,
  /// Stop once this many tests have failed.
  pub max_failures: Option<u32>,
  /// Retries per test.
  pub retries: Option<u32>,
  /// ferridriver workers per unit.
  pub workers: Option<u16>,
  /// Secrets and variables the suite reads, by name.
  #[serde(default)]
  pub env: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SuiteFile {
  /// Relative to the suite's root, `/`-separated: `tests/checkout.spec.ts`,
  /// `ferridriver.config.ts`, `features/steps.ts`.
  pub path: String,
  /// The file's text.
  pub content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunSuiteFiles {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Every file the suite needs: its specs or features, its ferridriver
  /// config, and the fixtures and helpers they import, at most 200 files of
  /// 512 KiB and 4 MiB in all. Packages from `node_modules` are not
  /// shipped; import only what ferridriver serves (`@ferridriver/test`,
  /// `@playwright/test`, `@cucumber/cucumber`) and Node's own modules.
  pub files: Vec<SuiteFile>,
  /// `test` for JS/TS specs (the default), `bdd` for Cucumber features.
  pub mode: Option<String>,
  /// The config file among `files`, when it is not named as ferridriver
  /// looks for one.
  pub config: Option<String>,
  /// The suite the run belongs to, by its source, such as `acme/web:e2e`:
  /// a run of the same suite shares its history and mutes. `default` when
  /// absent.
  pub source: Option<String>,
  /// One of the project's environments, by name, whose values the suite
  /// reads.
  pub environment: Option<String>,
  /// The location, by slug.
  pub location: Option<String>,
  #[serde(default)]
  pub labels: Vec<String>,
  /// Retries per test.
  pub retries: Option<u32>,
  /// Secrets and variables the suite reads, by name.
  #[serde(default)]
  pub env: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuiteRuns {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// One suite's runs, by its id from `list_suites`.
  pub suite: Option<String>,
  /// Branches starting with this.
  pub branch: Option<String>,
  /// `running`, `passed`, `failed`, `not_judged` or `cancelled`.
  pub status: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuites {
  /// The project, by slug, from `list_projects`.
  pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuiteTests {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The suite's id, from `list_suites`.
  pub suite: String,
  /// `flaky` (the default), `failing`, `slowest` or `all`.
  pub view: Option<String>,
  /// The branch to read; the suite's default branch when absent.
  pub branch: Option<String>,
  /// How many days back, 1 to 90; 30 by default.
  pub days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MuteTest {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The test's id, from `list_suite_tests` or `list_failing_tests`.
  pub test: String,
  /// Why, shown wherever the mute is.
  pub reason: String,
  /// How long, 1 to 90 days; 14 by default.
  pub days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnmuteTest {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The test's id.
  pub test: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FailingTests {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The suite run's id.
  pub id: String,
  /// Also list tests that failed and then passed on a retry.
  #[serde(default)]
  pub include_flaky: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VisualChanges {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// A suite run's id: its screenshots that changed, are new or could not be taken.
  pub suite_run_id: Option<String>,
  /// A browser check's id: its recent screenshot changes, newest first.
  pub check_id: Option<String>,
  /// `unreviewed` (the default), `approved`, `rejected`, or `all`.
  pub review: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReviewVisualChanges {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Comparison ids from `list_visual_changes`.
  pub comparisons: Vec<String>,
  /// `approve` makes each screenshot the baseline for its branch; `reject`
  /// keeps the baseline and marks the change as wrong.
  pub decision: String,
  /// Why, for the audit log and whoever looks at the change next.
  pub comment: Option<String>,
  /// The token the first call answered with. Pass it only once the user has
  /// approved the plan that came with it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MergeVisualBaselines {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The branch whose baselines move onto the project's default branch.
  pub branch: String,
  /// Report what would move without moving it.
  #[serde(default)]
  pub dry_run: bool,
  /// The token the first call answered with. Pass it only once the user has
  /// approved the plan that came with it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartAgentRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// What a user should be able to do, in plain words: "sign in and add a
  /// product to the cart".
  pub goal: String,
  /// Where the journey starts.
  pub url: String,
  /// Where the browser opens and the check is tried: a location id from
  /// `list_locations`.
  pub location_id: String,
  /// Variables the agent may have typed into the site, by name.
  #[serde(default)]
  pub credentials: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetAgentRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Wait up to this many seconds, at most 120, for the run to be over.
  pub wait_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApproveAgentAction {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The agent run's id.
  pub run_id: String,
  /// The action's id, from the run's `actions`.
  pub action_id: String,
  /// true to approve and carry it out, false to reject it.
  pub approve: bool,
  /// Why, for a rejection: the agent is told if it is still working.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitFor {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// The most seconds to wait, 1 to 120; 30 when left out.
  pub timeout_seconds: Option<u32>,
}

const DEFAULT_WAIT_SECONDS: u32 = 30;
const MAX_TOOL_WAIT_SECONDS: u32 = 120;
/// How long `request_human` waits for a person by default, and at most.
const DEFAULT_HUMAN_WAIT_SECONDS: u32 = 300;
const MAX_HUMAN_WAIT_SECONDS: u32 = 900;
/// Between asks for a runner with room; each ask already looks for a few
/// seconds.
const NO_CAPACITY_RETRY: Duration = Duration::from_secs(1);

/// The manifest of files given inline, and their bytes by digest.
fn inline_tree(
  files: &[SuiteFile],
) -> Result<
  (
    ferricheck_core::suite::Manifest,
    std::collections::BTreeMap<String, &[u8]>,
  ),
  Failure,
> {
  let invalid = |message: String| Failure {
    field: Some("files".to_owned()),
    ..Failure::new("invalid", message)
  };
  if files.is_empty() {
    return Err(invalid("give at least one file".to_owned()));
  }
  if files.len() > MAX_INLINE_FILES {
    return Err(invalid(format!(
      "at most {MAX_INLINE_FILES} files; ship a larger suite with `ferricheck run`"
    )));
  }
  let mut blobs = std::collections::BTreeMap::new();
  let mut listed = Vec::with_capacity(files.len());
  let mut total = 0;
  for file in files {
    let bytes = file.content.as_bytes();
    if bytes.len() > MAX_INLINE_FILE {
      return Err(invalid(format!(
        "{} is over {} KiB; ship it with `ferricheck run`",
        file.path,
        MAX_INLINE_FILE / 1024
      )));
    }
    total += bytes.len();
    let digest = ferricheck_core::suite::sha256_hex(bytes);
    listed.push(ferricheck_core::suite::ManifestFile {
      path: file.path.trim_start_matches("./").to_owned(),
      digest: digest.clone(),
      size: bytes.len() as u64,
      executable: false,
    });
    blobs.insert(digest, bytes);
  }
  if total > MAX_INLINE_TOTAL {
    return Err(invalid(format!(
      "the files add up to over {} MiB; ship the suite with `ferricheck run`",
      MAX_INLINE_TOTAL / (1024 * 1024)
    )));
  }
  let manifest = ferricheck_core::suite::Manifest::new(listed);
  manifest.validate().map_err(invalid)?;
  Ok((manifest, blobs))
}

/// What `run_suite_files` takes inline; a larger suite ships with
/// `ferricheck run`.
const MAX_INLINE_FILES: usize = 200;
const MAX_INLINE_FILE: usize = 512 * 1024;
const MAX_INLINE_TOTAL: usize = 4 * 1024 * 1024;

/// Long text a run carries inline (a page snapshot, executor output) is cut
/// to this many characters; the run's own URL has the rest.
const MAX_INLINE_CHARS: usize = 4000;

/// An API answer other than success, as a tool error the model can act on.
#[derive(Debug)]
struct Failure {
  code: String,
  message: String,
  field: Option<String>,
  confirmation: Option<Box<Value>>,
  /// The scope an `insufficient_scope` refusal names.
  scope: Option<String>,
}

impl Failure {
  fn new(code: &str, message: impl Into<String>) -> Self {
    Self {
      code: code.to_owned(),
      message: message.into(),
      field: None,
      confirmation: None,
      scope: None,
    }
  }

  fn from_api(status: http::StatusCode, body: &Value) -> Self {
    let error = &body["error"];
    let code = error["code"].as_str().map_or_else(
      || match status.as_u16() {
        401 => "unauthenticated",
        403 => "forbidden",
        404 => "not_found",
        409 => "conflict",
        400 | 422 => "invalid",
        _ => "internal",
      },
      |code| code,
    );
    Self {
      code: code.to_owned(),
      message: error["message"]
        .as_str()
        .map_or_else(|| status.to_string(), str::to_owned),
      field: error["field"].as_str().map(str::to_owned),
      confirmation: error
        .get("confirmation")
        .filter(|c| c.is_object())
        .cloned()
        .map(Box::new),
      scope: error["scope"].as_str().map(str::to_owned),
    }
  }

  /// What went wrong and what to do about it.
  fn advice(&self) -> String {
    let message = self.message.trim_end_matches('.');
    match self.code.as_str() {
      "unauthenticated" => "The credentials are missing, revoked or expired. Connect with an organization API key \
                            sent as Authorization: Bearer fck_..., or sign in again over OAuth."
        .to_owned(),
      "forbidden" => {
        format!("{message}. These credentials' role does not allow it; a person with a higher role can do it.")
      },
      "denied" => format!(
        "{message}. A policy refuses it, not the credentials' role; tell the user, who can ask an administrator."
      ),
      "insufficient_scope" => {
        let scope = self.scope.as_deref().unwrap_or("a further");
        format!(
          "The API key or agent token lacks the {scope} scope. An agent signed in over OAuth gets it by \
           connecting again and leaving {scope} ticked on the consent screen, if the person's role and the \
           organization's agent policy allow it; an API key needs a new key that holds it."
        )
      },
      "not_found" => format!("{message}. Check the id: the list_ tools return the ones that exist."),
      "invalid" => match &self.field {
        Some(field) => format!("{field}: {message}. Correct it and call again."),
        None => format!("{message}. Correct the arguments and call again."),
      },
      "confirmation_required" => {
        let confirmation = self.confirmation.as_deref();
        let plan = confirmation.map(|c| c["plan"].to_string()).unwrap_or_default();
        let token = confirmation.and_then(|c| c["token"].as_str()).unwrap_or_default();
        format!(
          "{message}\n\nPlan: {plan}\n\nAsk the user to approve this plan. Once they do, call the tool again with \
           the same arguments and confirmation set to \"{token}\"."
        )
      },
      "not_configured" => format!(
        "{message}. This server was not set up for it, so trying again will not help; tell the user, whose \
         operator can set it up."
      ),
      "rate_limited" | "unavailable" | "internal" => {
        format!("{message}. The server could not do this right now; try again shortly.")
      },
      _ => format!("{message}."),
    }
  }
}

impl From<Failure> for CallToolResult {
  fn from(failure: Failure) -> Self {
    let mut error = json!({ "code": failure.code, "message": failure.message });
    if let Some(field) = &failure.field {
      error["field"] = Value::from(field.clone());
    }
    if let Some(confirmation) = &failure.confirmation {
      error["confirmation"] = (**confirmation).clone();
    }
    if let Some(scope) = &failure.scope {
      error["scope"] = Value::from(scope.clone());
    }
    let mut result = Self::error(vec![ContentBlock::text(failure.advice())]);
    result.structured_content = Some(json!({ "error": error }));
    result
  }
}

/// A tool's answer: structured content with its text copy, then any links.
fn answer(outcome: Result<(Value, Vec<ContentBlock>), Failure>) -> CallToolResult {
  match outcome {
    Ok((value, links)) => {
      let mut result = CallToolResult::structured(value);
      result.content.extend(links);
      result
    },
    Err(failure) => failure.into(),
  }
}

fn plain(outcome: Result<Value, Failure>) -> CallToolResult {
  answer(outcome.map(|value| (value, Vec::new())))
}

/// How much of a response body an agent is handed: enough to see what came
/// back, without a page's HTML filling its context. The run page keeps the
/// runner's whole preview.
const AGENT_BODY_PREVIEW: usize = 2048;

/// A finished job or a run as an agent reads it: its steps and its script's
/// output once. `progress` is how a job reports steps while it runs, and a
/// test's raw outcome repeats them; both copies of `detail.steps` go once it
/// is done. What the script printed is in `detail.log`, cut to what an agent
/// reads with a link to the rest, so the raw outcome's `stdout` and
/// `stderr` and the script's lines in `detail.console` go too: left in, they
/// carried the whole output uncut, three times over.
fn brief_job(value: &mut Value) {
  if matches!(value["status"].as_str(), Some("done" | "cancelled"))
    && let Some(map) = value.as_object_mut()
  {
    map.remove("progress");
  }
  for path in [&["result", "results"][..], &["detail", "results"], &["results"]] {
    let results = path.iter().try_fold(&mut *value, |at, key| at.get_mut(*key));
    if let Some(Value::Array(finished)) = results.and_then(|results| results.get_mut("finished")) {
      for event in finished {
        if let Some(Value::Object(outcome)) = event.get_mut("event").and_then(|event| event.get_mut("outcome")) {
          for field in ["steps", "stdout", "stderr"] {
            outcome.remove(field);
          }
        }
      }
    }
  }
  for path in [&["result", "detail"][..], &["detail"]] {
    let detail = path.iter().try_fold(&mut *value, |at, key| at.get_mut(*key));
    if let Some(detail) = detail.filter(|detail| detail["log"].is_string())
      && let Some(Value::Array(console)) = detail.get_mut("console")
    {
      console.retain(|line| line["source"] == "page");
    }
  }
  brief_previews(value);
}

/// Cuts every `bodyPreview` in a run or a job down to what an agent reads,
/// saying how much was left out, and empties a redirect hop's headers where
/// they are the response's own, which every step of an exchange repeats.
fn brief_previews(value: &mut Value) {
  match value {
    Value::Object(map) => {
      if let Some(headers) = map
        .get("response")
        .and_then(|response| response.get("headers"))
        .cloned()
        && let Some(Value::Array(hops)) = map.get_mut("exchange").and_then(|exchange| exchange.get_mut("hops"))
      {
        for hop in hops {
          if hop.get("headers") == Some(&headers) {
            hop["headers"] = Value::Array(Vec::new());
          }
        }
      }
      for (key, inner) in map.iter_mut() {
        match inner {
          Value::String(text) if key == "bodyPreview" && text.len() > AGENT_BODY_PREVIEW => {
            let mut end = AGENT_BODY_PREVIEW;
            while !text.is_char_boundary(end) {
              end -= 1;
            }
            let left = text.len() - end;
            text.truncate(end);
            let _ = write!(text, "… ({left} more bytes on the run page)");
          },
          _ => brief_previews(inner),
        }
      }
    },
    Value::Array(values) => values.iter_mut().for_each(brief_previews),
    _ => {},
  }
}

/// `path` with the parameters given, encoded, as its query.
fn with_query(path: String, params: &[(&str, Option<String>)]) -> String {
  let mut query = url::form_urlencoded::Serializer::new(String::new());
  for (name, value) in params {
    if let Some(value) = value {
      query.append_pair(name, value);
    }
  }
  let query = query.finish();
  if query.is_empty() {
    path
  } else {
    format!("{path}?{query}")
  }
}

/// How long `end_session` waits for the runner to stop the browser.
const SESSION_END_WAIT: Duration = Duration::from_secs(15);

/// Whether a session has stopped, one way or another.
fn session_settled(session: &Value) -> bool {
  !matches!(session["status"].as_str(), Some("queued" | "starting" | "live"))
}

/// A tool's list as `{ items }`, from a list or from a page of one.
fn items(value: Value) -> Value {
  let list = match value {
    Value::Object(mut page) if page.contains_key("items") => page.remove("items").unwrap_or_default(),
    other => other,
  };
  let mut object = Map::new();
  object.insert("items".to_owned(), list);
  Value::Object(object)
}

/// The API route each tool calls (the one needing the most, for a tool
/// that calls several), so `tools/list` can leave out what the key's scopes
/// would refuse. The scope comes from the API's own route table.
const TOOL_ROUTES: &[(&str, Method, &str)] = &[
  (
    "list_checks",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks",
  ),
  (
    "get_check",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "run_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/run",
  ),
  (
    "get_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}",
  ),
  (
    "get_check_values",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/values",
  ),
  (
    "diagnose_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/runs/{id}/diagnose",
  ),
  (
    "list_incidents",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents",
  ),
  (
    "get_incident",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}",
  ),
  (
    "acknowledge_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge",
  ),
  (
    "resolve_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve",
  ),
  (
    "open_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents",
  ),
  (
    "update_incident",
    Method::PATCH,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}",
  ),
  (
    "comment_on_incident",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments",
  ),
  ("list_status_pages", Method::GET, "/api/v1/orgs/{org}/status-pages"),
  (
    "get_postmortem",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem",
  ),
  (
    "write_postmortem",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem",
  ),
  ("list_follow_ups", Method::GET, "/api/v1/orgs/{org}/follow-ups"),
  (
    "add_follow_up",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups",
  ),
  ("get_status_page", Method::GET, "/api/v1/orgs/{org}/status-pages/{id}"),
  (
    "publish_incident",
    Method::POST,
    "/api/v1/orgs/{org}/status-pages/{id}/reports",
  ),
  (
    "post_status_update",
    Method::POST,
    "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates",
  ),
  (
    "create_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks",
  ),
  (
    "update_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "pause_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "resume_check",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}",
  ),
  (
    "mute_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/mute",
  ),
  (
    "test_check",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/test",
  ),
  (
    "get_job",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/jobs/{id}",
  ),
  (
    "wait_for_job",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/jobs/{id}",
  ),
  (
    "trigger_checks",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/batches",
  ),
  (
    "get_batch",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/batches/{id}",
  ),
  (
    "wait_for_batch",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/batches/{id}",
  ),
  ("list_organizations", Method::GET, "/api/v1/orgs/{org}"),
  ("list_projects", Method::GET, "/api/v1/orgs/{org}/projects"),
  ("list_runs", Method::GET, "/api/v1/orgs/{org}/projects/{project}/runs"),
  (
    "get_check_history",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/checks/{id}/history",
  ),
  ("get_project", Method::GET, "/api/v1/orgs/{org}/projects/{project}"),
  (
    "get_project_setup",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/setup",
  ),
  (
    "move_checks",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/checks/move",
  ),
  ("list_locations", Method::GET, "/api/v1/orgs/{org}/locations"),
  (
    "list_environments",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/environments",
  ),
  ("list_variables", Method::GET, "/api/v1/orgs/{org}/variables"),
  ("set_variable", Method::POST, "/api/v1/orgs/{org}/variables"),
  ("create_project", Method::POST, "/api/v1/orgs/{org}/projects"),
  (
    "create_environment",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/environments",
  ),
  (
    "rename_environment",
    Method::PATCH,
    "/api/v1/orgs/{org}/projects/{project}/environments/{id}",
  ),
  (
    "delete_environment",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/environments/{id}",
  ),
  ("delete_variable", Method::DELETE, "/api/v1/orgs/{org}/variables/{id}"),
  ("deploy", Method::POST, "/api/v1/orgs/{org}/projects/{project}/deploy"),
  (
    "start_suite_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "run_suite_files",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "list_suite_runs",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  ),
  (
    "get_suite_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}",
  ),
  (
    "wait_for_suite_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}",
  ),
  (
    "list_failing_tests",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests",
  ),
  (
    "list_suites",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suites",
  ),
  (
    "list_suite_tests",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests",
  ),
  (
    "mute_test",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute",
  ),
  (
    "unmute_test",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute",
  ),
  (
    "create_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions",
  ),
  (
    "list_tunnels",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/tunnels",
  ),
  (
    "get_tunnel",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}",
  ),
  (
    "list_browser_files",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/browser-files",
  ),
  (
    "create_share_link",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/share-links",
  ),
  (
    "list_share_links",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/share-links",
  ),
  (
    "revoke_share_link",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/share-links/{id}",
  ),
  (
    "list_browser_profiles",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/browser-profiles",
  ),
  (
    "clear_browser_profile",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}/clear",
  ),
  (
    "list_sessions",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions",
  ),
  (
    "end_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end",
  ),
  (
    "get_session",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}",
  ),
  (
    "connect_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/connect",
  ),
  (
    "extend_session",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/extend",
  ),
  (
    "request_human",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human",
  ),
  (
    "start_agent_run",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs",
  ),
  (
    "get_agent_run",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}",
  ),
  (
    "approve_agent_action",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/approve",
  ),
  (
    "list_visual_changes",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/visual/comparisons",
  ),
  (
    "review_visual_changes",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/visual/review",
  ),
  (
    "merge_visual_baselines",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/visual/merge",
  ),
  ("list_org_incidents", Method::GET, "/api/v1/orgs/{org}/incidents"),
  ("list_channels", Method::GET, "/api/v1/orgs/{org}/channels"),
  (
    "list_escalation_policies",
    Method::GET,
    "/api/v1/orgs/{org}/escalation-policies",
  ),
  ("who_is_on_call", Method::GET, "/api/v1/orgs/{org}/schedules"),
  (
    "create_override",
    Method::POST,
    "/api/v1/orgs/{org}/schedules/{id}/overrides",
  ),
  ("list_deliveries", Method::GET, "/api/v1/orgs/{org}/deliveries"),
  (
    "get_incident_paging",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/paging",
  ),
  (
    "list_alert_routes",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes",
  ),
  (
    "create_alert_route",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes",
  ),
  (
    "update_alert_route",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}",
  ),
  (
    "delete_alert_route",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}",
  ),
  (
    "list_maintenance_windows",
    Method::GET,
    "/api/v1/orgs/{org}/projects/{project}/maintenance",
  ),
  (
    "create_maintenance_window",
    Method::POST,
    "/api/v1/orgs/{org}/projects/{project}/maintenance",
  ),
  (
    "update_maintenance_window",
    Method::PUT,
    "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}",
  ),
  (
    "delete_maintenance_window",
    Method::DELETE,
    "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}",
  ),
];

/// Every scope a tool needs, in [`Scope::ALL`] order: what the endpoint's
/// challenge and protected resource metadata name, and what an OAuth
/// client asking for nothing in particular is offered. Read from the route
/// table, so a new tool brings its scope with it.
#[must_use]
pub fn offered_scopes() -> Vec<Scope> {
  let needed: Vec<Scope> = TOOL_ROUTES
    .iter()
    .filter_map(|(_, method, path)| match crate::scopes::for_route(method, path) {
      Some(Need::Scope(scope)) => Some(scope),
      _ => None,
    })
    .collect();
  Scope::ALL.into_iter().filter(|scope| needed.contains(scope)).collect()
}

tokio::task_local! {
  /// What the API warned about while a tool ran (`ferricheck-warning`, such
  /// as a project named by a slug it had before), for the tool's answer.
  static WARNINGS: std::cell::RefCell<Vec<String>>;
}

/// The API route a tool calls, which decides the scope it needs and where
/// the docs link it to.
#[must_use]
pub fn tool_route(name: &str) -> Option<(&'static Method, &'static str)> {
  TOOL_ROUTES
    .iter()
    .find(|(tool, _, _)| *tool == name)
    .map(|(_, method, path)| (method, *path))
}

/// Whether a key holding `scopes` may call the tool.
fn tool_allowed(name: &str, scopes: Scopes) -> bool {
  TOOL_ROUTES
    .iter()
    .find(|(tool, _, _)| *tool == name)
    .and_then(|(_, method, path)| crate::scopes::for_route(method, path))
    .is_some_and(|need| match need {
      Need::Nothing => true,
      Need::Scope(scope) => scopes.allows(scope),
    })
}

impl Mcp {
  async fn send(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<Value>,
    idempotency_key: Option<&str>,
  ) -> Result<Value, Failure> {
    let body = body.map(|body| (Body::from(body.to_string()), "application/json"));
    self.send_body(parts, method, path, body, idempotency_key).await
  }

  async fn send_body(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<(Body, &'static str)>,
    idempotency_key: Option<&str>,
  ) -> Result<Value, Failure> {
    let agent = parts.extensions.get::<crate::auth::AgentKey>().copied();
    let auth = parts.headers.get(header::AUTHORIZATION).cloned();
    if agent.is_none() && auth.is_none() {
      return Err(Failure::new("unauthenticated", "no API key was sent"));
    }
    let mut request = Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
      request = request.header(header::AUTHORIZATION, auth);
    }
    if let Some(agent) = agent {
      request = request.extension(agent);
    }
    if let Some(key) = idempotency_key {
      let value =
        HeaderValue::from_str(key).map_err(|_| Failure::new("invalid", "idempotency_key must be printable ASCII"))?;
      request = request.header(crate::api::idempotency::HEADER, value);
    }
    // Always marked, so the API accepts the OAuth access tokens issued for
    // this endpoint, and only on the requests it forwards.
    let client = parts
      .extensions
      .get::<crate::auth::McpClient>()
      .cloned()
      .unwrap_or(crate::auth::McpClient(None));
    request = request.extension(client);
    request = request.extension(endpoint(parts));
    for name in [header::USER_AGENT, header::HeaderName::from_static("x-forwarded-for")] {
      if let Some(value) = parts.headers.get(&name) {
        request = request.header(name, value.clone());
      }
    }
    // The caller's address, for the audit log.
    if let Some(peer) = parts
      .extensions
      .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    {
      request = request.extension(*peer);
    }
    let body = match body {
      Some((body, content_type)) => {
        request = request.header(header::CONTENT_TYPE, content_type);
        body
      },
      None => Body::empty(),
    };
    let internal = |error: &dyn std::fmt::Display| Failure::new("internal", error.to_string());
    let request = request.body(body).map_err(|e| internal(&e))?;
    let response = self.api.clone().oneshot(request).await.map_err(|e| internal(&e))?;
    if let Some(warning) = response
      .headers()
      .get(crate::auth::WARNING_HEADER)
      .and_then(|value| value.to_str().ok())
    {
      // Outside a tool call (listing tools) there is no answer to carry it.
      let _ = WARNINGS.try_with(|warnings| {
        let mut warnings = warnings.borrow_mut();
        if !warnings.iter().any(|known| known == warning) {
          warnings.push(warning.to_owned());
        }
      });
    }
    let status = response.status();
    let bytes = response
      .into_body()
      .collect()
      .await
      .map_err(|e| internal(&e))?
      .to_bytes();
    let value: Value = if bytes.is_empty() {
      Value::Null
    } else {
      serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    if !status.is_success() {
      return Err(Failure::from_api(status, &value));
    }
    Ok(value)
  }

  /// Every item of a list, page after page, as one array.
  async fn every(&self, parts: &http::request::Parts, path: &str) -> Result<Value, Failure> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
      let joiner = if path.contains('?') { '&' } else { '?' };
      let page_path = match &cursor {
        Some(before) => format!("{path}{joiner}limit=200&before={before}"),
        None => format!("{path}{joiner}limit=200"),
      };
      let mut page = self.call(parts, Method::GET, &page_path, None).await?;
      if let Some(Value::Array(items)) = page.get_mut("items").map(Value::take) {
        all.extend(items);
      }
      match page["nextCursor"].as_str() {
        Some(next) => cursor = Some(next.to_owned()),
        None => return Ok(Value::Array(all)),
      }
    }
  }

  async fn call(
    &self,
    parts: &http::request::Parts,
    method: Method,
    path: &str,
    body: Option<Value>,
  ) -> Result<Value, Failure> {
    self.send(parts, method, path, body, None).await
  }

  /// Ships inline files as content-addressed blobs and a manifest, has a
  /// worker list them, and starts the suite run from that listing.
  async fn suite_from_files(&self, parts: &http::request::Parts, p: RunSuiteFiles) -> Result<Value, Failure> {
    let base = self.in_project(parts, &p.project).await?;
    let (manifest, blobs) = inline_tree(&p.files)?;
    let manifest = self.ship(parts, &base, &manifest, &blobs).await?;
    let listing = self
      .list_on_worker(
        parts,
        &base,
        json!({ "manifest": manifest, "mode": p.mode, "config": p.config, "location": p.location }),
      )
      .await?;
    let body = json!({ "manifest": manifest, "listing": listing, "mode": p.mode, "source": p.source,
                       "config": p.config, "environment": p.environment, "location": p.location,
                       "labels": p.labels, "retries": p.retries, "env": p.env });
    self
      .send(
        parts,
        Method::POST,
        &format!("{base}/suite-runs"),
        Some(body),
        p.idempotency_key.as_deref(),
      )
      .await
  }

  /// Uploads the blobs the project lacks and the manifest naming the tree,
  /// answering the manifest's digest.
  async fn ship(
    &self,
    parts: &http::request::Parts,
    base: &str,
    manifest: &ferricheck_core::suite::Manifest,
    blobs: &std::collections::BTreeMap<String, &[u8]>,
  ) -> Result<String, Failure> {
    let digests: Vec<&String> = blobs.keys().collect();
    let missing = self
      .call(
        parts,
        Method::POST,
        &format!("{base}/blobs/missing"),
        Some(json!({ "digests": digests })),
      )
      .await?;
    let mut pack = Vec::new();
    for digest in missing["missing"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
    {
      if let Some(bytes) = blobs.get(digest) {
        pack.extend_from_slice(ferricheck_core::suite::pack_header(digest, bytes.len() as u64).as_bytes());
        pack.extend_from_slice(bytes);
      }
    }
    if !pack.is_empty() {
      self
        .send_body(
          parts,
          Method::POST,
          &format!("{base}/blobs"),
          Some((Body::from(pack), "application/octet-stream")),
          None,
        )
        .await?;
    }
    let bytes = manifest.to_bytes();
    let digest = ferricheck_core::suite::sha256_hex(&bytes);
    self
      .send_body(
        parts,
        Method::PUT,
        &format!("{base}/manifests/{digest}"),
        Some((Body::from(bytes), "application/json")),
        None,
      )
      .await?;
    Ok(digest)
  }

  /// Has a worker list the shipped suite, waiting for it, and answers the
  /// listing's digest, or the problems that keep the suite from running.
  async fn list_on_worker(&self, parts: &http::request::Parts, base: &str, request: Value) -> Result<String, Failure> {
    let started = self
      .call(parts, Method::POST, &format!("{base}/suite-listings"), Some(request))
      .await?;
    let path = format!("{base}/suite-listings/{}", started["id"].as_str().unwrap_or_default());
    let deadline = Instant::now() + Duration::from_secs(u64::from(MAX_TOOL_WAIT_SECONDS));
    let listing = loop {
      let listing = self
        .call(
          parts,
          Method::GET,
          &format!("{path}?waitSeconds={MAX_WAIT_SECONDS}"),
          None,
        )
        .await?;
      if listing["status"] != "pending" || Instant::now() >= deadline {
        break listing;
      }
    };
    let invalid = |message: String| Failure {
      field: Some("files".to_owned()),
      ..Failure::new("invalid", message)
    };
    let problems: Vec<&str> = listing["problems"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    match (listing["status"].as_str(), listing["listing"].as_str()) {
      (Some("listed"), Some(_)) if !problems.is_empty() => Err(invalid(format!(
        "the suite does not run as listed:\n{}",
        problems.join("\n")
      ))),
      (Some("listed"), Some(_)) if listing["tests"].as_u64().unwrap_or(0) == 0 => {
        Err(invalid("the files hold no tests ferridriver lists".to_owned()))
      },
      (Some("listed"), Some(digest)) => Ok(digest.to_owned()),
      (Some("failed"), _) => Err(invalid(
        listing["error"]
          .as_str()
          .unwrap_or("the suite could not be listed")
          .to_owned(),
      )),
      _ => Err(Failure::new(
        "unavailable",
        "no worker listed the suite in time; a location with a worker that runs suites must be online",
      )),
    }
  }

  /// The organizations the credentials reach, each with what they hold
  /// there (`GET /whoami`), narrowed to the one the endpoint names.
  async fn organizations(&self, parts: &http::request::Parts) -> Result<Vec<Value>, Failure> {
    let who = self.call(parts, Method::GET, "/api/v1/whoami", None).await?;
    let Value::Array(orgs) = who["organizations"].clone() else {
      return Err(Failure::new(
        "forbidden",
        "the MCP endpoint takes an organization API key or an OAuth access token, not a session",
      ));
    };
    Ok(match endpoint(parts).0.org {
      Some(fixed) => orgs.into_iter().filter(|org| org["slug"] == fixed.as_str()).collect(),
      None => orgs,
    })
  }

  /// What the credentials may do in any organization the endpoint reaches,
  /// which decides the tools listed; each call is held to its own. `None`
  /// where they hold nothing in any of them, which lists no tool at all.
  async fn scopes(&self, parts: &http::request::Parts) -> Option<Scopes> {
    let orgs = self.organizations(parts).await.ok()?;
    if orgs.iter().all(|org| !org["refused"].is_null()) {
      return None;
    }
    let held: Vec<Scope> = orgs
      .iter()
      .flat_map(|org| serde_json::from_value::<Vec<Scope>>(org["scopes"].clone()).unwrap_or_default())
      .collect();
    Some(Scopes::of(&held))
  }

  /// The organization a tool acts in: the one the endpoint names, else the
  /// one the call names, else the only one the credentials reach.
  async fn org(&self, parts: &http::request::Parts) -> Result<String, Failure> {
    if let Some(fixed) = endpoint(parts).0.org {
      return Ok(fixed);
    }
    let named = parts.extensions.get::<NamedOrg>().and_then(|named| named.0.clone());
    let slugs: Vec<String> = self
      .organizations(parts)
      .await?
      .iter()
      .filter_map(|org| org["slug"].as_str().map(str::to_owned))
      .collect();
    let org_failure = |code: &str, message: String| Failure {
      field: Some("org".to_owned()),
      ..Failure::new(code, message)
    };
    match (named, slugs.as_slice()) {
      (Some(named), _) if slugs.contains(&named) => Ok(named),
      (Some(named), _) => Err(org_failure(
        "not_found",
        format!(
          "these credentials do not reach {named}; they reach {}",
          slugs.join(", ")
        ),
      )),
      (None, [only]) => Ok(only.clone()),
      (None, []) => Err(Failure::new("forbidden", "these credentials reach no organization")),
      (None, many) => Err(org_failure(
        "invalid",
        format!(
          "these credentials reach several organizations ({}); name one as org",
          many.join(", ")
        ),
      )),
    }
  }

  /// The API path of `project`, a slug or an id, in the organization the
  /// key or token acts in.
  async fn in_project(&self, parts: &http::request::Parts, project: &str) -> Result<String, Failure> {
    let named = !project.is_empty()
      && project.len() <= 63
      && project
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !named {
      return Err(Failure {
        field: Some("project".to_owned()),
        ..Failure::new("invalid", "project is a project's slug, from list_projects")
      });
    }
    let org = self.org(parts).await?;
    Ok(format!("/api/v1/orgs/{org}/projects/{project}"))
  }

  /// Where a project's values live, or with none the organization's
  /// shared ones.
  async fn values_of(&self, parts: &http::request::Parts, project: Option<&str>) -> Result<String, Failure> {
    match project {
      Some(project) => self.in_project(parts, project).await,
      None => Ok(format!("/api/v1/orgs/{}", self.org(parts).await?)),
    }
  }

  /// The API path of the organization's status page with this address or
  /// id, and the page.
  async fn status_page(&self, parts: &http::request::Parts, wanted: &str) -> Result<(String, Value), Failure> {
    let org = self.org(parts).await?;
    let pages = self.every(parts, &format!("/api/v1/orgs/{org}/status-pages")).await?;
    let wanted = wanted.trim().trim_start_matches("/status/");
    let page = pages
      .as_array()
      .into_iter()
      .flatten()
      .find(|page| page["id"] == wanted || page["slug"] == wanted)
      .cloned()
      .ok_or_else(|| Failure::new("not_found", format!("no status page {wanted}; see list_status_pages")))?;
    let id = page["id"].as_str().unwrap_or_default().to_owned();
    Ok((format!("/api/v1/orgs/{org}/status-pages/{id}"), page))
  }

  /// `[{componentId, impact}]` for components named on the page at `base`.
  async fn impacts(
    &self,
    parts: &http::request::Parts,
    base: &str,
    wanted: &[ComponentImpact],
  ) -> Result<Vec<Value>, Failure> {
    if wanted.is_empty() {
      return Ok(Vec::new());
    }
    let components = self.every(parts, &format!("{base}/components")).await?;
    wanted
      .iter()
      .map(|want| {
        components
          .as_array()
          .into_iter()
          .flatten()
          .find(|c| {
            c["name"]
              .as_str()
              .is_some_and(|name| name.eq_ignore_ascii_case(want.component.trim()))
          })
          .map(|c| json!({ "componentId": c["id"], "impact": want.impact }))
          .ok_or_else(|| {
            Failure::new(
              "not_found",
              format!("the page has no component {}; see get_status_page", want.component),
            )
          })
      })
      .collect()
  }

  /// Loads the check, applies `change` to its full input and stores it with
  /// `PUT`, so the update is validated exactly as one from the web app. The
  /// loaded `version` goes along, so an edit made in between is refused
  /// rather than overwritten.
  async fn update(
    &self,
    parts: &http::request::Parts,
    project: &str,
    id: &str,
    change: impl FnOnce(&mut Value),
  ) -> Result<Value, Failure> {
    let base = self.in_project(parts, project).await?;
    let path = format!("{base}/checks/{id}");
    let check = self.call(parts, Method::GET, &path, None).await?;
    // Every field the API takes, read from its own schema: a hand-kept
    // list fell behind each new setting, and a field left out of a PUT is
    // reset to its default.
    let mut input = json!({});
    let mut fields = std::collections::BTreeSet::new();
    property_names(&Value::String("CheckInput".into()), &mut fields);
    if fields.is_empty() {
      return Err(Failure::new("internal", "the API schema has no CheckInput"));
    }
    for field in fields {
      if let Some(value) = check.get(&field) {
        input[field] = value.clone();
      }
    }
    change(&mut input);
    self.call(parts, Method::PUT, &path, Some(input)).await
  }

  /// Reads `path` with the API's long poll until `settled` holds or the
  /// tool's wait runs out.
  async fn wait(
    &self,
    parts: &http::request::Parts,
    path: &str,
    timeout_seconds: Option<u32>,
    settled: impl Fn(&Value) -> bool,
  ) -> Result<Value, Failure> {
    let budget = timeout_seconds
      .unwrap_or(DEFAULT_WAIT_SECONDS)
      .clamp(1, MAX_TOOL_WAIT_SECONDS);
    self.wait_for(parts, path, budget, settled).await
  }

  /// [`Self::wait`] for up to `budget` seconds.
  async fn wait_for(
    &self,
    parts: &http::request::Parts,
    path: &str,
    budget: u32,
    settled: impl Fn(&Value) -> bool,
  ) -> Result<Value, Failure> {
    let deadline = Instant::now() + Duration::from_secs(u64::from(budget));
    loop {
      let left = deadline.saturating_duration_since(Instant::now()).as_secs();
      let seconds = left.clamp(1, u64::from(MAX_WAIT_SECONDS));
      let value = self
        .call(parts, Method::GET, &format!("{path}?waitSeconds={seconds}"), None)
        .await?;
      if settled(&value) || Instant::now() >= deadline {
        return Ok(value);
      }
    }
  }

  /// Gives each artifact under `owner` (`.../projects/{project}/runs/{id}`
  /// or `.../jobs/{id}`) a `url` the agent fetches with its API key, returning
  /// a link to each; inline text past a few thousand characters is cut.
  fn links(&self, report: &mut Value, owner: &str) -> Vec<ContentBlock> {
    let owner_url = format!("{}{owner}", self.base);
    let detail = &mut report["detail"];
    for field in ["snapshot", "log"] {
      if let Some(text) = detail.get_mut(field)
        && let Some(long) = text.as_str().filter(|t| t.chars().count() > MAX_INLINE_CHARS)
      {
        let kept: String = long.chars().take(MAX_INLINE_CHARS).collect();
        *text = Value::String(format!("{kept}\n... cut here; GET {owner_url} has all of it."));
      }
    }
    let mut links = Vec::new();
    for artifact in report["artifacts"].as_array_mut().into_iter().flatten() {
      let Some(name) = artifact["name"].as_str().map(str::to_owned) else {
        continue;
      };
      let url = format!("{owner_url}/artifacts/{name}");
      let mut link = Resource::new(url.clone(), name.clone())
        .with_description("A run artifact; fetch it with the same API key as a bearer token.");
      if let Some(content_type) = artifact["contentType"].as_str() {
        link = link.with_mime_type(content_type);
      }
      if let Some(size) = artifact["size"].as_u64() {
        link = link.with_size(size);
      }
      links.push(ContentBlock::resource_link(link));
      if artifact["kind"] == "detail" {
        links.push(ContentBlock::resource_link(
          Resource::new(format!("{owner_url}/network"), "network")
            .with_description("Requests, console and film strip as JSON; fetch with the same API key.")
            .with_mime_type("application/json"),
        ));
      }
      artifact["url"] = Value::String(url);
    }
    links
  }

  fn job_links(&self, base: &str, mut job: Value) -> (Value, Vec<ContentBlock>) {
    let owner = format!("{base}/jobs/{}", job["id"].as_str().unwrap_or_default());
    let links = if job["result"].is_object() {
      self.links(&mut job["result"], &owner)
    } else {
      Vec::new()
    };
    (job, links)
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
    description = "List a project's checks, worst first, with their current status and last-day uptime; page on with cursor set to the nextCursor answered.",
    output_schema = check_summaries(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(
          format!("{base}/checks"),
          &[
            ("status", p.status.clone()),
            ("q", p.q.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("cursor", p.cursor.clone()),
          ],
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        let summary: Vec<Value> = page["items"]
          .as_array()
          .into_iter()
          .flatten()
          .map(|c| json!({ "id": c["id"], "name": c["name"], "kind": c["kind"], "status": c["status"], "uptime24h": c["uptime24h"], "openIncident": c["openIncident"] }))
          .collect();
        Ok(json!({ "items": summary, "nextCursor": page["nextCursor"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "A check's definition, per-location state, last-day stats and recent runs.",
    output_schema = check_overview(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let base = format!("{base}/checks/{}", p.id);
        let check = self.call(&parts, Method::GET, &base, None).await?;
        let stats = self
          .call(&parts, Method::GET, &format!("{base}/stats?window=24h"), None)
          .await?;
        let runs = self
          .call(&parts, Method::GET, &format!("{base}/runs?limit=10"), None)
          .await?;
        Ok(json!({ "check": check, "stats24h": stats["total"], "recentRuns": runs["items"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "Run a check now from each of its locations; returns the queued job ids. wait_for_job waits for one.",
    output_schema = output("Queued"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn run_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RunCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks/{}/run", p.id),
            Some(json!({})),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's runs, or one check's, newest first: each run's check, location, status, error, duration and trigger. Filter by status (failures for failed and error runs), flaky runs or a location; page back with before set to the nextCursor answered. get_run gives one run in full. Every run is kept for the detail term (30 days unless the server keeps them longer); past it the pages hold the failures and the runs either side of each change of status, and get_check_history gives the check's hours.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/RunSummary" } },
        "nextCursor": { "type": ["string", "null"], "description": "Pass as before for the next page; null at the end." },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_runs(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListRuns>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = match &p.check_id {
          Some(check) => format!("{base}/checks/{check}/runs"),
          None => format!("{base}/runs"),
        };
        let path = with_query(
          path,
          &[
            ("status", p.status.clone()),
            ("flaky", p.flaky.map(|flaky| flaky.to_string())),
            ("location", p.location_id.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("before", p.before.clone()),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "A check's history hour by hour, newest first, kept for its organization's run retention: judged runs, failures, degraded and flaky runs, uptime, p50, p95 and p99 latency, and runs not judged. Starts where list_runs stops holding every run unless before says otherwise; page back with before set to the nextCursor answered.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/HistoryHour" } },
        "nextCursor": { "type": ["string", "null"], "description": "Pass as before for the next page; null at the end." },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check_history(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CheckHistory>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(
          format!("{base}/checks/{}/history", p.check_id),
          &[
            ("location", p.location_id.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("before", p.before.clone()),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "A run's full result: error, assertions or test outcomes, timings and any AI diagnosis. A response's body comes cut to 2 KB, and a hop's headers are left empty where they are the response's own. values says what it read: its environment and, for each name, where the value came from (source test, check, environment, project or organization; none when nothing defined it, which leaves the run not judged with cause configuration), which version, and a plain value, never a secret's. Its artifacts (trace, video, screenshots, network log) come as links to fetch with the same API key.",
    output_schema = output("Run"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let owner = format!("{base}/runs/{}", p.id);
        let mut run = self.call(&parts, Method::GET, &owner, None).await?;
        brief_job(&mut run);
        let links = self.links(&mut run, &owner);
        Ok((run, links))
      }
      .await,
    )
  }

  #[tool(
    description = "What a check's next run would read for each name its definition reads: where each value comes from (source test, check, environment, project or organization; none when nothing defines it), its kind and version, a plain value, and changed when its last run read something else. Look here when a check broke after a value changed.",
    output_schema = output("CheckValues"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check_values(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/checks/{}/values", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Ask the model what went wrong with a failed run: users affected (app_regression), the check out of date (check_drift, with the repaired script for a browser check), network or flaky, citing the evidence. The answer is kept on the run, so asking again returns it; the run that opens an incident is diagnosed without asking. Each answer counts against the organization's monthly AI allowance, and once it is spent the call is refused with ai_allowance_spent.",
    output_schema = output("Diagnosis"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn diagnose_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/runs/{}/diagnose", p.id);
        self.call(&parts, Method::POST, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's incidents, newest first.",
    output_schema = output_items("Incident"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_incidents(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListIncidents>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!(
          "{base}/incidents{}",
          query(&[("status", p.status.as_deref()), ("q", p.search.as_deref())])
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "An incident with its timeline.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Acknowledge an open incident, telling the team and PagerDuty someone is on it.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true)
  )]
  async fn acknowledge_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/acknowledge", p.id);
        self.call(&parts, Method::POST, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Close an incident by hand, as fixed or, with not_an_incident, as a false alarm. If the check still fails, its next failures open a new one.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
  )]
  async fn resolve_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ResolveIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/resolve", p.id);
        let resolution = if p.not_an_incident { "not_an_incident" } else { "fixed" };
        self
          .call(
            &parts,
            Method::POST,
            &path,
            Some(json!({ "note": p.note, "resolution": resolution })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Open an incident by hand, for a problem no check caught yet. It alerts like any other and stays open until resolved.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn open_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<OpenIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({
          "title": p.title,
          "checkId": p.check_id,
          "severity": p.severity,
          "assigneeId": p.assignee_id,
          "note": p.note,
        });
        self
          .call(&parts, Method::POST, &format!("{base}/incidents"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Rename an incident, change its severity or assignee, or attach it to another open incident (one outage, \
                   several failing checks). Each change lands on its timeline.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = serde_json::Map::new();
        if let Some(title) = p.title {
          body.insert("title".to_owned(), json!(title));
        }
        if let Some(severity) = p.severity {
          body.insert("severity".to_owned(), json!(severity));
        }
        if p.unassign {
          body.insert("assigneeId".to_owned(), Value::Null);
        } else if let Some(assignee) = p.assignee_id {
          body.insert("assigneeId".to_owned(), json!(assignee));
        }
        if p.detach {
          body.insert("parentId".to_owned(), Value::Null);
        } else if let Some(parent) = p.parent_id {
          body.insert("parentId".to_owned(), json!(parent));
        }
        let path = format!("{base}/incidents/{}", p.id);
        self.call(&parts, Method::PATCH, &path, Some(Value::Object(body))).await
      }
      .await,
    )
  }

  #[tool(
    description = "Add an update for the team to an incident's timeline. It stays internal: customers read status reports.",
    output_schema = output("IncidentEvent"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn comment_on_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CommentOnIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/comments", p.id);
        self
          .call(&parts, Method::POST, &path, Some(json!({ "body": p.body })))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's status pages: address (slug), title, whether published, how many components.",
    output_schema = output_items("StatusPage"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_status_pages(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let pages = self.every(&parts, &format!("/api/v1/orgs/{org}/status-pages")).await?;
        Ok(items(pages))
      }
      .await,
    )
  }

  #[tool(
    description = "A status page with its components (what each shows now and the checks it follows) and the reports open on it, drafts included.",
    output_schema = status_page_detail(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_status_page(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StatusPageRef>,
  ) -> CallToolResult {
    plain(
      async {
        let (base, page) = self.status_page(&parts, &p.page).await?;
        let components = self.every(&parts, &format!("{base}/components")).await?;
        let reports = self
          .call(&parts, Method::GET, &format!("{base}/reports?open=true"), None)
          .await?;
        Ok(json!({ "page": page, "components": components, "reports": reports["items"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "Tell customers about an incident: write a status report on a page, linked to the incident, naming what each component suffers. Subscribers are told unless notify is false; draft keeps it for a person to publish.",
    output_schema = output("StatusReportDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn publish_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<PublishIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let project = self.in_project(&parts, &p.project).await?;
        let incident = self
          .call(&parts, Method::GET, &format!("{project}/incidents/{}", p.id), None)
          .await?;
        let (base, _) = self.status_page(&parts, &p.page).await?;
        let components = self.impacts(&parts, &base, &p.components).await?;
        let body = json!({
          "title": p.title.unwrap_or_else(|| incident["title"].as_str().unwrap_or_default().to_owned()),
          "state": p.state,
          "message": p.message,
          "components": components,
          "incidentIds": [incident["id"]],
          "notify": p.notify.unwrap_or(true),
          "draft": p.draft,
        });
        self
          .call(&parts, Method::POST, &format!("{base}/reports"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Post an update to a status report: its new state, what customers should know, and what each component suffers now. resolved closes it.",
    output_schema = output("StatusReportDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn post_status_update(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<PostStatusUpdate>,
  ) -> CallToolResult {
    plain(
      async {
        let (base, _) = self.status_page(&parts, &p.page).await?;
        let mut body = json!({ "state": p.state, "message": p.message, "notify": p.notify.unwrap_or(true) });
        if let Some(components) = &p.components {
          body["components"] = Value::Array(self.impacts(&parts, &base, components).await?);
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/reports/{}/updates", p.report),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "An incident's postmortem: its Markdown document and state (none until started, with the template as body), key timeline events, follow-ups, and the status reports its public postmortem went to.",
    output_schema = output("Postmortem"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_postmortem(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::GET,
            &format!("{base}/incidents/{}/postmortem", p.id),
            None,
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Write an incident's postmortem from its timeline and runs: the whole Markdown document and its state. A completed one is reopened as draft or in_review first.",
    output_schema = output("Postmortem"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn write_postmortem(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WritePostmortem>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/postmortem", p.id);
        let public = match p.public_body {
          Some(public) => public,
          None => self.call(&parts, Method::GET, &path, None).await?["publicBody"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        };
        self
          .call(
            &parts,
            Method::PUT,
            &path,
            Some(json!({ "body": p.body, "state": p.state, "publicBody": public })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Follow-ups of incidents across the projects the credentials reach: open ones first, soonest due first.",
    output_schema = output_items("FollowUp"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_follow_ups(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListFollowUps>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("state", p.state.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        let page = self
          .call(
            &parts,
            Method::GET,
            &format!("/api/v1/orgs/{org}/follow-ups{}", query(&pairs)),
            None,
          )
          .await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "Add a follow-up to an incident: something the team will change, with an owner and a due date.",
    output_schema = output_items("FollowUp"),
    annotations(
      read_only_hint = false,
      destructive_hint = false,
      idempotent_hint = false,
      open_world_hint = false
    )
  )]
  async fn add_follow_up(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<AddFollowUp>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let added = self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/incidents/{}/follow-ups", p.id),
            Some(json!({ "title": p.title, "ownerId": p.owner_id, "dueOn": p.due_on })),
          )
          .await?;
        Ok(items(added))
      }
      .await,
    )
  }

  #[tool(
    description = "Create a check. Try the definition with test_check first; the first run starts at once.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks"),
            Some(p.check.0),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Change a check's settings. Fields left out keep their value; `config` keys are merged into the current config. Validated exactly as an edit in the web app.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateCheck>,
  ) -> CallToolResult {
    let UpdateCheck { id, config, .. } = &p;
    plain(
      self
        .update(&parts, &p.project, id, |input| {
          let fields = [
            ("version", p.version.map(Value::from)),
            ("name", p.name.clone().map(Value::from)),
            (
              "environmentId",
              p.environment_id
                .clone()
                .map(|id| if id.is_empty() { Value::Null } else { Value::from(id) }),
            ),
            (
              "variables",
              p.variables
                .clone()
                .map(|values| Value::Object(values.into_iter().map(|(k, v)| (k, Value::from(v))).collect())),
            ),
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
            ("runnerLabels", p.runner_labels.clone().map(Value::from)),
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
        .await,
    )
  }

  #[tool(
    description = "Pause a check: it stops running until resumed.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn pause_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      self
        .update(&parts, &p.project, &p.id, |input| input["enabled"] = Value::Bool(false))
        .await,
    )
  }

  #[tool(
    description = "Resume a paused check; it runs again at once.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true)
  )]
  async fn resume_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      self
        .update(&parts, &p.project, &p.id, |input| input["enabled"] = Value::Bool(true))
        .await,
    )
  }

  #[tool(
    description = "Silence a check's notifications for a while. It keeps running and recording.",
    output_schema = muted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn mute_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MuteCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let until = p
          .minutes
          .filter(|minutes| *minutes > 0)
          .map(|minutes| chrono::Utc::now() + chrono::Duration::minutes(i64::from(minutes)));
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/checks/{}/mute", p.id),
            Some(json!({ "until": until, "reason": p.reason })),
          )
          .await?;
        Ok(json!({ "id": p.id, "mutedUntil": until, "muteReason": p.reason }))
      }
      .await,
    )
  }

  #[tool(
    description = "Run an unsaved definition once from one location, without saving it. Returns a job id; wait_for_job returns its result.",
    output_schema = queued_test(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn test_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TestCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = p.definition.0;
        if !body.is_object() {
          return Err(Failure::new("invalid", "definition is an object with kind and config"));
        }
        body["locationId"] = Value::from(p.location_id);
        body["environmentId"] = p.environment_id.map_or(Value::Null, Value::from);
        body["timeoutMs"] = p.timeout_ms.map_or(Value::Null, Value::from);
        body["env"] = p
          .env
          .into_iter()
          .map(|(name, value)| json!({ "name": name, "value": value }))
          .collect();
        let queued = self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks/test"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await?;
        Ok(json!({ "jobId": queued["id"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "A job's state, at once. A test's `result` holds its report once `status` is `done`, a response's body cut to 2 KB and a hop's headers left empty where they are the response's own; a run job points at its run. To wait for it, use wait_for_job.",
    output_schema = output("JobView"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_job(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut job = self
          .call(&parts, Method::GET, &format!("{base}/jobs/{}", p.id), None)
          .await?;
        brief_job(&mut job);
        Ok(self.job_links(&base, job))
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until a job is `done` or `cancelled`, up to timeout_seconds (30 by default, at most 120), and return it as get_job does. The server holds the call and answers the moment the job finishes; if `status` is still `queued` or `leased`, call again.",
    output_schema = output("JobView"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_job(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/jobs/{}", p.id);
        let mut job = self
          .wait(&parts, &path, p.timeout_seconds, |job| {
            matches!(job["status"].as_str(), Some("done" | "cancelled"))
          })
          .await?;
        brief_job(&mut job);
        Ok(self.job_links(&base, job))
      }
      .await,
    )
  }

  #[tool(
    description = "Run many of a project's checks now as one batch, by tags (a check needs all of them) or ids, or all of them, from every location or some. Paused checks run only when listed by id. wait_for_batch returns the verdict.",
    output_schema = output("Batch"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn trigger_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TriggerChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "tags": p.tags, "checks": p.checks, "all": p.all, "locations": p.locations });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/batches"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A batch's verdict, at once: `pending` until every run settles, then `passed` or `failed`, with each run's status and error. To wait for it, use wait_for_batch.",
    output_schema = output("Batch"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_batch(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/batches/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until every run in a batch has settled, up to timeout_seconds (30 by default, at most 120), and return the batch as get_batch does. The server holds the call and answers the moment the last run finishes; if `status` is still `pending`, call again.",
    output_schema = output("Batch"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_batch(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/batches/{}", p.id);
        self
          .wait(&parts, &path, p.timeout_seconds, |batch| batch["status"] != "pending")
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Start a suite run: a ferridriver suite (JS/TS specs or Cucumber features) run across a location's workers. The run joins the suite its source names. Rerun an earlier run with rerun_of (only_failed for just the tests without a final pass), or name the manifest and listing `ferricheck run` uploaded. wait_for_suite_run returns the verdict.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn start_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StartSuiteRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "rerunOf": p.rerun_of, "onlyFailed": p.only_failed,
                           "manifest": p.manifest, "listing": p.listing, "mode": p.mode, "workdir": p.workdir,
                           "environment": p.environment, "location": p.location, "labels": p.labels,
                           "maxFailures": p.max_failures, "retries": p.retries, "workers": p.workers, "env": p.env });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/suite-runs"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Run a suite from files given here: specs (or Cucumber features), their ferridriver config and the fixtures they import, sent as text. It ships them as `ferricheck run` does, has a worker list the tests, and starts the suite run, answering with it; wait_for_suite_run returns the verdict and list_failing_tests what failed. Use it to run tests you just wrote when you have no shell. With a shell, run `ferricheck run` in the suite's directory instead: it ships node_modules and files of any size, and prints results as they arrive. Fails with the listing's problems (a file that does not load, an undefined step) before anything runs.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn run_suite_files(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RunSuiteFiles>,
  ) -> CallToolResult {
    plain(self.suite_from_files(&parts, p).await)
  }

  #[tool(
    description = "A project's recent suite runs, newest first, with their verdicts and counts; filter by suite, branch (a prefix) or status.",
    output_schema = output_items("SuiteRunSummary"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suite_runs(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuiteRuns>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!(
          "{base}/suite-runs{}",
          query(&[
            ("suite", p.suite.as_deref()),
            ("branch", p.branch.as_deref()),
            ("status", p.status.as_deref())
          ])
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's suites (each a ferridriver project in one repository directory, named by its source such as acme/web:e2e), failing first, each with its default branch's latest verdict, pass rate, flaky and muted tests over 30 days.",
    output_schema = output_items("Suite"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suites(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuites>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let suites = self.every(&parts, &format!("{base}/suites")).await?;
        Ok(items(suites))
      }
      .await,
    )
  }

  #[tool(
    description = "A suite's tests over its recent runs on its default branch: the flaky ones (failed then passed, or changing between passing and failing), the failing ones, or the slowest, with fail and flake rates, durations and mutes.",
    output_schema = output("SuiteTests"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suite_tests(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuiteTests>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let days = p.days.map(|days| days.to_string());
        let path = format!(
          "{base}/suites/{}/tests{}",
          p.suite,
          query(&[
            ("view", p.view.as_deref()),
            ("branch", p.branch.as_deref()),
            ("days", days.as_deref())
          ])
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Mute a suite's test with a reason, for days (14 by default, at most 90): it still runs and records its attempts, and its failures fail no run started while the mute lasts. Ask the user before muting.",
    output_schema = output("TestMute"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn mute_test(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MuteTest>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "reason": p.reason, "days": p.days });
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/tests/{}/mute", p.test),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "End a suite test's mute, so its failures fail runs again; answers with the test as it now stands.",
    output_schema = output("TestDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn unmute_test(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UnmuteTest>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/tests/{}/mute", p.test), None)
          .await?;
        self
          .call(&parts, Method::GET, &format!("{base}/tests/{}", p.test), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A suite run at once: `running` until every unit settles, then `passed`, `failed`, `not_judged` (the platform could not run some tests) or `cancelled`, with counts and units. To wait for it, use wait_for_suite_run.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/suite-runs/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until a suite run has its verdict, up to timeout_seconds (30 by default, at most 120), and return it as get_suite_run does. The server answers the moment the last unit settles; if `status` is still `running`, call again. list_failing_tests then says what failed.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/suite-runs/{}", p.id);
        self
          .wait(&parts, &path, p.timeout_seconds, |run| run["status"] != "running")
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The tests of a suite run that failed (and, with include_flaky, those that passed only on a retry), each with every attempt's status, error and artifact names.",
    output_schema = output_items("SuiteTest"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_failing_tests(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<FailingTests>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let outcomes = if p.include_flaky { "failed,flaky" } else { "failed" };
        let path = format!("{base}/suite-runs/{}/tests?outcome={outcomes}", p.id);
        let tests = self.every(&parts, &path).await?;
        Ok(items(tests))
      }
      .await,
    )
  }

  #[tool(
    description = "The screenshot comparisons of a suite run (suite_run_id) or a browser check (check_id) that need a decision: screenshots that changed from their baseline, new ones with no baseline yet, and ones that could not be taken, each with its diff ratio, branch, platform and review state, plus counts of all of them. Image links take the same credentials. review_visual_changes approves or rejects them.",
    output_schema = output("VisualComparisons"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_visual_changes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<VisualChanges>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = |field: &str, value: &Option<String>| -> Result<Option<uuid::Uuid>, Failure> {
          value
            .as_deref()
            .map(|v| {
              v.parse::<uuid::Uuid>().map_err(|_| Failure {
                field: Some(field.to_owned()),
                ..Failure::new("invalid", format!("{field} is an id"))
              })
            })
            .transpose()
        };
        let mut query = Vec::new();
        if let Some(run) = id("suite_run_id", &p.suite_run_id)? {
          query.push(format!("suiteRun={run}"));
        }
        if let Some(check) = id("check_id", &p.check_id)? {
          query.push(format!("check={check}"));
        }
        match p.review.as_deref().unwrap_or("unreviewed") {
          "all" => {},
          review @ ("unreviewed" | "approved" | "rejected") => query.push(format!("review={review}")),
          _ => {
            return Err(Failure {
              field: Some("review".to_owned()),
              ..Failure::new("invalid", "review is unreviewed, approved, rejected or all")
            });
          },
        }
        let path = format!("{base}/visual/comparisons?{}", query.join("&"));
        let changes = self.call(&parts, Method::GET, &path, None).await?;
        let links = changes["items"]
          .as_array()
          .into_iter()
          .flatten()
          .filter(|item| item["images"]["actual"].as_bool() == Some(true))
          .filter_map(|item| {
            let id = item["id"].as_str()?;
            let name = item["name"].as_str().unwrap_or("screenshot");
            Some(ContentBlock::resource_link(
              Resource::new(
                format!("{}{base}/visual/comparisons/{id}/images/actual", self.base),
                format!("{name} (actual)"),
              )
              .with_description("The screenshot taken; fetch it with the same credentials.")
              .with_mime_type("image/png"),
            ))
          })
          .take(20)
          .collect();
        Ok((changes, links))
      }
      .await,
    )
  }

  #[tool(
    description = "Approve or reject screenshot comparisons from list_visual_changes. Approving makes each screenshot the baseline for its branch, so the next run compares against it; rejecting keeps the baseline and marks the change as a regression. It changes nothing on the first call and answers with the plan and a confirmation token: show the user the plan and each screenshot, and only once they approve call again with `confirmation`.",
    output_schema = output("ReviewOutcome"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn review_visual_changes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ReviewVisualChanges>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        if !matches!(p.decision.as_str(), "approve" | "reject") {
          return Err(Failure {
            field: Some("decision".to_owned()),
            ..Failure::new("invalid", "decision is approve or reject")
          });
        }
        let body = json!({ "comparisons": p.comparisons, "decision": p.decision, "comment": p.comment,
                           "confirmation": p.confirmation });
        self
          .call(&parts, Method::POST, &format!("{base}/visual/review"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Move a branch's approved baselines onto the project's default branch once the branch is merged, replacing the default branch's for the same screenshots. Use dry_run first. It changes nothing on the first call and answers with the plan and a confirmation token: show the user the plan, and only once they approve call again with `confirmation`.",
    output_schema = output("MergeOutcome"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn merge_visual_baselines(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MergeVisualBaselines>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "branch": p.branch, "dryRun": p.dry_run, "confirmation": p.confirmation });
        self
          .call(&parts, Method::POST, &format!("{base}/visual/merge"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The organizations the credentials reach, each with its slug (which every tool takes as `org` when there is more than one), the caller's role there, the scopes it holds, the projects it reaches, and why it holds nothing there if it does not.",
    output_schema = output_items("WhoAmIOrg"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_organizations(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(self.organizations(&parts).await.map(|orgs| items(Value::Array(orgs))))
  }

  #[tool(
    description = "The projects the credentials reach, each with its organization (`org`) and slug (which every project tool takes as `project`), the caller's role and rights there, and counts of its checks, failing checks, open incidents, environments and tunnels. Without `org`, every organization's.",
    output_schema = output_items("Project"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_projects(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let named = endpoint(&parts).0.org.is_some()
          || parts
            .extensions
            .get::<NamedOrg>()
            .is_some_and(|named| named.0.is_some());
        let orgs = if named {
          vec![self.org(&parts).await?]
        } else {
          self
            .organizations(&parts)
            .await?
            .iter()
            .filter(|org| org["refused"].is_null())
            .filter_map(|org| org["slug"].as_str().map(str::to_owned))
            .collect()
        };
        let mut all = Vec::new();
        for org in orgs {
          let projects = self.every(&parts, &format!("/api/v1/orgs/{org}/projects")).await?;
          for mut project in projects.as_array().cloned().unwrap_or_default() {
            project["org"] = Value::String(org.clone());
            all.push(project);
          }
        }
        Ok(items(Value::Array(all)))
      }
      .await,
    )
  }

  #[tool(
    description = "One project: its name, description, default access, the caller's role and rights there, and its counts.",
    output_schema = output("Project"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_project(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self.call(&parts, Method::GET, &base, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "What a project still needs set up, of the steps the credentials may act on: a check, a run that passed, somewhere for alerts to go, a teammate, CI or an agent, and a browser session an agent opened. Each step is done because the thing exists, whoever made it; tell the user what is left.",
    output_schema = output("Setup"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_project_setup(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self.call(&parts, Method::GET, &format!("{base}/setup"), None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Move checks to another project, with their runs, incidents and status page components; their environments map by name. All move or none: one needing a browser file or tunnel the target lacks, or managed by deploy, is refused with why. Run it with dry_run first and show the user each check's warnings and refusals.",
    output_schema = output("MovePlan"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn move_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MoveChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "checks": p.checks, "to": p.to, "environments": p.environments, "tunnel": p.tunnel,
                           "dryRun": p.dry_run });
        self
          .call(&parts, Method::POST, &format!("{base}/checks/move"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's environments (staging, production), with their ids and how many checks run in each.",
    output_schema = output_items("Environment"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_environments(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let environments = self.every(&parts, &format!("{base}/environments")).await?;
        Ok(items(environments))
      }
      .await,
    )
  }

  #[tool(
    description = "Variables checks read as {{NAME}} or process.env.NAME. kind is plain (value shown) or secret (value never shown). With project: what its checks read, its own (level project), its environments' (level environment) and the organization's (level organization); a value a more specific one hides carries hiddenBy, and with environment only what checks in it read. Without project: the organization's own and every project's. usedBy counts the checks that read each; lastUsedAt is when a run last received it.",
    output_schema = output_items("Variable"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_variables(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListVariables>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let path = match (&p.project, &p.environment) {
          (Some(_), Some(environment)) => format!(
            "{base}/variables?environment={}",
            url::form_urlencoded::byte_serialize(environment.as_bytes()).collect::<String>()
          ),
          _ => format!("{base}/variables"),
        };
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  /// The variable of `name` defined exactly at the scope a tool names, from
  /// the list that scope's checks read.
  async fn variable_at(
    &self,
    parts: &http::request::Parts,
    base: &str,
    project: Option<&str>,
    environment: Option<&str>,
    name: &str,
  ) -> Result<Option<Value>, Failure> {
    let query = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();
    let path = match project {
      Some(_) => format!("{base}/variables"),
      None => format!("{base}/variables?q={query}&limit=200"),
    };
    let listed = self.call(parts, Method::GET, &path, None).await?;
    let rows = listed.get("items").cloned().unwrap_or(listed);
    let level = match (project, environment) {
      (Some(_), Some(_)) => "environment",
      (Some(_), None) => "project",
      (None, _) => "organization",
    };
    Ok(rows.as_array().into_iter().flatten().find_map(|row| {
      (row["name"] == name && row["level"] == level && row["environmentId"].as_str() == environment)
        .then(|| row.clone())
    }))
  }

  #[tool(
    description = "Set a variable, creating it when the scope has none of that name. A plain one is shown in clear everywhere. With secret true its value is sealed: redacted from every run, artifact and answer, and never shown again. A secret whose value lives in one of the organization's secret stores takes store and reference instead of a value, so the value never passes through this conversation; prefer that for credentials a person holds.",
    output_schema = output("Variable"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn set_variable(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SetVariable>,
  ) -> CallToolResult {
    plain(
      async {
        let secret = p.secret || p.store.is_some();
        let value = match (&p.value, &p.store) {
          (Some(_), Some(_)) => {
            return Err(Failure {
              field: Some("value".to_owned()),
              ..Failure::new("invalid", "give a value or a store and reference, not both")
            });
          },
          (Some(value), None) => value.clone(),
          (None, Some(_)) => String::new(),
          (None, None) => {
            return Err(Failure {
              field: Some("value".to_owned()),
              ..Failure::new("invalid", "give a value, or for a secret a store and reference")
            });
          },
        };
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let existing = self
          .variable_at(
            &parts,
            &base,
            p.project.as_deref(),
            p.environment_id.as_deref(),
            &p.name,
          )
          .await?;
        let kind = if secret { "secret" } else { "plain" };
        if let Some(row) = existing {
          let id = row["id"].as_str().unwrap_or_default();
          let body = json!({ "kind": kind, "value": value, "store": p.store, "reference": p.reference });
          self
            .call(&parts, Method::PATCH, &format!("{base}/variables/{id}"), Some(body))
            .await
        } else {
          let body = json!({ "name": p.name, "kind": kind, "value": value, "store": p.store,
                             "reference": p.reference, "environmentId": p.environment_id });
          self
            .call(&parts, Method::POST, &format!("{base}/variables"), Some(body))
            .await
        }
      }
      .await,
    )
  }

  #[tool(
    description = "Create a project in the organization, with the person who connected the agent as its admin. Needs projects:write, and the person's role must let them create projects there.",
    output_schema = output("Project"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_project(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateProject>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut body = json!({ "name": p.name, "slug": p.slug, "description": p.description.unwrap_or_default() });
        if let Some(access) = p.default_access {
          body["defaultAccess"] = Value::String(access);
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("/api/v1/orgs/{org}/projects"),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Create an environment in a project (staging, production): checks in it read its variables over the project's.",
    output_schema = output("Environment"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateEnvironment>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/environments"),
            Some(json!({ "name": p.name })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Rename one of a project's environments.",
    output_schema = output("Environment"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn rename_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RenameEnvironment>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::PATCH,
            &format!("{base}/environments/{}", p.id),
            Some(json!({ "name": p.name })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Delete one of a project's environments with its variables. Refused while a check runs in it or a CI trust policy releases it. Say what it removes before deleting.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn delete_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/environments/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "Delete a variable, plain or secret, and answer with what was deleted. Refused while a check or location reads it and nothing broader defines its name; when a broader value exists, refused unless fallback is true, and the refusal names the checks and what they would read. Say what it changes before deleting.",
    output_schema = output("Variable"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn delete_variable(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<DeleteVariable>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let row = self
          .variable_at(
            &parts,
            &base,
            p.project.as_deref(),
            p.environment_id.as_deref(),
            &p.name,
          )
          .await?
          .ok_or_else(|| Failure::new("not_found", format!("there is no variable {} at that scope", p.name)))?;
        let id = row["id"].as_str().unwrap_or_default();
        self
          .call(
            &parts,
            Method::DELETE,
            &format!("{base}/variables/{id}?fallback={}", p.fallback),
            None,
          )
          .await?;
        Ok(row)
      }
      .await,
    )
  }

  #[tool(
    description = "A project's tunnels: each reaches the hosts its allowlist names on the network its agent runs in. A session given one with create_session reaches those hosts.",
    output_schema = output_items("Tunnel"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_tunnels(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/tunnels");
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "One of a project's tunnels, by id or name, with its agents: `status` is `online`, `degraded` (an agent short of sockets, or many recent connections failing), `offline`, `never_connected` or `closed`; `recent` counts the last hour's connections and failures. A check run that failed because its tunnel had no agent reads `error` with cause `tunnel_offline` and is not judged, so look here before blaming the target.",
    output_schema = tunnel_detail(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_tunnel(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = if p.id.parse::<uuid::Uuid>().is_ok() {
          p.id.clone()
        } else {
          let tunnels = self.every(&parts, &format!("{base}/tunnels")).await?;
          tunnels
            .as_array()
            .and_then(|all| {
              all
                .iter()
                .find(|tunnel| tunnel["name"] == p.id.trim().to_ascii_lowercase().as_str())
            })
            .and_then(|tunnel| tunnel["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| Failure::new("not_found", format!("the project has no tunnel {}", p.id)))?
        };
        let tunnel = self
          .call(&parts, Method::GET, &format!("{base}/tunnels/{id}"), None)
          .await?;
        let agents = self.every(&parts, &format!("{base}/tunnels/{id}/agents")).await?;
        Ok(json!({ "tunnel": tunnel, "agents": agents }))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser files: storage states a browser check starts signed in with (`config.context.storageState`) and HAR archives it answers requests from (`config.context.har.archive`), by name, with what each holds and the checks using it. Their content never leaves the server; to add one, ask the user to upload it in the web app.",
    output_schema = output_items("BrowserFile"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_browser_files(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/browser-files");
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Share a run, a suite run, an incident or an ended session's recording with someone outside the organization: a link (`url`, shown this once) that opens without signing in, read only, showing what the project's own page shows of that one object and nothing else, until `expiresAt` or until revoke_share_link. Only share when the user asked to.",
    output_schema = output("ShareLink"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_share_link(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateShareLink>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/share-links"),
            Some(json!({ "kind": p.kind, "objectId": p.object_id, "expiresInDays": p.expires_in_days })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's share links, newest first: what each shares, who made it, whether it is active, expired or revoked, and when it was last opened. Links themselves are never listed.",
    output_schema = output_items("ShareLink"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_share_links(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        Ok(items(self.every(&parts, &format!("{base}/share-links")).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Revoke a share link by its id from list_share_links: it stops opening at once.",
    output_schema = output("ShareLink"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn revoke_share_link(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/share-links/{}", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser profiles: sign-ins a session given `profile` starts from and writes back when it ends, so an agent stays signed in from one session to the next. Each says what it holds (cookies, origins) and which open session writes it now; its content never leaves the server.",
    output_schema = output_items("BrowserProfile"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_browser_profiles(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        Ok(items(self.every(&parts, &format!("{base}/browser-profiles")).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Forget every cookie and origin a browser profile holds, so the next session on it starts signed out. Refused while a session writes it: end that session first.",
    output_schema = output("BrowserProfile"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn clear_browser_profile(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ProfileByName>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let all = self.every(&parts, &format!("{base}/browser-profiles")).await?;
        let id = all
          .as_array()
          .into_iter()
          .flatten()
          .find(|profile| profile["name"] == p.name.as_str())
          .and_then(|profile| profile["id"].as_str().map(str::to_owned))
          .ok_or_else(|| Failure {
            field: Some("name".to_owned()),
            ..Failure::new("invalid", format!("the project has no profile called {}", p.name))
          })?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/browser-profiles/{id}/clear"),
            Some(json!({})),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Locations checks can run from, with their ids, slugs, how many runners are online and their grant: the projects whose work each runs (every project, or the ones named). Pass project to list only the locations that project may use; a check, test, suite run or session naming another is refused.",
    output_schema = output_items("Location"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_locations(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListLocations>,
  ) -> CallToolResult {
    plain(
      async {
        let path = match p.project.as_deref() {
          Some(project) => format!("{}/locations", self.in_project(&parts, project).await?),
          None => format!("/api/v1/orgs/{}/locations", self.org(&parts).await?),
        };
        let locations = self.every(&parts, &path).await?;
        Ok(items(locations))
      }
      .await,
    )
  }

  #[tool(
    description = "Sync a project's declared checks (create, update, delete by key), as `ferricheck deploy` does. Use dry_run first. A deploy that deletes checks changes nothing and answers with the plan and a confirmation token: show the user the plan, and only once they approve call again with `confirmation`.",
    output_schema = output("DeployResult"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
  )]
  async fn deploy(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Deploy>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let checks: Vec<Value> = p.checks.into_iter().map(|check| check.0).collect();
        let body = json!({ "environment": p.environment, "variables": p.variables,
                           "secrets": p.secrets, "environments": p.environments, "checks": checks, "dryRun": p.dry_run,
                           "confirmation": p.confirmation });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/deploy"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Open a browser on one of the organization's runners and get a URL to drive it with: `connect.url` is a CDP WebSocket (kind `cdp`) or an MCP endpoint (kind `mcp`) that needs no other credentials until `connect.expiresAt`. Waits, up to `timeout_seconds`, for a runner with room and for the browser to be ready. Refused when the plan's sessions are all in use (`quota_exceeded`: end one) or no runner had room in time (`no_capacity`: try again later); end_session releases it, and it ends on its own when unused for its idle timeout. Anyone in the project can watch it live on the web app's sessions page.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "kind": p.kind, "browser": p.browser.as_deref().unwrap_or("chromium"),
                           "locationId": p.location_id, "url": p.url,
                           "name": p.name, "idleSeconds": p.idle_seconds, "maxSeconds": p.max_seconds,
                           "tunnelId": p.tunnel_id, "labels": p.labels, "browserFile": p.browser_file,
                           "profile": p.profile, "profileReadOnly": p.profile_read_only.unwrap_or(false),
                           "proxy": p.proxy.as_ref().map(|server| json!({ "server": server,
                                                                          "credentials": p.proxy_credentials })),
                           "record": p.record });
        let budget = Duration::from_secs(u64::from(p.timeout_seconds.unwrap_or(30)));
        let deadline = Instant::now() + budget;
        // One key for every attempt, so an answer lost on the way is not a
        // second session.
        let key = uuid::Uuid::new_v4().to_string();
        // A runner frees a browser when another session ends: admission
        // looks for one for a few seconds each time, and is asked again
        // while the budget lasts, as `ferricheck session open` does.
        let created = loop {
          let sent = self
            .send(
              &parts,
              Method::POST,
              &format!("{base}/sessions"),
              Some(body.clone()),
              Some(&key),
            )
            .await;
          match sent {
            Err(refused) if refused.code == "no_capacity" && Instant::now() < deadline => {
              tokio::time::sleep(NO_CAPACITY_RETRY.min(deadline.saturating_duration_since(Instant::now()))).await;
            },
            sent => break sent?,
          }
        };
        let id = created["id"].as_str().unwrap_or_default().to_owned();
        let left = deadline.saturating_duration_since(Instant::now());
        let mut ready = self
          .wait(
            &parts,
            &format!("{base}/sessions/{id}"),
            Some(u32::try_from(left.as_secs()).unwrap_or(u32::MAX).max(1)),
            |session| !matches!(session["status"].as_str(), Some("queued" | "starting")),
          )
          .await?;
        // The URL is minted once, with the answer that created the session.
        ready["connect"] = created["connect"].clone();
        Ok(ready)
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser sessions, newest first: who started each, its kind, status and why it ended.",
    output_schema = output_items("BrowserSession"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_sessions(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSessions>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let query = {
          let mut query = url::form_urlencoded::Serializer::new(String::new());
          if let Some(status) = &p.status {
            query.append_pair("status", status);
          }
          if let Some(label) = &p.label {
            query.append_pair("label", label);
          }
          query.finish()
        };
        let page = self
          .call(&parts, Method::GET, &format!("{base}/sessions?{query}"), None)
          .await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "End a browser session and free its runner's browser. Connections to it close. Answers once the runner has stopped it, with what its replay kept; a session still `live` with `stopRequested` after 15 seconds is ending, and get_session shows when it has.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn end_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/sessions/{}", p.id);
        let mut session = self
          .call(&parts, Method::POST, &format!("{path}/end"), Some(json!({})))
          .await?;
        // The runner stops the browser and keeps its replay after the
        // request; an agent told only `live` would poll for it.
        let deadline = Instant::now() + SESSION_END_WAIT;
        while !session_settled(&session) && Instant::now() < deadline {
          tokio::time::sleep(Duration::from_millis(500)).await;
          session = self.call(&parts, Method::GET, &path, None).await?;
        }
        Ok(session)
      }
      .await,
    )
  }

  #[tool(
    description = "Delegate writing a browser check to ferricheck's built-in agent. It opens a browser at the location (a session the team can watch and take over), walks the journey from url, writes the check in the project's style, runs it until it passes and proposes it: nothing is saved until a person approves it with approve_agent_action. Credentials are variable names from list_variables, typed by the runner so no model sees their values. Follow it with get_agent_run. Counts against the organization's agent credit.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn start_agent_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StartAgentRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/agent-runs"),
            Some(json!({ "goal": p.goal, "url": p.url, "locationId": p.location_id, "credentials": p.credentials })),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A run of the built-in agent: its status (`queued`, `running`, `paused` while a person has its browser, `succeeded`, `failed`, `stopped` at its budget, `cancelled`), why it stopped, its summary, cost and budget, its transcript, and the actions it took or proposes, each `pending` until a person decides. With wait_seconds it answers once the run is over or the time is up.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_agent_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<GetAgentRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/agent-runs/{}", p.id);
        let deadline =
          Instant::now() + Duration::from_secs(u64::from(p.wait_seconds.unwrap_or(0).min(MAX_TOOL_WAIT_SECONDS)));
        loop {
          let run = self.call(&parts, Method::GET, &path, None).await?;
          let over = !matches!(run["status"].as_str(), Some("queued" | "running" | "paused"));
          if over || Instant::now() >= deadline {
            return Ok(run);
          }
          tokio::time::sleep(Duration::from_secs(2)).await;
        }
      }
      .await,
    )
  }

  #[tool(
    description = "Approve or reject an action the built-in agent proposed (an agent run's `actions` with status `pending`): saving the check it wrote, repairing a check, resolving or attaching an incident, publishing to a status page. Approving carries it out at once, as the agent would have; do it only once the user has seen the action's summary and diff and agreed.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = true)
  )]
  async fn approve_agent_action(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ApproveAgentAction>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let decision = if p.approve { "approve" } else { "reject" };
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/agent-runs/{}/actions/{}/{decision}", p.run_id, p.action_id),
            Some(json!({ "note": p.note })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A browser session: its status (`queued`, `starting`, `live`, `ended`, `cancelled`, `failed`, `no_runner`), who is connected and who holds control of its live view, when it ends by itself (`endsAt`), and once ended, why and what its replay kept.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/sessions/{}", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A fresh connect URL for a `cdp` or `mcp` session, when the one create_session returned has expired: its endpoint with a token good for this session alone until `expiresAt`, never past the session's end.",
    output_schema = output("ConnectUrl"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn connect_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ConnectSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{}/connect", p.id),
            Some(json!({ "ttlSeconds": p.ttl_seconds })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Move a browser session's time limit later by `seconds`, within the plan's longest session; refused past it with how much is left.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn extend_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ExtendSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{}/extend", p.id),
            Some(json!({ "seconds": p.seconds })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Ask a person to do something in a browser session you cannot, such as a sign-in with a one-time code or a CAPTCHA, and wait for them. The instructions show on the session's page in the web app (`liveUrl`, give it to the person) with Done and Give up. Answers `done`, `gave_up`, `ended` (the session ended first) or, past `timeout_seconds`, `pending`: call again with `request_id` to keep waiting.",
    output_schema = output("PersonRequest"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn request_human(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RequestHuman>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let request = match (&p.request_id, &p.instructions) {
          (Some(request), _) => request.clone(),
          (None, Some(instructions)) => {
            let asked = self
              .call(
                &parts,
                Method::POST,
                &format!("{base}/sessions/{}/human", p.id),
                Some(json!({ "instructions": instructions })),
              )
              .await?;
            asked["id"].as_str().unwrap_or_default().to_owned()
          },
          (None, None) => {
            return Err(Failure::new(
              "invalid",
              "say what the person is to do in `instructions`, or name a pending `request_id`",
            ));
          },
        };
        let budget = p
          .timeout_seconds
          .unwrap_or(DEFAULT_HUMAN_WAIT_SECONDS)
          .clamp(1, MAX_HUMAN_WAIT_SECONDS);
        self
          .wait_for(
            &parts,
            &format!("{base}/sessions/{}/human/{request}", p.id),
            budget,
            |answer| answer["answer"] != "pending",
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The incidents inbox: incidents of every project the credentials reach, or of the projects named, newest first. Each carries its projectSlug for get_incident.",
    output_schema = output_items("Incident"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_org_incidents(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListOrgIncidents>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("status", p.status.as_deref()), ("q", p.search.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        let path = format!("/api/v1/orgs/{org}/incidents{}", query(&pairs));
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's alert channels: each one's kind, a summary without credentials, its health (healthy, failing, untested or off) with its latest delivery, and how many routes, escalation policies and open incidents use it. Channels are the organization's and change in its Alerts.",
    output_schema = output_items("Channel"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_channels(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let channels = self.every(&parts, &format!("/api/v1/orgs/{org}/channels")).await?;
        Ok(items(channels))
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's escalation policies: each one's steps (minutes after the step before, and the channels, schedules and members each pages), how many times it repeats while nobody acknowledges, its acknowledgement timeout, and how many routes send to it.",
    output_schema = output_items("EscalationPolicy"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_escalation_policies(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let policies = self
          .every(&parts, &format!("/api/v1/orgs/{org}/escalation-policies"))
          .await?;
        Ok(items(policies))
      }
      .await,
    )
  }

  #[tool(
    description = "Who is on call: each of the organization's on-call schedules with whoever is on call now and until when, who takes over next, and whether the week ahead has a gap with nobody on call.",
    output_schema = output_items("Schedule"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn who_is_on_call(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let schedules = self.every(&parts, &format!("/api/v1/orgs/{org}/schedules")).await?;
        Ok(items(schedules))
      }
      .await,
    )
  }

  #[tool(
    description = "Put someone on call in a schedule for a while, over every layer: to take cover for a shift, or hand one over. A member in the schedule's rotations may put themselves; admins may put anyone.",
    output_schema = output("ScheduleDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_override(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateOverride>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let schedules = self.every(&parts, &format!("/api/v1/orgs/{org}/schedules")).await?;
        let schedule = schedules
          .as_array()
          .into_iter()
          .flatten()
          .find(|s| s["id"] == p.schedule.as_str() || s["name"] == p.schedule.as_str())
          .and_then(|s| s["id"].as_str().map(str::to_owned))
          .ok_or_else(|| Failure {
            field: Some("schedule".to_owned()),
            ..Failure::new("invalid", format!("no schedule is named {}", p.schedule))
          })?;
        let detail = self
          .call(
            &parts,
            Method::GET,
            &format!("/api/v1/orgs/{org}/schedules/{schedule}"),
            None,
          )
          .await?;
        let wanted = p.member.trim().to_lowercase();
        let user = detail["layers"]
          .as_array()
          .into_iter()
          .flatten()
          .flat_map(|layer| layer["members"].as_array().into_iter().flatten())
          .find(|m| m["name"].as_str().is_some_and(|name| name.to_lowercase() == wanted))
          .map(|m| m["userId"].clone())
          .ok_or_else(|| Failure {
            field: Some("member".to_owned()),
            ..Failure::new(
              "invalid",
              format!("nobody named {} is in the schedule's rotations", p.member),
            )
          })?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("/api/v1/orgs/{org}/schedules/{schedule}/overrides"),
            Some(json!({ "userId": user, "startsAt": p.starts_at, "endsAt": p.ends_at })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The delivery log, newest first: every message sent to a channel or to the organization's admins, with its status (queued, retrying, delivered, failed, not_sent), what the far end answered, and the incident it was about. Narrow it by project, status or channel.",
    output_schema = output_items("Delivery"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_deliveries(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListDeliveries>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("channel", p.channel.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        pairs.extend(p.status.iter().map(|status| ("status", Some(status.as_str()))));
        let path = format!("/api/v1/orgs/{org}/deliveries{}", query(&pairs));
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "Who an incident is paging and what reached them: each route's escalation (the policy as it was when the incident opened, the step and round it is at, whom it pages next and when, or held by a mute or maintenance) and every delivery about the incident with its status.",
    output_schema = output("Paging"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_incident_paging(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/incidents/{}/paging", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Where a project's incidents and tunnel alerts are announced: its own alert routes, then the organization's (projectId null), which cover every project and change only in the organization's Alerts. Each says what it covers (covers, severities, subject) and names its channel or policy as targetName; every route that covers an incident pages, and the organization's fallback route takes what none covers. A route with a key is managed by the project's deploy file.",
    output_schema = output_items("Route"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_alert_routes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let routes = self.every(&parts, &format!("{base}/alert-routes")).await?;
        Ok(items(routes))
      }
      .await,
    )
  }

  #[tool(
    description = "Add an alert route to a project: its incidents (every check's, those with some tags, or one check's, of some severities) go to a channel or start an escalation policy, both named as the organization names them; or, with subject infrastructure, its tunnels' alerts go to a channel. Needs a project admin.",
    output_schema = output("Route"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RouteFields>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = self.route_body(&parts, &p).await?;
        self
          .call(&parts, Method::POST, &format!("{base}/alert-routes"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Replace one of a project's alert routes: where it sends and what it covers. The organization's routes are changed in the organization's Alerts.",
    output_schema = output("Route"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateRoute>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.route.project).await?;
        let body = self.route_body(&parts, &p.route).await?;
        self
          .call(
            &parts,
            Method::PUT,
            &format!("{base}/alert-routes/{}", p.id),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Remove one of a project's alert routes; its channel or policy stops hearing about what it covered.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/alert-routes/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's maintenance windows, then the organization's (projectId null), which silence every project and change only on the organization's page. During one, checks run and record but alert nobody.",
    output_schema = output_items("MaintenanceWindow"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_maintenance_windows(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let windows = self.every(&parts, &format!("{base}/maintenance")).await?;
        Ok(items(windows))
      }
      .await,
    )
  }

  #[tool(
    description = "Schedule a maintenance window in a project, once or repeating daily or weekly, over every check in it, its checks with some tags, or the checks named. Needs a project admin.",
    output_schema = output("MaintenanceWindow"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WindowFields>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/maintenance"),
            Some(window_body(&p)),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Replace one of a project's maintenance windows.",
    output_schema = output("MaintenanceWindow"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateWindow>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.window.project).await?;
        self
          .call(
            &parts,
            Method::PUT,
            &format!("{base}/maintenance/{}", p.id),
            Some(window_body(&p.window)),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Remove one of a project's maintenance windows; alerts resume at once if it was active.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/maintenance/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }
}

impl Mcp {
  /// The organization's channels and escalation policies.
  async fn alert_targets(&self, parts: &http::request::Parts) -> Result<(Value, Value), Failure> {
    let org = self.org(parts).await?;
    let channels = self.every(parts, &format!("/api/v1/orgs/{org}/channels")).await?;
    let policies = self
      .every(parts, &format!("/api/v1/orgs/{org}/escalation-policies"))
      .await?;
    Ok((channels, policies))
  }

  /// A route as the API takes it, its channel or policy found by name or id.
  async fn route_body(&self, parts: &http::request::Parts, route: &RouteFields) -> Result<Value, Failure> {
    let (channels, policies) = self.alert_targets(parts).await?;
    let find = |list: &Value, named: Option<&str>, field: &str| -> Result<Value, Failure> {
      let Some(named) = named else {
        return Ok(Value::Null);
      };
      let found: Vec<&Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["id"] == named || target["name"] == named)
        .collect();
      match found.as_slice() {
        [one] => Ok(one["id"].clone()),
        [] => Err(Failure {
          field: Some(field.to_owned()),
          ..Failure::new("invalid", format!("no {field} is named {named}"))
        }),
        _ => Err(Failure {
          field: Some(field.to_owned()),
          ..Failure::new(
            "invalid",
            format!("more than one {field} is named {named}; give its id"),
          )
        }),
      }
    };
    Ok(json!({
      "channelId": find(&channels, route.channel.as_deref(), "channel")?,
      "policyId": find(&policies, route.policy.as_deref(), "policy")?,
      "checkId": route.check_id,
      "tags": route.tags,
      "severities": route.severities,
      "subject": route.subject,
      "events": route.events,
    }))
  }
}

fn window_body(window: &WindowFields) -> Value {
  json!({
    "name": window.name,
    "startsAt": window.starts_at,
    "endsAt": window.ends_at,
    "checkIds": window.check_ids,
    "tags": window.tags,
    "recurrence": window.recurrence.as_deref().unwrap_or("none"),
    "timezone": window.timezone,
  })
}

fn deleted() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["deleted"],
    "properties": { "deleted": { "type": "string", "description": "The id of what was removed." } },
  }))
}

/// Resource links arrived in protocol 2025-06-18; an older client is not
/// sent a content type it cannot read.
fn for_version(mut result: CallToolResult, version: Option<&ProtocolVersion>) -> CallToolResult {
  if version.is_some_and(|version| *version < ProtocolVersion::V_2025_06_18) {
    result
      .content
      .retain(|block| !matches!(block, ContentBlock::ResourceLink(_)));
  }
  result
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
    let tools = self
      .tool_router
      .list_all()
      .into_iter()
      .filter(|tool| scopes.is_some_and(|scopes| tool_allowed(&tool.name, scopes)))
      .map(|tool| scoped(tool, &scope))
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
  Mcp::tool_router()
    .list_all()
    .into_iter()
    .map(|tool| scoped(tool, &McpScope::default()))
    .collect()
}

/// Every tool as `/mcp/{org}/{project}` lists it, without the arguments the
/// endpoint fixes: what the built-in agent is given, acting in one project.
#[must_use]
pub fn project_tools() -> Vec<Tool> {
  let scope = McpScope {
    org: Some(String::new()),
    project: Some(String::new()),
  };
  Mcp::tool_router()
    .list_all()
    .into_iter()
    .map(|tool| scoped(tool, &scope))
    .collect()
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
  let tool_router = Mcp::tool_router();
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

  use super::{Mcp, Scope, Scopes, for_version, tool_allowed};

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
      assert!(
        !super::session_settled(&serde_json::json!({ "status": status })),
        "{status}"
      );
    }
    for status in ["ended", "cancelled", "failed", "no_runner"] {
      assert!(
        super::session_settled(&serde_json::json!({ "status": status })),
        "{status}"
      );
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
    super::brief_job(&mut job);
    assert!(job.get("progress").is_none(), "{job}");
    assert_eq!(job["result"]["detail"]["steps"], steps);
    let outcome = &job["result"]["results"]["finished"][0]["event"]["outcome"];
    assert!(outcome.get("steps").is_none() && outcome["status"] == "passed", "{job}");
    let mut running = serde_json::json!({ "status": "leased", "progress": steps });
    super::brief_job(&mut running);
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
    super::brief_job(&mut job);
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
    super::brief_previews(&mut job);
    let preview = job["result"]["detail"]["response"]["bodyPreview"].as_str().unwrap();
    assert!(preview.len() < super::AGENT_BODY_PREVIEW + 64, "{}", preview.len());
    let mut step = serde_json::json!({
      "exchange": { "hops": [
        { "status": 302, "headers": [["location", "/next"]] },
        { "status": 200, "headers": [["content-type", "application/json"]] },
      ] },
      "response": { "headers": [["content-type", "application/json"]] },
    });
    super::brief_previews(&mut step);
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
      let (_, method, path) = super::TOOL_ROUTES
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
