package provider

import (
	"context"
	"encoding/json"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/boolplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/int64planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/listplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/mapdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type checkResource struct{ clientHolder }

func newCheckResource() resource.Resource { return &checkResource{} }

type checkModel struct {
	ID                types.String         `tfsdk:"id"`
	Project           types.String         `tfsdk:"project"`
	Name              types.String         `tfsdk:"name"`
	Kind              types.String         `tfsdk:"kind"`
	Config            jsontypes.Normalized `tfsdk:"config"`
	IntervalSeconds   types.Int64          `tfsdk:"interval_seconds"`
	TimeoutMs         types.Int64          `tfsdk:"timeout_ms"`
	Retries           types.Int64          `tfsdk:"retries"`
	DegradedMs        types.Int64          `tfsdk:"degraded_ms"`
	FailureThreshold  types.Int64          `tfsdk:"failure_threshold"`
	RecoveryThreshold types.Int64          `tfsdk:"recovery_threshold"`
	RetryDelaySeconds types.Int64          `tfsdk:"retry_delay_seconds"`
	RetryBackoff      types.String         `tfsdk:"retry_backoff"`
	RetryElsewhere    types.Bool           `tfsdk:"retry_elsewhere"`
	LocationQuorum    types.Int64          `tfsdk:"location_quorum"`
	RunStrategy       types.String         `tfsdk:"run_strategy"`
	Severity          types.String         `tfsdk:"severity"`
	Tags              types.List           `tfsdk:"tags"`
	RunnerLabels      types.List           `tfsdk:"runner_labels"`
	Locations         types.List           `tfsdk:"locations"`
	Enabled           types.Bool           `tfsdk:"enabled"`
	EnvironmentID     types.String         `tfsdk:"environment_id"`
	TunnelID          types.String         `tfsdk:"tunnel_id"`
	Variables         types.Map            `tfsdk:"variables"`
}

type checkAPI struct {
	ID                string            `json:"id"`
	Name              string            `json:"name"`
	Kind              string            `json:"kind"`
	Config            json.RawMessage   `json:"config"`
	IntervalSeconds   int64             `json:"intervalSeconds"`
	TimeoutMs         *int64            `json:"timeoutMs"`
	Retries           int64             `json:"retries"`
	DegradedMs        *int64            `json:"degradedMs"`
	FailureThreshold  int64             `json:"failureThreshold"`
	RecoveryThreshold int64             `json:"recoveryThreshold"`
	RetryDelaySeconds int64             `json:"retryDelaySeconds"`
	RetryBackoff      string            `json:"retryBackoff"`
	RetryElsewhere    bool              `json:"retryElsewhere"`
	LocationQuorum    int64             `json:"locationQuorum"`
	RunStrategy       string            `json:"runStrategy"`
	Severity          string            `json:"severity"`
	Tags              []string          `json:"tags"`
	RunnerLabels      []string          `json:"runnerLabels"`
	Locations         []string          `json:"locations"`
	Enabled           bool              `json:"enabled"`
	EnvironmentID     *string           `json:"environmentId"`
	TunnelID          *string           `json:"tunnelId"`
	Variables         map[string]string `json:"variables"`
}

func (r *checkResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_check"
}

func (r *checkResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	keepInt := []planmodifier.Int64{int64planmodifier.UseStateForUnknown()}
	keepString := []planmodifier.String{stringplanmodifier.UseStateForUnknown()}
	optionalInt := func(description string) schema.Int64Attribute {
		return schema.Int64Attribute{Optional: true, Computed: true, PlanModifiers: keepInt, Description: description}
	}
	optionalString := func(description string) schema.StringAttribute {
		return schema.StringAttribute{Optional: true, Computed: true, PlanModifiers: keepString, Description: description}
	}
	resp.Schema = schema.Schema{
		Description: "A check of a project: what it runs, where and how often, and when it opens an incident.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"project": projectAttribute(false, "The check's project."),
			"name":    schema.StringAttribute{Required: true, Description: "Its name, unique in the project."},
			"kind": schema.StringAttribute{
				Required:      true,
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
				Description: "`http`, `tcp`, `dns`, `ssl`, `browser`, `multistep`, `heartbeat`, `performance`, " +
					"`accessibility`, `audit`, `heap`, `mcp`, `llm` or `webmcp`.",
				Validators: []validator.String{stringvalidator.OneOf(
					"http", "tcp", "dns", "ssl", "browser", "multistep", "heartbeat",
					"performance", "accessibility", "audit", "heap", "mcp", "llm", "webmcp",
				)},
			},
			"config": schema.StringAttribute{
				CustomType: jsontypes.NormalizedType{},
				Required:   true,
				Description: "The kind's settings as JSON, as the API's `config` for the kind takes them: " +
					"`jsonencode({ url = \"https://example.com/health\" })`. Settings left out take the server's " +
					"defaults, which do not show as a change.",
			},
			"interval_seconds":    schema.Int64Attribute{Required: true, Description: "How often it runs."},
			"timeout_ms":          optionalInt("How long one attempt may take."),
			"retries":             optionalInt("Attempts after a failed one before a run fails."),
			"degraded_ms":         schema.Int64Attribute{Optional: true, Description: "A passing run slower than this is degraded."},
			"failure_threshold":   optionalInt("Failed runs in a row before an incident opens."),
			"recovery_threshold":  optionalInt("Passing runs in a row before it resolves."),
			"retry_delay_seconds": optionalInt("How long a failed attempt waits before its retry."),
			"retry_backoff":       optionalString("`fixed`, `linear` or `exponential`."),
			"retry_elsewhere": schema.BoolAttribute{
				Optional: true, Computed: true,
				PlanModifiers: []planmodifier.Bool{boolplanmodifier.UseStateForUnknown()},
				Description:   "Retry from another of its locations.",
			},
			"location_quorum": optionalInt("Locations that must be failing before an incident opens."),
			"run_strategy":    optionalString("`parallel` (every location each interval) or `round_robin`."),
			"severity":        optionalString("`critical`, `major` or `minor`, carried by the incidents it opens."),
			"tags":            stringsAttribute("Its tags, which routes and maintenance windows select by."),
			"runner_labels":   stringsAttribute("Labels a runner must carry to run it."),
			"locations": schema.ListAttribute{
				ElementType: types.StringType, Optional: true, Computed: true,
				PlanModifiers: []planmodifier.List{listplanmodifier.UseStateForUnknown()},
				Description:   "The ids of the locations it runs from; heartbeats take none.",
			},
			"enabled": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "Whether it is scheduled.",
			},
			"environment_id": schema.StringAttribute{Optional: true, Description: "An environment of the project it runs in."},
			"tunnel_id":      schema.StringAttribute{Optional: true, Description: "One of the project's tunnels its connections leave through."},
			"variables": schema.MapAttribute{
				ElementType: types.StringType, Optional: true, Computed: true,
				Default:     mapdefault.StaticValue(types.MapValueMust(types.StringType, map[string]attr.Value{})),
				Description: "Variable values for this check alone, over every scope's.",
			},
		},
	}
}

