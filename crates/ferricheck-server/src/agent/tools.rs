//! What each kind of run may call, and what happens when it does.
//!
//! ferricheck's own tools are the MCP server's, their definitions taken
//! from its registry as `/mcp/{org}/{project}` lists them and their calls
//! sent through that endpoint, so the agent has no tool surface of its
//! own. Each kind of run gets a fixed set: the whole registry is about
//! ninety tools, and the few a run needs fit in a few thousand tokens of
//! cached prefix where the whole set would not. The browser's tools wrap
//! ferridriver's on the run's session with fixed schemas, so the prefix is
//! the same whether or not a browser is open yet. The rest are the
//! harness's: typing a credential, reporting findings, finishing.
//!
//! Every call passes the gate first. Reading and running are carried out.
//! A change to a check, to an incident, or to what customers see is
//! carried out only when the project's autonomy allows it, and is
//! otherwise kept as a proposal a person approves. The gate reads the
//! run's kind and the autonomy the run started with, never anything the
//! conversation says.

use serde_json::{Value, json};

use super::{Autonomy, Kind};

/// What a call does, which decides whether it goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
  /// Reads, and changes nothing.
  Read,
  /// Starts work that changes nothing anyone relies on: a test of an
  /// unsaved definition, a run of a check, a comment on the incident.
  Work,
  /// Saves or changes a check.
  Check,
  /// Changes an incident: its state, its parent, its postmortem.
  Incident,
  /// Tells customers: a status page.
  Customer,
  /// Reads or drives the run's browser.
  Browser,
  /// The harness's own: typing a credential, findings, finishing.
  Harness,
}

/// What the gate decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
  Run,
  Propose,
}

/// The ferricheck tools an author run has, and what each does.
const AUTHOR_MCP: &[(&str, Class)] = &[
  ("list_checks", Class::Read),
  ("get_check", Class::Read),
  ("list_locations", Class::Read),
  ("list_tunnels", Class::Read),
  ("get_tunnel", Class::Read),
  ("list_variables", Class::Read),
  ("list_environments", Class::Read),
  ("get_session_evidence", Class::Read),
  ("export_session", Class::Read),
  ("test_check", Class::Work),
  ("wait_for_job", Class::Read),
  ("get_job", Class::Read),
  ("get_run", Class::Read),
  ("create_check", Class::Check),
  ("request_human", Class::Work),
];

/// The ferricheck tools an incident run has.
const INCIDENT_MCP: &[(&str, Class)] = &[
  ("get_incident", Class::Read),
  ("list_incidents", Class::Read),
  ("get_check", Class::Read),
  ("list_tunnels", Class::Read),
  ("get_tunnel", Class::Read),
  ("list_runs", Class::Read),
  ("get_run", Class::Read),
  ("get_run_context", Class::Read),
  ("get_run_network", Class::Read),
  ("get_run_screenshot", Class::Read),
  ("get_session_evidence", Class::Read),
  ("test_check", Class::Work),
  ("run_check", Class::Work),
  ("wait_for_job", Class::Read),
  ("get_job", Class::Read),
  ("comment_on_incident", Class::Work),
  ("update_check", Class::Check),
  ("acknowledge_incident", Class::Incident),
  ("update_incident", Class::Incident),
  ("resolve_incident", Class::Incident),
  ("write_postmortem", Class::Incident),
  ("list_status_pages", Class::Read),
  ("get_status_page", Class::Read),
  ("publish_incident", Class::Customer),
  ("post_status_update", Class::Customer),
  ("request_human", Class::Work),
];

/// The ferricheck tools an autonomous task run has.
const TASK_MCP: &[(&str, Class)] = &[
  ("list_tunnels", Class::Read),
  ("get_tunnel", Class::Read),
  ("list_variables", Class::Read),
  ("get_session_evidence", Class::Read),
  ("request_human", Class::Work),
];

/// The browser's tools, each the ferridriver tool it calls (or `"emulate"` for
/// session command dispatch).
pub const BROWSER: &[(&str, &str)] = &[
  ("browser_navigate", "navigate"),
  ("browser_snapshot", "snapshot"),
  ("browser_run_script", "run_script"),
  ("browser_run_bdd", "run_bdd"),
  ("browser_search_page", "search_page"),
  ("browser_page", "page"),
  ("browser_emulate", "emulate"),
  ("browser_diagnostics", "diagnostics"),
  ("browser_screenshot", "screenshot"),
  ("browser_webmcp_tools", "webmcp_tools"),
  ("browser_webmcp_call", "webmcp_call"),
];

