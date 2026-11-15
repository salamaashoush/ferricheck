# Variables, secrets and environments

What checks and suites read by name, where each value comes from, what
happens when one changes or goes, and how values reach a run. ARCHITECTURE.md
("Variables, secrets and environments") describes the mechanism; this file
is the product design and why it is this way.

## Where it started

- Two tables, `variables` and `secrets`, with the same scopes, precedence,
  name rules and delivery; a name was one kind per scope only by an
  advisory lock in code.
- Deleting a secret a check read was silent: the next run sent `{{NAME}}`
  literally, failed against the customer's site and opened an incident for
  a configuration change.
- A run recorded nothing about the values it got, so "which `API_TOKEN` did
  this run use" had no answer.
- No "used by" and no "last used"; replacing a secret could not say which
  checks it affected.
- At organization level Variables and Secrets showed only the shared
  values, unlike every other section, and guests read those shared values
  though they reach only their projects.
- Two reference rules: saving checked `references()`, delivery used any
  whole-word mention, so a comment naming a secret shipped it.
- Precedence was implemented three times (SQL, the claim, the web's check
  form).
- `FERRICHECK_SECRET_KEY` could not be rotated: sealed values carried no key
  id.
- No external secret stores.

## What others do

Studied in depth for this design: GitHub Actions, Vercel, Netlify, Doppler,
Checkly, Datadog Synthetics, Postman, Railway and Infisical (vendor
documentation, October 2026).

- Narrowest scope wins everywhere it is stated (GitHub, Checkly, Postman,
  Vercel and Netlify for project over shared).
- One list whose rows carry their kind is the norm (Vercel Config and
  Secret, Netlify's secret values, Checkly's variable, locked and secret,
  Datadog's obfuscated values, Railway's sealed variables). Write-only is
  one-way everywhere.
- Deleting something in use is silent nearly everywhere.
- Only Doppler and Infisical audit reads; Infisical's read events carry the
  secret's version. No monitoring vendor records, per run, where each value
  came from.
- External stores are pushed to by Doppler and Infisical; Postman's Shared
  Vault references Vault or Azure Key Vault and fetches at send time,
  storing nothing; GitHub prefers OIDC to stored cloud credentials.
- Infisical alone documents rotating its own root key: an operator key
  wrapping per-organization keys, both valid during a rolling restart.

## Decisions

1. **One model.** A variable is plain or secret in one table; secrets were
   variables stored differently. The unique index replaces the advisory
   lock, and a list can show a project's plain value next to the
   organization's secret it hides. We do not take GitHub's split stores
   (its contexts differ; ours do not) or a third "locked" state.
2. **Precedence written once.** `variable_rank` in the schema for stored
   scopes, `variables::readings` for a test's and a check's own values on
   top; the web reads the result.
3. **One reference rule.** `CheckConfig::references`, extended to
   destructuring, is what a check reads: stored as `checks.reads`, used for
   delivery, "used by", safe delete and the run record. A name built at run
   time is not sent.
4. **Safe delete.** Refused with `409` when a check or location would read
   nothing; when a broader value exists, only with `fallback`, the dialog
   first showing what the checks read instead. Suite runs are listed, not
   counted against.
5. **Versions.** Every change is a version with who and when; a replaced
   secret is kept sealed 30 days so a rotation that broke a check can be
   undone.
6. **One table per level.** At organization level the organization's own
   and every reached project's; inside a project everything its checks
   read, with a Scope column and "Hidden by" instead of a "From Acme"
   section. The Secrets tab is gone. A row opens a DetailSheet.
7. **Guests.** The organization's own values belong to no project, so a
   guest reads them only inside its projects, as what their checks read.
8. **Interfaces.** `ferricheck variables list|set|unset|usage` (secret
   values from standard input, never arguments); MCP `list_variables`,
   `set_variable` (plain only: an agent never handles a credential) and
   `delete_variable`.

## Phases

1. **One model and safe change.** Landed: merged table with kinds and
   versions, `checks.reads` and exact delivery, used by and last used,
   impact and safe delete, trust policies' environments as a table, the
   guest fix, the organization-level table, the sheet and the impact
   dialog, the CLI and MCP tools.
2. **What a run got.** Landed: the run's record of each name's source and
   version, its Values tab and Changes, the check's Values tab, a missing
   name as not judged (cause `configuration`), restoring a version, MCP
   `get_check_values`.
3. **Key ring and envelope encryption.** Landed: per-organization data keys
   wrapped by the operator key, purpose-bound sealing, the previous-keys
   list and rotation loop, `/readyz` refusing a replica missing a key,
   `ferricheck-server keys status`, an organization's own rotation on Settings,
   Data, and the one-off re-seal of older values.
4. **External stores.** Landed: ferricheck as an OIDC issuer, Vault KV v2
   (JWT role or a kept token), AWS Secrets Manager (web identity role), GCP
   Secret Manager (workload identity federation, optionally acting as a
   service account), Azure Key Vault (a federated credential) and
   1Password Connect (a kept token); the Stores tab with a page to add and
   edit a store; secrets that name a store and reference; the per-replica
   cache; a refused read as not judged; a private store reached through a
   project's tunnel, readable only by that project's secrets; store
   references in deploy files and exports; `ferricheck variables set
   --store`. Not built: resolving a secret on a private location's runner
   with its own identity, for a store no tunnel reaches (Q6's later
   phase), and 1Password service accounts, which have no HTTP API outside
   1Password's SDKs.
