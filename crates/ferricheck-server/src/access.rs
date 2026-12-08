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
use serde::{Deserialize, Serialize};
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
  /// The project actions a custom role adds; nothing for a built-in role.
  pub extra: ProjectActions,
}

/// A principal's role in one project, and the grant that gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
  pub role: ProjectRole,
  pub source: AccessSource,
  /// What custom roles add to the role: every membership's, and the
  /// organization role's when it is custom.
  pub extra: ProjectActions,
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
  standing_with(org, ProjectActions::NONE, default, held)
}

/// [`standing`] for a principal whose organization role is custom, adding
/// `everywhere` (its project actions) to each project it reaches.
#[must_use]
pub fn standing_with(org: Role, everywhere: ProjectActions, default: DefaultAccess, held: &[Held]) -> Option<Standing> {
  if org.at_least(Role::Admin) {
    return Some(Standing {
      role: ProjectRole::Admin,
      source: AccessSource::Organization { role: org },
      extra: ProjectActions::NONE,
    });
  }
  let mut best: Option<(ProjectRole, AccessSource)> = None;
  let mut offer = |role: ProjectRole, source: AccessSource| {
    if best.as_ref().is_none_or(|(held, _)| !held.at_least(role)) {
      best = Some((role, source));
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
  let extra = held
    .iter()
    .fold(everywhere, |extra, membership| extra.union(membership.extra));
  best.map(|(role, source)| Standing { role, source, extra })
}

/// The projects a caller reaches, each with its role there and what custom
/// roles add to it.
#[derive(Debug, Clone)]
pub enum Reach {
  /// Every project of the organization, in one role: admin for its owners
  /// and admins, viewer for staff looking in.
  Every(ProjectRole),
  /// These projects, sorted by id, with the role in each and the project
  /// actions custom roles add there.
  Only {
    ids: Vec<Uuid>,
    roles: Vec<ProjectRole>,
    extra: Vec<ProjectActions>,
  },
}

impl Reach {
  /// No project at all.
  #[must_use]
  pub const fn nothing() -> Self {
    Self::Only {
      ids: Vec::new(),
      roles: Vec::new(),
      extra: Vec::new(),
    }
  }

  /// One project, in `role`.
  #[must_use]
  pub fn one(project: Uuid, role: ProjectRole) -> Self {
    Self::Only {
      ids: vec![project],
      roles: vec![role],
      extra: vec![ProjectActions::NONE],
    }
  }

  #[must_use]
  pub fn role_in(&self, project: Uuid) -> Option<ProjectRole> {
    self.grant_in(project).map(|(role, _)| role)
  }

  /// The role held in `project` and what custom roles add there.
  #[must_use]
  pub fn grant_in(&self, project: Uuid) -> Option<(ProjectRole, ProjectActions)> {
    match self {
      Self::Every(role) => Some((*role, ProjectActions::NONE)),
      Self::Only { ids, roles, extra } => ids.binary_search(&project).ok().map(|at| (roles[at], extra[at])),
    }
  }

  /// Every project reached, with its role and what custom roles add.
  pub fn grants(&self) -> Box<dyn Iterator<Item = (ProjectRole, ProjectActions)> + '_> {
    match self {
      Self::Every(role) => Box::new(std::iter::once((*role, ProjectActions::NONE))),
      Self::Only { roles, extra, .. } => Box::new(roles.iter().copied().zip(extra.iter().copied())),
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

  /// Every project action custom roles add anywhere.
  #[must_use]
  pub fn extra_anywhere(&self) -> ProjectActions {
    self
      .grants()
      .fold(ProjectActions::NONE, |all, (_, extra)| all.union(extra))
  }

  /// The same projects, no role above `cap`: what a credential whose
  /// scopes amount to less than its principal holds may do.
  #[must_use]
  pub fn capped(self, cap: ProjectRole) -> Self {
    match self {
      Self::Every(role) => Self::Every(role.min(cap)),
      Self::Only { ids, roles, extra } => Self::Only {
        ids,
        roles: roles.into_iter().map(|role| role.min(cap)).collect(),
        extra,
      },
    }
  }

  /// `project` alone, in the role held there; nothing when it is not
  /// reached at all.
  #[must_use]
  pub fn narrowed_to(self, project: Uuid) -> Self {
    match self.grant_in(project) {
      Some((role, extra)) => Self::Only {
        ids: vec![project],
        roles: vec![role],
        extra: vec![extra],
      },
      None => Self::nothing(),
    }
  }

  fn of(
    org: Role,
    everywhere: ProjectActions,
    rows: impl IntoIterator<Item = (Uuid, DefaultAccess, Vec<Held>)>,
  ) -> Self {
    let mut reached: Vec<(Uuid, ProjectRole, ProjectActions)> = rows
      .into_iter()
      .filter_map(|(id, default, held)| {
        standing_with(org, everywhere, default, &held).map(|standing| (id, standing.role, standing.extra))
      })
      .collect();
    reached.sort_unstable_by_key(|(id, _, _)| *id);
    let mut ids = Vec::with_capacity(reached.len());
    let mut roles = Vec::with_capacity(reached.len());
    let mut extra = Vec::with_capacity(reached.len());
    for (id, role, added) in reached {
      ids.push(id);
      roles.push(role);
      extra.push(added);
    }
    Self::Only { ids, roles, extra }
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
/// role, those of the most it does anywhere and of every action a custom
/// role gives it, so a guest key admin of one project can do an admin's
/// work there.
#[must_use]
pub fn key_scopes(role: Role, reach: &Reach, custom: Custom, explicit: Option<&[Scope]>) -> Scopes {
  explicit.map_or_else(|| role_scopes(role, reach, custom), Scopes::of)
}

/// The scopes a principal's roles amount to: its built-in role's, at the
/// most it holds anywhere, and those each action its custom roles hold
/// needs.
#[must_use]
pub fn role_scopes(role: Role, reach: &Reach, custom: Custom) -> Scopes {
  let project = reach.extra_anywhere().union(custom.project);
  let scopes = ProjectAction::ALL
    .iter()
    .filter(|action| project.contains(**action))
    .map(|action| action.scope())
    .chain(
      OrgAction::ALL
        .iter()
        .filter(|action| custom.org.contains(**action))
        .map(|action| action.scope()),
    )
    .collect::<Vec<_>>();
  Scopes::for_role(highest(role, reach)).union(Scopes::of(&scopes))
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

/// What custom roles give a principal across the organization: the custom
/// role it holds there, and for a person those mapped to the
/// identity-provider groups they are in, whose actions add up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Custom {
  pub org: OrgActions,
  /// Added in every project the principal reaches.
  pub project: ProjectActions,
}

impl Custom {
  pub const NONE: Self = Self {
    org: OrgActions::NONE,
    project: ProjectActions::NONE,
  };

  #[must_use]
  pub fn of(org: &[String], project: &[String]) -> Self {
    Self {
      org: OrgActions::parse(org),
      project: ProjectActions::parse(project),
    }
  }
}

/// The custom roles a person holds in `org`: their membership's, and those
/// the groups their last sign-in reported or SCIM provisioned are mapped to.
pub async fn person_custom(db: &PgPool, org: Uuid, user: Uuid) -> sqlx::Result<Custom> {
  let row = sqlx::query!(
    r#"WITH groups AS (
         SELECT g AS name FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = $1 AND i.user_id = $2
         UNION
         SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
         WHERE sg.org_id = $1 AND gm.user_id = $2
       ), held AS (
         SELECT r.org_actions, r.project_actions FROM memberships m JOIN org_roles r ON r.id = m.custom_role_id
         WHERE m.org_id = $1 AND m.user_id = $2 AND m.suspended_at IS NULL
         UNION ALL
         SELECT r.org_actions, r.project_actions FROM group_roles gr JOIN org_roles r ON r.id = gr.custom_role_id
         WHERE gr.org_id = $1 AND gr.group_name IN (SELECT name FROM groups)
       )
       SELECT coalesce((SELECT array_agg(DISTINCT a) FROM held, unnest(held.org_actions) a), '{}') AS "org!",
              coalesce((SELECT array_agg(DISTINCT a) FROM held, unnest(held.project_actions) a), '{}') AS "project!""#,
    org,
    user,
  )
  .fetch_one(db)
  .await?;
  Ok(Custom::of(&row.org, &row.project))
}

/// The custom role an API key was made with, if any.
pub async fn key_custom(db: &PgPool, key: Uuid) -> sqlx::Result<Custom> {
  let row = sqlx::query!(
    "SELECT r.org_actions, r.project_actions FROM api_keys k JOIN org_roles r ON r.id = k.custom_role_id
     WHERE k.id = $1",
    key,
  )
  .fetch_optional(db)
  .await?;
  Ok(row.map_or(Custom::NONE, |row| Custom::of(&row.org_actions, &row.project_actions)))
}

/// What a person reaches in the organization by their role, their own
/// memberships and their groups' (the groups their last sign-in reported
/// and those SCIM provisioned).
pub async fn person_reach(db: &PgPool, org: Uuid, user: Uuid, role: Role) -> sqlx::Result<Reach> {
  let (_, reach) = person_standing(db, org, user, role, Among::Live).await?;
  Ok(reach)
}

/// Custom role actions and project reach for a person, resolved in parallel
/// (and skipping custom-role queries for owners, who already hold every
/// action).
pub async fn person_standing(
  db: &PgPool,
  org: Uuid,
  user: Uuid,
  role: Role,
  among: Among,
) -> sqlx::Result<(Custom, Reach)> {
  if role == Role::Owner {
    let reach = match among {
      Among::Live => every(db, org, ProjectRole::Admin).await?,
      Among::Deleted => Reach::Every(ProjectRole::Admin),
    };
    return Ok((Custom::NONE, reach));
  }
  if role.at_least(Role::Admin) {
    let reach_fut = async {
      match among {
        Among::Live => every(db, org, ProjectRole::Admin).await,
        Among::Deleted => Ok(Reach::Every(ProjectRole::Admin)),
      }
    };
    return tokio::try_join!(person_custom(db, org, user), reach_fut);
  }
  let (custom, rows) = tokio::try_join!(person_custom(db, org, user), person_reach_rows(db, org, user, among))?;
  Ok((custom, Reach::of(role, custom.project, rows)))
}

/// Which of an organization's projects a reach is over: the live ones, or
/// those deleted and waiting for their purge, which only restoring reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Among {
  Live,
  Deleted,
}

/// [`person_reach`] over the projects `among` names, for a person holding
/// `custom` across the organization.
pub async fn person_reach_among(
  db: &PgPool,
  org: Uuid,
  user: Uuid,
  role: Role,
  custom: Custom,
  among: Among,
) -> sqlx::Result<Reach> {
  if role.at_least(Role::Admin) {
    return match among {
      Among::Live => every(db, org, ProjectRole::Admin).await,
      Among::Deleted => Ok(Reach::Every(ProjectRole::Admin)),
    };
  }
  let rows = person_reach_rows(db, org, user, among).await?;
  Ok(Reach::of(role, custom.project, rows))
}

async fn person_reach_rows(
  db: &PgPool,
  org: Uuid,
  user: Uuid,
  among: Among,
) -> sqlx::Result<Vec<(Uuid, DefaultAccess, Vec<Held>)>> {
  let rows = sqlx::query!(
    r#"WITH groups AS (
         SELECT g AS name FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = $1 AND i.user_id = $2
         UNION
         SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
         WHERE sg.org_id = $1 AND gm.user_id = $2
       )
       SELECT p.id, p.default_access,
              coalesce(array_agg(pm.role) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "roles!",
              coalesce(array_agg(coalesce(pm.group_name, '')) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "groups!",
              coalesce(array_agg(array_to_string(coalesce(r.project_actions, '{}'), ','))
                         FILTER (WHERE pm.id IS NOT NULL), '{}') AS "extra!"
       FROM projects p
       LEFT JOIN project_members pm ON pm.project_id = p.id
         AND (pm.user_id = $2 OR pm.group_name IN (SELECT name FROM groups))
       LEFT JOIN org_roles r ON r.id = pm.custom_role_id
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
    .map(|row| {
      Ok((
        row.id,
        parse(&row.default_access)?,
        held(&row.roles, &row.groups, &row.extra)?,
      ))
    })
    .collect()
}

/// What an API key reaches by its role and its memberships.
pub async fn key_reach(db: &PgPool, org: Uuid, key: Uuid, role: Role) -> sqlx::Result<Reach> {
  let custom = key_custom(db, key).await?;
  key_reach_among(db, org, key, role, custom, Among::Live).await
}

/// [`key_reach`] over the projects `among` names, for a key made with
/// `custom`.
pub async fn key_reach_among(
  db: &PgPool,
  org: Uuid,
  key: Uuid,
  role: Role,
  custom: Custom,
  among: Among,
) -> sqlx::Result<Reach> {
  if role.at_least(Role::Admin) {
    return match among {
      Among::Live => every(db, org, ProjectRole::Admin).await,
      Among::Deleted => Ok(Reach::Every(ProjectRole::Admin)),
    };
  }
  let rows = sqlx::query!(
    r#"SELECT p.id, p.default_access,
              coalesce(array_agg(pm.role) FILTER (WHERE pm.id IS NOT NULL), '{}') AS "roles!",
              coalesce(array_agg(array_to_string(coalesce(r.project_actions, '{}'), ','))
                         FILTER (WHERE pm.id IS NOT NULL), '{}') AS "extra!"
       FROM projects p
       LEFT JOIN project_members pm ON pm.project_id = p.id AND pm.key_id = $2
       LEFT JOIN org_roles r ON r.id = pm.custom_role_id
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
      Ok((
        row.id,
        parse(&row.default_access)?,
        held(&row.roles, &groups, &row.extra)?,
      ))
    })
    .collect::<sqlx::Result<Vec<_>>>()
    .map(|rows| Reach::of(role, custom.project, rows))
}

/// Every live project of the organization in `role`. A deleted project is
/// out of every list and aggregate at once, so while one waits for its
/// purge the reach names the others rather than all.
pub async fn every(db: &PgPool, org: Uuid, role: ProjectRole) -> sqlx::Result<Reach> {
  let live = sqlx::query_scalar!(
    r#"SELECT CASE
                WHEN EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND deleted_at IS NOT NULL)
                THEN coalesce((SELECT array_agg(id ORDER BY id) FROM projects WHERE org_id = $1 AND deleted_at IS NULL), '{}')
              END AS "live: Vec<Uuid>""#,
    org
  )
  .fetch_one(db)
  .await?;
  Ok(reach_from_live(role, live))
}

/// Converts the optional sorted live-project id list returned when an
/// organization has deleted projects into a [`Reach`].
#[must_use]
pub(crate) fn reach_from_live(role: ProjectRole, live: Option<Vec<Uuid>>) -> Reach {
  match live {
    None => Reach::Every(role),
    Some(ids) => {
      let len = ids.len();
      Reach::Only {
        ids,
        roles: vec![role; len],
        extra: vec![ProjectActions::NONE; len],
      }
    },
  }
}

/// Memberships as the reach queries return them: parallel arrays, an empty
/// group name for a membership held directly, and a custom role's project
/// actions joined by commas.
fn held(roles: &[String], groups: &[String], extra: &[String]) -> sqlx::Result<Vec<Held>> {
  roles
    .iter()
    .zip(groups)
    .zip(extra)
    .map(|((role, group), extra)| {
      Ok(Held {
        role: parse(role)?,
        group: (!group.is_empty()).then(|| group.clone()),
        extra: ProjectActions::parse_joined(extra),
      })
    })
    .collect()
}

/// What `role`, holding `everywhere` from custom roles across the
/// organization, holds in one project: from its default access and the
/// memberships naming the principal there, as the reach queries read them.
pub fn standing_in(
  role: Role,
  everywhere: ProjectActions,
  default: &str,
  roles: &[String],
  groups: &[String],
  extra: &[String],
) -> sqlx::Result<Option<(ProjectRole, ProjectActions)>> {
  let held = held(roles, groups, extra)?;
  Ok(standing_with(role, everywhere, parse(default)?, &held).map(|standing| (standing.role, standing.extra)))
}

pub(crate) fn parse<T: std::str::FromStr<Err = ferricheck_core::model::UnknownVariant>>(text: &str) -> sqlx::Result<T> {
  text.parse().map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

/// Something a caller may do inside one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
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
  /// Invite people, change their roles and remove them; define the
  /// organization's custom roles.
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
  /// Configure the organization's AI provider, credentials and default models.
  #[serde(rename = "ai.manage")]
  AiManage,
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
  /// Where the audit log is delivered beside webhooks: object storage and
  /// a SIEM.
  #[serde(rename = "audit_destinations.manage")]
  AuditDestinationsManage,
  /// The network addresses members, keys and agents may reach the
  /// organization from.
  #[serde(rename = "network.manage")]
  NetworkManage,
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
    Self::AiManage,
    Self::LocationsManage,
    Self::ValuesEdit,
    Self::AlertsRead,
    Self::ChannelsEdit,
    Self::AlertsEdit,
    Self::StatusPagesEdit,
    Self::StatusReportsPost,
    Self::AuditRead,
    Self::AuditDestinationsManage,
    Self::NetworkManage,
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
      Self::AiManage => "ai.manage",
      Self::LocationsManage => "locations.manage",
      Self::ValuesEdit => "values.edit",
      Self::AlertsRead => "alerts.read",
      Self::ChannelsEdit => "channels.edit",
      Self::AlertsEdit => "alerts.edit",
      Self::StatusPagesEdit => "status_pages.edit",
      Self::StatusReportsPost => "status_reports.post",
      Self::AuditRead => "audit.read",
      Self::AuditDestinationsManage => "audit_destinations.manage",
      Self::NetworkManage => "network.manage",
    }
  }

  /// Whether a custom role may hold it. Not the owners' own actions, nor
  /// single sign-on: whoever sets up the identity provider (and its SCIM
  /// tokens) can sign in as, and provision, any address in the
  /// organization's domains, which no narrower role could bound.
  #[must_use]
  pub const fn customizable(self) -> bool {
    !matches!(self, Self::OrganizationDelete | Self::OwnersManage | Self::SsoManage)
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
      | Self::AiManage
      | Self::LocationsManage
      | Self::ValuesEdit
      | Self::ChannelsEdit
      | Self::AlertsEdit
      | Self::StatusPagesEdit
      | Self::AuditRead
      | Self::AuditDestinationsManage
      | Self::NetworkManage => Role::Admin,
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
      | Self::AiManage
      | Self::LocationsManage
      | Self::AuditRead
      | Self::AuditDestinationsManage
      | Self::NetworkManage => Scope::Admin,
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

macro_rules! action_set {
  ($(#[$meta:meta])* $name:ident, $action:ident, $customizable:expr) => {
    $(#[$meta])*
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct $name(u32);

    impl $name {
      pub const NONE: Self = Self(0);

      const fn bit(action: $action) -> u32 {
        1 << action as u32
      }

      #[must_use]
      pub fn of(actions: &[$action]) -> Self {
        Self(actions.iter().fold(0, |bits, action| bits | Self::bit(*action)))
      }

      /// A custom role's names as stored. A name no longer known is left
      /// out, and so is one no custom role may hold, whatever a row says.
      #[must_use]
      pub fn parse(names: &[String]) -> Self {
        Self::named(names.iter().map(String::as_str))
      }

      /// Names joined by commas, as the reach queries return them.
      #[must_use]
      pub fn parse_joined(joined: &str) -> Self {
        Self::named(joined.split(','))
      }

      fn named<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        Self(
          names
            .filter_map(|name| $action::ALL.iter().copied().find(|action| action.as_str() == name))
            .filter(|action| ($customizable)(*action))
            .fold(0, |bits, action| bits | Self::bit(action)),
        )
      }

      #[must_use]
      pub const fn contains(self, action: $action) -> bool {
        self.0 & Self::bit(action) != 0
      }

      /// Whether every action of `other` is here too.
      #[must_use]
      pub const fn covers(self, other: Self) -> bool {
        other.0 & !self.0 == 0
      }

      #[must_use]
      pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
      }

      #[must_use]
      pub const fn is_empty(self) -> bool {
        self.0 == 0
      }

      /// Each action held, in the order of `ALL`.
      #[must_use]
      pub fn list(self) -> Vec<$action> {
        $action::ALL.iter().copied().filter(|action| self.contains(*action)).collect()
      }

      #[must_use]
      pub fn names(self) -> Vec<String> {
        self.list().into_iter().map(|action| action.as_str().to_owned()).collect()
      }
    }
  };
}

action_set!(
  /// A set of [`ProjectAction`]s: what a role allows in a project.
  ProjectActions,
  ProjectAction,
  |_: ProjectAction| true
);

action_set!(
  /// A set of [`OrgAction`]s: what a role allows across the organization.
  OrgActions,
  OrgAction,
  OrgAction::customizable
);

impl ProjectActions {
  /// Every action `role` allows in a project.
  #[must_use]
  pub fn for_role(role: ProjectRole) -> Self {
    Self::of(
      &ProjectAction::ALL
        .iter()
        .copied()
        .filter(|action| role.at_least(action.role()))
        .collect::<Vec<_>>(),
    )
  }
}

impl OrgActions {
  /// Every action `role` allows across the organization.
  #[must_use]
  pub fn for_role(role: Role, members_create_projects: bool) -> Self {
    Self::of(
      &OrgAction::ALL
        .iter()
        .copied()
        .filter(|action| role.at_least(action.role(members_create_projects)))
        .collect::<Vec<_>>(),
    )
  }
}

/// A role an organization defined: what it reads as (`base`, a viewer or a
/// guest) and the actions it may take beyond reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomRole {
  pub id: Uuid,
  pub base: Role,
  pub org: OrgActions,
  pub project: ProjectActions,
}

impl CustomRole {
  /// What holding it across the organization adds.
  #[must_use]
  pub const fn custom(&self) -> Custom {
    Custom {
      org: self.org,
      project: self.project,
    }
  }
}

/// The custom role `id` of `org`, if it is one.
pub async fn custom_role<'e, E>(executor: E, org: Uuid, id: Uuid) -> sqlx::Result<Option<CustomRole>>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let row = sqlx::query!(
    "SELECT id, base, org_actions, project_actions FROM org_roles WHERE org_id = $1 AND id = $2",
    org,
    id
  )
  .fetch_optional(executor)
  .await?;
  row
    .map(|row| {
      Ok(CustomRole {
        id: row.id,
        base: parse(&row.base)?,
        org: OrgActions::parse(&row.org_actions),
        project: ProjectActions::parse(&row.project_actions),
      })
    })
    .transpose()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn own(role: ProjectRole) -> Held {
    Held {
      role,
      group: None,
      extra: ProjectActions::NONE,
    }
  }

  fn group(role: ProjectRole, name: &str) -> Held {
    Held {
      role,
      group: Some(name.to_owned()),
      extra: ProjectActions::NONE,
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
      ProjectActions::NONE,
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
  fn a_custom_role_holds_the_scope_each_of_its_actions_needs_and_no_write_beyond() {
    let base = Scopes::for_role(Role::Viewer);
    for action in ProjectAction::ALL {
      let custom = Custom {
        org: OrgActions::NONE,
        project: ProjectActions::of(&[*action]),
      };
      let scopes = role_scopes(Role::Viewer, &Reach::nothing(), custom);
      assert!(scopes.allows(action.scope()), "{}", action.as_str());
      assert_eq!(scopes, base.union(Scopes::of(&[action.scope()])), "{}", action.as_str());
    }
    for action in OrgAction::ALL.iter().filter(|action| action.customizable()) {
      let custom = Custom {
        org: OrgActions::of(&[*action]),
        project: ProjectActions::NONE,
      };
      let scopes = role_scopes(Role::Guest, &Reach::nothing(), custom);
      assert!(scopes.allows(action.scope()), "{}", action.as_str());
    }
    assert_eq!(role_scopes(Role::Guest, &Reach::nothing(), Custom::NONE), base);
    // Project actions a membership's custom role adds count as well.
    let reach = Reach::Only {
      ids: vec![Uuid::from_u128(1)],
      roles: vec![ProjectRole::Viewer],
      extra: vec![ProjectActions::of(&[ProjectAction::SuitesRun])],
    };
    assert!(role_scopes(Role::Guest, &reach, Custom::NONE).allows(Scope::SuitesRun));
  }

  #[test]
  fn a_custom_role_adds_its_actions_to_every_project_it_reaches() {
    let everywhere = ProjectActions::of(&[ProjectAction::ChecksRun]);
    let own = Held {
      role: ProjectRole::Viewer,
      group: None,
      extra: ProjectActions::of(&[ProjectAction::VisualReview]),
    };
    let standing = standing_with(Role::Viewer, everywhere, DefaultAccess::None, &[own]).unwrap();
    assert_eq!(standing.role, ProjectRole::Viewer);
    assert_eq!(
      standing.extra,
      ProjectActions::of(&[ProjectAction::ChecksRun, ProjectAction::VisualReview])
    );
    // A guest base reaches only what it is given, its actions with it.
    assert_eq!(standing_with(Role::Guest, everywhere, DefaultAccess::Admin, &[]), None);
    // Default access never lifts a viewer base past viewing.
    let by_default = standing_with(Role::Viewer, everywhere, DefaultAccess::Admin, &[]).unwrap();
    assert_eq!(by_default.role, ProjectRole::Viewer);
    assert_eq!(by_default.extra, everywhere);
    assert!(OrgActions::parse(&["audit.read".to_owned(), "gone".to_owned()]).contains(OrgAction::AuditRead));
    assert_eq!(
      ProjectActions::parse_joined("checks.run,,visual.review"),
      ProjectActions::of(&[ProjectAction::ChecksRun, ProjectAction::VisualReview])
    );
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
