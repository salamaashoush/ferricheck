---
summary: From nothing to a running install on Hetzner Cloud, with encrypted backups in two places, mail, DNS and a dead-man's switch.
---

The cheapest setup that holds up: the compose stack on one Arm server,
browser jobs on a second, artifacts in Hetzner Object Storage, encrypted
backups on a Storage Box and a second copy at another provider that the
hosts cannot delete, mail through an SMTP provider, Cloudflare for DNS,
and an outside service that notices when ferricheck goes quiet. Every
secret lives in 1Password and reaches a host only when you deploy.
`deploy/hetzner` holds the files.

## What you get

- **The control plane host**, a CAX21 (4 Arm vCPUs, 8 GB, 80 GB): Caddy
  with certificates from Let's Encrypt, two control plane replicas, the web
  app, and Postgres with pgBackRest archiving every WAL segment.
- **The runner host**, a CAX11 (2 vCPUs, 4 GB, 40 GB): a sandboxed runner
  that starts a container of the job image for every browser job.
- **Hetzner Object Storage**, one bucket for the artifacts (traces, videos,
  screenshots, suite files), which runners anywhere upload to directly.
- **A Storage Box** BX11 (1 TB) for Postgres's continuous archive and the
  nightly dump, encrypted on the host before they leave it, with its own
  snapshots.
- **An offsite bucket** at Backblaze B2 with object lock: the nightly dump
  and every artifact, encrypted, under a key that cannot delete.
- **Mail** through a provider on port 587. Hetzner blocks outgoing 25 and
  465 on cloud servers, and 587 is open.
- **DNS** at Cloudflare, DNS only.
- **healthchecks.io** watching the backups and a heartbeat from the
  platform, and an uptime service watching the public URL.

