//! What an API key may do, as permission scopes, and which scope each route
//! needs. The route table is the only place that decides it: [`OrgAccess`]
//! looks the matched route up for every API-key request, and the MCP server
//! uses the same table to hide tools a key could not call.
//!
//! [`OrgAccess`]: crate::auth::OrgAccess

use axum::http::Method;
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
pub enum Scope {
  /// Projects, checks, runs, stats, reports, jobs, agent runs, sessions and
  /// their replays, locations, environments, variables and secret names.
  #[serde(rename = "checks:read")]
  ChecksRead,
  /// Create, change and delete checks; deploy; start agent runs and decide
  /// what they propose; record a check in a session; test unsaved
  /// definitions.
  #[serde(rename = "checks:write")]
  ChecksWrite,
  /// Create projects, where the person's role and the organization let them;
  /// the person becomes the new project's admin. Archiving and deleting one
  /// stay admin work.
  #[serde(rename = "projects:write")]
  ProjectsWrite,
  /// Run checks now, alone or in batches, and cancel their jobs.
  #[serde(rename = "runs:trigger")]
  RunsTrigger,
  /// Ship a suite's files, start suite runs and cancel them: what CI needs
  /// for `ferricheck run`.
  #[serde(rename = "suites:run")]
  SuitesRun,
  /// Open browser sessions, connect to their CDP and MCP endpoints, watch
  /// and drive them, and end them: what remote browsers for CI and agents
  /// need.
  #[serde(rename = "sessions:run")]
  SessionsRun,
  #[serde(rename = "incidents:read")]
  IncidentsRead,
  /// Open, acknowledge, resolve and comment on incidents; diagnose runs.
  #[serde(rename = "incidents:write")]
  IncidentsWrite,
  /// Channels, alert routes, escalation policies, on-call schedules,
  /// maintenance windows and the delivery log.
  #[serde(rename = "alerting:read")]
  AlertingRead,
  #[serde(rename = "alerting:write")]
  AlertingWrite,
  #[serde(rename = "status_pages:read")]
  StatusPagesRead,
  #[serde(rename = "status_pages:write")]
  StatusPagesWrite,
  /// Secrets, variables and environments.
  #[serde(rename = "secrets:write")]
  SecretsWrite,
  /// Create tunnels, change their allowlists, create and revoke their keys,
  /// disconnect their agents and delete them: a tunnel's key reaches into
  /// the network its agent runs in.
  #[serde(rename = "tunnels:write")]
  TunnelsWrite,
  /// Approve and reject screenshot comparisons, which makes approved
  /// screenshots baselines, and merge a branch's baselines into the
  /// default branch.
  #[serde(rename = "visual:approve")]
  VisualApprove,
  /// Everything, including members, keys, single sign-on, locations, audit
  /// and billing.
  #[serde(rename = "admin")]
  Admin,
}

impl Scope {
  pub const ALL: [Self; 16] = [
    Self::ChecksRead,
    Self::ChecksWrite,
    Self::ProjectsWrite,
    Self::RunsTrigger,
    Self::SuitesRun,
    Self::SessionsRun,
    Self::IncidentsRead,
    Self::IncidentsWrite,
    Self::AlertingRead,
    Self::AlertingWrite,
    Self::StatusPagesRead,
    Self::StatusPagesWrite,
    Self::SecretsWrite,
    Self::TunnelsWrite,
    Self::VisualApprove,
    Self::Admin,
  ];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::ChecksRead => "checks:read",
      Self::ChecksWrite => "checks:write",
      Self::ProjectsWrite => "projects:write",
      Self::RunsTrigger => "runs:trigger",
      Self::SuitesRun => "suites:run",
      Self::SessionsRun => "sessions:run",
      Self::IncidentsRead => "incidents:read",
      Self::IncidentsWrite => "incidents:write",
      Self::AlertingRead => "alerting:read",
      Self::AlertingWrite => "alerting:write",
      Self::StatusPagesRead => "status_pages:read",
      Self::StatusPagesWrite => "status_pages:write",
      Self::SecretsWrite => "secrets:write",
      Self::TunnelsWrite => "tunnels:write",
      Self::VisualApprove => "visual:approve",
      Self::Admin => "admin",
    }
  }

  const fn bit(self) -> u16 {
    1 << self as u16
  }

  /// The scopes holding this one grants as well: writing a resource means
  /// reading it, and triggering a run means seeing the check.
  const fn implied(self) -> u16 {
    let also = match self {
      Self::ChecksWrite
      | Self::ProjectsWrite
      | Self::RunsTrigger
      | Self::SuitesRun
      | Self::SessionsRun
      | Self::TunnelsWrite
      | Self::VisualApprove => Self::ChecksRead.bit(),
      Self::IncidentsWrite => Self::IncidentsRead.bit(),
      Self::AlertingWrite => Self::AlertingRead.bit(),
      Self::StatusPagesWrite => Self::StatusPagesRead.bit(),
      Self::Admin => u16::MAX,
      _ => 0,
    };
    self.bit() | also
  }

  const fn writes(self) -> bool {
    matches!(
      self,
      Self::ChecksWrite
        | Self::ProjectsWrite
        | Self::RunsTrigger
        | Self::SuitesRun
        | Self::SessionsRun
        | Self::IncidentsWrite
        | Self::AlertingWrite
        | Self::StatusPagesWrite
        | Self::SecretsWrite
        | Self::TunnelsWrite
        | Self::VisualApprove
    )
  }
}

