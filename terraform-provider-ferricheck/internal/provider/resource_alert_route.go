package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/listplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type alertRouteResource struct{ clientHolder }

func newAlertRouteResource() resource.Resource { return &alertRouteResource{} }

type alertRouteModel struct {
	ID         types.String `tfsdk:"id"`
	Project    types.String `tfsdk:"project"`
	Subject    types.String `tfsdk:"subject"`
	ChannelID  types.String `tfsdk:"channel_id"`
	PolicyID   types.String `tfsdk:"policy_id"`
	CheckID    types.String `tfsdk:"check_id"`
	Tags       types.List   `tfsdk:"tags"`
	Severities types.List   `tfsdk:"severities"`
	Events     types.List   `tfsdk:"events"`
	Covers     types.String `tfsdk:"covers"`
}

type alertRouteAPI struct {
	ID          string   `json:"id"`
	ProjectSlug *string  `json:"projectSlug"`
	Subject     string   `json:"subject"`
	ChannelID   *string  `json:"channelId"`
	PolicyID    *string  `json:"policyId"`
	CheckID     *string  `json:"checkId"`
	Tags        []string `json:"tags"`
	Severities  []string `json:"severities"`
	Events      []string `json:"events"`
	Covers      string   `json:"covers"`
}

func (r *alertRouteResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_alert_route"
}

func (r *alertRouteResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	keep := []planmodifier.List{listplanmodifier.UseStateForUnknown()}
	resp.Schema = schema.Schema{
		Description: "An alert route: which incidents go to a channel or an escalation policy. A project's covers its " +
			"checks; without `project` it is the organization's, covering every project's.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"project": projectAttribute(true, "Without it the route is the organization's."),
			"subject": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "`incidents` (the default) or `infrastructure`: locations, runners and tunnels going offline.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"channel_id": schema.StringAttribute{Optional: true, Description: "The channel it sends to."},
			"policy_id":  schema.StringAttribute{Optional: true, Description: "The escalation policy it pages through."},
			"check_id":   schema.StringAttribute{Optional: true, Description: "One check of the project it covers alone."},
			"tags":       stringsAttribute("It covers the checks carrying any of these tags; every check when empty."),
			"severities": schema.ListAttribute{
				ElementType: types.StringType, Optional: true, Computed: true, PlanModifiers: keep,
				Description: "The severities it covers (`critical`, `major`, `minor`); every one unless given.",
			},
			"events": schema.ListAttribute{
				ElementType: types.StringType, Optional: true, Computed: true, PlanModifiers: keep,
				Description: "The incident events it sends (`opened`, `acknowledged`, `resolved`); every one unless given.",
			},
			"covers": schema.StringAttribute{Computed: true, Description: "What it covers, in words."},
		},
	}
}

func (r *alertRouteResource) base(project types.String) string {
	if project.IsNull() || project.ValueString() == "" {
		return r.client.orgPath("/alert-routes")
	}
	return r.client.projectPath(project.ValueString(), "/alert-routes")
}

func (m *alertRouteModel) body(ctx context.Context, diags *diagnosticsSink) map[string]any {
	body := map[string]any{
		"subject":   stringOrNil(m.Subject),
		"channelId": stringOrNil(m.ChannelID),
		"policyId":  stringOrNil(m.PolicyID),
		"checkId":   stringOrNil(m.CheckID),
		"tags":      stringsOf(ctx, m.Tags, diags),
	}
	if !m.Severities.IsNull() && !m.Severities.IsUnknown() {
		body["severities"] = stringsOf(ctx, m.Severities, diags)
	}
	if !m.Events.IsNull() && !m.Events.IsUnknown() {
		body["events"] = stringsOf(ctx, m.Events, diags)
	}
	return body
}

func (m *alertRouteModel) from(api alertRouteAPI) {
	m.ID = types.StringValue(api.ID)
	m.Subject = types.StringValue(api.Subject)
	m.ChannelID = optionalString(api.ChannelID)
	m.PolicyID = optionalString(api.PolicyID)
	m.CheckID = optionalString(api.CheckID)
	m.Tags = listOf(api.Tags)
	m.Severities = listOf(api.Severities)
	m.Events = listOf(api.Events)
	m.Covers = types.StringValue(api.Covers)
}

func (r *alertRouteResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan alertRouteModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made alertRouteAPI
	if err := r.client.do(ctx, http.MethodPost, r.base(plan.Project), plan.body(ctx, &resp.Diagnostics), &made); err != nil {
		resp.Diagnostics.AddError("Could not create the alert route", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *alertRouteResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state alertRouteModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found alertRouteAPI
	err := r.client.do(ctx, http.MethodGet, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the alert route", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *alertRouteResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state alertRouteModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var updated alertRouteAPI
	err := r.client.do(ctx, http.MethodPut, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()),
		plan.body(ctx, &resp.Diagnostics), &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the alert route", err.Error())
		return
	}
	plan.from(updated)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *alertRouteResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state alertRouteModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the alert route", err.Error())
	}
}

// ImportState takes the id of an organization's route, or `project/id`.
func (r *alertRouteResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importScoped(ctx, req.ID, resp)
}
