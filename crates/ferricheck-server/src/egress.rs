//! The HTTP client for customer-supplied URLs: webhooks, channels, OTLP
//! collectors, push endpoints, status subscribers, secret stores, OAuth
//! client metadata and identity providers. It resolves names itself and
//! refuses private, loopback and link-local addresses, so none of them can
//! be pointed at the control plane's own network or a cloud metadata
//! endpoint. Checking the URL's host string is not enough: the name can
//! resolve anywhere, and resolve differently on the second lookup. Hosts
//! written as an IP address never reach the resolver, so [`Egress`] checks
//! every request's URL itself before sending it, whoever built the URL.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{IntoUrl, Method};

#[derive(Debug, Clone, Copy)]
struct PublicOnly;

impl Resolve for PublicOnly {
  fn resolve(&self, name: Name) -> Resolving {
    Box::pin(async move {
      let host = format!("{}:0", name.as_str());
      let addresses: Vec<SocketAddr> = tokio::net::lookup_host(host)
        .await?
        .filter(|addr| is_public(addr.ip()))
        .collect();
      if addresses.is_empty() {
        return Err(format!("{} resolves only to private addresses", name.as_str()).into());
      }
      Ok(Box::new(addresses.into_iter()) as Addrs)
    })
  }
}

pub use ferricheck_core::net::is_public;

/// Refuses a URL whose host is a private IP address, for validating an
/// address when it is saved; names are judged when they are resolved.
pub fn check_url(url: &str, allow_private: bool) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
  check_parsed(&parsed, allow_private)
}

fn check_parsed(url: &url::Url, allow_private: bool) -> Result<(), String> {
  if allow_private {
    return Ok(());
  }
  let literal = match url.host() {
    Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
    Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
    Some(url::Host::Domain(_)) => None,
    None => return Err("URL has no host".to_owned()),
  };
  match literal {
    Some(ip) if !is_public(ip) => Err(format!("{ip} is a private address")),
    _ => Ok(()),
  }
}

/// Why a request through [`Egress`] did not get an answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
  /// The URL names a private address; nothing was sent.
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

/// A client that cannot reach a private address unless the operator allows
/// it: names resolve through [`PublicOnly`], IP-literal hosts are checked
/// before each request, redirects are never followed and no proxy from the
/// environment is used, since a proxy would resolve names itself.
#[derive(Clone)]
pub struct Egress {
  client: reqwest::Client,
  allow_private: bool,
}

impl Egress {
  pub fn new(allow_private: bool) -> reqwest::Result<Self> {
    Ok(Self {
      client: builder(allow_private).build()?,
      allow_private,
    })
  }

  /// The same client, trusting the certificate authorities in `pem` beside
  /// the public ones: a secret store on a network with its own.
  pub fn trusting(allow_private: bool, pem: &[u8]) -> reqwest::Result<Self> {
    Ok(Self {
      client: builder(allow_private)
        .tls_certs_merge(reqwest::Certificate::from_pem_bundle(pem)?)
        .build()?,
      allow_private,
    })
  }

  /// A client that refuses private addresses but resolves `name` to
  /// `address`, which may be private: a test's stand-in for a public host.
  #[cfg(test)]
  pub(crate) fn resolving(name: &str, address: SocketAddr) -> Self {
    Self {
      client: builder(false).resolve(name, address).build().unwrap(),
      allow_private: false,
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
    check_parsed(request.url(), self.allow_private).map_err(Error::Refused)?;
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
  pub fn bearer_auth(self, token: impl std::fmt::Display) -> Self {
    self.map(|inner| inner.bearer_auth(token))
  }

  #[must_use]
  pub fn basic_auth(self, username: impl std::fmt::Display, password: Option<impl std::fmt::Display>) -> Self {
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

fn builder(allow_private: bool) -> reqwest::ClientBuilder {
  let builder = reqwest::Client::builder()
    .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .timeout(Duration::from_secs(15))
    .no_proxy()
    // A redirect would be followed without the address check on its target
    // being visible here; webhooks have no business redirecting.
    .redirect(reqwest::redirect::Policy::none());
  if allow_private {
    builder
  } else {
    builder.dns_resolver(Arc::new(PublicOnly))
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
  }

  #[tokio::test]
  async fn names_resolving_privately_are_refused() {
    let egress = Egress::new(false).unwrap();
    let error = egress.get("http://localhost:9/").send().await.unwrap_err();
    assert!(
      error.to_string().contains("private") || format!("{error:?}").contains("private"),
      "{error:?}"
    );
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
