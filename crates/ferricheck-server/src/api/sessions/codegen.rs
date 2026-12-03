//! Multi-target codegen export for recorded browser sessions.
//!
//! Converts a recording's structured `actions` array (and kept secret variable
//! names) deterministically into runnable code for `@ferridriver/test`,
//! Playwright, Rust (`ferridriver`), or Gherkin (`ferridriver-bdd`).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use axum::extract::State;
use ferricheck_core::recording::is_secret_name;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::load;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(export_session))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CodegenFormat {
  #[default]
  Ferridriver,
  Playwright,
  Rust,
  Gherkin,
}

impl CodegenFormat {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Ferridriver => "ferridriver",
      Self::Playwright => "playwright",
      Self::Rust => "rust",
      Self::Gherkin => "gherkin",
    }
  }

  const fn language(self) -> &'static str {
    match self {
      Self::Ferridriver | Self::Playwright => "typescript",
      Self::Rust => "rust",
      Self::Gherkin => "gherkin",
    }
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SessionExportQuery {
  /// Target format: `ferridriver` (default), `playwright`, `rust`, or `gherkin`.
  #[serde(default)]
  #[param(inline)]
  pub format: CodegenFormat,
}

/// Recorded session code generated for a target framework.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionExport {
  pub format: String,
  pub filename: String,
  pub language: String,
  pub code: String,
}

/// Export a recorded session as code.
///
/// Generates runnable test code from a recording's actions in `@ferridriver/test`,
/// Playwright, Rust, or Gherkin format.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/export", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SessionExportQuery),
  responses((status = 200, body = SessionExport)))]
async fn export_session(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SessionExportQuery>,
) -> ApiResult<Json<SessionExport>> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  let Some(recording) = session.recording else {
    return Err(ApiError::NotFound("recording"));
  };
  let actions = if session.status.open() && session.recorder {
    let steps = super::live::read_live_state(&state, id)
      .await?
      .map_or_else(Vec::new, |live| live.steps);
    Value::Array(steps.into_iter().map(|step| step.action).collect())
  } else {
    recording.actions
  };
  let secret_names: Vec<String> = recording.secrets.into_iter().map(|s| s.name).collect();
  let exported = emit(
    query.format,
    &actions,
    &secret_names,
    session.name.as_deref(),
    session.url.as_deref(),
  );
  Ok(Json(exported))
}

#[derive(Debug, Clone, Default)]
struct ClickOptions {
  button: Option<String>,
  modifiers: Vec<String>,
  click_count: Option<u32>,
  position: Option<(i64, i64)>,
}

impl ClickOptions {
  fn is_plain(&self) -> bool {
    self.button.is_none() && self.modifiers.is_empty() && self.click_count.is_none() && self.position.is_none()
  }

  fn from_value(value: Option<&Value>) -> Self {
    let Some(obj) = value.and_then(Value::as_object) else {
      return Self::default();
    };
    let button = obj
      .get("button")
      .and_then(Value::as_str)
      .filter(|b| !b.is_empty() && *b != "left")
      .map(str::to_owned);
    let modifiers = obj
      .get("modifiers")
      .and_then(Value::as_array)
      .map_or_default(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let click_count = obj
      .get("clickCount")
      .and_then(Value::as_u64)
      .and_then(|n| u32::try_from(n).ok());
    let position = obj.get("position").and_then(Value::as_object).and_then(|pos| {
      let x = pos.get("x").and_then(Value::as_i64)?;
      let y = pos.get("y").and_then(Value::as_i64)?;
      Some((x, y))
    });
    Self {
      button,
      modifiers,
      click_count,
      position,
    }
  }
}

#[derive(Debug, Clone)]
enum Action {
  Navigate {
    url: String,
  },
  Click {
    selector: String,
    locator: String,
    options: ClickOptions,
  },
  Dblclick {
    selector: String,
    locator: String,
    options: ClickOptions,
  },
  Hover {
    selector: String,
    locator: String,
  },
  Fill {
    selector: String,
    locator: String,
    value: Option<String>,
    secret: Option<String>,
  },
  Press {
    selector: String,
    locator: String,
    key: String,
  },
  Select {
    selector: String,
    locator: String,
    values: Vec<String>,
  },
  Check {
    selector: String,
    locator: String,
  },
  Uncheck {
    selector: String,
    locator: String,
  },
  Upload {
    selector: String,
    locator: String,
    files: Vec<String>,
  },
  AssertVisible {
    selector: String,
    locator: String,
  },
  AssertText {
    selector: String,
    locator: String,
    text: String,
    substring: bool,
  },
  AssertValue {
    selector: String,
    locator: String,
    value: Option<String>,
    secret: Option<String>,
  },
  AssertChecked {
    selector: String,
    locator: String,
    checked: bool,
  },
  AssertUrl {
    url: String,
  },
  AssertTitle {
    title: String,
  },
  Unknown {
    kind: String,
  },
}

impl Action {
  const fn is_assertion(&self) -> bool {
    matches!(
      self,
      Self::AssertVisible { .. }
        | Self::AssertText { .. }
        | Self::AssertValue { .. }
        | Self::AssertChecked { .. }
        | Self::AssertUrl { .. }
        | Self::AssertTitle { .. }
    )
  }

