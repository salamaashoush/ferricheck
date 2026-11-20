package provider

import (
	"fmt"
	"os"
	"regexp"
	"testing"

	acc "github.com/hashicorp/terraform-plugin-testing/helper/resource"
	"github.com/hashicorp/terraform-plugin-testing/terraform"
)

func testCase(t *testing.T, steps ...acc.TestStep) {
	t.Helper()
	acc.Test(t, acc.TestCase{
		PreCheck:                 func() { preCheck(t) },
		ProtoV6ProviderFactories: protoV6ProviderFactories,
		Steps:                    steps,
	})
}

// enterpriseCase runs `steps`, which configure the provider with
// enterpriseProvider, against the organization on the Enterprise plan.
func enterpriseCase(t *testing.T, steps ...acc.TestStep) {
	t.Helper()
	acc.Test(t, acc.TestCase{
		PreCheck: func() {
			preCheck(t)
			for _, name := range []string{"FERRICHECK_ACC_ENTERPRISE_ORG", "FERRICHECK_ACC_ENTERPRISE_KEY"} {
				if os.Getenv(name) == "" {
					t.Fatalf("%s is not set: it names an organization on the Enterprise plan", name)
				}
			}
		},
		ProtoV6ProviderFactories: protoV6ProviderFactories,
		Steps:                    steps,
	})
}

// scopedID imports `name` as `<prefix>/<its id>`.
func scopedID(name, prefix string) acc.ImportStateIdFunc {
	return func(state *terraform.State) (string, error) {
		found, ok := state.RootModule().Resources[name]
		if !ok {
			return "", fmt.Errorf("%s is not in the state", name)
		}
		return prefix + "/" + found.Primary.ID, nil
	}
}

// attributeID imports `name` as `<its attribute>/<its id>`.
func attributeID(name, attribute string) acc.ImportStateIdFunc {
	return func(state *terraform.State) (string, error) {
		found, ok := state.RootModule().Resources[name]
		if !ok {
			return "", fmt.Errorf("%s is not in the state", name)
		}
		return found.Primary.Attributes[attribute] + "/" + found.Primary.ID, nil
	}
}

// location is a location of its own for `test`, whose slug no other test
// takes: a deleted location's slug stays taken.
func location(test string) string {
	return fmt.Sprintf(`
resource "ferricheck_location" "office" {
  name   = "Terraform %s"
  region = "eu-west"
}
`, test)
}

func TestAccLocationAndKey(t *testing.T) {
	testCase(t,
		acc.TestStep{
			Config: location("office") + `
resource "ferricheck_location_key" "rack" {
  location_id = ferricheck_location.office.id
  name        = "rack 1"
  labels      = ["gpu"]
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_location.office", "slug", "terraform-office"),
				acc.TestCheckResourceAttr("ferricheck_location.office", "isolation", "process"),
				acc.TestCheckResourceAttr("ferricheck_location.office", "paused", "false"),
				acc.TestMatchResourceAttr("ferricheck_location_key.rack", "token", regexp.MustCompile(`^fcl_`)),
				acc.TestCheckResourceAttr("ferricheck_location_key.rack", "labels.0", "gpu"),
			),
		},
		acc.TestStep{
			Config: `
resource "ferricheck_location" "office" {
  name        = "Terraform office"
  region      = "eu-central"
  paused      = true
  max_running = 3
}
resource "ferricheck_location_key" "rack" {
  location_id = ferricheck_location.office.id
  name        = "rack 1"
  labels      = ["gpu"]
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_location.office", "region", "eu-central"),
				acc.TestCheckResourceAttr("ferricheck_location.office", "paused", "true"),
				acc.TestCheckResourceAttr("ferricheck_location.office", "max_running", "3"),
			),
		},
		acc.TestStep{ResourceName: "ferricheck_location.office", ImportState: true, ImportStateVerify: true},
		acc.TestStep{
			ResourceName: "ferricheck_location_key.rack", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc:       attributeID("ferricheck_location_key.rack", "location_id"),
			ImportStateVerifyIgnore: []string{"token"},
		},
	)
}

