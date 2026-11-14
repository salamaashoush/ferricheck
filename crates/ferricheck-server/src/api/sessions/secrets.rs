//! Secrets typed while recording. ferridriver's recorder writes a value
//! typed into a secret field as `process.env.NAME` and hands the value to
//! the runner alone, whose finish report carries it here. Each is sealed
//! with the organization's data key in `browser_session_secrets` and goes
//! with its session, once a check made from the recording uses it, or when
//! it is discarded; no API returns a value. A fill the recorder did not
//! take for a secret is made one after the recording ended by rewriting
//! the stored spec, sealing the value it held.

use axum::extract::State;
use axum::http::StatusCode;
use ferricheck_core::ProjectRole;
use ferricheck_core::recording::is_secret_name;
use ferricheck_core::session::RecordedSecret;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{BrowserSession, SessionAction, load, timeline};
use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::variables::{Variable, VariableInput, VariableKind};
use crate::auth::ProjectAccess;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path};
use crate::state::AppState;

/// The most secrets one recording keeps.
const MAX_SECRETS: usize = 50;
/// The longest value kept.
const MAX_VALUE: usize = 4096;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(keep_secret))
    .routes(routes!(save_secret))
    .routes(routes!(discard_secret))
}

/// A secret a recording kept out of its spec, and where it was typed.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeptSecret {
  /// What the spec reads it by, `process.env.<name>`.
  pub name: String,
  /// The field's label, as the step finds it.
  pub field: Option<String>,
  /// The host of the page it was typed on.
  pub host: Option<String>,
}

/// The first quoted argument of a locator, or its accessible name: what a
/// person calls the field (`getByLabel('Password')`,
/// `getByRole('textbox', { name: 'Password' })`).
fn label_of(locator: &str) -> Option<String> {
  let from = locator
    .find("name: ")
    .map(|at| at + "name: ".len())
    .or_else(|| locator.find('(').map(|at| at + 1))?;
  let rest = &locator[from..];
  let quote = rest.chars().next().filter(|quote| matches!(quote, '\'' | '"' | '`'))?;
  let mut label = String::new();
  let mut escaped = false;
  for character in rest[1..].chars() {
    match character {
      _ if escaped => {
        label.push(character);
        escaped = false;
      },
      '\\' => escaped = true,
      _ if character == quote => return Some(label),
      _ => label.push(character),
    }
  }
  None
}

fn host_of(url: &str) -> Option<String> {
  url::Url::parse(url).ok()?.host_str().map(str::to_owned)
}

/// Where the secret `name` was first typed: the field's label and the host
/// of the page the recording had navigated to by then.
fn typed_where(actions: &[Value], name: &str, start: Option<&str>) -> (Option<String>, Option<String>) {
  let mut host = start.and_then(host_of);
  for action in actions {
    if let Some(url) = action["url"].as_str()
      && matches!(action["type"].as_str(), Some("navigate" | "goto" | "openPage"))
    {
      host = host_of(url).or(host);
    }
    if action["secret"] == name {
      let field = action["locator"]
        .as_str()
        .and_then(label_of)
        .or_else(|| action["selector"].as_str().map(str::to_owned));
      return (field, host);
    }
  }
  (None, host)
}

/// Seals and keeps the secrets a recording that kept its spec reported,
/// each where its steps typed it.
pub(super) async fn keep(
  tx: &mut sqlx::PgConnection,
  state: &AppState,
  (org, session): (Uuid, Uuid),
  secrets: Vec<RecordedSecret>,
  actions: &[Value],
) -> anyhow::Result<()> {
  let start = sqlx::query_scalar!("SELECT url FROM browser_sessions WHERE id = $1", session)
    .fetch_one(&mut *tx)
    .await?;
  for secret in secrets.into_iter().take(MAX_SECRETS) {
    if !is_secret_name(&secret.name) || secret.value.is_empty() || secret.value.len() > MAX_VALUE {
      continue;
    }
    let (field, host) = typed_where(actions, &secret.name, start.as_deref());
    let sealed = state
      .keys
      .seal(org, Purpose::RecordedSecret, secret.value.as_bytes())
      .await?;
    sqlx::query!(
      "INSERT INTO browser_session_secrets (session_id, name, ciphertext, field, host) VALUES ($1, $2, $3, $4, $5)
       ON CONFLICT (session_id, name) DO UPDATE SET ciphertext = EXCLUDED.ciphertext",
      session,
      secret.name,
      sealed,
      field,
      host,
    )
    .execute(&mut *tx)
    .await?;
  }
  Ok(())
}

/// The session's recording, ended with a spec, for a caller who may change
/// what it wrote.
async fn editable(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserSession> {
  let session = load(state, access, id).await?;
  if !session.recorder {
    return Err(ApiError::NotFound("recording"));
  }
  access.allow(ProjectAction::ChecksEdit)?;
  if !super::started_by_caller(access, session.started_by.user_id, session.started_by.api_key_id)
    && access.role != ProjectRole::Admin
  {
    return Err(ApiError::Forbidden(
      "only whoever recorded it, or a project admin, can change what a recording wrote",
    ));
  }
  if !session.can.contains(&SessionAction::EditRecording) {
    return Err(ApiError::Conflict(
      "the recording has not ended with a spec yet".to_owned(),
    ));
  }
  Ok(session)
}

/// Tells whoever watches the session that what its recording keeps changed.
async fn updated(tx: &mut sqlx::PgConnection, access: &ProjectAccess, id: Uuid) -> sqlx::Result<()> {
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id }),
  )
  .await
}

