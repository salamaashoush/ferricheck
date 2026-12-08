//! Commercial `SaaS` boundary: plan tiers, quota enforcement, Stripe billing,
//! and cloud-only HTTP/admin routes.
//!
//! All business handlers outside `crate::cloud` interact with this module
//! solely through the narrow facades on [`crate::state::AppState`]:
//! - [`QuotaPolicy`] (`state.quotas`) — always returns unrestricted limits in
//!   [`Edition::SelfHosted`]; `Plan::limits()` is `pub(in crate::cloud)` so
//!   callers cannot bypass `QuotaPolicy` at compile time.
//! - [`BillingPort`] (`state.billing`) — `Disabled` in [`Edition::SelfHosted`]
//!   (no-op methods, empty router, zero background loops) and
//!   `Active(StripeBilling)` in [`Edition::Cloud`].

pub mod api;
pub mod billing;
pub mod plans;

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::config::{Edition, ServerConfig};
use crate::engine::{BackgroundTasks, run_interval};
use crate::error::ApiResult;
use crate::state::AppState;

use billing::StripeBilling;
use billing::catalogue::Catalogue;
use billing::meter::Standing;
use billing::report::Backlog;
use billing::stripe::Stripe;
pub use plans::{Allowance, DataControls, Limits, Plan};

/// Edition-aware quota policy facade exposed on [`AppState`].
///
/// In [`Edition::SelfHosted`], every limit query returns unrestricted limits
/// bounded only by the server's configured `retention_days`, never enforces
/// email-verification abuse gates, and never caps Free organizations, SLOs,
/// or agent credit.
#[derive(Debug, Clone, Copy)]
pub struct QuotaPolicy {
  edition: Edition,
  retention_days: u32,
  email_enabled: bool,
}

impl QuotaPolicy {
  #[must_use]
  pub fn from_config(config: &ServerConfig) -> Self {
    Self {
      edition: config.edition,
      retention_days: config.retention_days,
      email_enabled: config.smtp_url.is_some(),
    }
  }

  /// Convenience constructor for tests inspecting commercial cloud limits.
  #[must_use]
  pub const fn cloud(retention_days: u32) -> Self {
    Self {
      edition: Edition::Cloud,
      retention_days,
      email_enabled: false,
    }
  }

  /// Convenience constructor for tests inspecting self-hosted limits.
  #[must_use]
  pub const fn self_hosted(retention_days: u32) -> Self {
    Self {
      edition: Edition::SelfHosted,
      retention_days,
      email_enabled: false,
    }
  }

  #[must_use]
  pub const fn edition(self) -> Edition {
    self.edition
  }

  #[must_use]
  pub const fn plans_active(self) -> bool {
    self.edition.is_cloud()
  }

  /// Whether abuse-prevention gates require a verified owner email address.
  /// Always `false` in [`Edition::SelfHosted`].
  #[must_use]
  pub const fn requires_verified_owner(self) -> bool {
    self.edition.is_cloud() && self.email_enabled
  }

  /// Effective limits for `plan` name under this server's edition.
  #[must_use]
  pub fn limits(self, plan: &str) -> Limits {
    self.limits_for_plan(Plan::parse(plan))
  }

  /// Effective limits for `plan` under this server's edition.
  #[must_use]
  pub const fn limits_for_plan(self, plan: Plan) -> Limits {
    match self.edition {
      Edition::Cloud => plan.limits(),
      Edition::SelfHosted => Limits::unrestricted(self.retention_days),
    }
  }

  /// `(plan_names, retention_days)` arrays for SQL retention queries.
  #[must_use]
  pub fn plan_retentions(self) -> (Vec<String>, Vec<i32>) {
    Plan::ALL
      .iter()
      .map(|plan| {
        let days = self.limits_for_plan(*plan).retention_days;
        (plan.as_str().to_owned(), i32::try_from(days).unwrap_or(i32::MAX))
      })
      .unzip()
  }

  /// `(plan_names, cpu_caps, browser_caps)` arrays for `shared_room(...)`.
  #[must_use]
  pub fn shared_room_caps(self) -> (Vec<String>, Vec<i64>, Vec<i64>) {
    let mut names = Vec::with_capacity(Plan::ALL.len());
    let mut cpu = Vec::with_capacity(Plan::ALL.len());
    let mut browser = Vec::with_capacity(Plan::ALL.len());
    for plan in Plan::ALL {
      let limits = self.limits_for_plan(plan);
      names.push(plan.as_str().to_owned());
      cpu.push(limits.max_concurrent_jobs);
      browser.push(limits.max_concurrent_browser_jobs);
    }
    (names, cpu, browser)
  }
}

/// Billing facade exposed on [`AppState`].
///
/// In [`Edition::SelfHosted`], this is always [`BillingPort::Disabled`]: all
/// methods are no-ops, no billing or admin-plan routes are mounted, and zero
/// Stripe background loops are spawned.
pub enum BillingPort {
  Disabled,
  Active(Box<StripeBilling>),
}

