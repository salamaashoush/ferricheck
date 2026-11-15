//! Variables: named values checks read as `{{NAME}}` or `process.env.NAME`.
//! A variable is plain, kept and shown in clear, or secret, sealed and never
//! shown again. Each lives at the organization, a project or one of the
//! project's environments, and a check reads each name from the most
//! specific place that defines it (`variable_rank` in the schema): its own
//! values, its environment, its project, the organization.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::reserved_env_name;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get, update, delete))
    .routes(routes!(impact))
    .routes(routes!(list_project, create_project))
    .routes(routes!(get_project, update_project, delete_project))
    .routes(routes!(impact_project))
    .routes(routes!(restore))
    .routes(routes!(restore_project))
    .routes(routes!(check_values))
}

/// The largest value a variable holds.
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
/// The most values one check, project or environment declares at once.
pub const MAX_VALUES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VariableKind {
  /// Kept and shown in clear, in the app, the API and every result.
  Plain,
  /// Sealed, never shown again, and redacted from every result.
  Secret,
}

impl VariableKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Plain => "plain",
      Self::Secret => "secret",
    }
  }

  #[must_use]
  pub fn of(text: &str) -> Self {
    if text == "secret" { Self::Secret } else { Self::Plain }
  }
}

/// Where a variable is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
  /// Every project's checks read it.
  Organization,
  /// The project's checks read it, unless their environment has its own.
  Project,
  /// Only checks in this environment of the project read it.
  Environment,
}

impl Level {
  #[must_use]
  pub const fn of(project: Option<Uuid>, environment: Option<Uuid>) -> Self {
    match (project, environment) {
      (_, Some(_)) => Self::Environment,
      (Some(_), None) => Self::Project,
      (None, None) => Self::Organization,
    }
  }

  const fn as_str(self) -> &'static str {
    match self {
      Self::Organization => "organization",
      Self::Project => "project",
      Self::Environment => "environment",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "environment" => Self::Environment,
      "project" => Self::Project,
      _ => Self::Organization,
    }
  }
}

/// The more specific variable of the same name that a check reads instead.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hidden {
  pub level: Level,
  /// With `level` `environment`, its name.
  pub environment: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VariableAction {
  /// Change its value or kind, or delete it.
  Edit,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
  pub id: Uuid,
  pub name: String,
  pub kind: VariableKind,
  /// A plain variable's value; a secret's is never sent.
  pub value: Option<String>,
  /// 1 when created, one more on every change.
  pub version: i32,
  pub level: Level,
  /// `null`: the organization's, read by every project.
  pub project_id: Option<Uuid>,
  pub project_slug: Option<String>,
  pub environment_id: Option<Uuid>,
  /// The environment's name.
  pub environment: Option<String>,
  /// Checks that read this value, in the projects the caller reaches.
  pub used_by: i64,
  /// When a job last received it.
  pub last_used_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  /// In a project's list: the more specific value of the name its checks
  /// read instead, when there is one.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub hidden_by: Option<Hidden>,
  /// A secret read from an external store: the store's name.
  pub store: Option<String>,
  /// Where in that store, such as `web/stripe#api_key`.
  pub reference: Option<String>,
  pub can: Vec<VariableAction>,
}

/// One row as the queries read it.
struct Row {
  id: Uuid,
  name: String,
  kind: String,
  value: Option<String>,
  version: i32,
  project_id: Option<Uuid>,
  project_slug: Option<String>,
  environment_id: Option<Uuid>,
  environment: Option<String>,
  used_by: i64,
  last_used_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  hidden_level: Option<String>,
  hidden_environment: Option<String>,
  store: Option<String>,
  reference: Option<String>,
}

impl Row {
  fn into_variable(self, access: &OrgAccess) -> Variable {
    let editable = match self.project_id {
      Some(project) => access.may(project, ProjectAction::ValuesEdit),
      None => access.require(OrgAction::ValuesEdit).is_ok(),
    };
    let kind = VariableKind::of(&self.kind);
    Variable {
      id: self.id,
      name: self.name,
      kind,
      value: if kind == VariableKind::Plain { self.value } else { None },
      version: self.version,
      level: Level::of(self.project_id, self.environment_id),
      project_id: self.project_id,
      project_slug: self.project_slug,
      environment_id: self.environment_id,
      environment: self.environment,
      used_by: self.used_by,
      last_used_at: self.last_used_at,
      created_at: self.created_at,
      updated_at: self.updated_at,
      hidden_by: self.hidden_level.map(|level| Hidden {
        level: Level::parse(&level),
        environment: self.hidden_environment,
      }),
      store: self.store,
      reference: self.reference,
      can: if editable {
        vec![VariableAction::Edit]
      } else {
        Vec::new()
      },
    }
  }
}

/// Where a variable is defined: the organization (neither), a project, or
/// one of the project's environments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
  pub project: Option<Uuid>,
  pub environment: Option<Uuid>,
}

/// Who manages a set of variables: the organization's admins its own, a
/// project's admins the project's and its environments'.
#[derive(Clone, Copy)]
pub(crate) enum Owner<'a> {
  Org(&'a OrgAccess),
  Project(&'a ProjectAccess),
}

impl Owner<'_> {
  pub(crate) fn org(&self) -> &OrgAccess {
    match self {
      Self::Org(access) => access,
      Self::Project(access) => &access.org,
    }
  }

  pub(crate) fn project(&self) -> Option<Uuid> {
    match self {
      Self::Org(_) => None,
      Self::Project(access) => Some(access.project_id),
    }
  }

  pub(crate) fn manage(&self) -> ApiResult<()> {
    match self {
      Self::Org(access) => access.require(OrgAction::ValuesEdit),
      Self::Project(access) => access.allow(ProjectAction::ValuesEdit),
    }
  }

  /// The organization's own variables belong to no project, which a guest
  /// does not reach; inside a project anyone who reaches it reads what its
  /// checks read.
  fn read(&self) -> ApiResult<()> {
    match self {
      Self::Org(access) if !access.org_wide() => Err(ApiError::NotFound("variable")),
      _ => Ok(()),
    }
  }

  /// Where a request names values: the owner itself, or for a project one
  /// of its environments.
  pub(crate) async fn scope(&self, state: &AppState, environment: Option<Uuid>) -> ApiResult<Scope> {
    let project = self.project();
    if let Some(environment) = environment {
      let Some(project) = project else {
        return Err(ApiError::invalid(
          "environmentId",
          "environments belong to projects; set the value in the project",
        ));
      };
      crate::api::checks::environment_in(state, project, environment).await?;
    }
    Ok(Scope { project, environment })
  }

  async fn record<'e, E>(&self, executor: E, action: &str, target: &str, data: serde_json::Value) -> sqlx::Result<()>
  where
    E: sqlx::Executor<'e, Database = Postgres>,
  {
    match self {
      Self::Org(access) => audit::record(executor, *access, action, target, data).await,
      Self::Project(access) => audit::record(executor, *access, action, target, data).await,
    }
  }
}

/// `UPPER_SNAKE_CASE`, as the schema holds names to.
pub(crate) fn valid_name(name: &str) -> bool {
  let mut chars = name.chars();
  chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
    && name.len() <= 64
    && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Names and sizes of values declared together: a check's own, or a
/// project's or environment's in a deploy.
pub(crate) fn validate_values(field: &str, values: &BTreeMap<String, String>) -> ApiResult<()> {
  if values.len() > MAX_VALUES {
    return Err(ApiError::invalid(field, format!("at most {MAX_VALUES} variables")));
  }
  if let Some(name) = values.keys().find(|name| !valid_name(name)) {
    return Err(ApiError::invalid(
      field,
      format!("{name} must be a name like BASE_URL: capitals, digits and underscores"),
    ));
  }
  if let Some(name) = values.keys().find(|name| reserved_env_name(name)) {
    return Err(reserved(field, name));
  }
  if let Some((name, _)) = values.iter().find(|(_, value)| value.len() > MAX_VALUE_BYTES) {
    return Err(ApiError::invalid(
      field,
      format!("the value of {name} is larger than {MAX_VALUE_BYTES} bytes"),
    ));
  }
  Ok(())
}

/// The error for a name the runner keeps for itself.
pub(crate) fn reserved(field: &str, name: &str) -> ApiError {
  ApiError::invalid(
    field,
    format!("{name} is reserved: the runner's browser reads it as its own setting; choose another name"),
  )
}

fn checked_name(name: &str) -> ApiResult<String> {
  let name = name.trim().to_owned();
  if !valid_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name like BASE_URL: capitals, digits and underscores",
    ));
  }
  if reserved_env_name(&name) {
    return Err(reserved("name", &name));
  }
  Ok(name)
}

