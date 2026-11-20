//! Trusting a CI provider's OIDC id tokens: GitHub Actions, GitLab CI,
//! Buildkite, or any issuer that publishes a discovery document and a key
//! set. A token is verified with the same machinery as single sign-on
//! (`oidc.rs`): asymmetric signatures only, the issuer pinned, the audience
//! required, expiry with a minute of skew. The issuer's keys are cached per
//! process and fetched again when a token names a key the cache lacks, so a
//! provider rotating its keys is followed without a restart.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use openidconnect::core::{
  CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
};
use openidconnect::{
  AsyncHttpClient, ClaimsVerificationError, ClientId, IdToken, IdTokenVerifier, IssuerUrl, JsonWebKeySetUrl, Nonce,
  SignatureVerificationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::oidc::{ALLOWED_ALGORITHMS, ExtraClaims, Http, error_chain};

/// Clocks on CI runners and on the control plane disagree by a little.
const SKEW: chrono::Duration = chrono::Duration::seconds(60);
const KEYS_TTL: Duration = Duration::from_hours(1);
/// A token naming an unknown key fetches the key set again, but no more
/// often than this per issuer, so forged key ids cannot make the control
/// plane hammer a provider.
const MIN_REFETCH: Duration = Duration::from_secs(30);

/// A JWT's header or payload, as JSON.
pub type Claims = Map<String, Value>;

type CiToken = IdToken<ExtraClaims, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CiProvider {
  Github,
  Gitlab,
  Buildkite,
  Custom,
}

impl CiProvider {
  pub const ALL: [Self; 4] = [Self::Github, Self::Gitlab, Self::Buildkite, Self::Custom];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Github => "github",
      Self::Gitlab => "gitlab",
      Self::Buildkite => "buildkite",
      Self::Custom => "custom",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|provider| provider.as_str() == text)
  }

  /// The issuer every token from this provider carries; GitLab's is the
  /// instance's own URL and only defaults to gitlab.com.
  #[must_use]
  pub const fn issuer(self) -> Option<&'static str> {
    match self {
      Self::Github => Some("https://token.actions.githubusercontent.com"),
      Self::Gitlab => Some("https://gitlab.com"),
      Self::Buildkite => Some("https://agent.buildkite.com"),
      Self::Custom => None,
    }
  }

  /// Whether the issuer is fixed, or the policy may name another (a
  /// self-managed GitLab, a custom issuer).
  #[must_use]
  pub const fn fixed_issuer(self) -> bool {
    matches!(self, Self::Github | Self::Buildkite)
  }

  /// Claims that say whose pipeline a token comes from. Every other claim
  /// (a branch, an environment) is the same string in anybody's pipeline,
  /// so a policy must pin one of these, or any repository on the provider
  /// could exchange tokens. A custom issuer's claims are its own, so any
  /// claim may pin it.
  #[must_use]
  pub const fn owner_claims(self) -> &'static [&'static str] {
    match self {
      Self::Github => &[
        "repository",
        "repository_id",
        "repository_owner",
        "repository_owner_id",
        "job_workflow_ref",
        "sub",
      ],
      Self::Gitlab => &["project_path", "project_id", "namespace_path", "namespace_id", "sub"],
      Self::Buildkite => &[
        "organization_slug",
        "organization_id",
        "pipeline_slug",
        "pipeline_id",
        "sub",
      ],
      Self::Custom => &[],
    }
  }

  /// The claims a policy usually conditions on, for the web app to offer.
  /// GitHub's numeric ids come first: they survive a repository or an
  /// owner being renamed, and a name freed by a rename can be taken by
  /// someone else.
  #[must_use]
  pub const fn suggested_claims(self) -> &'static [&'static str] {
    match self {
      Self::Github => &[
        "repository_id",
        "repository_owner_id",
        "repository",
        "repository_owner",
        "ref",
        "ref_type",
        "environment",
        "workflow",
        "job_workflow_ref",
        "event_name",
        "sub",
      ],
      Self::Gitlab => &[
        "project_path",
        "namespace_path",
        "ref",
        "ref_type",
        "ref_protected",
        "environment",
        "environment_protected",
        "pipeline_source",
        "sub",
      ],
      Self::Buildkite => &[
        "organization_slug",
        "pipeline_slug",
        "build_branch",
        "build_tag",
        "step_key",
        "build_source",
        "sub",
      ],
      Self::Custom => &["sub"],
    }
  }

  /// The one job run a token was issued to, in this provider's claims:
  /// every token that job exchanges names the same run, and no other job's
  /// does. `None` when the provider names no run (a custom issuer) or the
  /// token leaves out a claim the provider documents as always present.
  ///
  /// GitHub Actions has no job id claim: a job is its workflow run, that
  /// run's attempt and its check run (`check_run_id`, the job's own), in
  /// its repository. GitLab names the job (`job_id`) in its project, and
  /// Buildkite the job (`job_id`, a UUID) in its build.
  #[must_use]
  pub fn run(self, claims: &Map<String, Value>) -> Option<String> {
    let get = |name: &str| claim_text(claims, name);
    match self {
      Self::Github => Some(format!(
        "github:{}:{}:{}:{}",
        get("repository_id")?,
        get("run_id")?,
        get("run_attempt")?,
        // Older GitHub Enterprise Server tokens leave it out: the opener is
        // then the workflow run's attempt, every job of it alike.
        get("check_run_id").unwrap_or_default()
      )),
      Self::Gitlab => Some(format!("gitlab:{}:{}", get("project_id")?, get("job_id")?)),
      Self::Buildkite => Some(format!("buildkite:{}:{}", get("build_id")?, get("job_id")?)),
      Self::Custom => None,
    }
  }

  /// The repository, ref, environment and workflow a token's claims name,
  /// whichever claims this provider spells them with.
  #[must_use]
  pub fn summary(self, claims: &Map<String, Value>) -> Summary {
    let get = |name: &str| claim_text(claims, name);
    let (repository, git_ref, environment, workflow) = match self {
      Self::Github | Self::Custom => (get("repository"), get("ref"), get("environment"), get("workflow")),
      Self::Gitlab => (
        get("project_path"),
        get("ref"),
        get("environment"),
        get("pipeline_source"),
      ),
      Self::Buildkite => (
        match (get("organization_slug"), get("pipeline_slug")) {
          (Some(org), Some(pipeline)) => Some(format!("{org}/{pipeline}")),
          _ => None,
        },
        get("build_tag")
          .map(|tag| format!("refs/tags/{tag}"))
          .or_else(|| get("build_branch")),
        None,
        get("step_key"),
      ),
    };
    Summary {
      subject: get("sub").unwrap_or_default(),
      repository,
      git_ref,
      environment,
      workflow,
    }
  }
}

