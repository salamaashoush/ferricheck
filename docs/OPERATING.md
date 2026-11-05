# Running ferricheck

## Pieces

- **Control plane**: `ferricheck serve`. Stateless apart from Postgres and
  the artifact store, so run as many replicas as you like; background work is
  shared between them. `FERRICHECK_ROLE=api` makes a replica serve requests
  only.
- **Runners**: `ferricheck runner`, one or more per location. They need
  `ferridriver` and Chromium for browser, performance and accessibility
  checks, and axe-core (`ferridriver install axe`) for accessibility checks;
  the image has all three. A runner without axe-core reports an
  accessibility run as a platform error, not judged and retried at another
  location, rather than failing the check. Runners only make outbound HTTPS
  requests to the control plane.
- **Web app**: the `web/` image, with `FERRICHECK_API_URL` pointing at the
  control plane. It proxies `/api`, `/ping`, `/mcp` and the OAuth metadata
  under `/.well-known/`, and relays a browser session's live view and CDP
  socket from `/sockets/sessions/{org}/{project}/{id}`, so put only the web
  app on the public hostname. The server reads `FERRICHECK_API_URL` when it starts, not when
  the image is built, so one image serves any control plane; it refuses to
  start without it rather than guess one. Give it `FERRICHECK_PUBLIC_URL` as
  well, the same origin the control plane has, so it can tell its own
  address from a status page's custom domain; without it, custom domains are
  not served.
- The images run browser checks on `linux/amd64` and `linux/arm64`;
  ferridriver installs the Chromium build for the architecture.
- **Postgres** 18 or newer (the schema uses `uuidv7()`), and an S3-compatible
  bucket or a volume for artifacts.

## Configuration

| Variable | Purpose |
| --- | --- |
| `DATABASE_URL` | Postgres connection string |
| `FERRICHECK_SECRET_KEY` | 32 random bytes, base64: the operator key, which wraps each organization's data key and seals the web push signing key. Keep it; losing it loses every secret, and browsers must turn push on again |
| `FERRICHECK_SECRET_KEYS_PREVIOUS` | Earlier operator keys, comma separated, kept during a rotation (Security notes) |
| `FERRICHECK_PUBLIC_URL` | The web app's origin, used in links and to check the `Origin` of cookie-authenticated writes |
| `FERRICHECK_STORAGE` | `file:///path` or `s3://bucket/prefix` (AWS variables for credentials) |
| `FERRICHECK_SMTP_URL`, `FERRICHECK_MAIL_FROM` | Email for verification, invitations and email alerts |
| `ANTHROPIC_API_KEY` | Enables AI drafts and failure diagnosis |
| `FERRICHECK_GITHUB_CLIENT_ID`, `FERRICHECK_GITHUB_CLIENT_SECRET` | Sign-in with GitHub; the callback is `{public URL}/api/v1/auth/oauth/github/callback` |
| `FERRICHECK_GOOGLE_CLIENT_ID`, `FERRICHECK_GOOGLE_CLIENT_SECRET` | Sign-in with Google; the callback is `{public URL}/api/v1/auth/oauth/google/callback` |
| `STRIPE_SECRET_KEY`, `STRIPE_WEBHOOK_SECRET`, `STRIPE_TEAM_PRICE` | Billing: Checkout for the Team plan and the Customer Portal; point a Stripe webhook at `{public URL}/api/v1/billing/webhook` for `checkout.session.completed` and `customer.subscription.*` |
| `FERRICHECK_SIGNUP` | `open` or `invite` |
| `FERRICHECK_AUTH_ATTEMPTS` | Sign-in, signup and reset attempts per address in fifteen minutes, and password attempts per account however many addresses they come from, counted across every replica (default 20). An IPv6 address counts as its /64. Wrong second-factor codes are held separately, ten an hour per account |
| `FERRICHECK_TRUST_PROXY` | Take the client address from the right-most `X-Forwarded-For` entry, the one the proxy in front appended; entries left of it are whatever the client sent. Set it only when every request reaches ferricheck through that one proxy, which must append the address it saw (nginx `$proxy_add_x_forwarded_for`, Caddy and most load balancers do). Behind a chain of proxies the right-most entry is the next proxy out, so everyone would share its limits: have the proxy next to ferricheck work out the client address itself (nginx `real_ip`, a load balancer's trusted-hop setting) and send it as the only entry |
| `FERRICHECK_DNS_RESOLVER` | The nameserver (`address` or `address:port`) asked for the TXT records that prove an organization's email domain and the CNAME records that verify a status page's custom domain; the system resolver when unset |
| `FERRICHECK_RETENTION_DAYS` | Raw runs kept at most, whatever an organization's plan or setting allows; hourly rollups are kept 400 days |
| `FERRICHECK_RUNNER_PRUNE_DAYS` | Days a runner that registered with a location key may stay offline before it is removed (default 7); runners added with their own token are kept |
| `FERRICHECK_MIN_RUNNER_VERSION` | The oldest runner version (`0.9.0`) allowed to register and claim work; older runners are answered `426` and stop. Unset by default: older runners only read Outdated. See Upgrading runners |
| `FERRICHECK_METRICS_TOKEN`, `FERRICHECK_METRICS_BIND` | Who may read `/metrics`: a scraper presenting the token on the API's address, or anyone reaching an address of its own (Security notes); with neither it is not served |
| `FERRICHECK_OPERATOR_ORG` | The organization, by slug, whose infrastructure routes hear the platform's own alerts (Watching ferricheck itself) |
| `FERRICHECK_INTERNAL_URL` | How the other replicas reach this one directly (`http://10.0.3.7:8080`), for relaying a browser session between replicas; leave it unset with one replica |
| `FERRICHECK_RECORDING_MAX_MINUTES`, `FERRICHECK_RECORDING_IDLE_SECONDS` | How long a recording may run (default 15 minutes), and how long any browser session may go unused unless it asks for another (default 300 seconds) |

Runners take `FERRICHECK_URL`, `FERRICHECK_LOCATION_KEY` (from the location's
Keys tab; `FERRICHECK_RUNNER_TOKEN` for a runner added by hand before
keys), `FERRICHECK_RUNNER_NAME`, `FERRICHECK_RUNNER_WORK_DIR`,
`FERRICHECK_RUNNER_CONCURRENCY`, `FERRICHECK_RUNNER_BROWSERS`,
`FERRICHECK_RUNNER_LABELS`, `FERRICHECK_ALLOW_PRIVATE_TARGETS`,
`FERRICHECK_EGRESS_PROXY`, `FERRICHECK_CA_FILE`,
`FERRICHECK_RUNNER_LISTEN` and the `FERRICHECK_SANDBOX*` settings; see the
private location guide, the runners section, Sandboxes and public pools,
and the security notes below. Tunnel agents take `FERRICHECK_URL`,
`FERRICHECK_TUNNEL_KEY`, `FERRICHECK_TUNNEL_NAME`,
`FERRICHECK_TUNNEL_CONNECTIONS`, `FERRICHECK_TUNNEL_ALLOW`,
`FERRICHECK_TUNNEL_HEALTH_ADDR` and `FERRICHECK_CA_FILE`; see Tunnels.
`FERRICHECK_MIN_TUNNEL_VERSION` on the control plane refuses older agents.

The control plane's own traces go to an OpenTelemetry collector when the
binary is built with `cargo build --release -p ferricheck --features otel`
and `OTEL_EXPORTER_OTLP_ENDPOINT` (or `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`)
is set. It speaks OTLP/HTTP with protobuf and reads the other standard
variables, `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_SERVICE_NAME` (default
`ferricheck`) and `OTEL_RESOURCE_ATTRIBUTES`. Without the feature, or
without an endpoint, nothing is exported.

## Deploying

Three images make a deployment, each built by `.github/workflows/images.yml`
for a version tag: `ferricheck` (the control plane, runners and tunnel
agents; it carries ferridriver, Chromium, axe-core, `docker` and
`kubectl`), `ferricheck-web`, and `ferricheck-job`, the job image a
sandboxed runner starts one container or pod of per browser job. Built by
hand:

```bash
docker build -t registry.example.com/ferricheck:0.1.0 .
docker build -t registry.example.com/ferricheck-web:0.1.0 web
docker build -f Dockerfile.sandbox -t registry.example.com/ferricheck-job:0.1.0 .
```

Both Rust images take `--build-context ferridriver=<dir holding ferridriver>`
in place of compiling ferridriver, and the control plane image takes
`--build-arg PROFILE=release-fast` (thin LTO) on a machine without the memory
fat LTO needs.

### Docker Compose

`deploy/compose` runs the whole stack on one Docker host: two control plane
replicas, the web app, Postgres, RustFS for artifacts, Caddy in front, and a
runner with the Docker sandbox.

```bash
cd deploy/compose
cp .env.example .env     # the version, the domain, three secrets, SMTP
docker compose up -d
```

- `migrate` applies the schema and the data migrations once and exits; the
  replicas start after it. Each replica is a service of its own so it can
  name itself in `FERRICHECK_INTERNAL_URL`, which the other relays browser
  sessions to.
- Caddy serves `FERRICHECK_DOMAIN` with a certificate from Let's Encrypt and
  every other name on demand, asking
  `/api/v1/public/domains/check` first, so a status page's custom domain gets
  a certificate on its first visit once it is verified, and no other name
  does. It also balances the replicas on an internal port (8080) for the web
  app and the runner, which nothing outside reaches.
- The first account to sign up is staff. Add a location, create a key on its
  Keys tab, put it in `FERRICHECK_LOCATION_KEY` with `DOCKER_GID` (the group
  owning `/var/run/docker.sock`), and start the runner:
  `docker compose --profile runner up -d runner`. Its work directory is
  `/var/lib/ferricheck-runner` on the host, shared at the same path with
  each job's container.
- The runner reaches the Docker socket, which is root on the host. A public
  pool's runners belong on hosts of their own, with the same runner service
  and a `FERRICHECK_URL` pointing at the public URL.

### Kubernetes

`deploy/helm/ferricheck` is the chart. The values file documents every
setting; a minimal install with a Secret of your own:

```bash
kubectl create secret generic ferricheck-keys \
  --from-literal=secret-key="$(openssl rand -base64 32)" \
  --from-literal=database-url=postgres://ferricheck:...@postgres:5432/ferricheck \
  --from-literal=aws-access-key-id=... --from-literal=aws-secret-access-key=...
helm install ferricheck deploy/helm/ferricheck \
  --set secrets.existingSecret=ferricheck-keys \
  --set publicUrl=https://ferricheck.example.com \
  --set storage.url=s3://ferricheck-artifacts/prod
```

- **Control plane**: a Deployment (two replicas by default, a
  PodDisruptionBudget keeping one, readiness on `/readyz`). Each pod's
  `FERRICHECK_INTERNAL_URL` is its own pod address, which a headless
  Service also lists for scraping: a Deployment's pods have no stable name,
  and the relay needs the address only while the pod holding the session
  lives.
- **Migrations**: a Job before every install and upgrade
  (`helm.sh/hook: pre-install,pre-upgrade`). The rollout starts only once it
  has succeeded, and old and new replicas run side by side on the migrated
  schema (Upgrading the control plane).
- **Secrets**: the operator key, `FERRICHECK_SECRET_KEYS_PREVIOUS` during a
  rotation, the database URL and the storage, SMTP and AI credentials. Give
  `secrets.existingSecret` in production; a Secret the chart makes is kept
  when the release is uninstalled, since the operator key opens every
  secret in the database.
- **Web**: a Deployment with its Service and an optional Ingress. Status
  page custom domains need a proxy that issues certificates on demand
  (Caddy, as in the compose file); an Ingress serves only the names it
  lists.
- **Runners** (`runner.enabled`): a Deployment joining the location whose
  key `runner.locationKeySecret` holds. With `runner.autoscaling.enabled`,
  KEDA scales it on `max(ferricheck_pool_desired_workers{pool_slug=...})`
  from Prometheus, one replica per desired worker, from zero.
- **Tunnel agent** (`tunnel.enabled`): `ferricheck tunnel` with the key in
  `tunnel.keySecret`, ready once the control plane accepts its sockets.
- **Monitoring**: each control plane pod serves `/metrics` on port 9464
  (`FERRICHECK_METRICS_BIND`), not on the API's port, and
  `monitoring.serviceMonitor` scrapes it and every runner; `monitoring.prometheusRule` and
  `monitoring.grafanaDashboard` install the rules and dashboard (Watching
  ferricheck itself), and `operatorOrg` names the organization that hears
  the platform's alerts.

### Sandboxed runners on Kubernetes

With `runner.sandbox.enabled` (the default), a runner makes a pod for each
browser job through `kubectl` (`FERRICHECK_SANDBOX=kubernetes`), the
Kubernetes form of the Docker sandbox:

- **Isolation**: the pod runs in `runner.sandbox.runtimeClassName`, gVisor
  (`runsc`) or Kata Containers, which is the boundary between the job and the
  node. The runner will not start without one. `createRuntimeClass` makes the
  class when the nodes have the handler but the cluster has no class for it.
  The pod has the Docker sandbox's settings otherwise: non-root, every
  capability dropped, no privilege escalation, a read-only root, the
  runtime's seccomp profile (`FERRICHECK_SANDBOX_SECCOMP` names a profile
  under the kubelet's seccomp directory instead), no service account token,
  no service links and no DNS.
- **Network**: a pod has an interface, so the chart's NetworkPolicy shuts it
  in: no connection of its own, and only the runner's, on port 7070. The
  runner opens that connection and sends the pod's token first; the bridge
  inside takes it as the pipe the Docker sandbox's bridge has on its
  standard streams, and every connection the job makes goes over it to the
  job's egress proxy in the runner. A runner checks the policy is there and
  admits nothing else (`FERRICHECK_SANDBOX_NETWORK_POLICY`) before it makes
  any pod, and the token keeps other pods off a bridge where the cluster's
  network does not enforce policies. Use a CNI that does (Cilium, Calico);
  the token alone leaves a pod's own egress open.
- **The work directory**: each runner pod keeps its work in
  `runner.workRoot/<pod>` on its node (a host path), and its job pods run on
  the same node with their job's directories mounted from it at the same
  path, as the Docker sandbox shares them. A job pod that cannot be
  scheduled there fails at once as not run, and goes to another runner.
- **Limits**: requests and limits of `runner.sandbox.cpus` and
  `memoryMb` (Guaranteed, so never evicted first), an ephemeral storage
  limit and a scratch `emptyDir` of `diskMb`, `/dev/shm` in memory, and
  `activeDeadlineSeconds` at the job's limit plus the grace. Kubernetes has
  no per-pod process limit; set the kubelet's `podPidsLimit` on runner
  nodes.
- **A namespace of their own**: job pods run in `runner.sandbox.namespace`
  (`<release>-sandbox` by default, made by the chart unless
  `createNamespace` is false), and only there may the runner's service
  account create, read, delete and exec into pods and read the network
  policy. It holds no Role in the release's namespace, so a runner that is
  taken over reaches no control plane pod or secret. The chart refuses to
  render with the sandbox namespace set to the release's own. The namespace
  is labelled for Pod Security: `warn` and `audit` at `restricted`,
  `enforce` at `privileged`, because a job pod mounts its directories from
  the node and both `baseline` and `restricted` refuse host paths. An
  operator who makes the namespace sets the same labels.
- **Leftovers**: a runner starting again deletes the pods its pod's last
  run left. Job pods carry no owner reference to the runner's pod, which a
  namespace apart would make the garbage collector treat as gone, so the
  pods of a runner pod that was deleted stop at their deadline
  (`activeDeadlineSeconds`) and stay until removed:
  `kubectl delete pods -n <sandbox namespace> --field-selector status.phase!=Running`.
  The pod's bridge ends when the runner's connection does, and the job's
  container with it.
- The image is the kubelet's to pull; the first job on a node waits for it,
  so pin it by digest and pre-pull it on runner nodes.

## Backup and restore

Three things hold ferricheck's state, and a restore needs all three to
agree:

- **Postgres**: every organization, check, run, incident and sealed secret.
- **The artifact store** (`FERRICHECK_STORAGE`): traces, videos,
  screenshots, suite files and visual baselines. Runs and their verdicts
  live in Postgres; an artifact lost leaves its run without the file.
- **The operator keys** (`FERRICHECK_SECRET_KEY`, and
  `FERRICHECK_SECRET_KEYS_PREVIOUS` during a rotation). Every organization's
  data key is wrapped under one, so a database restored without the key
  that wrapped it holds secrets nothing can open.

### Postgres

Run Postgres with continuous WAL archiving and take a base backup daily, so
it can be restored to any moment (point-in-time recovery). A managed
database (RDS, Cloud SQL, Azure) does this when its backups are on; on
your own servers use pgBackRest or WAL-G, or `archive_command` as below.
Add a nightly logical dump on top: it restores into any Postgres 18, and is
what you hand to a fresh cluster.

Point-in-time recovery, as drilled on a scratch server (Postgres 18,
`wal_level=replica`, `archive_mode=on`,
`archive_command='test ! -f /archive/%f && cp %p /archive/%f'`,
`archive_timeout=5`). A base backup was taken, a check was created, the
target time noted, and the check deleted through the API:

```bash
pg_basebackup -U ferricheck -D /var/lib/postgresql/base --checkpoint=fast --wal-method=none
# stop the server, then on the base backup:
touch /var/lib/postgresql/base/recovery.signal
postgres -D /var/lib/postgresql/base \
  -c "restore_command=cp /archive/%f %p" \
  -c "recovery_target_time=2026-10-31 21:38:05+00" \
  -c recovery_target_action=promote
```

Postgres logged `starting point-in-time recovery to 2026-10-31 21:38:05+00`,
`recovery stopping before commit of transaction 919` (the delete) and
`selected new timeline ID: 2`, and the control plane started on it listed
the deleted check again.

A logical dump and restore, as drilled into a new database:

```bash
pg_dump -U ferricheck --format=custom --file=ferricheck.dump ferricheck
createdb -U ferricheck ferricheck_restored
pg_restore -U ferricheck --no-owner --exit-on-error --dbname=ferricheck_restored ferricheck.dump
```

The drill's database held an organization, a secret variable (an API key)
and an HTTP check that sends it. A control plane started on the restored
database with the same `FERRICHECK_SECRET_KEY` answered `/readyz` ready and
the check passed, so the secret was opened; started with another key it
answered `503` ("a data key is wrapped under an operator key this replica
lacks"). Restore into a new database rather than over the old one, point
`DATABASE_URL` at it, and start the control plane: it applies any
migrations the dump predates.

Keep backups in another account or region than the database, encrypted,
for at least as long as `FERRICHECK_RETENTION_DAYS`. Practise the restore
each quarter; a backup never restored is a hope.

### The artifact store

On S3 or a compatible store, turn on bucket versioning with a lifecycle rule
expiring noncurrent versions after 30 days, and replicate the bucket to a
second region for a disaster. With `file://` storage, back up the directory
with the database's schedule. ferricheck deletes artifacts as runs age out,
so a restored database pointing at an older bucket only lacks files for
runs newer than the bucket's copy; their runs say the file is missing.

### The operator keys

Keep `FERRICHECK_SECRET_KEY` and any previous keys in a secret manager
(Vault, AWS Secrets Manager, a sealed Kubernetes Secret) apart from the
database backups, and record which backup each key opens: a backup taken
before a rotation needs the key that was active then. `ferricheck keys
status` lists the operator keys data keys are wrapped under, by their
8-byte id. The Helm chart keeps a Secret it made when the release is
uninstalled; one of your own (`secrets.existingSecret`) is never touched.

## Disaster recovery

What each failure loses, and what brings it back:

- **A control plane replica**: nothing. The others take its background
  work at once (it is all claimed with `FOR UPDATE SKIP LOCKED`), runners
  and tunnel agents reconnect through the balancer, and a browser session
  it relayed reconnects through another replica.
- **Every replica**: no checks run and no alerts go out while they are down;
  scheduled runs that fall due meanwhile are recorded as not run (not
  judged). Nothing stored is lost.
- **A runner or a pool's runners**: its jobs' leases lapse after 90 seconds
  and the work goes to another runner, at most three times. A location
  without runners alerts its organization.
- **The artifact store**: runs keep running and are judged; their files
  are not kept until the store is back.
- **Postgres**: everything since the last recoverable point. With WAL
  archiving that is seconds; with nightly dumps alone, a day.
- **The operator key**: every secret. Variables, channel credentials, store
  credentials and TOTP secrets must be entered again; nothing else is lost.

Bring things back in this order:

1. Postgres, restored to the latest point (above), with the operator keys
   that opened it.
2. The artifact store, or an empty bucket in its place.
3. The migration (`ferricheck migrate`, the Helm hook or the compose
   `migrate` service), then the control plane replicas. Wait for `/readyz`.
4. The web app and the proxy in front of it.
5. Runners and tunnel agents. They register again with their keys; scale
   public pools back to their warm floor first.
6. Check that the platform's own alerts have cleared (Watching ferricheck
   itself): the scheduler caught up, every public pool has runners and the
   queue drains.

## Upgrading the control plane

Upgrade the control plane before runners, one replica at a time. The
migration runs first: the Helm chart's pre-upgrade Job, the compose
`migrate` service, or `ferricheck migrate`. While the rollout lasts, the
replicas of the release before run on the new schema. So every migration
follows **expand, then contract**:

- A migration may add tables, columns that are nullable or have a default,
  indexes (`CREATE INDEX CONCURRENTLY` on a large table), constraints the
  previous release's writes already satisfy, and functions and triggers
  that leave its reads and writes working.
- Removing or reshaping anything the previous release reads or writes
  (dropping or renaming a table or column, changing a column's type, making
  one required) waits for the next release, once no running code uses it.
  Such a migration starts with a `-- contract:` comment saying which
  release stopped using what it removes.
- Moving data happens in the release that reads both shapes, in batches
  small enough to hold no long lock.

`migration_policy` in `ferricheck-server` (part of `just test`) fails when a
migration contracts without that comment. The migrations written before
the first release that contract (0020, 0023, 0026, 0036, 0038, 0039, 0042,
0043, 0044, 0049, 0050, 0080, 0083, 0085 to 0089, 0092 to 0095 and 0097)
are listed as such: every install starts from an empty schema, so none of
them ever runs beside an older release's replicas. Every other migration in
the tree only expands.

Each replica also applies pending migrations when it starts, under the
migrator's lock, so a replica started before the migration finished waits
for it rather than running on half a schema.

## Operator key rotation

The operator key wraps each organization's data key, the web push signing
key and TOTP secrets; values are sealed under the data keys, so rotating
the operator key rewraps a few rows per organization and touches no
value. As drilled on a scratch database:

1. Make a key: `openssl rand -base64 32`. Store it beside the current one.
2. **First deploy**: add the new key to `FERRICHECK_SECRET_KEYS_PREVIOUS` on
   every replica and on the migration (the Helm Secret's
   `secret-keys-previous`, or `.env` in the compose directory). Every
   replica can now open what the new key will wrap. Wait for the rollout to
   finish.
3. **Second deploy**: make the new key `FERRICHECK_SECRET_KEY` and the old
   one `FERRICHECK_SECRET_KEYS_PREVIOUS`. Each replica rewraps data keys,
   TOTP secrets and push keys under the new key every 15 seconds; in the
   drill one rewrap pass did it.
4. Run `ferricheck keys status` with the new key (it reads `DATABASE_URL`,
   `FERRICHECK_SECRET_KEY` and `FERRICHECK_SECRET_KEYS_PREVIOUS`). When it
   says "Nothing is under an earlier operator key", remove the old key from
   `FERRICHECK_SECRET_KEYS_PREVIOUS` in a third deploy.
5. Keep the old key with the backups taken before step 3.

A replica missing a key that still wraps a data key fails `/readyz`, so a
deploy that forgets one stops at its first pod instead of failing runs.
Rewrapping that makes no progress for ten minutes alerts the operator
(Watching ferricheck itself).

An organization's own data key is rotated by its admins (Settings, Data,
Encryption, or `POST /api/v1/orgs/{org}/encryption/rotate`): new values are
sealed under the new key at once, and the old key's values move in the
background before it is deleted.

