---
summary: Record deployments, configuration updates, and feature flags to correlate releases with check charts and incidents.
---

**Change events** record when something changed in your service—a deployment, configuration update, feature-flag toggle, or external incident—so responders can immediately see whether a latency spike or outage lines up with a release.

View and record events in {% app path="/[org]/[project]/change-events" %}Change events{% /app %}.

## Event kinds and fields

Every change event belongs to a project and carries:

- **Kind**: `deploy`, `config`, `feature_flag`, `incident`, or `other`.
- **Title**: concise summary of the change (for example `Deploy checkout-api v2.14.0`).
- **Environment** (optional): target environment such as `production` or `staging`.
- **Version** and **Commit SHA** (optional): release tag and Git revision.
- **Link** (optional): `http://` or `https://` URL to a release, pull request, or change ticket.
- **Occurred at** (optional): UTC timestamp of the change (defaults to now).

## Inbound webhook sources (6 providers)

Connect your deployment and feature-flag platforms directly so every rollout
is recorded automatically without custom `curl` steps. Create a source under
{% app path="/[org]/[project]/change-events" %}Change events{% /app %} (or
declaratively with `ferricheck_change_event_source` in
[Terraform](/docs/automate/terraform)), choosing one of six signed webhook
providers:

- **GitHub** (`github`): deployments, releases, and workflow runs verified with `X-Hub-Signature-256`.
- **GitLab** (`gitlab`): deployment and pipeline hooks verified with `X-Gitlab-Token`.
- **Vercel** (`vercel`): deployment webhooks verified with `x-vercel-signature`.
- **Argo CD** (`argocd`): sync and rollout notifications.
- **LaunchDarkly** (`launchdarkly`): feature-flag toggles verified with `X-LD-Signature`.
- **Generic** (`generic`): HMAC-SHA256 signed JSON webhook for any custom pipeline.

Each source generates a unique `webhookUrl` and a one-time `signingSecret`
for verifying incoming payloads, and can optionally stamp a default
`environment` onto every ingested event.

## Recording from the CLI and CI/CD

Record, list, or delete change events directly from the CLI with
`ferricheck change-events`:

```shell
# Record a deployment event
ferricheck change-events record \
  --project storefront \
  --kind deploy \
  --title "Deploy storefront v2.14.0" \
  --environment production \
  --version v2.14.0 \
  --commit-sha "$GITHUB_SHA"

# List recent events
ferricheck change-events list --project storefront --environment production
```

When deploying checks with [monitoring as code](/docs/automate/monitoring-as-code),
pass `--record-change` (and optionally `--change-title` / `--change-revision`)
to `ferricheck deploy` to record a `deploy` change event automatically upon a
successful non-dry-run deploy:

```shell
ferricheck deploy --environment production --yes --record-change --change-revision "$GITHUB_SHA"
```

Or send a `POST` request directly from any workflow right after a rollout completes:

```shell
curl -sS -X POST "{% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects/{% var "project" /%}/change-events" \
  -H "Authorization: Bearer $FERRICHECK_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "kind": "deploy",
    "title": "Deploy storefront v2.14.0",
    "version": "v2.14.0",
    "environment": "production",
    "commitSha": "a1b2c3d4e5f6",
    "url": "https://github.com/acme/storefront/releases/tag/v2.14.0",
    "source": "github-actions"
  }'
```

Query recorded events with `GET /api/v1/orgs/{org}/projects/{project}/change-events`, filtering by `since`, `until`, `kind`, `environment`, and `limit` (up to 200). See the [API reference](/docs/api) for full schemas.

## Chart overlays and incident correlation

Recorded change events appear automatically wherever responders investigate regressions:

- **Check charts**: vertical color-coded markers overlay the **Response time** and **Runs** charts for the active time window (`24h`, `7d`, `30d`, `90d`). Hovering a chart bucket or marker pill shows the event's kind, title, version, environment, timestamp, and release link.
- **Incident detail**: a **Recent changes** strip highlights project change events recorded within two hours of when the [incident](/docs/respond/incidents) opened, showing exact timing relative to incident start (`12m before`, `At incident start`, `6m after`).
- **AI triage**: change events recorded before a failure give the [incident agent](/docs/monitor/agent) immediate release context when diagnosing likely causes.
