#![cfg(test)]

//! Audit destinations against stand-ins for an S3-compatible bucket and a
//! Splunk HTTP Event Collector: every entry arrives once, in an object an
//! hour or an acknowledged batch, a delivery killed mid-batch or between
//! hearing the acknowledgement and finishing neither loses nor repeats one,
//! failures back off and show why, a destination stuck for days or over
//! its cap is paused with a gap on record, and a test entry goes straight
//! through.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;

/// What the stand-ins do with a request after they have stored it.
#[derive(Default)]
struct Behaviour {
  /// Keep it and never answer, as a process dying mid-request leaves it.
  hang: AtomicBool,
  /// Answer this status without storing anything.
  fail: AtomicU16,
}

#[derive(Default)]
struct Bucket {
  objects: Mutex<BTreeMap<String, Vec<u8>>>,
  behaviour: Behaviour,
  /// A key whose object is far larger than any batch: a customer's store
  /// can answer with anything.
  endless: Mutex<Option<String>>,
  /// How much of that object was sent.
  served: Arc<std::sync::atomic::AtomicUsize>,
}

async fn bucket_object(
  State(bucket): State<Arc<Bucket>>,
  Path(key): Path<String>,
  method: Method,
  headers: HeaderMap,
  body: Bytes,
) -> Response {
  let fail = bucket.behaviour.fail.load(Ordering::SeqCst);
  if fail != 0 {
    return (
      StatusCode::from_u16(fail).unwrap(),
      "<Error><Code>InternalError</Code></Error>",
    )
      .into_response();
  }
  let signed = headers
    .get("authorization")
    .and_then(|value| value.to_str().ok())
    .is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"));
  if !signed {
    return (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code></Error>").into_response();
  }
  let dated = [
    ("last-modified", "Fri, 20 Nov 2026 14:00:00 GMT".to_owned()),
    ("etag", "\"stand-in\"".to_owned()),
  ];
  match method {
    Method::PUT => {
      {
        let mut objects = bucket.objects.lock().unwrap();
        let only_new = headers.get("if-none-match").is_some_and(|value| value == "*");
        if only_new && objects.contains_key(&key) {
          return (
            StatusCode::PRECONDITION_FAILED,
            "<Error><Code>PreconditionFailed</Code></Error>",
          )
            .into_response();
        }
        objects.insert(key, body.to_vec());
      }
      if bucket.behaviour.hang.load(Ordering::SeqCst) {
        std::future::pending::<()>().await;
      }
      ([("etag", "\"stand-in\"")], "").into_response()
    },
    Method::GET if bucket.endless.lock().unwrap().as_deref() == Some(key.as_str()) => {
      const CHUNK: usize = 64 * 1024;
      let served = bucket.served.clone();
      let chunks = futures::StreamExt::take(
        futures::stream::repeat_with(move || {
          served.fetch_add(CHUNK, Ordering::SeqCst);
          Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; CHUNK]))
        }),
        ENDLESS / CHUNK,
      );
      let mut headers = dated.to_vec();
      headers.push(("content-length", ENDLESS.to_string()));
      let mut response = axum::body::Body::from_stream(chunks).into_response();
      for (name, value) in headers {
        response.headers_mut().insert(name, value.parse().unwrap());
      }
      response
    },
    Method::GET | Method::HEAD => match bucket.objects.lock().unwrap().get(&key).cloned() {
      Some(bytes) => {
        let length = bytes.len().to_string();
        let mut response = if method == Method::HEAD {
          ().into_response()
        } else {
          bytes.into_response()
        };
        for (name, value) in dated.iter().cloned().chain([("content-length", length)]) {
          response.headers_mut().insert(name, value.parse().unwrap());
        }
        response
      },
      None => (StatusCode::NOT_FOUND, "<Error><Code>NoSuchKey</Code></Error>").into_response(),
    },
    _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
  }
}

/// One post to the collector: its acknowledgement id and its events.
type Post = (i64, Vec<Value>);

#[derive(Default)]
struct Collector {
  /// Posts by channel, in the order they came.
  channels: Mutex<BTreeMap<String, Vec<Post>>>,
  behaviour: Behaviour,
  /// Answer without an ack id, as a token without indexer
  /// acknowledgement does.
  no_ack: AtomicBool,
  /// Answer events with a body far larger than any answer, counting what
  /// was sent: the collector is the customer's and can answer anything.
  endless: AtomicBool,
  served: Arc<std::sync::atomic::AtomicUsize>,
  /// Acknowledgements answered true, which Splunk forgets once it has
  /// said so: asked again, it answers false.
  answered: Mutex<BTreeSet<(String, i64)>>,
  /// Before answering an acknowledgement true, lock this destination's
  /// row, so whoever heard it is held before it finishes.
  lock_on_ack: Mutex<Option<(PgPool, uuid::Uuid)>>,
  held: Mutex<Option<sqlx::Transaction<'static, sqlx::Postgres>>>,
  /// Authorization headers the collector was sent.
  tokens: Mutex<Vec<String>>,
}

