//! The plan catalogue: which plans exist and what each allows. Limits are
//! enforced when checks are created or changed, so a downgrade leaves
//! existing checks running until someone edits them. What a paid plan costs
//! and how many browser minutes it includes is read from its Stripe prices
//! (`billing::catalogue`), never written here.

use ferricheck_core::CheckKind;
use ferricheck_core::capture::{CaptureMode, CapturePolicy, Keep};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
  pub max_checks: i64,
  pub max_browser_checks: i64,
  pub min_interval_seconds: u32,
  pub min_browser_interval_seconds: u32,
  pub max_locations_per_check: usize,
  pub max_members: i64,
  /// Days a check's run history is kept: its failures, the runs either
  /// side of each change of status, and its hourly rollups.
  pub retention_days: u32,
  /// Days every run's full row is kept, never more than `retention_days`.
  pub run_detail_days: u32,
  /// Days a run's trace, video and screenshots are kept; its summary stays
  /// as long as the run.
  pub artifact_days: u32,
  /// Days a video is kept, never more than `artifact_days`.
  pub video_days: u32,
  /// The largest video a run or a suite's test keeps, in MiB.
  pub max_video_mb: u32,
  /// Days the audit log is kept.
  pub audit_days: u32,
  /// API requests per minute for one key.
  pub key_requests_per_minute: u32,
  /// API requests per minute for all of the organization's keys together.
  pub org_requests_per_minute: u32,
  pub trace: Allowance,
  pub video: Allowance,
  /// One-call AI uses (explanations of a failed run) a month.
  pub ai_monthly_calls: u32,
  /// A guard against a runaway, never shown: what the month's one-call uses
  /// may cost at the model's list prices, in US cents, five times the count
  /// at a cent an explanation: `just ai-eval` measured 0.91 cents on average
  /// (docs/design/pricing-model.md).
  #[serde(skip)]
  pub ai_monthly_cents: u32,
  /// The built-in agent's model cost the plan includes each billing period
  /// (each calendar month off a subscription), in US cents. Past it a paid
  /// plan's agent is billed for the rest; any other stops.
  pub agent_monthly_cents: u32,
  /// Model calls an hour for the whole organization.
  pub ai_calls_per_hour: u32,
  /// Browser sessions (recordings, remote browsers, agents' browsers) open
  /// at once; each holds a browser on a runner.
  pub max_sessions: i64,
  /// The longest one session may be kept, in seconds.
  pub max_session_seconds: u32,
  /// Jobs without a browser (HTTP, TCP, DNS, SSL and multistep runs, and
  /// their tests) running at once at each of ferricheck's own locations.
  /// Private locations run as many as their runners hold.
  pub max_concurrent_jobs: i64,
  /// Jobs with a browser (browser checks, their tests and suite units)
  /// running at once at each of ferricheck's own locations. Browser sessions are
  /// held to the sessions open at once instead.
  pub max_concurrent_browser_jobs: i64,
  /// Tunnels with an agent connected at once, ephemeral ones included.
  pub max_tunnels: i64,
  /// Browser sessions keep a replay: frames, pages, console and network.
  pub session_replays: bool,
  /// Browser profiles kept across the organization's projects, each a
  /// sign-in sessions carry from one to the next.
  pub max_browser_profiles: i64,
  /// The longest a share link may stay open, in days.
  pub max_share_link_days: u32,
  /// Texts and calls paging people in a calendar month (UTC), where the
  /// server pages by phone. Past it, pages go by email.
  pub max_phone_pages: i64,
  /// Roles the organization defines from the built-in actions.
  pub max_custom_roles: i64,
  /// Address ranges an allowlist may name; none, and the organization has
  /// no allowlist.
  pub max_allowed_networks: i64,
  /// Where the audit log is delivered besides webhooks: S3-compatible
  /// buckets and Splunk.
  pub max_audit_destinations: i64,
  /// Service Level Objectives evaluated across the organization's projects.
  pub max_slos: i64,
}

/// How far a plan lets a check keep an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Allowance {
  Never,
  /// On failure or on retry, not on every run.
  OnFailure,
  Always,
}

/// The plans an organization can be on, cheapest first. Free is where every
/// organization starts; Pro and Team are bought through Stripe; Enterprise
/// is assigned by an operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
  Free,
  Pro,
  Team,
  Enterprise,
}