  fn secret_name(&self) -> Option<&str> {
    match self {
      Self::Fill { secret, .. } | Self::AssertValue { secret, .. } => secret.as_deref(),
      _ => None,
    }
  }
}

#[derive(Debug, Clone)]
struct RecordedAction {
  page: String,
  action: Action,
  popup: Option<String>,
}

fn sanitize_identifier(raw: &str, fallback: &str) -> String {
  let clean: String = raw
    .chars()
    .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
    .collect();
  if clean.is_empty() || clean.as_bytes().first().is_some_and(u8::is_ascii_digit) {
    fallback.to_owned()
  } else {
    clean
  }
}

fn target_of(obj: &serde_json::Map<String, Value>) -> (String, String) {
  let selector = obj
    .get("selector")
    .and_then(Value::as_str)
    .unwrap_or_default()
    .to_owned();
  let locator = obj
    .get("locator")
    .and_then(Value::as_str)
    .filter(|s| !s.is_empty())
    .map_or_else(|| format!("locator('{}')", escape_js(&selector)), str::to_owned);
  let selector = if selector.is_empty() { locator.clone() } else { selector };
  (selector, locator)
}

fn string_list(obj: &serde_json::Map<String, Value>, array_key: &str, single_key: &str) -> Vec<String> {
  if let Some(arr) = obj.get(array_key).and_then(Value::as_array) {
    return arr.iter().filter_map(Value::as_str).map(str::to_owned).collect();
  }
  if let Some(single) = obj.get(single_key).and_then(Value::as_str) {
    return vec![single.to_owned()];
  }
  Vec::new()
}

fn secret_of(obj: &serde_json::Map<String, Value>) -> Option<String> {
  obj
    .get("secret")
    .and_then(Value::as_str)
    .filter(|name| is_secret_name(name))
    .map(str::to_owned)
}

fn parse_assertion(kind: &str, obj: &serde_json::Map<String, Value>) -> Option<Action> {
  match kind {
    "assertVisible" => {
      let (selector, locator) = target_of(obj);
      Some(Action::AssertVisible { selector, locator })
    },
    "assertText" => {
      let (selector, locator) = target_of(obj);
      Some(Action::AssertText {
        selector,
        locator,
        text: obj.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        substring: obj.get("substring").and_then(Value::as_bool).unwrap_or(false),
      })
    },
    "assertValue" => {
      let (selector, locator) = target_of(obj);
      let secret = secret_of(obj);
      let value = if secret.is_some() {
        None
      } else {
        obj.get("value").and_then(Value::as_str).map(str::to_owned)
      };
      Some(Action::AssertValue {
        selector,
        locator,
        value,
        secret,
      })
    },
    "assertChecked" => {
      let (selector, locator) = target_of(obj);
      Some(Action::AssertChecked {
        selector,
        locator,
        checked: obj.get("checked").and_then(Value::as_bool).unwrap_or(true),
      })
    },
    "assertUrl" => Some(Action::AssertUrl {
      url: obj.get("url").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }),
    "assertTitle" => Some(Action::AssertTitle {
      title: obj.get("title").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }),
    _ => None,
  }
}

fn parse_action(value: &Value) -> Option<RecordedAction> {
  let obj = value.as_object()?;
  let kind = obj.get("type").and_then(Value::as_str)?;
  let page = obj
    .get("page")
    .and_then(Value::as_str)
    .map_or_else(|| "page".to_owned(), |p| sanitize_identifier(p, "page"));
  let popup = obj
    .get("popup")
    .and_then(Value::as_str)
    .filter(|p| !p.is_empty())
    .map(|p| sanitize_identifier(p, "page1"));

  let action = if let Some(assertion) = parse_assertion(kind, obj) {
    assertion
  } else {
    match kind {
      "navigate" | "goto" | "openPage" => Action::Navigate {
        url: obj.get("url").and_then(Value::as_str).unwrap_or_default().to_owned(),
      },
      "click" => {
        let (selector, locator) = target_of(obj);
        Action::Click {
          selector,
          locator,
          options: ClickOptions::from_value(obj.get("options")),
        }
      },
      "dblclick" => {
        let (selector, locator) = target_of(obj);
        Action::Dblclick {
          selector,
          locator,
          options: ClickOptions::from_value(obj.get("options")),
        }
      },
      "hover" => {
        let (selector, locator) = target_of(obj);
        Action::Hover { selector, locator }
      },
      "fill" | "type" => {
        let (selector, locator) = target_of(obj);
        let secret = secret_of(obj);
        let value = if secret.is_some() {
          None
        } else {
          obj
            .get("value")
            .or_else(|| obj.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        };
        Action::Fill {
          selector,
          locator,
          value,
          secret,
        }
      },
      "press" => {
        let (selector, locator) = target_of(obj);
        Action::Press {
          selector,
          locator,
          key: obj.get("key").and_then(Value::as_str).unwrap_or_default().to_owned(),
        }
      },
      "select" | "selectOption" => {
        let (selector, locator) = target_of(obj);
        Action::Select {
          selector,
          locator,
          values: string_list(obj, "values", "value"),
        }
      },
      "check" => {
        let (selector, locator) = target_of(obj);
        Action::Check { selector, locator }
      },
      "uncheck" => {
        let (selector, locator) = target_of(obj);
        Action::Uncheck { selector, locator }
      },
      "upload" => {
        let (selector, locator) = target_of(obj);
        Action::Upload {
          selector,
          locator,
          files: string_list(obj, "files", "file"),
        }
      },
      other => Action::Unknown { kind: other.to_owned() },
    }
  };

  Some(RecordedAction { page, action, popup })
}

fn parse_actions(raw: &Value, initial_url: Option<&str>) -> Vec<RecordedAction> {
  let mut parsed: Vec<RecordedAction> = raw.as_array().into_iter().flatten().filter_map(parse_action).collect();
  let starts_with_nav = parsed
    .first()
    .is_some_and(|item| matches!(item.action, Action::Navigate { .. }));
  if !starts_with_nav && let Some(url) = initial_url.map(str::trim).filter(|u| !u.is_empty()) {
    parsed.insert(
      0,
      RecordedAction {
        page: "page".to_owned(),
        action: Action::Navigate { url: url.to_owned() },
        popup: None,
      },
    );
  }
  parsed
}

fn collect_secrets(actions: &[RecordedAction], extra: &[String]) -> Vec<String> {
  let mut names: BTreeSet<String> = extra.iter().filter(|name| is_secret_name(name)).cloned().collect();
  for recorded in actions {
    if let Some(name) = recorded.action.secret_name() {
      names.insert(name.to_owned());
    }
  }
  names.into_iter().collect()
}

fn slugify(name: Option<&str>, separator: char, fallback: &str) -> String {
  let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else {
    return fallback.to_owned();
  };
  let mut out = String::new();
  let mut last_sep = false;
  for ch in name.chars() {
    if ch.is_ascii_alphanumeric() {
      out.push(ch.to_ascii_lowercase());
      last_sep = false;
    } else if !out.is_empty() && !last_sep {
      out.push(separator);
      last_sep = true;
    }
  }
  let trimmed = out.trim_matches(separator);
  if trimmed.is_empty() || trimmed.as_bytes().first().is_some_and(u8::is_ascii_digit) {
    fallback.to_owned()
  } else {
    trimmed.to_owned()
  }
}

fn escape_js(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '\'' => out.push_str("\\'"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      '\u{2028}' => out.push_str("\\u2028"),
      '\u{2029}' => out.push_str("\\u2029"),
      other => out.push(other),
    }
  }
  out
}

fn escape_rust(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '"' => out.push_str("\\\""),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      other => out.push(other),
    }
  }
  out
}

