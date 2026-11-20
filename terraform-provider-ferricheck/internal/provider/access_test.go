package provider

import (
	"net/http"
	"os"
	"regexp"
	"testing"

	acc "github.com/hashicorp/terraform-plugin-testing/helper/resource"
)

// issueRecoveryCode has the Enterprise organization's owner, signed in,
// take its network recovery code, which a list needs before it is in force.
func issueRecoveryCode(t *testing.T) {
	t.Helper()
	base := os.Getenv("FERRICHECK_URL")
	request, _ := http.NewRequestWithContext(t.Context(), http.MethodPost,
		base+"/api/v1/orgs/"+enterpriseOrg+"/network/recovery-code", nil)
	request.Header.Set("Origin", base)
	request.Header.Set("Cookie", os.Getenv("FERRICHECK_ACC_OWNER_COOKIE"))
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	_ = response.Body.Close()
	if response.StatusCode != http.StatusCreated {
		t.Fatalf("issuing the recovery code answered %d", response.StatusCode)
	}
}

func TestAccRole(t *testing.T) {
	provider := enterpriseProvider()
	enterpriseCase(t,
		acc.TestStep{
			Config: provider + `
resource "ferricheck_role" "responder" {
  name            = "Terraform responder"
  description     = "Runs checks and answers incidents"
  project_actions = ["checks.run", "incidents.respond"]
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_role.responder", "base", "viewer"),
				acc.TestCheckResourceAttr("ferricheck_role.responder", "project_actions.#", "2"),
				acc.TestCheckResourceAttr("ferricheck_role.responder", "org_actions.#", "0"),
			),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_role" "responder" {
  name            = "Terraform responder"
  base            = "guest"
  org_actions     = ["audit.read"]
  project_actions = ["checks.run"]
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_role.responder", "base", "guest"),
				acc.TestCheckResourceAttr("ferricheck_role.responder", "org_actions.0", "audit.read"),
				acc.TestCheckResourceAttr("ferricheck_role.responder", "project_actions.#", "1"),
				acc.TestCheckResourceAttr("ferricheck_role.responder", "description", ""),
			),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_role" "responder" {
  name            = "Terraform responder"
  base            = "guest"
  org_actions     = ["audit.read"]
  project_actions = ["checks.run"]
}`,
			ResourceName:      "ferricheck_role.responder",
			ImportState:       true,
			ImportStateVerify: true,
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_role" "owning" {
  name        = "Terraform co-owner"
  org_actions = ["owners.manage"]
}`,
			ExpectError: regexp.MustCompile(`owners.manage stays with`),
		},
	)
}

func TestAccNetworkAllowlist(t *testing.T) {
	provider := enterpriseProvider()
	enterpriseCase(t,
		acc.TestStep{
			Config: provider + `
resource "ferricheck_network_allowlist" "this" {
  entries = [{ cidr = "127.0.0.1/32" }]
}`,
			ExpectError: regexp.MustCompile(`no owner holds a network\s+recovery\s+code`),
		},
		acc.TestStep{
			PreConfig: func() { issueRecoveryCode(t) },
			Config: provider + `
resource "ferricheck_network_allowlist" "this" {
  entries = [
    { cidr = "127.0.0.1/32", note = "Terraform" },
    { cidr = "2001:db8::/32" },
  ]
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_network_allowlist.this", "id", enterpriseOrg),
				acc.TestCheckResourceAttr("ferricheck_network_allowlist.this", "entries.#", "2"),
				acc.TestCheckResourceAttr("ferricheck_network_allowlist.this", "entries.0.note", "Terraform"),
				acc.TestCheckResourceAttr("ferricheck_network_allowlist.this", "entries.1.cidr", "2001:db8::/32"),
			),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_network_allowlist" "this" {
  entries = [{ cidr = "203.0.113.0/24" }]
}`,
			ExpectError: regexp.MustCompile(`leaves out your own address`),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_network_allowlist" "this" {
  entries = [{ cidr = "127.0.0.0/8", note = "Loopback" }]
}`,
			Check: acc.TestCheckResourceAttr("ferricheck_network_allowlist.this", "entries.0.cidr", "127.0.0.0/8"),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_network_allowlist" "this" {
  entries = [{ cidr = "127.0.0.0/8", note = "Loopback" }]
}`,
			ResourceName:            "ferricheck_network_allowlist.this",
			ImportState:             true,
			ImportStateId:           enterpriseOrg,
			ImportStateVerify:       true,
			ImportStateVerifyIgnore: []string{"confirm"},
		},
	)
}

func TestAccAuditDestination(t *testing.T) {
	provider := enterpriseProvider()
	enterpriseCase(t,
		acc.TestStep{
			Config: provider + `
resource "ferricheck_audit_destination" "siem" {
  name   = "Terraform SIEM"
  kind   = "splunk"
  url    = "https://splunk.example.com:8088"
  index  = "audit"
  secret = "hec-token"
}
resource "ferricheck_audit_destination" "archive" {
  name          = "Terraform archive"
  kind          = "s3"
  bucket        = "acme-audit"
  prefix        = "ferricheck/"
  region        = "eu-west-1"
  access_key_id = "AKIDEXAMPLE"
  secret        = "s3cr3t"
  enabled       = false
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckResourceAttr("ferricheck_audit_destination.siem", "enabled", "true"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.siem", "index", "audit"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.archive", "enabled", "false"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.archive", "prefix", "ferricheck/"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.archive", "path_style", "false"),
			),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_audit_destination" "siem" {
  name   = "Terraform SIEM"
  kind   = "splunk"
  url    = "https://splunk.example.com:8088"
  secret = "rotated-token"
}
resource "ferricheck_audit_destination" "archive" {
  name          = "Terraform archive"
  kind          = "s3"
  bucket        = "acme-audit"
  prefix        = "audit/"
  region        = "eu-west-1"
  access_key_id = "AKIDEXAMPLE"
  secret        = "s3cr3t"
}`,
			Check: acc.ComposeAggregateTestCheckFunc(
				acc.TestCheckNoResourceAttr("ferricheck_audit_destination.siem", "index"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.archive", "enabled", "true"),
				acc.TestCheckResourceAttr("ferricheck_audit_destination.archive", "prefix", "audit/"),
			),
		},
		acc.TestStep{
			// Somewhere else with the same secret: the provider gives it
			// again, as the server asks.
			Config: provider + `
resource "ferricheck_audit_destination" "siem" {
  name   = "Terraform SIEM"
  kind   = "splunk"
  url    = "https://siem.example.net:8088"
  secret = "rotated-token"
}`,
			Check: acc.TestCheckResourceAttr("ferricheck_audit_destination.siem", "url", "https://siem.example.net:8088"),
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_audit_destination" "siem" {
  name   = "Terraform SIEM"
  kind   = "splunk"
  url    = "https://siem.example.net:8088"
  secret = "rotated-token"
}`,
			ResourceName:            "ferricheck_audit_destination.siem",
			ImportState:             true,
			ImportStateVerify:       true,
			ImportStateVerifyIgnore: []string{"secret"},
		},
		acc.TestStep{
			Config: provider + `
resource "ferricheck_audit_destination" "inside" {
  name   = "Terraform inside"
  kind   = "splunk"
  url    = "https://10.0.0.5:8088"
  secret = "hec-token"
}`,
			ExpectError: regexp.MustCompile(`private address`),
		},
	)
}