impl Plan {
  pub const ALL: [Self; 4] = [Self::Free, Self::Pro, Self::Team, Self::Enterprise];
  /// The plans Stripe sells.
  pub const PAID: [Self; 2] = [Self::Pro, Self::Team];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Free => "free",
      Self::Pro => "pro",
      Self::Team => "team",
      Self::Enterprise => "enterprise",
    }
  }

  #[must_use]
  pub const fn name(self) -> &'static str {
    match self {
      Self::Free => "Free",
      Self::Pro => "Pro",
      Self::Team => "Team",
      Self::Enterprise => "Enterprise",
    }
  }

  /// An unknown plan is Free, the plan with the least.
  #[must_use]
  pub fn parse(text: &str) -> Self {
    Self::named(text).unwrap_or(Self::Free)
  }

  #[must_use]
  pub fn named(text: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|plan| plan.as_str() == text)
  }

  /// Bought through Checkout, with a price and included browser minutes
  /// read from Stripe.
  #[must_use]
  pub const fn purchasable(self) -> bool {
    matches!(self, Self::Pro | Self::Team)
  }

  /// Browser minutes on public locations a month for a plan without a
  /// price; a paid plan's are its Stripe price's first tier, and an
  /// assigned plan is not metered.
  #[must_use]
  pub const fn monthly_browser_minutes(self) -> Option<i64> {
    match self {
      Self::Free => Some(60),
      Self::Pro | Self::Team | Self::Enterprise => None,
    }
  }

  #[must_use]
  pub(in crate::cloud) const fn limits(self) -> Limits {
    match self {
      Self::Free => FREE,
      Self::Pro => PRO,
      Self::Team => TEAM,
      Self::Enterprise => ENTERPRISE,
    }
  }
}

/// Days every plan keeps each run's full row, unless the server keeps them
/// for another term (`FERRICHECK_RUN_DETAIL_DAYS`, [`Limits::detail_on`]).
pub const RUN_DETAIL_DAYS: u32 = 30;

const FREE: Limits = Limits {
  max_checks: 10,
  max_browser_checks: 3,
  min_interval_seconds: 300,
  min_browser_interval_seconds: 900,
  max_locations_per_check: 1,
  max_members: 3,
  retention_days: 30,
  run_detail_days: RUN_DETAIL_DAYS,
  artifact_days: 7,
  video_days: 3,
  max_video_mb: 50,
  audit_days: 30,
  key_requests_per_minute: 300,
  org_requests_per_minute: 600,
  trace: Allowance::OnFailure,
  video: Allowance::Never,
  ai_monthly_calls: 50,
  ai_monthly_cents: 250,
  agent_monthly_cents: 100,
  ai_calls_per_hour: 20,
  max_sessions: 2,
  max_session_seconds: 3600,
  max_concurrent_jobs: 10,
  max_concurrent_browser_jobs: 2,
  max_tunnels: 2,
  session_replays: true,
  max_browser_profiles: 3,
  max_share_link_days: 7,
  max_phone_pages: 0,
  max_custom_roles: 0,
  max_allowed_networks: 0,
  max_audit_destinations: 0,
  max_slos: 5,
};

const PRO: Limits = Limits {
  max_checks: 100,
  max_browser_checks: 50,
  min_interval_seconds: 60,
  min_browser_interval_seconds: 300,
  max_locations_per_check: 3,
  max_members: 10,
  retention_days: 60,
  run_detail_days: RUN_DETAIL_DAYS,
  artifact_days: 14,
  video_days: 7,
  max_video_mb: 100,
  audit_days: 90,
  key_requests_per_minute: 450,
  org_requests_per_minute: 900,
  trace: Allowance::Always,
  video: Allowance::OnFailure,
  ai_monthly_calls: 500,
  ai_monthly_cents: 2_500,
  agent_monthly_cents: 1_000,
  ai_calls_per_hour: 60,
  max_sessions: 10,
  max_session_seconds: 2 * 3600,
  max_concurrent_jobs: 50,
  max_concurrent_browser_jobs: 10,
  max_tunnels: 5,
  session_replays: true,
  max_browser_profiles: 25,
  max_share_link_days: 30,
  max_phone_pages: 100,
  max_custom_roles: 0,
  max_allowed_networks: 0,
  max_audit_destinations: 0,
  max_slos: 25,
};