/// Whether a call found under way when a run is taken over by another
/// replica may be made again: a read, or a call the API answers once for
/// its idempotency key. Anything else, a browser action above all, may
/// have happened, and is answered as interrupted instead.
#[must_use]
pub fn repeatable(kind: Kind, name: &str) -> bool {
  matches!(class(kind, name), Some(Class::Read))
    || name == "browser_snapshot"
    || name == "browser_search_page"
    || name == "browser_screenshot"
    || name == "browser_webmcp_tools"
    || name == "recent_changes"
    || takes_idempotency_key(name)
}

fn mcp_tools(kind: Kind) -> &'static [(&'static str, Class)] {
  match kind {
    Kind::Author => AUTHOR_MCP,
    Kind::Incident => INCIDENT_MCP,
    Kind::Task => TASK_MCP,
  }
}

fn harness_tools(kind: Kind) -> &'static [&'static str] {
  match kind {
    Kind::Author | Kind::Task => &["fill_secret", "finish"],
    Kind::Incident => &["recent_changes", "report_findings", "fill_secret", "finish"],
  }
}

/// What `name` does in a run of `kind`, if the run has it at all.
#[must_use]
pub fn class(kind: Kind, name: &str) -> Option<Class> {
  if let Some((_, class)) = mcp_tools(kind).iter().find(|(tool, _)| *tool == name) {
    return Some(*class);
  }
  if BROWSER.iter().any(|(tool, _)| *tool == name) {
    return Some(Class::Browser);
  }
  harness_tools(kind).contains(&name).then_some(Class::Harness)
}

/// Whether a call of `class` goes through now in a run of `kind` started
/// under `autonomy`. An author run never saves a check itself: what it
/// writes waits for a person. Anything the API holds for a confirmation is
/// the harness's to propose, whatever this says.
#[must_use]
pub const fn gate(kind: Kind, autonomy: Autonomy, class: Class) -> Gate {
  match class {
    Class::Read | Class::Work | Class::Browser | Class::Harness => Gate::Run,
    Class::Check => match (kind, autonomy) {
      (Kind::Incident, Autonomy::Checks | Autonomy::Full) => Gate::Run,
      _ => Gate::Propose,
    },
    Class::Incident | Class::Customer => match autonomy {
      Autonomy::Full => Gate::Run,
      Autonomy::Suggest | Autonomy::Checks => Gate::Propose,
    },
  }
}

/// The tool definitions a run of `kind` is sent, in a fixed order, as the
/// Messages API takes them.
#[must_use]
pub fn definitions(kind: Kind) -> Vec<Value> {
  let registry = crate::mcp::project_tools();
  let mut tools: Vec<Value> = mcp_tools(kind)
    .iter()
    .filter_map(|(name, _)| registry.iter().find(|tool| tool.name == *name))
    .map(|tool| {
      json!({
        "name": tool.name,
        "description": tool.description.as_deref().unwrap_or_default(),
        "input_schema": Value::Object((*tool.input_schema).clone()),
      })
    })
    .collect();
  tools.extend(browser_definitions());
  tools.extend(
    harness_tools(kind)
      .iter()
      .filter_map(|name| harness_definition(kind, name)),
  );
  tools
}

/// The names among `kind`'s ferricheck tools that take an idempotency key.
#[must_use]
pub fn takes_idempotency_key(name: &str) -> bool {
  crate::mcp::project_tools().iter().any(|tool| {
    tool.name == name
      && tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|properties| properties.contains_key("idempotency_key"))
  })
}