fn checked_value(value: &str) -> ApiResult<()> {
  if value.is_empty() {
    return Err(ApiError::invalid("value", "a value is required"));
  }
  if value.len() > MAX_VALUE_BYTES {
    return Err(ApiError::invalid("value", "a value is at most 16 KiB"));
  }
  Ok(())
}

/// Orders a check saved reading a variable against that variable's
/// deletion: saving holds it shared, deleting exclusively, so a delete
/// never misses a check saved at the same moment.
pub(crate) async fn hold(tx: &mut Transaction<'_, Postgres>, org: Uuid, exclusive: bool) -> sqlx::Result<()> {
  let key = format!("variables:{org}");
  if exclusive {
    sqlx::query_scalar!(
      r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended($1, 0))"#,
      key
    )
    .fetch_one(&mut **tx)
    .await?;
  } else {
    sqlx::query_scalar!(
      r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock_shared(hashtextextended($1, 0))"#,
      key
    )
    .fetch_one(&mut **tx)
    .await?;
  }
  Ok(())
}

/// What a check reads for one name, from the most specific scope defining it.
#[derive(Debug, Clone)]
pub struct Resolved {
  pub id: Uuid,
  pub name: String,
  pub secret: bool,
  /// A plain variable's value.
  pub value: Option<String>,
  /// A secret's sealed value, opened only for a job that reads it.
  pub ciphertext: Option<Vec<u8>>,
  pub version: i32,
  pub project_id: Option<Uuid>,
  pub environment_id: Option<Uuid>,
  /// When its current version was set.
  pub updated_at: DateTime<Utc>,
  /// A secret read from an external store, and where in it.
  pub store_id: Option<Uuid>,
  pub store_name: Option<String>,
  pub reference: Option<String>,
}

impl Resolved {
  #[must_use]
  pub const fn level(&self) -> Level {
    Level::of(self.project_id, self.environment_id)
  }
}

/// Every variable a check in `project` and `environment` reads, each name
/// from the most specific scope that defines it.
pub async fn resolve<'e, E>(
  executor: E,
  org: Uuid,
  project: Option<Uuid>,
  environment: Option<Uuid>,
) -> sqlx::Result<Vec<Resolved>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query_as!(
    Resolved,
    r#"SELECT DISTINCT ON (v.name) v.id, v.name, v.kind = 'secret' AS "secret!", v.value, v.ciphertext, v.version,
              v.project_id, v.environment_id, v.updated_at, v.store_id, st.name AS "store_name?", v.reference
       FROM variables v LEFT JOIN secret_stores st ON st.id = v.store_id
       WHERE v.org_id = $1 AND (v.project_id IS NULL OR v.project_id = $2)
         AND (v.environment_id IS NULL OR v.environment_id = $3)
       ORDER BY v.name, variable_rank(v.project_id, v.environment_id) DESC"#,
    org,
    project,
    environment,
  )
  .fetch_all(executor)
  .await
}

/// Where a run's value of a name came from, most specific first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ValueSource {
  /// A test's own value, given for that run only; always secret.
  Test,
  /// The check's own variables.
  Check,
  Environment,
  Project,
  Organization,
}

impl From<Level> for ValueSource {
  fn from(level: Level) -> Self {
    match level {
      Level::Environment => Self::Environment,
      Level::Project => Self::Project,
      Level::Organization => Self::Organization,
    }
  }
}

/// The value a run reads for one name, and where it came from.
#[derive(Debug, Clone)]
pub struct Reading {
  pub name: String,
  pub source: ValueSource,
  pub secret: bool,
  /// A plain value, or a test's own.
  pub value: Option<String>,
  /// A secret variable's sealed value.
  pub ciphertext: Option<Vec<u8>>,
  /// The variable and the version read, when it came from one.
  pub variable: Option<(Uuid, i32)>,
  /// When that version was set.
  pub set_at: Option<DateTime<Utc>>,
  /// A secret read from an external store: the store, its name and where in it.
  pub store: Option<(Uuid, String, String)>,
}

impl Reading {
  /// What a run keeps of it: never a secret's value.
  #[must_use]
  pub fn kept(&self) -> RunValue {
    RunValue {
      name: self.name.clone(),
      source: Some(self.source),
      kind: Some(if self.secret {
        VariableKind::Secret
      } else {
        VariableKind::Plain
      }),
      variable_id: self.variable.map(|(id, _)| id),
      version: self.variable.map(|(_, version)| version),
      set_at: self.set_at,
      value: if self.secret { None } else { self.value.clone() },
      store: self.store.as_ref().map(|(_, name, _)| name.clone()),
    }
  }
}

/// What a run read for one name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunValue {
  pub name: String,
  /// Where its value came from; absent when nothing defined it.
  pub source: Option<ValueSource>,
  pub kind: Option<VariableKind>,
  pub variable_id: Option<Uuid>,
  pub version: Option<i32>,
  /// When that version was set.
  pub set_at: Option<DateTime<Utc>>,
  /// A plain value; never a secret's.
  pub value: Option<String>,
  /// The external store a secret was read from.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub store: Option<String>,
}

impl RunValue {
  /// Whether a run reading `self` and one reading `other` got the same value.
  #[must_use]
  pub fn same_as(&self, other: &Self) -> bool {
    self.source == other.source
      && self.variable_id == other.variable_id
      && self.version == other.version
      && self.value == other.value
  }
}

/// The values a run read, kept with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunValues {
  /// The environment it read values for.
  pub environment: Option<String>,
  /// One per name its definition reads, by name.
  pub values: Vec<RunValue>,
}

impl RunValues {
  #[must_use]
  pub fn of(environment: Option<String>, readings: &[Reading], missing: &[String]) -> Self {
    let mut values: Vec<RunValue> = readings.iter().map(Reading::kept).collect();
    values.extend(missing.iter().map(|name| RunValue {
      name: name.clone(),
      source: None,
      kind: None,
      variable_id: None,
      version: None,
      set_at: None,
      value: None,
      store: None,
    }));
    values.sort_by(|a, b| a.name.cmp(&b.name));
    Self { environment, values }
  }

  #[must_use]
  pub fn get(&self, name: &str) -> Option<&RunValue> {
    self.values.iter().find(|value| value.name == name)
  }
}

/// A name a run reads that nothing defines, or whose value could not be
/// had: the run is not sent, and is not judged.
#[derive(Debug)]
pub struct Unconfigured(pub String);

impl Unconfigured {
  #[must_use]
  pub fn missing(names: &[String], whose: &str) -> Self {
    Self(match names {
      [one] => format!("{one} is not defined for {whose}; add it under Variables"),
      many => format!(
        "{} are not defined for {whose}; add them under Variables",
        many.join(", ")
      ),
    })
  }
}

impl std::fmt::Display for Unconfigured {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.0)
  }
}

impl std::error::Error for Unconfigured {}

/// The name of an environment, for what a run read.
pub(crate) async fn environment_name<'e, E>(executor: E, environment: Option<Uuid>) -> sqlx::Result<Option<String>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let Some(environment) = environment else {
    return Ok(None);
  };
  sqlx::query_scalar!("SELECT name FROM environments WHERE id = $1", environment)
    .fetch_optional(executor)
    .await
}