fn escape_gherkin(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '"' => out.push_str("\\\""),
      '\n' | '\r' => out.push(' '),
      other => out.push(other),
    }
  }
  out
}

fn js_click_options(options: &ClickOptions) -> String {
  if options.is_plain() {
    return String::new();
  }
  let mut parts = Vec::new();
  if let Some(button) = &options.button {
    parts.push(format!("button: '{}'", escape_js(button)));
  }
  if let Some(count) = options.click_count {
    parts.push(format!("clickCount: {count}"));
  }
  if !options.modifiers.is_empty() {
    let mods: Vec<String> = options
      .modifiers
      .iter()
      .map(|m| format!("'{}'", escape_js(m)))
      .collect();
    parts.push(format!("modifiers: [{}]", mods.join(", ")));
  }
  if let Some((x, y)) = options.position {
    parts.push(format!("position: {{ x: {x}, y: {y} }}"));
  }
  format!("{{ {} }}", parts.join(", "))
}

fn js_string_list(values: &[String]) -> String {
  match values {
    [single] => format!("'{}'", escape_js(single)),
    many => format!(
      "[{}]",
      many
        .iter()
        .map(|v| format!("'{}'", escape_js(v)))
        .collect::<Vec<_>>()
        .join(", ")
    ),
  }
}

fn js_typed(value: Option<&str>, secret: Option<&str>) -> String {
  match secret {
    Some(name) => format!("process.env.{name}"),
    None => format!("'{}'", escape_js(value.unwrap_or_default())),
  }
}

