---
summary: Run ferricheck with Docker Compose or Kubernetes, with sandboxed runners.
---

Three images make a deployment, each built by `.github/workflows/images.yml`
for a version tag: `ferricheck` (the control plane as `ferricheck-server`,
and runners and tunnel agents as `ferricheck`; it carries ferridriver,
Chromium, axe-core, `docker` and `kubectl`, and runs `ferricheck-server
serve` unless given another command), `ferricheck-web`, and
`ferricheck-job`, the job image a
sandboxed runner starts one container or pod of per browser job. Built by
hand:

```bash
docker build -t registry.example.com/ferricheck:0.1.0 .
docker build -t registry.example.com/ferricheck-web:0.1.0 web
docker build -f Dockerfile.sandbox -t registry.example.com/ferricheck-job:0.1.0 .
```

Both Rust images download the ferridriver release the workspace pins (the
statically linked Linux CLI, checked against its published checksum) and
take `--build-context ferridriver=<dir holding ferridriver>` for one built
elsewhere. The control plane image takes `--build-arg PROFILE=release-fast`
(thin LTO) on a machine without the memory fat LTO needs, and
`--build-arg CARGO_FEATURES=otel` to strip the `cloud` billing/plan feature
for a self-hosted-only binary (the default `CARGO_FEATURES=otel,cloud`
keeps SaaS support available while auto-detecting paywall-free self-hosted
mode whenever `STRIPE_SECRET_KEY` is unset).

## Quick start: single-box self-hosting

For a fast, single-host install without S3/RustFS or an SMTP server, run
`ferricheck selfhost init --up` in any empty directory. It writes both the
single-box Compose file (`selfhost.yaml`, with memory limits for Postgres, the
control plane + embedded runner, and `web`) and a `0600` `.env` file with
cryptographically generated secrets, then starts the stack:

```bash
mkdir -p ~/ferricheck && cd ~/ferricheck
ferricheck selfhost init --up
```

Open `http://localhost:3000` (or the port set in `FERRICHECK_PORT`). To pass a
public URL or pin a release tag:

```bash
ferricheck selfhost init --url https://monitor.example.com --tag v0.9.0 --up
```

If you prefer to start from a git checkout manually instead of using the CLI:

```bash
cd deploy/compose
cp .env.selfhost.example .env   # set POSTGRES_PASSWORD and FERRICHECK_SECRET_KEY (openssl rand -base64 32)
docker compose -f selfhost.yaml up -d
```

- **Day-2 lifecycle commands**:
  - `ferricheck selfhost doctor [--dir .] [--url ...]`: verifies Docker,
    Compose >= 2.23, `selfhost.yaml`, `.env` `0600` permissions, control-plane
    readiness (`/readyz` / `/api/v1/meta`), heartbeat `/ping`, and public OIDC
    discovery proxy (`/.well-known/openid-configuration`). Supports
    `--output json`.
  - `ferricheck selfhost backup [--dir .] [--out ./backups]`: creates a
    timestamped backup directory with `database.dump` (`pg_dump -Fc`) and a
    SHA-256 `manifest.json`. Store `FERRICHECK_SECRET_KEY` separately in a
    password manager or KMS so encrypted database secrets stay recoverable.
  - `ferricheck selfhost restore <backup_path> [--dir .] --yes`: verifies the
    SHA-256 checksum in `manifest.json` before restoring Postgres via
    `pg_restore --clean --if-exists`.
  - `ferricheck selfhost upgrade [--dir .] [--tag <tag>] [--skip-backup]`:
    takes a pre-upgrade backup (unless `--skip-backup`), updates
    `FERRICHECK_VERSION` in `.env` (preserving mode `0600`), pulls and restarts
    the containers, and probes readiness.
- **Container memory limits**: `selfhost.yaml` sets memory limits
  (`FERRICHECK_SERVER_MEM_LIMIT=4g`, `FERRICHECK_PG_MEM_LIMIT=2g`,
  `FERRICHECK_WEB_MEM_LIMIT=1g`) and `oom_score_adj: -900` on Postgres so
  embedded Chromium cannot OOM-kill the database.
