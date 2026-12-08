use std::net::SocketAddr;
use std::time::Duration;

use crate::ai::messages::Effort;

#[derive(Debug, Clone, clap::Args)]
pub struct ServerConfig {
  #[arg(long, env = "DATABASE_URL")]
  pub database_url: String,

  /// Where browser session traffic goes, when a session gateway
  /// (`ferricheck-server gateway`) carries it: the base URL that clients' connect
  /// URLs and runners' session sockets name, so CDP, MCP and live view
  /// bytes never pass through the API. Unset, every replica carries its
  /// sessions itself.
  #[arg(long, env = "FERRICHECK_SESSION_URL")]
  pub session_url: Option<url::Url>,

  /// Connections the API holds in this replica.
  #[arg(long, env = "FERRICHECK_DATABASE_POOL", default_value_t = 32)]
  pub database_pool: u32,

  /// Connections the background loops (scheduling, the reaper, alerting,
  /// maintenance, retention) hold in this replica, apart from the API's,
  /// so neither can take the other's.
  #[arg(long, env = "FERRICHECK_DATABASE_BACKGROUND_POOL", default_value_t = 10)]
  pub database_background_pool: u32,

  /// Connections runners' claims take in this replica, apart from the
  /// API's. A claim's plan and the memory it worked in stay with the
  /// Postgres backend that ran it, so only these hold them.
  #[arg(long, env = "FERRICHECK_DATABASE_CLAIM_POOL", default_value_t = 4)]
  pub database_claim_pool: u32,

  /// The longest one statement of an API request runs before Postgres
  /// cancels it, in seconds; 0 for no limit. Exports set their own.
  #[arg(long, env = "FERRICHECK_DATABASE_STATEMENT_TIMEOUT_SECONDS", default_value_t = 30)]
  pub database_statement_timeout_seconds: u32,

