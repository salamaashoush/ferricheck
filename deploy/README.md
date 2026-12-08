# Deploying ferricheck

Production and self-hosted deployment templates for ferricheck, using the published multi-arch (`linux/amd64`, `linux/arm64`) images on GitHub Container Registry:

- `ghcr.io/salamaashoush/ferricheck` — control plane (`ferricheck-server`), CLI, runner, and tunnel agent (`ferricheck`), bundled with `ferridriver v0.9.0`.
- `ghcr.io/salamaashoush/ferricheck-web` — TanStack Start SSR web app and `/docs` portal.
- `ghcr.io/salamaashoush/ferricheck-job` — hardened sandbox image ([`Dockerfile.sandbox`](../Dockerfile.sandbox)) for per-job browser isolation.

## Deployment Targets

| Directory | Best For | Stack |
|---|---|---|
| [`compose/`](compose/README.md) | Single-box self-hosting or single-host HA | `selfhost.yaml` (zero-config single box, also written by `ferricheck selfhost init --up`), `compose.yaml` (2 replicas + session gateway + RustFS + Caddy), and `runner.yaml` (Docker-sandboxed runner). |
| [`helm/ferricheck/`](helm/ferricheck/README.md) | Kubernetes clusters (`>= 1.29`) | Multi-replica control plane, optional session gateway, pre-upgrade migration Job, `restricted` Pod Security gVisor/Kata sandboxed runners, KEDA autoscaling, tunnel agents, ServiceMonitor, PrometheusRule, and Grafana dashboard. |
| [`hetzner/`](hetzner/README.md) | Hardened VPS production on Hetzner Cloud | Cloud-init provisioning, firewalls, `ferricheck-host` lifecycle CLI, 1Password secret injection (`deploy`), continuous encrypted Postgres WAL archiving via pgBackRest to Hetzner Storage Box, systemd backup timers, and end-to-end `smoke.sh`. |

## Self-Hosting Guides

Full operator documentation lives in [`web/src/docs/content/self-hosting/`](../web/src/docs/content/self-hosting/overview.md) (served at `/docs/self-hosting/overview`), covering configuration, key rotation, backup and restore, capacity benchmarks, failover, and disaster recovery.