impl std::str::FromStr for Scope {
  type Err = ferricheck_core::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    Self::ALL
      .into_iter()
      .find(|scope| scope.as_str() == s)
      .ok_or_else(|| ferricheck_core::model::UnknownVariant {
        kind: "Scope",
        value: s.to_owned(),
      })
  }
}

impl std::fmt::Display for Scope {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// A set of scopes with their implications folded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scopes(u16);

impl Scopes {
  pub const EVERYTHING: Self = Self(u16::MAX);
  pub const NOTHING: Self = Self(0);

  #[must_use]
  pub fn of(scopes: &[Scope]) -> Self {
    Self(scopes.iter().fold(0, |bits, scope| bits | scope.implied()))
  }

  /// What a person or a key holding `role` and no explicit scopes may do.
  #[must_use]
  pub fn for_role(role: Role) -> Self {
    match role {
      Role::Owner | Role::Admin => Self::EVERYTHING,
      Role::Member => Self::of(&[
        Scope::ChecksWrite,
        Scope::ProjectsWrite,
        Scope::RunsTrigger,
        Scope::SuitesRun,
        Scope::SessionsRun,
        Scope::IncidentsWrite,
        Scope::AlertingWrite,
        Scope::StatusPagesWrite,
        Scope::SecretsWrite,
        Scope::VisualApprove,
      ]),
      Role::Viewer | Role::Guest => Self::of(&[
        Scope::ChecksRead,
        Scope::IncidentsRead,
        Scope::AlertingRead,
        Scope::StatusPagesRead,
      ]),
    }
  }

  #[must_use]
  pub const fn allows(self, scope: Scope) -> bool {
    self.0 & scope.bit() != 0
  }

  #[must_use]
  pub fn contains(self, other: Self) -> bool {
    self.0 & other.0 == other.0
  }

  /// What both sets allow.
  #[must_use]
  pub const fn intersection(self, other: Self) -> Self {
    Self(self.0 & other.0)
  }

  /// What either set allows.
  #[must_use]
  pub const fn union(self, other: Self) -> Self {
    Self(self.0 | other.0)
  }

  /// The role handlers check for a key holding these scopes. Channels,
  /// secrets, tunnels, status page layout and creating projects (unless the
  /// organization lets members) are admin work for a person, so a key
  /// allowed to do them acts as an admin; the route table still keeps it to
  /// the routes its scopes open. Otherwise member with any scope that
  /// changes something, else viewer.
  #[must_use]
  pub fn role(self) -> Role {
    if [
      Scope::Admin,
      Scope::ProjectsWrite,
      Scope::AlertingWrite,
      Scope::StatusPagesWrite,
      Scope::SecretsWrite,
      Scope::TunnelsWrite,
    ]
    .into_iter()
    .any(|scope| self.allows(scope))
    {
      Role::Admin
    } else if Scope::ALL.into_iter().any(|scope| scope.writes() && self.allows(scope)) {
      Role::Member
    } else {
      Role::Viewer
    }
  }

