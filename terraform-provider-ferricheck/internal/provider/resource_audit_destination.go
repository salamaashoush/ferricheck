package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type auditDestinationResource struct{ clientHolder }

func newAuditDestinationResource() resource.Resource { return &auditDestinationResource{} }

type auditDestinationModel struct {
	ID          types.String `tfsdk:"id"`
	Name        types.String `tfsdk:"name"`
	Kind        types.String `tfsdk:"kind"`
	Secret      types.String `tfsdk:"secret"`
	Enabled     types.Bool   `tfsdk:"enabled"`
	Endpoint    types.String `tfsdk:"endpoint"`
	Region      types.String `tfsdk:"region"`
	Bucket      types.String `tfsdk:"bucket"`
	Prefix      types.String `tfsdk:"prefix"`
	PathStyle   types.Bool   `tfsdk:"path_style"`
	AccessKeyID types.String `tfsdk:"access_key_id"`
	URL         types.String `tfsdk:"url"`
	Index       types.String `tfsdk:"index"`
	Source      types.String `tfsdk:"source"`
	Sourcetype  types.String `tfsdk:"sourcetype"`
}

type destinationConfigAPI struct {
	Kind        string  `json:"kind"`
	Endpoint    *string `json:"endpoint,omitempty"`
	Region      string  `json:"region,omitempty"`
	Bucket      string  `json:"bucket,omitempty"`
	Prefix      string  `json:"prefix,omitempty"`
	PathStyle   bool    `json:"pathStyle,omitempty"`
	AccessKeyID string  `json:"accessKeyId,omitempty"`
	URL         string  `json:"url,omitempty"`
	Index       *string `json:"index,omitempty"`
	Source      *string `json:"source,omitempty"`
	Sourcetype  *string `json:"sourcetype,omitempty"`
}

type auditDestinationAPI struct {
	ID      string               `json:"id"`
	Name    string               `json:"name"`
	Enabled bool                 `json:"enabled"`
	Config  destinationConfigAPI `json:"config"`
}

func (r *auditDestinationResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_audit_destination"
}

func optionalText(description string) schema.StringAttribute {
	return schema.StringAttribute{Optional: true, Description: description}
}

func (r *auditDestinationResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Where the organization's audit log is delivered besides webhooks: an S3-compatible bucket " +
			"(`kind = \"s3\"`, an object an hour) or a Splunk HTTP Event Collector (`kind = \"splunk\"`, " +
			"acknowledged batches). Entries written from its creation on go to it once each.",
		Attributes: map[string]schema.Attribute{
			"id":   idAttribute(),
			"name": schema.StringAttribute{Required: true, Description: "Its name, unique in the organization."},
			"kind": schema.StringAttribute{
				Required:      true,
				Description:   "`s3` or `splunk`; changing it replaces the destination.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"secret": schema.StringAttribute{
				Required:  true,
				Sensitive: true,
				Description: "The bucket's secret access key, or the collector's HEC token. Sealed by the server " +
					"and never read back; sent with every change, since the server takes a destination somewhere " +
					"else (another URL, endpoint, region or bucket) only with its secret given again.",
			},
			"enabled": schema.BoolAttribute{
				Optional:    true,
				Computed:    true,
				Default:     booldefault.StaticBool(true),
				Description: "Off holds its entries until it is on again.",
			},
			"endpoint": optionalText("S3: the store's URL; AWS when absent."),
			"region":   optionalText("S3: the bucket's region."),
			"bucket":   optionalText("S3: the bucket."),
			"prefix":   optionalText("S3: prepended to every key; ends with `/`."),
			"path_style": schema.BoolAttribute{
				Optional:    true,
				Computed:    true,
				Default:     booldefault.StaticBool(false),
				Description: "S3: address the bucket in the path rather than the host name.",
			},
			"access_key_id": optionalText("S3: the access key's id."),
			"url":           optionalText("Splunk: the collector's base URL, such as `https://splunk.example.com:8088`."),
			"index":         optionalText("Splunk: the index; the token's default when absent."),
			"source":        optionalText("Splunk: the events' source; `ferricheck` when absent."),
			"sourcetype":    optionalText("Splunk: the events' sourcetype; `ferricheck:audit` when absent."),
		},
	}
}

func (m auditDestinationModel) config() destinationConfigAPI {
	if m.Kind.ValueString() == "s3" {
		return destinationConfigAPI{
			Kind:        "s3",
			Endpoint:    stringOrNil(m.Endpoint),
			Region:      m.Region.ValueString(),
			Bucket:      m.Bucket.ValueString(),
			Prefix:      m.Prefix.ValueString(),
			PathStyle:   m.PathStyle.ValueBool(),
			AccessKeyID: m.AccessKeyID.ValueString(),
		}
	}
	return destinationConfigAPI{
		Kind:       m.Kind.ValueString(),
		URL:        m.URL.ValueString(),
		Index:      stringOrNil(m.Index),
		Source:     stringOrNil(m.Source),
		Sourcetype: stringOrNil(m.Sourcetype),
	}
}

// from keeps the secret, which the server never answers.
func (m *auditDestinationModel) from(api auditDestinationAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Kind = types.StringValue(api.Config.Kind)
	m.Enabled = types.BoolValue(api.Enabled)
	m.PathStyle = types.BoolValue(api.Config.PathStyle)
	if api.Config.Kind == "s3" {
		m.Endpoint = optionalString(api.Config.Endpoint)
		m.Region = types.StringValue(api.Config.Region)
		m.Bucket = types.StringValue(api.Config.Bucket)
		m.Prefix = optionalString(&api.Config.Prefix)
		m.AccessKeyID = types.StringValue(api.Config.AccessKeyID)
		return
	}
	m.URL = types.StringValue(api.Config.URL)
	m.Index = optionalString(api.Config.Index)
	m.Source = optionalString(api.Config.Source)
	m.Sourcetype = optionalString(api.Config.Sourcetype)
}

func (r *auditDestinationResource) path(id string) string {
	return r.client.orgPath("/audit-destinations/" + url.PathEscape(id))
}

func (r *auditDestinationResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan auditDestinationModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made auditDestinationAPI
	err := r.client.do(ctx, http.MethodPost, r.client.orgPath("/audit-destinations"), map[string]any{
		"name":    plan.Name.ValueString(),
		"secret":  plan.Secret.ValueString(),
		"enabled": plan.Enabled.ValueBool(),
		"config":  plan.config(),
	}, &made)
	if err != nil {
		resp.Diagnostics.AddError("Could not add the audit destination", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *auditDestinationResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state auditDestinationModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found auditDestinationAPI
	err := r.client.do(ctx, http.MethodGet, r.path(state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the audit destination", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *auditDestinationResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state auditDestinationModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]any{
		"name":    plan.Name.ValueString(),
		"enabled": plan.Enabled.ValueBool(),
		"config":  plan.config(),
		"secret":  plan.Secret.ValueString(),
	}
	var saved auditDestinationAPI
	if err := r.client.do(ctx, http.MethodPatch, r.path(state.ID.ValueString()), body, &saved); err != nil {
		resp.Diagnostics.AddError("Could not change the audit destination", err.Error())
		return
	}
	plan.from(saved)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *auditDestinationResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state auditDestinationModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not remove the audit destination", err.Error())
	}
}

// ImportState takes the destination's id; its secret is set from the
// configuration on the next apply.
func (r *auditDestinationResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"id"}, resp)
}
