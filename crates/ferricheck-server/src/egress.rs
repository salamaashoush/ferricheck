//! The HTTP client for customer-supplied URLs: webhooks, channels, OTLP
//! collectors, push endpoints, status subscribers, secret stores, OAuth
//! client metadata and identity providers. It resolves names itself and
//! refuses private, loopback, link-local and cloud metadata addresses by
//! default, so none of them can be pointed at the control plane's own network
//! or a cloud metadata endpoint. Checking the URL's host string is not enough:
//! the name can resolve anywhere, and resolve differently on the second lookup.
//! Hosts written as an IP address never reach the resolver, so [`Egress`]
//! checks every request's URL itself before sending it, whoever built the URL.

use std::fmt;
#[cfg(test)]
use std::net::SocketAddr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{IntoUrl, Method};

pub use ferricheck_core::net::is_public;

/// Cloud instance metadata (IMDS) IPv4 addresses always denied unless
/// [`EgressPolicy::allow_metadata`] is explicitly enabled:
/// - `169.254.169.254`: AWS, GCP, Azure, `DigitalOcean`, Hetzner, Oracle IMDS
/// - `169.254.170.2`: AWS ECS task metadata
/// - `169.254.170.23`: AWS EKS Pod Identity Agent
/// - `100.100.100.200`: Alibaba Cloud metadata
const METADATA_V4: [Ipv4Addr; 4] = [
  Ipv4Addr::new(169, 254, 169, 254),
  Ipv4Addr::new(169, 254, 170, 2),
  Ipv4Addr::new(169, 254, 170, 23),
  Ipv4Addr::new(100, 100, 100, 200),
];

/// Cloud instance metadata (IMDS) IPv6 addresses always denied unless
/// [`EgressPolicy::allow_metadata`] is explicitly enabled:
/// - `fd00:ec2::254`: AWS EC2 IPv6 IMDS
/// - `fd00:ec2::23`: AWS EKS Pod Identity Agent IPv6
const METADATA_V6: [Ipv6Addr; 2] = [
  Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254),
  Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0023),
];

/// Process-wide egress policy installed by the `ferricheck-server` binary at
/// startup so legacy `Egress::new(allow_private)` and `check_url(url, allow_private)`
/// call sites automatically honor granular CLI/env egress flags.
static RUNTIME_POLICY: OnceLock<EgressPolicy> = OnceLock::new();

/// Installs the process-wide egress policy from server configuration.
/// Subsequent calls are ignored.
pub fn set_runtime_policy(policy: EgressPolicy) {
  let _ = RUNTIME_POLICY.set(policy);
}

/// Whether the process-wide runtime egress policy allows cloud metadata IPs.
#[must_use]
pub fn runtime_allow_metadata() -> bool {
  RUNTIME_POLICY.get().is_some_and(|policy| policy.allow_metadata)
}

fn effective_policy(allow_private: bool) -> EgressPolicy {
  if let Some(configured) = RUNTIME_POLICY.get() {
    let mut policy = configured.clone();
    policy.allow_private = policy.allow_private || allow_private;
    policy
  } else {
    EgressPolicy::from_allow_private(allow_private)
  }
}

/// An IPv4 or IPv6 CIDR prefix (e.g. `10.0.0.0/8`, `fd00::/8`, or a bare IP
/// treated as `/32` or `/128`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpNet {
  V4 { network: u32, mask: u32, prefix: u8 },
  V6 { network: u128, mask: u128, prefix: u8 },
}

impl IpNet {
  /// Constructs an IPv4 CIDR prefix.
  pub fn new_v4(addr: Ipv4Addr, prefix: u8) -> Result<Self, String> {
    if prefix > 32 {
      return Err(format!("IPv4 prefix length /{prefix} exceeds 32"));
    }
    let mask = if prefix == 0 { 0 } else { !0_u32 << (32 - prefix) };
    let network = u32::from(addr) & mask;
    Ok(Self::V4 { network, mask, prefix })
  }

  /// Constructs an IPv6 CIDR prefix.
  pub fn new_v6(addr: Ipv6Addr, prefix: u8) -> Result<Self, String> {
    if prefix > 128 {
      return Err(format!("IPv6 prefix length /{prefix} exceeds 128"));
    }
    let mask = if prefix == 0 { 0 } else { !0_u128 << (128 - prefix) };
    let network = u128::from(addr) & mask;
    Ok(Self::V6 { network, mask, prefix })
  }

