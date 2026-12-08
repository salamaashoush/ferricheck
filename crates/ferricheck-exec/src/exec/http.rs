//! HTTP checks, driven one phase at a time so each can be timed: DNS
//! lookup, TCP connect, TLS handshake (which also yields the certificate),
//! time to first byte, and the body. Every request is recorded as a hop,
//! redirects included, and a failure keeps the phases that completed.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ferricheck_core::assertion::{Observed, Source};
use ferricheck_core::bot_auth::{
  BotAuthError, BotAuthSignerConfig, HEADER_SIGNATURE, HEADER_SIGNATURE_AGENT, HEADER_SIGNATURE_INPUT, sign_request,
};
use ferricheck_core::detail::{FailureKind, HttpExchange, HttpHop, HttpRequest, TlsDetails, Verdict};
use ferricheck_core::protocol::{ResponseSummary, RunDetail, Timings};
use ferricheck_core::text::prefix_bytes;
use ferricheck_core::{HttpConfig, TlsOptions, TraceContext};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use crate::exec::net::{self, Event, Via};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

const MAX_BODY: usize = 4 * 1024 * 1024;
const PREVIEW: usize = 16 * 1024;
const MAX_REDIRECTS: u8 = 10;
const USER_AGENT: &str = concat!("ferricheck/", env!("CARGO_PKG_VERSION"), " (synthetic monitoring)");

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// One request and what came back, before redaction.
struct Exchange {
  status: u16,
  headers: Vec<(String, String)>,
  body: Bytes,
  timings: Timings,
  cert_expires_at: Option<DateTime<Utc>>,
  location: Option<String>,
}

/// What a request had got to when it stopped, success or not.
#[derive(Default)]
struct Progress {
  remote: Option<SocketAddr>,
  version: Option<&'static str>,
  dns: Option<u32>,
  connect: Option<u32>,
  tls: Option<u32>,
  first_byte: Option<u32>,
  tls_details: Option<TlsDetails>,
  /// The phase that was running when it stopped.
  phase: &'static str,
}

impl Progress {
  fn timings(&self, total: u32) -> Timings {
    let known = [self.dns, self.connect, self.tls, self.first_byte]
      .iter()
      .flatten()
      .sum::<u32>();
    Timings {
      dns: self.dns,
      connect: self.connect,
      tls: self.tls,
      first_byte: self.first_byte,
      download: self.first_byte.map(|_| total.saturating_sub(known)),
      total,
    }
  }
}

/// Every request the check made, and why it stopped if it did.
struct Followed {
  hops: Vec<HttpHop>,
  last: Option<Exchange>,
  tls: Option<TlsDetails>,
  failure: Option<(FailureKind, String)>,
}

/// The last response of a request, unredacted, for a multistep check to
/// take values from.
pub struct Response {
  pub status: u16,
  /// Lowercased names.
  pub headers: Vec<(String, String)>,
  pub body: Bytes,
  pub elapsed_ms: u32,
  pub timings: Timings,
}

pub async fn run(
  config: &HttpConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  trace: Option<&TraceContext>,
) -> Outcome {
  run_raw(config, secrets, timeout, ctx, trace).await.0
}

/// As `run`, also returning the response it judged, when one came back.
pub async fn run_raw(
  config: &HttpConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  trace: Option<&TraceContext>,
) -> (Outcome, Option<Response>) {
  let started = Instant::now();
  let tls = match client_config(config, secrets, ctx) {
    Ok(tls) => tls,
    Err(error) => return (Outcome::error(elapsed_ms(started), secrets.redact(&error)), None),
  };
  let request = request_record(config, secrets, trace);
  let mut followed = Followed {
    hops: Vec::new(),
    last: None,
    tls: None,
    failure: None,
  };
  let sending = Sending { tls: &tls, trace, ctx };
  let finished = tokio::time::timeout(timeout, follow(config, secrets, &sending, &mut followed)).await;
  let elapsed = elapsed_ms(started);
  if finished.is_err() {
    followed.failure = Some((
      FailureKind::Timeout,
      format!(
        "Timed out after {} ms{}",
        timeout.as_millis(),
        followed
          .hops
          .last()
          .and_then(|hop| hop.error.as_deref())
          .map_or_default(|phase| format!(", {phase}"))
      ),
    ));
  }
  let exchange = HttpExchange {
    request,
    hops: followed.hops,
    tls: followed.tls,
  };
  let (Some(last), None) = (followed.last, &followed.failure) else {
    return (failed_exchange(followed.failure, exchange, elapsed, secrets), None);
  };

  let body_text = String::from_utf8_lossy(&last.body);
  let cert_days = last.cert_expires_at.map(|at| (at - Utc::now()).num_days());
  let observed = Observed::new(
    last.status,
    u64::from(last.timings.total),
    &last.headers,
    &body_text,
    cert_days,
  )
  .with_timings(&last.timings);
  let assertions: Vec<_> = secrets
    .render_assertions(&config.assertions)
    .iter()
    .map(|a| a.evaluate(&observed))
    .collect();
  let verdict = assertions
    .iter()
    .find(|a| !a.passed)
    .map(|failed| assertion_verdict(failed, secrets));

  // Redacted across a window that extends past the cut by the longest secret,
  // so a secret straddling the boundary cannot leak in clear while large bodies
  // avoid cloning megabytes only to slice a preview.
  let preview = secrets.redact_prefix(&body_text, PREVIEW);
  let total = last.timings.total;
  let error = assertions.iter().find(|a| !a.passed).map(|a| {
    let got = a
      .actual
      .as_deref()
      .map_or_else(|| "nothing".to_owned(), |v| secrets.redact_prefix(v, 200));
    secrets.redact(&format!("Expected {}, got {got}", a.assertion))
  });
  let assertions = assertions.into_iter().map(|result| secrets.reported(result)).collect();
  let response_summary = summarize_response(&last, &exchange, preview, secrets);
  let detail = RunDetail {
    assertions,
    timings: Some(last.timings.clone()),
    response: Some(response_summary),
    verdict,
    exchange: Some(exchange),
    ..RunDetail::default()
  };
  let response = Response {
    status: last.status,
    headers: last.headers,
    body: last.body,
    elapsed_ms: total,
    timings: last.timings,
  };
  let outcome = match error {
    Some(error) => Outcome::failed(total, error, detail),
    None => Outcome::passed(total, detail),
  };
  (outcome, Some(response))
}

