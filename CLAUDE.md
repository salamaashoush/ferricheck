# CLAUDE.md

ferricheck is synthetic monitoring built on ferridriver: a Rust control plane
(axum, Postgres), runners that execute checks, and a web app (`web/`,
TanStack Start with shadcn/ui). Read `docs/ARCHITECTURE.md` first.

## Commands

- `just up` starts Postgres and Mailpit (docker compose).
- `just serve` runs the control plane with an embedded runner on :8080.
- `just web` runs the web app on :3000, proxying `/api` to :8080.
- `just check` is clippy with `-D warnings` plus the format check.
- `just test` runs every Rust test. The database tests need `DATABASE_URL`
  (from `.env`); the browser and draft tests need ferridriver, found through
  `FERRICHECK_FERRIDRIVER` or on `PATH`; the sandbox tests need Docker
  (or `FERRICHECK_SANDBOX=podman`) and the job image named by
  `FERRICHECK_SANDBOX_IMAGE`, which `just sandbox-image` builds.
- `just prepare` regenerates `.sqlx/` after any change to a query. CI builds
  with `SQLX_OFFLINE=true`, so a stale `.sqlx/` fails the build.
- `just openapi` regenerates `web/src/api/openapi.json`, which the web app's
  types come from. Run it after changing any API type.

## Rules

- Queries use the `sqlx::query!` macros so they are checked against the
  schema at compile time. Dynamic SQL needs a comment saying why it is safe.
- Every write that other replicas or the web app must learn about publishes
  through `events::publish` inside its transaction.
- Background loops claim rows with `FOR UPDATE SKIP LOCKED`; never assume a
  single replica.
- Anything a customer supplies a URL for (webhooks) goes through
  `state.egress`, which refuses private addresses.
- Secrets never leave the server except inside the job that references them,
  and the runner redacts them from everything it reports.
- Browser behaviour is tested end to end in `crates/ferricheck-server/tests/e2e.rs`
  against a real runner and ferridriver, not with mocks.
- shadcn components are added with `bunx shadcn@latest add <name>` in `web/`,
  never written by hand.