fn browser_definitions() -> Vec<Value> {
  vec![
    json!({
      "name": "browser_navigate",
      "description": "Opens a URL in the run's browser and waits for it to load; answers with the page's accessibility snapshot. Opens the browser first if the run has none.",
      "input_schema": { "type": "object", "properties": {
        "url": { "type": "string", "description": "An http or https URL." } }, "required": ["url"] },
    }),
    browser_snapshot_definition(),
    json!({
      "name": "browser_run_script",
      "description": "Runs JavaScript against the page with Playwright's API: page, context, request and expect are in scope, top-level await works, and `return` answers a value. Use it for clicks, fills and checks: await page.getByRole('button', { name: 'Sign in' }).click(). Pass values in args, never interpolated into source.",
      "input_schema": { "type": "object", "properties": {
        "source": { "type": "string" },
        "args": { "type": "array", "items": { "type": "string" }, "description": "Read in the script as args[0], args[1]..." } },
        "required": ["source"] },
    }),
    browser_run_bdd_definition(),
    json!({
      "name": "browser_search_page",
      "description": "Finds text on the page shown, a literal or a regular expression, with what surrounds each match.",
      "input_schema": { "type": "object", "properties": {
        "pattern": { "type": "string" }, "regex": { "type": "boolean" } }, "required": ["pattern"] },
    }),
    json!({
      "name": "browser_page",
      "description": "The browser's tabs: list them, select one by index, open a new_tab (with optional url), close_tab by page id (from get_session_evidence with kind: \"state\"), or go back, forward or reload.",
      "input_schema": { "type": "object", "properties": {
        "action": { "type": "string", "enum": ["list", "select", "new_tab", "close_tab", "back", "forward", "reload"] },
        "index": { "type": "integer", "description": "For select: the tab's index from list." },
        "page": { "type": "string", "description": "For close_tab: the tab's page id (from get_session_evidence with kind: \"state\")." },
        "url": { "type": "string", "description": "For new_tab: optional http or https URL to open." } },
        "required": ["action"] },
    }),
    browser_emulate_definition(),
    browser_diagnostics_definition(),
    json!({
      "name": "browser_screenshot",
      "description": "Capture the current page (or a CSS selector element, or full scrollable page) as an image. Use sparingly — prefer browser_snapshot unless visual layout, canvas, icons, or rendering glitches must be inspected.",
      "input_schema": {
        "type": "object",
        "properties": {
          "format": { "type": "string", "enum": ["png", "jpeg", "webp"], "description": "Image format (default png)." },
          "quality": { "type": "integer", "description": "Quality 0-100 for jpeg/webp." },
          "full_page": { "type": "boolean", "description": "Capture the full scrollable page instead of the viewport." },
          "selector": { "type": "string", "description": "CSS selector to screenshot a specific element." },
          "timeout": { "type": "integer", "description": "Milliseconds to wait for selector." }
        }
      },
    }),
    json!({
      "name": "browser_webmcp_tools",
      "description": "Discover structured page tools registered via WebMCP or 3P developer tools on the current page. Call any discovered tool with browser_webmcp_call.",
      "input_schema": {
        "type": "object",
        "properties": {
          "timeout": { "type": "integer", "description": "Milliseconds to wait for the page to answer." }
        }
      },
    }),
    json!({
      "name": "browser_webmcp_call",
      "description": "Invoke a page tool discovered via browser_webmcp_tools.",
      "input_schema": {
        "type": "object",
        "properties": {
          "name": { "type": "string", "description": "Tool name from browser_webmcp_tools." },
          "input": { "type": "object", "description": "JSON object matching the page tool's input schema." },
          "frame": { "type": "string", "description": "Frame name or URL when multiple frames register the same tool." },
          "source": { "type": "string", "enum": ["webmcp", "devtools_3p"], "description": "Optional tool source selector." },
          "timeout": { "type": "integer", "description": "Milliseconds before canceling the call." }
        },
        "required": ["name"]
      },
    }),
  ]
}

fn browser_run_bdd_definition() -> Value {
  json!({
    "name": "browser_run_bdd",
    "description": "Execute inline Gherkin/BDD feature scenarios live on the current browser session (reusing its existing page, cookies, and navigation state) using ferridriver's built-in Rust step engine. Returns per-scenario and per-step pass/fail results.",
    "input_schema": {
      "type": "object",
      "properties": {
        "gherkin": {
          "type": "string",
          "description": "Inline Gherkin feature text (Feature / Scenario / Given / When / Then steps)."
        },
        "tags": {
          "type": "string",
          "description": "Optional tag filter expression (e.g. '@smoke and not @wip')."
        },
        "grep": {
          "type": "string",
          "description": "Optional case-insensitive scenario-name substring filter."
        },
        "dry_run": {
          "type": "boolean",
          "description": "Parse and validate scenarios and steps without executing them."
        },
        "fail_fast": {
          "type": "boolean",
          "description": "Stop after the first failing scenario."
        },
        "strict": {
          "type": "boolean",
          "description": "Treat undefined or pending steps as failures."
        },
        "step_timeout": {
          "type": "integer",
          "description": "Per-step timeout in milliseconds."
        },
        "world_parameters": {
          "type": "object",
          "description": "Optional Cucumber world parameters JSON object."
        }
      },
      "required": ["gherkin"]
    },
  })
}

