//! An HTTP client for customer-supplied URLs (webhooks). It resolves names
//! itself and refuses private, loopback and link-local addresses, so a
//! webhook cannot be pointed at the control plane's own network or a cloud
//! metadata endpoint. Checking the URL's host string is not enough: the name
//! can resolve anywhere, and resolve differently on the second lookup.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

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

/// Hosts written as an IP address never reach the resolver, so they are
/// checked here.
pub fn check_url(url: &str, allow_private: bool) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
  if allow_private {
    return Ok(());
  }
  let literal = match parsed.host() {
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

pub fn client(allow_private: bool) -> reqwest::Result<reqwest::Client> {
  builder(allow_private).build()
}

/// The same client, trusting the certificate authorities in `pem` beside
/// the public ones: a secret store on a network with its own.
pub fn client_trusting(allow_private: bool, pem: &[u8]) -> reqwest::Result<reqwest::Client> {
  builder(allow_private)
    .tls_certs_merge(reqwest::Certificate::from_pem_bundle(pem)?)
    .build()
}

fn builder(allow_private: bool) -> reqwest::ClientBuilder {
  let builder = reqwest::Client::builder()
    .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .timeout(std::time::Duration::from_secs(15))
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
    assert!(check_url("https://hooks.example.com/x", false).is_ok());
    assert!(check_url("http://127.0.0.1:9/x", true).is_ok());
  }
}
