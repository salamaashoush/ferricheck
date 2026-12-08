#!/bin/sh
# Standalone installer for ferricheck release binaries from GitHub Releases.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh -s -- --bin ferricheck-runner
#   curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh -s -- --version v0.1.0 --dir /usr/local/bin
#
# Options:
#   --bin <name>      ferricheck (default), ferricheck-runner, ferricheck-tunnel, or ferricheck-server
#   --version <ver>   release version (e.g. 0.1.0 or v0.1.0); defaults to latest GitHub Release
#   --dir <dir>       install directory (default: $FERRICHECK_INSTALL_DIR or ~/.local/bin)
#   -h, --help        show this help message
set -eu

repo="salamaashoush/ferricheck"
releases="${FERRICHECK_RELEASES_URL:-https://github.com/$repo/releases}"
bin="${FERRICHECK_INSTALL_BIN:-ferricheck}"
version="${FERRICHECK_INSTALL_VERSION:-}"
dir="${FERRICHECK_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
  echo "ferricheck install: $*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
Install ferricheck binaries from GitHub Releases with SHA-256 verification.

Usage:
  install.sh [--bin <name>] [--version <ver>] [--dir <dir>]

Options:
  --bin <name>      Binary to install: ferricheck (default), ferricheck-runner,
                    ferricheck-tunnel, or ferricheck-server
  --version <ver>   Release version (for example 0.1.0 or v0.1.0). Defaults to latest.
  --dir <dir>       Destination directory (default: $FERRICHECK_INSTALL_DIR or ~/.local/bin)
  -h, --help        Show this help
EOF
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
      version="$2"
      shift 2
      ;;
    --version=*)
      version="${1#--version=}"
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
    -h | --help)
      usage
      exit 0
      ;;
    *)
      fail "unknown option: $1 (try --help)"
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
  *) fail "no prebuilt release for $(uname -s); build from source with cargo" ;;
esac

case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) fail "no prebuilt release for $(uname -m); build from source with cargo" ;;
esac

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
  fetch_stdout() { curl -fsSL "$1"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q "$1" -O "$2"; }
  fetch_stdout() { wget -qO- "$1"; }
else
  fail "needs curl or wget"
fi

if command -v sha256sum >/dev/null 2>&1; then
  digest() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
  digest() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
  fail "needs sha256sum or shasum to verify the download"
fi

if [ -n "$version" ]; then
  version="${version#v}"
  tag="v$version"
  download_base="${releases%/}/download/$tag"
else
  # Resolve the latest release tag via the GitHub API when possible, falling
  # back to GitHub's /releases/latest/download/ redirect.
  api_json="$(fetch_stdout "https://api.github.com/repos/$repo/releases/latest" 2>/dev/null || true)"
  tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  if [ -n "$tag" ]; then
    version="${tag#v}"
    download_base="${releases%/}/download/$tag"
  else
    version="latest"
    download_base="${releases%/}/latest/download"
  fi
fi

target="$arch-$os"
asset="$bin-$target.tar.gz"
url="$download_base/$asset"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

echo "Downloading $bin $version for $target"
fetch "$url" "$work/$asset" || fail "could not download $url"
fetch "$url.sha256" "$work/$asset.sha256" || fail "could not download $url.sha256"

expected="$(cut -d ' ' -f 1 < "$work/$asset.sha256")"
actual="$(digest "$work/$asset")"
[ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "$asset does not match its published SHA-256 checksum; nothing was installed"

tar -xzf "$work/$asset" -C "$work"
[ -f "$work/$bin" ] || fail "$asset holds no $bin binary"

mkdir -p "$dir"
tmp_dest="$dir/.$bin.install.$$"
cp "$work/$bin" "$tmp_dest" || fail "could not write $dir/$bin"
chmod 0755 "$tmp_dest" || {
  rm -f "$tmp_dest"
  fail "could not set executable permissions on $dir/$bin"
}
mv "$tmp_dest" "$dir/$bin" || {
  rm -f "$tmp_dest"
  fail "could not move $bin into $dir/$bin"
}

echo "Installed $bin $version in $dir/$bin"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH to run it by name." ;;
esac

case "$bin" in
  ferricheck)
    echo "Next: ferricheck login --url https://your-ferricheck-host"
    ;;
  ferricheck-runner)
    echo "Next: FERRICHECK_URL=https://your-ferricheck-host FERRICHECK_LOCATION_KEY=fcl_... ferricheck-runner run"
    ;;
  ferricheck-tunnel)
    echo "Next: FERRICHECK_URL=https://your-ferricheck-host FERRICHECK_TUNNEL_KEY=fct_... ferricheck-tunnel"
    ;;
  ferricheck-server)
    echo "Next: ferricheck-server serve --help"
    ;;
esac
