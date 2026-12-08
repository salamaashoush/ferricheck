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

func TestChangeEventSourceSchemaAndMetadata(t *testing.T) {
	ctx := context.Background()
	r := newChangeEventSourceResource()

	var metaResp resource.MetadataResponse
	r.Metadata(ctx, resource.MetadataRequest{ProviderTypeName: "ferricheck"}, &metaResp)
	if metaResp.TypeName != "ferricheck_change_event_source" {
		t.Fatalf("TypeName = %q, want ferricheck_change_event_source", metaResp.TypeName)
	}

	var schemaResp resource.SchemaResponse
	r.Schema(ctx, resource.SchemaRequest{}, &schemaResp)
	if schemaResp.Diagnostics.HasError() {
		t.Fatalf("schema diagnostics: %v", schemaResp.Diagnostics)
	}
	for _, attr := range []string{
		"id", "project", "name", "source_provider", "environment", "enabled", "webhook_url", "signing_secret",
	} {
		if _, ok := schemaResp.Schema.Attributes[attr]; !ok {
			t.Errorf("missing expected attribute %q", attr)
		}
	}
	webhookAttr, ok := schemaResp.Schema.Attributes["webhook_url"].(schema.StringAttribute)
	if !ok || !webhookAttr.Computed {
		t.Errorf("webhook_url must be a Computed StringAttribute")
	}
	secretAttr, ok := schemaResp.Schema.Attributes["signing_secret"].(schema.StringAttribute)
	if !ok || !secretAttr.Computed || !secretAttr.Sensitive {
		t.Errorf("signing_secret must be a Computed Sensitive StringAttribute")
	}
}

func TestChangeEventSourceRoundTrip(t *testing.T) {
	ctx := context.Background()
	var stored *changeEventSourceAPI
	var gotMethods []string

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotMethods = append(gotMethods, r.Method+" "+r.URL.Path)
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/api/v1/orgs/acme/projects/web/change-events/sources":
			var body map[string]any
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				t.Fatalf("decode create body: %v", err)
			}
			var env *string
			if v, ok := body["environment"].(string); ok && v != "" {
				env = &v
			}
			stored = &changeEventSourceAPI{
				ID:          "src-1",
				ProjectID:   "proj-1",
				Name:        body["name"].(string),
				Provider:    body["provider"].(string),
				Environment: env,
				Enabled:     true,
				WebhookURL:  "https://ferricheck.example.com/api/v1/inbound/changes/src-1",
			}
			created := *stored
			created.SigningSecret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
			w.WriteHeader(http.StatusCreated)
			_ = json.NewEncoder(w).Encode(created)

		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/orgs/acme/projects/web/change-events/sources":
			items := []changeEventSourceAPI{}
			if stored != nil {
				// List endpoint never returns signingSecret.
				items = append(items, *stored)
			}
			_ = json.NewEncoder(w).Encode(map[string]any{"items": items, "nextCursor": nil})

		case r.Method == http.MethodDelete && r.URL.Path == "/api/v1/orgs/acme/projects/web/change-events/sources/src-1":
			stored = nil
			w.WriteHeader(http.StatusNoContent)

		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer server.Close()

	r := &changeEventSourceResource{}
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
	if diags := plan.Set(ctx, changeEventSourceModel{
		ID:             types.StringUnknown(),
		Project:        types.StringValue("web"),
		Name:           types.StringValue("GitHub Releases"),
		SourceProvider: types.StringValue("github"),
		Environment:    types.StringValue("production"),
		Enabled:        types.BoolUnknown(),
		WebhookURL:     types.StringUnknown(),
		SigningSecret:  types.StringUnknown(),
	}); diags.HasError() {
		t.Fatalf("plan.Set: %v", diags)
	}
	createResp := resource.CreateResponse{State: tfsdk.State{Schema: schemaResp.Schema, Raw: rawNull}}
	r.Create(ctx, resource.CreateRequest{Plan: plan}, &createResp)
	if createResp.Diagnostics.HasError() {
		t.Fatalf("Create: %v", createResp.Diagnostics)
	}
	var state changeEventSourceModel
	if diags := createResp.State.Get(ctx, &state); diags.HasError() {
		t.Fatalf("state.Get: %v", diags)
	}
	if state.ID.ValueString() != "src-1" {
		t.Fatalf("ID = %q, want src-1", state.ID.ValueString())
	}
	if state.WebhookURL.ValueString() != "https://ferricheck.example.com/api/v1/inbound/changes/src-1" {
		t.Fatalf("WebhookURL = %q", state.WebhookURL.ValueString())
	}
	if state.SigningSecret.ValueString() != "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" {
		t.Fatalf("SigningSecret = %q", state.SigningSecret.ValueString())
	}
	if !state.Enabled.ValueBool() {
		t.Fatalf("Enabled = false, want true")
	}

	// Read preserves one-time signing_secret
	readResp := resource.ReadResponse{State: createResp.State}
	r.Read(ctx, resource.ReadRequest{State: createResp.State}, &readResp)
	if readResp.Diagnostics.HasError() {
		t.Fatalf("Read: %v", readResp.Diagnostics)
	}
	if diags := readResp.State.Get(ctx, &state); diags.HasError() {
		t.Fatalf("read state.Get: %v", diags)
	}
	if state.SigningSecret.ValueString() != "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" {
		t.Fatalf("Read clobbered signing_secret: %q", state.SigningSecret.ValueString())
	}

	// ImportState
	importResp := resource.ImportStateResponse{State: tfsdk.State{Schema: schemaResp.Schema, Raw: rawNull}}
	r.ImportState(ctx, resource.ImportStateRequest{ID: "web/src-1"}, &importResp)
	if importResp.Diagnostics.HasError() {
		t.Fatalf("ImportState: %v", importResp.Diagnostics)
	}
	var importedProject, importedID types.String
	importResp.State.GetAttribute(ctx, path.Root("project"), &importedProject)
	importResp.State.GetAttribute(ctx, path.Root("id"), &importedID)
	if importedProject.ValueString() != "web" || importedID.ValueString() != "src-1" {
		t.Fatalf("unexpected import attrs: %s/%s", importedProject.ValueString(), importedID.ValueString())
	}

	// Delete
	deleteResp := resource.DeleteResponse{State: readResp.State}
	r.Delete(ctx, resource.DeleteRequest{State: readResp.State}, &deleteResp)
	if deleteResp.Diagnostics.HasError() {
		t.Fatalf("Delete: %v", deleteResp.Diagnostics)
	}

	// Read after Delete removes resource from state
	goneResp := resource.ReadResponse{State: readResp.State}
	r.Read(ctx, resource.ReadRequest{State: readResp.State}, &goneResp)
	if goneResp.Diagnostics.HasError() {
		t.Fatalf("Read after delete: %v", goneResp.Diagnostics)
	}
	if !goneResp.State.Raw.IsNull() {
		t.Fatalf("expected state to be removed when source is absent from list")
	}

	expectedCalls := []string{
		"POST /api/v1/orgs/acme/projects/web/change-events/sources",
		"GET /api/v1/orgs/acme/projects/web/change-events/sources",
		"DELETE /api/v1/orgs/acme/projects/web/change-events/sources/src-1",
		"GET /api/v1/orgs/acme/projects/web/change-events/sources",
	}
	if strings.Join(gotMethods, ",") != strings.Join(expectedCalls, ",") {
		t.Fatalf("HTTP calls = %v, want %v", gotMethods, expectedCalls)
	}
}
