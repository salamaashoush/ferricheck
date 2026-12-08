//! Delivers each organization's audit log to its destinations: an
//! S3-compatible bucket, an object an hour, and a Splunk HTTP Event
//! Collector, in acknowledged batches.
//!
//! The statement that writes an entry queues it once per destination
//! (`audit_deliveries`). A destination is delivered for by whichever replica
//! takes its lease (`FOR NO KEY UPDATE SKIP LOCKED`); one that dies lets the lease
//! lapse and another takes it. Entries are sealed into a batch, committed,
//! before anything is sent, so a batch sent again holds the same entries in
//! the same order, and they leave the outbox only once the destination has
//! them:
//!
//! - An object is written with `If-None-Match: *`, so it is written once and
//!   never rewritten. Sent again after a crash, it finds itself there; the
//!   object is read back and, holding the same bytes, counts as delivered.
//!   Holding other bytes, it is someone else's: the batch is written beside
//!   it, under a key naming the batch, and the clash is audited.
//! - A Splunk batch goes out on a channel of its own, marked sent in a
//!   committed update that only one replica can make. The collector's
//!   acknowledgement decides delivery, and is recorded the moment it is
//!   heard (`confirmed_at`): Splunk answers true for an acknowledgement id
//!   once and then forgets it, so a replica dying after hearing it must not
//!   leave the next one asking again. A batch whose answer was lost asks
//!   its acknowledgement before it is ever sent again, and is sent again
//!   only when Splunk has not indexed it for ten minutes, its events marked
//!   as possibly repeated, as Splunk advises.
//!
//! Failures back off from 30 seconds to an hour and keep every entry.
//! [`pause_stuck`] switches off a destination failing for three days or
//! holding more than [`MAX_WAITING`] entries, drops what waited for it with
//! a gap on record, and tells the organization's owners; [`purge`] deletes
//! dropped and removed entries a batch at a time.

use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use flate2::Compression;
use flate2::write::GzEncoder;
use futures::future::BoxFuture;
use hmac::{Hmac, KeyInit as _, Mac as _};
use http_body_util::BodyExt;
use object_store::aws::AmazonS3Builder;
use object_store::client::{
  HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse, HttpResponseBody, HttpService,
};
use object_store::path::Path as StorePath;
use object_store::{ClientOptions, ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload, RetryConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::Row as _;
use uuid::Uuid;

use crate::crypto::Purpose;
use crate::egress::Egress;
use crate::state::AppState;

/// How often each replica looks for destinations with work.
const EVERY: Duration = Duration::from_secs(5);
/// An hour's object is written once the hour has been over this long, so
/// entries committed just after it ends are in it.
const GRACE_MINUTES: i32 = 2;
/// Entries in one Splunk batch.
const SPLUNK_BATCH: i64 = 500;
/// Entries in one object; an hour holding more is written in parts.
const OBJECT_BATCH: i64 = 100_000;
/// How long a batch Splunk took but has not indexed waits before it is
/// sent again.
const ACK_GIVE_UP_MINUTES: i64 = 10;
/// Destinations one pass of a replica takes at once.
const LEASES: i64 = 8;
/// Entries one destination may have waiting before it is paused.
pub const MAX_WAITING: i64 = 100_000;
/// How long a destination may fail before it is paused.
pub const FAILING_HOURS: i32 = 72;
/// Rows one purge pass deletes.
const PURGE_BATCH: i64 = 5_000;
/// Batches one lease delivers before letting another destination's turn
/// come.
const BATCHES_PER_LEASE: usize = 20;

/// Where a destination delivers, without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DestinationConfig {
  /// An S3-compatible bucket: AWS, or any store answering the S3 API.
  #[serde(rename = "s3", rename_all = "camelCase")]
  S3 {
    /// The store's URL; AWS when absent.
    #[serde(default)]
    endpoint: Option<String>,
    region: String,
    bucket: String,
    /// Prepended to every key, such as `ferricheck/`.
    #[serde(default)]
    prefix: String,
    /// Address the bucket in the path rather than the host name, as most
    /// stores other than AWS expect.
    #[serde(default)]
    path_style: bool,
    access_key_id: String,
  },
  /// A Splunk HTTP Event Collector with indexer acknowledgement on.
  #[serde(rename = "splunk", rename_all = "camelCase")]
  Splunk {
    /// The collector's base URL, such as `https://splunk.example.com:8088`.
    url: String,
    #[serde(default)]
    index: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    sourcetype: Option<String>,
  },
  /// A generic HTTPS webhook receiving HMAC-SHA256 signed NDJSON batches.
  #[serde(rename = "webhook", rename_all = "camelCase")]
  GenericWebhook {
    /// The webhook endpoint URL.
    url: String,
  },
  /// Datadog Logs HTTP Intake (v2).
  #[serde(rename = "datadog", rename_all = "camelCase")]
  Datadog {
    /// Datadog site hostname, such as `datadoghq.com` or `datadoghq.eu`.
    site: String,
    /// Service name attached to each log entry; defaults to `ferricheck`.
    #[serde(default)]
    service: Option<String>,
  },
  /// Elasticsearch or `OpenSearch` `_bulk` API.
  #[serde(rename = "elastic", rename_all = "camelCase")]
  Elastic {
    /// The cluster's base URL, such as `https://elastic.example.com:9200`.
    url: String,
    /// Target index name for `_bulk` actions.
    index: String,
  },
}

impl DestinationConfig {
  #[must_use]
  pub const fn kind(&self) -> &'static str {
    match self {
      Self::S3 { .. } => "s3",
      Self::Splunk { .. } => "splunk",
      Self::GenericWebhook { .. } => "webhook",
      Self::Datadog { .. } => "datadog",
      Self::Elastic { .. } => "elastic",
    }
  }
}

/// Allowed Datadog site hostnames for Logs HTTP Intake (v2).
pub const DATADOG_SITES: &[&str] = &[
  "datadoghq.com",
  "datadoghq.eu",
  "us3.datadoghq.com",
  "us5.datadoghq.com",
  "ap1.datadoghq.com",
  "ap2.datadoghq.com",
  "ddog-gov.com",
];

/// Normalizes and validates a Datadog site hostname against [`DATADOG_SITES`].
pub fn validate_datadog_site(site: &str) -> Result<String, &'static str> {
  let normalized = site.trim().to_ascii_lowercase();
  if DATADOG_SITES.contains(&normalized.as_str()) {
    Ok(normalized)
  } else {
    Err(
      "must be a supported Datadog site (e.g. datadoghq.com, datadoghq.eu, us3.datadoghq.com, us5.datadoghq.com, ap1.datadoghq.com, ddog-gov.com)",
    )
  }
}

/// Validates an Elasticsearch/`OpenSearch` index name (`^[a-z0-9._-]+$`, max 128
/// chars, no leading `-`, `_`, or `+`, and not `.` or `..`).
pub fn validate_elastic_index(index: &str) -> Result<String, &'static str> {
  let trimmed = index.trim();
  if trimmed.is_empty() {
    return Err("must not be empty");
  }
  if trimmed.len() > 128 {
    return Err("must be at most 128 characters");
  }
  if matches!(trimmed, "." | "..") {
    return Err("must not be '.' or '..'");
  }
  if trimmed.starts_with(['-', '_', '+']) {
    return Err("must not start with '-', '_', or '+'");
  }
  if !trimmed
    .bytes()
    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
  {
    return Err("must contain only lowercase letters, digits, '.', '_', or '-'");
  }
  Ok(trimmed.to_owned())
}

