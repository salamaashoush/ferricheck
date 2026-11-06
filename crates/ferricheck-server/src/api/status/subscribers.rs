//! Who hears about a page's reports: email and webhook subscribers, how
//! they subscribe, confirm, choose components and leave, and what their
//! admins see of them.

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page};
use crate::auth::OrgAccess;
use crate::crypto::{Purpose, hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::changed;
use super::pages::{lock, visible};
use crate::extract::{Json, Path, Query};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_subscribers, add_subscriber))
    .routes(routes!(remove_subscriber))
    .routes(routes!(export_subscribers))
    .routes(routes!(subscribe))
    .routes(routes!(get_subscription, change_subscription))
    .routes(routes!(confirm_subscription))
    .routes(routes!(unsubscribe))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubscriberKind {
  Email,
  Webhook,
}

/// Where a subscriber stands: waiting for confirmation, receiving updates,
/// or stopped after its webhook kept failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubscriberState {
  Pending,
  Confirmed,
  Failing,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Subscriber {
  pub id: Uuid,
  pub kind: SubscriberKind,
  /// The email address, or the webhook's host and path.
  pub address: String,
  pub state: SubscriberState,
  /// The components it hears about; empty for all of them.
  pub components: Vec<String>,
  pub created_at: DateTime<Utc>,
}

const MAX_PENDING_PER_HOUR: i64 = 200;

fn email_address(given: &str) -> ApiResult<String> {
  let email = given.trim().to_ascii_lowercase();
  let valid = email.len() <= 254
    && email
      .split_once('@')
      .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.') && !domain.starts_with('.'))
    && !email.contains(char::is_whitespace);
  if valid {
    Ok(email)
  } else {
    Err(ApiError::invalid(
      "email",
      "enter an email address such as you@example.com",
    ))
  }
}

/// The webhook URL, once it is https (or http for a private address an
/// operator allowed) and not aimed inside the network.
fn webhook_url(state: &AppState, given: &str) -> ApiResult<(String, String)> {
  let url = url::Url::parse(given.trim()).map_err(|_| ApiError::invalid("webhookUrl", "enter a full URL"))?;
  if !matches!(url.scheme(), "https" | "http") {
    return Err(ApiError::invalid("webhookUrl", "the URL starts with https://"));
  }
  crate::egress::check_url(url.as_str(), state.config.allow_private_egress)
    .map_err(|message| ApiError::invalid("webhookUrl", message))?;
  let label = url[url::Position::BeforeHost..url::Position::AfterPath].to_owned();
  Ok((url.to_string(), label))
}

/// Components of `page` by id; every id must be one.
async fn page_components(tx: &mut Transaction<'_, Postgres>, page: Uuid, ids: &[Uuid]) -> ApiResult<()> {
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM status_components WHERE page_id = $1 AND id = ANY($2)"#,
    page,
    ids,
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != ids.len() {
    return Err(ApiError::invalid(
      "componentIds",
      "one of the components is not on this page",
    ));
  }
  Ok(())
}

