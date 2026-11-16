//! The access model: what a principal may do in an organization and in each
//! of its projects.
//!
//! A principal (a person's membership, an API key, and through either an
//! identity-provider group) has an organization [`Role`] and any number of
//! project memberships. [`standing`] decides its role in one project, and
//! everything else asks it: [`OrgAccess`](crate::auth::OrgAccess) computes
//! a caller's reach with it on every request, the project access page
//! explains each principal's role with it, and the aggregates filter by the
//! reach it produced. Handlers never compare roles themselves; they ask
//! whether the caller may take a [`ProjectAction`] or an [`OrgAction`], and
//! the `can` lists the API returns come from the same table, so the web
//! offers exactly what the handlers allow.

use ferricheck_core::{DefaultAccess, ProjectRole, Role};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::scopes::{Scope, Scopes};

/// Where a principal's role in a project comes from, most decisive first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum AccessSource {
  /// An organization owner or admin is admin in every project.
  Organization { role: Role },
  /// A membership held directly.
  Membership,
  /// A membership an identity-provider group holds.
  Group { name: String },
  /// The project's default access, capped by the organization role.
  DefaultAccess,
}

/// A membership a principal holds in one project.
#[derive(Debug, Clone)]
pub struct Held {
  pub role: ProjectRole,
  /// `None` for the principal's own membership.
  pub group: Option<String>,
}

/// A principal's role in one project, and the grant that gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
  pub role: ProjectRole,
  pub source: AccessSource,
}

/// The rule. A principal's role in a project is the highest of: admin, for
/// an organization owner or admin; the project's default access, capped by
/// the organization role (a member is not capped, a viewer gets viewer at
/// most, a guest nothing); and each membership held directly or through a
/// group. The organization role caps default access and not memberships,
/// so an auditor reads every open project without being added to each, a
/// contractor reaches nothing they were not given, and either can be given
/// more in one project. `None`: the project is not reached at all.
#[must_use]
pub fn standing(org: Role, default: DefaultAccess, held: &[Held]) -> Option<Standing> {
  if org.at_least(Role::Admin) {
    return Some(Standing {
      role: ProjectRole::Admin,
      source: AccessSource::Organization { role: org },
    });
  }
  let mut best: Option<Standing> = None;
  let mut offer = |role: ProjectRole, source: AccessSource| {
    if best.as_ref().is_none_or(|held| !held.role.at_least(role)) {
      best = Some(Standing { role, source });
    }
  };
  for membership in held.iter().filter(|held| held.group.is_none()) {
    offer(membership.role, AccessSource::Membership);
  }
  for membership in held {
    if let Some(name) = &membership.group {
      offer(membership.role, AccessSource::Group { name: name.clone() });
    }
  }
  let by_default = match org {
    Role::Member => default.role(),
    Role::Viewer => default.role().map(|role| role.min(ProjectRole::Viewer)),
    Role::Owner | Role::Admin | Role::Guest => None,
  };
  if let Some(role) = by_default {
    offer(role, AccessSource::DefaultAccess);
  }
  best
}

/// The projects a caller reaches, each with its role there.
#[derive(Debug, Clone)]
pub enum Reach {
  /// Every project of the organization, in one role: admin for its owners
  /// and admins, viewer for staff looking in.
  Every(ProjectRole),
  /// These projects, sorted by id, with the role in each.
  Only { ids: Vec<Uuid>, roles: Vec<ProjectRole> },
}

impl Reach {
  #[must_use]
  pub fn role_in(&self, project: Uuid) -> Option<ProjectRole> {
    match self {
      Self::Every(role) => Some(*role),
      Self::Only { ids, roles } => ids.binary_search(&project).ok().map(|at| roles[at]),
    }
  }

  /// For queries: `($n::uuid[] IS NULL OR project_id = ANY($n))`.
  #[must_use]
  pub fn ids(&self) -> Option<&[Uuid]> {
    match self {
      Self::Every(_) => None,
      Self::Only { ids, .. } => Some(ids),
    }
  }

  /// The highest role held in any project.
  #[must_use]
  pub fn highest(&self) -> Option<ProjectRole> {
    match self {
      Self::Every(role) => Some(*role),
      Self::Only { roles, .. } => roles.iter().copied().reduce(ProjectRole::max),
    }
  }