/// What the recorded fill at `step` typed.
fn typed_value(actions: &Value, step: u32) -> ApiResult<String> {
  let step = &actions[usize::try_from(step).unwrap_or(usize::MAX)];
  step["value"]
    .as_str()
    .or_else(|| step["text"].as_str())
    .filter(|value| !value.is_empty() && value.len() <= MAX_VALUE)
    .map(str::to_owned)
    .ok_or_else(|| ApiError::Unprocessable("that step typed no value".to_owned()))
}

/// `text` as a TypeScript string literal, as ferridriver's codegen quotes
/// it (Playwright's `quote`): JSON's escapes in single quotes.
fn quoted(text: &str) -> String {
  let json = serde_json::to_string(text).unwrap_or_default();
  let inner = json[1..json.len() - 1].replace("\\\"", "\"").replace('\'', "\\'");
  format!("'{inner}'")
}

/// `spec` and `actions` with every fill of `literal` reading
/// `process.env.<name>` instead; `None` when the value would still be in
/// the spec, written some way a fill is not.
fn rewritten(spec: &str, actions: &Value, literal: &str, name: &str) -> Option<(String, Value)> {
  let spec = spec.replace(&quoted(literal), &format!("process.env.{name}"));
  if spec.contains(literal) {
    return None;
  }
  let mut actions = actions.clone();
  for action in actions.as_array_mut().into_iter().flatten() {
    for field in ["value", "text"] {
      if action[field] == literal {
        action[field] = Value::Null;
        action["secret"] = json!(name);
      }
    }
  }
  Some((spec, actions))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeepSecret {
  /// The recorded step, by its place in the recording's actions: a fill.
  pub step: u32,
  /// What the spec reads the value by, `process.env.<name>`.
  pub name: String,
}

/// Keep a recorded secret.
///
/// Keeps the value a recorded fill typed out of an ended recording's spec:
/// that step and every other typing the same value read
/// `process.env.<name>`, and the value is sealed with the recording.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = KeepSecret,
  responses((status = 200, body = BrowserSession), (status = 409, description = "The name holds another value"),
            (status = 422, description = "The step typed no value, or the spec writes it elsewhere")))]
async fn keep_secret(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<KeepSecret>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  if !is_secret_name(&input.name) {
    return Err(ApiError::BadRequest(
      "a secret's name is upper-case letters, digits and underscores, not starting with a digit".to_owned(),
    ));
  }
  editable(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT spec AS "spec!", actions, url FROM browser_sessions
       WHERE id = $1 AND project_id = $2 AND spec IS NOT NULL FOR UPDATE"#,
    id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("recording"))?;
  let literal = typed_value(&row.actions, input.step)?;
  let held = sqlx::query_scalar!(
    "SELECT ciphertext FROM browser_session_secrets WHERE session_id = $1 AND name = $2",
    id,
    input.name,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(held) = held
    && state.keys.open(access.org_id, Purpose::RecordedSecret, &held).await? != literal.as_bytes()
  {
    return Err(ApiError::Conflict(format!(
      "{} already holds another value typed in this recording",
      input.name
    )));
  }
  let (spec, actions) = rewritten(&row.spec, &row.actions, &literal, &input.name).ok_or_else(|| {
    ApiError::Unprocessable(
      "the spec holds that value somewhere other than a fill, so it cannot be kept out".to_owned(),
    )
  })?;
  let (field, host) = typed_where(
    actions.as_array().map(Vec::as_slice).unwrap_or_default(),
    &input.name,
    row.url.as_deref(),
  );
  let sealed = state
    .keys
    .seal(access.org_id, Purpose::RecordedSecret, literal.as_bytes())
    .await?;
  sqlx::query!(
    "INSERT INTO browser_session_secrets (session_id, name, ciphertext, field, host) VALUES ($1, $2, $3, $4, $5)
     ON CONFLICT (session_id, name) DO NOTHING",
    id,
    input.name,
    sealed,
    field,
    host,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE browser_sessions SET spec = $2, actions = $3 WHERE id = $1",
    id,
    spec,
    actions,
  )
  .execute(&mut *tx)
  .await?;
  let by = super::actor_name(&state, &access).await?;
  timeline(
    &mut *tx,
    id,
    "secret_kept",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "name": input.name }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "recording.secret_kept",
    id,
    json!({ "name": input.name }),
  )
  .await?;
  updated(&mut tx, &access, id).await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveSecret {
  /// The project secret's name; the recording's when absent.
  #[serde(default)]
  pub name: Option<String>,
  /// One of the project's environments, whose checks read it over the
  /// project's value.
  #[serde(default)]
  pub environment_id: Option<Uuid>,
}

/// Save a recorded secret.
///
/// Saves the value a recording kept as one of the project's secrets, for a
/// check made from it to read, and lets go of the recording's copy.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets/{name}/save",
  tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path)),
  request_body = SaveSecret,
  responses((status = 201, body = Variable), (status = 404, description = "The recording keeps no such secret")))]
