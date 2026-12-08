# Security Policy

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues, discussions, or pull requests.

Instead, report vulnerabilities privately through GitHub Private Vulnerability Reporting:

<https://github.com/salamaashoush/ferricheck/security/advisories/new>

Please include as much of the following as possible to help us triage and reproduce the issue quickly:

- A clear description of the vulnerability and its potential impact.
- Affected component(s) and version or commit SHA.
- Step-by-step reproduction instructions or a minimal proof of concept.
- Any suggested mitigations or fixes, if known.

## Scope

This policy covers all components in the ferricheck repository:

- **Control plane** (`ferricheck-server`): API endpoints, database access, secret handling, egress filtering, artifact storage, webhooks, and billing/admin routes.
- **Sandboxed runner & job bridge** (`ferricheck-runner`, `ferricheck-sandbox`, `Dockerfile.sandbox`): container isolation, browser execution, resource limits, and egress enforcement.
- **Private tunnels**: tunnel authentication, multiplexed streams, and private network access controls.
- **Authentication & identity**: password/session handling, MFA/passkeys (WebAuthn), API/location/agent keys, OIDC/SAML SSO, OIDC trust policies, and SCIM provisioning.
- **Web application** (`web/`): SSR server, client code, CSRF/XSS/CSP protections, and session cookies.
- **CLI** (`ferricheck`): credential storage, install scripts, and local execution.
- **Deployment & infrastructure**: Helm chart (`deploy/helm/ferricheck`), Docker Compose configurations, Hetzner deployment scripts, and the Terraform provider (`terraform-provider-ferricheck`).

## Supported Versions

Security fixes are applied to the latest release and the `main` branch.

| Version | Supported |
| --- | --- |
| `0.1.x` / `main` | Yes |
| Earlier snapshots | No |

## Response SLA

- **Acknowledgment**: Within 48 hours of receiving a report.
- **Initial triage & severity assessment**: Within 5 business days.
- **Remediation & coordinated disclosure**: Critical and high-severity issues are prioritized for immediate patching; we will keep you updated on progress and coordinate a public advisory once a fix is available.