/// What an exchanged token was issued for, in words common to every
/// provider.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
  pub subject: String,
  pub repository: Option<String>,
  /// A branch or tag: `refs/heads/main` on GitHub, `main` on GitLab and
  /// Buildkite.
  #[serde(rename = "ref")]
  pub git_ref: Option<String>,
  pub environment: Option<String>,
  pub workflow: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Match {
  #[default]
  Exact,
  /// `*` stands for any run of characters, `/` included, and `?` for one.
  Glob,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
  pub claim: String,
  #[serde(default, rename = "match")]
  pub matching: Match,
  pub value: String,
}

impl Condition {
  #[must_use]
  pub fn holds(&self, claims: &Map<String, Value>) -> bool {
    claim_text(claims, &self.claim).is_some_and(|actual| match self.matching {
      Match::Exact => actual == self.value,
      Match::Glob => glob(&self.value, &actual),
    })
  }
}

/// The first condition `claims` fail, if any.
#[must_use]
pub fn unmet<'a>(conditions: &'a [Condition], claims: &Map<String, Value>) -> Option<&'a Condition> {
  conditions.iter().find(|condition| !condition.holds(claims))
}

/// A claim as text, when it is a string, a number or a boolean. GitLab
/// sends booleans as strings and Buildkite numbers as numbers, so both
/// compare as their text.
/// What a token exchanged under `policy` is opened things as: its job run
/// ([`CiProvider::run`]), so a later exchange by the same job reaches what
/// an earlier one opened and another job under the same policy does not.
/// Where the provider names no run, every token the policy issued to the
/// same subject is one opener.
#[must_use]
pub fn ci_job(policy: Uuid, provider: CiProvider, claims: &Map<String, Value>) -> Uuid {
  let run = provider
    .run(claims)
    .unwrap_or_else(|| format!("subject:{}", claim_text(claims, "sub").unwrap_or_default()));
  let digest = Sha256::digest(format!("{policy}\n{run}").as_bytes());
  let mut bytes = [0_u8; 16];
  bytes.copy_from_slice(&digest[..16]);
  Uuid::from_bytes(bytes)
}