fn summarize_response(
  last: &Exchange,
  exchange: &HttpExchange,
  body_preview: String,
  secrets: &Secrets,
) -> ResponseSummary {
  let headers = exchange.hops.last().map_or_else(
    || {
      last
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), secrets.redact(v)))
        .collect()
    },
    |hop| hop.headers.clone(),
  );
  ResponseSummary {
    status: last.status,
    headers,
    body_preview,
    body_bytes: last.body.len() as u64,
    cert_expires_at: last.cert_expires_at,
  }
}

/// A run that never got a response: the hops it made, and why it stopped.
fn failed_exchange(
  failure: Option<(FailureKind, String)>,
  exchange: HttpExchange,
  elapsed: u32,
  secrets: &Secrets,
) -> Outcome {
  let (kind, message) = failure.unwrap_or((FailureKind::Runner, "The request did not complete".to_owned()));
  let message = secrets.redact(&message);
  let detail = RunDetail {
    timings: total_timings(&exchange.hops, elapsed),
    verdict: Some(Verdict {
      kind,
      summary: message.clone(),
      step_id: None,
      action_id: None,
      request_id: None,
      expected: None,
      received: None,
      line: None,
      observed: None,
    }),
    exchange: Some(exchange),
    ..RunDetail::default()
  };
  Outcome::failed(elapsed, message, detail)
}

/// The sentence a failed assertion reads as.
fn assertion_verdict(failed: &ferricheck_core::AssertionResult, secrets: &Secrets) -> Verdict {
  let got = failed
    .actual
    .as_deref()
    .map_or_else(|| "nothing".to_owned(), |v| prefix_bytes(v, 200).to_owned());
  let summary = match failed.assertion.source {
    Source::StatusCode => format!("The server answered {got}; the check expects {}.", failed.assertion),
    Source::ResponseTime => match (got.parse::<u64>(), failed.assertion.target.parse::<u64>()) {
      (Ok(actual), Ok(limit)) if actual > limit => {
        format!(
          "Response time {actual} ms, over the {limit} ms limit by {} ms.",
          actual - limit
        )
      },
      _ => format!("Expected {}, got {got} ms.", failed.assertion),
    },
    Source::TimingDns | Source::TimingConnect | Source::TimingTls | Source::TimingTtfb => {
      match (got.parse::<u64>(), failed.assertion.target.parse::<u64>()) {
        (Ok(actual), Ok(limit)) if actual > limit => {
          format!(
            "{} {actual} ms, over the {limit} ms limit by {} ms.",
            failed.assertion.source,
            actual - limit
          )
        },
        _ => format!("Expected {}, got {got} ms.", failed.assertion),
      }
    },
    _ => format!("Expected {}, got {got}.", failed.assertion),
  };
  Verdict {
    kind: if failed.assertion.source == Source::StatusCode {
      FailureKind::HttpStatus
    } else {
      FailureKind::Assertion
    },
    summary: secrets.redact(&summary),
    step_id: None,
    action_id: None,
    request_id: None,
    expected: Some(secrets.redact(&failed.assertion.target)),
    received: Some(secrets.redact(&got)),
    line: None,
    observed: None,
  }
}

/// The TLS client config for the check: the runner's own, or one built for
/// the check's CA bundle and client certificate.
fn client_config(config: &HttpConfig, secrets: &Secrets, ctx: &Context) -> Result<Arc<rustls::ClientConfig>, String> {
  match Material::resolve(&config.tls, secrets)? {
    Some(material) => ctx
      .tls
      .with_material(config.verify_tls, &material)
      .map_err(|e| format!("The TLS settings cannot be used: {e}")),
    None => Ok(ctx.tls.get(config.verify_tls)),
  }
}

/// What every request of one run shares.
struct Sending<'a> {
  tls: &'a Arc<rustls::ClientConfig>,
  trace: Option<&'a TraceContext>,
  ctx: &'a Context,
}

/// The trace headers a request carries, unless the check sets its own.
fn trace_headers(trace: Option<&TraceContext>, headers: &[(String, String)]) -> Vec<(&'static str, String)> {
  let Some(trace) = trace else {
    return Vec::new();
  };
  if headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("traceparent")) {
    return Vec::new();
  }
  let mut out = vec![("traceparent", trace.traceparent())];
  if let Some(state) = &trace.state {
    out.push(("tracestate", state.clone()));
  }
  out
}

/// The request as the check sent it, secrets replaced by their names.
fn request_record(config: &HttpConfig, secrets: &Secrets, trace: Option<&TraceContext>) -> HttpRequest {
  let mut headers: Vec<(String, String)> = config
    .headers
    .iter()
    .map(|h| (h.name.clone(), secrets.redact(&secrets.render(&h.value))))
    .collect();
  let has = |headers: &[(String, String)], name: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
  if !has(&headers, "user-agent") {
    headers.push(("user-agent".to_owned(), USER_AGENT.to_owned()));
  }
  if !has(&headers, "accept") {
    headers.push(("accept".to_owned(), "*/*".to_owned()));
  }
  let traced = trace_headers(trace, &headers);
  headers.extend(traced.into_iter().map(|(name, value)| (name.to_owned(), value)));
  HttpRequest {
    method: config.method.clone(),
    url: secrets.redact(&secrets.render(&config.url)),
    headers,
    body: config
      .body
      .as_deref()
      .map(|b| secrets.redact_prefix(&secrets.render(b), PREVIEW)),
  }
}