  /// Whether `ip` directly matches this prefix (or, for IPv4-mapped IPv6
  /// `::ffff:a.b.c.d`, matches an IPv4 prefix).
  #[must_use]
  pub fn contains(&self, ip: IpAddr) -> bool {
    match (*self, ip) {
      (Self::V4 { network, mask, .. }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
      (Self::V6 { network, mask, .. }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
      (Self::V4 { network, mask, .. }, IpAddr::V6(v6)) => {
        v6.to_ipv4_mapped().is_some_and(|v4| (u32::from(v4) & mask) == network)
      },
      (Self::V6 { .. }, IpAddr::V4(_)) => false,
    }
  }

  /// Like [`Self::contains`], also catching NAT64 and 6to4 IPv6 translations
  /// carrying an IPv4 address inside this IPv4 prefix so deny rules cannot be
  /// bypassed with translated IPv6 literals.
  #[must_use]
  fn contains_for_deny(&self, ip: IpAddr) -> bool {
    if self.contains(ip) {
      return true;
    }
    if let (Self::V4 { network, mask, .. }, IpAddr::V6(v6)) = (*self, ip) {
      return embedded_v4_addresses(v6)
        .into_iter()
        .flatten()
        .any(|v4| (u32::from(v4) & mask) == network);
    }
    false
  }
}

impl FromStr for IpNet {
  type Err = String;

  fn from_str(raw: &str) -> Result<Self, Self::Err> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
      return Err("empty CIDR".to_owned());
    }
    if let Some((addr_str, prefix_str)) = trimmed.split_once('/') {
      let addr: IpAddr = addr_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid IP address in CIDR `{trimmed}`"))?;
      let prefix: u8 = prefix_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid prefix length in CIDR `{trimmed}`"))?;
      match addr {
        IpAddr::V4(v4) => Self::new_v4(v4, prefix),
        IpAddr::V6(v6) => Self::new_v6(v6, prefix),
      }
    } else {
      let addr: IpAddr = trimmed
        .parse()
        .map_err(|_| format!("invalid IP address or CIDR `{trimmed}`"))?;
      match addr {
        IpAddr::V4(v4) => Self::new_v4(v4, 32),
        IpAddr::V6(v6) => Self::new_v6(v6, 128),
      }
    }
  }
}

impl fmt::Display for IpNet {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match *self {
      Self::V4 { network, prefix, .. } => write!(f, "{}/{prefix}", Ipv4Addr::from(network)),
      Self::V6 { network, prefix, .. } => write!(f, "{}/{prefix}", Ipv6Addr::from(network)),
    }
  }
}

