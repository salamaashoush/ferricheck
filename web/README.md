# ferricheck web

The web dashboard and offline `/docs` documentation portal (`ghcr.io/salamaashoush/ferricheck-web`): TanStack Start (React 19, file routes, SSR), Bun, and shadcn/ui. Completely decoupled from the standalone `ferricheck.com` marketing website ([`site/`](../site/README.md)) — zero marketing-site bloat, no `FERRICHECK_SITE` toggle, and top-level organization slugs like `security`, `product`, `legal`, and `pricing` remain free for self-hosters.

## Commands

```bash
bun install
bun run dev          # http://localhost:3000, proxies /api and /ping to :8080
bun run check        # typecheck, oxlint (--deny-warnings), oxfmt --check, contrast, unit tests
bun run build && bun run start
```

Individual scripts:

- `bun run typecheck` — typechecks `src`, `src/server`, `scripts`, and `test`.
- `bun run lint` / `bun run format:check` — runs `oxlint --deny-warnings` and `oxfmt --check`.
- `bun run test` — runs Bun unit tests under `web/test/`.
- `bun run contrast` / `bun run page-weight` / `bun run audit` — WCAG contrast checks, bundle weight budgets, and dependency advisory checks.
- `bun run test:server` — after `bun run build`, verifies the built server obeys runtime `FERRICHECK_API_URL` and refuses to start without it.

## Runtime Environment

- **`FERRICHECK_API_URL`** — points SSR requests, the `/api` proxy, and session socket relays at the control plane. Read at runtime when the built server starts (defaulting to `http://localhost:8080` in `bun run dev`); the production server refuses to start without it.
- **`FERRICHECK_PUBLIC_URL`** — the public origin of the web app (e.g., `https://ferricheck.example.com`). Used for canonical/docs `/llms.txt` links, HTTPS security headers (`Strict-Transport-Security`), and distinguishing the app's own hostname from custom status-page domains.
- **`FERRICHECK_GATEWAY_URL`** — optional dedicated session gateway URL when browser sessions run on `ferricheck-server gateway`.

## Generated API Types & Markdoc `/docs`

- API types and reference docs come from the Rust control plane and CLI. After changing any API type, CLI command, `ferricheck.toml` key, or MCP tool, run `just generate` from the repository root (which runs `just openapi`, `just reference`, and `bun run api` to update `src/api/openapi.json`, `src/docs/reference/*.json`, and `src/api/schema.d.ts`).
- The `/docs` portal (and `/docs/llms.txt` / `/docs/llms-full.txt`) is built from Markdoc files in [`src/docs/content/`](src/docs/content/index.md) via `src/docs/plugin.ts`. During `bun run dev` and `bun run build`, the Vite Markdoc plugin strictly validates front matter, Markdoc tags/syntax, internal doc links, and reference consistency — any broken link or invalid Markdoc tag fails the build.
- Add UI primitives with `bunx shadcn@latest add <name>`, never by hand.

## End-to-End Specs

`web/e2e` holds [`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver/releases/tag/v0.9.0) specs that drive the production build against a live control plane: `just e2e` from the repository root, or `cd web/e2e && ferridriver test --no-inherit`. Servers already answering are reused; otherwise `ferridriver.config.ts` starts them.

- `FERRICHECK_E2E_API_PORT` (default `8080`) and `FERRICHECK_E2E_WEB_PORT` (default `3000`) say where the control plane and web app listen, so parallel stacks do not collide. Specs read every address through `e2e/stack.ts`.
- `FERRICHECK_E2E_MAIL_PORT` (default `2525`) is where `scripts/mail-sink.ts` accepts SMTP and serves received emails as JSON on the next port.
- The SAML spec signs in through Keycloak in Docker on the mail port plus six (`quay.io/keycloak/keycloak:26.4`, admin `admin`/`admin`), so the full run needs Docker.
- `FERRICHECK_E2E_DATABASE_URL` names the dedicated database for a started control plane (`DATABASE_URL` is deliberately ignored to protect your `.env` database).
- Specs import `test` and `expect` from `e2e/support.ts`, which cleans up organizations created by `signUp`.

```bash
FERRICHECK_E2E_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5440/ferricheck \
FERRICHECK_E2E_API_PORT=8095 FERRICHECK_E2E_WEB_PORT=3015 just e2e
```
