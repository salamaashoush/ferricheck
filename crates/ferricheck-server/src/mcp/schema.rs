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
    found.insert(next, schema);
  }
  found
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
