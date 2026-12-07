//! Ferridriver config generation: project defaults, browser proxy wiring,
//! context options, TLS (`caCerts`, `clientCertificates`, `ignoreHttpsErrors`),
//! `[webBotAuth]`, and injected trace/HAR fixtures.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use ferricheck_core::bot_auth::{BotAuthSignerConfig, WEB_BOT_AUTH_TAG, decode_seed};
use ferricheck_core::browser::JobFile;
use ferricheck_core::{BrowserConfig, BrowserContext, Network, ScriptStyle, TlsOptions, TraceContext};
use serde_json::json;

use super::RunFacts;
use crate::exec::Context;
use crate::secrets::Secrets;

/// Generated ferridriver config filename written in each job directory.
pub(crate) const FERRIDRIVER_CONFIG: &str = "ferridriver.toml";
/// Ephemeral PEM file written inside the private job secrets directory for custom CA roots.
pub(super) const TLS_CA_BUNDLE: &str = "tls-ca.pem";
/// Ephemeral PEM file written inside the private job secrets directory for mTLS client cert.
pub(super) const TLS_CLIENT_CERT: &str = "tls-client-cert.pem";
/// Ephemeral mode-0600 PEM file written inside the private job secrets directory for mTLS client key.
pub(super) const TLS_CLIENT_KEY: &str = "tls-client-key.pem";
/// Ephemeral mode-0600 PKCS#8 PEM file written inside the private job secrets directory for `[webBotAuth]`.
pub(crate) const WEB_BOT_AUTH_KEY: &str = "web-bot-auth.pem";

/// Returns `true` when `bot_auth.signature_agent` uses `https://` as required
/// by RFC 9421 / `ferridriver-config`'s `[webBotAuth]` validator.
#[must_use]
pub(crate) fn bot_auth_is_https(bot_auth: &BotAuthSignerConfig) -> bool {
  bot_auth.signature_agent.starts_with("https://")
}

/// Builds `(env, secrets)` maps for warm `ferridriver worker` requests:
/// every non-reserved variable goes into `env` so scripts can read
/// `process.env.<NAME>`, and variables marked `secret` are also placed into
/// `secrets` so the worker redacts them from logs and reports.
#[must_use]
pub(crate) fn worker_env_and_secrets(
  secrets: &Secrets,
) -> (
  std::collections::BTreeMap<String, String>,
  std::collections::BTreeMap<String, String>,
) {
  let mut env = std::collections::BTreeMap::new();
  let mut secret_vars = std::collections::BTreeMap::new();
  for var in secrets.vars() {
    if ferricheck_core::protocol::reserved_env_name(&var.name) {
      continue;
    }
    env.insert(var.name.clone(), var.value.clone());
    if var.secret {
      secret_vars.insert(var.name.clone(), var.value.clone());
    }
  }
  (env, secret_vars)
}

/// Creates a private directory for job key/certificate material outside the
/// script-readable job directory, enforcing mode `0700` on Unix.
pub(crate) async fn create_secrets_dir(dir: &Path) -> std::io::Result<()> {
  tokio::fs::create_dir_all(dir).await?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
  }
  Ok(())
}

/// RAII cleanup guard for a job's private key/certificate directory.
pub(crate) struct SecretsDirGuard(PathBuf);

impl SecretsDirGuard {
  #[must_use]
  pub(crate) const fn new(dir: PathBuf) -> Self {
    Self(dir)
  }
}

impl Drop for SecretsDirGuard {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// PKCS#8 v1 DER prefix for a 32-byte Ed25519 private seed (RFC 8410).
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// Materialized mTLS client certificate paths and matching `https://` origins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClientCertLaunch {
  pub(super) origins: Vec<String>,
  pub(super) cert_path: String,
  pub(super) key_path: String,
}

/// Web Bot Auth signer reference paired with its ephemeral mode-0600 key path.
#[derive(Debug, Clone)]
pub(super) struct BotAuthLaunch<'a> {
  pub(super) config: &'a BotAuthSignerConfig,
  pub(super) key_path: String,
}

/// Writes sensitive certificate or private-key material to `path` with
/// owner-only (`0600`) permissions on Unix set on the open file descriptor
/// before any bytes are written. Contents are never logged.
pub(crate) async fn write_secret_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
  use tokio::io::AsyncWriteExt as _;

  let mut opts = tokio::fs::OpenOptions::new();
  opts.write(true).create(true).truncate(true);
  #[cfg(unix)]
  opts.mode(0o600);
  let mut file = opts.open(path).await?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(0o600)).await?;
  }
  file.write_all(content).await?;
  file.flush().await
}

