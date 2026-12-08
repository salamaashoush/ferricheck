//! Reading a secret from the customer's own store when a job that reads it
//! is claimed: Vault (KV version 2), AWS Secrets Manager, GCP Secret
//! Manager, Azure Key Vault and 1Password Connect. All but 1Password trust
//! ferricheck's signed token (`issuer.rs`); a Vault token or a 1Password
//! Connect token may be kept sealed instead. A store is reached through
//! `state.egress`, or through one of a project's tunnels when it is on a
//! private network. A value is kept in this replica's memory for the
//! store's cache time and never written anywhere.

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use base64::Engine as _;
use hmac::{Hmac, KeyInit as _, Mac as _};
use http::{Method, StatusCode};
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use rustc_hash::FxHashMap;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::crypto::Purpose;
use crate::state::AppState;

/// Where a store is and how ferricheck signs in to it. Nothing secret.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum StoreConfig {
  /// Vault's KV secrets engine, version 2. A reference is
  /// `path/to/secret#key` under `mount`.
  Vault {
    /// `https://vault.example.com:8200`.
    address: String,
    /// The KV engine's mount, `secret` by default.
    #[serde(default = "default_mount")]
    mount: String,
    /// The JWT auth method's role that trusts ferricheck's tokens; absent
    /// when a token is kept instead.
    #[serde(default)]
    role: Option<String>,
    /// Where the JWT auth method is mounted, `jwt` by default.
    #[serde(default = "default_auth_path", rename = "authPath")]
    auth_path: String,
    /// A Vault Enterprise namespace.
    #[serde(default)]
    namespace: Option<String>,
  },
  /// AWS Secrets Manager. A reference is a secret's name or ARN, and
  /// `#key` for one field of a JSON secret.
  Aws {
    region: String,
    /// The role ferricheck's tokens assume, through an IAM OIDC
    /// identity provider for ferricheck's public URL.
    #[serde(rename = "roleArn")]
    role_arn: String,
    /// Another Secrets Manager endpoint, such as a VPC endpoint.
    #[serde(default)]
    endpoint: Option<String>,
    /// Another STS endpoint.
    #[serde(default, rename = "stsEndpoint")]
    sts_endpoint: Option<String>,
  },
  /// GCP Secret Manager. A reference is a secret's name in `project`, or
  /// its full resource name, with `/versions/N` for a version other than
  /// the latest and `#key` for one field of a JSON secret.
  Gcp {
    /// The workload identity pool provider that trusts ferricheck's
    /// tokens: `projects/123/locations/global/workloadIdentityPools/{pool}/providers/{provider}`.
    #[serde(rename = "workloadProvider")]
    workload_provider: String,
    /// The project a bare secret name is in.
    project: String,
    /// A service account the federated identity acts as; absent when the
    /// identity itself is granted access to the secrets.
    #[serde(default, rename = "serviceAccount")]
    service_account: Option<String>,
    /// Another Secret Manager endpoint, such as a regional one.
    #[serde(default)]
    endpoint: Option<String>,
    /// Another Security Token Service endpoint.
    #[serde(default, rename = "stsEndpoint")]
    sts_endpoint: Option<String>,
    /// Another IAM Credentials endpoint.
    #[serde(default, rename = "iamEndpoint")]
    iam_endpoint: Option<String>,
  },
  /// Azure Key Vault. A reference is a secret's name, with `/version` for
  /// a version other than the current one and `#key` for one field of a
  /// JSON secret.
  Azure {
    /// `https://acme.vault.azure.net`.
    #[serde(rename = "vaultUrl")]
    vault_url: String,
    /// The Microsoft Entra tenant.
    #[serde(rename = "tenantId")]
    tenant_id: String,
    /// The application whose federated credential trusts ferricheck's
    /// tokens.
    #[serde(rename = "clientId")]
    client_id: String,
    /// Another sign-in authority, such as a national cloud's.
    #[serde(default, rename = "authorityHost")]
    authority_host: Option<String>,
  },
  /// A 1Password Connect server, signed in to with a Connect token kept
  /// sealed. A reference is `vault/item#field`, by name or id, `password`
  /// when no field is named.
  Onepassword {
    /// `https://connect.example.com`.
    address: String,
  },
}

fn default_mount() -> String {
  "secret".to_owned()
}

fn default_auth_path() -> String {
  "jwt".to_owned()
}

