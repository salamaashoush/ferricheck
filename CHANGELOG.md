# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - Unreleased

Initial public release line.

### Added

- **Modular 9-crate Rust workspace & 6 binaries**:
  - `ferricheck` — lean developer & CI CLI (`init`, `selfhost`, `deploy`, `test --local`, `run` w/ `--tunnel`, `record`, `migrate playwright`, `session`, `agent`, `slos`, `change-events`, `bot-auth`, `completions`, `upgrade`) with zero daemon/runner or control-plane dependencies.
  - `ferricheck-runner` — operator private-location runner & tunnel daemon (`run`, `tunnel`, `healthcheck`) with Docker/Podman/Kubernetes per-job sandboxing, `StandbyPool`, egress proxy, and encrypted secrets.
  - `ferricheck-tunnel` — lightweight standalone outbound WebSocket tunnel agent (`ferricheck-tunnel`, `ferricheck-tunnel healthcheck`) with dual-allowlist enforcement.
  - `ferricheck-server` — Postgres 18 control plane (`serve`, `gateway`, `migrate`, `keys`, `operator`, `openapi`, `healthcheck`; optional `--features embedded-runner` and `otel`), OpenAPI 3.1 spec, 129-tool `/mcp` server, Prometheus metrics, and S3-compatible or local object storage.
  - `ferricheck-sandbox` — minimal in-container sandbox loopback bridge built into `Dockerfile.sandbox` (`ferricheck-job`).
  - Shared crates `ferricheck-core`, `ferricheck-exec`, `ferricheck-cli-common`, and the `ferricheck-load` multi-replica load/failover harness.
- **Check types & assertions (14 kinds)**: `http`, `multistep`, `tcp`, `dns`, `ssl`, `browser` (Chromium, Firefox, WebKit, Lightpanda via `ferridriver v0.9.0`), `performance` (Web Vitals), `accessibility` (`axe-core`), `audit`, `heap`, `mcp`, `llm`, `webmcp`, and `heartbeat`, plus visual screenshot baselines with draw-to-mask ignore regions and Failure Clusters.
- **Clean SaaS vs. self-hosted architecture**:
  - Explicit `FERRICHECK_EDITION=self-hosted|cloud` (default `self-hosted`, zero feature paywalls under `FSL-1.1-ALv2`).
  - 6 squashed domain baseline Postgres 18 migrations (`migrations/0001_identity_and_tenancy.sql` … `0006_observability_audit_and_billing.sql`) with `organization_billing` normalized off `organizations`.
  - Decoupled standalone marketing website (`site/`, `ferricheck.com`) separated from the SSR web app and offline `/docs` portal (`web/`, `app.ferricheck.com`), freeing org slugs such as `security`, `product`, `legal`, and `pricing` for self-hosters.
  - Dedicated Amazon Bedrock credentials (`FERRICHECK_BEDROCK_REGION`, `FERRICHECK_BEDROCK_ACCESS_KEY_ID`, `FERRICHECK_BEDROCK_SECRET_ACCESS_KEY`, `AWS_BEARER_TOKEN_BEDROCK`) decoupled from S3 `AWS_*` storage credentials, and per-org AI provider settings gated by the `ai.manage` permission on `/ai-provider`.
- **Alerting, SLOs & status pages**: Multi-channel notifications, alert routing, escalation policies, on-call schedules, maintenance windows, change event sources, multi-window SLO burn-rate tracking, and custom-domain public/private status pages.
- **Enterprise authentication & access control**: Passkeys (WebAuthn), TOTP MFA, OIDC and SAML 2.0 SSO, SCIM 2.0 provisioning, OIDC trust policies for keyless CI/CD, custom RBAC roles, Web Bot Auth (RFC 9421), 5 SIEM audit log sinks, and network allowlists.
- **Standalone installer & slim multi-target container images**:
  - Root `install.sh` (GitHub Releases, SHA-256 verified, `--bin ferricheck|ferricheck-runner|ferricheck-tunnel|ferricheck-server`) alongside server-hosted `<your-server>/install.sh`.
  - Multi-arch (`linux/amd64`, `linux/arm64`) GHCR images: `ferricheck-server`, `ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-selfhost`, `ferricheck-job`, `ferricheck-web`, and `ferricheck-site`.
  - Secure self-host defaults (`FERRICHECK_SIGNUP=invite` with first-user bootstrap, pinned `FERRICHECK_VERSION`) in `ferricheck selfhost init` and `deploy/compose/selfhost.yaml`, plus production Helm chart (`deploy/helm/ferricheck`), Hetzner runbook, and Go Terraform provider (`terraform-provider-ferricheck`).
- **Open-source governance**: Published under `FSL-1.1-ALv2` with `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `THIRD_PARTY_NOTICES.md`, and Dependabot configuration.
