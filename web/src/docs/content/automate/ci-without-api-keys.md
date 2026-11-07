---
summary: Let a pipeline exchange its provider's OIDC id token for a short-lived one under a trust policy.
---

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
