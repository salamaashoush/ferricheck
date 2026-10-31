//! What a runner and the processes in a job's sandbox agree on: how the
//! bridge says it is listening, how it asks for the job's egress proxy, and
//! how the environment of a process started in the sandbox travels.

use std::ffi::{OsStr, OsString};

/// Where the image puts the sandbox's own program.
pub const PROGRAM: &str = "/usr/local/bin/ferricheck-sandbox";

/// The bridge's first message, once it listens.
pub const READY: &str = "ready";

/// Where a bridge in a Kubernetes pod accepts the runner's connection: a
/// pod has a network interface, so the bridge's pipe is a TCP connection
/// from the runner rather than the runtime's standard streams.
pub const BRIDGE_PORT: u16 = 7070;

/// The variable holding the token the runner's connection must open with,
/// so no other pod reaching the bridge's port is taken for the runner. The
/// sandbox's `exec` removes it from what it starts.
pub const TOKEN_ENV: &str = "FERRICHECK_SANDBOX_TOKEN";

/// Where the ids of the streams the runner opens into a sandbox start; the
/// bridge numbers its own from 1, so the two never meet.
pub const RUNNER_STREAMS_FROM: u32 = 1 << 31;

/// The host a connection the bridge opens towards the runner names: the
/// runner hands every such connection to the job's egress proxy, whatever
/// it names.
pub const EGRESS_HOST: &str = "egress";

/// An environment as the sandbox's `exec` reads it on standard input:
/// `NAME=VALUE` entries, each ended by a NUL byte. Names and values never
/// contain one, since no process environment can.
#[must_use]
pub fn encode_env<K, V>(vars: &[(K, V)]) -> Vec<u8>
where
  K: AsRef<OsStr>,
  V: AsRef<OsStr>,
{
  let mut encoded = Vec::new();
  for (name, value) in vars {
    encoded.extend_from_slice(name.as_ref().as_encoded_bytes());
    encoded.push(b'=');
    encoded.extend_from_slice(value.as_ref().as_encoded_bytes());
    encoded.push(0);
  }
  encoded
}

/// The environment [`encode_env`] wrote; an entry without a name, or one
/// holding no `=`, is passed over.
#[must_use]
pub fn decode_env(encoded: &[u8]) -> Vec<(OsString, OsString)> {
  encoded
    .split(|byte| *byte == 0)
    .filter_map(|entry| {
      let at = entry.iter().position(|byte| *byte == b'=')?;
      let (name, value) = (&entry[..at], &entry[at + 1..]);
      if name.is_empty() {
        return None;
      }
      Some((bytes_to_os(name), bytes_to_os(value)))
    })
    .collect()
}

fn bytes_to_os(bytes: &[u8]) -> OsString {
  String::from_utf8(bytes.to_vec()).map_or_else(
    |not_utf8| OsString::from(String::from_utf8_lossy(not_utf8.as_bytes()).into_owned()),
    OsString::from,
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_environment_survives_values_no_command_line_could_carry() {
    let vars = [
      ("API_TOKEN", "s3cr3t with spaces"),
      ("PRIVATE_KEY", "-----BEGIN KEY-----\nline=two\n-----END KEY-----"),
      ("EMPTY", ""),
    ];
    let decoded = decode_env(&encode_env(&vars));
    let expected: Vec<(OsString, OsString)> = vars.iter().map(|(n, v)| ((*n).into(), (*v).into())).collect();
    assert_eq!(decoded, expected);
    assert_eq!(decode_env(b"=nameless\0no-equals\0"), Vec::new());
  }
}