impl StoreConfig {
  #[must_use]
  pub const fn provider(&self) -> &'static str {
    match self {
      Self::Vault { .. } => "vault",
      Self::Aws { .. } => "aws",
      Self::Gcp { .. } => "gcp",
      Self::Azure { .. } => "azure",
      Self::Onepassword { .. } => "onepassword",
    }
  }

  /// The audience ferricheck's tokens carry for this store, what its trust
  /// setup must accept; `None` for a provider that takes no such token.
  #[must_use]
  pub fn audience(&self) -> Option<String> {
    match self {
      Self::Vault { .. } => Some("vault".to_owned()),
      Self::Aws { .. } => Some("sts.amazonaws.com".to_owned()),
      // The audience a workload identity pool provider accepts when none
      // was configured: its own resource name as a URL.
      Self::Gcp { workload_provider, .. } => Some(format!("https://iam.googleapis.com/{workload_provider}")),
      Self::Azure { .. } => Some("api://AzureADTokenExchange".to_owned()),
      Self::Onepassword { .. } => None,
    }
  }

  /// Where a kept token is sent: Vault's or the Connect server's address;
  /// `None` for a provider that keeps none.
  #[must_use]
  pub fn token_address(&self) -> Option<&str> {
    match self {
      Self::Vault { address, .. } | Self::Onepassword { address } => Some(address),
      Self::Aws { .. } | Self::Gcp { .. } | Self::Azure { .. } => None,
    }
  }

  /// The checks a store's settings must pass before they are kept.
  pub fn validate(&self) -> Result<(), (&'static str, String)> {
    match self {
      Self::Vault { address, mount, .. } => {
        url("config.address", address)?;
        if mount.trim().is_empty() || mount.contains("..") {
          return Err(("config.mount", "a mount like secret".to_owned()));
        }
      },
      Self::Aws {
        region,
        role_arn,
        endpoint,
        sts_endpoint,
      } => {
        if !word(region) {
          return Err(("config.region", "a region like eu-west-1".to_owned()));
        }
        if !role_arn.starts_with("arn:aws") || !role_arn.contains(":role/") {
          return Err((
            "config.roleArn",
            "a role ARN like arn:aws:iam::123456789012:role/ferricheck".to_owned(),
          ));
        }
        optional_url("config.endpoint", endpoint.as_deref())?;
        optional_url("config.stsEndpoint", sts_endpoint.as_deref())?;
      },
      Self::Gcp {
        workload_provider,
        project,
        service_account,
        endpoint,
        sts_endpoint,
        iam_endpoint,
      } => {
        validate_gcp(workload_provider, project, service_account.as_deref())?;
        optional_url("config.endpoint", endpoint.as_deref())?;
        optional_url("config.stsEndpoint", sts_endpoint.as_deref())?;
        optional_url("config.iamEndpoint", iam_endpoint.as_deref())?;
      },
      Self::Azure {
        vault_url,
        tenant_id,
        client_id,
        authority_host,
      } => {
        url("config.vaultUrl", vault_url)?;
        let tenant = !tenant_id.is_empty()
          && tenant_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
        if !tenant {
          return Err((
            "config.tenantId",
            "a tenant id, or a domain like acme.onmicrosoft.com".to_owned(),
          ));
        }
        if Uuid::parse_str(client_id).is_err() {
          return Err(("config.clientId", "the application's client id, a GUID".to_owned()));
        }
        optional_url("config.authorityHost", authority_host.as_deref())?;
      },
      Self::Onepassword { address } => url("config.address", address)?,
    }
    Ok(())
  }
}

/// Every address of a store is sent a token, ferricheck's or a kept one, so
/// each is https.
fn url(field: &'static str, text: &str) -> Result<(), (&'static str, String)> {
  url::Url::parse(text)
    .ok()
    .filter(|url| url.scheme() == "https" && url.host().is_some())
    .map(|_| ())
    .ok_or((field, format!("{text} is not an https address")))
}

fn optional_url(field: &'static str, text: Option<&str>) -> Result<(), (&'static str, String)> {
  text.map_or(Ok(()), |text| url(field, text))
}

/// Lowercase letters, digits and dashes: a region, a pool, a project id.
fn word(text: &str) -> bool {
  !text.is_empty()
    && text
      .chars()
      .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn validate_gcp(
  workload_provider: &str,
  project: &str,
  service_account: Option<&str>,
) -> Result<(), (&'static str, String)> {
  let parts: Vec<&str> = workload_provider.split('/').collect();
  let shaped = matches!(
    parts.as_slice(),
    ["projects", number, "locations", "global", "workloadIdentityPools", pool, "providers", provider]
      if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) && word(pool) && word(provider)
  );
  if !shaped {
    return Err((
      "config.workloadProvider",
      "a provider like projects/123456789012/locations/global/workloadIdentityPools/ferricheck/providers/ferricheck"
        .to_owned(),
    ));
  }
  if !word(project) {
    return Err(("config.project", "a project id like acme-prod".to_owned()));
  }
  if service_account.is_some_and(|account| !account.contains('@') || account.contains('/')) {
    return Err((
      "config.serviceAccount",
      "a service account's email, ending in .iam.gserviceaccount.com".to_owned(),
    ));
  }
  Ok(())
}

/// Values fetched lately, by store and reference.
#[derive(Default)]
pub struct StoreCache {
  values: RwLock<FxHashMap<(Uuid, String), (String, Instant)>>,
}

impl StoreCache {
  /// Forgets a store's values, after its settings change or on request.
  pub async fn forget(&self, store: Uuid) {
    self.values.write().await.retain(|(id, _), _| *id != store);
  }
}