  /// The same projects, no role above `cap`: what a credential whose
  /// scopes amount to less than its principal holds may do.
  #[must_use]
  pub fn capped(self, cap: ProjectRole) -> Self {
    match self {
      Self::Every(role) => Self::Every(role.min(cap)),
      Self::Only { ids, roles } => Self::Only {
        ids,
        roles: roles.into_iter().map(|role| role.min(cap)).collect(),
      },
    }
  }

  /// `project` alone, in the role held there; nothing when it is not
  /// reached at all.
  #[must_use]
  pub fn narrowed_to(self, project: Uuid) -> Self {
    let (ids, roles) = self.role_in(project).map(|role| (project, role)).into_iter().unzip();
    Self::Only { ids, roles }
  }

  fn of(org: Role, rows: impl IntoIterator<Item = (Uuid, DefaultAccess, Vec<Held>)>) -> Self {
    let mut reached: Vec<(Uuid, ProjectRole)> = rows
      .into_iter()
      .filter_map(|(id, default, held)| standing(org, default, &held).map(|standing| (id, standing.role)))
      .collect();
    reached.sort_unstable_by_key(|(id, _)| *id);
    let (ids, roles) = reached.into_iter().unzip();
    Self::Only { ids, roles }
  }
}

/// The highest role a principal holds anywhere in the organization, as an
/// organization role: what bounds the scopes a role key or an agent may
/// hold, since a guest made admin of one project does admin's work there.
#[must_use]
pub fn highest(org: Role, reach: &Reach) -> Role {
  reach.highest().map_or(org, |role| {
    let role = Role::from(role);
    if org.at_least(role) { org } else { role }
  })
}

/// The scopes a key holds: those it was made with, or for a key made with a
/// role, those of the most it does anywhere, so a guest key admin of one
/// project can do an admin's work there.
#[must_use]
pub fn key_scopes(role: Role, reach: &Reach, explicit: Option<&[Scope]>) -> Scopes {
  explicit.map_or_else(|| Scopes::for_role(highest(role, reach)), Scopes::of)
}

/// The project role a set of scopes allows at most.
#[must_use]
pub fn scope_cap(scopes: Scopes) -> ProjectRole {
  match scopes.role() {
    Role::Owner | Role::Admin => ProjectRole::Admin,
    Role::Member => ProjectRole::Member,
    Role::Viewer | Role::Guest => ProjectRole::Viewer,
  }
}

/// What a person reaches in the organization by their role, their own
/// memberships and their groups' (the groups their last sign-in reported
/// and those SCIM provisioned).
pub async fn person_reach(db: &PgPool, org: Uuid, user: Uuid, role: Role) -> sqlx::Result<Reach> {
  person_reach_among(db, org, user, role, Among::Live).await
}

/// Which of an organization's projects a reach is over: the live ones, or
/// those deleted and waiting for their purge, which only restoring reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Among {
  Live,
  Deleted,
}

