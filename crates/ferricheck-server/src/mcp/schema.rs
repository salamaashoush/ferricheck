//! OpenAPI-backed JSON Schema derivation for MCP tool input and output shapes.

use std::sync::{Arc, LazyLock};

use rmcp::model::JsonObject;
use schemars::{Schema, SchemaGenerator};
use serde_json::{Map, Value, json};

/// The API's own schemas, so an agent sees the real shape of a check
/// instead of being pointed at `/api/docs`, which it cannot fetch.
pub(super) static API_SCHEMAS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
  serde_json::to_value(crate::api::openapi())
    .ok()
    .and_then(|doc| doc["components"]["schemas"].as_object().cloned())
    .unwrap_or_default()
});

/// The named API schemas and every schema they reference, with references
/// rewritten to start with `prefix`.
pub(super) fn definitions(mut pending: Vec<String>, prefix: &str, known: impl Fn(&str) -> bool) -> Map<String, Value> {
  let mut found = Map::new();
  while let Some(next) = pending.pop() {
    if found.contains_key(&next) || known(&next) {
      continue;
    }
    let Some(schema) = API_SCHEMAS.get(&next) else {
      continue;
    };
    let mut schema = schema.clone();
    retarget(&mut schema, prefix, &mut pending);
    strip_metadata(&mut schema);
    found.insert(next, schema);
  }
  found
}

/// Removes unused `OpenAPI` metadata (`title`, `example`, `examples`, null
/// defaults) from a schema node without altering validation semantics or
/// touching real property names inside `properties` / `$defs`.
pub(super) fn strip_metadata(value: &mut Value) {
  strip_schema_node(value, false);
}

fn strip_schema_node(value: &mut Value, is_schema_map: bool) {
  match value {
    Value::Object(map) => {
      if is_schema_map {
        for nested in map.values_mut() {
          strip_schema_node(nested, false);
        }
        return;
      }
      map.remove("title");
      map.remove("example");
      map.remove("examples");
      if map.get("default") == Some(&Value::Null) {
        map.remove("default");
      }
      for (key, nested) in map.iter_mut() {
        let map_of_schemas = matches!(
          key.as_str(),
          "properties" | "$defs" | "definitions" | "patternProperties"
        );
        strip_schema_node(nested, map_of_schemas);
      }
    },
    Value::Array(items) => {
      for nested in items {
        strip_schema_node(nested, false);
      }
    },
    _ => {},
  }
}

/// Strips verbose prose descriptions inside nested `$defs` while keeping
/// top-level argument descriptions and all validation keywords intact.
pub(super) fn compact_input_schema(schema: &JsonObject) -> Arc<JsonObject> {
  let mut root = Value::Object(schema.clone());
  strip_metadata(&mut root);
  if let Some(defs) = root.get_mut("$defs") {
    strip_descriptions(defs, true);
  }
  Arc::new(root.as_object().cloned().unwrap_or_default())
}

fn strip_descriptions(value: &mut Value, is_schema_map: bool) {
  match value {
    Value::Object(map) => {
      if is_schema_map {
        for nested in map.values_mut() {
          strip_descriptions(nested, false);
        }
        return;
      }
      map.remove("description");
      for (key, nested) in map.iter_mut() {
        let map_of_schemas = matches!(
          key.as_str(),
          "properties" | "$defs" | "definitions" | "patternProperties"
        );
        strip_descriptions(nested, map_of_schemas);
      }
    },
    Value::Array(items) => {
      for nested in items {
        strip_descriptions(nested, false);
      }
    },
    _ => {},
  }
}

/// Produces a compact, self-contained valid JSON Schema object for an
/// `outputSchema`: keeps `"type": "object"` and top-level property stubs
/// without embedding giant `$defs` trees, while remaining a strict superset
/// of the full schema so every valid response passes schema validation.
pub(super) fn compact_output_schema(schema: &JsonObject) -> Arc<JsonObject> {
  let defs = schema.get("$defs").and_then(Value::as_object);
  let mut props = Map::new();
  collect_top_properties(schema, defs, &mut props);
  let mut root = JsonObject::new();
  root.insert("type".to_owned(), Value::String("object".to_owned()));
  if !props.is_empty() {
    root.insert("properties".to_owned(), Value::Object(props));
  }
  Arc::new(root)
}

fn collect_top_properties(schema: &JsonObject, defs: Option<&Map<String, Value>>, out: &mut Map<String, Value>) {
  if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
    for (name, prop) in properties {
      out.entry(name.clone()).or_insert_with(|| compact_property(prop));
    }
  }
  if let Some(parts) = schema.get("allOf").and_then(Value::as_array) {
    for part in parts {
      let Some(obj) = part.as_object() else {
        continue;
      };
      if let Some(target) = obj.get("$ref").and_then(Value::as_str)
        && let Some(def_name) = target.strip_prefix("#/$defs/")
        && let Some(def) = defs.and_then(|d| d.get(def_name)).and_then(Value::as_object)
      {
        collect_top_properties(def, defs, out);
      } else {
        collect_top_properties(obj, defs, out);
      }
    }
  }
}