At the providers' prices of November 2026, excluding VAT: CAX21 €10.99
and CAX11 €6.49 a month
([cost-optimized](https://www.hetzner.com/cloud/cost-optimized/)), each
with an IPv4 address and 20 TB of traffic; Object Storage €6.49 a month
with 1 TB stored and 1 TB of egress included, then about €6.47 a TB
stored and €1.00 a TB out
([Object Storage](https://www.hetzner.com/storage/object-storage/));
BX11 €3.20 ([Storage Box](https://www.hetzner.com/storage/storage-box/));
B2 $6.95 a TB a month with no minimum
([B2 pricing](https://www.backblaze.com/cloud-storage/pricing)). About
€27 a month in all at the start. Hetzner listed the Arm types as available
in Nuremberg and Helsinki when this was written, and some types as
temporarily unavailable: `hcloud server-type describe cax21` names the
locations that have one today. The mail, healthchecks.io and uptime tiers
below are free at this size.

## Sizing

Measured on this stack (Ubuntu 24.04 on Arm, the images of the release),
idle and under a burst of six browser checks run three times at once and a
40-test suite, as memory in use without the page cache it can give back:

- Postgres 300 MiB idle, 440 MiB at the peak, with 128 MB of shared
  buffers.
- Each control plane replica 90 MiB idle, 120 MiB at the peak.
- The web app 50 MiB, 75 MiB at the peak.
- Caddy 70 MiB idle, 270 MiB while artifacts streamed through it.
- On the runner host, the runner 80 MiB idle and 200 MiB with two browser
  jobs; each job 330 MiB at its peak and 1.7 cores for a moment, two at
  once 650 MiB.

Every service has a ceiling for when something runs away, not a measure
of what it uses (`deploy/compose/compose.yaml`): Postgres 2 GiB, each
replica 1 GiB, the web app and Caddy 512 MiB each, the migration 512 MiB
while it runs, together under 5 GiB of the CAX21's 8. The backup jobs run
in containers of their own, 1 GiB and one CPU for the dump and 512 MiB and
one CPU for the offsite copy, so a backup cannot starve the replicas.
When the host runs short anyway, `oom_score_adj` decides who goes first:
the backup jobs (500), then the web app (200) and the replicas, Caddy
(-500), and Postgres (-900) last, since everything else waits on it and
it is the slowest to come back. The smoke test makes the web app run away
and checks that the kernel stops it at its ceiling while Postgres keeps
running.

The 80 GB disk holds the images (about 5 GB for the current and the
previous release), the database, up to 4 GiB of WAL waiting for the
Storage Box, the night's dump, and the logs (100 MB a container at most).
Artifacts are in the bucket, so they no longer compete with the database
for the disk. A CAX11 would run it with the same ceilings minus a
gigabyte; Hetzner rescales a server in place with a reboot.

On the runner host the runner has a 512 MiB ceiling and `oom_score_adj`
-500. A browser job or session holds one browser in a container the
sandbox caps at `FERRICHECK_SANDBOX_MEMORY_MB` (2048 by default) and starts
with `oom_score_adj` 500, so the kernel stops a job's browser before the
runner that holds every job. The runner keeps `FERRICHECK_RUNNER_BROWSERS`
(2) of them at once. On the CAX11's 4 GB that is 2 × 1024 MiB with
`FERRICHECK_SANDBOX_MEMORY_MB=1024`, so two jobs at their limit and the
runner fit beside the operating system with room for the page cache;
typical jobs use a third of that. Add browser slots with a CAX21 (four at
1 GiB) or a second runner host.

## Why the runner has a server of its own

The runner reaches the Docker socket, which is root on its host, and runs
the code every organization's browser checks bring, in containers that
share that host's kernel. On the control plane host a runner taken over,
or a job that escaped its container, would hold the database, the operator
key that opens every secret, and the backup keys. On a host of its own it
holds a location key, which the Locations page revokes. A runner's browsers
also take memory in bursts, which beside Postgres would make the database
the out-of-memory killer's choice. For €6.49 a month neither can happen,
and the runner host is the template for the regions that come later
([Add a region](/docs/self-hosting/regions)).

## Why Cloudflare stays DNS only

Proxied (orange cloud) traffic would meet limits ferricheck runs into
([Cloudflare's connection limits](https://developers.cloudflare.com/fundamentals/reference/connection-limits/),
[upload limits](https://developers.cloudflare.com/cache/concepts/default-cache-behavior/#upload-limits),
[WebSockets](https://developers.cloudflare.com/network/websockets/)):

- Requests are capped at 100 MB on the Free and Pro plans. A runner that
  cannot reach the bucket uploads artifacts up to 512 MiB (videos, traces,
  replays) through the public URL.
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

Existing accounts serve as they are; what matters is that ferricheck's
keys reach ferricheck's resources and nothing else.

1. **Hetzner**: a Cloud project of its own for ferricheck (Cloud Console,
   Projects), even in an account that runs other work. API tokens and
   Object Storage keys belong to a project and reach every resource in it
   ([Object Storage FAQ](https://docs.hetzner.com/storage/object-storage/faq/buckets-objects)),
   so a project apart keeps ferricheck's keys away from the rest. Make an
   API token with read and write for it (Security, API tokens); the
   `hcloud` CLI keeps it in a context.
2. **A Storage Box** BX11 in the same account, in the location of the
   control plane. In its settings turn on SSH support and External
   reachability, and automatic snapshots (daily, keeping all ten): a
   snapshot is made by Hetzner, so a host that is taken over cannot delete
   it with the Storage Box key it holds.
3. **Hetzner Object Storage** in the ferricheck project: a bucket in the
   control plane's location (`ferricheck-artifacts-<something unique>`),
   private, without object lock; a lifecycle rule that removes incomplete
   multipart uploads after a day; and an S3 key (Object Storage,
   Credentials). The bucket is reached by its virtual-hosted name,
   `https://<bucket>.<location>.your-objectstorage.com`, with the location
   (`fsn1`, `nbg1`, `hel1`) as the signing region
   ([overview](https://docs.hetzner.com/storage/object-storage/overview/),
   [libraries](https://docs.hetzner.com/storage/object-storage/getting-started/using-libraries)).
4. **Backblaze B2** for the offsite copy (The offsite copy, below).
5. **Cloudflare** with your domain's zone.
6. **An SMTP provider** that accepts submission on 587 with STARTTLS.
   An existing Resend account does: SMTP at `smtp.resend.com` on 587 with
   the user `resend` and an API key as the password
   ([Resend SMTP](https://resend.com/docs/send-with-smtp)); make an API key
   for ferricheck alone, and add the sending domain in the region you want
   it sent from (EU is `eu-west-1`), since the region is chosen per domain
   ([regions](https://resend.com/docs/dashboard/domains/regions)). Its free
   plan sends 100 a day. Amazon SES, Mailjet and Mailgun's EU region do
   too. Verify the sending domain and note the SMTP user and password.
7. **healthchecks.io** (free: 20 checks): one project, and its ping key
   (Settings, Ping key).
8. **An uptime service** that probes a URL from outside: Better Stack
   (free: 10 monitors, every 3 minutes) or UptimeRobot (free: 50 monitors,
   every 5 minutes, commercial use allowed).
9. **GitHub Container Registry**: the official release images are public on
   `ghcr.io`, so hosts can pull them without authentication. If you mirror
   images into a private registry or pull private builds, create a token
   with `read:packages` (or your registry's pull credential) for the hosts.
10. **1Password**: one item holding every secret below as its own field,
    in a vault only operators reach.

## Secrets

Generate them on your own machine and put each in its own field of the
1Password item:

```bash
openssl rand -base64 32   # secret-key: FERRICHECK_SECRET_KEY, the operator key
openssl rand -hex 24      # postgres-password, metrics-token, one each
openssl rand -base64 48   # pgbackrest-cipher-pass, restic-password, offsite-password, one each
```

and beside them the Object Storage key, the B2 key, the SMTP password, the
healthchecks.io ping key, the Hetzner API token, the Storage Box password
and the ghcr.io token. No file on your machine ever holds them:
`deploy/hetzner/deploy` renders each host's env files from templates that
name the fields, `{{ op://<vault>/<item>/<field> }}`, and streams them
over SSH into the host's `/etc/ferricheck` (mode 600) on every deploy.
`deploy/hetzner/controlplane.env.op.example`,
`backup.env.op.example` and `runner.env.op.example` are the templates;
copy them into a private repository of your own with the vault and item
filled in, and keep the deploy there (Deploying, below).

Where each one lives, and what losing it costs:

- The operator key opens every organization's secrets; a database restored
  without the key that sealed it holds secrets nothing opens. The three
  backup passphrases decrypt the backups; without them the Storage Box and
  the offsite bucket hold noise. Keep a second copy of these four offline
  (printed, or on an encrypted drive in a safe), never beside the backups
  they open, and record the date of each copy: after an operator key
  rotation, older backups need the key that was active when they were
  taken (Operator key rotation).
- The Storage Box's password, the Hetzner API token and the ghcr.io token
  stay in 1Password; the hosts hold none of them.
- Each host's key for the Storage Box is made on the host and never leaves
  it; a new host makes its own and you install it with the Storage Box
  password.

## The servers

From a checkout of ferricheck:

```bash
hcloud context create ferricheck          # the ferricheck project's API token
hcloud ssh-key create --name ops --public-key-from-file ~/.ssh/id_ed25519.pub
hcloud firewall create --name ferricheck-controlplane --rules-file deploy/hetzner/firewall-controlplane.json
hcloud firewall create --name ferricheck-runner --rules-file deploy/hetzner/firewall-runner.json

deploy/hetzner/user-data controlplane ~/.ssh/id_ed25519.pub > controlplane.yaml
deploy/hetzner/user-data runner ~/.ssh/id_ed25519.pub > runner.yaml
hcloud server create --name ferricheck-1 --type cax21 --image ubuntu-24.04 --location nbg1 \
  --ssh-key ops --firewall ferricheck-controlplane --user-data-from-file controlplane.yaml
hcloud server create --name ferricheck-runner-nbg1 --type cax11 --image ubuntu-24.04 --location nbg1 \
  --ssh-key ops --firewall ferricheck-runner --user-data-from-file runner.yaml
```

Put both in the location of the Storage Box and the bucket. `hcloud image
list --type system --architecture arm` names the Ubuntu image if
`ubuntu-24.04` is refused. The user data (`deploy/hetzner/cloud-init.yaml`)
holds no secret, since any process on a server can read it from the
metadata service. What the first boot does:

- It makes the `ops` user with your key and passwordless sudo, and turns
  off root and password logins.
- It installs Docker from Docker's repository with `live-restore`, chrony
  with Hetzner's time servers, restic, jq, and unattended upgrades for
  security fixes and Docker, rebooting at 04:30 UTC when a kernel needs it.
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
Give each host its name in `~/.ssh/config` (`Host ferricheck-1`, `User
ops`), which the deploy uses.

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

## Deploying

CI publishes the slim multi-target images (`ferricheck-server`,
`ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-selfhost`,
`ferricheck-job`, `ferricheck-web`, and `ferricheck-site`) for every commit on
main once every check
on it passed (lint, the tests, the web app, the marketing site, the deploy files
and the smoke test below), for both architectures and tagged with the commit's
full SHA and `main`; a version tag publishes a release the same way. A
deploy names one of those:

```bash
deploy/hetzner/deploy ferricheck-1 <sha or release> controlplane.env.op backup.env.op
```

1. The version's own `ferricheck-host published` asks the registry, with
   the host's login, for each required image under that tag for
   linux/amd64 and linux/arm64, and stops if one is missing, before
   anything on the host changes.
2. `op inject` renders each template and the output goes over SSH into
   `/etc/ferricheck/<file>.new` (mode 600), which replaces the file only
   once the whole render arrived; an `op` that fails part way leaves the
   host's file as it was. Nothing is written on your machine, and a field
   changed in 1Password reaches the host with the next deploy.
3. The deploy files of the version's commit (`deploy/compose` and
   `deploy/hetzner`, as `deploy/hetzner/user-data bundle <commit>`) go to
   `ferricheck-host install`, which keeps the previous five.
4. The first time it starts the stack (`ferricheck-host up`, what
   `ferricheck.service` runs at boot);
   afterwards it runs `ferricheck-host upgrade <version>` (Upgrading and
   rolling back).

If you pull from a private registry mirror, log the host in before deploying:

```bash
op read "op://<vault>/<item>/ghcr-token" |
  ssh ferricheck-1 sudo docker login ghcr.io -u <github user> --password-stdin
```

`ferricheck-host up` pulls the version, builds the Postgres image with
pgBackRest, starts everything, waits for each service to be healthy and
checks that `https://<domain>/api/v1/auth/providers` answers through
Caddy, the web app and the replicas. `sudo ferricheck-host compose ps`
shows the services.

Signing up never makes anyone staff, the first account included, and never
gives a place in the operator's organization. Make the account you operate
with (not one a customer uses), verify its address, then grant it on the
control plane host, which takes root there and is in the `ops` audit log:

```bash
ssh -t ferricheck-1 sudo ferricheck-host operator grant ops@example.com --staff --role owner
ssh -t ferricheck-1 sudo ferricheck-host operator list
```

`operator revoke <email> --staff --role` takes both away; staff ends at the
account's next request. `operator grant` and `operator revoke` read
`FERRICHECK_SECRET_KEY` and `FERRICHECK_PUBLIC_URL`, as the control plane
does, to email owners when a change leaves the network allowlist with no
recovery code an owner holds; `ferricheck-host` runs it with the control
plane's environment. In `ops`, give the platform a route for
infrastructure alerts that is not email (Slack, a webhook or a pager), so
that an SMTP outage is still heard.

`https://<domain>/install.sh` installs the CLI of the newest release the
running build contains: the images of a commit on main carry their SHA and
that release. A build from before the first release has none, and the
script says how to build the CLI from its commit.

## Artifacts

The control plane writes artifacts to the bucket, and hands each runner a
presigned URL to put its files straight into it, so artifacts never cross
the control plane on their way in. `controlplane.env.op` names the bucket
in `FERRICHECK_STORAGE` and the location's endpoint in `AWS_ENDPOINT`;
with `AWS_VIRTUAL_HOSTED_STYLE_REQUEST=true` ferricheck puts the bucket in
the host itself, as Hetzner documents. Keys live under the prefix of
`FERRICHECK_STORAGE` (`s3://<bucket>/artifacts`). A runner that cannot
reach the bucket streams the file through the control plane instead.

What Hetzner's S3 leaves out matters to nothing ferricheck does: copies
only within a bucket, SSE-C as the only encryption, no replication,
notifications or tagging
([supported actions](https://docs.hetzner.com/storage/object-storage/supported-actions/)).
A bucket takes 750 requests a second, from each source address and in all
([limits](https://docs.hetzner.com/storage/object-storage/overview/)),
far above what a few hundred checks a minute write; the clients retry the
503s Hetzner answers when a location is busy.

Traffic: Hetzner bills outgoing traffic only, and traffic within one
network zone is free
([billing FAQ](https://docs.hetzner.com/cloud/billing/faq/)). Uploads into
the bucket are free on the bucket's side; on a runner they count as the
runner server's outgoing traffic. Reading artifacts back, when someone
opens a trace, is the bucket's egress (1 TB included) and then the
control plane's outgoing traffic to the browser. A passing browser check
with the default capture uploads its 17 KB result; one that keeps a trace
and a screenshot uploads about 1.2 MB a run.

## Backups

```bash
ssh -t ferricheck-1 sudo ferricheck-host backup init
```

It makes the host's key for the Storage Box and shows the Storage Box's
host key fingerprints (RSA, ECDSA and ED25519), each of which must match
one Hetzner publishes
([Storage Box SSH host keys](https://docs.hetzner.com/storage/storage-box/general)).
It keeps all three: pgBackRest settles on the ECDSA key. It then prints
the command that installs the host's key, which asks for the Storage Box
password once. Run it on the host: a Storage Box takes SSH from outside
Hetzner's network only when its external reachability is turned on. Then
run `backup init` again. That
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
- 03:10 UTC, a logical dump (`pg_dump`) into restic on the Storage Box,
  kept daily for 14 days, weekly for 8 weeks and monthly for a year.
- 03:30 UTC, the offsite copy (below).
- Every 15 minutes, `pgbackrest check`; on Sundays, `pgbackrest verify`,
  a check of a tenth of restic's data, and a comparison of the newest dump
  with its offsite copy.

pgBackRest does the Postgres side because it archives WAL itself, checks
the Storage Box's host key, encrypts on the client, speaks SFTP and keeps
backups by age, with `check` and `verify` to prove the archive.
`sudo ferricheck-host status` lists the base backups and the snapshots.

### The offsite copy

The Storage Box is in the same account as the hosts, and the control
plane host holds a key that can delete what is on it. A second copy at
another provider, under a key that cannot delete, survives a host taken
over, a mistake, and the account itself. Every night the offsite job
uploads the dump with its SHA-256, and copies every artifact the bucket
holds that the copy lacks, encrypted by rclone (contents and names) with
`OFFSITE_PASSWORD`. It never deletes: artifacts the retention settings
remove from the bucket stay offsite until the offsite lifecycle rule
expires them.

In Backblaze B2:

1. A private bucket (`ferricheck-offsite-<something unique>`) in the EU
   region, with Object Lock on and a default retention of 30 days in
   compliance mode
   ([object lock](https://www.backblaze.com/docs/cloud-storage-object-lock)).
   Under it no version can be removed before its 30 days, by anyone.
2. Lifecycle rules: hide files 90 days after upload and delete hidden
   ones a day later, and cancel unfinished large files after a day
   ([lifecycle rules](https://www.backblaze.com/docs/cloud-storage-lifecycle-rules)).
   The copy keeps 90 nights of dumps; an artifact still in the bucket after
   90 days is uploaded again the night it is hidden.
3. An application key for that bucket alone with `listBuckets`,
   `listFiles`, `readFiles` and `writeFiles`, and without `deleteFiles`
   ([capabilities](https://www.backblaze.com/docs/cloud-storage-application-key-capabilities)).
   Such a key can upload new versions and hide files, but no version goes
   before the lock allows and nothing is ever deleted with it. Put the
   key's id and key in 1Password, and the endpoint
   (`https://s3.<region>.backblazeb2.com`), region and bucket in
   `backup.env.op`.

The smoke test proves the shape with MinIO standing in for B2: the
bucket holds only encrypted names, the host's key is refused a delete,
and object lock refuses even the bucket's owner a locked version.

**Stale backups.** Each job pings healthchecks.io at its start and its end,
as `ferricheck-backup-<job>`, and `/fail` with its output when it fails.
Create the checks with these periods and graces so that a missing ping
alerts: `ferricheck-backup-base`, `-dump` and `-offsite` 1 day and 2
hours; `ferricheck-backup-wal` 15 minutes and 15 minutes;
`ferricheck-backup-check` 7 days and 6 hours. An offsite job that finds no
dump from the last 26 hours fails rather than upload an old one.

## The runner

The control plane makes the platform's public locations itself, from
`FERRICHECK_PUBLIC_LOCATIONS` in `controlplane.env.op`: `slug=key` pairs,
each key an `fcl_` token kept in 1Password and given to that location's
runners too. No one has to sign up or open the web app first. Make the key
once, in the 1Password item, from 32 random bytes:

```bash
echo "fcl_$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
```

A location named there is made, public and sandboxed, when the control
plane starts and is missing it, and its key is accepted from then on;
staff can rename it or revoke the key under Locations like any other.
Removing a name leaves its location as it is. `runner.env.op` takes only
the public URL, the same key and the browser slots. Log the runner host in
to ghcr.io as the control plane was, then deploy the same version to it:

```bash
deploy/hetzner/deploy ferricheck-runner-nbg1 <same version> runner.env.op
```

The runner reaches the control plane through the public URL, whose
`/runner/` and `/tunnel/` paths Caddy sends to the replicas, pulls the job
image on its first job, and shows as online on the location. Runners in
other places follow [Add a region](/docs/self-hosting/regions).

## The dead-man's switch

The control plane makes the `ops` organization (`FERRICHECK_OPERATOR_ORG`)
when it starts and is missing it: on Enterprise, with a `platform` project
and no member until one is granted as above. It accepts `FERRICHECK_OPERATOR_API_KEY`, an `fck_` token
made in 1Password the way the location key is, as an admin key of that
organization.

The checks that prove the platform are a `ferricheck.toml` kept with the
env files and applied with that key after each deploy, so they are
reviewed like the rest of the deploy and come back if someone edits them
in the web app. The one that matters is a browser check of
`https://<domain>/login` that expects the Sign in button, every minute,
from each public location:

```toml
project = "platform"

[[check]]
key = "sign-in"
name = "Sign-in page"
kind = "browser"
intervalSeconds = 60
locations = ["hel1"]
config = { scriptFile = "checks/sign-in.test.ts" }
```

```bash
FERRICHECK_URL=https://<domain> FERRICHECK_ORG=ops \
FERRICHECK_API_KEY=fck_... ferricheck deploy --file monitoring/ferricheck.toml --yes
```

In healthchecks.io make `ferricheck-heartbeat` with a period of 5 minutes
and a grace of 5; `controlplane.env.op` sets
`FERRICHECK_OPERATOR_HEARTBEAT_URL` to its slug URL. Each scheduled pass of that check queues a heartbeat in the alert
outbox, which the notifier sends: healthchecks.io hears from ferricheck
only while the scheduler, the runner, recording runs and delivering alerts
all work (Watching ferricheck itself). Point healthchecks.io's alerts
somewhere other than this install.

In the uptime service, watch `https://<domain>/login` for a 200 every
few minutes; it covers what the heartbeat cannot see from inside, such as
DNS or an expired certificate.

## Before launch

**The runners' addresses.** Sites behind Cloudflare, Akamai and similar
bot protection may challenge or block traffic from datacenter addresses,
and a browser check that meets a challenge page fails for a reason that
is not the site's. Before customers depend on a location, run browser
checks from it against a few such sites (your own site behind Cloudflare
with Bot Fight Mode on, a large retailer on Akamai) for a day, and read
the screenshots of any failure:

- A challenge for every run means the address is judged a bot. A site
  under your control can exempt the location's addresses (with Bot Fight
  Mode only an IP Access rule exempts traffic
  ([Bot Fight Mode](https://developers.cloudflare.com/bots/get-started/bot-fight-mode/))),
  and customers can do the same for their own sites, so publish each
  location's IPv4 and IPv6 addresses.
- Cloudflare lists monitoring services as verified bots on application,
  proven by a published address list, reverse DNS or Web Bot Auth
  ([verified bots](https://developers.cloudflare.com/bots/concepts/bot/verified-bots/));
  that is the lasting answer once there are several regions.
- An address with a poor history from a previous tenant is replaced by a
  new primary IP (Hetzner charges for an IPv4 by the hour) before the
  location goes public.

**Reputation of the mail.** Send an invitation to a Gmail and an Outlook
address and read the headers: SPF and DKIM pass, and DMARC aligns.

**HSTS preload is a decision, not a setting.** Caddy sends no HSTS header
of its own, and the web app's applies to the one name. Preloading puts
the whole domain, every subdomain included, on HTTPS in browsers' built-in
lists; it needs `max-age` of at least a year, `includeSubDomains` and
`preload`, and leaving the list takes months
([hstspreload.org](https://hstspreload.org/)). Preload only a domain whose
every subdomain will always serve HTTPS, after a ramp of shorter
`max-age` values, and never the domain customers' status pages CNAME to
if anything else lives under it.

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
- The runner is online, the `ops` check passes and its screenshot opens;
  `ferricheck-heartbeat` is up in healthchecks.io; the runner's log has no
  `direct upload failed` (`sudo ferricheck-host compose logs runner`).
- `sudo ferricheck-host status` lists a base backup and a restic snapshot,
  and the backup checks in healthchecks.io are up after their first
  night, `ferricheck-backup-offsite` among them.
- `ssh root@<address>` is refused, and `ssh -o PreferredAuthentications=password ops@<address>`
  too.
- Run the restore drill below once on a scratch server, now rather than
  on the day it matters.

## Changing a setting

Change the field in 1Password or the template, then deploy the running
version again: the files are rendered afresh, and `upgrade` with the
version already running rolls it out replica by replica, so the change
costs no downtime. Anything of your own that a new bundle must leave alone
goes in `/etc/ferricheck/compose.local.yaml`.

## Upgrading and rolling back

Deploy the new version, the control plane first, then each runner host.
`upgrade` pulls the new images, runs the migrations with the new image,
then replaces `controlplane-1`, waits for it to be healthy, then
`controlplane-2`, then the web app, whose restart Caddy rides out by
holding requests, then anything else whose image or settings changed, and
checks the public URL. It stops at the first replica that does not come
up, leaving the other serving. A release that changes a Docker network's
settings (such as the one that gave the stack IPv6) takes the stack down
and starts it whole, about a minute without service, since Compose
reconnects running containers to a remade network without their names.

To roll back, deploy the previous version, which `upgrade` names when it
finishes. Migrations only expand (Upgrading), so the previous release
starts on the newer schema; the schema itself stays. Keep the previous
release's images on the host for this (Day to day).

## Restoring

On the host that lost its data, or on a new one made as above and deployed
to with the same templates:

```bash
sudo ferricheck-host restore-db "2026-11-07 14:30:00+00"   # or latest
sudo ferricheck-host restore-artifacts                      # only if the bucket lost files
```

`restore-db` first sets up the host's access to the Storage Box, asking
you to install a new host's key. It then stops the replicas, puts back the
base backup taken before that moment, replays WAL up to it and promotes the
database. Last, it starts the stack, which applies any migrations the
backup predates, and takes a fresh base backup, since the restore began a
new timeline.

With the Storage Box lost too, the offsite copy brings back a night:

```bash
sudo ferricheck-host restore-dump              # the newest night, or 2026-11-06
sudo ferricheck-host restore-artifacts
```

`restore-dump` downloads the night's dump, checks its SHA-256, keeps the
current database as `ferricheck_before_restore`, restores the dump into a
new one and starts the stack on it; drop the old one once the restore is
checked. `restore-artifacts` copies back every artifact the offsite copy
holds that the bucket lacks, and changes nothing that is there. Then:

- sign in, and check an organization, its checks, their runs and an
  artifact (a screenshot or a trace) are there;
- run a check that uses a secret variable: it passing shows the operator
  key opened the restored secrets.

The timers carry on from the new base backup. The smoke test runs both
paths every time: a restore to a moment between two changes, then the
offsite dump, then an artifact deleted from the bucket and copied back.

## The smoke test

`deploy/hetzner/smoke.sh` runs this whole page on one disposable Linux host
against stand-ins for everything outside it: a registry for ghcr.io, an
SFTP-only Storage Box, MinIO for Object Storage (reached only by its
virtual-hosted name) and for B2 (object lock, a key without delete),
Mailpit requiring STARTTLS and a login on 587 for the SMTP provider, and a
recorder for healthchecks.io. It installs the bundle with
`ferricheck-host`, starts the stack through systemd, and checks every
service's health and memory ceiling, routing through Caddy (including
`/runner/`, `/tunnel/`, `/install.sh` and the docs), a client's address
over IPv4 and IPv6, sign-up and its email through the outbox, a runner
running a browser check in its sandbox and uploading straight to the
bucket, the heartbeat, each backup, every restore above, and a runaway
service stopped at its ceiling. It removes everything when it ends:

```bash
sudo deploy/hetzner/smoke.sh <tag>   # images ferricheck-server:<tag>, ferricheck-runner:<tag>, ferricheck-web:<tag>, ferricheck-job:<tag>
```

CI runs it on every push (the `smoke` job) on a GitHub-hosted Ubuntu
24.04 runner, which has the root, systemd and Docker it needs. What it
cannot show: Hetzner's datasource handing over the user data, Let's
Encrypt against real DNS, the real Storage Box, Object Storage, B2 and
SMTP provider, and memory under real customers' load.

## Further

- [Add a region](/docs/self-hosting/regions): runner hosts elsewhere.
- [Control plane failover](/docs/self-hosting/failover): a standby in a
  second location, as a design with its costs.
- [Day to day](/docs/self-hosting/operations): logs, health, psql, disk,
  memory, and what to type during an incident.