/// Extracts any IPv4 addresses embedded inside IPv4-mapped (`::ffff:0:0/96`
/// mapped), deprecated IPv4-compatible (`::/96`), RFC 2765 SIIT
/// (`::ffff:0:0/96`), NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`), or 6to4
/// (`2002::/16`) IPv6 addresses.
fn embedded_v4_addresses(v6: Ipv6Addr) -> [Option<Ipv4Addr>; 4] {
  if let Some(v4) = v6.to_ipv4_mapped() {
    return [Some(v4), None, None, None];
  }
  let o = v6.octets();
  match v6.segments() {
    [0, 0, 0, 0, 0, 0, hi, lo] if hi != 0 || lo > 1 => {
      [Some(Ipv4Addr::new(o[12], o[13], o[14], o[15])), None, None, None]
    },
    [0, 0, 0, 0, 0xffff, 0, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => {
      [Some(Ipv4Addr::new(o[12], o[13], o[14], o[15])), None, None, None]
    },
    [0x64, 0xff9b, 1, ..] => [
      Some(Ipv4Addr::new(o[6], o[7], o[9], o[10])),
      Some(Ipv4Addr::new(o[7], o[9], o[10], o[11])),
      Some(Ipv4Addr::new(o[9], o[10], o[11], o[12])),
      Some(Ipv4Addr::new(o[12], o[13], o[14], o[15])),
    ],
    [0x2002, ..] => [Some(Ipv4Addr::new(o[2], o[3], o[4], o[5])), None, None, None],
    _ => [None, None, None, None],
  }
}

/// Returns `true` if `ip` is a known cloud instance metadata endpoint (IMDS),
/// including IPv4-mapped, NAT64, or 6to4 IPv6 encodings of those addresses.
#[must_use]
pub fn is_metadata_ip(ip: IpAddr) -> bool {
  match ip {
    IpAddr::V4(v4) => METADATA_V4.contains(&v4),
    IpAddr::V6(v6) => {
      if METADATA_V6.contains(&v6) {
        return true;
      }
      embedded_v4_addresses(v6)
        .into_iter()
        .flatten()
        .any(|v4| METADATA_V4.contains(&v4))
    },
  }
}

/// Normalizes a hostname or `*.suffix` allowlist entry (trimmed, lowercase,
/// without trailing dot).
#[must_use]
pub fn normalize_host_pattern(raw: &str) -> String {
  raw.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Granular outbound SSRF egress policy.
///
/// Evaluation order for every destination IP:
/// 1. Cloud metadata IPs (`169.254.169.254`, `169.254.170.2`, `100.100.100.200`,
///    `fd00:ec2::254`, and IPv6 translations) are **always denied** unless
///    `allow_metadata` is `true`.
/// 2. `deny_cidrs` are **always denied**, overriding `allow_private`,
///    `allow_cidrs`, `allow_hosts`, and public ranges.
/// 3. Public internet IPs ([`is_public`]) are allowed.
/// 4. Private/loopback/link-local IPs are allowed only if `allow_private` is
///    `true`, the IP falls in `allow_cidrs`, or the requested hostname matches
///    `allow_hosts`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EgressPolicy {
  pub allow_private: bool,
  pub allow_metadata: bool,
  pub allow_cidrs: Vec<IpNet>,
  pub allow_hosts: Vec<String>,
  pub deny_cidrs: Vec<IpNet>,
}

impl EgressPolicy {
  /// Backwards-compatible constructor matching the legacy `allow_private: bool`
  /// flag while keeping cloud metadata IPs denied by default.
  #[must_use]
  pub fn from_allow_private(allow_private: bool) -> Self {
    Self {
      allow_private,
      allow_metadata: false,
      allow_cidrs: Vec::new(),
      allow_hosts: Vec::new(),
      deny_cidrs: Vec::new(),
    }
  }

  /// Policy for operator-configured server AI base URLs (`FERRICHECK_AI_BASE_URL`):
  /// allows private/loopback/`host.docker.internal` targets (such as local Ollama
  /// or vLLM) while preserving any runtime `deny_cidrs` and refusing cloud
  /// metadata endpoints unless `allow_metadata` is explicitly enabled.
  #[must_use]
  pub fn operator_ai(allow_metadata: bool) -> Self {
    let deny_cidrs = RUNTIME_POLICY
      .get()
      .map_or_else(Vec::new, |policy| policy.deny_cidrs.clone());
    Self {
      allow_private: true,
      allow_metadata,
      allow_cidrs: Vec::new(),
      allow_hosts: Vec::new(),
      deny_cidrs,
    }
  }

  /// Derives an operator AI policy from an existing [`EgressPolicy`], allowing
  /// private/loopback targets while preserving `deny_cidrs` and gating cloud
  /// metadata IPs on `allow_metadata`.
  #[must_use]
  pub fn for_operator_ai(&self, allow_metadata: bool) -> Self {
    Self {
      allow_private: true,
      allow_metadata,
      allow_cidrs: Vec::new(),
      allow_hosts: Vec::new(),
      deny_cidrs: self.deny_cidrs.clone(),
    }
  }

  /// Whether `host` matches any case-insensitive exact name or `*.suffix`
  /// entry in [`Self::allow_hosts`].
  #[must_use]
  pub fn host_allowed(&self, host: &str) -> bool {
    let normalized = normalize_host_pattern(host);
    if normalized.is_empty() {
      return false;
    }
    self.allow_hosts.iter().any(|pattern| {
      let pat = normalize_host_pattern(pattern);
      if pat.is_empty() {
        return false;
      }
      if let Some(suffix) = pat.strip_prefix("*.") {
        !suffix.is_empty() && normalized.len() > suffix.len() + 1 && normalized.ends_with(&format!(".{suffix}"))
      } else {
        normalized == pat
      }
    })
  }

  /// Checks whether `ip` (optionally resolved from `host`) is permitted under
  /// this policy.
  pub fn check_ip(&self, ip: IpAddr, host: Option<&str>) -> Result<(), String> {
    if !self.allow_metadata && is_metadata_ip(ip) {
      return Err(format!("{ip} is a cloud metadata address"));
    }
    if self.deny_cidrs.iter().any(|net| net.contains_for_deny(ip)) {
      return Err(format!("{ip} is denied by egress policy"));
    }
    if is_public(ip) {
      return Ok(());
    }
    if self.allow_private {
      return Ok(());
    }
    if self.allow_cidrs.iter().any(|net| net.contains(ip)) {
      return Ok(());
    }
    if host.is_some_and(|h| self.host_allowed(h)) {
      return Ok(());
    }
    Err(format!("{ip} is a private address"))
  }

  /// Whether `url` is explicitly permitted to use non-TLS `http://` (private
  /// egress enabled, host in `allow_hosts`, or IP literal permitted by
  /// `allow_cidrs`).
  #[must_use]
  pub fn allows_plaintext_http(&self, url: &url::Url) -> bool {
    if self.allow_private {
      return true;
    }
    match url.host() {
      Some(url::Host::Ipv4(ip)) => self.allow_cidrs.iter().any(|net| net.contains(IpAddr::V4(ip))),
      Some(url::Host::Ipv6(ip)) => self.allow_cidrs.iter().any(|net| net.contains(IpAddr::V6(ip))),
      Some(url::Host::Domain(domain)) => self.host_allowed(domain),
      None => false,
    }
  }

  fn is_unrestricted(&self) -> bool {
    self.allow_private && self.allow_metadata && self.deny_cidrs.is_empty()
  }
}

#[derive(Debug, Clone)]
struct PolicyResolver {
  policy: Arc<EgressPolicy>,
}

impl Resolve for PolicyResolver {
  fn resolve(&self, name: Name) -> Resolving {
    let policy = Arc::clone(&self.policy);
    Box::pin(async move {
      let host_name = name.as_str().to_owned();
      let lookup = format!("{host_name}:0");
      let mut allowed = Vec::new();
      let mut last_refusal = None;
      for addr in tokio::net::lookup_host(lookup).await? {
        match policy.check_ip(addr.ip(), Some(&host_name)) {
          Ok(()) => allowed.push(addr),
          Err(why) => last_refusal = Some(why),
        }
      }
      if allowed.is_empty() {
        let message = match last_refusal {
          Some(detail) => format!("{host_name} resolves only to private addresses ({detail})"),
          None => format!("{host_name} resolves only to private addresses"),
        };
        return Err(message.into());
      }
      let addrs: Addrs = Box::new(allowed.into_iter());
      Ok(addrs)
    })
  }
}

/// Refuses a URL whose host is a disallowed IP address (private, denied CIDR,
/// or cloud metadata), for validating an address when it is saved; domain
/// names are judged when they are resolved.
pub fn check_url(url: &str, allow_private: bool) -> Result<(), String> {
  let policy = effective_policy(allow_private);
  check_url_with_policy(url, &policy)
}

/// Like [`check_url`], evaluated against an explicit [`EgressPolicy`].
pub fn check_url_with_policy(url: &str, policy: &EgressPolicy) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
  check_parsed(&parsed, policy)
}

