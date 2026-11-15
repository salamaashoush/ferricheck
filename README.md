# ferricheck

Synthetic monitoring built on [ferridriver](https://github.com/salamaashoush/ferridriver).
HTTP, TCP, browser and heartbeat checks run on a schedule from public or
private locations; failures open incidents, alert Slack, PagerDuty, email or
webhooks, and show on public status pages. An LLM writes browser checks from a
plain-language goal and explains failures, but never runs in the scheduled
path.

- `crates/`: the Rust control plane (axum, Postgres) and runner, built as
  two binaries: `ferricheck`, the CLI people install, which also runs a
  private location's runners and tunnel agents (`crates/ferricheck`), and
  `ferricheck-server`, the control plane an operator runs
  (`crates/ferricheck-server`).
- `web/`: the web app (TanStack Start, shadcn/ui).
- `docs/ARCHITECTURE.md`: how the pieces fit and what keeps them fast.
- `web/src/docs/content/`: the documentation the web app serves at `/docs`:
  guides, monitoring as code, CI, agents and self-hosting.

## Run it locally

```bash
cp .env.example .env            # then set FERRICHECK_SECRET_KEY
just up                         # Postgres and Mailpit
just serve                      # ferricheck-server plus a runner in its process, :8080
cd web && bun install && bun run dev   # web app, :3000
```

Browser checks need a recent `ferridriver` binary (built from its repository;
the Dockerfile pins the commit) and its browsers (`ferridriver install chromium`). Set `ANTHROPIC_API_KEY` to
enable AI drafts and diagnosis.

## Test

```bash
just check
just test
just audit                      # cargo-deny and bun audit
cd web && bun run typecheck && bun run lint
```
