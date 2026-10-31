//! Reading a secret from the customer's own store when a job that reads it
//! is claimed. Vault (KV version 2) and AWS Secrets Manager, each
//! trusting ferricheck's signed token (`issuer.rs`) or, for Vault, a token
//! kept sealed. A value is kept in this replica's memory for the store's
//! cache time and never written anywhere.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use hmac::{Hmac, KeyInit as _, Mac as _};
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
    }
  }

  /// The audience ferricheck's tokens carry for this store: what its trust
  /// setup must accept.
  #[must_use]
  pub const fn audience(&self) -> &'static str {
    match self {
      Self::Vault { .. } => "vault",
      Self::Aws { .. } => "sts.amazonaws.com",
    }
  }

  /// The checks a store's settings must pass before they are kept.
  pub fn validate(&self) -> Result<(), (&'static str, String)> {
    let url = |field: &'static str, text: &str| {
      url::Url::parse(text)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http"))
        .map(|_| ())
        .ok_or((field, format!("{text} is not an http or https address")))
    };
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
        if !region
          .chars()
          .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
          || region.is_empty()
        {
          return Err(("config.region", "a region like eu-west-1".to_owned()));
        }
        if !role_arn.starts_with("arn:aws") || !role_arn.contains(":role/") {
          return Err((
            "config.roleArn",
            "a role ARN like arn:aws:iam::123456789012:role/ferricheck".to_owned(),
          ));
        }
        for (field, endpoint) in [("config.endpoint", endpoint), ("config.stsEndpoint", sts_endpoint)] {
          if let Some(endpoint) = endpoint {
            url(field, endpoint)?;
          }
        }
      },
    }
    Ok(())
  }
}

/// Values fetched lately, by store and reference.
#[derive(Default)]
pub struct StoreCache {
  values: RwLock<HashMap<(Uuid, String), (String, Instant)>>,
}

impl StoreCache {
  /// Forgets a store's values, after its settings change or on request.
  pub async fn forget(&self, store: Uuid) {
    self.values.write().await.retain(|(id, _), _| *id != store);
  }
}

/// A store as a fetch needs it.
struct Store {
  config: StoreConfig,
  credential: Option<Vec<u8>>,
  cache_seconds: i32,
}

async fn load(state: &AppState, org: Uuid, store: Uuid) -> anyhow::Result<Store> {
  let row = sqlx::query!(
    "SELECT config, credential, cache_seconds FROM secret_stores WHERE id = $1 AND org_id = $2",
    store,
    org
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| anyhow!("the store was deleted"))?;
  Ok(Store {
    config: serde_json::from_value(row.config)?,
    credential: row.credential,
    cache_seconds: row.cache_seconds,
  })
}

/// The value `reference` names in `org`'s store `store`, from this
/// replica's cache while it is fresh. The error is a sentence for the run.
pub async fn fetch(state: &AppState, org: Uuid, store: Uuid, reference: &str) -> Result<String, String> {
  let key = (store, reference.to_owned());
  let loaded = load(state, org, store).await.map_err(|error| format!("{error:#}"))?;
  if let Some((value, at)) = state.stores.values.read().await.get(&key)
    && at.elapsed() < Duration::from_secs(u64::try_from(loaded.cache_seconds).unwrap_or(0))
  {
    return Ok(value.clone());
  }
  let fetched = read(state, org, store, &loaded, reference).await;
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
    Some(reference) => read(state, org, store, &loaded, reference).await.map(|_| ()),
    None => sign_in(state, org, store, &loaded).await.map(|_| ()),
  }
}

/// What signing in gives: a Vault token, or AWS credentials.
enum Session {
  Vault(String),
  Aws(AwsCredentials),
}

