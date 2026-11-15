package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type maintenanceWindowResource struct{ clientHolder }

func newMaintenanceWindowResource() resource.Resource { return &maintenanceWindowResource{} }

type maintenanceWindowModel struct {
	ID         types.String `tfsdk:"id"`
	Project    types.String `tfsdk:"project"`
	Name       types.String `tfsdk:"name"`
	StartsAt   types.String `tfsdk:"starts_at"`
	EndsAt     types.String `tfsdk:"ends_at"`
	CheckIDs   types.List   `tfsdk:"check_ids"`
	Tags       types.List   `tfsdk:"tags"`
	Recurrence types.String `tfsdk:"recurrence"`
	Timezone   types.String `tfsdk:"timezone"`
}

type maintenanceWindowAPI struct {
	ID         string   `json:"id"`
	Name       string   `json:"name"`
	StartsAt   string   `json:"startsAt"`
	EndsAt     string   `json:"endsAt"`
	CheckIDs   []string `json:"checkIds"`
	Tags       []string `json:"tags"`
	Recurrence string   `json:"recurrence"`
	Timezone   string   `json:"timezone"`
}

func (r *maintenanceWindowResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_maintenance_window"
}

func (r *maintenanceWindowResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A maintenance window: alerts for the checks it covers are held while it is on. A project's covers " +
			"its checks; without `project` it is the organization's, covering every project's.",
		Attributes: map[string]schema.Attribute{
			"id":        idAttribute(),
			"project":   projectAttribute(true, "Without it the window is the organization's."),
			"name":      schema.StringAttribute{Required: true, Description: "What the maintenance is."},
			"starts_at": schema.StringAttribute{Required: true, Description: "When it starts, RFC 3339."},
			"ends_at":   schema.StringAttribute{Required: true, Description: "When it ends, RFC 3339."},
			"check_ids": stringsAttribute("A project's window: the checks it covers, beside those its tags do."),
			"tags":      stringsAttribute("It covers the checks carrying any of these tags; every check when neither these nor `check_ids` are given."),
			"recurrence": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString("none"),
				Description: "`none`, `daily` or `weekly`.",
				Validators:  []validator.String{stringvalidator.OneOf("none", "daily", "weekly")},
			},
			"timezone": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "The IANA time zone a recurring window repeats in; UTC unless given.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
		},
	}
}

func (r *maintenanceWindowResource) base(project types.String) string {
	if project.IsNull() || project.ValueString() == "" {
		return r.client.orgPath("/maintenance")
	}
	return r.client.projectPath(project.ValueString(), "/maintenance")
}

func (m *maintenanceWindowModel) body(ctx context.Context, diags *diagnosticsSink) map[string]any {
	return map[string]any{
		"name":       m.Name.ValueString(),
		"startsAt":   m.StartsAt.ValueString(),
		"endsAt":     m.EndsAt.ValueString(),
		"checkIds":   stringsOf(ctx, m.CheckIDs, diags),
		"tags":       stringsOf(ctx, m.Tags, diags),
		"recurrence": m.Recurrence.ValueString(),
		"timezone":   stringOrNil(m.Timezone),
	}
}

func (m *maintenanceWindowModel) from(api maintenanceWindowAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	if m.StartsAt.IsNull() || m.StartsAt.IsUnknown() || !sameInstant(m.StartsAt.ValueString(), api.StartsAt) {
		m.StartsAt = types.StringValue(api.StartsAt)
	}
	if m.EndsAt.IsNull() || m.EndsAt.IsUnknown() || !sameInstant(m.EndsAt.ValueString(), api.EndsAt) {
		m.EndsAt = types.StringValue(api.EndsAt)
	}
	m.CheckIDs = listOf(api.CheckIDs)
	m.Tags = listOf(api.Tags)
	m.Recurrence = types.StringValue(api.Recurrence)
	m.Timezone = types.StringValue(api.Timezone)
}

func (r *maintenanceWindowResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan maintenanceWindowModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made maintenanceWindowAPI
	if err := r.client.do(ctx, http.MethodPost, r.base(plan.Project), plan.body(ctx, &resp.Diagnostics), &made); err != nil {
		resp.Diagnostics.AddError("Could not create the maintenance window", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *maintenanceWindowResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state maintenanceWindowModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found maintenanceWindowAPI
	err := r.client.do(ctx, http.MethodGet, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the maintenance window", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *maintenanceWindowResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state maintenanceWindowModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var updated maintenanceWindowAPI
	err := r.client.do(ctx, http.MethodPut, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()),
		plan.body(ctx, &resp.Diagnostics), &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the maintenance window", err.Error())
		return
	}
	plan.from(updated)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *maintenanceWindowResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state maintenanceWindowModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the maintenance window", err.Error())
	}
}

// ImportState takes the id of an organization's window, or `project/id`.
func (r *maintenanceWindowResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importScoped(ctx, req.ID, resp)
}
