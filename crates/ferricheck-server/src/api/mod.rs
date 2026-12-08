//! HTTP surface: the JSON API under `/api/v1`, the runner protocol under
//! `/runner/v1`, heartbeat pings, health and metrics.

pub mod admin;
pub mod agent_runs;
pub mod agents;
pub mod ai_provider;
pub mod alert_routes;
pub mod anthropic_key;
pub mod audit;
pub mod audit_destinations;
pub mod auth;
pub mod authorize;
pub mod batches;
pub mod billing;
pub mod blobs;
pub mod bot_auth;
pub mod browser_files;
pub mod browser_profiles;
pub mod change_events;
pub mod channels;
pub mod check_edits;
pub mod check_moves;
pub mod checks;
pub mod confirm;
pub mod data;
pub mod deliveries;
pub mod deploy;
pub mod deploy_alerts;
pub mod document;
pub mod editor;
pub mod encryption;
pub mod environments;
pub mod escalation;
pub mod events;
pub mod health;
pub mod idempotency;
pub mod inbound;
pub mod incidents;
pub mod install;
pub mod jobs;
pub mod keys;
pub mod lifecycle;
pub mod locations;
pub mod maintenance;
pub mod meta;
pub mod metrics;
pub mod mfa;
pub mod network;
pub mod oauth;
pub mod observability;
pub mod orgs;
pub mod owner;
pub mod paging;
pub mod paging_me;
pub mod passkeys;
pub mod ping;
pub mod postmortems;
pub mod projects;
pub mod reports;
pub mod respond;
pub mod roles;
pub mod runner;
pub mod runs;
pub mod schedules;
pub mod scim;
pub mod secret_stores;
pub mod sessions;
pub mod setup;
pub mod share_links;
pub mod signals;
pub mod slos;
pub mod sso;
pub mod stats;
pub mod status;
pub mod suite_listings;
pub mod suites;
pub mod trace_viewer;
pub mod trust_policies;
pub mod tunnels;
pub mod twilio;
pub mod types;
pub mod usage;
pub mod variables;
pub mod views;
pub mod visual;
pub mod wait;

use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, header};
use metrics_exporter_prometheus::PrometheusHandle;
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate as _};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa_axum::router::OpenApiRouter;

use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(
  info(title = "ferricheck", description = "Synthetic monitoring: checks, runs, incidents and alerts."),
  modifiers(&Security),
  // Referenced only from query parameters, which utoipa-axum does not
  // collect schemas from,
  // and the messages of the recording socket, which no JSON body carries.
  components(schemas(
    ferricheck_core::CheckKind,
    projects::ObjectKind,
    ferricheck_core::recording::RecorderCommand,
    ferricheck_core::recording::RecorderUpdate,
    sessions::SessionFilter,
    checks::CheckStatus,
    checks::CheckSort,
    crate::error::ErrorBody,
    crate::events::EventKind,
    crate::events::Event,
  )),
  tags(
    (name = "auth"), (name = "organizations"), (name = "projects"), (name = "checks"), (name = "runs"),
    (name = "incidents"), (name = "alerting"), (name = "reports"), (name = "maintenance"), (name = "variables"),
    (name = "browser-files"),
    (name = "environments"), (name = "locations"),
    (name = "api-keys"), (name = "agents"), (name = "status-pages"), (name = "agent"), (name = "sessions"), (name = "tunnels"), (name = "suites"), (name = "visual"), (name = "audit"),
    (name = "sso"), (name = "scim"), (name = "slos"), (name = "change-events"), (name = "bot-auth")
  )
)]
struct ApiDoc;

struct Security;

impl utoipa::Modify for Security {
  fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
    let components = openapi.components.get_or_insert_default();
    components.add_security_scheme(
      "api_key",
      SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
    );
    components.add_security_scheme(
      "session",
      SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(crate::auth::SESSION_COOKIE))),
    );
  }
}

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Every documented route.
#[must_use]
pub fn openapi_router() -> OpenApiRouter<AppState> {
  request_router(cfg!(feature = "cloud")).merge(socket_router())
}

/// The documented routes that stay open as long as their client: live
/// views, CDP sockets and MCP streams.
fn socket_router() -> OpenApiRouter<AppState> {
  sessions::sockets().merge(sessions::endpoints())
}

