//! Tunnels: an agent inside a customer's network that opens TCP
//! connections there on behalf of jobs elsewhere, over `crate::mux`
//! streams. A job's worker asks for `host:port`, the control plane routes
//! the stream to a connection of one of the tunnel's agents, and the agent
//! connects, names resolved on its side.
//!
//! What a tunnel may reach is its [`Allowlist`]. The control plane checks
//! a target against it before routing, and the agent checks every address
//! the name resolves to before connecting, against the list the control
//! plane sent and, when its operator gave one, its own: a control plane
//! that lies about the list still cannot take the agent past its own.

use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::net::is_public;

/// Streams a job's tunnel socket carries at once: its browser's
/// connections, and its script's.
pub const JOB_STREAMS: usize = 256;
/// Streams one connection of an agent carries at once, across every job
/// using the tunnel.
pub const AGENT_STREAMS: usize = 512;
/// Streams a link between two replicas carries at once.
pub const LINK_STREAMS: usize = 4096;
/// The largest message on a tunnel's sockets: a slice of a connection's
/// bytes is far smaller.
pub const MAX_MESSAGE: usize = 1024 * 1024;
/// Entries a tunnel's allowlist holds at most.
pub const MAX_ENTRIES: usize = 64;

/// The tunnel a job's traffic leaves through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct JobTunnel {
  pub id: Uuid,
  pub name: String,
}

/// How an open of a tunnel's connection went, as the status of its
/// [`crate::mux::Control::StreamResponse`]; the reason, when it failed,
/// rides in a `reason` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Opened {
  Connected,
  /// The allowlist does not cover the target.
  Refused,
  /// The name did not resolve, or nothing answered at the address.
  Unreachable,
  /// No agent of the tunnel is connected.
  NoAgent,
  TimedOut,
}

impl Opened {
  #[must_use]
  pub const fn status(self) -> u16 {
    match self {
      Self::Connected => 200,
      Self::Refused => 403,
      Self::Unreachable => 502,
      Self::NoAgent => 503,
      Self::TimedOut => 504,
    }
  }

  #[must_use]
  pub const fn from_status(status: u16) -> Self {
    match status {
      200 => Self::Connected,
      403 => Self::Refused,
      503 => Self::NoAgent,
      504 => Self::TimedOut,
      _ => Self::Unreachable,
    }
  }

  /// The word a stream's record keeps.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Connected => "ok",
      Self::Refused => "refused",
      Self::Unreachable => "unreachable",
      Self::NoAgent => "no_agent",
      Self::TimedOut => "timeout",
    }
  }

  /// The response's headers for an open that went this way.
  #[must_use]
  pub fn headers(reason: Option<&str>) -> Vec<(String, String)> {
    reason
      .map(|reason| vec![("reason".to_owned(), reason.chars().take(300).collect())])
      .unwrap_or_default()
  }

  /// Why an open failed, from its response's headers.
  #[must_use]
  pub fn reason(headers: &[(String, String)]) -> Option<&str> {
    headers
      .iter()
      .find(|(name, _)| name == "reason")
      .map(|(_, value)| value.as_str())
  }
}

/// The tunnel agent protocol. 2: a key pins the tunnel (the name an agent
/// gives is recorded, not checked), the agent says how many sockets it
/// keeps and its own allowlist, says goodbye when it stops, and is told to
/// stop when an admin disconnects it or revokes its key. An agent sending
/// no version is the first protocol, and refused.
pub const AGENT_PROTOCOL: u32 = 2;

/// What the control plane tells an agent's connection, beside the streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
  /// The tunnel the key is for and what it may reach, sent when the
  /// connection opens and whenever the list changes.
  Config {
    tunnel: Uuid,
    name: String,
    allowlist: Vec<String>,
  },
  /// The agent was disconnected for good: an admin dropped it, or revoked
  /// its key. It stops rather than reconnecting.
  Stop { reason: String },
}

/// Why an allowlist entry could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{entry}: {reason}")]
pub struct EntryError {
  pub entry: String,
  pub reason: String,
}

