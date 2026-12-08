# `ferricheck-runner`

The operator runner daemon binary (`ferricheck-runner`) and execution library powering `ferricheck-runner run`, `ferricheck-runner tunnel`, `ferricheck-runner healthcheck`, and `ferricheck-server serve --embedded-runner`. Runners make outbound connections only (HTTPS + WebSockets for live sessions and tunnels), so they can run behind corporate firewalls with zero open inbound ports.

## Architecture & Modules

- **Check Execution Engine ([`ferricheck-exec`](../ferricheck-exec/README.md))** — re-exported via `exec::*` and `secrets::*`, covering native network/API checks (`http`, `multistep`, `tcp`, `dns`, `ssl`, `mcp`, `llm`) and `ferridriver v0.9.0` browser checks (`browser`, `performance`, `accessibility`, `audit`, `heap`, `webmcp`).
- **Distributed Suites & Visual Baselines (`src/exec/suite.rs`, `src/exec/visual.rs`)** — sharded JS/TS and Gherkin BDD suite execution and managed screenshot comparisons with draw-to-mask regions.
- **Per-Job Egress Proxy (`src/egress.rs`)** — intercepts browser traffic to enforce private/loopback/link-local SSRF denials (unless `FERRICHECK_ALLOW_PRIVATE_TARGETS=true`) or route requests cleanly through a job's private tunnel.
- **Sandboxes & `StandbyPool` (`src/sandbox/`)** — isolates untrusted browser checks, suites, and sessions in single-use containers/pods (`FERRICHECK_SANDBOX=docker|podman|kubernetes`) with `--network none`, read-only root, dropped capabilities, resource limits, and [`ferricheck-sandbox`](../ferricheck-sandbox/README.md) as the loopback bridge.
- **Warm Worker Pool (`src/worker/`)** — manages long-lived `ferridriver worker` processes for `Isolation::Process` with transparent cold-CLI fallback.
- **Browser Sessions (`src/session/`)** — runs Chromium sessions for CDP, MCP, interactive recording, and the built-in agent, streaming live frames and diagnostics back through the control plane or session gateway.
- **Tunnel Agent ([`ferricheck-tunnel`](../ferricheck-tunnel/README.md))** — re-exported as `tunnel::*` and exposed via `ferricheck-runner tunnel`.

## Installing, Running & Testing

Install the prebuilt binary via `install.sh --bin ferricheck-runner` or deploy the slim multi-arch container image `ghcr.io/salamaashoush/ferricheck-runner` (~220 MB, bundles `docker` and `kubectl` for per-job sandboxing without Chromium or ffmpeg):

```bash
# Install the prebuilt runner binary from GitHub Releases (SHA-256 verified)
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh -s -- --bin ferricheck-runner

# Run a standalone runner joining a location
FERRICHECK_URL=http://localhost:8080 \
FERRICHECK_LOCATION_KEY=fcl_... \
ferricheck-runner run

# Probe readiness inside a container
ferricheck-runner healthcheck --url http://127.0.0.1:9465/readyz

# Run runner unit tests
cargo test -p ferricheck-runner
```

See [`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md#executing-work) and [`docs/capabilities.md`](../../docs/capabilities.md) for runner capabilities and sandbox guarantees.