/// [`person_reach`] over the projects `among` names.
pub async fn person_reach_among(db: &PgPool, org: Uuid, user: Uuid, role: Role, among: Among) -> sqlx::Result<Reach> {
  if role.at_least(Role::Admin) {
    return match among {
      Among::Live => every(db, org, ProjectRole::Admin).await,
      Among::Deleted => Ok(Reach::Every(ProjectRole::Admin)),
    };
  }
  let rows = sqlx::query!(
    r#"WITH groups AS (
         SELECT g AS name FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = $1 AND i.user_id = $2
         UNION
         SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
         WHERE sg.org_id = $1 AND gm.user_id = $2
       )
       SELECT p.id, p.default_access,
              coalesce(array_agg(pm.role) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "roles!",
              coalesce(array_agg(coalesce(pm.group_name, '')) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "groups!"
       FROM projects p
       LEFT JOIN project_members pm ON pm.project_id = p.id
         AND (pm.user_id = $2 OR pm.group_name IN (SELECT name FROM groups))
       WHERE p.org_id = $1 AND (p.deleted_at IS NOT NULL) = $3
       GROUP BY p.id"#,
    org,
    user,
    among == Among::Deleted,
  )
  .fetch_all(db)
  .await?;
  rows
    .into_iter()
    .map(|row| Ok((row.id, parse(&row.default_access)?, held(&row.roles, &row.groups)?)))
    .collect::<sqlx::Result<Vec<_>>>()
    .map(|rows| Reach::of(role, rows))
}

/// What an API key reaches by its role and its memberships.
pub async fn key_reach(db: &PgPool, org: Uuid, key: Uuid, role: Role) -> sqlx::Result<Reach> {
  key_reach_among(db, org, key, role, Among::Live).await
}

/// [`key_reach`] over the projects `among` names.
pub async fn key_reach_among(db: &PgPool, org: Uuid, key: Uuid, role: Role, among: Among) -> sqlx::Result<Reach> {
  if role.at_least(Role::Admin) {
    return match among {
      Among::Live => every(db, org, ProjectRole::Admin).await,
      Among::Deleted => Ok(Reach::Every(ProjectRole::Admin)),
    };
  }
  let rows = sqlx::query!(
    r#"SELECT p.id, p.default_access,
              coalesce(array_agg(pm.role) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "roles!"
       FROM projects p
       LEFT JOIN project_members pm ON pm.project_id = p.id AND pm.key_id = $2
       WHERE p.org_id = $1 AND (p.deleted_at IS NOT NULL) = $3
       GROUP BY p.id"#,
    org,
    key,
    among == Among::Deleted,
  )
  .fetch_all(db)
  .await?;
  rows
    .into_iter()
    .map(|row| {
      let groups = vec![String::new(); row.roles.len()];
      Ok((row.id, parse(&row.default_access)?, held(&row.roles, &groups)?))
    })
    .collect::<sqlx::Result<Vec<_>>>()
    .map(|rows| Reach::of(role, rows))
}

/// Every live project of the organization in `role`. A deleted project is
/// out of every list and aggregate at once, so while one waits for its
/// purge the reach names the others rather than all.
pub async fn every(db: &PgPool, org: Uuid, role: ProjectRole) -> sqlx::Result<Reach> {
  let any_deleted = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND deleted_at IS NOT NULL) AS "e!""#,
    org
  )
  .fetch_one(db)
  .await?;
  if !any_deleted {
    return Ok(Reach::Every(role));
  }
  let mut ids = sqlx::query_scalar!("SELECT id FROM projects WHERE org_id = $1 AND deleted_at IS NULL", org)
    .fetch_all(db)
    .await?;
  ids.sort_unstable();
  let roles = vec![role; ids.len()];
  Ok(Reach::Only { ids, roles })
}

/// Memberships as the reach queries return them: parallel arrays, an empty
/// group name for a membership held directly.
fn held(roles: &[String], groups: &[String]) -> sqlx::Result<Vec<Held>> {
  roles
    .iter()
    .zip(groups)
    .map(|(role, group)| {
      Ok(Held {
        role: parse(role)?,
        group: (!group.is_empty()).then(|| group.clone()),
      })
    })
    .collect()
}

