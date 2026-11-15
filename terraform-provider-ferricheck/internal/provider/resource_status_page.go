package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type statusPageResource struct{ clientHolder }

func newStatusPageResource() resource.Resource { return &statusPageResource{} }

type statusPageModel struct {
	ID                   types.String `tfsdk:"id"`
	Title                types.String `tfsdk:"title"`
	Slug                 types.String `tfsdk:"slug"`
	Description          types.String `tfsdk:"description"`
	CustomDomain         types.String `tfsdk:"custom_domain"`
	Published            types.Bool   `tfsdk:"published"`
	Accent               types.String `tfsdk:"accent"`
	Timezone             types.String `tfsdk:"timezone"`
	EmailSubscriptions   types.Bool   `tfsdk:"email_subscriptions"`
	WebhookSubscriptions types.Bool   `tfsdk:"webhook_subscriptions"`
	Feeds                types.Bool   `tfsdk:"feeds"`
	URL                  types.String `tfsdk:"url"`
}

type statusPageAPI struct {
	ID            string  `json:"id"`
	Slug          string  `json:"slug"`
	Title         string  `json:"title"`
	Description   string  `json:"description"`
	CustomDomain  *string `json:"customDomain"`
	Accent        *string `json:"accent"`
	Timezone      string  `json:"timezone"`
	Published     bool    `json:"published"`
	URL           string  `json:"url"`
	Subscriptions struct {
		Email   bool `json:"email"`
		Webhook bool `json:"webhook"`
		Feeds   bool `json:"feeds"`
	} `json:"subscriptions"`
}

func (r *statusPageResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_status_page"
}

func (r *statusPageResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	keep := []planmodifier.String{stringplanmodifier.UseStateForUnknown()}
	resp.Schema = schema.Schema{
		Description: "A public status page; its components are `ferricheck_status_page_component`.",
		Attributes: map[string]schema.Attribute{
			"id":    idAttribute(),
			"title": schema.StringAttribute{Required: true, Description: "The page's title."},
			"slug": schema.StringAttribute{
				Optional: true, Computed: true, PlanModifiers: keep,
				Description: "Its address on the server, `/status/<slug>`; made from the title unless given.",
			},
			"description": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString(""),
				Description: "Shown under the title.",
			},
			"custom_domain": schema.StringAttribute{Optional: true, Description: "A domain of its own, once its CNAME points at the server."},
			"published": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(false),
				Description: "Whether anyone can see it.",
			},
			"accent": schema.StringAttribute{Optional: true, Description: "Its accent colour, `#rrggbb`."},
			"timezone": schema.StringAttribute{
				Optional: true, Computed: true, PlanModifiers: keep,
				Description: "The IANA time zone its times are shown in.",
			},
			"email_subscriptions": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "Visitors may subscribe by email.",
			},
			"webhook_subscriptions": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "Visitors may subscribe a webhook.",
			},
			"feeds": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "It offers RSS and Atom feeds.",
			},
			"url": schema.StringAttribute{Computed: true, Description: "Where it is seen.", PlanModifiers: keep},
		},
	}
}

func (r *statusPageResource) path(id string) string {
	return r.client.orgPath("/status-pages/" + url.PathEscape(id))
}

func (m *statusPageModel) patch() map[string]any {
	body := map[string]any{
		"title":                m.Title.ValueString(),
		"description":          m.Description.ValueString(),
		"customDomain":         stringOrNil(m.CustomDomain),
		"published":            m.Published.ValueBool(),
		"accent":               stringOrNil(m.Accent),
		"emailSubscriptions":   m.EmailSubscriptions.ValueBool(),
		"webhookSubscriptions": m.WebhookSubscriptions.ValueBool(),
		"feeds":                m.Feeds.ValueBool(),
	}
	if slug := stringOrNil(m.Slug); slug != nil {
		body["slug"] = *slug
	}
	if timezone := stringOrNil(m.Timezone); timezone != nil {
		body["timezone"] = *timezone
	}
	if m.CustomDomain.IsNull() {
		body["customDomain"] = ""
	}
	if m.Accent.IsNull() {
		body["accent"] = ""
	}
	return body
}

func (m *statusPageModel) from(api statusPageAPI) {
	m.ID = types.StringValue(api.ID)
	m.Title = types.StringValue(api.Title)
	m.Slug = types.StringValue(api.Slug)
	m.Description = types.StringValue(api.Description)
	m.CustomDomain = optionalString(api.CustomDomain)
	m.Published = types.BoolValue(api.Published)
	m.Accent = optionalString(api.Accent)
	m.Timezone = types.StringValue(api.Timezone)
	m.EmailSubscriptions = types.BoolValue(api.Subscriptions.Email)
	m.WebhookSubscriptions = types.BoolValue(api.Subscriptions.Webhook)
	m.Feeds = types.BoolValue(api.Subscriptions.Feeds)
	m.URL = types.StringValue(api.URL)
}

func (r *statusPageResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan statusPageModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made statusPageAPI
	body := map[string]any{
		"title":       plan.Title.ValueString(),
		"slug":        stringOrNil(plan.Slug),
		"description": plan.Description.ValueString(),
	}
	if err := r.client.do(ctx, http.MethodPost, r.client.orgPath("/status-pages"), body, &made); err != nil {
		resp.Diagnostics.AddError("Could not create the status page", err.Error())
		return
	}
	var patched statusPageAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(made.ID), plan.patch(), &patched); err != nil {
		resp.Diagnostics.AddError("Could not configure the status page", err.Error())
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, pathRoot("id"), made.ID)...)
		return
	}
	plan.from(patched)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *statusPageResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state statusPageModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found statusPageAPI
	err := r.client.do(ctx, http.MethodGet, r.path(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the status page", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *statusPageResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state statusPageModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var patched statusPageAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(state.ID.ValueString()), plan.patch(), &patched); err != nil {
		resp.Diagnostics.AddError("Could not update the status page", err.Error())
		return
	}
	plan.from(patched)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *statusPageResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state statusPageModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the status page", err.Error())
	}
}

// ImportState takes the page's id.
func (r *statusPageResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
