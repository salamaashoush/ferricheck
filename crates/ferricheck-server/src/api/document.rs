//! What the published `OpenAPI` document says beyond each handler's own
//! declaration: unique operation ids, a title and a description from the
//! doc comment, the scope an API key needs from the route table, and which
//! routes are the web app's own rather than the API's.

use axum::http::Method;
use utoipa::openapi::extensions::Extensions;
use utoipa::openapi::path::Operation;
use utoipa::openapi::security::SecurityRequirement;

use crate::scopes::{Need, Scope};

/// Marks an operation the docs leave out: no API key can call it, or it
/// belongs to another product's surface (a provider's webhook, a link in an
/// email). It stays in the document because the web app's types come from it.
pub const INTERNAL: &str = "x-ferricheck-internal";

/// Paths only the web app, an email link or another service calls.
const INTERNAL_PREFIXES: &[&str] = &[
  "/api/v1/admin/",
  "/api/v1/auth/",
  "/api/v1/billing/",
  "/api/v1/editor/",
  "/api/v1/inbound/",
  "/api/v1/invitations/",
  "/api/v1/me",
  "/api/v1/oauth/",
  "/api/v1/public/domains/",
  "/api/v1/public/subscriptions/",
  "/api/v1/respond/",
];

/// Paths answered without credentials of any kind.
const PUBLIC_PREFIXES: &[&str] = &["/api/v1/public/", "/api/v1/auth/oidc/token"];

/// Whether the docs leave `path` out, as the web app's own.
#[must_use]
pub fn internal(method: &Method, path: &str) -> bool {
  if path == "/api/v1/auth/oidc/token" {
    return false;
  }
  let browser_only = path.starts_with("/api/v1/orgs/{org}/billing/")
    || (*method == Method::PUT && path == "/api/v1/orgs/{org}/projects/{project}/visit")
    || path == "/api/v1/orgs/{org}/projects/{project}/setup/dismissal";
  browser_only || INTERNAL_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
}

/// Everything the published document adds to what the handlers declare.
pub fn finish(doc: &mut utoipa::openapi::OpenApi) {
  for (path, item) in &mut doc.paths.paths {
    let operations = [
      (Method::GET, &mut item.get),
      (Method::POST, &mut item.post),
      (Method::PUT, &mut item.put),
      (Method::PATCH, &mut item.patch),
      (Method::DELETE, &mut item.delete),
      (Method::HEAD, &mut item.head),
      (Method::OPTIONS, &mut item.options),
      (Method::TRACE, &mut item.trace),
    ];
    for (method, operation) in operations {
      let Some(operation) = operation.as_mut() else {
        continue;
      };
      name(operation);
      describe(operation);
      errors(&method, path, operation);
      if internal(&method, path) {
        operation
          .extensions
          .get_or_insert_with(Extensions::default)
          .insert(INTERNAL.to_owned(), serde_json::Value::Bool(true));
      } else {
        operation.security = Some(security(&method, path));
      }
    }
  }
}

/// The error answers an operation can give, each with the error body
/// (`ErrorBody`): every operation can be refused its credentials, its
/// permission or its rate, or fail; one naming something by path can find
/// nothing there; one that takes input can refuse it; one that changes
/// something can conflict with what is there.
fn errors(method: &Method, path: &str, operation: &mut Operation) {
  let public = PUBLIC_PREFIXES.iter().any(|prefix| path.starts_with(prefix));
  let changes = matches!(*method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE);
  let codes = [
    (
      "400",
      "The request is malformed: its query or body could not be read.",
      true,
    ),
    ("401", "No credentials, or credentials that are not valid.", !public),
    ("403", "The credentials may not do this.", !public),
    (
      "404",
      "Nothing is there, or the caller does not reach it.",
      path.contains('{'),
    ),
    ("409", "The change conflicts with the resource as it is now.", changes),
    (
      "422",
      "The input is not valid; `field` names the part at fault.",
      changes,
    ),
    ("429", "Too many requests; `Retry-After` says when to try again.", true),
    ("500", "The server failed.", true),
  ];
  for (code, description, applies) in codes {
    if !applies {
      continue;
    }
    let body = || {
      utoipa::openapi::ContentBuilder::new()
        .schema(Some(utoipa::openapi::Ref::from_schema_name("ErrorBody")))
        .build()
    };
    let response = operation.responses.responses.entry(code.to_owned()).or_insert_with(|| {
      utoipa::openapi::ResponseBuilder::new()
        .description(description)
        .build()
        .into()
    });
    // A handler that declares the status itself says when, not what.
    if let utoipa::openapi::RefOr::T(response) = response
      && response.content.is_empty()
    {
      response.content.insert("application/json".to_owned(), body().into());
    }
  }
}