/// A destination as its lease hands it to a replica.
#[derive(Debug, Clone)]
pub struct Destination {
  pub id: Uuid,
  pub org: Uuid,
  pub config: DestinationConfig,
  /// The bucket's secret access key, or the collector's token.
  pub secret: String,
}

impl Destination {
  async fn load(state: &AppState, id: Uuid, org: Uuid, config: Value, sealed: &[u8]) -> anyhow::Result<Self> {
    let secret = state.keys.open(org, Purpose::AuditDestination, sealed).await?;
    Ok(Self {
      id,
      org,
      config: serde_json::from_value(config)?,
      secret: String::from_utf8(secret)?,
    })
  }

  /// The destination `id` of `org`, secret opened.
  pub async fn of(state: &AppState, org: Uuid, id: Uuid) -> anyhow::Result<Option<Self>> {
    let row = sqlx::query!(
      "SELECT id, org_id, config, secret FROM audit_destinations WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
      id,
      org
    )
    .fetch_optional(&state.db)
    .await?;
    match row {
      Some(row) => Ok(Some(
        Self::load(state, row.id, row.org_id, row.config, &row.secret).await?,
      )),
      None => Ok(None),
    }
  }
}

/// Every replica's loop.
pub async fn run_delivery(state: AppState) {
  let mut tick = tokio::time::interval(EVERY);
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    let sweep = crate::sweep::drain(LEASES, || async {
      deliver_due(&state).await.map(crate::sweep::Pass::moved)
    });
    if let Err(error) = sweep.await {
      tracing::warn!(error = format!("{error:#}"), "audit delivery failed");
    }
  }
}

/// Takes the lease of every destination with work due, up to [`LEASES`], and
/// delivers for each. Answers how many it took.
pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  // Static parameterized runtime query so `SQLX_OFFLINE=true` stays valid
  // after expanding streaming delivery to all non-S3 SIEM destinations.
  let taken = sqlx::query(
    r"UPDATE audit_destinations d SET leased_until = now() + interval '5 minutes'
       WHERE d.id IN (
         SELECT d.id FROM audit_destinations d JOIN organizations o ON o.id = d.org_id
         WHERE d.enabled AND d.deleted_at IS NULL AND d.next_attempt_at <= now() AND (d.leased_until IS NULL OR d.leased_until < now())
           AND EXISTS (SELECT 1 FROM audit_deliveries x WHERE x.destination_id = d.id
                         AND (d.dropped_through IS NULL OR x.entry_id > d.dropped_through)
                         AND (d.kind <> 's3' OR x.batch_id IS NOT NULL
                              OR x.hour <= now() - make_interval(hours => 1, mins => $1)
                              OR o.deletion_requested_at IS NOT NULL))
         ORDER BY d.next_attempt_at
         FOR NO KEY UPDATE OF d SKIP LOCKED LIMIT $2)
       RETURNING d.id, d.org_id, d.config, d.secret",
  )
  .bind(GRACE_MINUTES)
  .bind(LEASES)
  .fetch_all(&state.db)
  .await?;
  let mut rows = Vec::with_capacity(taken.len());
  for row in taken {
    rows.push((
      row.try_get::<Uuid, _>("id")?,
      row.try_get::<Uuid, _>("org_id")?,
      row.try_get::<Value, _>("config")?,
      row.try_get::<Vec<u8>, _>("secret")?,
    ));
  }
  let count = rows.len();
  let runs = rows.into_iter().map(|(id, org_id, config, secret)| async move {
    let outcome = match Destination::load(state, id, org_id, config, &secret).await {
      Ok(destination) => deliver(state, &destination).await,
      Err(error) => Err(error),
    };
    if let Err(error) = settle(state, id, outcome).await {
      tracing::warn!(%error, destination = %id, "recording an audit delivery failed");
    }
  });
  futures::future::join_all(runs).await;
  Ok(count)
}

/// What one lease got done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
  /// Everything due went out.
  Done,
  /// A batch waits on the collector's acknowledgement.
  Waiting,
}

/// Delivers `destination`'s batches, sealing new ones as it goes, until
/// nothing is due.
pub async fn deliver(state: &AppState, destination: &Destination) -> anyhow::Result<Progress> {
  for _ in 0..BATCHES_PER_LEASE {
    let batch = match open_batch(state, destination.id).await? {
      Some(batch) => batch,
      None => match seal(state, destination).await? {
        Some(batch) => batch,
        None => return Ok(Progress::Done),
      },
    };
    match send(state, destination, &batch).await? {
      Sent::Delivered => finish(state, destination.id, batch.id).await?,
      Sent::Waiting => return Ok(Progress::Waiting),
    }
  }
  Ok(Progress::Done)
}

/// Records how a lease went and lets it go: a success clears the failure,
/// a failure backs the destination off.
async fn settle(state: &AppState, id: Uuid, outcome: anyhow::Result<Progress>) -> sqlx::Result<()> {
  match outcome {
    Ok(progress) => {
      let wait = if progress == Progress::Waiting { 5.0 } else { 0.0 };
      sqlx::query!(
        "UPDATE audit_destinations SET leased_until = NULL, attempts = 0, failing_since = NULL, last_error = NULL,
                next_attempt_at = now() + make_interval(secs => $2)
         WHERE id = $1",
        id,
        wait,
      )
      .execute(&state.db)
      .await?;
    },
    Err(error) => {
      let message: String = format!("{error:#}").chars().take(1000).collect();
      sqlx::query!(
        "UPDATE audit_destinations SET leased_until = NULL, attempts = attempts + 1,
                failing_since = coalesce(failing_since, now()), last_error = $2,
                next_attempt_at = now() + least(interval '1 hour', interval '30 seconds' * power(2, least(attempts, 12)))
         WHERE id = $1",
        id,
        message,
      )
      .execute(&state.db)
      .await?;
    },
  }
  Ok(())
}

/// A batch sealed and not yet delivered.
#[derive(Debug, Clone)]
pub struct Batch {
  pub id: Uuid,
  pub object_key: Option<String>,
  pub ack_channel: Option<Uuid>,
  pub sent_at: Option<DateTime<Utc>>,
  pub ack_id: Option<i64>,
  pub confirmed_at: Option<DateTime<Utc>>,
  pub resends: i32,
}

async fn open_batch(state: &AppState, destination: Uuid) -> sqlx::Result<Option<Batch>> {
  sqlx::query_as!(
    Batch,
    "SELECT id, object_key, ack_channel, sent_at, ack_id, confirmed_at, resends FROM audit_batches
     WHERE destination_id = $1 AND delivered_at IS NULL AND dropped_at IS NULL ORDER BY id LIMIT 1",
    destination
  )
  .fetch_optional(&state.db)
  .await
}

/// Seals the next batch from the outbox, under the destination's row lock
/// so two replicas never seal at once: the oldest closed hour for a bucket,
/// the oldest entries for Splunk.
async fn seal(state: &AppState, destination: &Destination) -> anyhow::Result<Option<Batch>> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT o.deletion_requested_at IS NOT NULL AS "deleting!", d.dropped_through FROM audit_destinations d
       JOIN organizations o ON o.id = d.org_id
       WHERE d.id = $1 AND d.deleted_at IS NULL AND d.enabled FOR NO KEY UPDATE OF d"#,
    destination.id
  )
  .fetch_optional(&mut *tx)
  .await?;
  let Some(row) = row else {
    return Ok(None);
  };
  let after = row.dropped_through.unwrap_or(Uuid::nil());
  let batch = match &destination.config {
    DestinationConfig::S3 { prefix, .. } => seal_hour(&mut tx, destination.id, prefix, row.deleting, after).await?,
    DestinationConfig::Splunk { .. }
    | DestinationConfig::GenericWebhook { .. }
    | DestinationConfig::Datadog { .. }
    | DestinationConfig::Elastic { .. } => seal_next(&mut tx, destination.id, after).await?,
  };
  let Some(batch) = batch else {
    return Ok(None);
  };
  sqlx::query!(
    "UPDATE audit_batches SET entries = (SELECT count(*) FROM audit_deliveries WHERE batch_id = $1) WHERE id = $1",
    batch.id
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(Some(batch))
}

