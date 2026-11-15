//! SAML 2.0 single sign-on against an identity provider of `saml-rs`'s
//! own, signing with a key the test holds: a sign-in made just in time,
//! group roles, required SSO and SCIM beside it, and the response refused
//! when replayed, when a forged assertion is wrapped around the signed one,
//! when another key signed it, when it names another audience or recipient
//! or is out of time, and when the organization never allowed the person
//! in. A sign-in against a real identity provider in a container is in the
//! web app's end-to-end specs.
#![cfg(test)]

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use common::TestApp;
use ferricheck_server::saml::SpKey;
use http_body_util::BodyExt as _;
use saml_rs::{
  Attribute, AttributeValue, Attributes, AuthnRequest, BrowserInput, CertificatePem, Credentials, EntityId, IdpConfig,
  IdpValidationPolicy, MetadataTrustPolicy, NameId, PrivateKeyPem, ReplayPolicy, RespondSso, Saml,
  SamlValidationContext, SpDescriptor, SsoEndpoint, Subject,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;

const IDP: &str = "https://idp.example.com/metadata";

/// The identity provider's signing key, and another no metadata names.
fn keys() -> &'static (SpKey, SpKey) {
  static KEYS: std::sync::OnceLock<(SpKey, SpKey)> = std::sync::OnceLock::new();
  KEYS.get_or_init(|| (SpKey::generate(IDP).unwrap(), SpKey::generate(IDP).unwrap()))
}

fn idp(key: &SpKey) -> Saml<saml_rs::Idp> {
  Saml::idp(
    IdpConfig::builder(EntityId::try_new(IDP).unwrap())
      .sso_endpoint(SsoEndpoint::redirect("https://idp.example.com/sso").unwrap())
      .credentials(Credentials {
        signing_key: Some(PrivateKeyPem::new(&key.private_key)),
        signing_certificate: Some(CertificatePem::new(&key.certificate)),
        ..Credentials::default()
      })
      .validation(IdpValidationPolicy::recommended())
      .build()
      .unwrap(),
  )
  .unwrap()
}

