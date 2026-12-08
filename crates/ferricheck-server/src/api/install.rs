//! `/install.sh`: the CLI's installer, served by every control plane for
//! the code it runs, so `curl -fsSL <host>/install.sh | sh` installs a CLI
//! that speaks this server's API. It downloads the release asset for the
//! machine, refuses it unless its SHA-256 matches the checksum published
//! beside it, installs it, and prints the next command.
//!
//! The release is the newest one this build contains: a build of a commit
//! on main between two releases speaks every API the release before it
//! did, since the API only grows. A build older than every release has no
//! CLI to download, and the script says how to build one from its commit.

use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
  Router::new().route("/install.sh", get(script))
}

/// The release `/install.sh` installs, or `None` when this build is older
/// than every release.
#[must_use]
pub fn release(config: &crate::config::ServerConfig) -> Option<&str> {
  match config.cli_release.as_deref().map(str::trim) {
    Some("none") => None,
    Some(release) if !release.is_empty() && shell_safe(release) => Some(release.trim_start_matches('v')),
    _ => Some(env!("CARGO_PKG_VERSION")),
  }
}

/// Values written into the script stay words to the shell.
fn shell_safe(value: &str) -> bool {
  value
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
}

/// The installer, its release and this server's address filled in.
#[must_use]
pub fn render(releases: &str, release: Option<&str>, build: Option<&str>, origin: &str) -> String {
  let origin = origin.trim_end_matches('/');
  let Some(version) = release else {
    let build = build
      .filter(|build| !build.is_empty() && shell_safe(build))
      .unwrap_or("its commit");
    return NO_RELEASE.replace("@BUILD@", build).replace("@ORIGIN@", origin);
  };
  TEMPLATE
    .replace("@RELEASES@", releases.trim_end_matches('/'))
    .replace("@VERSION@", version)
    .replace("@ORIGIN@", origin)
}

async fn script(State(state): State<AppState>) -> impl IntoResponse {
  let config = &state.config;
  let origin = config.public_url.origin().ascii_serialization();
  (
    [
      (header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8"),
      (header::CACHE_CONTROL, "public, max-age=300"),
    ],
    render(
      config.releases_url.as_str(),
      release(config),
      config.build_sha.as_deref(),
      &origin,
    ),
  )
}

const NO_RELEASE: &str = r#"#!/bin/sh
# @ORIGIN@ runs a build (@BUILD@) older than every release of the CLI.
echo "ferricheck install: @ORIGIN@ runs a build (@BUILD@) made before the first release, so there is no CLI to download for it." >&2
echo "Build it from that commit: cargo install --locked --git https://github.com/salamaashoush/ferricheck --rev @BUILD@ ferricheck" >&2
exit 1
"#;

const TEMPLATE: &str = r#"#!/bin/sh
# Installs a ferricheck binary @VERSION@, the newest release in the build @ORIGIN@ runs.
#   curl -fsSL @ORIGIN@/install.sh | sh
#   curl -fsSL @ORIGIN@/install.sh | sh -s -- --bin ferricheck-runner
# Flags:
#   --bin <name>      ferricheck (default), ferricheck-runner, ferricheck-tunnel, ferricheck-server
#   --version <ver>   override the release version (default: @VERSION@)
#   --dir <dir>       install directory (default: $FERRICHECK_INSTALL_DIR or ~/.local/bin)
set -eu

version="@VERSION@"
releases="@RELEASES@"
origin="@ORIGIN@"
bin="${FERRICHECK_INSTALL_BIN:-ferricheck}"
dir="${FERRICHECK_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
  echo "ferricheck install: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --bin)
      [ "$#" -ge 2 ] || fail "--bin requires a binary name"
      bin="$2"
      shift 2
      ;;
    --bin=*)
      bin="${1#--bin=}"
      shift
      ;;
    --version)
      [ "$#" -ge 2 ] || fail "--version requires a version"
      version="${2#v}"
      shift 2
      ;;
    --version=*)
      version="${1#--version=}"
      version="${version#v}"
      shift
      ;;
    --dir)
      [ "$#" -ge 2 ] || fail "--dir requires a directory"
      dir="$2"
      shift 2
      ;;
    --dir=*)
      dir="${1#--dir=}"
      shift
      ;;
    *)
      fail "unknown option: $1"
      ;;
  esac
