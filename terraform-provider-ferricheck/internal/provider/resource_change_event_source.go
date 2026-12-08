package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/boolplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

var (
	_ resource.Resource                = (*changeEventSourceResource)(nil)
	_ resource.ResourceWithConfigure   = (*changeEventSourceResource)(nil)
	_ resource.ResourceWithImportState = (*changeEventSourceResource)(nil)
)

type changeEventSourceResource struct{ clientHolder }

func newChangeEventSourceResource() resource.Resource { return &changeEventSourceResource{} }

type changeEventSourceModel struct {
	ID             types.String `tfsdk:"id"`
	Project        types.String `tfsdk:"project"`
	Name           types.String `tfsdk:"name"`
	SourceProvider types.String `tfsdk:"source_provider"`
	Environment    types.String `tfsdk:"environment"`
	Enabled        types.Bool   `tfsdk:"enabled"`
	WebhookURL     types.String `tfsdk:"webhook_url"`
	SigningSecret  types.String `tfsdk:"signing_secret"`
}

type changeEventSourceAPI struct {
	ID            string  `json:"id"`
	ProjectID     string  `json:"projectId"`
	Name          string  `json:"name"`
	Provider      string  `json:"provider"`
	Environment   *string `json:"environment"`
	Enabled       bool    `json:"enabled"`
	WebhookURL    string  `json:"webhookUrl"`
	SigningSecret string  `json:"signingSecret,omitempty"`
}

func (r *changeEventSourceResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_change_event_source"
}

func (r *changeEventSourceResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	replace := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	keep := []planmodifier.String{stringplanmodifier.UseStateForUnknown()}
	resp.Schema = schema.Schema{
		Description: "An inbound webhook source that records deployment and configuration change events for a project. " +
			"Its `signing_secret` is returned only when created, so an imported source has none, and changing any setting replaces the source.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"project": projectAttribute(false, "The change event source's project."),
			"name": schema.StringAttribute{
				Required:      true,
				Description:   "Display name of the webhook source.",
				PlanModifiers: replace,
			},
			"source_provider": schema.StringAttribute{
				Required:      true,
				Description:   "Inbound webhook provider: `github`, `gitlab`, `vercel`, `argocd`, `launchdarkly` or `generic`.",
				PlanModifiers: replace,
				Validators: []validator.String{stringvalidator.OneOf(
					"github", "gitlab", "vercel", "argocd", "launchdarkly", "generic",
				)},
			},
			"environment": schema.StringAttribute{
				Optional:      true,
				Description:   "Optional environment name stamped onto ingested change events.",
				PlanModifiers: replace,
			},
			"enabled": schema.BoolAttribute{
				Computed:      true,
				Description:   "Whether the webhook source accepts incoming deliveries.",
				PlanModifiers: []planmodifier.Bool{boolplanmodifier.UseStateForUnknown()},
			},
			"webhook_url": schema.StringAttribute{
				Computed:      true,
				Description:   "Public signed webhook endpoint URL to configure in the upstream provider.",
				PlanModifiers: keep,
			},
			"signing_secret": schema.StringAttribute{
				Computed:      true,
				Sensitive:     true,
				Description:   "One-time webhook signing secret returned only at creation.",
				PlanModifiers: keep,
			},
		},
	}
}

func (r *changeEventSourceResource) base(project string) string {
	return r.client.projectPath(project, "/change-events/sources")
}

func (r *changeEventSourceResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan changeEventSourceModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":        plan.Name.ValueString(),
		"provider":    plan.SourceProvider.ValueString(),
		"environment": stringOrNil(plan.Environment),
	}
	var made changeEventSourceAPI
	if err := r.client.do(ctx, http.MethodPost, r.base(plan.Project.ValueString()), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the change event source", err.Error())
		return
	}
	plan.ID = types.StringValue(made.ID)
	plan.Name = types.StringValue(made.Name)
	plan.SourceProvider = types.StringValue(made.Provider)
	plan.Environment = optionalString(made.Environment)
	plan.Enabled = types.BoolValue(made.Enabled)
	plan.WebhookURL = types.StringValue(made.WebhookURL)
	plan.SigningSecret = types.StringValue(made.SigningSecret)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *changeEventSourceResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state changeEventSourceModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	all, err := list[changeEventSourceAPI](ctx, r.client, r.base(state.Project.ValueString()))
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the change event source", err.Error())
		return
	}
	for _, source := range all {
		if source.ID != state.ID.ValueString() {
			continue
		}
		state.Name = types.StringValue(source.Name)
		state.SourceProvider = types.StringValue(source.Provider)
		state.Environment = optionalString(source.Environment)
		state.Enabled = types.BoolValue(source.Enabled)
		state.WebhookURL = types.StringValue(source.WebhookURL)
		if state.SigningSecret.IsUnknown() {
			state.SigningSecret = types.StringNull()
		}
		resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
		return
	}
	resp.State.RemoveResource(ctx)
}

// Update is never called: every configurable attribute replaces the source.
func (r *changeEventSourceResource) Update(_ context.Context, _ resource.UpdateRequest, resp *resource.UpdateResponse) {
	resp.Diagnostics.AddError("A change event source cannot change", "change anything about it and Terraform makes a new one")
}

func (r *changeEventSourceResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state changeEventSourceModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete,
		r.base(state.Project.ValueString())+"/"+url.PathEscape(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the change event source", err.Error())
	}
}

// ImportState takes `project/id`; the signing secret stays unset.
func (r *changeEventSourceResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"project", "id"}, resp)
}
