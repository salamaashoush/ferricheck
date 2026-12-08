// Package provider is ferricheck's Terraform provider: checks, alerting,
// maintenance, status pages, values and locations of one organization,
// managed through its public API with an organization API key.
package provider

import (
	"context"
	"net/http"
	"os"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

var _ provider.Provider = (*ferricheckProvider)(nil)

type ferricheckProvider struct {
	version string
}

// New makes the provider of `version`.
func New(version string) func() provider.Provider {
	return func() provider.Provider {
		return &ferricheckProvider{version: version}
	}
}

type providerModel struct {
	URL    types.String `tfsdk:"url"`
	APIKey types.String `tfsdk:"api_key"`
	Org    types.String `tfsdk:"org"`
}

func (p *ferricheckProvider) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName = "ferricheck"
	resp.Version = p.version
}

func (p *ferricheckProvider) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Manages a ferricheck organization's checks, alerting, maintenance windows, status pages, " +
			"environments, variables and locations through its API.",
		Attributes: map[string]schema.Attribute{
			"url": schema.StringAttribute{
				Optional:    true,
				Description: "The ferricheck server, such as `https://ferricheck.example.com`. Defaults to `FERRICHECK_URL`.",
			},
			"api_key": schema.StringAttribute{
				Optional:    true,
				Sensitive:   true,
				Description: "An organization API key with the scopes the managed objects need. Defaults to `FERRICHECK_API_KEY`.",
			},
			"org": schema.StringAttribute{
				Optional: true,
				Description: "The organization's slug. Defaults to `FERRICHECK_ORG`, and otherwise to the one " +
					"organization the key reaches.",
			},
		},
	}
}

func (p *ferricheckProvider) Configure(ctx context.Context, req provider.ConfigureRequest, resp *provider.ConfigureResponse) {
	var config providerModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	pick := func(value types.String, env string) string {
		if !value.IsNull() && !value.IsUnknown() && value.ValueString() != "" {
			return value.ValueString()
		}
		return os.Getenv(env)
	}
	base := pick(config.URL, "FERRICHECK_URL")
	key := pick(config.APIKey, "FERRICHECK_API_KEY")
	org := pick(config.Org, "FERRICHECK_ORG")
	if base == "" {
		resp.Diagnostics.AddAttributeError(path.Root("url"), "No ferricheck server",
			"Set `url` in the provider block or FERRICHECK_URL.")
	}
	if key == "" {
		resp.Diagnostics.AddAttributeError(path.Root("api_key"), "No API key",
			"Set `api_key` in the provider block or FERRICHECK_API_KEY to an organization API key.")
	}
	if resp.Diagnostics.HasError() {
		return
	}
	client := newClient(base, key, org)
	if org == "" {
		var orgs struct {
			Items []struct {
				Slug string `json:"slug"`
			} `json:"items"`
		}
		if err := client.do(ctx, http.MethodGet, "/api/v1/orgs", nil, &orgs); err != nil {
			resp.Diagnostics.AddError("Could not list the key's organizations", err.Error())
			return
		}
		if len(orgs.Items) != 1 {
			resp.Diagnostics.AddAttributeError(path.Root("org"), "Which organization?",
				"The key reaches more than one organization, or none: set `org` or FERRICHECK_ORG to its slug.")
			return
		}
		client.org = orgs.Items[0].Slug
	}
	resp.DataSourceData = client
	resp.ResourceData = client
}

func (p *ferricheckProvider) Resources(_ context.Context) []func() resource.Resource {
	return []func() resource.Resource{
		newCheckResource,
		newChannelResource,
		newAlertRouteResource,
		newMaintenanceWindowResource,
		newSloResource,
		newChangeEventSourceResource,
		newStatusPageResource,
		newStatusPageComponentResource,
		newEnvironmentResource,
		newVariableResource,
		newLocationResource,
		newLocationKeyResource,
		newRoleResource,
		newNetworkAllowlistResource,
		newAuditDestinationResource,
	}
}

func (p *ferricheckProvider) DataSources(_ context.Context) []func() datasource.DataSource {
	return []func() datasource.DataSource{
		newOrganizationDataSource,
		newProjectDataSource,
		newLocationDataSource,
	}
}
