package provider

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/tfsdk"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

func TestSloResourceSchemaAndMetadata(t *testing.T) {
	ctx := context.Background()
	r := newSloResource()

	var metaResp resource.MetadataResponse
	r.Metadata(ctx, resource.MetadataRequest{ProviderTypeName: "ferricheck"}, &metaResp)
	if metaResp.TypeName != "ferricheck_slo" {
		t.Fatalf("TypeName = %q, want ferricheck_slo", metaResp.TypeName)
	}

	var schemaResp resource.SchemaResponse
	r.Schema(ctx, resource.SchemaRequest{}, &schemaResp)
	if schemaResp.Diagnostics.HasError() {
		t.Fatalf("schema diagnostics: %v", schemaResp.Diagnostics)
	}
	expected := []string{
		"id", "project", "name", "description", "sli_kind", "latency_threshold_ms",
		"target_pct", "window_days", "min_runs_for_alert", "enabled", "check_ids",
	}
	for _, attr := range expected {
		if _, ok := schemaResp.Schema.Attributes[attr]; !ok {
			t.Errorf("missing expected attribute %q", attr)
		}
	}
}

func TestSloResourceValidateConfig(t *testing.T) {
	ctx := context.Background()
	r := &sloResource{}
	var schemaResp resource.SchemaResponse
	r.Schema(ctx, resource.SchemaRequest{}, &schemaResp)

	validate := func(m sloModel) resource.ValidateConfigResponse {
		plan := tfsdk.Plan{
			Schema: schemaResp.Schema,
			Raw:    tftypes.NewValue(schemaResp.Schema.Type().TerraformType(ctx), nil),
		}
		if diags := plan.Set(ctx, m); diags.HasError() {
			t.Fatalf("plan.Set: %v", diags)
		}
		config := tfsdk.Config{Schema: schemaResp.Schema, Raw: plan.Raw}
		var resp resource.ValidateConfigResponse
		r.ValidateConfig(ctx, resource.ValidateConfigRequest{Config: config}, &resp)
		return resp
	}

	validAvailability := sloModel{
		Project:   types.StringValue("web"),
		Name:      types.StringValue("API availability"),
		SliKind:   types.StringValue("availability"),
		TargetPct: types.Float64Value(99.9),
		CheckIDs:  types.ListNull(types.StringType),
	}
	if resp := validate(validAvailability); resp.Diagnostics.HasError() {
		t.Fatalf("expected valid availability config, got %v", resp.Diagnostics)
	}

	validLatency := sloModel{
		Project:            types.StringValue("web"),
		Name:               types.StringValue("API latency"),
		SliKind:            types.StringValue("latency_budget"),
		LatencyThresholdMs: types.Int64Value(500),
		TargetPct:          types.Float64Value(99.5),
		CheckIDs:           types.ListNull(types.StringType),
	}
	if resp := validate(validLatency); resp.Diagnostics.HasError() {
		t.Fatalf("expected valid latency config, got %v", resp.Diagnostics)
	}

	// Availability with latency_threshold_ms rejected.
	badAvail := validAvailability
	badAvail.LatencyThresholdMs = types.Int64Value(200)
	if resp := validate(badAvail); !resp.Diagnostics.HasError() {
		t.Errorf("expected error when latency_threshold_ms is set on availability SLO")
	}

	// Latency budget without latency_threshold_ms rejected.
	badLatency := validLatency
	badLatency.LatencyThresholdMs = types.Int64Null()
	if resp := validate(badLatency); !resp.Diagnostics.HasError() {
		t.Errorf("expected error when latency_threshold_ms is missing on latency_budget SLO")
	}

	// target_pct out of (0, 100) rejected.
	badTarget := validAvailability
	badTarget.TargetPct = types.Float64Value(100)
	if resp := validate(badTarget); !resp.Diagnostics.HasError() {
		t.Errorf("expected error when target_pct is 100")
	}
}

