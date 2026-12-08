---
summary: Day to day on a Hetzner install, logs, health, psql, disk and memory, and the commands for an incident.
---

Everything here runs on the host as `ops`, through `ferricheck-host`,
which runs `docker compose` on the host's project with its files. Staff
operators can also inspect live platform health directly from the web app's
**Instance Admin** hub at `/{org}/admin`.

## Staff Instance Admin diagnostics hub

Any account granted staff (`ferricheck-server operator grant <email> --staff`)
can open `/{org}/admin` in the web app (backed by `GET /api/v1/admin/diagnostics`)
for a live operational overview without SSHing into the host:

- **Runtime & database**: server version and build SHA, live Postgres query
  latency (`dbLatencyMs`), applied migration count and latest migration version.
- **Platform configuration**: active artifact storage backend (`s3`, `file`,
  or `memory`), email delivery mode, AI provider configuration status, signup
  mode, and SSRF egress policy state (`allowPrivateEgress` and custom allow/deny
  rules).
- **Fleet & workload**: online vs. total runners, queued and running jobs,
  plus total organizations, projects, checks, SLOs, and open incidents,
  alongside organization management.

## Day to day

- **Health**: `sudo ferricheck-host compose ps` lists every service with
  its health; `sudo ferricheck-host status` adds the base backups and the
  restic snapshots. `systemctl list-timers 'ferricheck*'` shows when each
  backup last ran and runs next, and healthchecks.io says whether it
  succeeded.
- **Logs**: `sudo ferricheck-host compose logs -f --since 1h controlplane-1`
  (or `controlplane-2`, `web`, `caddy`, `postgres`, `runner`); a backup
  job's in `journalctl -u ferricheck-backup@dump --since today`. Docker
  keeps each container's log in five files of 20 MB.
- **psql**, through an SSH tunnel, since Postgres listens only on the
  stack's network:

  ```bash
  ssh -t ferricheck-1 sudo ferricheck-host compose exec postgres psql -U ferricheck
  ```

  or, for a client on your own machine, publish it on the host's loopback
  in `/etc/ferricheck/compose.local.yaml` (`ports: ["127.0.0.1:5432:5432"]`
  under `postgres`, then `sudo ferricheck-host upgrade`) and tunnel to it:

  ```bash
  ssh -N -L 5432:127.0.0.1:5432 ferricheck-1 &
  psql "postgres://ferricheck@127.0.0.1:5432/ferricheck"
  ```

- **Disk**: `df -h /` and `docker system df`. Every upgrade leaves the
  previous release's images behind, which a rollback needs; prune only
  what is older:

  ```bash
  sudo docker image prune --force --filter "until=168h"
  ```

  The previous five deploy bundles stay in `/opt/ferricheck/releases`,
  and WAL waiting for the Storage Box in the `pgbackrest-spool` volume
  (4 GiB at most).

- **Memory**: `free -h`, `swapon --show`, and `docker stats --no-stream`
  for each service against its ceiling (Deploy on Hetzner, Sizing).
  `dmesg -T | grep -i oom` names anything the kernel stopped.

## In an incident

- **The site is down.** `sudo ferricheck-host compose ps`; a service not
  healthy has its reason in `compose logs --tail 100 <service>`. `sudo
  systemctl start ferricheck` starts whatever stopped; `sudo
  ferricheck-host upgrade` (no version) recreates the replicas one at a
  time. Caddy's own state: `curl -sI https://<domain>/login` from
  outside, and `compose logs caddy | grep -i error` for certificates.
- **A bad release.** Deploy the previous version (Upgrading and rolling
  back); `/etc/ferricheck/previous-version` names it.
- **The database.** `compose exec postgres psql -U ferricheck -c "select
  pid, now() - query_start, state, query from pg_stat_activity order by 2
  desc nulls last limit 10"` shows what holds it; `select
  pg_cancel_backend(<pid>)` ends one query. A full disk stops it:
  `df -h /`, then the spool (the Storage Box unreachable) or the images.
- **Mail stopped.** Sign-up and alert emails wait in the outbox and retry;
  `compose logs controlplane-1 | grep -i smtp` names the provider's answer.
  The `ops` organization's non-email route keeps the operator told.
- **No heartbeat.** healthchecks.io alerting on `ferricheck-heartbeat`
  means a scheduled pass of the `ops` check has not been recorded: the
  runner (`compose logs runner` on its host), the scheduler, or delivery.
  The location's page shows whether the runner is online.
- **A host taken over.** Revoke its location key (runner) or rotate the
  operator key and every credential in the 1Password item (control plane),
  make a new host, deploy, and restore; the offsite copy cannot have been
  deleted with the host's key.
- **Lost data.** Deploy on Hetzner, Restoring.