/// Summed across hops: every hop costs the user.
fn total_timings(hops: &[HttpHop], elapsed: u32) -> Option<Timings> {
  if hops.is_empty() {
    return None;
  }
  let sum = |pick: fn(&Timings) -> Option<u32>| hops.iter().filter_map(|hop| pick(&hop.timings)).reduce(|a, b| a + b);
  Some(Timings {
    dns: sum(|t| t.dns),
    connect: sum(|t| t.connect),
    tls: sum(|t| t.tls),
    first_byte: sum(|t| t.first_byte),
    download: sum(|t| t.download),
    total: elapsed,
  })
}

async fn follow(config: &HttpConfig, secrets: &Secrets, sending: &Sending<'_>, out: &mut Followed) {
  let mut url = match url::Url::parse(&secrets.render(&config.url)) {
    Ok(url) => url,
    Err(error) => {
      out.failure = Some((FailureKind::Runner, format!("Invalid URL: {error}")));
      return;
    },
  };
  let Ok(mut method) = config.method.parse::<Method>() else {
    out.failure = Some((FailureKind::Runner, format!("Invalid method {}", config.method)));
    return;
  };
  let mut body = config.body.as_deref().map(|b| secrets.render(b));
  let headers: Vec<(String, String)> = config
    .headers
    .iter()
    .map(|h| (h.name.clone(), secrets.render(&h.value)))
    .collect();
  let mut total = Timings::default();
  for _ in 0..=MAX_REDIRECTS {
    let started = Instant::now();
    let mut progress = Progress::default();
    let result = once(&url, &method, &headers, body.as_deref(), sending, &mut progress).await;
    let mut hop = HttpHop {
      url: secrets.redact(url.as_str()),
      status: None,
      http_version: progress.version.map(str::to_owned),
      remote_address: progress.remote.map(|addr| addr.to_string()),
      location: None,
      timings: progress.timings(elapsed_ms(started)),
      headers: Vec::new(),
      error: None,
    };
    if progress.tls_details.is_some() {
      out.tls = progress.tls_details.take();
    }
    let exchange = match result {
      Ok(exchange) => exchange,
      Err(error) => {
        hop.error = Some(secrets.redact(&format!("{error:#}")));
        out.hops.push(hop);
        out.failure = Some((kind_of(progress.phase), secrets.redact(&format!("{error:#}"))));
        return;
      },
    };
    hop.status = Some(exchange.status);
    hop.timings = exchange.timings.clone();
    hop.location = exchange.location.as_deref().map(|l| secrets.redact(l));
    hop.headers = exchange
      .headers
      .iter()
      .map(|(k, v)| (k.clone(), secrets.redact(v)))
      .collect();
    out.hops.push(hop);
    add(&mut total, &exchange.timings);
    let redirect = config.follow_redirects && (300..400).contains(&exchange.status) && exchange.location.is_some();
    if !redirect {
      out.last = Some(Exchange {
        timings: total,
        ..exchange
      });
      return;
    }
    let location = exchange.location.as_deref().unwrap_or_default();
    url = match url.join(location) {
      Ok(next) => next,
      Err(error) => {
        out.failure = Some((
          FailureKind::Runner,
          secrets.redact(&format!("Invalid redirect to {location}: {error}")),
        ));
        return;
      },
    };
    if matches!(exchange.status, 301..=303) && method != Method::HEAD {
      method = Method::GET;
      body = None;
    }
  }
  out.failure = Some((FailureKind::HttpStatus, format!("More than {MAX_REDIRECTS} redirects")));
}

const fn kind_of(phase: &str) -> FailureKind {
  match phase.as_bytes() {
    b"dns" => FailureKind::Dns,
    b"connect" => FailureKind::Connect,
    b"tls" => FailureKind::Tls,
    _ => FailureKind::Runner,
  }
}