const TEAM: Limits = Limits {
  max_checks: 500,
  max_browser_checks: 250,
  min_interval_seconds: 30,
  min_browser_interval_seconds: 60,
  max_locations_per_check: 6,
  max_members: 25,
  retention_days: 90,
  run_detail_days: RUN_DETAIL_DAYS,
  artifact_days: 30,
  video_days: 14,
  max_video_mb: 200,
  audit_days: 180,
  key_requests_per_minute: 600,
  org_requests_per_minute: 1200,
  trace: Allowance::Always,
  video: Allowance::OnFailure,
  ai_monthly_calls: 2_000,
  ai_monthly_cents: 10_000,
  agent_monthly_cents: 5_000,
  ai_calls_per_hour: 120,
  max_sessions: 30,
  max_session_seconds: 4 * 3600,
  max_concurrent_jobs: 200,
  max_concurrent_browser_jobs: 50,
  max_tunnels: 10,
  session_replays: true,
  max_browser_profiles: 100,
  max_share_link_days: 90,
  max_phone_pages: 500,
  max_custom_roles: 0,
  max_allowed_networks: 0,
  max_audit_destinations: 1,
  max_slos: 100,
};

const ENTERPRISE: Limits = Limits {
  max_checks: 100_000,
  max_browser_checks: 10_000,
  min_interval_seconds: 10,
  min_browser_interval_seconds: 30,
  max_locations_per_check: 20,
  max_members: 10_000,
  retention_days: 400,
  run_detail_days: RUN_DETAIL_DAYS,
  artifact_days: 90,
  video_days: 30,
  max_video_mb: 500,
  audit_days: 400,
  key_requests_per_minute: 1200,
  org_requests_per_minute: 6000,
  trace: Allowance::Always,
  video: Allowance::Always,
  ai_monthly_calls: 20_000,
  ai_monthly_cents: 100_000,
  agent_monthly_cents: 50_000,
  ai_calls_per_hour: 600,
  max_sessions: 200,
  max_session_seconds: 12 * 3600,
  max_concurrent_jobs: 2_000,
  max_concurrent_browser_jobs: 500,
  max_tunnels: 200,
  session_replays: true,
  max_browser_profiles: 10_000,
  max_share_link_days: 365,
  max_phone_pages: 10_000,
  max_custom_roles: 50,
  max_allowed_networks: 200,
  max_audit_destinations: 5,
  max_slos: 1_000,
};

#[cfg(test)]
#[must_use]
fn limits(plan: &str) -> Limits {
  Plan::parse(plan).limits()
}

/// Unrestricted self-hosted limits when commercial plans are disabled.
#[must_use]
pub const fn unrestricted(retention_days: u32) -> Limits {
  Limits::unrestricted(retention_days)
}

impl Allowance {
  /// Whether a check's capture mode asks for more than this allows.
  const fn refuses(self, mode: CaptureMode) -> bool {
    match self {
      Self::Always => false,
      Self::OnFailure => matches!(mode, CaptureMode::Always),
      Self::Never => !matches!(mode, CaptureMode::Never),
    }
  }

  /// A job's directive held to this allowance, so a check saved before the
  /// allowance shrank keeps no more than it now may.
  #[must_use]
  pub const fn clamp(self, keep: Keep) -> Keep {
    match (self, keep) {
      (Self::Never, _) => Keep::Never,
      (Self::OnFailure, Keep::Always) => Keep::OnFailure,
      (_, keep) => keep,
    }
  }

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Never => "never",
      Self::OnFailure => "on_failure",
      Self::Always => "always",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    match text {
      "never" => Some(Self::Never),
      "on_failure" => Some(Self::OnFailure),
      "always" => Some(Self::Always),
      _ => None,
    }
  }
}

/// What an organization chose to keep, each at most what its plan allows.
/// `None` takes the plan's own limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DataControls {
  /// Days of run history kept: every run for the detail term, then each
  /// check's kept runs and hourly rollups.
  pub run_retention_days: Option<u32>,
  /// Days traces, videos and screenshots are kept.
  pub artifact_retention_days: Option<u32>,
  /// Days videos are kept, when shorter than the artifacts'.
  pub video_retention_days: Option<u32>,
  /// Days the audit log is kept.
  pub audit_retention_days: Option<u32>,
  /// The most any check may keep of its trace.
  pub trace_capture: Option<Allowance>,
  /// The most any check may keep of its video.
  pub video_capture: Option<Allowance>,
  /// Keep replays of browser sessions; `false` keeps none, whatever a
  /// session asks.
  #[serde(default)]
  pub session_replays: Option<bool>,
}

