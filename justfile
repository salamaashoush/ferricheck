set dotenv-load

default:
  @just --list

# Postgres and a mail catcher for development.
up:
  docker compose up -d postgres mailpit

down:
  docker compose down

# Control plane with a runner in the same process, on :8080.
serve:
  cargo run -p ferricheck-server -- serve --embedded-runner

runner:
  cargo run -p ferricheck-runner --bin ferricheck-runner -- run

web:
  cd web && bun run dev

migrate:
  sqlx migrate run

# Regenerates the offline query data CI builds against.
prepare:
  cargo sqlx prepare --workspace -- --all-targets --all-features

# Written to a temporary file first: a redirect truncates the document
# before a failed build has printed anything.
openapi:
  cargo run -q -p ferricheck-server -- openapi > web/src/api/openapi.json.tmp
  mv web/src/api/openapi.json.tmp web/src/api/openapi.json

# Both binaries' commands, the MCP tools and `ferricheck.toml` as JSON,
# which the docs render their references from; `ferricheck skills` reads
# the MCP tools from here too. CI fails when the committed copies are
# stale. The file's schema comes from the API document `openapi` writes.
reference:
  mkdir -p web/src/docs/reference
  cargo run -q -p ferricheck -- reference cli > web/src/docs/reference/cli.json.tmp
  cargo run -q -p ferricheck-server -- reference cli > web/src/docs/reference/server.json.tmp
  cargo run -q -p ferricheck-server -- reference mcp > web/src/docs/reference/mcp.json.tmp
  cargo run -q -p ferricheck -- reference file --openapi web/src/api/openapi.json > web/src/docs/reference/ferricheck-toml.json.tmp
  mv web/src/docs/reference/cli.json.tmp web/src/docs/reference/cli.json
  mv web/src/docs/reference/server.json.tmp web/src/docs/reference/server.json
  mv web/src/docs/reference/mcp.json.tmp web/src/docs/reference/mcp.json
  mv web/src/docs/reference/ferricheck-toml.json.tmp web/src/docs/reference/ferricheck-toml.json

# Everything generated from the Rust sources that the web app reads.
generate: openapi reference
  cd web && bun run api

# A binary for one target, packaged as a release asset in dist/: `ferricheck`,
# `ferricheck-runner`, `ferricheck-tunnel`, or `ferricheck-server` (built with
# `otel,embedded-runner`), in <binary>-<target>.tar.gz (or .zip on Windows)
# alongside its .sha256 checksum. Linux targets cross-compile with cargo-zigbuild.
release-binary binary target:
  #!/usr/bin/env sh
  set -eu
  extra=""
  if [ "{{binary}}" = "ferricheck-server" ]; then
    extra="--no-default-features --features otel,embedded-runner"
  fi
  case "{{target}}" in
    *-linux-*)
      # shellcheck disable=SC2086
      cargo zigbuild --release --locked -p "{{binary}}" --bin "{{binary}}" $extra --target "{{target}}"
      ;;
    *)
      # shellcheck disable=SC2086
      cargo build --release --locked -p "{{binary}}" --bin "{{binary}}" $extra --target "{{target}}"
      ;;
  esac
  mkdir -p dist
  bin_dir="${CARGO_TARGET_DIR:-target}/{{target}}/release"
  case "{{target}}" in
    *-windows-*)
      asset="{{binary}}-{{target}}.zip"
      if command -v zip >/dev/null 2>&1; then
        zip -j "dist/$asset" "$bin_dir/{{binary}}.exe" >/dev/null
      else
        powershell.exe -NoProfile -Command "Compress-Archive -Force -Path '$bin_dir/{{binary}}.exe' -DestinationPath 'dist/$asset'"
      fi
      ;;
    *)
      asset="{{binary}}-{{target}}.tar.gz"
      tar -czf "dist/$asset" -C "$bin_dir" "{{binary}}"
      ;;
  esac
  if command -v sha256sum >/dev/null 2>&1; then
    (cd dist && sha256sum "$asset" > "$asset.sha256")
  else
    (cd dist && shasum -a 256 "$asset" > "$asset.sha256")
  fi

# The job image sandboxed runners start a container of per job, which the
# sandbox tests take as FERRICHECK_SANDBOX_IMAGE. Further arguments go to
# the build: `--build-context ferridriver=<dir>` uses a ferridriver built
# elsewhere instead of the pinned release.
sandbox-image tag="ferricheck-job:dev" *args:
  docker buildx build --load -f Dockerfile.sandbox -t {{tag}} {{args}} .

# Rust formatting and Clippy across feature combinations.
check-rust:
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo clippy -p ferricheck-server --no-default-features --features otel --all-targets --locked -- -D warnings
  cargo check -p ferricheck-core --no-default-features --locked

# Web app typecheck, lint, format check, contrast and unit tests.
check-web:
  cd web && bun run check

# Standalone marketing site typecheck, lint and format check.
check-site:
  cd site && bun run check

# Terraform provider formatting, vet, race tests and module tidiness.
check-terraform:
  cd terraform-provider-ferricheck && test -z "$(gofmt -l .)"
  cd terraform-provider-ferricheck && go vet ./...
  cd terraform-provider-ferricheck && go test -race -count=1 ./...
  cd terraform-provider-ferricheck && go mod tidy -diff

# Fast static checks across the entire monorepo (Rust, web, site and Terraform).
check: check-rust check-web check-site check-terraform

test:
  cargo test --workspace

# Advisories, licences and sources of the Rust dependencies (deny.toml),
# and advisories of the web app's (web/scripts/audit.ts).
audit:
  cargo deny check
  cd web && bun run audit

# The web app's end-to-end specs against a live stack (web/README.md). A
# control plane already answering is used as it is; one is started only on
# the database FERRICHECK_E2E_DATABASE_URL names.
e2e *args:
  cd web/e2e && ferridriver test --no-inherit {{args}}

# Load and soak tests (crates/ferricheck-load; web/src/docs/content/self-hosting/capacity.md):
# two release replicas on ports 8095 and 8096 over the database
# FERRICHECK_LOAD_DATABASE_URL names, which must be one of its own, with
# real runners and a tunnel agent. `just load all`, or name scenarios.
load *args:
  cargo build --release -p ferricheck -p ferricheck-runner -p ferricheck-server -p ferricheck-load
  ./target/release/ferricheck-load {{args}}

# The AI features against the real model (crates/ferricheck-server/examples/ai_eval.rs):
# drafts written and failures diagnosed through a whole stack, each
# scenario's verdict, repair rounds, time, tokens and cost printed. Billed to
# ANTHROPIC_API_KEY, so never part of `test`; does nothing without it. It
# makes and drops a database on the Postgres FERRICHECK_AI_EVAL_DATABASE_URL
# names. `just ai-eval`, or name scenarios.
ai-eval *scenarios:
  cargo run -q -p ferricheck-server --example ai_eval -- {{scenarios}}

# Regenerate Terraform provider documentation from its schema and examples.
terraform-docs:
  cd terraform-provider-ferricheck && go tool tfplugindocs generate --provider-name ferricheck

# The Terraform provider (terraform-provider-ferricheck): checks and docs.
terraform: check-terraform terraform-docs

# Its acceptance tests against a control plane they start from this
# workspace's build, on the database FERRICHECK_ACC_DATABASE_URL names,
# which must be one of its own.
terraform-acc:
  cargo build -p ferricheck-server
  cd terraform-provider-ferricheck && TF_ACC=1 FERRICHECK_SERVER_BIN=../target/debug/ferricheck-server go test ./... -count=1

ready: check test
