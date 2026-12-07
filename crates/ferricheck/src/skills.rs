//! `ferricheck skills`: what a coding agent needs to drive ferricheck,
//! printed as Markdown. The command and tool reference is read from the
//! CLI's own definitions and the MCP server's tool list as the control
//! plane of its release describes it, and the prose is checked against both
//! by the tests below, so it describes the binary that prints it.

use std::fmt::Write as _;

use clap::Command;
use ferricheck_cli_common::reference::{Arg, Cli, CommandDoc};
use ferricheck_core::tool_doc::ToolDoc;
use serde_json::{Value, json};

use crate::output::Output;
use crate::reference::cli_reference;

#[derive(Debug, clap::Args)]
pub struct SkillsArgs {
  /// Print one part only.
  #[arg(value_enum)]
  topic: Option<Topic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Topic {
  /// What ferricheck is and the rules every command and tool follows.
  Overview,
  /// Every CLI command with its options and examples.
  Commands,
  /// Every MCP tool with its arguments.
  Mcp,
  /// Step-by-step recipes for common jobs.
  Workflows,
}

const OVERVIEW: &str = "\
# ferricheck for agents

ferricheck runs synthetic checks (HTTP, multistep, TCP, DNS, SSL, browser, performance, accessibility,
heartbeat) against websites and APIs on a schedule, opens incidents when they fail and notifies people. Drive
it with the CLI from a repository or CI, or with the MCP server at `/mcp`.

## First five minutes

1. Sign in. `ferricheck login --url https://<host>` opens a browser where the person ticks the organizations
   and what the CLI may do; `--org <slug>` makes one the default when several are ticked. Over SSH or with no
   browser, `ferricheck login --device` prints a code to enter elsewhere. Through MCP, add the server and
   approve it in the browser when the client asks; `list_organizations` says which it reaches, and every tool
   takes `org` when there is more than one (`/mcp/<org>` and `/mcp/<org>/<project>` fix them instead).
   `ferricheck whoami` says who the credentials are, where they came from and their scopes.
2. Pick the project: `ferricheck projects list` (MCP: `list_projects`), then `--project <slug>` on every
   command, or `project` in `ferricheck.toml`.
3. Write a check and try it before saving it: `test_check`, then `wait_for_job`; save it with `create_check`.
   From a repository, declare it in `ferricheck.toml` and run `ferricheck test`.
4. Run the specs you wrote on the project's workers: `ferricheck run --project <slug>` in the suite's directory.
   With no shell, `run_suite_files` takes the files inline; `wait_for_suite_run` returns the verdict.
5. Read what failed: `list_failing_tests` gives each failing test's error; for a check, `get_run` gives the run
   and `diagnose_run` explains it. Fix, and run again.
6. Ship: `ferricheck deploy --dry-run`, then `ferricheck deploy` (MCP: `deploy` with `dry_run` first). Exit code 2,
   or a plan with a confirmation token, means a person must approve first.

## Connecting

- The CLI takes, first found: `--api-key`, `FERRICHECK_API_KEY` (an organization API key with the member role or
  above), in a CI job its OIDC id token, then the login `ferricheck login` stored. A login names the server
  and its organizations too, so `FERRICHECK_URL` is needed only with a key, and `FERRICHECK_ORG` (or `--org`)
  with a key or a login of several organizations and no default.
- In a CI job with no `FERRICHECK_API_KEY`, the CLI exchanges the job's OIDC id token (GitHub Actions with
  `id-token: write`, a GitLab id token declared as `FERRICHECK_ID_TOKEN`, Buildkite's agent) for a short-lived
  token under one of the project's trust policies.
- The MCP server at `/mcp` signs a client in over OAuth (the person approves in the browser) or takes an API
  key as `Authorization: Bearer fck_...`. It offers every scope its tools need; a tool refused for a scope
  says which one and how to get it. Login and MCP tokens are not interchangeable: each works only where it
  was issued for.
- The control plane serves the HTTP API's OpenAPI document at `/api/openapi.json`, including the full check
  schema.

## Projects

- Everything a team monitors lives in a project: checks, runs, incidents, suites, sessions, drafts, values.
  Every project command names it with `--project <slug>`, else `FERRICHECK_PROJECT`, else `project` in the
  working directory's `ferricheck.toml`; with none it fails and lists the projects the key reaches.
  `ferricheck projects list` shows them. A declaration (`deploy`, `test`) must name its `project`.
- A renamed project keeps answering to its old slug, and every command naming it warns on stderr
  (`project shop is now storefront; update ferricheck.toml`): update the file, it still works meanwhile.
  An archived project refuses deploys and runs (`project storefront is archived`); `ferricheck projects
  unarchive` brings it back. `ferricheck projects delete` prints what goes and needs `--yes`; a deleted
  project is restorable for 30 days with `ferricheck projects restore`.
- `move_checks` moves checks to another project with their history; run it with `dry_run` first and show
  the user every warning and refusal.
- Every MCP tool for something in a project takes `project`, a slug from `list_projects`.
- Over HTTP, project routes are under `/api/v1/orgs/{org}/projects/{project}/...`.

## Rules every command and tool follows

- Output: with `--output json` every command prints one document on stdout,
  `{ \"ok\": true, \"data\": ..., \"error\": null }` or
  `{ \"ok\": false, \"data\": ..., \"error\": { \"code\": \"...\", \"message\": \"...\" } }`.
  The exit code is 0 on success, 2 when the command needs confirming, 1 otherwise; `ferricheck run` exits 3
  when its suite run has no verdict (the platform could not run every test, or it was cancelled).
- Retries: requests that start work carry an idempotency key. The CLI makes one per invocation and retries
  with it; pass `--idempotency-key` (or `FERRICHECK_IDEMPOTENCY_KEY`) to keep it the same across reruns of a CI
  step. MCP tools that start work take `idempotency_key`: send the same value when retrying a call that timed
  out. Over HTTP it is the `Idempotency-Key` header: the same key and body within 24 hours returns the first
  answer, a different body is refused with 422, and a request still running with 409.
- Confirmation: a deploy that would delete checks, a bulk delete, and pausing more than ten checks at once,
  made with an API key, change nothing and answer with the plan and a confirmation token. The CLI prints the
  plan and exits with code 2 (`data.plan` under `--output json`); run it again with `--yes` once the plan is
  approved. The MCP tool returns the plan and token as an error; pass the token back as `confirmation` only
  after the user approves.
- Waiting: never poll in a tight loop. `ferricheck trigger --wait`, `ferricheck test` and `ferricheck run` wait
  on the server. The MCP tools `wait_for_job`, `wait_for_batch` and `wait_for_suite_run` hold the call until
  the work settles (up to 120 seconds; call again if it is still running). Over HTTP, add `?waitSeconds=25` to
  `GET .../jobs/{id}`, `GET .../batches/{id}` or `GET .../suite-runs/{id}`.
- Evidence: runs and tests keep traces, videos, screenshots and a network log. MCP results link to them; fetch
  a link with the same API key.
";

const WORKFLOWS: &str = "\
## Workflows

### Write a check in a repository and ship it

1. Declare it in `ferricheck.toml` (see `ferricheck export` for the format, and the API's OpenAPI document at
   `/api/openapi.json` for every field). Browser checks point `scriptFile` at a ferridriver test file.
2. Run `ferricheck test` to run the declaration once without saving it; it exits non-zero when a check
   fails and names the job holding the full report.
3. Run `ferricheck deploy --dry-run` to see what would change, then `ferricheck deploy`. If it exits with
   code 2 the deploy deletes checks: show the plan, and only with approval run `ferricheck deploy --yes`.

### Write a check through MCP

1. `list_projects` gives the project's slug, `list_locations` the location ids a check needs, and `list_tunnels`
   any `tunnel_id` needed to reach private hosts.
2. `test_check` runs the definition once without saving it (passing `tunnel_id` when needed); `wait_for_job`
   returns its result.
3. `create_check` saves it, with an `idempotency_key` in case the call has to be retried; `update_check`
   changes it later.

### Investigate a failure

1. `list_checks` (or `list_incidents` with status `open`) shows what is failing.
2. `get_check` gives recent runs; `get_run` gives one run's error, assertions or steps, and links to its
   trace and network log.
3. `diagnose_run` asks the model whether users are affected, the check drifted, or it was the network or
   flake.
4. `acknowledge_incident` tells people someone is on it; `comment_on_incident` keeps the team's notes on
   its timeline. When several incidents are one outage, `update_incident` with `parent_id` attaches each to
   the one the team works, which stops their paging.
5. Tell customers: `publish_incident` writes a status report on a page from `list_status_pages`, naming
   what each component (from `get_status_page`) suffers; `post_status_update` moves it on. Comments never
   reach customers.
6. `resolve_incident` closes it by hand, with `not_an_incident` for a false alarm. Afterwards
   `write_postmortem` records what was learned and `add_follow_up` what will change.
7. `get_incident_paging` says whom the incident paged and whether each page arrived; `list_channels`
   shows which channels are failing, and `list_deliveries` (or `ferricheck deliveries --failed`) what
   they answered.
8. A problem no check caught yet: `open_incident`. Incidents are numbered (INC-42); `ferricheck incidents get 42`
   reads one from a shell.

### Give checks a value

1. `ferricheck variables list --project <slug>` (MCP `list_variables`) shows what the project's checks read:
   plain values in clear, secrets by name and version, each with the scope it comes from and how many
   checks read it. A check reads each name from its own values, then its environment, its project and the
   organization.
2. A plain value (a base URL, an account name) is `ferricheck variables set NAME VALUE --project <slug>`, or
   MCP `set_variable`. A credential is a secret, which only a person sets: ask them to run
   `ferricheck variables set NAME --secret --project <slug>` with the value on standard input, or to add it
   under Variables in the web app. Never put a credential in a plain variable.
3. Deleting one a check reads is refused, naming the checks; with a broader value of the name it needs
   `--fallback` (MCP `fallback`). Show the user what the checks would read instead before passing it.

### Smoke-test a release from CI

1. `ferricheck trigger --tag smoke --wait --timeout 300` runs every check tagged `smoke` and fails the step
   if any run fails. Give `--idempotency-key` the pipeline's run id so rerunning the step reuses the batch.
2. Through MCP, `trigger_checks` starts the batch and `wait_for_batch` returns its verdict.

### Run a test suite from CI

1. `ferricheck run --project <slug>` in the suite's directory lists it with ferridriver, ships its files, runs
   it across a location's workers and prints results as they arrive; `--bdd` runs Cucumber features. It exits 0
   passed, 1 failed, 3 not judged, and `--reporter junit=results.xml` writes a report for the CI's test tab.
   The run joins the suite its directory names; a re-attempt of the CI build reruns only what failed
   (`--rerun-all` runs everything), and `--github-status` and `--pr-comment` post the verdict with the job's
   `GITHUB_TOKEN`.
2. Through MCP, `list_suites` shows each suite's health and `list_suite_tests` its flaky tests; `mute_test`
   mutes one with a reason, after the user agrees. `list_suite_runs` finds a run, `wait_for_suite_run` returns
   its verdict, `list_failing_tests` says what failed with each attempt's error, and `start_suite_run` with
   `rerun_of` and `only_failed` runs just those again.

### Drive a browser on a runner

1. `create_session` with `kind: cdp` opens a browser at a location (optionally with `tunnel_id` and device or
   emulation settings) and answers with `connect.url`, a CDP WebSocket any CDP client dials without other
   credentials (Playwright's `connectOverCDP`, ferridriver's `connectUrl`); `kind: mcp` answers with an MCP
   endpoint for ferridriver's own browser tools. A 429 means the plan's sessions are all in use or no runner has
   room: wait and retry, or pick another location.
2. While the session is live, `control_session` navigates, manages tabs, or changes runtime emulation,
   `get_session_evidence` inspects live or recorded console, network (`failed_only`), timeline, or page state,
   and `export_session` exports a live or ended recording as runnable code.
3. `end_session` frees the browser when the work is done; an unused session also ends on its own.
4. From CI, `ferricheck session open --kind cdp --location <slug>` prints the URL and keeps the session alive
   until it is stopped; `ferridriver test --connect <url>` runs a local suite on that browser.
";

pub fn run(args: &SkillsArgs, cli: &Command, out: Output) -> anyhow::Result<Value> {
  let tools = crate::reference::tools()?;
  let markdown = render(args.topic, cli, &tools);
  if out.human() {
    crate::output::print(&markdown);
  }
  let reference = cli_reference(cli);
  Ok(json!({
    "markdown": markdown,
    "commands": reference.commands.iter().filter(|command| !command.operating).collect::<Vec<_>>(),
    "tools": tools,
  }))
}

#[must_use]
pub fn render(topic: Option<Topic>, cli: &Command, tools: &[ToolDoc]) -> String {
  let mut out = String::new();
  let wanted = |part: Topic| topic.is_none_or(|topic| topic == part);
  if wanted(Topic::Overview) {
    out.push_str(OVERVIEW);
    out.push('\n');
  }
  if wanted(Topic::Commands) {
    commands(&mut out, &cli_reference(cli));
  }
  if wanted(Topic::Mcp) {
    mcp(&mut out, tools);
  }
  if wanted(Topic::Workflows) {
    out.push_str(WORKFLOWS);
  }
  out
}

fn commands(out: &mut String, reference: &Cli) {
  out.push_str("## Commands\n\n");
  let global: Vec<String> = reference.global.iter().map(option_line).collect();
  if !global.is_empty() {
    let _ = writeln!(out, "Every command takes:\n\n{}\n", global.join("\n"));
  }
  for command in reference.commands.iter().filter(|command| !command.operating) {
    let _ = writeln!(out, "### `ferricheck {}`\n", command.path.join(" "));
    if let Some(about) = command.long_about.as_ref().or(command.about.as_ref()) {
      let _ = writeln!(out, "{about}\n");
    }
    if command.subcommands.is_empty() {
      command_body(out, command);
      continue;
    }
    for sub in &command.subcommands {
      let _ = writeln!(out, "#### `ferricheck {}`\n", sub.path.join(" "));
      if let Some(about) = sub.long_about.as_ref().or(sub.about.as_ref()) {
        let _ = writeln!(out, "{about}\n");
      }
      command_body(out, sub);
    }
  }
  let operating: Vec<String> = reference
    .commands
    .iter()
    .filter(|command| command.operating)
    .map(|command| {
      format!(
        "- `ferricheck {}`: {}",
        command.path.join(" "),
        command.about.as_deref().unwrap_or_default()
      )
    })
    .collect();
  let _ = writeln!(
    out,
    "Running ferricheck itself (see `--help` for their options):\n\n{}\n",
    operating.join("\n")
  );
}

/// A command's options and examples.
fn command_body(out: &mut String, command: &CommandDoc) {
  let options: Vec<String> = command.args.iter().map(option_line).collect();
  if !options.is_empty() {
    let _ = writeln!(out, "{}\n", options.join("\n"));
  }
  if !command.examples.is_empty() {
    let _ = writeln!(out, "```\n{}\n```\n", command.examples.join("\n"));
  }
}

/// `` - `--file <FILE>` (`-f`): The declaration. Default `ferricheck.toml`. ``
fn option_line(arg: &Arg) -> String {
  let mut name = arg.name.clone();
  if arg.long.is_some()
    && let Some(value) = &arg.value
  {
    let _ = write!(name, " <{value}>");
  }
  let mut line = format!("- `{name}`");
  if let Some(short) = arg.short {
    let _ = write!(line, " (`-{short}`)");
  }
  if let Some(help) = &arg.help {
    let _ = write!(line, ": {help}");
  }
  if !arg.values.is_empty() {
    let values: Vec<String> = arg.values.iter().map(|value| format!("`{}`", value.name)).collect();
    let _ = write!(line, " One of {}.", values.join(", "));
  }
  if let Some(default) = &arg.default {
    let _ = write!(line, " Default `{default}`.");
  }
  if let Some(env) = &arg.env {
    let _ = write!(line, " Env `{env}`.");
  }
  line
}

fn mcp(out: &mut String, tools: &[ToolDoc]) {
  out.push_str(
    "## MCP tools\n\nConnect with `claude mcp add --transport http ferricheck https://<host>/mcp` and approve it \
     in the browser, or add `--header \"Authorization: Bearer fck_...\"` with an API key. Each tool returns \
     structured content matching its output schema.\n\n",
  );
  for tool in tools {
    let _ = writeln!(out, "### `{}` ({})\n", tool.name, traits(tool).join(", "));
    if let Some(description) = &tool.description {
      let _ = writeln!(out, "{description}\n");
    }
    let schema = &tool.input_schema;
    let required: Vec<&str> = schema
      .get("required")
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    let arguments: Vec<String> = schema
      .get("properties")
      .and_then(Value::as_object)
      .into_iter()
      .flatten()
      .map(|(name, property)| {
        let mut line = format!("- `{name}`");
        if required.contains(&name.as_str()) {
          line.push_str(" (required)");
        }
        if let Some(description) = property.get("description").and_then(Value::as_str) {
          let _ = write!(line, ": {}", description.replace('\n', " "));
        }
        line
      })
      .collect();
    if !arguments.is_empty() {
      let _ = writeln!(out, "{}\n", arguments.join("\n"));
    }
  }
}

fn traits(tool: &ToolDoc) -> Vec<&'static str> {
  if tool.read_only {
    return vec!["reads only"];
  }
  let mut traits = vec!["changes things"];
  if tool.destructive {
    traits.push("destructive");
  }
  if tool.idempotent {
    traits.push("safe to repeat");
  }
  traits
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory;

