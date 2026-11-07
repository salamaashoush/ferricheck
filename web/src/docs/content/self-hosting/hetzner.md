---
summary: From nothing to a running install on Hetzner Cloud, with encrypted backups, mail, DNS and a dead-man's switch.
---

The cheapest setup that holds up: the compose stack on one Arm server,
browser jobs on a second, encrypted backups on a Storage Box, mail through
an SMTP provider, Cloudflare for DNS, and an outside service that notices
when ferricheck goes quiet. Everything here runs from a checkout of the
release you deploy; `deploy/hetzner` holds the files.

## What you get

- **The control plane host**, a CAX21 (4 Arm vCPUs, 8 GB, 80 GB): Caddy
  with certificates from Let's Encrypt, two control plane replicas, the web
  app, Postgres with pgBackRest archiving every WAL segment, and RustFS for
  artifacts.
- **The runner host**, a CAX11 (2 vCPUs, 4 GB, 40 GB): a sandboxed runner
  that starts a container of the job image for every browser job.
- **A Storage Box** BX11 (1 TB) for the backups, encrypted on the host
  before they leave it, with its own snapshots.
- **Mail** through a provider on port 587. Hetzner blocks outgoing 25 and
  465 on cloud servers, and 587 is open.
- **DNS** at Cloudflare, DNS only.
- **healthchecks.io** watching the backups and a heartbeat from the
  platform, and an uptime service watching the public URL.