/// Encodes a base64url 32-byte Ed25519 seed as a PKCS#8 PEM private key matching
/// `ferridriver`'s `[webBotAuth]` `privateKeyPath` loader.
pub(crate) fn encode_ed25519_pkcs8_pem(seed_b64: &str) -> Result<String, ferricheck_core::bot_auth::BotAuthError> {
  let seed = decode_seed(seed_b64)?;
  let mut der = [0_u8; 48];
  der[..16].copy_from_slice(&ED25519_PKCS8_V1_PREFIX);
  der[16..].copy_from_slice(&seed);
  let body = base64::engine::general_purpose::STANDARD.encode(der);
  Ok(format!(
    "-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"
  ))
}

/// Serializes the Ed25519 key material for `web-bot-auth.pem` as PKCS#8 PEM
/// when valid, falling back to the raw seed text otherwise.
pub(crate) fn bot_auth_key_material(bot_auth: &BotAuthSignerConfig) -> String {
  encode_ed25519_pkcs8_pem(&bot_auth.private_key_seed_b64).unwrap_or_else(|_| bot_auth.private_key_seed_b64.clone())
}

/// Returns a copy of `secrets` that additionally redacts the job's Web Bot Auth
/// private key (raw seed and PKCS#8 PEM body) without exposing it in child env.
#[must_use]
pub(crate) fn redact_bot_auth(secrets: &Secrets, bot_auth: Option<&BotAuthSignerConfig>) -> Secrets {
  let Some(bot_auth) = bot_auth else {
    return secrets.clone();
  };
  let mut values = Vec::new();
  if !bot_auth.private_key_seed_b64.is_empty() {
    values.push(bot_auth.private_key_seed_b64.clone());
  }
  if let Ok(pem) = encode_ed25519_pkcs8_pem(&bot_auth.private_key_seed_b64) {
    if let Some(body_line) = pem.lines().nth(1)
      && !body_line.is_empty()
    {
      values.push(body_line.to_owned());
    }
    values.push(pem);
  }
  secrets.clone().redacting("WEB_BOT_AUTH_PRIVATE_KEY", values)
}

/// Returns a copy of `secrets` that additionally redacts any rendered TLS
/// client private key material without exposing it in child env.
#[must_use]
pub(crate) fn redact_tls_secrets(secrets: &Secrets, tls: &TlsOptions) -> Secrets {
  let Some(key_template) = &tls.client_key else {
    return secrets.clone();
  };
  let rendered = secrets.render(key_template);
  let trimmed = rendered.trim();
  if trimmed.is_empty() {
    return secrets.clone();
  }
  let mut values = vec![trimmed.to_owned()];
  for line in trimmed.lines() {
    let line = line.trim();
    if line.len() >= 16 && !line.starts_with("-----") {
      values.push(line.to_owned());
    }
  }
  secrets.clone().redacting("TLS_CLIENT_KEY", values)
}

/// Builds the `[webBotAuth]` table matching `ferridriver-config/src/web_bot_auth.rs`.
#[must_use]
pub(crate) fn web_bot_auth_json(bot_auth: &BotAuthSignerConfig, key_path: &str) -> serde_json::Value {
  json!({
    "enabled": true,
    "signatureAgent": bot_auth.signature_agent,
    "keyId": bot_auth.key_id,
    "privateKeyPath": key_path,
    "label": bot_auth.label,
    "tag": WEB_BOT_AUTH_TAG,
    "validitySecs": bot_auth.validity_secs,
    "origins": bot_auth.origins,
  })
}

/// Writes an ephemeral mode-0600 `web-bot-auth.pem` inside `secrets_dir`
/// (outside the script-readable job directory `dir`) and a minimal
/// `ferridriver.toml` carrying `[webBotAuth]` into `dir` for non-test
/// `ferridriver` subcommands (`audit`, `run`).
///
/// Returns `Ok(None)` without writing config when `bot_auth.signature_agent` is
/// not `https://` so non-HTTPS local deployments are never broken by
/// `ferridriver-config` validation.
pub(crate) async fn prepare_bot_auth_config(
  dir: &Path,
  secrets_dir: &Path,
  bot_auth: &BotAuthSignerConfig,
) -> std::io::Result<Option<PathBuf>> {
  if !bot_auth_is_https(bot_auth) {
    tracing::debug!(
      signature_agent = %bot_auth.signature_agent,
      "skipping [webBotAuth] in ferridriver.toml because signatureAgent is not https://"
    );
    return Ok(None);
  }
  create_secrets_dir(secrets_dir).await?;
  let key_path = secrets_dir.join(WEB_BOT_AUTH_KEY);
  let key_material = bot_auth_key_material(bot_auth);
  write_secret_file(&key_path, key_material.as_bytes()).await?;
  let key_path_str = key_path.to_string_lossy().into_owned();
  let mut doc = json!({
    "webBotAuth": web_bot_auth_json(bot_auth, &key_path_str),
  });
  strip_nulls(&mut doc);
  let toml_text =
    toml::to_string_pretty(&doc).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
  let config_path = dir.join(FERRIDRIVER_CONFIG);
  tokio::fs::write(&config_path, toml_text).await?;
  Ok(Some(config_path))
}

