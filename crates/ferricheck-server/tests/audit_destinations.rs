#![cfg(test)]

//! Audit destinations against stand-ins for an S3-compatible bucket and a
//! Splunk HTTP Event Collector: every entry arrives once, in an object an
//! hour or an acknowledged batch, a delivery killed mid-batch neither loses
//! nor repeats one, failures back off and show why, and a test entry goes
//! straight through.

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
  if headers.get("authorization").and_then(|value| value.to_str().ok()) != Some("Splunk hec-token") {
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
  let channels = collector.channels.lock().unwrap();
  let posts = query.get("channel").and_then(|channel| channels.get(channel));
  let mut answer = serde_json::Map::new();
  for ack in body["acks"].as_array().unwrap() {
    let id = ack.as_i64().unwrap();
    answer.insert(
      id.to_string(),
      json!(posts.is_some_and(|posts| posts.iter().any(|(held, _)| *held == id))),
    );
  }
  axum::Json(json!({ "acks": answer })).into_response()
}

async fn serve(router: Router) -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  format!("http://{address}")
}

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
