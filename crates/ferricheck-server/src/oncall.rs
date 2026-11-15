//! Who is on call, and when. A schedule's layers each hand a rotation of
//! members a shift of fixed length from the layer's start, only within its
//! weekly hours when it has some, and only while the layer was in effect; a
//! later layer wins over an earlier one where both have someone, and an
//! override wins over every layer. The weekly hours are local to the
//! schedule's time zone, so Postgres turns them into instants.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One weekly window a layer is on call in: `day` 0 is Monday; `to` before
/// `from` runs past midnight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Hours {
  pub day: u8,
  /// `HH:MM`, local.
  pub from: String,
  /// `HH:MM`, local.
  pub to: String,
}

#[derive(Debug, Clone)]
pub struct Layer {
  pub id: Uuid,
  pub position: i16,
  pub starts_at: DateTime<Utc>,
  pub shift: Duration,
  pub members: Vec<Uuid>,
  pub effective_from: DateTime<Utc>,
  pub effective_to: Option<DateTime<Utc>>,
  /// The instants it is on call in, over the span asked about; none when it
  /// has no weekly hours.
  pub windows: Option<Vec<(DateTime<Utc>, DateTime<Utc>)>>,
}

#[derive(Debug, Clone)]
pub struct Override {
  pub user: Uuid,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shift {
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  pub user_id: Uuid,
}

fn clip(
  start: DateTime<Utc>,
  end: DateTime<Utc>,
  from: DateTime<Utc>,
  to: DateTime<Utc>,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
  let (start, end) = (start.max(from), end.min(to));
  (start < end).then_some((start, end))
}

/// A layer's shifts within `from..to`.
#[must_use]
pub fn layer_shifts(layer: &Layer, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Shift> {
  let mut shifts = Vec::new();
  let Some((from, to)) = clip(
    from,
    to,
    layer.effective_from.max(layer.starts_at),
    layer.effective_to.unwrap_or(DateTime::<Utc>::MAX_UTC),
  ) else {
    return shifts;
  };
  if layer.members.is_empty() || layer.shift <= Duration::zero() {
    return shifts;
  }
  let shift_seconds = layer.shift.num_seconds();
  let mut index = (from - layer.starts_at).num_seconds().div_euclid(shift_seconds);
  loop {
    let start = layer.starts_at + Duration::seconds(index * shift_seconds);
    if start >= to {
      break;
    }
    let end = start + layer.shift;
    let member =
      layer.members[usize::try_from(index.rem_euclid(i64::try_from(layer.members.len()).unwrap_or(1))).unwrap_or(0)];
    if let Some((start, end)) = clip(start, end, from, to) {
      match &layer.windows {
        None => shifts.push(Shift {
          starts_at: start,
          ends_at: end,
          user_id: member,
        }),
        Some(windows) => shifts.extend(windows.iter().filter_map(|(a, b)| {
          clip(start, end, *a, *b).map(|(starts_at, ends_at)| Shift {
            starts_at,
            ends_at,
            user_id: member,
          })
        })),
      }
    }
    index += 1;
  }
  shifts
}

/// Who is on call over `from..to`, overrides first, then the highest layer
/// with someone; adjacent shifts of one person merge.
#[must_use]
pub fn final_shifts(layers: &[Layer], overrides: &[Override], from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Shift> {
  let per_layer: Vec<(i16, Vec<Shift>)> = layers
    .iter()
    .map(|layer| (layer.position, layer_shifts(layer, from, to)))
    .collect();
  let mut cuts: BTreeSet<DateTime<Utc>> = BTreeSet::from([from, to]);
  for (_, shifts) in &per_layer {
    for shift in shifts {
      cuts.insert(shift.starts_at);
      cuts.insert(shift.ends_at);
    }
  }
  for o in overrides {
    if let Some((a, b)) = clip(o.starts_at, o.ends_at, from, to) {
      cuts.insert(a);
      cuts.insert(b);
    }
  }
  let cuts: Vec<DateTime<Utc>> = cuts.into_iter().collect();
  let mut result: Vec<Shift> = Vec::new();
  for pair in cuts.windows(2) {
    let (a, b) = (pair[0], pair[1]);
    let who = overrides
      .iter()
      .rev()
      .find(|o| o.starts_at <= a && a < o.ends_at)
      .map(|o| o.user)
      .or_else(|| {
        per_layer
          .iter()
          .filter(|(_, shifts)| !shifts.is_empty())
          .max_by_key(|(position, shifts)| (shifts.iter().any(|s| s.starts_at <= a && a < s.ends_at), *position))
          .and_then(|(_, shifts)| shifts.iter().find(|s| s.starts_at <= a && a < s.ends_at))
          .map(|s| s.user_id)
      });
    let Some(user) = who else { continue };
    match result.last_mut() {
      Some(last) if last.user_id == user && last.ends_at == a => last.ends_at = b,
      _ => result.push(Shift {
        starts_at: a,
        ends_at: b,
        user_id: user,
      }),
    }
  }
  result
}

/// The moments in `from..to` nobody is on call.
#[must_use]
pub fn gaps(shifts: &[Shift], from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
  let mut gaps = Vec::new();
  let mut at = from;
  for shift in shifts {
    if shift.starts_at > at {
      gaps.push((at, shift.starts_at));
    }
    at = at.max(shift.ends_at);
  }
  if at < to {
    gaps.push((at, to));
  }
  gaps
}

/// A schedule's layers in effect at some point of `from..to`, with their
/// weekly hours as instants over that span, and its overrides there.
pub async fn load(
  conn: &mut sqlx::PgConnection,
  schedule: Uuid,
  from: DateTime<Utc>,
  to: DateTime<Utc>,
) -> sqlx::Result<(Vec<Layer>, Vec<Override>)> {
  let rows = sqlx::query!(
    r#"SELECT l.id, l.position, l.starts_at, l.shift_minutes, l.effective_from, l.effective_to,
              jsonb_array_length(l.hours) > 0 AS "restricted!",
              coalesce((SELECT array_agg(m.user_id ORDER BY m.position) FROM on_call_layer_members m
                        WHERE m.layer_id = l.id), '{}') AS "members!",
              coalesce((SELECT array_agg(w.start ORDER BY w.start) FROM layer_hours(l, s.time_zone, $2, $3) w), '{}')
                AS "window_starts!",
              coalesce((SELECT array_agg(w.finish ORDER BY w.start) FROM layer_hours(l, s.time_zone, $2, $3) w), '{}')
                AS "window_ends!"
       FROM on_call_layers l JOIN on_call_schedules s ON s.id = l.schedule_id
       WHERE l.schedule_id = $1 AND l.effective_from < $3 AND (l.effective_to IS NULL OR l.effective_to > $2)
       ORDER BY l.position, l.effective_from"#,
    schedule,
    from,
    to,
  )
  .fetch_all(&mut *conn)
  .await?;
  let layers = rows
    .into_iter()
    .map(|row| Layer {
      id: row.id,
      position: row.position,
      starts_at: row.starts_at,
      shift: Duration::minutes(i64::from(row.shift_minutes)),
      members: row.members,
      effective_from: row.effective_from,
      effective_to: row.effective_to,
      windows: row
        .restricted
        .then(|| row.window_starts.into_iter().zip(row.window_ends).collect()),
    })
    .collect();
  let overrides = sqlx::query!(
    "SELECT user_id, starts_at, ends_at FROM on_call_overrides
     WHERE schedule_id = $1 AND starts_at < $3 AND ends_at > $2 ORDER BY created_at, id",
    schedule,
    from,
    to,
  )
  .fetch_all(&mut *conn)
  .await?
  .into_iter()
  .map(|row| Override {
    user: row.user_id,
    starts_at: row.starts_at,
    ends_at: row.ends_at,
  })
  .collect();
  Ok((layers, overrides))
}

/// The moment by the database's clock, which stamps when a rotation takes
/// effect and when an override was made. Who is on call now is asked at
/// that moment, not this server's own: a server running behind would find
/// a schedule made a moment ago not yet begun, and nobody to page.
pub async fn now(conn: &mut sqlx::PgConnection) -> sqlx::Result<DateTime<Utc>> {
  sqlx::query_scalar!(r#"SELECT clock_timestamp() AS "now!""#)
    .fetch_one(conn)
    .await
}

/// Who is on call for the schedule at `at`, if anyone.
pub async fn on_call_at(
  conn: &mut sqlx::PgConnection,
  schedule: Uuid,
  at: DateTime<Utc>,
) -> sqlx::Result<Option<Uuid>> {
  let until = at + Duration::minutes(1);
  let (layers, overrides) = load(conn, schedule, at, until).await?;
  Ok(
    final_shifts(&layers, &overrides, at, until)
      .first()
      .map(|shift| shift.user_id),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
  }

  fn layer(position: i16, members: &[Uuid], hours: Option<Vec<(DateTime<Utc>, DateTime<Utc>)>>) -> Layer {
    Layer {
      id: Uuid::now_v7(),
      position,
      starts_at: at("2026-11-02T09:00:00Z"),
      shift: Duration::days(1),
      members: members.to_vec(),
      effective_from: at("2026-11-01T00:00:00Z"),
      effective_to: None,
      windows: hours,
    }
  }

  #[test]
  fn shifts_rotate_layers_stack_and_overrides_win() {
    let (ana, ben, cy) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let days = layer(0, &[ana, ben], None);
    let evening = layer(
      1,
      &[cy],
      Some(vec![(at("2026-11-02T18:00:00Z"), at("2026-11-02T22:00:00Z"))]),
    );
    let cover = Override {
      user: cy,
      starts_at: at("2026-11-03T12:00:00Z"),
      ends_at: at("2026-11-03T13:00:00Z"),
    };
    let (from, to) = (at("2026-11-02T09:00:00Z"), at("2026-11-04T09:00:00Z"));
    let shifts = final_shifts(&[days, evening], &[cover], from, to);
    let who: Vec<(Uuid, DateTime<Utc>)> = shifts.iter().map(|s| (s.user_id, s.starts_at)).collect();
    assert_eq!(
      who,
      vec![
        (ana, at("2026-11-02T09:00:00Z")),
        (cy, at("2026-11-02T18:00:00Z")),
        (ana, at("2026-11-02T22:00:00Z")),
        (ben, at("2026-11-03T09:00:00Z")),
        (cy, at("2026-11-03T12:00:00Z")),
        (ben, at("2026-11-03T13:00:00Z")),
      ]
    );
    assert_eq!(gaps(&shifts, from, to), Vec::new());
    assert_eq!(
      gaps(&shifts, at("2026-11-02T08:00:00Z"), to),
      vec![(at("2026-11-02T08:00:00Z"), at("2026-11-02T09:00:00Z"))],
      "nobody before the first handoff"
    );
  }
}