/// A store as a fetch needs it.
struct Store {
  id: Uuid,
  org: Uuid,
  config: StoreConfig,
  credential: Option<Vec<u8>>,
  cache_seconds: i32,
  /// The tunnel it is reached through, and the project that tunnel is
  /// one of.
  tunnel: Option<(Uuid, Uuid)>,
  ca_certificate: Option<String>,
}

async fn load(state: &AppState, org: Uuid, store: Uuid) -> anyhow::Result<Store> {
  let row = sqlx::query!(
    r#"SELECT s.config, s.credential, s.cache_seconds, s.tunnel_id, t.project_id AS "tunnel_project?",
              s.ca_certificate
       FROM secret_stores s LEFT JOIN tunnels t ON t.id = s.tunnel_id
       WHERE s.id = $1 AND s.org_id = $2"#,
    store,
    org
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| anyhow!("the store was deleted"))?;
  Ok(Store {
    id: store,
    org,
    config: serde_json::from_value(row.config)?,
    credential: row.credential,
    cache_seconds: row.cache_seconds,
    tunnel: row.tunnel_id.zip(row.tunnel_project),
    ca_certificate: row.ca_certificate,
  })
}

/// The value `reference` names in `org`'s store `store`, for a job in
/// `project`, from this replica's cache while it is fresh. `shared_with`
/// is the project whose secret names the store, none for the
/// organization's own: the store must still be shared with it, asked
/// before anything is read so a project the store was taken from learns
/// nothing of what the store holds. The error is a sentence for the run.
pub async fn fetch(
  state: &AppState,
  org: Uuid,
  store: Uuid,
  reference: &str,
  project: Option<Uuid>,
  shared_with: Option<Uuid>,
) -> Result<String, String> {
  let key = (store, reference.to_owned());
  if let Some(reader) = shared_with {
    let shared = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM secret_store_projects WHERE store_id = $1 AND project_id = $2) AS "shared!""#,
      store,
      reader
    )
    .fetch_one(&state.db)
    .await
    .map_err(|error| format!("{error:#}"))?;
    if !shared {
      return Err("the store is not shared with this project".to_owned());
    }
  }
  let loaded = load(state, org, store).await.map_err(|error| format!("{error:#}"))?;
  if let Some((_, owner)) = loaded.tunnel
    && project != Some(owner)
  {
    return Err(
      "the store is reached through another project's tunnel, and only that project's checks read from it".to_owned(),
    );
  }
  if let Some((value, at)) = state.stores.values.read().await.get(&key)
    && at.elapsed() < Duration::from_secs(u64::try_from(loaded.cache_seconds).unwrap_or(0))
  {
    return Ok(value.clone());
  }
  let fetched = read(state, &loaded, reference).await;
  let outcome = match &fetched {
    Ok(_) => {
      sqlx::query!(
        "UPDATE secret_stores SET last_fetch_at = now(), last_error = NULL, last_error_at = NULL WHERE id = $1",
        store
      )
      .execute(&state.db)
      .await
    },
    Err(error) => {
      sqlx::query!(
        "UPDATE secret_stores SET last_error = $2, last_error_at = now() WHERE id = $1",
        store,
        format!("{error:#}")
      )
      .execute(&state.db)
      .await
    },
  };
  if let Err(error) = outcome {
    tracing::warn!(%error, "recording a store fetch");
  }
  let value = fetched.map_err(|error| format!("{error:#}"))?;
  if loaded.cache_seconds > 0 {
    state
      .stores
      .values
      .write()
      .await
      .insert(key, (value.clone(), Instant::now()));
  }
  Ok(value)
}

/// Signs in to the store and, with a reference, reads it: what the store
/// page's Test does.
pub async fn test(state: &AppState, org: Uuid, store: Uuid, reference: Option<&str>) -> anyhow::Result<()> {
  let loaded = load(state, org, store).await?;
  match reference {
    Some(reference) => read(state, &loaded, reference).await.map(|_| ()),
    None => sign_in(state, &loaded).await.map(|_| ()),
  }
}

// ── reaching a store ──

/// One request to a store.
struct Call {
  method: Method,
  url: url::Url,
  headers: Vec<(&'static str, String)>,
  body: Vec<u8>,
}

impl Call {
  fn new(method: Method, url: &str) -> anyhow::Result<Self> {
    Ok(Self {
      method,
      url: url::Url::parse(url).with_context(|| format!("{url} is not an address"))?,
      headers: Vec::new(),
      body: Vec::new(),
    })
  }

  fn get(url: &str) -> anyhow::Result<Self> {
    Self::new(Method::GET, url)
  }

  fn json(url: &str, body: &Value) -> anyhow::Result<Self> {
    let mut call = Self::new(Method::POST, url)?;
    call.body = serde_json::to_vec(body)?;
    Ok(call.header("content-type", "application/json"))
  }

  fn form(url: &str, fields: &[(&str, &str)]) -> anyhow::Result<Self> {
    let mut call = Self::new(Method::POST, url)?;
    call.body = url::form_urlencoded::Serializer::new(String::new())
      .extend_pairs(fields)
      .finish()
      .into_bytes();
    Ok(call.header("content-type", "application/x-www-form-urlencoded"))
  }

  fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
    self.headers.push((name, value.into()));
    self
  }

  fn bearer(self, token: &str) -> Self {
    self.header("authorization", format!("Bearer {token}"))
  }
}

/// A store's answer, read whole.
struct Reply {
  status: StatusCode,
  body: Vec<u8>,
}

/// The most a store's answer may hold: secrets are small.
const MAX_REPLY: usize = 1 << 20;
/// How long a request through a tunnel may take, as `state.egress` allows.
const TUNNELLED: Duration = Duration::from_secs(15);

impl Store {
  /// Sends `call` to the store: through its tunnel, or out through
  /// `state.egress`, which refuses private addresses unless the operator
  /// allows them.
  async fn send(&self, state: &AppState, call: Call) -> anyhow::Result<Reply> {
    // A store saved before addresses had to be https is refused here too.
    if call.url.scheme() != "https" {
      bail!(
        "{} is not an https address; a store is reached only over https",
        call.url
      );
    }
    match self.tunnel {
      Some((tunnel, _)) => tokio::time::timeout(TUNNELLED, tunnelled(state, tunnel, self.roots()?, call))
        .await
        .map_err(|_| anyhow!("the store did not answer through the tunnel in time"))?,
      None => self.direct(state, call).await,
    }
  }

  async fn direct(&self, state: &AppState, call: Call) -> anyhow::Result<Reply> {
    let client = match &self.ca_certificate {
      None => state.egress.clone(),
      Some(pem) => crate::egress::Egress::trusting_with_policy(state.egress.policy().clone(), pem.as_bytes())?,
    };
    let mut request = client.request(call.method, call.url).body(call.body);
    for (name, value) in call.headers {
      request = request.header(name, value);
    }
    let mut response = request.send().await?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
      body.extend_from_slice(&chunk);
      if body.len() > MAX_REPLY {
        bail!("the store's answer is larger than {MAX_REPLY} bytes");
      }
    }
    Ok(Reply { status, body })
  }

  /// The roots a tunnelled store's certificate may chain to: the public
  /// ones and the store's own authority.
  fn roots(&self) -> anyhow::Result<Arc<rustls::ClientConfig>> {
    static BASE_ROOTS: LazyLock<rustls::RootCertStore> = LazyLock::new(|| rustls::RootCertStore {
      roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    });
    #[expect(
      deprecated,
      reason = "ferricheck uses rustls's ring crypto provider consistently across crates"
    )]
    static DEFAULT_TLS_PROVIDER: LazyLock<Arc<rustls::crypto::CryptoProvider>> =
      LazyLock::new(|| Arc::new(rustls::crypto::ring::default_provider()));
    static DEFAULT_STORE_TLS: LazyLock<Result<Arc<rustls::ClientConfig>, String>> = LazyLock::new(|| {
      rustls::ClientConfig::builder_with_provider(Arc::clone(&DEFAULT_TLS_PROVIDER))
        .with_safe_default_protocol_versions()
        .map(|builder| Arc::new(builder.with_root_certificates(BASE_ROOTS.clone()).with_no_client_auth()))
        .map_err(|error| error.to_string())
    });

    let Some(pem) = &self.ca_certificate else {
      return DEFAULT_STORE_TLS
        .as_ref()
        .map(Arc::clone)
        .map_err(|error| anyhow!("{error}"));
    };
    let mut roots = BASE_ROOTS.clone();
    for certificate in CertificateDer::pem_slice_iter(pem.as_bytes()) {
      roots.add(certificate.context("the store's CA certificate")?)?;
    }
    Ok(Arc::new(
      rustls::ClientConfig::builder_with_provider(Arc::clone(&DEFAULT_TLS_PROVIDER))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ))
  }
}