- **Granular SSRF egress controls**: tenant webhooks and integrations refuse
  private networks and cloud metadata IPs (`169.254.169.254`, `169.254.170.2`,
  `100.100.100.200`, `fd00:ec2::254`) by default. Use
  `FERRICHECK_EGRESS_ALLOW_CIDRS`, `FERRICHECK_EGRESS_ALLOW_HOSTS`, and
  `FERRICHECK_EGRESS_DENY_CIDRS` to open specific internal targets without
  exposing IMDS. Operator-configured `FERRICHECK_AI_BASE_URL` allows local
  Ollama (`http://host.docker.internal:11434/v1`) out of the box while keeping
  IMDS and tenant SSRF protections active.

- **Optional automatic HTTPS (Caddy)**: set `FERRICHECK_DOMAIN`,
  `ACME_EMAIL`, `FERRICHECK_PUBLIC_URL=https://<domain>`, and
  `FERRICHECK_TRUST_PROXY=true` in `.env`, then start with the `tls` profile:

  ```bash
  docker compose -f selfhost.yaml --profile tls up -d
  ```

- **Zero-SMTP bootstrap**: `selfhost.yaml` defaults to `FERRICHECK_EMAIL=off`,
  so you do not need an SMTP server to get started. The first account that
  signs up is automatically verified and promoted to staff, and any
  invitation or password-reset links are printed in the server logs.
- **Headless bootstrap**: set `FERRICHECK_ADMIN_EMAIL` and
  `FERRICHECK_ADMIN_PASSWORD` (at least 10 characters) in `.env` to create a
  verified staff account automatically on first boot.
- **Granting staff or verifying accounts via CLI**: run
  `ferricheck-server operator grant <email> --staff --verify` against the
  control plane database (for example,
  `docker compose -f selfhost.yaml exec server ferricheck-server operator grant ops@example.com --staff --verify`).
- **Unrestricted by default**: self-hosted installs run without commercial
  plan tiers or paywalls (`FERRICHECK_PLANS_ENABLED` auto-detects from
  `STRIPE_SECRET_KEY`).

## Docker Compose (multi-replica with sandboxed runners)

[Deploy on Hetzner](/docs/self-hosting/hetzner) walks through this file
on two Hetzner Cloud servers from nothing, with backups, mail, DNS and a
dead-man's switch.

`deploy/compose` runs the full multi-replica stack on one Docker host: two
control plane replicas, the web app, Postgres, RustFS for artifacts and
Caddy in front (`compose.yaml`), and a runner with the Docker sandbox
(`runner.yaml`), on the same host or another.

```bash
cd deploy/compose
cp .env.example .env     # the version, the domain, three secrets, SMTP
docker compose up -d
```

- `migrate` applies the schema and the data migrations once and exits; the
  replicas start after it. Each replica is a service of its own so it can
  name itself in `FERRICHECK_INTERNAL_URL`, which the other relays browser
  sessions to.
- `gateway` carries browser session traffic (`ferricheck-server gateway`). Caddy
  sends the session endpoints and runners' session sockets on
  `FERRICHECK_DOMAIN` to it, the replicas' `FERRICHECK_SESSION_URL` names
  that domain, and the web app relays live views to it, so restarting a
  replica for an upgrade leaves sessions connected.
- Caddy serves `FERRICHECK_DOMAIN` with a certificate from Let's Encrypt and
  every other name on demand, asking
  `/api/v1/public/domains/check` first, so a status page's custom domain gets
  a certificate on its first visit once it is verified, and no other name
  does. It also balances the replicas on an internal port (8080) for the web
  app and the runner, which nothing outside reaches.
- The replicas refuse to start without `FERRICHECK_SMTP_URL`, which sends
  verification, invitation and password reset emails and email alerts.
  Without an SMTP server, set `FERRICHECK_EMAIL=off` in `.env` instead: the
  first account that signs up is automatically verified as staff, and
  invitation or reset links are logged instead of emailed.
- The stack's network has IPv6 (Docker 27 or newer gives it a unique
  local prefix), so Caddy sees an IPv6 client's own address and sign-in
  limits, sessions and the audit log name it. On a host whose kernel has
  IPv6 turned off, set `enable_ipv6: false` for the `default` network in
  an override file and publish no `AAAA` record.