impl DataControls {
  /// The setting that asks for more than `limits` allow, and why.
  #[must_use]
  pub fn excess(&self, limits: &Limits) -> Option<(&'static str, String)> {
    let days = [
      (
        "runRetentionDays",
        self.run_retention_days,
        limits.retention_days,
        "raw runs",
      ),
      (
        "artifactRetentionDays",
        self.artifact_retention_days,
        limits.artifact_days,
        "artifacts",
      ),
      (
        "videoRetentionDays",
        self.video_retention_days,
        limits.video_days,
        "videos",
      ),
      (
        "auditRetentionDays",
        self.audit_retention_days,
        limits.audit_days,
        "the audit log",
      ),
    ];
    for (field, chosen, max, what) in days {
      match chosen {
        Some(0) => return Some((field, "keep for at least one day".to_owned())),
        Some(chosen) if chosen > max => {
          return Some((field, format!("your plan keeps {what} at most {max} days")));
        },
        _ => {},
      }
    }
    if self.trace_capture.is_some_and(|chosen| chosen > limits.trace) {
      return Some(("traceCapture", "your plan does not keep traces that often".to_owned()));
    }
    if self.video_capture.is_some_and(|chosen| chosen > limits.video) {
      return Some(("videoCapture", "your plan does not keep video that often".to_owned()));
    }
    None
  }

  /// Why the organization's own controls refuse `policy`, if they do.
  #[must_use]
  pub fn capture_refusal(&self, policy: CapturePolicy) -> Option<&'static str> {
    if let Some(trace) = self.trace_capture.filter(|allow| allow.refuses(policy.trace)) {
      return Some(match trace {
        Allowance::Never => "this organization does not keep traces",
        _ => "this organization keeps a trace on failure or retry, not on every run",
      });
    }
    if let Some(video) = self.video_capture.filter(|allow| allow.refuses(policy.video)) {
      return Some(match video {
        Allowance::Never => "this organization does not record video",
        _ => "this organization keeps video on failure or retry, not on every run",
      });
    }
    None
  }
}

impl Limits {
  /// Generous limits for self-hosted installs where commercial plans are
  /// disabled: no feature gates, retention governed by the server's own
  /// `retention_days` (defaulting to 90 when 0 is passed).
  #[must_use]
  pub const fn unrestricted(retention_days: u32) -> Self {
    let retention = if retention_days == 0 { 90 } else { retention_days };
    let run_detail = if RUN_DETAIL_DAYS < retention {
      RUN_DETAIL_DAYS
    } else {
      retention
    };
    Self {
      max_checks: 100_000,
      max_browser_checks: 100_000,
      min_interval_seconds: 10,
      min_browser_interval_seconds: 30,
      max_locations_per_check: 100,
      max_members: 100_000,
      retention_days: retention,
      run_detail_days: run_detail,
      artifact_days: retention,
      video_days: retention,
      max_video_mb: 500,
      audit_days: retention,
      key_requests_per_minute: 6_000,
      org_requests_per_minute: 30_000,
      trace: Allowance::Always,
      video: Allowance::Always,
      ai_monthly_calls: 1_000_000,
      ai_monthly_cents: 100_000_000,
      agent_monthly_cents: 100_000_000,
      ai_calls_per_hour: 6_000,
      max_sessions: 1_000,
      max_session_seconds: 24 * 3600,
      max_concurrent_jobs: 10_000,
      max_concurrent_browser_jobs: 2_000,
      max_tunnels: 1_000,
      session_replays: true,
      max_browser_profiles: 100_000,
      max_share_link_days: 365,
      max_phone_pages: 100_000,
      max_custom_roles: 1_000,
      max_allowed_networks: 1_000,
      max_audit_destinations: 100,
      max_slos: 10_000,
    }
  }

