# Docker Compose Deployments

Docker Compose stacks for running ferricheck on a single host — from a 60-second single-box install to a high-availability multi-replica stack with Caddy automatic TLS, RustFS object storage, and Docker-sandboxed runners.

## 1. Single-Box Self-Host (`selfhost.yaml`)

Runs Postgres 18, `ghcr.io/salamaashoush/ferricheck-selfhost` (`ferricheck-server serve --embedded-runner`, bundled with Chromium and `ferridriver v0.9.0`), and `ghcr.io/salamaashoush/ferricheck-web` with local volume storage (`file:///home/ferricheck/artifacts`), `FERRICHECK_EDITION=self-hosted`, `FERRICHECK_SIGNUP=invite` (the first user is always allowed and granted staff Instance Admin privileges, preventing drive-by public signups when exposing TLS), and `FERRICHECK_EMAIL=off` by default. No S3 or SMTP server required.

```bash
# Option A: Install the lean ferricheck CLI and let it generate secrets, pinned selfhost.yaml, and .env (mode 0600)
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh
ferricheck selfhost init --up

# Option B: Run directly from this directory
cp .env.selfhost.example .env
# Set POSTGRES_PASSWORD and FERRICHECK_SECRET_KEY (openssl rand -base64 32)
docker compose -f selfhost.yaml up -d
```

Open `http://localhost:3000`. To enable automatic HTTPS with Caddy, set `FERRICHECK_DOMAIN`, `ACME_EMAIL`, `FERRICHECK_PUBLIC_URL=https://<domain>`, and `FERRICHECK_TRUST_PROXY=true` in `.env`, then run:

```bash
docker compose -f selfhost.yaml --profile tls up -d
```

## 2. High-Availability Stack (`compose.yaml`)

Runs two slim `ghcr.io/salamaashoush/ferricheck-server` replicas (`ferricheck-server serve`), a dedicated `ferricheck-server gateway` for live browser sessions, an automatic `migrate` init service, Postgres 18, RustFS S3-compatible artifact storage, `ghcr.io/salamaashoush/ferricheck-web`, and Caddy (with on-demand TLS for verified custom status page domains via [`Caddyfile`](Caddyfile)):

```bash
cp .env.example .env   # fill in FERRICHECK_VERSION, FERRICHECK_DOMAIN, ACME_EMAIL, secrets
docker compose up -d
```

## 3. Sandboxed Runner (`runner.yaml`)

Runs `ghcr.io/salamaashoush/ferricheck-runner` (`ferricheck-runner run`) executing every browser check, suite, and session inside an isolated single-use `ghcr.io/salamaashoush/ferricheck-job` container via the host Docker daemon (`FERRICHECK_SANDBOX=docker`):

```bash
# Alongside compose.yaml on the same host:
docker compose -f compose.yaml -f runner.yaml up -d runner

# Or standalone on a dedicated runner host (set FERRICHECK_URL & FERRICHECK_LOCATION_KEY):
docker compose -f runner.yaml up -d
```

> [!IMPORTANT]
> Mounting `/var/run/docker.sock` grants root-equivalent privileges on the runner host. Run public-pool runners on dedicated hosts separate from the control plane.

## Files

- [`selfhost.yaml`](selfhost.yaml) & [`.env.selfhost.example`](.env.selfhost.example) — single-box stack with optional Caddy `tls` profile.
- [`compose.yaml`](compose.yaml), [`.env.example`](.env.example), & [`Caddyfile`](Caddyfile) — HA multi-replica stack with gateway, RustFS, and Caddy.
- [`runner.yaml`](runner.yaml) — Docker-sandboxed runner service.
