package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework-validators/int64validator"
	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/int64default"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

var (
	_ resource.Resource                   = (*sloResource)(nil)
	_ resource.ResourceWithConfigure      = (*sloResource)(nil)
	_ resource.ResourceWithImportState    = (*sloResource)(nil)
	_ resource.ResourceWithValidateConfig = (*sloResource)(nil)
)

type sloResource struct{ clientHolder }

func newSloResource() resource.Resource { return &sloResource{} }

type sloModel struct {
	ID                 types.String  `tfsdk:"id"`
	Project            types.String  `tfsdk:"project"`
	Name               types.String  `tfsdk:"name"`
	Description        types.String  `tfsdk:"description"`
	SliKind            types.String  `tfsdk:"sli_kind"`
	LatencyThresholdMs types.Int64   `tfsdk:"latency_threshold_ms"`
	TargetPct          types.Float64 `tfsdk:"target_pct"`
	WindowDays         types.Int64   `tfsdk:"window_days"`
	MinRunsForAlert    types.Int64   `tfsdk:"min_runs_for_alert"`
	Enabled            types.Bool    `tfsdk:"enabled"`
	CheckIDs           types.List    `tfsdk:"check_ids"`
}

type sloAPI struct {
	ID                 string   `json:"id"`
	ProjectID          string   `json:"projectId"`
	Name               string   `json:"name"`
	Description        string   `json:"description"`
	CheckIDs           []string `json:"checkIds"`
	SliKind            string   `json:"sliKind"`
	LatencyThresholdMs *int64   `json:"latencyThresholdMs"`
	TargetPct          float64  `json:"targetPct"`
	WindowDays         int64    `json:"windowDays"`
	MinRunsForAlert    int64    `json:"minRunsForAlert"`
	Enabled            bool     `json:"enabled"`
}

func (r *sloResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_slo"
}

func (r *sloResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A Service Level Objective (SLO) for a project: tracks rolling availability or latency-budget " +
			"attainment and error-budget burn rates across checks.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"project": projectAttribute(false, "The SLO's project."),
			"name":    schema.StringAttribute{Required: true, Description: "Name of the Service Level Objective."},
			"description": schema.StringAttribute{
				Optional:    true,
				Computed:    true,
				Default:     stringdefault.StaticString(""),
				Description: "Description of the Service Level Objective.",
			},
			"sli_kind": schema.StringAttribute{
				Optional:    true,
				Computed:    true,
				Default:     stringdefault.StaticString("availability"),
				Description: "How judged check runs are classified: `availability` or `latency_budget`.",
				Validators:  []validator.String{stringvalidator.OneOf("availability", "latency_budget")},
			},
			"latency_threshold_ms": schema.Int64Attribute{
				Optional:    true,
				Description: "Latency threshold in milliseconds; required when `sli_kind` is `latency_budget`, unset for `availability`.",
				Validators:  []validator.Int64{int64validator.AtLeast(1)},
			},
			"target_pct": schema.Float64Attribute{
				Required:    true,
				Description: "Target attainment percentage strictly between `0` and `100` (e.g. `99.9`).",
			},
			"window_days": schema.Int64Attribute{
				Optional:    true,
				Computed:    true,
				Default:     int64default.StaticInt64(28),
				Description: "Rolling compliance window in days (`1` to `90`).",
				Validators:  []validator.Int64{int64validator.Between(1, 90)},
			},
			"min_runs_for_alert": schema.Int64Attribute{
				Optional:    true,
				Computed:    true,
				Default:     int64default.StaticInt64(20),
				Description: "Minimum judged runs required before burn-rate alerts fire.",
				Validators:  []validator.Int64{int64validator.AtLeast(1)},
			},
			"enabled": schema.BoolAttribute{
				Optional:    true,
				Computed:    true,
				Default:     booldefault.StaticBool(true),
				Description: "Whether the SLO is actively evaluated.",
			},
			"check_ids": stringsAttribute("Ids of checks covered by this SLO; an empty list covers all checks in the project."),
		},
	}
}