fn js_statement(page: &str, action: &Action) -> String {
  match action {
    Action::Navigate { url } => format!("await {page}.goto('{}');", escape_js(url)),
    Action::Click { locator, options, .. } => {
      format!("await {page}.{locator}.click({});", js_click_options(options))
    },
    Action::Dblclick { locator, options, .. } => {
      format!("await {page}.{locator}.dblclick({});", js_click_options(options))
    },
    Action::Hover { locator, .. } => format!("await {page}.{locator}.hover();"),
    Action::Fill {
      locator, value, secret, ..
    } => format!(
      "await {page}.{locator}.fill({});",
      js_typed(value.as_deref(), secret.as_deref())
    ),
    Action::Press { locator, key, .. } => format!("await {page}.{locator}.press('{}');", escape_js(key)),
    Action::Select { locator, values, .. } => {
      format!("await {page}.{locator}.selectOption({});", js_string_list(values))
    },
    Action::Check { locator, .. } => format!("await {page}.{locator}.check();"),
    Action::Uncheck { locator, .. } => format!("await {page}.{locator}.uncheck();"),
    Action::Upload { locator, files, .. } => {
      format!("await {page}.{locator}.setInputFiles({});", js_string_list(files))
    },
    Action::AssertVisible { locator, .. } => format!("await expect({page}.{locator}).toBeVisible();"),
    Action::AssertText {
      locator,
      text,
      substring,
      ..
    } => {
      let matcher = if *substring { "toContainText" } else { "toHaveText" };
      format!("await expect({page}.{locator}).{matcher}('{}');", escape_js(text))
    },
    Action::AssertValue {
      locator,
      value,
      secret: None,
      ..
    } if value.as_deref().unwrap_or_default().is_empty() => {
      format!("await expect({page}.{locator}).toBeEmpty();")
    },
    Action::AssertValue {
      locator, value, secret, ..
    } => format!(
      "await expect({page}.{locator}).toHaveValue({});",
      js_typed(value.as_deref(), secret.as_deref())
    ),
    Action::AssertChecked { locator, checked, .. } => {
      let not = if *checked { "" } else { ".not" };
      format!("await expect({page}.{locator}){not}.toBeChecked();")
    },
    Action::AssertUrl { url } => format!("await expect({page}).toHaveURL('{}');", escape_js(url)),
    Action::AssertTitle { title } => format!("await expect({page}).toHaveTitle('{}');", escape_js(title)),
    Action::Unknown { kind } => format!("// Unsupported recorded action: {}", escape_js(kind)),
  }
}

fn push_js_body(out: &mut String, actions: &[RecordedAction]) {
  for recorded in actions {
    let stmt = js_statement(&recorded.page, &recorded.action);
    if let Some(popup) = &recorded.popup {
      let _ = writeln!(out, "  const {popup}Promise = {}.waitForEvent('popup');", recorded.page);
      let _ = writeln!(out, "  {stmt}");
      let _ = writeln!(out, "  const {popup} = await {popup}Promise;");
    } else {
      let _ = writeln!(out, "  {stmt}");
    }
  }
}

fn emit_ferridriver(actions: &[RecordedAction], secrets: &[String], name: Option<&str>) -> SessionExport {
  let slug = slugify(name, '-', "recorded-journey");
  let mut code = String::new();
  if !secrets.is_empty() {
    let _ = writeln!(code, "// Required environment variables: {}", secrets.join(", "));
  }
  code.push_str("export default async function ({ page, expect }) {\n");
  push_js_body(&mut code, actions);
  code.push_str("}\n");
  SessionExport {
    format: CodegenFormat::Ferridriver.as_str().to_owned(),
    filename: format!("{slug}.spec.ts"),
    language: CodegenFormat::Ferridriver.language().to_owned(),
    code,
  }
}

fn emit_playwright(actions: &[RecordedAction], secrets: &[String], name: Option<&str>) -> SessionExport {
  let slug = slugify(name, '-', "recorded-journey");
  let title = name
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .unwrap_or("recorded journey");
  let mut code = String::new();
  if !secrets.is_empty() {
    let _ = writeln!(code, "// Required environment variables: {}", secrets.join(", "));
  }
  code.push_str("import { test, expect } from '@playwright/test';\n\n");
  let _ = writeln!(code, "test('{}', async ({{ page }}) => {{", escape_js(title));
  push_js_body(&mut code, actions);
  code.push_str("});\n");
  SessionExport {
    format: CodegenFormat::Playwright.as_str().to_owned(),
    filename: format!("{slug}.spec.ts"),
    language: CodegenFormat::Playwright.language().to_owned(),
    code,
  }
}

fn rust_click_options(options: &ClickOptions, double: bool) -> String {
  if options.is_plain() {
    return String::new();
  }
  let mut fields = Vec::new();
  if let Some(button) = &options.button {
    let variant = if button == "middle" { "Middle" } else { "Right" };
    fields.push(format!("button: Some(ferridriver::options::MouseButton::{variant})"));
  }
  if let Some(count) = options.click_count.filter(|_| !double) {
    fields.push(format!("click_count: Some({count})"));
  }
  if !options.modifiers.is_empty() {
    let modifiers: Vec<String> = options
      .modifiers
      .iter()
      .map(|m| format!("ferridriver::options::Modifier::{}", sanitize_identifier(m, "Shift")))
      .collect();
    fields.push(format!("modifiers: vec![{}]", modifiers.join(", ")));
  }
  if let Some((x, y)) = options.position {
    fields.push(format!(
      "position: Some(ferridriver::options::Point {{ x: {x}.0, y: {y}.0 }})"
    ));
  }
  if fields.is_empty() {
    return String::new();
  }
  let kind = if double { "DblClickOptions" } else { "ClickOptions" };
  format!(
    ".options(ferridriver::options::{kind} {{ {}, ..Default::default() }})",
    fields.join(", ")
  )
}

