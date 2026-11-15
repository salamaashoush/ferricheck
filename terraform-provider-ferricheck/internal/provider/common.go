package provider

import (
	"context"
	"fmt"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/listdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// configured is the client the provider made, or an error when a resource
// is used before the provider is configured with one.
func configured(data any, diags *diag.Diagnostics) *Client {
	if data == nil {
		return nil
	}
	client, ok := data.(*Client)
	if !ok {
		diags.AddError("Unexpected provider data", fmt.Sprintf("expected *Client, got %T", data))
		return nil
	}
	return client
}

// clientHolder gives a resource the provider's client.
type clientHolder struct {
	client *Client
}

func (h *clientHolder) Configure(_ context.Context, req resource.ConfigureRequest, resp *resource.ConfigureResponse) {
	h.client = configured(req.ProviderData, &resp.Diagnostics)
}

// dataClientHolder gives a data source the provider's client.
type dataClientHolder struct {
	client *Client
}

func (h *dataClientHolder) Configure(_ context.Context, req datasource.ConfigureRequest, resp *datasource.ConfigureResponse) {
	h.client = configured(req.ProviderData, &resp.Diagnostics)
}

func idAttribute() schema.StringAttribute {
	return schema.StringAttribute{
		Computed:      true,
		Description:   "The object's id.",
		PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
	}
}

// projectAttribute names the project an object belongs to; a change moves
// nothing, it replaces the object.
func projectAttribute(optional bool, what string) schema.StringAttribute {
	attribute := schema.StringAttribute{
		Description:   "The project's slug. " + what,
		PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
	}
	if optional {
		attribute.Optional = true
	} else {
		attribute.Required = true
	}
	return attribute
}

// stringsAttribute is a list of strings that is empty unless given.
func stringsAttribute(description string) schema.ListAttribute {
	return schema.ListAttribute{
		ElementType: types.StringType,
		Optional:    true,
		Computed:    true,
		Default:     listdefault.StaticValue(types.ListValueMust(types.StringType, []attr.Value{})),
		Description: description,
	}
}

func listOf(items []string) types.List {
	values := make([]attr.Value, 0, len(items))
	for _, item := range items {
		values = append(values, types.StringValue(item))
	}
	return types.ListValueMust(types.StringType, values)
}

func stringsOf(ctx context.Context, list types.List, diags *diag.Diagnostics) []string {
	items := []string{}
	if list.IsNull() || list.IsUnknown() {
		return items
	}
	diags.Append(list.ElementsAs(ctx, &items, false)...)
	return items
}

// optionalString is null for an empty or missing value.
func optionalString(value *string) types.String {
	if value == nil || *value == "" {
		return types.StringNull()
	}
	return types.StringValue(*value)
}

// stringOrNil is nil for a null or unknown value.
func stringOrNil(value types.String) *string {
	if value.IsNull() || value.IsUnknown() {
		return nil
	}
	text := value.ValueString()
	return &text
}

func int64OrNil(value types.Int64) *int64 {
	if value.IsNull() || value.IsUnknown() {
		return nil
	}
	number := value.ValueInt64()
	return &number
}

func boolOrNil(value types.Bool) *bool {
	if value.IsNull() || value.IsUnknown() {
		return nil
	}
	flag := value.ValueBool()
	return &flag
}

func optionalInt64(value *int64) types.Int64 {
	if value == nil {
		return types.Int64Null()
	}
	return types.Int64Value(*value)
}

// importParts splits an import id of `parts` slash-separated pieces into
// the attributes named.
func importParts(ctx context.Context, id string, names []string, resp *resource.ImportStateResponse) {
	parts := strings.Split(id, "/")
	if len(parts) != len(names) {
		resp.Diagnostics.AddError("Unexpected import id",
			fmt.Sprintf("expected %s, got %q", strings.Join(names, "/"), id))
		return
	}
	for i, name := range names {
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root(name), parts[i])...)
	}
}

func notFoundRemoves(ctx context.Context, err error, resp *resource.ReadResponse) bool {
	if IsNotFound(err) {
		resp.State.RemoveResource(ctx)
		return true
	}
	return false
}