fn compact_property(prop: &Value) -> Value {
  let Some(obj) = prop.as_object() else {
    return json!({});
  };
  if obj.contains_key("$ref") || obj.contains_key("oneOf") || obj.contains_key("anyOf") || obj.contains_key("allOf") {
    return json!({});
  }
  match obj.get("type") {
    Some(Value::String(ty)) if ty == "array" => json!({ "type": "array" }),
    Some(ty @ (Value::String(_) | Value::Array(_))) => json!({ "type": ty }),
    _ => json!({}),
  }
}

/// Trims a multi-sentence tool description to its first concise sentence for
/// `?compact=true` listings.
pub(super) fn compact_description(desc: &str) -> String {
  const MAX_COMPACT_DESC: usize = 180;
  let trimmed = desc.trim();
  if trimmed.len() <= MAX_COMPACT_DESC {
    return trimmed.to_owned();
  }
  if let Some(period) = trimmed.find(". ")
    && period < MAX_COMPACT_DESC
  {
    return trimmed[..=period].to_owned();
  }
  let mut end = MAX_COMPACT_DESC.saturating_sub(1);
  while end > 0 && !trimmed.is_char_boundary(end) {
    end -= 1;
  }
  format!("{}…", trimmed[..end].trim_end())
}

/// Copies an API schema and every schema it references into the tool's
/// definitions and points at it.
pub(super) fn api_schema(generator: &mut SchemaGenerator, name: &str) -> Schema {
  let path = generator
    .settings()
    .definitions_path
    .trim_start_matches('#')
    .trim_end_matches('/')
    .to_owned();
  let prefix = format!("#{path}/");
  let found = definitions(vec![name.to_owned()], &prefix, |next| {
    generator.definitions().contains_key(next)
  });
  generator.definitions_mut().extend(found);
  Schema::new_ref(format!("{prefix}{name}"))
}

/// Rewrites `#/components/schemas/X` references to the tool's definitions,
/// collecting each `X` on the way.
pub(super) fn retarget(value: &mut Value, prefix: &str, found: &mut Vec<String>) {
  match value {
    Value::Object(map) => {
      if let Some(Value::String(target)) = map.get_mut("$ref")
        && let Some(name) = target.strip_prefix("#/components/schemas/").map(str::to_owned)
      {
        *target = format!("{prefix}{name}");
        found.push(name);
      }
      for nested in map.values_mut() {
        retarget(nested, prefix, found);
      }
    },
    Value::Array(items) => {
      for nested in items {
        retarget(nested, prefix, found);
      }
    },
    _ => {},
  }
}

/// An output schema: `shape`, an object schema that may reference API
/// schemas as `#/components/schemas/X`, with those carried along in `$defs`.
pub(super) fn output_shape(mut shape: Value) -> Arc<JsonObject> {
  let mut pending = Vec::new();
  retarget(&mut shape, "#/$defs/", &mut pending);
  strip_metadata(&mut shape);
  let defs = definitions(pending, "#/$defs/", |_| false);
  let mut root = shape.as_object().cloned().unwrap_or_default();
  // The specification requires an object at the root; a flattened API
  // type is an `allOf` without a `type` of its own.
  root.entry("type").or_insert_with(|| Value::String("object".to_owned()));
  if !defs.is_empty() {
    root.insert("$defs".to_owned(), Value::Object(defs));
  }
  Arc::new(root)
}

/// The output schema of a tool answering with the API schema `name`.
pub(super) fn output(name: &str) -> Arc<JsonObject> {
  output_shape(API_SCHEMAS.get(name).cloned().unwrap_or_else(|| json!({})))
}

/// The output schema of a tool answering with a list of `name`, as
/// `{ "items": [...] }`: structured content is always an object.
pub(super) fn output_items(name: &str) -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["items"],
    "properties": { "items": { "type": "array", "items": { "$ref": format!("#/components/schemas/{name}") } } },
  }))
}

pub(super) fn status_page_detail() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["page", "components", "reports"],
    "properties": {
      "page": { "$ref": "#/components/schemas/StatusPage" },
      "components": { "type": "array", "items": { "$ref": "#/components/schemas/StatusComponent" } },
      "reports": { "type": "array", "items": { "$ref": "#/components/schemas/StatusReport" } },
    },
  }))
}

pub(super) fn tunnel_detail() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["tunnel", "agents"],
    "properties": {
      "tunnel": { "$ref": "#/components/schemas/Tunnel" },
      "agents": { "type": "array", "items": { "$ref": "#/components/schemas/TunnelAgent" } },
    },
  }))
}