fn add(total: &mut Timings, hop: &Timings) {
  let sum = |a: Option<u32>, b: Option<u32>| match (a, b) {
    (None, None) => None,
    (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
  };
  total.dns = sum(total.dns, hop.dns);
  total.connect = sum(total.connect, hop.connect);
  total.tls = sum(total.tls, hop.tls);
  total.first_byte = sum(total.first_byte, hop.first_byte);
  total.download = sum(total.download, hop.download);
  total.total += hop.total;
}

async fn once(
  url: &url::Url,
  method: &Method,
  headers: &[(String, String)],
  body: Option<&str>,
  sending: &Sending<'_>,
  progress: &mut Progress,
) -> anyhow::Result<Exchange> {
  let started = Instant::now();
  progress.phase = "dns";
  let https = match url.scheme() {
    "https" => true,
    "http" => false,
    other => anyhow::bail!("unsupported scheme {other}"),
  };
  let host = url
    .host_str()
    .ok_or_else(|| anyhow!("URL has no host"))?
    .trim_matches(['[', ']'])
    .to_owned();
  let port = url.port_or_known_default().unwrap_or(if https { 443 } else { 80 });

  let dialed = net::dial(sending.ctx, https, &host, port, &mut |event| match event {
    Event::Resolved(ms) => {
      progress.dns = Some(ms);
      progress.phase = "connect";
    },
    Event::Remote(address) => progress.remote = Some(address),
    Event::Connected(ms) => progress.connect = Some(ms),
  })
  .await;
  let dialed = match dialed {
    Ok(dialed) => dialed,
    Err((kind, message)) => {
      progress.phase = match kind {
        FailureKind::Dns => "dns",
        FailureKind::Connect => "connect",
        _ => "runner",
      };
      anyhow::bail!(message);
    },
  };
  let tcp = dialed.stream;
  tcp.set_nodelay(true)?;

  let (stream, cert_expires_at, h2): (Box<dyn Stream>, Option<DateTime<Utc>>, bool) = if https {
    progress.phase = "tls";
    let tls_start = Instant::now();
    let name = ServerName::try_from(host.clone()).context("invalid TLS server name")?;
    let connector = TlsConnector::from(sending.tls.clone());
    let stream = connector.connect(name, tcp).await.context("TLS handshake failed")?;
    progress.tls = Some(elapsed_ms(tls_start));
    let (_, session) = stream.get_ref();
    let leaf = session.peer_certificates().and_then(|chain| chain.first());
    let expiry = leaf.and_then(|cert| not_after(cert.as_ref()));
    progress.tls_details = leaf.and_then(|cert| {
      tls_details(
        cert.as_ref(),
        session.protocol_version(),
        session.negotiated_cipher_suite(),
      )
    });
    let h2 = session.alpn_protocol() == Some(b"h2");
    (Box::new(stream), expiry, h2)
  } else {
    (Box::new(tcp), None, false)
  };
  progress.version = Some(if h2 { "HTTP/2" } else { "HTTP/1.1" });

  let authority = match url.port() {
    Some(port) => format!("{host}:{port}"),
    None => host.clone(),
  };
  let path = match url.query() {
    Some(query) => format!("{}?{query}", url.path()),
    None => url.path().to_owned(),
  };
  // A plain request through a proxy names its whole target, as HTTP/1.1
  // requires of requests to a proxy.
  let uri: Uri = if h2 || matches!(dialed.via, Via::Forward { .. }) {
    format!("{}://{authority}{path}", url.scheme()).parse()?
  } else {
    path.parse()?
  };
  let mut request = Request::builder().method(method.clone()).uri(uri);
  let has = |name: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
  if !h2 {
    request = request.header(http::header::HOST, &authority);
  }
  if !has("user-agent") {
    request = request.header(http::header::USER_AGENT, USER_AGENT);
  }
  if !has("accept") {
    request = request.header(http::header::ACCEPT, "*/*");
  }
  if let Via::Forward { auth: Some(auth) } = &dialed.via {
    request = request.header(http::header::PROXY_AUTHORIZATION, auth.clone());
  }
  for (name, value) in headers {
    request = request.header(HeaderName::from_bytes(name.as_bytes())?, HeaderValue::from_str(value)?);
  }
  for (name, value) in trace_headers(sending.trace, headers) {
    request = request.header(name, HeaderValue::from_str(&value)?);
  }
  let mut request = request.body(Full::new(Bytes::from(body.unwrap_or_default().to_owned())))?;
  if let Some(bot_auth) = &sending.ctx.bot_auth {
    apply_bot_auth_headers(bot_auth, url, request.headers_mut()).context("signing request with Web Bot Auth")?;
  }

  progress.phase = "waiting for the first byte";
  let sent = Instant::now();
  let io = TokioIo::new(stream);
  let response = if h2 {
    let (mut sender, connection) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io).await?;
    tokio::spawn(connection);
    sender.send_request(request).await?
  } else {
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io).await?;
    tokio::spawn(connection);
    sender.send_request(request).await?
  };
  progress.first_byte = Some(elapsed_ms(sent));
  progress.phase = "reading the body";
  let status = response.status().as_u16();
  let response_headers: Vec<(String, String)> = response
    .headers()
    .iter()
    .map(|(k, v)| {
      (
        k.as_str().to_owned(),
        String::from_utf8_lossy(v.as_bytes()).into_owned(),
      )
    })
    .collect();
  let location = response
    .headers()
    .get(http::header::LOCATION)
    .and_then(|v| v.to_str().ok())
    .map(str::to_owned);
  let body = if *method == Method::HEAD {
    Bytes::new()
  } else {
    match Limited::new(response.into_body(), MAX_BODY).collect().await {
      Ok(collected) => collected.to_bytes(),
      Err(error) if error.downcast_ref::<http_body_util::LengthLimitError>().is_some() => {
        anyhow::bail!("the response body is larger than {} MiB", MAX_BODY / 1024 / 1024)
      },
      Err(error) => return Err(anyhow!(error).context("reading the response body")),
    }
  };
  Ok(Exchange {
    status,
    headers: response_headers,
    body,
    timings: progress.timings(elapsed_ms(started)),
    cert_expires_at,
    location,
  })
}

pub(crate) fn tls_details(
  der: &[u8],
  version: Option<rustls::ProtocolVersion>,
  suite: Option<rustls::SupportedCipherSuite>,
) -> Option<TlsDetails> {
  let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
  let names = cert.subject_alternative_name().ok().flatten().map_or_default(|ext| {
    ext
      .value
      .general_names
      .iter()
      .filter_map(|name| match name {
        x509_parser::extensions::GeneralName::DNSName(dns) => Some((*dns).to_owned()),
        x509_parser::extensions::GeneralName::IPAddress(ip) => Some(format!("{ip:?}")),
        _ => None,
      })
      .collect()
  });
  Some(TlsDetails {
    protocol: version.and_then(|v| v.as_str()).map_or_else(
      || "unknown".to_owned(),
      |v| v.replace('_', ".").replace("TLSv1.", "TLS 1."),
    ),
    cipher: suite.and_then(|s| s.suite().as_str()).unwrap_or("unknown").to_owned(),
    subject: cert.subject().to_string(),
    issuer: cert.issuer().to_string(),
    names,
    valid_from: DateTime::from_timestamp(cert.validity().not_before.timestamp(), 0)?,
    valid_to: DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)?,
  })
}

/// A check's own TLS material, its secrets filled in and parsed.
pub struct Material {
  roots: Vec<CertificateDer<'static>>,
  client: Option<ClientIdentity>,
}

type ClientIdentity = (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>);