  /// Each scope held, implications included, in [`Scope::ALL`] order.
  #[must_use]
  pub fn list(self) -> Vec<Scope> {
    Scope::ALL.into_iter().filter(|scope| self.allows(*scope)).collect()
  }
}

/// What a route needs beyond a valid credential for its organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
  /// Any key of the organization: the organization's own name and plan.
  Nothing,
  Scope(Scope),
}

/// The scope a route under `/api/v1/orgs/{org}` needs, by method and the
/// route's path template. `None` for a route this table does not know, which
/// callers treat as needing `admin`, so a new route is closed to scoped keys
/// until it is given a scope here.
#[must_use]
pub fn for_route(method: &Method, template: &str) -> Option<Need> {
  use Scope::{
    Admin, AlertingRead, AlertingWrite, ChecksRead, IncidentsRead, ProjectsWrite, SecretsWrite, StatusPagesRead,
    StatusPagesWrite,
  };
  let rest = template.strip_prefix("/api/v1/orgs/{org}")?;
  let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
  let read = *method == Method::GET || *method == Method::HEAD;
  let pick = |reading: Scope, writing: Scope| Need::Scope(if read { reading } else { writing });
  let need = match segments.as_slice() {
    ["projects", "{project}", inner @ ..] => return in_project(inner, read),
    [] if read => Need::Nothing,
    ["overview" | "events" | "resolve"] | ["usage" | "views", ..] | ["reports", _] => Need::Scope(ChecksRead),
    ["incidents" | "follow-ups"] if read => Need::Scope(IncidentsRead),
    // Each project section's list across the projects the caller reaches.
    [
      "checks" | "runs" | "suites" | "suite-runs" | "sessions" | "agent-runs" | "tunnels" | "environments"
      | "browser-files" | "browser-profiles" | "metrics",
    ] if read => Need::Scope(ChecksRead),
    ["projects"] => pick(ChecksRead, ProjectsWrite),
    ["locations" | "runners" | "billing" | "roles", ..] => pick(ChecksRead, Admin),
    ["variables" | "secret-stores", ..] => pick(ChecksRead, SecretsWrite),
    [
      "channels" | "alert-routes" | "escalation-policies" | "maintenance" | "deliveries" | "schedules" | "on-call",
      ..,
    ] => pick(AlertingRead, AlertingWrite),
    ["status-pages" | "notices", ..] => pick(StatusPagesRead, StatusPagesWrite),
    []
    | [
      "members" | "invitations" | "api-keys" | "agents" | "agent-policy" | "sso" | "domains" | "group-roles"
      | "scim-tokens" | "audit" | "data-controls" | "data-export" | "observability" | "deleted-projects" | "leave"
      | "encryption" | "anthropic-key" | "ai-provider" | "network" | "audit-destinations",
      ..,
    ] => Need::Scope(Admin),
    _ => return None,
  };
  Some(need)
}

