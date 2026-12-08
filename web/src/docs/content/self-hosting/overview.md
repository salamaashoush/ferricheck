---
summary: The pieces of an install: the control plane, embedded or distributed runners, the web app, Postgres, AI providers and MCP workflows.
---

- **Control plane**: `ferricheck-server serve` (`ghcr.io/salamaashoush/ferricheck-server`, ~45 MB — no Chromium, ffmpeg, docker, or kubectl). Stateless apart from Postgres
  and the artifact store, so run as many replicas as you like; background
  work is shared between them. For a single-box self-hosted install, use
  `ghcr.io/salamaashoush/ferricheck-selfhost` (~1.4 GB, built with `--features embedded-runner` + Chromium + `ferridriver v0.9.0`) and pass
  `ferricheck-server serve --embedded-runner` to run a local runner inside
  the control plane process (as `deploy/compose/selfhost.yaml` does).
  `FERRICHECK_ROLE=api` makes a replica serve requests only.
  `ferricheck-server` also applies the 6 squashed domain baseline Postgres 18
  migrations (`migrate`), probes health (`healthcheck`), and holds the commands
  that need the database and the operator keys; [its reference](/docs/server)
  lists them.
- **Runners & Tunnel Agents**: `ferricheck-runner run` (`ghcr.io/salamaashoush/ferricheck-runner`, ~220 MB, with `docker` and `kubectl` for per-job sandboxing and no Chromium/ffmpeg) runs one or more private or public-pool workers per location; `ferricheck-tunnel` (`ghcr.io/salamaashoush/ferricheck-tunnel`, ~25 MB) is a lightweight standalone outbound tunnel proxy (also available via `ferricheck-runner tunnel`). Developers and CI install the lean `ferricheck` CLI (`install.sh`), which links neither the control plane nor the operator runner daemon. Browser, performance, accessibility, audit, heap and WebMCP checks run on `ferridriver v0.9.0` and Chromium/axe-core (either inside `ghcr.io/salamaashoush/ferricheck-job` sandboxes or directly on non-sandboxed private runners); HTTP, multistep, TCP, DNS, SSL, heartbeat, MCP and LLM checks run without a browser. A runner without axe-core reports an accessibility run as a platform error, not judged and retried at another location, rather than failing the check. Runners and tunnel agents only make outbound HTTPS/WebSocket connections to the control plane.
- **Web app**: `ghcr.io/salamaashoush/ferricheck-web` (`web/`), with `FERRICHECK_API_URL` pointing at the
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
  not served. The web app serves only the authenticated dashboard, public status
  pages, and offline `/docs` portal with zero marketing bloat (freeing org slugs
  like `security`, `product`, `legal`, and `pricing` for self-hosters); the
  public `ferricheck.com` marketing website lives in its own decoupled `site/`
  package (`ghcr.io/salamaashoush/ferricheck-site`).
- **Self-hosted vs cloud mode**: every self-hosted install runs unrestricted
  with no plan limits or paywalls under `FSL-1.1-ALv2` by default
  (`FERRICHECK_EDITION=self-hosted`, which disables billing routes/loops and
  refuses to boot if `STRIPE_*` variables are set). Setting
  `FERRICHECK_EDITION=cloud` enables commercial plan tiers, `organization_billing`,
  and Stripe billing; see [Billing with Stripe](/docs/self-hosting/billing).
- **Slim multi-arch GHCR images**: every image (`ferricheck-server`,
  `ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-selfhost`,
  `ferricheck-job`, `ferricheck-web`, and `ferricheck-site`) is published for
  `linux/amd64` and `linux/arm64`; `ferridriver v0.9.0` installs the browser
  build matching the architecture.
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