/// Resolves the `https://host[:port]` origins to attach a check's mTLS client
/// certificate to. Prefers `config.context.base_url`; falls back to `https://`
/// URLs referenced in `config.script` and exact hostnames in `config.trace_hosts`.
#[must_use]
pub(super) fn client_cert_origins(config: &BrowserConfig, secrets: &Secrets) -> Vec<String> {
  let mut origins = Vec::new();
  if let Some(base_url) = &config.context.base_url
    && let Some(origin) = normalize_https_origin(&secrets.render(base_url))
  {
    origins.push(origin);
    return origins;
  }

  let rendered_script = secrets.render(&config.script);
  let mut rest = rendered_script.as_str();
  while let Some(pos) = rest.find("https://") {
    let candidate = &rest[pos..];
    let end = candidate
      .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | ')' | ']' | '}' | '<' | '>' | ',' | ';'))
      .unwrap_or(candidate.len());
    let raw_url = &candidate[..end];
    if !raw_url.contains("{{")
      && let Some(origin) = normalize_https_origin(raw_url)
      && !origins.contains(&origin)
    {
      origins.push(origin);
    }
    rest = &candidate["https://".len()..];
  }

  if origins.is_empty() {
    for host in &config.trace_hosts {
      if host.starts_with("*.") {
        continue;
      }
      if let Some(origin) = normalize_https_origin(&format!("https://{host}"))
        && !origins.contains(&origin)
      {
        origins.push(origin);
      }
    }
  }
  origins
}

fn normalize_https_origin(raw: &str) -> Option<String> {
  let parsed = url::Url::parse(raw.trim()).ok()?;
  if parsed.scheme() != "https" || parsed.host_str().is_none() {
    return None;
  }
  Some(parsed.origin().ascii_serialization())
}

/// The run's ferridriver config as structured JSON matching `ferridriver-config`
/// camelCase keys. Use [`config_toml`] to render `ferridriver.toml`.
pub(super) fn config_json(
  config: &BrowserConfig,
  timeout: Duration,
  secrets: &Secrets,
  launch: &Launch<'_>,
) -> serde_json::Value {
  let names: Vec<&str> = secrets.vars().iter().map(|var| var.name.as_str()).collect();
  let redacted: Vec<&str> = secrets
    .vars()
    .iter()
    .filter(|var| var.secret)
    .map(|var| var.name.as_str())
    .collect();
  let targets = config.targets();
  let mut browser = json!({ "headless": true });
  let mut context = context_options(&config.context, secrets);
  if launch.storage_state.is_some() {
    context.insert("storageState".to_owned(), json!(format!("./{STORAGE_STATE}")));
  }
  if let Some(proxy) = &launch.proxy {
    context.insert("proxy".to_owned(), proxy.clone());
  }
  if let Some(ca_path) = &launch.tls_ca_path {
    context.insert("caCerts".to_owned(), json!([ca_path]));
  }
  if let Some(client_cert) = &launch.tls_client_cert
    && !client_cert.origins.is_empty()
  {
    let entries: Vec<serde_json::Value> = client_cert
      .origins
      .iter()
      .map(|origin| {
        json!({
          "origin": origin,
          "certPath": client_cert.cert_path,
          "keyPath": client_cert.key_path,
        })
      })
      .collect();
    context.insert("clientCertificates".to_owned(), serde_json::Value::Array(entries));
  }
  let projects: Vec<serde_json::Value> = match targets.as_slice() {
    [only] => {
      browser["browser"] = json!(only.as_str());
      Vec::new()
    },
    // ferridriver reads a project's `browser` block field by field against
    // its defaults, and headless defaults to false: a block naming only the
    // engine runs headed, which a runner without a display cannot start.
    // `use.browserName` alone runs only the first project, so the block
    // says headless itself.
    several => several
      .iter()
      .map(|name| json!({ "name": name.as_str(), "browser": { "browser": name.as_str(), "headless": true } }))
      .collect(),
  };
  if !context.is_empty() {
    browser["use"] = serde_json::Value::Object(context);
  }
  let file = config.style.file_name();
  let timeout_ms = u64::try_from(timeout.as_millis())
    .unwrap_or(i64::MAX.cast_unsigned())
    .min(i64::MAX.cast_unsigned());
  let mut test = json!({
    "outputDir": "out",
    "trace": "on",
    "screenshot": if launch.screenshot { "on" } else { "off" },
    "timeout": timeout_ms,
    "workers": 1,
    "retries": 0,
    "browser": browser,
  });
  match config.style {
    ScriptStyle::Test => test["testMatch"] = json!([file]),
    ScriptStyle::Script => test["scriptMatch"] = json!([file]),
    ScriptStyle::Bdd => test["features"] = json!([file]),
  }
  if !projects.is_empty() {
    test["projects"] = serde_json::Value::Array(projects);
  }
  if launch.video {
    // ferridriver pads frames smaller than the video with grey, so the
    // video takes the page's own size when the check sets one.
    let size = config.context.viewport.map_or((1280, 720), |v| (v.width, v.height));
    test["video"] = json!({ "mode": "on", "width": size.0, "height": size.1 });
  }
  if let Some(visual) = launch.visual {
    let screenshot = screenshot_defaults(&config.visual, visual.template());
    if !screenshot.is_empty() {
      test["expect"] = json!({ "toHaveScreenshot": screenshot });
    }
    if let Some(update) = visual.update {
      test["updateSnapshots"] = json!(update.as_str());
    }
  }
  let needs_extension =
    config.style != ScriptStyle::Bdd || !config.trace_hosts.is_empty() || config.context.har.is_some() || launch.har;
  let mut root = json!({
    "test": test,
    "scripting": {
      "allowEnv": names,
      "permissions": { "read": ["."], "write": ["./out"], "net": true, "sys": false },
    },
    "secrets": { "env": redacted },
  });
  if needs_extension {
    root["extensions"] = json!({ "paths": [format!("./{CONTEXT_EXTENSION}")] });
  }
  if let Some(bot_auth) = &launch.bot_auth {
    root["webBotAuth"] = web_bot_auth_json(bot_auth.config, &bot_auth.key_path);
  }
  root
}