/// The documented routes that answer a request and are done, as opposed to
/// the sockets that stay open.
fn request_router(include_billing: bool) -> OpenApiRouter<AppState> {
  let router = OpenApiRouter::with_openapi(ApiDoc::openapi())
    .merge(meta::router())
    .merge(auth::router())
    .merge(mfa::router())
    .merge(passkeys::router())
    .merge(oauth::router())
    .merge(sso::router())
    .merge(trust_policies::router())
    .merge(scim::tokens_router())
    .merge(orgs::router())
    .merge(projects::router())
    .merge(setup::router())
    .merge(lifecycle::router())
    .merge(checks::router())
    .merge(slos::router())
    .merge(change_events::router())
    .merge(bot_auth::router())
    .merge(check_edits::router())
    .merge(check_moves::router())
    .merge(deploy::router())
    .merge(runs::router())
    .merge(batches::router())
    .merge(blobs::router())
    .merge(suites::router())
    .merge(suite_listings::router())
    .merge(visual::router())
    .merge(jobs::router())
    .merge(stats::router())
    .merge(usage::router())
    .merge(reports::router())
    .merge(incidents::router())
    .merge(postmortems::router())
    .merge(channels::router())
    .merge(deliveries::router())
    .merge(paging::router())
    .merge(paging_me::router())
    .merge(respond::router())
    .merge(inbound::router())
    .merge(twilio::router())
    .merge(schedules::router())
    .merge(alert_routes::router())
    .merge(escalation::router())
    .merge(maintenance::router())
    .merge(browser_files::router())
    .merge(browser_profiles::router())
    .merge(variables::router())
    .merge(views::router())
    .merge(encryption::router())
    .merge(secret_stores::router())
    .merge(environments::router())
    .merge(locations::router())
    .merge(signals::router())
    .merge(metrics::router())
    .merge(observability::router())
    .merge(ai_provider::router())
    .merge(anthropic_key::router())
    .merge(keys::router())
    .merge(roles::router())
    .merge(network::router())
    .merge(agents::router())
    .merge(status::router())
    .merge(agent_runs::router())
    .merge(sessions::router())
    .merge(share_links::router())
    .merge(tunnels::router())
    .merge(editor::router())
    .merge(audit::router())
    .merge(audit_destinations::router())
    .merge(data::router())
    .merge(admin::router());
  #[cfg(feature = "cloud")]
  let router = if include_billing {
    router.merge(billing::router())
  } else {
    router
  };
  #[cfg(not(feature = "cloud"))]
  let _ = include_billing;
  router
}

/// The `OpenAPI` document, for `ferricheck-server openapi` and the web client's types.
#[must_use]
pub fn openapi() -> utoipa::openapi::OpenApi {
  let mut doc = openapi_router().into_openapi();
  finish(&mut doc);
  doc
}

fn finish(doc: &mut utoipa::openapi::OpenApi) {
  document::finish(doc);
  idempotency::document(doc);
}

/// What a file a run or a job produced is served with: the job's code chose
/// its bytes and could have chosen HTML, so a browser opening it renders it
/// in an origin of its own with no script, never as the app's.
pub(crate) const UNTRUSTED_CONTENT: &str =
  "sandbox; default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'";

