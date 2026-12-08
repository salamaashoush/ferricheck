# Historical Architecture & Design Notes

> [!NOTE]
> The documents in `docs/design/` are **historical design proposals, research notes, and architecture decision records** written while building ferricheck. They capture the reasoning behind subsystems, trade-offs explored along the way, and early prototypes — they are **not** a live specification of current behavior.

For current, verified behavior and operator documentation, read:

- **[`docs/ARCHITECTURE.md`](../ARCHITECTURE.md)** — up-to-date system architecture, database hot paths, execution model, alerting, SLOs, security, and crate boundaries.
- **[`docs/capabilities.md`](../capabilities.md)** — test-backed matrix of shipped capabilities across the UI, API, CLI, `ferricheck.toml`, MCP, and `ferridriver`.
- **[In-app Markdoc documentation](../../web/src/docs/content/index.md)** (served at `/docs` by the web app) — user guides, monitoring-as-code, CI, agents, and self-hosting runbooks.

## Contents

### Core Subsystems

- [`DESIGN.md`](DESIGN.md) — web UI design system, navigation model, and interaction patterns.
- [`agents.md`](agents.md) — built-in authoring and incident-response agent loop and approval gates.
- [`ai-era-checks-and-agents.md`](ai-era-checks-and-agents.md) — AI-native checks (`audit`, `heap`, `mcp`, `llm`, `webmcp`), `Kind::Task`, and in-band MCP session control.
- [`alerts.md`](alerts.md) — alert routing, severity fallbacks, escalation policies, on-call schedules, and deliveries.
- [`audit.md`](audit.md) — organization audit log, SIEM destinations, and retention.
- [`incidents.md`](incidents.md) — incident lifecycle, grouping, status pages, subscribers, and postmortems.
- [`locations.md`](locations.md) — private locations, runner keys, labels, concurrency caps, and project grants.
- [`onboarding.md`](onboarding.md) — first-run experience and workspace setup.
- [`projects.md`](projects.md) — multi-project boundaries, inheritance, check moves, and archiving.
- [`run-detail.md`](run-detail.md) & [`run-detail-research.md`](run-detail-research.md) — run timeline, waterfall, trace viewer, and failure evidence.
- [`sessions.md`](sessions.md) — live browser sessions (CDP, MCP, recorder) and cross-replica relay.
- [`suites.md`](suites.md) — CI test suites, matrix legs, flakiness tracking, muting, and PR feedback.
- [`tunnels.md`](tunnels.md) — outbound private-network tunnels, key rotation, and stream allowlists.
- [`variables.md`](variables.md) — environments, envelope-encrypted secrets, browser files, and external secret stores.
- [`worker-and-sessions-v2.md`](worker-and-sessions-v2.md) — runner worker pool, warm standby sandboxes, and session gateway design.

### Roadmaps & Research

- [`co-evolution-roadmap.md`](co-evolution-roadmap.md) — joint ferricheck + `ferridriver` roadmap notes.
- [`research.md`](research.md) — early product and protocol research.
- [`grid/`](grid/README.md) — execution grid, `ferridriver` capabilities, and market analysis.
- [`platform/`](platform/README.md) — platform audits, vendor comparisons, and reliability/agent research.