  /// The same for the background loops, whose batches run longer; purging
  /// a deleted project or organization sets its own.
  #[arg(
    long,
    env = "FERRICHECK_DATABASE_BACKGROUND_STATEMENT_TIMEOUT_SECONDS",
    default_value_t = 300
  )]
  pub database_background_statement_timeout_seconds: u32,

  /// How long a connection may sit idle inside a transaction before
  /// Postgres ends its session, releasing its locks, in seconds; 0 for no
  /// limit.
  #[arg(
    long,
    env = "FERRICHECK_DATABASE_IDLE_TRANSACTION_TIMEOUT_SECONDS",
    default_value_t = 60
  )]
  pub database_idle_transaction_timeout_seconds: u32,

  #[arg(long, env = "FERRICHECK_BIND", default_value = "0.0.0.0:8080")]
  pub bind: SocketAddr,

  /// Where people reach the web app; links in emails and alerts start here,
  /// and cookie-authenticated writes must come from this origin.
  #[arg(long, env = "FERRICHECK_PUBLIC_URL", default_value = "http://localhost:3000")]
  pub public_url: url::Url,

  /// Where `/install.sh` downloads the CLI from: release assets named
  /// `ferricheck-<target>.tar.gz` with a `.sha256` beside each, under
  /// `<this>/v<version>/`, for the version this server runs.
  #[arg(
    long,
    env = "FERRICHECK_RELEASES_URL",
    default_value = "https://github.com/salamaashoush/ferricheck/releases/download"
  )]
  pub releases_url: url::Url,

  /// The release whose CLI `/install.sh` installs: the newest release this
  /// build contains, which the images of a commit on main carry
  /// (`git describe --tags --abbrev=0`), or `none` for a build older than
  /// every release. Unset, this build's own version.
  #[arg(long, env = "FERRICHECK_CLI_RELEASE")]
  pub cli_release: Option<String>,

  /// The commit this build was made from, which the images carry.
  #[arg(long, env = "FERRICHECK_BUILD_SHA")]
  pub build_sha: Option<String>,

  /// 32 bytes, base64: the operator key, which wraps each organization's
  /// data key and seals what belongs to no organization.
  #[arg(long, env = "FERRICHECK_SECRET_KEY", hide_env_values = true)]
  pub secret_key: String,

  /// Earlier operator keys, comma separated, kept while a rotation moves
  /// what they wrapped to `FERRICHECK_SECRET_KEY`; they open but never seal.
  #[arg(
    long,
    env = "FERRICHECK_SECRET_KEYS_PREVIOUS",
    default_value = "",
    hide_env_values = true
  )]
  pub secret_keys_previous: String,

  /// `file:///abs/path`, `file://./relative`, or `s3://bucket/prefix`
  /// (credentials from the usual AWS environment).
  #[arg(long, env = "FERRICHECK_STORAGE", default_value = "file://./data/artifacts")]
  pub storage: String,

  #[arg(long, env = "FERRICHECK_SMTP_URL")]
  pub smtp_url: Option<String>,

  /// `off` serves without `FERRICHECK_SMTP_URL`, for development: no email
  /// is sent, and queued mail stays unsent with its recipient and subject
  /// logged. `required`, the default, refuses to start without an SMTP
  /// server.
  #[arg(long, env = "FERRICHECK_EMAIL", value_enum, default_value_t = Email::Required)]
  pub email: Email,

  #[arg(
    long,
    env = "FERRICHECK_MAIL_FROM",
    default_value = "ferricheck <alerts@example.com>"
  )]
  pub mail_from: String,

  /// How long an invitation's link works, in seconds: 7 days unless set.
  #[arg(long, env = "FERRICHECK_INVITATION_SECONDS", default_value_t = 604_800,
        value_parser = clap::value_parser!(u32).range(1..))]
  pub invitation_seconds: u32,

  #[arg(long, env = "ANTHROPIC_API_KEY", hide_env_values = true)]
  pub anthropic_api_key: Option<String>,

  #[arg(long, env = "FERRICHECK_AI_MODEL", default_value = "claude-sonnet-5-5")]
  pub ai_model: String,

  /// The Messages API's base URL (a proxy or gateway in front of it).
  #[arg(long, env = "FERRICHECK_AI_URL", default_value = "https://api.anthropic.com")]
  pub ai_url: url::Url,

  /// The model the built-in agent's conversations run on.
  #[arg(long, env = "FERRICHECK_AI_AGENT_MODEL", default_value = "claude-sonnet-5-5")]
  pub ai_agent_model: String,

  /// The model for the agent's triage and routing calls, each a call of
  /// its own: a conversation never changes model.
  #[arg(long, env = "FERRICHECK_AI_TRIAGE_MODEL", default_value = "claude-haiku-5-5")]
  pub ai_triage_model: String,

  /// How much the agent thinks between tool calls, the main lever on what
  /// a run costs.
  #[arg(long, env = "FERRICHECK_AI_AGENT_EFFORT", value_enum, default_value_t = Effort::Medium)]
  pub ai_agent_effort: Effort,

  /// How much the model thinks while it diagnoses a failed run.
  #[arg(long, env = "FERRICHECK_AI_DIAGNOSIS_EFFORT", value_enum, default_value_t = Effort::Low)]
  pub ai_diagnosis_effort: Effort,

  #[arg(long, env = "FERRICHECK_GITHUB_CLIENT_ID")]
  pub github_client_id: Option<String>,
  #[arg(long, env = "FERRICHECK_GITHUB_CLIENT_SECRET", hide_env_values = true)]
  pub github_client_secret: Option<String>,
  #[arg(long, env = "FERRICHECK_GOOGLE_CLIENT_ID")]
  pub google_client_id: Option<String>,
  #[arg(long, env = "FERRICHECK_GOOGLE_CLIENT_SECRET", hide_env_values = true)]
  pub google_client_secret: Option<String>,
  /// Overrides every identity provider's endpoints with `{base}/{provider}/...`,
  /// for tests against a stand-in provider.
  #[arg(long, env = "FERRICHECK_OAUTH_TEST_BASE", hide = true)]
  pub oauth_test_base: Option<url::Url>,
  /// Sends `PagerDuty`, Jira Service Management and incident.io alerts to
  /// `{base}/{vendor}/...` instead of their own hosts, for tests against a
  /// stand-in.
  #[arg(long, env = "FERRICHECK_VENDOR_TEST_BASE", hide = true)]
  pub vendor_test_base: Option<url::Url>,

  /// Enforce commercial plan tiers and quotas (`true`/`false` or `on`/`off`).
  /// Unset, defaults to `true` only when compiled with the `cloud` feature
  /// and `STRIPE_SECRET_KEY` is configured; otherwise `false` so self-hosted
  /// installs run unrestricted with no paywalls.
  #[arg(
    long = "plans-enabled",
    env = "FERRICHECK_PLANS_ENABLED",
    value_parser = parse_toggle
  )]
  pub plans_enabled: Option<bool>,

  /// Initial administrator email for headless zero-SMTP bootstrap. Created as
  /// a verified staff account at startup if no account with this address
  /// exists yet; requires `FERRICHECK_ADMIN_PASSWORD`.
  #[arg(long, env = "FERRICHECK_ADMIN_EMAIL")]
  pub admin_email: Option<String>,

  /// Password for `FERRICHECK_ADMIN_EMAIL` (at least 10 characters).
  #[arg(long, env = "FERRICHECK_ADMIN_PASSWORD", hide_env_values = true)]
  pub admin_password: Option<String>,

  /// Stripe billing. Without the key, the webhook secret and both prices
  /// of a plan, organizations stay on the plan an operator gave them and
  /// nothing is metered against an allowance.
  #[arg(long, env = "STRIPE_SECRET_KEY", hide_env_values = true)]
  pub stripe_secret_key: Option<String>,
  #[arg(long, env = "STRIPE_WEBHOOK_SECRET", hide_env_values = true)]
  pub stripe_webhook_secret: Option<String>,
  /// The Pro plan's base price: recurring, flat.
  #[arg(long, env = "STRIPE_PRO_PRICE")]
  pub stripe_pro_price: Option<String>,
  /// The Pro plan's usage price: metered, two graduated tiers, the
  /// included browser minutes at 0 and then the price of a minute.
  #[arg(long, env = "STRIPE_PRO_USAGE_PRICE")]
  pub stripe_pro_usage_price: Option<String>,
  /// The Team plan's base price.
  #[arg(long, env = "STRIPE_TEAM_PRICE")]
  pub stripe_team_price: Option<String>,
  /// The Team plan's usage price, on the same meter as Pro's.
  #[arg(long, env = "STRIPE_TEAM_USAGE_PRICE")]
  pub stripe_team_usage_price: Option<String>,
  /// The agent's usage price: metered, per unit, on a meter of its own
  /// whose events are cents of model cost. With it, a paid plan's agent
  /// carries on past the plan's credit and the cost beyond it is billed.
  #[arg(long, env = "STRIPE_AGENT_PRICE")]
  pub stripe_agent_price: Option<String>,
  /// Days a new subscription is free before its first invoice.
  #[arg(long, env = "STRIPE_TRIAL_DAYS", default_value_t = 14)]
  pub stripe_trial_days: u32,
  /// Where "Talk to us" on the Enterprise plan leads: an email address or
  /// a URL. Without it the plan is listed with no way to ask.
  #[arg(long, env = "FERRICHECK_SALES_CONTACT")]
  pub sales_contact: Option<String>,
  #[arg(long, env = "STRIPE_API_BASE", default_value = "https://api.stripe.com", hide = true)]
  pub stripe_api_base: url::Url,
  #[command(flatten)]
  pub twilio: TwilioConfig,

  /// Days of run history to keep; whole partitions of runs older than this go.
  #[arg(long, env = "FERRICHECK_RETENTION_DAYS", default_value_t = 90)]
  pub retention_days: u32,

  /// Days every run's full row is kept. Past them a check keeps its
  /// failures, the runs either side of each change of status, and its
  /// hourly history, for the rest of its retention. Set it to the retention
  /// to keep every run as long; it is never longer.
  #[arg(long, env = "FERRICHECK_RUN_DETAIL_DAYS", default_value_t = 30)]
  pub run_detail_days: u32,

  /// Who may create an account. The first account is always allowed.
  #[arg(long, env = "FERRICHECK_SIGNUP", value_enum, default_value_t = Signup::Open)]
  pub signup: Signup,

  /// Sign-in, signup and password-reset attempts allowed per address in
  /// fifteen minutes, and password attempts per account.
  #[arg(long, env = "FERRICHECK_AUTH_ATTEMPTS", default_value_t = 20)]
  pub auth_attempts: u32,

  /// Take the client address from the right-most `X-Forwarded-For` entry,
  /// the one the proxy in front appended (set only behind such a proxy).
  #[arg(long, env = "FERRICHECK_TRUST_PROXY", default_value_t = false)]
  pub trust_proxy: bool,

  /// Let webhooks reach private and loopback addresses. For development and
  /// self-hosting inside a trusted network only. Cloud metadata endpoints
  /// remain denied unless `FERRICHECK_EGRESS_ALLOW_METADATA=true`.
  #[arg(long, env = "FERRICHECK_ALLOW_PRIVATE_EGRESS", default_value_t = false)]
  pub allow_private_egress: bool,

  /// The nameserver (`address` or `address:port`) asked for the TXT records
  /// that prove an organization owns an email domain. The system resolver
  /// when unset.
  #[arg(long, env = "FERRICHECK_DNS_RESOLVER")]
  pub dns_resolver: Option<String>,

  /// How the other replicas reach this one directly, such as
  /// `http://10.0.3.7:8080`. A browser session (its live view, CDP and MCP
  /// endpoints) is relayed by the replica its runner connected to, and a
  /// client that reached another replica is proxied there through this
  /// address. Unset for a single replica, which relays everything itself.
  #[arg(long, env = "FERRICHECK_INTERNAL_URL")]
  pub internal_url: Option<url::Url>,

  /// The longest a recording of a browser check may run, in minutes.
  #[arg(long, env = "FERRICHECK_RECORDING_MAX_MINUTES", default_value_t = 15)]
  pub recording_max_minutes: u32,

  /// How long a browser session may go unused (no input, no client
  /// connected) before the runner ends it, in seconds, unless the session
  /// asks for another; for a recording, without input from the person.
  #[arg(long, env = "FERRICHECK_RECORDING_IDLE_SECONDS", default_value_t = 300)]
  pub recording_idle_seconds: u32,

  /// `all` serves the API and runs the scheduler, notifier and maintenance
  /// loops; `api` only serves, for replicas that scale with traffic alone.
  #[arg(long, env = "FERRICHECK_ROLE", value_enum, default_value_t = Role::All)]
  pub role: Role,

  /// The ferricheck image runners start from, such as
  /// `registry.example.com/ferricheck:0.9.0`, filled into the install
  /// commands the web app shows when a runner is added.
  #[arg(long, env = "FERRICHECK_RUNNER_IMAGE")]
  pub runner_image: Option<String>,

  /// Days a runner that registered with a location key may stay offline
  /// before it is removed. Runners added with their own token are kept.
  #[arg(long, env = "FERRICHECK_RUNNER_PRUNE_DAYS", default_value_t = 7)]
  pub runner_prune_days: u32,

  /// The oldest runner version, `major.minor.patch`, allowed to register
  /// and claim work. Older runners are refused with `426` and stop. Unset,
  /// none is refused: runners older than the control plane are only marked
  /// outdated.
  #[arg(long, env = "FERRICHECK_MIN_RUNNER_VERSION", value_parser = runner_version)]
  pub min_runner_version: Option<String>,

  /// The oldest `ferricheck tunnel` version, `major.minor.patch`, whose
  /// agents may connect. Older agents are refused with `426` and stop.
  /// Unset, none is refused: agents older than the control plane are only
  /// marked outdated.
  #[arg(long, env = "FERRICHECK_MIN_TUNNEL_VERSION", value_parser = runner_version)]
  pub min_tunnel_version: Option<String>,

  /// The organization, by slug, that hears the platform's own alerts (the
  /// scheduler falling behind, a public pool without runners, replicas
  /// disagreeing) through its infrastructure routes. Unset, they are only
  /// in `/metrics`.
  #[arg(long, env = "FERRICHECK_OPERATOR_ORG")]
  pub operator_org: Option<String>,

  /// An API key (an `fck_` token) the operator's organization accepts as an
  /// admin's, made beside the deploy's other secrets: the deploy applies
  /// the platform's own checks with it. Needs `FERRICHECK_OPERATOR_ORG`.
  #[arg(long, env = "FERRICHECK_OPERATOR_API_KEY", value_parser = operator_api_key, hide_env_values = true)]
  pub operator_api_key: Option<String>,

  /// Public locations the platform's own runners serve, as `slug=key`
  /// pairs separated by commas: each is made at start if missing, and its
  /// key (an `fcl_` token made beside the runners' settings) is accepted
  /// from a runner. Removing one here leaves the location as it is.
  #[arg(
    long = "public-location",
    env = "FERRICHECK_PUBLIC_LOCATIONS",
    value_delimiter = ',',
    value_parser = public_location,
    hide_env_values = true
  )]
  pub public_locations: Vec<PublicLocation>,

  /// A dead-man's switch, such as a healthchecks.io ping URL, fetched
  /// whenever a scheduled run of a check in the operator's organization
  /// passes, at most once a minute, through the notification outbox. Its
  /// pings stop when the scheduler, the runners, recording runs or
  /// delivering alerts does, which a process answering health checks
  /// would not show.
  #[arg(long, env = "FERRICHECK_OPERATOR_HEARTBEAT_URL", hide_env_values = true)]
  pub operator_heartbeat_url: Option<url::Url>,

  /// The token Prometheus presents (`Authorization: Bearer`) to read
  /// `/metrics` on the API's address. Without it, or
  /// `FERRICHECK_METRICS_BIND`, `/metrics` is not served at all.
  #[arg(long, env = "FERRICHECK_METRICS_TOKEN", hide_env_values = true)]
  pub metrics_token: Option<String>,

  /// An address of its own to serve `/metrics` on (`0.0.0.0:9464`), for a
  /// scraper inside the network; the API's address then serves none.
  /// `FERRICHECK_METRICS_TOKEN`, when set, is asked for there too.
  #[arg(long, env = "FERRICHECK_METRICS_BIND")]
  pub metrics_bind: Option<SocketAddr>,

  /// Whether this process's embedded runner runs jobs in the process
  /// itself, without a sandbox: `serve` sets it.
  #[arg(skip)]
  pub runs_jobs: bool,

  /// The job image sandboxed runners use, filled into the same commands.
  /// `serve` sets it from its own `FERRICHECK_SANDBOX_IMAGE`.
  #[arg(skip)]
  pub sandbox_image: Option<String>,
}

