//! Trust policies: which CI pipelines may exchange their OIDC id tokens for
//! a short-lived token in a project, with what scopes, and which of the
//! project's environments they may release secrets from. The exchange
//! itself is unauthenticated; the id token is the credential.

use std::collections::BTreeSet;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::required;
use crate::auth::{API_KEY_PREFIX, Client, ProjectAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path};
use crate::federation::{self, CiProvider, Condition, Match, Refusal, Summary};
use crate::limiter::{self, Quota};
use crate::scopes::{Scope, Scopes};
use crate::state::AppState;

/// How long an exchanged token lasts. A CI job that runs longer exchanges
/// a fresh id token, which the CLI does when a request is refused.
const TOKEN_MINUTES: i64 = 60;
const MAX_CONDITIONS: usize = 20;
/// What a CI pipeline may be granted: running and reading work, writing
/// checks for monitoring as code, and merging a branch's baselines once it
/// is merged. Never secrets, alerting, members or keys.
const GRANTABLE: [Scope; 8] = [
  Scope::ChecksRead,
  Scope::ChecksWrite,
  Scope::RunsTrigger,
  Scope::SuitesRun,
  Scope::SessionsRun,
  Scope::IncidentsRead,
  Scope::IncidentsWrite,
  Scope::VisualApprove,
];
/// Exchanges per minute for one organization, across every replica.
const EXCHANGE_QUOTA: Quota = Quota::per_minute("oidc", 600);

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_trust_policies, create_trust_policy))
    .routes(routes!(update_trust_policy, delete_trust_policy))
    .routes(routes!(exchange))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustPolicy {
  pub id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub provider: CiProvider,
  pub issuer: String,
  /// The `aud` the id token must carry.
  pub audience: String,
  /// Every one must hold for a token to be admitted.
  pub conditions: Vec<Condition>,
  pub scopes: Vec<Scope>,
  /// The project's environments whose secrets and variables tokens from
  /// this policy may release; the project's and organization's own values
  /// are released as to any key.
  pub environment_ids: Vec<Uuid>,
  pub enabled: bool,
  /// Exchanged tokens still live.
  pub live_tokens: i64,
  pub last_exchanged_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

struct PolicyRow {
  id: Uuid,
  project_id: Uuid,
  name: String,
  provider: String,
  issuer: String,
  audience: String,
  conditions: Value,
  scopes: Vec<String>,
  environment_ids: Vec<Uuid>,
  enabled: bool,
  live_tokens: i64,
  last_exchanged_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
}

impl TryFrom<PolicyRow> for TrustPolicy {
  type Error = ApiError;

  fn try_from(row: PolicyRow) -> Result<Self, Self::Error> {
    Ok(Self {
      id: row.id,
      project_id: row.project_id,
      name: row.name,
      provider: CiProvider::parse(&row.provider).unwrap_or(CiProvider::Custom),
      issuer: row.issuer,
      audience: row.audience,
      conditions: serde_json::from_value(row.conditions).map_err(anyhow::Error::from)?,
      scopes: row.scopes.iter().map(|scope| scope.parse()).collect::<Result<_, _>>()?,
      environment_ids: row.environment_ids,
      enabled: row.enabled,
      live_tokens: row.live_tokens,
      last_exchanged_at: row.last_exchanged_at,
      created_at: row.created_at,
      updated_at: row.updated_at,
    })
  }
}

/// A provider as the web app offers it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreset {
  pub provider: CiProvider,
  /// The issuer its tokens carry; absent for a custom issuer.
  pub issuer: Option<&'static str>,
  /// The issuer cannot be changed (GitHub, Buildkite); GitLab's can, for a
  /// self-managed instance.
  pub issuer_fixed: bool,
  /// Claims a policy usually conditions on.
  pub claims: Vec<&'static str>,
  /// A policy must pin one of these with an exact value or a pattern with
  /// a fixed start: they say whose pipeline the token comes from.
  pub owner_claims: Vec<&'static str>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustPolicies {
  pub policies: Vec<TrustPolicy>,
  pub presets: Vec<ProviderPreset>,
  /// The audience to configure in CI unless you pick another: this
  /// server's public URL.
  pub default_audience: String,
  pub grantable_scopes: Vec<Scope>,
}