/// What an entry's host part matches.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
  /// `*`: any host, but only at public addresses.
  Any,
  /// A name, exactly.
  Name(String),
  /// `*.example.com`: names below it, not the name itself.
  Below(String),
  /// An address or a range of them, `10.0.0.0/8` or `[fd00::/8]`.
  Net { network: IpAddr, prefix: u8 },
}

/// An inclusive range of ports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ports {
  low: u16,
  high: u16,
}

/// One allowlist entry: hosts and the ports allowed on them, written
/// `host:ports`, such as `localhost:3000`, `*.corp.example.com:443,8000-8100`,
/// `10.0.0.0/8:*` or `[fd00::/8]:443`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
  host: Host,
  ports: Vec<Ports>,
}

fn invalid(entry: &str, reason: impl Into<String>) -> EntryError {
  EntryError {
    entry: entry.to_owned(),
    reason: reason.into(),
  }
}

/// A host as a connection names it: lowercase, without a trailing dot or
/// the brackets around an IPv6 address.
#[must_use]
pub fn normalize_host(host: &str) -> String {
  host
    .trim()
    .trim_start_matches('[')
    .trim_end_matches(']')
    .trim_end_matches('.')
    .to_ascii_lowercase()
}

/// The address a host names literally, with an IPv4 address written as
/// IPv6 (`::ffff:10.0.0.1`) read as IPv4, so ranges and the private-address
/// rules see one form.
#[must_use]
pub fn literal(host: &str) -> Option<IpAddr> {
  host.parse::<IpAddr>().ok().map(canonical)
}

fn canonical(ip: IpAddr) -> IpAddr {
  match ip {
    IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
    IpAddr::V4(_) => ip,
  }
}

fn valid_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= 253
    && name.split('.').all(|label| {
      !label.is_empty()
        && label.len() <= 63
        && label
          .chars()
          .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    })
}

fn mask(ip: IpAddr, prefix: u8) -> IpAddr {
  match ip {
    IpAddr::V4(v4) => {
      let bits = u32::from(v4);
      let kept = if prefix == 0 {
        0
      } else {
        bits & (u32::MAX << (32 - u32::from(prefix)))
      };
      IpAddr::V4(kept.into())
    },
    IpAddr::V6(v6) => {
      let bits = u128::from(v6);
      let kept = if prefix == 0 {
        0
      } else {
        bits & (u128::MAX << (128 - u32::from(prefix)))
      };
      IpAddr::V6(kept.into())
    },
  }
}

fn parse_host(entry: &str, text: &str) -> Result<Host, EntryError> {
  if text == "*" {
    return Ok(Host::Any);
  }
  let bracketed = text.starts_with('[') && text.ends_with(']');
  let inner = if bracketed { &text[1..text.len() - 1] } else { text };
  let (address, prefix) = match inner.split_once('/') {
    Some((address, prefix)) => (address, Some(prefix)),
    None => (inner, None),
  };
  if let Ok(ip) = address.parse::<IpAddr>() {
    if ip.is_ipv6() && !bracketed {
      return Err(invalid(
        entry,
        "write an IPv6 address in brackets, such as [fd00::/8]:443",
      ));
    }
    let ip = canonical(ip);
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
      Some(prefix) => prefix
        .parse::<u8>()
        .ok()
        .filter(|prefix| *prefix <= max)
        .ok_or_else(|| invalid(entry, format!("the prefix length is 0 to {max}")))?,
      None => max,
    };
    return Ok(Host::Net {
      network: mask(ip, prefix),
      prefix,
    });
  }
  if prefix.is_some() || bracketed {
    return Err(invalid(entry, "not an IP address or range"));
  }
  let name = normalize_host(text);
  if let Some(below) = name.strip_prefix("*.") {
    return if valid_name(below) && below.contains('.') {
      Ok(Host::Below(below.to_owned()))
    } else {
      Err(invalid(
        entry,
        "a wildcard covers the names below a domain, such as *.corp.example.com",
      ))
    };
  }
  if valid_name(&name) {
    Ok(Host::Name(name))
  } else {
    Err(invalid(entry, "not a host name, address or range"))
  }
}

