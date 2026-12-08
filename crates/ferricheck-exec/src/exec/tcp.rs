//! TCP checks: open a connection, write the payload if there is one, and
//! read the answer when an assertion needs it. A port check with neither
//! passes once the connection opens.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ferricheck_core::detail::{FailureKind, TcpExchange, Verdict};
use ferricheck_core::protocol::{RunDetail, Timings};
use ferricheck_core::{AssertionResult, Source, TcpConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::exec::http::elapsed_ms;
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

/// The most of a response kept and judged.
const MAX_RESPONSE: usize = 64 * 1024;
/// The most of a response shown on the run page.
const PREVIEW_CHARS: usize = 4 * 1024;
/// Once a response has started, this long without another byte ends it:
/// most servers answer and then wait for the next command rather than close.
const QUIET: Duration = Duration::from_millis(250);

/// How far the probe got, kept when it fails or runs out of time.
#[derive(Default, Clone, Copy)]
struct Reached {
  dns: Option<u32>,
  connect: Option<u32>,
}

type Failure = (FailureKind, String);

/// Resolves the host to an address this runner may reach and connects.
async fn connect(
  host: &str,
  port: u16,
  ctx: &Context,
  started: Instant,
  reached: &Mutex<Reached>,
) -> Result<(TcpStream, SocketAddr), Failure> {
  let note = |update: &dyn Fn(&mut Reached)| {
    if let Ok(mut reached) = reached.lock() {
      update(&mut reached);
    }
  };
  // Through the job's tunnel the name is resolved on the far side, so the
  // connection is a `CONNECT` to the job's proxy.
  if ctx.egress.is_some() {
    let dialed = crate::exec::net::dial(ctx, true, host, port, &mut |event| {
      if let crate::exec::net::Event::Connected(ms) = event {
        note(&|r| r.connect = Some(ms));
      }
    })
    .await?;
    let address = dialed
      .stream
      .peer_addr()
      .map_err(|e| (FailureKind::Connect, format!("The tunnel's connection dropped: {e}")))?;
    return Ok((dialed.stream, address));
  }
  let addresses: Vec<_> = tokio::net::lookup_host((host, port))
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
  let stream = TcpStream::connect(address)
    .await
    .map_err(|e| (FailureKind::Connect, format!("Could not connect to {address}: {e}")))?;
  let connect = elapsed_ms(connect_start);
  note(&|r| r.connect = Some(connect));
  Ok((stream, address))
}

/// What came back before the server closed, went quiet, or time ran out.
struct Response {
  bytes: Vec<u8>,
  closed: bool,
  /// Since the payload was written.
  first_byte: Option<u32>,
  /// Since the check started.
  last_byte: Option<u32>,
}

async fn read_response(
  stream: &mut TcpStream,
  started: Instant,
  deadline: tokio::time::Instant,
) -> Result<Response, Failure> {
  let sent_at = Instant::now();
  let mut response = Response {
    bytes: Vec::new(),
    closed: false,
    first_byte: None,
    last_byte: None,
  };
  let mut buf = [0_u8; 8192];
  while response.bytes.len() < MAX_RESPONSE {
    let until = if response.bytes.is_empty() {
      deadline
    } else {
      deadline.min(tokio::time::Instant::now() + QUIET)
    };
    match tokio::time::timeout_at(until, stream.read(&mut buf)).await {
      Err(_) => break,
      Ok(Ok(0)) => {
        response.closed = true;
        break;
      },
      Ok(Ok(n)) => {
        response.first_byte.get_or_insert_with(|| elapsed_ms(sent_at));
        let room = MAX_RESPONSE - response.bytes.len();
        response.bytes.extend_from_slice(&buf[..n.min(room)]);
        response.last_byte = Some(elapsed_ms(started));
      },
      Ok(Err(e)) if response.bytes.is_empty() => {
        return Err((
          FailureKind::Connect,
          format!("The connection failed while waiting for a response: {e}"),
        ));
      },
      // A reset after the answer arrived ends the answer, as a close would.
      Ok(Err(_)) => {
        response.closed = true;
        break;
      },
    }
  }
  Ok(response)
}

pub async fn run(config: &TcpConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let host = secrets.render(&config.host);
  let payload = match config.payload(|name| {
    secrets
      .vars()
      .iter()
      .find(|var| var.name == name)
      .map(|var| var.value.clone())
  }) {
    Ok(payload) => payload,
    Err(message) => return Outcome::error(0, format!("the payload cannot be sent: {message}")),
  };
  let started = Instant::now();
  let deadline = tokio::time::Instant::now() + timeout;
  let reached = Mutex::new(Reached::default());
  let connected = tokio::time::timeout_at(deadline, connect(&host, config.port, ctx, started, &reached)).await;
  let reached_now = || reached.lock().map_or_default(|r| *r);
  let timings = |total: u32, first_byte: Option<u32>| {
    let reached = reached_now();
    Timings {
      dns: reached.dns,
      connect: reached.connect,
      tls: None,
      first_byte,
      download: None,
      total,
    }
  };
  let (mut stream, address) = match connected {
    Ok(Ok(found)) => found,
    Ok(Err((kind, message))) => {
      let total = elapsed_ms(started);
      return failed(total, timings(total, None), kind, secrets.redact(&message));
    },
    Err(_) => {
      let total = elapsed_ms(started);
      let phase = if reached_now().dns.is_some() {
        "connecting"
      } else {
        "resolving the host"
      };
      let message = format!("Timed out after {} ms while {phase}", timeout.as_millis());
      return failed(total, timings(total, None), FailureKind::Timeout, message);
    },
  };

  let response = match converse(&mut stream, &payload, config.reads_response(), started, deadline).await {
    Ok(response) => response,
    Err((kind, message)) => {
      let total = elapsed_ms(started);
      return failed(total, timings(total, None), kind, secrets.redact(&message));
    },
  };
  let total = response
    .as_ref()
    .and_then(|r| r.last_byte)
    .unwrap_or_else(|| elapsed_ms(started));
  let bytes = response.as_ref().map_or(&[][..], |r| r.bytes.as_slice());
  let assertions = judge(config, bytes, reached_now().connect, total, secrets);
  let error = assertions.iter().find(|a| !a.passed).map(|a| {
    let got = match a.actual.as_deref() {
      Some("") | None => "nothing".to_owned(),
      Some(value) => printable(value, 200),
    };
    format!("Expected {}, got {got}", a.assertion)
  });
  let text = secrets.redact(&String::from_utf8_lossy(bytes));
  let detail = RunDetail {
    assertions,
    timings: Some(timings(total, response.as_ref().and_then(|r| r.first_byte))),
    tcp: Some(TcpExchange {
      address: address.to_string(),
      sent_bytes: u32::try_from(payload.len()).unwrap_or(u32::MAX),
      read: response.is_some(),
      received: printable(&text, PREVIEW_CHARS),
      received_bytes: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
      closed: response.as_ref().is_some_and(|r| r.closed),
    }),
    ..RunDetail::default()
  };
  match error {
    Some(error) => Outcome::failed(total, secrets.redact(&error), detail),
    None => Outcome::passed(total, detail),
  }
}

/// Writes the payload, then reads the response when `read` asks for it.
async fn converse(
  stream: &mut TcpStream,
  payload: &[u8],
  read: bool,
  started: Instant,
  deadline: tokio::time::Instant,
) -> Result<Option<Response>, Failure> {
  if !payload.is_empty() {
    match tokio::time::timeout_at(deadline, stream.write_all(payload)).await {
      Ok(Ok(())) => {},
      Ok(Err(e)) => return Err((FailureKind::Connect, format!("Could not send the payload: {e}"))),
      Err(_) => return Err((FailureKind::Timeout, "Timed out while sending the payload".to_owned())),
    }
  }
  if !read {
    return Ok(None);
  }
  read_response(stream, started, deadline).await.map(Some)
}

fn hex(bytes: &[u8]) -> String {
  bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
    let _ = write!(out, "{b:02x}");
    out
  })
}

