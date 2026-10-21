# Running ferricheck

## Pieces

- **Control plane**: `ferricheck serve`. Stateless apart from Postgres and
  the artifact store, so run as many replicas as you like; background work is
  shared between them. `FERRICHECK_ROLE=api` makes a replica serve requests
  only.
- **Runners**: `ferricheck runner`, one or more per location. They need
  `ferridriver` and Chromium for browser checks (the image has both) and only
  make outbound HTTPS requests to the control plane.
- **Web app**: the `web/` image, with `FERRICHECK_API_URL` pointing at the
  control plane. It proxies `/api`, `/ping` and `/mcp`, so put only the web app
  on the public hostname.
- The image runs browser checks on `linux/amd64`. On `linux/arm64`,
  ferridriver installs the x86-64 Chrome for Testing build, which cannot run
  there, so arm64 runners handle HTTP, TCP and heartbeat work only until
  ferridriver installs an arm64 Chromium.
- **Postgres** 18 or newer (the schema uses `uuidv7()`), and an S3-compatible
  bucket or a volume for artifacts.

## Configuration

| Variable | Purpose |
| --- | --- |
| `DATABASE_URL` | Postgres connection string |
| `FERRICHECK_SECRET_KEY` | 32 random bytes, base64; encrypts secrets and channel credentials. Keep it; losing it loses them |
| `FERRICHECK_PUBLIC_URL` | The web app's origin, used in links and to check the `Origin` of cookie-authenticated writes |
| `FERRICHECK_STORAGE` | `file:///path` or `s3://bucket/prefix` (AWS variables for credentials) |
| `FERRICHECK_SMTP_URL`, `FERRICHECK_MAIL_FROM` | Email for verification, invitations and email alerts |
| `ANTHROPIC_API_KEY` | Enables AI drafts and failure diagnosis |
| `FERRICHECK_GITHUB_CLIENT_ID`, `FERRICHECK_GITHUB_CLIENT_SECRET` | Sign-in with GitHub; the callback is `{public URL}/api/v1/auth/oauth/github/callback` |
| `FERRICHECK_GOOGLE_CLIENT_ID`, `FERRICHECK_GOOGLE_CLIENT_SECRET` | Sign-in with Google; the callback is `{public URL}/api/v1/auth/oauth/google/callback` |
| `STRIPE_SECRET_KEY`, `STRIPE_WEBHOOK_SECRET`, `STRIPE_TEAM_PRICE` | Billing: Checkout for the Team plan and the Customer Portal; point a Stripe webhook at `{public URL}/api/v1/billing/webhook` for `checkout.session.completed` and `customer.subscription.*` |
| `FERRICHECK_SIGNUP` | `open` or `invite` |
| `FERRICHECK_AUTH_ATTEMPTS` | Sign-in, signup and reset attempts per address in fifteen minutes (default 20) |
| `FERRICHECK_TRUST_PROXY` | Read the client address from `X-Forwarded-For` |
| `FERRICHECK_RETENTION_DAYS` | Raw runs kept; hourly rollups are kept 400 days |

Runners take `FERRICHECK_URL`, `FERRICHECK_RUNNER_TOKEN` (from the location's
settings page), `FERRICHECK_RUNNER_CONCURRENCY`, `FERRICHECK_RUNNER_BROWSERS`
and `FERRICHECK_ALLOW_PRIVATE_TARGETS`.

## Security notes

- Leave `FERRICHECK_ALLOW_PRIVATE_TARGETS` off on runners in public
  locations. HTTP and TCP checks then refuse private addresses, but a browser
  check's Chromium reaches whatever its network allows, so a public runner
  must also sit in a network with no route to anything private.
- Webhooks are delivered through a client that refuses private addresses,
  unless `FERRICHECK_ALLOW_PRIVATE_EGRESS` is set for a self-hosted install
  that alerts internal services.
- `/metrics` is unauthenticated; expose it only to your scraper.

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

To start from checks that already exist, `ferricheck export --project
default > ferricheck.toml` writes the project in that format. Exporting hands
the project to code: a check without a key gets one made from its name, and
from then on a deploy that leaves it out deletes it. Deploying the exported
file straight back changes nothing.

## Running checks from CI

`ferricheck trigger` runs checks now. `--tag` picks the checks carrying a tag
(repeat it to require several), `--check` adds one by id, and `--project` and
`--location` narrow the set. With `--wait` it prints each run as it finishes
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
        registry.example.com/ferricheck:latest deploy
    - name: Smoke test
      run: >
        docker run --rm
        -e FERRICHECK_URL -e FERRICHECK_ORG -e FERRICHECK_API_KEY
        registry.example.com/ferricheck:latest trigger --tag smoke --wait --timeout 300
```

The key needs the member role. A failing run prints its error and run id:

```
batch 01a1609a-8f22-735b-a23b-281852ebd8d4: 2 runs queued
passed    Health (eu-west) 84 ms
failed    Checkout (eu-west) 2310 ms: Expected status code is less than 400, got 503 (run 01a1609a-8f30-74ca-889a-50e41c2a212e)
Error: 1 of 2 runs failed
```

The same batch is `POST /api/v1/orgs/{org}/batches` with `tags`, `checks`,
`project` and `locations`, and `GET /api/v1/orgs/{org}/batches/{id}` reports
`pending`, `passed` or `failed` with every run's status and error.

## Agents

Coding agents connect to `/mcp` with an API key as a bearer token, and can do
what the key's role allows: list projects and locations, try a definition
with `test_check` before saving it, create and update checks, pause, mute,
resolve incidents and run checks in batches.

```bash
claude mcp add --transport http ferricheck https://ferricheck.example.com/mcp \
  --header "Authorization: Bearer fck_..."
```
