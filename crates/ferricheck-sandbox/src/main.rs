//! The program inside a job's sandbox.
//!
//! `bridge` is the container's main process. The container has no network,
//! only loopback, so the bridge listens there where the job's egress proxy
//! is expected and carries each connection to the runner over its standard
//! input and output; the runner hands every one to the proxy, which decides
//! where it may go. The runner can also ask the bridge for a connection to a
//! port on the container's loopback, which is how it reaches a session's
//! browser. The bridge ends, and the container with it, when the runner
//! goes or the job's deadline passes.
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
use ferricheck_core::sandbox::{EGRESS_HOST, READY, decode_env};
use ferricheck_core::tunnel::{OPEN_TIMEOUT, Opened, Refusal, answer, connect, literal, refuse_open};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Connections carried at once, both ways.
const STREAMS: usize = 512;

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
  },
  /// Run a program with the environment read from standard input.
  Exec {
    program: OsString,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<OsString>,
  },
}

fn main() -> ExitCode {
  match Cli::parse().command {
    Command::Exec { program, args } => exec(&program, &args),
    Command::Bridge { listen, deadline } => {
      let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
          eprintln!("ferricheck-sandbox: {error}");
          return ExitCode::FAILURE;
        },
      };
      match runtime.block_on(bridge(listen, deadline.map(Duration::from_secs))) {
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
fn exec(program: &OsString, args: &[OsString]) -> ExitCode {
  let mut encoded = Vec::new();
  if let Err(error) = std::io::stdin().read_to_end(&mut encoded) {
    eprintln!("ferricheck-sandbox: reading the environment failed: {error}");
    return ExitCode::from(126);
  }
  let error = std::process::Command::new(program)
    .args(args)
    .envs(decode_env(&encoded))
    .stdin(std::process::Stdio::null())
    .exec();
  eprintln!(
    "ferricheck-sandbox: could not run {}: {error}",
    program.to_string_lossy()
  );
  ExitCode::from(127)
}

async fn bridge(listen: SocketAddr, deadline: Option<Duration>) -> anyhow::Result<()> {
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
    piped(tokio::io::stdin(), tokio::io::stdout()),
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