pub(crate) fn parse<T: std::str::FromStr<Err = ferricheck_core::model::UnknownVariant>>(text: &str) -> sqlx::Result<T> {
  text.parse().map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

/// Something a caller may do inside one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, utoipa::ToSchema)]
pub enum ProjectAction {
  /// Create, change, mute and delete checks; agent runs and recordings;
  /// deploy and export; test unsaved definitions.
  #[serde(rename = "checks.edit")]
  ChecksEdit,
  /// Run checks now, alone or in batches, and cancel their jobs.
  #[serde(rename = "checks.run")]
  ChecksRun,
  /// Open incidents by hand; acknowledge, resolve and comment on them;
  /// diagnose runs.
  #[serde(rename = "incidents.respond")]
  IncidentsRespond,
  /// Start, rerun and cancel suite runs.
  #[serde(rename = "suites.run")]
  SuitesRun,
  /// Open and drive browser sessions.
  #[serde(rename = "sessions.run")]
  SessionsRun,
  /// Approve and reject screenshots; merge baselines.
  #[serde(rename = "visual.review")]
  VisualReview,
  /// The project's environments, variables, secrets and browser files.
  #[serde(rename = "values.edit")]
  ValuesEdit,
  /// Create tunnels, change them, manage their keys and agents, and delete
  /// them.
  #[serde(rename = "tunnels.edit")]
  TunnelsEdit,
  /// The project's alert routes and maintenance windows.
  #[serde(rename = "alerts.edit")]
  AlertsEdit,
  /// Rename the project; its default access, visual settings and CI trust.
  #[serde(rename = "project.edit")]
  ProjectEdit,
  /// Archive the project, and bring it back.
  #[serde(rename = "project.archive")]
  ProjectArchive,
  /// Who reaches the project and in what role; keys for it alone.
  #[serde(rename = "access.edit")]
  AccessEdit,
  #[serde(rename = "project.delete")]
  ProjectDelete,
  /// The organization's audit log, the entries about this project.
  #[serde(rename = "audit.read")]
  AuditRead,
  /// Share a run, a suite run, an incident or a session's recording with
  /// someone outside the organization, and revoke such links.
  #[serde(rename = "share_links.manage")]
  ShareLinks,
}

impl ProjectAction {
  pub const ALL: &'static [Self] = &[
    Self::ChecksEdit,
    Self::ChecksRun,
    Self::IncidentsRespond,
    Self::SuitesRun,
    Self::SessionsRun,
    Self::VisualReview,
    Self::ShareLinks,
    Self::ValuesEdit,
    Self::TunnelsEdit,
    Self::AlertsEdit,
    Self::ProjectEdit,
    Self::ProjectArchive,
    Self::AccessEdit,
    Self::ProjectDelete,
    Self::AuditRead,
  ];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::ChecksEdit => "checks.edit",
      Self::ChecksRun => "checks.run",
      Self::IncidentsRespond => "incidents.respond",
      Self::SuitesRun => "suites.run",
      Self::SessionsRun => "sessions.run",
      Self::VisualReview => "visual.review",
      Self::ValuesEdit => "values.edit",
      Self::TunnelsEdit => "tunnels.edit",
      Self::AlertsEdit => "alerts.edit",
      Self::ProjectEdit => "project.edit",
      Self::ProjectArchive => "project.archive",
      Self::AccessEdit => "access.edit",
      Self::ProjectDelete => "project.delete",
      Self::AuditRead => "audit.read",
      Self::ShareLinks => "share_links.manage",
    }
  }
}

impl ProjectAction {
  #[must_use]
  pub const fn role(self) -> ProjectRole {
    match self {
      Self::ChecksEdit
      | Self::ChecksRun
      | Self::IncidentsRespond
      | Self::SuitesRun
      | Self::SessionsRun
      | Self::VisualReview
      | Self::ShareLinks => ProjectRole::Member,
      Self::ValuesEdit
      | Self::TunnelsEdit
      | Self::AlertsEdit
      | Self::ProjectEdit
      | Self::ProjectArchive
      | Self::AccessEdit
      | Self::ProjectDelete
      | Self::AuditRead => ProjectRole::Admin,
    }
  }

  /// The scope a key or agent needs for it: the one the routes taking the
  /// action need in [`crate::scopes::for_route`].
  #[must_use]
  pub const fn scope(self) -> Scope {
    match self {
      Self::ChecksEdit | Self::ShareLinks => Scope::ChecksWrite,
      Self::ChecksRun => Scope::RunsTrigger,
      Self::IncidentsRespond => Scope::IncidentsWrite,
      Self::SuitesRun => Scope::SuitesRun,
      Self::SessionsRun => Scope::SessionsRun,
      Self::VisualReview => Scope::VisualApprove,
      Self::ValuesEdit => Scope::SecretsWrite,
      Self::TunnelsEdit => Scope::TunnelsWrite,
      Self::AlertsEdit => Scope::AlertingWrite,
      Self::ProjectEdit | Self::ProjectArchive | Self::AccessEdit | Self::ProjectDelete | Self::AuditRead => {
        Scope::Admin
      },
    }
  }

  /// Whether the action stays open in an archived project, whose pages
  /// otherwise read only: bringing it back, deleting it, and reading its
  /// audit log.
  #[must_use]
  pub const fn while_archived(self) -> bool {
    matches!(self, Self::ProjectArchive | Self::ProjectDelete | Self::AuditRead)
  }

  #[must_use]
  pub const fn denial(self) -> &'static str {
    match self.role() {
      ProjectRole::Admin => "only an admin of this project can do this",
      ProjectRole::Member | ProjectRole::Viewer => "viewers of this project cannot make changes",
    }
  }
}

