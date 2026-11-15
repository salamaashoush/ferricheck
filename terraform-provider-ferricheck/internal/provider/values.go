package provider

import (
	"context"
	"encoding/json"
	"reflect"
	"strings"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
)

type diagnosticsSink = diag.Diagnostics

func pathRoot(name string) path.Path { return path.Root(name) }

// known says whether a planned value is neither null nor unknown.
func known(value attr.Value) bool {
	return !value.IsNull() && !value.IsUnknown()
}

// sameInstant says whether two RFC 3339 times name one instant, however
// each is written.
func sameInstant(a, b string) bool {
	first, err := time.Parse(time.RFC3339Nano, a)
	if err != nil {
		return a == b
	}
	second, err := time.Parse(time.RFC3339Nano, b)
	if err != nil {
		return a == b
	}
	return first.Equal(second)
}

// importScoped sets an organization object's `id`, or a project's
// `project/id`.
func importScoped(ctx context.Context, id string, resp *resource.ImportStateResponse) {
	if strings.Contains(id, "/") {
		importParts(ctx, id, []string{"project", "id"}, resp)
		return
	}
	importParts(ctx, id, []string{"id"}, resp)
}

// configCovers says whether the configuration the server answered with is
// the one given, the defaults it filled in aside: every setting given has
// the value given.
func configCovers(given string, answered json.RawMessage) bool {
	if given == "" {
		return false
	}
	var mine, theirs any
	if json.Unmarshal([]byte(given), &mine) != nil || json.Unmarshal(answered, &theirs) != nil {
		return false
	}
	return covers(mine, theirs)
}

func covers(given, answered any) bool {
	switch value := given.(type) {
	case map[string]any:
		other, ok := answered.(map[string]any)
		if !ok {
			return false
		}
		for key, item := range value {
			if !covers(item, other[key]) {
				return false
			}
		}
		return true
	case []any:
		other, ok := answered.([]any)
		if !ok || len(other) != len(value) {
			return false
		}
		for i := range value {
			if !covers(value[i], other[i]) {
				return false
			}
		}
		return true
	default:
		return reflect.DeepEqual(given, answered)
	}
}
