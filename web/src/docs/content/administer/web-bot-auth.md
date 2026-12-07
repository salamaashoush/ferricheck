---
summary: Authenticate outbound synthetic checks to WAFs and CDNs with RFC 9421 Ed25519 HTTP message signatures and key directories.
---

**Web Bot Auth** cryptographically signs outbound synthetic check requests using **RFC 9421 HTTP Message Signatures** with per-project **Ed25519** keys. Instead of maintaining brittle IP allowlists or shared bypass headers, your CDN or WAF verifies each request signature directly against your project's public key directory.

HTTP and multi-step check requests are signed directly using RFC 9421 HTTP Message Signatures. For browser checks and test suites, ferricheck passes the project's active signing configuration into `ferridriver`'s `[webBotAuth]` config section.

Manage signing keys under {% app path="/[org]/[project]/settings/bot-auth" %}Web Bot Auth{% /app %} in project settings.

## Public key directory

Each project exposes an unauthenticated key directory following the Web Bot Auth directory convention:

```text
{% var "origin" /%}/orgs/{% var "org" /%}/projects/{% var "project" /%}/.well-known/http-message-signatures-directory
```

The endpoint serves a JSON Web Key Set (`keys`) containing every `active` and `retiring` Ed25519 public key for the project (identified by its RFC 7638 SHA-256 JWK thumbprint `kid`). Private 32-byte Ed25519 seeds are envelope-encrypted at rest with the organization's data key and are never returned by any API response.

Configure your CDN or WAF verification rule to fetch and cache public keys from this directory URL and trust requests signed by keys published there.

## Key states, rotation, and revocation

Every project signing key moves through three states:

| State      | Signs outbound checks | Published in directory                      |
| ---------- | --------------------- | ------------------------------------------- |
| `active`   | Yes                   | Yes                                         |
| `retiring` | No                    | Yes, until the overlap grace period expires |
| `revoked`  | No                    | No — removed immediately                    |

### Rotating keys without downtime

Rotating generates a fresh Ed25519 key as `active` and moves the previous active key into `retiring` for a configurable overlap grace period (`1` to `720` hours, default `24` hours). Keeping the retiring key published during the overlap lets CDN and WAF caches pick up the new key before old signatures expire.

```shell
curl -sS -X POST "{% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects/{% var "project" /%}/bot-auth/keys/rotate" \
  -H "Authorization: Bearer $FERRICHECK_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{ "gracePeriodHours": 24 }'
```

### Revoking a compromised key

Revoking a key immediately removes its JWK from `/.well-known/http-message-signatures-directory` so downstream verifiers stop trusting requests signed with that `keyId`:

```shell
curl -sS -X POST "{% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects/{% var "project" /%}/bot-auth/keys/<key-id>/revoke" \
  -H "Authorization: Bearer $FERRICHECK_TOKEN"
```

{% callout tone="warn" %}
Revoking the only `active` key leaves the project without an active signing key until you generate a new one. Rotate first when performing routine maintenance so outbound checks continue signing without interruption.
{% /callout %}
