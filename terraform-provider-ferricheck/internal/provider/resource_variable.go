package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type variableResource struct{ clientHolder }

func newVariableResource() resource.Resource { return &variableResource{} }

type variableModel struct {
	ID             types.String `tfsdk:"id"`
	Project        types.String `tfsdk:"project"`
	EnvironmentID  types.String `tfsdk:"environment_id"`
	Name           types.String `tfsdk:"name"`
	Kind           types.String `tfsdk:"kind"`
	Value          types.String `tfsdk:"value"`
	ValueWO        types.String `tfsdk:"value_wo"`
	ValueWOVersion types.Int64  `tfsdk:"value_wo_version"`
	Store          types.String `tfsdk:"store"`
	Reference      types.String `tfsdk:"reference"`
	Version        types.Int64  `tfsdk:"version"`
}

type variableAPI struct {
	ID            string  `json:"id"`
	Name          string  `json:"name"`
	Kind          string  `json:"kind"`
	Value         *string `json:"value"`
	Version       int64   `json:"version"`
	EnvironmentID *string `json:"environmentId"`
	Store         *string `json:"store"`
	Reference     *string `json:"reference"`
}

func (r *variableResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_variable"
}

func (r *variableResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	replace := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	resp.Schema = schema.Schema{
		Description: "A variable checks read as `{{NAME}}` and `process.env.NAME`: the organization's, a project's, or " +
			"an environment's. A secret's value is write-only: it is never kept in state, and is sent when " +
			"`value_wo_version` changes.",
		Attributes: map[string]schema.Attribute{
			"id":             idAttribute(),
			"project":        projectAttribute(true, "Without it the variable is the organization's."),
			"environment_id": schema.StringAttribute{Optional: true, Description: "An environment of the project it belongs to.", PlanModifiers: replace},
			"name": schema.StringAttribute{
				Required: true, PlanModifiers: replace,
				Description: "`UPPER_SNAKE_CASE`, unique where it is defined.",
			},
			"kind": schema.StringAttribute{
				Required:    true,
				Description: "`plain`, whose value checks show, or `secret`, which the runner redacts from everything it reports.",
				Validators:  []validator.String{stringvalidator.OneOf("plain", "secret")},
			},
			"value": schema.StringAttribute{
				Optional:    true,
				Description: "A plain variable's value.",
				Validators:  []validator.String{stringvalidator.ConflictsWith(path.MatchRoot("value_wo"))},
			},
			"value_wo": schema.StringAttribute{
				Optional: true, WriteOnly: true, Sensitive: true,
				Description: "A secret's value, sent when the variable is made and whenever `value_wo_version` changes. " +
					"Needs Terraform 1.11 or later.",
			},
			"value_wo_version": schema.Int64Attribute{
				Optional:    true,
				Description: "Change it to send `value_wo` again.",
			},
			"store": schema.StringAttribute{
				Optional:    true,
				Description: "A secret store the value is read from at run time, instead of a value kept here.",
			},
			"reference": schema.StringAttribute{
				Optional:    true,
				Description: "Where in `store` the value is, such as a secret's name.",
			},
			"version": schema.Int64Attribute{Computed: true, Description: "How many times its value was set."},
		},
	}
}

func (r *variableResource) base(project types.String) string {
	if project.IsNull() || project.ValueString() == "" {
		return r.client.orgPath("/variables")
	}
	return r.client.projectPath(project.ValueString(), "/variables")
}

func (m *variableModel) from(api variableAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Kind = types.StringValue(api.Kind)
	if api.Kind == "plain" && api.Value != nil {
		m.Value = types.StringValue(*api.Value)
	} else if api.Kind != "plain" {
		m.Value = types.StringNull()
	}
	m.EnvironmentID = optionalString(api.EnvironmentID)
	m.Store = optionalString(api.Store)
	m.Reference = optionalString(api.Reference)
	m.Version = types.Int64Value(api.Version)
}

// value is what the variable is set to: a plain value from the plan, a
// secret's from the configuration, where alone a write-only value is.
func (r *variableResource) value(plan variableModel, config variableModel) *string {
	if plan.Kind.ValueString() == "secret" {
		return stringOrNil(config.ValueWO)
	}
	return stringOrNil(plan.Value)
}

func (r *variableResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan, config variableModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":          plan.Name.ValueString(),
		"kind":          plan.Kind.ValueString(),
		"store":         stringOrNil(plan.Store),
		"reference":     stringOrNil(plan.Reference),
		"environmentId": stringOrNil(plan.EnvironmentID),
	}
	if value := r.value(plan, config); value != nil {
		body["value"] = *value
	}
	var made variableAPI
	if err := r.client.do(ctx, http.MethodPost, r.base(plan.Project), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the variable", err.Error())
		return
	}
	plan.from(made)
	plan.ValueWO = types.StringNull()
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *variableResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state variableModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found variableAPI
	err := r.client.do(ctx, http.MethodGet, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the variable", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *variableResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state, config variableModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"kind":      plan.Kind.ValueString(),
		"store":     stringOrNil(plan.Store),
		"reference": stringOrNil(plan.Reference),
	}
	resend := plan.Kind.ValueString() == "plain" && !plan.Value.Equal(state.Value) ||
		plan.Kind.ValueString() == "secret" &&
			(!plan.ValueWOVersion.Equal(state.ValueWOVersion) || !plan.Kind.Equal(state.Kind))
	if resend {
		if value := r.value(plan, config); value != nil {
			body["value"] = *value
		}
	}
	var updated variableAPI
	err := r.client.do(ctx, http.MethodPatch, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), body, &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the variable", err.Error())
		return
	}
	plan.from(updated)
	plan.ValueWO = types.StringNull()
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *variableResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state variableModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.base(state.Project)+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the variable", err.Error())
	}
}

// ImportState takes the id of an organization's variable, or `project/id`.
func (r *variableResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importScoped(ctx, req.ID, resp)
}
