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
use ferricheck_core::HttpConfig;
use ferricheck_core::assertion::{Observed, Source};
use ferricheck_core::detail::{FailureKind, HttpExchange, HttpHop, HttpRequest, TlsDetails, Verdict};
use ferricheck_core::protocol::{ResponseSummary, RunDetail, Timings};
use http::{HeaderName, HeaderValue, Method, Request, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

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
}

pub async fn run(config: &HttpConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  run_raw(config, secrets, timeout, ctx).await.0
}

/// As `run`, also returning the response it judged, when one came back.
pub async fn run_raw(
  config: &HttpConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
) -> (Outcome, Option<Response>) {
  let started = Instant::now();
  let request = request_record(config, secrets);
  let mut followed = Followed {
    hops: Vec::new(),
    last: None,
    tls: None,
    failure: None,
  };
  let finished = tokio::time::timeout(timeout, follow(config, secrets, ctx, &mut followed)).await;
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
          .map(|phase| format!(", {phase}"))
          .unwrap_or_default()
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
  let observed = Observed {
    status: last.status,
    elapsed_ms: u64::from(last.timings.total),
    headers: &last.headers,
    body: &body_text,
    cert_expiry_days: cert_days,
  };
  let assertions: Vec<_> = config.assertions.iter().map(|a| a.evaluate(&observed)).collect();
  let verdict = assertions
    .iter()
    .find(|a| !a.passed)
    .map(|failed| assertion_verdict(failed, secrets));

  let preview = secrets.redact(truncate(&body_text, PREVIEW));
  let total = last.timings.total;
  let error = assertions.iter().find(|a| !a.passed).map(|a| {
    let got = a
      .actual
      .as_deref()
      .map_or_else(|| "nothing".to_owned(), |v| truncate(v, 200).to_owned());
    secrets.redact(&format!("Expected {}, got {got}", a.assertion))
  });
  let detail = RunDetail {
    assertions,
    timings: Some(last.timings.clone()),
    response: Some(ResponseSummary {
      status: last.status,
      headers: last
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), secrets.redact(v)))
        .collect(),
      body_preview: preview,
      body_bytes: last.body.len() as u64,
      cert_expires_at: last.cert_expires_at,
    }),
    verdict,
    exchange: Some(exchange),
    ..RunDetail::default()
  };
  let response = Response {
    status: last.status,
    headers: last.headers,
    body: last.body,
    elapsed_ms: total,
  };
  let outcome = match error {
    Some(error) => Outcome::failed(total, error, detail),
    None => Outcome::passed(total, detail),
  };
  (outcome, Some(response))
}