/// The scope a route under `/api/v1/orgs/{org}/projects/{project}` needs, by
/// the segments after the project.
fn in_project(segments: &[&str], read: bool) -> Option<Need> {
  use Scope::{
    Admin, AlertingRead, AlertingWrite, ChecksRead, ChecksWrite, IncidentsRead, IncidentsWrite, RunsTrigger,
    SecretsWrite, SessionsRun, SuitesRun, TunnelsWrite, VisualApprove,
  };
  let pick = |reading: Scope, writing: Scope| Need::Scope(if read { reading } else { writing });
  let need = match segments {
    // Muting a suite's tests in bulk needs the same scope as muting a single test.
    ["suites", "{id}", "tests", "mute-bulk"] if !read => Need::Scope(SuitesRun),
    // The project itself: its name, access, keys, CI trust and visual
    // settings, and its suites' names, default branches and who they tell.
    [] | ["api-keys" | "agent-settings"] | ["members" | "trust-policies" | "suites", ..] | ["visual", "settings"] => {
      pick(ChecksRead, Admin)
    },
    // Archiving, the slugs it had before, and what deleting it takes.
    ["archive" | "unarchive" | "impact"] | ["slugs" | "audit", ..] => Need::Scope(Admin),
    ["checks", "{id}", "run"] | ["batches"] | ["jobs", "{id}", "cancel"] if !read => Need::Scope(RunsTrigger),
    ["runs", "{id}", "diagnose"] => Need::Scope(IncidentsWrite),
    ["suite-runs" | "suite-listings", ..] | ["tests", "{id}", ..] => pick(ChecksRead, SuitesRun),
    // Uploading a suite's files is part of running it; nothing reads them back.
    ["blobs" | "manifests", ..] => Need::Scope(SuitesRun),
    // Deciding on a screenshot rewrites the baseline others compare against.
    ["visual", ..] => pick(ChecksRead, VisualApprove),
    // Connecting to a session, whatever the method, drives its browser.
    ["sessions", "{id}", "socket" | "cdp" | "mcp"] => Need::Scope(SessionsRun),
    ["sessions" | "browser-profiles", ..] => pick(ChecksRead, SessionsRun),
    // An ephemeral tunnel opens for either a suite run (`suites:run`) or a
    // browser session (`sessions:run`), and can be closed by its opener or a
    // tunnel admin (`tunnels:write`). All three imply `checks:read`; the
    // handler enforces `ProjectAction::SuitesRun`, `ProjectAction::SessionsRun`,
    // or `ProjectAction::TunnelsEdit`.
    ["tunnels", "ephemeral", ..] if !read => Need::Scope(ChecksRead),
    ["tunnels", ..] => pick(ChecksRead, TunnelsWrite),
    // Export also marks the project's checks as managed by deploy.
    ["checks" | "agent-runs" | "share-links" | "slos" | "change-events", ..] | ["deploy" | "export"] => {
      pick(ChecksRead, ChecksWrite)
    },
    ["bot-auth", ..] => pick(ChecksRead, Admin),
    // Opening the project (`visit`) writes only to the caller's own Recent list.
    ["visit" | "runs" | "usage"] | ["setup", ..] | ["runs" | "batches" | "jobs", "{id}", ..] => Need::Scope(ChecksRead),
    ["locations"] if read => Need::Scope(ChecksRead),
    ["variables" | "environments" | "browser-files", ..] => pick(ChecksRead, SecretsWrite),
    ["incidents" | "follow-ups", ..] => pick(IncidentsRead, IncidentsWrite),
    ["maintenance" | "alert-routes" | "deliveries", ..] => pick(AlertingRead, AlertingWrite),
    _ => return None,
  };
  Some(need)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_round_trip() {
    for scope in Scope::ALL {
      assert_eq!(scope.as_str().parse::<Scope>().unwrap(), scope);
      assert_eq!(serde_json::to_value(scope).unwrap(), scope.as_str());
    }
    assert!("checks:delete".parse::<Scope>().is_err());
  }

  #[test]
  fn writing_implies_reading_and_admin_implies_all() {
    let write = Scopes::of(&[Scope::ChecksWrite]);
    assert!(write.allows(Scope::ChecksRead));
    assert!(!write.allows(Scope::IncidentsRead));
    assert!(Scopes::of(&[Scope::Admin]).contains(Scopes::for_role(Role::Member)));
    assert!(!Scopes::of(&[Scope::IncidentsRead]).allows(Scope::IncidentsWrite));
    let viewer = Scopes::for_role(Role::Viewer);
    let granted = Scopes::of(&[Scope::ChecksWrite, Scope::IncidentsRead]);
    assert_eq!(
      granted.intersection(viewer).list(),
      vec![Scope::ChecksRead, Scope::IncidentsRead]
    );
  }

  #[test]
  fn roles_map_to_scopes_and_back() {
    for role in [Role::Admin, Role::Viewer] {
      assert_eq!(Scopes::for_role(role).role(), role);
    }
    assert!(Scopes::for_role(Role::Member).contains(Scopes::for_role(Role::Viewer)));
    assert!(!Scopes::for_role(Role::Member).allows(Scope::Admin));
    assert_eq!(Scopes::of(&[Scope::RunsTrigger]).role(), Role::Member);
    assert_eq!(
      Scopes::of(&[Scope::ChecksWrite, Scope::IncidentsWrite]).role(),
      Role::Member
    );
    assert_eq!(Scopes::of(&[Scope::SecretsWrite]).role(), Role::Admin);
    assert_eq!(Scopes::of(&[Scope::ChecksRead]).role(), Role::Viewer);
  }

  /// An agent creates a project with `projects:write`; archiving or
  /// deleting one, or changing who reaches it, still takes `admin`.
  #[test]
  fn creating_a_project_needs_projects_write_alone() {
    let need = |method: Method, path: &str| for_route(&method, path);
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects"),
      Some(Need::Scope(Scope::ProjectsWrite))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    for (method, path) in [
      (Method::PATCH, "/api/v1/orgs/{org}/projects/{project}"),
      (Method::DELETE, "/api/v1/orgs/{org}/projects/{project}"),
      (Method::POST, "/api/v1/orgs/{org}/projects/{project}/archive"),
      (Method::POST, "/api/v1/orgs/{org}/projects/{project}/members"),
    ] {
      assert_eq!(need(method, path), Some(Need::Scope(Scope::Admin)), "{path}");
    }
    let projects = Scopes::of(&[Scope::ProjectsWrite]);
    assert!(projects.allows(Scope::ChecksRead));
    assert_eq!(projects.role(), Role::Admin, "the person's own role caps it");
    assert!(Scopes::for_role(Role::Member).allows(Scope::ProjectsWrite));
    assert!(!Scopes::for_role(Role::Viewer).allows(Scope::ProjectsWrite));
  }

  #[test]
  #[expect(
    clippy::too_many_lines,
    reason = "exhaustively verifies scope mapping across all API routes in one table test"
  )]
  fn routes_need_the_expected_scope() {
    let need = |method: Method, path: &str| for_route(&method, path);
    assert_eq!(need(Method::GET, "/api/v1/orgs/{org}"), Some(Need::Nothing));
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/checks/{id}/run"),
      Some(Need::Scope(Scope::RunsTrigger))
    );
    assert_eq!(
      need(Method::PUT, "/api/v1/orgs/{org}/projects/{project}/checks/{id}"),
      Some(Need::Scope(Scope::ChecksWrite))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/runs/{id}/network"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(
        Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge"
      ),
      Some(Need::Scope(Scope::IncidentsWrite))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/api-keys"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/sessions/{id}"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(
        Method::GET,
        "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/replay"
      ),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(
        Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control"
      ),
      Some(Need::Scope(Scope::SessionsRun))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/suite-runs"),
      Some(Need::Scope(Scope::SuitesRun))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/blobs/missing"),
      Some(Need::Scope(Scope::SuitesRun))
    );
    assert_eq!(
      need(
        Method::GET,
        "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests"
      ),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/metrics"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(need(Method::POST, "/api/v1/orgs/{org}/metrics"), None);
    assert_eq!(need(Method::GET, "/api/v1/orgs/{org}/something-new"), None);
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/visual/comparisons"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    for path in ["review", "merge"] {
      assert_eq!(
        need(
          Method::POST,
          &format!("/api/v1/orgs/{{org}}/projects/{{project}}/visual/{path}")
        ),
        Some(Need::Scope(Scope::VisualApprove)),
        "{path} changes baselines"
      );
    }
    assert_eq!(
      need(Method::PUT, "/api/v1/orgs/{org}/projects/{project}/visual/settings"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/sessions"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/sessions"),
      Some(Need::Scope(Scope::SessionsRun))
    );
    for path in ["cdp", "mcp", "socket"] {
      assert_eq!(
        need(
          Method::GET,
          &format!("/api/v1/orgs/{{org}}/projects/{{project}}/sessions/{{id}}/{path}")
        ),
        Some(Need::Scope(Scope::SessionsRun)),
        "reading {path} drives the browser"
      );
    }
    assert_eq!(
      need(
        Method::PATCH,
        "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/tunnel"
      ),
      Some(Need::Scope(Scope::SessionsRun))
    );
    assert_eq!(
      need(
        Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/command"
      ),
      Some(Need::Scope(Scope::SessionsRun))
    );
    assert_eq!(
      need(
        Method::GET,
        "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/devtools"
      ),
      Some(Need::Scope(Scope::ChecksRead))
    );
  }

  #[test]
  fn tunnels_are_managed_with_their_own_scope_and_opened_for_a_run_with_suites() {
    let need = |method: Method, path: &str| for_route(&method, path);
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/tunnels"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/tunnels"),
      Some(Need::Scope(Scope::TunnelsWrite))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys"),
      Some(Need::Scope(Scope::TunnelsWrite))
    );
    assert_eq!(
      need(
        Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents/{agent}/disconnect"
      ),
      Some(Need::Scope(Scope::TunnelsWrite))
    );
    assert_eq!(
      need(Method::GET, "/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(Method::POST, "/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral"),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert_eq!(
      need(
        Method::DELETE,
        "/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral/{id}"
      ),
      Some(Need::Scope(Scope::ChecksRead))
    );
    assert!(Scopes::of(&[Scope::SuitesRun]).allows(Scope::ChecksRead));
    assert!(Scopes::of(&[Scope::SessionsRun]).allows(Scope::ChecksRead));
    let tunnels = Scopes::of(&[Scope::TunnelsWrite]);
    assert!(tunnels.allows(Scope::ChecksRead));
    assert_eq!(tunnels.role(), Role::Admin, "a project admin's work");
    assert!(!Scopes::for_role(Role::Member).allows(Scope::TunnelsWrite));
  }

  #[test]
  fn running_sessions_is_its_own_scope() {
    let sessions = Scopes::of(&[Scope::SessionsRun]);
    assert!(sessions.allows(Scope::ChecksRead));
    assert!(!sessions.allows(Scope::ChecksWrite));
    assert!(!Scopes::of(&[Scope::SuitesRun]).allows(Scope::SessionsRun));
    assert_eq!(sessions.role(), Role::Member);
    assert!(Scopes::for_role(Role::Member).allows(Scope::SessionsRun));
    assert!(!Scopes::for_role(Role::Viewer).allows(Scope::SessionsRun));
  }

  #[test]
  fn suite_analytics_and_export_routes_need_checks_read() {
    for path in [
      "/api/v1/orgs/{org}/projects/{project}/suites/{id}/trends",
      "/api/v1/orgs/{org}/projects/{project}/suites/{id}/matrix",
      "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/export",
      "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/export",
    ] {
      assert_eq!(
        for_route(&Method::GET, path),
        Some(Need::Scope(Scope::ChecksRead)),
        "{path}"
      );
    }
  }

  #[test]
  fn triage_bulk_mute_and_ai_provider_scopes() {
    assert_eq!(
      for_route(&Method::GET, "/api/v1/orgs/{org}/ai-provider"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      for_route(&Method::PUT, "/api/v1/orgs/{org}/ai-provider"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      for_route(&Method::DELETE, "/api/v1/orgs/{org}/ai-provider"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      for_route(
        &Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests/mute-bulk"
      ),
      Some(Need::Scope(Scope::SuitesRun))
    );
    assert_eq!(
      for_route(&Method::PATCH, "/api/v1/orgs/{org}/projects/{project}/suites/{id}"),
      Some(Need::Scope(Scope::Admin))
    );
    assert_eq!(
      for_route(
        &Method::PUT,
        "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/{test_id}/triage"
      ),
      Some(Need::Scope(Scope::SuitesRun))
    );
    assert_eq!(
      for_route(
        &Method::POST,
        "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/triage-bulk"
      ),
      Some(Need::Scope(Scope::SuitesRun))
    );
  }

  /// Every organization route in the API has a scope; one missing would be
  /// closed to every key short of admin.
  #[test]
  fn every_organization_route_has_a_scope() {
    let doc = serde_json::to_value(crate::api::openapi()).unwrap();
    for (path, item) in doc["paths"].as_object().unwrap() {
      if !path.starts_with("/api/v1/orgs/{org}") {
        continue;
      }
      for method in item.as_object().unwrap().keys() {
        let method: Method = method.to_uppercase().parse().unwrap();
        assert!(for_route(&method, path).is_some(), "{method} {path} has no scope");
      }
    }
  }
}