pub(super) fn check_summaries() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["items"],
    "properties": { "items": { "type": "array", "items": {
      "type": "object",
      "required": ["id", "name", "kind", "status"],
      "properties": {
        "id": { "type": "string", "format": "uuid" },
        "name": { "type": "string" },
        "kind": { "type": "string" },
        "status": { "type": "string", "description": "`passing`, `degraded`, `failing`, `pending` or `paused`." },
        "uptime24h": { "type": ["number", "null"] },
        "openIncident": { "type": ["string", "null"], "format": "uuid" },
      },
    } },
    "nextCursor": { "type": ["string", "null"], "description": "Pass as cursor for the next page; null at the end." } },
  }))
}

pub(super) fn check_overview() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["check", "stats24h", "recentRuns"],
    "properties": {
      "check": { "$ref": "#/components/schemas/Check" },
      "stats24h": { "$ref": "#/components/schemas/Aggregate" },
      "recentRuns": { "type": "array", "items": { "$ref": "#/components/schemas/RunSummary" } },
    },
  }))
}

pub(super) fn muted() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["id", "mutedUntil"],
    "properties": {
      "id": { "type": "string" },
      "mutedUntil": { "type": ["string", "null"], "format": "date-time" },
    },
  }))
}

pub(super) fn queued_test() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["jobId"],
    "properties": { "jobId": { "type": "string", "format": "uuid" } },
  }))
}

/// The top-level properties an API schema accepts, following `$ref` and
/// the `allOf`/`oneOf` a flattened field becomes. `schema` is a schema or
/// the name of one.
pub(super) fn property_names(schema: &Value, names: &mut std::collections::BTreeSet<String>) {
  let resolved = match schema {
    Value::String(name) => API_SCHEMAS.get(name),
    Value::Object(map) => match map.get("$ref").and_then(Value::as_str) {
      Some(target) => target
        .strip_prefix("#/components/schemas/")
        .and_then(|name| API_SCHEMAS.get(name)),
      None => Some(schema),
    },
    _ => None,
  };
  let Some(schema) = resolved else {
    return;
  };
  if let Some(properties) = schema["properties"].as_object() {
    names.extend(properties.keys().cloned());
  }
  for combinator in ["allOf", "oneOf", "anyOf"] {
    for part in schema[combinator].as_array().into_iter().flatten() {
      property_names(part, names);
    }
  }
}

pub(super) fn deleted() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["deleted"],
    "properties": { "deleted": { "type": "string", "description": "The id of what was removed." } },
  }))
}

/// Slim output schema for simple check state toggles (`pause_check`,
/// `resume_check`) instead of embedding the full 25 KB `Check` definition.
pub(super) fn check_toggle() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["id", "enabled"],
    "properties": {
      "id": { "type": "string", "format": "uuid" },
      "name": { "type": "string" },
      "enabled": { "type": "boolean" },
      "status": { "type": "string" },
    },
  }))
}

pub(super) fn run_network_summary() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["entries", "totalEntries", "failedEntries", "truncated", "console"],
    "properties": {
      "entries": { "type": "array", "items": { "$ref": "#/components/schemas/NetworkEntry" } },
      "totalEntries": { "type": "integer" },
      "failedEntries": { "type": "integer" },
      "truncated": { "type": "boolean" },
      "console": { "type": "array", "items": { "$ref": "#/components/schemas/ConsoleEntry" } },
      "framesCount": { "type": "integer" },
    },
  }))
}

pub(super) fn run_screenshot_meta() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["runId", "name", "mimeType", "sizeBytes"],
    "properties": {
      "runId": { "type": "string" },
      "name": { "type": "string" },
      "mimeType": { "type": "string" },
      "sizeBytes": { "type": "integer" },
    },
  }))
}

pub(super) fn session_evidence() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["kind"],
    "properties": {
      "kind": { "type": "string", "enum": ["console", "network", "timeline", "state"] },
      "live": { "type": ["boolean", "null"] },
      "startedAt": { "type": ["string", "null"], "format": "date-time" },
      "total": { "type": "integer" },
      "truncated": { "type": "boolean" },
      "entries": { "type": "array", "items": {} },
      "items": { "type": "array", "items": {} },
      "pages": { "type": ["object", "null"] },
      "emulation": { "type": ["object", "null"] },
      "consoleCount": { "type": "integer" },
      "consoleErrorCount": { "type": "integer" },
      "networkCount": { "type": "integer" },
      "failedNetworkCount": { "type": "integer" },
    },
  }))
}

pub(super) fn session_command_result() -> Arc<JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["ok", "command"],
    "properties": {
      "ok": { "type": "boolean" },
      "command": { "type": "string" },
      "pages": { "type": ["object", "null"] },
      "emulation": { "type": ["object", "null"] },
    },
  }))
}
