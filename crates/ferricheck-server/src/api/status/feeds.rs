//! Atom and RSS feeds of a page's reports, for readers who follow pages in
//! a feed reader or Slack's feed app instead of subscribing.

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::extract::Path;
use crate::state::AppState;

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(atom)).routes(routes!(rss))
}

struct Entry {
  id: Uuid,
  report: Uuid,
  title: String,
  state: String,
  message: String,
  at: DateTime<Utc>,
}

struct Feed {
  title: String,
  link: String,
  entries: Vec<Entry>,
}

fn escape(text: &str) -> String {
  text
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
}

fn label(state: &str) -> String {
  let mut label = state.replace('_', " ");
  if let Some(first) = label.get_mut(0..1) {
    first.make_ascii_uppercase();
  }
  label
}

/// The last 50 updates of a published page that offers feeds.
async fn feed(state: &AppState, slug: &str) -> ApiResult<Feed> {
  let page = sqlx::query!(
    r#"SELECT id, title, CASE WHEN domain_verified_at IS NOT NULL THEN custom_domain END AS domain
       FROM status_pages WHERE slug = $1 AND published AND feeds"#,
    slug
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  let entries = sqlx::query!(
    r#"SELECT u.id, r.id AS report, r.title, u.state, u.message, u.created_at
       FROM status_report_updates u JOIN status_reports r ON r.id = u.report_id
       WHERE r.page_id = $1 AND NOT r.draft ORDER BY u.id DESC LIMIT 50"#,
    page.id
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| Entry {
    id: row.id,
    report: row.report,
    title: row.title,
    state: row.state,
    message: row.message,
    at: row.created_at,
  })
  .collect();
  Ok(Feed {
    title: page.title,
    link: super::link(state, slug, page.domain.as_deref(), ""),
    entries,
  })
}

fn xml(content_type: &'static str, body: String) -> Response {
  (
    [
      (header::CONTENT_TYPE, content_type),
      (header::CACHE_CONTROL, "public, max-age=60"),
    ],
    body,
  )
    .into_response()
}

/// Get a status page's Atom feed.
///
/// The page's report updates as an Atom feed, newest first.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}/feed.atom", tag = "status-pages",
  params(("slug" = String, Path)), responses((status = 200, content_type = "application/atom+xml", body = String)))]
async fn atom(State(state): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
  let feed = feed(&state, &slug).await?;
  let updated = feed.entries.first().map_or_else(Utc::now, |entry| entry.at);
  let mut body = format!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\">\n\
     <title>{}</title>\n<link href=\"{}\"/>\n<id>{}</id>\n<updated>{}</updated>\n",
    escape(&feed.title),
    escape(&feed.link),
    escape(&feed.link),
    updated.to_rfc3339(),
  );
  for entry in &feed.entries {
    let link = format!("{}/incidents/{}", feed.link.trim_end_matches('/'), entry.report);
    let _ = write!(
      body,
      "<entry>\n<title>{}: {}</title>\n<link href=\"{}\"/>\n<id>urn:uuid:{}</id>\n<updated>{}</updated>\n\
       <content type=\"text\">{}</content>\n</entry>\n",
      escape(&entry.title),
      escape(&label(&entry.state)),
      escape(&link),
      entry.id,
      entry.at.to_rfc3339(),
      escape(&entry.message),
    );
  }
  body.push_str("</feed>\n");
  Ok(xml("application/atom+xml; charset=utf-8", body))
}

/// Get a status page's RSS feed.
///
/// The page's report updates as an RSS 2.0 feed, newest first.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}/feed.rss", tag = "status-pages",
  params(("slug" = String, Path)), responses((status = 200, content_type = "application/rss+xml", body = String)))]
async fn rss(State(state): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
  let feed = feed(&state, &slug).await?;
  let mut body = format!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<rss version=\"2.0\">\n<channel>\n<title>{}</title>\n\
     <link>{}</link>\n<description>{}</description>\n",
    escape(&feed.title),
    escape(&feed.link),
    escape(&format!("Incidents and maintenance on {}", feed.title)),
  );
  for entry in &feed.entries {
    let link = format!("{}/incidents/{}", feed.link.trim_end_matches('/'), entry.report);
    let _ = write!(
      body,
      "<item>\n<title>{}: {}</title>\n<link>{}</link>\n<guid isPermaLink=\"false\">{}</guid>\n\
       <pubDate>{}</pubDate>\n<description>{}</description>\n</item>\n",
      escape(&entry.title),
      escape(&label(&entry.state)),
      escape(&link),
      entry.id,
      entry.at.to_rfc2822(),
      escape(&entry.message),
    );
  }
  body.push_str("</channel>\n</rss>\n");
  Ok(xml("application/rss+xml; charset=utf-8", body))
}
