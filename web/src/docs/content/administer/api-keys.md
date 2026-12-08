---
summary: Keys for CI, scripts and agents, the roles and scopes they hold, and what each scope allows.
---

A key holds an organization role, project memberships, or scopes, which
narrow whatever its role reaches (Project access). Scopes:

- `checks:read`: projects, checks, runs, stats, reports, jobs, agent runs,
  locations, environments, variables and secret names.
- `checks:write`: create, change and delete checks, deploy and export,
  start, cancel and decide agent runs, tests of unsaved definitions.
- `projects:write`: create projects, where the key's role, or the agent's
  person, may; the person becomes the project's admin. Archiving and
  deleting one stay `admin`.
- `runs:trigger`: run checks now, alone or in batches, and cancel tests.
- `suites:run`: ship a suite's files, start suite runs and cancel them,
  what `ferricheck run` needs; it reads their results too.
- `sessions:run`: open browser sessions, connect to their CDP and MCP
  endpoints, watch and drive them and end them, what `ferricheck session`
  and agents' browsers need.
- `incidents:read`, `incidents:write` (acknowledge, resolve, comment, open,
  diagnose runs).
- `alerting:read`, `alerting:write`: channels, routes, escalation policies,
  on-call schedules and overrides, maintenance windows, the delivery log.
- `status_pages:read`, `status_pages:write`.
- `secrets:write`: secrets, variables and environments.
- `tunnels:write`: create tunnels, change their allowlists, create and
  revoke their keys, disconnect their agents and delete them. A key holding it acts as a project admin there,
  since a tunnel's keys reach into a network. Opening and closing a
  run's own tunnel needs only `suites:run`.
- `visual:approve`: approve and reject screenshot comparisons, which makes
  approved screenshots baselines, and merge a branch's baselines into the
  default branch.
- `admin`: everything, members, keys, single sign-on and audit included.

Writing implies reading the same thing, and `projects:write`,
`runs:trigger`, `suites:run`, `sessions:run`, `tunnels:write` and
`visual:approve` imply `checks:read`. A key made with a role, including every key made before
scopes existed, holds what that role implies: viewer the four read scopes,
member everything but `admin`, admin everything. A request outside a key's
scopes answers 403 with the code `insufficient_scope`. A CI job can hold a
short-lived token instead of a key; see [CI without API keys](/docs/automate/ci-without-api-keys).

## Overlap key rotation

Rotate a long-lived API key without breaking active CI workflows or scripts:
click **Rotate** on the key under **Settings → API keys**, or call
`POST /api/v1/orgs/{org}/api-keys/{id}/rotate`.

Rotation creates a replacement key with the exact same role, scopes and
project memberships, returns the new `fck_...` secret once, and keeps the
previous key valid during a configurable **overlap grace window** (default
`24` hours, up to `168` hours / 7 days; capped at the old key's existing
expiration if sooner). Update your CI secret store during the overlap window
so requests transition cleanly before the previous key expires automatically.
Every rotation is recorded in the audit log as `api_key.rotated`.