/// What a run reads for each of `names`, applying the whole order once: a
/// test's own values, then the check's, then the most specific variable.
/// Returns the readings and the names nothing defines.
pub async fn readings<'e, E>(
  executor: E,
  org: Uuid,
  project: Option<Uuid>,
  environment: Option<Uuid>,
  names: &BTreeSet<String>,
  own: &BTreeMap<String, String>,
  tests: &[crate::api::checks::EnvOverride],
) -> sqlx::Result<(Vec<Reading>, Vec<String>)>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let mut found = BTreeMap::new();
  let stored = if names.is_empty() {
    Vec::new()
  } else {
    resolve(executor, org, project, environment).await?
  };
  let mut stored: BTreeMap<String, Resolved> = stored.into_iter().map(|row| (row.name.clone(), row)).collect();
  for name in names {
    let reading = if let Some(test) = tests.iter().find(|test| &test.name == name) {
      Reading {
        name: name.clone(),
        source: ValueSource::Test,
        secret: true,
        value: Some(test.value.clone()),
        ciphertext: None,
        variable: None,
        set_at: None,
        store: None,
      }
    } else if let Some(value) = own.get(name) {
      Reading {
        name: name.clone(),
        source: ValueSource::Check,
        secret: false,
        value: Some(value.clone()),
        ciphertext: None,
        variable: None,
        set_at: None,
        store: None,
      }
    } else if let Some(row) = stored.remove(name) {
      Reading {
        name: name.clone(),
        source: row.level().into(),
        secret: row.secret,
        value: row.value,
        ciphertext: row.ciphertext,
        variable: Some((row.id, row.version)),
        set_at: Some(row.updated_at),
        store: row
          .store_id
          .zip(row.store_name)
          .zip(row.reference)
          .map(|((id, name), reference)| (id, name, reference)),
      }
    } else {
      continue;
    };
    found.insert(name.clone(), reading);
  }
  let missing = names
    .iter()
    .filter(|name| !found.contains_key(*name))
    .cloned()
    .collect();
  Ok((found.into_values().collect(), missing))
}

/// The names in `reads` that no variable a check in `project` and
/// `environment` reads defines. Read under [`hold`] when saving, so a
/// deletion waits for the save.
pub(crate) async fn unresolved(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  project: Uuid,
  environment: Option<Uuid>,
  reads: &BTreeSet<String>,
) -> sqlx::Result<Vec<String>> {
  if reads.is_empty() {
    return Ok(Vec::new());
  }
  let wanted: Vec<String> = reads.iter().cloned().collect();
  let known: BTreeSet<String> = sqlx::query_scalar!(
    r#"SELECT DISTINCT name AS "name!" FROM variables
       WHERE org_id = $1 AND (project_id IS NULL OR project_id = $2)
         AND (environment_id IS NULL OR environment_id = $3) AND name = ANY($4)"#,
    org,
    project,
    environment,
    &wanted,
  )
  .fetch_all(&mut **tx)
  .await?
  .into_iter()
  .collect();
  Ok(wanted.into_iter().filter(|name| !known.contains(name)).collect())
}

/// Records that jobs received these variables, at most once a minute each.
pub(crate) async fn mark_used<'e, E>(executor: E, ids: &[Uuid]) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  if ids.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    "UPDATE variables SET last_used_at = now()
     WHERE id = ANY($1) AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute')",
    ids
  )
  .execute(executor)
  .await?;
  Ok(())
}

/// What a declaration sets a name to: a plain value, or a secret read
/// from a store. Never a secret's value, which a file does not carry.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Declared<'a> {
  Plain(&'a str),
  Reference { store: &'a str, reference: &'a str },
}

/// A variable as a declaration finds it.
struct DeclaredRow {
  id: Uuid,
  kind: String,
  value: Option<String>,
  version: i32,
  store_id: Option<Uuid>,
  reference: Option<String>,
  store_name: Option<String>,
}

/// Sets a project's or environment's variable as a deploy declares it,
/// creating it when missing. Returns whether it changed: `Some(true)`
/// created, `Some(false)` updated, `None` already so. A declaration changes
/// only what it can write back: a plain variable stays plain and a store
/// reference a reference, and a secret whose value ferricheck keeps is
/// never replaced.
pub(crate) async fn set_declared(
  tx: &mut Transaction<'_, Postgres>,
  access: &ProjectAccess,
  scope: Scope,
  name: &str,
  declared: Declared<'_>,
  data: serde_json::Value,
) -> ApiResult<Option<bool>> {
  let before = sqlx::query_as!(
    DeclaredRow,
    r#"SELECT v.id, v.kind, v.value, v.version, v.store_id, v.reference, s.name AS "store_name?"
       FROM variables v LEFT JOIN secret_stores s ON s.id = v.store_id
       WHERE v.org_id = $1 AND v.name = $2
         AND v.project_id IS NOT DISTINCT FROM $3 AND v.environment_id IS NOT DISTINCT FROM $4 FOR UPDATE OF v"#,
    access.org_id,
    name,
    scope.project,
    scope.environment,
  )
  .fetch_optional(&mut **tx)
  .await?;
  let Some((kind, new)) = declared_value(tx, access, scope, name, before.as_ref(), declared).await? else {
    return Ok(None);
  };
  let created = if let Some(row) = &before {
    let version = row.version + 1;
    write_version(tx, &access.org, row.id, version, kind, &new).await?;
    sqlx::query!(
      "UPDATE variables SET value = $2, store_id = $3, reference = $4, version = $5, updated_at = now() WHERE id = $1",
      row.id,
      new.value,
      new.store,
      new.reference,
      version,
    )
    .execute(&mut **tx)
    .await?;
    false
  } else {
    let id = sqlx::query_scalar!(
      "INSERT INTO variables (org_id, project_id, environment_id, name, kind, value, store_id, reference)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
      access.org_id,
      scope.project,
      scope.environment,
      name,
      kind.as_str(),
      new.value,
      new.store,
      new.reference,
    )
    .fetch_one(&mut **tx)
    .await?;
    write_version(tx, &access.org, id, 1, kind, &new).await?;
    true
  };
  let mut data = data;
  data["kind"] = json!(kind);
  data["projectId"] = json!(scope.project);
  data["environmentId"] = json!(scope.environment);
  data["changes"] = match declared {
    Declared::Plain(value) => audit::diff(
      &json!({ "value": before.and_then(|row| row.value) }),
      &json!({ "value": value }),
    ),
    Declared::Reference { store, reference } => audit::diff(
      &json!({ "store": before.as_ref().and_then(|row| row.store_name.clone()),
               "reference": before.and_then(|row| row.reference) }),
      &json!({ "store": store, "reference": reference }),
    ),
  };
  let action = if created {
    "variable.created"
  } else {
    "variable.updated"
  };
  audit::record(&mut **tx, access, action, name, data).await?;
  changed(&mut **tx, access.org_id, scope).await?;
  Ok(Some(created))
}

/// What a declaration stores for `name`, or `None` when it is already so.
async fn declared_value(
  tx: &mut Transaction<'_, Postgres>,
  access: &ProjectAccess,
  scope: Scope,
  name: &str,
  before: Option<&DeclaredRow>,
  declared: Declared<'_>,
) -> ApiResult<Option<(VariableKind, Stored)>> {
  match declared {
    Declared::Plain(value) => {
      if before.is_some_and(|row| row.kind == "secret") {
        return Err(ApiError::conflict_on(
          "variables",
          format!(
            "{name} is a secret here, and a declaration sets it only under [secrets]; delete the secret or choose another name"
          ),
        ));
      }
      if before.is_some_and(|row| row.value.as_deref() == Some(value)) {
        return Ok(None);
      }
      Ok(Some((
        VariableKind::Plain,
        Stored {
          value: Some(value.to_owned()),
          ..Stored::default()
        },
      )))
    },
    Declared::Reference { store, reference } => {
      match before {
        Some(row) if row.kind == "plain" => {
          return Err(ApiError::conflict_on(
            "secrets",
            format!("{name} is a plain variable here; delete it or choose another name"),
          ));
        },
        Some(row) if row.store_id.is_none() => {
          return Err(ApiError::conflict_on(
            "secrets",
            format!(
              "{name} is a secret whose value ferricheck keeps, which a declaration never replaces; delete it or choose another name"
            ),
          ));
        },
        Some(row) if row.store_name.as_deref() == Some(store) && row.reference.as_deref() == Some(reference) => {
          return Ok(None);
        },
        _ => {},
      }
      let id = store_named(tx, access.org_id, store, scope.project, "secrets").await?;
      Ok(Some((
        VariableKind::Secret,
        Stored {
          store: Some(id),
          reference: Some(reference.to_owned()),
          ..Stored::default()
        },
      )))
    },
  }
}