func (r *checkResource) path(project, id string) string {
	return r.client.projectPath(project, "/checks/"+url.PathEscape(id))
}

func (m *checkModel) body(ctx context.Context, diags *diagnosticsSink) map[string]any {
	variables := map[string]string{}
	if !m.Variables.IsNull() && !m.Variables.IsUnknown() {
		diags.Append(m.Variables.ElementsAs(ctx, &variables, false)...)
	}
	body := map[string]any{
		"kind":            m.Kind.ValueString(),
		"config":          json.RawMessage(m.Config.ValueString()),
		"name":            m.Name.ValueString(),
		"intervalSeconds": m.IntervalSeconds.ValueInt64(),
		"tags":            stringsOf(ctx, m.Tags, diags),
		"runnerLabels":    stringsOf(ctx, m.RunnerLabels, diags),
		"enabled":         m.Enabled.ValueBool(),
		"environmentId":   stringOrNil(m.EnvironmentID),
		"tunnelId":        stringOrNil(m.TunnelID),
		"variables":       variables,
		"degradedMs":      int64OrNil(m.DegradedMs),
	}
	set := func(key string, value any, known bool) {
		if known {
			body[key] = value
		}
	}
	set("timeoutMs", m.TimeoutMs.ValueInt64(), known(m.TimeoutMs))
	set("retries", m.Retries.ValueInt64(), known(m.Retries))
	set("failureThreshold", m.FailureThreshold.ValueInt64(), known(m.FailureThreshold))
	set("recoveryThreshold", m.RecoveryThreshold.ValueInt64(), known(m.RecoveryThreshold))
	set("retryDelaySeconds", m.RetryDelaySeconds.ValueInt64(), known(m.RetryDelaySeconds))
	set("retryBackoff", m.RetryBackoff.ValueString(), known(m.RetryBackoff))
	set("retryElsewhere", m.RetryElsewhere.ValueBool(), known(m.RetryElsewhere))
	set("locationQuorum", m.LocationQuorum.ValueInt64(), known(m.LocationQuorum))
	set("runStrategy", m.RunStrategy.ValueString(), known(m.RunStrategy))
	set("severity", m.Severity.ValueString(), known(m.Severity))
	set("locations", stringsOf(ctx, m.Locations, diags), known(m.Locations))
	return body
}