#[must_use]
pub fn claim_text(claims: &Map<String, Value>, name: &str) -> Option<String> {
  match claims.get(name)? {
    Value::String(text) => Some(text.clone()),
    Value::Bool(flag) => Some(flag.to_string()),
    Value::Number(number) => Some(number.to_string()),
    _ => None,
  }
}

#[must_use]
pub fn glob(pattern: &str, text: &str) -> bool {
  let pattern: Vec<char> = pattern.chars().collect();
  let text: Vec<char> = text.chars().collect();
  let (mut p, mut t) = (0, 0);
  let mut star: Option<(usize, usize)> = None;
  while t < text.len() {
    match pattern.get(p) {
      Some('*') => {
        star = Some((p, t));
        p += 1;
      },
      Some('?') => {
        p += 1;
        t += 1;
      },
      Some(c) if *c == text[t] => {
        p += 1;
        t += 1;
      },
      _ => match star {
        Some((at, from)) => {
          p = at + 1;
          t = from + 1;
          star = Some((at, from + 1));
        },
        None => return false,
      },
    }
  }
  pattern[p..].iter().all(|c| *c == '*')
}

/// Why a token was refused.
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
  #[error("the token is not a signed JWT: {0}")]
  Malformed(String),
  #[error("the token is signed with {0}; only asymmetric signatures (RS, PS, ES, EdDSA) are accepted")]
  Algorithm(String),
  #[error("the token was issued by {0}, which no trust policy here trusts")]
  UnknownIssuer(String),
  #[error("the token's audience does not match the trust policy's: {0}")]
  Audience(String),
  #[error("the token has expired: {0}")]
  Expired(String),
  #[error("the token is not valid yet")]
  NotYetValid,
  #[error("the token's signature does not verify: {0}")]
  Signature(String),
  #[error("the issuer's keys could not be read: {0}")]
  Keys(String),
}

