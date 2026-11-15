package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type environmentResource struct{ clientHolder }

func newEnvironmentResource() resource.Resource { return &environmentResource{} }

type environmentModel struct {
	ID      types.String `tfsdk:"id"`
	Project types.String `tfsdk:"project"`
	Name    types.String `tfsdk:"name"`
}

type environmentAPI struct {
	ID          string `json:"id"`
	ProjectSlug string `json:"projectSlug"`
	Name        string `json:"name"`
}

func (r *environmentResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_environment"
}

func (r *environmentResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "An environment of a project, such as staging: a set of variable values its checks run with.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"project": projectAttribute(false, "The environment's project."),
			"name":    schema.StringAttribute{Required: true, Description: "Its name, unique in the project."},
		},
	}
}

func (r *environmentResource) path(project, id string) string {
	return r.client.projectPath(project, "/environments/"+url.PathEscape(id))
}

func (r *environmentResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan environmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made environmentAPI
	err := r.client.do(ctx, http.MethodPost, r.client.projectPath(plan.Project.ValueString(), "/environments"),
		map[string]any{"name": plan.Name.ValueString()}, &made)
	if err != nil {
		resp.Diagnostics.AddError("Could not create the environment", err.Error())
		return
	}
	plan.ID = types.StringValue(made.ID)
	plan.Name = types.StringValue(made.Name)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *environmentResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state environmentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	all, err := list[environmentAPI](ctx, r.client, r.client.projectPath(state.Project.ValueString(), "/environments"))
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the environment", err.Error())
		return
	}
	for _, environment := range all {
		if environment.ID == state.ID.ValueString() {
			state.Name = types.StringValue(environment.Name)
			resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
			return
		}
	}
	resp.State.RemoveResource(ctx)
}

func (r *environmentResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state environmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var renamed environmentAPI
	err := r.client.do(ctx, http.MethodPatch, r.path(state.Project.ValueString(), state.ID.ValueString()),
		map[string]any{"name": plan.Name.ValueString()}, &renamed)
	if err != nil {
		resp.Diagnostics.AddError("Could not rename the environment", err.Error())
		return
	}
	plan.ID = state.ID
	plan.Name = types.StringValue(renamed.Name)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *environmentResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state environmentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.Project.ValueString(), state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the environment", err.Error())
	}
}

// ImportState takes `project/id`.
func (r *environmentResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"project", "id"}, resp)
}
