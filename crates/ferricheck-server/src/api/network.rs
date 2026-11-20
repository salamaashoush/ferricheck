//! The network allowlist's routes: reading and saving it, an owner's
//! recovery code, and redeeming that code from outside the list
//! (`crate::network` holds the rule every request meets).

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::OrgAction;
use crate::api::audit;
use crate::auth::{Actor, Auth, Client, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::network::{contains, parse_cidr};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_network, put_network))
    .routes(routes!(issue_recovery_code))
    .routes(routes!(recover))
}

/// How long a redeemed recovery code lets its owner's session edit the
/// list.
const PASS_MINUTES: i32 = 15;

/// Wrong recovery codes an owner may try an hour in one organization.
const RECOVERY_ATTEMPTS: Quota = Quota {
  name: "network-recovery",
  limit: 5,
  window: std::time::Duration::from_hours(1),
};

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllowedNetwork {
  /// An IPv4 or IPv6 address, or a range in CIDR notation.
  pub cidr: String,
  #[serde(default)]
  pub note: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSettings {
  /// Empty: every address is admitted.
  pub entries: Vec<AllowedNetwork>,
  /// The address this request came from, as the list judges it.
  pub your_address: Option<String>,
  /// Whether the list admits `yourAddress`.
  pub you_are_inside: bool,
  /// The most entries the plan allows; none, and the organization has no
  /// allowlist.
  pub max_entries: i64,
  /// Whether a current owner holds an unused recovery code. Until one does,
  /// only an owner signed in may save a list that names any network, and is
  /// given a code with it.
  pub recovery_code_issued: bool,
  /// Whether the caller, an owner, holds a recovery code of their own. Each
  /// owner may; one replaces only the caller's own.
  pub you_hold_recovery_code: bool,
  /// Set once, when saving issued an owner a recovery code: keep it
  /// somewhere outside the networks the list names.
  pub recovery_code: Option<String>,
}

async fn settings(state: &AppState, access: &OrgAccess, code: Option<String>) -> ApiResult<NetworkSettings> {
  let entries = sqlx::query_as!(
    AllowedNetwork,
    r#"SELECT cidr::text AS "cidr!", note FROM org_networks WHERE org_id = $1 ORDER BY cidr"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  let mut conn = state.db.acquire().await?;
  let issued = held_by_owner(&mut conn, access.org_id).await?;
  let yours = match access.actor.user_id() {
    Some(user) => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM network_recovery_codes WHERE org_id = $1 AND issued_to = $2) AS "e!""#,
        access.org_id,
        user
      )
      .fetch_one(&mut *conn)
      .await?
    },
    None => false,
  };
  let ip = access.client.ip.map(|ip| ip.to_canonical());
  let inside = entries.is_empty() || ip.is_some_and(|ip| entries.iter().any(|entry| contains(&entry.cidr, ip)));
  Ok(NetworkSettings {
    your_address: ip.map(|ip| ip.to_string()),
    you_are_inside: inside,
    max_entries: crate::api::data::effective(&state.db, access.org_id)
      .await?
      .max_allowed_networks,
    recovery_code_issued: issued,
    you_hold_recovery_code: yours,
    recovery_code: code,
    entries,
  })
}

/// Get the network allowlist.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/network", tag = "organizations",
  params(("org" = String, Path)), responses((status = 200, body = NetworkSettings)))]
