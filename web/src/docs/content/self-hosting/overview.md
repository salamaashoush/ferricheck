---
summary: The pieces of an install: the control plane, embedded or distributed runners, the web app, Postgres, AI providers and MCP workflows.
---

- **Control plane**: `ferricheck-server serve`. Stateless apart from Postgres
  and the artifact store, so run as many replicas as you like; background
  work is shared between them. For a single-box self-hosted install, pass
  `ferricheck-server serve --embedded-runner` to run a local runner inside
  the control plane process (as `deploy/compose/selfhost.yaml` does).
  `FERRICHECK_ROLE=api` makes a replica serve requests only.
  `ferricheck-server` also applies the migrations and holds the commands that
  need the database and the operator keys; [its reference](/docs/server)
  lists them.
- **Runners**: `ferricheck runner`, one or more per location: the same
  `ferricheck` binary people install as the CLI, which carries nothing of the
  control plane. They need
  `ferridriver` and a browser for browser, performance, accessibility, audit,
  heap and WebMCP checks, and axe-core (`ferridriver install axe`) for
  accessibility checks; HTTP, multistep, TCP, DNS, SSL, heartbeat, MCP and
  LLM checks run without a browser. The image has all three. A runner without
  axe-core reports an
  accessibility run as a platform error, not judged and retried at another
  location, rather than failing the check. Runners only make outbound HTTPS
  requests to the control plane.
- **Web app**: the `web/` image, with `FERRICHECK_API_URL` pointing at the
  control plane. It serves `/llms.txt` and `/llms-full.txt` directly, proxies
  `/api`, `/ping`, `/mcp` and the OAuth metadata under `/.well-known/`, and
  relays a browser session's live
  view and CDP socket from `/sockets/sessions/{org}/{project}/{id}`, so put
  the web app on the public hostname, with `/runner/` and `/tunnel/` going to
  the control plane for runners and tunnel agents outside your network (a
  private location's), as `deploy/compose`'s Caddyfile and the Helm chart's
  Ingress do. The server reads `FERRICHECK_API_URL` when it starts, not when
  the image is built, so one image serves any control plane; it refuses to
  start without it rather than guess one. Give it `FERRICHECK_PUBLIC_URL` as
  well, the same origin the control plane has, so it can tell its own
  address from a status page's custom domain; without it, custom domains are
  not served.
  `FERRICHECK_SITE=true` turns on the hosted product's public site: a landing
  page at `/` for visitors who are not signed in, product pages,
  `/sitemap.xml` and `/robots.txt`. Leave it unset on your own install,
  where `/` goes to sign-in.
- **Self-hosted vs cloud mode**: every self-hosted install runs unrestricted
  with no plan limits or paywalls by default. `FERRICHECK_PLANS_ENABLED`
  auto-detects from `STRIPE_SECRET_KEY` (off when Stripe is unset; on with
  zero extra config when Stripe is configured on a `cloud`-enabled build).
  Build with `--build-arg CARGO_FEATURES=otel` to strip the `cloud` billing
  layer from the binary altogether; see [Billing with Stripe](/docs/self-hosting/billing).
- The `ferricheck` image holds both binaries and runs `ferricheck-server
  serve` unless told otherwise; runners and tunnel agents run `ferricheck`
  from the same image. The images run browser checks on `linux/amd64` and
  `linux/arm64`; ferridriver installs the Chromium build for the
  architecture.
- **Postgres** 18 or newer (the schema uses `uuidv7()`), and a local volume
  (`file:///...`) or an S3-compatible bucket for artifacts.

## Quick path to a running install

- **Single-box Docker Compose** (`deploy/compose/selfhost.yaml`): Postgres,
  the control plane with `--embedded-runner`, and the web app—no S3 bucket or
  SMTP server required. See [Deploying](/docs/self-hosting/deploying).
- **AI & multi-provider LLMs**: configure server-wide Anthropic, Amazon
  Bedrock, or any OpenAI-compatible endpoint (OpenAI, Ollama, vLLM,
  OpenRouter, LiteLLM) via `FERRICHECK_AI_PROVIDER`, `FERRICHECK_AI_BASE_URL`,
  `FERRICHECK_AI_API_KEY`, and `FERRICHECK_AI_MODEL`, or configure
  per-organization BYOK providers (Anthropic, OpenAI-compatible, or Amazon
  Bedrock) in **Settings → AI**. See [Configuration](/docs/self-hosting/configuration).
- **Agentic workflows**: point MCP clients at
  `/mcp/{org}/{project}?toolsets=triage&compact=true` for a 66–95% smaller
  tool-list token footprint, read run, session, agent and incident evidence
  via 6 MCP resource templates (`ferricheck://runs/{run_id}/context`,
  `/network`, `/artifacts/{name}`, `ferricheck://sessions/{session_id}/evidence`,
  `ferricheck://agent-runs/{run_id}/transcript`, and
  `ferricheck://incidents/{incident_id}`), invoke 5 built-in MCP prompts
  (`triage-incident`, `author-browser-check`, `draft-postmortem`,
  `heal-flaky-suite`, `audit-webmcp-site`), discover endpoints at `/llms.txt`,
  and run checks offline with `ferricheck test --local`. See
  [Agents and MCP](/docs/automate/agents).
