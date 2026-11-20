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
use ferricheck_server::api::passkeys::SealedSignIn;
use ferricheck_server::crypto::Purpose;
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

/// The proof removing a factor takes, from one of the account's passkeys
/// verifying its user.
async fn proof(app: &TestApp, session: &str, authenticator: &mut Authenticator) -> Value {
  let options = app.post("/api/v1/me/passkeys/verify/options", session, json!({})).await;
  assert_eq!(options.status, StatusCode::OK, "{}", options.body);
  assert_eq!(public_key(&options.body["options"])["userVerification"], "required");
  let credential = authenticator.get(&options.body["options"]);
  json!({ "ceremonyId": options.body["ceremonyId"], "credential": credential })
}

async fn remove(app: &TestApp, session: &str, id: &Value, proof: Value) -> (StatusCode, Value) {
  let answer = app
    .request(
      Method::DELETE,
      &format!("/api/v1/me/passkeys/{}", id.as_str().unwrap()),
      Some(session),
      Some(proof),
    )
    .await;
  (answer.status, answer.body)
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
  let shown = proof(&app, &session, &mut authenticator).await;
  assert_eq!(
    remove(&app, &session, &first["id"], shown).await.0,
    StatusCode::NO_CONTENT
  );
  let shown = proof(&app, &session, &mut authenticator).await;
  assert_eq!(
    remove(&app, &session, &second["id"], shown).await.0,
    StatusCode::CONFLICT,
    "the last one stays"
  );
  sqlx::query("UPDATE organizations SET require_mfa = false WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let shown = proof(&app, &session, &mut authenticator).await;
  assert_eq!(
    remove(&app, &session, &second["id"], shown).await.0,
    StatusCode::NO_CONTENT
  );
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

fn current_code(secret: &str) -> String {
  let secret = data_encoding::BASE32_NOPAD.decode(secret.as_bytes()).unwrap();
  ferricheck_server::totp::code(
    &secret,
    ferricheck_server::totp::step_at(chrono::Utc::now().timestamp()),
  )
}

/// Turns on an authenticator app for the account behind `session`,
/// answering its secret and its recovery codes.
async fn enroll(app: &TestApp, session: &str) -> (String, Vec<String>) {
  let setup = app
    .post(
      "/api/v1/me/mfa/totp",
      session,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
  let secret = setup.body["secret"].as_str().unwrap().to_owned();
  let confirmed = app
    .post(
      "/api/v1/me/mfa/totp/confirm",
      session,
      json!({ "code": current_code(&secret) }),
    )
    .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  let codes = confirmed.body["recoveryCodes"]
    .as_array()
    .unwrap()
    .iter()
    .map(|code| code.as_str().unwrap().to_owned())
    .collect();
  (secret, codes)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn removing_a_passkey_takes_the_proof_turning_off_the_app_does(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  let laptop = register(&app, &session, &mut authenticator, "Laptop").await;
  let phone = register(&app, &session, &mut authenticator, "Phone").await;

  // The session alone is not enough.
  let (status, body) = remove(&app, &session, &laptop["id"], json!({})).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
  let (status, _) = remove(&app, &session, &laptop["id"], json!({ "code": "123456" })).await;
  assert!(status.is_client_error(), "{status}");

  // One of the account's passkeys verifying the person is, once.
  let shown = proof(&app, &session, &mut authenticator).await;
  assert_eq!(
    remove(&app, &session, &laptop["id"], shown.clone()).await.0,
    StatusCode::NO_CONTENT
  );
  let (status, body) = remove(&app, &session, &phone["id"], shown).await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "a proof is spent: {body}");

  // So is a recovery code, as for turning off the app.
  let (_, codes) = enroll(&app, &session).await;
  let (status, body) = remove(&app, &session, &phone["id"], json!({ "code": codes[0] })).await;
  assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
  let shown_without = app
    .request(Method::DELETE, "/api/v1/me/mfa/totp", Some(&session), Some(json!({})))
    .await;
  assert_eq!(
    shown_without.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    shown_without.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn turning_off_the_app_and_removing_a_passkey_at_once_leave_a_factor(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (session, org) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  let laptop = register(&app, &session, &mut authenticator, "Laptop").await;
  let (_, codes) = enroll(&app, &session).await;
  require_mfa(&app, &org).await;
  let user: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&pool)
    .await
    .unwrap();
  let shown = proof(&app, &session, &mut authenticator).await;

  // Both wait on the account's row; the passkey's removal is first in line.
  let mut holding = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
    .bind(user)
    .execute(&mut *holding)
    .await
    .unwrap();
  let removing = {
    let (app, session, id) = (app.router.clone(), session.clone(), laptop["id"].clone());
    let path = format!("/api/v1/me/passkeys/{}", id.as_str().unwrap());
    tokio::spawn(async move { common::send_json(app, Method::DELETE, &path, &session, shown).await })
  };
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  let disabling = {
    let (app, session) = (app.router.clone(), session.clone());
    let body = json!({ "code": codes[0] });
    tokio::spawn(async move { common::send_json(app, Method::DELETE, "/api/v1/me/mfa/totp", &session, body).await })
  };
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  holding.rollback().await.unwrap();
  let (removed, disabled) = (removing.await.unwrap(), disabling.await.unwrap());
  assert!(
    !(removed.is_success() && disabled.is_success()),
    "both went through: {removed} and {disabled}"
  );
  let left: bool = sqlx::query_scalar(
    "SELECT totp_enabled_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys WHERE user_id = $1) FROM users WHERE id = $1",
  )
  .bind(user)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert!(left, "the account was left with no second factor while one is required");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failed_answer_spends_the_challenge_and_starting_a_sign_in_keeps_nothing(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  register(&app, &session, &mut authenticator, "Laptop").await;
  let options = app
    .request(Method::POST, "/api/v1/auth/passkey/options", None, None)
    .await;
  let ceremony = cookie(&options.headers, "fc_passkey").unwrap();
  let good = authenticator.get(&options.body["options"]);
  let mut forged = good.clone();
  forged["response"]["signature"] = json!(b64(&[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]));
  let refused = app
    .request(
      Method::POST,
      "/api/v1/auth/passkey",
      Some(&ceremony),
      Some(json!({ "credential": forged })),
    )
    .await;
  assert!(refused.status.is_client_error(), "{}", refused.body);
  let retried = app
    .request(
      Method::POST,
      "/api/v1/auth/passkey",
      Some(&ceremony),
      Some(json!({ "credential": good })),
    )
    .await;
  assert_eq!(
    retried.status,
    StatusCode::BAD_REQUEST,
    "the challenge answered wrongly once is spent: {}",
    retried.body
  );

  // Starting a sign-in writes nothing: no ceremony, no limiter's row.
  for _ in 0..30 {
    let started = app
      .request(Method::POST, "/api/v1/auth/passkey/options", None, None)
      .await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  }
  let (waiting, limited, spent): (i64, i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM passkey_ceremonies WHERE kind = 'sign_in'),
            (SELECT count(*) FROM rate_limits WHERE key LIKE 'passkey-sign-in%'),
            (SELECT count(*) FROM passkey_sign_ins_spent)",
  )
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!((waiting, limited), (0, 0), "starting a sign-in wrote rows");
  assert_eq!(spent, 1, "only the answered sign-in is recorded, as spent");
}

/// The sealed state of a sign-in started now, as its cookie carries it.
async fn started(app: &TestApp) -> (String, Value) {
  let options = app
    .request(Method::POST, "/api/v1/auth/passkey/options", None, None)
    .await;
  assert_eq!(options.status, StatusCode::OK, "{}", options.body);
  (
    cookie(&options.headers, "fc_passkey").unwrap(),
    options.body["options"].clone(),
  )
}

async fn finish(app: &TestApp, ceremony: &str, credential: Value) -> (StatusCode, Value) {
  let signed = app
    .request(
      Method::POST,
      "/api/v1/auth/passkey",
      Some(ceremony),
      Some(json!({ "credential": credential })),
    )
    .await;
  (signed.status, signed.body)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn ten_thousand_sign_ins_started_after_one_leave_it_to_finish(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.trust_proxy = true);
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  register(&app, &session, &mut authenticator, "Laptop").await;
  let (ceremony, options) = started(&app).await;
  for at in 0..10_001_u32 {
    let address = format!("2001:db8:{:x}:{:x}::1", at / 256, at % 256);
    let flood = app
      .request_with(
        Method::POST,
        "/api/v1/auth/passkey/options",
        None,
        None,
        &[("x-forwarded-for", address.as_str())],
      )
      .await;
    assert_eq!(flood.status, StatusCode::OK, "{}", flood.body);
  }
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  assert_eq!(status, StatusCode::OK, "the sign-in started first was ended: {body}");
}

/// Opens a sign-in's sealed cookie with the server's key, changes it with
/// `change`, and seals it again: what only someone holding the key could do.
fn resealed(app: &TestApp, ceremony: &str, change: impl FnOnce(&mut SealedSignIn)) -> String {
  let (name, value) = ceremony.split_once('=').unwrap();
  let sealed = URL_SAFE_NO_PAD.decode(value).unwrap();
  let mut opened: SealedSignIn = app.state.crypto.open_json(Purpose::PasskeySignIn, &sealed).unwrap();
  change(&mut opened);
  let sealed = app.state.crypto.seal_json(Purpose::PasskeySignIn, &opened).unwrap();
  format!("{name}={}", URL_SAFE_NO_PAD.encode(sealed))
}

#[track_caller]
fn expired(status: StatusCode, body: &Value) {
  assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
  assert!(body.to_string().contains("expired"), "{body}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_sealed_sign_in_is_used_once_unaltered_in_time_and_where_it_was_made(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  register(&app, &session, &mut authenticator, "Laptop").await;
  // Used once: the same state answered again, even rightly, is refused.
  let (ceremony, options) = started(&app).await;
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  expired(status, &body);

  // Altered: one character changed opens nothing, and spends nothing.
  let (ceremony, options) = started(&app).await;
  let (name, value) = ceremony.split_once('=').unwrap();
  let mut altered: Vec<char> = value.chars().collect();
  let at = altered.len() / 2;
  altered[at] = if altered[at] == 'A' { 'B' } else { 'A' };
  let altered = format!("{name}={}", altered.into_iter().collect::<String>());
  let (status, body) = finish(&app, &altered, authenticator.get(&options)).await;
  expired(status, &body);
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  assert_eq!(status, StatusCode::OK, "{body}");

  // Past its time, or for another site, it is refused even sealed rightly.
  let (ceremony, options) = started(&app).await;
  let late = resealed(&app, &ceremony, |state| {
    state.expires_at = chrono::Utc::now() - chrono::Duration::seconds(1);
  });
  let (status, body) = finish(&app, &late, authenticator.get(&options)).await;
  expired(status, &body);
  let elsewhere = resealed(&app, &ceremony, |state| state.rp = "evil.example".to_owned());
  let (status, body) = finish(&app, &elsewhere, authenticator.get(&options)).await;
  expired(status, &body);

  // A replica holding another key opens nothing it did not seal.
  let other = TestApp::with(pool, |config| {
    config.secret_key = "ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8=".to_owned();
  });
  let (ceremony, options) = started(&app).await;
  let (status, body) = finish(&other, &ceremony, authenticator.get(&options)).await;
  expired(status, &body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_spent_sign_in_is_kept_ten_minutes_past_its_expiry(pool: PgPool) {
  let app = TestApp::new(pool);
  sqlx::query(
    "INSERT INTO passkey_sign_ins_spent (challenge, expires_at)
     VALUES (decode('01', 'hex'), now() - interval '1 minute'), (decode('02', 'hex'), now() - interval '11 minutes')",
  )
  .execute(&app.state.db)
  .await
  .unwrap();
  ferricheck_server::engine::maintenance::maintain(&app.state)
    .await
    .unwrap();
  let kept: Vec<Vec<u8>> = sqlx::query_scalar("SELECT challenge FROM passkey_sign_ins_spent")
    .fetch_all(&app.state.db)
    .await
    .unwrap();
  assert_eq!(kept, [vec![1_u8]], "a just-expired challenge stays, an old one goes");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_passkey_this_site_never_saw_spends_no_sign_in(pool: PgPool) {
  let app = TestApp::new(pool);
  let (session, _) = app.signup("salama@example.com", "Acme").await;
  let mut authenticator = Authenticator::new();
  register(&app, &session, &mut authenticator, "Laptop").await;
  // A passkey made here once and removed since: this site no longer holds it.
  let (elsewhere, _) = app.signup("stranger@example.com", "Elsewhere").await;
  let mut stranger = Authenticator::new();
  register(&app, &elsewhere, &mut stranger, "Stranger").await;
  sqlx::query("DELETE FROM passkeys WHERE user_id = (SELECT id FROM users WHERE email = 'stranger@example.com')")
    .execute(&app.state.db)
    .await
    .unwrap();
  let (ceremony, options) = started(&app).await;
  let (status, body) = finish(&app, &ceremony, stranger.get(&options)).await;
  assert!(status.is_client_error(), "{status} {body}");
  let spent: i64 = sqlx::query_scalar("SELECT count(*) FROM passkey_sign_ins_spent")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(spent, 0, "an unknown passkey wrote a row");
  // The sign-in is still its starter's, and once used it is spent.
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let (status, body) = finish(&app, &ceremony, authenticator.get(&options)).await;
  expired(status, &body);
}