/// `call` over a connection one of `tunnel`'s agents opens, checked against
/// the tunnel's allowlist as a job's connections are. TLS is ferricheck's
/// own, end to end with the store; the tunnel carries bytes.
async fn tunnelled(
  state: &AppState,
  tunnel: Uuid,
  tls: Arc<rustls::ClientConfig>,
  call: Call,
) -> anyhow::Result<Reply> {
  let host = call
    .url
    .host_str()
    .context("the store's address has no host")?
    .trim_start_matches('[')
    .trim_end_matches(']')
    .to_owned();
  let port = call
    .url
    .port_or_known_default()
    .context("the store's address has no port")?;
  let list = state
    .tunnels
    .allowlist(state, tunnel)
    .await?
    .ok_or_else(|| anyhow!("the store's tunnel was deleted"))?;
  if !list.may_reach(&host, port) {
    bail!("{host}:{port} is not in the tunnel's allowlist");
  }
  let (sender, receiver) = state
    .tunnels
    .open(state, tunnel, &host, port, None)
    .await
    .map_err(|refusal| anyhow!("the tunnel did not reach {host}:{port}: {refusal}"))?;
  let (near, far) = tokio::io::duplex(64 * 1024);
  tokio::spawn(ferricheck_core::mux::pump(far, sender, receiver));
  let mut request = http::Request::builder()
    .method(call.method)
    .uri(match call.url.query() {
      Some(query) => format!("{}?{query}", call.url.path()),
      None => call.url.path().to_owned(),
    })
    .header(
      "host",
      match call.url.port() {
        Some(port) => format!("{}:{port}", call.url.host_str().unwrap_or_default()),
        None => call.url.host_str().unwrap_or_default().to_owned(),
      },
    )
    .header("user-agent", concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .header("content-length", call.body.len());
  for (name, value) in call.headers {
    request = request.header(name, value);
  }
  let request = request.body(Full::new(bytes::Bytes::from(call.body)))?;
  let name = ServerName::try_from(host.clone()).with_context(|| format!("{host} is not a TLS server name"))?;
  let stream = tokio_rustls::TlsConnector::from(tls)
    .connect(name, near)
    .await
    .context("TLS with the store")?;
  let response = exchange(stream, request).await?;
  let status = response.status();
  let body = http_body_util::Limited::new(response.into_body(), MAX_REPLY)
    .collect()
    .await
    .map_err(|error| anyhow!("reading the store's answer: {error}"))?
    .to_bytes()
    .to_vec();
  Ok(Reply { status, body })
}

async fn exchange<S>(
  io: S,
  request: http::Request<Full<bytes::Bytes>>,
) -> anyhow::Result<http::Response<hyper::body::Incoming>>
where
  S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
{
  let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await?;
  tokio::spawn(connection);
  Ok(sender.send_request(request).await?)
}

// ── signing in and reading ──

/// What signing in gives: a token for the store, or AWS credentials.
enum Session {
  Bearer(String),
  Aws(AwsCredentials),
}

impl Store {
  /// ferricheck's token for this store, for the audience its trust setup
  /// accepts.
  async fn token(&self, state: &AppState) -> anyhow::Result<String> {
    let audience = self
      .config
      .audience()
      .ok_or_else(|| anyhow!("the store takes no token of ferricheck's"))?;
    state.issuer.token(state, self.org, self.id, &audience).await
  }

  /// The token kept for the store, opened.
  async fn kept(&self, state: &AppState) -> anyhow::Result<String> {
    let sealed = self
      .credential
      .as_ref()
      .ok_or_else(|| anyhow!("the store keeps no token"))?;
    Ok(String::from_utf8(
      state.keys.open(self.org, Purpose::SecretStore, sealed).await?,
    )?)
  }
}

async fn sign_in(state: &AppState, loaded: &Store) -> anyhow::Result<Session> {
  match &loaded.config {
    StoreConfig::Vault {
      address,
      role: Some(role),
      auth_path,
      namespace,
      ..
    } => {
      let mut call = Call::json(
        &format!("{}/v1/auth/{auth_path}/login", address.trim_end_matches('/')),
        &json!({ "role": role, "jwt": loaded.token(state).await? }),
      )?;
      if let Some(namespace) = namespace {
        call = call.header("x-vault-namespace", namespace.clone());
      }
      let answer = answer(&loaded.send(state, call).await?)?;
      let token = answer["auth"]["client_token"]
        .as_str()
        .ok_or_else(|| anyhow!("Vault's login answered without a token"))?;
      Ok(Session::Bearer(token.to_owned()))
    },
    StoreConfig::Vault { role: None, .. } | StoreConfig::Onepassword { .. } => {
      Ok(Session::Bearer(loaded.kept(state).await?))
    },
    StoreConfig::Aws {
      region,
      role_arn,
      sts_endpoint,
      ..
    } => sign_in_aws(state, loaded, region, role_arn, sts_endpoint.as_deref()).await,
    StoreConfig::Gcp {
      workload_provider,
      service_account,
      sts_endpoint,
      iam_endpoint,
      ..
    } => {
      sign_in_gcp(
        state,
        loaded,
        workload_provider,
        service_account.as_deref(),
        sts_endpoint.as_deref(),
        iam_endpoint.as_deref(),
      )
      .await
    },
    StoreConfig::Azure {
      tenant_id,
      client_id,
      authority_host,
      ..
    } => {
      let authority = authority_host.as_deref().unwrap_or("https://login.microsoftonline.com");
      let jwt = loaded.token(state).await?;
      let answer = answer(
        &loaded
          .send(
            state,
            Call::form(
              &format!("{}/{tenant_id}/oauth2/v2.0/token", authority.trim_end_matches('/')),
              &[
                ("grant_type", "client_credentials"),
                ("client_id", client_id),
                ("scope", "https://vault.azure.net/.default"),
                (
                  "client_assertion_type",
                  "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                ),
                ("client_assertion", &jwt),
              ],
            )?,
          )
          .await?,
      )?;
      Ok(Session::Bearer(
        answer["access_token"]
          .as_str()
          .ok_or_else(|| anyhow!("Microsoft Entra answered without a token"))?
          .to_owned(),
      ))
    },
  }
}

/// `AssumeRoleWithWebIdentity` with ferricheck's token.
async fn sign_in_aws(
  state: &AppState,
  loaded: &Store,
  region: &str,
  role_arn: &str,
  sts_endpoint: Option<&str>,
) -> anyhow::Result<Session> {
  let jwt = loaded.token(state).await?;
  let sts = sts_endpoint.map_or_else(|| format!("https://sts.{region}.amazonaws.com"), str::to_owned);
  let reply = loaded
    .send(
      state,
      Call::form(
        &(sts.trim_end_matches('/').to_owned() + "/"),
        &[
          ("Action", "AssumeRoleWithWebIdentity"),
          ("Version", "2011-06-15"),
          ("RoleArn", role_arn),
          ("RoleSessionName", &format!("ferricheck-{}", loaded.id)),
          ("WebIdentityToken", &jwt),
          ("DurationSeconds", "900"),
        ],
      )?,
    )
    .await?;
  let body = String::from_utf8_lossy(&reply.body);
  if !reply.status.is_success() {
    bail!(
      "STS refused the role: {}",
      xml(&body, "Message").unwrap_or(reply.status.as_str())
    );
  }
  let field = |tag: &str| {
    xml(&body, tag)
      .map(str::to_owned)
      .context("STS answered without credentials")
  };
  Ok(Session::Aws(AwsCredentials {
    access_key: field("AccessKeyId")?,
    secret_key: field("SecretAccessKey")?,
    session_token: field("SessionToken")?,
  }))
}

/// Google's Security Token Service exchanges ferricheck's token for a
/// federated one, which acts as `service_account` when one is named.
async fn sign_in_gcp(
  state: &AppState,
  loaded: &Store,
  workload_provider: &str,
  service_account: Option<&str>,
  sts_endpoint: Option<&str>,
  iam_endpoint: Option<&str>,
) -> anyhow::Result<Session> {
  let sts = sts_endpoint.unwrap_or("https://sts.googleapis.com");
  let exchanged = answer(
    &loaded
      .send(
        state,
        Call::json(
          &format!("{}/v1/token", sts.trim_end_matches('/')),
          &json!({
            "grantType": "urn:ietf:params:oauth:grant-type:token-exchange",
            "audience": format!("//iam.googleapis.com/{workload_provider}"),
            "scope": GCP_SCOPE,
            "requestedTokenType": "urn:ietf:params:oauth:token-type:access_token",
            "subjectToken": loaded.token(state).await?,
            "subjectTokenType": "urn:ietf:params:oauth:token-type:jwt",
          }),
        )?,
      )
      .await?,
  )?;
  let federated = exchanged["access_token"]
    .as_str()
    .ok_or_else(|| anyhow!("Google's token exchange answered without a token"))?;
  let Some(account) = service_account else {
    return Ok(Session::Bearer(federated.to_owned()));
  };
  let iam = iam_endpoint.unwrap_or("https://iamcredentials.googleapis.com");
  let impersonated = answer(
    &loaded
      .send(
        state,
        Call::json(
          &format!(
            "{}/v1/projects/-/serviceAccounts/{account}:generateAccessToken",
            iam.trim_end_matches('/')
          ),
          &json!({ "scope": [GCP_SCOPE], "lifetime": "300s" }),
        )?
        .bearer(federated),
      )
      .await?,
  )?;
  Ok(Session::Bearer(
    impersonated["accessToken"]
      .as_str()
      .ok_or_else(|| anyhow!("{account} answered without a token"))?
      .to_owned(),
  ))
}

/// What a Google access token may do: Secret Manager reads need it.
const GCP_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Key Vault's REST API version.
const AZURE_API: &str = "2025-07-01";

async fn read(state: &AppState, loaded: &Store, reference: &str) -> anyhow::Result<String> {
  let (path, field) = match reference.split_once('#') {
    Some((path, field)) => (path, Some(field)),
    None => (reference, None),
  };
  let session = sign_in(state, loaded).await?;
  match (&loaded.config, session) {
    (
      StoreConfig::Vault {
        address,
        mount,
        namespace,
        ..
      },
      Session::Bearer(token),
    ) => {
      let mut call = Call::get(&format!(
        "{}/v1/{mount}/data/{}",
        address.trim_end_matches('/'),
        path.trim_start_matches('/')
      ))?
      .header("x-vault-token", token);
      if let Some(namespace) = namespace {
        call = call.header("x-vault-namespace", namespace.clone());
      }
      let answer = answer(&loaded.send(state, call).await?)?;
      pick(&answer["data"]["data"], field, path)
    },
    (StoreConfig::Aws { region, endpoint, .. }, Session::Aws(credentials)) => {
      let host = endpoint
        .clone()
        .unwrap_or_else(|| format!("https://secretsmanager.{region}.amazonaws.com"));
      let url = url::Url::parse(&host)?;
      let body = serde_json::to_vec(&json!({ "SecretId": path }))?;
      let mut call = Call::new(Method::POST, url.as_str())?;
      for (name, value) in credentials.sign(&url, region, "secretsmanager", "secretsmanager.GetSecretValue", &body)? {
        call = call.header(name, value);
      }
      call.body = body;
      let answer = answer(&loaded.send(state, call).await?)?;
      let text = answer["SecretString"]
        .as_str()
        .ok_or_else(|| anyhow!("the secret holds binary data, not text"))?;
      text_or_field(text, field, path)
    },
    (StoreConfig::Gcp { project, endpoint, .. }, Session::Bearer(token)) => {
      let text = read_gcp(state, loaded, &token, project, endpoint.as_deref(), path).await?;
      text_or_field(&text, field, path)
    },
    (StoreConfig::Azure { vault_url, .. }, Session::Bearer(token)) => {
      let answer = answer(
        &loaded
          .send(
            state,
            Call::get(&format!(
              "{}/secrets/{}?api-version={AZURE_API}",
              vault_url.trim_end_matches('/'),
              path.trim_matches('/')
            ))?
            .bearer(&token),
          )
          .await?,
      )?;
      let text = answer["value"]
        .as_str()
        .ok_or_else(|| anyhow!("{path} answered without a value"))?;
      text_or_field(text, field, path)
    },
    (StoreConfig::Onepassword { address }, Session::Bearer(token)) => {
      read_onepassword(state, loaded, &token, address, path, field.unwrap_or("password")).await
    },
    _ => bail!("the store answered for another provider"),
  }
}

/// A Secret Manager version's payload as text: `path` is a secret's name
/// in `project` or its full resource name, the latest version unless it
/// names one.
async fn read_gcp(
  state: &AppState,
  loaded: &Store,
  token: &str,
  project: &str,
  endpoint: Option<&str>,
  path: &str,
) -> anyhow::Result<String> {
  let mut name = if path.starts_with("projects/") {
    path.to_owned()
  } else {
    format!("projects/{project}/secrets/{path}")
  };
  if !name.contains("/versions/") {
    name.push_str("/versions/latest");
  }
  let host = endpoint.unwrap_or("https://secretmanager.googleapis.com");
  let answer = answer(
    &loaded
      .send(
        state,
        Call::get(&format!("{}/v1/{name}:access", host.trim_end_matches('/')))?.bearer(token),
      )
      .await?,
  )?;
  let data = answer["payload"]["data"]
    .as_str()
    .ok_or_else(|| anyhow!("{path} answered without a payload"))?;
  let bytes = base64::engine::general_purpose::STANDARD
    .decode(data)
    .context("the secret's payload is not base64")?;
  String::from_utf8(bytes).map_err(|_| anyhow!("the secret holds binary data, not text"))
}

/// One field of a 1Password item, `path` naming its vault and item.
async fn read_onepassword(
  state: &AppState,
  loaded: &Store,
  token: &str,
  address: &str,
  path: &str,
  wanted: &str,
) -> anyhow::Result<String> {
  let address = address.trim_end_matches('/');
  let (vault, item) = path
    .split_once('/')
    .filter(|(vault, item)| !vault.is_empty() && !item.is_empty() && !item.contains('/'))
    .ok_or_else(|| anyhow!("{path} is not vault/item"))?;
  let vault_id = onepassword_id(state, loaded, token, &format!("{address}/v1/vaults"), "name", vault).await?;
  let item_id = onepassword_id(
    state,
    loaded,
    token,
    &format!("{address}/v1/vaults/{vault_id}/items"),
    "title",
    item,
  )
  .await?;
  let item = answer(
    &loaded
      .send(
        state,
        Call::get(&format!("{address}/v1/vaults/{vault_id}/items/{item_id}"))?.bearer(token),
      )
      .await?,
  )?;
  item["fields"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|candidate| candidate["label"] == wanted || candidate["id"] == wanted)
    .and_then(|found| found["value"].as_str())
    .map(str::to_owned)
    .ok_or_else(|| anyhow!("{path} has no field {wanted}"))
}

/// A 1Password vault's or item's id, from its id or its name.
async fn onepassword_id(
  state: &AppState,
  loaded: &Store,
  token: &str,
  list: &str,
  attribute: &str,
  wanted: &str,
) -> anyhow::Result<String> {
  // 1Password's ids are 26 lowercase letters and digits.
  if wanted.len() == 26 && wanted.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
    return Ok(wanted.to_owned());
  }
  let mut url = url::Url::parse(list)?;
  url
    .query_pairs_mut()
    .append_pair("filter", &format!("{attribute} eq \"{}\"", wanted.replace('"', "\\\"")));
  let found = answer(&loaded.send(state, Call::get(url.as_str())?.bearer(token)).await?)?;
  match found.as_array().map(Vec::as_slice) {
    Some([only]) => only["id"]
      .as_str()
      .map(str::to_owned)
      .ok_or_else(|| anyhow!("1Password answered without an id for {wanted}")),
    Some([]) | None => bail!("1Password has nothing named {wanted}"),
    Some(many) => bail!("1Password has {} things named {wanted}; name it by id", many.len()),
  }
}

/// A secret's text, or one field of it as JSON.
fn text_or_field(text: &str, field: Option<&str>, path: &str) -> anyhow::Result<String> {
  match field {
    None => Ok(text.to_owned()),
    Some(_) => pick(
      &serde_json::from_str(text).context("the secret is not JSON, so it has no fields")?,
      field,
      path,
    ),
  }
}

/// One field of a secret's fields, or its only one.
fn pick(fields: &Value, field: Option<&str>, path: &str) -> anyhow::Result<String> {
  let fields = fields.as_object().ok_or_else(|| anyhow!("{path} holds no fields"))?;
  let value = match field {
    Some(field) => fields
      .get(field)
      .ok_or_else(|| anyhow!("{path} has no field {field}"))?,
    None if fields.len() == 1 => fields.values().next().unwrap_or(&Value::Null),
    None => bail!("{path} has {} fields; name one after #", fields.len()),
  };
  Ok(match value {
    Value::String(text) => text.clone(),
    other => other.to_string(),
  })
}

/// A JSON answer, or the store's own words for a refusal: Vault's
/// `errors`, Google's and Azure's `error.message`, an OAuth
/// `error_description`, 1Password's and AWS's `message`.
fn answer(reply: &Reply) -> anyhow::Result<Value> {
  let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
  if reply.status.is_success() {
    return Ok(body);
  }
  let said = body["errors"]
    .as_array()
    .and_then(|errors| errors.first())
    .and_then(Value::as_str)
    .or_else(|| body["error"]["message"].as_str())
    .or_else(|| body["error_description"].as_str())
    .or_else(|| body["message"].as_str())
    .or_else(|| body["Message"].as_str())
    .map_or_else(|| reply.status.to_string(), str::to_owned);
  bail!("{said}")
}

/// The text of the first `<tag>` in an XML answer.
fn xml<'a>(body: &'a str, tag: &str) -> Option<&'a str> {
  let start = body.find(&format!("<{tag}>"))? + tag.len() + 2;
  let end = body[start..].find(&format!("</{tag}>"))? + start;
  Some(&body[start..end])
}