fn check_parsed(url: &url::Url, policy: &EgressPolicy) -> Result<(), String> {
  match url.host() {
    Some(url::Host::Ipv4(ip)) => policy.check_ip(IpAddr::V4(ip), None),
    Some(url::Host::Ipv6(ip)) => policy.check_ip(IpAddr::V6(ip), None),
    Some(url::Host::Domain(_)) => Ok(()),
    None => Err("URL has no host".to_owned()),
  }
}

/// Why a request through [`Egress`] did not get an answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
  /// The URL names a refused address; nothing was sent.
  #[error("{0}")]
  Refused(String),
  #[error(transparent)]
  Request(#[from] reqwest::Error),
}

/// Why reading a bounded response body failed.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
  /// The response body exceeded `max_bytes`.
  #[error("response body exceeds maximum size of {max_bytes} bytes")]
  TooLarge { max_bytes: usize },
  #[error(transparent)]
  Request(#[from] reqwest::Error),
}

/// A client that enforces [`EgressPolicy`] at both IP-literal validation and
/// DNS resolution time: redirects are never followed and no proxy from the
/// environment is used, since a proxy would resolve names itself.
#[derive(Clone)]
pub struct Egress {
  client: reqwest::Client,
  policy: Arc<EgressPolicy>,
}

impl Egress {
  pub fn new(allow_private: bool) -> reqwest::Result<Self> {
    Self::with_policy(effective_policy(allow_private))
  }

  /// Builds an [`Egress`] client enforcing an explicit [`EgressPolicy`].
  pub fn with_policy(policy: EgressPolicy) -> reqwest::Result<Self> {
    let policy = Arc::new(policy);
    Ok(Self {
      client: builder(Arc::clone(&policy)).build()?,
      policy,
    })
  }

  /// The same client, trusting the certificate authorities in `pem` beside
  /// the public ones: a secret store on a network with its own.
  pub fn trusting(allow_private: bool, pem: &[u8]) -> reqwest::Result<Self> {
    Self::trusting_with_policy(effective_policy(allow_private), pem)
  }

