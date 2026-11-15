package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/objectplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-framework/types/basetypes"
)

type statusPageComponentResource struct{ clientHolder }

func newStatusPageComponentResource() resource.Resource { return &statusPageComponentResource{} }

type statusPageComponentModel struct {
	ID           types.String `tfsdk:"id"`
	StatusPageID types.String `tfsdk:"status_page_id"`
	Name         types.String `tfsdk:"name"`
	Description  types.String `tfsdk:"description"`
	GroupName    types.String `tfsdk:"group_name"`
	CheckIDs     types.List   `tfsdk:"check_ids"`
	Automation   types.Object `tfsdk:"automation"`
}

type automationAPI struct {
	Mode            string `json:"mode"`
	Impact          string `json:"impact"`
	CooldownMinutes int64  `json:"cooldownMinutes"`
	FirstMessage    string `json:"firstMessage"`
	LastMessage     string `json:"lastMessage"`
	Notify          bool   `json:"notify"`
}

type statusPageComponentAPI struct {
	ID          string                `json:"id"`
	Name        string                `json:"name"`
	Description string                `json:"description"`
	GroupName   string                `json:"groupName"`
	Checks      []struct{ ID string } `json:"checks"`
	Automation  automationAPI         `json:"automation"`
}

var automationTypes = map[string]attr.Type{
	"mode":             types.StringType,
	"impact":           types.StringType,
	"cooldown_minutes": types.Int64Type,
	"first_message":    types.StringType,
	"last_message":     types.StringType,
	"notify":           types.BoolType,
}

func (r *statusPageComponentResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_status_page_component"
}

func (r *statusPageComponentResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A component of a status page: what visitors see the state of, and the checks it reflects.",
		Attributes: map[string]schema.Attribute{
			"id": idAttribute(),
			"status_page_id": schema.StringAttribute{
				Required: true, Description: "The status page's id.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"name": schema.StringAttribute{Required: true, Description: "What visitors call it."},
			"description": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString(""), Description: "Shown beside it.",
			},
			"group_name": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString(""),
				Description: "The group it is listed under; none when empty.",
			},
			"check_ids": stringsAttribute("The checks whose incidents it reflects."),
			"automation": schema.SingleNestedAttribute{
				Optional: true, Computed: true,
				Description:   "What it does when one of its checks opens an incident; off unless given.",
				PlanModifiers: []planmodifier.Object{objectplanmodifier.UseStateForUnknown()},
				Attributes: map[string]schema.Attribute{
					"mode": schema.StringAttribute{
						Required: true, Description: "`off`, `draft` (a report waits for someone to publish it) or `publish`.",
					},
					"impact": schema.StringAttribute{
						Required:    true,
						Description: "What the report says: `degraded`, `partial_outage`, `major_outage` or `maintenance`.",
					},
					"cooldown_minutes": schema.Int64Attribute{Required: true, Description: "Minutes before it reports again."},
					"first_message":    schema.StringAttribute{Required: true, Description: "The report's first update."},
					"last_message":     schema.StringAttribute{Required: true, Description: "The update that resolves it."},
					"notify":           schema.BoolAttribute{Required: true, Description: "Whether subscribers are told."},
				},
			},
		},
	}
}

func (r *statusPageComponentResource) base(page string) string {
	return r.client.orgPath("/status-pages/" + url.PathEscape(page) + "/components")
}