fn browser_snapshot_definition() -> Value {
  json!({
    "name": "browser_snapshot",
    "description": "Reads the page shown as an accessibility tree (`format: \"aria\"`, default) with every role, name, visible text, and [ref=eN] handles, or as readable Markdown (`format: \"markdown\"`). Supports `interactive_only: true`, `track` incremental diffs, `selector` scoping, `depth`, and `max_chars` to save tokens. Call it before choosing a locator and after any action that changes the page.",
    "input_schema": {
      "type": "object",
      "properties": {
        "format": {
          "type": "string",
          "enum": ["aria", "markdown"],
          "description": "Output format: 'aria' (default, compact accessibility tree) or 'markdown' (readable Markdown extraction)."
        },
        "selector": {
          "type": "string",
          "description": "CSS selector or landmark to scope the snapshot to (e.g. 'main', '#checkout-form', 'nav')."
        },
        "interactive_only": {
          "type": "boolean",
          "description": "When true, keep only interactive controls (buttons, links, inputs, tabs, menus, dialogs) and their containing headings/landmarks to reduce token usage."
        },
        "depth": {
          "type": "integer",
          "description": "Accessibility tree depth limit (-1 or omit for unlimited; 0 = root only)."
        },
        "max_chars": {
          "type": "integer",
          "description": "Maximum characters to return before truncating cleanly at a UTF-8 char boundary."
        },
        "track": {
          "type": "string",
          "description": "Track key for incremental snapshots; subsequent calls with the same key return only changed/new nodes."
        }
      }
    },
  })
}

fn browser_emulate_definition() -> Value {
  json!({
    "name": "browser_emulate",
    "description": "Update runtime browser emulation on the live session: device preset, viewport, color_scheme, locale, timezone, geolocation (or clear_geolocation), or user_agent.",
    "input_schema": {
      "type": "object",
      "properties": {
        "device": { "type": "string", "description": "Device preset name (e.g. iPhone 15, Pixel 7)." },
        "viewport": {
          "type": "object",
          "properties": {
            "width": { "type": "integer", "description": "Viewport width in pixels (200 to 4000)." },
            "height": { "type": "integer", "description": "Viewport height in pixels (200 to 4000)." }
          },
          "required": ["width", "height"]
        },
        "color_scheme": { "type": "string", "enum": ["light", "dark"], "description": "Preferred color scheme." },
        "locale": { "type": "string", "description": "BCP 47 locale (e.g. en-GB)." },
        "timezone": { "type": "string", "description": "IANA time zone (e.g. Europe/Berlin)." },
        "geolocation": {
          "type": "object",
          "properties": {
            "latitude": { "type": "number" },
            "longitude": { "type": "number" },
            "accuracy": { "type": "number" }
          },
          "required": ["latitude", "longitude"]
        },
        "clear_geolocation": { "type": "boolean", "description": "Clear previously emulated geolocation." },
        "user_agent": { "type": "string", "description": "Custom User-Agent string." }
      }
    },
  })
}

