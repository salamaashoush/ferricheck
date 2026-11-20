package provider

import (
	"context"
	"fmt"
	"net/http"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type networkAllowlistResource struct{ clientHolder }

func newNetworkAllowlistResource() resource.Resource { return &networkAllowlistResource{} }

type networkAllowlistModel struct {
	ID      types.String `tfsdk:"id"`
	Entries types.List   `tfsdk:"entries"`
	Confirm types.Bool   `tfsdk:"confirm"`
}

type networkEntry struct {
	CIDR string `json:"cidr" tfsdk:"cidr"`
	Note string `json:"note" tfsdk:"note"`
}

type networkSettingsAPI struct {
	Entries []networkEntry `json:"entries"`
}

var networkEntryType = types.ObjectType{AttrTypes: map[string]attr.Type{
	"cidr": types.StringType,
	"note": types.StringType,
}}

func (r *networkAllowlistResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_network_allowlist"
}

func (r *networkAllowlistResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "The organization's network allowlist: the IPv4 and IPv6 addresses and ranges its members, " +
			"API keys, agents and SCIM reach it from. One per organization; destroying it admits every address " +
			"again. Runners, tunnels, status pages and webhooks are not held to it. A list naming any " +
			"network is refused until an owner of the organization holds a network recovery code: each owner " +
			"takes their own, signed in, under Settings, Network, or saving a list there gives them one.",
		Attributes: map[string]schema.Attribute{
			"id": schema.StringAttribute{Computed: true, Description: "The organization's slug."},
			"entries": schema.ListNestedAttribute{
				Required:    true,
				Description: "Each an address or a CIDR range with no bits past its prefix.",
				NestedObject: schema.NestedAttributeObject{
					Attributes: map[string]schema.Attribute{
						"cidr": schema.StringAttribute{Required: true, Description: "Such as `203.0.113.0/24`."},
						"note": schema.StringAttribute{
							Optional:    true,
							Computed:    true,
							Default:     stringdefault.StaticString(""),
							Description: "What the range is.",
						},
					},
				},
			},
			"confirm": schema.BoolAttribute{
				Optional: true,
				Computed: true,
				Default:  booldefault.StaticBool(false),
				Description: "Save a list that leaves out the address Terraform runs from, which ends its own access " +
					"from there.",
			},
		},
	}
}

func (r *networkAllowlistResource) put(ctx context.Context, plan networkAllowlistModel) (networkSettingsAPI, error) {
	entries := []networkEntry{}
	if diags := plan.Entries.ElementsAs(ctx, &entries, false); diags.HasError() {
		return networkSettingsAPI{}, fmt.Errorf("the entries are not a list of cidr and note")
	}
	var saved networkSettingsAPI
	err := r.client.do(ctx, http.MethodPut, r.client.orgPath("/network"), map[string]any{
		"entries": entries,
		"confirm": plan.Confirm.ValueBool(),
	}, &saved)
	return saved, err
}

func (m *networkAllowlistModel) from(org string, api networkSettingsAPI) {
	values := make([]attr.Value, 0, len(api.Entries))
	for _, entry := range api.Entries {
		values = append(values, types.ObjectValueMust(networkEntryType.AttrTypes, map[string]attr.Value{
			"cidr": types.StringValue(entry.CIDR),
			"note": types.StringValue(entry.Note),
		}))
	}
	m.ID = types.StringValue(org)
	m.Entries = types.ListValueMust(networkEntryType, values)
}

func (r *networkAllowlistResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan networkAllowlistModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	saved, err := r.put(ctx, plan)
	if err != nil {
		resp.Diagnostics.AddError("Could not save the network allowlist", err.Error())
		return
	}
	plan.from(r.client.org, saved)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *networkAllowlistResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state networkAllowlistModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found networkSettingsAPI
	err := r.client.do(ctx, http.MethodGet, r.client.orgPath("/network"), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the network allowlist", err.Error())
		return
	}
	state.from(r.client.org, found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *networkAllowlistResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan networkAllowlistModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	saved, err := r.put(ctx, plan)
	if err != nil {
		resp.Diagnostics.AddError("Could not save the network allowlist", err.Error())
		return
	}
	plan.from(r.client.org, saved)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *networkAllowlistResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	err := r.client.do(ctx, http.MethodPut, r.client.orgPath("/network"), map[string]any{"entries": []networkEntry{}}, nil)
	if err != nil {
		resp.Diagnostics.AddError("Could not clear the network allowlist", err.Error())
	}
}

// ImportState takes the organization's slug.
func (r *networkAllowlistResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
