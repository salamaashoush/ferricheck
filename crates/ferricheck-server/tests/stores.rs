//! Secrets read from a customer's own store when a job is claimed: Vault
//! signing in with ferricheck's token, AWS assuming a role with it, GCP
//! and Azure federating it, 1Password with a Connect token, a store on a
//! private network reached through its project's tunnel, a store that
//! refuses leaving the run not judged, a store in use kept, and
//! declarations naming a store's secrets. The stores are stand-ins
//! speaking each provider's documented API.
#![cfg(test)]

mod common;

use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::TestApp;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::signature::Verifier as _;
use rsa::{BoxedUint, PublicKey};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_util::sync::CancellationToken;

/// The tokens a stand-in store was given.
type Seen = Arc<Mutex<Vec<String>>>;

/// The authority every stand-in's certificate chains to, as a store names
/// it, and the stand-ins' TLS settings.
struct Authority {
  pem: String,
  tls: Arc<rustls::ServerConfig>,
}

fn authority() -> &'static Authority {
  static AUTHORITY: std::sync::LazyLock<Authority> = std::sync::LazyLock::new(|| {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params
      .distinguished_name
      .push(rcgen::DnType::CommonName, "Acme stores authority");
    let ca = rcgen::CertifiedIssuer::self_signed(params, rcgen::KeyPair::generate().unwrap()).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
      .unwrap()
      .signed_by(&key, &ca)
      .unwrap();
    #[expect(
      deprecated,
      reason = "ferricheck uses rustls's ring crypto provider consistently across crates"
    )]
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
      .with_safe_default_protocol_versions()
      .unwrap()
      .with_no_client_auth()
      .with_single_cert(
        vec![certificate.der().clone()],
        rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der())),
      )
      .unwrap();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Authority {
      pem: ca.pem(),
      tls: Arc::new(tls),
    }
  });
  &AUTHORITY
}

/// A store's settings trusting the stand-ins' authority.
fn trusting(mut store: Value) -> Value {
  store["caCertificate"] = json!(authority().pem);
  store
}

struct TlsListener {
  listener: tokio::net::TcpListener,
  acceptor: tokio_rustls::TlsAcceptor,
}

impl axum::serve::Listener for TlsListener {
  type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
  type Addr = std::net::SocketAddr;

  async fn accept(&mut self) -> (Self::Io, Self::Addr) {
    loop {
      let Ok((socket, address)) = self.listener.accept().await else {
        continue;
      };
      if let Ok(stream) = self.acceptor.accept(socket).await {
        return (stream, address);
      }
    }
  }

  fn local_addr(&self) -> std::io::Result<Self::Addr> {
    self.listener.local_addr()
  }
}

/// Serves `router` over https, as every store is reached.
async fn serve(router: Router) -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let listener = TlsListener {
    listener,
    acceptor: tokio_rustls::TlsAcceptor::from(authority().tls.clone()),
  };
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  format!("https://{address}")
}

/// Vault's JWT login and KV version 2 read.
async fn vault(seen: Seen) -> String {
  let router = Router::new()
    .route(
      "/v1/auth/jwt/login",
      post(|State(seen): State<Seen>, Json(body): Json<Value>| async move {
        seen
          .lock()
          .unwrap()
          .push(body["jwt"].as_str().unwrap_or_default().to_owned());
        if body["role"] != "ferricheck" {
          return (StatusCode::BAD_REQUEST, Json(json!({ "errors": ["role not found"] })));
        }
        (
          StatusCode::OK,
          Json(json!({ "auth": { "client_token": "vault-session" } })),
        )
      }),
    )
    .route(
      "/v1/secret/data/web/stripe",
      get(|headers: HeaderMap| async move {
        if headers.get("x-vault-token").and_then(|v| v.to_str().ok()) != Some("vault-session") {
          return (StatusCode::FORBIDDEN, Json(json!({ "errors": ["permission denied"] })));
        }
        (
          StatusCode::OK,
          Json(json!({ "data": { "data": { "api_key": "vault-example-value", "account": "acme" } } })),
        )
      }),
    )
    .with_state(seen);
  serve(router).await
}

