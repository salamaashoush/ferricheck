# `ferricheck-sandbox`

The lightweight container-side binary built into [`Dockerfile.sandbox`](../../Dockerfile.sandbox) (`ghcr.io/salamaashoush/ferricheck-job`). It is never invoked directly by end users; [`ferricheck-runner`](../ferricheck-runner/README.md) launches it as the entrypoint of every sandboxed browser job container or Kubernetes pod.

## Subcommands

- `ferricheck-sandbox bridge --listen <addr> [--deadline <secs>] [--accept <addr>]` — runs as the sandbox's main process.
  - **Docker / Podman (`--network none`):** binds the loopback egress-proxy port and multiplexes every outbound connection from `ferridriver` over `stdin`/`stdout` to the runner's egress proxy, which enforces private-network SSRF rules or routes traffic through a tunnel. Also accepts inward loopback streams from the runner for live CDP/MCP browser sessions.
  - **Kubernetes (`--accept`):** accepts a single token-authenticated TCP pipe (`FERRICHECK_SANDBOX_TOKEN`) from the runner pod under a strict `NetworkPolicy` that blocks all other pod egress.
  - Terminates the container immediately when the runner pipe closes or `--deadline` expires.
- `ferricheck-sandbox exec [--dir <path>] <program> [args...]` — reads NUL-delimited environment variables from `stdin`, strips `FERRICHECK_SANDBOX_TOKEN`, and replaces itself (`exec`) with `program` (typically `ferridriver`) so job secrets never appear in `ps`, `/proc`, or container inspect output.

## Build & Test

```bash
# Build the sandbox job image locally (tagged ferricheck-job:dev)
just sandbox-image

# Run unit tests
cargo test -p ferricheck-sandbox
```
