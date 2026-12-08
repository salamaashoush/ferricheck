# Contributing to ferricheck

Thank you for your interest in contributing to ferricheck!

## Prerequisites & Toolchain Setup

ferricheck is a Rust + TypeScript (Bun) + Go monorepo.

- **Rust**: Managed by [rust-toolchain.toml](rust-toolchain.toml) (stable, MSRV `1.99.0`, with `rustfmt` and `clippy`).
- **Go & Bun**: Pinned in [mise.toml](mise.toml) (`go = "1.27.4"`, `bun = "1.4.5"`). Install [`mise`](https://mise.jdx.dev/) and run `mise install` at the repository root.
- **Docker**: Required for local PostgreSQL, Mailpit, sandboxed job images, and deployment validation.
- **just**: Command runner ([justfile](justfile)) used for local workflows and verification.
- **ferridriver (`v0.9.0`)**: Required for browser checks and web end-to-end tests. Must match the release pinned in [Cargo.toml](Cargo.toml), [Dockerfile](Dockerfile), and [Dockerfile.sandbox](Dockerfile.sandbox).
- **Optional**: `sqlx-cli` (`0.9.0`) for regenerating `.sqlx/` offline query metadata, `cargo-deny` for dependency auditing, and `terraform` for provider formatting and acceptance tests.

## Local Development

1. Copy `.env.example` to `.env` and adjust any local settings if needed.
2. Start PostgreSQL 18 and Mailpit:

   ```sh
   just up
   ```

3. Run the 6 baseline Postgres 18 database migrations (`migrations/0001_identity_and_tenancy.sql` … `0006_observability_audit_and_billing.sql`):

   ```sh
   just migrate
   ```

4. Start the control plane with an embedded runner on `http://localhost:8080` (defaults to `FERRICHECK_EDITION=self-hosted`):

   ```sh
   just serve
   ```

5. In a separate terminal, start the web app dev server on `http://localhost:3000`:

   ```sh
   cd web && bun install
   bun run dev
   ```

   (Or `just web` after installing web dependencies. To work on the standalone marketing website, run `cd site && bun install && bun run dev` on `http://localhost:4321`.)

## Verification & Code Generation

Run these commands before opening a pull request:

- **`just check`** — Runs fast static checks across the entire monorepo: Rust (`fmt`, `clippy --all-features`, `clippy --no-default-features` on `ferricheck-server`, `check --no-default-features` on `ferricheck-core`), web (`typecheck`, `lint`, `format:check`, contrast, unit tests), standalone marketing site (`site/` `typecheck`, `lint`, `format:check`), and Terraform (`gofmt`, `go vet`, `go test -race`, `go mod tidy -diff`).
- **`just test`** — Runs the Rust workspace test suite (`cargo test --workspace`).
- **`just prepare`** — Regenerates `.sqlx/` offline query metadata whenever SQL queries or migrations change.
- **`just generate`** — Regenerates `web/src/api/openapi.json`, CLI/server/MCP/config JSON references under `web/src/docs/reference/`, and TypeScript API types (`web/src/api/schema.d.ts`).
- **`just audit`** — Runs `cargo deny check` and web dependency auditing (`bun run audit`).
- **`just terraform-docs`** — Regenerates Terraform provider documentation via `tfplugindocs` when provider schemas or examples change.

## Commit Conventions

We follow [Conventional Commits](https://www.conventionalcommits.org/):

- `feat:` — New user-facing feature or capability
- `fix:` — Bug fix
- `docs:` — Documentation changes
- `refactor:` — Code restructuring with no behavior change
- `test:` — Adding or updating tests
- `ci:` — GitHub Actions or CI configuration changes
- `build:` — Build system, Docker, or dependency updates
- `chore:` — Maintenance tasks

Keep commits focused, descriptive, and free of unrelated formatting churn.

## Pull Requests

1. Fork the repository and branch from `main`.
2. Make your changes with tests covering new behavior or bug fixes.
3. If you changed SQL queries, API schemas, CLI flags, MCP tools, or Terraform schemas, run `just prepare`, `just generate`, or `just terraform-docs` and commit the updated generated files.
4. Ensure `just check`, `just test`, and `just audit` pass locally.
5. Open a pull request filling out the PR template.

## Licensing

ferricheck is licensed under the **Functional Source License, Version 1.1, ALv2 Future License (`FSL-1.1-ALv2`)** — see [LICENSE](LICENSE). By submitting a contribution, you agree that your contribution will be licensed under the same license.