func (r *sloResource) ValidateConfig(ctx context.Context, req resource.ValidateConfigRequest, resp *resource.ValidateConfigResponse) {
	var config sloModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if known(config.TargetPct) {
		target := config.TargetPct.ValueFloat64()
		if target <= 0 || target >= 100 {
			resp.Diagnostics.AddAttributeError(
				path.Root("target_pct"),
				"Invalid target_pct",
				"target_pct must be strictly between 0 and 100.",
			)
		}
	}
	if !config.SliKind.IsUnknown() {
		kind := "availability"
		if !config.SliKind.IsNull() {
			kind = config.SliKind.ValueString()
		}
		if !config.LatencyThresholdMs.IsUnknown() {
			if kind == "availability" && !config.LatencyThresholdMs.IsNull() {
				resp.Diagnostics.AddAttributeError(
					path.Root("latency_threshold_ms"),
					"Unexpected latency_threshold_ms",
					"latency_threshold_ms is only valid when sli_kind is latency_budget.",
				)
			}
			if kind == "latency_budget" && config.LatencyThresholdMs.IsNull() {
				resp.Diagnostics.AddAttributeError(
					path.Root("latency_threshold_ms"),
					"Missing latency_threshold_ms",
					"latency_threshold_ms is required when sli_kind is latency_budget.",
				)
			}
		}
	}
}

func (r *sloResource) base(project string) string {
	return r.client.projectPath(project, "/slos")
}

func (r *sloResource) itemPath(project, id string) string {
	return r.base(project) + "/" + url.PathEscape(id)
}

func (m *sloModel) body(ctx context.Context, diags *diagnosticsSink) map[string]any {
	return map[string]any{
		"name":               m.Name.ValueString(),
		"description":        m.Description.ValueString(),
		"checkIds":           stringsOf(ctx, m.CheckIDs, diags),
		"sliKind":            m.SliKind.ValueString(),
		"latencyThresholdMs": int64OrNil(m.LatencyThresholdMs),
		"targetPct":          m.TargetPct.ValueFloat64(),
		"windowDays":         m.WindowDays.ValueInt64(),
		"minRunsForAlert":    m.MinRunsForAlert.ValueInt64(),
		"enabled":            m.Enabled.ValueBool(),
	}
}

func (m *sloModel) from(api sloAPI) {
	m.ID = types.StringValue(api.ID)
	m.Name = types.StringValue(api.Name)
	m.Description = types.StringValue(api.Description)
	m.SliKind = types.StringValue(api.SliKind)
	m.LatencyThresholdMs = optionalInt64(api.LatencyThresholdMs)
	m.TargetPct = types.Float64Value(api.TargetPct)
	m.WindowDays = types.Int64Value(api.WindowDays)
	m.MinRunsForAlert = types.Int64Value(api.MinRunsForAlert)
	m.Enabled = types.BoolValue(api.Enabled)
	m.CheckIDs = listOf(api.CheckIDs)
}

func (r *sloResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan sloModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var made sloAPI
	err := r.client.do(ctx, http.MethodPost, r.base(plan.Project.ValueString()), plan.body(ctx, &resp.Diagnostics), &made)
	if err != nil {
		resp.Diagnostics.AddError("Could not create the SLO", err.Error())
		return
	}
	plan.from(made)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *sloResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state sloModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found sloAPI
	err := r.client.do(ctx, http.MethodGet, r.itemPath(state.Project.ValueString(), state.ID.ValueString()), nil, &found)
	if notFoundRemoves(ctx, err, resp) {
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Could not read the SLO", err.Error())
		return
	}
	state.from(found)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *sloResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state sloModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var updated sloAPI
	err := r.client.do(ctx, http.MethodPatch, r.itemPath(state.Project.ValueString(), state.ID.ValueString()),
		plan.body(ctx, &resp.Diagnostics), &updated)
	if err != nil {
		resp.Diagnostics.AddError("Could not update the SLO", err.Error())
		return
	}
	plan.from(updated)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *sloResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state sloModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.do(ctx, http.MethodDelete, r.itemPath(state.Project.ValueString(), state.ID.ValueString()), nil, nil)
	if err != nil && !IsNotFound(err) {
		resp.Diagnostics.AddError("Could not delete the SLO", err.Error())
	}
}

// ImportState takes `project/id`.
func (r *sloResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importParts(ctx, req.ID, []string{"project", "id"}, resp)
}
