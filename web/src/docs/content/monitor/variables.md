---
summary: What checks read by name: plain values, encrypted secrets, environments, and secrets kept in an external store.
---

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