/// STS `AssumeRoleWithWebIdentity` and Secrets Manager `GetSecretValue`, told
/// apart by the target header the latter carries.
async fn aws(seen: Seen) -> String {
  let router = Router::new()
    .route(
      "/",
      post(
        |State(seen): State<Seen>, headers: HeaderMap, body: axum::body::Bytes| async move {
          if headers.contains_key("x-amz-target") {
            let signed = headers
              .get("authorization")
              .and_then(|v| v.to_str().ok())
              .is_some_and(|auth| auth.starts_with("AWS4-HMAC-SHA256 Credential=ASIATEST/"));
            let request: Value = serde_json::from_slice(&body).unwrap_or_default();
            if !signed || request["SecretId"] != "prod/db" {
              return (StatusCode::BAD_REQUEST, r#"{"message":"bad request"}"#.to_owned());
            }
            return (
              StatusCode::OK,
              json!({ "SecretString": "{\"password\":\"pw-aws-value\"}" }).to_string(),
            );
          }
          let token = url::form_urlencoded::parse(&body)
            .find(|(name, _)| name == "WebIdentityToken")
            .map_or_default(|(_, value)| value.into_owned());
          seen.lock().unwrap().push(token);
          (
            StatusCode::OK,
            "<AssumeRoleWithWebIdentityResponse><Credentials><AccessKeyId>ASIATEST</AccessKeyId>\
             <SecretAccessKey>secret</SecretAccessKey><SessionToken>session</SessionToken>\
             </Credentials></AssumeRoleWithWebIdentityResponse>"
              .to_owned(),
          )
        },
      ),
    )
    .with_state(seen);
  serve(router).await
}

/// A request's method, path and query, headers and body, for a stand-in
/// that answers by all of them.
struct Asked {
  method: Method,
  path: String,
  query: String,
  headers: HeaderMap,
  body: Vec<u8>,
}

async fn asked(request: Request) -> Asked {
  let (parts, body) = request.into_parts();
  Asked {
    method: parts.method,
    path: parts.uri.path().to_owned(),
    query: parts.uri.query().unwrap_or_default().to_owned(),
    headers: parts.headers,
    body: http_body_util::BodyExt::collect(body)
      .await
      .unwrap()
      .to_bytes()
      .to_vec(),
  }
}

impl Asked {
  fn bearer(&self) -> &str {
    self
      .headers
      .get("authorization")
      .and_then(|v| v.to_str().ok())
      .and_then(|v| v.strip_prefix("Bearer "))
      .unwrap_or_default()
  }

  fn form(&self, name: &str) -> String {
    url::form_urlencoded::parse(&self.body)
      .find(|(key, _)| key == name)
      .map_or_default(|(_, value)| value.into_owned())
  }

  fn json(&self) -> Value {
    serde_json::from_slice(&self.body).unwrap_or_default()
  }
}

fn reply(status: StatusCode, body: Value) -> (StatusCode, Json<Value>) {
  (status, Json(body))
}

const GCP_PROVIDER: &str =
  "projects/123456789012/locations/global/workloadIdentityPools/ferricheck/providers/ferricheck";

/// Google's Security Token Service, IAM Credentials and Secret Manager.
async fn gcp(seen: Seen) -> String {
  let router = Router::new().fallback(|State(seen): State<Seen>, request: Request| async move {
    let asked = asked(request).await;
    match (asked.method.as_str(), asked.path.as_str()) {
      ("POST", "/v1/token") => {
        let body = asked.json();
        seen
          .lock()
          .unwrap()
          .push(body["subjectToken"].as_str().unwrap_or_default().to_owned());
        if body["audience"] != format!("//iam.googleapis.com/{GCP_PROVIDER}")
          || body["subjectTokenType"] != "urn:ietf:params:oauth:token-type:jwt"
        {
          return reply(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_target", "error_description": "The target service indicated by the \"audience\" parameters is invalid." }),
          );
        }
        reply(StatusCode::OK, json!({ "access_token": "gcp-federated-example", "token_type": "Bearer" }))
      },
      ("POST", "/v1/projects/-/serviceAccounts/ferricheck@acme.example:generateAccessToken")
        if asked.bearer() == "gcp-federated-example" =>
      {
        reply(StatusCode::OK, json!({ "accessToken": "gcp-impersonated-example" }))
      },
      ("GET", "/v1/projects/acme-prod/secrets/stripe/versions/latest:access") if asked.bearer() == "gcp-impersonated-example" => {
        reply(
          StatusCode::OK,
          json!({ "name": "projects/1/secrets/stripe/versions/3",
                  "payload": { "data": base64::engine::general_purpose::STANDARD.encode("sk-gcp-value") } }),
        )
      },
      _ => reply(
        StatusCode::FORBIDDEN,
        json!({ "error": { "code": 403, "message": "Permission denied on resource", "status": "PERMISSION_DENIED" } }),
      ),
    }
  });
  serve(router.with_state(seen)).await
}

const AZURE_CLIENT: &str = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

/// Microsoft Entra's token endpoint and Key Vault.
async fn azure(seen: Seen) -> String {
  let router = Router::new().fallback(|State(seen): State<Seen>, request: Request| async move {
    let asked = asked(request).await;
    match (asked.method.as_str(), asked.path.as_str()) {
      ("POST", "/acme.onmicrosoft.com/oauth2/v2.0/token") => {
        seen.lock().unwrap().push(asked.form("client_assertion"));
        if asked.form("client_id") != AZURE_CLIENT
          || asked.form("grant_type") != "client_credentials"
          || asked.form("client_assertion_type") != "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
        {
          return reply(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_client", "error_description": "AADSTS700016: application not found" }),
          );
        }
        reply(
          StatusCode::OK,
          json!({ "access_token": "azure-example-token", "token_type": "Bearer" }),
        )
      },
      ("GET", "/secrets/db") if asked.bearer() == "azure-example-token" && asked.query.starts_with("api-version=") => {
        reply(
          StatusCode::OK,
          json!({ "value": "{\"password\":\"pw-azure-value\"}", "id": "https://acme.vault.azure.net/secrets/db/1" }),
        )
      },
      _ => reply(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "code": "Unauthorized", "message": "AKV10000: Request is missing a Bearer token." } }),
      ),
    }
  });
  serve(router.with_state(seen)).await
}