/// Judges the assertions on the raw response, then reports what each saw
/// with the job's secrets taken out, in hex too.
fn judge(
  config: &TcpConfig,
  bytes: &[u8],
  connect: Option<u32>,
  total: u32,
  secrets: &Secrets,
) -> Vec<AssertionResult> {
  let text = String::from_utf8_lossy(bytes);
  let redacted = secrets.redact(&text);
  secrets
    .render_assertions(&config.assertions)
    .iter()
    .map(|assertion| {
      let mut result = assertion.evaluate_with(|source, _| match source {
        Source::Response => Some(text.clone().into_owned()),
        Source::ResponseBytes => Some(hex(bytes)),
        Source::ConnectTime => connect.map(|ms| ms.to_string()),
        Source::ResponseTime => Some(total.to_string()),
        _ => None,
      });
      result.actual = match assertion.source {
        Source::Response => Some(redacted.clone()),
        Source::ResponseBytes if redacted != text => Some(hex(redacted.as_bytes())),
        _ => result.actual,
      };
      secrets.reported(result)
    })
    .collect()
}

/// `text` with control characters written as escapes, cut at `max` characters.
fn printable(text: &str, max: usize) -> String {
  let mut out = String::new();
  for (index, c) in text.chars().enumerate() {
    if index == max {
      out.push('…');
      break;
    }
    match c {
      '\r' => out.push_str("\\r"),
      '\n' => out.push_str("\\n"),
      '\t' => out.push_str("\\t"),
      c if c.is_control() => {
        let _ = write!(out, "\\x{:02x}", u32::from(c));
      },
      c => out.push(c),
    }
  }
  out
}

