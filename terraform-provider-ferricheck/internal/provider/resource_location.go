package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type locationResource struct{ clientHolder }

func newLocationResource() resource.Resource { return &locationResource{} }

type locationModel struct {
	ID                  types.String `tfsdk:"id"`
	Name                types.String `tfsdk:"name"`
	Slug                types.String `tfsdk:"slug"`
	Region              types.String `tfsdk:"region"`
	Isolation           types.String `tfsdk:"isolation"`
	Paused              types.Bool   `tfsdk:"paused"`
	MaxRunning          types.Int64  `tfsdk:"max_running"`
	OfflineAlertMinutes types.Int64  `tfsdk:"offline_alert_minutes"`
}

type locationAPI struct {
	ID                  string  `json:"id"`
	Slug                string  `json:"slug"`
	Name                string  `json:"name"`
	Region              string  `json:"region"`
	Isolation           string  `json:"isolation"`
	PausedAt            *string `json:"pausedAt"`
	MaxRunning          *int64  `json:"maxRunning"`
	OfflineAlertMinutes *int64  `json:"offlineAlertMinutes"`
}

func (r *locationResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_location"
}

func (r *locationResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A private location: where the organization's own runners run its checks.",
		Attributes: map[string]schema.Attribute{
			"id":   idAttribute(),
			"name": schema.StringAttribute{Required: true, Description: "Its name."},
			"slug": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "What checks and the CLI name it by; made from the name unless given.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace(), stringplanmodifier.UseStateForUnknown()},
			},
			"region": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "Where it is, as shown beside it.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"isolation": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "`process` (each job a process on a machine the organization trusts) or `sandbox` (each job in a fresh sandbox).",
				Validators:    []validator.String{stringvalidator.OneOf("process", "sandbox")},
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"paused": schema.BoolAttribute{
				Optional: true, Computed: true,
				Description: "Its runners take no new work while paused.",
			},
			"max_running": schema.Int64Attribute{
				Optional:    true,
				Description: "The most jobs its runners run at once; unlimited when unset.",
			},
			"offline_alert_minutes": schema.Int64Attribute{
				Optional:    true,
				Description: "Minutes with no runner online before the organization is alerted; never when unset.",
			},
		},
	}
}

func (r *locationResource) path(id string) string {
	return r.client.orgPath("/locations/" + url.PathEscape(id))
}

func (m *locationModel) from(api locationAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Slug = types.StringValue(api.Slug)
	m.Region = types.StringValue(api.Region)
	m.Isolation = types.StringValue(api.Isolation)
	m.Paused = types.BoolValue(api.PausedAt != nil)
	m.MaxRunning = optionalInt64(api.MaxRunning)
	m.OfflineAlertMinutes = optionalInt64(api.OfflineAlertMinutes)
}

// patch is every setting a location's PATCH takes, unset ones cleared.
func (m *locationModel) patch() map[string]any {
	body := map[string]any{
		"name":                m.Name.ValueString(),
		"maxRunning":          int64OrNil(m.MaxRunning),
		"offlineAlertMinutes": int64OrNil(m.OfflineAlertMinutes),
	}
	if region := stringOrNil(m.Region); region != nil {
		body["region"] = *region
	}
	if isolation := stringOrNil(m.Isolation); isolation != nil {
		body["isolation"] = *isolation
	}
	if paused := boolOrNil(m.Paused); paused != nil {
		body["paused"] = *paused
	}
	return body
}

func (r *locationResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan locationModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{"name": plan.Name.ValueString(), "slug": stringOrNil(plan.Slug)}
	if region := stringOrNil(plan.Region); region != nil {
		body["region"] = *region
	}
	if isolation := stringOrNil(plan.Isolation); isolation != nil {
		body["isolation"] = *isolation
	}
	var made locationAPI
	if err := r.client.do(ctx, http.MethodPost, r.client.orgPath("/locations"), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the location", err.Error())
		return
	}
	var patched locationAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(made.ID), plan.patch(), &patched); err != nil {
		resp.Diagnostics.AddError("Could not configure the location", err.Error())
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, pathRoot("id"), made.ID)...)
		return
	}
	plan.from(patched)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *locationResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state locationModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found locationAPI
	err := r.client.do(ctx, http.MethodGet, r.path(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the location", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *locationResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state locationModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var patched locationAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(state.ID.ValueString()), plan.patch(), &patched); err != nil {
		resp.Diagnostics.AddError("Could not update the location", err.Error())
		return
	}
	plan.from(patched)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *locationResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state locationModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the location", err.Error())
	}
}

// ImportState takes the location's id.
func (r *locationResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
