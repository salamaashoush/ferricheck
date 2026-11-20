package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type roleResource struct{ clientHolder }

func newRoleResource() resource.Resource { return &roleResource{} }

type roleModel struct {
	ID                  types.String `tfsdk:"id"`
	Name                types.String `tfsdk:"name"`
	Description         types.String `tfsdk:"description"`
	Base                types.String `tfsdk:"base"`
	OrgActions          types.List   `tfsdk:"org_actions"`
	ProjectActions      types.List   `tfsdk:"project_actions"`
	ReplacementOnDelete types.String `tfsdk:"replacement_on_delete"`
}

type roleAPI struct {
	ID             string   `json:"id"`
	Name           string   `json:"name"`
	Description    string   `json:"description"`
	Base           string   `json:"base"`
	OrgActions     []string `json:"orgActions"`
	ProjectActions []string `json:"projectActions"`
}

func (r *roleResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_role"
}

func (r *roleResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A custom role: the actions it may take across the organization and in each project it " +
			"reaches, given to members, groups, invitations, API keys and project memberships wherever a built-in " +
			"role goes. A change applies to every holder from their next request.",
		Attributes: map[string]schema.Attribute{
			"id":   idAttribute(),
			"name": schema.StringAttribute{Required: true, Description: "Its name, unique in the organization."},
			"description": schema.StringAttribute{
				Optional:    true,
				Computed:    true,
				Default:     stringdefault.StaticString(""),
				Description: "What it is for.",
			},
			"base": schema.StringAttribute{
				Optional: true,
				Computed: true,
				Default:  stringdefault.StaticString("viewer"),
				Description: "What it reads as: `viewer` (every project open to the organization) or `guest` " +
					"(only the projects it is given).",
			},
			"org_actions": stringsAttribute("Actions across the organization, such as `audit.read` or `keys.manage`."),
			"project_actions": stringsAttribute(
				"Actions in each project the holder reaches, such as `checks.run` or `incidents.respond`."),
			"replacement_on_delete": schema.StringAttribute{
				Optional: true,
				Description: "Where the role's holders move when it is destroyed while held: `admin`, `member`, " +
					"`viewer`, or another custom role's id. A role in use is not destroyed without it.",
			},
		},
	}
}

func (r *roleResource) body(ctx context.Context, plan roleModel, resp *resource.CreateResponse) map[string]any {
	return map[string]any{
		"name":           plan.Name.ValueString(),
		"description":    plan.Description.ValueString(),
		"base":           plan.Base.ValueString(),
		"orgActions":     stringsOf(ctx, plan.OrgActions, &resp.Diagnostics),
		"projectActions": stringsOf(ctx, plan.ProjectActions, &resp.Diagnostics),
	}
}

func (m *roleModel) from(api roleAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Description = types.StringValue(api.Description)
	m.Base = types.StringValue(api.Base)
	m.OrgActions = listOf(api.OrgActions)
	m.ProjectActions = listOf(api.ProjectActions)
}

func (r *roleResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan roleModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := r.body(ctx, plan, resp)
	if resp.Diagnostics.HasError() {
		return
	}
	var made roleAPI
	if err := r.client.do(ctx, http.MethodPost, r.client.orgPath("/roles"), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the role", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *roleResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state roleModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found roleAPI
	err := r.client.do(ctx, http.MethodGet, r.client.orgPath("/roles/"+url.PathEscape(state.ID.ValueString())), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the role", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *roleResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state roleModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":           plan.Name.ValueString(),
		"description":    plan.Description.ValueString(),
		"base":           plan.Base.ValueString(),
		"orgActions":     stringsOf(ctx, plan.OrgActions, &resp.Diagnostics),
		"projectActions": stringsOf(ctx, plan.ProjectActions, &resp.Diagnostics),
	}
	if resp.Diagnostics.HasError() {
		return
	}
	var saved roleAPI
	err := r.client.do(ctx, http.MethodPatch, r.client.orgPath("/roles/"+url.PathEscape(state.ID.ValueString())), body, &saved)
	if err != nil {
		resp.Diagnostics.AddError("Could not change the role", err.Error())
		return
	}
	plan.from(saved)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *roleResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state roleModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	path := r.client.orgPath("/roles/" + url.PathEscape(state.ID.ValueString()))
	if replacement := state.ReplacementOnDelete.ValueString(); replacement != "" {
		path += "?replacement=" + url.QueryEscape(replacement)
	}
	err := r.client.do(ctx, http.MethodDelete, path, nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the role", err.Error())
	}
}

func (r *roleResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