/// Seals a bucket's oldest closed hour (any hour, for an organization
/// being deleted) as that hour's next part, of the entries after `after`.
async fn seal_hour(
  tx: &mut sqlx::PgConnection,
  destination: Uuid,
  prefix: &str,
  deleting: bool,
  after: Uuid,
) -> anyhow::Result<Option<Batch>> {
  let hour = sqlx::query_scalar!(
    "SELECT hour FROM audit_deliveries WHERE destination_id = $1 AND batch_id IS NULL AND entry_id > $4
       AND (hour <= now() - make_interval(hours => 1, mins => $2) OR $3)
     ORDER BY hour LIMIT 1",
    destination,
    GRACE_MINUTES,
    deleting,
    after,
  )
  .fetch_optional(&mut *tx)
  .await?;
  let Some(hour) = hour else {
    return Ok(None);
  };
  let part = sqlx::query_scalar!(
    r#"SELECT coalesce(max(part) + 1, 0) AS "part!" FROM audit_batches WHERE destination_id = $1 AND hour = $2"#,
    destination,
    hour
  )
  .fetch_one(&mut *tx)
  .await?;
  let key = object_key(prefix, hour, destination, part);
  let id = sqlx::query_scalar!(
    "INSERT INTO audit_batches (destination_id, hour, part, object_key, entries) VALUES ($1, $2, $3, $4, 0)
     RETURNING id",
    destination,
    hour,
    part,
    key,
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE audit_deliveries SET batch_id = $3 WHERE destination_id = $1 AND entry_id IN (
       SELECT entry_id FROM audit_deliveries WHERE destination_id = $1 AND hour = $2 AND batch_id IS NULL
         AND entry_id > $5
       ORDER BY entry_id LIMIT $4)",
    destination,
    hour,
    id,
    OBJECT_BATCH,
    after,
  )
  .execute(&mut *tx)
  .await?;
  Ok(Some(Batch {
    id,
    object_key: Some(key),
    ack_channel: None,
    sent_at: None,
    ack_id: None,
    confirmed_at: None,
    resends: 0,
  }))
}

/// Seals the oldest entries after `after` waiting for a collector.
async fn seal_next(tx: &mut sqlx::PgConnection, destination: Uuid, after: Uuid) -> anyhow::Result<Option<Batch>> {
  let any = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM audit_deliveries WHERE destination_id = $1 AND batch_id IS NULL
                      AND entry_id > $2) AS "e!""#,
    destination,
    after
  )
  .fetch_one(&mut *tx)
  .await?;
  if !any {
    return Ok(None);
  }
  let id = sqlx::query_scalar!(
    "INSERT INTO audit_batches (destination_id, entries) VALUES ($1, 0) RETURNING id",
    destination
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE audit_deliveries SET batch_id = $2 WHERE destination_id = $1 AND entry_id IN (
       SELECT entry_id FROM audit_deliveries WHERE destination_id = $1 AND batch_id IS NULL AND entry_id > $4
       ORDER BY hour, entry_id LIMIT $3)",
    destination,
    id,
    SPLUNK_BATCH,
    after,
  )
  .execute(&mut *tx)
  .await?;
  Ok(Some(Batch {
    id,
    object_key: None,
    ack_channel: None,
    sent_at: None,
    ack_id: None,
    confirmed_at: None,
    resends: 0,
  }))
}

/// `{prefix}{yyyy}/{mm}/{dd}/{HH}/{destination}-{part}.jsonl.gz`: by date,
/// in UTC, one destination's parts apart from another's.
#[must_use]
pub fn object_key(prefix: &str, hour: DateTime<Utc>, destination: Uuid, part: i32) -> String {
  format!(
    "{prefix}{}/{destination}-{part:04}.jsonl.gz",
    hour.format("%Y/%m/%d/%H")
  )
}

/// The entries of a batch, oldest first, as delivered.
async fn entries(state: &AppState, batch: Uuid) -> sqlx::Result<Vec<Value>> {
  sqlx::query_scalar!(
    "SELECT entry FROM audit_deliveries WHERE batch_id = $1 ORDER BY entry_id",
    batch
  )
  .fetch_all(&state.db)
  .await
}

/// A batch's entries as JSON Lines, gzipped the same way every time: the
/// same entries always make the same bytes.
pub fn object_bytes(entries: &[Value]) -> anyhow::Result<Vec<u8>> {
  use std::io::Write;
  let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
  for entry in entries {
    serde_json::to_writer(&mut encoder, entry)?;
    encoder.write_all(b"\n")?;
  }
  Ok(encoder.finish()?)
}

async fn finish(state: &AppState, destination: Uuid, batch: Uuid) -> sqlx::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM audit_deliveries WHERE batch_id = $1", batch)
    .execute(&mut *tx)
    .await?;
  sqlx::query!("UPDATE audit_batches SET delivered_at = now() WHERE id = $1", batch)
    .execute(&mut *tx)
    .await?;
  sqlx::query!(
    "UPDATE audit_destinations SET last_delivered_at = now() WHERE id = $1",
    destination
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await
}

/// What sending a batch came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
  Delivered,
  /// Splunk took it and has not indexed it yet.
  Waiting,
}

async fn send(state: &AppState, destination: &Destination, batch: &Batch) -> anyhow::Result<Sent> {
  match &destination.config {
    DestinationConfig::S3 { .. } => {
      let key = batch.object_key.as_deref().context("the batch has no object key")?;
      let bytes = object_bytes(&entries(state, batch.id).await?)?;
      let store = store(state, &destination.config, &destination.secret)?;
      if let Written::Clashed = put_once(&store, key, bytes.clone()).await? {
        let beside = beside(key, batch.id);
        match put_once(&store, &beside, bytes).await? {
          Written::Clashed => bail!("{key} and {beside} both hold other content, and an object is never rewritten"),
          Written::Done => clashed(state, destination, batch.id, key, &beside).await?,
        }
      }
      Ok(Sent::Delivered)
    },
    DestinationConfig::Splunk { .. } => send_splunk(state, destination, batch).await,
    DestinationConfig::GenericWebhook { url } => {
      let items = entries(state, batch.id).await?;
      post_webhook(state, url, &destination.secret, &items).await?;
      Ok(Sent::Delivered)
    },
    DestinationConfig::Datadog { site, service } => {
      let items = entries(state, batch.id).await?;
      post_datadog(state, site, service.as_deref(), &destination.secret, &items).await?;
      Ok(Sent::Delivered)
    },
    DestinationConfig::Elastic { url, index } => {
      let items = entries(state, batch.id).await?;
      post_elastic(state, url, index, &destination.secret, &items).await?;
      Ok(Sent::Delivered)
    },
  }
}

/// Where a batch whose key holds someone else's object is written: beside
/// it, under a key naming the batch, so it is written once too.
#[must_use]
pub fn beside(key: &str, batch: Uuid) -> String {
  let stem = key.strip_suffix(".jsonl.gz").unwrap_or(key);
  format!("{stem}.{batch}.jsonl.gz")
}

