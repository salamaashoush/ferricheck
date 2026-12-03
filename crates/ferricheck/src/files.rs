//! The files a suite run ships, chosen so a worker with nothing but them
//! runs the suite as the developer's machine does:
//!
//! - every file under the suite's directory that git would track (tracked,
//!   or untracked and not ignored), or outside a repository every file but
//!   dot-directories, `node_modules`, `.env` files and test output;
//! - every file the suite's sources import by a relative path, wherever it
//!   is in the repository, and what those import in turn;
//! - for each package they import by name, its directory in the nearest
//!   `node_modules`, and the packages it depends on, transitively;
//! - the `tsconfig.json` chain its `extends` names.
//!
//! Paths are relative to the repository's root (the suite's directory
//! outside one), so a monorepo's shared files and hoisted `node_modules`
//! come along. Packages ferridriver serves itself (`@ferridriver/test`,
//! `@playwright/test`, `playwright/test`, `playwright-core`, `playwright-bdd`,
//! `@cucumber/cucumber`, `cucumber`) and Node's built-in modules
//! are never shipped.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use ferricheck_core::suite::{MAX_BLOB, MAX_MANIFEST_FILES, Manifest, ManifestFile, sha256_hex};

const SOURCE_EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
/// Tried in this order when an import names a path without an extension.
const RESOLVE_EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "json"];
/// Served by ferridriver itself, never bundled from `node_modules`.
const NATIVE: &[&str] = &[
  "@ferridriver/test",
  "@playwright/test",
  "playwright",
  "playwright/test",
  "playwright-core",
  "playwright-bdd",
  "ferridriver",
  "@cucumber/cucumber",
  "cucumber",
];
const NODE_BUILTINS: &[&str] = &[
  "assert",
  "buffer",
  "child_process",
  "crypto",
  "diagnostics_channel",
  "dns",
  "events",
  "fs",
  "http",
  "https",
  "net",
  "os",
  "path",
  "perf_hooks",
  "process",
  "readline",
  "stream",
  "string_decoder",
  "timers",
  "tty",
  "url",
  "util",
  "vm",
  "worker_threads",
  "zlib",
];
/// Directories outside a repository that never hold suite sources.
const SKIPPED_DIRS: &[&str] = &["node_modules", "test-results", "playwright-report", "blob-report"];
/// The largest source file read for imports.
const MAX_SCANNED: u64 = 4 * 1024 * 1024;

/// The modules `text` imports: the string after `from`, `import`,
/// `import(` or `require(`. Strings that merely look like imports cost a
/// lookup that finds nothing.
fn specifiers(text: &str) -> Vec<String> {
  let mut found = Vec::new();
  for keyword in ["from", "import", "require"] {
    for (at, _) in text.match_indices(keyword) {
      let before = text[..at].chars().next_back();
      if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.')) {
        continue;
      }
      let rest = text[at + keyword.len()..].trim_start();
      let rest = rest.strip_prefix('(').map_or(rest, str::trim_start);
      if let Some(string) = quoted(rest) {
        found.push(string.to_owned());
      }
    }
  }
  found
}

/// The string `text` starts with, quoted with `"` or `'` on one line.
fn quoted(text: &str) -> Option<&str> {
  let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
  let body = &text[1..];
  let end = body.find(quote)?;
  Some(&body[..end]).filter(|s| !s.is_empty() && !s.contains('\n'))
}

/// What a tsconfig's `extends` names: one path or an array of them.
fn extends(text: &str) -> Vec<String> {
  let Some(at) = text.find("\"extends\"") else {
    return Vec::new();
  };
  let rest = text[at + 9..].trim_start();
  let Some(rest) = rest.strip_prefix(':').map(str::trim_start) else {
    return Vec::new();
  };
  if let Some(list) = rest.strip_prefix('[') {
    let list = list.split(']').next().unwrap_or_default();
    return list
      .split(',')
      .filter_map(|item| quoted(item.trim()))
      .map(str::to_owned)
      .collect();
  }
  quoted(rest).map_or_default(|path| vec![path.to_owned()])
}

/// A suite's files, ready to ship.
#[derive(Debug)]
pub struct Tree {
  /// The suite's directory relative to the root; empty when it is the root.
  pub workdir: String,
  pub manifest: Manifest,
  /// Where each blob's bytes are on this machine.
  pub sources: BTreeMap<String, PathBuf>,
}

