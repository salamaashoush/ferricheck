# CLAUDE.md

ferricheck is self-hosted synthetic monitoring, CI test suites, SLOs, and AI-native browser automation built on [`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver): a Rust control plane (axum, Postgres 18), runners that execute checks and suites, a Terraform provider, and a web app (`web/`, TanStack Start + Bun + shadcn/ui). Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) first.

## Commands

- `just up` starts Postgres 18 and Mailpit (docker compose).
- `just serve` runs `ferricheck-server serve --embedded-runner` on `:8080`.
- `just web` runs the web app on `:3000`, proxying `/api` to `:8080`.
- `just check` runs `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`.
- `just test` runs every Rust test across the workspace. Database tests need `DATABASE_URL` (from `.env`); browser and draft tests need `ferridriver v0.9.0` (found through `FERRICHECK_FERRIDRIVER` or on `PATH`); sandbox tests need Docker (or `FERRICHECK_SANDBOX=podman`) and the job image named by `FERRICHECK_SANDBOX_IMAGE`, built with `just sandbox-image`.
- `just prepare` regenerates `.sqlx/` after any change to a query. CI builds with `SQLX_OFFLINE=true`, so a stale `.sqlx/` fails the build.
- `just generate` regenerates `web/src/api/openapi.json`, `web/src/docs/reference/{cli,server,mcp,ferricheck-toml}.json`, and `web/src/api/schema.d.ts`. Run it after changing any API type, CLI command, `ferricheck.toml` key, or MCP tool.
- `cd web && bun run check` runs TypeScript typecheck, oxlint (`--deny-warnings`), oxfmt check, contrast check, and Bun unit tests.
- `just terraform` vets, tests, and regenerates docs for `terraform-provider-ferricheck`.
- `just audit` runs `cargo deny check` and `bun run audit`.

## Rules

- Queries use the `sqlx::query!` macros so they are checked against the schema at compile time. Dynamic SQL needs a comment saying why it is safe.
- Every write that other replicas or the web app must learn about publishes through `events::publish` inside its transaction.
- Background loops claim rows with `FOR UPDATE SKIP LOCKED`; never assume a single replica.
- Anything a customer supplies a URL for (webhooks, channels, secret stores, custom AI base URLs, OIDC/SIEM endpoints) goes through `state.egress`, which enforces the SSRF policy.
- Secrets never leave the server except inside the job that references them, and the runner redacts them from everything it reports.
- Browser behavior is tested end to end in `crates/ferricheck-server/tests/e2e.rs` against a real runner and `ferridriver v0.9.0`, not with mocks.
- shadcn components are added with `bunx shadcn@latest add <name>` in `web/`, never written by hand.