  /// The plan's limits narrowed by the organization's data controls.
  #[must_use]
  pub fn narrowed(mut self, controls: &DataControls) -> Self {
    let narrow = |max: u32, chosen: Option<u32>| chosen.map_or(max, |days| days.clamp(1, max));
    self.retention_days = narrow(self.retention_days, controls.run_retention_days);
    self.artifact_days = narrow(self.artifact_days, controls.artifact_retention_days);
    self.video_days = narrow(self.video_days.min(self.artifact_days), controls.video_retention_days);
    self.audit_days = narrow(self.audit_days, controls.audit_retention_days);
    self.trace = controls
      .trace_capture
      .map_or(self.trace, |chosen| chosen.min(self.trace));
    self.video = controls
      .video_capture
      .map_or(self.video, |chosen| chosen.min(self.video));
    self.session_replays &= controls.session_replays.unwrap_or(true);
    self.run_detail_days = self.run_detail_days.min(self.retention_days);
    self
  }

  /// The limits with the server's term for every run's full row, which is
  /// never longer than the history the plan keeps.
  #[must_use]
  pub fn detail_on(mut self, detail_days: u32) -> Self {
    self.run_detail_days = detail_days.clamp(1, self.retention_days);
    self
  }

  #[must_use]
  pub const fn max_video_bytes(&self) -> u64 {
    self.max_video_mb as u64 * 1024 * 1024
  }