/// The repository holding `dir`, if git knows one.
fn git_root(dir: &Path) -> Option<PathBuf> {
  let output = std::process::Command::new("git")
    .arg("-C")
    .arg(dir)
    .args(["rev-parse", "--show-toplevel"])
    .output()
    .ok()
    .filter(|output| output.status.success())?;
  let root = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
  root.canonicalize().ok()
}

/// The files under `dir` git would track.
fn tracked(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
  let output = std::process::Command::new("git")
    .arg("-C")
    .arg(dir)
    .args([
      "ls-files",
      "-z",
      "--cached",
      "--others",
      "--exclude-standard",
      "--",
      ".",
    ])
    .output()
    .context("running git ls-files")?;
  if !output.status.success() {
    bail!(
      "git ls-files failed: {}",
      String::from_utf8_lossy(&output.stderr).trim()
    );
  }
  Ok(
    output
      .stdout
      .split(|byte| *byte == 0)
      .filter(|path| !path.is_empty())
      .map(|path| dir.join(String::from_utf8_lossy(path).as_ref()))
      .filter(|path| path.is_file())
      .collect(),
  )
}

/// Every file under `dir` but dot-directories, dependency and output
/// directories, and `.env` files.
fn walked(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
  let mut files = Vec::new();
  let mut queue = VecDeque::from([dir.to_path_buf()]);
  while let Some(next) = queue.pop_front() {
    for entry in std::fs::read_dir(&next).with_context(|| format!("reading {}", next.display()))? {
      let entry = entry?;
      let name = entry.file_name().to_string_lossy().into_owned();
      let kind = entry.file_type()?;
      if kind.is_dir() {
        if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
          queue.push_back(entry.path());
        }
      } else if kind.is_file() && !name.starts_with(".env") {
        files.push(entry.path());
      }
    }
  }
  Ok(files)
}

fn in_node_modules(path: &Path) -> bool {
  path.components().any(|part| part.as_os_str() == "node_modules")
}

fn is_source(path: &Path) -> bool {
  path
    .extension()
    .and_then(|e| e.to_str())
    .is_some_and(|e| SOURCE_EXTENSIONS.contains(&e))
}

/// `@scope/name` or `name`, from a bare import specifier.
fn package_name(specifier: &str) -> Option<&str> {
  let mut parts = specifier.splitn(3, '/');
  let first = parts.next()?;
  if first.starts_with('@') {
    let second = parts.next()?;
    Some(&specifier[..first.len() + 1 + second.len()])
  } else {
    Some(first)
  }
}

fn shipped_package(name: &str) -> bool {
  !NATIVE.contains(&name)
    && !NODE_BUILTINS.contains(&name)
    && !name.starts_with("node:")
    && !name.starts_with("@ferridriver/")
}

/// The file a relative import names, trying extensions and `index` files.
fn resolve_relative(from: &Path, specifier: &str) -> Option<PathBuf> {
  let base = from.parent()?.join(specifier);
  if base.is_file() {
    return Some(base);
  }
  // `./util.js` written for a `./util.ts` source, as TypeScript allows.
  if let Some(stem) = base.file_stem().filter(|_| base.extension().is_some()) {
    let parent = base.parent()?;
    for extension in RESOLVE_EXTENSIONS {
      let candidate = parent.join(format!("{}.{extension}", stem.to_string_lossy()));
      if candidate.is_file() {
        return Some(candidate);
      }
    }
  }
  for extension in RESOLVE_EXTENSIONS {
    let candidate = PathBuf::from(format!("{}.{extension}", base.display()));
    if candidate.is_file() {
      return Some(candidate);
    }
  }
  RESOLVE_EXTENSIONS
    .iter()
    .map(|extension| base.join(format!("index.{extension}")))
    .find(|candidate| candidate.is_file())
}

/// `name`'s directory in the nearest `node_modules` from `from` up to
/// `root`.
fn resolve_package(from: &Path, root: &Path, name: &str) -> Option<PathBuf> {
  let mut dir = if from.is_dir() { from } else { from.parent()? };
  loop {
    let candidate = dir.join("node_modules").join(name);
    if candidate.join("package.json").is_file() {
      return candidate.canonicalize().ok();
    }
    if dir == root {
      return None;
    }
    dir = dir.parent()?;
  }
}