  /// Like [`Self::trusting`], with an explicit [`EgressPolicy`].
  pub fn trusting_with_policy(policy: EgressPolicy, pem: &[u8]) -> reqwest::Result<Self> {
    let policy = Arc::new(policy);
    Ok(Self {
      client: builder(Arc::clone(&policy))
        .tls_certs_merge(reqwest::Certificate::from_pem_bundle(pem)?)
        .build()?,
      policy,
    })
  }

  /// The active policy enforced by this client.
  #[must_use]
  pub fn policy(&self) -> &EgressPolicy {
    &self.policy
  }

  /// A client that refuses private addresses but resolves `name` to
  /// `address`, which may be private: a test's stand-in for a public host.
  #[cfg(test)]
  pub(crate) fn resolving(name: &str, address: SocketAddr) -> Self {
    let policy = Arc::new(EgressPolicy::from_allow_private(false));
    Self {
      client: builder(Arc::clone(&policy)).resolve(name, address).build().unwrap(),
      policy,
    }
  }

  pub fn get(&self, url: impl IntoUrl) -> RequestBuilder {
    self.request(Method::GET, url)
  }

  pub fn post(&self, url: impl IntoUrl) -> RequestBuilder {
    self.request(Method::POST, url)
  }

  pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
    RequestBuilder {
      egress: self.clone(),
      inner: self.client.request(method, url),
    }
  }

  /// Sends `request` once its URL passes the address check.
  pub async fn execute(&self, request: reqwest::Request) -> Result<reqwest::Response, Error> {
    check_parsed(request.url(), &self.policy).map_err(Error::Refused)?;
    Ok(self.client.execute(request).await?)
  }

  /// Streams `response` up to `max_bytes`, failing with [`ReadError::TooLarge`]
  /// and dropping the response immediately if the body exceeds `max_bytes`.
  pub async fn read_limited(mut response: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, ReadError> {
    const MAX_INITIAL_ALLOC: usize = 64 * 1024;
    let initial = response
      .content_length()
      .and_then(|n| usize::try_from(n).ok())
      .unwrap_or(0)
      .min(max_bytes)
      .min(MAX_INITIAL_ALLOC);
    let mut out = Vec::with_capacity(initial);
    while let Some(chunk) = response.chunk().await? {
      if chunk.len() > max_bytes.saturating_sub(out.len()) {
        return Err(ReadError::TooLarge { max_bytes });
      }
      out.extend_from_slice(&chunk);
    }
    Ok(out)
  }

  /// Streams up to `max_bytes` from `response`, returning `(bytes, truncated)`
  /// and dropping the response immediately once the cap is exceeded.
  pub async fn read_limited_prefix(
    mut response: reqwest::Response,
    max_bytes: usize,
  ) -> Result<(Vec<u8>, bool), reqwest::Error> {
    const MAX_INITIAL_ALLOC: usize = 64 * 1024;
    let initial = response
      .content_length()
      .and_then(|n| usize::try_from(n).ok())
      .unwrap_or(0)
      .min(max_bytes)
      .min(MAX_INITIAL_ALLOC);
    let mut out = Vec::with_capacity(initial);
    let mut truncated = false;
    while let Some(chunk) = response.chunk().await? {
      let remaining = max_bytes.saturating_sub(out.len());
      if chunk.len() > remaining {
        out.extend_from_slice(&chunk[..remaining]);
        truncated = true;
        break;
      }
      out.extend_from_slice(&chunk);
    }
    Ok((out, truncated))
  }

  /// Streams up to `max_bytes` from `response` as lossy UTF-8 text, returning
  /// `(text, truncated)`.
  pub async fn read_limited_lossy_utf8(
    response: reqwest::Response,
    max_bytes: usize,
  ) -> Result<(String, bool), reqwest::Error> {
    let (bytes, truncated) = Self::read_limited_prefix(response, max_bytes).await?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
  }
}

/// A request being built for [`Egress`], checked when it is sent.
pub struct RequestBuilder {
  egress: Egress,
  inner: reqwest::RequestBuilder,
}

impl RequestBuilder {
  #[must_use]
  pub fn header<K, V>(self, name: K, value: V) -> Self
  where
    reqwest::header::HeaderName: TryFrom<K>,
    <reqwest::header::HeaderName as TryFrom<K>>::Error: Into<http::Error>,
    reqwest::header::HeaderValue: TryFrom<V>,
    <reqwest::header::HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
  {
    self.map(|inner| inner.header(name, value))
  }

