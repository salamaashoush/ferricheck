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

type locationKeyResource struct{ clientHolder }

func newLocationKeyResource() resource.Resource { return &locationKeyResource{} }

type locationKeyModel struct {
	ID         types.String `tfsdk:"id"`
	LocationID types.String `tfsdk:"location_id"`
	Name       types.String `tfsdk:"name"`
	Labels     types.List   `tfsdk:"labels"`
	ExpiresAt  types.String `tfsdk:"expires_at"`
	Token      types.String `tfsdk:"token"`
	LastFour   types.String `tfsdk:"last_four"`
}

type locationKeyAPI struct {
	ID         string   `json:"id"`
	LocationID string   `json:"locationId"`
	Name       string   `json:"name"`
	LastFour   string   `json:"lastFour"`
	Labels     []string `json:"labels"`
	ExpiresAt  *string  `json:"expiresAt"`
}

func (r *locationKeyResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_location_key"
}

func (r *locationKeyResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	replace := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	resp.Schema = schema.Schema{
		Description: "A key runners join a location with. Its token is known only when it is made, so an imported key has none, " +
			"and changing anything about a key makes a new one.",
		Attributes: map[string]schema.Attribute{
			"id":          idAttribute(),
			"location_id": schema.StringAttribute{Required: true, Description: "The location's id.", PlanModifiers: replace},
			"name":        schema.StringAttribute{Required: true, Description: "What the key is for.", PlanModifiers: replace},
			"labels": schema.ListAttribute{
				ElementType: types.StringType, Optional: true, Computed: true,
				Description:   "Labels every runner joining with the key carries.",
				PlanModifiers: []planmodifier.List{listplanmodifier.RequiresReplace(), listplanmodifier.UseStateForUnknown()},
			},
			"expires_at": schema.StringAttribute{
				Optional: true, Description: "When the key stops working, RFC 3339; never when unset.", PlanModifiers: replace,
			},
			"token": schema.StringAttribute{
				Computed: true, Sensitive: true,
				Description:   "The key itself, for `ferricheck runner --location-key`.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"last_four": schema.StringAttribute{
				Computed: true, Description: "The key's last four characters, as the location page shows them.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
		},
	}
}

func (r *locationKeyResource) keys(location string) string {
	return r.client.orgPath("/locations/" + url.PathEscape(location) + "/keys")
}

func (r *locationKeyResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan locationKeyModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":      plan.Name.ValueString(),
		"labels":    stringsOf(ctx, plan.Labels, &resp.Diagnostics),
		"expiresAt": stringOrNil(plan.ExpiresAt),
	}
	var made struct {
		Key   locationKeyAPI `json:"key"`
		Token string         `json:"token"`
	}
	if err := r.client.do(ctx, http.MethodPost, r.keys(plan.LocationID.ValueString()), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the location key", err.Error())
		return
	}
	plan.ID = types.StringValue(made.Key.ID)
	plan.Token = types.StringValue(made.Token)
	plan.LastFour = types.StringValue(made.Key.LastFour)
	plan.Labels = listOf(made.Key.Labels)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *locationKeyResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state locationKeyModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	all, err := list[locationKeyAPI](ctx, r.client, r.keys(state.LocationID.ValueString()))
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the location key", err.Error())
		return
	}
	for _, key := range all {
		if key.ID != state.ID.ValueString() {
			continue
		}
		state.Name = types.StringValue(key.Name)
		state.Labels = listOf(key.Labels)
		state.LastFour = types.StringValue(key.LastFour)
		if key.ExpiresAt == nil {
			state.ExpiresAt = types.StringNull()
		} else if state.ExpiresAt.IsNull() || !sameInstant(state.ExpiresAt.ValueString(), *key.ExpiresAt) {
			state.ExpiresAt = types.StringValue(*key.ExpiresAt)
		}
		if state.Token.IsUnknown() {
			state.Token = types.StringNull()
		}
		resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
		return
	}
	resp.State.RemoveResource(ctx)
}

// Update is never called: every attribute replaces the key.
func (r *locationKeyResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	resp.Diagnostics.AddError("A location key cannot change", "change anything about it and Terraform makes a new one")
}

func (r *locationKeyResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state locationKeyModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete,
		r.keys(state.LocationID.ValueString())+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not revoke the location key", err.Error())
	}
}

// ImportState takes `location_id/id`; the token stays unknown.
func (r *locationKeyResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"location_id", "id"}, resp)
}