fn browser_diagnostics_definition() -> Value {
  json!({
    "name": "browser_diagnostics",
    "description": "Run Ferridriver's unified page diagnostics on the live browser: `console`/`console_detail` (console logs & uncaught page errors), `network`/`network_detail` (HTTP requests, status codes, headers & timing), `audit` (Lighthouse Performance/Accessibility/Best Practices/SEO/Security), `accessibility` (axe-core violations & score), `page_quality` (SEO, Best Practices, Security headers), `trace_start`/`trace_stop`/`trace_insight` (Core Web Vitals & performance waterfall; pass auto_stop: true on trace_start for 1-call trace), `heap_summary`/`heap_baseline`/`heap_diff`/`heap_query` (V8 heap & memory leak inspection), and `coverage_start`/`coverage_stop` (unused JS/CSS coverage).",
    "input_schema": {
      "type": "object",
      "properties": {
        "type": {
          "type": "string",
          "enum": [
            "console",
            "console_detail",
            "network",
            "network_detail",
            "audit",
            "accessibility",
            "page_quality",
            "trace_start",
            "trace_stop",
            "trace_insight",
            "heap_summary",
            "heap_baseline",
            "heap_diff",
            "heap_query",
            "coverage_start",
            "coverage_stop"
          ],
          "description": "Diagnostic operation to run."
        },
        "level": { "type": "string", "enum": ["all", "log", "info", "warn", "error", "debug"], "description": "Filter level for console." },
        "limit": { "type": "integer", "description": "Max entries/items to return." },
        "offset": { "type": "integer", "description": "Pagination offset for console/network/waterfall listings." },
        "filter": { "type": "string", "description": "Case-insensitive substring match (URL for network, message text for console)." },
        "resource_type": { "type": "string", "description": "For network: resource type filter (fetch, xhr, script, document, stylesheet, image)." },
        "id": { "type": "string", "description": "Entry ID for console_detail or network_detail." },
        "index": { "type": "integer", "description": "Numeric index alias for console_detail or network_detail." },
        "summary": { "type": "boolean", "description": "For network: return compact summary records without full headers." },
        "reload": { "type": "boolean", "description": "For trace_start/audit/coverage_start: whether to reload the page." },
        "auto_stop": { "type": "boolean", "description": "For trace_start: run a 1-call trace + Core Web Vitals analysis." },
        "preset": { "type": "string", "enum": ["mobile", "desktop"], "description": "Lighthouse preset for audit/trace." },
        "categories": { "type": "array", "items": { "type": "string" }, "description": "Categories for audit, page_quality, or trace_start." },
        "include_coverage": { "type": "boolean", "description": "Include JS/CSS coverage in audit or trace_start." },
        "include_selector_stats": { "type": "boolean", "description": "Include CSS selector stats in audit or trace_start." },
        "insight": { "type": "string", "description": "For trace_insight: insight key (e.g. RenderBlocking, LCPBreakdown) or waterfall." },
        "include": { "type": "array", "items": { "type": "string" }, "description": "For accessibility: CSS selectors to restrict axe-core to." },
        "exclude": { "type": "array", "items": { "type": "string" }, "description": "CSS selectors (accessibility) or audit IDs (page_quality) to skip." },
        "tags": { "type": "array", "items": { "type": "string" }, "description": "For accessibility: axe-core rule tags (wcag2a, wcag2aa, best-practice)." },
        "disable_rules": { "type": "array", "items": { "type": "string" }, "description": "For accessibility: axe-core rule IDs to disable." },
        "min_impact": { "type": "string", "enum": ["minor", "moderate", "serious", "critical"], "description": "For accessibility: minimum violation impact." },
        "only": { "type": "array", "items": { "type": "string" }, "description": "For page_quality: restrict to these audit IDs." },
        "node_id": { "type": "integer", "description": "For heap_query: V8 heap object ID." },
        "query_mode": { "type": "string", "enum": ["retaining_paths", "dominators", "retainers", "object", "duplicate_strings", "detached_dom"], "description": "For heap_query: query mode." },
        "class_name": { "type": "string", "description": "For heap_query: optional class name regex filter." },
        "format": { "type": "string", "enum": ["markdown", "json"], "description": "Output format (default markdown)." }
      },
      "required": ["type"]
    },
  })
}

fn harness_definition(kind: Kind, name: &str) -> Option<Value> {
  Some(match name {
    "fill_secret" => json!({
      "name": "fill_secret",
      "description": "Has the runner type a variable's value into a field of the page shown, without the value ever reaching you. Name one of the variables the first message lists, and the field as a Playwright selector (getByLabel style: \"label=Password\" or a CSS selector). It types only on the site the run is for.",
      "input_schema": { "type": "object", "properties": {
        "name": { "type": "string", "description": "The variable's name, such as SHOP_PASSWORD." },
        "selector": { "type": "string", "description": "The field to type into, as page.locator takes it: \"internal:label=Password\", \"#password\"." } },
        "required": ["name", "selector"] },
    }),
    "recent_changes" => json!({
      "name": "recent_changes",
      "description": "The incident's check's edits in the last 14 days, each with who made it and what changed, and the project's deploys in the last 7 days.",
      "input_schema": { "type": "object", "properties": {} },
    }),
    "report_findings" => json!({
      "name": "report_findings",
      "description": "Posts your findings on the incident's timeline, once: what failed and at which step, the evidence, the category and your confidence.",
      "input_schema": { "type": "object", "properties": {
        "category": { "type": "string", "enum": ["app_regression", "check_drift", "network", "flaky", "unknown"] },
        "confidence": { "type": "number", "description": "0 to 1." },
        "failed_step": { "type": "string", "description": "The step that failed, as the run names it." },
        "evidence": { "type": "string", "description": "What decides it: the error, a status, what the page shows." },
        "summary": { "type": "string", "description": "Two or three sentences for the team on call." } },
        "required": ["category", "confidence", "evidence", "summary"] },
    }),
    "finish" => match kind {
      Kind::Author => json!({
        "name": "finish",
        "description": "Ends the run. check_proposed once create_check has proposed a check that passed; cannot when the goal cannot be checked, with why.",
        "input_schema": { "type": "object", "properties": {
          "outcome": { "type": "string", "enum": ["check_proposed", "cannot"] },
          "summary": { "type": "string", "description": "One or two sentences for the person reviewing the run." } },
          "required": ["outcome", "summary"] },
      }),
      Kind::Incident => json!({
        "name": "finish",
        "description": "Ends the run once the findings are reported and any actions taken or proposed.",
        "input_schema": { "type": "object", "properties": {
          "summary": { "type": "string" } }, "required": ["summary"] },
      }),
      Kind::Task => json!({
        "name": "finish",
        "description": "Ends the autonomous task run with a verdict (`pass`, `fail`, or `needs_human`), a concise summary, and optional structured `data` conforming to the run's output schema (if provided).",
        "input_schema": {
          "type": "object",
          "properties": {
            "verdict": {
              "type": "string",
              "enum": ["pass", "fail", "needs_human"],
              "description": "Whether the goal succeeded (`pass`), failed (`fail`), or requires human help (`needs_human`)."
            },
            "summary": {
              "type": "string",
              "description": "Concise summary of what was accomplished or why the task stopped."
            },
            "data": {
              "description": "Structured result payload; must match the run's output JSON Schema when one is provided."
            }
          },
          "required": ["verdict", "summary"]
        },
      }),
    },
    _ => return None,
  })
}