done

case "$bin" in
  ferricheck | ferricheck-runner | ferricheck-tunnel | ferricheck-server) ;;
  *) fail "unsupported binary '$bin' (expected ferricheck, ferricheck-runner, ferricheck-tunnel, or ferricheck-server)" ;;
esac

case "$(uname -s)" in
  Linux) os="unknown-linux-musl" ;;
  Darwin) os="apple-darwin" ;;
  *) fail "no release for $(uname -s); build it from source" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) fail "no release for $(uname -m); build it from source" ;;
esac
target="$arch-$os"
asset="$bin-$target.tar.gz"
url="$releases/v$version/$asset"

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q "$1" -O "$2"; }
else
  fail "needs curl or wget"
fi
if command -v sha256sum >/dev/null 2>&1; then
  digest() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
  digest() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
  fail "needs sha256sum or shasum to check the download"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
echo "Downloading $bin $version for $target"
fetch "$url" "$work/$asset" || fail "could not download $url"
fetch "$url.sha256" "$work/$asset.sha256" || fail "could not download $url.sha256"
expected="$(cut -d ' ' -f 1 < "$work/$asset.sha256")"
actual="$(digest "$work/$asset")"
[ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "$asset does not match its published checksum; nothing was installed"

tar -xzf "$work/$asset" -C "$work"
[ -f "$work/$bin" ] || fail "$asset holds no $bin binary"
mkdir -p "$dir"
install -m 0755 "$work/$bin" "$dir/$bin" 2>/dev/null || {
  cp "$work/$bin" "$dir/$bin" && chmod 0755 "$dir/$bin"
} || fail "could not write $dir/$bin"

echo "Installed $bin $version in $dir/$bin"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH to run it by name." ;;
esac
case "$bin" in
  ferricheck)
    echo "Next: ferricheck login --url $origin"
    ;;
  ferricheck-runner)
    echo "Next: FERRICHECK_URL=$origin FERRICHECK_LOCATION_KEY=fcl_... ferricheck-runner run"
    ;;
  ferricheck-tunnel)
    echo "Next: FERRICHECK_URL=$origin FERRICHECK_TUNNEL_KEY=fct_... ferricheck-tunnel"
    ;;
  ferricheck-server)
    echo "Next: ferricheck-server serve --help"
    ;;
esac
"#;

#[cfg(test)]
mod tests {
  #[test]
  fn the_script_names_this_servers_release_and_address() {
    let script = super::render(
      "https://example.com/releases/",
      Some("1.2.3"),
      Some("0123456789abcdef0123456789abcdef01234567"),
      "https://ferricheck.example.com/",
    );
    assert!(script.contains(r#"version="1.2.3""#));
    assert!(script.contains(r#"releases="https://example.com/releases""#));
    assert!(script.contains("--bin"));
    assert!(script.contains("ferricheck-runner"));
    assert!(script.contains("ferricheck-tunnel"));
    assert!(script.contains("ferricheck-server"));
    assert!(script.contains("Next: ferricheck login --url $origin"));
    assert!(script.contains(r#"origin="https://ferricheck.example.com""#));
    assert!(!script.contains('@'), "every placeholder is filled");
  }

  #[test]
  fn a_build_before_every_release_names_its_commit() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let script = super::render(
      "https://example.com/releases",
      None,
      Some(sha),
      "https://ferricheck.example.com",
    );
    assert!(script.contains(&format!("--rev {sha} ferricheck")), "{script}");
    assert!(script.contains("exit 1"));
    assert!(!script.contains('@'), "every placeholder is filled");
  }
}