async fn get_network(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<NetworkSettings>> {
  access.require(OrgAction::NetworkManage)?;
  Ok(Json(settings(&state, &access, None).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkInput {
  /// The whole list; empty admits every address.
  pub entries: Vec<AllowedNetwork>,
  /// Save a list that does not admit the address this request came from,
  /// which ends the caller's own access from here.
  #[serde(default)]
  pub confirm: bool,
}

/// Save the network allowlist.
///
/// Replaces the list. A list that leaves out the caller's own address is
/// refused unless `confirm` is set. A list naming any network is in force
/// only while an owner holds a recovery code: an owner saving it signed in
/// is given one, once, in the answer, if none is held; anyone else, an API
/// key included, is refused until an owner has issued one.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/network", tag = "organizations",
  params(("org" = String, Path)), request_body = NetworkInput,
  responses((status = 200, body = NetworkSettings),
            (status = 409, description = "The list leaves out the caller's own address and `confirm` is not set, \
              or no owner holds a recovery code")))]
async fn put_network(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<NetworkInput>,
) -> ApiResult<Json<NetworkSettings>> {
  access.require(OrgAction::NetworkManage)?;
  let mut entries: Vec<AllowedNetwork> = Vec::with_capacity(input.entries.len());
  for entry in &input.entries {
    let cidr = parse_cidr(&entry.cidr).map_err(|message| ApiError::invalid("entries", message))?;
    let note = entry.note.trim().to_owned();
    if note.chars().count() > 200 {
      return Err(ApiError::invalid("entries", "a note is 200 characters at most"));
    }
    if entries.iter().any(|seen| seen.cidr == cidr) {
      return Err(ApiError::invalid("entries", format!("{cidr} is listed twice")));
    }
    entries.push(AllowedNetwork { cidr, note });
  }
  let max = crate::api::data::effective(&state.db, access.org_id)
    .await?
    .max_allowed_networks;
  if i64::try_from(entries.len()).unwrap_or(i64::MAX) > max {
    return Err(ApiError::PaymentRequired {
      code: "plan_limit",
      message: if max == 0 {
        "a network allowlist comes with the Enterprise plan".to_owned()
      } else {
        format!("your plan allows {max} entries")
      },
    });
  }
  let ip = access.client.ip.map(|ip| ip.to_canonical());
  let inside = entries.is_empty() || ip.is_some_and(|ip| entries.iter().any(|entry| contains(&entry.cidr, ip)));
  if !inside && !input.confirm {
    return Err(ApiError::Conflict(format!(
      "the list leaves out your own address ({}); save it with confirm to lose access from here",
      ip.map_or_else(|| "unknown".to_owned(), |ip| ip.to_string())
    )));
  }
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let before = sqlx::query_scalar!(
    r#"SELECT cidr::text AS "cidr!" FROM org_networks WHERE org_id = $1 ORDER BY cidr"#,
    access.org_id
  )
  .fetch_all(&mut *tx)
  .await?;
  sqlx::query!("DELETE FROM org_networks WHERE org_id = $1", access.org_id)
    .execute(&mut *tx)
    .await?;
  let cidrs: Vec<String> = entries.iter().map(|entry| entry.cidr.clone()).collect();
  let notes: Vec<String> = entries.iter().map(|entry| entry.note.clone()).collect();
  sqlx::query!(
    "INSERT INTO org_networks (org_id, cidr, note) SELECT $1, c::cidr, n FROM unnest($2::text[], $3::text[]) AS e(c, n)",
    access.org_id,
    &cidrs,
    &notes,
  )
  .execute(&mut *tx)
  .await?;
  let owner = access.role == Role::Owner && matches!(access.actor, Actor::User { .. });
  let code = if entries.is_empty() || held_by_owner(&mut tx, access.org_id).await? {
    None
  } else if owner {
    Some(issue(&mut tx, &access).await?)
  } else {
    return Err(ApiError::ConflictOn {
      field: "recoveryCode".to_owned(),
      message: "no owner holds a network recovery code, so a list could shut every owner out for good; an owner \
                issues one under Settings, Network, then the list can be saved"
        .to_owned(),
    });
  };
  audit::record(
    &mut *tx,
    &access,
    "network.updated",
    &access.slug,
    json!({ "before": before, "after": cidrs, "confirmedOutside": !inside }),
  )
  .await?;
  publish(&mut *tx, access.org_id, None, EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(Json(settings(&state, &access, code).await?))
}

/// Whether an owner of `org` holds its recovery code: it was issued to
/// someone who is an owner now.
async fn held_by_owner(conn: &mut sqlx::PgConnection, org: uuid::Uuid) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM network_recovery_codes c
                      JOIN memberships m ON m.org_id = c.org_id AND m.user_id = c.issued_to
                      WHERE c.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL) AS "e!""#,
    org
  )
  .fetch_one(conn)
  .await
}