/// Records that `batch` went beside `key`, which held other content.
async fn clashed(
  state: &AppState,
  destination: &Destination,
  batch: Uuid,
  key: &str,
  beside: &str,
) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!("UPDATE audit_batches SET object_key = $2 WHERE id = $1", batch, beside)
    .execute(&mut *tx)
    .await?;
  crate::api::audit::write(
    &mut *tx,
    crate::api::audit::Scope::Org(destination.org),
    crate::api::audit::Actor::SYSTEM,
    "audit_destination.object_clashed",
    destination.id,
    json!({ "key": key, "writtenAt": beside }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

/// What writing an object came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
  /// It is there: written now, or before with the same bytes.
  Done,
  /// Something else holds the key.
  Clashed,
}

/// Writes `bytes` at `key` unless something is there; something holding
/// the same bytes is this write, sent before, and counts as delivered.
pub async fn put_once(store: &dyn ObjectStore, key: &str, bytes: Vec<u8>) -> anyhow::Result<Written> {
  let path = StorePath::from(key);
  let payload = PutPayload::from(Bytes::from(bytes.clone()));
  match store
    .put_opts(
      &path,
      payload,
      PutOptions {
        mode: PutMode::Create,
        ..PutOptions::default()
      },
    )
    .await
  {
    Ok(_) => Ok(Written::Done),
    Err(object_store::Error::AlreadyExists { .. }) => {
      // The store is the customer's and may answer with anything, of any
      // size: read no more than this batch's own length, one byte past it
      // being a clash already.
      let mut stream = store.get(&path).await?.into_stream();
      let mut there = Vec::with_capacity(bytes.len());
      while let Some(chunk) = futures::StreamExt::next(&mut stream).await {
        let chunk = chunk?;
        if there.len() + chunk.len() > bytes.len() {
          return Ok(Written::Clashed);
        }
        there.extend_from_slice(&chunk);
      }
      if there == bytes {
        Ok(Written::Done)
      } else {
        Ok(Written::Clashed)
      }
    },
    Err(error) => Err(error.into()),
  }
}

/// The bucket a destination names, reached through the egress client.
pub fn store(state: &AppState, config: &DestinationConfig, secret: &str) -> anyhow::Result<Box<dyn ObjectStore>> {
  let DestinationConfig::S3 {
    endpoint,
    region,
    bucket,
    path_style,
    access_key_id,
    ..
  } = config
  else {
    bail!("not a bucket");
  };
  let mut builder = AmazonS3Builder::new()
    .with_bucket_name(bucket)
    .with_region(region)
    .with_access_key_id(access_key_id)
    .with_secret_access_key(secret)
    .with_http_connector(EgressConnector(state.egress.clone()))
    .with_retry(RetryConfig {
      max_retries: 1,
      retry_timeout: Duration::from_secs(60),
      ..RetryConfig::default()
    })
    .with_client_options(ClientOptions::new().with_timeout(Duration::from_secs(60)));
  if let Some(endpoint) = endpoint {
    builder = builder
      .with_endpoint(endpoint.trim_end_matches('/'))
      .with_allow_http(endpoint.starts_with("http://"))
      .with_virtual_hosted_style_request(!path_style);
  }
  Ok(Box::new(builder.build()?))
}

/// Sends object store requests through [`Egress`], so a bucket's endpoint
/// is held to the same addresses as every customer URL.
#[derive(Clone)]
struct EgressConnector(Egress);

impl std::fmt::Debug for EgressConnector {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("EgressConnector")
  }
}

impl HttpConnector for EgressConnector {
  fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
    Ok(HttpClient::new(self.clone()))
  }
}

impl HttpService for EgressConnector {
  fn call<'life0, 'async_trait>(
    &'life0 self,
    request: HttpRequest,
  ) -> BoxFuture<'async_trait, Result<HttpResponse, HttpError>>
  where
    'life0: 'async_trait,
    Self: 'async_trait,
  {
    Box::pin(async move {
      let failed = |kind: HttpErrorKind| move |error: anyhow::Error| HttpError::new(kind, std::io::Error::other(error));
      let (parts, body) = request.into_parts();
      let body = body
        .collect()
        .await
        .map_err(|error| failed(HttpErrorKind::Request)(anyhow!(error)))?
        .to_bytes();
      let url =
        reqwest::Url::parse(&parts.uri.to_string()).map_err(|error| failed(HttpErrorKind::Request)(anyhow!(error)))?;
      let mut outgoing = reqwest::Request::new(parts.method, url);
      *outgoing.headers_mut() = parts.headers;
      *outgoing.body_mut() = Some(body.into());
      let response = self.0.execute(outgoing).await.map_err(|error| {
        let kind = match &error {
          crate::egress::Error::Request(inner) if inner.is_timeout() => HttpErrorKind::Timeout,
          crate::egress::Error::Request(inner) if inner.is_connect() => HttpErrorKind::Connect,
          _ => HttpErrorKind::Request,
        };
        failed(kind)(anyhow!(error))
      })?;
      // Streamed, not collected: the endpoint is the customer's and may
      // answer with any size, and the reader decides how much it takes.
      let response: http::Response<reqwest::Body> = response.into();
      let (parts, body) = response.into_parts();
      let body = HttpResponseBody::new(body.map_err(|error| HttpError::new(HttpErrorKind::Decode, error)));
      Ok(http::Response::from_parts(parts, body))
    })
  }
}

/// The events a batch is for the collector, one JSON object each; those
/// sent again unacknowledged are marked as possibly repeated.
fn splunk_body(config: &DestinationConfig, entries: &[Value], resent: bool) -> anyhow::Result<String> {
  let DestinationConfig::Splunk {
    index,
    source,
    sourcetype,
    ..
  } = config
  else {
    bail!("not a collector");
  };
  let mut body = String::new();
  for entry in entries {
    // Seconds since the epoch to the millisecond, written as the number it
    // is rather than through a float.
    let time: Value = entry["createdAt"]
      .as_str()
      .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
      .and_then(|at| {
        let millis = at.timestamp_millis();
        serde_json::from_str(&format!("{}.{:03}", millis.div_euclid(1000), millis.rem_euclid(1000))).ok()
      })
      .unwrap_or(json!(0));
    let mut event = json!({
      "time": time,
      "source": source.as_deref().unwrap_or("ferricheck"),
      "sourcetype": sourcetype.as_deref().unwrap_or("ferricheck:audit"),
      "event": entry,
    });
    if let Some(index) = index {
      event["index"] = json!(index);
    }
    if resent {
      event["fields"] = json!({ "ferricheck_resent": "true" });
    }
    body.push_str(&serde_json::to_string(&event)?);
    body.push('\n');
  }
  Ok(body)
}

fn collector(config: &DestinationConfig, path: &str) -> anyhow::Result<String> {
  let DestinationConfig::Splunk { url, .. } = config else {
    bail!("not a collector");
  };
  Ok(format!("{}/services/collector/{path}", url.trim_end_matches('/')))
}

#[derive(Debug, Deserialize)]
struct Accepted {
  #[serde(rename = "ackId")]
  ack_id: Option<i64>,
}

/// The most of a collector's answer read: its answers are a line of JSON.
const MAX_ANSWER: usize = 64 * 1024;

/// A collector's answer, read no further than [`MAX_ANSWER`]: the endpoint
/// is the customer's and can answer with any size.
async fn collector_answer(mut response: reqwest::Response) -> anyhow::Result<Vec<u8>> {
  let mut body = Vec::new();
  while let Some(chunk) = response.chunk().await? {
    if body.len() + chunk.len() > MAX_ANSWER {
      bail!("the collector's answer is larger than {MAX_ANSWER} bytes");
    }
    body.extend_from_slice(&chunk);
  }
  Ok(body)
}

