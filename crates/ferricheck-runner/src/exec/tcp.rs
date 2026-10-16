use std::time::{Duration, Instant};

use ferricheck_core::TcpConfig;
use ferricheck_core::protocol::{RunDetail, Timings};
use tokio::net::TcpStream;

use crate::exec::http::elapsed_ms;
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

pub async fn run(config: &TcpConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let host = secrets.render(&config.host);
  let started = Instant::now();
  let probe = async {
    let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), config.port))
      .await
      .map_err(|e| format!("DNS lookup failed for {host}: {e}"))?
      .collect();
    let dns = elapsed_ms(started);
    let address = addresses
      .into_iter()
      .find(|addr| ctx.policy.allows(addr.ip()))
      .ok_or_else(|| format!("{host} resolves only to addresses this runner may not reach"))?;
    let connect_start = Instant::now();
    TcpStream::connect(address)
      .await
      .map_err(|e| format!("could not connect to {address}: {e}"))?;
    Ok::<_, String>((dns, elapsed_ms(connect_start)))
  };
  match tokio::time::timeout(timeout, probe).await {
    Ok(Ok((dns, connect))) => {
      let total = elapsed_ms(started);
      let timings = Timings {
        dns: Some(dns),
        connect: Some(connect),
        tls: None,
        first_byte: None,
        total,
      };
      Outcome::passed(
        total,
        RunDetail {
          timings: Some(timings),
          ..RunDetail::default()
        },
      )
    },
    Ok(Err(error)) => Outcome::failed(elapsed_ms(started), secrets.redact(&error), RunDetail::default()),
    Err(_) => Outcome::failed(
      elapsed_ms(started),
      format!("Timed out after {} ms", timeout.as_millis()),
      RunDetail::default(),
    ),
  }
}