async fn sign_in(state: &AppState, org: Uuid, store: Uuid, loaded: &Store) -> anyhow::Result<Session> {
  match &loaded.config {
    StoreConfig::Vault {
      address,
      role,
      auth_path,
      namespace,
      ..
    } => {
      if let Some(role) = role {
        let jwt = state.issuer.token(state, org, store, loaded.config.audience()).await?;
        let mut request = state
          .egress
          .post(format!("{}/v1/auth/{auth_path}/login", address.trim_end_matches('/')))
          .json(&json!({ "role": role, "jwt": jwt }));
        if let Some(namespace) = namespace {
          request = request.header("X-Vault-Namespace", namespace);
        }
        let answer = answer(request.send().await?).await?;
        let token = answer["auth"]["client_token"]
          .as_str()
          .ok_or_else(|| anyhow!("Vault's login answered without a token"))?;
        return Ok(Session::Vault(token.to_owned()));
      }
      let sealed = loaded
        .credential
        .as_ref()
        .ok_or_else(|| anyhow!("the store has neither a role nor a token"))?;
      let token = String::from_utf8(state.keys.open(org, Purpose::SecretStore, sealed).await?)?;
      Ok(Session::Vault(token))
    },
    StoreConfig::Aws {
      region,
      role_arn,
      sts_endpoint,
      ..
    } => {
      let jwt = state.issuer.token(state, org, store, loaded.config.audience()).await?;
      let sts = sts_endpoint
        .clone()
        .unwrap_or_else(|| format!("https://sts.{region}.amazonaws.com"));
      let response = state
        .egress
        .post(sts.trim_end_matches('/').to_owned() + "/")
        .form(&[
          ("Action", "AssumeRoleWithWebIdentity"),
          ("Version", "2011-06-15"),
          ("RoleArn", role_arn.as_str()),
          ("RoleSessionName", &format!("ferricheck-{store}")),
          ("WebIdentityToken", &jwt),
          ("DurationSeconds", "900"),
        ])
        .send()
        .await?;
      let status = response.status();
      let body = response.text().await?;
      if !status.is_success() {
        bail!(
          "STS refused the role: {}",
          xml(&body, "Message").unwrap_or(status.as_str())
        );
      }
      Ok(Session::Aws(AwsCredentials {
        access_key: xml(&body, "AccessKeyId")
          .context("STS answered without credentials")?
          .to_owned(),
        secret_key: xml(&body, "SecretAccessKey")
          .context("STS answered without credentials")?
          .to_owned(),
        session_token: xml(&body, "SessionToken")
          .context("STS answered without credentials")?
          .to_owned(),
      }))
    },
  }
}

async fn read(state: &AppState, org: Uuid, store: Uuid, loaded: &Store, reference: &str) -> anyhow::Result<String> {
  let (path, field) = match reference.split_once('#') {
    Some((path, field)) => (path, Some(field)),
    None => (reference, None),
  };
  let session = sign_in(state, org, store, loaded).await?;
  match (&loaded.config, session) {
    (
      StoreConfig::Vault {
        address,
        mount,
        namespace,
        ..
      },
      Session::Vault(token),
    ) => {
      let mut request = state
        .egress
        .get(format!(
          "{}/v1/{mount}/data/{}",
          address.trim_end_matches('/'),
          path.trim_start_matches('/')
        ))
        .header("X-Vault-Token", token);
      if let Some(namespace) = namespace {
        request = request.header("X-Vault-Namespace", namespace);
      }
      let answer = answer(request.send().await?).await?;
      pick(&answer["data"]["data"], field, path)
    },
    (StoreConfig::Aws { region, endpoint, .. }, Session::Aws(credentials)) => {
      let host = endpoint
        .clone()
        .unwrap_or_else(|| format!("https://secretsmanager.{region}.amazonaws.com"));
      let url = url::Url::parse(&host)?;
      let body = serde_json::to_vec(&json!({ "SecretId": path }))?;
      let headers = credentials.sign(&url, region, "secretsmanager", "secretsmanager.GetSecretValue", &body)?;
      let mut request = state.egress.post(url.as_str()).body(body);
      for (name, value) in headers {
        request = request.header(name, value);
      }
      let answer = answer(request.send().await?).await?;
      let text = answer["SecretString"]
        .as_str()
        .ok_or_else(|| anyhow!("the secret holds binary data, not text"))?;
      match field {
        None => Ok(text.to_owned()),
        Some(_) => pick(
          &serde_json::from_str(text).context("the secret is not JSON, so it has no fields")?,
          field,
          path,
        ),
      }
    },
    _ => bail!("the store answered for another provider"),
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

/// A JSON answer, or the store's own words for a refusal.
async fn answer(response: reqwest::Response) -> anyhow::Result<Value> {
  let status = response.status();
  let body: Value = response.json().await.unwrap_or(Value::Null);
  if status.is_success() {
    return Ok(body);
  }
  let said = body["errors"]
    .as_array()
    .and_then(|errors| errors.first())
    .and_then(Value::as_str)
    .or_else(|| body["message"].as_str())
    .or_else(|| body["Message"].as_str())
    .map_or_else(|| status.to_string(), str::to_owned);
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