  #[must_use]
  pub fn bearer_auth(self, token: impl fmt::Display) -> Self {
    self.map(|inner| inner.bearer_auth(token))
  }

  #[must_use]
  pub fn basic_auth(self, username: impl fmt::Display, password: Option<impl fmt::Display>) -> Self {
    self.map(|inner| inner.basic_auth(username, password))
  }

  #[must_use]
  pub fn body(self, body: impl Into<reqwest::Body>) -> Self {
    self.map(|inner| inner.body(body))
  }

  #[must_use]
  pub fn json<T: serde::Serialize + ?Sized>(self, json: &T) -> Self {
    self.map(|inner| inner.json(json))
  }

  #[must_use]
  pub fn form<T: serde::Serialize + ?Sized>(self, form: &T) -> Self {
    self.map(|inner| inner.form(form))
  }

  #[must_use]
  pub fn timeout(self, timeout: Duration) -> Self {
    self.map(|inner| inner.timeout(timeout))
  }

  fn map(self, change: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Self {
    Self {
      egress: self.egress,
      inner: change(self.inner),
    }
  }

  pub async fn send(self) -> Result<reqwest::Response, Error> {
    let request = self.inner.build()?;
    self.egress.execute(request).await
  }
}

fn builder(policy: Arc<EgressPolicy>) -> reqwest::ClientBuilder {
  let builder = reqwest::Client::builder()
    .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .timeout(Duration::from_secs(15))
    .no_proxy()
    // A redirect would be followed without the address check on its target
    // being visible here; webhooks have no business redirecting.
    .redirect(reqwest::redirect::Policy::none());
  if policy.is_unrestricted() {
    builder
  } else {
    builder.dns_resolver(Arc::new(PolicyResolver { policy }))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn literal_hosts_are_checked() {
    assert!(check_url("https://169.254.169.254/latest", false).is_err());
    assert!(check_url("https://[::1]/", false).is_err());
    assert!(check_url("https://[64:ff9b::a9fe:a9fe]/", false).is_err());
    assert!(check_url("https://hooks.example.com/x", false).is_ok());
    assert!(check_url("http://127.0.0.1:9/x", true).is_ok());
  }

  #[test]
  fn imds_is_blocked_even_with_allow_private_true() {
    let allow_private = EgressPolicy::from_allow_private(true);
    for url in [
      "http://169.254.169.254/latest/meta-data/",
      "http://169.254.170.2/v2/credentials",
      "http://169.254.170.23/v1/credentials",
      "http://100.100.100.200/latest/meta-data/",
      "http://[fd00:ec2::254]/latest/meta-data/",
      "http://[fd00:ec2::23]/v1/credentials",
      "http://[::ffff:169.254.169.254]/latest/meta-data/",
      "http://[::169.254.169.254]/latest/meta-data/",
      "http://[::ffff:0:169.254.169.254]/latest/meta-data/",
      "http://[64:ff9b::a9fe:a9fe]/latest/meta-data/",
      "http://[2002:a9fe:a9fe::]/latest/meta-data/",
    ] {
      let err = check_url_with_policy(url, &allow_private).unwrap_err();
      assert!(err.contains("metadata"), "{url}: {err}");
    }
    // Non-metadata private addresses are still allowed when allow_private=true.
    assert!(check_url_with_policy("http://127.0.0.1:11434/v1", &allow_private).is_ok());
    assert!(check_url_with_policy("http://10.0.0.5:8080/hook", &allow_private).is_ok());

    // Explicit allow_metadata=true lifts the IMDS hard-deny.
    let with_metadata = EgressPolicy {
      allow_private: true,
      allow_metadata: true,
      ..EgressPolicy::default()
    };
    assert!(check_url_with_policy("http://169.254.169.254/latest/meta-data/", &with_metadata).is_ok());
    assert!(check_url_with_policy("http://[fd00:ec2::254]/latest/meta-data/", &with_metadata).is_ok());
  }

  #[test]
  fn allow_cidrs_permits_target_subnet_while_blocking_others_and_imds() {
    let policy = EgressPolicy {
      allow_private: false,
      allow_metadata: false,
      allow_cidrs: vec!["10.0.0.0/8".parse().unwrap(), "fd12:3456::/32".parse().unwrap()],
      allow_hosts: Vec::new(),
      deny_cidrs: Vec::new(),
    };

    assert!(check_url_with_policy("http://10.0.0.1/hook", &policy).is_ok());
    assert!(check_url_with_policy("http://10.255.255.254:8080/hook", &policy).is_ok());
    assert!(check_url_with_policy("http://[::ffff:10.1.2.3]/hook", &policy).is_ok());
    assert!(check_url_with_policy("http://[fd12:3456::42]/hook", &policy).is_ok());
    // Unlisted private networks and IMDS remain blocked.
    assert!(check_url_with_policy("http://192.168.1.1/hook", &policy).is_err());
    assert!(check_url_with_policy("http://172.16.0.1/hook", &policy).is_err());
    assert!(check_url_with_policy("http://127.0.0.1:8080/hook", &policy).is_err());
    assert!(check_url_with_policy("http://169.254.169.254/latest", &policy).is_err());
  }

  #[test]
  fn deny_cidrs_overrides_allow_cidrs_and_allow_hosts() {
    let policy = EgressPolicy {
      allow_private: false,
      allow_metadata: false,
      allow_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
      allow_hosts: vec!["host.docker.internal".to_owned(), "*.corp.internal".to_owned()],
      deny_cidrs: vec!["10.0.1.0/24".parse().unwrap(), "192.168.65.0/24".parse().unwrap()],
    };

    // Allowed outside deny_cidrs.
    assert!(policy.check_ip("10.0.2.5".parse().unwrap(), None).is_ok());
    // Denied inside deny_cidrs even though 10.0.0.0/8 is allowed.
    let err = policy.check_ip("10.0.1.5".parse().unwrap(), None).unwrap_err();
    assert!(err.contains("denied"), "{err}");
    // NAT64/mapped/v4-compatible/SIIT forms of denied IPv4 are also denied.
    assert!(policy.check_ip("::ffff:10.0.1.5".parse().unwrap(), None).is_err());
    assert!(policy.check_ip("::10.0.1.5".parse().unwrap(), None).is_err());
    assert!(policy.check_ip("::ffff:0:10.0.1.5".parse().unwrap(), None).is_err());
    assert!(policy.check_ip("64:ff9b::0a00:0105".parse().unwrap(), None).is_err());

    // Operator AI policy derived from runtime policy preserves deny_cidrs while
    // allowing non-denied private targets and blocking IMDS (including EKS Pod Identity).
    let operator = policy.for_operator_ai(false);
    assert!(operator.allow_private);
    assert!(!operator.allow_metadata);
    assert!(operator.check_ip("10.0.1.5".parse().unwrap(), None).is_err());
    assert!(operator.check_ip("192.168.65.2".parse().unwrap(), None).is_err());
    assert!(operator.check_ip("169.254.170.23".parse().unwrap(), None).is_err());
    assert!(operator.check_ip("fd00:ec2::23".parse().unwrap(), None).is_err());
    assert!(operator.check_ip("127.0.0.1".parse().unwrap(), None).is_ok());
    // Denied even when hostname is in allow_hosts.
    assert!(
      policy
        .check_ip("192.168.65.2".parse().unwrap(), Some("host.docker.internal"))
        .is_err()
    );
    // Allowed when hostname is in allow_hosts and IP is not in deny_cidrs or IMDS.
    assert!(
      policy
        .check_ip("192.168.10.5".parse().unwrap(), Some("host.docker.internal"))
        .is_ok()
    );
    assert!(
      policy
        .check_ip("192.168.10.5".parse().unwrap(), Some("HOST.DOCKER.INTERNAL."))
        .is_ok()
    );
    assert!(
      policy
        .check_ip("172.16.0.10".parse().unwrap(), Some("api.corp.internal"))
        .is_ok()
    );
    // Wildcard does not match apex or partial label suffix.
    assert!(
      policy
        .check_ip("172.16.0.10".parse().unwrap(), Some("corp.internal"))
        .is_err()
    );
    assert!(
      policy
        .check_ip("172.16.0.10".parse().unwrap(), Some("evilcorp.internal"))
        .is_err()
    );
    // IMDS still blocked even when host is in allow_hosts.
    assert!(
      policy
        .check_ip("169.254.169.254".parse().unwrap(), Some("host.docker.internal"))
        .is_err()
    );
  }

  #[test]
  fn cidr_parser_handles_v4_v6_bare_ips_and_rejects_invalid() {
    let v4: IpNet = "10.1.2.3/8".parse().unwrap();
    assert_eq!(v4.to_string(), "10.0.0.0/8");
    let bare_v4: IpNet = "192.168.1.5".parse().unwrap();
    assert_eq!(bare_v4.to_string(), "192.168.1.5/32");
    assert!(bare_v4.contains("192.168.1.5".parse().unwrap()));
    assert!(!bare_v4.contains("192.168.1.6".parse().unwrap()));

    let v6: IpNet = "fd00:ec2::254/128".parse().unwrap();
    assert!(v6.contains("fd00:ec2::254".parse().unwrap()));
    let zero_v4: IpNet = "0.0.0.0/0".parse().unwrap();
    assert!(zero_v4.contains("8.8.8.8".parse().unwrap()));

    for bad in [
      "",
      "not-an-ip",
      "10.0.0.0/33",
      "fd00::/129",
      "10.0.0.0/-1",
      "10.0.0.0/abc",
    ] {
      assert!(bad.parse::<IpNet>().is_err(), "{bad} should fail to parse");
    }
  }

  #[tokio::test]
  async fn every_request_is_checked() {
    let egress = Egress::new(false).unwrap();
    for url in [
      "http://169.254.169.254/latest/meta-data/",
      "http://127.0.0.1:9/",
      "https://[::1]/",
      "http://10.0.0.1/hook",
    ] {
      let error = egress.get(url).send().await.unwrap_err();
      assert!(matches!(error, Error::Refused(_)), "{url}: {error}");
      let request = reqwest::Request::new(Method::POST, url.parse().unwrap());
      let error = egress.execute(request).await.unwrap_err();
      assert!(matches!(error, Error::Refused(_)), "{url}: {error}");
    }

    // Even with allow_private=true, IMDS requests are refused before sending.
    let private_egress = Egress::new(true).unwrap();
    for url in [
      "http://169.254.169.254/latest/meta-data/",
      "http://169.254.170.2/v2/credentials",
      "http://100.100.100.200/latest/meta-data/",
      "http://[fd00:ec2::254]/latest/meta-data/",
    ] {
      let error = private_egress.get(url).send().await.unwrap_err();
      assert!(matches!(error, Error::Refused(_)), "{url}: {error}");
    }
  }

  #[tokio::test]
  async fn names_resolving_privately_are_refused_unless_host_allowed() {
    let egress = Egress::new(false).unwrap();
    let error = egress.get("http://localhost:9/").send().await.unwrap_err();
    assert!(
      error.to_string().contains("private") || format!("{error:?}").contains("private"),
      "{error:?}"
    );

    // Allowlisting `localhost` via allow_hosts permits reaching a local server
    // even with allow_private=false.
    let (addr, server) = serve_once(b"ok".to_vec()).await;
    let allow_local = Egress::with_policy(EgressPolicy {
      allow_hosts: vec!["localhost".to_owned()],
      ..EgressPolicy::default()
    })
    .unwrap();
    let resp = allow_local
      .get(format!("http://localhost:{}/", addr.port()))
      .send()
      .await
      .unwrap();
    let bytes = Egress::read_limited(resp, 16).await.unwrap();
    assert_eq!(bytes, b"ok");
    server.await.unwrap();
  }

  async fn serve_once(body: Vec<u8>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut req_buf = [0_u8; 1024];
      let _ = stream.read(&mut req_buf).await;
      let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
      );
      let _ = stream.write_all(header.as_bytes()).await;
      let _ = stream.write_all(&body).await;
      let _ = stream.shutdown().await;
    });
    (addr, handle)
  }

  #[tokio::test]
  async fn read_limited_enforces_strict_cap_and_prefix_truncates() {
    let egress = Egress::new(true).unwrap();

    // Exact boundary succeeds for strict read.
    let (addr, server) = serve_once(b"12345".to_vec()).await;
    let resp = egress.get(format!("http://{addr}/")).send().await.unwrap();
    let bytes = Egress::read_limited(resp, 5).await.unwrap();
    assert_eq!(bytes, b"12345");
    server.await.unwrap();

    // Over-limit fails for strict read.
    let (addr, server) = serve_once(vec![b'a'; 1024]).await;
    let resp = egress.get(format!("http://{addr}/")).send().await.unwrap();
    let err = Egress::read_limited(resp, 100).await.unwrap_err();
    assert!(matches!(err, ReadError::TooLarge { max_bytes: 100 }), "{err:?}");
    let _ = server.await;

    // Prefix read truncates cleanly at max_bytes.
    let (addr, server) = serve_once(b"hello world".to_vec()).await;
    let resp = egress.get(format!("http://{addr}/")).send().await.unwrap();
    let (text, truncated) = Egress::read_limited_lossy_utf8(resp, 5).await.unwrap();
    assert_eq!(text, "hello");
    assert!(truncated);
    let _ = server.await;
  }
}
