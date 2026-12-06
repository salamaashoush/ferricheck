use serde::{Deserialize, Serialize};

macro_rules! text_enum {
  ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
    $(#[$meta])*
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum $name { $($(#[$vmeta])* $variant),+ }

    impl $name {
      pub const ALL: &'static [Self] = &[$(Self::$variant),+];

      #[must_use]
      pub const fn as_str(self) -> &'static str {
        match self { $(Self::$variant => $text),+ }
      }
    }

    impl std::str::FromStr for $name {
      type Err = UnknownVariant;
      fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
          $($text => Ok(Self::$variant),)+
          _ => Err(UnknownVariant { kind: stringify!($name), value: s.to_owned() }),
        }
      }
    }

    impl std::fmt::Display for $name {
      fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
      }
    }
  };
}

#[derive(Debug, thiserror::Error)]
#[error("unknown {kind} {value}")]
pub struct UnknownVariant {
  pub kind: &'static str,
  pub value: String,
}

text_enum!(
  /// A role in an organization, ordered from most to least privileged. A
  /// guest reaches no project by default, only those it is a member of.
  Role { Owner = "owner", Admin = "admin", Member = "member", Viewer = "viewer", Guest = "guest" }
);

impl Role {
  const fn rank(self) -> u8 {
    match self {
      Self::Owner => 4,
      Self::Admin => 3,
      Self::Member => 2,
      Self::Viewer => 1,
      Self::Guest => 0,
    }
  }

  #[must_use]
  pub const fn at_least(self, other: Self) -> bool {
    self.rank() >= other.rank()
  }
}

text_enum!(
  /// A role in one project, ordered from most to least privileged.
  ProjectRole { Admin = "admin", Member = "member", Viewer = "viewer" }
);

impl ProjectRole {
  const fn rank(self) -> u8 {
    match self {
      Self::Admin => 2,
      Self::Member => 1,
      Self::Viewer => 0,
    }
  }

  #[must_use]
  pub const fn at_least(self, other: Self) -> bool {
    self.rank() >= other.rank()
  }

  /// The higher of the two.
  #[must_use]
  pub const fn max(self, other: Self) -> Self {
    if self.at_least(other) { self } else { other }
  }

  /// The lower of the two.
  #[must_use]
  pub const fn min(self, other: Self) -> Self {
    if self.at_least(other) { other } else { self }
  }
}

impl From<ProjectRole> for Role {
  fn from(role: ProjectRole) -> Self {
    match role {
      ProjectRole::Admin => Self::Admin,
      ProjectRole::Member => Self::Member,
      ProjectRole::Viewer => Self::Viewer,
    }
  }
}

