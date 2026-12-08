//! `ferricheck migrate playwright`: scans an existing Playwright suite,
//! generates a drop-in `ferridriver.toml` with `@playwright/test` module
//! aliasing, flags any Playwright-only patterns, and prints a ready-to-commit
//! GitHub Actions or GitLab CI workflow.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde_json::{Value, json};

use crate::output::Output;

const PLAYWRIGHT_CONFIGS: &[&str] = &[
  "playwright.config.ts",
  "playwright.config.mts",
  "playwright.config.js",
  "playwright.config.mjs",
  "playwright.config.cjs",
];

const SKIP_DIRS: &[&str] = &[
  ".git",
  "node_modules",
  "dist",
  "build",
  "target",
  ".next",
  "playwright-report",
  "test-results",
];

const SPEC_SUFFIXES: &[&str] = &[
  ".spec.ts",
  ".spec.tsx",
  ".spec.js",
  ".spec.jsx",
  ".spec.mjs",
  ".spec.cjs",
  ".test.ts",
  ".test.tsx",
  ".test.js",
  ".test.jsx",
  ".test.mjs",
  ".test.cjs",
];

const MAX_SCANNED_FILES: usize = 5_000;

#[derive(Debug, clap::Args)]
pub struct MigrateArgs {
  #[command(subcommand)]
  command: MigrateCommand,
}

#[derive(Debug, clap::Subcommand)]
enum MigrateCommand {
  /// Inspect a Playwright suite, generate `ferridriver.toml`, flag
  /// Playwright-only patterns, and print a CI workflow.
  Playwright(PlaywrightArgs),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum CiTarget {
  #[default]
  Github,
  Gitlab,
}

impl CiTarget {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Github => "github",
      Self::Gitlab => "gitlab",
    }
  }
}

