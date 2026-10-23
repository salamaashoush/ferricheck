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

# The job image sandboxed runners start a container of per job, which the
# sandbox tests take as FERRICHECK_SANDBOX_IMAGE. Further arguments go to
# the build: `--build-context ferridriver=<dir>` uses a ferridriver built
# elsewhere instead of compiling one.
sandbox-image tag="ferricheck-job:dev" *args:
  docker buildx build --load -f Dockerfile.sandbox -t {{tag}} {{args}} .

check:
  cargo clippy --workspace --all-targets -- -D warnings
  cargo fmt --all --check

test:
  cargo test --workspace

# The web app's end-to-end specs against a live stack (web/README.md). A
# control plane already answering is used as it is; one is started only on
# the database FERRICHECK_E2E_DATABASE_URL names.
e2e *args:
  cd web/e2e && ferridriver test --no-inherit {{args}}

ready: check test
