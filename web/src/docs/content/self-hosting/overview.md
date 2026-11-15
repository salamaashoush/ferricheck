---
summary: The pieces of an install: the control plane, runners, the web app, Postgres and the artifact store.
---

- **Control plane**: `ferricheck-server serve`. Stateless apart from Postgres
  and the artifact store, so run as many replicas as you like; background
  work is shared between them. `FERRICHECK_ROLE=api` makes a replica serve
  requests only. `ferricheck-server` also applies the migrations and holds
  the commands that need the database and the operator keys; [its
  reference](/docs/server) lists them.
- **Runners**: `ferricheck runner`, one or more per location: the same
  `ferricheck` binary people install as the CLI, which carries nothing of the
  control plane. They need
  `ferridriver` and Chromium for browser, performance and accessibility
  checks, and axe-core (`ferridriver install axe`) for accessibility checks;
  the image has all three. A runner without axe-core reports an
  accessibility run as a platform error, not judged and retried at another
  location, rather than failing the check. Runners only make outbound HTTPS
  requests to the control plane.
- **Web app**: the `web/` image, with `FERRICHECK_API_URL` pointing at the
  control plane. It proxies `/api`, `/ping`, `/mcp` and the OAuth metadata
  under `/.well-known/`, and relays a browser session's live view and CDP
  socket from `/sockets/sessions/{org}/{project}/{id}`, so put the web app
  on the public hostname, with `/runner/` and `/tunnel/` going to the
  control plane for runners and tunnel agents outside your network (a
  private location's), as `deploy/compose`'s Caddyfile and the Helm
  chart's Ingress do. The server reads `FERRICHECK_API_URL` when it starts, not when
  the image is built, so one image serves any control plane; it refuses to
  start without it rather than guess one. Give it `FERRICHECK_PUBLIC_URL` as
  well, the same origin the control plane has, so it can tell its own
  address from a status page's custom domain; without it, custom domains are
  not served.
  `FERRICHECK_SITE=true` turns on the hosted product's public site: a landing
  page at `/` for visitors who are not signed in, product pages,
  `/sitemap.xml` and `/robots.txt`. Leave it unset on your own install,
  where `/` goes to sign-in.
- The `ferricheck` image holds both binaries and runs `ferricheck-server
  serve` unless told otherwise; runners and tunnel agents run `ferricheck`
  from the same image. The images run browser checks on `linux/amd64` and
  `linux/arm64`; ferridriver installs the Chromium build for the
  architecture.
- **Postgres** 18 or newer (the schema uses `uuidv7()`), and an S3-compatible
  bucket or a volume for artifacts.
