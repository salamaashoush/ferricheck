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
  cargo run -p ferricheck -- serve --embedded-runner

runner:
  cargo run -p ferricheck -- runner

web:
  cd web && bun run dev

migrate:
  sqlx migrate run

# Regenerates the offline query data CI builds against.
prepare:
  cargo sqlx prepare --workspace -- --all-targets

# Written to a temporary file first: a redirect truncates the document
# before a failed build has printed anything.
openapi:
  cargo run -q -p ferricheck -- openapi > web/src/api/openapi.json.tmp
  mv web/src/api/openapi.json.tmp web/src/api/openapi.json

# The CLI's commands and the MCP tools as JSON, which the docs render
# their references from. CI fails when the committed copies are stale.
reference:
  mkdir -p web/src/docs/reference
  cargo run -q -p ferricheck -- reference cli > web/src/docs/reference/cli.json.tmp
  cargo run -q -p ferricheck -- reference mcp > web/src/docs/reference/mcp.json.tmp
  cargo run -q -p ferricheck -- reference file > web/src/docs/reference/ferricheck-toml.json.tmp
  mv web/src/docs/reference/cli.json.tmp web/src/docs/reference/cli.json
  mv web/src/docs/reference/mcp.json.tmp web/src/docs/reference/mcp.json
  mv web/src/docs/reference/ferricheck-toml.json.tmp web/src/docs/reference/ferricheck-toml.json

# Everything generated from the Rust sources that the web app reads.
generate: openapi reference
  cd web && bun run api

# The CLI for one target, packaged as a release asset in dist/: the
# binary in ferricheck-<target>.tar.gz, and its SHA-256 beside it, which
# /install.sh checks. Linux targets cross-compile with cargo-zigbuild.
release-cli target:
  #!/usr/bin/env sh
  set -eu
  case "{{target}}" in
    *-linux-*) cargo zigbuild --release --locked -p ferricheck --target "{{target}}" ;;
    *) cargo build --release --locked -p ferricheck --target "{{target}}" ;;
  esac
  mkdir -p dist
  tar -czf "dist/ferricheck-{{target}}.tar.gz" -C "target/{{target}}/release" ferricheck
  cd dist && shasum -a 256 "ferricheck-{{target}}.tar.gz" > "ferricheck-{{target}}.tar.gz.sha256"

# The job image sandboxed runners start a container of per job, which the
# sandbox tests take as FERRICHECK_SANDBOX_IMAGE. Further arguments go to
# the build: `--build-context ferridriver=<dir>` uses a ferridriver built
# elsewhere instead of the pinned release.
sandbox-image tag="ferricheck-job:dev" *args:
  docker buildx build --load -f Dockerfile.sandbox -t {{tag}} {{args}} .

check:
  cargo clippy --workspace --all-targets -- -D warnings
  cargo fmt --all --check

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
  cargo build --release -p ferricheck -p ferricheck-load
  ./target/release/ferricheck-load {{args}}

# The AI features against the real model (crates/ferricheck-server/examples/ai_eval.rs):
# drafts written and failures diagnosed through a whole stack, each
# scenario's verdict, repair rounds, time, tokens and cost printed. Billed to
# ANTHROPIC_API_KEY, so never part of `test`; does nothing without it. It
# makes and drops a database on the Postgres FERRICHECK_AI_EVAL_DATABASE_URL
# names. `just ai-eval`, or name scenarios.
ai-eval *scenarios:
  cargo run -q -p ferricheck-server --example ai_eval -- {{scenarios}}

# The Terraform provider (terraform-provider-ferricheck): its build, unit
# tests and the docs tfplugindocs writes from its schema and examples.
terraform:
  cd terraform-provider-ferricheck && go vet ./... && go test ./...
  cd terraform-provider-ferricheck && go tool tfplugindocs generate --provider-name ferricheck

# Its acceptance tests against a control plane they start from this
# workspace's build, on the database FERRICHECK_ACC_DATABASE_URL names,
# which must be one of its own.
terraform-acc:
  cargo build -p ferricheck
  cd terraform-provider-ferricheck && TF_ACC=1 FERRICHECK_BIN=../target/debug/ferricheck go test ./... -count=1

ready: check test