fn parse_ports(entry: &str, text: &str) -> Result<Vec<Ports>, EntryError> {
  let bad = || {
    invalid(
      entry,
      "ports are a list of numbers and ranges, such as 443,8000-8100, or *",
    )
  };
  if text == "*" {
    return Ok(vec![Ports { low: 1, high: u16::MAX }]);
  }
  let mut ports = Vec::new();
  for part in text.split(',') {
    let part = part.trim();
    let (low, high) = match part.split_once('-') {
      Some((low, high)) => (low.trim(), high.trim()),
      None => (part, part),
    };
    let (low, high) = (
      low.parse::<u16>().map_err(|_| bad())?,
      high.parse::<u16>().map_err(|_| bad())?,
    );
    if low == 0 || high < low {
      return Err(bad());
    }
    ports.push(Ports { low, high });
  }
  ports.sort_unstable();
  let mut merged: Vec<Ports> = Vec::with_capacity(ports.len());
  for range in ports {
    match merged.last_mut() {
      Some(last) if u32::from(range.low) <= u32::from(last.high) + 1 => last.high = last.high.max(range.high),
      _ => merged.push(range),
    }
  }
  Ok(merged)
}

impl std::str::FromStr for Entry {
  type Err = EntryError;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    let text = text.trim();
    let (host, ports) = text
      .rsplit_once(':')
      .filter(|(host, ports)| !host.is_empty() && !ports.is_empty() && !host.ends_with(':'))
      .ok_or_else(|| {
        invalid(
          text,
          "write it as host:ports, such as localhost:3000 or *.corp.example.com:443",
        )
      })?;
    Ok(Self {
      host: parse_host(text, host.trim())?,
      ports: parse_ports(text, ports.trim())?,
    })
  }
}

impl fmt::Display for Entry {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match &self.host {
      Host::Any => f.write_str("*")?,
      Host::Name(name) => f.write_str(name)?,
      Host::Below(name) => write!(f, "*.{name}")?,
      Host::Net { network, prefix } => {
        let full = if network.is_ipv4() { 32 } else { 128 };
        match (network, *prefix == full) {
          (IpAddr::V4(v4), true) => write!(f, "{v4}")?,
          (IpAddr::V4(v4), false) => write!(f, "{v4}/{prefix}")?,
          (IpAddr::V6(v6), true) => write!(f, "[{v6}]")?,
          (IpAddr::V6(v6), false) => write!(f, "[{v6}/{prefix}]")?,
        }
      },
    }
    f.write_str(":")?;
    if self.ports == [Ports { low: 1, high: u16::MAX }] {
      return f.write_str("*");
    }
    for (n, range) in self.ports.iter().enumerate() {
      if n > 0 {
        f.write_str(",")?;
      }
      if range.low == range.high {
        write!(f, "{}", range.low)?;
      } else {
        write!(f, "{}-{}", range.low, range.high)?;
      }
    }
    Ok(())
  }
}

impl Entry {
  fn has_port(&self, port: u16) -> bool {
    self.ports.iter().any(|range| (range.low..=range.high).contains(&port))
  }

  fn names(&self, host: &str) -> bool {
    match &self.host {
      Host::Name(name) => name == host,
      Host::Below(below) => host
        .strip_suffix(below.as_str())
        .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')),
      Host::Any | Host::Net { .. } => false,
    }
  }

  fn contains(&self, ip: IpAddr) -> bool {
    match &self.host {
      Host::Net { network, prefix } => network.is_ipv4() == ip.is_ipv4() && mask(ip, *prefix) == *network,
      Host::Any | Host::Name(_) | Host::Below(_) => false,
    }
  }

  /// Whether this entry lets a connection for `host` (normalized, a name
  /// unless `literal`) reach `ip` on `port`. A name the entry spells out
  /// may resolve anywhere, a private network being what tunnels are for;
  /// `*` reaches public addresses only, so a name someone else's DNS
  /// points at a private address gets nowhere through it.
  fn admits(&self, host: &str, literal: bool, ip: IpAddr, port: u16) -> bool {
    if !self.has_port(port) || ip.is_unspecified() || ip.is_multicast() {
      return false;
    }
    match &self.host {
      Host::Any => is_public(ip),
      Host::Name(_) | Host::Below(_) => !literal && self.names(host),
      Host::Net { .. } => self.contains(ip),
    }
  }
}