/// Something a caller may do across the organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, utoipa::ToSchema)]
pub enum OrgAction {
  /// Create a project, becoming its admin.
  #[serde(rename = "projects.create")]
  ProjectsCreate,
  /// The organization's name, address, two-factor policy, data controls
  /// and observability export.
  #[serde(rename = "organization.edit")]
  OrganizationEdit,
  #[serde(rename = "organization.delete")]
  OrganizationDelete,
  /// Invite people, change their roles and remove them.
  #[serde(rename = "members.manage")]
  MembersManage,
  /// Make someone an owner, or change or remove an owner.
  #[serde(rename = "owners.manage")]
  OwnersManage,
  #[serde(rename = "keys.manage")]
  KeysManage,
  /// Every member's connected agents, and the policy they are held to.
  #[serde(rename = "agents.manage")]
  AgentsManage,
  /// Single sign-on, domains, group roles and SCIM.
  #[serde(rename = "sso.manage")]
  SsoManage,
  #[serde(rename = "billing.manage")]
  BillingManage,
  /// Locations and their runners.
  #[serde(rename = "locations.manage")]
  LocationsManage,
  /// Variables and secrets every project reads.
  #[serde(rename = "values.edit")]
  ValuesEdit,
  /// Read the organization's channels, escalation policies and
  /// deliveries: everyone but a guest.
  #[serde(rename = "alerts.read")]
  AlertsRead,
  /// Alert channels, and replaying what they sent.
  #[serde(rename = "channels.edit")]
  ChannelsEdit,
  /// Organization-wide alert routes and maintenance windows, which cover
  /// every project, and escalation policies.
  #[serde(rename = "alerts.edit")]
  AlertsEdit,
  /// Create, lay out and delete status pages.
  #[serde(rename = "status_pages.edit")]
  StatusPagesEdit,
  /// Write, update and resolve status reports, and publish drafts.
  #[serde(rename = "status_reports.post")]
  StatusReportsPost,
  #[serde(rename = "audit.read")]
  AuditRead,
}

impl OrgAction {
  pub const ALL: &'static [Self] = &[
    Self::ProjectsCreate,
    Self::OrganizationEdit,
    Self::OrganizationDelete,
    Self::MembersManage,
    Self::OwnersManage,
    Self::KeysManage,
    Self::AgentsManage,
    Self::SsoManage,
    Self::BillingManage,
    Self::LocationsManage,
    Self::ValuesEdit,
    Self::AlertsRead,
    Self::ChannelsEdit,
    Self::AlertsEdit,
    Self::StatusPagesEdit,
    Self::StatusReportsPost,
    Self::AuditRead,
  ];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::ProjectsCreate => "projects.create",
      Self::OrganizationEdit => "organization.edit",
      Self::OrganizationDelete => "organization.delete",
      Self::MembersManage => "members.manage",
      Self::OwnersManage => "owners.manage",
      Self::KeysManage => "keys.manage",
      Self::AgentsManage => "agents.manage",
      Self::SsoManage => "sso.manage",
      Self::BillingManage => "billing.manage",
      Self::LocationsManage => "locations.manage",
      Self::ValuesEdit => "values.edit",
      Self::AlertsRead => "alerts.read",
      Self::ChannelsEdit => "channels.edit",
      Self::AlertsEdit => "alerts.edit",
      Self::StatusPagesEdit => "status_pages.edit",
      Self::StatusReportsPost => "status_reports.post",
      Self::AuditRead => "audit.read",
    }
  }
}

impl OrgAction {
  /// The organization role the action needs. Creating projects is
  /// members' unless the organization keeps it to admins.
  #[must_use]
  pub const fn role(self, members_create_projects: bool) -> Role {
    match self {
      Self::ProjectsCreate if members_create_projects => Role::Member,
      Self::StatusReportsPost => Role::Member,
      Self::AlertsRead => Role::Viewer,
      Self::OrganizationDelete | Self::OwnersManage | Self::BillingManage => Role::Owner,
      Self::ProjectsCreate
      | Self::OrganizationEdit
      | Self::MembersManage
      | Self::KeysManage
      | Self::AgentsManage
      | Self::SsoManage
      | Self::LocationsManage
      | Self::ValuesEdit
      | Self::ChannelsEdit
      | Self::AlertsEdit
      | Self::StatusPagesEdit
      | Self::AuditRead => Role::Admin,
    }
  }