/// Builds the `POST .../sessions/{id}/command` JSON body for browser tools
/// that dispatch through the server's session command endpoint (`browser_emulate`
/// and `browser_page` with `action: "new_tab"`).
#[must_use]
pub fn session_command(name: &str, input: &Value) -> Option<Value> {
  match name {
    "browser_emulate" => {
      let mut out = serde_json::Map::new();
      out.insert("type".to_owned(), json!("set_emulation"));
      if let Some(obj) = input.as_object() {
        for (snake, camel) in [
          ("device", "device"),
          ("viewport", "viewport"),
          ("color_scheme", "colorScheme"),
          ("locale", "locale"),
          ("timezone", "timezone"),
          ("geolocation", "geolocation"),
          ("clear_geolocation", "clearGeolocation"),
          ("user_agent", "userAgent"),
        ] {
          if let Some(val) = obj.get(snake)
            && !val.is_null()
          {
            out.insert(camel.to_owned(), val.clone());
          }
        }
      }
      Some(Value::Object(out))
    },
    "browser_page" if input["action"].as_str() == Some("new_tab") => {
      let mut out = serde_json::Map::new();
      out.insert("type".to_owned(), json!("new_tab"));
      if let Some(url) = input
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.trim().is_empty())
      {
        out.insert("url".to_owned(), json!(url));
      }
      Some(Value::Object(out))
    },
    "browser_page" if input["action"].as_str() == Some("close_tab") => {
      let page = input.get("page").and_then(Value::as_str).map_or_default(str::trim);
      Some(json!({ "type": "close_page", "page": page }))
    },
    _ => None,
  }
}

/// The ferridriver call a browser tool makes.
#[must_use]
pub fn browser_call(name: &str, input: &Value) -> Option<(&'static str, Value)> {
  let (_, tool) = BROWSER.iter().find(|(wrapper, _)| *wrapper == name)?;
  let arguments = match *tool {
    "navigate" => json!({ "url": input["url"] }),
    "snapshot" => pick_fields(
      input,
      &["format", "selector", "interactive_only", "depth", "max_chars", "track"],
    ),
    "run_script" => json!({ "source": input["source"], "args": input.get("args").cloned().unwrap_or(json!([])) }),
    "run_bdd" => pick_fields(
      input,
      &[
        "gherkin",
        "tags",
        "grep",
        "dry_run",
        "fail_fast",
        "strict",
        "step_timeout",
        "world_parameters",
      ],
    ),
    "search_page" => {
      json!({ "pattern": input["pattern"], "regex": input.get("regex").cloned().unwrap_or(json!(false)) })
    },
    "page" => {
      let mut arguments = json!({ "action": input["action"] });
      if let Some(index) = input.get("index") {
        arguments["page_index"] = index.clone();
      }
      arguments
    },
    "diagnostics" => pick_fields(
      input,
      &[
        "type",
        "level",
        "limit",
        "offset",
        "filter",
        "resource_type",
        "id",
        "index",
        "summary",
        "reload",
        "auto_stop",
        "preset",
        "categories",
        "include_coverage",
        "include_selector_stats",
        "insight",
        "include",
        "exclude",
        "tags",
        "disable_rules",
        "min_impact",
        "only",
        "node_id",
        "query_mode",
        "class_name",
        "format",
      ],
    ),
    "screenshot" => pick_fields(input, &["format", "quality", "full_page", "selector", "timeout"]),
    "webmcp_tools" => pick_fields(input, &["timeout"]),
    "webmcp_call" => pick_fields(input, &["name", "input", "frame", "source", "timeout"]),
    _ => return None,
  };
  Some((tool, arguments))
}