/// A tunnel's allowlist. Empty reaches nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowlist(Vec<Entry>);

impl Allowlist {
  /// Reads entries, refusing the first that is not one.
  pub fn parse<S: AsRef<str>>(entries: &[S]) -> Result<Self, EntryError> {
    if entries.len() > MAX_ENTRIES {
      return Err(invalid(
        &format!("{} entries", entries.len()),
        format!("an allowlist holds at most {MAX_ENTRIES} entries"),
      ));
    }
    let mut parsed: Vec<Entry> = Vec::with_capacity(entries.len());
    for text in entries {
      let entry: Entry = text.as_ref().parse()?;
      if !parsed.contains(&entry) {
        parsed.push(entry);
      }
    }
    Ok(Self(parsed))
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  /// Each entry as it is stored and shown.
  #[must_use]
  pub fn entries(&self) -> Vec<String> {
    self.0.iter().map(ToString::to_string).collect()
  }

  /// Whether a connection to `host:port` may be routed at all, before
  /// anything is resolved: what the control plane checks. A name passes
  /// when an entry names it, when `*` takes the port, or when a range
  /// takes it, since the name may resolve into the range; the agent
  /// decides on the addresses.
  #[must_use]
  pub fn may_reach(&self, host: &str, port: u16) -> bool {
    let host = normalize_host(host);
    match literal(&host) {
      Some(ip) => self.0.iter().any(|entry| entry.admits(&host, true, ip, port)),
      None => self.0.iter().any(|entry| {
        entry.has_port(port) && (entry.names(&host) || matches!(entry.host, Host::Any | Host::Net { .. }))
      }),
    }
  }

  /// Whether a connection for `host` may reach `ip` on `port`.
  #[must_use]
  pub fn admits(&self, host: &str, ip: IpAddr, port: u16) -> bool {
    let host = normalize_host(host);
    let is_literal = literal(&host).is_some();
    let ip = canonical(ip);
    self.0.iter().any(|entry| entry.admits(&host, is_literal, ip, port))
  }
}

/// The addresses of `resolved` a connection for `host:port` may use, in
/// order, under every list in `lists`; an error saying why when none is.
/// The caller connects only to these, never resolving again, so a name
/// cannot answer one address to the check and another to the connection.
pub fn permitted(lists: &[&Allowlist], host: &str, port: u16, resolved: &[IpAddr]) -> Result<Vec<IpAddr>, String> {
  let allowed: Vec<IpAddr> = resolved
    .iter()
    .copied()
    .map(canonical)
    .filter(|ip| lists.iter().all(|list| list.admits(host, *ip, port)))
    .collect();
  if !allowed.is_empty() {
    return Ok(allowed);
  }
  Err(match resolved {
    [] => format!("{host} did not resolve"),
    [only] => format!("{host}:{port} ({only}) is not in the tunnel's allowlist"),
    _ => format!("none of the addresses of {host}:{port} is in the tunnel's allowlist"),
  })
}

/// The allowlist entry for the host and port a URL points at, such as
/// `localhost:3000` for `http://localhost:3000/app`: what an ephemeral
/// tunnel opened for a run is scoped to.
#[must_use]
pub fn entry_for_url(url: &url::Url) -> Option<String> {
  let host = url.host()?;
  let port = url.port_or_known_default()?;
  let host = match host {
    url::Host::Domain(name) => normalize_host(name),
    url::Host::Ipv4(ip) => ip.to_string(),
    url::Host::Ipv6(ip) => format!("[{ip}]"),
  };
  Some(format!("{host}:{port}"))
}

#[cfg(feature = "streams")]
pub use live::{Halves, OPEN_TIMEOUT, Refusal, answer, connect, refuse_open, unless_abandoned};

#[cfg(feature = "streams")]
mod live {
  use std::sync::Arc;
  use std::time::Duration;

  use uuid::Uuid;

  use super::Opened;
  use crate::mux::{Control, Incoming, StreamReceiver, StreamSender, Streams};

  /// How long the far end has to say whether a connection opened: the
  /// agent's own connect gives up first.
  pub const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