/// The header and payload of a JWT, read without verifying anything, to
/// find whose keys and which policies apply.
pub fn peek(token: &str) -> Result<(Claims, Claims), Refusal> {
  let mut parts = token.split('.');
  let (Some(header), Some(payload), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
    return Err(Refusal::Malformed("expected three dot-separated parts".to_owned()));
  };
  let decode = |part: &str| -> Result<Claims, Refusal> {
    let bytes = URL_SAFE_NO_PAD
      .decode(part.trim_end_matches('='))
      .map_err(|e| Refusal::Malformed(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| Refusal::Malformed(e.to_string()))
  };
  let header = decode(header)?;
  let alg = header.get("alg").and_then(Value::as_str).unwrap_or("none");
  if alg.eq_ignore_ascii_case("none") || alg.to_ascii_uppercase().starts_with("HS") {
    return Err(Refusal::Algorithm(alg.to_owned()));
  }
  Ok((header, decode(payload)?))
}

struct Keys {
  set: CoreJsonWebKeySet,
  fetched: Instant,
}

/// Each issuer's key set, as last fetched.
#[derive(Default)]
pub struct KeyCache(parking_lot::Mutex<HashMap<String, Keys>>);

#[derive(Deserialize)]
struct Discovery {
  issuer: String,
  jwks_uri: String,
}

impl KeyCache {
  fn cached(&self, issuer: &str) -> Option<(CoreJsonWebKeySet, Instant)> {
    self.0.lock().get(issuer).map(|keys| (keys.set.clone(), keys.fetched))
  }

  /// The issuer's keys: cached unless stale or `refresh`, which a fetch
  /// within the last [`MIN_REFETCH`] satisfies.
  async fn keys(
    &self,
    http: &crate::egress::Egress,
    issuer: &str,
    refresh: bool,
  ) -> Result<CoreJsonWebKeySet, Refusal> {
    if let Some((set, fetched)) = self.cached(issuer) {
      let fresh = fetched.elapsed() < KEYS_TTL;
      if fresh && (!refresh || fetched.elapsed() < MIN_REFETCH) {
        return Ok(set);
      }
    }
    let set = fetch_keys(http, issuer).await?;
    self.0.lock().insert(
      issuer.to_owned(),
      Keys {
        set: set.clone(),
        fetched: Instant::now(),
      },
    );
    Ok(set)
  }

  /// Reads the issuer's discovery document and keys, so a policy naming an
  /// issuer that publishes neither is refused when it is saved.
  pub async fn check_issuer(&self, http: &crate::egress::Egress, issuer: &str) -> Result<(), Refusal> {
    self.keys(http, issuer, true).await.map(|_| ())
  }
}

/// The discovery document, which must name the issuer exactly, then the key
/// set it points at. Both through the egress client: a custom issuer is a
/// URL a customer typed.
async fn fetch_keys(http: &crate::egress::Egress, issuer: &str) -> Result<CoreJsonWebKeySet, Refusal> {
  let url = format!("{issuer}/.well-known/openid-configuration");
  let request = http::Request::builder()
    .method(http::Method::GET)
    .uri(&url)
    .header(http::header::ACCEPT, "application/json")
    .body(Vec::new())
    .map_err(|e| Refusal::Keys(e.to_string()))?;
  let response = Http(http)
    .call(request)
    .await
    .map_err(|e| Refusal::Keys(format!("{url}: {}", error_chain(&e))))?;
  if !response.status().is_success() {
    return Err(Refusal::Keys(format!("{url} answered {}", response.status())));
  }
  let discovery: Discovery =
    serde_json::from_slice(response.body()).map_err(|e| Refusal::Keys(format!("{url}: {e}")))?;
  if discovery.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
    return Err(Refusal::Keys(format!(
      "the discovery document names the issuer {}, not {issuer}",
      discovery.issuer
    )));
  }
  let jwks = JsonWebKeySetUrl::new(discovery.jwks_uri).map_err(|e| Refusal::Keys(e.to_string()))?;
  CoreJsonWebKeySet::fetch_async(&jwks, &Http(http))
    .await
    .map_err(|e| Refusal::Keys(error_chain(&e)))
}

/// Verifies `token` as issued by `issuer` for `audience` and returns its
/// claims. A token naming a key the cached set lacks fetches the set again
/// once, so a rotation is followed.
pub async fn verify(
  cache: &KeyCache,
  http: &crate::egress::Egress,
  token: &str,
  issuer: &str,
  audience: &str,
) -> Result<Map<String, Value>, Refusal> {
  let (_, payload) = peek(token)?;
  let parsed: CiToken = token
    .parse()
    .map_err(|e: serde_json::Error| Refusal::Malformed(e.to_string()))?;
  let now = Utc::now();
  let keys = cache.keys(http, issuer, false).await?;
  match check(&parsed, keys, issuer, audience, now) {
    Err(Refusal::Signature(reason)) if reason == NO_MATCHING_KEY => {
      let keys = cache.keys(http, issuer, true).await?;
      check(&parsed, keys, issuer, audience, now)?;
    },
    other => other?,
  }
  let not_before = payload.get("nbf").and_then(Value::as_i64);
  if not_before
    .and_then(|nbf| DateTime::from_timestamp(nbf, 0))
    .is_some_and(|nbf| nbf > now + SKEW)
  {
    return Err(Refusal::NotYetValid);
  }
  Ok(payload)
}

const NO_MATCHING_KEY: &str = "no published key matches";