/// Posts `body` on `channel`, answering the collector's acknowledgement id.
/// `Ok(None)` when the request certainly never reached it.
async fn post_events(
  state: &AppState,
  destination: &Destination,
  channel: Uuid,
  body: String,
) -> anyhow::Result<Result<i64, String>> {
  let response = state
    .egress
    .post(collector(&destination.config, "event")?)
    .header("authorization", format!("Splunk {}", destination.secret))
    .header("x-splunk-request-channel", channel.to_string())
    .header("content-type", "application/json")
    .timeout(Duration::from_secs(30))
    .body(body)
    .send()
    .await;
  let response = match response {
    Ok(response) => response,
    Err(crate::egress::Error::Request(error)) if error.is_connect() => {
      return Ok(Err(format!("the collector could not be reached: {error}")));
    },
    Err(crate::egress::Error::Refused(why)) => return Ok(Err(why)),
    Err(error) => return Err(error.into()),
  };
  let status = response.status();
  let text = String::from_utf8_lossy(&collector_answer(response).await?).into_owned();
  if !status.is_success() {
    let shown: String = text.chars().take(300).collect();
    return Ok(Err(format!("the collector answered {status}: {shown}")));
  }
  let accepted: Accepted = serde_json::from_str(&text).context("the collector's answer")?;
  accepted.ack_id.map(Ok).ok_or_else(|| {
    anyhow!("the collector answered without an acknowledgement id; turn on indexer acknowledgement for the token")
  })
}

/// Whether the collector has indexed acknowledgement `ack` of `channel`.
async fn acknowledged(state: &AppState, destination: &Destination, channel: Uuid, ack: i64) -> anyhow::Result<bool> {
  let response = state
    .egress
    .post(format!("{}?channel={channel}", collector(&destination.config, "ack")?))
    .header("authorization", format!("Splunk {}", destination.secret))
    .header("x-splunk-request-channel", channel.to_string())
    .timeout(Duration::from_secs(30))
    .json(&json!({ "acks": [ack] }))
    .send()
    .await?;
  let status = response.status();
  let body: Value = serde_json::from_slice(&collector_answer(response).await?).unwrap_or(Value::Null);
  if !status.is_success() {
    bail!("the collector answered {status} to an acknowledgement query: {body}");
  }
  Ok(body["acks"][ack.to_string()] == true)
}

/// Asks the acknowledgement a few times over ten seconds.
async fn await_ack(state: &AppState, destination: &Destination, channel: Uuid, ack: i64) -> anyhow::Result<bool> {
  for wait in [0, 500, 1_500, 3_000, 5_000] {
    tokio::time::sleep(Duration::from_millis(wait)).await;
    if acknowledged(state, destination, channel, ack).await? {
      return Ok(true);
    }
  }
  Ok(false)
}

/// [`await_ack`] for a batch: a true answer is recorded before anything
/// else happens, since the collector gives it only once.
async fn confirm(
  state: &AppState,
  destination: &Destination,
  batch: Uuid,
  channel: Uuid,
  ack: i64,
) -> anyhow::Result<bool> {
  if !await_ack(state, destination, channel, ack).await? {
    return Ok(false);
  }
  sqlx::query!(
    "UPDATE audit_batches SET confirmed_at = now() WHERE id = $1 AND ack_channel = $2",
    batch,
    channel
  )
  .execute(&state.db)
  .await?;
  Ok(true)
}

async fn send_splunk(state: &AppState, destination: &Destination, batch: &Batch) -> anyhow::Result<Sent> {
  // Its acknowledgement was heard: it is indexed, whatever happened after.
  if batch.confirmed_at.is_some() {
    return Ok(Sent::Delivered);
  }
  let mut resent = batch.resends > 0;
  // Sent before, by this replica or another: the acknowledgement decides.
  if let (Some(sent_at), Some(channel)) = (batch.sent_at, batch.ack_channel) {
    let ack = batch.ack_id.unwrap_or(0);
    if confirm(state, destination, batch.id, channel, ack).await? {
      return Ok(Sent::Delivered);
    }
    if Utc::now() - sent_at < chrono::Duration::minutes(ACK_GIVE_UP_MINUTES) {
      return Ok(Sent::Waiting);
    }
    // Never indexed: send it again, on a channel of its own.
    sqlx::query!(
      "UPDATE audit_batches SET sent_at = NULL, ack_channel = NULL, ack_id = NULL, resends = resends + 1
       WHERE id = $1 AND sent_at = $2",
      batch.id,
      sent_at
    )
    .execute(&state.db)
    .await?;
    resent = true;
  }
  let channel = Uuid::new_v4();
  let claimed = sqlx::query!(
    "UPDATE audit_batches SET sent_at = now(), ack_channel = $2 WHERE id = $1 AND sent_at IS NULL",
    batch.id,
    channel
  )
  .execute(&state.db)
  .await?;
  if claimed.rows_affected() == 0 {
    return Ok(Sent::Waiting);
  }
  let body = splunk_body(&destination.config, &entries(state, batch.id).await?, resent)?;
  let ack = match post_events(state, destination, channel, body).await? {
    Ok(ack) => ack,
    Err(refused) => {
      // The collector did not take it, so it is not out there to count twice.
      sqlx::query!(
        "UPDATE audit_batches SET sent_at = NULL, ack_channel = NULL WHERE id = $1 AND ack_channel = $2",
        batch.id,
        channel
      )
      .execute(&state.db)
      .await?;
      bail!(refused);
    },
  };
  sqlx::query!(
    "UPDATE audit_batches SET ack_id = $3 WHERE id = $1 AND ack_channel = $2",
    batch.id,
    channel,
    ack
  )
  .execute(&state.db)
  .await?;
  if confirm(state, destination, batch.id, channel, ack).await? {
    Ok(Sent::Delivered)
  } else {
    Ok(Sent::Waiting)
  }
}

/// Formats audit entries as newline-delimited JSON (NDJSON).
pub fn ndjson_body(entries: &[Value]) -> anyhow::Result<String> {
  let mut body = String::new();
  for entry in entries {
    body.push_str(&serde_json::to_string(entry)?);
    body.push('\n');
  }
  Ok(body)
}

/// Computes `sha256=<hex>` HMAC-SHA256 over the exact webhook request body.
pub fn webhook_signature(secret: &str, body: &[u8]) -> anyhow::Result<String> {
  let mut mac =
    Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| anyhow!("invalid webhook HMAC signing secret"))?;
  mac.update(body);
  Ok(format!("sha256={}", hex::encode(mac.finalize().into_bytes())))
}

/// Builds the Datadog v2 Logs HTTP Intake URL for a validated site.
pub fn datadog_intake_url(site: &str) -> anyhow::Result<String> {
  let normalized = validate_datadog_site(site).map_err(|why| anyhow!("invalid Datadog site: {why}"))?;
  Ok(format!("https://http-intake.logs.{normalized}/api/v2/logs"))
}

