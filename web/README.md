# ferricheck web

The web app: TanStack Start (React, file routes, SSR) with shadcn/ui.

```bash
bun install
bun run dev          # http://localhost:3000, proxies /api and /ping to :8080
bun run typecheck
bun run lint
bun run build && bun run start
```

`FERRICHECK_API_URL` points the server-rendered pages, the proxy and the
session socket relay at the control plane. The built server reads it when it
starts, so one build serves any control plane, and refuses to start without
it; `bun run test:server` (after a build) checks both. The development
server defaults to `http://localhost:8080`.

API types come from the control plane: `just openapi` in the repository root
writes `src/api/openapi.json`, then `bun run api` regenerates
`src/api/schema.d.ts`. Add components with `bunx shadcn@latest add <name>`.

## End-to-end specs

`web/e2e` holds ferridriver specs that drive the production build against a
live control plane: `just e2e` from the repository root, or
`cd web/e2e && ferridriver test --no-inherit`. Servers already answering
are reused; otherwise `ferridriver.config.ts` starts them.

- `FERRICHECK_E2E_API_PORT` (default 8080) and `FERRICHECK_E2E_WEB_PORT`
  (default 3000) say where the control plane and the web app listen, so
  stacks running side by side do not collide. Specs read every address from
  these, through `e2e/stack.ts`.
- `FERRICHECK_E2E_MAIL_PORT` (default 2525) is where `scripts/mail-sink.ts`
  takes the control plane's email over SMTP; it lists what it got as JSON
  on the next port, so a spec can follow a link that only an email carries.
  A control plane that was already running sends its email elsewhere, so
  specs that read mail need the stack the config starts.
- The SAML spec signs in through Keycloak, which the config runs in Docker
  on the mail port plus six (`quay.io/keycloak/keycloak:26.4`, admin
  `admin`/`admin`), so the full run needs Docker.
- `FERRICHECK_E2E_DATABASE_URL` names the database a control plane started
  for the run uses. Specs sign up accounts and run checks, so without it,
  and with no control plane already answering, the run stops before writing
  anything. `DATABASE_URL` is deliberately not read: a developer's `.env`
  sets it for their own server.
- Specs take `test` and `expect` from `e2e/support.ts`, whose `test`
  deletes every organization `signUp` made once the spec ends. Runs share
  the database and the embedded runner's two browser slots, so a check a
  spec left scheduled would run on every later stack, and a new control
  plane queues all of them at once. A database that earlier runs filled
  that way is best recreated before the next run.

```bash
FERRICHECK_E2E_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5440/ferricheck \
FERRICHECK_E2E_API_PORT=8095 FERRICHECK_E2E_WEB_PORT=3015 just e2e
```
