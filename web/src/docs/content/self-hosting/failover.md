---
summary: A design for a standby control plane in a second location, what it costs, and how a failover would go. Not built yet.
---

The Hetzner deployment has one control plane host. Losing it costs the
time to make a new host and restore to it (Deploy on Hetzner, Restoring):
about an hour, and up to a minute of data, which is the archive's lag.
This page designs how to cut both, for when customers' contracts ask for
it. Nothing here is built yet.

## What fails and what it costs today

- **A replica or the web app**: the other replica and Caddy carry on; no
  failover is needed.
- **The host** (hardware, a kernel panic, a botched change): everything
  stops until it is back. Hetzner moves a server whose host failed;
  otherwise a new server and `restore-db latest`, with the Storage Box's
  archive, which loses at most the last minute.
- **The location** (Falkenstein, Nuremberg or Helsinki out): the same
  restore, onto a server in another location, once DNS points there.
- **The Storage Box** as well: the offsite dump, losing up to a day.

## The design: a warm standby

A second CAX21 in another `eu-central` location (Helsinki if the primary
is in Nuremberg) running the same stack with its replicas, web app and
Caddy stopped, and Postgres as a streaming replica of the primary's:

- **Replication.** Postgres streams WAL from the primary over a WireGuard
  tunnel between the two hosts (Hetzner's private networks do not span
  locations), with a replication slot so the primary keeps what the
  standby has not received, bounded by `max_slot_wal_keep_size` so a
  standby away for long cannot fill the primary's disk. The standby is
  made from a pgBackRest restore with `--type=standby`, so it needs no
  copy over the tunnel to start, and falls back to `restore_command`
  from the same archive whenever streaming lags. Asynchronous: a failover
  loses what the standby had not received, typically under a second.
- **Promotion: by hand, not Patroni.** Automatic failover needs a third
  vote to tell a dead primary from a cut link, or both sides promote
  (split brain), and for two hosts that is a third location running etcd
  or Consul and Patroni on both. For one primary the honest choice is
  manual promotion with a runbook: a person confirms the primary is gone,
  fences it (the Cloud Firewall closes 5432 and 443 on it, or it is
  powered off through the API), then promotes the standby
  (`pg_ctl promote`), starts its replicas, and moves traffic. Patroni
  earns its place with three Postgres nodes, when an automatic failover
  inside a minute is worth a third host.
- **Moving traffic.** A Floating IP cannot move between network zones,
  but can between `eu-central` locations
  ([Floating IPs](https://docs.hetzner.com/cloud/floating-ips/overview/)):
  point `FERRICHECK_DOMAIN`'s `A` and `AAAA` records at a Floating IPv4
  and IPv6 assigned to the primary, and failover reassigns them to the
  standby in one API call, no DNS change. Without them, DNS records with a
  60-second TTL do the same, slower for clients that cache longer.
  Caddy on the standby needs the certificates: keep its `caddy-data`
  volume in step with a daily copy, or let it issue again (Let's Encrypt
  allows five duplicate certificates a week).
- **Artifacts** are in Object Storage, in one location. The standby reads
  the same bucket; if the bucket's location is the one lost, artifacts
  written since the last offsite copy are missing until it is back, and
  runs show their files as missing rather than failing.
- **Runners and tunnels** reconnect to the public URL on their own once it
  answers again.

## What it costs

At November 2026 prices excluding VAT: the standby CAX21 €10.99 a month,
a Floating IPv4 €3.00 and a Floating IPv6 €1.00
([Floating IPs](https://docs.hetzner.com/cloud/floating-ips/overview/)),
and the WAL stream between two `eu-central` locations, which is internal
traffic and free ([billing FAQ](https://docs.hetzner.com/cloud/billing/faq/)):
about €15 a month, against the restore's hour. Patroni with a third
voting host adds a CAX11 (€6.49) and the work of running etcd.

## What has to be built

- `ferricheck-host standby <primary>`: WireGuard keys and peers, the
  pgBackRest standby restore, `primary_conninfo` and the slot.
- `ferricheck-host promote`: refuse unless the primary is fenced, promote,
  start the stack, reassign the Floating IPs, and take a base backup on the
  new timeline.
- A check of replication lag in Watching ferricheck itself, alerting when
  the standby falls behind.
- A drill on two Lima VMs: kill the primary mid-write, promote, count what
  was lost, and fail back.