async fn collect(State(collector): State<Arc<Collector>>, headers: HeaderMap, body: String) -> Response {
  let fail = collector.behaviour.fail.load(Ordering::SeqCst);
  if fail != 0 {
    return (
      StatusCode::from_u16(fail).unwrap(),
      "{\"text\":\"Server is busy\",\"code\":9}",
    )
      .into_response();
  }
  let token = headers
    .get("authorization")
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default();
  collector.tokens.lock().unwrap().push(token.to_owned());
  if collector.endless.load(Ordering::SeqCst) {
    const CHUNK: usize = 64 * 1024;
    let served = collector.served.clone();
    let chunks = futures::StreamExt::take(
      futures::stream::repeat_with(move || {
        served.fetch_add(CHUNK, Ordering::SeqCst);
        Ok::<_, std::io::Error>(Bytes::from(vec![b' '; CHUNK]))
      }),
      ENDLESS / CHUNK,
    );
    return axum::body::Body::from_stream(chunks).into_response();
  }
  if !token.starts_with("Splunk hec-") {
    return (StatusCode::UNAUTHORIZED, "{\"text\":\"Invalid token\",\"code\":4}").into_response();
  }
  let Some(channel) = headers
    .get("x-splunk-request-channel")
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned)
  else {
    return (
      StatusCode::BAD_REQUEST,
      "{\"text\":\"Data channel is missing\",\"code\":10}",
    )
      .into_response();
  };
  let events: Vec<Value> = serde_json::Deserializer::from_str(&body)
    .into_iter::<Value>()
    .map(Result::unwrap)
    .collect();
  let ack = {
    let mut channels = collector.channels.lock().unwrap();
    let posts = channels.entry(channel).or_default();
    let ack = i64::try_from(posts.len()).unwrap();
    posts.push((ack, events));
    ack
  };
  if collector.behaviour.hang.load(Ordering::SeqCst) {
    std::future::pending::<()>().await;
  }
  if collector.no_ack.load(Ordering::SeqCst) {
    return axum::Json(json!({ "text": "Success", "code": 0 })).into_response();
  }
  axum::Json(json!({ "text": "Success", "code": 0, "ackId": ack })).into_response()
}

async fn acks(
  State(collector): State<Arc<Collector>>,
  Query(query): Query<BTreeMap<String, String>>,
  axum::Json(body): axum::Json<Value>,
) -> Response {
  let channel = query.get("channel").cloned().unwrap_or_default();
  let mut answer = serde_json::Map::new();
  let mut any = false;
  {
    let channels = collector.channels.lock().unwrap();
    let posts = channels.get(&channel);
    let mut answered = collector.answered.lock().unwrap();
    for ack in body["acks"].as_array().unwrap() {
      let id = ack.as_i64().unwrap();
      let indexed = posts.is_some_and(|posts| posts.iter().any(|(held, _)| *held == id));
      // True once; then the collector has forgotten the id.
      let now = indexed && answered.insert((channel.clone(), id));
      any |= now;
      answer.insert(id.to_string(), json!(now));
    }
  }
  let lock = collector.lock_on_ack.lock().unwrap().clone();
  if any && let Some((pool, destination)) = lock {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM audit_destinations WHERE id = $1 FOR UPDATE")
      .bind(destination)
      .execute(&mut *tx)
      .await
      .unwrap();
    *collector.held.lock().unwrap() = Some(tx);
  }
  axum::Json(json!({ "acks": answer })).into_response()
}

async fn serve(router: Router) -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  format!("http://{address}")
}

const ENDLESS: usize = 256 * 1024 * 1024;

async fn bucket() -> (Arc<Bucket>, String) {
  let bucket = Arc::new(Bucket::default());
  let url = serve(
    Router::new()
      .route("/audit/{*key}", any(bucket_object))
      .with_state(bucket.clone()),
  )
  .await;
  (bucket, url)
}

async fn collector() -> (Arc<Collector>, String) {
  let collector = Arc::new(Collector::default());
  let url = serve(
    Router::new()
      .route("/services/collector/event", post(collect))
      .route("/services/collector/ack", post(acks))
      .with_state(collector.clone()),
  )
  .await;
  (collector, url)
}

async fn plan(app: &TestApp, org: &str, plan: &str) {
  sqlx::query("UPDATE organizations SET assigned_plan = $2 WHERE slug = $1")
    .bind(org)
    .bind(plan)
    .execute(&app.state.db)
    .await
    .unwrap();
}

async fn destination(app: &TestApp, owner: &str, org: &str, body: Value) -> String {
  let made = app
    .post(&format!("/api/v1/orgs/{org}/audit-destinations"), owner, body)
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  made.body["id"].as_str().unwrap().to_owned()
}

fn s3(url: &str) -> Value {
  json!({ "name": "Archive", "secret": "s3cr3t-key",
          "config": { "kind": "s3", "endpoint": url, "region": "eu-west-1", "bucket": "audit",
                      "prefix": "acme", "pathStyle": true, "accessKeyId": "AKIDEXAMPLE" } })
}

fn splunk(url: &str) -> Value {
  json!({ "name": "SIEM", "secret": "hec-token",
          "config": { "kind": "splunk", "url": url, "index": "audit" } })
}

/// Makes `count` audit entries by renaming the organization.
async fn changes(app: &TestApp, owner: &str, org: &str, count: usize) {
  for at in 0..count {
    let renamed = app
      .request(
        Method::PATCH,
        &format!("/api/v1/orgs/{org}"),
        Some(owner),
        Some(json!({ "name": format!("Acme {at}") })),
      )
      .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  }
}