/// Sets the environments whose values the policy's tokens may release.
async fn release(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  policy: Uuid,
  project: Uuid,
  environments: &[Uuid],
) -> sqlx::Result<()> {
  sqlx::query!(
    "DELETE FROM trust_policy_environments WHERE policy_id = $1 AND NOT (environment_id = ANY($2))",
    policy,
    environments
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO trust_policy_environments (policy_id, project_id, environment_id)
     SELECT $1, $2, unnest($3::uuid[]) ON CONFLICT DO NOTHING",
    policy,
    project,
    environments
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

async fn policies(state: &AppState, project: Uuid, only: Option<Uuid>) -> ApiResult<Vec<TrustPolicy>> {
  let rows = sqlx::query_as!(
    PolicyRow,
    r#"SELECT p.id, p.project_id, p.name, p.provider, p.issuer, p.audience, p.conditions, p.scopes,
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id ORDER BY t.environment_id) AS "environment_ids!",
              p.enabled, p.created_at, p.updated_at,
              (SELECT count(*) FROM api_keys k WHERE k.trust_policy_id = p.id AND k.revoked_at IS NULL
                 AND k.expires_at > now()) AS "live_tokens!",
              (SELECT max(k.created_at) FROM api_keys k WHERE k.trust_policy_id = p.id) AS last_exchanged_at
       FROM trust_policies p WHERE p.project_id = $1 AND ($2::uuid IS NULL OR p.id = $2) ORDER BY p.name"#,
    project,
    only,
  )
  .fetch_all(&state.db)
  .await?;
  rows.into_iter().map(TrustPolicy::try_from).collect()
}

/// List CI trust policies.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/trust-policies", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = TrustPolicies)))]
async fn list_trust_policies(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<TrustPolicies>> {
  let project = access.project_id;
  Ok(Json(TrustPolicies {
    policies: policies(&state, project, None).await?,
    presets: CiProvider::ALL
      .into_iter()
      .map(|provider| ProviderPreset {
        provider,
        issuer: provider.issuer(),
        issuer_fixed: provider.fixed_issuer(),
        claims: provider.suggested_claims().to_vec(),
        owner_claims: provider.owner_claims().to_vec(),
      })
      .collect(),
    default_audience: state.config.public_origin(),
    grantable_scopes: GRANTABLE.to_vec(),
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustPolicyInput {
  pub name: String,
  pub provider: CiProvider,
  /// Required for a custom issuer; for GitLab, a self-managed instance's
  /// URL (gitlab.com when left out); fixed for GitHub and Buildkite.
  pub issuer: Option<String>,
  pub audience: String,
  pub conditions: Vec<Condition>,
  pub scopes: Vec<Scope>,
  #[serde(default)]
  pub environment_ids: Vec<Uuid>,
  #[serde(default = "yes")]
  pub enabled: bool,
}

const fn yes() -> bool {
  true
}

struct Valid {
  name: String,
  issuer: String,
  audience: String,
  conditions: Vec<Condition>,
  scopes: Vec<String>,
  environments: Vec<Uuid>,
}

fn valid_claim_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= 64
    && name
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn valid_conditions(provider: CiProvider, conditions: &[Condition]) -> ApiResult<Vec<Condition>> {
  if conditions.is_empty() || conditions.len() > MAX_CONDITIONS {
    return Err(ApiError::invalid(
      "conditions",
      format!("between 1 and {MAX_CONDITIONS} conditions"),
    ));
  }
  let mut cleaned = Vec::with_capacity(conditions.len());
  for (at, condition) in conditions.iter().enumerate() {
    let claim = condition.claim.trim();
    if !valid_claim_name(claim) {
      return Err(ApiError::invalid(
        format!("conditions.{at}.claim"),
        "a claim name such as repository or ref",
      ));
    }
    let value = condition.value.trim();
    if value.is_empty() || value.len() > 500 {
      return Err(ApiError::invalid(
        format!("conditions.{at}.value"),
        "a value of 1 to 500 characters",
      ));
    }
    cleaned.push(Condition {
      claim: claim.to_owned(),
      matching: condition.matching,
      value: value.to_owned(),
    });
  }
  // A pattern that starts with a wildcard pins nothing about the owner.
  let owners = provider.owner_claims();
  let pinned = cleaned.iter().any(|condition| {
    (owners.is_empty() || owners.contains(&condition.claim.as_str()))
      && (condition.matching == Match::Exact || !condition.value.starts_with(['*', '?']))
  });
  if !pinned {
    let which = if owners.is_empty() {
      "a claim".to_owned()
    } else {
      format!("one of {}", owners.join(", "))
    };
    return Err(ApiError::invalid(
      "conditions",
      format!(
        "pin whose pipeline may exchange tokens with a condition on {which}, exactly or by a pattern with a fixed start"
      ),
    ));
  }
  Ok(cleaned)
}

fn valid_issuer(state: &AppState, provider: CiProvider, given: Option<&str>) -> ApiResult<String> {
  let given = given.map(str::trim).filter(|issuer| !issuer.is_empty());
  let issuer = match (provider.issuer(), given) {
    (Some(preset), Some(issuer)) if provider.fixed_issuer() && issuer.trim_end_matches('/') != preset => {
      return Err(ApiError::invalid(
        "issuer",
        format!("{} tokens are issued by {preset}", provider.as_str()),
      ));
    },
    (Some(preset), None) => preset.to_owned(),
    (_, Some(issuer)) => issuer.trim_end_matches('/').to_owned(),
    (None, None) => return Err(ApiError::invalid("issuer", "a custom issuer needs its URL")),
  };
  let parsed = url::Url::parse(&issuer).map_err(|e| ApiError::invalid("issuer", format!("not a URL: {e}")))?;
  if parsed.scheme() != "https" && !state.config.allow_private_egress {
    return Err(ApiError::invalid("issuer", "the issuer must be an https URL"));
  }
  crate::egress::check_url(&issuer, state.config.allow_private_egress).map_err(|e| ApiError::invalid("issuer", e))?;
  Ok(issuer)
}

/// Refuses making, changing or deleting a policy whose tokens hold `scopes`
/// unless the caller could hold them all, as roles are refused to someone
/// who could not have given them.
fn may_give(access: &ProjectAccess, scopes: Scopes) -> ApiResult<()> {
  if Scopes::for_role(Role::from(access.role)).contains(scopes) {
    Ok(())
  } else {
    Err(ApiError::Forbidden("a trust policy cannot grant more than you hold"))
  }
}

/// A stored policy's scopes; a name no longer known grants nothing.
fn stored_scopes(names: &[String]) -> Scopes {
  let scopes: Vec<Scope> = names.iter().filter_map(|name| name.parse().ok()).collect();
  Scopes::of(&scopes)
}

async fn validate(state: &AppState, access: &ProjectAccess, input: &TrustPolicyInput) -> ApiResult<Valid> {
  let project = access.project_id;
  let name = required("name", &input.name, 80)?;
  let issuer = valid_issuer(state, input.provider, input.issuer.as_deref())?;
  let audience = required("audience", &input.audience, 255)?;
  let conditions = valid_conditions(input.provider, &input.conditions)?;
  if input.scopes.is_empty() {
    return Err(ApiError::invalid("scopes", "grant at least one scope"));
  }
  if let Some(scope) = input.scopes.iter().find(|scope| !GRANTABLE.contains(scope)) {
    return Err(ApiError::invalid("scopes", format!("a CI token cannot hold {scope}")));
  }
  let held = Scopes::of(&input.scopes);
  may_give(access, held)?;
  let environments: Vec<Uuid> = input
    .environment_ids
    .iter()
    .copied()
    .collect::<BTreeSet<_>>()
    .into_iter()
    .collect();
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM environments WHERE project_id = $1 AND id = ANY($2)"#,
    project,
    &environments
  )
  .fetch_one(&state.db)
  .await?;
  if usize::try_from(found).unwrap_or(0) != environments.len() {
    return Err(ApiError::invalid(
      "environmentIds",
      "every environment must be one of the project's",
    ));
  }
  if !input.provider.fixed_issuer() {
    state
      .ci_keys
      .check_issuer(&state.egress, &issuer)
      .await
      .map_err(|refusal| ApiError::invalid("issuer", refusal.to_string()))?;
  }
  Ok(Valid {
    name,
    issuer,
    audience,
    conditions,
    scopes: held
      .list()
      .into_iter()
      .filter(|scope| input.scopes.contains(scope))
      .map(|scope| scope.as_str().to_owned())
      .collect(),
    environments,
  })
}

fn described(input: &TrustPolicyInput, valid: &Valid) -> Value {
  json!({
    "provider": input.provider,
    "issuer": valid.issuer,
    "audience": valid.audience,
    "conditions": valid.conditions,
    "scopes": valid.scopes,
    "environmentIds": valid.environments,
    "enabled": input.enabled,
  })
}

/// Create a CI trust policy.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/trust-policies", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), request_body = TrustPolicyInput,
  responses((status = 201, body = TrustPolicy)))]
async fn create_trust_policy(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<TrustPolicyInput>,
) -> ApiResult<(StatusCode, Json<TrustPolicy>)> {
  access.allow(ProjectAction::ProjectEdit)?;
  let project = access.project_id;
  let valid = validate(&state, &access, &input).await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO trust_policies (org_id, project_id, name, provider, issuer, audience, conditions, scopes,
                                 enabled, created_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
    access.org_id,
    project,
    valid.name,
    input.provider.as_str(),
    valid.issuer,
    valid.audience,
    serde_json::to_value(&valid.conditions).map_err(anyhow::Error::from)?,
    &valid.scopes,
    input.enabled,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  release(&mut tx, id, project, &valid.environments).await?;
  let mut data = described(&input, &valid);
  data["projectId"] = json!(project);
  audit::record(&mut *tx, &access, "trust_policy.created", &valid.name, data).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  let policy = policies(&state, project, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("trust policy"))?;
  Ok((StatusCode::CREATED, Json(policy)))
}

/// Replace a CI trust policy.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/trust-policies/{policy}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path), ("policy" = Uuid, Path)), request_body = TrustPolicyInput,
  responses((status = 200, body = TrustPolicy)))]
async fn update_trust_policy(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<TrustPolicyInput>,
) -> ApiResult<Json<TrustPolicy>> {
  let id = path.2;
  access.allow(ProjectAction::ProjectEdit)?;
  let project = access.project_id;
  let valid = validate(&state, &access, &input).await?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    r#"SELECT p.name, p.provider, p.issuer, p.audience, p.conditions, p.scopes,
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id ORDER BY t.environment_id) AS "environment_ids!", p.enabled
       FROM trust_policies p WHERE p.id = $1 AND p.project_id = $2 FOR UPDATE"#,
    id,
    project
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("trust policy"))?;
  may_give(&access, stored_scopes(&before.scopes))?;
  sqlx::query!(
    "UPDATE trust_policies SET name = $2, provider = $3, issuer = $4, audience = $5, conditions = $6, scopes = $7,
                               enabled = $8, updated_at = now()
     WHERE id = $1",
    id,
    valid.name,
    input.provider.as_str(),
    valid.issuer,
    valid.audience,
    serde_json::to_value(&valid.conditions).map_err(anyhow::Error::from)?,
    &valid.scopes,
    input.enabled,
  )
  .execute(&mut *tx)
  .await?;
  release(&mut tx, id, project, &valid.environments).await?;
  let previous = json!({
    "name": before.name,
    "provider": before.provider,
    "issuer": before.issuer,
    "audience": before.audience,
    "conditions": before.conditions,
    "scopes": before.scopes,
    "environmentIds": before.environment_ids,
    "enabled": before.enabled,
  });
  let mut next = described(&input, &valid);
  next["name"] = json!(valid.name);
  audit::record(
    &mut *tx,
    &access,
    "trust_policy.updated",
    &valid.name,
    json!({ "projectId": project, "changes": audit::diff(&previous, &next) }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  let policy = policies(&state, project, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("trust policy"))?;
  Ok(Json(policy))
}

/// Delete a CI trust policy.
///
/// Deletes the policy and revokes every token exchanged under it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/trust-policies/{policy}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path), ("policy" = Uuid, Path)), responses((status = 204)))]
async fn delete_trust_policy(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.2;
  access.allow(ProjectAction::ProjectEdit)?;
  let project = access.project_id;
  let mut tx = state.db.begin().await?;
  let scopes = sqlx::query_scalar!(
    "SELECT scopes FROM trust_policies WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    project
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("trust policy"))?;
  may_give(&access, stored_scopes(&scopes))?;
  let revoked = sqlx::query_scalar!(
    r#"WITH revoked AS (
         UPDATE api_keys SET revoked_at = now() WHERE trust_policy_id = $1 AND revoked_at IS NULL RETURNING 1
       )
       SELECT count(*) AS "n!" FROM revoked"#,
    id
  )
  .fetch_one(&mut *tx)
  .await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM trust_policies WHERE id = $1 AND project_id = $2 RETURNING name",
    id,
    project
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("trust policy"))?;
  audit::record(
    &mut *tx,
    &access,
    "trust_policy.deleted",
    &name,
    json!({ "projectId": project, "revokedTokens": revoked }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeRequest {
  /// The organization's slug.
  pub organization: String,
  /// The CI provider's OIDC id token.
  pub token: String,
  /// A project's slug or id, when the token could match policies in more
  /// than one project.
  pub project: Option<String>,
  /// A policy's name, when the token matches more than one.
  pub policy: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExchangedToken {
  /// A bearer token for the API, like an API key, limited to the policy's
  /// project and scopes. Shown once.
  pub token: String,
  pub expires_at: DateTime<Utc>,
  pub project_id: Uuid,
  pub project: String,
  pub policy: String,
  pub scopes: Vec<Scope>,
  /// What the id token said, as the policy matched it.
  pub claims: Summary,
}

struct Candidate {
  id: Uuid,
  name: String,
  provider: String,
  issuer: String,
  audience: String,
  conditions: Value,
  scopes: Vec<String>,
  project_id: Uuid,
  project_slug: String,
  archived: bool,
}

impl Candidate {
  fn conditions(&self) -> ApiResult<Vec<Condition>> {
    Ok(<Vec<Condition> as serde::Deserialize>::deserialize(&self.conditions).map_err(anyhow::Error::from)?)
  }

  fn provider(&self) -> CiProvider {
    CiProvider::parse(&self.provider).unwrap_or(CiProvider::Custom)
  }
}

fn refused(refusal: &Refusal) -> ApiError {
  ApiError::InvalidToken(refusal.to_string())
}

/// The audiences an unverified payload names.
fn audiences(payload: &Map<String, Value>) -> Vec<String> {
  match payload.get("aud") {
    Some(Value::String(one)) => vec![one.clone()],
    Some(Value::Array(many)) => many.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
    _ => Vec::new(),
  }
}

/// Exchange a CI id token.
///
/// Exchanges a CI provider's OIDC id token for a short-lived token in the
/// project whose trust policy admits it: the issuer pinned, the audience
/// required, the signature checked against the issuer's published keys,
/// and every condition of the policy met by the token's claims.
#[utoipa::path(post, path = "/api/v1/auth/oidc/token", tag = "auth", request_body = ExchangeRequest,
  responses((status = 200, body = ExchangedToken), (status = 401, description = "The id token was refused"),
            (status = 403, description = "No trust policy admits the token's claims")))]
async fn exchange(
  State(state): State<AppState>,
  client: Client,
  Json(request): Json<ExchangeRequest>,
) -> ApiResult<Json<ExchangedToken>> {
  let org = sqlx::query_scalar!(
    "SELECT id FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL",
    request.organization.trim()
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  let quota = limiter::take(&state.db, &[(format!("oidc:{org}"), EXCHANGE_QUOTA)]).await?;
  if !quota.allowed {
    return Err(ApiError::RateLimited(quota.retry_after));
  }
  let (_, payload) = federation::peek(request.token.trim()).map_err(|refusal| refused(&refusal))?;
  let issuer = payload
    .get("iss")
    .and_then(Value::as_str)
    .ok_or_else(|| ApiError::InvalidToken("the token names no issuer".to_owned()))?
    .to_owned();
  let candidates = candidates(&state, org, &issuer, request.project.as_deref()).await?;
  if candidates.is_empty() {
    return Err(refused(&Refusal::UnknownIssuer(issuer)));
  }
  let offered = audiences(&payload);
  let Some(audience) = candidates
    .iter()
    .map(|candidate| candidate.audience.clone())
    .find(|audience| offered.contains(audience))
  else {
    return Err(refused(&Refusal::Audience(format!(
      "the token is for {}",
      offered.join(", ")
    ))));
  };
  let claims = federation::verify(&state.ci_keys, &state.egress, request.token.trim(), &issuer, &audience)
    .await
    .map_err(|refusal| refused(&refusal))?;
  let candidates: Vec<Candidate> = candidates
    .into_iter()
    .filter(|candidate| candidate.audience == audience)
    .filter(|candidate| request.policy.as_deref().is_none_or(|name| candidate.name == name))
    .collect();
  let chosen = choose(candidates, &claims)?;
  if chosen.archived {
    return Err(crate::auth::archived(&chosen.project_slug));
  }
  Ok(Json(mint(&state, org, &client, chosen, claims).await?))
}

async fn candidates(state: &AppState, org: Uuid, issuer: &str, project: Option<&str>) -> ApiResult<Vec<Candidate>> {
  let project_id = project.and_then(|text| text.parse::<Uuid>().ok());
  Ok(
    sqlx::query_as!(
      Candidate,
      r#"SELECT p.id, p.name, p.provider, p.issuer, p.audience, p.conditions, p.scopes, p.project_id,
              pr.slug AS project_slug, pr.archived_at IS NOT NULL AS "archived!"
       FROM trust_policies p JOIN projects pr ON pr.id = p.project_id AND pr.deleted_at IS NULL
       WHERE p.org_id = $1 AND p.enabled AND p.issuer = $2
         AND ($3::text IS NULL OR pr.slug = $3 OR pr.id = $4
              OR EXISTS (SELECT 1 FROM project_slugs s WHERE s.project_id = pr.id AND s.slug = $3
                         AND s.freed_at IS NULL))
       ORDER BY p.name"#,
      org,
      issuer.trim_end_matches('/'),
      project,
      project_id,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// The one policy whose conditions the claims meet.
fn choose(candidates: Vec<Candidate>, claims: &Map<String, Value>) -> ApiResult<Candidate> {
  let mut matched = Vec::new();
  let mut misses = Vec::new();
  for candidate in candidates {
    let conditions = candidate.conditions()?;
    match federation::unmet(&conditions, claims) {
      None => matched.push(candidate),
      Some(condition) => misses.push((candidate.name.clone(), condition.clone())),
    }
  }
  if matched.len() > 1 {
    let names: Vec<&str> = matched.iter().map(|candidate| candidate.name.as_str()).collect();
    return Err(ApiError::Conflict(format!(
      "the token matches several trust policies ({}); name one with policy",
      names.join(", ")
    )));
  }
  if let Some(chosen) = matched.pop() {
    return Ok(chosen);
  }
  Err(ApiError::Denied(match misses.as_slice() {
    [] => "no trust policy by that name trusts this issuer and audience".to_owned(),
    [(name, condition)] => {
      let actual = federation::claim_text(claims, &condition.claim)
        .map_or_else(|| "has none".to_owned(), |value| format!("says {value}"));
      let how = match condition.matching {
        Match::Exact => "to be",
        Match::Glob => "to match",
      };
      format!(
        "trust policy {name} requires {} {how} {}; the token {actual}",
        condition.claim, condition.value
      )
    },
    many => format!(
      "none of the {} trust policies for this issuer admits the token's claims",
      many.len()
    ),
  }))
}

async fn mint(
  state: &AppState,
  org: Uuid,
  client: &Client,
  policy: Candidate,
  claims: Map<String, Value>,
) -> ApiResult<ExchangedToken> {
  let provider = policy.provider();
  let summary = provider.summary(&claims);
  let scopes: Vec<Scope> = policy
    .scopes
    .iter()
    .map(|scope| scope.parse())
    .collect::<Result<_, _>>()?;
  let held = Scopes::of(&scopes);
  let token = new_token(API_KEY_PREFIX);
  let label = match (&summary.repository, &summary.git_ref) {
    (Some(repository), Some(git_ref)) => format!("{repository}@{git_ref}"),
    (Some(repository), None) => repository.clone(),
    _ => summary.subject.clone(),
  };
  let name: String = format!("CI {}: {label}", policy.name).chars().take(80).collect();
  let mut tx = state.db.begin().await?;
  let key = sqlx::query!(
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, expires_at, scopes, trust_policy_id, oidc_claims,
                           ci_job)
     VALUES ($1, $2, $3, $4, 'guest', now() + make_interval(mins => $5), $6, $7, $8, $9)
     RETURNING id, expires_at AS \"expires_at!\"",
    org,
    name,
    token.chars().take(10).collect::<String>(),
    hash_token(&token),
    i32::try_from(TOKEN_MINUTES).unwrap_or(60),
    &policy.scopes,
    policy.id,
    Value::Object(claims.clone()),
    crate::federation::ci_job(policy.id, provider, &claims),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Project {
      org,
      project: policy.project_id,
    },
    audit::Actor {
      user: None,
      key: Some(key.id),
      method: "oidc",
      client: Some(client),
    },
    "oidc.exchanged",
    &policy.name,
    json!({
      "policyId": policy.id,
      "projectId": policy.project_id,
      "issuer": policy.issuer,
      "subject": summary.subject,
      "repository": summary.repository,
      "ref": summary.git_ref,
      "environment": summary.environment,
      "workflow": summary.workflow,
      "jti": federation::claim_text(&claims, "jti"),
    }),
  )
  .await?;
  tx.commit().await?;
  Ok(ExchangedToken {
    token,
    expires_at: key.expires_at,
    project_id: policy.project_id,
    project: policy.project_slug,
    policy: policy.name,
    scopes: held.list(),
    claims: summary,
  })
}
