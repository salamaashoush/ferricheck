use std::sync::Arc;

use sqlx::PgPool;

use crate::ai::Ai;
use crate::config::ServerConfig;
use crate::crypto::{Crypto, OrgKeys};
use crate::events::EventHub;
use crate::mail::Mailer;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
  pub db: PgPool,
  pub config: ServerConfig,
  pub crypto: Crypto,
  /// Each organization's data key, which seals its values.
  pub keys: OrgKeys,
  /// ferricheck's signing key as an OIDC issuer for secret stores.
  pub issuer: crate::issuer::Issuer,
  /// The web push signing key.
  pub push: crate::notify::push::WebPush,
  /// Values fetched from secret stores lately.
  pub stores: crate::stores::StoreCache,
  pub storage: Storage,
  pub hub: EventHub,
  pub mailer: Mailer,
  pub http: reqwest::Client,
  /// For customer-supplied URLs: refuses private addresses.
  pub egress: crate::egress::Egress,
  pub ai: Option<Ai>,
  pub status_cache: crate::api::status::StatusCache,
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
    let crypto = Crypto::new(&config.secret_key, &config.secret_keys_previous)?;
    let keys = OrgKeys::new(db.clone(), crypto.clone());
    let storage = Storage::from_url(&config.storage)?;
    let mailer = Mailer::new(config.smtp_url.as_deref(), &config.mail_from)?;
    let http = reqwest::Client::builder()
      .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
      .timeout(std::time::Duration::from_secs(30))
      .build()?;
    let egress = crate::egress::Egress::new(config.allow_private_egress)?;
    let ai = config
      .anthropic_api_key
      .clone()
      .map(|key| Ai::new(http.clone(), &config.ai_url, key, config.ai_model.clone()));
    Ok(Self(Arc::new(Inner {
      db,
      config,
      crypto,
      keys,
      issuer: crate::issuer::Issuer::default(),
      push: crate::notify::push::WebPush::default(),
      stores: crate::stores::StoreCache::default(),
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