/// Whether `org`'s list is in force with no recovery code held by a current
/// owner, which owners are shown until one of them takes a code.
pub(crate) async fn needs_recovery_code(conn: &mut sqlx::PgConnection, org: uuid::Uuid) -> sqlx::Result<bool> {
  let listed = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM org_networks WHERE org_id = $1) AS "e!""#,
    org
  )
  .fetch_one(&mut *conn)
  .await?;
  Ok(listed && !held_by_owner(conn, org).await?)
}

/// Who ends someone's ownership, which decides what happens when they hold
/// the last recovery code an owner has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Departure {
  /// The owner, leaving or demoting themselves: refused, since they can
  /// first make sure another owner holds a code.
  Own,
  /// Someone else, an identity provider or the operator: taking access
  /// away always goes through, and the remaining owners are told.
  ByOther,
}

/// What telling the remaining owners takes: the key mail is sealed under,
/// and the address links point at.
#[derive(Clone, Copy)]
pub(crate) struct Teller<'a> {
  pub crypto: &'a crate::crypto::Crypto,
  pub public_url: &'a url::Url,
}

impl<'a> Teller<'a> {
  pub(crate) fn of(state: &'a AppState) -> Self {
    Self {
      crypto: &state.crypto,
      public_url: &state.config.public_url,
    }
  }
}

/// Ends `user` being an owner of `org` as far as the allowlist goes: the
/// code they held is forgotten. When that leaves the organization's list in
/// force with no code a current owner holds, the owner's own departure is
/// refused; one by someone else goes through, is audited, and every
/// remaining owner is emailed and shown a notice until one takes a code.
/// Every path that ends someone's ownership calls it, after
/// `ensure_another_owner`, under the organization's row lock, so two owners
/// leaving at once cannot each count on the other's code.
pub(crate) async fn release_owner(
  tx: &mut sqlx::PgConnection,
  teller: Teller<'_>,
  org: uuid::Uuid,
  user: uuid::Uuid,
  departure: Departure,
) -> ApiResult<()> {
  let organization = sqlx::query!("SELECT name, slug FROM organizations WHERE id = $1 FOR UPDATE", org)
    .fetch_one(&mut *tx)
    .await?;
  let stranded = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM org_networks WHERE org_id = $1)
              AND NOT EXISTS (SELECT 1 FROM network_recovery_codes c
                              JOIN memberships m ON m.org_id = c.org_id AND m.user_id = c.issued_to
                              WHERE c.org_id = $1 AND c.issued_to <> $2 AND m.role = 'owner'
                                AND m.suspended_at IS NULL) AS "stranded!""#,
    org,
    user
  )
  .fetch_one(&mut *tx)
  .await?;
  if stranded && departure == Departure::Own {
    return Err(ApiError::ConflictOn {
      field: "recoveryCode".to_owned(),
      message: "no other owner holds a network recovery code, so the allowlist would be left with no way back in; \
                another owner takes one under Settings, Network first"
        .to_owned(),
    });
  }
  let held = sqlx::query!(
    "DELETE FROM network_recovery_codes WHERE org_id = $1 AND issued_to = $2",
    org,
    user
  )
  .execute(&mut *tx)
  .await?
  .rows_affected()
    > 0;
  if stranded && held {
    audit::write(
      &mut *tx,
      audit::Scope::Org(org),
      audit::Actor::SYSTEM,
      "network.recovery_code_lost",
      &organization.slug,
      json!({ "userId": user }),
    )
    .await?;
    let owners = sqlx::query_scalar!(
      r#"SELECT u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL AND m.user_id <> $2"#,
      org,
      user,
    )
    .fetch_all(&mut *tx)
    .await?;
    let link = format!(
      "{}/{}/settings/network",
      teller.public_url.as_str().trim_end_matches('/'),
      organization.slug
    );
    for email in owners {
      crate::mail::queue(
        &mut *tx,
        teller.crypto,
        crate::mail::Kind::Security,
        &crate::mail::Mail {
          to: email,
          subject: format!("{}: no owner holds a network recovery code", organization.name),
          text: format!(
            "The owner who held {}'s last network recovery code is no longer an owner, and the network \
             allowlist is still in force. Until an owner takes a recovery code, nobody it shuts out can reopen \
             it.\n\nTake one now, from inside the networks listed: {link}",
            organization.name
          ),
          html: None,
        },
      )
      .await
      .map_err(ApiError::Internal)?;
    }
  }
  Ok(())
}

