# `ferricheck-core`

Shared domain types, validation, assertion evaluation, wire protocols, and multiplexing primitives used across `ferricheck-server`, `ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-exec`, `ferricheck`, `ferricheck-sandbox`, and `ferricheck-load`.

## Modules

- **Check definitions & validation (`check.rs`, `audit.rs`, `heap.rs`, `mcp_check.rs`, `llm_check.rs`, `webmcp_check.rs`, `accessibility.rs`, `assertion.rs`)** — canonical schemas and validation rules for all 14 check kinds (`http`, `multistep`, `tcp`, `dns`, `ssl`, `browser`, `performance`, `accessibility`, `audit`, `heap`, `mcp`, `llm`, `webmcp`, `heartbeat`), shared identically between the API, `ferricheck.toml`, MCP, and runner.
- **Reliability & Security (`slo.rs`, `bot_auth.rs`, `tls.rs`, `policy.rs`, `net.rs`)** — multi-window multi-burn-rate SLO evaluation math, RFC 9421 Web Bot Auth Ed25519 HTTP message signing and JWK types, TLS/CA options, and IP/CIDR policy helpers.
- **Runner & Sandbox Wire Protocol (`protocol.rs`, `sandbox.rs`, `mux.rs`, `tunnel.rs`, `session.rs`, `suite.rs`, `visual.rs`)** — runner registration/claim/heartbeat/report payloads, binary stream multiplexer shared by tunnels, live browser sessions, and sandbox bridges, managed visual comparison & ignore-region masks, and trace/capture policies.
- **Tool & Documentation Metadata (`tool_doc.rs`, `trace.rs`, `stats.rs`)** — shared W3C trace context, percentile stats, and documented MCP tool shapes.

## Cargo Features

| Feature | Description |
|---|---|
| `openapi` | Derives `utoipa::ToSchema` on API-facing types (enabled by `ferricheck-server`). |
| `streams` | Async multiplexed byte-stream carrier over stdio pipes or TCP (`tokio`, `futures`, `tokio-util`; enabled by `ferricheck-sandbox`). |
| `websocket` | Implies `streams`; adds WebSocket tunnel/session client transport (`reqwest`, `tokio-tungstenite`; enabled by `ferricheck-runner` and `ferricheck-server`). |
| `shutdown` | Cross-platform `Ctrl-C` / `SIGTERM` graceful shutdown signal helper. |

## Test

```bash
cargo test -p ferricheck-core --all-features
```
