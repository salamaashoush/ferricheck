# ferricheck Documentation

This directory holds engineering architecture documentation, the test-backed capability matrix, and historical design notes. End-user and operator guides live in the in-app Markdoc portal (`web/src/docs/content/`, served at `/docs` by the web app).

## Index

| Document | Purpose |
|---|---|
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | System architecture: processes, Postgres 18 hot paths & 6 baseline migrations, all 14 check kinds, execution & sandboxes, suites, visual regression, SLOs, Change Events, Web Bot Auth, sessions, built-in agent, tunnels, alerting, SIEM audit streaming, Staff Instance Admin, `FERRICHECK_EDITION`, slim images, and all 9 workspace crates. |
| [`capabilities.md`](capabilities.md) | Every shipped capability across the check form, REST API, `ferricheck.toml`, CLI, Terraform, `/mcp`, and `ferridriver v0.9.0`, paired with the integration test that verifies it. |
| [`design/`](design/README.md) | Historical architecture decision records, subsystem designs, and research notes from development. |

## In-App Documentation Portal (`/docs`)

The web app builds and serves user-facing Markdoc documentation (plus `/docs/llms.txt` and `/docs/llms-full.txt` for coding agents) from [`web/src/docs/content/`](../web/src/docs/content/index.md):

- **Get started** — [`web/src/docs/content/get-started/`](../web/src/docs/content/get-started/introduction.md): introduction, quickstart, core concepts, monitoring from code, and driving ferricheck with an agent.
- **Monitor** — [`web/src/docs/content/monitor/`](../web/src/docs/content/monitor/checks.md): all 14 check kinds (`http`, `multistep`, `tcp`, `dns`, `ssl`, `browser`, `performance`, `accessibility`, `audit`, `heap`, `mcp`, `llm`, `webmcp`, `heartbeat`), visual testing, browser sessions, built-in agent, private locations, tunnels, and variables.
- **Automate** — [`web/src/docs/content/automate/`](../web/src/docs/content/automate/monitoring-as-code.md): `ferricheck.toml`, CI checks & test suites, OIDC CI federation, Terraform provider, scripting, and MCP agents.
- **Respond** — [`web/src/docs/content/respond/`](../web/src/docs/content/respond/alerts.md): alert routes, escalations, on-call schedules, incidents, multi-window SLOs, change events, status pages, webhooks, reports, and share links.
- **Administer** — [`web/src/docs/content/administer/`](../web/src/docs/content/administer/single-sign-on.md): OIDC/SAML SSO, SCIM 2.0, custom RBAC roles, MFA/passkeys, Web Bot Auth (RFC 9421), audit log & SIEM destinations, network allowlists, and data controls.
- **Self-hosting** — [`web/src/docs/content/self-hosting/`](../web/src/docs/content/self-hosting/overview.md): Docker Compose, Kubernetes Helm, Hetzner deployment, runner sandboxes, configuration, key rotation, backup/restore, capacity benchmarks, failover, and disaster recovery.
- **Reference** — [`web/src/docs/content/reference/`](../web/src/docs/content/reference/api.md): generated OpenAPI, CLI (`ferricheck` & `ferricheck-server`), `ferricheck.toml`, and `/mcp` tool references (regenerated via `just generate`).