/// Renders the run's `ferridriver.toml` configuration document matching
/// `ferridriver v0.9.0`'s camelCase TOML schema.
pub(super) fn config_toml(
  config: &BrowserConfig,
  timeout: Duration,
  secrets: &Secrets,
  launch: &Launch<'_>,
) -> Result<String, toml::ser::Error> {
  let mut value = config_json(config, timeout, secrets, launch);
  strip_nulls(&mut value);
  toml::to_string_pretty(&value)
}

fn strip_nulls(value: &mut serde_json::Value) {
  match value {
    serde_json::Value::Object(map) => {
      map.retain(|_, v| !v.is_null());
      for v in map.values_mut() {
        strip_nulls(v);
      }
    },
    serde_json::Value::Array(items) => {
      items.retain(|v| !v.is_null());
      for item in items {
        strip_nulls(item);
      }
    },
    _ => {},
  }
}

/// `expect.toHaveScreenshot` for a check: where its baselines are, and the
/// thresholds and masks its form sets for every screenshot.
fn screenshot_defaults(
  options: &ferricheck_core::visual::VisualOptions,
  template: Option<String>,
) -> serde_json::Map<String, serde_json::Value> {
  let mut screenshot = serde_json::Map::new();
  if let Some(template) = template {
    screenshot.insert("pathTemplate".to_owned(), json!(template));
  }
  if let Some(threshold) = options.threshold {
    screenshot.insert("threshold".to_owned(), json!(threshold));
  }
  if let Some(ratio) = options.max_diff_pixel_ratio {
    screenshot.insert("maxDiffPixelRatio".to_owned(), json!(ratio));
  }
  if let Some(pixels) = options.max_diff_pixels {
    screenshot.insert("maxDiffPixels".to_owned(), json!(pixels));
  }
  if !options.mask.is_empty() {
    screenshot.insert("mask".to_owned(), json!(options.mask));
  }
  screenshot
}

