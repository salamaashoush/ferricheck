//! HTTP checks, driven one phase at a time so each can be timed: DNS
//! lookup, TCP connect, TLS handshake (which also yields the certificate's
//! expiry), time to first byte, and the body.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ferricheck_core::HttpConfig;
use ferricheck_core::assertion::Observed;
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

struct Exchange {
  status: u16,
  headers: Vec<(String, String)>,
  body: Bytes,
  timings: Timings,
  cert_expires_at: Option<DateTime<Utc>>,
  location: Option<String>,
}

pub async fn run(config: &HttpConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let started = Instant::now();
  let result = tokio::time::timeout(timeout, follow(config, secrets, ctx)).await;
  let elapsed = elapsed_ms(started);
  let exchange = match result {
    Ok(Ok(exchange)) => exchange,
    Ok(Err(error)) => return Outcome::failed(elapsed, secrets.redact(&format!("{error:#}")), RunDetail::default()),
    Err(_) => {
      return Outcome::failed(
        elapsed,
        format!("Timed out after {} ms", timeout.as_millis()),
        RunDetail::default(),
      );
    },
  };

  let body_text = String::from_utf8_lossy(&exchange.body);
  let cert_days = exchange.cert_expires_at.map(|at| (at - Utc::now()).num_days());
  let observed = Observed {
    status: exchange.status,
    elapsed_ms: u64::from(exchange.timings.total),
    headers: &exchange.headers,
    body: &body_text,
    cert_expiry_days: cert_days,
  };
  let assertions: Vec<_> = config.assertions.iter().map(|a| a.evaluate(&observed)).collect();
  let failed = assertions.iter().find(|a| !a.passed);
  let error = failed.map(|a| {
    let target = if a.assertion.target.is_empty() {
      String::new()
    } else {
      format!(" {}", a.assertion.target)
    };
    let property = a
      .assertion
      .property
      .as_deref()
      .map(|p| format!(" {p}"))
      .unwrap_or_default();
    secrets.redact(&format!(
      "Assertion failed: {:?}{property} {:?}{target} (got {})",
      a.assertion.source,
      a.assertion.comparison,
      a.actual
        .as_deref()
        .map_or_else(|| "nothing".to_owned(), |v| truncate(v, 200).to_owned()),
    ))
  });
  let preview = secrets.redact(truncate(&body_text, PREVIEW));
  let detail = RunDetail {
    assertions,
    timings: Some(exchange.timings.clone()),
    response: Some(ResponseSummary {
      status: exchange.status,
      headers: exchange
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), secrets.redact(v)))
        .collect(),
      body_preview: preview,
      body_bytes: exchange.body.len() as u64,
      cert_expires_at: exchange.cert_expires_at,
    }),
    ..RunDetail::default()
  };
  let total = exchange.timings.total;
  match error {
    Some(error) => Outcome::failed(total, error, detail),
    None => Outcome::passed(total, detail),
  }
}

async fn follow(config: &HttpConfig, secrets: &Secrets, ctx: &Context) -> anyhow::Result<Exchange> {
  let mut url = url::Url::parse(&secrets.render(&config.url)).context("invalid URL")?;
  let mut method: Method = config.method.parse().context("invalid method")?;
  let mut body = config.body.as_deref().map(|b| secrets.render(b));
  let headers: Vec<(String, String)> = config
    .headers
    .iter()
    .map(|h| (h.name.clone(), secrets.render(&h.value)))
    .collect();
  let mut total = Timings::default();
  for _ in 0..=MAX_REDIRECTS {
    let exchange = once(&url, &method, &headers, body.as_deref(), config.verify_tls, ctx).await?;
    // Every hop costs the user, so timings accumulate across redirects.
    add(&mut total, &exchange.timings);
    let redirect = config.follow_redirects && (300..400).contains(&exchange.status) && exchange.location.is_some();
    if !redirect {
      return Ok(Exchange {
        timings: total,
        ..exchange
      });
    }
    let location = exchange.location.as_deref().unwrap_or_default();
    url = url
      .join(location)
      .with_context(|| format!("invalid redirect to `{location}`"))?;
    if matches!(exchange.status, 301..=303) && method != Method::HEAD {
      method = Method::GET;
      body = None;
    }
  }
  bail!("more than {MAX_REDIRECTS} redirects")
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
  total.total += hop.total;
}

async fn once(
  url: &url::Url,
  method: &Method,
  headers: &[(String, String)],
  body: Option<&str>,
  verify_tls: bool,
  ctx: &Context,
) -> anyhow::Result<Exchange> {
  let started = Instant::now();
  let https = match url.scheme() {
    "https" => true,
    "http" => false,
    other => bail!("unsupported scheme `{other}`"),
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
  let dns = elapsed_ms(started);
  let address = addresses
    .iter()
    .find(|addr| ctx.policy.allows(addr.ip()))
    .copied()
    .ok_or_else(|| anyhow!("{host} resolves only to addresses this runner may not reach"))?;

  let connect_start = Instant::now();
  let tcp = TcpStream::connect(address)
    .await
    .with_context(|| format!("could not connect to {address}"))?;
  tcp.set_nodelay(true)?;
  let connect = elapsed_ms(connect_start);

  let (stream, tls, cert_expires_at, h2): (Box<dyn Stream>, Option<u32>, Option<DateTime<Utc>>, bool) = if https {
    let tls_start = Instant::now();
    let name = ServerName::try_from(host.clone()).context("invalid TLS server name")?;
    let connector = TlsConnector::from(ctx.tls.get(verify_tls));
    let stream = connector.connect(name, tcp).await.context("TLS handshake failed")?;
    let tls = elapsed_ms(tls_start);
    let (_, session) = stream.get_ref();
    let expiry = session
      .peer_certificates()
      .and_then(|chain| chain.first())
      .and_then(|cert| not_after(cert.as_ref()));
    let h2 = session.alpn_protocol() == Some(b"h2");
    (Box::new(stream), Some(tls), expiry, h2)
  } else {
    (Box::new(tcp), None, None, false)
  };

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
  let first_byte = elapsed_ms(sent);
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
        bail!("the response body is larger than {} MiB", MAX_BODY / 1024 / 1024)
      },
      Err(error) => return Err(anyhow!(error).context("reading the response body")),
    }
  };
  Ok(Exchange {
    status,
    headers: response_headers,
    body,
    timings: Timings {
      dns: Some(dns),
      connect: Some(connect),
      tls,
      first_byte: Some(first_byte),
      total: elapsed_ms(started),
    },
    cert_expires_at,
    location,
  })
}

/// Built once per runner: one that verifies certificates against the
/// webpki roots, one for checks that opted out of verification.
#[derive(Clone)]
pub struct TlsConfigs {
  verifying: Arc<rustls::ClientConfig>,
  trusting: Arc<rustls::ClientConfig>,
}

impl TlsConfigs {
  pub fn new() -> anyhow::Result<Self> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = rustls::RootCertStore {
      roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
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
    })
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
