# Hetzner Cloud Deployment

Opinionated, production-hardened VPS deployment for running ferricheck on Hetzner Cloud using the slim multi-target GHCR images (`ferricheck-server`, `ferricheck-runner`, `ferricheck-job`, `ferricheck-web`) with encrypted continuous Postgres backups (pgBackRest -> Hetzner Storage Box), Hetzner Object Storage for artifacts, 1Password secret injection, zero-downtime release rollouts, and a full end-to-end smoke harness. Defaults to `FERRICHECK_EDITION=self-hosted` (set `FERRICHECK_EDITION=cloud` in `controlplane.env.op` when operating a commercial SaaS instance).

See the complete walkthrough in [`web/src/docs/content/self-hosting/hetzner.md`](../../web/src/docs/content/self-hosting/hetzner.md).

## Components

| File / Directory | Purpose |
|---|---|
| [`cloud-init.yaml`](cloud-init.yaml) & [`user-data`](user-data) | Provisions Ubuntu control-plane or runner hosts with Docker, systemd units, and `ferricheck-host`. |
| [`compose.hetzner.yaml`](compose.hetzner.yaml) | Compose override on top of [`../compose/compose.yaml`](../compose/compose.yaml): replaces local RustFS with external Object Storage, reloads Caddy in place, and runs [`postgres/Dockerfile`](postgres/Dockerfile) (`postgres:18` + pgBackRest). |
| [`deploy`](deploy) | Operator deploy script: verifies multi-arch GHCR images are published, renders `*.env.op` templates via `op inject` directly into `/etc/ferricheck/` (`0600`) over SSH, installs the release bundle, and rolls the stack. |
| [`ferricheck-host`](ferricheck-host) | On-host root management CLI (`install`, `up`, `upgrade`, `rollback`, `backup`, `restore`, `published`, `help`). |
| [`controlplane.env.op.example`](controlplane.env.op.example), [`runner.env.op.example`](runner.env.op.example), [`backup.env.op.example`](backup.env.op.example) | 1Password `op inject` environment templates for control planes, dedicated runner hosts, and encrypted Storage Box / offsite backups. |
| [`firewall-controlplane.json`](firewall-controlplane.json) & [`firewall-runner.json`](firewall-runner.json) | Hetzner Cloud firewall rules for control-plane (`80`/`443` + SSH) and runner (outbound-only + SSH) hosts. |
| [`systemd/`](systemd/ferricheck.service) | Boot service (`ferricheck.service`) plus pgBackRest base/WAL/dump/offsite/verification backup timers. |
| [`smoke.sh`](smoke.sh) & [`smoke/`](smoke/standins.yaml) | Full end-to-end verification suite on a disposable Linux VM testing Caddy IPv4/IPv6 routing, sandboxed browser checks, S3 uploads, and Storage Box + offsite restic backup/restore. |

## Deploying a Release

```bash
# Deploy a tagged release or 40-char commit SHA to a provisioned host
deploy/hetzner/deploy root@cp-1.example.com 0.1.0 \
  path/to/controlplane.env.op \
  path/to/backup.env.op
```
