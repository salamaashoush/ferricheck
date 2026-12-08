# CLAUDE.md

ferricheck is self-hosted synthetic monitoring, CI test suites, SLOs, and AI-native browser automation built on [`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver): a **9-crate Rust workspace** producing **6 binaries** (`ferricheck`, `ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-server`, `ferricheck-sandbox`, `ferricheck-load`), a Postgres 18 control plane (6 squashed domain baseline migrations under `migrations/0001_identity_and_tenancy.sql` … `0006_observability_audit_and_billing.sql`), a Terraform provider (`terraform-provider-ferricheck/`), a web app (`web/`, TanStack Start + Bun + shadcn/ui + `/docs`), and a standalone marketing site (`site/`, Vite + React for `ferricheck.com`). Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) first.

## Commands

- `just up` starts Postgres 18 and Mailpit (docker compose).
- `just serve` runs `ferricheck-server serve --embedded-runner` on `:8080`.
- `just runner` runs `ferricheck-runner run` against the local control plane.
- `just web` runs the web app on `:3000`, proxying `/api` to `:8080`.
- `just check` runs fast static checks across **Rust, Web, Site, and Terraform** (`cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`, `cargo clippy -p ferricheck-server --no-default-features`, `cargo check -p ferricheck-core --no-default-features`, `cargo fmt --all --check`, `web` checks, `site` checks, and Go `gofmt`/`vet`/`test -race`/`mod tidy -diff`).
- `just test` runs every Rust test across the workspace. Database tests need `DATABASE_URL` (from `.env`); browser and draft tests need `ferridriver v0.9.0` (found through `FERRICHECK_FERRIDRIVER` or on `PATH`); sandbox tests need Docker (or `FERRICHECK_SANDBOX=podman`) and the job image named by `FERRICHECK_SANDBOX_IMAGE`, built with `just sandbox-image`.
- `just prepare` regenerates `.sqlx/` after any change to a query. CI builds with `SQLX_OFFLINE=true`, so a stale `.sqlx/` fails the build.
- `just generate` regenerates `web/src/api/openapi.json`, `web/src/docs/reference/{cli,server,mcp,ferricheck-toml}.json`, and `web/src/api/schema.d.ts`. Run it after changing any API type, CLI command, `ferricheck.toml` key, or MCP tool.
- `cd web && bun run check` runs TypeScript typecheck, oxlint (`--deny-warnings`), oxfmt check, contrast check, and Bun unit tests.
- `cd site && bun run check` runs TypeScript typecheck, oxlint (`--deny-warnings`), and oxfmt check for the standalone marketing site.
- `just terraform` vets, tests, and regenerates docs for `terraform-provider-ferricheck`.
- `just audit` runs `cargo deny check` and `bun run audit`.

## Rules

- Queries use the `sqlx::query!` macros so they are checked against the schema at compile time. Dynamic SQL needs a comment saying why it is safe.
- Every write that other replicas or the web app must learn about publishes through `events::publish` inside its transaction.
- Background loops claim rows with `FOR UPDATE SKIP LOCKED`; never assume a single replica.
- Anything a customer supplies a URL for (webhooks, channels, secret stores, custom AI base URLs, OIDC/SIEM endpoints) goes through `state.egress`, which enforces the SSRF policy.
- Secrets never leave the server except inside the job that references them, and the runner redacts them from everything it reports.
- Edition gating uses explicit `FERRICHECK_EDITION=self-hosted|cloud` (default `self-hosted`, zero feature paywalls; commercial billing lives under `crates/ferricheck-server/src/cloud/` and `organization_billing`). Keep `web/` completely decoupled from `site/`.
- Amazon Bedrock credentials use dedicated `FERRICHECK_BEDROCK_*` / `AWS_BEARER_TOKEN_BEDROCK` variables (never S3 `AWS_*` credentials), and org AI provider management is gated by `ai.manage` on `/ai-provider`.
- Browser behavior is tested end to end in `crates/ferricheck-server/tests/e2e.rs` against a real runner and `ferridriver v0.9.0`, not with mocks.
- shadcn components are added with `bunx shadcn@latest add <name>` in `web/`, never written by hand.
