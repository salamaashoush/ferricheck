---
summary: Manage checks, alerting, maintenance, status pages, variables and locations with Terraform.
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
```

## What it manages

- `ferricheck_check`: a check of a project. Its kind's settings are
  `config`, as JSON; settings left out take the server's defaults.
- `ferricheck_channel` and `ferricheck_alert_route`: where alerts go, for
  the organization or one project.
- `ferricheck_maintenance_window`: the organization's or a project's.
- `ferricheck_status_page` and `ferricheck_status_page_component`.
- `ferricheck_environment` and `ferricheck_variable`. A secret's value is
  `value_wo`, a write-only argument (Terraform 1.11 or later): it is never
  kept in state, and is sent again whenever `value_wo_version` changes.
- `ferricheck_location` and `ferricheck_location_key`, whose `token` a
  runner joins with.

Data sources read the organization (`ferricheck_organization`), a project
by slug (`ferricheck_project`) and a location by slug
(`ferricheck_location`), the server's own locations included.

Every resource imports: an organization's object by its id, a project's
as `project/id`, a status page component as `status_page_id/id`, and a
location key as `location_id/id`. The API never shows a channel's
credentials or a key's token back, so an imported channel takes its
`config` from the configuration at the next apply, and an imported key
has no token.

Each resource's reference, with every attribute, is generated from the
provider's schema into `terraform-provider-ferricheck/docs`.