func TestAccCheck(t *testing.T) {
	check := func(name, tags string) string {
		return location("checks") + fmt.Sprintf(`
resource "ferricheck_check" "health" {
  project          = "web"
  name             = %q
  kind             = "http"
  config           = jsonencode({ url = "https://example.com/health" })
  interval_seconds = 300
  locations        = [ferricheck_location.office.id]
  tags             = %s
  severity         = "major"
  variables        = { REGION = "eu" }
}`, name, tags)
	}
	testCase(t,
		acc.TestStep{
			Config: check("Health", `["api"]`),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_check.health", "name", "Health"),
				acc.TestCheckResourceAttr("ferricheck_check.health", "tags.0", "api"),
				acc.TestCheckResourceAttr("ferricheck_check.health", "enabled", "true"),
				acc.TestCheckResourceAttr("ferricheck_check.health", "variables.REGION", "eu"),
				acc.TestCheckResourceAttrSet("ferricheck_check.health", "timeout_ms"),
			),
		},
		acc.TestStep{
			Config: check("Health of the API", `["api", "edge"]`),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_check.health", "name", "Health of the API"),
				acc.TestCheckResourceAttr("ferricheck_check.health", "tags.#", "2"),
			),
		},
		acc.TestStep{
			ResourceName: "ferricheck_check.health", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc: scopedID("ferricheck_check.health", "web"),
			// The server answers with its defaults filled in.
			ImportStateVerifyIgnore: []string{"config"},
		},
	)
}

func TestAccChannelAndRoutes(t *testing.T) {
	config := func(enabled, tags string) string {
		return fmt.Sprintf(`
resource "ferricheck_channel" "hook" {
  name    = "Ops hook"
  config  = jsonencode({ kind = "webhook", url = "https://hooks.example.com/ferricheck" })
  enabled = %s
}
resource "ferricheck_alert_route" "org" {
  channel_id = ferricheck_channel.hook.id
  tags       = %s
  severities = ["critical"]
}
resource "ferricheck_alert_route" "web" {
  project    = "web"
  channel_id = ferricheck_channel.hook.id
}`, enabled, tags)
	}
	testCase(t,
		acc.TestStep{
			Config: config("true", `["payments"]`),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_channel.hook", "kind", "webhook"),
				acc.TestCheckResourceAttr("ferricheck_alert_route.org", "subject", "incidents"),
				acc.TestCheckResourceAttr("ferricheck_alert_route.org", "severities.0", "critical"),
				acc.TestCheckResourceAttrSet("ferricheck_alert_route.web", "covers"),
			),
		},
		acc.TestStep{
			Config: config("false", `["payments", "search"]`),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_channel.hook", "enabled", "false"),
				acc.TestCheckResourceAttr("ferricheck_alert_route.org", "tags.#", "2"),
			),
		},
		acc.TestStep{
			ResourceName: "ferricheck_channel.hook", ImportState: true, ImportStateVerify: true,
			ImportStateVerifyIgnore: []string{"config"},
		},
		acc.TestStep{ResourceName: "ferricheck_alert_route.org", ImportState: true, ImportStateVerify: true},
		acc.TestStep{
			ResourceName: "ferricheck_alert_route.web", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc: scopedID("ferricheck_alert_route.web", "web"),
		},
	)
}

func TestAccMaintenanceWindows(t *testing.T) {
	config := func(name string) string {
		return fmt.Sprintf(`
resource "ferricheck_maintenance_window" "org" {
  name      = %q
  starts_at = "2030-01-01T00:00:00Z"
  ends_at   = "2030-01-01T02:00:00Z"
  tags      = ["database"]
}
resource "ferricheck_maintenance_window" "web" {
  project    = "web"
  name       = "Deploy"
  starts_at  = "2030-01-02T22:00:00Z"
  ends_at    = "2030-01-02T23:00:00Z"
  recurrence = "weekly"
  timezone   = "Europe/Berlin"
}`, name)
	}
	testCase(t,
		acc.TestStep{
			Config: config("Database upgrade"),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_maintenance_window.org", "recurrence", "none"),
				acc.TestCheckResourceAttr("ferricheck_maintenance_window.web", "timezone", "Europe/Berlin"),
			),
		},
		acc.TestStep{
			Config: config("Database upgrade, part two"),
			Check:  acc.TestCheckResourceAttr("ferricheck_maintenance_window.org", "name", "Database upgrade, part two"),
		},
		acc.TestStep{ResourceName: "ferricheck_maintenance_window.org", ImportState: true, ImportStateVerify: true},
		acc.TestStep{
			ResourceName: "ferricheck_maintenance_window.web", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc: scopedID("ferricheck_maintenance_window.web", "web"),
		},
	)
}