fn pick_fields(input: &Value, keys: &[&str]) -> Value {
  let mut out = serde_json::Map::new();
  if let Some(obj) = input.as_object() {
    for &key in keys {
      if let Some(val) = obj.get(key)
        && !val.is_null()
      {
        out.insert(key.to_owned(), val.clone());
      }
    }
  }
  Value::Object(out)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn what_changes_things_waits_unless_the_project_allows_it() {
    use Autonomy::{Checks, Full, Suggest};
    use Kind::{Author, Incident};
    for autonomy in [Suggest, Checks, Full] {
      assert_eq!(
        gate(Author, autonomy, Class::Check),
        Gate::Propose,
        "an author run only proposes"
      );
      assert_eq!(gate(Incident, autonomy, Class::Read), Gate::Run);
      assert_eq!(gate(Incident, autonomy, Class::Work), Gate::Run);
    }
    assert_eq!(gate(Incident, Suggest, Class::Check), Gate::Propose);
    assert_eq!(gate(Incident, Checks, Class::Check), Gate::Run);
    assert_eq!(gate(Incident, Checks, Class::Incident), Gate::Propose);
    assert_eq!(gate(Incident, Checks, Class::Customer), Gate::Propose);
    assert_eq!(gate(Incident, Full, Class::Customer), Gate::Run);
  }

  #[test]
  fn each_kind_has_a_fixed_set_and_nothing_destructive() {
    for kind in [Kind::Author, Kind::Incident, Kind::Task] {
      let names: Vec<String> = definitions(kind)
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
      for name in &names {
        assert!(class(kind, name).is_some(), "{name}");
      }
      for never in [
        "deploy",
        "delete_variable",
        "set_variable",
        "delete_alert_route",
        "move_checks",
        "create_project",
        "approve_agent_action",
        "start_agent_run",
      ] {
        assert!(!names.iter().any(|name| name == never), "{kind:?} has {never}");
        assert!(class(kind, never).is_none());
      }
      // The project is fixed by the endpoint, so no tool asks for it.
      for tool in definitions(kind) {
        assert!(tool["input_schema"]["properties"].get("project").is_none(), "{tool}");
        assert!(tool["input_schema"]["properties"].get("org").is_none(), "{tool}");
      }
    }
    assert!(
      definitions(Kind::Author)
        .iter()
        .any(|tool| tool["name"] == "create_check")
    );
    assert!(
      !definitions(Kind::Author)
        .iter()
        .any(|tool| tool["name"] == "publish_incident")
    );
    assert!(takes_idempotency_key("test_check"));
    assert!(!takes_idempotency_key("get_check"));
  }

  #[test]
  fn browser_snapshot_forwards_token_saving_parameters() {
    let snapshot_def = definitions(Kind::Author)
      .into_iter()
      .find(|tool| tool["name"] == "browser_snapshot")
      .unwrap();
    let props = snapshot_def["input_schema"]["properties"].as_object().unwrap();
    for key in ["format", "selector", "interactive_only", "depth", "max_chars", "track"] {
      assert!(props.contains_key(key), "browser_snapshot schema missing {key}");
    }
    assert_eq!(
      browser_call("browser_snapshot", &json!({})),
      Some(("snapshot", json!({})))
    );
    assert_eq!(
      browser_call(
        "browser_snapshot",
        &json!({
          "format": "aria",
          "selector": "main",
          "interactive_only": true,
          "depth": 4,
          "max_chars": 8000,
          "track": "checkout",
          "ignored": "nope"
        })
      ),
      Some((
        "snapshot",
        json!({
          "format": "aria",
          "selector": "main",
          "interactive_only": true,
          "depth": 4,
          "max_chars": 8000,
          "track": "checkout"
        })
      ))
    );
  }

  #[test]
  fn browser_tools_call_ferridriver_s() {
    assert_eq!(
      browser_call("browser_page", &json!({ "action": "select", "index": 1 })),
      Some(("page", json!({ "action": "select", "page_index": 1 })))
    );
    assert_eq!(
      browser_call("browser_run_script", &json!({ "source": "return 1" })),
      Some(("run_script", json!({ "source": "return 1", "args": [] })))
    );
    assert_eq!(
      browser_call(
        "browser_diagnostics",
        &json!({ "type": "console", "level": "error", "limit": 20, "unknown": "ignored" })
      ),
      Some((
        "diagnostics",
        json!({ "type": "console", "level": "error", "limit": 20 })
      ))
    );
    assert_eq!(
      browser_call("browser_screenshot", &json!({ "full_page": true, "format": "png" })),
      Some(("screenshot", json!({ "full_page": true, "format": "png" })))
    );
    assert_eq!(
      browser_call("browser_webmcp_tools", &json!({ "timeout": 5000 })),
      Some(("webmcp_tools", json!({ "timeout": 5000 })))
    );
    assert_eq!(
      browser_call(
        "browser_webmcp_call",
        &json!({ "name": "search", "input": { "q": "shoes" } })
      ),
      Some(("webmcp_call", json!({ "name": "search", "input": { "q": "shoes" } })))
    );
    assert!(browser_call("deploy", &json!({})).is_none());
    assert!(repeatable(Kind::Incident, "browser_screenshot"));
    assert!(repeatable(Kind::Incident, "browser_webmcp_tools"));
    assert_eq!(
      session_command(
        "browser_emulate",
        &json!({
          "device": "iPhone 15",
          "color_scheme": "dark",
          "clear_geolocation": true,
          "user_agent": "CustomUA/1.0",
          "ignored": "nope"
        })
      ),
      Some(json!({
        "type": "set_emulation",
        "device": "iPhone 15",
        "colorScheme": "dark",
        "clearGeolocation": true,
        "userAgent": "CustomUA/1.0"
      }))
    );
    assert_eq!(
      session_command(
        "browser_page",
        &json!({ "action": "new_tab", "url": "https://example.com" })
      ),
      Some(json!({ "type": "new_tab", "url": "https://example.com" }))
    );
    assert_eq!(
      session_command("browser_page", &json!({ "action": "close_tab", "page": "tab-2" })),
      Some(json!({ "type": "close_page", "page": "tab-2" }))
    );
    assert_eq!(session_command("browser_page", &json!({ "action": "list" })), None);
    assert_eq!(class(Kind::Author, "browser_emulate"), Some(Class::Browser));
    assert_eq!(class(Kind::Author, "list_tunnels"), Some(Class::Read));
    assert_eq!(class(Kind::Author, "get_tunnel"), Some(Class::Read));
    assert_eq!(class(Kind::Author, "get_session_evidence"), Some(Class::Read));
    assert_eq!(class(Kind::Author, "export_session"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "list_tunnels"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "get_tunnel"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "get_session_evidence"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "get_run_context"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "get_run_network"), Some(Class::Read));
    assert_eq!(class(Kind::Incident, "get_run_screenshot"), Some(Class::Read));
    assert!(class(Kind::Incident, "export_session").is_none());
  }

  #[test]
  fn kind_task_toolset_and_browser_run_bdd_wiring() {
    let task_defs = definitions(Kind::Task);
    let task_names: Vec<&str> = task_defs.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
      "browser_navigate",
      "browser_snapshot",
      "browser_run_script",
      "browser_run_bdd",
      "browser_emulate",
      "browser_webmcp_tools",
      "browser_webmcp_call",
      "get_session_evidence",
      "request_human",
      "fill_secret",
      "finish",
    ] {
      assert!(task_names.contains(&expected), "Kind::Task missing {expected}");
    }
    for forbidden in ["create_check", "update_check", "resolve_incident", "publish_incident"] {
      assert!(
        !task_names.contains(&forbidden),
        "Kind::Task must not expose {forbidden}"
      );
      assert!(class(Kind::Task, forbidden).is_none());
    }

    let finish_def = task_defs.iter().find(|t| t["name"] == "finish").unwrap();
    let finish_props = finish_def["input_schema"]["properties"].as_object().unwrap();
    assert!(finish_props.contains_key("verdict"));
    assert!(finish_props.contains_key("summary"));
    assert!(finish_props.contains_key("data"));

    // Author also exposes browser_run_bdd.
    assert_eq!(class(Kind::Author, "browser_run_bdd"), Some(Class::Browser));
    assert_eq!(class(Kind::Task, "browser_run_bdd"), Some(Class::Browser));
    assert_eq!(
      browser_call(
        "browser_run_bdd",
        &json!({
          "gherkin": "Feature: Smoke\n  Scenario: Title\n    Then the page title should contain \"Shop\"",
          "fail_fast": true,
          "step_timeout": 5000,
          "features": ["/etc/passwd"]
        })
      ),
      Some((
        "run_bdd",
        json!({
          "gherkin": "Feature: Smoke\n  Scenario: Title\n    Then the page title should contain \"Shop\"",
          "fail_fast": true,
          "step_timeout": 5000
        })
      ))
    );
  }
}
