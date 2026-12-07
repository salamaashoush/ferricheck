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

## Recording from CI/CD

Send a `POST` request from your deployment workflow right after a rollout completes:

```shell
curl -sS -X POST "{% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects/{% var "project" /%}/change-events" \
  -H "Authorization: Bearer $FERRICHECK_TOKEN" \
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
