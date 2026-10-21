//! SSL certificate checks: a TLS handshake that reads the certificate
//! whatever its state, then verifies it the way a browser would, so an
//! expired or mismatched certificate fails with its details still shown.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::Utc;
use ferricheck_core::detail::{FailureKind, TlsDetails, Verdict};
use ferricheck_core::protocol::{RunDetail, Timings};
use ferricheck_core::{Source, SslConfig};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::exec::http::{elapsed_ms, tls_details};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

#[derive(Default, Clone, Copy)]
struct Reached {
  dns: Option<u32>,
  connect: Option<u32>,
  tls: Option<u32>,
}

type Failure = (FailureKind, String);

/// Connects and completes a handshake, noting each phase's time in
/// `reached` so a timeout still reports how far it got. Returns the
/// certificate and whether it verifies for `name`.
async fn handshake(
  host: &str,
  port: u16,
  name: &str,
  ctx: &Context,
  started: Instant,
  reached: &Mutex<Reached>,
) -> Result<(TlsDetails, Result<(), String>), Failure> {
  let note = |update: &dyn Fn(&mut Reached)| {
    if let Ok(mut reached) = reached.lock() {
      update(&mut reached);
    }
  };
  let server_name = ServerName::try_from(name.to_owned())
    .map_err(|_| (FailureKind::Runner, format!("`{name}` is not a host name to verify")))?;
  let address = tokio::net::lookup_host((host, port))
    .await
    .map_err(|e| (FailureKind::Dns, format!("DNS lookup failed for {host}: {e}")))?
    .find(|addr| ctx.policy.allows(addr.ip()))
    .ok_or_else(|| {
      (
        FailureKind::Dns,
        format!("{host} resolves only to addresses this runner may not reach"),
      )
    })?;
  let dns = elapsed_ms(started);
  note(&|r| r.dns = Some(dns));
  let connect_start = Instant::now();
  let tcp = TcpStream::connect(address)
    .await
    .map_err(|e| (FailureKind::Connect, format!("could not connect to {address}: {e}")))?;
  let connect = elapsed_ms(connect_start);
  note(&|r| r.connect = Some(connect));
  let tls_start = Instant::now();
  let stream = TlsConnector::from(ctx.tls.trusting())
    .connect(server_name.clone(), tcp)
    .await
    .map_err(|e| (FailureKind::Tls, format!("the TLS handshake failed: {e}")))?;
  let tls = elapsed_ms(tls_start);
  note(&|r| r.tls = Some(tls));
  let (_, session) = stream.get_ref();
  let chain: Vec<_> = session
    .peer_certificates()
    .unwrap_or_default()
    .iter()
    .map(|cert| cert.clone().into_owned())
    .collect();
  let details = chain
    .first()
    .and_then(|leaf| tls_details(leaf, session.protocol_version(), session.negotiated_cipher_suite()))
    .ok_or_else(|| {
      (
        FailureKind::Tls,
        "the server presented no readable certificate".to_owned(),
      )
    })?;
  let trusted = ctx
    .tls
    .verify(&chain, &server_name)
    .map_err(|e| untrusted(&e, &details));
  Ok((details, trusted))
}

pub async fn run(config: &SslConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let host = secrets.render(&config.host);
  let name = config
    .server_name
    .as_deref()
    .map_or_else(|| host.clone(), |n| secrets.render(n));
  let started = Instant::now();
  let reached = Mutex::new(Reached::default());
  let probe = handshake(&host, config.port, &name, ctx, started, &reached);
  let result = tokio::time::timeout(timeout, probe).await;
  let total = elapsed_ms(started);
  let reached = reached.lock().map(|r| *r).unwrap_or_default();
  let timings = Timings {
    dns: reached.dns,
    connect: reached.connect,
    tls: reached.tls,
    first_byte: None,
    download: None,
    total,
  };
  let (details, trusted) = match result {
    Ok(Ok(found)) => found,
    Ok(Err((kind, message))) => return failed(total, timings, kind, secrets.redact(&message)),
    Err(_) => {
      return failed(
        total,
        timings,
        FailureKind::Timeout,
        format!("Timed out after {} ms", timeout.as_millis()),
      );
    },
  };
  let assertions = judge(config, &details, total);
  let error = match &trusted {
    Err(reason) => Some(format!("The certificate is not trusted for {name}: {reason}.")),
    Ok(()) => assertions.iter().find(|a| !a.passed).map(|a| {
      format!(
        "Expected {}, got {}",
        a.assertion,
        a.actual.as_deref().unwrap_or("nothing")
      )
    }),
  };
  let detail = RunDetail {
    assertions,
    timings: Some(timings),
    certificate: Some(details),
    ..RunDetail::default()
  };
  match error {
    Some(error) => Outcome::failed(total, secrets.redact(&error), detail),
    None => Outcome::passed(total, detail),
  }
}

fn judge(config: &SslConfig, details: &TlsDetails, total: u32) -> Vec<ferricheck_core::AssertionResult> {
  let days = (details.valid_to - Utc::now()).num_days();
  config
    .assertions
    .iter()
    .map(|assertion| {
      assertion.evaluate_with(|source, _| match source {
        Source::CertExpiryDays => Some(days.to_string()),
        Source::CertIssuer => Some(details.issuer.clone()),
        Source::CertSubject => Some(details.subject.clone()),
        Source::CertNames => Some(details.names.join("\n")),
        Source::TlsProtocol => Some(details.protocol.clone()),
        Source::ResponseTime => Some(total.to_string()),
        _ => None,
      })
    })
    .collect()
}

/// Why verification failed, as a sentence rather than rustls's wording.
fn untrusted(error: &rustls::Error, details: &TlsDetails) -> String {
  use rustls::CertificateError as C;
  match error {
    rustls::Error::InvalidCertificate(C::Expired | C::ExpiredContext { .. }) => {
      format!("it expired on {}", details.valid_to.format("%Y-%m-%d"))
    },
    rustls::Error::InvalidCertificate(C::NotValidYet | C::NotValidYetContext { .. }) => {
      format!("it is not valid until {}", details.valid_from.format("%Y-%m-%d"))
    },
    rustls::Error::InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. }) => {
      format!("it covers {} instead", details.names.join(", "))
    },
    rustls::Error::InvalidCertificate(C::UnknownIssuer) => "no trusted authority signed it".to_owned(),
    rustls::Error::InvalidCertificate(C::Revoked) => "it has been revoked".to_owned(),
    other => other.to_string(),
  }
}

fn failed(total: u32, timings: Timings, kind: FailureKind, message: String) -> Outcome {
  let detail = RunDetail {
    timings: Some(timings),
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
    ..RunDetail::default()
  };
  Outcome::failed(total, message, detail)
}