/// Replaces the caller's own recovery code with a new one, answering it.
async fn issue(tx: &mut sqlx::PgConnection, access: &OrgAccess) -> ApiResult<String> {
  let user = access
    .actor
    .user_id()
    .ok_or(ApiError::Forbidden("only an owner, signed in, holds a recovery code"))?;
  let code = new_token("fcn");
  sqlx::query!(
    "INSERT INTO network_recovery_codes (org_id, code_hash, issued_to) VALUES ($1, $2, $3)
     ON CONFLICT (org_id, issued_to) DO UPDATE SET code_hash = EXCLUDED.code_hash, created_at = now()",
    access.org_id,
    hash_token(&code),
    user,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    "network.recovery_code_issued",
    &access.slug,
    json!({}),
  )
  .await?;
  Ok(code)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCode {
  /// Shown once. It replaces any code issued before.
  pub code: String,
}

/// Issue a network recovery code.
///
/// An owner's way back in if the allowlist ever shuts them out: redeemed
/// with their own signed-in session from any address, it opens the
/// allowlist and nothing else for 15 minutes. Each owner holds their own;
/// issuing one replaces only the caller's.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/network/recovery-code", tag = "organizations",
  params(("org" = String, Path)), responses((status = 201, body = RecoveryCode)))]
async fn issue_recovery_code(
  State(state): State<AppState>,
  access: OrgAccess,
) -> ApiResult<(StatusCode, Json<RecoveryCode>)> {
  if access.role != Role::Owner || !matches!(access.actor, Actor::User { .. }) {
    return Err(ApiError::Forbidden("only an owner, signed in, holds a recovery code"));
  }
  let mut tx = state.db.begin().await?;
  let code = issue(&mut tx, &access).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(RecoveryCode { code })))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoverInput {
  pub code: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryPass {
  /// Until then this session may read and save the allowlist, and nothing
  /// else of the organization, from any address.
  pub expires_at: DateTime<Utc>,
  /// The code redeemed is spent; this one replaces it, shown once, so an
  /// owner always holds one while the list is in force.
  pub recovery_code: String,
}

/// Redeem a network recovery code.
///
/// For an owner the allowlist shuts out. Takes the owner's own session,
/// which must meet the organization's two-factor policy, and the code; the
/// code is spent, every owner is told by email, and for 15 minutes this
/// session may read and save the allowlist from any address. Nothing else
/// of the organization opens. A new code is issued to the owner in the
/// answer.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/network/recover", tag = "organizations",
  params(("org" = String, Path)), request_body = RecoverInput,
  responses((status = 201, body = RecoveryPass)))]
