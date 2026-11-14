//! Whose alert routes and maintenance windows a request is about: the
//! organization's own, which cover every project, or one project's.

use serde_json::json;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::auth::{OrgAccess, ProjectAccess};
use crate::error::ApiResult;
use crate::events::EventKind;
use crate::events::publish;

#[derive(Clone, Copy)]
pub enum Owner<'a> {
  Org(&'a OrgAccess),
  Project(&'a ProjectAccess),
}

impl Owner<'_> {
  #[must_use]
  pub fn org(&self) -> &OrgAccess {
    match self {
      Self::Org(access) => access,
      Self::Project(access) => &access.org,
    }
  }

  #[must_use]
  pub fn project(&self) -> Option<Uuid> {
    match self {
      Self::Org(_) => None,
      Self::Project(access) => Some(access.project_id),
    }
  }

  /// Organization-wide routes and windows are the organization admins';
  /// a project's are its admins'.
  pub fn manage(&self) -> ApiResult<()> {
    match self {
      Self::Org(access) => access.require(OrgAction::AlertsEdit),
      Self::Project(access) => access.allow(ProjectAction::AlertsEdit),
    }
  }

  pub async fn record<'e, E>(
    &self,
    executor: E,
    action: &str,
    target: Uuid,
    data: serde_json::Value,
  ) -> sqlx::Result<()>
  where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
  {
    match self {
      Self::Org(access) => audit::record(executor, *access, action, target, data).await,
      Self::Project(access) => audit::record(executor, *access, action, target, data).await,
    }
  }

  /// Tells every replica and the web app that what alerts whom changed. An
  /// organization's reaches every subscriber, since it covers every project.
  pub async fn changed<'e, E>(&self, executor: E) -> sqlx::Result<()>
  where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
  {
    publish(
      executor,
      self.org().org_id,
      self.project(),
      EventKind::AlertingUpdated,
      json!({}),
    )
    .await
  }
}