/// How the child runs beyond the check's own definition.
#[derive(Debug, Default)]
pub(super) struct Launch<'a> {
  /// How its screenshots are compared, when the job compares any.
  pub(super) visual: Option<&'a crate::exec::visual::Prepared>,
  pub(super) video: bool,
  /// Whether each test's page is photographed as it ends.
  pub(super) screenshot: bool,
  /// Whether each test records a HAR archive.
  pub(super) har: bool,
  /// The extension written beside the script and loaded: the check API,
  /// and the automatic fixtures the run needs.
  pub(super) extension: String,
  /// The project's storage state, written beside the script.
  pub(super) storage_state: Option<&'a JobFile>,
  /// The browser context's `proxy` option: the check's own, the job's
  /// egress proxy, or the runner's from its environment.
  pub(super) proxy: Option<serde_json::Value>,
  /// Absolute path to the ephemeral CA bundle file inside the private secrets dir.
  pub(super) tls_ca_path: Option<String>,
  /// Ephemeral mTLS client cert/key paths (in the private secrets dir) and their target `https://` origins.
  pub(super) tls_client_cert: Option<ClientCertLaunch>,
  /// Job-scoped RFC 9421 Web Bot Auth signer written to `[webBotAuth]`.
  pub(super) bot_auth: Option<BotAuthLaunch<'a>>,
}

/// The browser context's proxy for a job without one of its own.
pub(crate) fn browser_proxy(ctx: &Context) -> Option<serde_json::Value> {
  match &ctx.egress {
    Some(egress) => Some(egress.context_proxy()),
    None => proxy_from_env(),
  }
}

/// The check's own proxy, its `{{NAME}}` placeholders filled in.
pub(super) fn check_proxy(proxy: &ferricheck_core::browser::Proxy, secrets: &Secrets) -> serde_json::Value {
  let mut value = json!({ "server": secrets.render(&proxy.server) });
  for (key, field) in [
    ("bypass", &proxy.bypass),
    ("username", &proxy.username),
    ("password", &proxy.password),
  ] {
    if let Some(text) = field {
      value[key] = json!(secrets.render(text));
    }
  }
  value
}

pub(super) const CONTEXT_EXTENSION: &str = "ferricheck-context.ts";
/// The project files a check names, as the job writes them beside its
/// script.
pub(super) const STORAGE_STATE: &str = "storage-state.json";
pub(super) const REPLAY: &str = "replay.har";
/// Where each test records its HAR archive, in its own output directory.
pub(super) const RECORDED_HAR: &str = "network.har";

/// The runner's proxy for the browser's traffic: `HTTPS_PROXY` (or
/// `HTTP_PROXY`), bypassing `NO_PROXY`, as its own requests do.
fn proxy_from_env() -> Option<serde_json::Value> {
  let var = |names: &[&str]| {
    names
      .iter()
      .find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()))
  };
  let server = var(&["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"])?;
  let mut proxy = json!({ "server": server });
  if let Some(bypass) = var(&["NO_PROXY", "no_proxy"]) {
    proxy["bypass"] = json!(bypass);
  }
  Some(proxy)
}

/// The ferridriver extension every browser check loads: the `check` API
/// over what `run` says of the run, and automatic fixtures, so the script
/// needs no change: the run's trace context on requests for the check's
/// trace hosts (third-party requests are left alone), and the HAR archives
/// a check replays and records.
pub(super) fn context_extension(
  run: &RunFacts,
  trace: Option<(&TraceContext, &[String])>,
  replay: Option<&ferricheck_core::browser::HarReplay>,
  record: bool,
) -> String {
  let facts = json!({ "checkId": run.check_id, "attempt": run.attempt, "trial": run.trial });
  let mut extension = format!(
    "const ferricheckRun = {facts};\n{}",
    ferricheck_core::check_api::RUNTIME
  );
  let mut fixtures = Vec::new();
  if let Some((trace, hosts)) = trace {
    fixtures.push(trace_fixture(trace, hosts));
  }
  if replay.is_some() || record {
    fixtures.push(har_fixture(replay, record));
  }
  if !fixtures.is_empty() {
    let _ = write!(extension, "defineFixtures({{\n{}}});\n", fixtures.concat());
  }
  extension
}

fn trace_fixture(trace: &TraceContext, hosts: &[String]) -> String {
  let mut headers = json!({ "traceparent": trace.traceparent() });
  if let Some(state) = &trace.state {
    headers["tracestate"] = json!(state);
  }
  let patterns: Vec<String> = hosts.iter().map(|host| host_pattern(host)).collect();
  format!(
    r"  ferricheckTrace: [
    async ({{ context }}, use) => {{
      const headers = {headers};
      const hosts = {patterns}.map((source) => new RegExp(source));
      await context.route(
        (url) => hosts.some((host) => host.test(url.toString())),
        (route) => route.continue({{ headers: {{ ...route.request().headers(), ...headers }} }}),
      );
      await use(undefined);
    }},
    {{ auto: true }},
  ],
",
    patterns = serde_json::to_string(&patterns).unwrap_or_else(|_| "[]".to_owned()),
  )
}