#[derive(Debug, clap::Args)]
pub struct PlaywrightArgs {
  /// Directory containing `playwright.config.{ts,js,mjs,cjs}` and spec files.
  #[arg(long, short = 'C', value_name = "DIR", default_value = ".")]
  dir: PathBuf,
  /// Write the generated `ferridriver.toml` into `--dir`.
  #[arg(long)]
  write: bool,
  /// Overwrite an existing `ferridriver.toml` when combined with `--write`.
  #[arg(long)]
  force: bool,
  /// CI provider workflow YAML to print (`github` or `gitlab`).
  #[arg(long, value_enum, default_value_t = CiTarget::Github)]
  ci: CiTarget,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedPlaywrightConfig {
  pub config_file: Option<String>,
  pub test_dir: Option<String>,
  pub base_url: Option<String>,
  pub timeout_ms: Option<u64>,
  pub retries: Option<u32>,
  pub workers: Option<u16>,
  pub browsers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationWarning {
  pub file: String,
  pub pattern: String,
  pub advice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationReport {
  pub config: ParsedPlaywrightConfig,
  pub spec_files: usize,
  pub playwright_imports: usize,
  pub warnings: Vec<MigrationWarning>,
  pub ferridriver_toml: String,
  pub ci: String,
  pub ci_workflow: String,
}

pub fn run(args: MigrateArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    MigrateCommand::Playwright(pw) => run_playwright(&pw, out),
  }
}

fn run_playwright(args: &PlaywrightArgs, out: Output) -> anyhow::Result<Value> {
  let dir = args
    .dir
    .canonicalize()
    .with_context(|| format!("reading {}", args.dir.display()))?;
  let report = analyze_playwright_dir(&dir, args.ci)?;

  let written = if args.write {
    let dest = dir.join("ferridriver.toml");
    if dest.exists() && !args.force {
      anyhow::bail!("{} already exists; pass --force to overwrite it", dest.display());
    }
    std::fs::write(&dest, &report.ferridriver_toml).with_context(|| format!("writing {}", dest.display()))?;
    Some(dest.display().to_string())
  } else {
    None
  };

  if let Some(config) = &report.config.config_file {
    out.line(format!("found Playwright config: {config}"));
  } else {
    out.line("no playwright.config.{ts,js,mjs,cjs} found; using defaults");
  }
  out.line(format!(
    "scanned {} spec file(s); {} import `@playwright/test`",
    report.spec_files, report.playwright_imports
  ));
  if !report.warnings.is_empty() {
    out.line(format!("flagged {} Playwright-only pattern(s):", report.warnings.len()));
    for warning in &report.warnings {
      out.line(format!(
        "  - {} ({}): {}",
        warning.file, warning.pattern, warning.advice
      ));
    }
  }
  if let Some(path) = &written {
    out.line(format!("wrote {path}"));
  } else {
    out.line("");
    out.line("# ferridriver.toml (pass --write to save)");
    for line in report.ferridriver_toml.lines() {
      out.line(line);
    }
  }
  let workflow_file = match args.ci {
    CiTarget::Github => ".github/workflows/ferricheck.yml",
    CiTarget::Gitlab => ".gitlab-ci.yml",
  };
  out.line("");
  out.line(format!("# CI workflow ({workflow_file})"));
  for line in report.ci_workflow.lines() {
    out.line(line);
  }

  Ok(json!({
    "config": report.config,
    "specFiles": report.spec_files,
    "playwrightImports": report.playwright_imports,
    "warnings": report.warnings,
    "ferridriverToml": report.ferridriver_toml,
    "written": written,
    "ci": report.ci,
    "ciWorkflow": report.ci_workflow,
  }))
}

/// Scans `dir` for Playwright config + spec files and produces a complete
/// migration report, `ferridriver.toml`, and CI workflow YAML.
pub fn analyze_playwright_dir(dir: &Path, ci: CiTarget) -> anyhow::Result<MigrationReport> {
  let mut config = ParsedPlaywrightConfig::default();
  for name in PLAYWRIGHT_CONFIGS {
    let candidate = dir.join(name);
    if candidate.is_file() {
      let text = std::fs::read_to_string(&candidate).with_context(|| format!("reading {}", candidate.display()))?;
      config = parse_playwright_config(name, &text);
      break;
    }
  }

  let mut spec_paths = Vec::new();
  collect_spec_files(dir, dir, &mut spec_paths)?;
  spec_paths.sort();

  let mut playwright_imports = 0usize;
  let mut warnings = Vec::new();

  if let Some(config_name) = &config.config_file
    && let Ok(text) = std::fs::read_to_string(dir.join(config_name))
  {
    detect_playwright_only_patterns(config_name, &text, &mut warnings);
  }

  for path in &spec_paths {
    let Ok(text) = std::fs::read_to_string(path) else {
      continue;
    };
    let rel = path
      .strip_prefix(dir)
      .unwrap_or(path)
      .to_string_lossy()
      .replace('\\', "/");
    if imports_playwright_test(&text) {
      playwright_imports += 1;
    }
    detect_playwright_only_patterns(&rel, &text, &mut warnings);
  }

  let ferridriver_toml = render_ferridriver_toml(&config);
  let ci_workflow = render_ci_workflow(ci, &config.browsers);

  Ok(MigrationReport {
    config,
    spec_files: spec_paths.len(),
    playwright_imports,
    warnings,
    ferridriver_toml,
    ci: ci.as_str().to_owned(),
    ci_workflow,
  })
}

fn collect_spec_files(root: &Path, current: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
  if out.len() >= MAX_SCANNED_FILES {
    return Ok(());
  }
  let Ok(entries) = std::fs::read_dir(current) else {
    return Ok(());
  };
  for entry in entries.flatten() {
    if out.len() >= MAX_SCANNED_FILES {
      break;
    }
    let path = entry.path();
    let name = entry.file_name();
    let Some(name_str) = name.to_str() else {
      continue;
    };
    let Ok(file_type) = entry.file_type() else {
      continue;
    };
    if file_type.is_dir() {
      if SKIP_DIRS.contains(&name_str) || (current == root && name_str.starts_with('.')) {
        continue;
      }
      collect_spec_files(root, &path, out)?;
    } else if file_type.is_file() && SPEC_SUFFIXES.iter().any(|suffix| name_str.ends_with(suffix)) {
      out.push(path);
    }
  }
  Ok(())
}

fn imports_playwright_test(text: &str) -> bool {
  text.contains("'@playwright/test'") || text.contains("\"@playwright/test\"")
}

/// Extracts common Playwright configuration settings from a JS/TS config file.
#[must_use]
pub fn parse_playwright_config(file_name: &str, text: &str) -> ParsedPlaywrightConfig {
  let test_dir = extract_quoted_property(text, "testDir").map(|val| {
    let trimmed = val.trim().trim_start_matches("./").trim_end_matches('/');
    if trimmed.is_empty() {
      ".".to_owned()
    } else {
      trimmed.to_owned()
    }
  });
  let base_url = extract_quoted_property(text, "baseURL");
  let timeout_ms = extract_number_property(text, "timeout");
  let retries = extract_number_property(text, "retries").and_then(|v| u32::try_from(v).ok());
  let workers = extract_number_property(text, "workers").and_then(|v| u16::try_from(v).ok());
  let browsers = extract_browsers(text);
  ParsedPlaywrightConfig {
    config_file: Some(file_name.to_owned()),
    test_dir,
    base_url,
    timeout_ms,
    retries,
    workers,
    browsers,
  }
}

fn extract_quoted_property(text: &str, key: &str) -> Option<String> {
  for line in text.lines() {
    let trimmed = line.trim();
    if trimmed.starts_with("//") || trimmed.starts_with('*') {
      continue;
    }
    let Some(pos) = find_key_colon(trimmed, key) else {
      continue;
    };
    let rest = trimmed[pos..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '\'' && quote != '"' && quote != '`' {
      continue;
    }
    let inner = &rest[quote.len_utf8()..];
    if let Some(end) = inner.find(quote) {
      let value = &inner[..end];
      if !value.contains("${") && !value.is_empty() {
        return Some(value.to_owned());
      }
    }
  }
  None
}

fn extract_number_property(text: &str, key: &str) -> Option<u64> {
  for line in text.lines() {
    let trimmed = line.trim();
    if trimmed.starts_with("//") || trimmed.starts_with('*') {
      continue;
    }
    let Some(pos) = find_key_colon(trimmed, key) else {
      continue;
    };
    let rest = trimmed[pos..].trim_start();
    let digits: String = rest
      .chars()
      .take_while(|c| c.is_ascii_digit() || *c == '_')
      .filter(|c| *c != '_')
      .collect();
    if !digits.is_empty()
      && let Ok(parsed) = digits.parse::<u64>()
    {
      return Some(parsed);
    }
  }
  None
}

/// Finds `key` followed by optional whitespace and `:` (on a word boundary),
/// returning the byte index immediately after `:`.
fn find_key_colon(line: &str, key: &str) -> Option<usize> {
  let mut search_start = 0;
  while let Some(rel) = line[search_start..].find(key) {
    let idx = search_start + rel;
    let before_ok = idx == 0
      || !line[..idx]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let after_key = idx + key.len();
    let rest = &line[after_key..];
    let trimmed = rest.trim_start();
    if before_ok && trimmed.starts_with(':') {
      let colon_offset = rest.len() - trimmed.len() + 1;
      return Some(after_key + colon_offset);
    }
    search_start = after_key;
  }
  None
}

fn extract_browsers(text: &str) -> Vec<String> {
  let mut found = BTreeSet::new();
  let lower = text.to_ascii_lowercase();
  for browser in ["chromium", "firefox", "webkit"] {
    if lower.contains(&format!("'{browser}'"))
      || lower.contains(&format!("\"{browser}\""))
      || lower.contains(&format!("browsername: '{browser}'"))
      || lower.contains(&format!("browsername: \"{browser}\""))
      || (browser == "chromium" && lower.contains("desktop chrome"))
      || (browser == "firefox" && lower.contains("desktop firefox"))
      || (browser == "webkit" && lower.contains("desktop safari"))
    {
      found.insert(browser.to_owned());
    }
  }
  found.into_iter().collect()
}

fn detect_playwright_only_patterns(file: &str, text: &str, warnings: &mut Vec<MigrationWarning>) {
  const PATTERNS: &[(&str, &str)] = &[
    (
      "_electron",
      "Electron automation is Playwright-only; keep Electron specs on Playwright or split web specs.",
    ),
    ("_android", "Android WebView automation is Playwright-only."),
    (
      "playwright-extra",
      "`playwright-extra` plugins are not supported; replace with ferridriver configuration or hooks.",
    ),
    (
      "page.video(",
      "`page.video()` handle API differs; use ferricheck session recordings and traces instead.",
    ),
    (
      "clientCertificates",
      "Configure mTLS certificates via ferricheck environment or tunnel settings.",
    ),
    (
      "toMatchAriaSnapshot(",
      "Verify ARIA snapshot assertions against `@ferridriver/test` expectations.",
    ),
  ];
  for &(pattern, advice) in PATTERNS {
    if text.contains(pattern) {
      warnings.push(MigrationWarning {
        file: file.to_owned(),
        pattern: pattern.to_owned(),
        advice: advice.to_owned(),
      });
    }
  }
}

/// Renders a clean `ferridriver.toml` from parsed Playwright config values.
#[must_use]
pub fn render_ferridriver_toml(config: &ParsedPlaywrightConfig) -> String {
  let mut out = String::from("# Generated by `ferricheck migrate playwright`\n\n[test]\n");
  if let Some(test_dir) = &config.test_dir {
    let _ = writeln!(out, "testDir = {}", toml_quote(test_dir));
  }
  out.push_str("moduleAliases = { \"@playwright/test\" = \"@ferridriver/test\" }\n");
  if let Some(base_url) = &config.base_url {
    let _ = writeln!(out, "baseUrl = {}", toml_quote(base_url));
  }
  if let Some(timeout_ms) = config.timeout_ms {
    let _ = writeln!(out, "timeout = {timeout_ms}");
  }
  if let Some(retries) = config.retries {
    let _ = writeln!(out, "retries = {retries}");
  }
  if let Some(workers) = config.workers {
    let _ = writeln!(out, "workers = {workers}");
  }
  out
}

fn toml_quote(value: &str) -> String {
  let mut out = String::with_capacity(value.len() + 2);
  out.push('"');
  for ch in value.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '"' => out.push_str("\\\""),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      '\u{08}' => out.push_str("\\b"),
      '\u{0c}' => out.push_str("\\f"),
      c if c.is_control() => {
        let _ = write!(out, "\\u{:04X}", u32::from(c));
      },
      c => out.push(c),
    }
  }
  out.push('"');
  out
}

/// Renders a ready-to-commit GitHub Actions or GitLab CI workflow for running
/// the migrated suite with `ferricheck run`.
#[must_use]
pub fn render_ci_workflow(ci: CiTarget, browsers: &[String]) -> String {
  let browser_flag = if browsers.len() > 1 {
    format!(" --browser {}", browsers.join(","))
  } else {
    String::new()
  };
  match ci {
    CiTarget::Github => format!(
      "name: ferricheck E2E\n\
       \n\
       on:\n\
         push:\n\
           branches: [main]\n\
         pull_request:\n\
       \n\
       permissions:\n\
         contents: read\n\
         checks: write\n\
         pull-requests: write\n\
         statuses: write\n\
       \n\
       jobs:\n\
         e2e:\n\
           runs-on: ubuntu-latest\n\
           steps:\n\
             - uses: actions/checkout@v4\n\
             - name: Run ferricheck suite\n\
               env:\n\
                 FERRICHECK_URL: ${{{{ vars.FERRICHECK_URL }}}}\n\
                 FERRICHECK_API_KEY: ${{{{ secrets.FERRICHECK_API_KEY }}}}\n\
                 FERRICHECK_PROJECT: ${{{{ vars.FERRICHECK_PROJECT }}}}\n\
                 GITHUB_TOKEN: ${{{{ secrets.GITHUB_TOKEN }}}}\n\
               run: |\n\
                 ferricheck run --project \"$FERRICHECK_PROJECT\"{browser_flag} --forbid-only --github-check --pr-comment\n"
    ),
    CiTarget::Gitlab => format!(
      "ferricheck-e2e:\n\
         stage: test\n\
         variables:\n\
           FERRICHECK_URL: \"$FERRICHECK_URL\"\n\
           FERRICHECK_PROJECT: \"$FERRICHECK_PROJECT\"\n\
         script:\n\
           - ferricheck run --project \"$FERRICHECK_PROJECT\"{browser_flag} --forbid-only --gitlab-status --mr-comment\n\
         rules:\n\
           - if: '$CI_PIPELINE_SOURCE == \"merge_request_event\"'\n\
           - if: '$CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH'\n"
    ),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_playwright_config_fields_and_browsers() {
    let src = r"
      import { defineConfig, devices } from '@playwright/test';
      export default defineConfig({
        testDir: './e2e',
        timeout: 45_000,
        retries: 2,
        workers: 4,
        use: {
          baseURL: 'https://staging.example.com',
        },
        projects: [
          { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
          { name: 'firefox', use: { ...devices['Desktop Firefox'] } },
        ],
      });
    ";
    let parsed = parse_playwright_config("playwright.config.ts", src);
    assert_eq!(parsed.config_file.as_deref(), Some("playwright.config.ts"));
    assert_eq!(parsed.test_dir.as_deref(), Some("e2e"));
    assert_eq!(parsed.base_url.as_deref(), Some("https://staging.example.com"));
    assert_eq!(parsed.timeout_ms, Some(45_000));
    assert_eq!(parsed.retries, Some(2));
    assert_eq!(parsed.workers, Some(4));
    assert_eq!(parsed.browsers, vec!["chromium", "firefox"]);

    let toml_text = render_ferridriver_toml(&parsed);
    assert!(toml_text.contains("testDir = \"e2e\""));
    assert!(toml_text.contains("moduleAliases = { \"@playwright/test\" = \"@ferridriver/test\" }"));
    assert!(toml_text.contains("baseUrl = \"https://staging.example.com\""));
    assert!(toml_text.contains("timeout = 45000"));
    assert!(toml_text.contains("retries = 2"));
    assert!(toml_text.contains("workers = 4"));
    // Generated TOML must parse cleanly.
    let parsed_toml: toml::Value = toml::from_str(&toml_text).unwrap();
    assert_eq!(
      parsed_toml["test"]["moduleAliases"]["@playwright/test"].as_str(),
      Some("@ferridriver/test")
    );
  }

  #[test]
  fn scans_directory_flags_playwright_only_patterns_and_renders_ci() {
    let dir = std::env::temp_dir().join(format!("ferricheck-migrate-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("e2e")).unwrap();
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::write(
      dir.join("playwright.config.ts"),
      "export default { testDir: './e2e', retries: 1 };\n",
    )
    .unwrap();
    std::fs::write(
      dir.join("e2e/login.spec.ts"),
      "import { test, expect } from '@playwright/test';\ntest('ok', async ({ page }) => { await page.video(); });\n",
    )
    .unwrap();
    // Should be ignored inside node_modules.
    std::fs::write(
      dir.join("node_modules/pkg/ignored.spec.ts"),
      "import { _electron } from '@playwright/test';\n",
    )
    .unwrap();

    let report = analyze_playwright_dir(&dir, CiTarget::Gitlab).unwrap();
    assert_eq!(report.spec_files, 1);
    assert_eq!(report.playwright_imports, 1);
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].file, "e2e/login.spec.ts");
    assert_eq!(report.warnings[0].pattern, "page.video(");
    assert!(report.ci_workflow.contains("--gitlab-status --mr-comment"));

    let gh = render_ci_workflow(CiTarget::Github, &["chromium".into(), "webkit".into()]);
    assert!(gh.contains("--browser chromium,webkit"));
    assert!(gh.contains("--github-check --pr-comment"));

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn write_flag_persists_ferridriver_toml() {
    let dir = std::env::temp_dir().join(format!("ferricheck-migrate-write-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("playwright.config.mjs"),
      "export default { testDir: 'tests' };\n",
    )
    .unwrap();

    let args = PlaywrightArgs {
      dir: dir.clone(),
      write: true,
      force: false,
      ci: CiTarget::Github,
    };
    let value = run_playwright(&args, Output::new(ferricheck_cli_common::output::Format::Json)).unwrap();
    let written = dir.join("ferridriver.toml");
    assert!(written.is_file());
    let contents = std::fs::read_to_string(&written).unwrap();
    assert!(contents.contains("moduleAliases = { \"@playwright/test\" = \"@ferridriver/test\" }"));
    assert!(value["written"].as_str().is_some());

    // Refuses to overwrite existing ferridriver.toml without --force.
    let err = run_playwright(&args, Output::new(ferricheck_cli_common::output::Format::Json)).unwrap_err();
    assert!(err.to_string().contains("--force"), "{err}");

    // Succeeds when --force is passed.
    let forced = PlaywrightArgs {
      dir: dir.clone(),
      write: true,
      force: true,
      ci: CiTarget::Github,
    };
    assert!(run_playwright(&forced, Output::new(ferricheck_cli_common::output::Format::Json)).is_ok());

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn toml_quote_escapes_control_characters_and_produces_valid_toml() {
    let quoted = toml_quote("line1\nline2\r\t\"quoted\"\\path\x07");
    assert_eq!(quoted, "\"line1\\nline2\\r\\t\\\"quoted\\\"\\\\path\\u0007\"");
    let doc: toml::Value = toml::from_str(&format!("v = {quoted}")).unwrap();
    assert_eq!(doc["v"].as_str(), Some("line1\nline2\r\t\"quoted\"\\path\x07"));
  }
}
