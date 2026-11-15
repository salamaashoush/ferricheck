use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ApiError;

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;

/// Keyset pagination over time-ordered ids: pass the previous page's
/// `nextCursor` as `before`.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct Cursor {
  pub before: Option<Uuid>,
  pub limit: Option<u32>,
}

impl Cursor {
  #[must_use]
  pub fn limit(&self) -> i64 {
    i64::from(self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))
  }

  /// `before`, or the largest id, so `id < before` always applies.
  #[must_use]
  pub fn before(&self) -> Uuid {
    self.before.unwrap_or(Uuid::max())
  }
}

/// An organization-wide list narrowed to some projects.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ProjectFacet {
  /// Only these projects', each by slug or id; repeat it for more than
  /// one. A project the caller does not reach is not found.
  #[serde(default)]
  pub project: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
  pub items: Vec<T>,
  pub next_cursor: Option<Uuid>,
}

impl<T> Page<T> {
  /// A list that cannot grow past a small bound, whole, as its one page.
  #[must_use]
  pub const fn all(items: Vec<T>) -> Self {
    Self {
      items,
      next_cursor: None,
    }
  }

  /// A page of a list read whole and kept in its own order: the items after
  /// the one the cursor names, up to the limit. A cursor naming an item no
  /// longer listed starts again from the top rather than skip what follows.
  pub fn after(items: Vec<T>, cursor: &Cursor, id: impl Fn(&T) -> Uuid) -> Self {
    let start = cursor
      .before
      .and_then(|before| items.iter().position(|item| id(item) == before))
      .map_or(0, |at| at + 1);
    let rest: Vec<T> = items.into_iter().skip(start).collect();
    Self::from_overfetch(rest, cursor.limit(), id)
  }

  /// Given one row more than the limit, trims it and points the cursor at
  /// the last row kept.
  pub fn from_overfetch(mut items: Vec<T>, limit: i64, id: impl Fn(&T) -> Uuid) -> Self {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let next_cursor = if items.len() > limit {
      items.truncate(limit);
      items.last().map(&id)
    } else {
      None
    };
    Self { items, next_cursor }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Created {
  pub id: Uuid,
}

/// A JSON Lines download, sent as the rows are read so it never sits in
/// memory whole.
pub fn json_lines<S>(filename: &str, lines: S) -> axum::response::Response
where
  S: futures::Stream<Item = Result<String, sqlx::Error>> + Send + 'static,
{
  use axum::http::header;
  use axum::response::IntoResponse as _;
  use futures::StreamExt as _;
  let body = lines.map(|line| {
    line.map(|mut line| {
      line.push('\n');
      bytes::Bytes::from(line)
    })
  });
  (
    [
      (header::CONTENT_TYPE, "application/x-ndjson".to_owned()),
      (
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\""),
      ),
    ],
    axum::body::Body::from_stream(Box::pin(body)),
  )
    .into_response()
}

pub fn non_empty(field: &'static str, value: &str, max: usize) -> Result<String, ApiError> {
  let value = value.trim();
  if value.is_empty() {
    return Err(ApiError::Unprocessable(format!("{field} must not be empty")));
  }
  if value.chars().count() > max {
    return Err(ApiError::Unprocessable(format!(
      "{field} must be at most {max} characters"
    )));
  }
  Ok(value.to_owned())
}

/// `non_empty` for a value a form edits: the error names `field`, so the
/// form can put it on the input.
pub fn required(field: &'static str, value: &str, max: usize) -> Result<String, ApiError> {
  non_empty(field, value, max).map_err(|error| ApiError::invalid(field, error.to_string()))
}

/// Lowercase, ASCII, hyphen-separated; derived from a name when not given.
#[must_use]
pub fn slugify(text: &str) -> String {
  let mut slug = String::with_capacity(text.len());
  for c in text.chars() {
    if c.is_ascii_alphanumeric() {
      slug.push(c.to_ascii_lowercase());
    } else if !slug.ends_with('-') && !slug.is_empty() {
      slug.push('-');
    }
  }
  slug
    .trim_end_matches('-')
    .chars()
    .take(40)
    .collect::<String>()
    .trim_end_matches('-')
    .to_owned()
}

/// Whether Postgres knows `zone` as a time zone, which is what every query
/// converting times with it needs.
pub async fn known_time_zone(db: &sqlx::PgPool, zone: &str) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1) AS "known!""#,
    zone
  )
  .fetch_one(db)
  .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn slugs() {
    assert_eq!(slugify("Acme Corp!"), "acme-corp");
    assert_eq!(slugify("  --Hello__World-- "), "hello-world");
  }

  #[test]
  fn a_list_read_whole_pages_in_its_own_order() {
    let ids: Vec<Uuid> = [5, 2, 9, 1, 7].into_iter().map(Uuid::from_u128).collect();
    let mut cursor = Cursor {
      before: None,
      limit: Some(2),
    };
    let mut seen = Vec::new();
    loop {
      let page = Page::after(ids.clone(), &cursor, |id| *id);
      seen.extend(page.items);
      match page.next_cursor {
        Some(next) => cursor.before = Some(next),
        None => break,
      }
    }
    assert_eq!(seen, ids, "every item once, in the list's order");
    let gone = Cursor {
      before: Some(Uuid::from_u128(42)),
      limit: Some(2),
    };
    assert_eq!(Page::after(ids.clone(), &gone, |id| *id).items, ids[..2]);
  }

  #[test]
  fn pages_trim_the_overfetch() {
    let ids: Vec<Uuid> = (1..=4).map(Uuid::from_u128).collect();
    let page = Page::from_overfetch(ids.clone(), 3, |id| *id);
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.next_cursor, Some(ids[2]));
    let last = Page::from_overfetch(ids[..2].to_vec(), 3, |id| *id);
    assert_eq!(last.next_cursor, None);
  }
}