fn rust_typed(value: Option<&str>, secret: Option<&str>) -> String {
  match secret {
    Some(name) => format!("&std::env::var(\"{name}\")?"),
    None => format!("\"{}\"", escape_rust(value.unwrap_or_default())),
  }
}

fn rust_call(page: &str, action: &Action) -> Option<String> {
  let locator = |selector: &str| format!("{page}.locator(\"{}\")", escape_rust(selector));
  let call = match action {
    Action::Navigate { url } => format!("{page}.goto(\"{}\")", escape_rust(url)),
    Action::Click { selector, options, .. } => {
      format!("{}.click(){}", locator(selector), rust_click_options(options, false))
    },
    Action::Dblclick { selector, options, .. } => {
      format!("{}.dblclick(){}", locator(selector), rust_click_options(options, true))
    },
    Action::Hover { selector, .. } => format!("{}.hover()", locator(selector)),
    Action::Fill {
      selector,
      value,
      secret,
      ..
    } => format!(
      "{}.fill({})",
      locator(selector),
      rust_typed(value.as_deref(), secret.as_deref())
    ),
    Action::Press { selector, key, .. } => format!("{}.press(\"{}\")", locator(selector), escape_rust(key)),
    Action::Select { selector, values, .. } => {
      let rendered = match values.as_slice() {
        [single] => format!("\"{}\"", escape_rust(single)),
        many => format!(
          "[{}]",
          many
            .iter()
            .map(|v| format!("\"{}\"", escape_rust(v)))
            .collect::<Vec<_>>()
            .join(", ")
        ),
      };
      format!("{}.select_option({rendered})", locator(selector))
    },
    Action::Check { selector, .. } => format!("{}.check()", locator(selector)),
    Action::Uncheck { selector, .. } => format!("{}.uncheck()", locator(selector)),
    Action::Upload { selector, files, .. } => {
      let rendered = match files.as_slice() {
        [single] => format!("\"{}\"", escape_rust(single)),
        many => format!(
          "vec![{}]",
          many
            .iter()
            .map(|f| format!("std::path::PathBuf::from(\"{}\")", escape_rust(f)))
            .collect::<Vec<_>>()
            .join(", ")
        ),
      };
      format!("{}.set_input_files({rendered})", locator(selector))
    },
    Action::AssertVisible { selector, .. } => format!("expect(&{}).to_be_visible()", locator(selector)),
    Action::AssertText {
      selector,
      text,
      substring,
      ..
    } => {
      let matcher = if *substring { "to_contain_text" } else { "to_have_text" };
      format!("expect(&{}).{matcher}(\"{}\")", locator(selector), escape_rust(text))
    },
    Action::AssertValue {
      selector,
      value,
      secret: None,
      ..
    } if value.as_deref().unwrap_or_default().is_empty() => {
      format!("expect(&{}).to_be_empty()", locator(selector))
    },
    Action::AssertValue {
      selector,
      value,
      secret,
      ..
    } => format!(
      "expect(&{}).to_have_value({})",
      locator(selector),
      rust_typed(value.as_deref(), secret.as_deref())
    ),
    Action::AssertChecked { selector, checked, .. } => {
      let not = if *checked { "" } else { ".not()" };
      format!("expect(&{}){not}.to_be_checked()", locator(selector))
    },
    Action::AssertUrl { url } => format!("expect({page}).to_have_url(\"{}\")", escape_rust(url)),
    Action::AssertTitle { title } => format!("expect({page}).to_have_title(\"{}\")", escape_rust(title)),
    Action::Unknown { .. } => return None,
  };
  Some(call)
}