func TestSloResourceCRUDRoundTrip(t *testing.T) {
	ctx := context.Background()
	var stored *sloAPI
	var gotMethods []string

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotMethods = append(gotMethods, r.Method+" "+r.URL.Path)
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/api/v1/orgs/acme/projects/web/slos":
			var body map[string]any
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				t.Fatalf("decode create body: %v", err)
			}
			var threshold *int64
			if v, ok := body["latencyThresholdMs"].(float64); ok {
				n := int64(v)
				threshold = &n
			}
			checkIDs := []string{}
			if raw, ok := body["checkIds"].([]any); ok {
				for _, item := range raw {
					checkIDs = append(checkIDs, item.(string))
				}
			}
			stored = &sloAPI{
				ID:                 "slo-1",
				ProjectID:          "proj-1",
				Name:               body["name"].(string),
				Description:        body["description"].(string),
				CheckIDs:           checkIDs,
				SliKind:            body["sliKind"].(string),
				LatencyThresholdMs: threshold,
				TargetPct:          body["targetPct"].(float64),
				WindowDays:         int64(body["windowDays"].(float64)),
				MinRunsForAlert:    int64(body["minRunsForAlert"].(float64)),
				Enabled:            body["enabled"].(bool),
			}
			w.WriteHeader(http.StatusCreated)
			_ = json.NewEncoder(w).Encode(stored)

		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/orgs/acme/projects/web/slos/slo-1":
			if stored == nil {
				w.WriteHeader(http.StatusNotFound)
				_, _ = w.Write([]byte(`{"error":{"code":"not_found","message":"slo not found"}}`))
				return
			}
			_ = json.NewEncoder(w).Encode(stored)

		case r.Method == http.MethodPatch && r.URL.Path == "/api/v1/orgs/acme/projects/web/slos/slo-1":
			var body map[string]any
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				t.Fatalf("decode patch body: %v", err)
			}
			var threshold *int64
			if v, ok := body["latencyThresholdMs"].(float64); ok {
				n := int64(v)
				threshold = &n
			}
			stored.Name = body["name"].(string)
			stored.Description = body["description"].(string)
			stored.SliKind = body["sliKind"].(string)
			stored.LatencyThresholdMs = threshold
			stored.TargetPct = body["targetPct"].(float64)
			stored.WindowDays = int64(body["windowDays"].(float64))
			stored.MinRunsForAlert = int64(body["minRunsForAlert"].(float64))
			stored.Enabled = body["enabled"].(bool)
			_ = json.NewEncoder(w).Encode(stored)

		case r.Method == http.MethodDelete && r.URL.Path == "/api/v1/orgs/acme/projects/web/slos/slo-1":
			stored = nil
			w.WriteHeader(http.StatusNoContent)

		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer server.Close()

	r := &sloResource{}
	var cfgResp resource.ConfigureResponse
	r.Configure(ctx, resource.ConfigureRequest{ProviderData: newClient(server.URL, "fck_test", "acme")}, &cfgResp)
	if cfgResp.Diagnostics.HasError() {
		t.Fatalf("Configure: %v", cfgResp.Diagnostics)
	}

	var schemaResp resource.SchemaResponse
	r.Schema(ctx, resource.SchemaRequest{}, &schemaResp)
	rawNull := tftypes.NewValue(schemaResp.Schema.Type().TerraformType(ctx), nil)

	// Create
	plan := tfsdk.Plan{Schema: schemaResp.Schema, Raw: rawNull}
	if diags := plan.Set(ctx, sloModel{
		ID:                 types.StringUnknown(),
		Project:            types.StringValue("web"),
		Name:               types.StringValue("API Availability"),
		Description:        types.StringValue("Core endpoints"),
		SliKind:            types.StringValue("availability"),
		LatencyThresholdMs: types.Int64Null(),
		TargetPct:          types.Float64Value(99.9),
		WindowDays:         types.Int64Value(30),
		MinRunsForAlert:    types.Int64Value(10),
		Enabled:            types.BoolValue(true),
		CheckIDs:           listOf([]string{"chk-1"}),
	}); diags.HasError() {
		t.Fatalf("plan.Set: %v", diags)
	}
	createResp := resource.CreateResponse{State: tfsdk.State{Schema: schemaResp.Schema, Raw: rawNull}}
	r.Create(ctx, resource.CreateRequest{Plan: plan}, &createResp)
	if createResp.Diagnostics.HasError() {
		t.Fatalf("Create: %v", createResp.Diagnostics)
	}
	var state sloModel
	if diags := createResp.State.Get(ctx, &state); diags.HasError() {
		t.Fatalf("state.Get: %v", diags)
	}
	if state.ID.ValueString() != "slo-1" || state.TargetPct.ValueFloat64() != 99.9 {
		t.Fatalf("unexpected created state: %+v", state)
	}

	// Read
	readResp := resource.ReadResponse{State: createResp.State}
	r.Read(ctx, resource.ReadRequest{State: createResp.State}, &readResp)
	if readResp.Diagnostics.HasError() {
		t.Fatalf("Read: %v", readResp.Diagnostics)
	}

	// Update (switch to latency_budget)
	updatePlan := tfsdk.Plan{Schema: schemaResp.Schema, Raw: rawNull}
	if diags := updatePlan.Set(ctx, sloModel{
		ID:                 types.StringValue("slo-1"),
		Project:            types.StringValue("web"),
		Name:               types.StringValue("API Latency"),
		Description:        types.StringValue("Under 400ms"),
		SliKind:            types.StringValue("latency_budget"),
		LatencyThresholdMs: types.Int64Value(400),
		TargetPct:          types.Float64Value(99.5),
		WindowDays:         types.Int64Value(14),
		MinRunsForAlert:    types.Int64Value(20),
		Enabled:            types.BoolValue(false),
		CheckIDs:           listOf([]string{"chk-1"}),
	}); diags.HasError() {
		t.Fatalf("updatePlan.Set: %v", diags)
	}
	updateResp := resource.UpdateResponse{State: readResp.State}
	r.Update(ctx, resource.UpdateRequest{Plan: updatePlan, State: readResp.State}, &updateResp)
	if updateResp.Diagnostics.HasError() {
		t.Fatalf("Update: %v", updateResp.Diagnostics)
	}
	if diags := updateResp.State.Get(ctx, &state); diags.HasError() {
		t.Fatalf("updated state.Get: %v", diags)
	}
	if state.SliKind.ValueString() != "latency_budget" || state.LatencyThresholdMs.ValueInt64() != 400 || state.Enabled.ValueBool() {
		t.Fatalf("unexpected updated state: %+v", state)
	}

	// ImportState
	importResp := resource.ImportStateResponse{State: tfsdk.State{Schema: schemaResp.Schema, Raw: rawNull}}
	r.ImportState(ctx, resource.ImportStateRequest{ID: "web/slo-1"}, &importResp)
	if importResp.Diagnostics.HasError() {
		t.Fatalf("ImportState: %v", importResp.Diagnostics)
	}
	var importedProject, importedID types.String
	importResp.State.GetAttribute(ctx, path.Root("project"), &importedProject)
	importResp.State.GetAttribute(ctx, path.Root("id"), &importedID)
	if importedProject.ValueString() != "web" || importedID.ValueString() != "slo-1" {
		t.Fatalf("unexpected import attrs: %s/%s", importedProject.ValueString(), importedID.ValueString())
	}

	// Delete
	deleteResp := resource.DeleteResponse{State: updateResp.State}
	r.Delete(ctx, resource.DeleteRequest{State: updateResp.State}, &deleteResp)
	if deleteResp.Diagnostics.HasError() {
		t.Fatalf("Delete: %v", deleteResp.Diagnostics)
	}

	// Read after Delete removes resource from state
	goneResp := resource.ReadResponse{State: updateResp.State}
	r.Read(ctx, resource.ReadRequest{State: updateResp.State}, &goneResp)
	if goneResp.Diagnostics.HasError() {
		t.Fatalf("Read after delete: %v", goneResp.Diagnostics)
	}
	if !goneResp.State.Raw.IsNull() {
		t.Fatalf("expected state to be removed on 404")
	}

	expectedCalls := []string{
		"POST /api/v1/orgs/acme/projects/web/slos",
		"GET /api/v1/orgs/acme/projects/web/slos/slo-1",
		"PATCH /api/v1/orgs/acme/projects/web/slos/slo-1",
		"DELETE /api/v1/orgs/acme/projects/web/slos/slo-1",
		"GET /api/v1/orgs/acme/projects/web/slos/slo-1",
	}
	if strings.Join(gotMethods, ",") != strings.Join(expectedCalls, ",") {
		t.Fatalf("HTTP calls = %v, want %v", gotMethods, expectedCalls)
	}
}

func TestCheckResourceSchemaIncludesNewCheckKinds(t *testing.T) {
	ctx := context.Background()
	r := newCheckResource()
	var schemaResp resource.SchemaResponse
	r.Schema(ctx, resource.SchemaRequest{}, &schemaResp)
	if schemaResp.Diagnostics.HasError() {
		t.Fatalf("schema diagnostics: %v", schemaResp.Diagnostics)
	}
	kindAttr, ok := schemaResp.Schema.Attributes["kind"].(schema.StringAttribute)
	if !ok {
		t.Fatalf("kind attribute missing or not StringAttribute")
	}
	for _, kind := range []string{"audit", "heap", "mcp", "llm", "webmcp"} {
		if !strings.Contains(kindAttr.Description, "`"+kind+"`") {
			t.Errorf("kind description %q missing %q", kindAttr.Description, kind)
		}
	}
	if len(kindAttr.Validators) == 0 {
		t.Fatalf("expected validator on kind attribute")
	}
}