fn failed(total: u32, timings: Timings, kind: FailureKind, message: String) -> Outcome {
  Outcome::failed(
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
  )
}

#[cfg(test)]
mod tests {
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::{Assertion, Comparison, RunStatus};
  use tokio::net::TcpListener;

  use super::*;
  use crate::exec::{Policy, http};

  fn ctx(allow_private: bool) -> Context {
    Context {
      policy: Policy { allow_private },
      tls: http::TlsConfigs::new(&[]).unwrap(),
      proxies: std::sync::Arc::new(crate::exec::net::Proxies::none()),
      ferridriver: "ferridriver".into(),
      wlandr: "wlandr".into(),
      work_dir: std::env::temp_dir(),
      egress: None,
      sandbox: None,
      session_switches: std::sync::Arc::default(),
      worker_pool: None,
      process_tracker: None,
      file_opener: std::sync::Arc::new(crate::hooks::StdFileOpener),
      bot_auth: None,
    }
  }

  /// A server that answers `+PONG` to `PING` and stays open, as Redis does.
  async fn pong_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut buf = [0_u8; 64];
      let n = socket.read(&mut buf).await.unwrap();
      if &buf[..n] == b"AUTH hunter22\r\nPING\r\n" {
        socket.write_all(b"+OK hunter22\r\n+PONG\r\n").await.unwrap();
      }
      tokio::time::sleep(Duration::from_secs(5)).await;
    });
    port
  }

  fn assertion(source: Source, comparison: Comparison, target: &str) -> Assertion {
    Assertion {
      source,
      property: None,
      comparison,
      target: target.to_owned(),
    }
  }

  fn secrets() -> Secrets {
    Secrets::new(vec![EnvVar {
      name: "PASS".into(),
      value: "hunter22".into(),
      secret: true,
    }])
  }

  #[tokio::test]
  async fn sends_the_payload_and_judges_the_answer() {
    let config = TcpConfig {
      host: "127.0.0.1".into(),
      port: pong_server().await,
      send: Some("AUTH {{PASS}}\\r\\nPING\\r\\n".into()),
      assertions: vec![
        assertion(Source::Response, Comparison::Contains, "+PONG"),
        assertion(Source::ResponseBytes, Comparison::Contains, "2b504f4e470d0a"),
        assertion(Source::ConnectTime, Comparison::LessThan, "1000"),
      ],
    };
    let outcome = run(&config, &secrets(), Duration::from_secs(3), &ctx(true)).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert!(
      outcome.duration_ms < 2000,
      "a server that goes quiet ends the read: {} ms",
      outcome.duration_ms
    );
    let exchange = outcome.detail.tcp.unwrap();
    assert_eq!(exchange.sent_bytes, 21);
    assert_eq!(exchange.received, "+OK <secret>PASS</secret>\\r\\n+PONG\\r\\n");
    assert!(!exchange.closed);
    let actual = outcome.detail.assertions[1].actual.as_deref().unwrap();
    assert!(
      !actual.contains("68756e7465723232"),
      "the secret's hex is not reported: {actual}"
    );
  }

  #[tokio::test]
  async fn a_wrong_answer_fails_with_what_came_back() {
    let config = TcpConfig {
      host: "127.0.0.1".into(),
      port: pong_server().await,
      send: Some("AUTH {{PASS}}\\r\\nPING\\r\\n".into()),
      assertions: vec![assertion(Source::Response, Comparison::Contains, "-ERR")],
    };
    let outcome = run(&config, &secrets(), Duration::from_secs(3), &ctx(true)).await;
    assert_eq!(outcome.status, RunStatus::Failed);
    assert_eq!(
      outcome.error.as_deref(),
      Some("Expected response contains -ERR, got +OK <secret>PASS</secret>\\r\\n+PONG\\r\\n")
    );
  }

  #[tokio::test]
  async fn refuses_private_addresses_unless_allowed() {
    let config = TcpConfig {
      host: "127.0.0.1".into(),
      port: pong_server().await,
      send: None,
      assertions: Vec::new(),
    };
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(3), &ctx(false)).await;
    assert_eq!(outcome.status, RunStatus::Failed);
    assert_eq!(
      outcome.error.as_deref(),
      Some("127.0.0.1 resolves only to addresses this runner may not reach")
    );
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(3), &ctx(true)).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert!(!outcome.detail.tcp.unwrap().read, "nothing asks for the response");
  }
}
