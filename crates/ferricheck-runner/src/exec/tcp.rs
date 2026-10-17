use std::sync::Mutex;
use std::time::{Duration, Instant};

use ferricheck_core::TcpConfig;
use ferricheck_core::detail::{FailureKind, Verdict};
use ferricheck_core::protocol::{RunDetail, Timings};
use tokio::net::TcpStream;

use crate::exec::http::elapsed_ms;
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

/// How far the probe got, kept when it fails or runs out of time.
#[derive(Default, Clone, Copy)]
struct Reached {
  dns: Option<u32>,
  connect: Option<u32>,
}

pub async fn run(config: &TcpConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let host = secrets.render(&config.host);
  let started = Instant::now();
  let reached = Mutex::new(Reached::default());
  let note = |update: &dyn Fn(&mut Reached)| {
    if let Ok(mut reached) = reached.lock() {
      update(&mut reached);
    }
  };
  let probe = async {
    let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), config.port))
      .await
      .map_err(|e| (FailureKind::Dns, format!("DNS lookup failed for {host}: {e}")))?
      .collect();
    let dns = elapsed_ms(started);
    note(&|r| r.dns = Some(dns));
    let address = addresses
      .into_iter()
      .find(|addr| ctx.policy.allows(addr.ip()))
      .ok_or_else(|| {
        (
          FailureKind::Dns,
          format!("{host} resolves only to addresses this runner may not reach"),
        )
      })?;
    let connect_start = Instant::now();
    TcpStream::connect(address)
      .await
      .map_err(|e| (FailureKind::Connect, format!("could not connect to {address}: {e}")))?;
    let connect = elapsed_ms(connect_start);
    note(&|r| r.connect = Some(connect));
    Ok::<_, (FailureKind, String)>(())
  };
  let result = tokio::time::timeout(timeout, probe).await;
  let total = elapsed_ms(started);
  let reached = reached.lock().map(|r| *r).unwrap_or_default();
  let timings = Timings {
    dns: reached.dns,
    connect: reached.connect,
    tls: None,
    first_byte: None,
    download: None,
    total,
  };
  let failure = match result {
    Ok(Ok(())) => None,
    Ok(Err((kind, message))) => Some((kind, secrets.redact(&message))),
    Err(_) => Some((
      FailureKind::Timeout,
      format!(
        "Timed out after {} ms while {}",
        timeout.as_millis(),
        if reached.dns.is_some() {
          "connecting"
        } else {
          "resolving the host"
        }
      ),
    )),
  };
  match failure {
    None => Outcome::passed(
      total,
      RunDetail {
        timings: Some(timings),
        ..RunDetail::default()
      },
    ),
    Some((kind, message)) => Outcome::failed(
      total,
      message.clone(),
      RunDetail {
        timings: Some(timings),
        verdict: Some(Verdict {
          kind,
          summary: message,
          step_id: None,
          action_id: None,
          request_id: None,
          expected: None,
          received: None,
          line: None,
          observed: None,
        }),
        ..RunDetail::default()
      },
    ),
  }
}