/// What the organization's log holds, by entry id.
async fn logged(app: &TestApp, org: &str) -> BTreeSet<String> {
  sqlx::query_scalar::<_, uuid::Uuid>(
    "SELECT a.id FROM audit_log a JOIN organizations o ON o.id = a.org_id WHERE o.slug = $1",
  )
  .bind(org)
  .fetch_all(&app.state.db)
  .await
  .unwrap()
  .into_iter()
  .map(|id| id.to_string())
  .collect()
}

/// Every hour the outbox holds counts as over, as it would be an hour on.
async fn close_hours(app: &TestApp) {
  sqlx::query("UPDATE audit_deliveries SET hour = hour - interval '3 hours' WHERE batch_id IS NULL")
    .execute(&app.state.db)
    .await
    .unwrap();
}

fn unzip(bytes: &[u8]) -> Vec<Value> {
  let mut text = String::new();
  flate2::read::GzDecoder::new(bytes).read_to_string(&mut text).unwrap();
  text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn ids_in_bucket(bucket: &Bucket) -> Vec<String> {
  bucket
    .objects
    .lock()
    .unwrap()
    .iter()
    .filter(|(key, _)| !key.contains("/test/"))
    .flat_map(|(_, bytes)| unzip(bytes))
    .map(|entry| entry["id"].as_str().unwrap().to_owned())
    .collect()
}

fn ids_in_collector(collector: &Collector) -> Vec<String> {
  collector
    .channels
    .lock()
    .unwrap()
    .values()
    .flatten()
    .flat_map(|(_, events)| events.iter())
    .map(|event| event["event"]["id"].as_str().unwrap().to_owned())
    .collect()
}

async fn pending(app: &TestApp) -> i64 {
  sqlx::query_scalar("SELECT count(*) FROM audit_deliveries")
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_bucket_gets_an_object_an_hour_written_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "team").await;
  let (bucket, url) = bucket().await;
  let id = destination(&app, &owner, &org, s3(&url)).await;
  changes(&app, &owner, &org, 3).await;

  // The hour is not over: nothing is written yet.
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  assert!(bucket.objects.lock().unwrap().is_empty());
  close_hours(&app).await;
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  let keys: Vec<String> = bucket.objects.lock().unwrap().keys().cloned().collect();
  assert_eq!(keys.len(), 1, "{keys:?}");
  assert!(
    keys[0].starts_with("acme/") && keys[0].ends_with(&format!("/{id}-0000.jsonl.gz")),
    "{keys:?}"
  );
  let first = unzip(&bucket.objects.lock().unwrap()[&keys[0]]);
  assert_eq!(first.len(), 4, "the destination's own creation and three renames");
  assert_eq!(first[0]["action"], "audit_destination.created");
  assert_eq!(first[3]["action"], "organization.updated");
  assert_eq!(pending(&app).await, 0);

  // Entries of an hour already written go in the hour's next part; the
  // first object is never touched again.
  changes(&app, &owner, &org, 2).await;
  sqlx::query("UPDATE audit_deliveries SET hour = (SELECT hour FROM audit_batches LIMIT 1)")
    .execute(&app.state.db)
    .await
    .unwrap();
  let before = bucket.objects.lock().unwrap()[&keys[0]].clone();
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  let objects = bucket.objects.lock().unwrap().clone();
  assert_eq!(objects.len(), 2);
  assert_eq!(objects[&keys[0]], before);
  assert!(objects.keys().any(|key| key.ends_with(&format!("/{id}-0001.jsonl.gz"))));
  let delivered = ids_in_bucket(&bucket);
  let logged = logged(&app, &org).await;
  assert!(delivered.iter().all(|entry| logged.contains(entry)));
  assert_eq!(delivered.len(), 6);
  assert_eq!(delivered.iter().collect::<BTreeSet<_>>().len(), 6, "no entry twice");

  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{id}"), &owner)
    .await;
  assert_eq!(shown.body["state"], "delivering", "{}", shown.body);
  assert_eq!(shown.body["recent"].as_array().unwrap().len(), 2);
  assert!(shown.body.get("secret").is_none() && !shown.body.to_string().contains("s3cr3t"));
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret FROM audit_destinations")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(!sealed.windows(10).any(|window| window == b"s3cr3t-key"));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_delivery_killed_mid_batch_neither_loses_nor_repeats_an_entry(pool: PgPool) {
  let one = TestApp::new(pool.clone());
  let two = TestApp::new(pool);
  let (owner, org) = one.signup("salama@example.com", "Acme").await;
  plan(&one, &org, "enterprise").await;
  let (bucket, bucket_url) = bucket().await;
  let (collector, collector_url) = collector().await;
  let archive = destination(&one, &owner, &org, s3(&bucket_url)).await;
  let siem = destination(&one, &owner, &org, splunk(&collector_url)).await;
  changes(&one, &owner, &org, 12).await;
  close_hours(&one).await;
  let queued = |destination: String| {
    let db = one.state.db.clone();
    async move {
      sqlx::query_scalar::<_, uuid::Uuid>("SELECT entry_id FROM audit_deliveries WHERE destination_id = $1::uuid")
        .bind(destination)
        .fetch_all(&db)
        .await
        .unwrap()
        .into_iter()
        .map(|id| id.to_string())
        .collect::<BTreeSet<_>>()
    }
  };
  let for_bucket = queued(archive).await;
  let for_collector = queued(siem).await;
  assert_eq!(for_bucket.len(), 14, "from the bucket's creation on");
  assert_eq!(for_collector.len(), 13);

  // The destinations take what they are sent, and the replica delivering
  // dies before it hears back.
  bucket.behaviour.hang.store(true, Ordering::SeqCst);
  collector.behaviour.hang.store(true, Ordering::SeqCst);
  let state = one.state.clone();
  let dying = tokio::spawn(async move { ferricheck_server::audit_stream::deliver_due(&state).await });
  tokio::time::sleep(Duration::from_millis(1500)).await;
  dying.abort();
  assert!(dying.await.unwrap_err().is_cancelled());
  assert_eq!(ids_in_bucket(&bucket).len(), for_bucket.len(), "the object went out");
  assert_eq!(
    ids_in_collector(&collector).len(),
    for_collector.len(),
    "the batch went out"
  );

  // Its lease lapses and another replica, with both answering again,
  // finishes the batches without sending them a second time.
  bucket.behaviour.hang.store(false, Ordering::SeqCst);
  collector.behaviour.hang.store(false, Ordering::SeqCst);
  sqlx::query("UPDATE audit_destinations SET leased_until = now() - interval '1 second'")
    .execute(&two.state.db)
    .await
    .unwrap();
  let (a, b) = tokio::join!(
    ferricheck_server::audit_stream::deliver_due(&two.state),
    ferricheck_server::audit_stream::deliver_due(&one.state)
  );
  assert_eq!(a.unwrap() + b.unwrap(), 2, "each destination was taken once");
  assert_eq!(pending(&two).await, 0);

  for (where_, delivered, expected) in [
    ("bucket", ids_in_bucket(&bucket), &for_bucket),
    ("collector", ids_in_collector(&collector), &for_collector),
  ] {
    assert_eq!(delivered.len(), expected.len(), "{where_}: nothing repeated");
    assert_eq!(
      delivered.into_iter().collect::<BTreeSet<_>>(),
      *expected,
      "{where_}: nothing lost"
    );
  }
  assert_eq!(collector.channels.lock().unwrap().len(), 1, "sent once, on one channel");
  let batches: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_batches WHERE delivered_at IS NOT NULL")
    .fetch_one(&two.state.db)
    .await
    .unwrap();
  assert_eq!(batches, 2);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failing_destination_backs_off_shows_why_and_keeps_every_entry(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (collector, url) = collector().await;
  let id = destination(&app, &owner, &org, splunk(&url)).await;
  changes(&app, &owner, &org, 2).await;
  collector.behaviour.fail.store(503, Ordering::SeqCst);
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{id}"), &owner)
    .await;
  assert_eq!(shown.body["state"], "failing", "{}", shown.body);
  assert!(
    shown.body["lastError"].as_str().unwrap().contains("503"),
    "{}",
    shown.body
  );
  assert_eq!(shown.body["pending"], 3);
  let (attempts, wait): (i32, f64) =
    sqlx::query_as("SELECT attempts, extract(epoch FROM next_attempt_at - now())::float8 FROM audit_destinations")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(attempts, 1);
  assert!((20.0..=61.0).contains(&wait), "backs off: {wait}");
  // Nothing went out, so nothing waits on an acknowledgement.
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  assert_eq!(ids_in_collector(&collector), Vec::<String>::new());

  collector.behaviour.fail.store(0, Ordering::SeqCst);
  sqlx::query("UPDATE audit_destinations SET next_attempt_at = now()")
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{id}"), &owner)
    .await;
  assert_eq!(shown.body["state"], "delivering", "{}", shown.body);
  assert_eq!(shown.body["lastError"], Value::Null);
  assert_eq!(ids_in_collector(&collector).len(), 3);

  // A token without indexer acknowledgement is refused with what to do.
  collector.no_ack.store(true, Ordering::SeqCst);
  let tested = app
    .post(
      &format!("/api/v1/orgs/{org}/audit-destinations/{id}/test"),
      &owner,
      json!({}),
    )
    .await;
  assert_eq!(tested.body["delivered"], false, "{}", tested.body);
  assert!(
    tested.body["message"]
      .as_str()
      .unwrap()
      .contains("indexer acknowledgement"),
    "{}",
    tested.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_test_entry_goes_straight_through(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (bucket, bucket_url) = bucket().await;
  let (collector, collector_url) = collector().await;
  let archive = destination(&app, &owner, &org, s3(&bucket_url)).await;
  let siem = destination(&app, &owner, &org, splunk(&collector_url)).await;
  for id in [&archive, &siem] {
    let tested = app
      .post(
        &format!("/api/v1/orgs/{org}/audit-destinations/{id}/test"),
        &owner,
        json!({}),
      )
      .await;
    assert_eq!(tested.status, StatusCode::OK, "{}", tested.body);
    assert_eq!(tested.body["delivered"], true, "{}", tested.body);
  }
  let keys: Vec<String> = bucket.objects.lock().unwrap().keys().cloned().collect();
  assert!(keys[0].starts_with("acme/test/"), "{keys:?}");
  let events = ids_in_collector(&collector);
  assert_eq!(events.len(), 1);
  let wrong = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/audit-destinations/{siem}"),
      Some(&owner),
      Some(json!({ "secret": "wrong" })),
    )
    .await;
  assert_eq!(wrong.status, StatusCode::OK, "{}", wrong.body);
  let refused = app
    .post(
      &format!("/api/v1/orgs/{org}/audit-destinations/{siem}/test"),
      &owner,
      json!({}),
    )
    .await;
  assert_eq!(refused.body["delivered"], false);
  assert!(
    refused.body["message"].as_str().unwrap().contains("401"),
    "{}",
    refused.body
  );
  let audit = app
    .get(&format!("/api/v1/orgs/{org}/audit?action=audit_destination.*"), &owner)
    .await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|entry| entry["action"].as_str().unwrap())
    .collect();
  assert_eq!(
    actions,
    vec![
      "audit_destination.tested",
      "audit_destination.updated",
      "audit_destination.tested",
      "audit_destination.tested",
      "audit_destination.created",
      "audit_destination.created"
    ]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn destinations_follow_the_plan_and_the_egress_rules(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.allow_private_egress = false);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let path = format!("/api/v1/orgs/{org}/audit-destinations");
  let on_free = app.post(&path, &owner, splunk("https://splunk.example.com:8088")).await;
  assert_eq!(on_free.status, StatusCode::PAYMENT_REQUIRED, "{}", on_free.body);
  plan(&app, &org, "team").await;
  for body in [
    splunk("https://127.0.0.1:8088"),
    splunk("http://splunk.example.com:8088"),
    s3("https://10.0.0.5:9000"),
  ] {
    let refused = app.post(&path, &owner, body.clone()).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{body}: {}",
      refused.body
    );
  }
  destination(&app, &owner, &org, splunk("https://splunk.example.com:8088")).await;
  let second = app.post(&path, &owner, s3("https://s3.example.com")).await;
  assert_eq!(second.status, StatusCode::PAYMENT_REQUIRED, "{}", second.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_destination_is_switched_off_changed_and_removed(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (_, url) = bucket().await;
  let mut body = s3(&url);
  body["enabled"] = json!(false);
  let id = destination(&app, &owner, &org, body).await;
  changes(&app, &owner, &org, 2).await;
  let path = format!("/api/v1/orgs/{org}/audit-destinations/{id}");
  let shown = app.get(&path, &owner).await;
  assert_eq!(shown.body["state"], "paused", "{}", shown.body);
  let changed = app
    .request(
      Method::PATCH,
      &path,
      Some(&owner),
      Some(json!({ "name": "Archive", "enabled": true,
                   "config": { "kind": "s3", "endpoint": url, "region": "eu-west-1", "bucket": "audit",
                               "prefix": "audit", "pathStyle": true, "accessKeyId": "AKIDEXAMPLE" } })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["config"]["prefix"], "audit/");
  assert_eq!(changed.body["state"], "delivering");
  let kind = app
    .request(
      Method::PATCH,
      &path,
      Some(&owner),
      Some(json!({ "config": { "kind": "splunk", "url": "https://splunk.example.com" } })),
    )
    .await;
  assert_eq!(kind.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", kind.body);
  let removed = app.request(Method::DELETE, &path, Some(&owner), None).await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  ferricheck_server::sweep::drain(5_000, || ferricheck_server::audit_stream::purge(&app.state))
    .await
    .unwrap();
  assert_eq!(pending(&app).await, 0, "what waited for it went with it");
  assert_eq!(app.get(&path, &owner).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn changes_to_destinations_never_hold_up_the_entries_they_cause(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (_, url) = collector().await;
  let mut ids = Vec::new();
  for name in ["One", "Two", "Three"] {
    let mut body = splunk(&url);
    body["name"] = json!(name);
    ids.push(destination(&app, &owner, &org, body).await);
  }
  // Each change writes an entry queued for every destination, while the
  // others lock theirs: none waits on another, and none fails.
  for _ in 0..5 {
    let paths: Vec<String> = ids
      .iter()
      .map(|id| format!("/api/v1/orgs/{org}/audit-destinations/{id}"))
      .collect();
    let edits = paths
      .iter()
      .map(|path| app.request(Method::PATCH, path, Some(&owner), Some(json!({ "enabled": false }))));
    for answer in futures::future::join_all(edits).await {
      assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
  }
  let first = format!("/api/v1/orgs/{org}/audit-destinations/{}", ids[0]);
  let organization = format!("/api/v1/orgs/{org}");
  let (removed, renamed) = tokio::join!(
    app.request(Method::DELETE, &first, Some(&owner), None),
    app.request(
      Method::PATCH,
      &organization,
      Some(&owner),
      Some(json!({ "name": "Acme Inc" })),
    )
  );
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  let listed = app.get(&format!("/api/v1/orgs/{org}/audit-destinations"), &owner).await;
  assert_eq!(listed.body["items"].as_array().unwrap().len(), 2, "{}", listed.body);
  // A removed destination's name is free again at once.
  let mut again = splunk(&url);
  again["name"] = json!("One");
  destination(&app, &owner, &org, again).await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sending_a_destination_elsewhere_needs_its_secret_again(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (first, first_url) = collector().await;
  let (second, second_url) = collector().await;
  let id = destination(&app, &owner, &org, splunk(&first_url)).await;
  let path = format!("/api/v1/orgs/{org}/audit-destinations/{id}");
  let moved = |url: &str, secret: Option<&str>| {
    let mut body = json!({ "config": { "kind": "splunk", "url": url, "index": "audit" } });
    if let Some(secret) = secret {
      body["secret"] = json!(secret);
    }
    body
  };

  // Elsewhere without the secret: refused, and the old host keeps it.
  let refused = app
    .request(Method::PATCH, &path, Some(&owner), Some(moved(&second_url, None)))
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert!(refused.body.to_string().contains("secret"), "{}", refused.body);
  let tested = app.post(&format!("{path}/test"), &owner, json!({})).await;
  assert_eq!(tested.body["delivered"], true, "{}", tested.body);
  assert!(
    second.tokens.lock().unwrap().is_empty(),
    "the token went to the new host"
  );

  // With it, the new host gets the new secret and never the old one.
  let changed = app
    .request(
      Method::PATCH,
      &path,
      Some(&owner),
      Some(moved(&second_url, Some("hec-second"))),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  app.post(&format!("{path}/test"), &owner, json!({})).await;
  assert!(!second.tokens.lock().unwrap().is_empty());
  assert!(
    second
      .tokens
      .lock()
      .unwrap()
      .iter()
      .all(|token| token == "Splunk hec-second")
  );
  assert!(
    first
      .tokens
      .lock()
      .unwrap()
      .iter()
      .all(|token| token == "Splunk hec-token")
  );

  // What does not change where it goes needs nothing.
  let renamed = app
    .request(
      Method::PATCH,
      &path,
      Some(&owner),
      Some(json!({ "name": "Renamed", "config": { "kind": "splunk", "url": second_url, "index": "other" } })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);

  // A bucket's endpoint, region, bucket and addressing all decide where.
  let (_, bucket_url) = bucket().await;
  let archive = destination(&app, &owner, &org, s3(&bucket_url)).await;
  let archive_path = format!("/api/v1/orgs/{org}/audit-destinations/{archive}");
  for (field, value) in [
    ("endpoint", json!("https://s3.example.net")),
    ("region", json!("us-east-1")),
    ("bucket", json!("elsewhere")),
    ("pathStyle", json!(false)),
  ] {
    let mut config = s3(&bucket_url)["config"].clone();
    config[field] = value;
    let answer = app
      .request(
        Method::PATCH,
        &archive_path,
        Some(&owner),
        Some(json!({ "config": config })),
      )
      .await;
    assert_eq!(
      answer.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{field}: {}",
      answer.body
    );
  }
  let mut config = s3(&bucket_url)["config"].clone();
  config["prefix"] = json!("elsewhere/");
  let answer = app
    .request(
      Method::PATCH,
      &archive_path,
      Some(&owner),
      Some(json!({ "config": config })),
    )
    .await;
  assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_switched_off_destination_queues_nothing_and_shows_the_gap(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (_, url) = collector().await;
  let id = destination(&app, &owner, &org, splunk(&url)).await;
  let path = format!("/api/v1/orgs/{org}/audit-destinations/{id}");
  changes(&app, &owner, &org, 2).await;
  assert_eq!(pending(&app).await, 3);
  let off = app
    .request(Method::PATCH, &path, Some(&owner), Some(json!({ "enabled": false })))
    .await;
  assert_eq!(off.status, StatusCode::OK, "{}", off.body);
  changes(&app, &owner, &org, 5).await;
  assert_eq!(pending(&app).await, 3, "nothing is queued while it is off");
  let shown = app.get(&path, &owner).await;
  assert_eq!(shown.body["gaps"][0]["reason"], "paused", "{}", shown.body);
  assert_eq!(shown.body["gaps"][0]["endsAt"], Value::Null);
  let on = app
    .request(Method::PATCH, &path, Some(&owner), Some(json!({ "enabled": true })))
    .await;
  assert_eq!(on.status, StatusCode::OK, "{}", on.body);
  assert!(on.body["gaps"][0]["endsAt"].is_string(), "{}", on.body);
  assert_eq!(on.body["pending"], 4, "what waited before, and its being switched on");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_destination_stuck_for_days_or_over_its_cap_is_paused_and_its_queue_dropped(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (collector, url) = collector().await;
  let siem = destination(&app, &owner, &org, splunk(&url)).await;
  changes(&app, &owner, &org, 3).await;
  collector.behaviour.fail.store(503, Ordering::SeqCst);
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  assert_eq!(
    ferricheck_server::audit_stream::pause_stuck(&app.state).await.unwrap(),
    0,
    "failing, not for days"
  );
  sqlx::query("UPDATE audit_destinations SET failing_since = now() - interval '73 hours' WHERE id = $1::uuid")
    .bind(&siem)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    ferricheck_server::audit_stream::pause_stuck(&app.state).await.unwrap(),
    1
  );
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{siem}"), &owner)
    .await;
  assert_eq!(shown.body["state"], "paused", "{}", shown.body);
  assert_eq!(shown.body["pausedReason"], "failing");
  assert_eq!(shown.body["pending"], 0);
  assert_eq!(shown.body["gaps"][0]["reason"], "failing");
  assert_eq!(shown.body["gaps"][0]["dropped"], 4, "{}", shown.body);
  let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'audit_destination.paused'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(audited, 1);
  let told: i64 = sqlx::query_scalar("SELECT count(*) FROM mail_outbox WHERE kind = 'security'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(told, 1, "the owner is told");

  // Over its cap of entries due, a bucket is paused too.
  let (_, bucket_url) = bucket().await;
  let archive = destination(&app, &owner, &org, s3(&bucket_url)).await;
  sqlx::query(
    "INSERT INTO audit_deliveries (destination_id, entry_id, hour, entry)
     SELECT $1::uuid, uuidv7(), date_trunc('hour', now()) - interval '2 hours', '{}'::jsonb
     FROM generate_series(1, $2)",
  )
  .bind(&archive)
  .bind(i32::try_from(ferricheck_server::audit_stream::MAX_WAITING).unwrap() + 1)
  .execute(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    ferricheck_server::audit_stream::pause_stuck(&app.state).await.unwrap(),
    1
  );
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{archive}"), &owner)
    .await;
  assert_eq!(shown.body["pausedReason"], "over_cap", "{}", shown.body);

  // Maintenance deletes what was dropped a batch at a time; switched back
  // on, a destination gets what is written from then.
  ferricheck_server::sweep::drain(5_000, || ferricheck_server::audit_stream::purge(&app.state))
    .await
    .unwrap();
  assert_eq!(pending(&app).await, 0);
  collector.behaviour.fail.store(0, Ordering::SeqCst);
  let on = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/audit-destinations/{siem}"),
      Some(&owner),
      Some(json!({ "enabled": true })),
    )
    .await;
  assert_eq!(on.status, StatusCode::OK, "{}", on.body);
  assert_eq!(on.body["pending"], 1, "{}", on.body);
  assert_eq!(on.body["pausedReason"], Value::Null);
  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  assert_eq!(
    ids_in_collector(&collector).len(),
    1,
    "only what was written after it was switched on"
  );

  // A removed destination's row goes once its queue is empty and an hour
  // has passed.
  let removed = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/audit-destinations/{siem}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  sqlx::query("UPDATE audit_destinations SET deleted_at = now() - interval '2 hours' WHERE id = $1::uuid")
    .bind(&siem)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::sweep::drain(5_000, || ferricheck_server::audit_stream::purge(&app.state))
    .await
    .unwrap();
  ferricheck_server::audit_stream::forget_emptied(&app.state)
    .await
    .unwrap();
  let left: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_destinations WHERE id = $1::uuid")
    .bind(&siem)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(left, 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_delivery_killed_between_the_acknowledgement_and_finishing_sends_nothing_again(pool: PgPool) {
  let one = TestApp::new(pool.clone());
  let two = TestApp::new(pool.clone());
  let (owner, org) = one.signup("salama@example.com", "Acme").await;
  plan(&one, &org, "enterprise").await;
  let (collector, url) = collector().await;
  let siem: uuid::Uuid = destination(&one, &owner, &org, splunk(&url)).await.parse().unwrap();
  changes(&one, &owner, &org, 4).await;
  let expected = pending(&one).await;
  assert_eq!(expected, 5);

  // The collector answers the acknowledgement true, once, and the replica
  // that heard it is held before it finishes, then dies.
  *collector.lock_on_ack.lock().unwrap() = Some((pool.clone(), siem));
  let state = one.state.clone();
  let dying = tokio::spawn(async move { ferricheck_server::audit_stream::deliver_due(&state).await });
  tokio::time::timeout(Duration::from_secs(10), async {
    while collector.held.lock().unwrap().is_none() {
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
  })
  .await
  .expect("the acknowledgement was asked");
  tokio::time::sleep(Duration::from_millis(500)).await;
  dying.abort();
  assert!(dying.await.unwrap_err().is_cancelled());
  *collector.lock_on_ack.lock().unwrap() = None;
  let held = collector.held.lock().unwrap().take().unwrap();
  held.rollback().await.unwrap();
  assert_eq!(pending(&one).await, expected, "it died before finishing");

  // Another replica finishes the batch without asking again, which the
  // collector would now answer false, and without sending it again.
  sqlx::query("UPDATE audit_destinations SET leased_until = now() - interval '1 second'")
    .execute(&two.state.db)
    .await
    .unwrap();
  ferricheck_server::audit_stream::deliver_due(&two.state).await.unwrap();
  assert_eq!(pending(&two).await, 0);
  let delivered = ids_in_collector(&collector);
  assert_eq!(delivered.len(), 5);
  assert_eq!(delivered.iter().collect::<BTreeSet<_>>().len(), 5, "no entry twice");
  assert_eq!(collector.channels.lock().unwrap().len(), 1, "sent once");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_key_holding_someone_else_s_object_does_not_stall_the_bucket(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (bucket, url) = bucket().await;
  let id: uuid::Uuid = destination(&app, &owner, &org, s3(&url)).await.parse().unwrap();
  changes(&app, &owner, &org, 2).await;
  close_hours(&app).await;
  let hour: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT min(hour) FROM audit_deliveries")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let key = ferricheck_server::audit_stream::object_key("acme/", hour, id, 0);
  bucket
    .objects
    .lock()
    .unwrap()
    .insert(key.clone(), b"someone else's".to_vec());

  ferricheck_server::audit_stream::deliver_due(&app.state).await.unwrap();
  let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_deliveries WHERE hour <= $1")
    .bind(hour)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(waiting, 0, "it went beside the clash");
  let objects = bucket.objects.lock().unwrap().clone();
  assert_eq!(objects[&key], b"someone else's", "the other object is untouched");
  let beside: Vec<&String> = objects.keys().filter(|other| **other != key).collect();
  assert_eq!(beside.len(), 1, "{objects:?}");
  assert!(beside[0].starts_with(key.trim_end_matches(".jsonl.gz")), "{beside:?}");
  assert_eq!(unzip(&objects[beside[0]]).len(), 3);
  let clashed: i64 =
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'audit_destination.object_clashed'")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(clashed, 1);
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{id}"), &owner)
    .await;
  assert_eq!(shown.body["state"], "delivering", "{}", shown.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn destination_changes_reach_every_replica(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
  listener
    .listen(ferricheck_server::events::EVENTS_CHANNEL)
    .await
    .unwrap();
  let (_, url) = collector().await;
  let id = destination(&app, &owner, &org, splunk(&url)).await;
  let path = format!("/api/v1/orgs/{org}/audit-destinations/{id}");
  app
    .request(Method::PATCH, &path, Some(&owner), Some(json!({ "name": "Renamed" })))
    .await;
  app.request(Method::DELETE, &path, Some(&owner), None).await;
  let heard = tokio::time::timeout(Duration::from_secs(5), async {
    let mut heard = 0;
    while heard < 3 {
      let note = listener.recv().await.unwrap();
      if note.payload().contains(&id) && note.payload().contains("config.updated") {
        heard += 1;
      }
    }
    heard
  })
  .await;
  assert_eq!(heard, Ok(3), "made, changed and removed are each published");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_busy_hour_still_open_pauses_no_bucket(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (_, url) = bucket().await;
  let archive = destination(&app, &owner, &org, s3(&url)).await;
  sqlx::query(
    "INSERT INTO audit_deliveries (destination_id, entry_id, hour, entry)
     SELECT $1::uuid, uuidv7(), date_trunc('hour', now()), '{}'::jsonb FROM generate_series(1, $2)",
  )
  .bind(&archive)
  .bind(i32::try_from(ferricheck_server::audit_stream::MAX_WAITING).unwrap() + 1)
  .execute(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    ferricheck_server::audit_stream::pause_stuck(&app.state).await.unwrap(),
    0,
    "an hour still open is not yet due"
  );
  close_hours(&app).await;
  assert_eq!(
    ferricheck_server::audit_stream::pause_stuck(&app.state).await.unwrap(),
    1
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_object_there_is_read_no_further_than_the_batch(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (bucket, url) = bucket().await;
  let id: uuid::Uuid = destination(&app, &owner, &org, s3(&url)).await.parse().unwrap();
  changes(&app, &owner, &org, 2).await;
  close_hours(&app).await;
  let hour: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT min(hour) FROM audit_deliveries")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let key = ferricheck_server::audit_stream::object_key("acme/", hour, id, 0);
  bucket.objects.lock().unwrap().insert(key.clone(), Vec::new());
  *bucket.endless.lock().unwrap() = Some(key.clone());
  tokio::time::timeout(
    Duration::from_secs(60),
    ferricheck_server::audit_stream::deliver_due(&app.state),
  )
  .await
  .expect("the object there was read to its end")
  .unwrap();
  let served = bucket.served.load(Ordering::SeqCst);
  assert!(
    served < 4 * 1024 * 1024,
    "read {served} bytes of an object far longer than the batch"
  );
  let beside = bucket
    .objects
    .lock()
    .unwrap()
    .keys()
    .filter(|other| **other != key)
    .count();
  assert_eq!(beside, 1, "the batch went beside the object it could not match");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_collector_s_answer_is_read_no_further_than_an_answer_needs(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  plan(&app, &org, "enterprise").await;
  let (collector, url) = collector().await;
  let siem = destination(&app, &owner, &org, splunk(&url)).await;
  changes(&app, &owner, &org, 2).await;
  collector.endless.store(true, Ordering::SeqCst);
  tokio::time::timeout(
    Duration::from_secs(60),
    ferricheck_server::audit_stream::deliver_due(&app.state),
  )
  .await
  .expect("the answer was read to its end")
  .unwrap();
  let served = collector.served.load(Ordering::SeqCst);
  assert!(
    served < 4 * 1024 * 1024,
    "read {served} bytes of an answer far past any"
  );
  let shown = app
    .get(&format!("/api/v1/orgs/{org}/audit-destinations/{siem}"), &owner)
    .await;
  assert!(shown.body["pending"].as_i64().unwrap() > 0, "{}", shown.body);
}