pub fn router(state: AppState, metrics: Option<PrometheusHandle>) -> Router {
  let https = state.config.public_url.scheme() == "https";
  let include_billing = cfg!(feature = "cloud") && (state.config.plans_active() || state.billing.configured());
  let (api, mut doc) = request_router(include_billing).split_for_parts();
  let (sockets, socket_doc) = socket_router().split_for_parts();
  doc.merge(socket_doc);
  finish(&mut doc);
  // A route layer runs after routing, so the guard sees which route matched.
  let api = api
    .route_layer(axum::middleware::from_fn_with_state(state.clone(), idempotency::guard))
    // The reference lives in the docs now, rendered from this document.
    .route(
      "/api/docs",
      axum::routing::get(|| std::future::ready(axum::response::Redirect::permanent("/docs/api"))),
    )
    .route(
      "/api/openapi.json",
      axum::routing::get(move || std::future::ready(axum::Json(doc.clone()))),
    )
    .layer(DefaultBodyLimit::max(1024 * 1024))
    .layer(axum::middleware::from_fn(crate::limiter::headers))
    .layer(axum::middleware::from_fn(crate::auth::warnings));
  // The MCP endpoint forwards to the JSON API in-process.
  let mcp = crate::mcp::service(
    api.clone().with_state(state.clone()),
    state.config.public_url.as_str(),
    &state.shutdown,
  );

  // Bounded, compressed request/response routes. The runner's long-poll
  // stays under the timeout by design (it waits at most 25 seconds).
  let bounded = Router::new()
    .merge(api)
    .merge(scim::router().layer(DefaultBodyLimit::max(1024 * 1024)))
    .merge(authorize::router())
    .merge(runner::router())
    .merge(ping::router())
    .merge(install::router())
    .merge(schedules::calendar_router())
    .merge(trace_viewer::router())
    .merge(health::router(&state.config, metrics))
    .merge(crate::issuer::router())
    .merge(bot_auth::public_router())
    .layer(
      ServiceBuilder::new()
        // Video and archives are already compressed, and a byte range of a
        // compressed body is not the range that was asked for.
        .layer(
          CompressionLayer::new().compress_when(
            DefaultPredicate::new()
              .and(NotForContentType::const_new("video/"))
              .and(NotForContentType::const_new("application/zip"))
              .and(NotForContentType::const_new("application/gzip")),
          ),
        )
        .layer(TimeoutLayer::with_status_code(
          axum::http::StatusCode::REQUEST_TIMEOUT,
          Duration::from_secs(60),
        )),
    );

  let mcp = Router::new()
    .nest_service("/mcp", mcp)
    .route_layer(axum::middleware::from_fn_with_state(
      state.clone(),
      authorize::protect_mcp,
    ))
    .route_layer(axum::middleware::from_fn_with_state(
      state.clone(),
      crate::auth::resolve_client,
    ));

  // Artifacts stream in for as long as a large file takes on a slow link,
  // and arrive compressed already.
  let uploads = runner::uploads().layer(TimeoutLayer::with_status_code(
    axum::http::StatusCode::REQUEST_TIMEOUT,
    Duration::from_mins(30),
  ));

  let agent = state.clone();
  // Server-sent events, sockets and MCP's streams live as long as the
  // client stays, and must not sit in a compressor's buffer.
  let app = Router::new()
    .merge(bounded)
    .merge(uploads)
    .merge(events::router())
    .merge(sockets)
    .merge(sessions::streams())
    .merge(tunnels::sockets())
    .merge(mcp)
    .route_layer(axum::middleware::from_fn(health::observe))
    .with_state(state);
  // The first router built is the one the agent calls; a test building
  // another over the same state keeps the first's routes, which are alike.
  // The state refers to them weakly, so the router itself keeps them.
  let own = std::sync::Arc::new(app.clone());
  let _ = agent.app.set(std::sync::Arc::downgrade(&own));
  let app = app.layer(axum::Extension(own));
  secured(layered(app), https)
}

/// What `ferricheck-server gateway` serves: a session's live view, its CDP and MCP
/// endpoints, the runner's session socket and the relays between the
/// processes holding sessions, with liveness and readiness. The handlers
/// are the API's own, so a request is authenticated and held to the
/// session's lifetime exactly as the API would.
pub fn gateway_router(state: AppState) -> Router {
  let https = state.config.public_url.scheme() == "https";
  let (sockets, _) = socket_router().split_for_parts();
  let app = Router::new()
    .merge(sockets)
    .merge(sessions::streams())
    .merge(health::router(&state.config, None))
    .route_layer(axum::middleware::from_fn(health::observe))
    .with_state(state);
  secured(layered(app), https)
}

/// The layers every response passes through, the API's and the gateway's.
fn layered(app: Router) -> Router {
  app.layer(
    ServiceBuilder::new()
      .layer(SetSensitiveRequestHeadersLayer::new([
        header::AUTHORIZATION,
        header::COOKIE,
      ]))
      .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
      .layer(
        TraceLayer::new_for_http().make_span_with(|request: &axum::http::Request<_>| {
          let id = request
            .headers()
            .get(REQUEST_ID)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
          let path = logged_path(request.uri().path());
          tracing::info_span!("http", method = %request.method(), path = %path, request_id = %id)
        }),
      )
      .layer(PropagateRequestIdLayer::new(REQUEST_ID))
      .layer(CatchPanicLayer::new()),
  )
}

/// Routes whose path segment after the prefix is a bearer credential.
/// Invitations and resets keep theirs in the query, which is never logged;
/// these links name theirs in the path.
const TOKEN_PATHS: [&str; 4] = [
  "/api/v1/respond/",
  "/api/v1/public/subscriptions/",
  "/ping/",
  "/api/v1/calendar/",
];

/// The path as the request log records it, with any token in it withheld.
fn logged_path(path: &str) -> std::borrow::Cow<'_, str> {
  for prefix in TOKEN_PATHS {
    if let Some(rest) = path.strip_prefix(prefix) {
      let tail = rest.find('/').map_or("", |at| &rest[at..]);
      return format!("{prefix}(withheld){tail}").into();
    }
  }
  path.into()
}