At Hetzner's prices of November 2026 (excluding VAT,
[cloud](https://www.hetzner.com/cloud/cost-optimized/),
[Storage Box](https://www.hetzner.com/storage/storage-box/)): CAX21
€10.99, CAX11 €6.49 and BX11 €3.20 a month, €20.68 in all; Hetzner
lists the server prices with an IPv4 address (€0.50 a month on its own)
and 20 TB of traffic. The mail, healthchecks.io and
uptime tiers below are free at this size.

## Sizing

Measured on the stack as deployed here, idle: Caddy 49 MiB, each control
plane replica 90 MiB, the web app 49 MiB, Postgres 254 MiB (with 128 MB of
shared buffers), RustFS 90 MiB, about 1.2 GB with the operating system. On
the CAX21 that leaves over 6 GB for Postgres's cache as the database grows
and for bursts, and the 80 GB disk holds the images (about 5 GB), the
database, the artifacts the retention settings keep, and up to 4 GiB of
WAL waiting for the Storage Box. A CAX11 would run it, with 40 GB of disk
filling first; Hetzner rescales a server in place with a reboot.

The runner takes about 40 MiB idle. A browser job or session holds one
browser, 170 to 365 MiB, in a container the sandbox caps at
`FERRICHECK_SANDBOX_MEMORY_MB` (2048 by default), and the runner keeps
`FERRICHECK_RUNNER_BROWSERS` (2) of them at once. On the CAX11's 4 GB that
is 2 × 1024 MiB with `FERRICHECK_SANDBOX_MEMORY_MB=1024`, so two jobs at
their limit and the runner fit beside the operating system; typical jobs
use a third of that. Add browser slots with a CAX21 (four at 1 GiB) or a
second runner host.

## Why the runner has a server of its own

The runner reaches the Docker socket, which is root on its host, and runs
the code every organization's browser checks bring, in containers that
share that host's kernel. On the control plane host a runner taken over,
or a job that escaped its container, would hold the database, the operator
key that opens every secret, and the backup keys. On a host of its own it
holds a location key, which the Locations page revokes. A runner's browsers
also take memory in bursts, which beside Postgres would make the database
the out-of-memory killer's choice. For €6.49 a month neither can happen,
and the runner host is the template for the regions that come later.

## Why Cloudflare stays DNS only

Proxied (orange cloud) traffic would meet limits ferricheck runs into
([Cloudflare's connection limits](https://developers.cloudflare.com/fundamentals/reference/connection-limits/),
[upload limits](https://developers.cloudflare.com/cache/concepts/default-cache-behavior/#upload-limits),
[WebSockets](https://developers.cloudflare.com/network/websockets/)):

- Requests are capped at 100 MB on the Free and Pro plans. A runner uploads
  artifacts up to 512 MiB (videos, traces, replays) through the public URL.
- Cloudflare closes WebSockets when it deploys its own code. Browser
  sessions' live view and CDP sockets, tunnel agents and session relays are
  long-lived WebSockets, so each Cloudflare release would cut them.
- A status page's custom domain is a CNAME to your hostname. Proxied, that
  sends the customer's name to Cloudflare, which refuses names your zone
  does not hold (error 1014 when theirs is on Cloudflare too) unless you
  pay for Cloudflare for SaaS; DNS only, Caddy issues its certificate on
  demand.
- Proxied, the origin's address still has to be published for those custom
  domains, so the proxy would hide nothing.

DNS only, Caddy terminates TLS and sees each client's address. If you
proxy later, Caddy must trust only Cloudflare's ranges: add
`trusted_proxies static` with the lists at
<https://www.cloudflare.com/ips-v4> and <https://www.cloudflare.com/ips-v6>
and `client_ip_headers CF-Connecting-IP` to a `servers :443` block in the
Caddyfile's global options, set SSL to Full (strict), and give custom
domains a DNS-only name to point at.

## Accounts

1. **Hetzner**: a Cloud project, and an API token with read and write for
   it (Security, API tokens). The `hcloud` CLI keeps it in a context.
2. **A Storage Box** BX11 in the same Hetzner account, in Falkenstein or
   Helsinki. In its settings turn on SSH support and External reachability,
   and automatic snapshots (daily, keeping all ten): a snapshot is made by
   Hetzner, so a host that is taken over cannot delete it with the
   Storage Box key it holds.
3. **Cloudflare** with your domain's zone.
4. **An SMTP provider** that accepts submission on 587 with STARTTLS:
   Amazon SES in eu-central-1 ($0.10 per 1000), Mailjet (free: 200 a
   day, EU hosted) or Mailgun's EU region (free: 100 a day) all do. Verify your sending domain there and note the SMTP user and
   password.
5. **healthchecks.io** (free: 20 checks): one project, and its ping key
   (Settings, Ping key).
6. **An uptime service** that probes a URL from outside: Better Stack
   (free: 10 monitors, every 3 minutes) or UptimeRobot (free: 50 monitors,
   every 5 minutes, commercial use allowed).
7. **GitHub**: the release's images are on ghcr.io. While the packages are
   private the hosts need a token with `read:packages` (a classic personal
   access token) to pull them.

## Secrets

Generate them on your own machine and keep them in your password manager,
as two notes holding whole files, `ferricheck.env` and `backup.env`:

```bash
openssl rand -base64 32   # FERRICHECK_SECRET_KEY, the operator key
openssl rand -hex 24      # POSTGRES_PASSWORD, STORAGE_PASSWORD, FERRICHECK_METRICS_TOKEN, one each
openssl rand -base64 48   # PGBACKREST_REPO1_CIPHER_PASS and RESTIC_PASSWORD, one each
```

`ferricheck.env` is `deploy/compose/.env.example` filled in: the version,
`FERRICHECK_DOMAIN`, `ACME_EMAIL`, the three secrets above,
`FERRICHECK_SMTP_URL` as `smtp://<user>:<password>@<host>:587?tls=required`
(user and password percent-encoded), `FERRICHECK_MAIL_FROM`,
`FERRICHECK_SIGNUP=invite`, `FERRICHECK_OPERATOR_ORG=ops` and
`FERRICHECK_OPERATOR_HEARTBEAT_URL`, which the dead-man's switch below
gives. `backup.env`:

```bash
STORAGEBOX_HOST=u123456.your-storagebox.de
STORAGEBOX_USER=u123456
STORAGEBOX_PORT=23
PGBACKREST_REPO1_CIPHER_PASS=...
RESTIC_PASSWORD=...
HC_PING_URL=https://hc-ping.com/<ping key>
```

Where each one lives, and what losing it costs:

- The operator key opens every organization's secrets; a database restored
  without the key that sealed it holds secrets nothing opens. The two
  backup passphrases decrypt the backups; without them the Storage Box
  holds noise. Keep both notes in the password manager and a second copy
  offline (printed, or on an encrypted drive in a safe), never on the
  Storage Box beside the backups they open. Record the date of each copy:
  after an operator key rotation, older backups need the key that was
  active when they were taken (Operator key rotation).
- The Storage Box's password and the Hetzner API token belong in the
  password manager too; the hosts hold neither.
- Each host's key for the Storage Box is made on the host and never leaves
  it; a new host makes its own and you install it with the Storage Box
  password.

## The servers

From the checkout of the release you deploy:

```bash
hcloud context create ferricheck          # paste the API token
hcloud ssh-key create --name ops --public-key-from-file ~/.ssh/id_ed25519.pub
hcloud firewall create --name ferricheck-controlplane --rules-file deploy/hetzner/firewall-controlplane.json
hcloud firewall create --name ferricheck-runner --rules-file deploy/hetzner/firewall-runner.json

deploy/hetzner/user-data controlplane ~/.ssh/id_ed25519.pub > controlplane.yaml
deploy/hetzner/user-data runner ~/.ssh/id_ed25519.pub > runner.yaml
hcloud server create --name ferricheck-1 --type cax21 --image ubuntu-24.04 --location fsn1 \
  --ssh-key ops --firewall ferricheck-controlplane --user-data-from-file controlplane.yaml
hcloud server create --name ferricheck-runner-fsn1 --type cax11 --image ubuntu-24.04 --location fsn1 \
  --ssh-key ops --firewall ferricheck-runner --user-data-from-file runner.yaml
```

`hcloud image list --type system --architecture arm` names the Ubuntu
image if `ubuntu-24.04` is refused. The user data (`deploy/hetzner/cloud-init.yaml`)
holds no secret, since any process on a server can read it from the
metadata service. What the first boot does:

- It makes the `ops` user with your key and passwordless sudo, and turns
  off root and password logins.
- It installs Docker from Docker's repository with `live-restore`, chrony
  with Hetzner's time servers, restic, and unattended upgrades for security
  fixes and Docker, rebooting at 04:30 UTC when a kernel needs it.
- It adds 2 GB of swap, opens SSH (and 80 and 443 on the control plane
  host) in ufw, and keeps containers away from the metadata service.
- It puts the deploy files in `/opt/ferricheck/current` and installs
  `ferricheck-host`, the units that run the stack, and the backup timers.

The Cloud Firewalls allow the same ports from outside; outgoing traffic is
open. Wait for it, then check:

```bash
ssh ops@<address> cloud-init status --wait
ssh ops@<address> 'sudo ferricheck-host help && systemctl is-enabled ferricheck'
```

If `cloud-init status` says `error`, `/var/log/cloud-init-output.log`
names the step; the first boot may have rebooted once for a new kernel.

## DNS

In Cloudflare, with the proxy off (grey cloud):

- `A` and `AAAA` records for `FERRICHECK_DOMAIN` to the control plane
  host's addresses (`hcloud server ip ferricheck-1`, and `-6`). The
  compose stack's network has IPv6 of its own, so Caddy sees each IPv6
  client's own address; on an IPv4-only network Docker would hand every
  IPv6 client over as one address, sharing one sign-in limit.
- A `CAA` record `0 issue "letsencrypt.org"` on the zone, if you keep one.
- The SPF, DKIM and DMARC records your SMTP provider gives for the domain
  of `FERRICHECK_MAIL_FROM`.

Check with `dig +short <domain>` that it resolves to the server before
starting the stack, since Caddy asks Let's Encrypt for the certificate at
once.

## The control plane

Put the two files on the host, log in to ghcr.io, and start:

```bash
ssh ops@<address> 'sudo install -m 600 /dev/stdin /etc/ferricheck/ferricheck.env' < ferricheck.env
ssh ops@<address> 'sudo install -m 600 /dev/stdin /etc/ferricheck/backup.env' < backup.env
ssh -t ops@<address> 'sudo docker login ghcr.io -u <github user>'   # the read:packages token
ssh ops@<address> 'sudo systemctl start ferricheck'
```

Delete the local copies of the two files afterwards. `systemctl start
ferricheck` runs `ferricheck-host up`: it pulls the release, builds the
Postgres image with pgBackRest, starts everything, waits for each service
to be healthy and checks that `https://<domain>/api/v1/auth/providers`
answers through Caddy, the web app and the replicas. `sudo ferricheck-host
compose ps` shows the services and `sudo ferricheck-host compose logs -f`
their logs.

Open `https://<domain>` and sign up: the first account is staff. Make the
operator's organization with the slug `ops`, and give it a route for
infrastructure alerts that is not email (Slack, a webhook or a pager), so
that an SMTP outage is still heard. As staff, under Admin, set its plan to
Enterprise so its checks can run every minute.

## Backups

```bash
ssh -t ops@<address> sudo ferricheck-host backup init
```

It makes the host's key for the Storage Box and shows the Storage Box's
host key fingerprint, which must match the one Hetzner publishes
([Storage Box SSH host keys](https://docs.hetzner.com/storage/storage-box/general)).
It then prints the command that installs the host's key, which asks for
the Storage Box password once; run it, then `backup init` again. That
creates the pgBackRest stanza and the restic repository, checks that WAL
reaches the archive, and takes the first base backup.

What runs from then on (`systemctl list-timers 'ferricheck*'`):

- WAL: every segment, as Postgres finishes it, and at least every minute
  (`archive_timeout`), compressed with zstd and encrypted with AES-256
  before it leaves the host. A restore reaches to within a minute of the
  loss. With the Storage Box away, segments queue on the host up to 4 GiB,
  then are dropped rather than fill the disk.
- 02:10 UTC, a full base backup with pgBackRest, kept 14 days with the WAL
  to replay onto it: any moment of the last two weeks can be restored.
- 03:10 UTC, a logical dump (`pg_dump`) into restic, and 03:40 UTC the
  artifact store's files into restic, each kept daily for 14 days, weekly
  for 8 weeks and monthly for a year. restic encrypts everything it
  writes.
- Every 15 minutes, `pgbackrest check`; on Sundays, `pgbackrest verify`
  and a check of a tenth of restic's data.

pgBackRest does the Postgres side because it archives WAL itself, checks
the Storage Box's host key, encrypts on the client, speaks SFTP and keeps
backups by age, with `check` and `verify` to prove the archive; restic does
the same for files and the dump, deduplicating them, and the Storage Box
supports it natively. `sudo ferricheck-host status` lists the base backups
and the snapshots.

**Stale backups.** Each job pings healthchecks.io at its start and its end,
as `ferricheck-backup-<job>`, and `/fail` with its output when it fails.
Create the checks with these periods and graces so that a missing ping
alerts: `ferricheck-backup-base`, `-dump` and `-files` 1 day and 2 hours;
`ferricheck-backup-wal` 15 minutes and 15 minutes; `ferricheck-backup-check`
7 days and 6 hours.

## The runner

As staff, add a public location (Falkenstein) under Locations, and a key
on its Keys tab. On the runner host, `/etc/ferricheck/ferricheck.env` takes
only:

```bash
FERRICHECK_VERSION=0.1.0
FERRICHECK_URL=https://<domain>
FERRICHECK_LOCATION_KEY=fcl_...
FERRICHECK_SANDBOX_MEMORY_MB=1024
```

Then `docker login ghcr.io` and `systemctl start ferricheck` as on the
control plane. The runner reaches the control plane through the public URL,
whose `/runner/` and `/tunnel/` paths Caddy sends to the replicas, pulls
the job image on its first job, and shows as online on the location.

## The dead-man's switch

In the `ops` organization, make one check whose passing proves the whole
platform: a browser check of `https://<domain>/sign-in` that expects the
Sign in button, every minute, from Falkenstein. In healthchecks.io make
`ferricheck-heartbeat` with a period of 5 minutes and a grace of 5, and
put its slug URL in `ferricheck.env`:

```bash
FERRICHECK_OPERATOR_HEARTBEAT_URL=https://hc-ping.com/<ping key>/ferricheck-heartbeat
```

then roll it out with `sudo ferricheck-host upgrade` (the current version
again, one replica at a time). Each scheduled pass of that check queues a
heartbeat in the alert outbox, which the notifier sends: healthchecks.io
hears from ferricheck only while the scheduler, the runner, recording runs
and delivering alerts all work (Watching ferricheck itself). Point
healthchecks.io's alerts somewhere other than this install.

In the uptime service, watch `https://<domain>/sign-in` for a 200 every
few minutes; it covers what the heartbeat cannot see from inside, such as
DNS or an expired certificate.

## First-day checks

- `https://<domain>` has a Let's Encrypt certificate:
  `curl -sI https://<domain> | head -1` answers 200 and `openssl s_client
  -connect <domain>:443 </dev/null | grep issuer` names Let's Encrypt.
- Sign-up and invitation emails arrive, from the right address, past the
  recipient's spam filter (SPF and DKIM pass in the message's headers).
- Your session under Account, Security shows your own address, not a
  private one: the client's address reaches the control plane. Sign in
  once over IPv4 and once over IPv6 (`curl -4` and `curl -6` to
  `https://<domain>/api/v1/auth/providers` show both paths answer), and
  both sessions list the address you came from.
- The runner is online and the `ops` check passes; `ferricheck-heartbeat`
  is up in healthchecks.io.
- `sudo ferricheck-host status` lists a base backup and two restic
  snapshots, and the backup checks in healthchecks.io are up after their
  first night.
- `ssh root@<address>` is refused, and `ssh -o PreferredAuthentications=password ops@<address>`
  too.
- Run the restore drill below once on a scratch server, now rather than
  on the day it matters.

## Changing a setting

Edit `/etc/ferricheck/ferricheck.env` (or `compose.local.yaml`, for
anything of your own that a new bundle must leave alone), then
`sudo ferricheck-host upgrade`: with no version it rolls the running
release out again, replica by replica, so the change costs no downtime.

## Upgrading and rolling back

From the checkout of the new release:

```bash
deploy/hetzner/user-data bundle | ssh ops@<address> sudo ferricheck-host install -
ssh ops@<address> sudo ferricheck-host upgrade 0.2.0
```

The bundle brings the release's compose files, Caddyfile and scripts (the
previous five stay in `/opt/ferricheck/releases`). `upgrade` pulls the new
images, runs the migrations with the new image, then replaces
`controlplane-1`, waits for it to be healthy, then `controlplane-2`, then
the web app, whose restart Caddy rides out by holding requests, then
anything else whose image or settings changed, and checks the public URL.
It stops at the first replica that does not come up, leaving the other
serving. Upgrade the runner hosts after, with the same two commands.

To roll back, run `upgrade` with the previous version, which it names when
it finishes. Migrations only expand (Upgrading), so the previous release
starts on the newer schema; the schema itself stays.

## Restoring

On the host that lost its data, or on a new one made as above with the two
files from the password manager:

```bash
sudo ferricheck-host restore-db "2026-11-07 14:30:00+00"   # or latest
sudo ferricheck-host restore-files                          # the newest snapshot
```

`restore-db` first sets up the host's access to the Storage Box, asking
you to install a new host's key. It then stops the replicas, puts back the
base backup taken before that moment, replays WAL up to it and promotes the
database. Last, it starts the stack, which applies any migrations the
backup predates, and takes a fresh base backup, since the restore began a
new timeline. `restore-files` puts back the artifact store's files; runs newer
than its snapshot say their files are missing. Then:

- sign in, and check an organization, its checks, their runs and an
  artifact (a screenshot or a trace) are there;
- run a check that uses a secret variable: it passing shows the operator
  key opened the restored secrets.

The timers carry on from the new base backup.

The drill on the stand-in of this setup restored to a moment between two
changes, and the change after it was gone while everything before it,
secrets and artifacts included, came back.