impl Material {
  /// `None` when the options are empty. An error says what is wrong, never
  /// what the material holds.
  pub fn resolve(options: &TlsOptions, secrets: &Secrets) -> Result<Option<Self>, String> {
    if options.is_empty() {
      return Ok(None);
    }
    let fill = |what: &str, template: &str| {
      let value = secrets.render(template);
      if value.contains("{{") {
        Err(format!("the {what} uses {template}, which is not a secret here"))
      } else {
        Ok(value)
      }
    };
    let certificates = |what: &str, template: &str| -> Result<Vec<CertificateDer<'static>>, String> {
      let pem = fill(what, template)?;
      let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("the {what} is not PEM certificates: {e}"))?;
      if certs.is_empty() {
        return Err(format!("the {what} holds no PEM certificate"));
      }
      Ok(certs)
    };
    let roots = match &options.ca_bundle {
      Some(template) => certificates("CA bundle", template)?,
      None => Vec::new(),
    };
    let client = match (&options.client_cert, &options.client_key) {
      (Some(cert), Some(key)) => {
        let chain = certificates("client certificate", cert)?;
        let pem = fill("client key", key)?;
        let key = PrivateKeyDer::from_pem_slice(pem.as_bytes())
          .map_err(|e| format!("the client key is not a PEM private key: {e}"))?;
        Some((chain, key))
      },
      _ => None,
    };
    Ok(Some(Self { roots, client }))
  }
}

/// Built once per runner: one config that verifies certificates against
/// the webpki roots and the runner's own CA file, one for checks that opted
/// out of verification. A check with its own material gets a config built
/// for its run.
#[derive(Clone)]
pub struct TlsConfigs {
  verifying: Arc<rustls::ClientConfig>,
  trusting: Arc<rustls::ClientConfig>,
  verifier: Arc<rustls::client::WebPkiServerVerifier>,
  roots: Arc<rustls::RootCertStore>,
  provider: Arc<rustls::crypto::CryptoProvider>,
}

/// A client config; `roots` `None` accepts any certificate.
fn client_tls(
  provider: &Arc<rustls::crypto::CryptoProvider>,
  roots: Option<rustls::RootCertStore>,
  client: Option<&ClientIdentity>,
) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
  let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions()?;
  let builder = match roots {
    Some(roots) => builder.with_root_certificates(roots),
    None => builder
      .dangerous()
      .with_custom_certificate_verifier(Arc::new(AcceptAny(provider.clone()))),
  };
  let mut config = match client {
    Some((chain, key)) => builder.with_client_auth_cert(chain.clone(), key.clone_key())?,
    None => builder.with_no_client_auth(),
  };
  config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
  Ok(Arc::new(config))
}

impl TlsConfigs {
  /// `extra_roots` are trusted beside the webpki roots: the CA of a proxy
  /// that intercepts TLS, or of a company's internal services.
  pub fn new(extra_roots: &[CertificateDer<'static>]) -> anyhow::Result<Self> {
    #[expect(
      deprecated,
      reason = "ferricheck uses rustls's ring crypto provider consistently across crates"
    )]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore {
      roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let (_, unusable) = roots.add_parsable_certificates(extra_roots.iter().cloned());
    if unusable > 0 {
      anyhow::bail!("{unusable} of the extra CA certificates cannot be used as roots");
    }
    let verifier =
      rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone()).build()?;
    Ok(Self {
      verifying: client_tls(&provider, Some(roots.clone()), None)?,
      trusting: client_tls(&provider, None, None)?,
      verifier,
      roots: Arc::new(roots),
      provider,
    })
  }

  /// The runner's roots with a check's CA bundle added.
  fn roots_with(&self, material: &Material) -> Result<rustls::RootCertStore, rustls::Error> {
    let mut roots = self.roots.as_ref().clone();
    for cert in &material.roots {
      roots.add(cert.clone())?;
    }
    Ok(roots)
  }

  /// A config for a check carrying its own CA bundle or client certificate.
  pub(crate) fn with_material(
    &self,
    verify: bool,
    material: &Material,
  ) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let roots = if verify { Some(self.roots_with(material)?) } else { None };
    client_tls(&self.provider, roots, material.client.as_ref())
  }

  /// Completes any handshake, for reading a certificate that may not
  /// verify, presenting the check's client certificate when it has one.
  pub(crate) fn trusting(&self, material: Option<&Material>) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    match material.and_then(|m| m.client.as_ref()) {
      Some(client) => client_tls(&self.provider, None, Some(client)),
      None => Ok(self.trusting.clone()),
    }
  }

  /// Checks a presented chain against the trusted roots, the check's own
  /// CA bundle among them, and `name`, as a browser would.
  pub(crate) fn verify(
    &self,
    chain: &[CertificateDer<'static>],
    name: &ServerName<'_>,
    material: Option<&Material>,
  ) -> Result<(), rustls::Error> {
    use rustls::client::danger::ServerCertVerifier as _;
    let (end_entity, intermediates) = chain.split_first().ok_or(rustls::Error::NoCertificatesPresented)?;
    let verifier = match material.filter(|m| !m.roots.is_empty()) {
      Some(material) => rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(self.roots_with(material)?),
        self.provider.clone(),
      )
      .build()
      .map_err(|e| rustls::Error::General(e.to_string()))?,
      None => self.verifier.clone(),
    };
    verifier
      .verify_server_cert(end_entity, intermediates, name, &[], rustls::pki_types::UnixTime::now())
      .map(|_| ())
  }

  pub(crate) fn get(&self, verify: bool) -> Arc<rustls::ClientConfig> {
    if verify {
      self.verifying.clone()
    } else {
      self.trusting.clone()
    }
  }
}

/// `verifyTls: false`: accept any certificate, still checking the handshake
/// signatures so the connection is at least encrypted to whoever answered.
#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
  fn verify_server_cert(
    &self,
    _end_entity: &CertificateDer<'_>,
    _intermediates: &[CertificateDer<'_>],
    _server_name: &ServerName<'_>,
    _ocsp_response: &[u8],
    _now: rustls::pki_types::UnixTime,
  ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
    Ok(rustls::client::danger::ServerCertVerified::assertion())
  }

  fn verify_tls12_signature(
    &self,
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &rustls::DigitallySignedStruct,
  ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
  }

  fn verify_tls13_signature(
    &self,
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &rustls::DigitallySignedStruct,
  ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
  }

  fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
    self.0.signature_verification_algorithms.supported_schemes()
  }
}