/// Granular SSRF egress CLI/env overrides flattened into `ferricheck-server serve`
/// and `ferricheck-server gateway`.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct EgressConfig {
  /// Specific private/internal CIDRs (or bare IPs) outbound egress may reach
  /// even when `FERRICHECK_ALLOW_PRIVATE_EGRESS` is `false` (comma-separated,
  /// e.g. `10.0.0.0/8,172.16.0.0/12`).
  #[arg(
    long = "egress-allow-cidrs",
    env = "FERRICHECK_EGRESS_ALLOW_CIDRS",
    value_delimiter = ',',
    value_parser = parse_egress_cidr
  )]
  pub allow_cidrs: Vec<crate::egress::IpNet>,

  /// Hostnames or `*.suffix` patterns outbound egress may resolve to private
  /// addresses (comma-separated, case-insensitive, e.g.
  /// `host.docker.internal,*.corp.internal`).
  #[arg(
    long = "egress-allow-hosts",
    env = "FERRICHECK_EGRESS_ALLOW_HOSTS",
    value_delimiter = ',',
    value_parser = parse_egress_host
  )]
  pub allow_hosts: Vec<String>,

  /// CIDRs (or bare IPs) always refused for outbound egress, overriding
  /// `FERRICHECK_ALLOW_PRIVATE_EGRESS`, `FERRICHECK_EGRESS_ALLOW_CIDRS`, and
  /// `FERRICHECK_EGRESS_ALLOW_HOSTS` (comma-separated).
  #[arg(
    long = "egress-deny-cidrs",
    env = "FERRICHECK_EGRESS_DENY_CIDRS",
    value_delimiter = ',',
    value_parser = parse_egress_cidr
  )]
  pub deny_cidrs: Vec<crate::egress::IpNet>,

  /// Allow outbound egress to cloud instance metadata endpoints (IMDS:
  /// `169.254.169.254`, `169.254.170.2`, `100.100.100.200`, `fd00:ec2::254`).
  /// Defaults to `false`.
  #[arg(
    long = "egress-allow-metadata",
    env = "FERRICHECK_EGRESS_ALLOW_METADATA",
    default_value_t = false
  )]
  pub allow_metadata: bool,
}

