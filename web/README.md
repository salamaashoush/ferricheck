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
