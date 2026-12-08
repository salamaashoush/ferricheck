---
summary: Make a browser check by recording a journey in a remote browser or by having the agent write it, and let AI explain a failure.
---

A browser check can start from a script you write, a journey you record, or a goal you give the agent. When a check fails, AI can say why.

## Record a journey

You can record a journey either in a remote browser inside the web app or locally from the CLI with `ferricheck record`:

- **In the web app**: **Record a journey** opens a browser on a location's runner and shows it live. Click and type through the journey as a user would; each step becomes a line of the script, with locators chosen as Playwright's code generator chooses them. Values you type into fields marked secret stay out of the steps, the replay and the viewers, and become the project's secrets when you save. **Use as check** turns the recording into a browser check you can edit before saving.
- **From the CLI (`ferricheck record`)**: launch an interactive local recording browser powered by `ferridriver codegen` and write a ready-to-deploy TypeScript spec, Gherkin `.feature` file, or Rust integration test:

```bash
# Record a TypeScript @ferridriver/test check script
ferricheck record https://shop.example.com --out checks/checkout.test.ts

# Record a Cucumber Gherkin feature file in Firefox
ferricheck record https://shop.example.com --format bdd --browser firefox -o features/checkout.feature
```

`--format` accepts `test` (default), `bdd`, or `rust`; `--browser` accepts `chromium` (default), `firefox`, or `webkit`. When `-o` / `--out` is omitted, the generated code is written to standard output. When the browser closes, `ferricheck record` prints the exact next commands to dry-run (`ferricheck test`) and deploy (`ferricheck deploy`) your check.

## Write a check with AI

**Write a check with AI** gives the goal in a sentence ("sign in, add a shirt to the cart and reach checkout"), the address to start from and the location to work at to the [agent](/docs/monitor/agent). It opens a browser there that you can watch, walks the journey, writes the script, runs it as a test until it passes, and proposes the check. Nothing is saved until you approve it, and the check it saves is a plain browser check: the model never runs in a scheduled run.

When the goal cannot be checked on the site (the feature is not there, or the journey needs something a check cannot have, such as a real card payment), the agent stops and says why. For a journey behind a sign-in, add the account's email and password as variables (the password as a secret) and tick them under **Credentials**: the agent has the runner type them, and their values never reach the model.

## Explain a failure

When a check opens an incident, the run that opened it is explained in one call: whether the application is broken for users (app regression), only the check is out of date (check drift), the network between the location and the target failed (network), or the failure depends on timing (flaky), with a summary that cites the evidence and how confident the model is. For check drift in a browser check, it includes the script with the fix. The explanation shows on the run and becomes the incident's likely cause. A project whose agent works incidents gets more: the [incident agent](/docs/monitor/agent#incidents) starts from this explanation and checks it.

An explanation is made once per incident, not for each failure while it stays open, and never for a muted check or one in a maintenance window. **Explain this failure** on any failed run, or the `diagnose_run` MCP tool, asks for one; the answer is kept on the run. The model sees the check's definition, the run's steps, errors, console and network, and a screenshot of the failing step, with credentials blanked out first: headers such as `Authorization` and `Cookie`, passwords and client keys. An explanation that cannot be made never holds up the incident, which opens and pages as it would without one.

## What each plan includes

Each plan explains a number of failures a month: 50 on Free, 500 on Pro, 2,000 on Team and 20,000 on Enterprise. The agent has a monthly credit of model cost at Anthropic's list prices: $1, $10, $50 and $500. On Pro and Team the agent carries on past its credit, and what it costs after is billed ([Plans and billing](/docs/administer/billing)); on Free and during a trial it waits for the next month. An organization makes at most 20, 60, 120 or 600 model calls an hour. **Usage** shows this month's explanations and the agent's cost, by feature. Once the explanations are used, new ones are refused until the first of the next month (UTC), and the refusal names the date.

An organization that configures its own AI provider key in **Settings → AI** (Anthropic, OpenAI-compatible endpoints such as Ollama, vLLM, OpenRouter or LiteLLM, or Amazon Bedrock) calls the model with it: its provider bills the organization directly, and nothing it does counts against the plan.

On a self-hosted install, explanations and the agent need a model key in the control plane's configuration or the organization's own key ([Configuration](/docs/self-hosting/configuration)).