fn emit_rust(actions: &[RecordedAction], secrets: &[String], name: Option<&str>) -> SessionExport {
  let fn_name = slugify(name, '_', "recorded_journey");
  let mut code = String::new();
  if !secrets.is_empty() {
    let _ = writeln!(code, "// Required environment variables: {}", secrets.join(", "));
  }
  code.push_str("use anyhow::Result;\n");
  code.push_str("use ferridriver::prelude::*;\n\n");
  code.push_str("#[ferridriver::ferritest]\n");
  let _ = writeln!(code, "async fn {fn_name}(page: &Page) -> Result<()> {{");
  for recorded in actions {
    let page = recorded.page.as_str();
    let Some(call) = rust_call(page, &recorded.action) else {
      if let Action::Unknown { kind } = &recorded.action {
        let _ = writeln!(code, "  // Unsupported recorded action: {}", escape_rust(kind));
      }
      continue;
    };
    if let Some(popup) = &recorded.popup {
      let _ = writeln!(code, "  let ({popup}, _) = {page}.expect_popup(|| {call}).await?;");
    } else {
      let _ = writeln!(code, "  {call}.await?;");
    }
  }
  code.push_str("  Ok(())\n");
  code.push_str("}\n");
  SessionExport {
    format: CodegenFormat::Rust.as_str().to_owned(),
    filename: format!("{fn_name}.rs"),
    language: CodegenFormat::Rust.language().to_owned(),
    code,
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GherkinGroup {
  None,
  Given,
  When,
  Then,
}

fn gherkin_step(action: &Action) -> Option<String> {
  let step = match action {
    Action::Navigate { url } => format!("I navigate to \"{}\"", escape_gherkin(url)),
    Action::Click { selector, options, .. } if options.button.as_deref() == Some("right") => {
      format!("I right click \"{}\"", escape_gherkin(selector))
    },
    Action::Click { selector, .. } => format!("I click \"{}\"", escape_gherkin(selector)),
    Action::Dblclick { selector, .. } => format!("I double click \"{}\"", escape_gherkin(selector)),
    Action::Hover { selector, .. } => format!("I hover over \"{}\"", escape_gherkin(selector)),
    Action::Fill {
      selector,
      value,
      secret,
      ..
    } => {
      let text = match secret {
        Some(name) => format!("<{name}>"),
        None => escape_gherkin(value.as_deref().unwrap_or_default()),
      };
      format!("I fill \"{}\" with \"{text}\"", escape_gherkin(selector))
    },
    Action::Press { selector, key, .. } => {
      format!(
        "I press \"{}\" on \"{}\"",
        escape_gherkin(key),
        escape_gherkin(selector)
      )
    },
    Action::Select { selector, values, .. } => {
      format!(
        "I select \"{}\" from \"{}\"",
        escape_gherkin(&values.join(",")),
        escape_gherkin(selector)
      )
    },
    Action::Check { selector, .. } => format!("I check \"{}\"", escape_gherkin(selector)),
    Action::Uncheck { selector, .. } => format!("I uncheck \"{}\"", escape_gherkin(selector)),
    Action::Upload { selector, files, .. } => {
      format!(
        "I attach file \"{}\" to \"{}\"",
        escape_gherkin(&files.join(",")),
        escape_gherkin(selector)
      )
    },
    Action::AssertVisible { selector, .. } => format!("\"{}\" should be visible", escape_gherkin(selector)),
    Action::AssertText {
      selector,
      text,
      substring: true,
      ..
    } => format!(
      "\"{}\" should contain text \"{}\"",
      escape_gherkin(selector),
      escape_gherkin(text)
    ),
    Action::AssertText { selector, text, .. } => format!(
      "\"{}\" should have text \"{}\"",
      escape_gherkin(selector),
      escape_gherkin(text)
    ),
    Action::AssertValue {
      selector,
      value,
      secret: None,
      ..
    } if value.as_deref().unwrap_or_default().is_empty() => {
      format!("\"{}\" should be empty", escape_gherkin(selector))
    },
    Action::AssertValue {
      selector,
      value,
      secret,
      ..
    } => {
      let expected = match secret {
        Some(name) => format!("<{name}>"),
        None => escape_gherkin(value.as_deref().unwrap_or_default()),
      };
      format!("\"{}\" should have value \"{expected}\"", escape_gherkin(selector))
    },
    Action::AssertChecked {
      selector,
      checked: true,
      ..
    } => format!("\"{}\" should be checked", escape_gherkin(selector)),
    Action::AssertChecked { selector, .. } => format!("\"{}\" should not be checked", escape_gherkin(selector)),
    Action::AssertUrl { url } => format!("the URL should be \"{}\"", escape_gherkin(url)),
    Action::AssertTitle { title } => format!("the page title should be \"{}\"", escape_gherkin(title)),
    Action::Unknown { .. } => return None,
  };
  Some(step)
}

fn emit_gherkin(actions: &[RecordedAction], secrets: &[String], name: Option<&str>) -> SessionExport {
  let slug = slugify(name, '-', "recorded-journey");
  let title = name
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .unwrap_or("Recorded journey");
  let mut code = String::new();
  if !secrets.is_empty() {
    let _ = writeln!(code, "# Required environment variables: {}", secrets.join(", "));
  }
  let _ = writeln!(code, "Feature: {title}\n");
  let _ = writeln!(code, "  Scenario: {title}");

  let mut last = GherkinGroup::None;
  let mut current_tab: usize = 0;

  let mut keyword = |group: GherkinGroup| -> &'static str {
    let kw = if last == group {
      "And"
    } else {
      match group {
        GherkinGroup::Given => "Given",
        GherkinGroup::When | GherkinGroup::None => "When",
        GherkinGroup::Then => "Then",
      }
    };
    last = group;
    kw
  };

  for (idx, recorded) in actions.iter().enumerate() {
    let tab = recorded
      .page
      .strip_prefix("page")
      .and_then(|n| if n.is_empty() { Some(0) } else { n.parse().ok() })
      .unwrap_or(0);
    if tab != current_tab {
      let kw = keyword(GherkinGroup::When);
      let _ = writeln!(code, "    {kw} I switch to tab {tab}");
      current_tab = tab;
    }

    let Some(step) = gherkin_step(&recorded.action) else {
      if let Action::Unknown { kind } = &recorded.action {
        let _ = writeln!(code, "    # Unsupported recorded action: {}", escape_gherkin(kind));
      }
      continue;
    };

    let group = if idx == 0 && matches!(recorded.action, Action::Navigate { .. }) {
      GherkinGroup::Given
    } else if recorded.action.is_assertion() {
      GherkinGroup::Then
    } else {
      GherkinGroup::When
    };
    let kw = keyword(group);
    let _ = writeln!(code, "    {kw} {step}");
  }

  SessionExport {
    format: CodegenFormat::Gherkin.as_str().to_owned(),
    filename: format!("{slug}.feature"),
    language: CodegenFormat::Gherkin.language().to_owned(),
    code,
  }
}

/// Converts recorded actions (and kept secret variable names) into the
/// requested target language.
#[must_use]
pub fn emit(
  format: CodegenFormat,
  raw_actions: &Value,
  kept_secrets: &[String],
  name: Option<&str>,
  initial_url: Option<&str>,
) -> SessionExport {
  let actions = parse_actions(raw_actions, initial_url);
  let secrets = collect_secrets(&actions, kept_secrets);
  match format {
    CodegenFormat::Ferridriver => emit_ferridriver(&actions, &secrets, name),
    CodegenFormat::Playwright => emit_playwright(&actions, &secrets, name),
    CodegenFormat::Rust => emit_rust(&actions, &secrets, name),
    CodegenFormat::Gherkin => emit_gherkin(&actions, &secrets, name),
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  fn sample_actions() -> Value {
    json!([
      { "type": "navigate", "url": "https://shop.example.com/login" },
      {
        "type": "fill",
        "selector": "#email",
        "locator": "getByLabel('Email')",
        "value": "alice@example.com"
      },
      {
        "type": "fill",
        "selector": "#password",
        "locator": "getByLabel('Password')",
        "value": null,
        "secret": "LOGIN_PASSWORD"
      },
      {
        "type": "check",
        "selector": "#remember",
        "locator": "getByLabel('Remember me')"
      },
      {
        "type": "click",
        "selector": "internal:role=button[name=\"Sign in\"i]",
        "locator": "getByRole('button', { name: 'Sign in' })"
      },
      {
        "type": "assertText",
        "selector": "#greeting",
        "locator": "locator('#greeting')",
        "text": "Welcome, Alice",
        "substring": true
      },
      {
        "type": "assertUrl",
        "url": "https://shop.example.com/account"
      }
    ])
  }

  #[test]
  fn ferridriver_emitter_generates_clean_default_export_and_env_secrets() {
    let exported = emit(
      CodegenFormat::Ferridriver,
      &sample_actions(),
      &["LOGIN_PASSWORD".to_owned()],
      Some("Sign in flow"),
      None,
    );
    assert_eq!(exported.format, "ferridriver");
    assert_eq!(exported.filename, "sign-in-flow.spec.ts");
    assert_eq!(exported.language, "typescript");
    assert!(
      exported
        .code
        .contains("// Required environment variables: LOGIN_PASSWORD")
    );
    assert!(
      exported
        .code
        .contains("export default async function ({ page, expect }) {")
    );
    assert!(
      exported
        .code
        .contains("await page.goto('https://shop.example.com/login');")
    );
    assert!(
      exported
        .code
        .contains("await page.getByLabel('Email').fill('alice@example.com');")
    );
    assert!(
      exported
        .code
        .contains("await page.getByLabel('Password').fill(process.env.LOGIN_PASSWORD);")
    );
    assert!(exported.code.contains("await page.getByLabel('Remember me').check();"));
    assert!(
      exported
        .code
        .contains("await page.getByRole('button', { name: 'Sign in' }).click();")
    );
    assert!(
      exported
        .code
        .contains("await expect(page.locator('#greeting')).toContainText('Welcome, Alice');")
    );
    assert!(
      exported
        .code
        .contains("await expect(page).toHaveURL('https://shop.example.com/account');")
    );
  }

  #[test]
  fn playwright_emitter_generates_standard_playwright_test() {
    let exported = emit(
      CodegenFormat::Playwright,
      &sample_actions(),
      &["LOGIN_PASSWORD".to_owned()],
      None,
      None,
    );
    assert_eq!(exported.format, "playwright");
    assert_eq!(exported.filename, "recorded-journey.spec.ts");
    assert_eq!(exported.language, "typescript");
    assert!(
      exported
        .code
        .contains("import { test, expect } from '@playwright/test';")
    );
    assert!(exported.code.contains("test('recorded journey', async ({ page }) => {"));
    assert!(
      exported
        .code
        .contains("await page.getByLabel('Password').fill(process.env.LOGIN_PASSWORD);")
    );
    assert!(exported.code.trim_end().ends_with("});"));
  }

  #[test]
  fn rust_emitter_generates_idiomatic_ferritest_function() {
    let exported = emit(
      CodegenFormat::Rust,
      &sample_actions(),
      &["LOGIN_PASSWORD".to_owned()],
      None,
      None,
    );
    assert_eq!(exported.format, "rust");
    assert_eq!(exported.filename, "recorded_journey.rs");
    assert_eq!(exported.language, "rust");
    assert!(exported.code.contains("#[ferridriver::ferritest]"));
    assert!(
      exported
        .code
        .contains("async fn recorded_journey(page: &Page) -> Result<()> {")
    );
    assert!(
      exported
        .code
        .contains("page.goto(\"https://shop.example.com/login\").await?;")
    );
    assert!(
      exported
        .code
        .contains("page.locator(\"#password\").fill(&std::env::var(\"LOGIN_PASSWORD\")?).await?;")
    );
    assert!(
      exported
        .code
        .contains("expect(&page.locator(\"#greeting\")).to_contain_text(\"Welcome, Alice\").await?;")
    );
    assert!(
      exported
        .code
        .contains("expect(page).to_have_url(\"https://shop.example.com/account\").await?;")
    );
    assert!(exported.code.contains("  Ok(())\n}\n"));
  }

  #[test]
  fn gherkin_emitter_generates_ferridriver_bdd_steps() {
    let exported = emit(
      CodegenFormat::Gherkin,
      &sample_actions(),
      &["LOGIN_PASSWORD".to_owned()],
      Some("Checkout login"),
      None,
    );
    assert_eq!(exported.format, "gherkin");
    assert_eq!(exported.filename, "checkout-login.feature");
    assert_eq!(exported.language, "gherkin");
    assert!(exported.code.contains("Feature: Checkout login"));
    assert!(exported.code.contains("  Scenario: Checkout login"));
    assert!(
      exported
        .code
        .contains("    Given I navigate to \"https://shop.example.com/login\"")
    );
    assert!(
      exported
        .code
        .contains("    When I fill \"#email\" with \"alice@example.com\"")
    );
    assert!(
      exported
        .code
        .contains("    And I fill \"#password\" with \"<LOGIN_PASSWORD>\"")
    );
    assert!(exported.code.contains("    And I check \"#remember\""));
    assert!(
      exported
        .code
        .contains("    Then \"#greeting\" should contain text \"Welcome, Alice\"")
    );
    assert!(
      exported
        .code
        .contains("    And the URL should be \"https://shop.example.com/account\"")
    );
  }

  #[test]
  fn handles_popups_click_options_and_initial_url_fallback() {
    let actions = json!([
      {
        "type": "click",
        "selector": "#open",
        "locator": "locator('#open')",
        "options": { "button": "right", "modifiers": ["Shift"] },
        "popup": "page1"
      },
      {
        "type": "assertTitle",
        "page": "page1",
        "title": "Popup \"Window\""
      }
    ]);

    let ts = emit(
      CodegenFormat::Playwright,
      &actions,
      &[],
      None,
      Some("https://start.example.com"),
    );
    assert!(ts.code.contains("await page.goto('https://start.example.com');"));
    assert!(ts.code.contains("const page1Promise = page.waitForEvent('popup');"));
    assert!(
      ts.code
        .contains("await page.locator('#open').click({ button: 'right', modifiers: ['Shift'] });")
    );
    assert!(ts.code.contains("const page1 = await page1Promise;"));
    assert!(ts.code.contains("await expect(page1).toHaveTitle('Popup \"Window\"');"));

    let rs = emit(
      CodegenFormat::Rust,
      &actions,
      &[],
      None,
      Some("https://start.example.com"),
    );
    assert!(
      rs.code
        .contains("let (page1, _) = page.expect_popup(|| page.locator(\"#open\").click().options(")
    );
    assert!(
      rs.code
        .contains("expect(page1).to_have_title(\"Popup \\\"Window\\\"\").await?;")
    );

    let bdd = emit(
      CodegenFormat::Gherkin,
      &actions,
      &[],
      None,
      Some("https://start.example.com"),
    );
    assert!(
      bdd
        .code
        .contains("    Given I navigate to \"https://start.example.com\"")
    );
    assert!(bdd.code.contains("    When I right click \"#open\""));
    assert!(bdd.code.contains("    And I switch to tab 1"));
    assert!(
      bdd
        .code
        .contains("    Then the page title should be \"Popup \\\"Window\\\"\"")
    );
  }

  #[test]
  fn hover_action_exports_across_all_targets() {
    let actions = json!([
      { "type": "navigate", "url": "https://www.box.com/" },
      {
        "type": "hover",
        "selector": "internal:role=button[name=\"Solutions\"i]",
        "locator": "getByRole('button', { name: 'Solutions' })"
      },
      {
        "type": "click",
        "selector": "internal:role=link[name=\"Retail\"i]",
        "locator": "getByRole('link', { name: 'Retail' })"
      }
    ]);
    let fd = emit(CodegenFormat::Ferridriver, &actions, &[], None, None);
    assert!(
      fd.code
        .contains("await page.getByRole('button', { name: 'Solutions' }).hover();")
    );
    let pw = emit(CodegenFormat::Playwright, &actions, &[], None, None);
    assert!(
      pw.code
        .contains("await page.getByRole('button', { name: 'Solutions' }).hover();")
    );
    let rs = emit(CodegenFormat::Rust, &actions, &[], None, None);
    assert!(
      rs.code
        .contains("page.locator(\"internal:role=button[name=\\\"Solutions\\\"i]\").hover().await?;")
    );
    let bdd = emit(CodegenFormat::Gherkin, &actions, &[], None, None);
    assert!(
      bdd
        .code
        .contains("I hover over \"internal:role=button[name=\\\"Solutions\\\"i]\"")
    );
  }
}
