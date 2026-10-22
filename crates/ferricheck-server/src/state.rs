use std::sync::Arc;

use sqlx::PgPool;

use crate::ai::Ai;
use crate::config::ServerConfig;
use crate::crypto::Crypto;
use crate::events::EventHub;
use crate::mail::Mailer;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
  pub db: PgPool,
  pub config: ServerConfig,
  pub crypto: Crypto,
  pub storage: Storage,
  pub hub: EventHub,
  pub mailer: Mailer,
  pub http: reqwest::Client,
  /// For customer-supplied URLs: refuses private addresses.
  pub egress: reqwest::Client,
  pub ai: Option<Ai>,
  pub status_cache: crate::api::status_pages::StatusCache,
  /// Sessions whose runner is connected to this replica.
  pub relay: crate::relay::Relay,
  /// CI providers' signing keys, by issuer.
  pub ci_keys: crate::federation::KeyCache,
  /// Tunnel agents connected to this replica, and the links to the
  /// replicas holding the others.
  pub tunnels: crate::tunnel::Tunnels,
  /// Cancelled on shutdown, so long-lived streams end and the server can drain.
  pub shutdown: tokio_util::sync::CancellationToken,
}

impl std::ops::Deref for AppState {
  type Target = Inner;
  fn deref(&self) -> &Inner {
    &self.0
  }
}

impl AppState {
  pub fn new(db: PgPool, config: ServerConfig) -> anyhow::Result<Self> {
    let crypto = Crypto::from_base64(&config.secret_key)?;
    let storage = Storage::from_url(&config.storage)?;
    let mailer = Mailer::new(config.smtp_url.as_deref(), &config.mail_from)?;
    let http = reqwest::Client::builder()
      .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
      .timeout(std::time::Duration::from_secs(30))
      .build()?;
    let egress = crate::egress::client(config.allow_private_egress)?;
    let ai = config
      .anthropic_api_key
      .clone()
      .map(|key| Ai::new(http.clone(), &config.ai_url, key, config.ai_model.clone()));
    Ok(Self(Arc::new(Inner {
      db,
      config,
      crypto,
      storage,
      hub: EventHub::new(),
      mailer,
      http,
      egress,
      ai,
      status_cache: parking_lot::Mutex::default(),
      relay: crate::relay::Relay::new()?,
      ci_keys: crate::federation::KeyCache::default(),
      tunnels: crate::tunnel::Tunnels::default(),
      shutdown: tokio_util::sync::CancellationToken::new(),
    })))
  }
}