## Watching ferricheck itself

ferricheck alerts its operator about its own health through the same
channels and routes as everyone else's infrastructure alerts. Set
`FERRICHECK_OPERATOR_ORG` to the slug of the organization the platform team
works in, and give it a route for infrastructure alerts (Alerts, Routes);
without a route its fallback route, or its owners and admins by email, hear
them. Every 30 seconds one replica reads the database and alerts when a
condition has held long enough, and once more when it clears
(`platform.degraded` and `platform.recovered`, each with the condition as
its deduplication key):

- **The scheduler falling behind**: a due schedule waited over a minute,
  for two minutes. Checks start late.
- **The queue growing**: work a runner could take (one with the capability,
  under its location's cap) waited over five minutes, for five minutes.
- **A public pool without runners**: one with queued work or a warm floor
  and no runner online, for five minutes.
- **Deliveries failing**: at least five alert deliveries in the last 15
  minutes failed, and at least half of them, for five minutes.
- **Operator key rewrapping stuck**: values are still under an earlier
  operator key and none has moved for ten minutes.
- **The database near its connection limit**: 80% of `max_connections` in
  use, for five minutes (critical).
- **Replicas disagreeing**: live replicas run different releases, seal under
  different operator keys (critical), have clocks more than two seconds
  off the database's, or one of several has no `FERRICHECK_INTERNAL_URL`,
  for ten minutes.

Every replica says what it runs every 30 seconds and that it has gone when
it stops (`replicas`), which is how replicas that disagree show.

`/metrics` carries the same readings from any replica:
`ferricheck_scheduler_lag_seconds`, `ferricheck_queue_oldest_seconds`,
`ferricheck_pools_without_runners`,
`ferricheck_deliveries_recent{outcome}`, `ferricheck_reseal_pending`,
`ferricheck_database_connections{state}`,
`ferricheck_replicas{version,operator_key}`,
`ferricheck_replica_clock_skew_seconds` and
`ferricheck_platform_condition{condition}` (1 while a condition has alerted
and not cleared), beside the queue and pool series (Autoscaling a pool).

`deploy/helm/ferricheck/files/prometheus-rules.yaml` holds recording rules
and alerts on them, for a Prometheus that pages on its own, including
`FerricheckMetricsAbsent` when no replica is scraped at all, which no alert
from ferricheck can say. `prometheus-rules.test.yaml` beside it tests them
(`promtool test rules`). `grafana-dashboard.json` is a dashboard of the
same, with a Prometheus data source chosen when it is imported. The Helm
chart installs them with `monitoring.prometheusRule.enabled` and
`monitoring.grafanaDashboard.enabled` (a ConfigMap labelled for Grafana's
dashboard sidecar); outside Kubernetes, load the rules file into
Prometheus and import the dashboard.

## Private locations inside a company network

A private location is a set of runners you run; they only call out to the
control plane, over HTTPS, so nothing needs to be opened inbound.

1. Create the location under Settings, Locations. Its Add a runner page
   creates a location key (`fcl_`, shown once) and shows the commands for
   Docker, Compose, Kubernetes, a Linux service and the binary with it
   filled in, then names the runner that joins with it. Set
   `FERRICHECK_RUNNER_IMAGE` on the control plane (for example
   `registry.example.com/ferricheck:0.9.0`) so those commands name your
   image, and `FERRICHECK_SANDBOX_IMAGE` so a sandboxed location's commands
   carry the job image.
2. Start runners where they can reach the services to watch, as many as
   you like with one key:

   ```bash
   FERRICHECK_URL=https://ferricheck.example.com \
   FERRICHECK_LOCATION_KEY=fcl_... \
   FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \
   FERRICHECK_ALLOW_PRIVATE_TARGETS=true \
   FERRICHECK_RUNNER_LISTEN=0.0.0.0:9465 \
   ferricheck runner
   ```

   Each process registers as a runner of its own, named after its host
   (`FERRICHECK_RUNNER_NAME` overrides it), and keeps an `instance` id in
   its work directory, so a restart is the same runner and a fresh machine
   or pod a new one. Give each process its own work directory. Runners
   that registered and stay offline for 7 days are removed
   (`FERRICHECK_RUNNER_PRUNE_DAYS` on the control plane).
3. Rotate a key without stopping anything: create a second key on the
   location's Keys tab, roll it out, then revoke the first. Revoking always
   stops new registrations; "Also remove the runners that joined with it",
   on by default, ends their sessions too, which a leaked key calls for. A
   removed runner is told `410 Gone` and its process exits; whatever
   restarts it registers again only with a key that still works.
4. Stop a runner gracefully with SIGTERM: it finishes its jobs (for up to
   two minutes) and says goodbye, so it reads Disconnected rather than
   Lost. "Drain and stop" on its menu does the same from the control plane
   and waits for every job, for upgrades and scaling in. Give Kubernetes a
   `terminationGracePeriodSeconds` longer than two minutes, and `docker
   stop` a `-t` to match.

   A runner added by hand with an `fcr_` token before keys keeps working
   as it did, every process started with the token sharing one runner, and
   is never pruned. `POST /api/v1/orgs/{org}/locations/{id}/runners` still
   makes one and is deprecated.

5. Point your platform's probes at it: `/healthz` answers 200 while the
   runner's claim loop is turning (a liveness probe), `/readyz` while the
   control plane has answered a claim or heartbeat in the last two minutes
   (a readiness probe). `/metrics` is Prometheus text:
   `ferricheck_runner_queued_jobs` (jobs due at the location that no runner
   has taken, the gauge to autoscale on), `ferricheck_runner_running_jobs`,
   `ferricheck_runner_slots`, `ferricheck_runner_running_browsers`,
   `ferricheck_runner_browser_slots`,
   `ferricheck_runner_last_poll_timestamp_seconds`,
   `ferricheck_runner_claim_failures_total`, and `ferricheck_runner_info` and
   `ferricheck_runner_browser_info` with the versions as labels. Like the
   control plane's, these are unauthenticated; keep the port off the
   internet.
6. Keep it to the projects that belong there. A location inside a
   production network should not run every team's code, so its Settings
   tab has Projects: every project (the default), or chosen ones. A
   project left out does not list the location, its checks, tests, suite
   runs, sessions and deploys naming it are refused with the location's
   name, and the location's runners are never offered its work, even work
   queued there some other way, which is settled as not run after 30
   seconds with why. Leaving out a project whose checks run there is
   refused with `409`, naming each project and its checks there; once it
   goes through, that project's work waiting or running there is called
   off. A deleted project keeps its place in the grant until it is purged,
   so a restore within 30 days brings it back as it was. Shared locations
   run every project's work.

## Runners, slots and the queue

A runner tells the control plane what it can do on every claim and
heartbeat, and the Locations page shows it: the browsers that launched
(each is started once when the runner starts, and hourly), its OS and
architecture, how many of its job and browser slots are busy, and its
labels. It is offered only work it can start now, so a runner with every
browser slot busy takes HTTP work but no browser checks until one frees.

- `FERRICHECK_RUNNER_LABELS=gpu,region:eu` labels a runner: lowercase
  letters, digits and `:._-/`, at most 32; a location key's labels are
  added to those of every runner joining with it. Work that asks for
  labels goes only to runners carrying all of them. A check asks for them
  under Runner labels in its form (`runnerLabels` in the API and a deploy
  file), for one location whose runners sit in networks that reach
  different targets; suite runs ask with `ferricheck run --label`. The
  form says when no runner at a chosen location carries them.
- A location's Concurrency setting (`maxRunning`) caps the jobs its
  runners hold at once, for targets that cannot take more. Work past it
  waits in the queue, marked as held by the cap. The claim reads the count
  without locking the location, so two runners asking at the same moment
  may pass it by one claim's batch; a hard limit would make every claim at
  a busy location wait on the others.
- Work is taken in priority order: scheduled runs and their retries first,
  then work a person waits on (Run now, tests, drafts, browser sessions), then runs
  triggered through the API from CI. Within a priority the organization with
  the fewest jobs running at the location goes first, so one tenant's burst
  shares a public location with everyone's monitors.
- A scheduled run that no runner starts within the check's interval is
  skipped and recorded as not run (shown as not judged), rather than run
  late; the next one is queued on time.
- Work that no runner at its location can run, such as a Firefox check
  where every runner reports only Chromium, is settled 30 seconds after it
  falls due with what it needs, rather than waiting until it expires. The
  30 seconds also run from the last time a runner there changed what it
  says it can do, so a runner restarting, or whose browser failed to launch
  once, has them to find its browsers.
- A runner killed outright leaves the browsers of its jobs running; the
  next runner to start on the machine, as the same user, ends them, with
  whatever work directory either was given.
- A job taken away while it runs (its check deleted, its session
  ended) stops within seconds: the runner's heartbeat hears at once and
  the runner asks ferridriver to stop, killing it after five seconds.
- A runner that loses touch keeps its jobs for 90 seconds; work is handed
  to another runner at most three times, and that never spends one of the
  check's retries.
- Artifacts upload as streams, four at a time. With `s3://` storage the
  runner puts them straight into the bucket through presigned URLs, so
  runners need to reach the bucket; one that cannot falls back to streaming
  through the control plane. A file over 512 MiB is not kept, and the run
  says so.

`GET /api/v1/orgs/{org}/locations/{id}/queue` lists due work waiting at a
location by what it needs (kind, resource, browser, labels, isolation,
priority), with how long the oldest has waited and whether any runner
there can run it. The control plane's `/metrics` has the same as
`ferricheck_queue_depth{location,kind,resource,browser,labels,isolation,priority}`,
the gauge to autoscale a pool on, beside `ferricheck_offers_expired_total`
(offers a runner did not acknowledge in time) and
`ferricheck_jobs_unrunnable_total`.

### Autoscaling a pool

`GET /api/v1/orgs/{org}/locations/{id}/signals` is what an autoscaler
polls for one pool, named by its ID or its slug as every location route
is:

```json
{
  "poolId": "…", "slug": "eu-pool", "public": false, "workers": 3,
  "slots": { "cpu": { "free": 2, "total": 24 }, "browser": { "free": 1, "total": 12 } },
  "queued": 40, "offered": 2, "running": 21, "unsatisfiable": 5, "oldestQueuedSeconds": 74,
  "desiredMinimum": 2, "desiredWorkers": 8,
  "requirements": [
    { "kind": "suite", "resource": "browser", "browser": "chromium", "labels": [], "isolation": "process",
      "queued": 35, "offered": 2, "running": 20, "oldestQueuedSeconds": 74,
      "workers": 3, "freeSlots": 1, "unsatisfiable": 0, "scalable": true }
  ]
}
```

- `workers` and `slots` count the runners that called in within two
  minutes. Per requirement (kind, resource, browser, labels, isolation),
  `workers` and `freeSlots` count only those that can run it, and
  `unsatisfiable` the queued work none of them can.
- `desiredWorkers` is the number to scale to: the running, offered and
  queued work divided by the slots a worker of this pool usually has,
  rounded up, and never below `desiredMinimum`. Work no runner of the pool
  has ever been able to run (a browser none has, labels none carries) is
  left out, since more of the same runners would not take it either.
- `desiredMinimum` comes from the pool's minimum schedule, a warm floor by
  time window so a monitoring pool is never cold when its checks fall due.
  Set it with `PATCH /api/v1/orgs/{org}/locations/{id}`:

  ```json
  { "minimumSchedule": { "timezone": "Europe/Berlin", "windows": [
      { "days": [1, 2, 3, 4, 5], "start": "07:00", "end": "20:00", "workers": 4 },
      { "days": [1, 2, 3, 4, 5, 6, 7], "start": "00:00", "end": "24:00", "workers": 1 } ] } }
  ```

  Days are ISO weekdays (1 is Monday), times `HH:MM` in the schedule's time
  zone, a window ending at a later time on the same day (`24:00` at the
  latest; split one across midnight in two). Overlapping windows take the
  largest.

A private pool's signal needs a key of its organization with
`checks:read`. A public pool's is for the platform's staff, who can also
scrape it: `/metrics` carries every pool as
`ferricheck_pool_desired_workers{pool,pool_slug}`,
`ferricheck_pool_desired_minimum`, `ferricheck_pool_workers`,
`ferricheck_pool_oldest_queued_seconds`,
`ferricheck_pool_slots{resource,state}`,
`ferricheck_pool_jobs{kind,resource,browser,labels,isolation,state}` and
`ferricheck_pool_unsatisfiable_jobs{kind,resource,browser,labels,isolation}`,
read from the database at each scrape (any replica answers alike). Each
pool exports its 16 busiest requirement sets; the rest are summed into one
series with `kind="other"`.

With KEDA, scale the runner Deployment on the API through the metrics-api
scaler, targeting one worker per unit of `desiredWorkers`:

```yaml
apiVersion: keda.sh/v1alpha1
kind: ScaledObject
metadata:
  name: ferricheck-runners
spec:
  scaleTargetRef:
    name: ferricheck-runner
  minReplicaCount: 0
  maxReplicaCount: 50
  triggers:
    - type: metrics-api
      metadata:
        url: "https://ferricheck.example.com/api/v1/orgs/acme/locations/eu-pool/signals"
        valueLocation: "desiredWorkers"
        targetValue: "1"
        authMode: "bearer"
      authenticationRef:
        name: ferricheck-api-key
---
apiVersion: keda.sh/v1alpha1
kind: TriggerAuthentication
metadata:
  name: ferricheck-api-key
spec:
  secretTargetRef:
    - parameter: token
      name: ferricheck
      key: api-key
```

Or with the Prometheus scaler, the query
`max(ferricheck_pool_desired_workers{pool_slug="eu-pool"})` and a threshold
of 1. A generic autoscaler (a cloud autoscaling group, Nomad) polls the
same endpoint every 15 to 30 seconds and sets its desired capacity to
`desiredWorkers`; keep its own minimum at zero and let `desiredMinimum`
hold the floor, so the schedule lives in one place. Scale down slowly
(several minutes of a lower number): a runner stopping lets its leases
lapse, and its work is handed out again.

Upgrade the control plane before its runners. A runner from before
capabilities keeps working against a newer control plane for at least one
release: it is handed jobs as before and treated as able to run anything,
so it is never offered labelled work. A newer runner against an older
control plane logs that the control plane must be upgraded and takes no
work.

### Sandboxes and public pools

Suites, browser sessions and every job with a browser (browser checks,
performance and accessibility audits, the AI author's look at a page) run
code an organization chose. On a public pool, which serves every
organization, that work goes only to runners that sandbox it: each job in a
fresh container of the job image, with no network but the job's own egress
proxy, removed when the job ends. A public pool takes no other runner: one
without a sandbox is refused (`403`, saying to set `FERRICHECK_SANDBOX`) when
it registers and on every claim and heartbeat, and stops rather than
retrying. Staff join the platform's runners to a public pool with its keys,
which only they can make. A private pool runs everything as processes unless its
admins turn on "Run customer code only in sandboxes" under Settings,
Locations (or `PATCH /api/v1/orgs/{org}/locations/{id}` with
`{ "isolation": "sandbox" }`); public pools always require it.

A sandboxed runner:

```bash
FERRICHECK_URL=https://ferricheck.example.com \
FERRICHECK_LOCATION_KEY=fcl_... \
FERRICHECK_SANDBOX=docker \
FERRICHECK_SANDBOX_IMAGE=registry.example.com/ferricheck-job@sha256:... \
FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \
FERRICHECK_RUNNER_LISTEN=0.0.0.0:9465 \
ferricheck runner
```

| Variable | Purpose |
| --- | --- |
| `FERRICHECK_SANDBOX` | `docker` or `podman`: the runtime whose command line makes the containers; `kubernetes` for a pod per job through `kubectl` (Sandboxed runners on Kubernetes) |
| `FERRICHECK_SANDBOX_CLI` | The runtime's command, when it is not on `PATH` |
| `FERRICHECK_SANDBOX_IMAGE` | The job image, pinned by digest; the runner warns about a tag |
| `FERRICHECK_SANDBOX_CPUS`, `FERRICHECK_SANDBOX_MEMORY_MB`, `FERRICHECK_SANDBOX_PIDS` | Per job (default 2 CPUs, 2048 MiB with no swap beyond it, 1024 processes); a suite unit with several workers gets that many times each |
| `FERRICHECK_SANDBOX_DISK_MB` | The scratch tmpfs, and what the job's directory may hold before its container is killed (default 2048) |
| `FERRICHECK_SANDBOX_GRACE` | Seconds past the job's own limit (the check's timeout, the unit's, the session's) before its container is killed (default 60) |
| `FERRICHECK_SANDBOX_SECCOMP` | A seccomp profile in place of the runtime's default |
| `FERRICHECK_SANDBOX_USER` | The `uid:gid` jobs run as; the runner's own by default, never root |
| `FERRICHECK_SANDBOX_RUNTIME_CLASS`, `FERRICHECK_SANDBOX_NODE`, `FERRICHECK_SANDBOX_NAMESPACE`, `FERRICHECK_SANDBOX_OWNER_POD`, `FERRICHECK_SANDBOX_OWNER_UID`, `FERRICHECK_SANDBOX_NETWORK_POLICY` | Kubernetes only, all set by the Helm chart: the gVisor or Kata class job pods run in (required), the runner's node, namespace and pod, and the network policy that must shut job pods in (default `ferricheck-sandbox-jobs`) |

- **Run sandboxed runners on hosts of their own.** Using the Docker socket
  is root on the host, so a sandboxed runner belongs on a machine that runs
  nothing else, never beside the control plane. Rootless Podman narrows
  that.
- **The work directory is shared at its own path.** The runtime mounts each
  job's directory into its container at the same path, so a runner that is
  itself a container mounts the host directory at the same path
  (`-v /var/lib/ferricheck:/var/lib/ferricheck`), and on a Mac with Colima
  or Docker Desktop it lives under the home directory. Avoid a path through
  a directory named `target`: ferridriver never takes test files from one.
  Jobs run as the runner's user, so the directory must be writable by it.
- **What a job's container gets:** no network interface but loopback, where
  the runner's bridge leads to the job's egress proxy (its tunnel, or out
  under the private-address policy, so the sandbox reaches neither private
  addresses nor the host); a read-only root, every capability dropped, no
  new privileges and the runtime's seccomp profile; the limits above; its
  own directory and nothing else of the runner's; no token or credential of
  any kind, its files and events leaving through the runner. HTTP-family
  checks run in the runner itself, under `FERRICHECK_ALLOW_PRIVATE_TARGETS`.
- **Leftovers.** Containers are named `ferricheck-job-<job>` and labelled
  `ferricheck.job` and `ferricheck.sandbox`. A runner that crashes takes its
  containers with it (each ends when the runner's end of its pipe closes),
  and one starting again removes any its last run left.
- Starting a container adds about 80 ms to a job (Docker on Colima, eight
  cores), and removing it about 25 ms.

`serve --embedded-runner` takes the same settings. Without them its pool
`local` runs every organization's browser jobs in the control plane's own
process and says so at startup: a single-binary install for organizations
its operator trusts, and nothing more. It refuses to start while another
control plane replica uses the database, and a replica started beside it
raises the platform's "replicas disagree" alert (critical). The database
holds every other public pool to `sandbox`.

#### The job image

`Dockerfile.sandbox` builds it: ferridriver at the commit the control plane
pins, Chromium and axe-core (`--build-arg BROWSERS="chromium firefox webkit
axe"` for more), and `ferricheck-sandbox`. Nothing of the control plane or
the runner is in it.

```bash
docker build -f Dockerfile.sandbox -t registry.example.com/ferricheck-job:0.2.0 .
docker push registry.example.com/ferricheck-job:0.2.0
docker buildx imagetools inspect registry.example.com/ferricheck-job:0.2.0   # its digest
```

A ferridriver already built for the image's architecture replaces the stage
that compiles one: `--build-context ferridriver=<dir holding ferridriver>`
(`just sandbox-image` passes its arguments on). To update, build and push a
new image, set `FERRICHECK_SANDBOX_IMAGE` to the new digest and restart the
runners one at a time: a runner pulls a missing image before it takes work,
and a job never pulls (`--pull never`), so every job of a runner runs the
image it started with. Going back is the old digest. Keep `FERRIDRIVER_REV`
in step with the `ferridriver-*` revision in `Cargo.toml`, which the
runner's trace reading comes from.

### Proxies

The runner reads `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` (or
their lowercase forms) once, at start, for two kinds of traffic:

- Its own connection to the control plane.
- HTTP, multistep and SSL checks. A TLS target is reached through a
  `CONNECT` tunnel, so certificates and client certificates work end to end;
  a plain HTTP target is requested from the proxy in absolute form. Only
  `http://` proxy URLs are supported for checks; credentials in the URL
  (`http://user:password@proxy:3128`) are sent as `Proxy-Authorization`.
- Browser checks: the browser is launched with the proxy as Playwright's
  `proxy` option (bypassing `NO_PROXY`), and the script's own requests see
  the same variables. A browser does not use the runner's CA file or a
  check's client certificate; a site signed by a private CA needs the CA in
  the runner host's trust store, or the check's "Ignore HTTPS errors".

`NO_PROXY` takes host names (matching subdomains too), IP addresses and
CIDR ranges, comma separated, and `*` for everything. Both kinds of traffic
read the same variables, so a runner that reaches the control plane
through the proxy but internal services directly lists those services in
`NO_PROXY`:

```bash
HTTPS_PROXY=http://proxy.corp.example.com:3128 \
NO_PROXY=.corp.example.com,10.0.0.0/8 \
ferricheck runner
```

TCP and DNS checks connect directly. A check going through the proxy shows
the proxy's address as the remote address on the run page. A runner left
on the default, refusing private targets, resolves a target's name itself
before using the proxy and refuses it if any address is private, so such a
runner needs DNS that resolves public names. Browser checks do not use these
settings yet.

### Certificate authorities and client certificates

- A proxy that inspects TLS, or internal services signed by a company CA:
  give the runner the CA's certificates in PEM with
  `FERRICHECK_CA_FILE=/etc/ssl/corp-ca.pem` (`--ca-file`). They are trusted
  beside the public roots for the control plane connection and for every
  HTTP, multistep and SSL check.
- One location's services: set the location's TLS defaults (a trusted
  CA, a client certificate and its key) on its Settings tab. Checks at
  the location use them unless they set their own.
- One check: its Options (HTTP), its certificate fields (SSL) or the
  section under its steps (multistep). A multistep step may also carry its
  own `tls` through the API.

CA bundles and client certificates are public and can be pasted as PEM; the
private key must be a secret, referenced as `{{NAME}}` (add it under
Secrets with "Several lines" on, so its line breaks survive). Like every
secret, it is decrypted only into the job that references it. A runner
whose check cannot use its material (a secret not found, PEM that does not
parse) records an error the check is to blame for.

Through the API and `deploy`, the same options are a `tls` object:

```toml
[[check]]
key = "intranet"
name = "Intranet"
kind = "http"
config = { url = "https://intranet.corp.example.com/health", tls = {
  caBundle = "{{CORP_CA}}", clientCert = "{{CLIENT_CERT}}", clientKey = "{{CLIENT_KEY}}",
} }
```

### When a location loses its runners

A private location whose runners have all been silent for its alert delay
(10 minutes by default, set on the location's Settings tab, or off) is
reported once, and again when a runner is back. So is one with checks whose
runners never connected, once that delay has passed since it was made. A
paused location is not reported: pause one (its Settings tab) for planned
network work, and its scheduled checks are skipped rather than failed. A runner older than the
control plane is reported once per version. The reports go to the channels
of the routes that cover locations, runners and tunnels (Alerts, Routes,
For "Locations, runners and tunnels"); with none, the fallback route takes
them, which emails the owners and admins until it is changed. PagerDuty and other
incident tools receive an offline report and its recovery under one
deduplication key, so the recovery resolves the page.

### Acknowledging from PagerDuty, Jira Service Management or incident.io

A channel to one of these tools can take back what happens there: an
alert acknowledged or resolved in the tool acknowledges or resolves the
incident in ferricheck. The channel's page gives the address,
`<public URL>/api/v1/inbound/<channel id>`; set it up in the tool, then
put the secret under the channel's Edit, Signing secret:

- PagerDuty: a generic v3 webhook subscription on the service, for
  `incident.acknowledged` and `incident.resolved`; paste the signing
  secret PagerDuty shows.
- Jira Service Management: an outgoing Webhook integration (Premium or
  Enterprise) for Acknowledge and Close, with the header
  `Authorization: Bearer <secret>` and a secret of your own of 16
  characters or more; enter the same secret.
- incident.io: a webhook endpoint for escalation status updated and alert
  resolved; paste its signing secret (`whsec_...`).

A request that does not verify is answered 401 and changes nothing. The
timeline says where it came from ("In PagerDuty, by Ana Example") and the
audit log records the `inbound` method; the tool is not sent back the
acknowledgement it reported. Emails, push notifications and chat messages
carry an "Acknowledge or resolve" link to `/respond/<token>`: one sent to
a person acts as them, without signing in, for 14 days or until the
incident is resolved, recorded with the `link` method; one in a chat room
asks whoever opens it to sign in. The delivery log keeps that a link was
sent, never the link.

### Upgrading runners

Upgrade the control plane first. A runner speaking an older runner
protocol than the control plane's (5) is refused every job: register,
claim and heartbeat answer `426 Upgrade Required`, naming the protocol it
speaks and the one it needs, and it stops. A runner of the current
protocol that is older than the control plane reads Outdated beside its
status and keeps working; the location page offers the commands to
upgrade, one runner at a time.

To stop old runners taking work, set `FERRICHECK_MIN_RUNNER_VERSION` on
the control plane, such as `0.9.0`. Runners older than it are answered
`426 Upgrade Required` on register and claim, with the minimum and how to
upgrade. Such a runner logs that one line, finishes the jobs it holds,
says goodbye and exits non-zero, rather than retrying; it reads
Unsupported on its location and runner pages until it is upgraded and
started again with the same work directory, when it is the same runner.
Leave it unset unless you mean it: a refused runner at a private location
stops that customer's monitoring.

A runner from before suite listings advertises no `listing` jobs, so
`run_suite_files` needs a location with an upgraded runner; suite runs
themselves are unaffected.

### Locations and runners from a terminal

The CLI drives the same API as the location pages, with an API key whose
role is admin, and prints a table, or `--output json` for scripts:

```bash
ferricheck locations list
ferricheck locations projects office --project payments --project storefront
ferricheck locations projects office --all
ferricheck locations keys list office
ferricheck locations keys create office --name k8s --label subnet:a
ferricheck locations keys revoke office k8s --disconnect
ferricheck runners list --location office
ferricheck runners pause office-1
ferricheck runners resume office-1
ferricheck runners drain office-1
ferricheck runners remove 0192a3b4-0000-7000-8000-000000000000
```

`locations list` shows each location's ID, status, runners online of
total, the versions they run and the projects it runs. `locations
projects` shows a location's projects, or with `--all` or `--project`
sets them. `keys create` prints the key once. A
runner is named by its id or its name; `--location` narrows a name that
two locations share.

## Capacity

Measured with `just load` (`crates/ferricheck-load`), which starts two
release replicas of `ferricheck serve` on one database behind a TCP
balancer, real `ferricheck runner` processes and a real tunnel agent, and
drives them through the API and `ferricheck run` as customers do. Each
scenario signs up an organization of its own; the JSON report lands in
`data/load/report.json`. Give it a database of its own:

```bash
FERRICHECK_LOAD_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5455/ferricheck_load \
FERRICHECK_FERRIDRIVER=/path/to/ferridriver just load all
```

The numbers below come from one Apple M5 Max (18 cores, 48 GiB, macOS 27)
holding everything: both replicas, every runner and browser, the agent,
and Postgres 18 in a Lima VM (8 vCPU, 15.6 GiB), with ferridriver built
`release-fast`. The machine was running other work at the same time, so
treat them as a floor rather than a ceiling.

- **A 5,000-test suite** (25 tests a file, 20 ms each) on 8 runners with
  4 browser slots each. Listing took 0.6 s and `ferricheck run` shipped
  it (hash, upload, create) in 1.9 s; the control plane packed 167 units.
  The first result arrived 3.6 s after shipping and the last at 19.3 s:
  318 results a second on average, 366 at the peak, with no unit handed
  out twice. The run page's reads on the finished run: the run 11.5 ms
  p50 (21 ms p95), every test of it 42 ms (137 ms), the first page of
  1,000 results 14 ms (31 ms), all 5,000 results in 6 pages 83 ms, the run
  list 8.6 ms (15 ms). The replicas held 126 and 74 MiB.
- **40 agent sessions at once** (`cdp`) on 4 runners with 10 browser
  slots each, so the pool was exactly full. Admission took 1.9 s at p50
  and 7.9 s at p95, the last ones waiting for runners to report the
  slots the first ones freed, with no refusal; each browser was up 0.6 s
  (p95 2.7 s) after admission and all 40 within 13.5 s. CDP clients
  connected through the second replica, half of them relayed to the
  first: the handshake took 10.6 ms (31 ms p95) and a CDP round trip
  4.6 ms (12.8 ms). Ending all 40 took 0.5 s. A session costs the runner
  machine 170 to 365 MiB (one Chromium and its `browser serve`, measured
  from the machine's memory in use, not resident sizes, which count the
  browser's shared pages once per process); the replicas' own memory did
  not move. 200 sessions therefore need runner hosts with about 75 GiB
  between them, more than this machine had.
- **Monitors under a CI burst.** 200 HTTP monitors every 10 seconds (20
  runs a second) on 2 runners with 16 CPU and 4 browser slots each, then a
  2,000-test suite on the same pool for 59 seconds. Every scheduled run
  ran: 1,130 during the burst, starting 81 ms after it fell due at p50
  and 327 ms at p95, against 44 ms and 237 ms before it. The first
  measurement skipped one run in ten during the burst: the runner dropped
  its claim whenever a job ended while its browser slots were full, and
  the offers in the dropped answer outlived the monitors' interval. That
  is fixed in the runner.
- **A replica and a runner killed mid-run.** A 1,200-test suite (400 ms
  a test) on 4 runners, 4 sessions held and a tunnel carrying traffic,
  everything connected through the balancer. With the first replica
  killed at 30% of the results, every session was held by the second
  replica 227 ms later and answered CDP in 2.7 ms, and the tunnel opened
  connections again after 257 ms. With a runner killed at half way, its 4
  units went out again once their leases expired. The run passed in 111 s
  with exactly one final result for each of the 1,200 tests.
- **A tunnel for 30 minutes.** The job's proxy (the runner's egress code)
  on the second replica, the agent on the first, so every byte crossed
  the link between them; 4 connections downloading at once and a 64-byte
  echo every half second. It carried 1,855 GiB, 1,055 MiB/s on average
  and between 598 and 1,333 MiB/s in any one minute as the machine's other
  work came and went, with no connection dropped. The echo took 13.9 ms
  at p50, 26 ms at p95 and 31 ms at p99 behind the downloads. The
  replicas held 187 and 149 MiB in the first minute and 132 and 134 MiB in
  the last.

The scenarios take their sizes as flags (`--tests`, `--sessions`,
`--monitors`, `--tunnel-minutes`, ...); `ferricheck-load --help` lists
them.

## Trace correlation and OpenTelemetry export

Under Settings, Observability:

- Trace propagation (on by default) sends a W3C `traceparent` with a fresh
  trace id per run on every request of HTTP and multistep checks, with an
  optional `tracestate`. A browser check sends it only to the hosts it names
  under Trace hosts, so analytics and other third parties never see it. A check that sets its own `traceparent` header
  keeps it. The run page shows the trace id, linked through the trace link
  template you set (`https://tracing.example.com/trace/{traceId}`).
- OpenTelemetry export sends one span per run to an OTLP/HTTP endpoint,
  JSON encoded, with `ferricheck.check.*`, `ferricheck.location.*`,
  `ferricheck.run.*` and `ferricheck.timing.*_ms` attributes and the run's
  own trace and span ids, so the target's spans appear under it. A base URL
  gets `/v1/traces` added. Headers (an API key) are stored encrypted and
  never shown again. Spans travel the notification outbox, so a collector
  that is down receives them once it is back; one that refuses a span with
  a 4xx other than 408 or 429 is not retried. The page shows how the last
  export went. The endpoint must be HTTPS (or HTTP to localhost) and, like
  webhooks, may not be a private address unless
  `FERRICHECK_ALLOW_PRIVATE_EGRESS` is set.

Every run also records the runner, its version, its ferridriver build and,
for browser and performance checks, the browser and its version, and keeps
them after the run's job is deleted.

## Security notes

- Leave `FERRICHECK_ALLOW_PRIVATE_TARGETS` off on runners in public
  locations. HTTP and TCP checks then refuse private addresses. Public
  locations run browser work only on sandboxed runners (see Sandboxes and
  public pools), whose jobs leave through a proxy of their own that
  resolves each name once and refuses private, loopback and link-local
  addresses, and have no other way out. On a runner without a sandbox,
  `FERRICHECK_EGRESS_PROXY=true` points every browser job at the same
  proxy, but a page or script can still go around it (a socket the proxy
  settings do not cover, a browser of its own), so such a runner must sit
  in a network with no route to anything private.
- Everything the control plane fetches from an address a customer chose
  (webhooks and channels, OTLP collectors, web push, status subscribers,
  secret stores, OAuth client metadata, identity providers and CI issuers,
  and every endpoint their discovery documents name) goes through one
  client that refuses private, loopback, link-local, NAT64 and 6to4 forms
  of them, written as a name or as an address, and follows no redirect,
  unless `FERRICHECK_ALLOW_PRIVATE_EGRESS` is set for a self-hosted install
  that alerts internal services. That client ignores `HTTPS_PROXY`,
  `HTTP_PROXY` and `ALL_PROXY`: a proxy resolves names itself, so the check
  would not see where a request went. The control plane's own calls (the
  Messages API, Stripe, sign-in with GitHub or Google) still use them. A
  network that lets the control plane out only through a proxy therefore
  cannot deliver to customers' addresses; there is no setting that routes
  that client through one.
- `/metrics` lists every pool and the platform's state, so it is never
  served unguarded. With `FERRICHECK_METRICS_TOKEN` the API's address
  answers it to a scraper sending `Authorization: Bearer <token>` and
  `401` to anyone else; with `FERRICHECK_METRICS_BIND` (`0.0.0.0:9464`) it
  is served on that address alone, which only the scraper's network should
  reach (the Helm chart does this). With neither it is not served. A
  runner's `/metrics` is on its own `FERRICHECK_RUNNER_LISTEN` address.
- Every response carries `X-Content-Type-Options: nosniff`,
  `X-Frame-Options: SAMEORIGIN` and a referrer policy, and HSTS when the
  public URL is HTTPS. The web app's pages add a content security policy
  that holds scripts, connections, frames and forms to its own origin and
  forbids framing by any other. Files a run produced (screenshots, videos,
  trace entries, visual baselines) are served under a `sandbox` policy, so
  one a job crafted as HTML renders in an origin of its own with no script.
  Session cookies are `HttpOnly`, `SameSite=Lax`, and `Secure` behind
  HTTPS.
- Rotate `FERRICHECK_SECRET_KEY` in two deploys, as Operator key rotation
  describes; an organization's own data key is rotated by its admins.

## API rate limits

Every request with an API key counts against the key and against its
organization, whose budget all of its keys share; a browser session counts
against the person. Budgets are per minute and refill continuously (GCRA),
so a client that waits `Retry-After` is let through.

- Free: 300 per key, 600 per organization.
- Team: 600 per key, 1200 per organization.
- Enterprise: 1200 per key, 6000 per organization.
- Browser sessions: 1200 per person on every plan.

Responses say where a client stands, per
[draft-ietf-httpapi-ratelimit-headers](https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/):

```
RateLimit-Policy: "key";q=600;w=60, "org";q=1200;w=60
RateLimit: "key";r=412;t=38, "org";r=1007;t=12
```

`r` is what remains; `t` is the seconds until the quota is whole again, or,
once it is spent, until the next request is accepted. A refused request
answers `429` with `Retry-After` and costs nothing. An MCP tool call counts
each API request it makes, the `whoami` that finds its organization
included. Heartbeat pings are limited to 30 a minute per check.

## Audit log

Admins read it under Settings, Audit log, filtered by who, what, resource
and dates, and download it as JSON Lines (`GET
/api/v1/orgs/{org}/audit/export`, same filters). Each entry names the
actor as they were then, how they authenticated (web, API key, MCP with
the client's name, a CI job's exchanged token, password, GitHub, Google, or
ferricheck itself), the
address and user agent, and for check and settings edits what changed.
Sign-ins, failed sign-ins and account changes appear in each of the
person's organizations.

To stream it to a SIEM or log drain, point a webhook channel at the
collector and turn on its audit stream (or subscribe it to
`audit.recorded`). Entries arrive signed, as `{ "type": "audit.recorded",
"timestamp", "data": <entry> }`, retried for about two hours, and logged
with every other delivery.

## Webhooks

Requests follow [Standard Webhooks](https://www.standardwebhooks.com/):
`webhook-id` (the same on retries and replays; use it to deduplicate),
`webhook-timestamp` and `webhook-signature: v1,<base64>`, an HMAC-SHA256 of
`id.timestamp.body`. A secret starting `whsec_` is base64 and signs with its
decoded bytes, as the Standard Webhooks libraries expect; any other secret
signs with its own bytes. `X-Ferricheck-Signature: t=<unix>,v1=<hex>` (HMAC
of `t.body` with the secret's bytes) is still sent.

Rotate a secret from the channel's edit dialog or `POST
.../channels/{id}/rotate-secret`: the new secret is shown once, and for the
overlap (a day by default, at most a week) every request carries a
signature with each secret. A channel can also subscribe to events beyond
its routes: incidents for every check, checks created, updated and
deleted, runs failing and recovering, deploys and audit entries.

Alerts, Deliveries (at organization level, inside each project, and on
each channel's page) lists what was sent where, each attempt's status
code, latency and response, and the message as sent without credentials,
and sends one again under the same `webhook-id`. A delivery retries with
backoff for about two hours; one that gives up marks its channel Failing
until a delivery arrives, and the organization's owners and admins are
emailed once, never through the failing channel. An endpoint answering
`410 Gone` is switched off, with the reason shown.

## Incident tools

- Jira Service Management: create an API integration under Operations and
  paste its key. Alerts are created with the incident id as the alias and
  acknowledged and closed by it.
- incident.io: create an HTTP alert source and enter its ID (the end of its
  URL) and secret. Alerts fire and resolve under the incident id; incident.io
  has no acknowledged state.
- ServiceNow: a user with the `evt_mgmt_integration` role. Events go to
  `/api/global/em/jsonv2` with the incident id as `message_key`; resolution
  sends severity 0, which closes the alert.
- Jira issue: an account email and API token, a project key and issue type.
  One issue per incident, commented on when it is acknowledged and resolved;
  with a resolve transition ID it is also moved, for example to Done.

## Status pages

Each status page is served at `/status/{slug}` on the public URL, and once
verified, at its custom domain's root. Verification looks up the domain
and accepts a CNAME naming the public URL's host, or, for an apex domain
behind a DNS host that flattens CNAMEs, addresses that are all the public
host's. Point the domain at the proxy in front of the web app; ferricheck
issues no certificates. With Caddy, on-demand TLS issues one per verified
domain on its first request, asking ferricheck first:

```
{
  on_demand_tls {
    ask http://web:3000/api/v1/public/domains/check
  }
}

https:// {
  tls {
    on_demand
  }
  reverse_proxy web:3000
}
```

`domains/check?domain=` answers 200 only for a verified domain of a
published page, so nobody can make the proxy request certificates for
names of their choosing. The proxy must pass the `Host` header through
(Caddy does), since the web app routes by it.

Subscriber email goes through `FERRICHECK_SMTP_URL` from
`FERRICHECK_MAIL_FROM`, so publish SPF and DKIM for that sender's domain:
a page's subscribers are many strangers' inboxes, and mail failing either
lands in spam. Every message carries `List-Unsubscribe` and
`List-Unsubscribe-Post` (RFC 8058), which large mailbox providers require
of bulk senders. Deliveries are queued one per subscriber in
`status_deliveries` and sent by every replica's delivery loop; a failed
send is retried ten times over about eight and a half hours, and a webhook
subscriber still failing then is disabled and shows so in the page's
Subscribers tab.

Announced maintenance is moved along every 30 seconds, so a report starts
and completes within half a minute of its window. Public pages are cached
30 seconds per replica and marked cacheable as long by any CDN in front;
a change drops each replica's copy at once.

## Data controls

Settings, Data sets how long this organization keeps raw runs, artifacts
and its audit log, at most what its plan allows, and the most any check may
keep of its trace and video; one that sets nothing keeps what its plan
allows (free: runs and audit 30 days, artifacts 7). Shorter retention
applies at the next hourly maintenance; shorter artifact retention also brings forward the expiry of
artifacts already kept. A capture limit refuses checks asking for more and
holds existing ones to it when they run, tests included.

The same page downloads everything the organization holds as JSON Lines
(`GET /api/v1/orgs/{org}/data-export`): its settings, checks and their
history, alerting, incidents, status pages, members, keys, runs and audit
log, without secret values, tokens or channel credentials. Deleting the
organization (General) takes effect at once and frees its address; its
artifacts are then removed from storage and its records from the database
within a few minutes.

## Runs ferricheck could not judge

A run that ends in `error` because of ferricheck itself (a runner that
stopped responding, a job that could not be prepared, ferridriver unable to
start, no runner at the location able to run it) is shown as not judged. It is retried at once from another of the
check's locations when one has a runner online, and never opens or holds an
incident, notifies anyone, or counts against uptime. A script that does not
compile or defines no tests is the check's own error and counts like a
failure. A scheduled run no runner started within its interval is
recorded the same way, as not run, and is not retried. `ferricheck_platform_errors_total`
counts the first kind; a rising rate points at a runner or location to look
after. A run that was never sent because a name its check reads has no
value (cause `configuration`) is not judged either, and is not retried
elsewhere, since every location would read the same.

## Variables, secrets and environments

Checks read `{{NAME}}` (HTTP, multistep, TCP, DNS and SSL fields, a browser
check's context) and `process.env.NAME` (browser scripts, including
`const { NAME } = process.env`) from variables. A variable is plain, shown
in the app, the API and results as it is, or secret: encrypted, never
shown again and redacted from every result. Use plain ones for base URLs,
account names and feature flags, and secrets for anything that grants
access. A check reads only the names its definition names; a name a script
builds at run time (`process.env[name]`) is not sent.

Each can be defined for the whole organization, for a project, or for one
of the project's environments; all of them are in one table under
Variables, at organization level the organization's own and every
project's, inside a project everything its checks read. An environment
such as `staging` holds its own values over the project's, and a check
targets one environment or none; a check can also carry plain values of
its own. A check reads each name from its own values first, then its
environment, its project and the organization; a value another hides is
marked "Hidden by" in the list, and the Environment filter shows exactly
what one environment's checks read.

Each row says how many checks read it and opens a panel with them, when a
run last received it, and its history: every new value is a version, and
a replaced secret can be restored for 30 days. A run's Values tab says
which value of each name it read and where from (a secret by its version),
its Changes tab names a value read differently from the last pass, and a
check's Values tab says what its next run reads. A run whose check reads a
name nothing defines is not sent: it shows as not judged, naming the
variable, and opens no incident. Deleting a variable checks
read is refused when nothing else defines the name; when a broader value
does, the confirmation says what the checks read instead. An environment
that checks run in, or that a CI trust policy releases, cannot be deleted.

So one script that opens `process.env.BASE_URL` monitors staging and
production as two checks, each targeting its environment. A performance
check's page may use plain values but not secrets, because the browser's
trace keeps the URL it loaded.

A secret can also stay in your own store. Under Variables, Stores (at
organization level), Add store opens a page for Vault, AWS Secrets Manager,
GCP Secret Manager, Azure Key Vault or 1Password. Every one but 1Password
trusts a short-lived token ferricheck signs, and the store's panel gives
the issuer (your `FERRICHECK_PUBLIC_URL`, which the provider must reach),
the subject and the audience to trust:

- Vault: a JWT auth role with `bound_audiences` and `bound_subject`, or a
  Vault token kept instead.
- AWS: an IAM OpenID Connect identity provider and a role whose trust
  policy names the subject.
- GCP: an OIDC provider in a workload identity pool, `google.subject`
  mapped from `assertion.sub`, with Secret Manager Secret Accessor for the
  subject's principal or a service account it acts as.
- Azure: a federated credential on an application, audience
  `api://AzureADTokenExchange`, with Key Vault Secrets User on the vault.
- 1Password: a Connect server's address and an access token, kept
  encrypted.

A secret then names the store and a reference: `web/stripe#api_key` in
Vault, a Secrets Manager name or ARN, a GCP secret's name (or
`name/versions/3`), an Azure secret's name (or `name/version`), each with
`#field` for one field of a JSON secret, or `vault/item#field` in
1Password (by name or id, `password` by default). It is read when a run
needs it and kept in memory for the store's cache time (five minutes by
default). If the store refuses, the run is not judged and the store shows
the error; Test on the store tries a reference without showing it.

A store reads anything its identity in your Vault or cloud reaches, so
choose under Projects on its page which projects' secrets may name it. A
store shared with none serves only the organization's own secrets, which
every project's checks read. Taking a project off the list stops its runs
reading from the store at once: they are not judged until the project's
secrets read from somewhere else. Stores that projects' secrets already
named were shared with those projects on upgrade.

Every address of a store must be https. A store saved with an http
address before that rule stops reading until its address is changed.
Changing the address, tunnel or certificate authority of a store that
keeps a token (Vault or 1Password) takes the token again, so a kept token
is only ever sent where it was given for.

A store on a private network is reached through one of a project's tunnels
(Network on its page): add the store's host and port to the tunnel's
allowlist, and give the store's certificate authority when it is your own.
Only that project's secrets may then read from it, and the tunnel cannot
be deleted while the store uses it. ferricheck speaks TLS to the store
itself, so the tunnel's agent never sees a token or a value.

A deploy file names a store's secrets, never a secret's value:

```toml
[secrets.STRIPE_KEY]
store = "vault-prod"
reference = "web/stripe#api_key"

[environments.staging.secrets.STRIPE_KEY]
store = "vault-prod"
reference = "web/stripe-staging#api_key"
```

`ferricheck export` writes them back the same way. A deploy never replaces
a secret whose value ferricheck keeps, and such a secret is left out of
an export.

From a terminal, `ferricheck variables list|set|unset|usage` (secret values
from standard input or `--from-env`, never the command line); over MCP,
`list_variables`, `set_variable` (plain only), `delete_variable`, `get_check_values` and
`list_environments`. The API is `/api/v1/orgs/{org}/variables` and
`/api/v1/orgs/{org}/projects/{project}/variables` (`kind` plain or secret),
with `/environments` beside them; `GET /api/v1/orgs/{org}/environments`
and `/browser-files` list every reached project's, paged and narrowed by
`?project=`.

## Monitoring as code

`ferricheck deploy` syncs a project to a TOML declaration in the API's own
shape. Checks are matched by `key`; checks made in the web app have no key
and are never touched.

```toml
project = "default"

[[check]]
key = "api-health"
name = "API health"
kind = "http"
intervalSeconds = 60
locations = ["eu-west"]
config = { url = "https://api.example.com/health", assertions = [
  { source = "status_code", comparison = "equals", target = "200" },
  { source = "json_body", property = "$.status", comparison = "equals", target = "ok" },
] }

[[check]]
key = "checkout"
name = "Checkout"
kind = "browser"
intervalSeconds = 600
locations = ["eu-west", "us-east"]
config = { scriptFile = "checks/checkout.test.ts" }
```

```bash
FERRICHECK_URL=https://ferricheck.example.com FERRICHECK_ORG=acme \
FERRICHECK_API_KEY=fck_... ferricheck deploy --dry-run
```

A deploy that would delete checks changes nothing when made with an API
key: it prints what it would delete and exits with code 2. Run it again
with `--yes` once that is what you want; a CI job that prunes on purpose
passes `--yes` every time. Over HTTP the first answer is `428
confirmation_required` with the plan and a token valid for ten minutes, and
the same request with the token as `confirmation` goes ahead.

To start from checks that already exist, `ferricheck export --project
default > ferricheck.toml` writes the project in that format. Exporting hands
the project to code: a check without a key gets one made from its name, and
from then on a deploy that leaves it out deletes it. Deploying the exported
file straight back changes nothing.

One declaration can monitor several environments of a project. Its
`[variables]` are the project's, `[environments.NAME.variables]` override
them for that environment, and a check's own `variables` override both:

```toml
project = "default"

[variables]
BASE_URL = "https://example.com"

[environments.staging.variables]
BASE_URL = "https://staging.example.com"

[environments.production]

[[check]]
key = "home"
name = "Home page"
kind = "http"
intervalSeconds = 300
locations = ["eu-west"]
variables = { HEALTH_PATH = "/health" }
config = { url = "{{BASE_URL}}{{HEALTH_PATH}}" }
```

`ferricheck deploy --environment staging` (or `environment = "staging"` in
the file) deploys the checks to run in staging; the same file deployed with
`--environment production` keeps a second set in production. A deploy
creates, updates and prunes only the checks of its project and
environment. It creates the environments the file names and sets the
variables it lists, but deletes neither; changing them needs a project admin
and, for an API key, the `secrets:write` scope, while redeploying unchanged
values needs neither. Secrets never appear in the file: set them in the app
or API. `ferricheck export --environment staging` writes that environment's
checks with every section above, and deploys back unchanged.

A check's run policy sits beside its other settings: `retries`,
`retryDelaySeconds`, `retryBackoff` (`fixed`, `linear`, `exponential`),
`retryElsewhere` (retry a failed attempt from another of the check's
locations with a runner online; the result still counts for the location
that failed), `locationQuorum` and `runStrategy`.

## Testing checks before deploying them

`ferricheck test` runs the checks in the file `deploy` takes once, as tests
of unsaved definitions: nothing is saved, scheduled or deployed, and no
incident can open. It takes the same `--file`, URL, key and organization as
`deploy`, and exits non-zero when any test fails.

- `--tag` (repeatable, all required), `--check KEY` (repeatable) and globs
  matched against each check's `scriptFile` or key (`'checks/*.test.ts'`,
  `'api-*'`) choose the checks; with none, every check runs.
- Each check runs from its own `locations`; `--location SLUG` (repeatable)
  runs every selected check from those instead.
- `--environment NAME` runs the checks as they would run in that
  environment of the project, with its secrets and variables. The file's
  own variables (the project's, the environment's and each check's) count
  over the control plane's, as they will once deployed, so a test covers a
  change to them before it ships.
- `--env KEY=VALUE` supplies a value for `{{KEY}}` and `process.env.KEY` in
  this run only, over any secret or variable of that name, so a check can
  point at a staging host or use a CI-only token. `--env KEY` takes the value from the
  environment variable `KEY`, which keeps it out of the process list. The
  values are stored encrypted on the job, dropped when it ends, and redacted
  from its report like secrets.
- `--reporter human` (default) prints a line per test as it finishes, `json`
  prints one document at the end, and `junit` prints JUnit XML for a CI
  test report. `--timeout` (600 seconds by default) bounds the wait.

```
$ ferricheck test --env HEALTH_PATH=readyz
passed    api-health (local) 0 ms
failed    api-created (local) 1 ms: Expected status code equals 201, got 200 (job 01a162bf-f6ed-79d7-9f62-a3329bfada55)
passed    api-port (local) 0 ms
passed    home (local) 415 ms
failed    checkout (local) 2403 ms: Step 1, checkout confirms the order: getByRole('heading', { name: 'Order confirmed' }) was not visible after 2.00 s. (line 5) (job 01a162bf-f6fc-7257-8f4d-e48288e55bfa)
Error: 2 of 5 tests failed
```

A failed test names its job; `GET /api/v1/orgs/{org}/projects/{project}/jobs/{id}` returns its
full report. Each test is `POST /api/v1/orgs/{org}/projects/{project}/checks/test`, which an
agent reaches as the MCP tool `test_check`. A pull request job that runs
`ferricheck test --reporter junit > ferricheck.xml` before the deploy job
keeps a failing check from going live.

## Browser sessions

A session is a headless Chromium kept on one of the organization's runners
for someone elsewhere to drive. It offers one endpoint, its kind:

- `ferridriver`: the live view in the web app, and with the recorder on, a
  recording (below).
- `cdp`: a Chrome DevTools Protocol WebSocket for Playwright-compatible
  clients, `ferridriver test --connect` and agent frameworks.
- `mcp`: ferridriver's MCP server for that browser, over streamable HTTP.

Each session holds one of the runner's browser slots
(`FERRICHECK_RUNNER_BROWSERS`) while it is open. It is wanted now or not at
all: a request is answered `429` with `Retry-After` when the organization has
as many sessions open as its plan allows (5 on Free, 20 on Team, 200 on
Enterprise; the code is `quota_exceeded`), or when no runner at the location
has a browser free within five seconds (`no_capacity`). One a runner does not
start within 30 seconds ends as `no_runner`. Nothing waits in the queue for
minutes.

A session ends when it is ended (`POST .../sessions/{id}/end`, End session
on its page, `end_session`, or `ferricheck session end`), after its idle
timeout with no client connected and nothing sent to it
(`FERRICHECK_RECORDING_IDLE_SECONDS`, 300, unless it asks for another, which
must be under its time limit), or at its time limit (an hour by default, at
most 1, 4 or 12 hours by plan; recordings
`FERRICHECK_RECORDING_MAX_MINUTES`). A connected CDP client keeps it from
going idle; `POST .../sessions/{id}/keepalive` (Keep alive) does too,
between connections, and `POST .../sessions/{id}/extend` (Extend) raises the
time limit within the plan's. Labels given at open (`--label ci_run=1234`,
`labels` in the API) let a CI run find its sessions
(`GET .../sessions?label=ci_run=1234`) and end them together
(`POST .../sessions/end`, `ferricheck session end --all --label
ci_run=1234`); that ends only the caller's own. Ended sessions, their
replays with them, are deleted after 30 days.

The Sessions page lists open and recent sessions with who started them and
with what (a person, an API key, or an agent and its MCP client), filtered
by status, kind, location, label and Started by me. Anyone in the project
can open one and watch its live view, which follows the page opened last.
One person controls it at a time: whoever started it, or a project admin,
takes control, and an admin can take it from someone else. Control is let
go 30 seconds after its holder closes the page. CDP and MCP clients are not
arbitrated. Whoever started it and the project's admins can also extend it,
mint a connect URL and end it, and with the right to edit the project's
values, save its sign-in as a browser file. The audit log records
`session.created`, `session.control_taken`, `session.extended`,
`session.connect_url`, `session.state_saved`, `session.ended` and
`session.cancelled` (`recording.created`, `recording.stopped` and
`recording.cancelled` for recordings), and each session's own timeline,
on its page and at `GET .../sessions/{id}/timeline`, records who took
control from whom.

### Replays

Every session keeps a replay unless it was opened with `record: false`
(`--no-record`) or the organization turned off "Keep replays of browser
sessions" in its data controls: frames of the page at most every 500 ms and
after input, the pages each tab visited, the console and the network
without bodies. URLs, console text and header values are redacted as a
check's are: the values of a browser file the session started from and
credential headers. The frames stop at the plan's video size (50, 200 or
500 MB), which a page changing continuously reaches in about 5, 20 or 50
minutes, and the replay says it was cut short. They are served at
`GET .../sessions/{id}/replay`, `.../console`, `.../network` and
`.../timeline` and stored under the session's prefix in the artifact
store, deleted with it.

### Starting signed in

A session given a browser file (`browserFile`, `--browser-file`, Start
signed in) starts with that storage state's cookies and local storage.
Save sign-in as browser file on a live session's page, or
`POST .../sessions/{id}/state` with a name, reads the browser's storage
state back and keeps it sealed as the project's browser file, for checks
and later sessions to start from.

### Connecting

The endpoints are `/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp` (a WebSocket) and
`.../mcp`. Each takes an API key or an MCP client's OAuth access token with
`sessions:run` as `Authorization: Bearer`, or the token of a connect URL. A
connect URL is minted when a `cdp` or `mcp` session is created and on
`POST .../sessions/{id}/connect`: it names the endpoint through the web app
(`wss://{public URL}/sockets/sessions/{org}/{project}/{id}/cdp?token=fcb_...`, or
`https://{public URL}/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp?token=fcb_...`),
for tools that cannot send a header, such as `connectOverCDP` or a
ferridriver `connectUrl`.

- A connect URL opens that one session's one endpoint, for an hour or less
  (`ttlSeconds`), and never past the latest the session can run to. Its token is kept by its
  hash. It is a credential in a URL: keep query strings out of the access
  logs of whatever sits in front of the web app.
- A session not started yet is waited for, up to a minute, so a client may
  dial the URL as soon as the session is created.
- The runner serves every session's browser with `ferridriver browser
  serve` and, for `mcp`, `ferridriver mcp --transport http`, both on
  loopback behind tokens of their own; nothing on the runner listens beyond loopback. Each client is
  a stream on the runner's socket to the control plane, flow controlled on
  its own: a slow client slows only its own stream and nothing queues
  without bound (the web app's relay lets go of a CDP client more than
  16 MiB behind).
- MCP requests carry only `content-type`, `accept`, `mcp-session-id`,
  `mcp-protocol-version` and `last-event-id` to the session's server; the
  caller's credentials stay with the control plane.

### Remote browsers for CI

A suite can run where CI does and take its browser from a location, for
browsers or networks the CI machine lacks:

```bash
ferricheck session open --kind cdp --location eu-west > session.url &
until [ -s session.url ]; do sleep 1; done
ferridriver test --connect "$(head -1 session.url)"
kill %1
```

`session open` prints the connect URL as soon as the browser is ready, keeps
the session from going idle while it runs, and ends it when it is stopped.
When no runner has a browser free it waits as the `429` says and asks again,
with the same `Idempotency-Key`, until `--timeout`. With `--detach` it
prints and exits (`--output json` gives the session and its URL), and
`ferricheck session end <id>` ends it; `--label ci_run=$CI_RUN` on open and
`ferricheck session end --all --label ci_run=$CI_RUN` at the end of the job
clean up whatever the run left open. The key needs
`sessions:run`. In a ferridriver config, name an instance with the URL as
its `connectUrl`. Every ferridriver worker opens its own connection and each
test still gets a fresh context; the browser is shared by the suite, so
`ferricheck run` remains the faster path for large suites.

### Agents

The MCP tools `create_session`, `list_sessions`, `get_session`,
`connect_session`, `extend_session` and `end_session` open a browser and
hand the agent its connect URL, which it then uses directly: a CDP library,
or ferridriver's MCP tools on the session's `mcp` endpoint. An agent's OAuth
access token is accepted at the session endpoints as well as at `/mcp`.
People can watch what the agent does on the session's page. When the agent
needs a person (a one-time code, a CAPTCHA), `request_human` shows its
instructions on the page with Done and Give up and waits, five minutes by
default and at most fifteen, for the answer; whoever may drive the session
answers.

### Recording browser checks

A recording is a session with ferridriver's recorder on (`recorder:
true`): the person who starts it is given control, drives the page in the
web app, and every click, entry and assertion becomes a step of a browser
check, on the session's Steps tab and in its `recording.spec` once it ends.
Record a journey, on New check or the project's overview, opens New session
with the Recording preset; `GET .../sessions?recorder=true` lists them.

- A device sets the viewport and user agent while recording; its touch
  input and pixel ratio apply when the saved check runs.

### Operating sessions

- The runner opens a WebSocket to `{FERRICHECK_URL}/runner/v1/sessions/{job}/socket`,
  through `HTTPS_PROXY` when one is set. Whatever sits in front of the web app and the control
  plane must pass WebSocket upgrades on that path, on `/sockets/...` and on
  the endpoints above, and keep an idle connection open for more than 20
  seconds; each side pings every 20.
- With more than one replica, set `FERRICHECK_INTERNAL_URL` on each to an
  address the other replicas reach it at directly, not through the load
  balancer: a client that lands on another replica than the runner's is
  relayed over `/internal/v1/sessions/{id}/...`. Those requests carry a
  token sealed with `FERRICHECK_SECRET_KEY`, good for one session and one
  purpose, but the path need not be public, so route it only between
  replicas. A replica without the address cannot relay, and the client is
  told so.
- The starting URL is held to `FERRICHECK_ALLOW_PRIVATE_TARGETS` like a
  check's. Once the browser is open, whoever drives it can go wherever the
  runner's network reaches, as a browser check's script can, unless the
  runner has `FERRICHECK_EGRESS_PROXY` set or the session goes through a
  tunnel, whose allowlist then decides.
- What is typed into a session reaches the page as typed, passwords
  included, and a recording keeps it in the spec. Replace such values with
  `process.env.NAME` and a secret before saving the check, and do not type
  secrets into a session others can watch.
- A runner killed mid-session takes its browser and MCP server with it:
  each is watched by a small shell process reading a pipe the runner holds,
  which ends it when the pipe closes. The control plane ends the session
  (`runner_lost`) once the runner stops calling in. A sandboxed session's
  container already ends with the runner.

## Tunnels

A tunnel lets jobs on any location reach hosts only one network can reach,
a staging app behind a firewall or an app on a developer's laptop, without
opening anything inbound. It belongs to a project. An agent inside the
network, `ferricheck tunnel`, connects out to the control plane and opens
connections there for the jobs that name the tunnel: checks (the Tunnel
field of the check form, `tunnelId` in the API, `tunnel = "office"` in a
declaration), suite runs (`ferricheck run --tunnel office`) and browser
sessions, recordings among them (`tunnelId`, `ferricheck session open --tunnel
office`, or `create_session`'s `tunnel_id` for an agent).

1. Create the tunnel under the project's settings, Tunnels (or
   `POST /api/v1/orgs/{org}/projects/{project}/tunnels`, or
   `ferricheck tunnels create office --allow ...`) with an allowlist. Its
   first key, `default`, is shown once, on the Add an agent page with the
   commands for Docker, Compose, Kubernetes, a Linux service and the binary.
2. Start an agent where the hosts are reachable:

   ```bash
   FERRICHECK_URL=https://ferricheck.example.com \
   FERRICHECK_TUNNEL_KEY=fct_... \
   ferricheck tunnel --name office
   ```

   The key decides the tunnel; `--name` is only shown beside the agent, so
   renaming the tunnel keeps its agents working. It keeps
   `FERRICHECK_TUNNEL_CONNECTIONS` (3 by default, at most 8) WebSockets to
   the control plane, through `HTTPS_PROXY` when one is set, and reconnects
   with backoff when one drops; the tunnel's connections are spread across
   them. Agents started with any of the tunnel's keys on other machines
   share the traffic, and the tunnel stays up while any is connected. A
   machine can run a runner and an agent side by side. With
   `--health-addr 127.0.0.1:9090` it answers `/healthz` while it runs and
   `/readyz` while it holds a socket, for an orchestrator's probes. Stopped
   with SIGTERM or Ctrl-C it says goodbye, so its page reads Disconnected
   rather than Lost. A key that is wrong, expired or revoked, an agent an
   admin disconnected, and an agent older than the control plane accepts
   stop rather than retry, each saying why.

Allowlist entries are `host:ports`, at most 64:

- `intranet.example.com:443` is that name; `*.corp.example.com:443` the
  names below the domain, not the domain itself; `10.0.0.0/8:*` and
  `[fd00::/8]:443` addresses in a range; `*:443` any host at a public
  address. Ports are numbers, ranges (`8000-8100`) or `*`, comma separated.
- The agent resolves names itself and connects only to an address an entry
  admits, without resolving again, so a name cannot answer one address to
  the check and another to the connection. A name an entry spells out may
  resolve to a private address, that being what a tunnel is for; through
  `*` or an address entry, a private, loopback or link-local address is
  reached only when a range lists it.
- The control plane checks each connection against the list before routing
  it, and the agent checks the addresses again. `--allow` (or
  `FERRICHECK_TUNNEL_ALLOW`, entries separated by spaces) gives the agent a
  list of its own that every connection must also pass, so a control plane
  sending a wider list, compromised or misconfigured, still reaches nothing
  beyond what the agent's operator allowed. Set it wherever that matters.
- A change to the list reaches connected agents at once. A tunnel that
  checks use cannot be deleted; the refusal names them.

To rotate a key without an outage, create a second one (Keys tab, or
`ferricheck tunnels keys create office --name 2026-q4`), restart the agents
with it, and revoke the first. Revoking refuses new sockets with the key;
"Also disconnect the agents using it", on by default in the web app and
`--disconnect` in the CLI, stops them at once as after a leak. Disconnecting
one agent from its row does the same for that process alone; whatever
started it may start it again as a new agent, so revoke its key to keep a
host out.

**Status and alerts.** A tunnel reads Online while an agent holds a socket,
Degraded when an agent connected for 30 seconds holds fewer sockets than it
asked for or over a fifth of the last 15 minutes' connections (at least 5)
were unreachable or timed out, Offline once its agents are gone, Never
connected before the first, and Closed for a run's tunnel that ended.
Online says nothing about whether hosts answer; Traffic shows that. A
tunnel whose checks have had no agent for its offline alert's delay (5
minutes unless changed, off with `null`) is reported once through the
routes covering infrastructure (the project's "Its tunnels' alerts" and
the organization's), or the fallback route, and again when an agent is back; so is one with checks that never
had an agent, once the delay has passed since it was made. A tunnel no
check uses never alerts.

**Verdicts.** A check run through a tunnel that had no agent for a
connection it tried, and failed, reads Not judged with cause
`tunnel_offline`: no incident, no streak, no change to uptime, and no retry
from another location, since every location goes through the same tunnel.
The run's page names the tunnel and shows what the run sent through it. A
run that failed for another reason stays failed.

For a job naming a tunnel, the runner starts a proxy on `127.0.0.1`,
open only with credentials of the job's own, and sends the job's connections
through it: the browser's (localhost included, on Chromium), the script's
`request` client and route fetches, anything reading `HTTPS_PROXY` in the
script's environment, and HTTP, multistep, TCP and SSL checks. It speaks
HTTP `CONNECT`, plain HTTP in absolute form and SOCKS5, and passes TLS
through unopened. DNS checks cannot use a tunnel. A session's browser
answers the proxy's credentials on every page, those of contexts a CDP
client creates included. On Firefox and WebKit, `localhost` and loopback
addresses go around the proxy, so reach a tunnel's loopback hosts with
Chromium.

The tunnel's page lists its agents, the connected ones and those that left
in the last 30 days (host name, version, address, sockets, key, its own
allowlist, the name it was started with), and its traffic: each job's
connections per target and outcome (`ok`, `refused`, `unreachable`,
`no_agent`, `timeout`) with how many, the bytes each way, how long they
lasted and the last error, linked to the run, check, suite run or session,
filtered by window, outcome and target, with totals. The same is
`GET /api/v1/orgs/{org}/projects/{project}/tunnels/{id}/streams`
(`outcome`, `kind`, `host`, `since`, `before`, `limit`), and
`ferricheck tunnels get office` prints the agents. Streams are kept 7 days. A
tunnel with an agent connected counts against the plan (2 on Free, 10 on
Team, 200 on Enterprise, ephemeral ones included); an agent past it is
refused with `429` and tries again later.

### A tunnel for one run

`ferricheck run --tunnel`, with no name, opens a tunnel from the machine
running the command for that run alone, so the location's runners reach an
app running there with nothing installed and no token kept:

- It reaches what the suite's config names in its `baseURL` and
  `webServer` entries (`localhost:3000`), and any `--tunnel-allow
  host:port`. Its agent runs inside the CLI with that same list as its own.
- The config's web servers start on that machine, as for a local run, or
  one already answering at its URL is used; the runners start none.
- It closes when the run ends, its key revoked and its streams kept for
  the run's page. One whose CLI died closes after an hour without an
  agent. It never alerts.

The key needs `suites:run`, which opens and closes a run's own tunnel.

### Operating tunnels

- Agents connect to `{FERRICHECK_URL}/tunnel/v1/socket` and runners to
  `/runner/v1/jobs/{job}/tunnel`; whatever sits in front of the control
  plane must pass WebSocket upgrades on both and keep idle connections open
  past 20 seconds.
- With several replicas, set `FERRICHECK_INTERNAL_URL` on each, as for
  sessions: a connection whose job reached one replica and whose agent
  another goes over a link between the two
  (`/internal/v1/tunnels/link`, a token sealed with
  `FERRICHECK_SECRET_KEY`), one per pair of replicas, carrying every
  connection between them.
- Each connection is flow controlled on its own at every hop, so a slow
  reader slows only its own connection, and nothing holds more than about
  1 MiB of it at a time.
- `FERRICHECK_MIN_TUNNEL_VERSION` refuses agents older than it with `426`
  and how to upgrade; each agent's row reads Outdated or Unsupported.
- The audit log records `tunnel.created`, `tunnel.updated`,
  `tunnel.agent_disconnected`, `tunnel_key.created`, `tunnel_key.revoked`,
  `tunnel.deleted` and `tunnel.closed`.

## Running checks from CI

`ferricheck trigger` runs a project's checks now. `--tag` picks the checks
carrying a tag (repeat it to require several), `--check` adds one by id,
`--all` takes every check of the project, and `--location` narrows the set.
The project comes from `--project`, then `FERRICHECK_PROJECT`, then the
`project` of `./ferricheck.toml`; with none of them the command fails and
names the projects the key reaches. Every project command finds its
project the same way, and `ferricheck projects list` shows them. With `--wait` it prints each run as it finishes
and exits non-zero if any failed, or if they are still running after
`--timeout` seconds (600 by default). These runs are not retried and show as
triggered by the API, not by hand.

A deploy job that syncs the checks and then smoke-tests the release, using
the image built from this repository's `Dockerfile`:

```yaml
smoke:
  needs: deploy
  runs-on: ubuntu-latest
  env:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_API_KEY }}
  steps:
    - uses: actions/checkout@v4
    - name: Sync checks
      run: >
        docker run --rm -v "$PWD:/work" -w /work
        -e FERRICHECK_URL -e FERRICHECK_ORG -e FERRICHECK_API_KEY
        registry.example.com/ferricheck:latest deploy --yes
    - name: Smoke test
      run: >
        docker run --rm
        -e FERRICHECK_URL -e FERRICHECK_ORG -e FERRICHECK_API_KEY
        registry.example.com/ferricheck:latest trigger --tag smoke --wait --timeout 300
        --idempotency-key smoke-${{ github.run_id }}
```

The declaration was reviewed in the pull request, so the deploy step passes
`--yes` to let it delete checks the file dropped. The smoke step's key makes
a rerun of the job return the same batch instead of starting another.

The key needs `runs:trigger`, and `checks:write` for the deploy. A failing
run prints its error and run id:

```
batch 01a1609a-8f22-735b-a23b-281852ebd8d4: 2 runs queued
passed    Health (eu-west) 84 ms
failed    Checkout (eu-west) 2310 ms: Expected status code is less than 400, got 503 (run 01a1609a-8f30-74ca-889a-50e41c2a212e)
Error: 1 of 2 runs failed
```

The same batch is `POST /api/v1/orgs/{org}/projects/{project}/batches` with `tags`, `checks`
and `locations`, or `all` for every check of the project, and `GET /api/v1/orgs/{org}/projects/{project}/batches/{id}` reports
`pending`, `passed` or `failed` with every run's status and error. Add
`?waitSeconds=25` to hold the request until the batch settles (at most 25
seconds a request) instead of polling; `GET .../jobs/{id}` takes it too.

## Running test suites

`ferricheck run` runs a ferridriver suite, JS/TS specs or Cucumber
features, on a location's runners instead of the CI machine, and exits
with its verdict. It is not `ferricheck test`, which tries the checks a
declaration file describes; `run` takes the suite as it is, with its own
`ferridriver.toml`, and needs no declaration.

In the suite's directory (or with `-C <dir>`):

1. It lists the suite with the local `ferridriver` (`FERRICHECK_FERRIDRIVER`
   or the one on `PATH`), with only the suite's own config, as the runners
   will run it. A listing with errors, such as an undefined or ambiguous
   step, fails the step and ships nothing. Without `--bdd` or `--specs` it
   runs specs, or features when there are no specs. Arguments after `--`
   select tests as they would for `ferridriver test --list`: files (globs
   under the config's `testDir`), `--grep`, `--tag`, `--project`, or
   `--tags` for features.
2. It ships the files the suite needs, uploading only those the
   organization does not have yet: everything under the directory git
   would track (outside a repository, everything but dot-directories,
   `node_modules`, `.env` files and test output), every file the sources
   import by a relative path anywhere in the repository, each package they
   import from `node_modules` with the packages it depends on, and the
   `tsconfig.json` chain. Paths are kept relative to the repository's root,
   so shared files and hoisted `node_modules` come along; install
   dependencies before `ferricheck run`. Packages ferridriver serves itself
   are never shipped. Config layers outside the suite's directory (the
   repository root's, the user's, the machine's) do not apply on the
   runners, so keep settings in the suite's own config.
3. It starts the run, prints each result as it is recorded, and exits 0
   when it passed (a test that passed on a retry counts, marked flaky), 1
   when a test failed or the suite could not run, and 3 when the run has no
   verdict: the platform could not run some tests after three tries, it was
   cancelled, or `--timeout` passed while it was still running. Ctrl-C
   cancels the run.

```
listed 214 tests with ferridriver test
shipped 3120 files (4 new, 18 KiB)
suite run 01a1645f-6cc9-7163-a2aa-f987e12bb7ff: 214 tests in 12 units on eu-pool
  https://ferricheck.example.com/acme/suites/01a1645f-6cc9-7163-a2aa-f987e12bb7ff
  passed   tests/cart.spec.ts › adds to cart  812 ms
  retry    tests/checkout.spec.ts › pays  30012 ms: Test timeout of 30000ms exceeded
  flaky    tests/checkout.spec.ts › pays  2210 ms
  ...
passed: 214 tests: 211 passed, 1 flaky, 0 failed, 2 skipped
```

Options:

- `--project` (or `FERRICHECK_PROJECT`) is the ferricheck project the run
  and its tests' history belong to; `--environment` picks one of its
  environments.
- `--location` picks the location whose runners run it;
  without it, a location with a runner online that runs suites, the
  organization's own first. `--label` (repeatable) and `--browser` narrow
  which runners there take its tests.
- `--env NAME` (repeatable) hands the suite a secret or variable, read in
  the suite as `process.env.NAME`, resolved from the environment, then the
  project, then the organization. Names the runner keeps for itself
  (`PATH`, `NODE_*`, `FERRIDRIVER_*`, and the like) are refused. Secrets are
  redacted from every event and trace the runners send back.
- `--retries` overrides the suite's retries, `--workers` runs that many
  ferridriver workers (each with a browser) per unit, `--max-failures`
  stops handing out tests once that many have failed and stops the units
  already running, and `--unit-seconds` sets how long a unit of tests should
  take (30 by default).
- `--reporter junit=results.xml` (repeatable; `json=...`, `blob=...`, or any
  reporter `ferridriver merge-reports` knows) writes a report from the
  merged results once the run ends, every attempt of a test folded into
  one, for the CI's test tab. A `blob` report opens with
  `ferridriver show-report`.
- On GitHub Actions, GitLab CI and Buildkite the run records the
  repository, branch, commit (a pull request's head commit, not the merge
  commit), its subject, the pull request, what triggered the build, the
  build link, and the build's id and attempt. The same build, attempt and
  work return the same run, so a retried step follows the run it started;
  legs of a matrix that differ in browser, labels or files get runs of
  their own. Outside CI the checkout's repository, branch, commit and
  subject are recorded, and `--idempotency-key` covers a retried
  invocation.
- A re-attempt of a build (`GITHUB_RUN_ATTEMPT` above 1, a Buildkite
  retry) runs only the tests the attempt before left without a final
  pass, a serial group whole; when nothing failed there, it reports that
  attempt's run. `--rerun-all` runs everything. A retried GitLab job is a
  new job, so it runs everything.
- SIGTERM, which a CI system sends a job it cancels, cancels the run as
  Ctrl-C does, recorded as cancelled by CI.
- `--fail-on-flaky` exits 1 when a test was flaky; otherwise a flaky test
  passed. A test muted on the suite's page still runs, and its failure is
  printed as muted and fails nothing.
- `--github-status` posts a commit status `ferricheck/<suite>` (pending,
  then the verdict) and `--pr-comment` keeps one comment per suite on the
  pull request with the failed and flaky tests, each failure marked new or
  failing on the default branch too. Both use the job's `GITHUB_TOKEN`
  (`permissions: statuses: write, pull-requests: write`); the server holds
  no repository credential. What GitHub refuses, a spent rate limit
  included, is printed and never fails the run.
- `--source` names the suite and scopes test identities within the
  project. It defaults to the repository and the suite's directory
  (`acme/web:e2e`), so a test keeps its history across runs, branches and
  machines. The first run of a source makes its suite, which takes the
  repository's default branch from CI.
- `--tunnel office` sends the tests' connections through one of the
  project's tunnels; `--tunnel` alone opens one from this machine for the
  run (see Tunnels).

A GitHub Actions job running a spec suite at a private location, posting
its verdict to the pull request and publishing the JUnit report (the
project's Suites page shows the same file under Set up CI):

```yaml
e2e:
  runs-on: ubuntu-latest
  permissions:
    contents: read
    statuses: write
    pull-requests: write
  env:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_CI_KEY }}
    FERRICHECK_PROJECT: web
    GITHUB_TOKEN: ${{ github.token }}
  steps:
    - uses: actions/checkout@v4
    - run: npm ci
      working-directory: e2e
    - name: Run the suite on the grid
      working-directory: e2e
      run: >
        ferricheck run --location eu-pool --env BASE_URL --env TEST_PASSWORD
        --max-failures 20 --reporter junit=results.xml --github-status --pr-comment
    - uses: actions/upload-artifact@v4
      if: always()
      with:
        name: e2e-results
        path: e2e/results.xml
```

`ferricheck` and `ferridriver` must be on the job's `PATH` (or set
`FERRICHECK_FERRIDRIVER`). A Cucumber suite is the same with `--bdd`, or
nothing when its directory holds only features. On GitLab CI the same
variables and command run in a job's `script`; there and on Buildkite the
build identity is read from the job's own variables.

The key needs `suites:run`, which also reads results. Runners take suite
units when they have `ferridriver` and the browser the run needs; each unit
holds one browser slot, and one more for each further worker it was given.
A unit whose runner stops calling in is handed out again with only the
tests it left unfinished; `GET /api/v1/orgs/{org}/projects/{project}/suite-runs/{id}` shows
each unit, its delivery and its runner. The web app's Suites page lists
runs by project, branch and status, a run's page follows it live with every
test's attempts, errors, traces and screenshots, and a test's page shows its
history, duration and flake rate.

Over HTTP, under the project: `POST /blobs/missing`, `POST /blobs` (the
pack) and `PUT /manifests/{digest}` ship the files, each project seeing
only the files it shipped itself, `POST /suite-runs` starts a run
(`rerunOf` and `onlyFailed` run an earlier run's tests again), and
`GET /suite-runs/{id}?waitSeconds=25`, `.../results?after=<seq>`,
`.../tests?outcome=failed,flaky` and `POST .../cancel` follow it. Suite runs
are kept as long as the organization's runs.

## Visual testing

Every `toHaveScreenshot` a suite's tests or a browser check's script call
is recorded with the test attempt that made it: the screenshot's name, what
it found (passed, changed, new, or missing when no stable screenshot could
be taken), the share and number of pixels that differ, the thresholds it
was judged by, and the screenshot taken, its baseline and the image marking
their differences. The images are kept in the organization's blob store by
content, so a screenshot that matches one already kept costs nothing.

### Where baselines live

A project chooses in its settings, General, Visual testing (or `PUT
/api/v1/orgs/{org}/projects/{project}/visual/settings`):

- **In the repository** (the default): suites ship the snapshots they
  commit, as a local `ferridriver test` would find them, and a run shows
  each comparison. Baselines change by committing new ones made with
  `ferridriver test --update-snapshots`; nothing is approved in ferricheck.
- **Managed by ferricheck**: baselines are kept per test, screenshot name,
  browser, platform and branch, and approved in review. A run on a branch
  compares against that branch's baseline for each screenshot, or the
  default branch's when the branch has none yet. The runner fetches them
  before ferridriver starts and points `expect.toHaveScreenshot.pathTemplate`
  into the job's own directory, so the suite's own screenshot template and
  any committed screenshots are not used; `toMatchSnapshot` and aria
  snapshots stay in the repository either way.

With managed baselines, a screenshot without one is recorded as new and its
test passes; set "A screenshot with no baseline" to fail its test instead,
so a run cannot pass until each new screenshot is approved. Switching a
project to managed baselines starts with none: every screenshot is new
once.

### Reviewing

A run with screenshots to look at says so on its page, linked to its visual
review (`/{org}/suites/{run}/visual`, and `/{org}/checks/{check}/visual`
for a browser check's recent changes). The review lists the screenshots
that changed, are new or could not be taken beside a diff viewer: side by
side, the actual over the baseline with an opacity, a slider between them,
or the diff, each zoomed and panned together. `j` and `k` move between
screenshots, `1` to `4` switch views, `+`, `-` and `0` zoom, `a` approves
and `r` rejects the open one, and `x` selects it for a decision on several
at once.

- **Approving** makes the screenshot the baseline for its branch, recording
  who approved it, how and when; the next run on that branch compares
  against it.
- **Rejecting** keeps the baseline and marks the change as a regression.
  The same image seen again on that branch stays rejected, as an approved
  one would stay approved, so a retry or a second run of one commit needs
  no second decision.
- Every decision is in the audit log (`visual.approved`, `visual.rejected`,
  `visual.merged`).

Approving needs the member role in the project and, for an API key or an
agent, the `visual:approve` scope, which members hold by default. An agent
always confirms first: the first call changes nothing and answers `428` with
the plan and a token, as a deploy that deletes does. An API key confirms
when it decides more than ten screenshots at once. The MCP tools are
`list_visual_changes`, `review_visual_changes` and `merge_visual_baselines`.

### Branches and CI

`ferricheck run` prints where the run's screenshots stand and the review's
address:

```
screenshots: 24 compared, 2 changed, 1 new; 3 to review at https://ferricheck.example.com/acme/suites/01a1.../visual
```

`--visual-changes fail` (the default) fails the command while any
screenshot is unreviewed, rejected or missing, even when every test
passed. `--visual-changes pass` lets a run through whose only failures are
screenshot comparisons, still printing what is left to review, for
pipelines that review changes before merging rather than before the run
goes green.

Once a branch is merged, move its baselines onto the default branch, where
every other branch then finds them:

```bash
ferricheck visual merge --project web --branch feature/checkout
```

`--dry-run` prints what would move. It is `POST
/api/v1/orgs/{org}/projects/{project}/visual/merge` with `{ "branch" }`;
an API key needs `visual:approve`, and a CI trust policy can grant it. A
GitHub Actions job merging a pull request's baselines when it merges:

```yaml
on:
  pull_request:
    types: [closed]
jobs:
  baselines:
    if: github.event.pull_request.merged
    runs-on: ubuntu-latest
    env:
      FERRICHECK_URL: https://ferricheck.example.com
      FERRICHECK_ORG: acme
      FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_CI_KEY }}
    steps:
      - run: ferricheck visual merge --project web --branch "${{ github.event.pull_request.head.ref }}"
```

### Browser checks

A browser check's script takes screenshots the same way, and its baselines
are always kept here, on the project's default branch. Its first screenshot
becomes the baseline by itself, recorded as approved by ferricheck, since
nobody reviews a monitor's first run before its second. After that, the
check's Visual comparisons settings decide:

- **When a screenshot changes**: fail the run, which opens an incident as
  any failure does once the check's failure threshold is reached, or record
  it for review and let the run pass. A failing monitor keeps failing until
  the change is approved or the page goes back to its baseline.
- **Masked regions**: selectors painted over before every screenshot, for
  clocks, ads and anything else that changes from run to run, added to the
  masks a call names itself.
- **Allowed difference**, **allowed pixels** and **colour tolerance**: the
  share of pixels and the number of pixels that may differ, and how far one
  pixel's colour may drift (0 to 1, pixelmatch's YIQ distance; anti-aliased
  edges never count). A call's own `maxDiffPixelRatio`, `maxDiffPixels` or
  `threshold` wins over them for that screenshot.

### Baselines that hold across workers

A screenshot is only comparable with one rendered the same way, so the
platform is part of a baseline's key: the operating system the browser
runs on (`linux` inside a sandbox, whatever the host) and the
architecture, as `linux-x64` or `darwin-arm64`. A pool of mixed
architectures keeps a set of baselines for each; give workers labels and
runs `--label` to keep a suite on one. What else must match between the
worker that recorded a baseline and the one comparing against it:

- **The browser and its build.** Runners with the same ferridriver release
  run the same browser builds; upgrade a pool's workers together.
- **Fonts and how they are drawn.** The runner and job images install the
  same font families and draw text with grayscale antialiasing and no
  hinting (`docker/fonts.conf`); a runner installed by hand should do the
  same.
- **The page holding still.** `toHaveScreenshot` disables CSS animations and
  transitions and hides the caret by default, and waits for two
  screenshots in a row to agree. Mask what changes by itself, and allow a
  small `maxDiffPixelRatio` (0.001 to 0.01) for pages whose images are
  re-encoded.
- **The viewport and device scale.** Set them in the suite's config or the
  check's browser context rather than relying on a machine's defaults.

Comparisons are kept with their runs, for the organization's run
retention; a baseline's image and every image a kept comparison shows
outlive the 30-day sweep of unused blobs.

## Running from CI without an API key

A CI job on GitHub Actions, GitLab CI or Buildkite can authenticate with
its provider's OIDC id token instead of a stored API key. A project's
trust policy says which pipelines may: add one in the project's settings,
CI (or `POST /api/v1/orgs/{org}/projects/{project}/trust-policies`).

- **Issuer**: fixed for GitHub (`https://token.actions.githubusercontent.com`)
  and Buildkite (`https://agent.buildkite.com`); gitlab.com or your own
  GitLab's URL; or any issuer that publishes
  `/.well-known/openid-configuration` and a key set.
- **Audience**: the `aud` the job requests. `ferricheck` requests the
  control plane's URL (`FERRICHECK_URL`) unless given `--oidc-audience` (or
  `FERRICHECK_OIDC_AUDIENCE`); the policy's default is the public URL.
- **Conditions** on the token's claims, every one of which must hold, each
  exact or a glob (`*` for any run of characters, `/` included). One must
  pin whose pipeline it is: `repository`, `repository_owner` or `sub` on
  GitHub; `project_path` or `namespace_path` on GitLab; `organization_slug`
  or `pipeline_slug` on Buildkite; exactly or by a pattern with a fixed
  start. Add `ref` (GitHub `refs/heads/main`, GitLab and Buildkite `main`
  as `build_branch`), `environment`, `ref_protected` and the like to narrow
  it.
- **Scopes** the exchanged token holds in this project: `checks:read`,
  `checks:write`, `runs:trigger`, `suites:run`, `sessions:run`,
  `incidents:read`, `incidents:write`. Never secrets, alerting, members or
  keys.
- **Environments it releases.** Work started with the token may run only
  in these environments, so their secrets reach only the pipelines the
  policy admits. Give production's policy `ref = refs/heads/main` and
  production, and a looser policy for feature branches staging alone. A
  suite run checks the policy again as each batch of its tests starts, so
  narrowing a policy stops runs already queued under it.

Then drop `FERRICHECK_API_KEY` from the job; any command that takes a key
exchanges the token when it has none. The exchanged token lasts an hour and
is exchanged again if the control plane refuses it during a long run. When
a token matches several policies, name one with `--trust-policy` (or
`FERRICHECK_TRUST_POLICY`).

GitHub Actions, with the `id-token: write` permission:

```yaml
e2e:
  runs-on: ubuntu-latest
  permissions:
    id-token: write
    contents: read
  env:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_PROJECT: web
  steps:
    - uses: actions/checkout@v4
    - run: ferricheck run --environment staging --reporter junit=results.xml
```

GitLab CI declares the token under `id_tokens` as `FERRICHECK_ID_TOKEN`,
with the policy's audience:

```yaml
e2e:
  id_tokens:
    FERRICHECK_ID_TOKEN:
      aud: https://ferricheck.example.com
  variables:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_PROJECT: web
  script:
    - ferricheck run --environment staging
```

Buildkite needs nothing in the pipeline: the CLI runs
`buildkite-agent oidc request-token --audience <FERRICHECK_URL>` itself.
Any other CI that can obtain an id token sets it as `FERRICHECK_ID_TOKEN`.

Over HTTP, `POST /api/v1/auth/oidc/token` with
`{ "organization": "acme", "token": "<id token>" }` (and optionally
`project` and `policy`) answers the token, its expiry, scopes and what the
claims said. A token that fails verification answers `401 invalid_token`
saying why (issuer, audience, expiry, signature, an unsigned or HMAC token);
one no policy admits answers `403` naming the condition it failed.
Exchanges are audited as `oidc.exchanged`, with the repository, ref,
environment and workflow, and requests made with the token as method OIDC.
Switching a policy off, narrowing it or deleting it takes effect on the
next request; deleting it revokes its tokens. Exchanged tokens do not
appear under API keys; the policy shows how many are live.

The provider's documentation for its claims: GitHub
(https://docs.github.com/en/actions/reference/security/oidc), GitLab
(https://docs.gitlab.com/ci/secrets/id_token_authentication/) and Buildkite
(https://buildkite.com/docs/agent/v3/cli-oidc).

## Usage and metering

Usage, in the sidebar, shows this month's metered work and each project's
share (`GET /api/v1/orgs/{org}/usage/metered?from=YYYY-MM-DD&to=YYYY-MM-DD`
and `/usage/projects`; inside a project, `.../projects/{project}/usage`);
Settings, Billing shows the plan and its limits:

- Worker time on ferricheck's locations, by kind of work and browser: from
  the moment a runner started a job to its end. When a runner is lost and
  the job is handed out again, only the delivery that ran it counts, and
  work the platform lost or could not run is listed apart and never billed.
- On your own locations, the most jobs that ran at once in any hour and
  the average held over the period.
- Runs and test results recorded, and the most browser sessions open at
  once against the plan's limit.

Usage is counted within a minute of a job ending; concurrency and results
are written when each hour closes, five minutes after it ends, by
whichever replica gets to it. Usage is kept 400 days, also for locations
since deleted.

## Retries, confirmation and scripting

- `POST` requests that start work or create something (run a check,
  batches, tests of unsaved definitions, create a check, drafts, deploy,
  open an incident) take an `Idempotency-Key` header. The same key and body
  within 24 hours returns the first answer, marked `Idempotent-Replayed:
  true`, without doing the work again; the same key with a different body is
  refused with 422 (`idempotency_key_reused`), and one sent while the first
  is still running with 409 (`idempotency_key_in_flight`). A request that
  fails keeps no answer, so it can be retried with its key. Keys belong to
  one API key, or one user's sessions, in one organization; maintenance
  deletes them after 24 hours.
- `ferricheck trigger`, `deploy` and `test` send a key made for each
  invocation and retry with it when the control plane cannot be reached or
  fails on its side. `--idempotency-key` (or `FERRICHECK_IDEMPOTENCY_KEY`)
  sets it instead: give it the pipeline's run id and a rerun of the step
  returns the first batch rather than starting another.
- With an API key or an OAuth-connected agent, a deploy that deletes
  checks, a bulk delete, and a bulk pause of more than ten checks answer `428 confirmation_required` with the
  plan and a token, and change nothing until the same request comes back
  with the token as `confirmation`. Requests from the web app are not held:
  its dialogs are the confirmation.
- Every command takes `--output json` (or `FERRICHECK_OUTPUT=json`) and then
  prints one document on stdout, `{ "ok": true, "data": ..., "error": null }`
  or `{ "ok": false, "data": ..., "error": { "code": "...", "message": "..." } }`,
  with logs on stderr. The exit code is 0 on success, 2 when a deploy needs
  `--yes`, 3 when `ferricheck run` has no verdict, and 1 otherwise.

## Agents

Coding agents connect to `/mcp` and can do what their scopes allow: list
projects and locations, try a definition with `test_check` before saving it,
create and update checks, pause, mute, resolve incidents, run checks in
batches and run suites. `tools/list` shows only the tools the scopes reach,
so an agent that should only triage gets `incidents:write` and never sees
`deploy`. The endpoint offers every scope its tools need, and a tool refused
for a scope says which. An agent with a shell can use the CLI instead,
signed in with `ferricheck login` (below). An agent authenticates to `/mcp`
one of two ways.

Signing in over OAuth, which MCP clients do on their own when `/mcp` answers
`401`: add the URL and nothing else.

```bash
claude mcp add --transport http ferricheck https://ferricheck.example.com/mcp
```

The client opens ferricheck in the browser. After signing in (two-factor and
single sign-on apply as for any sign-in), the person sees the client's name,
where the browser returns to, picks one organization and the scopes, and
allows or denies it. In Claude, ChatGPT, Cursor or VS Code, add a remote or
custom MCP server (a connector) with the same URL; each of them signs in this
way. Behind the scenes:

- `/mcp` answers a request without a usable token with `401` and
  `WWW-Authenticate: Bearer resource_metadata=".../.well-known/oauth-protected-resource/mcp"`.
  That document (RFC 9728) names ferricheck itself as the authorization
  server, whose metadata is at `/.well-known/oauth-authorization-server`
  (RFC 8414). The issuer is `FERRICHECK_PUBLIC_URL`, so it must be the
  address clients use.
- A client identifies itself by the HTTPS URL of its Client ID Metadata
  Document, which the control plane fetches through the same egress client
  as webhooks (no private addresses, no redirects, at most 5 KiB within five
  seconds) and keeps for its `Cache-Control` max-age, at most a day. Clients
  that predate those documents register themselves at
  `/api/v1/oauth/register` (RFC 7591); a registration nobody approved within
  a day is deleted.
- Authorization code with PKCE (`S256` only), the `resource` parameter
  (RFC 8707) naming `/mcp`, and `iss` on the response (RFC 9207). Redirect
  URIs must match what the client registered exactly, except that a loopback
  address may use any port; HTTPS, loopback HTTP and a native app's own
  scheme are accepted.
- Access tokens (`fcoa_`) last an hour and work only at `/mcp` and at a
  browser session's CDP and MCP endpoints, not at the API behind it; the
  CLI's tokens, issued for the API, are refused at `/mcp`.
  Refresh tokens (`fcor_`) last 30 days and are replaced on every use; presenting one already used, or an authorization code twice,
  revokes everything the grant issued. `/api/v1/oauth/revoke` (RFC 7009)
  takes either.
- The agent acts as the person in the chosen organization, with the scopes
  they granted cut down to what their role and project access allow at the
  time of each call, so demoting someone narrows their agents at once.
  Leaving the organization, SCIM deactivation and a password reset
  disconnect them.
- Account, Connected agents lists the agents a person connected, in every
  organization, and disconnects them. Organization settings, Security,
  Connected agents is the admins': everyone's agents, and the agent policy
  (Allow agents, Scope limit, Clients), applied to every grant at its next
  use. The audit log records `agent.authorized`, `agent.revoked` and
  `agent.policy_updated`, and every change an agent makes as the person
  with method `mcp` and the client's registered name.

With an API key as a bearer token, for CI and for agents that run without a
person:

```bash
claude mcp add --transport http ferricheck https://ferricheck.example.com/mcp \
  --header "Authorization: Bearer fck_..."
```

- The endpoint keeps no session, so any replica answers any call and no
  sticky routing is needed. Clients on protocols before 2026-07-28 still
  send `initialize` and get no session id back; their later calls need none.
- Results carry `structuredContent` matching each tool's `outputSchema`, with
  the same JSON as text. API failures come back as tool results with
  `isError` and a message saying what to change, not as protocol errors.
  Tools declare `readOnlyHint`, `destructiveHint` and `idempotentHint`.
- Artifacts (trace, video, screenshots, network log) come as links the agent
  fetches with the same API key, and long inline text is cut. An OAuth
  token is not accepted at those links, since its audience is `/mcp` alone.
- `run_check`, `create_check`, `test_check`, `trigger_checks` and `deploy`
  take an optional `idempotency_key`. `deploy` answers a deletion with the
  plan and a token as an error result; the agent passes the token back as
  `confirmation` once the user approves.
- `wait_for_job` and `wait_for_batch` hold the call until the work settles,
  up to `timeout_seconds` (30 by default, at most 120), woken by the same
  events as the web app's live updates. An agent waiting on a test or a batch
  calls them in a loop instead of polling `get_job` or `get_batch`.
- For suites, `list_suite_runs` finds runs by project, branch or status,
  `wait_for_suite_run` holds until a run has its verdict,
  `list_failing_tests` gives what failed with every attempt's error and
  artifact names, and `start_suite_run` with `rerun_of` (and `only_failed`)
  runs an earlier run's tests again without a CI machine.
- `run_suite_files` runs specs an agent with no shell wrote: it takes the
  files inline (at most 200 files, 512 KiB each, 4 MiB in all), ships them,
  has a worker list them (a `listing` job, which needs a runner new enough
  to advertise it) and starts the run. A suite with `node_modules` ships
  with `ferricheck run`.
- `create_session` opens a browser at a location and answers with a
  connect URL the agent drives directly over CDP or MCP; `end_session`
  releases it (see Browser sessions). With `tunnel_id`, from
  `list_tunnels`, the browser reaches the hosts a tunnel opens, such as an
  app behind a firewall.

### Signing the CLI in

`ferricheck login` signs the CLI in as a person, to one organization, as an
MCP client signs in:

```bash
ferricheck login --url https://ferricheck.example.com
ferricheck whoami
```

- It opens the browser at the consent screen, listening for the answer on
  `127.0.0.1` at a port the system picks (RFC 8252); `--no-browser` prints
  the link instead. Over SSH, or where Linux has no display, it uses the
  device flow: it prints a code to enter at `/device` on any device
  (`--device` asks for it).
- It asks for every scope but `admin` (`--scope` names others); the consent
  screen ticks no more than the person's role and the agent policy allow.
- The grant shows among the person's connected agents as ferricheck CLI on
  the machine's host name (`--device-name` to name it otherwise), and the
  agent policy covers it like any client.
- The login is kept in `credentials.json` in `~/.config/ferricheck`
  (`$XDG_CONFIG_HOME/ferricheck`, `%APPDATA%\ferricheck` on Windows,
  `FERRICHECK_CONFIG_DIR` to move it), readable by its owner only, per
  server and organization, and renewed as it expires. Commands use it when
  there is no `--api-key`, `FERRICHECK_API_KEY` or CI job to exchange a
  token for, and take the server and organization from it.
- `ferricheck logout` disconnects it and forgets it; `--all` every login.

`ferricheck skills` prints all of this for an agent, with every command's
options and every tool's arguments read from the binary itself, starting
with a first five minutes; `ferricheck skills > FERRICHECK.md` gives a coding
agent the context in a repository.

## API keys and scopes

A key holds an organization role, project memberships, or scopes, which
narrow whatever its role reaches (Project access). Scopes:

- `checks:read`: projects, checks, runs, stats, reports, jobs, drafts,
  locations, environments, variables and secret names.
- `checks:write`: create, change and delete checks, deploy and export,
  drafts, tests of unsaved definitions.
- `runs:trigger`: run checks now, alone or in batches, and cancel tests.
- `suites:run`: ship a suite's files, start suite runs and cancel them,
  what `ferricheck run` needs; it reads their results too.
- `sessions:run`: open browser sessions, connect to their CDP and MCP
  endpoints, watch and drive them and end them, what `ferricheck session`
  and agents' browsers need.
- `incidents:read`, `incidents:write` (acknowledge, resolve, comment, open,
  diagnose runs).
- `alerting:read`, `alerting:write`: channels, routes, escalation policies,
  on-call schedules and overrides, maintenance windows, the delivery log.
- `status_pages:read`, `status_pages:write`.
- `secrets:write`: secrets, variables and environments.
- `tunnels:write`: create tunnels, change their allowlists, create and
  revoke their keys, disconnect their agents and delete them. A key holding it acts as a project admin there,
  since a tunnel's keys reach into a network. Opening and closing a
  run's own tunnel needs only `suites:run`.
- `visual:approve`: approve and reject screenshot comparisons, which makes
  approved screenshots baselines, and merge a branch's baselines into the
  default branch.
- `admin`: everything, members, keys, single sign-on and audit included.

Writing implies reading the same thing, and `runs:trigger`,
`suites:run`, `sessions:run`, `tunnels:write` and `visual:approve` imply
`checks:read`. A key made with a role, including every key made before
scopes existed, holds what that role implies: viewer the four read scopes,
member everything but `admin`, admin everything. A request outside a key's
scopes answers 403 with the code `insufficient_scope`. A CI job can hold a
short-lived token instead of a key; see Running from CI without an API key.

## Project access

Every principal (a person's membership, an identity-provider group, an
API key) has an organization role, owner, admin, member, viewer or guest,
and any number of project memberships, each admin, member or viewer. Its
role in a project is the highest of:

1. admin, when its organization role is owner or admin;
2. the project's default access (none, viewer, member or admin), capped by
   its organization role: a viewer gets viewer at most, a guest nothing;
3. each membership it holds itself or through a group.

- A private project has default access none, so only owners, admins and
  its members reach it; a guest reaches only the projects it holds
  memberships in. Anything in a project the caller does not reach answers
  404, read or written.
- Project admins change the project's settings, access, values,
  environments, browser files, tunnels, CI trust, routes and windows, and
  archive or delete it. Members work with its checks, suites, sessions,
  drafts and incidents and review its screenshots. Viewers read.
- Memberships are set on a project's Access page or with `PUT
  /api/v1/orgs/{org}/projects/{project}/members` naming one of `userId`,
  `groupName` or `keyId` and a `role`. Invitations and new keys can carry
  them. A group's memberships apply to whoever the identity provider last
  reported in it.
- A key with a role holds the scopes of the most it holds anywhere; a key
  with scopes is narrowed to them wherever its role reaches. A CI token
  exchanged under a trust policy is a guest holding the policy's project.
- Organization-wide settings that project work refers to (locations,
  members, channel names, the organization's routes and windows) are
  readable by guests, who change none of them.
- A private location can be kept to chosen projects (Private locations
  inside a company network, step 6); `GET
  /api/v1/orgs/{org}/projects/{project}/locations` answers the ones a
  project may use.

## Two-factor authentication

People who sign in with a password, GitHub or Google can add an
authenticator app under their account settings. Turning it on asks for the
password, signs out every other session and shows ten single-use recovery
codes. Sign-in then asks for a code after the password; a code works once.
An organization can require two-factor authentication: members without it
are refused (code `mfa_required`) until they turn it on, except in sessions
from the organization's own identity provider, which asks for its own
factors. Only someone who has two-factor authentication can require it.

## Single sign-on

An organization admin sets it up under Settings, Single sign-on:

1. Add the email domain and publish the TXT record it shows, at
   `_ferricheck.<domain>` with the value `ferricheck-domain-verification=…`,
   then verify. One organization can prove a domain.
2. Register ferricheck with the identity provider as a web application with
   the redirect URI `{public URL}/api/v1/auth/sso/callback`, then enter the
   issuer URL (its `/.well-known/openid-configuration` must name the same
   issuer), client id and secret. The secret is stored encrypted and never
   shown again. Saving with SSO on reads the discovery document, so a wrong
   issuer fails there.
3. Choose the default role, whether to create accounts on first sign-in,
   and map the provider's groups (the `groups` claim unless renamed) to an
   organization role or to roles in projects only. With mappings, groups
   decide a member's access at each sign-in; someone in no mapped group
   gets the default role. Owners are never changed by a mapping.
4. Optionally require SSO: password and social sign-in are then refused for
   addresses in the verified domains, except for the organization's owners.
   Keep an owner with a password and two-factor authentication as the way
   back in if the provider breaks.

The sign-in page offers "Continue with SSO" for an address whose domain is
verified. The provider is trusted only for addresses in the organization's
verified domains. Requests to it go through the egress client, so an issuer
on a private address needs `FERRICHECK_ALLOW_PRIVATE_EGRESS`.

Where DNS cannot be reached from the control plane, point
`FERRICHECK_DNS_RESOLVER` at a nameserver that can. As a last resort an
operator can mark a domain proven by hand once ownership is established
another way:

```sql
UPDATE org_domains SET verified_at = now()
WHERE domain = 'example.com' AND org_id = (SELECT id FROM organizations WHERE slug = 'acme');
```

## Provisioning with SCIM

Create a SCIM token under Settings, Single sign-on, and give the identity
provider the base URL `{public URL}/scim/v2` with the token as a bearer
token. Users and Groups are supported, with `filter=userName eq "…"` and
`displayName eq "…"` lookups and PATCH as Okta and Entra ID send it.

- Creating a user adds the person to the organization in the default role,
  making their account when there is none. Only addresses in the
  organization's verified domains are accepted.
- `active: false` suspends the membership; `DELETE` removes it. Both end
  every session the person has (sessions are not per organization, so they
  sign in again elsewhere too) and revoke the API keys they made in the
  organization. Their account stays.
- Groups map to roles through the same group mappings as SSO.
- The last owner cannot be suspended or removed.