async fn set_components(tx: &mut Transaction<'_, Postgres>, subscriber: Uuid, ids: &[Uuid]) -> sqlx::Result<()> {
  sqlx::query!(
    "DELETE FROM status_subscriber_components WHERE subscriber_id = $1",
    subscriber
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    r#"INSERT INTO status_subscriber_components (subscriber_id, component_id) SELECT $1, unnest($2::uuid[])
       ON CONFLICT DO NOTHING"#,
    subscriber,
    ids,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE status_subscribers SET all_components = $2 WHERE id = $1",
    subscriber,
    ids.is_empty()
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// What a new subscriber is, before it is stored.
struct NewSubscriber {
  kind: SubscriberKind,
  email: Option<String>,
  webhook: Option<(String, String)>,
  components: Vec<Uuid>,
}

/// What subscribing answers: for a webhook the secret its deliveries are
/// signed with, shown once.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Subscribed {
  pub message: String,
  pub secret: Option<String>,
}

/// Stores a subscriber and queues its confirmation. An email already
/// subscribed is asked to confirm again (at most every five minutes), so
/// the answer never says whether an address was on the list.
async fn store(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  page: Uuid,
  new: NewSubscriber,
) -> ApiResult<Subscribed> {
  let recent = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM status_subscribers
       WHERE page_id = $1 AND confirmed_at IS NULL AND created_at > now() - interval '1 hour'"#,
    page
  )
  .fetch_one(&mut **tx)
  .await?;
  if recent >= MAX_PENDING_PER_HOUR {
    return Err(ApiError::Conflict(
      "too many subscriptions are waiting for confirmation; try again in an hour".to_owned(),
    ));
  }
  if let Some(email) = &new.email {
    let existing = sqlx::query!(
      r#"SELECT s.id, (SELECT max(d.created_at) FROM status_deliveries d
                       WHERE d.subscriber_id = s.id AND d.kind = 'confirm') AS asked
         FROM status_subscribers s WHERE s.page_id = $1 AND s.kind = 'email' AND lower(s.email) = $2"#,
      page,
      email,
    )
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(existing) = existing {
      if existing
        .asked
        .is_none_or(|at| at < Utc::now() - chrono::Duration::minutes(5))
      {
        sqlx::query!(
          "INSERT INTO status_deliveries (subscriber_id, kind) VALUES ($1, 'confirm')",
          existing.id
        )
        .execute(&mut **tx)
        .await?;
      }
      return Ok(Subscribed {
        message: "Check your inbox for a link to confirm.".to_owned(),
        secret: None,
      });
    }
  }
  let token = new_token("fcsub");
  let secret = new.webhook.as_ref().map(|_| crate::notify::deliver::new_secret());
  let org = sqlx::query_scalar!("SELECT org_id FROM status_pages WHERE id = $1", page)
    .fetch_one(&mut **tx)
    .await?;
  let sealed_url = match &new.webhook {
    Some((url, _)) => Some(state.keys.seal(org, Purpose::StatusWebhookUrl, url.as_bytes()).await?),
    None => None,
  };
  let sealed_secret = match &secret {
    Some(secret) => Some(
      state
        .keys
        .seal(org, Purpose::StatusWebhookSecret, secret.as_bytes())
        .await?,
    ),
    None => None,
  };
  let sealed_token = state
    .keys
    .seal(org, Purpose::StatusSubscriberToken, token.as_bytes())
    .await?;
  let id = sqlx::query_scalar!(
    r#"INSERT INTO status_subscribers (page_id, kind, email, webhook_url, webhook_label, webhook_secret,
                                       token_hash, token_sealed)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id"#,
    page,
    match new.kind {
      SubscriberKind::Email => "email",
      SubscriberKind::Webhook => "webhook",
    },
    new.email,
    sealed_url,
    new.webhook.as_ref().map(|(_, label)| label.clone()),
    sealed_secret,
    hash_token(&token),
    sealed_token,
  )
  .fetch_one(&mut **tx)
  .await?;
  set_components(tx, id, &new.components).await?;
  sqlx::query!(
    "INSERT INTO status_deliveries (subscriber_id, kind) VALUES ($1, 'confirm')",
    id
  )
  .execute(&mut **tx)
  .await?;
  Ok(Subscribed {
    message: match new.kind {
      SubscriberKind::Email => "Check your inbox for a link to confirm.".to_owned(),
      SubscriberKind::Webhook => {
        "A test delivery is on its way; the webhook is confirmed once it answers with 2xx.".to_owned()
      },
    },
    secret,
  })
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeInput {
  /// For updates by email; or give `webhookUrl`.
  pub email: Option<String>,
  pub webhook_url: Option<String>,
  /// Only these components' reports; all of them when empty.
  #[serde(default)]
  pub component_ids: Vec<Uuid>,
}

fn new_subscriber(state: &AppState, input: &SubscribeInput) -> ApiResult<NewSubscriber> {
  match (&input.email, &input.webhook_url) {
    (Some(email), None) => Ok(NewSubscriber {
      kind: SubscriberKind::Email,
      email: Some(email_address(email)?),
      webhook: None,
      components: input.component_ids.clone(),
    }),
    (None, Some(url)) => Ok(NewSubscriber {
      kind: SubscriberKind::Webhook,
      email: None,
      webhook: Some(webhook_url(state, url)?),
      components: input.component_ids.clone(),
    }),
    _ => Err(ApiError::invalid("email", "give an email address or a webhook URL")),
  }
}

/// Subscribe to a status page.
///
/// Subscribes to a published page's reports, by email (confirmed by a
/// link) or webhook (confirmed by a test delivery).
#[utoipa::path(post, path = "/api/v1/public/status/{slug}/subscriptions", tag = "status-pages",
  params(("slug" = String, Path)), request_body = SubscribeInput, responses((status = 202, body = Subscribed)))]