impl BillingPort {
  #[must_use]
  pub fn from_config(http: reqwest::Client, config: &ServerConfig) -> Self {
    match config.edition {
      Edition::SelfHosted => Self::Disabled,
      Edition::Cloud => Self::Active(Box::new(StripeBilling::new(http, config))),
    }
  }

  /// Whether this deployment runs in [`Edition::Cloud`].
  #[must_use]
  pub const fn is_active(&self) -> bool {
    matches!(self, Self::Active(_))
  }

  /// Whether Stripe credentials, webhook secret, and at least one plan price
  /// are configured on a [`Edition::Cloud`] server.
  #[must_use]
  pub fn configured(&self) -> bool {
    match self {
      Self::Disabled => false,
      Self::Active(billing) => billing.configured(),
    }
  }

  #[must_use]
  pub fn stripe(&self) -> Option<&Stripe> {
    match self {
      Self::Disabled => None,
      Self::Active(billing) => billing.stripe(),
    }
  }

  #[must_use]
  pub fn webhook_secret(&self) -> Option<&str> {
    match self {
      Self::Disabled => None,
      Self::Active(billing) => billing.webhook_secret(),
    }
  }

  #[must_use]
  pub const fn trial_days(&self) -> u32 {
    match self {
      Self::Disabled => 0,
      Self::Active(billing) => billing.trial_days,
    }
  }

  pub async fn catalogue(&self) -> Option<Arc<Catalogue>> {
    match self {
      Self::Disabled => None,
      Self::Active(billing) => billing.catalogue().await,
    }
  }

  /// Cloud billing + cloud admin routes. Empty in [`Edition::SelfHosted`].
  #[must_use]
  pub fn router(&self) -> OpenApiRouter<AppState> {
    match self {
      Self::Disabled => OpenApiRouter::new(),
      Self::Active(_) => api::router(),
    }
  }

  /// Spawns Stripe usage reporting and subscription cancellation loops only
  /// when [`Edition::Cloud`] has Stripe billing configured.
  pub fn spawn_background(&self, tasks: &mut BackgroundTasks, state: &AppState) {
    if !self.configured() {
      return;
    }
    let state = state.clone();
    let cancel = state.shutdown.clone();
    tasks.spawn("billing_reporter", async move {
      run_interval(cancel.clone(), Duration::ZERO, Duration::from_secs(5), || {
        let state = state.clone();
        let cancel = cancel.clone();
        async move {
          while !cancel.is_cancelled() {
            match billing::report::deliver_next(&state).await {
              Ok(true) => {},
              Ok(false) => break,
              Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "reporting usage to Stripe failed");
                break;
              },
            }
          }
          while !cancel.is_cancelled() {
            match billing::report::cancel_next(&state).await {
              Ok(true) => {},
              Ok(false) => break,
              Err(error) => {
                tracing::error!(
                  error = %format!("{error:#}"),
                  "cancelling a deleted organization's subscription failed"
                );
                break;
              },
            }
          }
        }
      })
      .await;
    });
  }

  pub async fn admit_browser(&self, state: &AppState, org: Uuid, location: Uuid) -> ApiResult<()> {
    match self {
      Self::Disabled => Ok(()),
      Self::Active(_) => billing::meter::admit_browser(state, org, location).await,
    }
  }

  pub async fn admit_queued(
    &self,
    state: &AppState,
    org: Uuid,
    queued: impl IntoIterator<Item = (Uuid, bool)>,
  ) -> ApiResult<()> {
    match self {
      Self::Disabled => Ok(()),
      Self::Active(_) => billing::meter::admit_queued(state, org, queued).await,
    }
  }

  pub async fn recompute(&self, state: &AppState, org: Uuid) -> anyhow::Result<()> {
    match self {
      Self::Disabled => Ok(()),
      Self::Active(_) => billing::meter::recompute(state, org).await,
    }
  }

  pub async fn enqueue_usage(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    hour: DateTime<Utc>,
    org: Option<Uuid>,
  ) -> sqlx::Result<u64> {
    match self {
      Self::Disabled => Ok(0),
      Self::Active(_) => billing::report::enqueue(tx, hour, org).await,
    }
  }

  pub async fn end_subscription(&self, tx: &mut Transaction<'_, Postgres>, org: Uuid) -> sqlx::Result<Option<String>> {
    match self {
      Self::Disabled => Ok(None),
      Self::Active(_) => billing::report::end_subscription(tx, org).await,
    }
  }

  pub async fn backlog(&self, db: &PgPool) -> sqlx::Result<Backlog> {
    match self {
      Self::Active(billing) if billing.configured() => billing::report::backlog(db).await,
      Self::Disabled | Self::Active(_) => Ok(Backlog::default()),
    }
  }

  pub async fn standing(&self, state: &AppState, org: Uuid) -> anyhow::Result<Option<Standing>> {
    billing::meter::standing(state, org).await
  }

  pub async fn agent_credit(&self, state: &AppState, org: Uuid) -> Result<crate::ai::Key, crate::ai::Error> {
    billing::agent::credit(state, org).await
  }

  pub async fn agent_allowance(&self, state: &AppState, org: Uuid) -> Result<crate::ai::Key, crate::ai::Error> {
    billing::agent::allowance(state, org).await
  }
}