impl EgressConfig {
  /// Builds an [`crate::egress::EgressPolicy`] combining these granular rules
  /// with `ServerConfig::allow_private_egress`.
  #[must_use]
  pub fn policy(&self, allow_private: bool) -> crate::egress::EgressPolicy {
    crate::egress::EgressPolicy {
      allow_private,
      allow_metadata: self.allow_metadata,
      allow_cidrs: self.allow_cidrs.clone(),
      allow_hosts: self.allow_hosts.clone(),
      deny_cidrs: self.deny_cidrs.clone(),
    }
  }
}

/// Twilio, for paging people by SMS and voice call. Without the account,
/// its auth token and a number to send from, nobody is offered either.
#[derive(Clone, Default, clap::Args)]
pub struct TwilioConfig {
  /// The account's SID, `AC` and 32 hex digits.
  #[arg(long = "twilio-account-sid", env = "TWILIO_ACCOUNT_SID")]
  pub account_sid: Option<String>,
  /// The account's auth token, which signs requests to Twilio and verifies
  /// the webhooks it sends.
  #[arg(long = "twilio-auth-token", env = "TWILIO_AUTH_TOKEN", hide_env_values = true)]
  pub auth_token: Option<String>,
  /// The Twilio number pages are texted and called from, in E.164
  /// (`+15551234567`). Replies to it acknowledge, so its messaging webhook
  /// must be `{public URL}/api/v1/twilio/sms`.
  #[arg(long = "twilio-from-number", env = "TWILIO_FROM_NUMBER")]
  pub from_number: Option<String>,
  /// Where the Twilio API is, `https://api.twilio.com` unless set.
  #[arg(long = "twilio-api-base", env = "TWILIO_API_BASE", hide = true)]
  pub api_base: Option<url::Url>,
}