async fn send(
  app: &TestApp,
  method: Method,
  path: &str,
  cookies: &[&str],
  form: Option<String>,
) -> (StatusCode, HeaderMap, String) {
  let mut request = Request::builder().method(method).uri(path);
  if !cookies.is_empty() {
    request = request.header(header::COOKIE, cookies.join("; "));
  }
  let request = match form {
    Some(form) => request
      .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
      .header(header::ORIGIN, "https://idp.example.com")
      .body(Body::from(form)),
    None => request.body(Body::empty()),
  }
  .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let (status, headers) = (response.status(), response.headers().clone());
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

fn cookie_of(headers: &HeaderMap, name: &str) -> Option<String> {
  headers
    .get_all(header::SET_COOKIE)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .map(|value| value.split(';').next().unwrap_or_default().to_owned())
    .find(|pair| pair.starts_with(&format!("{name}=")) && pair.len() > name.len() + 1)
}

fn location(headers: &HeaderMap) -> String {
  headers
    .get(header::LOCATION)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .to_owned()
}

/// A sign-in started through ferricheck: its browser cookie and the
/// identity provider's view of the `AuthnRequest`.
struct Started {
  browser: String,
  query: String,
  relay: String,
}

async fn start(app: &TestApp, org: &str) -> Started {
  let (status, headers, body) = send(
    app,
    Method::GET,
    &format!("/api/v1/auth/sso/{org}/start?redirect=/acme"),
    &[],
    None,
  )
  .await;
  assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
  let to = url::Url::parse(&location(&headers)).unwrap();
  assert!(to.as_str().starts_with("https://idp.example.com/sso?"), "{to}");
  let relay = to
    .query_pairs()
    .find(|(name, _)| name == "RelayState")
    .map(|(_, value)| value.into_owned())
    .unwrap();
  Started {
    browser: cookie_of(&headers, "fc_sso").unwrap(),
    query: to.query().unwrap().to_owned(),
    relay,
  }
}

/// The identity provider's signed answer to `started`, for `email`.
fn answer(app_sp: &SpDescriptor, provider: &Saml<saml_rs::Idp>, started: &Started, email: &str) -> String {
  let request = provider
    .receive_sso(
      app_sp,
      BrowserInput::<AuthnRequest>::redirect(started.query.clone()),
      SamlValidationContext::new(std::time::SystemTime::now(), ReplayPolicy::DisabledForCompatibility),
    )
    .unwrap();
  let attributes = Attributes::new(vec![
    Attribute::new("email", None, vec![AttributeValue::new(email)]),
    Attribute::new("displayName", None, vec![AttributeValue::new("Salama Ashoush")]),
    Attribute::new("groups", None, vec![AttributeValue::new("sre")]),
  ]);
  let response = provider
    .respond_sso(
      app_sp,
      &request,
      Subject::new(NameId::new(format!("persistent-{email}"), None), Vec::new()),
      RespondSso::post().attributes(attributes),
    )
    .unwrap();
  let form = response.post_form().unwrap();
  form
    .fields()
    .iter()
    .find(|field| field.name() == "SAMLResponse")
    .unwrap()
    .value()
    .to_owned()
}

/// Posts `response` to the ACS as the provider would, then finishes in
/// the browser that started; where the browser lands, and its session.
async fn post_back(app: &TestApp, org: &str, started: &Started, response: &str) -> (String, Option<String>) {
  let form = url::form_urlencoded::Serializer::new(String::new())
    .append_pair("SAMLResponse", response)
    .append_pair("RelayState", &started.relay)
    .finish();
  let (status, headers, body) = send(
    app,
    Method::POST,
    &format!("/api/v1/auth/saml/{org}/acs"),
    &[],
    Some(form),
  )
  .await;
  assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
  let next = location(&headers);
  if next.contains("/login?error=") {
    return (next, None);
  }
  let path = url::Url::parse(&next).unwrap();
  let (status, headers, _) = send(
    app,
    Method::GET,
    &format!("{}?{}", path.path(), path.query().unwrap()),
    &[&started.browser],
    None,
  )
  .await;
  assert_eq!(status, StatusCode::SEE_OTHER);
  (location(&headers), cookie_of(&headers, "fc_session"))
}

fn refused(landed: &str) -> String {
  assert!(landed.contains("/login?error="), "expected a refusal, went to {landed}");
  url::Url::parse(landed)
    .unwrap()
    .query_pairs()
    .find(|(name, _)| name == "error")
    .map(|(_, value)| value.into_owned())
    .unwrap()
}

/// Wraps a forged assertion naming `attacker` ahead of the signed one, the
/// response's own signature left as it was.
fn wrapped(response: &str, attacker: &str) -> String {
  let xml = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(response).unwrap()).unwrap();
  let at = xml.find("<saml:Assertion").expect("an assertion");
  let forged = format!(
    "<saml:Assertion xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"_forged\" Version=\"2.0\" \
     IssueInstant=\"2026-11-15T00:00:00Z\"><saml:Issuer>{IDP}</saml:Issuer><saml:Subject><saml:NameID>{attacker}</saml:NameID>\
     </saml:Subject><saml:AttributeStatement><saml:Attribute Name=\"email\"><saml:AttributeValue>{attacker}\
     </saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>"
  );
  let mut forged_xml = xml.clone();
  forged_xml.insert_str(at, &forged);
  base64::engine::general_purpose::STANDARD.encode(forged_xml)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn saml_signs_people_in_and_refuses_what_it_must(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query(
    "INSERT INTO org_domains (org_id, domain, token, verified_at)
     SELECT id, 'acme.example', 't', now() FROM organizations WHERE slug = $1",
  )
  .bind(&org)
  .execute(&pool)
  .await
  .unwrap();
  let provider = idp(&keys().0);
  let metadata = provider.metadata_xml().to_owned();

  let refused_metadata = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/sso"),
      Some(&cookie),
      Some(json!({ "protocol": "saml", "samlMetadataXml": "<not-metadata/>", "enabled": true })),
    )
    .await;
  assert_eq!(
    refused_metadata.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    refused_metadata.body
  );
  assert_eq!(refused_metadata.body["error"]["field"], "samlMetadataXml");

  let saved = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/sso"),
      Some(&cookie),
      Some(
        json!({ "protocol": "saml", "samlMetadataXml": metadata, "enabled": true, "jit": true,
                   "defaultRole": "viewer", "samlEmailAttribute": "email", "samlNameAttribute": "displayName" }),
      ),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(saved.body["connection"]["protocol"], "saml");
  assert_eq!(saved.body["connection"]["issuer"], IDP);
  let entity = saved.body["saml"]["entityId"].as_str().unwrap().to_owned();
  assert!(
    entity.ends_with(&format!("/api/v1/auth/saml/{org}/metadata")),
    "{entity}"
  );
  assert!(
    saved.body["saml"]["acsUrl"]
      .as_str()
      .unwrap()
      .ends_with(&format!("/api/v1/auth/saml/{org}/acs"))
  );

  let (status, headers, sp_metadata) = send(
    &app,
    Method::GET,
    &format!("/api/v1/auth/saml/{org}/metadata"),
    &[],
    None,
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers[header::CONTENT_TYPE], "application/samlmetadata+xml");
  assert!(sp_metadata.contains(&entity), "{sp_metadata}");
  let sp = SpDescriptor::from_metadata_xml_for(
    EntityId::try_new(&entity).unwrap(),
    &sp_metadata,
    MetadataTrustPolicy::UnsignedForCompatibility,
  )
  .unwrap();

  // Just in time: an account and a membership in the default role.
  let started = start(&app, &org).await;
  let response = answer(&sp, &provider, &started, "dana@acme.example");
  let (landed, session) = post_back(&app, &org, &started, &response).await;
  assert!(landed.ends_with("/acme"), "{landed}");
  let session = session.expect("signed in");
  let me: Value = app.get("/api/v1/me", &session).await.body;
  assert_eq!(me["user"]["email"], "dana@acme.example", "{me}");
  assert_eq!(me["user"]["name"], "Salama Ashoush");
  let (role,): (String,) = sqlx::query_as(
    "SELECT m.role FROM memberships m JOIN users u ON u.id = m.user_id WHERE u.email = 'dana@acme.example'",
  )
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(role, "viewer");

  // The groups attribute decides the role once a group is mapped.
  let mapped = app
    .post(
      &format!("/api/v1/orgs/{org}/group-roles"),
      &cookie,
      json!({ "groupName": "sre", "role": "member" }),
    )
    .await;
  assert_eq!(mapped.status, StatusCode::CREATED, "{}", mapped.body);
  let mapped_in = start(&app, &org).await;
  let response = answer(&sp, &provider, &mapped_in, "dana@acme.example");
  assert!(post_back(&app, &org, &mapped_in, &response).await.1.is_some());
  let (role,): (String,) = sqlx::query_as(
    "SELECT m.role FROM memberships m JOIN users u ON u.id = m.user_id WHERE u.email = 'dana@acme.example'",
  )
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(role, "member");

  // Required SSO closes passwords to the domain, whatever the protocol.
  let lee = app
    .request(
      Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "Salama", "email": "lee@acme.example", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(lee.status, StatusCode::CREATED, "{}", lee.body);
  let required = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/sso"),
      Some(&cookie),
      Some(
        json!({ "protocol": "saml", "enabled": true, "jit": true, "requireSso": true, "defaultRole": "viewer",
                   "samlEmailAttribute": "email", "samlNameAttribute": "displayName" }),
      ),
    )
    .await;
  assert_eq!(required.status, StatusCode::OK, "{}", required.body);
  let password = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "lee@acme.example", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(password.status, StatusCode::FORBIDDEN, "{}", password.body);
  assert_eq!(password.body["error"]["code"], "sso_required");

  // SCIM provisions beside a SAML provider as beside OpenID Connect.
  let scim = app
    .post(
      &format!("/api/v1/orgs/{org}/scim-tokens"),
      &cookie,
      json!({ "name": "Okta" }),
    )
    .await;
  assert_eq!(scim.status, StatusCode::CREATED, "{}", scim.body);
  let bearer = format!("Bearer {}", scim.body["secret"].as_str().unwrap());
  let provisioned = app
    .request_with(
      Method::POST,
      "/scim/v2/Users",
      None,
      Some(json!({ "userName": "kim@acme.example", "name": { "formatted": "Salama" } })),
      &[("authorization", &bearer)],
    )
    .await;
  assert_eq!(provisioned.status, StatusCode::CREATED, "{}", provisioned.body);

  // The same response again, through the same sign-in or a new one.
  let again = post_back(&app, &org, &started, &response).await;
  assert!(refused(&again.0).contains("already used"), "{}", again.0);
  let fresh = start(&app, &org).await;
  let replayed = post_back(&app, &org, &fresh, &response).await;
  assert!(replayed.1.is_none());
  let why = refused(&replayed.0);
  assert!(why.contains("inResponseTo mismatch"), "{why}");

  // XML signature wrapping: a forged assertion beside the signed one.
  let fresh = start(&app, &org).await;
  let genuine = answer(&sp, &provider, &fresh, "dana@acme.example");
  let attack = post_back(&app, &org, &fresh, &wrapped(&genuine, "mallory@acme.example")).await;
  assert!(attack.1.is_none(), "a wrapped assertion signed someone in");
  let why = refused(&attack.0);
  assert!(why.contains("WRAPPING_ATTACK"), "{why}");
  let mallory: (i64,) = sqlx::query_as("SELECT count(*) FROM users WHERE email = 'mallory@acme.example'")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(mallory.0, 0);

  // Signed by a key the metadata does not name.
  let fresh = start(&app, &org).await;
  let forged = answer(&sp, &idp(&keys().1), &fresh, "dana@acme.example");
  let other = post_back(&app, &org, &fresh, &forged).await;
  assert!(other.1.is_none());
  let why = refused(&other.0);
  assert!(why.contains("signature verification failed"), "{why}");

  // An address outside the organization's verified domains.
  let fresh = start(&app, &org).await;
  let outside = answer(&sp, &provider, &fresh, "dana@elsewhere.example");
  let elsewhere = post_back(&app, &org, &fresh, &outside).await;
  assert!(elsewhere.1.is_none());
  assert!(refused(&elsewhere.0).contains("verified"));

  // Without just-in-time membership, nobody uninvited gets in.
  let off = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/sso"),
      Some(&cookie),
      Some(
        json!({ "protocol": "saml", "enabled": true, "jit": false, "requireSso": true, "samlEmailAttribute": "email" }),
      ),
    )
    .await;
  assert_eq!(off.status, StatusCode::OK, "{}", off.body);
  let fresh = start(&app, &org).await;
  let uninvited = answer(&sp, &provider, &fresh, "erin@acme.example");
  let landed = post_back(&app, &org, &fresh, &uninvited).await;
  assert!(landed.1.is_none());
  refused(&landed.0);

  let audited: Vec<(String,)> = sqlx::query_as("SELECT action FROM audit_log WHERE action LIKE 'sso.%'")
    .fetch_all(&pool)
    .await
    .unwrap();
  let actions: Vec<&str> = audited.iter().map(|(action,)| action.as_str()).collect();
  assert!(
    actions.contains(&"sso.signed_in") && actions.contains(&"sso.updated"),
    "{actions:?}"
  );
}