/// Every file under a package's directory, its own `node_modules` included.
fn package_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
  let mut files = Vec::new();
  let mut queue = VecDeque::from([dir.to_path_buf()]);
  while let Some(next) = queue.pop_front() {
    for entry in std::fs::read_dir(&next)? {
      let entry = entry?;
      let kind = entry.file_type()?;
      if kind.is_dir() {
        queue.push_back(entry.path());
      } else if kind.is_file() || (kind.is_symlink() && entry.path().is_file()) {
        files.push(entry.path());
      }
    }
  }
  Ok(files)
}

fn dependencies(package: &Path) -> Vec<String> {
  let Ok(text) = std::fs::read_to_string(package.join("package.json")) else {
    return Vec::new();
  };
  let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
    return Vec::new();
  };
  ["dependencies", "optionalDependencies", "peerDependencies"]
    .iter()
    .filter_map(|field| json[field].as_object())
    .flat_map(|deps| deps.keys().cloned())
    .collect()
}

struct Collector {
  root: PathBuf,
  files: BTreeSet<PathBuf>,
  packages: BTreeSet<PathBuf>,
  scan: VecDeque<PathBuf>,
  skipped: BTreeSet<String>,
}

impl Collector {
  fn add(&mut self, path: PathBuf) {
    if path.starts_with(&self.root) && self.files.insert(path.clone()) && is_source(&path) && !in_node_modules(&path) {
      self.scan.push_back(path);
    }
  }

  fn add_package(&mut self, from: &Path, name: &str) -> anyhow::Result<()> {
    let Some(dir) = resolve_package(from, &self.root, name) else {
      self.skipped.insert(name.to_owned());
      return Ok(());
    };
    if !dir.starts_with(&self.root) || !self.packages.insert(dir.clone()) {
      return Ok(());
    }
    for file in package_files(&dir)? {
      self.files.insert(file);
    }
    for dependency in dependencies(&dir) {
      if shipped_package(&dependency) {
        self.add_package(&dir, &dependency)?;
      }
    }
    Ok(())
  }

  fn scan_imports(&mut self) -> anyhow::Result<()> {
    while let Some(file) = self.scan.pop_front() {
      if std::fs::metadata(&file).map_or(0, |meta| meta.len()) > MAX_SCANNED {
        continue;
      }
      let Ok(text) = std::fs::read_to_string(&file) else {
        continue;
      };
      for specifier in specifiers(&text) {
        if specifier.starts_with('.') {
          if let Some(target) = resolve_relative(&file, &specifier).and_then(|path| path.canonicalize().ok()) {
            self.add(target);
          }
        } else if let Some(name) = package_name(&specifier).filter(|name| shipped_package(name)) {
          let name = name.to_owned();
          self.add_package(&file, &name)?;
        }
      }
    }
    Ok(())
  }

  /// The `tsconfig.json` in `dir` and every config its `extends` names.
  fn tsconfig_chain(&mut self, dir: &Path) -> anyhow::Result<()> {
    let mut next = Some(dir.join("tsconfig.json")).filter(|path| path.is_file());
    let mut seen = BTreeSet::new();
    while let Some(config) = next.take() {
      if !seen.insert(config.clone()) {
        break;
      }
      self.add(config.clone());
      let text = std::fs::read_to_string(&config).unwrap_or_default();
      for target in extends(&text) {
        if target.starts_with('.') {
          let path = config.parent().map(|parent| parent.join(&target));
          let path = path
            .filter(|path| path.is_file())
            .or_else(|| config.parent().map(|parent| parent.join(format!("{target}.json"))));
          if let Some(path) = path.and_then(|path| path.canonicalize().ok()) {
            next = Some(path);
          }
        } else if let Some(name) = package_name(&target) {
          let name = name.to_owned();
          self.add_package(&config, &name)?;
        }
      }
    }
    Ok(())
  }
}