/// Handlers share short names across modules (`list`, `create`), and utoipa
/// uses the function name as the operation id. Prefixing the tag makes each
/// unique (`incidents_list`), which client generators depend on.
fn name(operation: &mut Operation) {
  let tag = operation
    .tags
    .as_ref()
    .and_then(|tags| tags.first())
    .cloned()
    .unwrap_or_default()
    .replace('-', "_");
  if let Some(id) = &operation.operation_id
    && !tag.is_empty()
  {
    operation.operation_id = Some(format!("{tag}_{id}"));
  }
}

/// The doc comment's first paragraph is the operation's title ("Create a
/// check."), the rest its description. Comments are wrapped at 80 columns,
/// which is not where a reader's lines break, so lines within a paragraph
/// are joined.
fn describe(operation: &mut Operation) {
  if let Some(summary) = &mut operation.summary {
    *summary = summary.trim().trim_end_matches('.').to_owned();
  }
  if let Some(description) = &mut operation.description {
    let paragraphs: Vec<String> = description
      .split("\n\n")
      .map(|paragraph| paragraph.split('\n').map(str::trim).collect::<Vec<_>>().join(" "))
      .filter(|paragraph| !paragraph.is_empty())
      .collect();
    *description = paragraphs.join("\n\n");
    if description.is_empty() {
      operation.description = None;
    }
  }
}

/// What a caller presents: an API key holding the route's scope, or a
/// signed-in person's session; nothing on a public route.
fn security(method: &Method, path: &str) -> Vec<SecurityRequirement> {
  if PUBLIC_PREFIXES.iter().any(|prefix| path.starts_with(prefix)) {
    return vec![SecurityRequirement::default()];
  }
  let scopes: Vec<&str> = if path.starts_with("/api/v1/orgs/{org}") {
    match crate::scopes::for_route(method, path).unwrap_or(Need::Scope(Scope::Admin)) {
      Need::Nothing => Vec::new(),
      Need::Scope(scope) => vec![scope.as_str()],
    }
  } else {
    Vec::new()
  };
  vec![
    SecurityRequirement::new("api_key", scopes),
    SecurityRequirement::new::<&str, [&str; 0], &str>("session", []),
  ]
}

#[cfg(test)]
mod tests {
  use serde_json::Value;

  use super::INTERNAL;

  fn operations() -> Vec<(String, String, Value)> {
    let doc = serde_json::to_value(crate::api::openapi()).unwrap();
    let mut all = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
      for (method, operation) in item.as_object().unwrap() {
        all.push((method.to_uppercase(), path.clone(), operation.clone()));
      }
    }
    all
  }

  /// The docs title every operation's page and sidebar entry with its
  /// summary, so a handler without a doc comment publishes a blank page.
  #[test]
  fn every_operation_has_a_short_title() {
    for (method, path, operation) in operations() {
      let title = operation["summary"].as_str().unwrap_or_default();
      assert!(
        !title.is_empty(),
        "{method} {path} has no title: start its doc comment with one"
      );
      assert!(
        title.len() <= 60 && !title.contains('\n') && !title.ends_with('.'),
        "{method} {path}: \"{title}\" is not a title; put a short one first, then a blank line"
      );
    }
  }

  /// Every operation the docs publish says what it needs; an API route an
  /// API key calls says which scope.
  #[test]
  fn every_published_operation_names_what_it_needs() {
    for (method, path, operation) in operations() {
      if operation[INTERNAL] == Value::Bool(true) {
        assert!(operation.get("security").is_none(), "{method} {path}");
        continue;
      }
      let security = operation["security"]
        .as_array()
        .unwrap_or_else(|| panic!("{method} {path} has no security"));
      if path.starts_with("/api/v1/orgs/{org}") {
        let scopes = security[0]["api_key"].as_array().unwrap();
        assert!(
          scopes.len() == 1 || (method == "GET" && path == "/api/v1/orgs/{org}"),
          "{method} {path} names no scope"
        );
      }
    }
  }

  #[test]
  fn the_web_apps_own_routes_are_marked() {
    let marked = |method: &str, path: &str| {
      operations()
        .into_iter()
        .find(|(m, p, _)| m == method && p == path)
        .map(|(_, _, operation)| operation[INTERNAL] == Value::Bool(true))
        .unwrap()
    };
    assert!(marked("POST", "/api/v1/auth/login"));
    assert!(marked("GET", "/api/v1/me"));
    assert!(marked("PUT", "/api/v1/orgs/{org}/projects/{project}/visit"));
    assert!(
      !marked("POST", "/api/v1/auth/oidc/token"),
      "CI exchanges its token here"
    );
    assert!(!marked("POST", "/api/v1/orgs/{org}/projects/{project}/checks"));
    assert!(!marked("GET", "/api/v1/public/status/{slug}"));
  }
}
