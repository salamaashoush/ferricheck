---
summary: What counts against a plan and where to see it.
---

Usage, in the sidebar, shows this month's work and each project's share
(`GET /api/v1/orgs/{org}/usage/metered?from=YYYY-MM-DD&to=YYYY-MM-DD` and
`/usage/projects`; inside a project, `.../projects/{project}/usage`);
Settings, Billing shows the plan, its limits and the billing period
([Plans and billing](/docs/administer/billing)):

- Browser minutes this billing period against those the plan includes:
  the time browser, performance, accessibility, audit, heap and WebMCP checks,
  suite units and sessions held a browser on ferricheck's locations, counted
  to the second. HTTP, multistep, TCP, DNS, SSL, heartbeat, MCP and LLM checks
  are never metered. This is the one figure a plan meters, and on a paid plan
  the one an invoice carries beyond the plan's price. A server that takes no
  payments does not show it.
- Worker time on ferricheck's locations, by kind of work and browser: from
  the moment a runner started a job to its end. When a runner is lost and
  the job is handed out again, only the delivery that ran it counts, and
  work the platform lost or could not run is listed apart and never
  counted.
- On your own locations, the most jobs that ran at once in any hour and
  the average held over the period. None of it is metered.
- Runs and test results recorded, and the most browser sessions open at
  once against the plan's limit.
- Failures explained with AI this month against the plan's number, the
  agent's model cost this billing period against its credit and what of it
  is billed past the credit, and each feature's model calls, tokens and
  cost at the model's list prices ([The agent](/docs/monitor/agent)). Each
  call is counted as it returns. An organization with its own AI provider key
  in **Settings → AI** (Anthropic, OpenAI-compatible such as Ollama, vLLM,
  OpenRouter or LiteLLM, or Amazon Bedrock) sees its use here too, counted
  against nothing.

Each project's runs and the time they took are counted from its checks'
hourly history ([Run history](/docs/administer/data-controls#run-history)),
so a period months back counts every run it held.

Usage is counted within a minute of a job ending; concurrency and results
are written when each hour closes, five minutes after it ends, by
whichever replica gets to it, and that is also when the hour's browser
minutes are handed to billing. Usage is kept 400 days, also for locations
since deleted.