/// Verification itself, at a time of the test's choosing and against a
/// service provider that is not the one the response was made for.
#[test]
fn an_assertion_for_another_audience_or_recipient_or_out_of_time_is_refused() {
  use ferricheck_server::saml::{Idp, Mapping, SpPlace, finish, start};
  let public = url::Url::parse("https://ferricheck.example.com/").unwrap();
  let place = SpPlace::of(&public, "acme");
  let provider = idp(&keys().0);
  let read = Idp::read(provider.metadata_xml()).unwrap();
  let started = start(&place, &read, "relay-acme").unwrap();
  let sp = SpDescriptor::from_metadata_xml_for(
    EntityId::try_new(&place.entity_id).unwrap(),
    &place.metadata().unwrap(),
    MetadataTrustPolicy::UnsignedForCompatibility,
  )
  .unwrap();
  let response = answer(
    &sp,
    &provider,
    &Started {
      browser: String::new(),
      query: url::Url::parse(&started.url).unwrap().query().unwrap().to_owned(),
      relay: "relay-acme".to_owned(),
    },
    "dana@acme.example",
  );
  let mapping = Mapping {
    email: Some("email"),
    name: None,
    groups: "groups",
  };
  let verify = |place: &SpPlace, now: std::time::SystemTime| {
    finish(
      place,
      &read,
      (&started.request_id, "relay-acme"),
      &response,
      &mapping,
      now,
    )
    .map(|accepted| accepted.identity.email)
    .map_err(|error| error.to_string())
  };
  let now = std::time::SystemTime::now();
  assert_eq!(verify(&place, now).as_deref(), Ok("dana@acme.example"));

  let hour = std::time::Duration::from_secs(3600);
  let later = verify(&place, now + hour).unwrap_err();
  assert!(later.contains("time window"), "{later}");
  let earlier = verify(&place, now - hour).unwrap_err();
  assert!(earlier.contains("time window"), "{earlier}");

  let other = SpPlace::of(&public, "rival");
  let audience = SpPlace {
    entity_id: other.entity_id.clone(),
    ..place.clone()
  };
  let why = verify(&audience, now).unwrap_err();
  assert!(why.contains("audience restriction not satisfied"), "{why}");
  let recipient = SpPlace {
    acs_url: other.acs_url,
    ..place.clone()
  };
  let why = verify(&recipient, now).unwrap_err();
  assert!(why.contains("destination mismatch"), "{why}");
}