async fn subscribe(
  State(state): State<AppState>,
  Path(slug): Path<String>,
  Json(input): Json<SubscribeInput>,
) -> ApiResult<(StatusCode, Json<Subscribed>)> {
  let page = sqlx::query!(
    "SELECT id, org_id, email_subscriptions, webhook_subscriptions FROM status_pages WHERE slug = $1 AND published",
    slug
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  let new = new_subscriber(&state, &input)?;
  let allowed = match new.kind {
    SubscriberKind::Email => page.email_subscriptions,
    SubscriberKind::Webhook => page.webhook_subscriptions,
  };
  if !allowed {
    return Err(ApiError::invalid(
      if new.kind == SubscriberKind::Email {
        "email"
      } else {
        "webhookUrl"
      },
      "this page does not take that kind of subscription",
    ));
  }
  let mut tx = state.db.begin().await?;
  page_components(&mut tx, page.id, &new.components).await?;
  let answer = store(&state, &mut tx, page.id, new).await?;
  changed(&mut tx, page.org_id, page.id).await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(answer)))
}

/// A subscription as its manage link shows it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
  pub page_title: String,
  pub page_slug: String,
  pub kind: SubscriberKind,
  pub address: String,
  pub confirmed: bool,
  /// Every component of the page, and whether it hears about each.
  pub components: Vec<SubscriptionComponent>,
  pub all_components: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionComponent {
  pub id: Uuid,
  pub name: String,
  pub group_name: String,
  pub chosen: bool,
}

async fn by_token(state: &AppState, token: &str) -> ApiResult<(Uuid, Uuid, Uuid)> {
  let row = sqlx::query!(
    r#"SELECT s.id, s.page_id, p.org_id FROM status_subscribers s JOIN status_pages p ON p.id = s.page_id
       WHERE s.token_hash = $1"#,
    hash_token(token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("subscription"))?;
  Ok((row.id, row.page_id, row.org_id))
}

async fn subscription(state: &AppState, id: Uuid) -> ApiResult<Subscription> {
  let row = sqlx::query!(
    r#"SELECT s.kind, s.email, s.webhook_label, s.confirmed_at, s.all_components, p.title, p.slug, p.id AS page_id
       FROM status_subscribers s JOIN status_pages p ON p.id = s.page_id WHERE s.id = $1"#,
    id
  )
  .fetch_one(&state.db)
  .await?;
  let components = sqlx::query!(
    r#"SELECT sc.id, sc.name, sc.group_name,
              EXISTS (SELECT 1 FROM status_subscriber_components x
                      WHERE x.subscriber_id = $2 AND x.component_id = sc.id) AS "chosen!"
       FROM status_components sc WHERE sc.page_id = $1 ORDER BY sc.position"#,
    row.page_id,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Subscription {
    page_title: row.title,
    page_slug: row.slug,
    kind: if row.kind == "email" {
      SubscriberKind::Email
    } else {
      SubscriberKind::Webhook
    },
    address: row.email.or(row.webhook_label).unwrap_or_default(),
    confirmed: row.confirmed_at.is_some(),
    all_components: row.all_components,
    components: components
      .into_iter()
      .map(|c| SubscriptionComponent {
        id: c.id,
        name: c.name,
        group_name: c.group_name,
        chosen: row.all_components || c.chosen,
      })
      .collect(),
  })
}

/// Get a subscription.
#[utoipa::path(get, path = "/api/v1/public/subscriptions/{token}", tag = "status-pages",
  params(("token" = String, Path)), responses((status = 200, body = Subscription)))]
async fn get_subscription(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Subscription>> {
  let (id, _, _) = by_token(&state, &token).await?;
  Ok(Json(subscription(&state, id).await?))
}

/// Confirm a subscription.
///
/// Confirms an email subscription: the link in its confirmation email.
#[utoipa::path(post, path = "/api/v1/public/subscriptions/{token}/confirm", tag = "status-pages",
  params(("token" = String, Path)), responses((status = 200, body = Subscription)))]