/// Records each test's traffic into its own output directory and answers
/// from the project's archive. Routes added later are tried first, so the
/// archive answers before the recorder sees a request.
fn har_fixture(replay: Option<&ferricheck_core::browser::HarReplay>, record: bool) -> String {
  let mut body = String::new();
  if record {
    let _ = writeln!(
      body,
      "      await context.routeFromHAR(testInfo.outputPath('{RECORDED_HAR}'), {{ update: true, updateContent: 'embed' }});"
    );
  }
  if let Some(replay) = replay {
    let mut options = json!({ "notFound": replay.not_found.as_str() });
    if let Some(url) = &replay.url {
      options["url"] = json!(url);
    }
    let _ = writeln!(body, "      await context.routeFromHAR('./{REPLAY}', {options});");
  }
  format!(
    r"  ferricheckHar: [
    async ({{ context, testInfo }}, use) => {{
{body}      await use(undefined);
    }},
    {{ auto: true }},
  ],
"
  )
}

/// The start of a URL on `host`, at any port; `*.example.com` matches its
/// subdomains and not the bare domain.
pub(super) fn host_pattern(host: &str) -> String {
  let (subdomains, name) = match host.strip_prefix("*.") {
    Some(name) => ("([a-z0-9-]+\\.)+", name),
    None => ("", host),
  };
  format!("^https?://{subdomains}{}(:\\d+)?(/|$)", name.replace('.', "\\."))
}

/// Playwright's `use` options for the check's browser context, with
/// `{{NAME}}` placeholders filled from the job's secrets.
fn context_options(context: &BrowserContext, secrets: &Secrets) -> serde_json::Map<String, serde_json::Value> {
  let mut options = serde_json::Map::new();
  let mut set = |key: &str, value: serde_json::Value| {
    options.insert(key.to_owned(), value);
  };
  if let Some(device) = &context.device {
    set("device", json!(device));
  }
  if let Some(viewport) = context.viewport {
    set(
      "viewport",
      json!({ "width": viewport.width, "height": viewport.height }),
    );
  }
  if let Some(locale) = &context.locale {
    set("locale", json!(locale));
  }
  if let Some(zone) = &context.timezone {
    set("timezoneId", json!(zone));
  }
  let mut permissions: Vec<&str> = context.permissions.iter().map(|p| p.as_str()).collect();
  if let Some(geo) = context.geolocation {
    let mut position = json!({ "latitude": geo.latitude, "longitude": geo.longitude });
    if let Some(accuracy) = geo.accuracy {
      position["accuracy"] = json!(accuracy);
    }
    set("geolocation", position);
    if !permissions.contains(&"geolocation") {
      permissions.push("geolocation");
    }
  }
  if !permissions.is_empty() {
    set("permissions", json!(permissions));
  }
  if let Some(motion) = context.reduced_motion {
    set("reducedMotion", json!(motion.as_str()));
  }
  if context.offline {
    set("offline", json!(true));
  }
  if let Some(agent) = &context.user_agent {
    set("userAgent", json!(secrets.render(agent)));
  }
  if let Some(scheme) = context.color_scheme {
    set("colorScheme", json!(scheme.as_str()));
  }
  if let Some(base) = &context.base_url {
    set("baseURL", json!(secrets.render(base)));
  }
  if !context.extra_headers.is_empty() {
    let headers: serde_json::Map<String, serde_json::Value> = context
      .extra_headers
      .iter()
      .map(|header| (header.name.trim().to_owned(), json!(secrets.render(&header.value))))
      .collect();
    set("extraHttpHeaders", serde_json::Value::Object(headers));
  }
  if let Some(credentials) = &context.http_credentials {
    set(
      "httpCredentials",
      json!({
        "username": secrets.render(&credentials.username),
        "password": secrets.render(&credentials.password),
      }),
    );
  }
  if context.ignore_https_errors {
    set("ignoreHttpsErrors", json!(true));
  }
  if let Some(network) = context.network {
    set("networkConditions", network_conditions(network));
  }
  if let Some(rate) = context.cpu_slowdown {
    set("cpuThrottling", json!(rate));
  }
  options
}

/// ferridriver's `networkConditions`: a preset by name, or latency and
/// bytes per second.
fn network_conditions(network: Network) -> serde_json::Value {
  if let Some(preset) = network.preset {
    return json!(preset.as_str());
  }
  let bytes_per_second = |kbps: Option<u32>| kbps.map(|kbps| u64::from(kbps) * 1000 / 8);
  json!({
    "latency": network.latency_ms.unwrap_or(0),
    "downloadThroughput": bytes_per_second(network.download_kbps),
    "uploadThroughput": bytes_per_second(network.upload_kbps),
  })
}