/// Chooses the files of the suite in `dir` (see the module's description)
/// and reads each into the manifest.
pub fn collect(dir: &Path, extra: &[PathBuf]) -> anyhow::Result<(Tree, Vec<String>)> {
  let dir = dir
    .canonicalize()
    .with_context(|| format!("reading {}", dir.display()))?;
  let root = git_root(&dir).filter(|root| dir.starts_with(root));
  let base = match &root {
    Some(_) => tracked(&dir)?,
    None => walked(&dir)?,
  };
  let root = root.unwrap_or_else(|| dir.clone());
  let mut collector = Collector {
    root: root.clone(),
    files: BTreeSet::new(),
    packages: BTreeSet::new(),
    scan: VecDeque::new(),
    skipped: BTreeSet::new(),
  };
  for path in base.into_iter().chain(extra.iter().cloned()) {
    if in_node_modules(&path) {
      continue;
    }
    if let Ok(path) = path.canonicalize() {
      collector.add(path);
    }
  }
  collector.tsconfig_chain(&dir)?;
  collector.scan_imports()?;
  if collector.files.len() > MAX_MANIFEST_FILES {
    bail!(
      "the suite needs {} files, over the {MAX_MANIFEST_FILES} a run ships",
      collector.files.len()
    );
  }
  let mut files = Vec::with_capacity(collector.files.len());
  let mut sources = BTreeMap::new();
  for path in &collector.files {
    let relative = path
      .strip_prefix(&root)
      .with_context(|| format!("{} is outside {}", path.display(), root.display()))?;
    let relative = relative
      .components()
      .map(|part| part.as_os_str().to_string_lossy())
      .collect::<Vec<_>>()
      .join("/");
    let metadata = std::fs::metadata(path)?;
    if metadata.len() > MAX_BLOB {
      bail!(
        "{relative} is over the {} MiB a shipped file may be",
        MAX_BLOB / (1024 * 1024)
      );
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let digest = sha256_hex(&bytes);
    #[cfg(unix)]
    let executable = {
      use std::os::unix::fs::PermissionsExt as _;
      metadata.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    sources.entry(digest.clone()).or_insert_with(|| path.clone());
    files.push(ManifestFile {
      path: relative,
      digest,
      size: bytes.len() as u64,
      executable,
    });
  }
  let manifest = Manifest::new(files);
  manifest.validate().map_err(anyhow::Error::msg)?;
  let workdir = dir.strip_prefix(&root).map_or_default(|relative| {
    relative
      .components()
      .map(|part| part.as_os_str().to_string_lossy())
      .collect::<Vec<_>>()
      .join("/")
  });
  Ok((
    Tree {
      workdir,
      manifest,
      sources,
    },
    collector.skipped.into_iter().collect(),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
  }

  #[test]
  fn imports_pull_in_their_files_and_packages() {
    let root = std::env::temp_dir().join(format!("ferricheck-files-{}", uuid::Uuid::now_v7()));
    write(&root, "suite/ferridriver.toml", "[test]\n");
    write(
      &root,
      "suite/tests/a.spec.ts",
      "import { test } from '@ferridriver/test';\nimport { helper } from '../../shared/helper';\nimport left from 'left-pad';\nimport fs from 'node:fs';\n",
    );
    write(&root, "suite/.env", "SECRET=1\n");
    write(&root, "suite/test-results/old.json", "{}");
    write(
      &root,
      "suite/tsconfig.json",
      r#"{ "extends": "../tsconfig.base.json" }"#,
    );
    write(&root, "tsconfig.base.json", "{}");
    write(
      &root,
      "shared/helper.ts",
      "import { x } from './x.js';\nexport const helper = x;\n",
    );
    write(&root, "shared/x.ts", "export const x = 1;\n");
    write(&root, "shared/unused.ts", "");
    write(
      &root,
      "node_modules/left-pad/package.json",
      r#"{ "name": "left-pad", "dependencies": { "pad-core": "1" } }"#,
    );
    write(&root, "node_modules/left-pad/index.js", "module.exports = 1;");
    write(&root, "node_modules/pad-core/package.json", r#"{ "name": "pad-core" }"#);
    write(&root, "node_modules/pad-core/index.js", "");
    write(&root, "node_modules/unused/package.json", "{}");
    write(&root, "node_modules/@ferridriver/test/package.json", "{}");

    // Outside a repository the suite's directory is the root, so shared
    // files beside it stay behind; inside one they come along.
    let (tree, _) = collect(&root.join("suite"), &[]).unwrap();
    let paths: Vec<&str> = tree.manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(tree.workdir, "");
    assert!(paths.contains(&"tests/a.spec.ts"), "{paths:?}");
    assert!(paths.contains(&"ferridriver.toml"), "{paths:?}");
    assert!(
      !paths
        .iter()
        .any(|p| p.starts_with(".env") || p.starts_with("test-results")),
      "{paths:?}"
    );

    let status = std::process::Command::new("git")
      .arg("init")
      .arg("-q")
      .arg(&root)
      .status()
      .unwrap();
    assert!(status.success());
    write(&root, ".gitignore", "node_modules\n.env\ntest-results\n");
    let (tree, skipped) = collect(&root.join("suite"), &[]).unwrap();
    let paths: Vec<&str> = tree.manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(tree.workdir, "suite");
    for wanted in [
      "suite/tests/a.spec.ts",
      "suite/ferridriver.toml",
      "suite/tsconfig.json",
      "tsconfig.base.json",
      "shared/helper.ts",
      "shared/x.ts",
      "node_modules/left-pad/index.js",
      "node_modules/pad-core/index.js",
    ] {
      assert!(paths.contains(&wanted), "{wanted} missing from {paths:?}");
    }
    for unwanted in [
      "shared/unused.ts",
      "node_modules/unused/package.json",
      "node_modules/@ferridriver/test/package.json",
      "suite/.env",
    ] {
      assert!(!paths.contains(&unwanted), "{unwanted} shipped: {paths:?}");
    }
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
      tree.sources.len(),
      tree
        .manifest
        .files
        .iter()
        .map(|f| &f.digest)
        .collect::<BTreeSet<_>>()
        .len()
    );
    std::fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn imports_are_found_in_every_form() {
    let text = "import { a } from './a';\nimport b from \"b-pkg\";\nimport './side.css';\nconst c = await import('c');\n\
                const d = require( 'd' );\nexport * from '../e';\nfoo.import('no');\nconst from = 1;";
    assert_eq!(specifiers(text), ["./a", "b-pkg", "../e", "./side.css", "c", "d"]);
    assert_eq!(extends(r#"{ "extends": "./base.json" }"#), ["./base.json"]);
    assert_eq!(
      extends(r#"{ "extends" : ["a", "@tsconfig/node20"] }"#),
      ["a", "@tsconfig/node20"]
    );
    assert_eq!(extends("{}"), Vec::<String>::new());
  }

  #[test]
  fn package_names_keep_their_scope() {
    assert_eq!(package_name("left-pad"), Some("left-pad"));
    assert_eq!(package_name("lodash/fp"), Some("lodash"));
    assert_eq!(package_name("@acme/ui/button"), Some("@acme/ui"));
    assert!(!shipped_package("node:fs"));
    assert!(!shipped_package("@playwright/test"));
    assert!(shipped_package("zod"));
  }

  #[test]
  fn native_ferridriver_modules_are_never_shipped_or_skipped() {
    for module in [
      "@ferridriver/test",
      "@playwright/test",
      "playwright",
      "playwright/test",
      "playwright-core",
      "playwright-bdd",
      "ferridriver",
      "@cucumber/cucumber",
      "cucumber",
    ] {
      assert!(NATIVE.contains(&module), "{module} missing from NATIVE");
      assert!(!shipped_package(module), "{module} should not be shipped");
    }

    let root = std::env::temp_dir().join(format!("ferricheck-native-{}", uuid::Uuid::now_v7()));
    write(
      &root,
      "steps/checkout.ts",
      concat!(
        "import { createBdd } from 'playwright-bdd';\n",
        "import { Given } from '@cucumber/cucumber';\n",
        "import { When } from 'cucumber';\n",
        "import { test } from 'playwright/test';\n",
        "import { chromium } from 'playwright-core';\n",
        "import { expect } from '@playwright/test';\n",
      ),
    );
    let (_tree, skipped) = collect(&root, &[]).unwrap();
    assert!(skipped.is_empty(), "native modules reported as skipped: {skipped:?}");
    std::fs::remove_dir_all(root).unwrap();
  }
}