struct AwsCredentials {
  access_key: String,
  secret_key: String,
  session_token: String,
}

fn hmac(key: &[u8], data: &str) -> anyhow::Result<Vec<u8>> {
  let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| anyhow!("an HMAC key"))?;
  mac.update(data.as_bytes());
  Ok(mac.finalize().into_bytes().to_vec())
}

impl AwsCredentials {
  /// The headers of an AWS Signature Version 4 `POST` of `body` to `url`.
  fn sign(
    &self,
    url: &url::Url,
    region: &str,
    service: &str,
    target: &str,
    body: &[u8],
  ) -> anyhow::Result<Vec<(&'static str, String)>> {
    let now = chrono::Utc::now();
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date = now.format("%Y%m%d").to_string();
    let host = match url.port() {
      Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
      None => url.host_str().unwrap_or_default().to_owned(),
    };
    let payload = hex::encode(Sha256::digest(body));
    let content_type = "application/x-amz-json-1.1";
    let signed = "content-type;host;x-amz-date;x-amz-security-token;x-amz-target";
    let canonical = format!(
      "POST\n{}\n\ncontent-type:{content_type}\nhost:{host}\nx-amz-date:{stamp}\nx-amz-security-token:{}\nx-amz-target:{target}\n\n{signed}\n{payload}",
      if url.path().is_empty() { "/" } else { url.path() },
      self.session_token,
    );
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let to_sign = format!(
      "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
      hex::encode(Sha256::digest(canonical.as_bytes()))
    );
    let mut key = hmac(format!("AWS4{}", self.secret_key).as_bytes(), &date)?;
    for part in [region, service, "aws4_request"] {
      key = hmac(&key, part)?;
    }
    let signature = hex::encode(hmac(&key, &to_sign)?);
    Ok(vec![
      ("content-type", content_type.to_owned()),
      ("x-amz-date", stamp),
      ("x-amz-security-token", self.session_token.clone()),
      ("x-amz-target", target.to_owned()),
      (
        "authorization",
        format!(
          "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
          self.access_key
        ),
      ),
    ])
  }
}

#[cfg(test)]
mod tests {
  use super::{pick, xml};
  use serde_json::json;

  #[test]
  fn reads_the_field_a_reference_names() {
    let fields = json!({ "api_key": "k", "port": 5432 });
    assert_eq!(pick(&fields, Some("api_key"), "web").unwrap(), "k");
    assert_eq!(pick(&fields, Some("port"), "web").unwrap(), "5432");
    assert!(pick(&fields, None, "web").unwrap_err().to_string().contains("2 fields"));
    assert_eq!(pick(&json!({ "only": "v" }), None, "web").unwrap(), "v");
    assert!(pick(&fields, Some("nope"), "web").is_err());
  }

  #[test]
  fn reads_sts_answers() {
    let body = "<AssumeRoleWithWebIdentityResponse><Credentials><AccessKeyId>AKIA</AccessKeyId></Credentials></AssumeRoleWithWebIdentityResponse>";
    assert_eq!(xml(body, "AccessKeyId"), Some("AKIA"));
    assert_eq!(xml(body, "SessionToken"), None);
  }
}
