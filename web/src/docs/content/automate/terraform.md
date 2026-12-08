---
summary: Manage checks, SLOs, change event sources, alerting, maintenance, status pages, variables, locations and SIEM destinations with Terraform.
---

The ferricheck Terraform provider manages one organization through its API,
beside or instead of [monitoring as code](/docs/automate/monitoring-as-code).
It authenticates with an organization API key; an admin key manages
everything below.

```terraform
terraform {
  required_providers {
    ferricheck = {
      source = "ferricheck/ferricheck"
    }
  }
}

# url, api_key and org default to FERRICHECK_URL, FERRICHECK_API_KEY and
# FERRICHECK_ORG; org may be left out when the key reaches one organization.
provider "ferricheck" {
  url = "https://ferricheck.example.com"
}

data "ferricheck_location" "office" {
  slug = "office"
}

resource "ferricheck_check" "health" {
  project          = "web"
  name             = "API health"
  kind             = "http"
  config           = jsonencode({ url = "https://api.example.com/health" })
  interval_seconds = 60
  locations        = [data.ferricheck_location.office.id]
}

resource "ferricheck_slo" "api_availability" {
  project    = "web"
  name       = "API availability"
  sli_kind   = "availability"
  target_pct = 99.9
  window_days = 28
  check_ids  = [ferricheck_check.health.id]
}

resource "ferricheck_change_event_source" "github_deploys" {
  project         = "web"
  name            = "GitHub production deploys"
  source_provider = "github"
  environment     = "production"
}
```

## What it manages

- `ferricheck_check`: a check of a project. Its kind's settings are
  `config`, as JSON; settings left out take the server's defaults.
- `ferricheck_slo`: a [Service Level Objective](/docs/respond/slos) for a
  project, configuring `sli_kind` (`availability` or `latency_budget`),
  `latency_threshold_ms`, `target_pct`, `window_days`, `min_runs_for_alert`,
  `enabled` and `check_ids` (empty covers every check in the project).
- `ferricheck_change_event_source`: an inbound webhook source for
  [change events](/docs/respond/change-events) (`source_provider`: `github`,
  `gitlab`, `vercel`, `argocd`, `launchdarkly`, or `generic`). Exports the
  generated `webhook_url` and one-time sensitive `signing_secret`.
- `ferricheck_channel` and `ferricheck_alert_route`: where alerts go, for
  the organization or one project.
- `ferricheck_maintenance_window`: the organization's or a project's.
- `ferricheck_status_page` and `ferricheck_status_page_component`.
- `ferricheck_environment` and `ferricheck_variable`. A secret's value is
  `value_wo`, a write-only argument (Terraform 1.11 or later): it is never
  kept in state, and is sent again whenever `value_wo_version` changes.
- `ferricheck_location` and `ferricheck_location_key`, whose `token` a
  runner joins with.
- `ferricheck_role`: a [custom role](/docs/administer/custom-roles).
  Destroying one its holders still hold needs `replacement_on_delete`.
- `ferricheck_network_allowlist`: the organization's
  [allowlist](/docs/administer/network-allowlist), one per organization.
  A list that leaves out the address Terraform runs from needs
  `confirm = true`, and a list naming any network is saved only once an
  owner of the organization holds its recovery code (an owner takes it,
  signed in, under Settings, Network).
- `ferricheck_audit_destination`: SIEM and archive sinks for the
  [audit log](/docs/administer/audit-destinations) — S3-compatible buckets
  (`s3`) and Splunk HTTP Event Collector (`splunk`), alongside Datadog Logs
  HTTP Intake (`datadog`), Elasticsearch/OpenSearch `_bulk` (`elastic`), and
  HMAC-SHA256 signed webhooks (`webhook`) supported by the audit destinations
  API. Its `secret` goes with every change, since the server takes a
  destination somewhere else only with its secret given again.

Data sources read the organization (`ferricheck_organization`), a project
by slug (`ferricheck_project`) and a location by slug
(`ferricheck_location`), the server's own locations included.

Every resource imports: an organization's object by its id, a project's
as `project/id`, a status page component as `status_page_id/id`, and a
location key as `location_id/id`, and the allowlist by the organization's
slug. The API never shows a channel's credentials, an audit destination's
`secret`, a change event source's `signing_secret` or a key's token back,
so an imported channel or destination takes them from the configuration at
the next apply, and an imported key or change event source has no secret.

Each resource's reference, with every attribute, is generated from the
provider's schema into `terraform-provider-ferricheck/docs`.