/// Formats audit entries as a Datadog v2 Logs JSON array payload.
pub fn datadog_body(service: Option<&str>, entries: &[Value]) -> anyhow::Result<String> {
  let service = service
    .map(str::trim)
    .filter(|value| !value.is_empty())
    .unwrap_or("ferricheck");
  let logs: Vec<Value> = entries
    .iter()
    .map(|entry| {
      let action = entry["action"].as_str().unwrap_or("audit.event");
      let message = match entry["target"].as_str() {
        Some(target) if !target.is_empty() => format!("{action} ({target})"),
        _ => action.to_owned(),
      };
      let mut ddtags = format!("source:ferricheck,action:{action}");
      if let Some(actor_kind) = entry["actorKind"].as_str()
        && !actor_kind.is_empty()
      {
        ddtags.push_str(",actor_kind:");
        ddtags.push_str(actor_kind);
      }
      let mut record = json!({
        "ddsource": "ferricheck",
        "service": service,
        "ddtags": ddtags,
        "message": message,
        "audit": entry,
      });
      if let Some(timestamp) = entry["createdAt"].as_str() {
        record["timestamp"] = json!(timestamp);
      }
      record
    })
    .collect();
  Ok(serde_json::to_string(&logs)?)
}

/// Builds the Elasticsearch/`OpenSearch` `_bulk` endpoint URL with
/// `filter_path=errors,items.*.index.error` so large 500-entry batches return
/// compact responses well under `MAX_ANSWER`.
#[must_use]
pub fn elastic_bulk_url(url: &str) -> String {
  if let Ok(mut parsed) = url::Url::parse(url) {
    let base_path = parsed.path().trim_end_matches('/');
    parsed.set_path(&format!("{base_path}/_bulk"));
    parsed.set_fragment(None);
    parsed
      .query_pairs_mut()
      .clear()
      .append_pair("filter_path", "errors,items.*.index.error");
    return parsed.to_string();
  }
  format!(
    "{}/_bulk?filter_path=errors,items.*.index.error",
    url.trim_end_matches('/')
  )
}

/// Formats audit entries as Elasticsearch/`OpenSearch` `_bulk` NDJSON.
pub fn elastic_bulk_body(index: &str, entries: &[Value]) -> anyhow::Result<String> {
  let index = validate_elastic_index(index).map_err(|why| anyhow!("invalid Elastic index: {why}"))?;
  let action = serde_json::to_string(&json!({ "index": { "_index": index } }))?;
  let mut body = String::new();
  for entry in entries {
    body.push_str(&action);
    body.push('\n');
    body.push_str(&serde_json::to_string(entry)?);
    body.push('\n');
  }
  Ok(body)
}

async fn post_webhook(
  state: &AppState,
  url: &str,
  secret: &str,
  entries: &[Value],
) -> anyhow::Result<reqwest::StatusCode> {
  let body = ndjson_body(entries)?;
  let signature = webhook_signature(secret, body.as_bytes())?;
  let timestamp = Utc::now().timestamp().to_string();
  let response = state
    .egress
    .post(url)
    .header("content-type", "application/x-ndjson")
    .header("x-ferricheck-signature", signature)
    .header("x-ferricheck-timestamp", timestamp)
    .timeout(Duration::from_secs(30))
    .body(body)
    .send()
    .await?;
  let status = response.status();
  let text = String::from_utf8_lossy(&collector_answer(response).await?).into_owned();
  if !status.is_success() {
    let shown: String = text.chars().take(300).collect();
    bail!("the webhook answered {status}: {shown}");
  }
  Ok(status)
}

async fn post_datadog(
  state: &AppState,
  site: &str,
  service: Option<&str>,
  api_key: &str,
  entries: &[Value],
) -> anyhow::Result<reqwest::StatusCode> {
  let url = datadog_intake_url(site)?;
  let body = datadog_body(service, entries)?;
  let response = state
    .egress
    .post(url)
    .header("content-type", "application/json")
    .header("dd-api-key", api_key)
    .timeout(Duration::from_secs(30))
    .body(body)
    .send()
    .await?;
  let status = response.status();
  let text = String::from_utf8_lossy(&collector_answer(response).await?).into_owned();
  if !status.is_success() {
    let shown: String = text.chars().take(300).collect();
    bail!("Datadog answered {status}: {shown}");
  }
  Ok(status)
}

async fn post_elastic(
  state: &AppState,
  url: &str,
  index: &str,
  api_key: &str,
  entries: &[Value],
) -> anyhow::Result<reqwest::StatusCode> {
  let endpoint = elastic_bulk_url(url);
  let body = elastic_bulk_body(index, entries)?;
  let response = state
    .egress
    .post(endpoint)
    .header("content-type", "application/x-ndjson")
    .header("authorization", format!("ApiKey {api_key}"))
    .timeout(Duration::from_secs(30))
    .body(body)
    .send()
    .await?;
  let status = response.status();
  let raw = collector_answer(response).await?;
  let text = String::from_utf8_lossy(&raw).into_owned();
  if !status.is_success() {
    let shown: String = text.chars().take(300).collect();
    bail!("Elastic answered {status}: {shown}");
  }
  if let Ok(parsed) = serde_json::from_slice::<Value>(&raw)
    && parsed.get("errors").and_then(Value::as_bool) == Some(true)
  {
    let shown: String = text.chars().take(300).collect();
    bail!("Elastic _bulk reported item errors: {shown}");
  }
  Ok(status)
}

/// Sends one entry made for the purpose straight to `destination`, outside
/// the outbox, answering what the destination said.
pub async fn test(state: &AppState, destination: &Destination, entry: &Value) -> anyhow::Result<String> {
  match &destination.config {
    DestinationConfig::S3 { prefix, .. } => {
      let key = format!("{prefix}test/{}-{}.jsonl.gz", destination.id, Uuid::now_v7());
      match put_once(
        &store(state, &destination.config, &destination.secret)?,
        &key,
        object_bytes(std::slice::from_ref(entry))?,
      )
      .await?
      {
        Written::Done => Ok(format!("wrote {key}")),
        Written::Clashed => bail!("{key} already holds other content"),
      }
    },
    DestinationConfig::Splunk { .. } => {
      let channel = Uuid::new_v4();
      let body = splunk_body(&destination.config, std::slice::from_ref(entry), false)?;
      let ack = post_events(state, destination, channel, body)
        .await?
        .map_err(|refused| anyhow!(refused))?;
      if await_ack(state, destination, channel, ack).await? {
        Ok("the collector took and indexed the entry".to_owned())
      } else {
        Ok("the collector took the entry; it was not indexed within ten seconds".to_owned())
      }
    },
    DestinationConfig::GenericWebhook { url } => {
      let status = post_webhook(state, url, &destination.secret, std::slice::from_ref(entry)).await?;
      Ok(format!("the webhook accepted the entry ({status})"))
    },
    DestinationConfig::Datadog { site, service } => {
      let status = post_datadog(
        state,
        site,
        service.as_deref(),
        &destination.secret,
        std::slice::from_ref(entry),
      )
      .await?;
      Ok(format!("Datadog accepted the entry ({status})"))
    },
    DestinationConfig::Elastic { url, index } => {
      let status = post_elastic(state, url, index, &destination.secret, std::slice::from_ref(entry)).await?;
      Ok(format!("Elastic indexed the entry into {index} ({status})"))
    },
  }
}