text_enum!(
  /// What everyone in the organization gets in a project unless given more.
  #[derive(Default)]
  DefaultAccess { None = "none", Viewer = "viewer", #[default] Member = "member", Admin = "admin" }
);

impl DefaultAccess {
  #[must_use]
  pub const fn role(self) -> Option<ProjectRole> {
    match self {
      Self::None => None,
      Self::Viewer => Some(ProjectRole::Viewer),
      Self::Member => Some(ProjectRole::Member),
      Self::Admin => Some(ProjectRole::Admin),
    }
  }
}

text_enum!(CheckKind {
  Http = "http",
  Tcp = "tcp",
  Browser = "browser",
  Performance = "performance",
  Heartbeat = "heartbeat",
  Dns = "dns",
  Ssl = "ssl",
  Multistep = "multistep",
  Accessibility = "accessibility",
  Audit = "audit",
  Heap = "heap",
  Mcp = "mcp",
  Llm = "llm",
  Webmcp = "webmcp",
});

impl CheckKind {
  /// Heartbeats are judged by the control plane; everything else needs a runner.
  #[must_use]
  pub const fn needs_runner(self) -> bool {
    !matches!(self, Self::Heartbeat)
  }

  /// Holds a browser while it runs, so it counts against browser limits.
  #[must_use]
  pub const fn uses_browser(self) -> bool {
    matches!(
      self,
      Self::Browser | Self::Performance | Self::Accessibility | Self::Audit | Self::Heap | Self::Webmcp
    )
  }
}

text_enum!(RunStatus { Passed = "passed", Degraded = "degraded", Failed = "failed", Error = "error" });

impl RunStatus {
  /// Degraded is slow but working, so it neither opens nor holds an incident.
  #[must_use]
  pub const fn is_failure(self) -> bool {
    matches!(self, Self::Failed | Self::Error)
  }
}

text_enum!(
  /// Why a run ended in `error`. The check's own definition (a script with
  /// no tests, one that does not compile) counts against it like a failure;
  /// the platform (a runner lost, a job that could not be prepared,
  /// ferridriver unable to start) says nothing about the target, so it is
  /// retried elsewhere and kept out of incidents and uptime. A tunnel
  /// with no agent for a connection the run tried (`tunnel_offline`) is
  /// not judged either, and not retried elsewhere, since every location
  /// goes through the same tunnel. Nor is a run never sent because a name
  /// its definition reads has no value (`configuration`): every location
  /// would read the same nothing.
  ErrorCause {
    Check = "check",
    Platform = "platform",
    TunnelOffline = "tunnel_offline",
    Configuration = "configuration",
  }
);

impl ErrorCause {
  /// Another location would fare no better: the tunnel or the values are
  /// the same everywhere.
  #[must_use]
  pub const fn retried_elsewhere(self) -> bool {
    matches!(self, Self::Platform)
  }
}

impl ErrorCause {
  /// The run says nothing about the target, so it is shown and never
  /// judged.
  #[must_use]
  pub const fn is_unjudged(self) -> bool {
    !matches!(self, Self::Check)
  }
}

text_enum!(Trigger { Schedule = "schedule", Manual = "manual", Api = "api", Retry = "retry", Draft = "draft" });

text_enum!(IncidentStatus { Open = "open", Acknowledged = "acknowledged", Resolved = "resolved" });

text_enum!(JobKind {
  Run = "run",
  Trial = "trial",
  /// One unit of a suite run: a group of a CI suite's tests.
  Suite = "suite",
  /// A browser kept alive for someone elsewhere to drive (see
  /// `crate::session`).
  Session = "session",
  /// A suite's tests listed from its shipped files.
  Listing = "listing",
});

impl JobKind {
  /// What a current runner runs.
  pub const CURRENT: &'static [Self] = &[Self::Run, Self::Trial, Self::Suite, Self::Session, Self::Listing];

  /// Whether a job of this kind runs code its organization chose, and so
  /// needs a sandbox on a pool shared between organizations. A suite runs
  /// its specs, and listing one loads them; a session hands its browser to whoever drives it, over CDP
  /// or MCP as freely as a script; every other job with a browser loads a
  /// page the organization picked, whose JavaScript can read `file://`
  /// URLs and open sockets (WebRTC) no proxy setting covers. The checks a
  /// runner judges itself (HTTP, TCP, DNS, SSL, multistep) run nothing of
  /// the organization's. `job_runs_customer_code` in SQL is the same rule.
  #[must_use]
  pub const fn runs_customer_code(self, uses_browser: bool) -> bool {
    match self {
      Self::Suite | Self::Session | Self::Listing => true,
      Self::Run | Self::Trial => uses_browser,
    }
  }
}

text_enum!(
  /// What a session offers whoever drives it: ferridriver's session
  /// protocol (screencast, input and the recorder, through the session's
  /// socket), a Chrome `DevTools` Protocol endpoint for Playwright-compatible
  /// clients and agent frameworks, or ferridriver's MCP server over HTTP.
  #[derive(Default)]
  SessionKind { #[default] Ferridriver = "ferridriver", Cdp = "cdp", Mcp = "mcp" }
);

text_enum!(
  /// Which ferridriver command runs a suite: `test` for JS/TS specs, `bdd`
  /// for Cucumber features.
  #[derive(Default)]
  SuiteMode { #[default] Test = "test", Bdd = "bdd" }
);

text_enum!(
  /// The slot a job holds on its runner while it runs. Every job holds a
  /// CPU slot; a browser job holds a browser slot as well.
  Resource { Cpu = "cpu", Browser = "browser" }
);

text_enum!(
  /// How a runner separates jobs: as processes on a machine its owner
  /// trusts, or each in a fresh sandbox. A sandbox runner can take work
  /// that asks only for processes, never the other way round.
  #[derive(Default)]
  Isolation { #[default] Process = "process", Sandbox = "sandbox" }
);

text_enum!(ChannelKind {
  Email = "email",
  Slack = "slack",
  Webhook = "webhook",
  Pagerduty = "pagerduty",
  Discord = "discord",
  Teams = "teams",
  Jsm = "jsm",
  IncidentIo = "incident_io",
  Servicenow = "servicenow",
  Jira = "jira",
});

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn roles_order_by_privilege() {
    assert!(Role::Owner.at_least(Role::Admin));
    assert!(Role::Member.at_least(Role::Member));
    assert!(!Role::Viewer.at_least(Role::Member));
    assert!(Role::Viewer.at_least(Role::Guest));
    assert!(!Role::Guest.at_least(Role::Viewer));
    assert_eq!(ProjectRole::Viewer.max(ProjectRole::Admin), ProjectRole::Admin);
    assert_eq!(ProjectRole::Member.min(ProjectRole::Viewer), ProjectRole::Viewer);
  }

  #[test]
  fn text_round_trips() {
    for kind in CheckKind::ALL {
      assert_eq!(kind.as_str().parse::<CheckKind>().unwrap(), *kind);
    }
    assert!(CheckKind::Audit.uses_browser());
    assert!(CheckKind::Audit.needs_runner());
    assert!(CheckKind::Heap.uses_browser());
    assert!(CheckKind::Heap.needs_runner());
    assert!(!CheckKind::Mcp.uses_browser());
    assert!(CheckKind::Mcp.needs_runner());
    assert!(!CheckKind::Llm.uses_browser());
    assert!(CheckKind::Llm.needs_runner());
    assert!(CheckKind::Webmcp.uses_browser());
    assert!(CheckKind::Webmcp.needs_runner());
    assert!("nope".parse::<RunStatus>().is_err());
  }
}

text_enum!(
  /// Whether every location runs each interval, or one location in turn.
  #[derive(Default)]
  RunStrategy { #[default] Parallel = "parallel", RoundRobin = "round_robin" }
);

text_enum!(
  /// How the wait before each retry grows.
  #[derive(Default)]
  RetryBackoff { #[default] Fixed = "fixed", Linear = "linear", Exponential = "exponential" }
);

text_enum!(
  /// How bad an incident is: a check's setting, carried by the incidents it
  /// opens and changeable on each.
  #[derive(Default)]
  Severity { Critical = "critical", #[default] Major = "major", Minor = "minor" }
);
