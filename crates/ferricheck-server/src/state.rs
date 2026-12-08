use std::sync::Arc;

use sqlx::PgPool;

use crate::ai::Ai;
use crate::config::ServerConfig;
use crate::crypto::{Crypto, OrgKeys};
use crate::events::EventHub;
use crate::mail::Mailer;
use crate::storage::Storage;

/// What every request and background loop shares, and the pool it reads
/// and writes through: the API's in a request, the background loops' in
/// a loop (`AppState::background`).
#[derive(Clone)]
pub struct AppState {
  pub db: PgPool,
  inner: Arc<Inner>,
}

pub struct Inner {
  api: PgPool,
  background: PgPool,
  /// The pool runners' claims take: a claim's plan and the memory it
  /// worked in stay with the backend that ran it, so only these hold them.
  pub claims: PgPool,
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
  pub ai: Ai,
  /// The application's routes, for the built-in agent, which calls them
  /// in-process as a client of the API would. Weak, since the routes hold
  /// this state: a strong reference would be a cycle nothing ever drops.
  pub app: std::sync::OnceLock<std::sync::Weak<axum::Router>>,
  pub billing: crate::billing::Billing,
  /// Paging by SMS and voice call, when Twilio is configured.
  pub twilio: Option<crate::phone::Twilio>,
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
    &self.inner
  }
}

impl AppState {
  /// One pool for requests and background loops alike, as tests run.
  pub fn new(db: PgPool, config: ServerConfig) -> anyhow::Result<Self> {
    Self::with_pools(db.clone(), db.clone(), db, config)
  }

  /// The application's routes while the server that built them runs.
  pub fn routes(&self) -> Option<axum::Router> {
    self
      .app
      .get()
      .and_then(std::sync::Weak::upgrade)
      .map(|app| (*app).clone())
  }

  /// The same state reading and writing through the background loops'
  /// pool.
  #[must_use]
  pub fn background(&self) -> Self {
    Self {
      db: self.inner.background.clone(),
      inner: self.inner.clone(),
    }
  }

  /// The API's pool, the background loops' and the claims', by name.
  #[must_use]
  pub fn pools(&self) -> [(&'static str, PgPool); 3] {
    [
      ("api", self.inner.api.clone()),
      ("background", self.inner.background.clone()),
      ("claims", self.inner.claims.clone()),
    ]
  }

  /// Whether commercial plan limits are active on this server.
  #[must_use]
  pub fn plans_active(&self) -> bool {
    self.config.plans_active()
  }

  /// Whether outbound email delivery is enabled on this server.
  #[must_use]
  pub fn email_enabled(&self) -> bool {
    self.mailer.configured()
  }

  /// The limits in force for an organization on `plan`: unrestricted
  /// self-hosted limits when commercial plans are disabled, otherwise the
  /// plan catalogue's limits.
  #[must_use]
  pub fn effective_limits(&self, plan: &str) -> crate::plans::Limits {
    if self.plans_active() {
      crate::plans::limits(plan)
    } else {
      crate::plans::unrestricted(self.config.retention_days)
    }
  }

  pub fn with_pools(db: PgPool, background: PgPool, claims: PgPool, config: ServerConfig) -> anyhow::Result<Self> {
    let crypto = Crypto::new(&config.secret_key, &config.secret_keys_previous)?;
    let keys = OrgKeys::new(db.clone(), crypto.clone());
    let storage = Storage::from_url(&config.storage)?;
    let mailer = Mailer::new(config.smtp_url.as_deref(), &config.mail_from)?;
    let http = reqwest::Client::builder()
      .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
      .timeout(std::time::Duration::from_secs(30))
      .build()?;
    let egress = crate::egress::Egress::new(config.allow_private_egress)?;
    let ai = Ai::new(http.clone(), egress.clone(), db.clone(), keys.clone(), &config);
    let billing = crate::billing::Billing::new(http.clone(), &config);
    let twilio = crate::phone::Twilio::from_config(http.clone(), &config.twilio);
    Ok(Self {
      db: db.clone(),
      inner: Arc::new(Inner {
        api: db,
        background,
        claims,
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
        app: std::sync::OnceLock::new(),
        billing,
        twilio,
        status_cache: parking_lot::Mutex::default(),
        relay: crate::relay::Relay::new()?,
        ci_keys: crate::federation::KeyCache::default(),
        tunnels: crate::tunnel::Tunnels::default(),
        shutdown: tokio_util::sync::CancellationToken::new(),
      }),
    })
  }
}

#[cfg(test)]
mod tests {
  use clap::Parser;

  use super::AppState;
  use crate::api::meta::MetaResponse;
  use crate::config::ServerConfig;
  use crate::plans::{Allowance, Plan};

  #[derive(Parser)]
  struct Wrapper {
    #[command(flatten)]
    server: ServerConfig,
  }

  fn test_state(extra: &[&str]) -> AppState {
    let mut args = vec![
      "ferricheck-server",
      "--database-url",
      "postgres://unused/unused",
      "--secret-key",
      "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      "--storage",
      "file:///tmp/ferricheck-state-test",
    ];
    args.extend_from_slice(extra);
    let mut config = Wrapper::try_parse_from(args).unwrap().server;
    // Isolate unit tests from ambient `.env` values loaded by parallel `#[sqlx::test]` cases.
    if !extra.contains(&"--smtp-url") {
      config.smtp_url = None;
    }
    if !extra.contains(&"--stripe-secret-key") {
      config.stripe_secret_key = None;
    }
    if !extra.contains(&"--anthropic-api-key") {
      config.anthropic_api_key = None;
    }
    if !extra.contains(&"--plans-enabled") {
      config.plans_enabled = None;
    }
    let pool = sqlx::PgPool::connect_lazy("postgres://unused/unused").unwrap();
    AppState::new(pool, config).unwrap()
  }

  #[tokio::test]
  async fn effective_limits_switch_between_self_hosted_and_cloud() {
    let self_hosted = test_state(&["--retention-days", "180"]);
    let limits = self_hosted.effective_limits("free");
    assert_eq!(limits.retention_days, 180);
    assert_eq!(limits.trace, Allowance::Always);
    assert_eq!(limits.video, Allowance::Always);
    assert!(limits.max_custom_roles > 0);
    assert!(limits.max_checks > Plan::Free.limits().max_checks);

    let meta = MetaResponse::from_state(&self_hosted, true);
    assert_eq!(meta.edition, "self_hosted");
    assert!(!meta.plans);
    assert!(!meta.billing);
    assert!(meta.needs_setup);
    assert!(!meta.email);
    assert!(!meta.ai);
    assert!(!meta.phone_paging);

    let cloud = test_state(&["--stripe-secret-key", "sk_live_test"]);
    let cloud_limits = cloud.effective_limits("free");
    let cloud_meta = MetaResponse::from_state(&cloud, false);
    if cfg!(feature = "cloud") {
      assert_eq!(cloud_limits.max_checks, Plan::Free.limits().max_checks);
      assert_eq!(cloud_limits.max_custom_roles, 0);
      assert_eq!(cloud_meta.edition, "cloud");
      assert!(cloud_meta.plans);
    } else {
      assert!(cloud_limits.max_checks > Plan::Free.limits().max_checks);
      assert_eq!(cloud_meta.edition, "self_hosted");
      assert!(!cloud_meta.plans);
    }
  }
}
