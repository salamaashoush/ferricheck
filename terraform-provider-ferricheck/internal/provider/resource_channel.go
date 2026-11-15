package provider

import (
	"context"
	"encoding/json"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type channelResource struct{ clientHolder }

func newChannelResource() resource.Resource { return &channelResource{} }

type channelModel struct {
	ID      types.String         `tfsdk:"id"`
	Name    types.String         `tfsdk:"name"`
	Config  jsontypes.Normalized `tfsdk:"config"`
	Kind    types.String         `tfsdk:"kind"`
	Enabled types.Bool           `tfsdk:"enabled"`
	Events  types.List           `tfsdk:"events"`
	Summary types.String         `tfsdk:"summary"`
}

type channelAPI struct {
	ID      string   `json:"id"`
	Kind    string   `json:"kind"`
	Name    string   `json:"name"`
	Summary string   `json:"summary"`
	Enabled bool     `json:"enabled"`
	Events  []string `json:"events"`
}

func (r *channelResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_channel"
}

func (r *channelResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	computed := []planmodifier.String{stringplanmodifier.UseStateForUnknown()}
	resp.Schema = schema.Schema{
		Description: "A notification channel of the organization: email, chat, a webhook or an incident tool.",
		Attributes: map[string]schema.Attribute{
			"id":   idAttribute(),
			"name": schema.StringAttribute{Required: true, Description: "Its name, unique in the organization."},
			"config": schema.StringAttribute{
				CustomType: jsontypes.NormalizedType{},
				Required:   true,
				Sensitive:  true,
				Description: "The channel's settings as JSON, its `kind` among them, as the API's `ChannelConfig` takes " +
					"them: `jsonencode({ kind = \"slack\", webhookUrl = var.slack_webhook })`. The API never shows " +
					"credentials back, so an imported channel has none until this is applied.",
			},
			"kind": schema.StringAttribute{
				Computed: true, Description: "The channel's kind, from its config.", PlanModifiers: computed,
			},
			"enabled": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "Whether it is sent to.",
			},
			"events": stringsAttribute("For a webhook: the events it subscribes to beyond the incidents its routes send it."),
			"summary": schema.StringAttribute{
				Computed: true, Description: "Where it sends, without credentials.", PlanModifiers: computed,
			},
		},
	}
}

func (r *channelResource) path(id string) string {
	return r.client.orgPath("/channels/" + url.PathEscape(id))
}

func (m *channelModel) from(api channelAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Kind = types.StringValue(api.Kind)
	m.Enabled = types.BoolValue(api.Enabled)
	m.Events = listOf(api.Events)
	m.Summary = types.StringValue(api.Summary)
}

func (r *channelResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan channelModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":    plan.Name.ValueString(),
		"config":  json.RawMessage(plan.Config.ValueString()),
		"enabled": plan.Enabled.ValueBool(),
		"events":  stringsOf(ctx, plan.Events, &resp.Diagnostics),
	}
	var made channelAPI
	if err := r.client.do(ctx, http.MethodPost, r.client.orgPath("/channels"), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the channel", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *channelResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state channelModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found struct {
		channelAPI
		DeletedAt *string `json:"deletedAt"`
	}
	err := r.client.do(ctx, http.MethodGet, r.path(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the channel", err.Error())
		return
	}
	if found.DeletedAt != nil {
		resp.State.RemoveResource(ctx)
		return
	}
	state.from(found.channelAPI)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *channelResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state channelModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":    plan.Name.ValueString(),
		"enabled": plan.Enabled.ValueBool(),
		"events":  stringsOf(ctx, plan.Events, &resp.Diagnostics),
	}
	if equal, _ := plan.Config.StringSemanticEquals(ctx, state.Config); !equal {
		body["config"] = json.RawMessage(plan.Config.ValueString())
	}
	var updated channelAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(state.ID.ValueString()), body, &updated); err != nil {
		resp.Diagnostics.AddError("Could not update the channel", err.Error())
		return
	}
	plan.from(updated)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *channelResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state channelModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the channel", err.Error())
	}
}

// ImportState takes the channel's id; its config is unknown until applied.
func (r *channelResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