async fn confirm_subscription(
  State(state): State<AppState>,
  Path(token): Path<String>,
) -> ApiResult<Json<Subscription>> {
  let (id, page, org) = by_token(&state, &token).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE status_subscribers SET confirmed_at = coalesce(confirmed_at, now()) WHERE id = $1",
    id
  )
  .execute(&mut *tx)
  .await?;
  changed(&mut tx, org, page).await?;
  tx.commit().await?;
  Ok(Json(subscription(&state, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionChange {
  /// The components to hear about; empty for all of them.
  pub component_ids: Vec<Uuid>,
}

/// Change a subscription.
///
/// Chooses the components a subscriber hears about.
#[utoipa::path(patch, path = "/api/v1/public/subscriptions/{token}", tag = "status-pages",
  params(("token" = String, Path)), request_body = SubscriptionChange, responses((status = 200, body = Subscription)))]
async fn change_subscription(
  State(state): State<AppState>,
  Path(token): Path<String>,
  Json(change): Json<SubscriptionChange>,
) -> ApiResult<Json<Subscription>> {
  let (id, page, org) = by_token(&state, &token).await?;
  let mut tx = state.db.begin().await?;
  page_components(&mut tx, page, &change.component_ids).await?;
  set_components(&mut tx, id, &change.component_ids).await?;
  changed(&mut tx, org, page).await?;
  tx.commit().await?;
  Ok(Json(subscription(&state, id).await?))
}

/// Unsubscribe.
///
/// Ends a subscription: the manage page's button, and the one-click
/// unsubscribe (RFC 8058) mailbox providers post to.
#[utoipa::path(post, path = "/api/v1/public/subscriptions/{token}/unsubscribe", tag = "status-pages",
  params(("token" = String, Path)), responses((status = 204)))]
async fn unsubscribe(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<StatusCode> {
  let Ok((id, page, org)) = by_token(&state, &token).await else {
    // Unsubscribing twice is not an error to the person or their mailbox.
    return Ok(StatusCode::NO_CONTENT);
  };
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM status_subscribers WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  changed(&mut tx, org, page).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SubscriberFilter {
  pub kind: Option<SubscriberKind>,
  pub state: Option<SubscriberState>,
  /// Part of the address.
  pub q: Option<String>,
}

async fn subscribers(
  state: &AppState,
  page: Uuid,
  filter: &SubscriberFilter,
  cursor: &Cursor,
) -> ApiResult<Vec<Subscriber>> {
  let pattern = filter
    .q
    .as_deref()
    .map(str::trim)
    .filter(|q| !q.is_empty())
    .map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
  let rows = sqlx::query!(
    r#"SELECT s.id, s.kind, s.email, s.webhook_label, s.confirmed_at, s.disabled_at, s.created_at,
              coalesce((SELECT array_agg(sc.name ORDER BY sc.position) FROM status_subscriber_components x
                        JOIN status_components sc ON sc.id = x.component_id WHERE x.subscriber_id = s.id
                        AND NOT s.all_components), '{}') AS "components!"
       FROM status_subscribers s
       WHERE s.page_id = $1 AND s.id < $2
         AND ($3::text IS NULL OR s.kind = $3)
         AND ($4::text IS NULL OR CASE $4 WHEN 'pending' THEN s.confirmed_at IS NULL
                                          WHEN 'failing' THEN s.disabled_at IS NOT NULL
                                          ELSE s.confirmed_at IS NOT NULL AND s.disabled_at IS NULL END)
         AND ($5::text IS NULL OR coalesce(s.email, s.webhook_label) ILIKE $5)
       ORDER BY s.id DESC LIMIT $6"#,
    page,
    cursor.before(),
    filter.kind.map(|kind| match kind {
      SubscriberKind::Email => "email",
      SubscriberKind::Webhook => "webhook",
    }),
    filter.state.map(|state| match state {
      SubscriberState::Pending => "pending",
      SubscriberState::Confirmed => "confirmed",
      SubscriberState::Failing => "failing",
    }),
    pattern,
    cursor.limit() + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(
    rows
      .into_iter()
      .map(|row| Subscriber {
        id: row.id,
        kind: if row.kind == "email" {
          SubscriberKind::Email
        } else {
          SubscriberKind::Webhook
        },
        address: row.email.or(row.webhook_label).unwrap_or_default(),
        state: match (row.confirmed_at, row.disabled_at) {
          (_, Some(_)) => SubscriberState::Failing,
          (Some(_), None) => SubscriberState::Confirmed,
          (None, None) => SubscriberState::Pending,
        },
        components: row.components,
        created_at: row.created_at,
      })
      .collect(),
  )
}

/// List a page's subscribers.
///
/// The page's subscribers, newest first. Their addresses are personal
/// data, so only those who manage the page see them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/subscribers", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), Cursor, SubscriberFilter),
  responses((status = 200, body = Page<Subscriber>)))]
async fn list_subscribers(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<SubscriberFilter>,
) -> ApiResult<Json<Page<Subscriber>>> {
  let (_, page) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  visible(&state, &access, page).await?;
  let rows = subscribers(&state, page, &filter, &cursor).await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}

/// Add a subscriber.
///
/// Adds a subscriber for someone: an email still confirms by its link, a
/// webhook by answering its test delivery.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/subscribers", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = SubscribeInput,
  responses((status = 201, body = Subscribed)))]