/// Switches off every destination failing for [`FAILING_HOURS`] or with
/// more than [`MAX_WAITING`] entries due and waiting (a bucket's entries are
/// due once their hour is closed, so a busy hour in progress counts for
/// nothing), dropping what waits for it:
/// recorded as a gap, audited, and told to the organization's owners.
/// Answers how many it paused.
pub async fn pause_stuck(state: &AppState) -> anyhow::Result<usize> {
  // Static parameterized runtime query so `SQLX_OFFLINE=true` stays valid
  // after counting all non-S3 SIEM destinations as streaming.
  let stuck = sqlx::query(
    r"SELECT d.id, CASE WHEN d.failing_since < now() - make_interval(hours => $1) THEN 'failing'
                         ELSE 'over_cap' END AS reason
       FROM audit_destinations d
       WHERE d.enabled AND d.deleted_at IS NULL
         AND (d.failing_since < now() - make_interval(hours => $1)
              OR (SELECT count(*) FROM (SELECT 1 FROM audit_deliveries x WHERE x.destination_id = d.id
                    AND (d.dropped_through IS NULL OR x.entry_id > d.dropped_through)
                    AND (d.kind <> 's3' OR x.hour <= now() - make_interval(hours => 1, mins => $3))
                    LIMIT $2::bigint + 1) waiting)
                  > $2::bigint)",
  )
  .bind(FAILING_HOURS)
  .bind(MAX_WAITING)
  .bind(GRACE_MINUTES)
  .fetch_all(&state.db)
  .await?;
  let mut paused = 0;
  for row in stuck {
    let id: Uuid = row.try_get("id")?;
    let reason: String = row.try_get("reason")?;
    if pause(state, id, &reason).await? {
      paused += 1;
    }
  }
  Ok(paused)
}