/// Headers every response carries unless it set its own (a status page's
/// logo, an artifact): no sniffing, no framing by other origins (the web
/// app frames the trace viewer from its own), and, behind HTTPS, HSTS.
fn secured(app: Router, https: bool) -> Router {
  let app = app
    .layer(SetResponseHeaderLayer::if_not_present(
      header::X_CONTENT_TYPE_OPTIONS,
      header::HeaderValue::from_static("nosniff"),
    ))
    .layer(SetResponseHeaderLayer::if_not_present(
      header::X_FRAME_OPTIONS,
      header::HeaderValue::from_static("SAMEORIGIN"),
    ))
    .layer(SetResponseHeaderLayer::if_not_present(
      header::REFERRER_POLICY,
      header::HeaderValue::from_static("strict-origin-when-cross-origin"),
    ));
  if https {
    app.layer(SetResponseHeaderLayer::if_not_present(
      header::STRICT_TRANSPORT_SECURITY,
      header::HeaderValue::from_static("max-age=31536000"),
    ))
  } else {
    app
  }
}

#[cfg(test)]
mod tests {
  #[test]
  fn the_request_log_withholds_tokens_in_paths() {
    assert_eq!(
      super::logged_path("/api/v1/respond/fcp_secret"),
      "/api/v1/respond/(withheld)"
    );
    assert_eq!(
      super::logged_path("/api/v1/public/subscriptions/fcsub_secret/confirm"),
      "/api/v1/public/subscriptions/(withheld)/confirm"
    );
    assert_eq!(super::logged_path("/ping/fchb_secret"), "/ping/(withheld)");
    assert_eq!(
      super::logged_path("/api/v1/calendar/fccal_secret.ics"),
      "/api/v1/calendar/(withheld)"
    );
    assert_eq!(
      super::logged_path("/api/v1/orgs/acme/incidents"),
      "/api/v1/orgs/acme/incidents"
    );
  }

  /// Every `$ref` resolves: a schema used only in a query parameter is not
  /// collected automatically, and the web client's type generator rejects
  /// a dangling reference.
  #[test]
  fn operation_ids_are_unique() {
    let doc = serde_json::to_value(super::openapi()).unwrap();
    let mut seen = std::collections::HashSet::new();
    for item in doc["paths"].as_object().unwrap().values() {
      for operation in item.as_object().unwrap().values() {
        if let Some(id) = operation["operationId"].as_str() {
          assert!(seen.insert(id.to_owned()), "operation id {id} is used twice");
        }
      }
    }
  }

  #[test]
  fn every_operation_declares_its_errors_and_events_name_their_kind() {
    let doc = serde_json::to_value(super::openapi()).unwrap();
    for (path, item) in doc["paths"].as_object().unwrap() {
      for (method, operation) in item.as_object().unwrap() {
        let responses = &operation["responses"];
        for code in ["400", "429", "500"] {
          assert_eq!(
            responses[code]["content"]["application/json"]["schema"]["$ref"], "#/components/schemas/ErrorBody",
            "{method} {path} answers {code} with no error body"
          );
        }
        if path.contains('{') {
          assert!(responses["404"].is_object(), "{method} {path} declares no 404");
        }
        if method != "get" {
          assert!(responses["422"].is_object(), "{method} {path} declares no 422");
        }
      }
    }
    assert_eq!(
      doc["components"]["schemas"]["Event"]["properties"]["type"]["$ref"],
      "#/components/schemas/EventKind"
    );
  }

  /// A list answers in one envelope, its items and the cursor to the rest,
  /// so a client reads every list alike and a list can grow pages later
  /// without changing shape.
  #[test]
  fn no_operation_answers_a_bare_array() {
    let doc = serde_json::to_value(super::openapi()).unwrap();
    let mut bare = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
      for (method, operation) in item.as_object().unwrap() {
        for (code, response) in operation["responses"].as_object().into_iter().flatten() {
          if response["content"]["application/json"]["schema"]["type"] == "array" {
            bare.push(format!("{method} {path} {code}"));
          }
        }
      }
    }
    assert!(bare.is_empty(), "answer a Page instead:\n{}", bare.join("\n"));
  }

  #[test]
  fn openapi_has_no_dangling_refs() {
    let doc = serde_json::to_value(super::openapi()).unwrap();
    let text = doc.to_string();
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    for (at, _) in text.match_indices("#/components/schemas/") {
      let name: String = text[at + 21..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
      assert!(schemas.contains_key(&name), "dangling $ref to {name}");
    }
  }
}