async fn add_subscriber(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<SubscribeInput>,
) -> ApiResult<(StatusCode, Json<Subscribed>)> {
  let (_, page) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let new = new_subscriber(&state, &input)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  page_components(&mut tx, page, &new.components).await?;
  let answer = store(&state, &mut tx, page, new).await?;
  audit::record(&mut *tx, &access, "status_page.subscriber_added", page, json!({})).await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(answer)))
}

/// Remove a subscriber.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/status-pages/{id}/subscribers/{subscriber}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("subscriber" = Uuid, Path)), responses((status = 204)))]
async fn remove_subscriber(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, page, subscriber) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  sqlx::query!(
    "DELETE FROM status_subscribers WHERE id = $1 AND page_id = $2 RETURNING id",
    subscriber,
    page
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("subscriber"))?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.subscriber_removed",
    page,
    json!({ "subscriberId": subscriber }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Export a page's subscribers.
///
/// The page's subscribers as CSV: kind, address, state, components, since.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/subscribers.csv", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, content_type = "text/csv", body = String)))]
async fn export_subscribers(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Response> {
  let (_, page) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  visible(&state, &access, page).await?;
  let rows = sqlx::query!(
    r#"SELECT s.kind, coalesce(s.email, s.webhook_label) AS "address!", s.confirmed_at, s.disabled_at, s.created_at,
              coalesce((SELECT string_agg(sc.name, '; ' ORDER BY sc.position) FROM status_subscriber_components x
                        JOIN status_components sc ON sc.id = x.component_id WHERE x.subscriber_id = s.id), '') AS "components!"
       FROM status_subscribers s WHERE s.page_id = $1 ORDER BY s.id"#,
    page
  )
  .fetch_all(&state.db)
  .await?;
  let field = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
  let mut csv = String::from("kind,address,state,components,since\n");
  for row in rows {
    let state = match (row.confirmed_at, row.disabled_at) {
      (_, Some(_)) => "failing",
      (Some(_), None) => "confirmed",
      (None, None) => "pending",
    };
    let _ = writeln!(
      csv,
      "{},{},{},{},{}",
      row.kind,
      field(&row.address),
      state,
      field(if row.components.is_empty() {
        "all"
      } else {
        &row.components
      }),
      row.created_at.to_rfc3339()
    );
  }
  Ok(
    (
      [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
        (header::CONTENT_DISPOSITION, "attachment; filename=\"subscribers.csv\""),
      ],
      csv,
    )
      .into_response(),
  )
}

/// Queues `update` for every confirmed subscriber of its page who hears
/// about the components it names (or about everything).
pub(crate) async fn enqueue_update(tx: &mut Transaction<'_, Postgres>, update: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    r#"INSERT INTO status_deliveries (subscriber_id, kind, update_id)
       SELECT s.id, 'update', u.id
       FROM status_report_updates u
       JOIN status_reports r ON r.id = u.report_id
       JOIN status_subscribers s ON s.page_id = r.page_id
       WHERE u.id = $1 AND s.confirmed_at IS NOT NULL AND s.disabled_at IS NULL
         AND (s.all_components OR EXISTS (
           SELECT 1 FROM status_subscriber_components x, jsonb_array_elements(u.impacts) e
           WHERE x.subscriber_id = s.id AND x.component_id = (e ->> 'componentId')::uuid)
           OR EXISTS (SELECT 1 FROM status_subscriber_components x JOIN status_component_phases ph
                      ON ph.component_id = x.component_id
                      WHERE x.subscriber_id = s.id AND ph.report_id = r.id)
           OR EXISTS (SELECT 1 FROM status_subscriber_components x JOIN maintenance_announcement_components m
                      ON m.component_id = x.component_id
                      WHERE x.subscriber_id = s.id AND m.announcement_id = r.announcement_id))"#,
    update,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}
