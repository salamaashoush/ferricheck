//! The program inside a job's sandbox.
//!
//! `bridge` is the container's main process. The container has no network,
//! only loopback, so the bridge listens there where the job's egress proxy
//! is expected and carries each connection to the runner over its standard
//! input and output; the runner hands every one to the proxy, which decides
//! where it may go. The runner can also ask the bridge for a connection to a
//! port on the container's loopback, which is how it reaches a session's
//! browser. The bridge ends, and the container with it, when the runner
//! goes or the job's deadline passes. In a Kubernetes pod, which has a
//! network interface, the pipe is instead the one TCP connection on
//! `--accept` that opens with the job's token.
//!
//! `exec` starts a program with the environment it reads on standard input,
//! so no value of the job's appears on a command line, where any user of
//! the machine can read it, or in the container runtime's own environment.

use std::ffi::OsString;
use std::io::Read as _;
use std::net::SocketAddr;
use std::os::unix::process::CommandExt as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use ferricheck_core::mux::{Control, Handlers, Pipe, Streams, drive, piped, pump};
use ferricheck_core::sandbox::{EGRESS_HOST, READY, TOKEN_ENV, decode_env};
use ferricheck_core::tunnel::{OPEN_TIMEOUT, Opened, Refusal, answer, connect, literal, refuse_open};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Connections carried at once, both ways.
const STREAMS: usize = 512;
/// How long a connection on `--accept` has to present the token.
const HANDSHAKE: Duration = Duration::from_secs(10);

#[derive(Parser)]
#[command(name = "ferricheck-sandbox", version)]
struct Cli {
  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Carry the job's connections to the runner until it goes.
  Bridge {
    /// Where the job expects its egress proxy, on loopback.
    #[arg(long)]
    listen: SocketAddr,
    /// Seconds after which the container ends, whatever still runs.
    #[arg(long)]
    deadline: Option<u64>,
    /// Take the runner's pipe from the first connection here that opens
    /// with the token in `FERRICHECK_SANDBOX_TOKEN`, not from standard input
    /// and output.
    #[arg(long)]
    accept: Option<SocketAddr>,
  },
  /// Run a program with the environment read from standard input.
  Exec {
    /// The directory to run it in, for runtimes whose exec cannot set one.
    #[arg(long)]
    dir: Option<std::path::PathBuf>,
    program: OsString,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<OsString>,
  },
}

fn main() -> ExitCode {
  match Cli::parse().command {
    Command::Exec { dir, program, args } => exec(dir.as_deref(), &program, &args),
    Command::Bridge {
      listen,
      deadline,
      accept,
    } => {
      let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
          eprintln!("ferricheck-sandbox: {error}");
          return ExitCode::FAILURE;
        },
      };
      match runtime.block_on(bridge(listen, deadline.map(Duration::from_secs), accept)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
          eprintln!("ferricheck-sandbox: {error:#}");
          ExitCode::FAILURE
        },
      }
    },
  }
}

/// Replaces this process with `program`; returns only when it cannot.
fn exec(dir: Option<&std::path::Path>, program: &OsString, args: &[OsString]) -> ExitCode {
  let mut encoded = Vec::new();
  if let Err(error) = std::io::stdin().read_to_end(&mut encoded) {
    eprintln!("ferricheck-sandbox: reading the environment failed: {error}");
    return ExitCode::from(126);
  }
  let mut command = std::process::Command::new(program);
  if let Some(dir) = dir {
    command.current_dir(dir);
  }
  let error = command
    .args(args)
    .env_remove(TOKEN_ENV)
    .envs(decode_env(&encoded))
    .stdin(std::process::Stdio::null())
    .exec();
  eprintln!(
    "ferricheck-sandbox: could not run {}: {error}",
    program.to_string_lossy()
  );
  ExitCode::from(127)
}

async fn bridge(listen: SocketAddr, deadline: Option<Duration>, accept: Option<SocketAddr>) -> anyhow::Result<()> {
  match accept {
    None => carry(listen, deadline, tokio::io::stdin(), tokio::io::stdout()).await,
    Some(accept) => {
      let token = std::env::var(TOKEN_ENV).map_err(|_| anyhow::anyhow!("--accept needs {TOKEN_ENV}"))?;
      let listener = TcpListener::bind(accept).await?;
      let connection = tokio::select! {
        connection = runner(&listener, token.trim()) => connection?,
        () = sleep_or_forever(deadline) => anyhow::bail!("the runner did not connect before the job's deadline"),
      };
      drop(listener);
      let (read, write) = connection.into_split();
      carry(listen, deadline, read, write).await
    },
  }
}