async fn pause(state: &AppState, id: Uuid, reason: &str) -> anyhow::Result<bool> {
  let mut tx = state.db.begin().await?;
  let Some(destination) = sqlx::query!(
    r#"SELECT d.org_id, d.name, d.dropped_through, d.last_error, o.name AS org_name, o.slug
       FROM audit_destinations d JOIN organizations o ON o.id = d.org_id
       WHERE d.id = $1 AND d.enabled AND d.deleted_at IS NULL FOR NO KEY UPDATE OF d"#,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(false);
  };
  let after = destination.dropped_through.unwrap_or(Uuid::nil());
  let waiting = sqlx::query!(
    r#"SELECT count(*) AS "dropped!", min(hour) AS since,
              (SELECT entry_id FROM audit_deliveries WHERE destination_id = $1 AND entry_id > $2
               ORDER BY entry_id DESC LIMIT 1) AS last
       FROM audit_deliveries WHERE destination_id = $1 AND entry_id > $2"#,
    id,
    after
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE audit_destinations SET enabled = false, paused_reason = $2, leased_until = NULL,
            dropped_through = coalesce($3, dropped_through), updated_at = now()
     WHERE id = $1",
    id,
    reason,
    waiting.last,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE audit_batches SET dropped_at = now() WHERE destination_id = $1 AND delivered_at IS NULL AND dropped_at IS NULL",
    id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO audit_destination_gaps (destination_id, reason, starts_at, dropped)
     VALUES ($1, $2, coalesce($3, now()), $4)",
    id,
    reason,
    waiting.since,
    waiting.dropped,
  )
  .execute(&mut *tx)
  .await?;
  crate::api::audit::write(
    &mut *tx,
    crate::api::audit::Scope::Org(destination.org_id),
    crate::api::audit::Actor::SYSTEM,
    "audit_destination.paused",
    id,
    json!({ "name": destination.name, "reason": reason, "dropped": waiting.dropped, "since": waiting.since,
            "lastError": destination.last_error }),
  )
  .await?;
  let why = if reason == "failing" {
    format!(
      "it failed for {FAILING_HOURS} hours on end (last: {})",
      destination.last_error.as_deref().unwrap_or("no answer")
    )
  } else {
    format!("more than {MAX_WAITING} entries waited for it")
  };
  let paused = Paused {
    org: destination.org_id,
    org_name: &destination.org_name,
    slug: &destination.slug,
    name: &destination.name,
    why: &why,
    dropped: waiting.dropped,
  };
  tell_owners(&mut tx, state, &paused).await?;
  crate::events::publish(
    &mut *tx,
    destination.org_id,
    None,
    crate::events::EventKind::ConfigUpdated,
    json!({ "auditDestinationId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(true)
}

/// A destination the server paused, as its organization's owners are told.
struct Paused<'a> {
  org: Uuid,
  org_name: &'a str,
  slug: &'a str,
  name: &'a str,
  why: &'a str,
  dropped: i64,
}

async fn tell_owners(tx: &mut sqlx::PgConnection, state: &AppState, paused: &Paused<'_>) -> anyhow::Result<()> {
  let owners = sqlx::query_scalar!(
    r#"SELECT u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL"#,
    paused.org
  )
  .fetch_all(&mut *tx)
  .await?;
  for email in owners {
    crate::mail::queue(
      &mut *tx,
      &state.crypto,
      crate::mail::Kind::Security,
      &crate::mail::Mail {
        to: email,
        subject: format!("{}: audit destination {} was paused", paused.org_name, paused.name),
        text: format!(
          "ferricheck stopped delivering {}'s audit log to {}: {}. The {} entries waiting for it were dropped, and \
           nothing is queued for it until it is switched on again. The audit log itself keeps every entry; export \
           the dropped range from it if the destination needs them.\n\n{}",
          paused.org_name,
          paused.name,
          paused.why,
          paused.dropped,
          state
            .config
            .link(&format!("/{}/settings/audit-destinations", paused.slug))
        ),
        html: None,
      },
    )
    .await?;
  }
  Ok(())
}

/// One pass deleting what waits for a destination and will never be sent:
/// entries of a removed destination, or dropped when it was paused.
pub async fn purge(state: &AppState) -> anyhow::Result<crate::sweep::Pass> {
  let deleted = sqlx::query!(
    "DELETE FROM audit_deliveries x USING (
       SELECT x.destination_id, x.entry_id FROM audit_deliveries x JOIN audit_destinations d ON d.id = x.destination_id
       WHERE d.deleted_at IS NOT NULL OR x.entry_id <= d.dropped_through
       LIMIT $1) doomed
     WHERE x.destination_id = doomed.destination_id AND x.entry_id = doomed.entry_id",
    PURGE_BATCH
  )
  .execute(&state.db)
  .await?
  .rows_affected();
  Ok(crate::sweep::Pass::moved(deleted))
}

/// Dropped batches emptied by [`purge`], and removed destinations nothing
/// waits for any more, an hour after they went.
pub async fn forget_emptied(state: &AppState) -> sqlx::Result<()> {
  sqlx::query!(
    "DELETE FROM audit_batches b WHERE b.dropped_at IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM audit_deliveries x WHERE x.batch_id = b.id)"
  )
  .execute(&state.db)
  .await?;
  sqlx::query!(
    "DELETE FROM audit_destinations d WHERE d.deleted_at < now() - interval '1 hour'
       AND NOT EXISTS (SELECT 1 FROM audit_deliveries x WHERE x.destination_id = d.id)"
  )
  .execute(&state.db)
  .await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keys_go_by_date_and_destination() {
    let hour = DateTime::parse_from_rfc3339("2026-11-20T14:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let id = Uuid::from_u128(7);
    assert_eq!(
      object_key("audit/", hour, id, 3),
      format!("audit/2026/11/20/14/{id}-0003.jsonl.gz")
    );
  }

  #[test]
  fn the_same_entries_make_the_same_object() {
    let entries = vec![json!({ "id": "a", "action": "check.created" }), json!({ "id": "b" })];
    let one = object_bytes(&entries).unwrap();
    assert_eq!(one, object_bytes(&entries).unwrap());
    let mut text = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(one.as_slice()), &mut text).unwrap();
    assert_eq!(text, "{\"action\":\"check.created\",\"id\":\"a\"}\n{\"id\":\"b\"}\n");
  }

  #[test]
  fn splunk_events_carry_the_entry_and_its_time() {
    let config = DestinationConfig::Splunk {
      url: "https://splunk.example.com:8088/".to_owned(),
      index: Some("audit".to_owned()),
      source: None,
      sourcetype: None,
    };
    let body = splunk_body(
      &config,
      &[json!({ "id": "a", "createdAt": "2026-11-20T14:00:01.500Z" })],
      false,
    )
    .unwrap();
    let event: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(event["time"], 1_795_183_201.5);
    assert_eq!(event["index"], "audit");
    assert_eq!(event["sourcetype"], "ferricheck:audit");
    assert_eq!(event["event"]["id"], "a");
    assert_eq!(
      collector(&config, "ack").unwrap(),
      "https://splunk.example.com:8088/services/collector/ack"
    );
  }

  #[test]
  fn datadog_site_validation_allows_known_sites_and_rejects_arbitrary_hosts() {
    for site in [
      "datadoghq.com",
      "DATADOGHQ.EU",
      "  us3.datadoghq.com ",
      "us5.datadoghq.com",
      "ap1.datadoghq.com",
      "ddog-gov.com",
    ] {
      let normalized = validate_datadog_site(site).unwrap();
      assert_eq!(normalized, site.trim().to_ascii_lowercase());
      assert_eq!(
        datadog_intake_url(site).unwrap(),
        format!("https://http-intake.logs.{normalized}/api/v2/logs")
      );
    }
    for bad in [
      "",
      "evil.example.com",
      "datadoghq.com.evil.com",
      "169.254.169.254",
      "https://datadoghq.com",
      "datadoghq.com/api/v2/logs",
      "localhost",
    ] {
      assert!(validate_datadog_site(bad).is_err(), "expected {bad:?} to be rejected");
      assert!(datadog_intake_url(bad).is_err(), "expected {bad:?} intake URL to fail");
    }
  }

  #[test]
  fn elastic_index_validation_enforces_safe_names() {
    for valid in ["ferricheck-audit", "audit_logs.2026-12", "a", "logs.v1_prod-01"] {
      assert_eq!(validate_elastic_index(valid).unwrap(), valid);
    }
    assert_eq!(validate_elastic_index(&"a".repeat(128)).unwrap().len(), 128);
    for invalid in [
      "",
      "   ",
      "-leading-dash",
      "_leading_underscore",
      "+leading_plus",
      ".",
      "..",
      "UpperCase",
      "has space",
      "has/slash",
      "has?query",
      "has#hash",
      &"a".repeat(129),
    ] {
      assert!(
        validate_elastic_index(invalid).is_err(),
        "expected {invalid:?} to be rejected"
      );
    }
  }

  #[test]
  fn webhook_ndjson_and_hmac_sha256_signature_match_exact_body() {
    let entries = vec![
      json!({ "id": "1", "action": "api_key.created" }),
      json!({ "id": "2", "action": "api_key.rotated" }),
    ];
    let body = ndjson_body(&entries).unwrap();
    assert_eq!(
      body,
      "{\"action\":\"api_key.created\",\"id\":\"1\"}\n{\"action\":\"api_key.rotated\",\"id\":\"2\"}\n"
    );

    let sig = webhook_signature("whsec_test_secret", body.as_bytes()).unwrap();
    assert!(sig.starts_with("sha256="));
    assert_eq!(sig.len(), "sha256=".len() + 64);

    // Independently verify RFC 2104 HMAC-SHA256 digest.
    let mut mac = Hmac::<Sha256>::new_from_slice(b"whsec_test_secret").unwrap();
    mac.update(body.as_bytes());
    let expected = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    assert_eq!(sig, expected);

    // Changing body or secret produces a different signature.
    assert_ne!(sig, webhook_signature("other_secret", body.as_bytes()).unwrap());
    assert_ne!(
      sig,
      webhook_signature("whsec_test_secret", format!("{body} ").as_bytes()).unwrap()
    );
  }

  #[test]
  fn datadog_v2_batch_formats_structured_log_entries() {
    let entries = vec![
      json!({
        "id": "e1",
        "action": "check.created",
        "target": "chk_123",
        "actorKind": "user",
        "createdAt": "2026-12-08T09:00:00Z",
        "data": { "name": "homepage" }
      }),
      json!({
        "id": "e2",
        "action": "audit_destination.tested",
        "actorKind": "system"
      }),
    ];

    let default_body = datadog_body(None, &entries).unwrap();
    let parsed: Vec<Value> = serde_json::from_str(&default_body).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0]["ddsource"], "ferricheck");
    assert_eq!(parsed[0]["service"], "ferricheck");
    assert_eq!(
      parsed[0]["ddtags"],
      "source:ferricheck,action:check.created,actor_kind:user"
    );
    assert_eq!(parsed[0]["message"], "check.created (chk_123)");
    assert_eq!(parsed[0]["timestamp"], "2026-12-08T09:00:00Z");
    assert_eq!(parsed[0]["audit"]["id"], "e1");
    assert_eq!(parsed[0]["audit"]["data"]["name"], "homepage");
    assert_eq!(parsed[1]["message"], "audit_destination.tested");
    assert!(parsed[1].get("timestamp").is_none());

    let custom_body = datadog_body(Some("prod-audit"), &entries[..1]).unwrap();
    let custom_parsed: Vec<Value> = serde_json::from_str(&custom_body).unwrap();
    assert_eq!(custom_parsed[0]["service"], "prod-audit");
  }

  #[test]
  fn elastic_bulk_formats_ndjson_action_and_source_pairs() {
    let entries = vec![
      json!({ "id": "e1", "action": "api_key.rotated" }),
      json!({ "id": "e2", "action": "member.invited" }),
    ];
    let body = elastic_bulk_body("ferricheck-audit", &entries).unwrap();
    assert!(body.ends_with('\n'));
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(
      serde_json::from_str::<Value>(lines[0]).unwrap(),
      json!({ "index": { "_index": "ferricheck-audit" } })
    );
    assert_eq!(
      serde_json::from_str::<Value>(lines[1]).unwrap(),
      json!({ "id": "e1", "action": "api_key.rotated" })
    );
    assert_eq!(
      serde_json::from_str::<Value>(lines[2]).unwrap(),
      json!({ "index": { "_index": "ferricheck-audit" } })
    );
    assert_eq!(
      serde_json::from_str::<Value>(lines[3]).unwrap(),
      json!({ "id": "e2", "action": "member.invited" })
    );
    assert_eq!(
      elastic_bulk_url("https://elastic.example.com:9200/"),
      "https://elastic.example.com:9200/_bulk?filter_path=errors%2Citems.*.index.error"
    );
    assert!(elastic_bulk_body("-bad-index", &entries).is_err());
  }

  #[test]
  fn destination_config_kinds_and_serialization_never_include_secrets() {
    let configs = [
      (
        DestinationConfig::GenericWebhook {
          url: "https://siem.example.com/ingest".to_owned(),
        },
        "webhook",
      ),
      (
        DestinationConfig::Datadog {
          site: "datadoghq.com".to_owned(),
          service: Some("ferricheck-prod".to_owned()),
        },
        "datadog",
      ),
      (
        DestinationConfig::Elastic {
          url: "https://es.example.com:9200".to_owned(),
          index: "ferricheck-audit".to_owned(),
        },
        "elastic",
      ),
    ];
    for (config, expected_kind) in configs {
      assert_eq!(config.kind(), expected_kind);
      let serialized = serde_json::to_value(&config).unwrap();
      assert_eq!(serialized["kind"], expected_kind);
      let obj = serialized.as_object().unwrap();
      assert!(!obj.contains_key("secret"));
      assert!(!obj.contains_key("apiKey"));
      assert!(!obj.contains_key("api_key"));
      let roundtrip: DestinationConfig = serde_json::from_value(serialized).unwrap();
      assert_eq!(roundtrip, config);
    }
  }
}
