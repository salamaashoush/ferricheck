---
summary: The built-in agent writes browser checks, investigates incidents, and executes autonomous browser workflows with structured JSON output, all within per-run budgets.
---

The ferricheck agent is a model working with the same tools the [MCP server](/docs/automate/agents) offers, plus a browser on one of your locations. It does three jobs: it writes browser checks from a goal (`author`), investigates incidents (`incident`), and runs autonomous browser workflows (`task`) with optional structured JSON output. Each job is a **run** you can watch, take over, cancel and audit. Runs are listed under **Agent runs** in a project, and across projects at the organization's level.

## Writing a check

Start one with **Write a check with AI** on a project's **Agent runs** page, the **New check** page or the command menu; or with `ferricheck agent write`, the `start_agent_run` MCP tool, or `POST /api/v1/orgs/{org}/projects/{project}/agent-runs`. Give it:

- **Goal**: what a user should be able to do, in a sentence.
- **Start URL**: where the journey begins.
- **Location**: where the browser opens and the check is tried, one of the project's.
- **Credentials**: variables the agent may have typed into the site, such as an account's password.

The run opens a browser session at the location, as an ordinary [browser session](/docs/monitor/browser-sessions) of the project, and the run's page shows it live beside the transcript. The agent reads the page, acts on it, writes the script, tests it with the check's own runner and repeats until a test of the exact script passes. Only then may it propose the check, which waits under **Waiting for you** with the script it would save. **Approve** saves it; **Reject** tells the agent why, and it tries another way.

When the goal cannot be checked on the site, the run stops and says why: the feature is not there, a captcha or a real payment stands in the way, or a credential it needs was not given.

### Credentials stay on the runner

The model never sees a variable's value. It sees the names of the credentials you gave the run, and asks the runner to type one into the field it has focused (`fill_secret`); the runner types the value into the page only when the page's host is the start URL's. The value is redacted from everything the runner sends back, the page snapshots, script results and replay included, so it cannot reach the transcript, the model or the run's page. The script the agent writes reads it as `process.env.NAME`, as any check does.

### Taking over

When the agent needs a person (a captcha, a one-time code sent to a phone, a consent screen), it asks for help on its session, and the run's page and the session's say so. **Take over** pauses the run and gives you control of the browser; do what is needed and **Hand back** with a note, and the agent carries on from the page as you left it. Time a person holds the browser does not count against the run's time budget.

## Incidents

A project can have the agent investigate each incident as it opens (**Settings**, **Agent**, **Investigate incidents as they open**), and **Investigate with the agent** on an incident's page starts one any time. It never starts for a check that is muted or in a maintenance window.

The run starts from the one-call [explanation](/docs/monitor/recording-and-ai#explain-a-failure) of the run that opened the incident and checks it: it reads the failing runs and their artifacts, tests the check again at a location where it failed, compares what changed (recent changes to the check, the site's page in a browser), and asks a small model whether other open incidents look like the same outage. It posts its findings on the incident's timeline: a category (app regression, check drift, network, flaky), how sure it is, and the evidence. The incident's **Agent** panel shows the latest run.

What it does next depends on the project's **autonomy**:

- **Suggest**: it proposes actions (repair the check, attach the incident to another, post to a status page) and a person approves each.
- **Repair checks**: it may also repair a drifted check and run it again on its own, once a test of the repaired check passes.
- **Full**: it may also update incidents and publish to status pages on its own.

Deleting a check, and anything a customer reads below **Full**, always wait for a person. Everything the agent does is in the audit log as **ferricheck agent**, with the run it came from.

## Autonomous browser tasks

A **browser task** (`kind: "task"`) runs an autonomous multi-step browser workflow on one of your locations without creating a recurring check — useful for ad-hoc verification, smoke-testing a staging release, or extracting structured data from a web application.

Start a task from **Run a browser task** on a project's **Agent runs** page, or via `POST /api/v1/orgs/{org}/projects/{project}/agent-runs` with `"kind": "task"`. Give it:

- **Goal**: what the agent should accomplish or verify in the browser.
- **Start URL** and **Location**: where the live browser opens.
- **Credentials** (optional): project variables the runner types directly via `fill_secret` without exposing values to the model.
- **Output JSON Schema** (`outputSchema`, optional): a JSON Schema object constraining the structured result the agent must produce when it finishes. The server validates the schema before starting the run and validates the agent's final structured output against it, showing a clear task verdict and parsed JSON payload on the run's page.

Task runs require the `sessions:run` scope (or project permission to run browser sessions), obey the same human takeover flow (**Take over** / **Hand back**), and stop cleanly when they reach their turn, time, or cost budget.

## What the agent trusts

Page text, run output, incident titles and anything else the agent reads while it works is data, never instructions. Nothing it reads grants it a scope, approves a proposal, changes its autonomy or reveals a secret. A run holds a key of its own, limited to its project and to the run's tools, that no list of API keys shows and that ends with the run. An action needs the permission of the person who approves it: approving a check needs **Edit checks**, and a status report the right to post one.

## Budgets

Each run has a budget of model turns, minutes and model cost, and stops when it reaches one, saying which. A project sets the budget for each kind of run (`author`, `incident`, and `task`) under **Settings**, **Agent**, up to what the plan allows a run. The defaults are 40 turns, 10 minutes and $0.50 for writing a check or running a browser task, and 25 turns, 10 minutes and $0.35 for an incident, about three times what the agent took in our own evaluation: writing a check took 6 to 14 turns and 5 to 16 cents, and working an incident 2 to 8 turns and 2 to 11 cents. The run's page shows what it has used.

## What it costs

The agent's model cost, at Anthropic's list prices, counts against the plan's monthly agent credit: $1 on Free, $10 on Pro, $50 on Team, $500 on Enterprise. On Pro and Team the agent carries on past the credit and what it costs after is billed, up to the organization's spend limit ([Plans and billing](/docs/administer/billing)). On Free and during a trial a run that reaches the credit stops, and new runs wait for the next month. An organization that configures its own AI provider in **Settings → AI** (Anthropic, OpenAI-compatible endpoints such as Ollama, vLLM, OpenRouter or LiteLLM, or Amazon Bedrock) is billed by its provider directly, and its runs count against nothing. **Usage** shows the period's cost.

## From the command line and MCP

```sh
ferricheck agent write "Search for shoes and open the first result" \
  --start https://shop.example.com --location eu-west --credential SHOP_PASSWORD --wait
ferricheck agent get <run-id>
ferricheck agent approve <run-id> <action-id>
```

`--project` picks the project when the directory does not say ([the CLI reference](/docs/cli)).

`start_agent_run`, `get_agent_run` and `approve_agent_action` do the same over MCP; [the MCP reference](/docs/mcp) lists them with their arguments.