  pub type Halves = (StreamSender, StreamReceiver);

  /// Why a connection was not opened.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Refusal {
    pub opened: Opened,
    pub reason: String,
  }

  impl Refusal {
    pub fn new(opened: Opened, reason: impl Into<String>) -> Self {
      Self {
        opened,
        reason: reason.into(),
      }
    }
  }

  impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      f.write_str(&self.reason)
    }
  }

  /// Opens a stream to `host:port` on `streams`, the opener's side of a
  /// socket towards an agent, and waits up to `patience` for the far end to
  /// say whether the connection opened.
  pub async fn connect(
    streams: &Arc<Streams>,
    host: &str,
    port: u16,
    route: (Option<Uuid>, Option<Uuid>),
    patience: Duration,
  ) -> Result<Halves, Refusal> {
    let (tunnel, job) = route;
    let id = streams.next_id();
    let (sender, mut receiver) = streams.open(id).ok_or_else(|| {
      Refusal::new(
        Opened::Unreachable,
        "the tunnel is carrying as many connections as it can; try again shortly",
      )
    })?;
    sender
      .announce(Control::StreamConnect {
        stream: id,
        host: host.to_owned(),
        port,
        tunnel,
        job,
      })
      .await
      .map_err(|_| Refusal::new(Opened::NoAgent, "the connection towards the agent dropped"))?;
    match tokio::time::timeout(patience, receiver.recv()).await {
      Ok(Some(Incoming::Response { status, headers })) => match Opened::from_status(status) {
        Opened::Connected => Ok((sender, receiver)),
        opened => Err(Refusal::new(
          opened,
          Opened::reason(&headers).unwrap_or("the connection was not opened"),
        )),
      },
      Ok(Some(Incoming::End(error))) => Err(Refusal::new(
        Opened::Unreachable,
        error.unwrap_or_else(|| "the connection was not opened".to_owned()),
      )),
      Ok(Some(Incoming::Data(_))) => Err(Refusal::new(
        Opened::Unreachable,
        "the far end sent data before answering",
      )),
      Ok(None) => Err(Refusal::new(
        Opened::NoAgent,
        "the connection towards the agent dropped",
      )),
      Err(_) => Err(Refusal::new(
        Opened::TimedOut,
        format!("no answer within {} s", patience.as_secs()),
      )),
    }
  }

  /// Answers an open on a socket whose peer may not open streams.
  pub fn refuse_open(streams: &Streams, control: &Control) {
    if let Control::StreamOpen { stream, .. } | Control::StreamConnect { stream, .. } = control {
      streams.refuse(*stream, "this side opens no streams");
    }
  }

  /// Says how an open went on the halves the peer opened; `false` when it
  /// failed or the peer is gone, and the halves are to be dropped.
  pub async fn answer(halves: &Halves, refusal: Option<&Refusal>) -> bool {
    let (sender, _) = halves;
    match refusal {
      None => sender.respond(Opened::Connected.status(), Vec::new()).await.is_ok(),
      Some(refusal) => {
        let _ = sender
          .respond(refusal.opened.status(), Opened::headers(Some(&refusal.reason)))
          .await;
        false
      },
    }
  }

  /// Waits for `open` unless the peer gives up on the stream first, which
  /// ends it: the peer timed out, or its client went.
  pub async fn unless_abandoned<F, T>(receiver: &mut StreamReceiver, open: F) -> Option<Result<T, Refusal>>
  where
    F: std::future::Future<Output = Result<T, Refusal>>,
  {
    tokio::select! {
      opened = open => Some(opened),
      _ = receiver.recv() => None,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn list(entries: &[&str]) -> Allowlist {
    Allowlist::parse(entries).unwrap()
  }

  fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
  }

  #[test]
  fn entries_read_and_print_in_one_form() {
    let parsed = list(&[
      "LocalHost.:3000",
      "*.Corp.Example.com:8100-8200,443,8000-8099",
      "10.1.2.3/8:*",
      "[fd00::1/8]:443",
      "[::1]:80",
      "192.168.1.5:22",
    ]);
    assert_eq!(
      parsed.entries(),
      [
        "localhost:3000",
        "*.corp.example.com:443,8000-8200",
        "10.0.0.0/8:*",
        "[fd00::/8]:443",
        "[::1]:80",
        "192.168.1.5:22",
      ]
    );
    assert_eq!(
      Allowlist::parse(&parsed.entries()).unwrap(),
      parsed,
      "printing round-trips"
    );
    assert_eq!(list(&["a.example.com:1", "A.example.com:1"]).entries().len(), 1);
  }

  #[test]
  fn malformed_entries_say_why() {
    for bad in [
      "localhost",
      ":443",
      "localhost:",
      "localhost:0",
      "localhost:99999",
      "localhost:20-10",
      "fd00::1:443",
      "10.0.0.0/33:80",
      "*.com:443",
      "*example.com:443",
      "exa mple.com:443",
      "[example.com]:443",
      "example.com/8:443",
    ] {
      assert!(Allowlist::parse(&[bad]).is_err(), "{bad} was accepted");
    }
    let too_many: Vec<String> = (0..=MAX_ENTRIES).map(|n| format!("h{n}.example.com:443")).collect();
    assert!(Allowlist::parse(&too_many).is_err());
  }

  #[test]
  fn names_match_exactly_or_below_a_wildcard() {
    let allow = list(&["app.example.com:443", "*.corp.example.com:443"]);
    assert!(allow.admits("app.example.com", ip("1.1.1.1"), 443));
    assert!(allow.admits("APP.example.com.", ip("1.1.1.1"), 443));
    assert!(!allow.admits("app.example.com", ip("1.1.1.1"), 80), "another port");
    assert!(!allow.admits("www.app.example.com", ip("1.1.1.1"), 443));
    assert!(allow.admits("db.corp.example.com", ip("10.0.0.5"), 443));
    assert!(allow.admits("a.b.corp.example.com", ip("10.0.0.5"), 443));
    assert!(
      !allow.admits("corp.example.com", ip("10.0.0.5"), 443),
      "a wildcard is not the domain"
    );
    assert!(!allow.admits("evilcorp.example.com", ip("10.0.0.5"), 443));
  }

  #[test]
  fn ranges_take_addresses_and_names_resolving_into_them() {
    let allow = list(&["10.0.0.0/8:80,443", "[fd00::/8]:443"]);
    assert!(allow.admits("10.9.8.7", ip("10.9.8.7"), 80));
    assert!(allow.admits("intranet.example.com", ip("10.9.8.7"), 443));
    assert!(!allow.admits("10.9.8.7", ip("10.9.8.7"), 22));
    assert!(!allow.admits("11.0.0.1", ip("11.0.0.1"), 80));
    assert!(allow.admits("fd12::5", ip("fd12::5"), 443));
    assert!(!allow.admits("fe80::1", ip("fe80::1"), 443));
    assert!(
      allow.may_reach("anything.example.com", 443),
      "a name may resolve into a range"
    );
    assert!(!allow.may_reach("anything.example.com", 22));
    assert!(
      allow.may_reach("[::ffff:10.1.1.1]", 80),
      "an IPv4 address written as IPv6 is IPv4"
    );
    assert!(allow.admits("::ffff:10.1.1.1", ip("::ffff:10.1.1.1"), 80));
  }

  #[test]
  fn a_wildcard_host_reaches_public_addresses_only() {
    let allow = list(&["*:443"]);
    assert!(allow.admits("example.com", ip("1.1.1.1"), 443));
    for private in [
      "127.0.0.1",
      "10.0.0.1",
      "192.168.0.1",
      "169.254.169.254",
      "100.64.0.1",
      "::1",
      "fd00::1",
    ] {
      assert!(
        !allow.admits("rebound.example.com", ip(private), 443),
        "{private} reached through *"
      );
      assert!(!allow.admits(private, ip(private), 443), "{private} as a literal");
    }
    assert!(!allow.admits("example.com", ip("1.1.1.1"), 80));
  }

  #[test]
  fn private_addresses_need_an_entry_that_covers_them() {
    let allow = list(&["localhost:3000", "app.example.com:443"]);
    assert!(
      allow.admits("localhost", ip("127.0.0.1"), 3000),
      "a name spelled out covers where it resolves"
    );
    assert!(allow.admits("localhost", ip("::1"), 3000));
    assert!(
      !allow.admits("127.0.0.1", ip("127.0.0.1"), 3000),
      "a literal is not the name"
    );
    assert!(!allow.may_reach("127.0.0.1", 3000));
    assert!(!allow.may_reach("localhost", 3001));
    assert!(allow.may_reach("LOCALHOST", 3000));
    let loopback = list(&["127.0.0.1:3000"]);
    assert!(loopback.admits("127.0.0.1", ip("127.0.0.1"), 3000));
    assert!(!loopback.admits("127.0.0.2", ip("127.0.0.2"), 3000));
    assert!(
      !loopback.admits("localhost", ip("::1"), 3000),
      "a name resolving to another loopback address"
    );
  }

  /// Numeric forms the system resolver reads as addresses are names to the
  /// list, and the addresses they resolve to are checked like any other.
  #[test]
  fn odd_literals_get_no_further_than_their_addresses() {
    let allow = list(&["*:80"]);
    for odd in ["2130706433", "0x7f000001", "0177.0.0.1", "127.1"] {
      assert!(allow.may_reach(odd, 80), "{odd} is a name before resolving");
      assert!(!allow.admits(odd, ip("127.0.0.1"), 80), "{odd} reached loopback");
    }
    let nothing = list(&["10.0.0.0/8:80"]);
    assert!(!nothing.admits("0.0.0.0", ip("0.0.0.0"), 80));
    assert!(
      !list(&["0.0.0.0/0:80"]).admits("0.0.0.0", ip("0.0.0.0"), 80),
      "the unspecified address is never a target"
    );
  }

  #[test]
  fn every_list_must_admit_an_address_and_only_checked_ones_are_used() {
    let plane = list(&["*.corp.example.com:443", "10.0.0.0/8:*"]);
    let local = list(&["db.corp.example.com:443"]);
    let resolved = [ip("10.0.0.5"), ip("1.1.1.1")];
    assert_eq!(
      permitted(&[&plane, &local], "db.corp.example.com", 443, &resolved).unwrap(),
      resolved
    );
    let refused = permitted(&[&plane, &local], "web.corp.example.com", 443, &resolved).unwrap_err();
    assert!(refused.contains("none of the addresses"), "{refused}");
    let wider = list(&["*:443"]);
    assert_eq!(
      permitted(&[&wider], "mixed.example.com", 443, &[ip("10.0.0.1"), ip("1.1.1.1")]).unwrap(),
      [ip("1.1.1.1")],
      "the private address is dropped, the public one kept"
    );
    assert!(
      permitted(&[&wider], "nowhere.example.com", 443, &[])
        .unwrap_err()
        .contains("did not resolve")
    );
    assert!(
      !Allowlist::default().may_reach("example.com", 443),
      "empty reaches nothing"
    );
  }

  #[test]
  fn urls_name_their_entry() {
    let entry = |url: &str| entry_for_url(&url.parse().unwrap());
    assert_eq!(entry("http://localhost:3000/app").as_deref(), Some("localhost:3000"));
    assert_eq!(
      entry("https://App.Example.com/").as_deref(),
      Some("app.example.com:443")
    );
    assert_eq!(entry("http://127.0.0.1/").as_deref(), Some("127.0.0.1:80"));
    assert_eq!(entry("http://[::1]:8080/").as_deref(), Some("[::1]:8080"));
    for url in ["http://localhost:3000/app", "http://[::1]:8080/"] {
      assert!(Allowlist::parse(&[entry(url).unwrap()]).is_ok(), "{url}");
    }
  }

  #[test]
  fn open_outcomes_ride_a_status_and_a_reason() {
    for opened in [
      Opened::Connected,
      Opened::Refused,
      Opened::Unreachable,
      Opened::NoAgent,
      Opened::TimedOut,
    ] {
      assert_eq!(Opened::from_status(opened.status()), opened);
    }
    let headers = Opened::headers(Some("not in the allowlist"));
    assert_eq!(Opened::reason(&headers), Some("not in the allowlist"));
    assert_eq!(Opened::reason(&Opened::headers(None)), None);
  }
}