fn not_after(der: &[u8]) -> Option<DateTime<Utc>> {
  let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
  DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
}

#[must_use]
pub fn elapsed_ms(since: Instant) -> u32 {
  u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// Applies RFC 9421 Web Bot Auth headers (`Signature-Agent`, `Signature-Input`,
/// `Signature`) to `headers` when `url` matches `config.origins`.
///
/// Always strips any pre-existing `signature*` headers first so a redirect from
/// an allowlisted origin to a non-allowlisted third-party origin never leaks
/// signature headers. Returns `Ok(true)` if the request was signed and
/// `Ok(false)` if `url` was outside the allowlist.
pub fn apply_bot_auth_headers(
  config: &BotAuthSignerConfig,
  url: &url::Url,
  headers: &mut HeaderMap,
) -> Result<bool, BotAuthError> {
  headers.remove(HEADER_SIGNATURE_AGENT);
  headers.remove(HEADER_SIGNATURE_INPUT);
  headers.remove(HEADER_SIGNATURE);

  if !config.allows_url(url) {
    return Ok(false);
  }
  let signed = sign_request(config, url)?;
  let agent_val = HeaderValue::from_str(&signed.signature_agent)
    .map_err(|e| BotAuthError::InvalidStructuredField(format!("invalid Signature-Agent header: {e}")))?;
  let input_val = HeaderValue::from_str(&signed.signature_input)
    .map_err(|e| BotAuthError::InvalidStructuredField(format!("invalid Signature-Input header: {e}")))?;
  let sig_val = HeaderValue::from_str(&signed.signature)
    .map_err(|e| BotAuthError::InvalidStructuredField(format!("invalid Signature header: {e}")))?;

  headers.insert(HeaderName::from_static(HEADER_SIGNATURE_AGENT), agent_val);
  headers.insert(HeaderName::from_static(HEADER_SIGNATURE_INPUT), input_val);
  headers.insert(HeaderName::from_static(HEADER_SIGNATURE), sig_val);
  Ok(true)
}

#[cfg(test)]
mod tests {
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::{RunStatus, TlsOptions, TraceContext};

  use super::*;
  use crate::exec::net::Proxies;
  use crate::exec::testing::{ctx, http_server, mtls_server, pki, proxy};

  fn secrets(pki: &crate::exec::testing::Pki) -> Secrets {
    Secrets::new(vec![
      EnvVar {
        name: "CORP_CA".into(),
        value: pki.ca_pem.clone(),
        secret: true,
      },
      EnvVar {
        name: "CLIENT_CERT".into(),
        value: pki.client_cert_pem.clone(),
        secret: true,
      },
      EnvVar {
        name: "CLIENT_KEY".into(),
        value: pki.client_key_pem.clone(),
        secret: true,
      },
    ])
  }

  fn check(url: &str, tls: TlsOptions) -> HttpConfig {
    let mut config: HttpConfig = serde_json::from_value(serde_json::json!({ "url": url })).unwrap();
    config.tls = tls;
    config
  }

  fn mutual() -> TlsOptions {
    TlsOptions {
      ca_bundle: Some("{{CORP_CA}}".into()),
      client_cert: Some("{{CLIENT_CERT}}".into()),
      client_key: Some("{{CLIENT_KEY}}".into()),
    }
  }

  fn trace() -> TraceContext {
    TraceContext {
      trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
      span_id: "00f067aa0ba902b7".into(),
      state: Some("acme=synthetic".into()),
    }
  }

  #[tokio::test]
  async fn presents_a_client_certificate_to_a_service_behind_a_private_ca() {
    let pki = pki();
    let (port, mut heads) = mtls_server(&pki).await;
    let ctx = ctx(true, Proxies::none());
    let secrets = secrets(&pki);
    let url = format!("https://127.0.0.1:{port}/health");

    let outcome = run(
      &check(&url, mutual()),
      &secrets,
      Duration::from_secs(10),
      &ctx,
      Some(&trace()),
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    let head = heads.recv().await.unwrap();
    assert!(
      head.contains("traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
      "{head}"
    );
    assert!(head.contains("tracestate: acme=synthetic"), "{head}");
    let request = &outcome.detail.exchange.as_ref().unwrap().request;
    assert!(
      request.headers.iter().any(|(name, _)| name == "traceparent"),
      "the run page shows the header it sent"
    );
    let shown = serde_json::to_string(&outcome.detail).unwrap();
    assert!(!shown.contains("PRIVATE KEY"), "the key never reaches the report");

    let without_ca = TlsOptions {
      ca_bundle: None,
      ..mutual()
    };
    let untrusted = run(&check(&url, without_ca), &secrets, Duration::from_secs(10), &ctx, None).await;
    assert_eq!(untrusted.status, RunStatus::Failed);
    assert!(
      untrusted.error.as_deref().unwrap_or_default().contains("TLS"),
      "{:?}",
      untrusted.error
    );

    let without_cert = TlsOptions {
      ca_bundle: Some("{{CORP_CA}}".into()),
      ..TlsOptions::default()
    };
    let refused = run(
      &check(&url, without_cert),
      &secrets,
      Duration::from_secs(10),
      &ctx,
      None,
    )
    .await;
    assert_eq!(
      refused.status,
      RunStatus::Failed,
      "the server wants a client certificate"
    );
  }

  #[tokio::test]
  async fn material_it_cannot_use_is_the_checks_error() {
    let pki = pki();
    let ctx = ctx(true, Proxies::none());
    let missing = run(
      &check("https://localhost:1/", mutual()),
      &Secrets::default(),
      Duration::from_secs(5),
      &ctx,
      None,
    )
    .await;
    assert_eq!(missing.status, RunStatus::Error);
    assert_eq!(missing.cause, Some(ferricheck_core::ErrorCause::Check));
    assert!(missing.error.unwrap().contains("{{CORP_CA}}"));

    let garbled = Secrets::new(vec![EnvVar {
      name: "CORP_CA".into(),
      value: "-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----".into(),
      secret: true,
    }]);
    let ca_only = TlsOptions {
      ca_bundle: Some("{{CORP_CA}}".into()),
      ..TlsOptions::default()
    };
    let outcome = run(
      &check("https://localhost:1/", ca_only),
      &garbled,
      Duration::from_secs(5),
      &ctx,
      None,
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Error);
    assert!(!outcome.error.unwrap().contains("not base64"));
    drop(pki);
  }

  #[tokio::test]
  async fn checks_go_through_the_proxy_the_environment_names() {
    let pki = pki();
    let (tls_port, _heads) = mtls_server(&pki).await;
    let plain_port = http_server().await;
    let (proxy_port, mut lines) = proxy().await;
    let ctx = ctx(true, Proxies::all(&format!("http://127.0.0.1:{proxy_port}")));
    let secrets = secrets(&pki);

    let tunnelled = run(
      &check(&format!("https://127.0.0.1:{tls_port}/"), mutual()),
      &secrets,
      Duration::from_secs(10),
      &ctx,
      None,
    )
    .await;
    assert_eq!(tunnelled.status, RunStatus::Passed, "{:?}", tunnelled.error);
    assert_eq!(
      lines.recv().await.unwrap(),
      format!("CONNECT 127.0.0.1:{tls_port} HTTP/1.1")
    );
    let hop = &tunnelled.detail.exchange.as_ref().unwrap().hops[0];
    assert_eq!(
      hop.remote_address.as_deref(),
      Some(format!("127.0.0.1:{proxy_port}").as_str()),
      "the connection is to the proxy"
    );

    let forwarded = run(
      &check(
        &format!("http://localhost:{plain_port}/status?x=1"),
        TlsOptions::default(),
      ),
      &Secrets::default(),
      Duration::from_secs(10),
      &ctx,
      Some(&trace()),
    )
    .await;
    assert_eq!(forwarded.status, RunStatus::Passed, "{:?}", forwarded.error);
    assert_eq!(
      lines.recv().await.unwrap(),
      format!("GET http://localhost:{plain_port}/status?x=1 HTTP/1.1"),
      "a plain request names its whole target"
    );
    let body = &forwarded.detail.response.as_ref().unwrap().body_preview;
    assert!(body.starts_with("proxied"), "{body}");
    assert!(body.contains("traceparent: 00-"), "{body}");
  }

  #[tokio::test]
  async fn a_public_runner_keeps_its_policy_behind_a_proxy() {
    let (proxy_port, _lines) = proxy().await;
    let ctx = ctx(false, Proxies::all(&format!("http://127.0.0.1:{proxy_port}")));
    let outcome = run(
      &check("http://localhost:9/", TlsOptions::default()),
      &Secrets::default(),
      Duration::from_secs(5),
      &ctx,
      None,
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(
      outcome.error.as_deref().unwrap_or_default().contains("may not reach"),
      "{:?}",
      outcome.error
    );
  }

  #[test]
  fn apply_bot_auth_headers_signs_allowlisted_and_strips_on_third_party() {
    use ferricheck_core::bot_auth::verify_request_signature;

    let (config, jwk) = BotAuthSignerConfig::generate(
      "https://monitor.ferricheck.example/.well-known/http-message-signatures-directory",
      vec![
        "https://app.customer.example".to_owned(),
        "https://api.customer.example:8443".to_owned(),
      ],
    );

    let allowed = url::Url::parse("https://app.customer.example/health").unwrap();
    let mut headers = HeaderMap::new();
    assert!(apply_bot_auth_headers(&config, &allowed, &mut headers).unwrap());

    let agent = headers.get(HEADER_SIGNATURE_AGENT).unwrap().to_str().unwrap();
    let input = headers.get(HEADER_SIGNATURE_INPUT).unwrap().to_str().unwrap();
    let sig = headers.get(HEADER_SIGNATURE).unwrap().to_str().unwrap();
    let now = Utc::now().timestamp();
    let verified = verify_request_signature(&allowed, agent, input, sig, std::slice::from_ref(&jwk), now).unwrap();
    assert_eq!(verified.key_id, jwk.kid);

    // Redirecting to a non-allowlisted third-party origin strips all signature headers.
    let third_party = url::Url::parse("https://cdn.third-party.example/asset.js").unwrap();
    assert!(!apply_bot_auth_headers(&config, &third_party, &mut headers).unwrap());
    assert!(!headers.contains_key(HEADER_SIGNATURE_AGENT));
    assert!(!headers.contains_key(HEADER_SIGNATURE_INPUT));
    assert!(!headers.contains_key(HEADER_SIGNATURE));

    // Signing a second allowlisted origin re-computes @authority cleanly.
    let second_allowed = url::Url::parse("https://api.customer.example:8443/v1/ping").unwrap();
    assert!(apply_bot_auth_headers(&config, &second_allowed, &mut headers).unwrap());
    let agent2 = headers.get(HEADER_SIGNATURE_AGENT).unwrap().to_str().unwrap();
    let input2 = headers.get(HEADER_SIGNATURE_INPUT).unwrap().to_str().unwrap();
    let sig2 = headers.get(HEADER_SIGNATURE).unwrap().to_str().unwrap();
    assert!(verify_request_signature(&second_allowed, agent2, input2, sig2, std::slice::from_ref(&jwk), now).is_ok());
    assert!(verify_request_signature(&allowed, agent2, input2, sig2, &[jwk], now).is_err());
  }

  async fn read_http_head(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
      let n = stream.read(&mut chunk).await.unwrap_or(0);
      if n == 0 {
        break;
      }
      buf.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8_lossy(&buf).into_owned()
  }

  fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
      let (k, v) = line.split_once(':')?;
      k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
  }

  #[tokio::test]
  async fn http_run_signs_allowlisted_origin_and_strips_on_non_allowlisted_redirect() {
    use ferricheck_core::bot_auth::verify_request_signature;
    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpListener;

    // Server B: non-allowlisted target receiving redirected & direct requests.
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_b = listener_b.local_addr().unwrap().port();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener_b.accept().await {
        let head = read_http_head(&mut stream).await;
        let _ = tx_b.send(head);
        let _ = stream
          .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
          .await;
      }
    });

    // Server A: allowlisted origin serving /signed and /redirect -> Server B.
    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_a = listener_a.local_addr().unwrap().port();
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener_a.accept().await {
        let head = read_http_head(&mut stream).await;
        let redirect = head.starts_with("GET /redirect ");
        let _ = tx_a.send(head);
        if redirect {
          let resp = format!(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{port_b}/landed\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
          );
          let _ = stream.write_all(resp.as_bytes()).await;
        } else {
          let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
            .await;
        }
      }
    });

    let (bot_auth, jwk) = BotAuthSignerConfig::generate(
      "https://monitor.ferricheck.example/.well-known/http-message-signatures-directory",
      vec![format!("http://127.0.0.1:{port_a}")],
    );
    let ctx = ctx(true, Proxies::none()).with_bot_auth(Some(bot_auth));

    // 1. Direct request to allowlisted origin carries verifiable RFC 9421 headers.
    let signed_url = format!("http://127.0.0.1:{port_a}/signed");
    let outcome = run(
      &check(&signed_url, TlsOptions::default()),
      &Secrets::default(),
      Duration::from_secs(5),
      &ctx,
      None,
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    let head_a = rx_a.recv().await.unwrap();
    let agent = header_value(&head_a, HEADER_SIGNATURE_AGENT).expect("Signature-Agent");
    let input = header_value(&head_a, HEADER_SIGNATURE_INPUT).expect("Signature-Input");
    let sig = header_value(&head_a, HEADER_SIGNATURE).expect("Signature");
    let verified = verify_request_signature(
      &url::Url::parse(&signed_url).unwrap(),
      &agent,
      &input,
      &sig,
      std::slice::from_ref(&jwk),
      Utc::now().timestamp(),
    )
    .expect("signature verifies against public JWK");
    assert_eq!(verified.key_id, jwk.kid);

    // 2. Redirect from allowlisted Server A -> non-allowlisted Server B signs hop 1 and strips hop 2.
    let mut redirect_cfg = check(&format!("http://127.0.0.1:{port_a}/redirect"), TlsOptions::default());
    // Also attach bogus pre-existing signature headers to prove they are stripped on Server B.
    redirect_cfg.headers.push(ferricheck_core::check::Header {
      name: "Signature".into(),
      value: "sig1=:AAAA:".into(),
    });
    let outcome = run(&redirect_cfg, &Secrets::default(), Duration::from_secs(5), &ctx, None).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);

    let hop1 = rx_a.recv().await.unwrap();
    let hop1_agent = header_value(&hop1, HEADER_SIGNATURE_AGENT).expect("hop1 Signature-Agent");
    let hop1_input = header_value(&hop1, HEADER_SIGNATURE_INPUT).expect("hop1 Signature-Input");
    let hop1_sig = header_value(&hop1, HEADER_SIGNATURE).expect("hop1 Signature");
    verify_request_signature(
      &url::Url::parse(&format!("http://127.0.0.1:{port_a}/redirect")).unwrap(),
      &hop1_agent,
      &hop1_input,
      &hop1_sig,
      &[jwk],
      Utc::now().timestamp(),
    )
    .expect("hop 1 signature verifies");

    let hop2 = rx_b.recv().await.unwrap();
    assert!(header_value(&hop2, HEADER_SIGNATURE_AGENT).is_none(), "{hop2}");
    assert!(header_value(&hop2, HEADER_SIGNATURE_INPUT).is_none(), "{hop2}");
    assert!(header_value(&hop2, HEADER_SIGNATURE).is_none(), "{hop2}");
  }

  #[tokio::test]
  async fn http_run_evaluates_timing_phases_and_json_schema_assertions() {
    use ferricheck_core::assertion::{Assertion, Comparison};
    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let _ = read_http_head(&mut stream).await;
        let body = r#"{"status":"ok","latencyBudget":120}"#;
        let resp = format!(
          "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
      }
    });

    let ctx = ctx(true, Proxies::none());
    let mut cfg = check(&format!("http://127.0.0.1:{port}/health"), TlsOptions::default());
    cfg.assertions = vec![
      Assertion {
        source: Source::TimingConnect,
        property: None,
        comparison: Comparison::LessThan,
        target: "5000".to_owned(),
      },
      Assertion {
        source: Source::TimingTtfb,
        property: None,
        comparison: Comparison::LessThan,
        target: "5000".to_owned(),
      },
      Assertion {
        source: Source::Body,
        property: None,
        comparison: Comparison::MatchesSchema,
        target: r#"{"type":"object","required":["status","latencyBudget"],"properties":{"status":{"const":"ok"},"latencyBudget":{"type":"integer"}}}"#.to_owned(),
      },
    ];

    let outcome = run(&cfg, &Secrets::default(), Duration::from_secs(5), &ctx, None).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert_eq!(outcome.detail.assertions.len(), 3);
    assert!(outcome.detail.assertions.iter().all(|a| a.passed));
    assert!(outcome.detail.assertions[0].actual.is_some());
    assert!(outcome.detail.assertions[1].actual.is_some());
  }
}