/// A 1Password Connect server.
async fn onepassword() -> String {
  let vault = "a".repeat(26);
  let item = "b".repeat(26);
  let router = Router::new().fallback(move |request: Request| {
    let (vault, item) = (vault.clone(), item.clone());
    async move {
      let asked = asked(request).await;
      if asked.bearer() != "op-connect-token" {
        return reply(
          StatusCode::UNAUTHORIZED,
          json!({ "status": 401, "message": "Invalid token signature" }),
        );
      }
      let filter: String = url::form_urlencoded::parse(asked.query.as_bytes())
        .find(|(key, _)| key == "filter")
        .map_or_default(|(_, value)| value.into_owned());
      match asked.path.as_str() {
        "/v1/vaults" if filter == "name eq \"Production\"" => reply(StatusCode::OK, json!([{ "id": vault }])),
        path if path == format!("/v1/vaults/{vault}/items") && filter == "title eq \"Stripe\"" => {
          reply(StatusCode::OK, json!([{ "id": item }]))
        },
        path if path == format!("/v1/vaults/{vault}/items/{item}") => reply(
          StatusCode::OK,
          json!({ "id": item, "title": "Stripe", "fields": [
            { "id": "username", "label": "username", "value": "acme" },
            { "id": "password", "label": "password", "value": "sk-op-value" },
          ] }),
        ),
        _ => reply(
          StatusCode::NOT_FOUND,
          json!({ "status": 404, "message": "vault not found" }),
        ),
      }
    }
  });
  serve(router).await
}

