# `ferricheck-tunnel`

Outbound-only private-network tunnel agent binary (`ferricheck-tunnel`) and reusable client library for ferricheck.

## What It Provides

- **Multiplexed Outbound WebSocket Agent (`start`, `run`, `Agent`, `TunnelConfig`)** — connects out to the control plane over 1–8 long-lived sockets, enforces the intersection of the control plane's allowlist and the agent's local `--allow` list on resolved IPs (preventing DNS rebinding), sends graceful goodbyes on shutdown, and exposes `/healthz` and `/readyz` when `--health-addr` is set.
- **Standalone Binary (`ferricheck-tunnel`)** — slim operator binary with zero browser/runner or control-plane dependencies, plus a built-in `healthcheck` subcommand for container probes without `curl`.
- **Shared Library** — powers ephemeral developer tunnels (`ferricheck run --tunnel`, `ferricheck session open --tunnel`) and `ferricheck-runner tunnel`.

## Usage & Test

```bash
# Run a standalone tunnel agent
FERRICHECK_URL=https://ferricheck.example.com \
FERRICHECK_TUNNEL_KEY=fct_... \
ferricheck-tunnel --name office --allow '*.corp.example.com:443' --health-addr 127.0.0.1:9090

# Probe readiness inside a container
ferricheck-tunnel healthcheck --url http://127.0.0.1:9090/readyz

# Run unit tests
cargo test -p ferricheck-tunnel
```