#[cfg(test)]
mod tests {
  use ferricheck_core::bot_auth::BotAuthSignerConfig;

  use super::*;

  #[test]
  fn generated_toml_includes_tls_ca_certs_client_certificates_and_ignore_https_errors() {
    let secrets = Secrets::default();
    let config: BrowserConfig = serde_json::from_value(json!({
      "script": "test('mtls', async ({ page }) => { await page.goto('/health'); });",
      "context": {
        "baseUrl": "https://mtls.internal:8443/api",
        "ignoreHttpsErrors": true,
        "network": { "latencyMs": 100, "downloadKbps": 800 },
      },
    }))
    .unwrap();
    let launch = Launch {
      tls_ca_path: Some(format!("./{TLS_CA_BUNDLE}")),
      tls_client_cert: Some(ClientCertLaunch {
        origins: client_cert_origins(&config, &secrets),
        cert_path: format!("./{TLS_CLIENT_CERT}"),
        key_path: format!("./{TLS_CLIENT_KEY}"),
      }),
      ..Launch::default()
    };

    let rendered = config_toml(&config, Duration::from_secs(30), &secrets, &launch).unwrap();
    let parsed: toml::Value = toml::from_str(&rendered).expect("valid ferridriver.toml");

    let use_opts = &parsed["test"]["browser"]["use"];
    assert_eq!(use_opts["ignoreHttpsErrors"].as_bool(), Some(true));
    assert_eq!(
      use_opts["caCerts"].as_array().unwrap(),
      &vec![toml::Value::String("./tls-ca.pem".into())]
    );
    let certs = use_opts["clientCertificates"].as_array().unwrap();
    assert_eq!(certs.len(), 1);
    assert_eq!(certs[0]["origin"].as_str(), Some("https://mtls.internal:8443"));
    assert_eq!(certs[0]["certPath"].as_str(), Some("./tls-client-cert.pem"));
    assert_eq!(certs[0]["keyPath"].as_str(), Some("./tls-client-key.pem"));
    // Null fields from custom networkConditions must be stripped cleanly for TOML.
    assert_eq!(use_opts["networkConditions"]["latency"].as_integer(), Some(100));
    assert_eq!(
      use_opts["networkConditions"]["downloadThroughput"].as_integer(),
      Some(100_000)
    );
    assert!(use_opts["networkConditions"].get("uploadThroughput").is_none());
  }

  #[test]
  fn generated_toml_includes_web_bot_auth_and_redacts_private_key() {
    let (bot_auth, _jwk) = BotAuthSignerConfig::generate(
      "https://agent.example.com/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".into(), "https://*.example.com".into()],
    );
    let secrets = redact_bot_auth(&Secrets::default(), Some(&bot_auth));
    let config: BrowserConfig = serde_json::from_value(json!({
      "script": "test('bot', async () => {});",
    }))
    .unwrap();
    let launch = Launch {
      bot_auth: Some(BotAuthLaunch {
        config: &bot_auth,
        key_path: format!("./{WEB_BOT_AUTH_KEY}"),
      }),
      ..Launch::default()
    };

    let rendered = config_toml(&config, Duration::from_secs(30), &secrets, &launch).unwrap();
    assert!(
      !rendered.contains(&bot_auth.private_key_seed_b64),
      "private key seed must never appear inline in ferridriver.toml"
    );
    let parsed: toml::Value = toml::from_str(&rendered).expect("valid ferridriver.toml");
    let section = &parsed["webBotAuth"];
    assert_eq!(section["enabled"].as_bool(), Some(true));
    assert_eq!(
      section["signatureAgent"].as_str(),
      Some("https://agent.example.com/.well-known/http-message-signatures-directory")
    );
    assert_eq!(section["keyId"].as_str(), Some(bot_auth.key_id.as_str()));
    assert_eq!(section["privateKeyPath"].as_str(), Some("./web-bot-auth.pem"));
    assert_eq!(section["label"].as_str(), Some("sig1"));
    assert_eq!(section["tag"].as_str(), Some("web-bot-auth"));
    assert_eq!(section["validitySecs"].as_integer(), Some(300));
    assert_eq!(
      section["origins"].as_array().unwrap(),
      &vec![
        toml::Value::String("https://app.example.com".into()),
        toml::Value::String("https://*.example.com".into()),
      ]
    );