async fn recover(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(slug): Path<String>,
  Json(input): Json<RecoverInput>,
) -> ApiResult<(StatusCode, Json<RecoveryPass>)> {
  let Actor::User {
    user_id, session_id, ..
  } = &auth.0
  else {
    return Err(ApiError::Forbidden("only an owner, signed in, redeems a recovery code"));
  };
  let org = sqlx::query!(
    r#"SELECT o.id, o.name, o.require_mfa, m.role AS "role?"
       FROM organizations o
       LEFT JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
       WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
    slug,
    user_id,
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|org| org.role.is_some())
  .ok_or(ApiError::NotFound("organization"))?;
  if org.role.as_deref() != Some(Role::Owner.as_str()) {
    return Err(ApiError::Forbidden("only an owner redeems a recovery code"));
  }
  if org.require_mfa && !auth.0.meets_mfa(org.id) {
    return Err(ApiError::MfaRequired);
  }
  let attempt = limiter::take(
    &state.db,
    &[(format!("network-recovery:{}:{user_id}", org.id), RECOVERY_ATTEMPTS)],
  )
  .await?;
  if !attempt.allowed {
    return Err(ApiError::RateLimited(attempt.retry_after));
  }
  let mut tx = state.db.begin().await?;
  let spent = sqlx::query_scalar!(
    "DELETE FROM network_recovery_codes WHERE org_id = $1 AND code_hash = $2 AND issued_to = $3 RETURNING org_id",
    org.id,
    hash_token(input.code.trim()),
    *user_id,
  )
  .fetch_optional(&mut *tx)
  .await?;
  let actor = || crate::api::auth::person(*user_id, "session", &client);
  if spent.is_none() {
    audit::write(
      &mut *tx,
      audit::Scope::Org(org.id),
      actor(),
      "network.recovery_refused",
      &slug,
      json!({}),
    )
    .await?;
    tx.commit().await?;
    return Err(ApiError::Forbidden(
      "that recovery code is not this organization's, or was used",
    ));
  }
  let expires_at = sqlx::query_scalar!(
    "INSERT INTO network_recovery_passes (session_id, org_id, expires_at)
     VALUES ($1, $2, now() + make_interval(mins => $3))
     ON CONFLICT (session_id, org_id) DO UPDATE SET expires_at = EXCLUDED.expires_at
     RETURNING expires_at",
    session_id,
    org.id,
    PASS_MINUTES,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(org.id),
    actor(),
    "network.recovery_used",
    &slug,
    json!({ "expiresAt": expires_at }),
  )
  .await?;
  let recovery_code = replace_redeemed(&mut tx, org.id, *user_id, &slug, actor()).await?;
  tell_owners(&mut tx, &state, org.id, &org.name, &slug, *user_id, client.ip).await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(RecoveryPass {
      expires_at,
      recovery_code,
    }),
  ))
}

/// Issues `user`, an owner who just spent `org`'s recovery code, its
/// replacement, answering it.
async fn replace_redeemed(
  tx: &mut sqlx::PgConnection,
  org: uuid::Uuid,
  user: uuid::Uuid,
  slug: &str,
  actor: audit::Actor<'_>,
) -> ApiResult<String> {
  let code = new_token("fcn");
  sqlx::query!(
    "INSERT INTO network_recovery_codes (org_id, code_hash, issued_to) VALUES ($1, $2, $3)
     ON CONFLICT (org_id, issued_to) DO UPDATE SET code_hash = EXCLUDED.code_hash, created_at = now()",
    org,
    hash_token(&code),
    user,
  )
  .execute(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(org),
    actor,
    "network.recovery_code_issued",
    slug,
    json!({ "replacing": "redeemed" }),
  )
  .await?;
  Ok(code)
}

/// Emails every owner of `org` that `user` redeemed its recovery code from
/// `ip`.
async fn tell_owners(
  tx: &mut sqlx::PgConnection,
  state: &AppState,
  org: uuid::Uuid,
  name: &str,
  slug: &str,
  user: uuid::Uuid,
  ip: Option<std::net::IpAddr>,
) -> ApiResult<()> {
  let owners = sqlx::query!(
    r#"SELECT u.email::text AS "email!", (SELECT name FROM users WHERE id = $2) AS "who"
       FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL"#,
    org,
    user,
  )
  .fetch_all(&mut *tx)
  .await?;
  let from = ip.map_or_else(|| "an unknown address".to_owned(), |ip| ip.to_string());
  for owner in owners {
    let who = owner.who.clone().unwrap_or_else(|| "An owner".to_owned());
    crate::mail::queue(
      &mut *tx,
      &state.crypto,
      crate::mail::Kind::Security,
      &crate::mail::Mail {
        to: owner.email,
        subject: format!("{name}: the network recovery code was used"),
        text: format!(
          "{who} used {name}'s network recovery code from {from}. For {PASS_MINUTES} minutes their session may \
           change the organization's network allowlist from any address, and nothing else.\n\nIf this was not \
           expected, review the allowlist and the audit log: {}",
          state.config.link(&format!("/{slug}/settings/network"))
        ),
        html: None,
      },
    )
    .await
    .map_err(ApiError::Internal)?;
  }
  Ok(())
}
