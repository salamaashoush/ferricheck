---
summary: Declare a project's checks, [[slo]] objectives, values, alert routes and maintenance windows in a ferricheck.toml and deploy it.
---

`ferricheck deploy` syncs a project to a TOML declaration in the API's own
shape. Checks are matched by `key`; checks made in the web app have no key
and are never touched.

```toml
project = "default"

[[check]]
key = "api-health"
name = "API health"
kind = "http"
intervalSeconds = 60
locations = ["eu-west"]
config = { url = "https://api.example.com/health", assertions = [
  { source = "status_code", comparison = "equals", target = "200" },
  { source = "json_body", property = "$.status", comparison = "equals", target = "ok" },
] }

[[check]]
key = "checkout"
name = "Checkout"
kind = "browser"
intervalSeconds = 600
locations = ["eu-west", "us-east"]
config = { scriptFile = "checks/checkout.test.ts" }
```

```bash
FERRICHECK_URL=https://ferricheck.example.com FERRICHECK_ORG=acme \
FERRICHECK_API_KEY=fck_... ferricheck deploy --dry-run
```

A deploy that would delete checks changes nothing when made with an API
key: it prints what it would delete and exits with code 2. Run it again
with `--yes` once that is what you want; a CI job that prunes on purpose
passes `--yes` every time. Over HTTP the first answer is `428
confirmation_required` with the plan and a token valid for ten minutes, and
the same request with the token as `confirmation` goes ahead.

To start from checks that already exist, `ferricheck export --project
default > ferricheck.toml` writes the project in that format. Exporting hands
the project to code: a check without a key gets one made from its name, and
from then on a deploy that leaves it out deletes it. Deploying the exported
file straight back changes nothing.

One declaration can monitor several environments of a project. Its
`[variables]` are the project's, `[environments.NAME.variables]` override
them for that environment, and a check's own `variables` override both:

```toml
project = "default"

[variables]
BASE_URL = "https://example.com"

[environments.staging.variables]
BASE_URL = "https://staging.example.com"

[environments.production]

[[check]]
key = "home"
name = "Home page"
kind = "http"
intervalSeconds = 300
locations = ["eu-west"]
variables = { HEALTH_PATH = "/health" }
config = { url = "{{BASE_URL}}{{HEALTH_PATH}}" }
```

`ferricheck deploy --environment staging` (or `environment = "staging"` in
the file) deploys the checks to run in staging; the same file deployed with
`--environment production` keeps a second set in production. A deploy
creates, updates and prunes only the checks of its project and
environment. It creates the environments the file names and sets the
variables it lists, but deletes neither; changing them needs a project admin
and, for an API key, the `secrets:write` scope, while redeploying unchanged
values needs neither. Secrets never appear in the file: set them in the app
or API. `ferricheck export --environment staging` writes that environment's
checks with every section above, and deploys back unchanged.

A check's run policy sits beside its other settings: `retries`,
`retryDelaySeconds`, `retryBackoff` (`fixed`, `linear`, `exponential`),
`retryElsewhere` (retry a failed attempt from another of the check's
locations with a runner online; the result still counts for the location
that failed), `locationQuorum` and `runStrategy`.

## Declaring SLOs (`[[slo]]`)

Declare project [SLOs](/docs/respond/slos) alongside your checks with one
`[[slo]]` table per objective. Reference checks declared in the same file by
their `key` (leave `checks` empty to cover every check in the project):

```toml
[[slo]]
name = "API Availability"
description = "Core API uptime"
sliKind = "availability"
targetPct = 99.9
windowDays = 30
minRunsForAlert = 10
enabled = true
checks = ["api-health"]

[[slo]]
name = "Global Latency"
sliKind = "latency_budget"
latencyThresholdMs = 500
targetPct = 99.5
windowDays = 14
minRunsForAlert = 20
enabled = true
```

`ferricheck export` writes existing SLOs as `[[slo]]` blocks too, and
`ferricheck deploy` creates, updates, and prunes managed SLOs in the same
pass as checks.

## Recording a deployment change event

Pass `--record-change` to `ferricheck deploy` to automatically record a
`deploy` [change event](/docs/respond/change-events) whenever a non-dry-run
deploy succeeds, so check charts and incident timelines mark the exact moment
monitoring or service configuration changed:

```bash
ferricheck deploy --environment production --yes \
  --record-change \
  --change-title "Deploy storefront v2.14.0" \
  --change-revision "${GITHUB_SHA}"
```

`--change-title` and `--change-revision` each imply `--record-change`. When
omitted, ferricheck derives a concise title summarizing the deploy and picks
up the Git commit SHA from CI or the local checkout when available.