async fn save_secret(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String)>,
  input: Option<Json<SaveSecret>>,
) -> ApiResult<(StatusCode, Json<Variable>)> {
  let (_, _, id, name) = path;
  let input = input.map(|Json(input)| input).unwrap_or_default();
  access.allow(ProjectAction::ValuesEdit)?;
  editable(&state, &access, id).await?;
  let sealed = sqlx::query_scalar!(
    "SELECT ciphertext FROM browser_session_secrets WHERE session_id = $1 AND name = $2",
    id,
    name,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("recorded secret"))?;
  let value = String::from_utf8(state.keys.open(access.org_id, Purpose::RecordedSecret, &sealed).await?)
    .map_err(anyhow::Error::from)?;
  let saved_as = input.name.unwrap_or_else(|| name.clone());
  let created = crate::api::variables::create_at(
    &state,
    crate::api::variables::Owner::Project(&access),
    VariableInput {
      name: saved_as.clone(),
      kind: VariableKind::Secret,
      value,
      store: None,
      reference: None,
      environment_id: input.environment_id,
    },
  )
  .await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "DELETE FROM browser_session_secrets WHERE session_id = $1 AND name = $2",
    id,
    name,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "recording.secret_saved",
    id,
    json!({ "name": name, "savedAs": saved_as, "environmentId": input.environment_id }),
  )
  .await?;
  updated(&mut tx, &access, id).await?;
  tx.commit().await?;
  Ok(created)
}

/// Discard a recorded secret.
///
/// Lets go of a value a recording kept: a check made from it reads another
/// secret, or one typed anew.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets/{name}",
  tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path)),
  responses((status = 204), (status = 404, description = "The recording keeps no such secret")))]
async fn discard_secret(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String)>,
) -> ApiResult<StatusCode> {
  let (_, _, id, name) = path;
  editable(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let gone = sqlx::query!(
    "DELETE FROM browser_session_secrets WHERE session_id = $1 AND name = $2",
    id,
    name,
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  if gone == 0 {
    return Err(ApiError::NotFound("recorded secret"));
  }
  audit::record(
    &mut *tx,
    &access,
    "recording.secret_discarded",
    id,
    json!({ "name": name }),
  )
  .await?;
  updated(&mut tx, &access, id).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_field_is_named_as_its_step_finds_it() {
    assert_eq!(label_of("getByLabel('Password')").as_deref(), Some("Password"));
    assert_eq!(
      label_of("getByRole('textbox', { name: 'Card \\'s number' })").as_deref(),
      Some("Card 's number")
    );
    assert_eq!(label_of("locator('#pin')").as_deref(), Some("#pin"));
    let actions = [
      json!({ "type": "navigate", "url": "https://shop.example.com/login" }),
      json!({ "type": "fill", "locator": "getByLabel('Password')", "value": null, "secret": "PASSWORD" }),
    ];
    assert_eq!(
      typed_where(&actions, "PASSWORD", Some("https://start.example.com/")),
      (Some("Password".to_owned()), Some("shop.example.com".to_owned()))
    );
    assert_eq!(
      typed_where(&actions[1..], "PASSWORD", Some("https://start.example.com/")),
      (Some("Password".to_owned()), Some("start.example.com".to_owned()))
    );
  }

  #[test]
  fn a_kept_value_leaves_every_fill_of_the_spec() {
    let spec = "await page.getByLabel('Password').fill('it\\'s \"hunter2\"');\n\
                await page.getByLabel('Confirm').fill('it\\'s \"hunter2\"');\n\
                await page.getByLabel('Email').fill('salama@example.com');\n";
    let literal = "it's \"hunter2\"";
    assert_eq!(quoted(literal), "'it\\'s \"hunter2\"'");
    let actions = json!([
      { "type": "fill", "value": literal },
      { "type": "fill", "value": literal },
      { "type": "fill", "value": "salama@example.com" },
    ]);
    let (spec, actions) = rewritten(spec, &actions, literal, "PASSWORD").unwrap();
    assert!(!spec.contains("hunter2"), "{spec}");
    assert_eq!(spec.matches("fill(process.env.PASSWORD)").count(), 2, "{spec}");
    assert!(spec.contains("fill('salama@example.com')"));
    assert_eq!(actions[0]["secret"], "PASSWORD");
    assert_eq!(actions[1]["value"], Value::Null);
    assert_eq!(actions[2]["value"], "salama@example.com");
    // Written somewhere no fill is, the value would stay: nothing changes.
    assert_eq!(
      rewritten(
        "await expect(page).toHaveURL(/hunter2-typed/);",
        &json!([]),
        "hunter2-typed",
        "PASSWORD"
      ),
      None
    );
  }
}
