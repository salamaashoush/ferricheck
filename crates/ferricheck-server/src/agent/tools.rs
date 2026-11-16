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
  ("list_variables", Class::Read),
  ("list_environments", Class::Read),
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
  ("list_runs", Class::Read),
  ("get_run", Class::Read),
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

/// The browser's tools, each the ferridriver tool it calls.
pub const BROWSER: &[(&str, &str)] = &[
  ("browser_navigate", "navigate"),
  ("browser_snapshot", "snapshot"),
  ("browser_run_script", "run_script"),
  ("browser_search_page", "search_page"),
  ("browser_page", "page"),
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
    || name == "recent_changes"
    || takes_idempotency_key(name)
}

fn mcp_tools(kind: Kind) -> &'static [(&'static str, Class)] {
  match kind {
    Kind::Author => AUTHOR_MCP,
    Kind::Incident => INCIDENT_MCP,
  }
}

fn harness_tools(kind: Kind) -> &'static [&'static str] {
  match kind {
    Kind::Author => &["fill_secret", "finish"],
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
    json!({
      "name": "browser_snapshot",
      "description": "Reads the page shown as an accessibility tree: every role, name and text, with [ref=eN] handles. Call it before choosing a locator and after any action that changes the page.",
      "input_schema": { "type": "object", "properties": {} },
    }),
    json!({
      "name": "browser_run_script",
      "description": "Runs JavaScript against the page with Playwright's API: page, context, request and expect are in scope, top-level await works, and `return` answers a value. Use it for clicks, fills and checks: await page.getByRole('button', { name: 'Sign in' }).click(). Pass values in args, never interpolated into source.",
      "input_schema": { "type": "object", "properties": {
        "source": { "type": "string" },
        "args": { "type": "array", "items": { "type": "string" }, "description": "Read in the script as args[0], args[1]..." } },
        "required": ["source"] },
    }),
    json!({
      "name": "browser_search_page",
      "description": "Finds text on the page shown, a literal or a regular expression, with what surrounds each match.",
      "input_schema": { "type": "object", "properties": {
        "pattern": { "type": "string" }, "regex": { "type": "boolean" } }, "required": ["pattern"] },
    }),
    json!({
      "name": "browser_page",
      "description": "The browser's tabs: list them, select one by index, or go back, forward or reload.",
      "input_schema": { "type": "object", "properties": {
        "action": { "type": "string", "enum": ["list", "select", "back", "forward", "reload"] },
        "index": { "type": "integer", "description": "For select: the tab's index from list." } },
        "required": ["action"] },
    }),
  ]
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
    },
    _ => return None,
  })
}

/// The ferridriver call a browser tool makes.
#[must_use]
pub fn browser_call(name: &str, input: &Value) -> Option<(&'static str, Value)> {
  let (_, tool) = BROWSER.iter().find(|(wrapper, _)| *wrapper == name)?;
  let arguments = match *tool {
    "navigate" => json!({ "url": input["url"] }),
    "snapshot" => json!({}),
    "run_script" => json!({ "source": input["source"], "args": input.get("args").cloned().unwrap_or(json!([])) }),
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
    _ => return None,
  };
  Some((tool, arguments))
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
    for kind in [Kind::Author, Kind::Incident] {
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
  fn browser_tools_call_ferridriver_s() {
    assert_eq!(
      browser_call("browser_page", &json!({ "action": "select", "index": 1 })),
      Some(("page", json!({ "action": "select", "page_index": 1 })))
    );
    assert_eq!(
      browser_call("browser_run_script", &json!({ "source": "return 1" })),
      Some(("run_script", json!({ "source": "return 1", "args": [] })))
    );
    assert!(browser_call("deploy", &json!({})).is_none());
  }
}