/// Keeps a version of a variable, marking the one it replaces superseded.
async fn write_version(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  id: Uuid,
  version: i32,
  kind: VariableKind,
  stored: &Stored,
) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE variable_versions SET superseded_at = now() WHERE variable_id = $1 AND superseded_at IS NULL",
    id
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO variable_versions (variable_id, version, kind, value, ciphertext, store_id, reference, set_by_user,
                                    set_by_key)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    id,
    version,
    kind.as_str(),
    stored.value,
    stored.ciphertext,
    stored.store,
    stored.reference,
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Tells the web app the values or environments of a scope changed.
pub(crate) async fn changed<'e, E>(executor: E, org: Uuid, scope: Scope) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  publish(
    executor,
    org,
    scope.project,
    EventKind::ConfigUpdated,
    json!({ "environmentId": scope.environment }),
  )
  .await
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct VariableFilter {
  /// Only plain variables or only secrets.
  pub kind: Option<VariableKind>,
  /// Names containing this, in any case.
  pub q: Option<String>,
  /// Only the organization's own, only projects', or only environments'.
  pub level: Option<Level>,
}

/// List variables.
///
/// The organization's own variables and every reached project's and
/// environment's, newest first. A guest, who reaches only projects, gets
/// the projects' alone, as does a list narrowed with `project`.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/variables", tag = "variables",
  params(("org" = String, Path), Cursor, ProjectFacet, VariableFilter),
  responses((status = 200, body = Page<Variable>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<VariableFilter>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<Variable>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  let own = access.org_wide() && facet.project.is_empty();
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT v.id, v.name, v.kind, v.value, v.version, v.project_id, p.slug AS "project_slug?", v.environment_id,
              e.name AS "environment?", v.last_used_at, v.created_at, v.updated_at,
              (SELECT count(*) FROM variable_users(v.id) u JOIN checks c ON c.id = u.check_id
               WHERE $1::uuid[] IS NULL OR c.project_id = ANY($1)) AS "used_by!",
              NULL::text AS hidden_level, NULL::text AS hidden_environment, st.name AS "store?", v.reference
       FROM variables v
       LEFT JOIN projects p ON p.id = v.project_id
       LEFT JOIN environments e ON e.id = v.environment_id
       LEFT JOIN secret_stores st ON st.id = v.store_id
       WHERE v.org_id = $2
         AND ((v.project_id IS NULL AND $3) OR (p.deleted_at IS NULL AND ($1::uuid[] IS NULL OR v.project_id = ANY($1))))
         AND ($4::text IS NULL OR v.kind = $4)
         AND ($5::text IS NULL OR v.name ILIKE '%' || $5 || '%')
         AND ($8::text IS NULL OR $8 = CASE WHEN v.environment_id IS NOT NULL THEN 'environment'
                                            WHEN v.project_id IS NOT NULL THEN 'project' ELSE 'organization' END)
         AND v.id < $6
       ORDER BY v.id DESC LIMIT $7"#,
    within.projects(),
    access.org_id,
    own,
    filter.kind.map(VariableKind::as_str),
    filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty()),
    cursor.before(),
    limit + 1,
    filter.level.map(Level::as_str),
  )
  .fetch_all(&state.db)
  .await?;
  let rows = rows.into_iter().map(|row| row.into_variable(&access)).collect();
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EnvironmentView {
  /// One of the project's environments, by name: only what its checks
  /// read, each name's hidden values marked with what hides them.
  pub environment: Option<String>,
}

/// List a project's variables.
///
/// What the project's checks read: its own variables, its environments'
/// and the organization's, each marked with what hides it when a more
/// specific value of its name applies. With `environment`, only what that
/// environment's checks read.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/variables", tag = "variables",
  params(crate::api::types::Cursor, ("org" = String, Path), ("project" = String, Path), EnvironmentView),
  responses((status = 200, body = Page<Variable>)))]
