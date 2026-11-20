#![cfg(test)]

//! Passkeys against a software authenticator: registering one, signing in
//! with it without an address, answering a password sign-in's challenge
//! with it, an organization's two-factor policy met by it, single sign-on
//! still enforced, and the last factor kept where it is required.

mod common;

use axum::http::{HeaderMap, Method, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{ORIGIN, TestApp};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use rand::RngExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

/// A platform authenticator in software: one P-256 key per credential,
/// discoverable, verifying its user unless told not to.
struct Authenticator {
  keys: Vec<(Vec<u8>, SigningKey, Vec<u8>)>,
  counter: u32,
  verifies_user: bool,
}

/// CBOR, as much of it as an attestation needs.
enum Cbor {
  Int(i64),
  Bytes(Vec<u8>),
  Text(&'static str),
  Map(Vec<(Cbor, Cbor)>),
}

impl Cbor {
  fn head(out: &mut Vec<u8>, major: u8, value: u64) {
    let major = major << 5;
    match value {
      0..=23 => out.push(major | u8::try_from(value).unwrap()),
      24..=0xff => out.extend([major | 0x18, u8::try_from(value).unwrap()]),
      0x100..=0xffff => {
        out.push(major | 0x19);
        out.extend(u16::try_from(value).unwrap().to_be_bytes());
      },
      _ => {
        out.push(major | 0x1a);
        out.extend(u32::try_from(value).unwrap().to_be_bytes());
      },
    }
  }

  fn encode(&self, out: &mut Vec<u8>) {
    match self {
      Self::Int(value) if *value >= 0 => Self::head(out, 0, value.unsigned_abs()),
      Self::Int(value) => Self::head(out, 1, value.unsigned_abs() - 1),
      Self::Bytes(bytes) => {
        Self::head(out, 2, bytes.len() as u64);
        out.extend(bytes);
      },
      Self::Text(text) => {
        Self::head(out, 3, text.len() as u64);
        out.extend(text.as_bytes());
      },
      Self::Map(entries) => {
        Self::head(out, 5, entries.len() as u64);
        for (key, value) in entries {
          key.encode(out);
          value.encode(out);
        }
      },
    }
  }

  fn bytes(&self) -> Vec<u8> {
    let mut out = Vec::new();
    self.encode(&mut out);
    out
  }
}

fn b64(bytes: &[u8]) -> String {
  URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
  URL_SAFE_NO_PAD.decode(text).unwrap()
}

/// The options themselves, wrapped in `publicKey` or not.
fn public_key(options: &Value) -> &Value {
  options.get("publicKey").unwrap_or(options)
}

impl Authenticator {
  fn new() -> Self {
    Self {
      keys: Vec::new(),
      counter: 0,
      verifies_user: true,
    }
  }

  fn flags(&self, attested: bool) -> u8 {
    let user = if self.verifies_user { 0x01 | 0x04 } else { 0x01 };
    if attested { user | 0x40 } else { user }
  }

  fn client_data(kind: &str, challenge: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({ "type": kind, "challenge": challenge, "origin": ORIGIN, "crossOrigin": false }))
      .unwrap()
  }

  /// What `navigator.credentials.create` answers, as its `toJSON()`.
  fn create(&mut self, options: &Value) -> Value {
    let options = public_key(options);
    let rp_id = options["rp"]["id"].as_str().unwrap();
    let user_handle = unb64(options["user"]["id"].as_str().unwrap());
    let key = loop {
      let bytes: [u8; 32] = rand::rng().random();
      if let Ok(key) = SigningKey::from_slice(&bytes) {
        break key;
      }
    };
    let credential_id: Vec<u8> = (0..32).map(|_| rand::rng().random::<u8>()).collect();
    let point = key.verifying_key().to_sec1_point(false);
    let cose = Cbor::Map(vec![
      (Cbor::Int(1), Cbor::Int(2)),
      (Cbor::Int(3), Cbor::Int(-7)),
      (Cbor::Int(-1), Cbor::Int(1)),
      (Cbor::Int(-2), Cbor::Bytes(point.x().unwrap().to_vec())),
      (Cbor::Int(-3), Cbor::Bytes(point.y().unwrap().to_vec())),
    ])
    .bytes();
    let mut auth_data = Sha256::digest(rp_id.as_bytes()).to_vec();
    auth_data.push(self.flags(true));
    auth_data.extend(self.counter.to_be_bytes());
    auth_data.extend([0_u8; 16]);
    auth_data.extend(u16::try_from(credential_id.len()).unwrap().to_be_bytes());
    auth_data.extend(&credential_id);
    auth_data.extend(&cose);
    let attestation = Cbor::Map(vec![
      (Cbor::Text("fmt"), Cbor::Text("none")),
      (Cbor::Text("attStmt"), Cbor::Map(Vec::new())),
      (Cbor::Text("authData"), Cbor::Bytes(auth_data)),
    ])
    .bytes();
    let client_data = Self::client_data("webauthn.create", options["challenge"].as_str().unwrap());
    self.keys.push((credential_id.clone(), key, user_handle));
    json!({
      "id": b64(&credential_id),
      "rawId": b64(&credential_id),
      "type": "public-key",
      "authenticatorAttachment": "platform",
      "clientExtensionResults": {},
      "response": {
        "clientDataJSON": b64(&client_data),
        "attestationObject": b64(&attestation),
        "transports": ["internal"],
      },
    })
  }

  /// What `navigator.credentials.get` answers with the newest key the
  /// options allow, as its `toJSON()`.
  fn get(&mut self, options: &Value) -> Value {
    let options = public_key(options);
    let allowed: Vec<Vec<u8>> = options["allowCredentials"]
      .as_array()
      .map(|list| list.iter().map(|cred| unb64(cred["id"].as_str().unwrap())).collect())
      .unwrap_or_default();
    let (credential_id, key, user_handle) = self
      .keys
      .iter()
      .rev()
      .find(|(id, _, _)| allowed.is_empty() || allowed.contains(id))
      .cloned()
      .expect("no key the options allow");
    self.counter += 1;
    let rp_id = options["rpId"].as_str().unwrap();
    let mut auth_data = Sha256::digest(rp_id.as_bytes()).to_vec();
    auth_data.push(self.flags(false));
    auth_data.extend(self.counter.to_be_bytes());
    let client_data = Self::client_data("webauthn.get", options["challenge"].as_str().unwrap());
    let mut signed = auth_data.clone();
    signed.extend(Sha256::digest(&client_data));
    let signature: Signature = key.sign(&signed);
    json!({
      "id": b64(&credential_id),
      "rawId": b64(&credential_id),
      "type": "public-key",
      "authenticatorAttachment": "platform",
      "clientExtensionResults": {},
      "response": {
        "clientDataJSON": b64(&client_data),
        "authenticatorData": b64(&auth_data),
        "signature": b64(signature.to_der().as_bytes()),
        "userHandle": b64(&user_handle),
      },
    })
  }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
  headers
    .get_all(header::SET_COOKIE)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .map(|value| value.split(';').next().unwrap_or_default().to_owned())
    .find(|pair| pair.starts_with(&format!("{name}=")) && pair.len() > name.len() + 1)
}

/// Registers a passkey on the account behind `session`.
async fn register(app: &TestApp, session: &str, authenticator: &mut Authenticator, name: &str) -> Value {
  let options = app
    .post(
      "/api/v1/me/passkeys/options",
      session,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  assert_eq!(options.status, StatusCode::OK, "{}", options.body);
  let options_json = &options.body["options"];
  assert_eq!(
    public_key(options_json)["authenticatorSelection"]["userVerification"],
    "required"
  );
  let credential = authenticator.create(options_json);
  let added = app
    .post(
      "/api/v1/me/passkeys",
      session,
      json!({ "ceremonyId": options.body["ceremonyId"], "name": name, "credential": credential }),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  added.body
}

/// Signs in with a passkey, no address typed, answering the session cookie.
async fn sign_in(app: &TestApp, authenticator: &mut Authenticator) -> Result<String, (StatusCode, Value)> {
  let options = app
    .request(Method::POST, "/api/v1/auth/passkey/options", None, None)
    .await;
  assert_eq!(options.status, StatusCode::OK, "{}", options.body);
  let ceremony = cookie(&options.headers, "fc_passkey").unwrap();
  assert!(
    public_key(&options.body["options"])["allowCredentials"]
      .as_array()
      .is_none_or(Vec::is_empty)
  );
  let credential = authenticator.get(&options.body["options"]);
  let signed = app
    .request(
      Method::POST,
      "/api/v1/auth/passkey",
      Some(&ceremony),
      Some(json!({ "credential": credential })),
    )
    .await;
  if signed.status == StatusCode::OK {
    Ok(cookie(&signed.headers, "fc_session").unwrap())
  } else {
    Err((signed.status, signed.body))
  }
}

async fn require_mfa(app: &TestApp, org: &str) {
  sqlx::query("UPDATE organizations SET require_mfa = true WHERE slug = $1")
    .bind(org)
    .execute(&app.state.db)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_passkey_signs_in_without_an_address_and_is_a_second_factor(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, org) = app.signup("salama@example.com", "Acme").await;
  require_mfa(&app, &org).await;
  let org_path = format!("/api/v1/orgs/{org}");
  assert_eq!(app.get(&org_path, &session).await.status, StatusCode::FORBIDDEN);

  let mut authenticator = Authenticator::new();
  let added = register(&app, &session, &mut authenticator, "Laptop").await;
  assert_eq!(added["name"], "Laptop");
  // The verification registering took counts in this session.
  assert_eq!(app.get(&org_path, &session).await.status, StatusCode::OK);

  let signed_in = sign_in(&app, &mut authenticator).await.unwrap();
  let me = app.get("/api/v1/me", &signed_in).await;
  assert_eq!(me.body["user"]["email"], "salama@example.com", "{}", me.body);
  assert_eq!(
    app.get(&org_path, &signed_in).await.status,
    StatusCode::OK,
    "a passkey meets the policy"
  );
  let listed = app.get("/api/v1/me/passkeys", &signed_in).await;
  assert!(listed.body["items"][0]["lastUsedAt"].is_string(), "{}", listed.body);
  let status = app.get("/api/v1/me/mfa", &signed_in).await;
  assert_eq!(status.body["passkeys"], 1, "{}", status.body);

  // A password alone no longer signs in: the passkey answers the challenge.
  let login = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(login.status, StatusCode::ACCEPTED, "{}", login.body);
  let challenge = cookie(&login.headers, "fc_mfa").unwrap();
  let options = app
    .request(Method::POST, "/api/v1/auth/mfa/passkey/options", Some(&challenge), None)
    .await;
  assert_eq!(options.status, StatusCode::OK, "{}", options.body);
  let allowed = public_key(&options.body["options"])["allowCredentials"]
    .as_array()
    .unwrap()
    .len();
  assert_eq!(allowed, 1);
  assert_eq!(public_key(&options.body["options"])["userVerification"], "required");
  let credential = authenticator.get(&options.body["options"]);
  let passed = app
    .request(
      Method::POST,
      "/api/v1/auth/mfa/passkey",
      Some(&challenge),
      Some(json!({ "credential": credential })),
    )
    .await;
  assert_eq!(passed.status, StatusCode::OK, "{}", passed.body);
  let second = cookie(&passed.headers, "fc_session").unwrap();
  assert_eq!(app.get(&org_path, &second).await.status, StatusCode::OK);

  // A ceremony is spent once.
  let replay = app
    .request(
      Method::POST,
      "/api/v1/auth/mfa/passkey",
      Some(&challenge),
      Some(json!({ "credential": authenticator.get(&options.body["options"]) })),
    )
    .await;
  assert_eq!(replay.status, StatusCode::BAD_REQUEST, "{}", replay.body);

  let audit = app.get(&format!("{org_path}/audit?action=auth.*"), &second).await;
  let actions: Vec<(String, String)> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|entry| {
      (
        entry["action"].as_str().unwrap().to_owned(),
        entry["authMethod"].as_str().unwrap().to_owned(),
      )
    })
    .collect();
  assert!(
    actions.contains(&("auth.passkey_added".to_owned(), "session".to_owned())),
    "{actions:?}"
  );
  assert!(
    actions.contains(&("auth.login".to_owned(), "passkey".to_owned())),
    "{actions:?}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_passkey_without_user_verification_or_from_elsewhere_is_refused(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  register(&app, &session, &mut authenticator, "Laptop").await;

  authenticator.verifies_user = false;
  let (status, body) = sign_in(&app, &mut authenticator).await.unwrap_err();
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
  authenticator.verifies_user = true;

  // A key this site never registered.
  let mut stranger = Authenticator::new();
  let options = app
    .post(
      "/api/v1/me/passkeys/options",
      &session,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  stranger.create(&options.body["options"]);
  let (status, body) = sign_in(&app, &mut stranger).await.unwrap_err();
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
  assert!(body.to_string().contains("no such passkey"), "{body}");

  // Registering needs the password.
  let wrong = app
    .post("/api/v1/me/passkeys/options", &session, json!({ "password": "guess" }))
    .await;
  assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.body);
  // And still signs in after all of that.
  assert!(sign_in(&app, &mut authenticator).await.is_ok());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_last_second_factor_stays_where_it_is_required(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, org) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  let first = register(&app, &session, &mut authenticator, "Laptop").await;
  let second = register(&app, &session, &mut authenticator, "Phone").await;
  require_mfa(&app, &org).await;
  let renamed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/me/passkeys/{}", second["id"].as_str().unwrap()),
      Some(&session),
      Some(json!({ "name": "Work phone" })),
    )
    .await;
  assert_eq!(renamed.body["name"], "Work phone", "{}", renamed.body);
  let remove = |id: &Value| {
    let path = format!("/api/v1/me/passkeys/{}", id.as_str().unwrap());
    let app = &app;
    let session = session.clone();
    async move { app.request(Method::DELETE, &path, Some(&session), None).await.status }
  };
  assert_eq!(remove(&first["id"]).await, StatusCode::NO_CONTENT);
  assert_eq!(remove(&second["id"]).await, StatusCode::CONFLICT, "the last one stays");
  sqlx::query("UPDATE organizations SET require_mfa = false WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(remove(&second["id"]).await, StatusCode::NO_CONTENT);
  // With no factor left, the session's presented factor is forgotten.
  let factor: bool = sqlx::query_scalar("SELECT bool_or(second_factor) FROM sessions")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(!factor);
  let login = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(
    login.status,
    StatusCode::OK,
    "no factor is owed any more: {}",
    login.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organization_requiring_single_sign_on_refuses_a_passkey(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@corp.example.com", "Acme").await;
  let (member, _) = app.signup("dev@corp.example.com", "Dev's own").await;
  let mut authenticator = Authenticator::new();
  register(&app, &member, &mut authenticator, "Laptop").await;
  assert!(sign_in(&app, &mut authenticator).await.is_ok());
  sqlx::query(
    "INSERT INTO org_domains (org_id, domain, token, verified_at) SELECT id, 'corp.example.com', 'proof', now() FROM organizations
     WHERE slug = $1",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  sqlx::query(
    "INSERT INTO sso_connections (org_id, enabled, require_sso, issuer, client_id, client_secret)
     SELECT id, true, true, 'https://idp.example.com', 'ferricheck', 'sealed'::bytea FROM organizations WHERE slug = $1",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let (status, body) = sign_in(&app, &mut authenticator).await.unwrap_err();
  assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
  assert!(body.to_string().contains("SSO"), "{body}");
  let _ = owner;
}