func (m *statusPageComponentModel) body(ctx context.Context, diags *diagnosticsSink) map[string]any {
	body := map[string]any{
		"name":        m.Name.ValueString(),
		"description": m.Description.ValueString(),
		"groupName":   m.GroupName.ValueString(),
		"checkIds":    stringsOf(ctx, m.CheckIDs, diags),
		"automation":  nil,
	}
	if !m.Automation.IsNull() && !m.Automation.IsUnknown() {
		var automation struct {
			Mode            types.String `tfsdk:"mode"`
			Impact          types.String `tfsdk:"impact"`
			CooldownMinutes types.Int64  `tfsdk:"cooldown_minutes"`
			FirstMessage    types.String `tfsdk:"first_message"`
			LastMessage     types.String `tfsdk:"last_message"`
			Notify          types.Bool   `tfsdk:"notify"`
		}
		diags.Append(m.Automation.As(ctx, &automation, basetypes.ObjectAsOptions{})...)
		body["automation"] = automationAPI{
			Mode:            automation.Mode.ValueString(),
			Impact:          automation.Impact.ValueString(),
			CooldownMinutes: automation.CooldownMinutes.ValueInt64(),
			FirstMessage:    automation.FirstMessage.ValueString(),
			LastMessage:     automation.LastMessage.ValueString(),
			Notify:          automation.Notify.ValueBool(),
		}
	}
	return body
}

func (m *statusPageComponentModel) from(api statusPageComponentAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Description = types.StringValue(api.Description)
	m.GroupName = types.StringValue(api.GroupName)
	ids := make([]string, 0, len(api.Checks))
	for _, check := range api.Checks {
		ids = append(ids, check.ID)
	}
	m.CheckIDs = listOf(ids)
	m.Automation = types.ObjectValueMust(automationTypes, map[string]attr.Value{
		"mode":             types.StringValue(api.Automation.Mode),
		"impact":           types.StringValue(api.Automation.Impact),
		"cooldown_minutes": types.Int64Value(api.Automation.CooldownMinutes),
		"first_message":    types.StringValue(api.Automation.FirstMessage),
		"last_message":     types.StringValue(api.Automation.LastMessage),
		"notify":           types.BoolValue(api.Automation.Notify),
	})
}

// The component endpoints answer with the page's components, in order.
type componentsAPI struct {
	Items []statusPageComponentAPI `json:"items"`
}

func (r *statusPageComponentResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan statusPageComponentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	page := plan.StatusPageID.ValueString()
	before, err := list[statusPageComponentAPI](ctx, r.client, r.base(page))
	if err != nil {
		resp.Diagnostics.AddError("Could not read the page's components", err.Error())
		return
	}
	known := map[string]bool{}
	for _, component := range before {
		known[component.ID] = true
	}
	var after componentsAPI
	if err := r.client.do(ctx, http.MethodPost, r.base(page), plan.body(ctx, &resp.Diagnostics), &after); err != nil {
		resp.Diagnostics.AddError("Could not create the component", err.Error())
		return
	}
	for _, component := range after.Items {
		if !known[component.ID] {
			plan.from(component)
			resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
			return
		}
	}
	resp.Diagnostics.AddError("Could not find the component made", "the page's components did not include a new one")
}

func (r *statusPageComponentResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state statusPageComponentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	all, err := list[statusPageComponentAPI](ctx, r.client, r.base(state.StatusPageID.ValueString()))
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the component", err.Error())
		return
	}
	for _, component := range all {
		if component.ID == state.ID.ValueString() {
			state.from(component)
			resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
			return
		}
	}
	resp.State.RemoveResource(ctx)
}

func (r *statusPageComponentResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state statusPageComponentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var updated componentsAPI
	err := r.client.do(ctx, http.MethodPut,
		r.base(state.StatusPageID.ValueString())+"/"+url.PathEscape(state.ID.ValueString()),
		plan.body(ctx, &resp.Diagnostics), &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the component", err.Error())
		return
	}
	for _, component := range updated.Items {
		if component.ID == state.ID.ValueString() {
			plan.from(component)
			resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
			return
		}
	}
	resp.Diagnostics.AddError("Could not find the component", "the page's components no longer include it")
}

func (r *statusPageComponentResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state statusPageComponentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete,
		r.base(state.StatusPageID.ValueString())+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the component", err.Error())
	}
}

// ImportState takes `status_page_id/id`.
func (r *statusPageComponentResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"status_page_id", "id"}, resp)
}