/// The first connection that opens with `token` and a newline; any other
/// is closed, and the next one awaited. Read a byte at a time, so nothing
/// the runner sends after the newline is taken from the pipe.
async fn runner(listener: &TcpListener, token: &str) -> anyhow::Result<TcpStream> {
  loop {
    let (mut connection, _) = listener.accept().await?;
    let line = tokio::time::timeout(HANDSHAKE, async {
      let mut line = Vec::new();
      while line.len() <= token.len() {
        match connection.read_u8().await {
          Ok(b'\n') => return Some(line),
          Ok(byte) => line.push(byte),
          Err(_) => return None,
        }
      }
      None
    })
    .await;
    if let Ok(Some(line)) = line
      && same(&line, token.as_bytes())
    {
      return Ok(connection);
    }
  }
}

/// Compares in time that depends on the lengths only.
fn same(left: &[u8], right: &[u8]) -> bool {
  left.len() == right.len() && left.iter().zip(right).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

async fn sleep_or_forever(deadline: Option<Duration>) {
  match deadline {
    Some(deadline) => tokio::time::sleep(deadline).await,
    None => std::future::pending().await,
  }
}

async fn carry<R, W>(listen: SocketAddr, deadline: Option<Duration>, read: R, write: W) -> anyhow::Result<()>
where
  R: AsyncRead + Unpin + Send + 'static,
  W: AsyncWrite + Unpin + Send + 'static,
{
  let listener = TcpListener::bind(listen).await?;
  let (out, outgoing) = mpsc::channel(1024);
  let streams = Streams::new(out, STREAMS);
  let (texts, queued) = mpsc::channel(4);
  texts.send(READY.to_owned()).await?;
  tokio::spawn(accept(listener, streams.clone(), listen.port()));
  let opener = streams.clone();
  let handlers = Handlers {
    open: move |control: Control| inward(&opener, control),
    text: |_: String| {},
  };
  let carried = drive(
    Pipe,
    piped(read, write),
    streams,
    outgoing,
    queued,
    handlers,
    CancellationToken::new(),
  );
  match deadline {
    Some(deadline) => tokio::select! {
      () = carried => {},
      () = tokio::time::sleep(deadline) => eprintln!("ferricheck-sandbox: the job's deadline passed"),
    },
    None => carried.await,
  }
  drop(texts);
  Ok(())
}

/// Carries each connection the job makes to the runner.
async fn accept(listener: TcpListener, streams: Arc<Streams>, port: u16) {
  while let Ok((connection, _)) = listener.accept().await {
    let streams = streams.clone();
    tokio::spawn(async move {
      match connect(&streams, EGRESS_HOST, port, (None, None), OPEN_TIMEOUT).await {
        Ok((sender, receiver)) => {
          pump(connection, sender, receiver).await;
        },
        Err(refusal) => eprintln!("ferricheck-sandbox: a connection was not carried: {refusal}"),
      }
    });
  }
}

/// Opens a connection the runner asked for, to this container's loopback
/// only.
fn inward(streams: &Arc<Streams>, control: Control) {
  let Control::StreamConnect { stream, host, port, .. } = control else {
    refuse_open(streams, &control);
    return;
  };
  let Some(halves) = streams.open(stream) else {
    streams.refuse(stream, "the sandbox is carrying as many connections as it can");
    return;
  };
  tokio::spawn(async move {
    let target = literal(&host)
      .filter(std::net::IpAddr::is_loopback)
      .map(|ip| SocketAddr::new(ip, port));
    let opened = match target {
      Some(target) => TcpStream::connect(target)
        .await
        .map_err(|error| Refusal::new(Opened::Unreachable, format!("{target}: {error}"))),
      None => Err(Refusal::new(
        Opened::Refused,
        "the sandbox opens connections to its own loopback only",
      )),
    };
    match opened {
      Ok(connection) => {
        if answer(&halves, None).await {
          let (sender, receiver) = halves;
          pump(connection, sender, receiver).await;
        }
      },
      Err(refusal) => {
        answer(&halves, Some(&refusal)).await;
      },
    }
  });
}

#[cfg(test)]
mod tests {
  use tokio::io::AsyncWriteExt as _;

  use super::*;

  #[tokio::test]
  async fn only_a_connection_with_the_token_becomes_the_pipe() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let accepted = tokio::spawn(async move {
      runner(&listener, "s3cret").await.map(|mut c| async move {
        let mut rest = [0_u8; 5];
        c.read_exact(&mut rest).await.map(|_| rest)
      })
    });
    for wrong in [&b"guess\n"[..], b"s3cret-and-more\n", b"s3cre\n", b"no newline"] {
      let mut probe = TcpStream::connect(address).await.unwrap();
      probe.write_all(wrong).await.unwrap();
      probe.shutdown().await.unwrap();
      let mut answer = Vec::new();
      let _ = probe.read_to_end(&mut answer).await;
      assert!(answer.is_empty(), "{wrong:?}");
    }
    let mut right = TcpStream::connect(address).await.unwrap();
    right.write_all(b"s3cret\nframe").await.unwrap();
    let rest = accepted.await.unwrap().unwrap().await.unwrap();
    assert_eq!(&rest, b"frame", "what follows the token is the pipe's, untouched");
    assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"abc", b"ab"));
  }
}