/// A run that never got a response: the hops it made, and why it stopped.
fn failed_exchange(
  failure: Option<(FailureKind, String)>,
  exchange: HttpExchange,
  elapsed: u32,
  secrets: &Secrets,
) -> Outcome {
  let (kind, message) = failure.unwrap_or((FailureKind::Runner, "the request did not complete".to_owned()));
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
    .map_or_else(|| "nothing".to_owned(), |v| truncate(v, 200).to_owned());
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

/// The request as the check sent it, secrets replaced by their names.
fn request_record(config: &HttpConfig, secrets: &Secrets) -> HttpRequest {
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
  HttpRequest {
    method: config.method.clone(),
    url: secrets.redact(&secrets.render(&config.url)),
    headers,
    body: config
      .body
      .as_deref()
      .map(|b| secrets.redact(truncate(&secrets.render(b), PREVIEW))),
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

async fn follow(config: &HttpConfig, secrets: &Secrets, ctx: &Context, out: &mut Followed) {
  let mut url = match url::Url::parse(&secrets.render(&config.url)) {
    Ok(url) => url,
    Err(error) => {
      out.failure = Some((FailureKind::Runner, format!("invalid URL: {error}")));
      return;
    },
  };
  let Ok(mut method) = config.method.parse::<Method>() else {
    out.failure = Some((FailureKind::Runner, format!("invalid method `{}`", config.method)));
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
    let result = once(
      &url,
      &method,
      &headers,
      body.as_deref(),
      config.verify_tls,
      ctx,
      &mut progress,
    )
    .await;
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
          secrets.redact(&format!("invalid redirect to `{location}`: {error}")),
        ));
        return;
      },
    };
    if matches!(exchange.status, 301..=303) && method != Method::HEAD {
      method = Method::GET;
      body = None;
    }
  }
  out.failure = Some((FailureKind::HttpStatus, format!("more than {MAX_REDIRECTS} redirects")));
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
  verify_tls: bool,
  ctx: &Context,
  progress: &mut Progress,
) -> anyhow::Result<Exchange> {
  let started = Instant::now();
  progress.phase = "dns";
  let https = match url.scheme() {
    "https" => true,
    "http" => false,
    other => anyhow::bail!("unsupported scheme `{other}`"),
  };
  let host = url
    .host_str()
    .ok_or_else(|| anyhow!("URL has no host"))?
    .trim_matches(['[', ']'])
    .to_owned();
  let port = url.port_or_known_default().unwrap_or(if https { 443 } else { 80 });

  let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
    .await
    .with_context(|| format!("DNS lookup failed for {host}"))?
    .collect();
  progress.dns = Some(elapsed_ms(started));
  let address = addresses
    .iter()
    .find(|addr| ctx.policy.allows(addr.ip()))
    .copied()
    .ok_or_else(|| anyhow!("{host} resolves only to addresses this runner may not reach"))?;
  progress.remote = Some(address);

  progress.phase = "connect";
  let connect_start = Instant::now();
  let tcp = TcpStream::connect(address)
    .await
    .with_context(|| format!("could not connect to {address}"))?;
  tcp.set_nodelay(true)?;
  progress.connect = Some(elapsed_ms(connect_start));

  let (stream, cert_expires_at, h2): (Box<dyn Stream>, Option<DateTime<Utc>>, bool) = if https {
    progress.phase = "tls";
    let tls_start = Instant::now();
    let name = ServerName::try_from(host.clone()).context("invalid TLS server name")?;
    let connector = TlsConnector::from(ctx.tls.get(verify_tls));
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
  let uri: Uri = if h2 {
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
  for (name, value) in headers {
    request = request.header(HeaderName::from_bytes(name.as_bytes())?, HeaderValue::from_str(value)?);
  }
  let request = request.body(Full::new(Bytes::from(body.unwrap_or_default().to_owned())))?;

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
  let names = cert
    .subject_alternative_name()
    .ok()
    .flatten()
    .map(|ext| {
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
    })
    .unwrap_or_default();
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

/// Built once per runner: one that verifies certificates against the
/// webpki roots, one for checks that opted out of verification.
#[derive(Clone)]
pub struct TlsConfigs {
  verifying: Arc<rustls::ClientConfig>,
  trusting: Arc<rustls::ClientConfig>,
  verifier: Arc<rustls::client::WebPkiServerVerifier>,
}

impl TlsConfigs {
  pub fn new() -> anyhow::Result<Self> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = rustls::RootCertStore {
      roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let verifier =
      rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone()).build()?;
    let mut verifying = rustls::ClientConfig::builder_with_provider(provider.clone())
      .with_safe_default_protocol_versions()?
      .with_root_certificates(roots)
      .with_no_client_auth();
    let mut trusting = rustls::ClientConfig::builder_with_provider(provider.clone())
      .with_safe_default_protocol_versions()?
      .dangerous()
      .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
      .with_no_client_auth();
    for config in [&mut verifying, &mut trusting] {
      config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    }
    Ok(Self {
      verifying: Arc::new(verifying),
      trusting: Arc::new(trusting),
      verifier,
    })
  }

  /// Completes any handshake, for reading a certificate that may not verify.
  pub(crate) fn trusting(&self) -> Arc<rustls::ClientConfig> {
    self.trusting.clone()
  }

  /// Checks a presented chain against the webpki roots and `name`, as a
  /// browser would.
  pub(crate) fn verify(
    &self,
    chain: &[rustls::pki_types::CertificateDer<'static>],
    name: &ServerName<'_>,
  ) -> Result<(), rustls::Error> {
    use rustls::client::danger::ServerCertVerifier as _;
    let (end_entity, intermediates) = chain.split_first().ok_or(rustls::Error::NoCertificatesPresented)?;
    self
      .verifier
      .verify_server_cert(end_entity, intermediates, name, &[], rustls::pki_types::UnixTime::now())
      .map(|_| ())
  }

  fn get(&self, verify: bool) -> Arc<rustls::ClientConfig> {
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
    _end_entity: &rustls::pki_types::CertificateDer<'_>,
    _intermediates: &[rustls::pki_types::CertificateDer<'_>],
    _server_name: &ServerName<'_>,
    _ocsp_response: &[u8],
    _now: rustls::pki_types::UnixTime,
  ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
    Ok(rustls::client::danger::ServerCertVerified::assertion())
  }

  fn verify_tls12_signature(
    &self,
    message: &[u8],
    cert: &rustls::pki_types::CertificateDer<'_>,
    dss: &rustls::DigitallySignedStruct,
  ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
  }

  fn verify_tls13_signature(
    &self,
    message: &[u8],
    cert: &rustls::pki_types::CertificateDer<'_>,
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

fn truncate(text: &str, max: usize) -> &str {
  if text.len() <= max {
    return text;
  }
  let mut end = max;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  &text[..end]
}
