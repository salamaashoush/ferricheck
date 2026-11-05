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
}
