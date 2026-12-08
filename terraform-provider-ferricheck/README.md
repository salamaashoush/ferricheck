# Terraform Provider for ferricheck

Official Terraform provider for managing a ferricheck organization's checks, SLOs, change-event sources, alerting, maintenance windows, status pages, environments, variables, private locations, RBAC roles, network allowlists, and SIEM audit destinations as code.

Built with the [Terraform Plugin Framework](https://github.com/hashicorp/terraform-plugin-framework) (Go `1.27.4`, module `github.com/salamaashoush/ferricheck/terraform-provider-ferricheck`).

## Quick Example

```hcl
terraform {
  required_providers {
    ferricheck = {
      source = "salamaashoush/ferricheck"
    }
  }
}

# `url`, `api_key`, and `org` default to FERRICHECK_URL, FERRICHECK_API_KEY, and FERRICHECK_ORG.
provider "ferricheck" {
  url = "https://ferricheck.example.com"
  org = "acme"
}

data "ferricheck_project" "storefront" {
  slug = "storefront"
}

resource "ferricheck_check" "homepage" {
  project_id       = data.ferricheck_project.storefront.id
  name             = "Homepage"
  kind             = "http"
  interval_seconds = 60
  config_json = jsonencode({
    method = "GET"
    url    = "https://shop.example.com"
  })
}
```

## Supported Resources (15)

| Resource | Documentation |
|---|---|
| `ferricheck_check` | [`docs/resources/check.md`](docs/resources/check.md) |
| `ferricheck_slo` | [`docs/resources/slo.md`](docs/resources/slo.md) |
| `ferricheck_change_event_source` | [`docs/resources/change_event_source.md`](docs/resources/change_event_source.md) |
| `ferricheck_channel` | [`docs/resources/channel.md`](docs/resources/channel.md) |
| `ferricheck_alert_route` | [`docs/resources/alert_route.md`](docs/resources/alert_route.md) |
| `ferricheck_maintenance_window` | [`docs/resources/maintenance_window.md`](docs/resources/maintenance_window.md) |
| `ferricheck_status_page` | [`docs/resources/status_page.md`](docs/resources/status_page.md) |
| `ferricheck_status_page_component` | [`docs/resources/status_page_component.md`](docs/resources/status_page_component.md) |
| `ferricheck_environment` | [`docs/resources/environment.md`](docs/resources/environment.md) |
| `ferricheck_variable` | [`docs/resources/variable.md`](docs/resources/variable.md) |
| `ferricheck_location` | [`docs/resources/location.md`](docs/resources/location.md) |
| `ferricheck_location_key` | [`docs/resources/location_key.md`](docs/resources/location_key.md) |
| `ferricheck_role` | [`docs/resources/role.md`](docs/resources/role.md) |
| `ferricheck_network_allowlist` | [`docs/resources/network_allowlist.md`](docs/resources/network_allowlist.md) |
| `ferricheck_audit_destination` | [`docs/resources/audit_destination.md`](docs/resources/audit_destination.md) |

## Supported Data Sources (3)

| Data Source | Documentation |
|---|---|
| `ferricheck_organization` | [`docs/data-sources/organization.md`](docs/data-sources/organization.md) |
| `ferricheck_project` | [`docs/data-sources/project.md`](docs/data-sources/project.md) |
| `ferricheck_location` | [`docs/data-sources/location.md`](docs/data-sources/location.md) |

See [`docs/index.md`](docs/index.md) and [`examples/`](examples/provider/provider.tf) for complete schema documentation and HCL examples.

## Build & Test

```bash
# Vet, run unit tests, and regenerate tfplugindocs (from repository root)
just terraform

# Or directly in this directory
go vet ./...
go test ./...
go build -o terraform-provider-ferricheck .

# Acceptance tests against a live local ferricheck-server (requires a dedicated Postgres database)
FERRICHECK_ACC_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5433/ferricheck_acc \
  just terraform-acc
```
