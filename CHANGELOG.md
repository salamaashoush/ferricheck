# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Control plane (`ferricheck-server`)**: Synthetic monitoring control plane backed by PostgreSQL and S3-compatible or local object storage, with OpenAPI 3.1 specification, Prometheus metrics, OpenTelemetry OTLP tracing, and embedded runner mode.
- **Check types & assertions**: HTTP/API, multi-step flows, browser journeys and suites (Chromium, Firefox, WebKit, Lightpanda via `ferridriver`), accessibility audits (`axe-core`), visual screenshot baselines, DNS, TCP, TLS/SSL certificate, and heartbeat monitoring.
- **Sandboxed runner & private tunnels (`ferricheck-runner`, `ferricheck-sandbox`)**: Isolated per-job container execution (Docker/Podman/Kubernetes), egress controls, encrypted secrets, and outbound WebSocket tunnels for monitoring private networks.
- **Alerting, SLOs & status pages**: Multi-channel notifications, alert routing, escalation policies, maintenance windows, change event sources, SLO burn-rate tracking, and public/private status pages.
- **Enterprise authentication & access control**: Passkeys (WebAuthn), TOTP MFA, OIDC and SAML 2.0 SSO, SCIM provisioning, OIDC trust policies for CI/CD, custom RBAC roles, audit log destinations, and network allowlists.
- **Web application (`web/`)**: Full-stack TanStack Start + React UI with live run traces, interactive browser sessions, dashboards, and built-in documentation.
- **CLI & MCP server (`ferricheck`)**: Declarative `ferricheck.toml` configuration, local/remote check execution, runner and tunnel agent commands, and a Model Context Protocol (MCP) server with AI-assisted drafting and failure diagnosis.
- **Deployment & infrastructure**: Production Helm chart (`deploy/helm/ferricheck`), Docker Compose stacks, Hetzner production runbook and smoke suite, multi-architecture container images, and a Go Terraform provider (`terraform-provider-ferricheck`).
- **Open-source governance**: Published under `FSL-1.1-ALv2` with `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `THIRD_PARTY_NOTICES.md`, and Dependabot configuration.

## [0.1.0] - Unreleased

Initial public release line.