func (m *checkModel) from(api checkAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Kind = types.StringValue(api.Kind)
	if !configCovers(m.Config.ValueString(), api.Config) {
		m.Config = jsontypes.NewNormalizedValue(string(api.Config))
	}
	m.IntervalSeconds = types.Int64Value(api.IntervalSeconds)
	m.TimeoutMs = optionalInt64(api.TimeoutMs)
	m.Retries = types.Int64Value(api.Retries)
	m.DegradedMs = optionalInt64(api.DegradedMs)
	m.FailureThreshold = types.Int64Value(api.FailureThreshold)
	m.RecoveryThreshold = types.Int64Value(api.RecoveryThreshold)
	m.RetryDelaySeconds = types.Int64Value(api.RetryDelaySeconds)
	m.RetryBackoff = types.StringValue(api.RetryBackoff)
	m.RetryElsewhere = types.BoolValue(api.RetryElsewhere)
	m.LocationQuorum = types.Int64Value(api.LocationQuorum)
	m.RunStrategy = types.StringValue(api.RunStrategy)
	m.Severity = types.StringValue(api.Severity)
	m.Tags = listOf(api.Tags)
	m.RunnerLabels = listOf(api.RunnerLabels)
	m.Locations = listOf(api.Locations)
	m.Enabled = types.BoolValue(api.Enabled)
	m.EnvironmentID = optionalString(api.EnvironmentID)
	m.TunnelID = optionalString(api.TunnelID)
	variables := map[string]attr.Value{}
	for name, value := range api.Variables {
		variables[name] = types.StringValue(value)
	}
	m.Variables = types.MapValueMust(types.StringType, variables)
}

func (r *checkResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan checkModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made checkAPI
	err := r.client.do(ctx, http.MethodPost, r.client.projectPath(plan.Project.ValueString(), "/checks"),
		plan.body(ctx, &resp.Diagnostics), &made)
	if err != nil {
		resp.Diagnostics.AddError("Could not create the check", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *checkResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state checkModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found checkAPI
	err := r.client.do(ctx, http.MethodGet, r.path(state.Project.ValueString(), state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the check", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *checkResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state checkModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var updated checkAPI
	err := r.client.do(ctx, http.MethodPut, r.path(state.Project.ValueString(), state.ID.ValueString()),
		plan.body(ctx, &resp.Diagnostics), &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the check", err.Error())
		return
	}
	plan.from(updated)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *checkResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state checkModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.path(state.Project.ValueString(), state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the check", err.Error())
	}
}

// ImportState takes `project/id`.
func (r *checkResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"project", "id"}, resp)
}