async fn list_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(view): Query<EnvironmentView>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<Variable>>> {
  let environment = match view.environment.as_deref().filter(|name| !name.is_empty()) {
    None => None,
    Some(name) => Some(
      sqlx::query_scalar!(
        "SELECT id FROM environments WHERE project_id = $1 AND name = $2",
        access.project_id,
        name
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or(ApiError::NotFound("environment"))?,
    ),
  };
  Ok(Json(Page::after(
    project_rows(&state, &access, environment)
      .await?
      .into_iter()
      .map(|row| row.into_variable(&access))
      .collect(),
    &cursor,
    |item| item.id,
  )))
}

async fn project_rows(state: &AppState, access: &ProjectAccess, environment: Option<Uuid>) -> sqlx::Result<Vec<Row>> {
  sqlx::query_as!(
    Row,
    r#"SELECT v.id, v.name, v.kind, v.value, v.version, v.project_id, p.slug AS "project_slug?", v.environment_id,
              e.name AS "environment?", v.last_used_at, v.created_at, v.updated_at,
              (SELECT count(*) FROM variable_users(v.id) u JOIN checks c ON c.id = u.check_id
               WHERE c.project_id = $2) AS "used_by!",
              h.level AS "hidden_level?", h.environment AS "hidden_environment?", st.name AS "store?", v.reference
       FROM variables v
       LEFT JOIN projects p ON p.id = v.project_id
       LEFT JOIN environments e ON e.id = v.environment_id
       LEFT JOIN secret_stores st ON st.id = v.store_id
       LEFT JOIN LATERAL (
         SELECT CASE WHEN w.environment_id IS NOT NULL THEN 'environment' ELSE 'project' END AS level,
                we.name AS environment
         FROM variables w LEFT JOIN environments we ON we.id = w.environment_id
         WHERE w.org_id = v.org_id AND w.name = v.name AND w.project_id = $2
           AND (w.environment_id IS NULL OR w.environment_id = $3)
           AND variable_rank(w.project_id, w.environment_id) > variable_rank(v.project_id, v.environment_id)
         ORDER BY variable_rank(w.project_id, w.environment_id) DESC LIMIT 1
       ) h ON true
       WHERE v.org_id = $1 AND (v.project_id IS NULL OR v.project_id = $2)
         AND ($3::uuid IS NULL OR v.environment_id IS NULL OR v.environment_id = $3)
       ORDER BY v.name, variable_rank(v.project_id, v.environment_id) DESC, e.name"#,
    access.org_id,
    access.project_id,
    environment,
  )
  .fetch_all(&state.db)
  .await
}

/// The projects whose checks count as reading a row the owner shows: one
/// project's inside it, every reached project's across the organization.
fn reach(owner: Owner<'_>) -> Option<Vec<Uuid>> {
  match owner {
    Owner::Project(access) => Some(vec![access.project_id]),
    Owner::Org(access) => access.reachable().map(<[Uuid]>::to_vec),
  }
}

/// One of the owner's rows, once the caller may read it. Inside a project
/// that includes the organization's own, which its checks read too.
async fn row_of(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<Row> {
  owner.read()?;
  let reach = reach(owner);
  sqlx::query_as!(
    Row,
    r#"SELECT v.id, v.name, v.kind, v.value, v.version, v.project_id, p.slug AS "project_slug?", v.environment_id,
              e.name AS "environment?", v.last_used_at, v.created_at, v.updated_at,
              (SELECT count(*) FROM variable_users(v.id) u JOIN checks c ON c.id = u.check_id
               WHERE $4::uuid[] IS NULL OR c.project_id = ANY($4)) AS "used_by!",
              NULL::text AS hidden_level, NULL::text AS hidden_environment, st.name AS "store?", v.reference
       FROM variables v
       LEFT JOIN projects p ON p.id = v.project_id
       LEFT JOIN environments e ON e.id = v.environment_id
       LEFT JOIN secret_stores st ON st.id = v.store_id
       WHERE v.id = $1 AND v.org_id = $2
         AND (v.project_id IS NOT DISTINCT FROM $3 OR ($3::uuid IS NOT NULL AND v.project_id IS NULL))"#,
    id,
    owner.org().org_id,
    owner.project(),
    reach.as_deref(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("variable"))
}

/// A check that reads a variable.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingCheck {
  pub id: Uuid,
  pub name: String,
  pub project_slug: String,
  pub environment: Option<String>,
}

/// A private location whose TLS defaults name a variable.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingLocation {
  pub id: Uuid,
  pub name: String,
}

/// A suite run that asked for a variable by name.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NamingSuiteRun {
  pub id: Uuid,
  /// The suite the run belongs to, whose page holds it.
  pub suite_id: Uuid,
  pub project_slug: String,
  pub branch: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableVersion {
  pub version: i32,
  pub kind: VariableKind,
  /// A plain version's value.
  pub value: Option<String>,
  pub set_at: DateTime<Utc>,
  /// Who set it: a person's name or an API key's.
  pub set_by: Option<String>,
  /// When the next version replaced it.
  pub superseded_at: Option<DateTime<Utc>>,
  /// Whether it can be made current again: a replaced secret's value is
  /// kept 30 days.
  pub restorable: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableDetail {
  #[serde(flatten)]
  pub variable: Variable,
  /// The checks that read it, in the projects the caller reaches.
  pub checks: Vec<UsingCheck>,
  pub locations: Vec<UsingLocation>,
  /// Suite runs of the last 30 days that asked for its name, newest first.
  pub suite_runs: Vec<NamingSuiteRun>,
  /// Newest first.
  pub versions: Vec<VariableVersion>,
}

async fn users(state: &AppState, id: Uuid, reachable: Option<&[Uuid]>) -> sqlx::Result<Vec<UsingCheck>> {
  sqlx::query_as!(
    UsingCheck,
    r#"SELECT c.id, c.name, p.slug AS project_slug, e.name AS "environment?"
       FROM variable_users($1) u
       JOIN checks c ON c.id = u.check_id
       JOIN projects p ON p.id = c.project_id
       LEFT JOIN environments e ON e.id = c.environment_id
       WHERE $2::uuid[] IS NULL OR c.project_id = ANY($2)
       ORDER BY c.name, c.id"#,
    id,
    reachable,
  )
  .fetch_all(&state.db)
  .await
}

async fn locations_of(state: &AppState, id: Uuid) -> sqlx::Result<Vec<UsingLocation>> {
  sqlx::query_as!(
    UsingLocation,
    "SELECT l.id, l.name FROM variable_locations($1) u JOIN locations l ON l.id = u.location_id ORDER BY l.name",
    id
  )
  .fetch_all(&state.db)
  .await
}

async fn suite_runs_of(state: &AppState, id: Uuid, reachable: Option<&[Uuid]>) -> sqlx::Result<Vec<NamingSuiteRun>> {
  sqlx::query_as!(
    NamingSuiteRun,
    r#"SELECT r.id, r.suite_id, p.slug AS project_slug, r.branch, r.created_at
       FROM variables v
       JOIN suite_runs r ON r.org_id = v.org_id AND v.name = ANY(r.env_names)
       JOIN projects p ON p.id = r.project_id
       WHERE v.id = $1 AND r.created_at > now() - interval '30 days'
         AND (v.project_id IS NULL OR r.project_id = v.project_id)
         AND (v.environment_id IS NULL OR r.environment_id = v.environment_id)
         AND ($2::uuid[] IS NULL OR r.project_id = ANY($2))
       ORDER BY r.id DESC LIMIT 20"#,
    id,
    reachable,
  )
  .fetch_all(&state.db)
  .await
}

async fn detail(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<VariableDetail> {
  let row = row_of(state, owner, id).await?;
  let reach = reach(owner);
  let reachable = reach.as_deref();
  let versions = sqlx::query!(
    r#"SELECT x.version, x.kind, x.value, x.set_at, x.superseded_at, coalesce(u.name, k.name) AS set_by,
              (x.kind = 'plain' OR x.ciphertext IS NOT NULL) AS "kept!"
       FROM variable_versions x
       LEFT JOIN users u ON u.id = x.set_by_user
       LEFT JOIN api_keys k ON k.id = x.set_by_key
       WHERE x.variable_id = $1 ORDER BY x.version DESC"#,
    id
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|version| {
    let kind = VariableKind::of(&version.kind);
    VariableVersion {
      version: version.version,
      kind,
      value: if kind == VariableKind::Plain {
        version.value
      } else {
        None
      },
      set_at: version.set_at,
      set_by: version.set_by,
      restorable: version.superseded_at.is_some() && version.kept,
      superseded_at: version.superseded_at,
    }
  })
  .collect();
  Ok(VariableDetail {
    checks: users(state, id, reachable).await?,
    // Locations belong to no project, so only those who reach the
    // organization's own see which name what.
    locations: if owner.org().org_wide() {
      locations_of(state, id).await?
    } else {
      Vec::new()
    },
    suite_runs: suite_runs_of(state, id, reachable).await?,
    versions,
    variable: row.into_variable(owner.org()),
  })
}

/// Get a variable.
///
/// One of the organization's own variables, with what reads it and its
/// versions.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = VariableDetail)))]
async fn get(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<VariableDetail>> {
  Ok(Json(detail(&state, Owner::Org(&access), path.1).await?))
}

/// Get a project's variable.
///
/// One of the project's or its environments' variables, with what reads it
/// and its versions.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = VariableDetail)))]
async fn get_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<VariableDetail>> {
  Ok(Json(detail(&state, Owner::Project(&access), path.2).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableInput {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  pub kind: VariableKind,
  /// The value; absent for a secret read from a store.
  #[serde(default)]
  pub value: String,
  /// For a secret: the external store holding its value, by name.
  #[serde(default)]
  pub store: Option<String>,
  /// Where in `store` the value is, such as `web/stripe#api_key`.
  #[serde(default)]
  pub reference: Option<String>,
  /// In a project: one of its environments, whose checks read it over the
  /// project's value.
  #[serde(default)]
  pub environment_id: Option<Uuid>,
}

/// Create a variable.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/variables", tag = "variables", params(("org" = String, Path)),
  request_body = VariableInput, responses((status = 201, body = Variable)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<VariableInput>,
) -> ApiResult<(StatusCode, Json<Variable>)> {
  create_at(&state, Owner::Org(&access), input).await
}

/// Create a project's variable.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/variables", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path)), request_body = VariableInput,
  responses((status = 201, body = Variable)))]
async fn create_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<VariableInput>,
) -> ApiResult<(StatusCode, Json<Variable>)> {
  create_at(&state, Owner::Project(&access), input).await
}

/// What a version of a variable holds: a plain value, a sealed one, or
/// where in an external store the value is.
#[derive(Default)]
struct Stored {
  value: Option<String>,
  ciphertext: Option<Vec<u8>>,
  store: Option<Uuid>,
  reference: Option<String>,
}

/// The stored forms of a new value of `kind`: in clear, sealed with the
/// organization's data key, or, for a secret naming `store`, a reference,
/// which `owner`'s secrets may make only to a store they may read from.
async fn stored(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  owner: Owner<'_>,
  kind: VariableKind,
  value: &str,
  store: Option<&str>,
  reference: Option<&str>,
) -> ApiResult<Stored> {
  match (kind, store.map(str::trim).filter(|store| !store.is_empty())) {
    (VariableKind::Plain, Some(_)) => Err(ApiError::invalid("store", "only a secret reads from a store")),
    (VariableKind::Plain, None) => {
      checked_value(value)?;
      Ok(Stored {
        value: Some(value.to_owned()),
        ..Stored::default()
      })
    },
    (VariableKind::Secret, None) => {
      checked_value(value)?;
      Ok(Stored {
        ciphertext: Some(
          state
            .keys
            .seal(owner.org().org_id, crate::crypto::Purpose::Variable, value.as_bytes())
            .await?,
        ),
        ..Stored::default()
      })
    },
    (VariableKind::Secret, Some(store)) => {
      let reference = reference
        .map(str::trim)
        .filter(|r| !r.is_empty() && r.len() <= 512)
        .ok_or_else(|| {
          ApiError::invalid(
            "reference",
            "where in the store the value is, such as web/stripe#api_key",
          )
        })?;
      let id = store_named(tx, owner.org().org_id, store, owner.project(), "store").await?;
      Ok(Stored {
        store: Some(id),
        reference: Some(reference.to_owned()),
        ..Stored::default()
      })
    },
  }
}

/// The store named `name` that a secret of `project` (none for the
/// organization's own) may read from. A store not shared with the project
/// is refused in the words used for one that does not exist, so a project
/// admin learns nothing of the stores kept from it.
pub(crate) async fn store_named(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  name: &str,
  project: Option<Uuid>,
  field: &'static str,
) -> ApiResult<Uuid> {
  let no_store = || {
    ApiError::invalid(
      field,
      match project {
        None => format!("the organization has no store named {name}"),
        Some(_) => format!("no store named {name} is shared with this project"),
      },
    )
  };
  let id = sqlx::query_scalar!(
    "SELECT id FROM secret_stores WHERE org_id = $1 AND name = $2",
    org,
    name
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(no_store)?;
  match may_read_from(tx, Some(id), project).await {
    Ok(()) => Ok(id),
    Err(Refusal::Unshared) => Err(no_store()),
    Err(Refusal::Api(error)) => Err(error),
  }
}

/// Why a secret may not read from a store.
pub(crate) enum Refusal {
  /// The store is not shared with the secret's project.
  Unshared,
  Api(ApiError),
}

impl From<sqlx::Error> for Refusal {
  fn from(error: sqlx::Error) -> Self {
    Self::Api(error.into())
  }
}

impl From<Refusal> for ApiError {
  fn from(refusal: Refusal) -> Self {
    match refusal {
      Refusal::Unshared => Self::invalid("store", "the store is no longer shared with this project"),
      Refusal::Api(error) => error,
    }
  }
}

/// Refuses a store a secret of `project` may not read from: one not shared
/// with the project, or one reached through another project's tunnel,
/// whose secrets only that project's may be. The organization's own
/// secrets read from any store not behind a tunnel. The store's row stays
/// locked until commit, so neither can change in between.
pub(crate) async fn may_read_from(
  tx: &mut Transaction<'_, Postgres>,
  store: Option<Uuid>,
  project: Option<Uuid>,
) -> Result<(), Refusal> {
  let Some(store) = store else {
    return Ok(());
  };
  let row = sqlx::query!(
    r#"SELECT s.name, t.project_id AS "tunnel_project?", p.name AS "project_name?",
              EXISTS (SELECT 1 FROM secret_store_projects g WHERE g.store_id = s.id AND g.project_id = $2)
                AS "shared!"
       FROM secret_stores s LEFT JOIN tunnels t ON t.id = s.tunnel_id LEFT JOIN projects p ON p.id = t.project_id
       WHERE s.id = $1 FOR SHARE OF s"#,
    store,
    project,
  )
  .fetch_one(&mut **tx)
  .await?;
  if project.is_some() && !row.shared {
    return Err(Refusal::Unshared);
  }
  match (row.tunnel_project, row.project_name) {
    (Some(owner), Some(owner_name)) if project != Some(owner) => Err(Refusal::Api(ApiError::invalid(
      "store",
      format!(
        "{} is reached through {owner_name}'s tunnel, so only {owner_name}'s secrets read from it",
        row.name
      ),
    ))),
    _ => Ok(()),
  }
}

/// What the audit log keeps of a value: a plain one, never a secret's.
fn audited(kind: VariableKind, value: Option<&str>) -> serde_json::Value {
  match kind {
    VariableKind::Plain => json!(value),
    VariableKind::Secret => json!(null),
  }
}

pub(crate) async fn create_at(
  state: &AppState,
  owner: Owner<'_>,
  input: VariableInput,
) -> ApiResult<(StatusCode, Json<Variable>)> {
  owner.manage()?;
  let scope = owner.scope(state, input.environment_id).await?;
  let org = owner.org().org_id;
  let name = checked_name(&input.name)?;
  let mut tx = state.db.begin().await?;
  let new = stored(
    state,
    &mut tx,
    owner,
    input.kind,
    &input.value,
    input.store.as_deref(),
    input.reference.as_deref(),
  )
  .await?;
  let value = new.value.clone();
  let id = sqlx::query_scalar!(
    "INSERT INTO variables (org_id, project_id, environment_id, name, kind, value, ciphertext, store_id, reference)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    org,
    scope.project,
    scope.environment,
    name,
    input.kind.as_str(),
    new.value,
    new.ciphertext,
    new.store,
    new.reference,
  )
  .fetch_one(&mut *tx)
  .await?;
  write_version(&mut tx, owner.org(), id, 1, input.kind, &new).await?;
  owner
    .record(
      &mut *tx,
      "variable.created",
      &name,
      json!({
        "kind": input.kind,
        "projectId": scope.project,
        "environmentId": scope.environment,
        "value": audited(input.kind, value.as_deref()),
      }),
    )
    .await?;
  changed(&mut *tx, org, scope).await?;
  tx.commit().await?;
  let row = row_of(state, owner, id).await?;
  Ok((StatusCode::CREATED, Json(row.into_variable(owner.org()))))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableChange {
  /// The new value. A secret's is never shown, so changing a secret to
  /// plain takes its value typed again. Absent for a secret read from a
  /// store.
  #[serde(default)]
  pub value: String,
  /// For a secret: read its value from this store instead.
  #[serde(default)]
  pub store: Option<String>,
  #[serde(default)]
  pub reference: Option<String>,
  /// Plain or secret; unchanged when absent.
  #[serde(default)]
  pub kind: Option<VariableKind>,
}

/// Change a variable.
///
/// Gives one of the organization's own variables a new value, and kind:
/// a new version.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = VariableChange,
  responses((status = 200, body = Variable)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<VariableChange>,
) -> ApiResult<Json<Variable>> {
  update_at(&state, Owner::Org(&access), path.1, input).await
}

/// Change a project's variable.
///
/// Gives one of the project's or its environments' variables a new value,
/// and kind: a new version.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = VariableChange,
  responses((status = 200, body = Variable)))]
async fn update_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<VariableChange>,
) -> ApiResult<Json<Variable>> {
  update_at(&state, Owner::Project(&access), path.2, input).await
}

async fn update_at(state: &AppState, owner: Owner<'_>, id: Uuid, input: VariableChange) -> ApiResult<Json<Variable>> {
  owner.manage()?;
  let org = owner.org().org_id;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, kind, value, version, project_id, environment_id FROM variables
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 FOR UPDATE",
    id,
    org,
    owner.project(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  let was = VariableKind::of(&before.kind);
  let kind = input.kind.unwrap_or(was);
  let scope = Scope {
    project: before.project_id,
    environment: before.environment_id,
  };
  let unchanged = kind == VariableKind::Plain
    && was == VariableKind::Plain
    && input.store.is_none()
    && before.value.as_deref() == Some(input.value.as_str());
  if !unchanged {
    let new = stored(
      state,
      &mut tx,
      owner,
      kind,
      &input.value,
      input.store.as_deref(),
      input.reference.as_deref(),
    )
    .await?;
    let value = new.value.clone();
    let version = before.version + 1;
    write_version(&mut tx, owner.org(), id, version, kind, &new).await?;
    sqlx::query!(
      "UPDATE variables SET kind = $2, value = $3, ciphertext = $4, store_id = $5, reference = $6, version = $7,
         updated_at = now()
       WHERE id = $1",
      id,
      kind.as_str(),
      new.value,
      new.ciphertext,
      new.store,
      new.reference,
      version,
    )
    .execute(&mut *tx)
    .await?;
    owner
      .record(
        &mut *tx,
        "variable.updated",
        &before.name,
        json!({
          "kind": kind,
          "projectId": scope.project,
          "environmentId": scope.environment,
          "version": version,
          "changes": audit::diff(
            &json!({ "kind": was, "value": audited(was, before.value.as_deref()) }),
            &json!({ "kind": kind, "value": audited(kind, value.as_deref()) }),
          ),
        }),
      )
      .await?;
    changed(&mut *tx, org, scope).await?;
  }
  tx.commit().await?;
  Ok(Json(row_of(state, owner, id).await?.into_variable(owner.org())))
}

/// Restore a variable's version.
///
/// Makes one of the organization's own variables' earlier versions
/// current again, as a new version.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/variables/{id}/versions/{version}/restore", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path), ("version" = i32, Path)),
  responses((status = 200, body = Variable), (status = 409, description = "Its value is no longer kept")))]
async fn restore(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, i32)>,
) -> ApiResult<Json<Variable>> {
  restore_at(&state, Owner::Org(&access), path.1, path.2).await
}

/// Restore a project variable's version.
///
/// Makes one of the project's variables' earlier versions current again,
/// as a new version: undoing a rotation that broke a check.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/variables/{id}/versions/{version}/restore",
  tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("version" = i32, Path)),
  responses((status = 200, body = Variable), (status = 409, description = "Its value is no longer kept")))]