- With email enabled (`FERRICHECK_EMAIL=required`), nobody is staff by
  signing up, the first account included (unless bootstrapped via
  `FERRICHECK_ADMIN_EMAIL` / `FERRICHECK_ADMIN_PASSWORD`). Grant staff where
  the database is: `docker compose exec controlplane-1 ferricheck-server
  operator grant <email> --staff --verify` (omit `--verify` if the address
  is already verified). Add a location,
  create a key on its Keys tab, put it in `FERRICHECK_LOCATION_KEY` with `DOCKER_GID` (the group
  owning `/var/run/docker.sock`), and start the runner:
  `docker compose -f compose.yaml -f runner.yaml up -d runner`. Its work
  directory is `/var/lib/ferricheck-runner` on the host, shared at the same
  path with each job's container.
- The runner reaches the Docker socket, which is root on the host. A public
  pool's runners belong on hosts of their own: copy `runner.yaml` there with
  the same settings and `FERRICHECK_URL` set to the public URL, and run
  `docker compose -f runner.yaml up -d`.

## Kubernetes

`deploy/helm/ferricheck` is the chart. The values file documents every
setting; a minimal install with a Secret of your own:

```bash
kubectl create secret generic ferricheck-keys \
  --from-literal=secret-key="$(openssl rand -base64 32)" \
  --from-literal=database-url=postgres://ferricheck:...@postgres:5432/ferricheck \
  --from-literal=smtp-url='smtp://user:password@smtp.example.com:587?tls=required' \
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
- **Session gateway**: `gateway.enabled` runs `ferricheck-server gateway` as a
  Deployment of its own (two replicas, a PodDisruptionBudget keeping one)
  and sets the control plane's `FERRICHECK_SESSION_URL` to `gateway.url`,
  a host of its own that the Ingress sends to it (`/api/` and `/runner/`
  only; the relay between pods stays inside the cluster). The web app
  relays live views to its Service. Off by default: the replicas carry
  sessions themselves.
- **Migrations**: a Job before every install and upgrade
  (`helm.sh/hook: pre-install,pre-upgrade`). The rollout starts only once it
  has succeeded, and old and new replicas run side by side on the migrated
  schema (Upgrading the control plane).
- **Secrets**: the operator key, `FERRICHECK_SECRET_KEYS_PREVIOUS` during a
  rotation, the database URL and the storage, SMTP and AI credentials. Give
  `secrets.existingSecret` in production; a Secret the chart makes is kept
  when the release is uninstalled, since the operator key opens every
  secret in the database.
- **Email**: `email: required`, the default, needs an SMTP URL, since the
  control plane will not start without one. The chart refuses to render
  without `secrets.smtpUrl`, and with `secrets.existingSecret` the pods
  wait, naming the missing `smtp-url` key, rather than crash. `email: off`
  runs without email, and verification, invitation and reset emails and
  email alerts stay unsent.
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
- **Artifact storage PVC (`storage.persistence.*`)**: instead of external S3,
  set `storage.persistence.enabled=true` (alongside `size`, `storageClass`,
  `accessModes`, and `mountPath`, default `/var/lib/ferricheck/artifacts`) and
  leave `storage.url` empty (or set `file://<mountPath>`) to mount a
  PersistentVolumeClaim for artifact storage.
- **BYOK AI providers (`ai.*`)**: configure server-wide failure diagnosis and
  built-in agent models via `ai.provider` (`anthropic`, `openai` for
  OpenAI-compatible / Ollama / vLLM, or `bedrock`), `ai.baseUrl`, `ai.model`,
  `ai.agentModel`, `ai.triageModel`, and `ai.awsRegion`, pairing with
  `secrets.anthropicApiKey`, `secrets.openaiApiKey`, or
  `secrets.bedrockBearerToken` (or AWS IAM/SigV4).
- **OpenTelemetry trace export (`otel.*`)**: export control plane and session
  gateway traces to your collector with `otel.endpoint`
  (`OTEL_EXPORTER_OTLP_ENDPOINT`) and optional `otel.headers`
  (`OTEL_EXPORTER_OTLP_HEADERS`, stored in the chart Secret or supplied via
  `secrets.keys.otelHeaders`).
- **Granular SSRF egress policy (`egress.*`)**: enforced on both the control
  plane and session gateway for customer-supplied URLs — `egress.allowPrivate`,
  `egress.allowCidrs`, `egress.allowHosts`, `egress.denyCidrs`, and
  `egress.allowMetadata` (keep `false` in cloud environments so IMDS stays
  blocked).

## Sandboxed runners on Kubernetes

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