  /// Why `policy` is not allowed on this plan, if it is not.
  #[must_use]
  pub fn capture_refusal(&self, policy: CapturePolicy) -> Option<&'static str> {
    let refused = |mode: CaptureMode, allowance: Allowance| allowance.refuses(mode);
    if refused(policy.trace, self.trace) {
      return Some(match self.trace {
        Allowance::Never => "your plan does not keep traces",
        _ => "your plan keeps a trace on failure or retry, not on every run",
      });
    }
    if refused(policy.video, self.video) {
      return Some(match self.video {
        Allowance::Never => "your plan does not record video",
        _ => "your plan keeps video on failure or retry, not on every run",
      });
    }
    None
  }

  #[must_use]
  pub const fn min_interval(&self, kind: CheckKind) -> u32 {
    match kind {
      CheckKind::Browser
      | CheckKind::Performance
      | CheckKind::Accessibility
      | CheckKind::Audit
      | CheckKind::Heap
      | CheckKind::Webmcp => self.min_browser_interval_seconds,
      CheckKind::Http
      | CheckKind::Tcp
      | CheckKind::Heartbeat
      | CheckKind::Dns
      | CheckKind::Ssl
      | CheckKind::Multistep
      | CheckKind::Mcp
      | CheckKind::Llm => self.min_interval_seconds,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn capture_follows_the_plan() {
    let policy = |trace, video| CapturePolicy {
      trace,
      video,
      ..CapturePolicy::default()
    };
    let free = limits("free");
    assert!(free.capture_refusal(CapturePolicy::default()).is_none());
    assert!(
      free
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::Never))
        .is_some()
    );
    assert!(
      free
        .capture_refusal(policy(CaptureMode::OnFailure, CaptureMode::OnFailure))
        .is_some()
    );
    let team = limits("team");
    assert!(
      team
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::OnRetry))
        .is_none()
    );
    assert!(
      team
        .capture_refusal(policy(CaptureMode::OnFailure, CaptureMode::Always))
        .is_some()
    );
    assert!(
      limits("enterprise")
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::Always))
        .is_none()
    );
  }

  #[test]
  fn session_quotas_grow_with_the_plan() {
    for pair in Plan::ALL.windows(2) {
      let (less, more) = (pair[0].limits(), pair[1].limits());
      assert!(less.max_sessions < more.max_sessions, "{pair:?}");
      assert!(less.max_session_seconds < more.max_session_seconds, "{pair:?}");
    }
    assert_eq!(limits("unknown").max_sessions, Plan::Free.limits().max_sessions);
  }

  #[test]
  fn shared_pools_hold_more_at_once_on_each_plan_up() {
    for pair in Plan::ALL.windows(2) {
      let (less, more) = (pair[0].limits(), pair[1].limits());
      assert!(less.max_concurrent_jobs < more.max_concurrent_jobs, "{pair:?}");
      assert!(
        less.max_concurrent_browser_jobs < more.max_concurrent_browser_jobs,
        "{pair:?}"
      );
    }
    for plan in Plan::ALL {
      let limits = plan.limits();
      assert!(limits.max_concurrent_browser_jobs > 0, "{plan:?}");
      assert!(
        limits.max_concurrent_browser_jobs <= limits.max_concurrent_jobs,
        "{plan:?}"
      );
    }
  }

  #[test]
  fn every_plan_bounds_what_ai_may_spend() {
    assert!(Plan::Free.limits().ai_monthly_cents > 0);
    for pair in Plan::ALL.windows(2) {
      let (less, more) = (pair[0].limits(), pair[1].limits());
      assert!(less.ai_monthly_cents < more.ai_monthly_cents, "{pair:?}");
      assert!(less.ai_calls_per_hour < more.ai_calls_per_hour, "{pair:?}");
    }
    assert_eq!(limits("unknown").ai_monthly_cents, Plan::Free.limits().ai_monthly_cents);
  }

  #[test]
  fn videos_are_kept_no_longer_than_artifacts_nor_past_their_size() {
    for plan in Plan::ALL {
      let limits = plan.limits();
      assert!(limits.video_days <= limits.artifact_days, "{plan:?}");
      assert!(limits.max_video_bytes() > 0, "{plan:?}");
    }
    let team = limits("team");
    let shorter_artifacts = DataControls {
      artifact_retention_days: Some(5),
      ..DataControls::default()
    };
    assert_eq!(
      team.narrowed(&shorter_artifacts).video_days,
      5,
      "videos never outlive artifacts"
    );
    let shorter_videos = DataControls {
      video_retention_days: Some(2),
      ..DataControls::default()
    };
    assert_eq!(team.narrowed(&shorter_videos).video_days, 2);
    assert_eq!(team.narrowed(&shorter_videos).artifact_days, team.artifact_days);
    let longer = DataControls {
      video_retention_days: Some(team.video_days + 1),
      ..DataControls::default()
    };
    assert_eq!(longer.excess(&team).map(|(field, _)| field), Some("videoRetentionDays"));
    assert_eq!(team.max_video_bytes(), u64::from(team.max_video_mb) * 1024 * 1024);
  }

  #[test]
  fn no_plan_allows_less_than_the_one_below_it() {
    for pair in Plan::ALL.windows(2) {
      let (less, more) = (pair[0].limits(), pair[1].limits());
      assert!(less.max_checks < more.max_checks, "{pair:?}");
      assert!(less.max_browser_checks < more.max_browser_checks, "{pair:?}");
      assert!(less.max_members < more.max_members, "{pair:?}");
      assert!(less.min_interval_seconds >= more.min_interval_seconds, "{pair:?}");
      assert!(
        less.min_browser_interval_seconds >= more.min_browser_interval_seconds,
        "{pair:?}"
      );
      assert!(less.retention_days <= more.retention_days, "{pair:?}");
      assert!(less.trace <= more.trace && less.video <= more.video, "{pair:?}");
      assert!(less.max_tunnels <= more.max_tunnels, "{pair:?}");
      assert!(less.max_browser_profiles < more.max_browser_profiles, "{pair:?}");
      assert!(less.max_share_link_days < more.max_share_link_days, "{pair:?}");
      assert!(less.max_phone_pages < more.max_phone_pages, "{pair:?}");
      assert!(less.max_custom_roles <= more.max_custom_roles, "{pair:?}");
      assert!(less.max_allowed_networks <= more.max_allowed_networks, "{pair:?}");
      assert!(less.max_audit_destinations <= more.max_audit_destinations, "{pair:?}");
      assert!(less.max_slos < more.max_slos, "{pair:?}");
    }
    assert_eq!(Plan::named("pro"), Some(Plan::Pro));
    assert_eq!(Plan::named("gold"), None);
    assert!(Plan::Free.monthly_browser_minutes().is_some());
    assert!(
      Plan::PAID
        .iter()
        .all(|plan| plan.purchasable() && plan.monthly_browser_minutes().is_none())
    );
  }

  #[test]
  fn every_run_is_kept_no_longer_than_the_history() {
    for plan in Plan::ALL {
      let limits = plan.limits();
      assert!(limits.run_detail_days <= limits.retention_days, "{plan:?}");
      assert_eq!(limits.detail_on(400).run_detail_days, limits.retention_days, "{plan:?}");
      assert_eq!(limits.detail_on(7).run_detail_days, 7, "{plan:?}");
    }
    let shorter = DataControls {
      run_retention_days: Some(14),
      ..DataControls::default()
    };
    assert_eq!(limits("team").narrowed(&shorter).run_detail_days, 14);
  }

  #[test]
  fn organizations_narrow_their_plan() {
    let team = limits("team");
    let controls = DataControls {
      run_retention_days: Some(14),
      artifact_retention_days: None,
      video_retention_days: None,
      audit_retention_days: Some(900),
      trace_capture: Some(Allowance::OnFailure),
      video_capture: Some(Allowance::Never),
      session_replays: Some(false),
    };
    assert_eq!(
      controls.excess(&team).map(|(field, _)| field),
      Some("auditRetentionDays")
    );
    assert!(team.session_replays, "a plan keeps replays");
    assert!(
      !team.narrowed(&controls).session_replays,
      "an organization may keep none"
    );
    let narrowed = team.narrowed(&controls);
    assert_eq!(narrowed.retention_days, 14);
    assert_eq!(narrowed.artifact_days, team.artifact_days);
    assert_eq!(narrowed.audit_days, team.audit_days, "never beyond the plan");
    assert_eq!(narrowed.trace, Allowance::OnFailure);
    assert_eq!(Allowance::OnFailure.clamp(Keep::Always), Keep::OnFailure);
    assert_eq!(Allowance::Never.clamp(Keep::OnFailure), Keep::Never);
    assert!(
      controls
        .capture_refusal(CapturePolicy {
          trace: CaptureMode::OnFailure,
          video: CaptureMode::OnFailure,
          ..CapturePolicy::default()
        })
        .is_some_and(|why| why.contains("video"))
    );
    assert!(
      DataControls {
        trace_capture: Some(Allowance::Always),
        ..DataControls::default()
      }
      .excess(&limits("free"))
      .is_some()
    );
  }

  #[test]
  fn unrestricted_limits_lift_free_paywalls_and_honor_retention() {
    let free = Plan::Free.limits();
    let self_hosted = Limits::unrestricted(120);
    assert!(self_hosted.max_checks > free.max_checks);
    assert!(self_hosted.max_browser_checks > free.max_browser_checks);
    assert!(self_hosted.max_members > free.max_members);
    assert!(self_hosted.max_locations_per_check > free.max_locations_per_check);
    assert!(self_hosted.min_interval_seconds < free.min_interval_seconds);
    assert!(self_hosted.min_browser_interval_seconds < free.min_browser_interval_seconds);
    assert!(self_hosted.max_custom_roles > 0);
    assert!(self_hosted.max_allowed_networks > 0);
    assert!(self_hosted.max_audit_destinations > 0);
    assert!(self_hosted.max_phone_pages > 0);
    assert!(self_hosted.max_sessions > free.max_sessions);
    assert!(self_hosted.max_tunnels > free.max_tunnels);
    assert!(self_hosted.max_browser_profiles > free.max_browser_profiles);
    assert!(self_hosted.max_concurrent_jobs > free.max_concurrent_jobs);
    assert!(self_hosted.max_concurrent_browser_jobs > free.max_concurrent_browser_jobs);
    assert!(self_hosted.ai_monthly_calls > free.ai_monthly_calls);
    assert!(self_hosted.agent_monthly_cents > free.agent_monthly_cents);
    assert_eq!(self_hosted.trace, Allowance::Always);
    assert_eq!(self_hosted.video, Allowance::Always);
    assert_eq!(self_hosted.max_share_link_days, 365);
    assert_eq!(self_hosted.retention_days, 120);
    assert_eq!(self_hosted.artifact_days, 120);
    assert_eq!(self_hosted.video_days, 120);
    assert_eq!(self_hosted.audit_days, 120);
    assert_eq!(self_hosted.run_detail_days, RUN_DETAIL_DAYS);
    assert!(
      self_hosted
        .capture_refusal(CapturePolicy {
          trace: CaptureMode::Always,
          video: CaptureMode::Always,
          ..CapturePolicy::default()
        })
        .is_none()
    );

    let default_retention = unrestricted(0);
    assert_eq!(default_retention.retention_days, 90);
    let short_retention = unrestricted(14);
    assert_eq!(short_retention.retention_days, 14);
    assert_eq!(short_retention.run_detail_days, 14);
  }
}
