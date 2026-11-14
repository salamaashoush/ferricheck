---
summary: Make a browser check by recording a journey in a remote browser or by describing it for AI to write, and let AI diagnose a failure.
---

A browser check can start from a script you write, a journey you record, or a goal you describe. When a check fails, AI can say why.

## Record a journey

**Record a journey** opens a browser on a location's runner and shows it live. Click and type through the journey as a user would; each step becomes a line of the script, with locators chosen as Playwright's code generator chooses them. Values you type into fields marked secret stay out of the steps, the replay and the viewers, and become the project's secrets when you save. **Use as check** turns the recording into a browser check you can edit before saving.

## Draft with AI

**Draft with AI** takes a goal in a sentence ("sign in, add a shirt to the cart and reach checkout") and the address to start from. A browser at the location you pick opens the page and reads it, and the model writes a script from what is there. The script runs straight away as a test. When it fails, the model reads why and writes the whole script again, up to three tries.

A draft stops sooner when the model judges the goal cannot be checked on the site (the feature is not there, or the journey needs something a check cannot have, such as a real card payment), and when it writes a script it already tried, which would fail the same way. The AI draft's page shows each step: what each script checks, why each run failed, and the browser as it read the page. **Try again** starts over from the page with three more tries.

The result is a plain browser check you review and save: the model never runs in a scheduled run. It sees the start page and the names of the project's variables, never their values; a script reads a credential as `process.env.NAME`, and the runner fills it in. For a journey behind a sign-in, add the account's email and password as variables (the password as a secret) before you start the draft, and name them in the goal.

## Diagnose a failure

When a check opens an incident, the run that opened it is diagnosed: whether the application is broken for users (app regression), only the check is out of date (check drift), the network between the location and the target failed (network), or the failure depends on timing (flaky), with a summary that cites the evidence and how confident the model is. For check drift in a browser check, it includes the script with the fix. The diagnosis shows on the run and becomes the incident's likely cause.

A diagnosis is made once per incident, not for each failure while it stays open, and never for a muted check or one in a maintenance window. **Diagnose** on any failed run, or the `diagnose_run` MCP tool, asks for one; the answer is kept on the run. The model sees the check's definition, the run's steps, errors, console and network, and a screenshot of the failing step, with credentials blanked out first: headers such as `Authorization` and `Cookie`, passwords and client keys. A diagnosis that cannot be made never holds up the incident, which opens and pages as it would without one.

## Allowance

Each plan includes a monthly AI allowance, what an organization's drafts and diagnoses may cost at the model's list prices: $1 on Free, $20 on Team, $200 on Enterprise. An organization makes at most 20, 120 or 600 model calls an hour. **Usage** shows what this month has cost, by feature. Once the allowance is spent, new drafts and diagnoses are refused until the first of the next month (UTC), and the refusal names the date.

On a self-hosted install, drafts and diagnosis need a model key in the control plane's configuration ([Configuration](/docs/self-hosting/configuration)); without one, both are switched off.
