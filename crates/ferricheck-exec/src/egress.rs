//! Per-job egress proxy settings handed to check executors and browsers.

use std::net::SocketAddr;

/// How a job's children and checks reach the egress proxy.
#[derive(Clone)]
pub struct Settings {
  pub address: SocketAddr,
  pub username: String,
  pub password: String,
}

impl std::fmt::Debug for Settings {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Settings")
      .field("address", &self.address)
      .field("password", &"<redacted>")
      .finish_non_exhaustive()
  }
}

impl Settings {
  /// The proxy as `HTTP_PROXY` and friends name one, credentials included.
  #[must_use]
  pub fn url(&self) -> String {
    format!("http://{}:{}@{}", self.username, self.password, self.address)
  }

  #[must_use]
  pub fn server(&self) -> String {
    format!("http://{}", self.address)
  }

  /// The `proxy` option of a browser context. With no bypass, loopback
  /// leaves through it too, so a tunnel reaching `localhost` on its far
  /// side works.
  #[must_use]
  pub fn context_proxy(&self) -> serde_json::Value {
    serde_json::json!({
      "server": self.server(),
      "username": self.username,
      "password": self.password,
    })
  }
}
