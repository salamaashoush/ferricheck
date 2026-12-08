# Deploying ferricheck

Production and self-hosted deployment templates for ferricheck, using the published multi-arch (`linux/amd64`, `linux/arm64`) slim multi-target images on GitHub Container Registry:

- `ghcr.io/salamaashoush/ferricheck-server` (~45 MB) — slim control plane (`ferricheck-server serve|gateway|migrate|keys|operator|healthcheck`), with no Chromium, ffmpeg, docker, or kubectl.
- `ghcr.io/salamaashoush/ferricheck-runner` (~220 MB) — sandboxed runner orchestrator (`ferricheck-runner`) with `docker` and `kubectl` CLIs (no Chromium or ffmpeg).
- `ghcr.io/salamaashoush/ferricheck-tunnel` (~25 MB) — minimal standalone outbound tunnel proxy (`ferricheck-tunnel`).
- `ghcr.io/salamaashoush/ferricheck-selfhost` (~1.4 GB) — all-in-one single-box server with embedded runner, Chromium, axe-core, ffmpeg, and `ferridriver v0.9.0`.
- `ghcr.io/salamaashoush/ferricheck-job` — hardened per-job browser sandbox ([`Dockerfile.sandbox`](../Dockerfile.sandbox)) with `ferricheck-sandbox`, `ferridriver v0.9.0`, Chromium, Firefox, WebKit, Lightpanda, and axe-core.
- `ghcr.io/salamaashoush/ferricheck-web` — TanStack Start SSR web dashboard and offline `/docs` portal (zero marketing bloat).
- `ghcr.io/salamaashoush/ferricheck-site` — standalone `ferricheck.com` marketing website ([`site/`](../site/README.md)).

To install the lean `ferricheck` CLI (or `ferricheck-runner` / `ferricheck-tunnel` / `ferricheck-server`) directly on a host from GitHub Releases with SHA-256 verification:

```bash
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh
```

## Deployment Targets

| Directory | Best For | Stack |
|---|---|---|
| [`compose/`](compose/README.md) | Single-box self-hosting or single-host HA | `selfhost.yaml` (zero-config single box, also written by `ferricheck selfhost init --up`), `compose.yaml` (2 replicas + session gateway + RustFS + Caddy), and `runner.yaml` (Docker-sandboxed runner). |
| [`helm/ferricheck/`](helm/ferricheck/README.md) | Kubernetes clusters (`>= 1.29`) | Multi-replica control plane, optional session gateway, pre-upgrade migration Job, `restricted` Pod Security gVisor/Kata sandboxed runners, KEDA autoscaling, tunnel agents, ServiceMonitor, PrometheusRule, and Grafana dashboard. |
| [`hetzner/`](hetzner/README.md) | Hardened VPS production on Hetzner Cloud | Cloud-init provisioning, firewalls, `ferricheck-host` lifecycle CLI, 1Password secret injection (`deploy`), continuous encrypted Postgres WAL archiving via pgBackRest to Hetzner Storage Box, systemd backup timers, and end-to-end `smoke.sh`. |

## Self-Hosting Guides

Full operator documentation lives in [`web/src/docs/content/self-hosting/`](../web/src/docs/content/self-hosting/overview.md) (served at `/docs/self-hosting/overview`), covering configuration, key rotation, backup and restore, capacity benchmarks, failover, and disaster recovery.