func TestAccStatusPage(t *testing.T) {
	config := func(published, description string) string {
		return location("status") + fmt.Sprintf(`
resource "ferricheck_check" "home" {
  project          = "web"
  name             = "Home page"
  kind             = "http"
  config           = jsonencode({ url = "https://example.com/" })
  interval_seconds = 300
  locations        = [ferricheck_location.office.id]
}
resource "ferricheck_status_page" "public" {
  title     = "Acme status"
  slug      = "acme-terraform"
  published = %s
  accent    = "#1d4ed8"
}
resource "ferricheck_status_page_component" "site" {
  status_page_id = ferricheck_status_page.public.id
  name           = "Website"
  description    = %q
  group_name     = "Public"
  check_ids      = [ferricheck_check.home.id]
  automation = {
    mode             = "draft"
    impact           = "partial_outage"
    cooldown_minutes = 30
    first_message    = "We are looking into it."
    last_message     = "It is fixed."
    notify           = false
  }
}`, published, description)
	}
	testCase(t,
		acc.TestStep{
			Config: config("false", "The shop"),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_status_page.public", "slug", "acme-terraform"),
				acc.TestCheckResourceAttr("ferricheck_status_page.public", "accent", "#1d4ed8"),
				acc.TestCheckResourceAttr("ferricheck_status_page_component.site", "automation.mode", "draft"),
				acc.TestCheckResourceAttrPair("ferricheck_status_page_component.site", "check_ids.0", "ferricheck_check.home", "id"),
			),
		},
		acc.TestStep{
			Config: config("true", "The shop and its checkout"),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_status_page.public", "published", "true"),
				acc.TestCheckResourceAttr("ferricheck_status_page_component.site", "description", "The shop and its checkout"),
			),
		},
		acc.TestStep{ResourceName: "ferricheck_status_page.public", ImportState: true, ImportStateVerify: true},
		acc.TestStep{
			ResourceName: "ferricheck_status_page_component.site", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc: attributeID("ferricheck_status_page_component.site", "status_page_id"),
		},
	)
}

func TestAccEnvironmentAndVariables(t *testing.T) {
	config := func(environment, plain string, version int) string {
		return fmt.Sprintf(`
resource "ferricheck_environment" "staging" {
  project = "web"
  name    = %q
}
resource "ferricheck_variable" "base_url" {
  name  = "BASE_URL"
  kind  = "plain"
  value = %q
}
resource "ferricheck_variable" "password" {
  project          = "web"
  name             = "SHOP_PASSWORD"
  kind             = "secret"
  value_wo         = "s3cret-%d"
  value_wo_version = %d
}
resource "ferricheck_variable" "staging_url" {
  project        = "web"
  environment_id = ferricheck_environment.staging.id
  name           = "BASE_URL"
  kind           = "plain"
  value          = "https://staging.example.com"
}`, environment, plain, version, version)
	}
	testCase(t,
		acc.TestStep{
			Config: config("staging", "https://example.com", 1),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_variable.base_url", "value", "https://example.com"),
				acc.TestCheckNoResourceAttr("ferricheck_variable.password", "value_wo"),
				acc.TestCheckResourceAttr("ferricheck_variable.password", "version", "1"),
				acc.TestCheckResourceAttrPair("ferricheck_variable.staging_url", "environment_id", "ferricheck_environment.staging", "id"),
			),
		},
		acc.TestStep{
			Config: config("pre-production", "https://www.example.com", 2),
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_environment.staging", "name", "pre-production"),
				acc.TestCheckResourceAttr("ferricheck_variable.base_url", "value", "https://www.example.com"),
				acc.TestCheckResourceAttr("ferricheck_variable.password", "version", "2"),
			),
		},
		acc.TestStep{
			ResourceName: "ferricheck_environment.staging", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc: scopedID("ferricheck_environment.staging", "web"),
		},
		acc.TestStep{ResourceName: "ferricheck_variable.base_url", ImportState: true, ImportStateVerify: true},
		acc.TestStep{
			ResourceName: "ferricheck_variable.password", ImportState: true, ImportStateVerify: true,
			ImportStateIdFunc:       scopedID("ferricheck_variable.password", "web"),
			ImportStateVerifyIgnore: []string{"value_wo_version"},
		},
	)
}

func TestAccDataSources(t *testing.T) {
	testCase(t,
		acc.TestStep{
			Config: location("data") + `
data "ferricheck_organization" "this" {}
data "ferricheck_project" "web" {
  slug = "web"
}
data "ferricheck_location" "office" {
  slug = ferricheck_location.office.slug
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttrSet("data.ferricheck_organization.this", "id"),
				acc.TestCheckResourceAttr("data.ferricheck_organization.this", "name", "Acme"),
				acc.TestCheckResourceAttr("data.ferricheck_project.web", "name", "Web"),
				acc.TestCheckResourceAttrPair("data.ferricheck_location.office", "id", "ferricheck_location.office", "id"),
				acc.TestCheckResourceAttr("data.ferricheck_location.office", "private", "true"),
			),
		},
	)
}