async fn restore_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, i32)>,
) -> ApiResult<Json<Variable>> {
  restore_at(&state, Owner::Project(&access), path.2, path.3).await
}

async fn restore_at(state: &AppState, owner: Owner<'_>, id: Uuid, version: i32) -> ApiResult<Json<Variable>> {
  owner.manage()?;
  let org = owner.org().org_id;
  let mut tx = state.db.begin().await?;
  let current = sqlx::query!(
    "SELECT name, kind, version, project_id, environment_id FROM variables
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 FOR UPDATE",
    id,
    org,
    owner.project(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  let earlier = sqlx::query!(
    "SELECT kind, value, ciphertext, store_id, reference FROM variable_versions WHERE variable_id = $1 AND version = $2",
    id,
    version
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("version"))?;
  if version == current.version {
    tx.commit().await?;
    return Ok(Json(row_of(state, owner, id).await?.into_variable(owner.org())));
  }
  let kind = VariableKind::of(&earlier.kind);
  if kind == VariableKind::Secret && earlier.ciphertext.is_none() && earlier.store_id.is_none() {
    return Err(ApiError::Conflict(format!(
      "version {version} of {} is no longer kept: a replaced secret's value is kept 30 days",
      current.name
    )));
  }
  may_read_from(&mut tx, earlier.store_id, current.project_id).await?;
  let next = current.version + 1;
  let again = Stored {
    value: earlier.value,
    ciphertext: earlier.ciphertext,
    store: earlier.store_id,
    reference: earlier.reference,
  };
  write_version(&mut tx, owner.org(), id, next, kind, &again).await?;
  sqlx::query!(
    "UPDATE variables SET kind = $2, value = $3, ciphertext = $4, store_id = $5, reference = $6, version = $7,
       updated_at = now()
     WHERE id = $1",
    id,
    kind.as_str(),
    again.value,
    again.ciphertext,
    again.store,
    again.reference,
    next,
  )
  .execute(&mut *tx)
  .await?;
  let scope = Scope {
    project: current.project_id,
    environment: current.environment_id,
  };
  owner
    .record(
      &mut *tx,
      "variable.restored",
      &current.name,
      json!({
        "kind": kind,
        "projectId": scope.project,
        "environmentId": scope.environment,
        "version": next,
        "restored": version,
      }),
    )
    .await?;
  changed(&mut *tx, org, scope).await?;
  tx.commit().await?;
  Ok(Json(row_of(state, owner, id).await?.into_variable(owner.org())))
}

/// What a check reads now, name by name, and whether its last run read
/// the same.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckValues {
  pub environment: Option<String>,
  pub values: Vec<CheckValue>,
  /// When the run compared with ran; absent before the first.
  pub last_run_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckValue {
  #[serde(flatten)]
  pub value: RunValue,
  /// Its last run read something else for this name.
  pub changed: bool,
}

/// Get what a check reads.
///
/// What the check's next run would read for each name its definition
/// reads, where each comes from, and which differ from its last run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/values", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = CheckValues)))]
async fn check_values(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<CheckValues>> {
  let check = sqlx::query!(
    "SELECT environment_id, variables, reads FROM checks WHERE id = $1 AND project_id = $2",
    path.2,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  let own: BTreeMap<String, String> = serde_json::from_value(check.variables).map_err(anyhow::Error::from)?;
  let names: BTreeSet<String> = check.reads.into_iter().collect();
  let (readings, missing) = readings(
    &state.db,
    access.org_id,
    Some(access.project_id),
    check.environment_id,
    &names,
    &own,
    &[],
  )
  .await?;
  let environment = environment_name(&state.db, check.environment_id).await?;
  let now = RunValues::of(environment.clone(), &readings, &missing);
  let last = sqlx::query!(
    "SELECT readings, started_at FROM runs WHERE check_id = $1 AND readings IS NOT NULL ORDER BY id DESC LIMIT 1",
    path.2
  )
  .fetch_optional(&state.db)
  .await?;
  let before: Option<RunValues> = last
    .as_ref()
    .and_then(|run| run.readings.clone())
    .and_then(|readings| serde_json::from_value(readings).ok());
  Ok(Json(CheckValues {
    environment,
    values: now
      .values
      .into_iter()
      .map(|value| CheckValue {
        changed: before
          .as_ref()
          .is_some_and(|before| before.get(&value.name).is_none_or(|was| !was.same_as(&value))),
        value,
      })
      .collect(),
    last_run_at: last.map(|run| run.started_at),
  }))
}

/// What a check falling back from a deleted variable reads instead.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fallback {
  pub id: Uuid,
  pub level: Level,
  pub kind: VariableKind,
  /// A plain fallback's value.
  pub value: Option<String>,
  pub version: i32,
}

/// What deleting a variable would change.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableImpact {
  /// Checks that read it now, in the projects the caller reaches.
  pub checks: Vec<UsingCheck>,
  /// Checks that read it in projects the caller does not reach.
  pub unreached_checks: i64,
  pub locations: Vec<UsingLocation>,
  /// Suite runs of the last 30 days that asked for its name; later runs
  /// that do read `fallback`, or are refused without one.
  pub suite_runs: Vec<NamingSuiteRun>,
  /// The broader value its checks would read instead.
  pub fallback: Option<Fallback>,
  /// Set when it cannot be deleted at all, saying why.
  pub refused: Option<String>,
}

/// A check that reads a variable: its name and project.
struct Dependent {
  name: String,
  project: Uuid,
}

struct Dependents {
  name: String,
  scope: Scope,
  checks: Vec<Dependent>,
  locations: Vec<String>,
  fallback: Option<Fallback>,
}

impl Dependents {
  /// Why it cannot be deleted: a check or location would read nothing, or
  /// checks would read a broader value and that was not accepted. Only the
  /// checks of projects in `reachable` are named; the rest are counted.
  fn refusal(&self, accept_fallback: bool, reachable: Option<&[Uuid]>) -> Option<String> {
    let mut dependents: Vec<String> = Vec::new();
    if !self.checks.is_empty() {
      let named: Vec<String> = self
        .checks
        .iter()
        .filter(|check| reachable.is_none_or(|reached| reached.contains(&check.project)))
        .map(|check| check.name.clone())
        .collect();
      let others = self.checks.len() - 1;
      dependents.push(match named.first() {
        _ if named.len() == self.checks.len() => listed(&named, "check"),
        None if others == 0 => "a check in a project you do not reach".to_owned(),
        None => format!("{} checks in projects you do not reach", self.checks.len()),
        Some(first) if others == 1 => format!("{first} and 1 other check"),
        Some(first) => format!("{first} and {others} other checks"),
      });
    }
    if !self.locations.is_empty() {
      dependents.push(listed(&self.locations, "location"));
    }
    if dependents.is_empty() {
      return None;
    }
    let who = dependents.join(" and ");
    let verb = if self.checks.len() + self.locations.len() == 1 {
      "reads"
    } else {
      "read"
    };
    let name = &self.name;
    if !self.locations.is_empty() || self.fallback.is_none() {
      return Some(format!(
        "{who} {verb} {name}, and nothing else defines it; point them elsewhere or delete them first"
      ));
    }
    if accept_fallback {
      return None;
    }
    let broader = match self.fallback.as_ref().map(|fallback| fallback.level) {
      Some(Level::Project) => "the project's",
      _ => "the organization's",
    };
    Some(format!(
      "{who} {verb} {name} here, and without it would read {broader} value instead; delete it with fallback set to true to accept that"
    ))
  }
}

/// `Login`, `Login and Search`, `Login and 2 other checks`.
fn listed(names: &[String], noun: &str) -> String {
  match names {
    [] => String::new(),
    [one] => one.clone(),
    [one, two] => format!("{one} and {two}"),
    [first, rest @ ..] => format!("{first} and {} other {noun}s", rest.len()),
  }
}

/// Who reads the variable and what they would read without it.
async fn dependents(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  id: Uuid,
  project: Option<Uuid>,
) -> ApiResult<Dependents> {
  let row = sqlx::query!(
    "SELECT name, project_id, environment_id FROM variables
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3",
    id,
    org,
    project,
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  let checks = sqlx::query_as!(
    Dependent,
    r#"SELECT c.name AS "name!", c.project_id AS "project!"
       FROM variable_users($1) u JOIN checks c ON c.id = u.check_id ORDER BY c.name"#,
    id
  )
  .fetch_all(&mut **tx)
  .await?;
  let locations = sqlx::query_scalar!(
    r#"SELECT l.name AS "name!" FROM variable_locations($1) u JOIN locations l ON l.id = u.location_id ORDER BY l.name"#,
    id
  )
  .fetch_all(&mut **tx)
  .await?;
  // Every check that reads it shares its scope, so the next broader value
  // of the name is the same for all of them.
  let fallback = sqlx::query!(
    "SELECT id, kind, value, version, project_id, environment_id FROM variables
     WHERE org_id = $1 AND name = $2 AND environment_id IS NULL AND (project_id IS NULL OR project_id = $3)
       AND variable_rank(project_id, environment_id) < variable_rank($3, $4)
     ORDER BY variable_rank(project_id, environment_id) DESC LIMIT 1",
    org,
    row.name,
    row.project_id,
    row.environment_id,
  )
  .fetch_optional(&mut **tx)
  .await?
  .map(|broader| {
    let kind = VariableKind::of(&broader.kind);
    Fallback {
      id: broader.id,
      level: Level::of(broader.project_id, broader.environment_id),
      kind,
      value: if kind == VariableKind::Plain {
        broader.value
      } else {
        None
      },
      version: broader.version,
    }
  });
  Ok(Dependents {
    name: row.name,
    scope: Scope {
      project: row.project_id,
      environment: row.environment_id,
    },
    checks,
    locations,
    fallback,
  })
}

async fn impact_at(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<VariableImpact> {
  owner.read()?;
  let reachable = owner.org().reachable();
  let mut tx = state.db.begin().await?;
  let found = dependents(&mut tx, owner.org().org_id, id, owner.project()).await?;
  tx.commit().await?;
  let checks = users(state, id, reachable).await?;
  Ok(VariableImpact {
    refused: found.refusal(true, reachable),
    unreached_checks: i64::try_from(found.checks.len().saturating_sub(checks.len())).unwrap_or(i64::MAX),
    locations: locations_of(state, id).await?,
    suite_runs: suite_runs_of(state, id, reachable).await?,
    checks,
    fallback: found.fallback,
  })
}

/// Get what deleting a variable changes.
///
/// What deleting one of the organization's own variables would change.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/variables/{id}/impact", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = VariableImpact)))]
async fn impact(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<VariableImpact>> {
  Ok(Json(impact_at(&state, Owner::Org(&access), path.1).await?))
}

/// Get what deleting a project's variable changes.
///
/// What deleting one of the project's variables would change.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/variables/{id}/impact", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = VariableImpact)))]
async fn impact_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<VariableImpact>> {
  Ok(Json(impact_at(&state, Owner::Project(&access), path.2).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteOptions {
  /// Accept that the checks reading it read a broader value of its name
  /// instead.
  #[serde(default)]
  pub fallback: bool,
}

/// Delete a variable.
///
/// Deletes one of the organization's own variables. Refused while a check
/// or location reads it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path), DeleteOptions),
  responses((status = 204), (status = 409, description = "Checks or locations read it")))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(options): Query<DeleteOptions>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Org(&access), path.1, options).await
}

/// Delete a project's variable.
///
/// Deletes one of the project's variables. Refused while checks read it and
/// nothing broader defines its name; with a broader value, only with
/// `fallback`.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), DeleteOptions),
  responses((status = 204), (status = 409, description = "Checks read it")))]
async fn delete_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(options): Query<DeleteOptions>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Project(&access), path.2, options).await
}

async fn delete_at(state: &AppState, owner: Owner<'_>, id: Uuid, options: DeleteOptions) -> ApiResult<StatusCode> {
  owner.manage()?;
  let org = owner.org().org_id;
  let mut tx = state.db.begin().await?;
  hold(&mut tx, org, true).await?;
  let found = dependents(&mut tx, org, id, owner.project()).await?;
  if let Some(refusal) = found.refusal(options.fallback, owner.org().reachable()) {
    return Err(ApiError::Conflict(refusal));
  }
  let removed = sqlx::query!("DELETE FROM variables WHERE id = $1 RETURNING kind, value, version", id)
    .fetch_one(&mut *tx)
    .await?;
  let kind = VariableKind::of(&removed.kind);
  owner
    .record(
      &mut *tx,
      "variable.deleted",
      &found.name,
      json!({
        "kind": kind,
        "projectId": found.scope.project,
        "environmentId": found.scope.environment,
        "version": removed.version,
        "value": audited(kind, removed.value.as_deref()),
        "checksFellBack": found.checks.len(),
      }),
    )
    .await?;
  changed(&mut *tx, org, found.scope).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use super::{listed, valid_name, validate_values};

  #[test]
  fn names_are_upper_snake_case() {
    assert!(valid_name("BASE_URL"));
    assert!(valid_name("_X1"));
    assert!(!valid_name("base_url"));
    assert!(!valid_name("1X"));
    assert!(!valid_name(""));
    assert!(!valid_name(&"A".repeat(65)));
  }

  #[test]
  fn declared_values_are_named_and_bounded() {
    let mut values = BTreeMap::from([("BASE_URL".to_owned(), "https://example.com".to_owned())]);
    assert!(validate_values("variables", &values).is_ok());
    values.insert("base".to_owned(), "x".to_owned());
    assert!(validate_values("variables", &values).is_err());
    let big = BTreeMap::from([("BIG".to_owned(), "x".repeat(super::MAX_VALUE_BYTES + 1))]);
    assert!(validate_values("variables", &big).is_err());
  }

  #[test]
  fn dependents_are_named_briefly() {
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    assert_eq!(listed(&names(&["Login"]), "check"), "Login");
    assert_eq!(listed(&names(&["Login", "Search"]), "check"), "Login and Search");
    assert_eq!(
      listed(&names(&["Login", "Search", "Cart"]), "check"),
      "Login and 2 other checks"
    );
  }
}