fn check(
  token: &CiToken,
  keys: CoreJsonWebKeySet,
  issuer: &str,
  audience: &str,
  now: DateTime<Utc>,
) -> Result<(), Refusal> {
  let issuer_url = IssuerUrl::new(issuer.to_owned()).map_err(|e| Refusal::Keys(e.to_string()))?;
  let verifier = IdTokenVerifier::new_public_client(ClientId::new(audience.to_owned()), issuer_url, keys)
    .set_allowed_algs(ALLOWED_ALGORITHMS)
    .set_time_fn(move || now - SKEW)
    .set_issue_time_verifier_fn(move |issued| {
      if issued > now + SKEW {
        Err("the token was issued in the future".to_owned())
      } else {
        Ok(())
      }
    });
  token
    .claims(&verifier, |_: Option<&Nonce>| Ok(()))
    .map(|_| ())
    .map_err(|error| match error {
      ClaimsVerificationError::Expired(why) => Refusal::Expired(why),
      ClaimsVerificationError::InvalidAudience(why) => Refusal::Audience(why),
      ClaimsVerificationError::InvalidIssuer(why) => Refusal::UnknownIssuer(why),
      ClaimsVerificationError::SignatureVerification(SignatureVerificationError::NoMatchingKey) => {
        Refusal::Signature(NO_MATCHING_KEY.to_owned())
      },
      ClaimsVerificationError::SignatureVerification(
        SignatureVerificationError::DisallowedAlg(why) | SignatureVerificationError::UnsupportedAlg(why),
      ) => Refusal::Algorithm(why),
      other => Refusal::Signature(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
  use std::future::ready;

  #[test]
  fn a_job_is_one_run_in_each_provider_s_own_claims() {
    let claims = |value: serde_json::Value| value.as_object().unwrap().clone();
    let policy = Uuid::now_v7();
    let job = |provider: CiProvider, value: serde_json::Value| ci_job(policy, provider, &claims(value));
    let github = json!({ "repository_id": "1", "run_id": "100", "run_attempt": "1", "check_run_id": "7",
                         "jti": "a", "sub": "repo:acme/web:ref:refs/heads/main" });
    let mut again = github.clone();
    again["jti"] = json!("b");
    assert_eq!(job(CiProvider::Github, github.clone()), job(CiProvider::Github, again));
    for (claim, other) in [
      ("check_run_id", "8"),
      ("run_attempt", "2"),
      ("run_id", "101"),
      ("repository_id", "2"),
    ] {
      let mut elsewhere = github.clone();
      elsewhere[claim] = json!(other);
      assert_ne!(
        job(CiProvider::Github, github.clone()),
        job(CiProvider::Github, elsewhere),
        "{claim}"
      );
    }
    assert_ne!(
      ci_job(Uuid::now_v7(), CiProvider::Github, &claims(github.clone())),
      job(CiProvider::Github, github),
      "another policy's job"
    );
    let gitlab = json!({ "project_id": "5", "job_id": "900", "pipeline_id": "40", "sub": "project_path:acme/web" });
    let mut sibling = gitlab.clone();
    sibling["job_id"] = json!("901");
    assert_ne!(
      job(CiProvider::Gitlab, gitlab.clone()),
      job(CiProvider::Gitlab, sibling)
    );
    let buildkite = json!({ "build_id": "b1", "job_id": "j1", "sub": "organization:acme:pipeline:web" });
    let mut sibling = buildkite.clone();
    sibling["job_id"] = json!("j2");
    assert_ne!(
      job(CiProvider::Buildkite, buildkite.clone()),
      job(CiProvider::Buildkite, sibling)
    );
    // A custom issuer names no run: one opener per subject.
    let custom = json!({ "sub": "deploy", "jti": "a" });
    let mut later = custom.clone();
    later["jti"] = json!("b");
    assert_eq!(job(CiProvider::Custom, custom.clone()), job(CiProvider::Custom, later));
    assert_ne!(
      job(CiProvider::Custom, custom),
      job(CiProvider::Custom, json!({ "sub": "release" }))
    );
  }

  use axum::Json;
  use axum::routing::get;
  use serde_json::json;

  use super::*;

  /// An issuer at `ci.example.com`, served locally, whose discovery
  /// document points at `jwks_uri(issuer, port)`.
  async fn issuer(jwks_uri: fn(&str, u16) -> String) -> (String, crate::egress::Egress) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = format!("http://ci.example.com:{}", address.port());
    let document = json!({ "issuer": issuer, "jwks_uri": jwks_uri(&issuer, address.port()) });
    let app = axum::Router::new()
      .route("/.well-known/openid-configuration", get(move || ready(Json(document))))
      .route("/jwks", get(|| ready(Json(json!({ "keys": [] })))));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (issuer, crate::egress::Egress::resolving("ci.example.com", address))
  }

  #[tokio::test]
  async fn a_discovery_document_cannot_point_at_a_private_key_set() {
    let (named, egress) = issuer(|issuer, _| format!("{issuer}/jwks")).await;
    fetch_keys(&egress, &named).await.unwrap();

    let (literal, egress) = issuer(|_, port| format!("http://127.0.0.1:{port}/jwks")).await;
    let error = fetch_keys(&egress, &literal).await.unwrap_err();
    assert!(error.to_string().contains("127.0.0.1 is a private address"), "{error}");
  }

  #[test]
  fn globs_match_whole_values() {
    assert!(glob("refs/heads/*", "refs/heads/main"));
    assert!(glob("refs/heads/*", "refs/heads/release/1.2"));
    assert!(glob(
      "repo:acme/*:ref:refs/heads/main",
      "repo:acme/web:ref:refs/heads/main"
    ));
    assert!(glob("v?.*", "v1.2"));
    assert!(!glob("refs/heads/*", "refs/tags/v1"));
    assert!(!glob("main", "main2"));
    assert!(glob("*", ""));
    assert!(!glob("a*b*c", "a-b-d"));
  }

  #[test]
  fn conditions_compare_claims_as_text() {
    let claims = json!({ "ref": "refs/heads/main", "ref_protected": "true", "build_number": 42, "flag": true });
    let claims = claims.as_object().unwrap();
    let condition = |claim: &str, matching, value: &str| Condition {
      claim: claim.to_owned(),
      matching,
      value: value.to_owned(),
    };
    assert!(condition("ref", Match::Exact, "refs/heads/main").holds(claims));
    assert!(!condition("ref", Match::Exact, "main").holds(claims));
    assert!(condition("build_number", Match::Exact, "42").holds(claims));
    assert!(condition("flag", Match::Exact, "true").holds(claims));
    assert!(!condition("missing", Match::Glob, "*").holds(claims));
    let all = [
      condition("ref_protected", Match::Exact, "true"),
      condition("ref", Match::Glob, "refs/tags/*"),
    ];
    assert_eq!(unmet(&all, claims).map(|c| c.claim.as_str()), Some("ref"));
  }

  #[test]
  fn summaries_read_each_providers_claims() {
    let buildkite = json!({ "organization_slug": "acme", "pipeline_slug": "web", "build_branch": "main", "sub": "x" });
    let summary = CiProvider::Buildkite.summary(buildkite.as_object().unwrap());
    assert_eq!(summary.repository.as_deref(), Some("acme/web"));
    assert_eq!(summary.git_ref.as_deref(), Some("main"));
    let gitlab = json!({ "project_path": "acme/web", "ref": "main", "environment": "staging", "sub": "y" });
    let summary = CiProvider::Gitlab.summary(gitlab.as_object().unwrap());
    assert_eq!(summary.environment.as_deref(), Some("staging"));
  }

  #[test]
  fn unsigned_and_hmac_tokens_are_refused_before_anything_else() {
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let payload = part(json!({ "iss": "https://example.com" }));
    for alg in ["none", "HS256", "hs512"] {
      let token = format!("{}.{payload}.", part(json!({ "alg": alg })));
      assert!(matches!(peek(&token), Err(Refusal::Algorithm(_))), "{alg}");
    }
    let token = format!("{}.{payload}.c2ln", part(json!({ "alg": "RS256" })));
    assert_eq!(peek(&token).unwrap().1["iss"], "https://example.com");
    assert!(matches!(peek("a.b"), Err(Refusal::Malformed(_))));
  }
}
