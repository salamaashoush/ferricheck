//! Billing through Stripe. The plan catalogue's prices come from Stripe
//! (`catalogue`), an organization's plan from its subscription as Stripe
//! reports it (`subscription`), what it used from the hourly usage rollup
//! and the model calls it made (`meter`, `agent`), and each closed hour of
//! browser time and of the agent's cost past its credit is reported to
//! Stripe exactly once (`report`). A server without Stripe configured does none of
//! it: plans are whatever an operator assigned and nothing is metered
//! against an allowance.

pub mod agent;
pub mod catalogue;
pub mod meter;
pub mod report;
pub mod stripe;
pub mod subscription;

use std::sync::Arc;
use std::time::{Duration, Instant};

use catalogue::{Catalogue, Configured};
use stripe::Stripe;

use crate::cloud::plans::Plan;
use crate::config::ServerConfig;

/// How long prices read from Stripe are served before they are read again.
const FRESH: Duration = Duration::from_secs(600);
/// How soon a failed read is tried again.
const RETRY: Duration = Duration::from_secs(30);

pub struct StripeBilling {
  stripe: Option<Stripe>,
  webhook_secret: Option<String>,
  configured: Vec<Configured>,
  agent_price: Option<String>,
  pub trial_days: u32,
  cached: tokio::sync::Mutex<Cached>,
}

#[derive(Default)]
struct Cached {
  catalogue: Option<Arc<Catalogue>>,
  read_at: Option<Instant>,
  tried_at: Option<Instant>,
}

impl StripeBilling {
  #[must_use]
  pub fn new(http: reqwest::Client, config: &ServerConfig) -> Self {
    let plan = |plan, base: &Option<String>, usage: &Option<String>| {
      Some(Configured {
        plan,
        base_price: base.clone()?,
        usage_price: usage.clone()?,
      })
    };
    Self {
      stripe: config
        .stripe_secret_key
        .clone()
        .map(|key| Stripe::new(http, &config.stripe_api_base, key)),
      webhook_secret: config.stripe_webhook_secret.clone(),
      configured: [
        plan(Plan::Pro, &config.stripe_pro_price, &config.stripe_pro_usage_price),
        plan(Plan::Team, &config.stripe_team_price, &config.stripe_team_usage_price),
      ]
      .into_iter()
      .flatten()
      .collect(),
      agent_price: config.stripe_agent_price.clone(),
      trial_days: config.stripe_trial_days,
      cached: tokio::sync::Mutex::default(),
    }
  }

  /// The server takes payments: it has a Stripe key, a webhook secret and
  /// prices for at least one plan. Only then are plans metered.
  #[must_use]
  pub fn configured(&self) -> bool {
    self.stripe.is_some() && self.webhook_secret.is_some() && !self.configured.is_empty()
  }

  #[must_use]
  pub fn stripe(&self) -> Option<&Stripe> {
    self.stripe.as_ref().filter(|_| self.configured())
  }

  #[must_use]
  pub fn webhook_secret(&self) -> Option<&str> {
    self.webhook_secret.as_deref().filter(|_| self.configured())
  }

  /// The prices, read from Stripe at most every ten minutes. A read that
  /// fails keeps serving the last one that worked, and says so in the log.
  pub async fn catalogue(&self) -> Option<Arc<Catalogue>> {
    let stripe = self.stripe()?;
    let mut cached = self.cached.lock().await;
    let fresh = cached.read_at.is_some_and(|at| at.elapsed() < FRESH);
    let backing_off = cached.tried_at.is_some_and(|at| at.elapsed() < RETRY);
    if fresh || backing_off {
      return cached.catalogue.clone();
    }
    cached.tried_at = Some(Instant::now());
    match Catalogue::load(stripe, &self.configured, self.agent_price.as_deref()).await {
      Ok(catalogue) => {
        cached.catalogue = Some(Arc::new(catalogue));
        cached.read_at = Some(Instant::now());
      },
      Err(error) => tracing::error!(%error, "the plan prices could not be read from Stripe"),
    }
    cached.catalogue.clone()
  }
}