  #[must_use]
  pub const fn scope(self) -> Scope {
    match self {
      Self::ValuesEdit => Scope::SecretsWrite,
      Self::AlertsRead => Scope::AlertingRead,
      Self::ChannelsEdit | Self::AlertsEdit => Scope::AlertingWrite,
      Self::StatusPagesEdit | Self::StatusReportsPost => Scope::StatusPagesWrite,
      Self::ProjectsCreate => Scope::ProjectsWrite,
      Self::OrganizationEdit
      | Self::OrganizationDelete
      | Self::MembersManage
      | Self::OwnersManage
      | Self::KeysManage
      | Self::AgentsManage
      | Self::SsoManage
      | Self::BillingManage
      | Self::LocationsManage
      | Self::AuditRead => Scope::Admin,
    }
  }

  #[must_use]
  pub const fn denial(self, members_create_projects: bool) -> &'static str {
    match self.role(members_create_projects) {
      Role::Owner => "only an owner can do this",
      Role::Admin => "only an admin can do this",
      Role::Member | Role::Viewer | Role::Guest => "only members of the organization can do this",
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn own(role: ProjectRole) -> Held {
    Held { role, group: None }
  }

  fn group(role: ProjectRole, name: &str) -> Held {
    Held {
      role,
      group: Some(name.to_owned()),
    }
  }

  #[test]
  fn owners_and_admins_are_admins_everywhere() {
    for org in [Role::Owner, Role::Admin] {
      for default in DefaultAccess::ALL {
        let standing = standing(org, *default, &[own(ProjectRole::Viewer)]).unwrap();
        assert_eq!(standing.role, ProjectRole::Admin);
        assert_eq!(standing.source, AccessSource::Organization { role: org });
      }
    }
  }

  #[test]
  fn default_access_is_capped_by_the_organization_role() {
    let role = |org, default| standing(org, default, &[]).map(|standing| standing.role);
    for default in DefaultAccess::ALL {
      assert_eq!(role(Role::Member, *default), default.role(), "{default}");
      assert_eq!(
        role(Role::Viewer, *default),
        default.role().map(|_| ProjectRole::Viewer),
        "{default}"
      );
      assert_eq!(role(Role::Guest, *default), None, "{default}");
    }
  }

  #[test]
  fn the_highest_grant_wins_and_memberships_are_not_capped() {
    let guest = standing(
      Role::Guest,
      DefaultAccess::Admin,
      &[own(ProjectRole::Viewer), group(ProjectRole::Admin, "ops")],
    )
    .unwrap();
    assert_eq!(guest.role, ProjectRole::Admin);
    assert_eq!(guest.source, AccessSource::Group { name: "ops".to_owned() });
    let viewer = standing(Role::Viewer, DefaultAccess::Member, &[own(ProjectRole::Member)]).unwrap();
    assert_eq!(viewer.role, ProjectRole::Member);
    assert_eq!(viewer.source, AccessSource::Membership);
    // On a tie the membership explains the role, not the default.
    let member = standing(Role::Member, DefaultAccess::Member, &[own(ProjectRole::Member)]).unwrap();
    assert_eq!(member.source, AccessSource::Membership);
    let by_default = standing(Role::Member, DefaultAccess::Admin, &[own(ProjectRole::Member)]).unwrap();
    assert_eq!(by_default.role, ProjectRole::Admin);
    assert_eq!(by_default.source, AccessSource::DefaultAccess);
  }

  #[test]
  fn reach_keeps_only_reached_projects_in_order() {
    let a = Uuid::from_u128(2);
    let b = Uuid::from_u128(1);
    let c = Uuid::from_u128(3);
    let reach = Reach::of(
      Role::Viewer,
      [
        (a, DefaultAccess::Member, vec![]),
        (b, DefaultAccess::None, vec![own(ProjectRole::Admin)]),
        (c, DefaultAccess::None, vec![]),
      ],
    );
    assert_eq!(reach.ids(), Some(&[b, a][..]));
    assert_eq!(reach.role_in(a), Some(ProjectRole::Viewer));
    assert_eq!(reach.role_in(b), Some(ProjectRole::Admin));
    assert_eq!(reach.role_in(c), None);
    assert_eq!(reach.highest(), Some(ProjectRole::Admin));
    assert_eq!(highest(Role::Viewer, &reach), Role::Admin);
    let capped = reach.capped(ProjectRole::Member);
    assert_eq!(capped.role_in(b), Some(ProjectRole::Member));
  }

  #[test]
  fn every_action_names_a_scope_its_role_holds() {
    for action in ProjectAction::ALL {
      assert!(
        Scopes::for_role(Role::from(action.role())).allows(action.scope()),
        "{}",
        action.as_str()
      );
    }
  }
}