impl std::fmt::Debug for TwilioConfig {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("TwilioConfig")
      .field("account_sid", &self.account_sid)
      .field("from_number", &self.from_number)
      .finish_non_exhaustive()
  }
}

/// A public location the platform's runners serve and the key they join it
/// with. The key never shows in a debug print.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicLocation {
  pub slug: String,
  pub key: String,
}

impl std::fmt::Debug for PublicLocation {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("PublicLocation")
      .field("slug", &self.slug)
      .finish_non_exhaustive()
  }
}

fn public_location(text: &str) -> Result<PublicLocation, String> {
  use base64::Engine as _;
  let (slug, key) = text
    .trim()
    .split_once('=')
    .ok_or_else(|| "a public location is slug=key".to_owned())?;
  let slug = slug.trim();
  if slug.is_empty() || crate::api::types::slugify(slug) != slug {
    return Err(format!(
      "{slug:?} is not a location ID: lowercase letters, digits and dashes"
    ));
  }
  let key = key.trim();
  let random = key
    .strip_prefix(crate::api::runner::LOCATION_KEY_PREFIX)
    .and_then(|rest| rest.strip_prefix('_'))
    .and_then(|rest| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(rest).ok());
  if random.is_none_or(|bytes| bytes.len() < 32) {
    return Err(format!(
      "the key for {slug} is not a location key: fcl_ and 32 random bytes in URL-safe base64"
    ));
  }
  Ok(PublicLocation {
    slug: slug.to_owned(),
    key: key.to_owned(),
  })
}