  use super::{OVERVIEW, Topic, WORKFLOWS, render};
  use crate::reference::OPERATING;

  fn cli() -> clap::Command {
    crate::Cli::command()
  }

  /// Every `ferricheck <command>`, `--flag` and tool or argument name the
  /// prose mentions exists, so it cannot drift from the code.
  #[test]
  fn the_prose_names_only_what_exists() {
    let cli = cli();
    let tools = ferricheck_server::mcp::reference();
    let tool_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
    let arguments: Vec<String> = tools
      .iter()
      .filter_map(|tool| tool.input_schema.get("properties").and_then(|p| p.as_object()))
      .flat_map(|properties| properties.keys().cloned())
      .collect();
    let flags: Vec<String> = std::iter::once(&cli)
      .chain(cli.get_subcommands())
      .chain(cli.get_subcommands().flat_map(clap::Command::get_subcommands))
      .flat_map(clap::Command::get_arguments)
      .filter_map(|arg| arg.get_long().map(|long| format!("--{long}")))
      .collect();
    let text = format!("{OVERVIEW}{WORKFLOWS}");
    for span in text.split('`').skip(1).step_by(2) {
      if let Some(rest) = span.strip_prefix("ferricheck ") {
        let mut words = rest.split_whitespace();
        let command = words.next().unwrap();
        assert!(cli.find_subcommand(command).is_some(), "`{span}` names no command");
        for flag in words.filter(|word| word.starts_with("--")) {
          assert!(flags.contains(&flag.to_owned()), "`{span}` uses an unknown {flag}");
        }
      } else if span.starts_with("--") {
        let flag = span.split_whitespace().next().unwrap();
        assert!(flags.contains(&flag.to_owned()), "`{span}` is no flag");
      } else if span.contains('_') && span.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        assert!(
          tool_names.contains(&span.to_owned()) || arguments.contains(&span.to_owned()),
          "`{span}` is neither a tool nor a tool argument"
        );
      }
    }
    for name in OPERATING {
      assert!(cli.find_subcommand(name).is_some(), "{name} is not a command");
    }
  }

  #[test]
  fn every_command_and_tool_is_described() {
    let cli = cli();
    let tools = crate::reference::tools().unwrap();
    let all = render(None, &cli, &tools);
    // A hidden command (`reference`) is the build's, not an agent's.
    for command in cli.get_subcommands().filter(|command| !command.is_hide_set()) {
      assert!(
        all.contains(&format!("`ferricheck {}`", command.get_name())),
        "{} is missing",
        command.get_name()
      );
    }
    for tool in &tools {
      assert!(
        all.contains(&format!("### `{}`", tool.name)),
        "{} is missing",
        tool.name
      );
    }
    assert!(all.contains("`--yes`"), "deploy's confirmation flag is listed");
    let commands = render(Some(Topic::Commands), &cli, &tools);
    assert!(commands.starts_with("## Commands") && !commands.contains("## MCP tools"));
  }
}