fn claims(token: &str) -> Value {
  let payload = token.split('.').nth(1).unwrap();
  serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

/// Whether `token` is signed by a key ferricheck publishes.
fn verified(token: &str, jwks: &Value) -> bool {
  let parts: Vec<&str> = token.split('.').collect();
  let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
  let key = jwks["keys"]
    .as_array()
    .unwrap()
    .iter()
    .find(|key| key["kid"] == header["kid"])
    .unwrap();
  let number =
    |field: &str| BoxedUint::from_be_slice_vartime(&URL_SAFE_NO_PAD.decode(key[field].as_str().unwrap()).unwrap());
  let public = PublicKey::new(number("n"), number("e")).unwrap();
  let signature = Signature::try_from(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().as_slice()).unwrap();
  VerifyingKey::<sha2::Sha256>::new(public)
    .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
    .is_ok()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn secrets_are_read_from_vault_and_aws_with_ferricheck_s_own_token(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let (vault_seen, aws_seen) = (Seen::default(), Seen::default());
  let (vault_url, aws_url) = (vault(vault_seen.clone()).await, aws(aws_seen.clone()).await);

  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      trusting(
        json!({ "name": "vault-prod", "config": { "provider": "vault", "address": vault_url, "role": "ferricheck" } }),
      ),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let vault_store = created.body["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["trust"]["audience"], "vault");
  assert!(
    created.body["trust"]["subject"]
      .as_str()
      .unwrap()
      .ends_with(&format!(":store:{vault_store}"))
  );
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      trusting(
        json!({ "name": "aws-prod", "config": { "provider": "aws", "region": "eu-west-1",
              "roleArn": "arn:aws:iam::123456789012:role/ferricheck", "endpoint": aws_url, "stsEndpoint": aws_url } }),
      ),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);

  let tested = app
    .post(
      &format!("{base}/secret-stores/{vault_store}/test"),
      &cookie,
      json!({ "reference": "web/stripe#api_key" }),
    )
    .await;
  assert_eq!(tested.body["ok"], true, "{}", tested.body);
  assert!(!tested.body.to_string().contains("vault-example-value"));

  for (name, store, reference) in [
    ("STRIPE_KEY", "vault-prod", "web/stripe#api_key"),
    ("DB_PASSWORD", "aws-prod", "prod/db#password"),
  ] {
    let variable = app
      .post(
        &format!("{base}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": name, "store": store, "reference": reference }),
      )
      .await;
    assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
    assert_eq!(variable.body["store"], store);
    assert_eq!(variable.body["reference"], reference);
  }

  let check = app
    .post(
      &format!("{base}/projects/web/checks"),
      &cookie,
      json!({ "name": "Payments", "kind": "http", "intervalSeconds": 300, "locations": [location],
              "config": { "url": "https://example.com", "headers": [
                { "name": "Authorization", "value": "Bearer {{STRIPE_KEY}}" },
                { "name": "X-Db", "value": "{{DB_PASSWORD}}" }] } }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();
  let run = app
    .request(
      Method::POST,
      &format!("{base}/projects/web/checks/{id}/run"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  let started = app.start_jobs(&runner, 5).await;
  let env = &started[0].job["env"];
  let value = |name: &str| {
    env
      .as_array()
      .unwrap()
      .iter()
      .find(|var| var["name"] == name)
      .cloned()
      .unwrap_or_else(|| panic!("{name}: {env}"))
  };
  assert_eq!(value("STRIPE_KEY")["value"], "vault-example-value");
  assert_eq!(value("STRIPE_KEY")["secret"], true);
  assert_eq!(value("DB_PASSWORD")["value"], "pw-aws-value");

  // Each store was given a token ferricheck signed, for it alone.
  let jwks = app
    .request(Method::GET, "/.well-known/jwks.json", None, None)
    .await
    .body;
  let discovery = app
    .request(Method::GET, "/.well-known/openid-configuration", None, None)
    .await
    .body;
  for (seen, audience) in [(&vault_seen, "vault"), (&aws_seen, "sts.amazonaws.com")] {
    let token = seen.lock().unwrap().last().cloned().unwrap();
    assert!(verified(&token, &jwks), "{token}");
    let claims = claims(&token);
    assert_eq!(claims["aud"], audience);
    assert_eq!(claims["iss"], discovery["issuer"]);
    assert!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap() <= 300);
  }

  // A store in use is kept.
  let refused = app
    .request(
      Method::DELETE,
      &format!("{base}/secret-stores/{vault_store}"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("STRIPE_KEY read from vault-prod")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_secret_its_store_will_not_give_leaves_the_run_not_judged(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let vault_url = vault(Seen::default()).await;
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      trusting(
        json!({ "name": "vault-prod", "config": { "provider": "vault", "address": vault_url, "role": "ferricheck" } }),
      ),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let variable = app
    .post(
      &format!("{base}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "STRIPE_KEY", "store": "vault-prod", "reference": "web/stripe#missing" }),
    )
    .await;
  assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
  let check = app
    .post(
      &format!("{base}/projects/web/checks"),
      &cookie,
      json!({ "name": "Payments", "kind": "http", "intervalSeconds": 300, "locations": [location],
              "config": { "url": "https://example.com", "headers": [{ "name": "X", "value": "{{STRIPE_KEY}}" }] } }),
    )
    .await;
  let id = check.body["id"].as_str().unwrap();
  app
    .request(
      Method::POST,
      &format!("{base}/projects/web/checks/{id}/run"),
      Some(&cookie),
      None,
    )
    .await;
  // The runner is offered the job, and asking for it gets a refusal, never
  // a value.
  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 5, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
              "capabilities": common::every_job(5) }),
    )
    .await;
  let offer = &claimed.body["offers"][0];
  let refused = app
    .post(
      &format!("/runner/v1/jobs/{}/ack", offer["id"].as_str().unwrap()),
      offer["token"].as_str().unwrap(),
      json!({}),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert!(refused.body["env"].is_null(), "nothing is sent: {}", refused.body);
  let runs = app.get(&format!("{base}/projects/web/checks/{id}/runs"), &cookie).await;
  let run = &runs.body["items"][0];
  assert_eq!(run["errorCause"], "configuration", "{run}");
  assert_eq!(
    run["error"],
    "STRIPE_KEY could not be read from vault-prod: web/stripe has no field missing"
  );
  let store = app.get(&format!("{base}/secret-stores"), &cookie).await;
  assert_eq!(store.body["items"][0]["lastError"], "web/stripe has no field missing");
}

/// Claims the run of a new check reading `names` and returns its
/// environment, by name.
async fn claimed_values(
  app: &TestApp,
  cookie: &str,
  base: &str,
  project: &str,
  location: &str,
  runner: &str,
  names: &[&str],
) -> std::collections::BTreeMap<String, String> {
  let headers: Vec<Value> = names
    .iter()
    .map(|name| json!({ "name": format!("X-{name}"), "value": format!("{{{{{name}}}}}") }))
    .collect();
  let check = app
    .post(
      &format!("{base}/projects/{project}/checks"),
      cookie,
      json!({ "name": format!("Reads {}", names.join(" ")), "kind": "http", "intervalSeconds": 300,
              "locations": [location], "config": { "url": "https://example.com", "headers": headers } }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();
  let run = app
    .request(
      Method::POST,
      &format!("{base}/projects/{project}/checks/{id}/run"),
      Some(cookie),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  let started = app.start_jobs(runner, 5).await;
  let Some(job) = started.first().map(|started| &started.job) else {
    let runs = app
      .get(&format!("{base}/projects/{project}/checks/{id}/runs"), cookie)
      .await;
    panic!("nothing was claimed: {}", runs.body["items"][0]);
  };
  job["env"]
    .as_array()
    .unwrap()
    .iter()
    .map(|var| {
      (
        var["name"].as_str().unwrap().to_owned(),
        var["value"].as_str().unwrap().to_owned(),
      )
    })
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn secrets_are_read_from_gcp_azure_and_onepassword(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let (gcp_seen, azure_seen) = (Seen::default(), Seen::default());
  let (gcp_url, azure_url, op_url) = (
    gcp(gcp_seen.clone()).await,
    azure(azure_seen.clone()).await,
    onepassword().await,
  );
  let stores = format!("{base}/secret-stores");
  let store = |body: Value| app.post(&stores, &cookie, trusting(body));

  let gcp_config = json!({ "provider": "gcp", "workloadProvider": GCP_PROVIDER, "project": "acme-prod",
                           "serviceAccount": "ferricheck@acme.example",
                           "endpoint": gcp_url, "stsEndpoint": gcp_url, "iamEndpoint": gcp_url });
  let refused = store(json!({ "name": "gcp-prod", "config": gcp_config, "token": "a-key" })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(
    refused.body["error"]["field"], "token",
    "a federated store keeps no credential"
  );
  let created = store(json!({ "name": "gcp-prod", "config": gcp_config })).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(
    created.body["trust"]["audience"],
    format!("https://iam.googleapis.com/{GCP_PROVIDER}")
  );
  let created = store(json!({ "name": "azure-prod", "config": { "provider": "azure", "vaultUrl": azure_url,
                               "tenantId": "acme.onmicrosoft.com", "clientId": AZURE_CLIENT, "authorityHost": azure_url } }))
  .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["trust"]["audience"], "api://AzureADTokenExchange");
  let op_config = json!({ "provider": "onepassword", "address": op_url });
  let refused = store(json!({ "name": "op-prod", "config": op_config })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(
    refused.body["error"]["field"], "token",
    "1Password needs its Connect token"
  );
  let created = store(json!({ "name": "op-prod", "config": op_config, "token": "op-connect-token" })).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(
    created.body["trust"],
    Value::Null,
    "1Password trusts no token of ferricheck's"
  );
  assert_eq!(created.body["hasToken"], true);
  assert!(!created.body.to_string().contains("op-connect-token"));

  for (name, store, reference) in [
    ("STRIPE_KEY", "gcp-prod", "stripe"),
    ("DB_PASSWORD", "azure-prod", "db#password"),
    ("CARD_KEY", "op-prod", "Production/Stripe"),
    ("CARD_USER", "op-prod", "Production/Stripe#username"),
  ] {
    let variable = app
      .post(
        &format!("{base}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": name, "store": store, "reference": reference }),
      )
      .await;
    assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
  }
  let env = claimed_values(
    &app,
    &cookie,
    &base,
    "web",
    &location,
    &runner,
    &["STRIPE_KEY", "DB_PASSWORD", "CARD_KEY", "CARD_USER"],
  )
  .await;
  assert_eq!(env["STRIPE_KEY"], "sk-gcp-value");
  assert_eq!(env["DB_PASSWORD"], "pw-azure-value");
  assert_eq!(env["CARD_KEY"], "sk-op-value", "a 1Password item's password by default");
  assert_eq!(env["CARD_USER"], "acme");

  let jwks = app
    .request(Method::GET, "/.well-known/jwks.json", None, None)
    .await
    .body;
  for (seen, audience) in [
    (&gcp_seen, format!("https://iam.googleapis.com/{GCP_PROVIDER}")),
    (&azure_seen, "api://AzureADTokenExchange".to_owned()),
  ] {
    let token = seen.lock().unwrap().last().cloned().unwrap();
    assert!(verified(&token, &jwks), "{token}");
    assert_eq!(claims(&token)["aud"], audience);
  }

  // A provider's refusal is the store's last error, in its own words.
  let gcp_store = app.get(&format!("{base}/secret-stores"), &cookie).await.body["items"][1]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let tested = app
    .post(
      &format!("{base}/secret-stores/{gcp_store}/test"),
      &cookie,
      json!({ "reference": "missing" }),
    )
    .await;
  assert_eq!(tested.body["ok"], false, "{}", tested.body);
  assert_eq!(tested.body["message"], "Permission denied on resource");
}

/// The app on a real socket, as a tunnel agent reaches it.
async fn plane(app: &TestApp) -> std::net::SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let router = app.router.clone();
  tokio::spawn(async move {
    axum::serve(
      listener,
      router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .unwrap();
  });
  address
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_store_on_a_private_network_is_reached_through_its_project_s_tunnel(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  common::system(connect, |pool| async move {
    // Straight out, the control plane reaches no private address, so the
    // store answering proves the tunnel carried it.
    let app = TestApp::with(pool, |config| config.allow_private_egress = false);
    ferricheck_server::engine::spawn_hub(&app.state);
    let address = plane(&app).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner) = app.location(&cookie, &org).await;
    let base = format!("/api/v1/orgs/{org}");
    let vault_url = vault(Seen::default()).await;
    let vault_port = url::Url::parse(&vault_url).unwrap().port().unwrap();
    let created = app
      .post(
        &format!("{base}/projects"),
        &cookie,
        json!({ "name": "Payments", "slug": "payments" }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let tunnel = app
      .post(
        &format!("{base}/projects/web/tunnels"),
        &cookie,
        json!({ "name": "office", "allowlist": [format!("127.0.0.1:{vault_port}")] }),
      )
      .await;
    assert_eq!(tunnel.status, StatusCode::CREATED, "{}", tunnel.body);
    let tunnel_id = tunnel.body["tunnel"]["id"].as_str().unwrap().to_owned();
    let key = tunnel.body["key"]["token"].as_str().unwrap().to_owned();

    let config = json!({ "provider": "vault", "address": vault_url, "role": "ferricheck" });
    let created = app
      .post(
        &format!("{base}/secret-stores"),
        &cookie,
        trusting(
          json!({ "name": "vault-office", "config": config, "tunnelId": tunnel_id, "projects": ["web", "payments"] }),
        ),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["tunnel"]["name"], "office");
    assert_eq!(created.body["tunnel"]["projectSlug"], "web");
    let store = created.body["id"].as_str().unwrap().to_owned();

    // Only Web's secrets read through Web's tunnel.
    for path in [
      format!("{base}/variables"),
      format!("{base}/projects/payments/variables"),
    ] {
      let refused = app
        .post(
          &path,
          &cookie,
          json!({ "kind": "secret", "name": "STRIPE_KEY", "store": "vault-office", "reference": "web/stripe#api_key" }),
        )
        .await;
      assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
      assert_eq!(
        refused.body["error"]["message"],
        "vault-office is reached through Web's tunnel, so only Web's secrets read from it"
      );
    }
    let variable = app
      .post(
        &format!("{base}/projects/web/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "STRIPE_KEY", "store": "vault-office", "reference": "web/stripe#api_key" }),
      )
      .await;
    assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);

    let shutdown = CancellationToken::new();
    let mut agent = ferricheck_runner::tunnel::start(
      ferricheck_runner::tunnel::TunnelConfig {
        url: format!("http://{address}").parse().unwrap(),
        key,
        name: Some("office".to_owned()),
        connections: 1,
        allow: Vec::new(),
        ca_file: None,
        health_addr: None,
      },
      shutdown.clone(),
    )
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), agent.ready())
      .await
      .expect("the agent connected")
      .unwrap();
    let running = tokio::spawn(agent.wait());

    let env = claimed_values(&app, &cookie, &base, "web", &location, &runner, &["STRIPE_KEY"]).await;
    assert_eq!(env["STRIPE_KEY"], "vault-example-value");

    // The tunnel is kept while the store uses it, and the store keeps to
    // Web while Web's secrets read from it.
    let refused = app
      .request(
        Method::DELETE,
        &format!("{base}/projects/web/tunnels/{tunnel_id}"),
        Some(&cookie),
        None,
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(
      refused.body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("vault-office"),
      "{}",
      refused.body
    );
    let other = app
      .post(
        &format!("{base}/projects/payments/tunnels"),
        &cookie,
        json!({ "name": "dc", "allowlist": [format!("127.0.0.1:{vault_port}")] }),
      )
      .await;
    let moved = app
      .request(
        Method::PATCH,
        &format!("{base}/secret-stores/{store}"),
        Some(&cookie),
        Some(trusting(
          json!({ "config": config, "tunnelId": other.body["tunnel"]["id"] }),
        )),
      )
      .await;
    assert_eq!(moved.status, StatusCode::CONFLICT, "{}", moved.body);
    assert_eq!(
      moved.body["error"]["message"],
      "STRIPE_KEY in Web reads from this store, and through Payments's tunnel only Payments's secrets may"
    );

    // Off the tunnel, straight out, the private address is refused.
    let moved = app
      .request(
        Method::PATCH,
        &format!("{base}/secret-stores/{store}"),
        Some(&cookie),
        Some(trusting(json!({ "config": config }))),
      )
      .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(moved.body["tunnel"], Value::Null);
    let tested = app
      .post(&format!("{base}/secret-stores/{store}/test"), &cookie, json!({}))
      .await;
    assert_eq!(tested.body["ok"], false, "{}", tested.body);
    assert!(
      tested.body["message"].as_str().unwrap().contains("private address"),
      "{}",
      tested.body
    );

    shutdown.cancel();
    let _ = running.await;
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_declaration_names_a_store_s_secrets_and_exports_them_back(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      json!({ "name": "vault-prod", "config": { "provider": "vault", "address": "https://vault.example.com", "role": "ferricheck" },
              "projects": ["web"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let here = format!("{base}/projects/web");
  let declaration = json!({
    "secrets": { "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe#api_key" } },
    "environments": { "staging": {
      "secrets": { "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe-staging#api_key" } } } },
    "checks": [],
  });
  let deployed = app.post(&format!("{here}/deploy"), &cookie, declaration.clone()).await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
  assert_eq!(deployed.body["variables"], json!(["STRIPE_KEY", "staging/STRIPE_KEY"]));
  let listed = app.get(&format!("{here}/variables"), &cookie).await;
  let stripe = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|row| row["name"] == "STRIPE_KEY" && row["environment"].is_null())
    .cloned()
    .unwrap();
  assert_eq!(
    (&stripe["kind"], &stripe["store"], &stripe["reference"]),
    (&json!("secret"), &json!("vault-prod"), &json!("web/stripe#api_key"))
  );

  // A kept secret goes in no file; a store reference does, and reads back.
  let kept = app
    .post(
      &format!("{here}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "SIGNING_KEY", "value": "kept-in-ferricheck" }),
    )
    .await;
  assert_eq!(kept.status, StatusCode::CREATED, "{}", kept.body);
  let exported = app.post(&format!("{here}/export"), &cookie, json!({})).await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  assert_eq!(exported.body["secrets"], declaration["secrets"]);
  assert_eq!(
    exported.body["environments"]["staging"]["secrets"],
    declaration["environments"]["staging"]["secrets"]
  );
  assert!(!exported.body.to_string().contains("SIGNING_KEY"), "{}", exported.body);
  let again = app
    .post(&format!("{here}/deploy"), &cookie, exported.body.clone())
    .await;
  assert_eq!(again.status, StatusCode::OK, "{}", again.body);
  assert_eq!(again.body["variables"], json!([]), "an export deploys back as it was");

  // A declaration never replaces a kept secret, and carries no value.
  let replaced = app
    .post(
      &format!("{here}/deploy"),
      &cookie,
      json!({ "secrets": { "SIGNING_KEY": { "store": "vault-prod", "reference": "web/signing" } }, "checks": [] }),
    )
    .await;
  assert_eq!(replaced.status, StatusCode::CONFLICT, "{}", replaced.body);
  assert!(
    replaced.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("whose value ferricheck keeps")
  );
  let valued = app
    .post(
      &format!("{here}/deploy"),
      &cookie,
      json!({ "secrets": { "API_TOKEN": { "store": "vault-prod", "reference": "web/api", "value": "t0k3n" } }, "checks": [] }),
    )
    .await;
  assert!(valued.status.is_client_error(), "a value is refused: {}", valued.body);
}

/// Claims the next offered job and asks for it, answering the refusal and
/// the run it left.
async fn refused_claim(app: &TestApp, cookie: &str, base: &str, runner: &str, check: &str) -> (Value, Value) {
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 5, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
              "capabilities": common::every_job(5) }),
    )
    .await;
  let offer = &claimed.body["offers"][0];
  let refused = app
    .post(
      &format!("/runner/v1/jobs/{}/ack", offer["id"].as_str().unwrap()),
      offer["token"].as_str().unwrap(),
      json!({}),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  let runs = app
    .get(&format!("{base}/projects/web/checks/{check}/runs"), cookie)
    .await;
  (refused.body, runs.body["items"][0].clone())
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_store_serves_only_the_projects_it_is_shared_with(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let created = app
    .post(
      &format!("{base}/projects"),
      &cookie,
      json!({ "name": "Payments", "slug": "payments" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let seen = Seen::default();
  let vault_url = vault(seen.clone()).await;
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      trusting(
        json!({ "name": "vault-prod", "config": { "provider": "vault", "address": vault_url, "role": "ferricheck" } }),
      ),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["projects"], json!([]));
  let store = created.body["id"].as_str().unwrap().to_owned();
  let secret =
    |store: &str| json!({ "kind": "secret", "name": "STRIPE_KEY", "store": store, "reference": "web/stripe#api_key" });

  // Shared with no project, a store is the organization's own secrets'
  // alone, and a project hears of it as of a store that does not exist.
  for (project, store) in [("web", "vault-prod"), ("web", "vault-none"), ("payments", "vault-prod")] {
    let refused = app
      .post(&format!("{base}/projects/{project}/variables"), &cookie, secret(store))
      .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    assert_eq!(refused.body["error"]["field"], "store");
    assert_eq!(
      refused.body["error"]["message"],
      format!("no store named {store} is shared with this project")
    );
  }
  let deployed = app
    .post(
      &format!("{base}/projects/web/deploy"),
      &cookie,
      json!({ "secrets": { "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe#api_key" } }, "checks": [] }),
    )
    .await;
  assert_eq!(deployed.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", deployed.body);
  assert_eq!(
    deployed.body["error"]["message"],
    "no store named vault-prod is shared with this project"
  );

  let shared = app
    .request(
      Method::PATCH,
      &format!("{base}/secret-stores/{store}"),
      Some(&cookie),
      Some(json!({ "projects": ["web"] })),
    )
    .await;
  assert_eq!(shared.status, StatusCode::OK, "{}", shared.body);
  assert_eq!(shared.body["projects"][0]["slug"], "web");
  assert_eq!(shared.body["projects"].as_array().unwrap().len(), 1);
  let variable = app
    .post(&format!("{base}/projects/web/variables"), &cookie, secret("vault-prod"))
    .await;
  assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
  let variable = variable.body["id"].as_str().unwrap().to_owned();
  let refused = app
    .post(
      &format!("{base}/projects/payments/variables"),
      &cookie,
      secret("vault-prod"),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  let env = claimed_values(&app, &cookie, &base, "web", &location, &runner, &["STRIPE_KEY"]).await;
  assert_eq!(env["STRIPE_KEY"], "vault-example-value");

  // The organization's own secrets read from it in every project, shared
  // or not.
  let own = app
    .post(&format!("{base}/variables"), &cookie, secret("vault-prod"))
    .await;
  assert_eq!(own.status, StatusCode::CREATED, "{}", own.body);
  let env = claimed_values(&app, &cookie, &base, "payments", &location, &runner, &["STRIPE_KEY"]).await;
  assert_eq!(env["STRIPE_KEY"], "vault-example-value");

  // A sealed value replaces the reference, then the store is taken back:
  // the reference cannot be restored, and nothing reads it at a claim.
  let replaced = app
    .request(
      Method::PATCH,
      &format!("{base}/projects/web/variables/{variable}"),
      Some(&cookie),
      Some(json!({ "value": "sk-kept" })),
    )
    .await;
  assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
  let unshared = app
    .request(
      Method::PATCH,
      &format!("{base}/secret-stores/{store}"),
      Some(&cookie),
      Some(json!({ "projects": [] })),
    )
    .await;
  assert_eq!(unshared.status, StatusCode::OK, "{}", unshared.body);
  let restored = app
    .post(
      &format!("{base}/projects/web/variables/{variable}/versions/1/restore"),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(restored.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", restored.body);
  assert_eq!(
    restored.body["error"]["message"],
    "the store is no longer shared with this project"
  );

  // A reference written while the store was shared stops reading as soon
  // as it is not, before the store is asked anything.
  app
    .request(
      Method::PATCH,
      &format!("{base}/secret-stores/{store}"),
      Some(&cookie),
      Some(json!({ "projects": ["web"] })),
    )
    .await;
  let restored = app
    .post(
      &format!("{base}/projects/web/variables/{variable}/versions/1/restore"),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  app
    .request(
      Method::PATCH,
      &format!("{base}/secret-stores/{store}"),
      Some(&cookie),
      Some(json!({ "projects": [] })),
    )
    .await;
  let logins = seen.lock().unwrap().len();
  let check = app
    .post(
      &format!("{base}/projects/web/checks"),
      &cookie,
      json!({ "name": "Payments", "kind": "http", "intervalSeconds": 300, "locations": [location],
              "config": { "url": "https://example.com", "headers": [{ "name": "X", "value": "{{STRIPE_KEY}}" }] } }),
    )
    .await;
  let check = check.body["id"].as_str().unwrap().to_owned();
  app
    .request(
      Method::POST,
      &format!("{base}/projects/web/checks/{check}/run"),
      Some(&cookie),
      None,
    )
    .await;
  let (refusal, run) = refused_claim(&app, &cookie, &base, &runner, &check).await;
  assert!(refusal["env"].is_null(), "nothing is sent: {refusal}");
  assert_eq!(run["errorCause"], "configuration", "{run}");
  assert_eq!(
    run["error"],
    "STRIPE_KEY could not be read from vault-prod: the store is not shared with this project"
  );
  assert_eq!(seen.lock().unwrap().len(), logins, "the store was not asked");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_kept_token_goes_only_where_it_was_given_for(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let refused = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      json!({ "name": "vault-plain", "config": { "provider": "vault", "address": "http://vault.example.com", "role": "ferricheck" } }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "config.address");
  assert_eq!(
    refused.body["error"]["message"],
    "http://vault.example.com is not an https address"
  );

  let op_url = onepassword().await;
  let elsewhere: Seen = Seen::default();
  let heard = elsewhere.clone();
  let elsewhere_url = serve(Router::new().fallback(move |headers: HeaderMap| {
    let heard = heard.clone();
    async move {
      heard.lock().unwrap().push(
        headers
          .get("authorization")
          .and_then(|value| value.to_str().ok())
          .unwrap_or_default()
          .to_owned(),
      );
      reply(
        StatusCode::UNAUTHORIZED,
        json!({ "status": 401, "message": "Invalid token" }),
      )
    }
  }))
  .await;
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      trusting(
        json!({ "name": "op-prod", "config": { "provider": "onepassword", "address": op_url },
                       "token": "op-connect-token" }),
      ),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let store = format!("{base}/secret-stores/{}", created.body["id"].as_str().unwrap());
  let change = |body: Value| app.request(Method::PATCH, &store, Some(&cookie), Some(body));

  for moved in [
    trusting(json!({ "config": { "provider": "onepassword", "address": elsewhere_url } })),
    json!({ "config": { "provider": "onepassword", "address": op_url } }),
  ] {
    let refused = change(moved).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    assert_eq!(refused.body["error"]["field"], "token", "{}", refused.body);
  }
  for kept in [
    json!({ "cacheSeconds": 60 }),
    trusting(json!({ "config": { "provider": "onepassword", "address": op_url } })),
  ] {
    let changed = change(kept).await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(changed.body["hasToken"], true);
  }
  let tested = app
    .post(
      &format!("{store}/test"),
      &cookie,
      json!({ "reference": "Production/Stripe" }),
    )
    .await;
  assert_eq!(tested.body["ok"], true, "{}", tested.body);

  let moved = change(trusting(
    json!({ "config": { "provider": "onepassword", "address": elsewhere_url },
                                      "token": "elsewhere-token" }),
  ))
  .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  let tested = app
    .post(
      &format!("{store}/test"),
      &cookie,
      json!({ "reference": "Production/Stripe" }),
    )
    .await;
  assert_eq!(tested.body["ok"], false, "{}", tested.body);
  let heard = elsewhere.lock().unwrap().clone();
  assert_ne!(heard, Vec::<String>::new(), "the new address was asked");
  assert!(
    heard
      .iter()
      .all(|authorization| authorization == "Bearer elsewhere-token"),
    "{heard:?}"
  );
}