fn operator_api_key(text: &str) -> Result<String, String> {
  let key = text.trim();
  if crate::engine::operator::api_key_shape(key) {
    Ok(key.to_owned())
  } else {
    Err("the operator API key is fck_ and random bytes, as an API key".to_owned())
  }
}

fn runner_version(text: &str) -> Result<String, String> {
  let version = text.trim();
  if ferricheck_core::protocol::version_parts(version).is_some() {
    Ok(version.to_owned())
  } else {
    Err(format!("{text} is not a version such as 0.9.0"))
  }
}

fn parse_toggle(text: &str) -> Result<bool, String> {
  match text.trim().to_ascii_lowercase().as_str() {
    "on" | "true" | "1" | "yes" => Ok(true),
    "off" | "false" | "0" | "no" => Ok(false),
    other => Err(format!("{other:?} is not a valid toggle: expected on or off")),
  }
}

fn parse_egress_cidr(text: &str) -> Result<crate::egress::IpNet, String> {
  text.parse()
}

fn parse_egress_host(text: &str) -> Result<String, String> {
  let normalized = crate::egress::normalize_host_pattern(text);
  if normalized.is_empty()
    || normalized
      .chars()
      .any(|c| c.is_whitespace() || c.is_control() || c == '/')
    || normalized == "*."
    || normalized == "*"
  {
    return Err(format!("{text:?} is not a valid hostname or *.suffix pattern"));
  }
  Ok(normalized)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Signup {
  Open,
  Invite,
}

/// Whether the server must be able to send email.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Email {
  Required,
  Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Role {
  All,
  Api,
}

impl ServerConfig {
  /// Whether commercial plan limits are enforced on this server.
  ///
  /// Always `false` when built without the `cloud` feature. Otherwise honors
  /// an explicit `FERRICHECK_PLANS_ENABLED` override, and when unset defaults
  /// to `true` only when `STRIPE_SECRET_KEY` is configured (so live `SaaS`
  /// works with zero config changes and every self-hosted install runs
  /// unrestricted by default).
  #[must_use]
  pub fn plans_active(&self) -> bool {
    if !cfg!(feature = "cloud") {
      return false;
    }
    self.plans_enabled.unwrap_or_else(|| {
      self
        .stripe_secret_key
        .as_deref()
        .is_some_and(|key| !key.trim().is_empty())
    })
  }

  /// Days every run's full row is kept, never past the retention.
  #[must_use]
  pub fn detail_days(&self) -> u32 {
    self.run_detail_days.clamp(1, self.retention_days.max(1))
  }

  #[must_use]
  pub fn cookie_secure(&self) -> bool {
    self.public_url.scheme() == "https"
  }

  #[must_use]
  pub fn public_origin(&self) -> String {
    self.public_url.origin().ascii_serialization()
  }

  #[must_use]
  pub fn link(&self, path: &str) -> String {
    format!("{}{path}", self.public_url.as_str().trim_end_matches('/'))
  }

  /// The OAuth authorization server's issuer identifier (RFC 8414): the
  /// public URL, since clients reach the server through the web app.
  #[must_use]
  pub fn issuer(&self) -> String {
    self.link("")
  }

  /// The MCP endpoint's resource identifier (RFC 8707, RFC 9728): the
  /// audience of the tokens MCP clients hold, accepted only on what `/mcp`
  /// forwards.
  #[must_use]
  pub fn mcp_resource(&self) -> String {
    self.link("/mcp")
  }

  /// The HTTP API's resource identifier: the audience of the tokens the CLI
  /// holds, accepted by the API directly and refused at `/mcp`.
  #[must_use]
  pub fn api_resource(&self) -> String {
    self.link("/api")
  }
}

pub const SESSION_TTL: Duration = Duration::from_hours(30 * 24);
pub const RUNNER_LEASE: Duration = Duration::from_secs(90);
/// How long a runner has to acknowledge an offer before it goes back to
/// the queue.
pub const OFFER_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_CLAIM_WAIT: Duration = Duration::from_secs(25);
/// How long a job waits before it ranks beside scheduled runs, whatever
/// its priority, so higher priority work cannot hold it back for ever.
pub const QUEUE_AGING: Duration = Duration::from_mins(2);
/// How long a registered runner's session token stays good without a
/// heartbeat. A heartbeat in its second half hands over the next one.
pub const RUNNER_SESSION_TTL: Duration = Duration::from_mins(10);

#[cfg(test)]
mod public_location_tests {
  use super::public_location;

  #[test]
  fn a_public_location_is_a_slug_and_a_location_key() {
    let key = crate::crypto::new_token(crate::api::runner::LOCATION_KEY_PREFIX);
    let parsed = public_location(&format!(" hel1={key} ")).unwrap();
    assert_eq!((parsed.slug.as_str(), parsed.key.as_str()), ("hel1", key.as_str()));
    assert!(!format!("{parsed:?}").contains(&key), "a debug print shows the key");
    for bad in [
      format!("Hel 1={key}"),
      format!("={key}"),
      "hel1".to_owned(),
      "hel1=fct_AAAA".to_owned(),
      "hel1=fcl_short".to_owned(),
    ] {
      assert!(public_location(&bad).is_err(), "{bad} was taken");
    }
  }

  #[test]
  fn plans_active_auto_detects_self_hosted_vs_cloud() {
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
      #[command(flatten)]
      server: super::ServerConfig,
    }

    let parse = |extra: &[&str]| {
      let mut args = vec![
        "ferricheck-server",
        "--database-url",
        "postgres://unused/unused",
        "--secret-key",
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      ];
      args.extend_from_slice(extra);
      Wrapper::try_parse_from(args).unwrap().server
    };

    // Self-hosted default: no Stripe key and no override -> plans disabled.
    let self_hosted = parse(&[]);
    assert_eq!(self_hosted.plans_enabled, None);
    assert!(!self_hosted.plans_active());

    // Live SaaS auto-detect: Stripe key set -> plans active when `cloud` feature compiled.
    let saas = parse(&["--stripe-secret-key", "sk_live_example"]);
    assert_eq!(saas.plans_active(), cfg!(feature = "cloud"));

    // Explicit override off wins even when Stripe key is set.
    let forced_off = parse(&["--stripe-secret-key", "sk_live_example", "--plans-enabled", "off"]);
    assert!(!forced_off.plans_active());

    // Explicit override on activates plans when compiled with `cloud`, stays off otherwise.
    let forced_on = parse(&["--plans-enabled", "on"]);
    assert_eq!(forced_on.plans_active(), cfg!(feature = "cloud"));
  }
}