    // Both raw seed and PKCS#8 PEM body must be scrubbed by Secrets.
    let pem = encode_ed25519_pkcs8_pem(&bot_auth.private_key_seed_b64).unwrap();
    assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));
    let body_line = pem.lines().nth(1).unwrap();
    let redacted_seed = secrets.redact(&format!("leaked={}", bot_auth.private_key_seed_b64));
    assert!(
      !redacted_seed.contains(&bot_auth.private_key_seed_b64),
      "{redacted_seed}"
    );
    assert!(redacted_seed.contains("<secret>WEB_BOT_AUTH_PRIVATE_KEY</secret>"));
    let redacted_pem = secrets.redact(&format!("pem={body_line}"));
    assert!(!redacted_pem.contains(body_line), "{redacted_pem}");
  }

  #[test]
  fn client_cert_origins_extracts_from_script_when_base_url_is_absent() {
    let secrets = Secrets::default();
    let config: BrowserConfig = serde_json::from_value(json!({
      "script": "await page.goto('https://a.internal:8443/login'); await page.goto('https://a.internal:8443/home'); await page.goto('https://b.internal/');",
    }))
    .unwrap();
    assert_eq!(
      client_cert_origins(&config, &secrets),
      vec!["https://a.internal:8443".to_owned(), "https://b.internal".to_owned()]
    );
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn write_secret_file_enforces_mode_0600() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("ferricheck-secret-mode-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("key.pem");
    write_secret_file(
      &path,
      b"-----BEGIN PRIVATE KEY-----\nsecret\n-----END PRIVATE KEY-----\n",
    )
    .await
    .unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[tokio::test]
  async fn prepare_bot_auth_config_skips_non_https_and_isolates_key_outside_job_dir() {
    let base = std::env::temp_dir().join(format!("ferricheck-bot-auth-cfg-{}", uuid::Uuid::now_v7()));
    let job_dir = base.join("job");
    let secrets_dir = base.join("secrets");
    std::fs::create_dir_all(&job_dir).unwrap();

    // Non-HTTPS signature_agent must be safely skipped without creating files.
    let (plain_bot_auth, _) = BotAuthSignerConfig::generate(
      "http://localhost:3000/orgs/acme/projects/web/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".into()],
    );
    assert_eq!(
      prepare_bot_auth_config(&job_dir, &secrets_dir, &plain_bot_auth)
        .await
        .unwrap(),
      None
    );
    assert!(!job_dir.join(FERRIDRIVER_CONFIG).exists());
    assert!(!secrets_dir.exists());

    // HTTPS signature_agent writes the key OUTSIDE job_dir with mode 0600.
    let (tls_bot_auth, _) = BotAuthSignerConfig::generate(
      "https://ferricheck.example.com/orgs/acme/projects/web/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".into()],
    );
    let cfg_path = prepare_bot_auth_config(&job_dir, &secrets_dir, &tls_bot_auth)
      .await
      .unwrap()
      .expect("https bot auth writes config");
    assert_eq!(cfg_path, job_dir.join(FERRIDRIVER_CONFIG));
    assert!(!job_dir.join(WEB_BOT_AUTH_KEY).exists());
    let key_path = secrets_dir.join(WEB_BOT_AUTH_KEY);
    assert!(key_path.exists());
    assert!(!key_path.starts_with(&job_dir));

    let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(
      parsed["webBotAuth"]["privateKeyPath"].as_str(),
      Some(key_path.to_string_lossy().as_ref())
    );

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let key_mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
      let dir_mode = std::fs::metadata(&secrets_dir).unwrap().permissions().mode() & 0o777;
      assert_eq!(key_mode, 0o600);
      assert_eq!(dir_mode, 0o700);
    }

    let _ = std::fs::remove_dir_all(&base);
  }

  #[test]
  fn worker_env_and_secrets_includes_secret_vars_in_both_maps_and_drops_reserved() {
    use ferricheck_core::protocol::EnvVar;

    let secrets = Secrets::new(vec![
      EnvVar {
        name: "PUBLIC_URL".into(),
        value: "https://example.com".into(),
        secret: false,
      },
      EnvVar {
        name: "API_TOKEN".into(),
        value: "tok-super-secret".into(),
        secret: true,
      },
      EnvVar {
        name: "LD_PRELOAD".into(),
        value: "/evil.so".into(),
        secret: true,
      },
    ]);
    let (env, secret_vars) = worker_env_and_secrets(&secrets);
    assert_eq!(env.get("PUBLIC_URL").map(String::as_str), Some("https://example.com"));
    assert_eq!(env.get("API_TOKEN").map(String::as_str), Some("tok-super-secret"));
    assert!(!env.contains_key("LD_PRELOAD"));

    assert!(!secret_vars.contains_key("PUBLIC_URL"));
    assert_eq!(
      secret_vars.get("API_TOKEN").map(String::as_str),
      Some("tok-super-secret")
    );
    assert!(!secret_vars.contains_key("LD_PRELOAD"));
  }
}
