# ferricheck-site

Standalone static marketing website for [ferricheck.com](https://ferricheck.com).

Built with Vite 8, React 19, TypeScript, and Tailwind CSS v4. Contains zero imports from `web/` and deploys independently as static files (Cloudflare Pages, Vercel, Netlify, S3/CDN, or Docker via `site/Dockerfile`).

## Development

```bash
cd site
bun install
bun run dev
```

The dev server starts at `http://localhost:4321`.

## Configuration

| Environment variable | Default | Purpose |
| --- | --- | --- |
| `VITE_APP_URL` | `https://app.ferricheck.com` | Control-plane / dashboard origin used for Sign in, Start free, plan signup CTAs, CLI install commands, MCP endpoints, and live `/api/v1/public/plans` pricing fetches |
| `VITE_DOCS_URL` | `https://app.ferricheck.com/docs` | Documentation portal base URL (can be set to `/docs` if reverse-proxied under `ferricheck.com/docs`) |
| `VITE_SITE_URL` | `https://ferricheck.com` | Canonical origin used for `<link rel="canonical">` and Open Graph URLs |

## Verification

```bash
bun run format
bun run check   # typecheck + oxlint --deny-warnings + oxfmt --check
bun run build
```

## Docker

```bash
docker build -t ferricheck-site \
  --build-arg VITE_APP_URL=https://app.ferricheck.com \
  --build-arg VITE_DOCS_URL=https://app.ferricheck.com/docs \
  site
docker run --rm -p 8080:8080 ferricheck-site
```
