# Architecture

ferricheck runs synthetic checks against websites and APIs on a schedule,
opens incidents when they fail, and tells people. Browser checks are
ferridriver scripts, a plain script of steps or a test file; a built-in
agent writes them from a goal in a live browser and works the incidents
they open, and one model call explains a failure, but a model never sits in
the run path: a scheduled run is a plain script.

## Processes

```
            +----------------- control plane (ferricheck-server serve) ------------------+
 browser -> | axum API  /api/v1 (cookie or API key)   SSE /events   /ping/{token}        |
            | scheduler: due schedules -> jobs          heartbeat deadlines -> runs      |
            | engine: result -> run, stats, incident    notifier: outbox -> channels     |
            | maintenance: partitions, retention        agent: runs; AI: explain a run   |
            +---------------------------------+----------------------------------------+
                                              | Postgres (state, queue, LISTEN/NOTIFY)
                                              | object store (artifacts: fs or S3)
            +---------------------------------+----------------------------------------+
            | runner (ferricheck-runner run), any number per location                  |
            | claim offers -> ack -> execute -> stream artifacts -> report; heartbeat  |
            +--------------------------------------------------------------------------+
```

Every control-plane loop is safe to run in every replica: work is claimed with
`FOR UPDATE SKIP LOCKED`, so replicas share it rather than duplicate it, and a
replica that dies mid-claim leaves a lease that expires and is retaken. The
scheduler holds the schedules it claims while it inserts their jobs, whose
foreign keys read the check, project, organization and location; every
write that changes schedules (an edit, a deletion, a pause, a move, a
deploy, archiving a project, deleting an organization or a location) locks
them before any of those rows (`checks::hold_schedules`), so the two take
them in one order and neither waits on the other in a cycle. The
MCP endpoint keeps no session either: each tool call forwards to the API
in-process with the caller's credential, so any replica answers it.

Runners only make outbound connections to the control plane (HTTPS
requests, and a WebSocket while a browser session runs or a job's
connections go through a tunnel), so a private location is a runner inside
a customer's network with nothing exposed. Operators run `ferricheck-runner`
(`ferricheck-runner run` / `ferricheck-runner tunnel`) for private-location
execution and sandboxes, or the standalone `ferricheck-tunnel` binary for
lightweight outbound tunneling without runner dependencies. Developers and CI
install the lean `ferricheck` CLI, which links neither the control plane
(`ferricheck-server`) nor the operator runner daemon (`ferricheck-runner`); see
Crates below. A runner can serve `/healthz`, `/readyz` and `/metrics` on a port
of its own for the platform it is deployed on; the control plane never calls it.

## Hot paths and what keeps them fast

- **Claiming a job.** One statement: rank the location's due, queued jobs
  the runner fits (priority, then the organization holding fewest jobs
  there counting the ones this claim hands it, then whichever must start
  soonest), lock down that ranking with `FOR UPDATE SKIP LOCKED` up to the
  runner's free CPU and browser slots, and mark them offered. A job
  queued more than two minutes (`QUEUE_AGING`) ranks at a scheduled run's
  priority, so a stream of monitors delays a CI run or a test by that much
  at most and never starves it. Matching compares plain arrays
  (`job_matches`). Ranking reads only what `claim_candidates` picks. The
  claim's indexes group each organization's queue by resource and shape
  (`job_shape`: kind, browsers, labels and isolation, everything a runner
  is matched on), and the claim finds the groups with one index probe
  each and matches each group once. From the head of each group the
  runner can run it reads a window through `jobs_queue_open` (work with
  no deadline) and one through `jobs_queue_live` (work with one, ordered
  by it, so the scan seeks past every deadline gone), each as wide as the
  claim's room or its share of four times the room plus 64, whichever is
  wider; and through `jobs_queue_aging` a window of the location's oldest
  work below a scheduled run's priority, per shape. Work the runner
  cannot run (another browser, labels of a runner that is down) is never
  read, so it cannot fill a window while work the runner can run waits
  behind it. Each window is read in index order with a LIMIT, through
  keys (`queue_open_at`, `queue_deadline`, `queue_aging_at`) only these
  indexes hold, so no plan reads an organization's whole queue whatever
  the statistics say, and work past its deadline costs a claim nothing.
  Nothing further back can rank inside a window, so a claim's cost
  follows the groups waiting, not their backlog. With 100,000
  jobs waiting at one location, ranking them takes 1 ms when they are one
  organization's or ten's and 4.5 ms when they are a hundred's, on a
  4-vCPU Postgres (self-hosting/capacity.md). Each connection plans the
  candidates once and keeps the plan (`claim_candidates_kept`), with
  sequential scans off, since a plan kept while the jobs table was small
  read it with a sequential scan per organization once it had grown; the
  rest of the statement is planned on every claim. Planning the
  candidates into every claim took 4 MB of planner memory and left each
  backend holding about 11 MB rather than 6.5 MB, which a 900 MB Postgres
  serving 70 connections could not hold. What a claim runs in stays with
  the backend too (glibc keeps it), so claims take a pool of their own,
  four connections a replica (`FERRICHECK_DATABASE_CLAIM_POOL`), and only
  those backends hold it. Locking walks only
  the window of the ranking by primary key and skips rows another claim
  holds, so concurrent claims share the head of the queue rather than
  collide on it. A location's cap (`max_running`) limits a claim to what
  is left under it once the jobs held there are counted
  (`location_room`), read without locking the location, so concurrent
  claims may pass it by one claim's batch rather than queue behind each
  other. On a public location an organization's plan caps the jobs it
  holds there at once, browser jobs apart (`max_concurrent_jobs`,
  `max_concurrent_browser_jobs`; sessions have `max_sessions`), counted
  with the held jobs fairness already counts and read the same way, so one
  tenant's suite cannot take every browser of a shared pool. A runner with nothing to do long-polls, parked in its location's
  lane in the order it arrived, so idle runners cost no queries. The
  scheduler's `NOTIFY` wakes the first runner in the lane; once it has
  looked, it passes the wakeup to the next while due work is left at the
  location (more than it had room for, or work it does not fit). One job
  wakes one runner rather than every runner parked there, and a burst
  wakes as many as it needs.
- **Connections.** Each replica holds two pools: the API's, whose
  statements Postgres cancels after 30 seconds, and the background
  loops', with five minutes, so a maintenance pass cannot take the
  connections requests wait for, nor a burst of requests the
  scheduler's. Both end a session left idle in a transaction after a
  minute and run with JIT off: the planner cannot estimate how many jobs a
  runner fits, so the claim passed the JIT threshold and compiling it
  took longer than running it. Work long by nature raises its own limit
  inside its transaction (`allow_long`): an export streams for an hour at
  most, a purge deletes for 30 minutes; migrations run on a connection
  with none. One replica at a time migrates (`ferricheck_server::migrate`,
  an advisory lock tried in a loop, since a session waiting inside
  `pg_advisory_lock` holds a transaction another's concurrent index build
  waits out; after fifteen minutes it fails naming the holder `pg_locks`
  shows), and it first drops an INVALID index a failed concurrent build
  left, so that migration runs again; a migration altering a table with
  rows sets a `lock_timeout`.
- **Recording a result.** One transaction: insert the run, upsert the hourly
  rollup (the judged runs', or the rest's, and Web Vitals), update the
  check's state, mark the runs either side of a change of status, open or
  resolve an incident, enqueue notifications. No read-modify-write outside
  it. Its `run.completed` event is queued in the same transaction
  (`event_outbox`) and notified with others a moment after: a transaction
  that notifies holds a lock every notifying transaction waits for until
  its commit is flushed, so one NOTIFY a run let only one run be recorded at
  a time.
- **Sweeps.** Every background sweep over jobs, notifications and rollups
  (the reaper's requeues, cancels, call-offs and unrunnable work, the offer
  sweep, the suite reaper, maintenance's deletes, the event outbox) takes
  a batch per statement, 1,000 rows or fewer, and goes on while a full
  batch moved something (`sweep::drain`), so no statement holds a
  backlog's rows locked or in its snapshot at once, and a batch that can
  move nothing (its checks locked by a change) ends the sweep rather than
  being taken again at once. One sweep failing leaves the reaper's others
  to run. Run jobs the platform settles without a report (late, unrunnable
  or abandoned by their runner) are recorded together, a batch per
  transaction (`record_not_run`), with their runs, rollups, spans, events
  and retries at another location written by set.
- **Dashboards.** Read `check_state` (one row per check and location) and
  `check_stats_hourly` (fixed-bucket latency histograms, so percentiles over
  any window come from summing buckets), never the raw runs.
- **Runs table.** Range-partitioned by week on its UUIDv7 id, whose leading
  48 bits are the creation time. A lookup by id prunes to one partition with
  no extra column, and retention drops whole partitions instead of deleting
  rows. Every run's full row is kept for the detail term
  (`FERRICHECK_RUN_DETAIL_DAYS`, 30 days); a week wholly past it is
  compacted (`engine/history.rs`): its kept runs (failures, flaky passes,
  the runs either side of each change of status at a location, marked
  `keep` as they are recorded) are copied a batch at a time into a table of
  their own, the hourly rollups of its hours are checked against its runs
  and completed where they count fewer. A trigger put on the week before
  the copy notes every run that changes or goes after it began (a check,
  project or organization deleted, an organization's retention, an
  explanation written, a change of status marking a run), and one
  transaction with a five second lock timeout locks `runs` (before any
  partition, as every writer does), brings exactly those runs and any
  organization's shortened history up to date in the copy, detaches the
  week and attaches the copy in its place. No reader ever misses a kept run
  or sees a deleted one, and none waits more than the swap. The detached
  week's artifacts and test results are then let go a batch at a time and
  it is dropped; kept weeks are merged into 28-day partitions the same way.
  A compaction not yet swapped in is given up when its week reaches the
  retention or the server comes to keep every run, and one swapped in is
  finished before its kept partition is dropped. Each check's history past the detail term is its hourly
  rollups: `check_stats_hourly` for judged runs, `check_unjudged_hourly`
  for the rest, `check_vitals_hourly` for Web Vitals, kept for the
  organization's run retention. Runs recorded before these rollups existed
  are backfilled a check and a week at a time under a lock on
  `run_history`, and nothing is compacted until that is done.
- **Live updates.** One `LISTEN` connection per replica fans out through a
  broadcast channel to SSE clients, filtered by organization. The web app
  refetches what an event makes stale at once after a quiet spell and at
  most every two seconds during a burst, so a pool finishing a thousand
  runs a minute costs each open list one read every two seconds.
- **Lists of checks.** Searched, filtered, sorted and cut into pages of 50
  on the server (`checks::fetch`), with an opaque cursor carrying the last
  row's sort key, so a project of thousands of checks answers its first
  page as fast as one of ten. Status comes from `check_status`, which the
  filters, the counts and every sort read alike.
- **Saved views.** A list's view (`saved_views`, `api/views.rs`) is the
  list's own URL state kept under a name, the owner's or shared with the
  project, and `saved_view_defaults` names the one each person's list
  opens on per project. The web app applies a view by replacing the
  address with it, so a view filters through the same query the list
  always makes.
- **Waiting on work.** `GET` on a job or batch with `waitSeconds` holds the
  request on the same broadcast channel. It reads again only when a
  `job.completed` or `run.completed` event names one of its jobs, or every
  five seconds in case the listener was reconnecting. An agent or CI job
  waiting on a test costs no queries while it waits; the MCP wait tools and
  the CLI use it.

## Tenancy and auth

Users belong to organizations through memberships with a role (`owner`,
`admin`, `member`, `viewer`, `guest`). A request is authenticated by a
session cookie (browser), a bearer API key (CI, CLI, agents) or an OAuth
access token a person granted a client: an MCP client's, accepted only
through the MCP endpoint it was issued for, or the CLI's, accepted only on
the API. A key resolves to a principal with a role in its organization; a
person, in the browser or through an agent, to a role in the organization
a route names. Tokens are stored as
SHA-256 hashes, passwords as Argon2id. Cookie-authenticated writes must
carry a matching `Origin`.

Access is decided in one place, the `OrgAccess` extractor (`auth.rs`),
which every organization route takes, by one rule (`access.rs`,
`standing`). A project's routes live under
`/api/v1/orgs/{org}/projects/{project}/...` (`{project}` the slug or the
id) and take `ProjectAccess`, which is `OrgAccess` plus the project the
path names and the caller's role in it; a project the caller does not
reach is 404 there, before any handler runs, and handlers query
`WHERE project_id = $1` with that project, so an id from another project
is 404 too. Each project list also has an organization route
(`/checks`, `/runs`, `/suite-runs`, `/sessions`, `/agent-runs`, `/tunnels`,
`/maintenance`, `/incidents`) reading every project the caller reaches
through one `Within` (`auth.rs`), and these and the aggregates
(`/overview`, `/reports/sla`) narrow with `?project=`, repeated; a project
named there that the caller does not reach is 404. `GET /orgs/{org}/resolve?kind=&id=` answers the
project an object is in. `{project}` may also name a slug the project had
before (`project_slugs`), and the answer then carries a
`ferricheck-warning` header saying what it is called now; a deleted
project answers to no name. An archived project's `ProjectAccess` allows
only bringing it back, deleting it and reading its audit log, and its
`can` says so, so every other change answers 409 "project storefront is
archived". It resolves:

- **The role**, from the membership (a suspended one counts as none) or,
  for a key, from the key; capped, for a key or agent, at what its scopes
  amount to.
- **The projects** the caller reaches, each with a role in it. A
  principal (a person's membership, an API key, and through a person an
  identity-provider group) holds an organization role and any number of
  project memberships, all rows of `project_members`. Its role in a
  project is the highest of: admin for an organization owner or admin;
  the project's `default_access` (none, viewer, member, admin), capped by
  the organization role (a member is not capped, a viewer gets viewer at
  most, a guest nothing); and each membership it holds directly or
  through a group the provider last reported or SCIM provisioned. The
  extractor computes this once per request (one query; for owners and
  admins, one indexed check for a deleted project) into a `Reach`. A
  deleted project is in nobody's reach: an owner's or admin's names the
  live projects while one waits for its purge, so every aggregate and the
  event stream drop it at once.
- **What the caller may do**. Handlers never compare roles: they ask
  `allow(ProjectAction)` of their `ProjectAccess`, or `require(OrgAction)`
  across the organization. Each action names the role
  and the scope it needs, so a key's scopes and a person's role are held
  to the same table, and `can` on the organization and on each project
  (`GET /orgs/{org}`, `GET /projects`) lists exactly the actions the
  handlers would allow; the web reads it and never decides rights from
  roles. A project the caller does not reach answers 404, so its contents
  stay unknown; aggregates (overview, the incident inbox, reports, status
  pages, the event stream) filter by the reach. What belongs to the
  organization and no project (a status page) reaches everyone but guests,
  who reach only the projects they were given; a status page shows only its components in projects the
  caller reaches. A guest still reads organization-wide settings that
  project work refers to (locations, members, alert channels, the
  organization's routes and windows its projects inherit) and changes
  none: every organization action needs member at least. Every event
  carries the `projectId` it is about, or none for an organization event,
  so the stream drops events of projects the subscriber does not reach
  without a lookup per event; it resolves its reach again on
  `access.updated` and `project.updated`, and ends when the session, key
  or membership behind it goes.
- **Scopes**, for keys and agents. `scopes.rs` maps every route (method
  and path template) to the scope it needs, and the extractor refuses a key
  or agent without it; a route missing from the table needs `admin`, and a test fails the
  build when an organization route has no entry. A key made with a role
  holds the scopes of the most it holds anywhere, its role or a
  membership's, so a guest key admin of one project does an admin's work
  there and nowhere else. The MCP server uses
  the same table to leave tools out of `tools/list`.
- **Custom roles** (`org_roles`, `api/roles.rs`) are an organization's own
  roles, made of the same `OrgAction` and `ProjectAction` values the
  built-in roles are: a base (`viewer` or `guest`) and the actions the role
  adds to it. A row that assigns one (a membership, a group's role, an
  invitation, an API key, a project membership) keeps the base in its
  `role` column and names the role in `custom_role_id`, so code that knows
  nothing of custom roles sees a viewer or a guest and never more. The
  extractor reads the role with the membership or key in the same query
  (`access::Custom`): its organization actions pass `require`, its project
  actions pass `allow` in every project the holder reaches, and a project
  membership holding one adds its project actions in that project alone.
  A holder's scopes are those each held action needs, so a key with a
  custom role is held to the same table. Roles are unioned with every
  other role the principal holds, a group's included, and none is read
  from a cache, so an edit applies to every holder on their next request
  on every replica, and `access.updated` makes the event stream resolve
  its reach again. Owners' actions (`owners.manage`, deleting the
  organization) cannot be put in one, nor single sign-on: whoever sets up
  the identity provider and its SCIM tokens can sign in as and provision
  any address in the organization's domains, which no narrower role could
  bound. Nobody grants, makes or edits a role
  reading as more than their own base, or holding an organization action
  they cannot take or a project action they cannot take everywhere
  (`may_grant`); nobody changes, removes or deletes what someone holds
  that they could not have given (`may_replace`, `may_replace_in`,
  `may_replace_all` for a key's, an invitation's or an agent's person's
  projects too), so delegated access cannot take a stronger holder down. A role in use is
  deleted only with a replacement its holders move to in the same
  transaction; revoked keys and accepted invitations let go of it first.
- **Network allowlist** (`org_networks`, `network.rs`): an organization
  that lists IPv4 or IPv6 ranges admits a person, key, agent or SCIM
  client only from one of them. `org_network_admits(org, ip)` is evaluated
  in the extractor's own query, against the address the rate limiter
  keys on (the peer, or the right-most `X-Forwarded-For` address under
  `FERRICHECK_TRUST_PROXY`); a request the server makes to itself for MCP
  carries the outer request's resolved address (`ResolvedClient`) and
  never reads a forwarded header again. The same check guards the SCIM
  routes, status page previews, the person's shifts across organizations,
  the event stream and every socket to a browser session: open
  connections are checked again on each `access.updated` that may concern
  them (one naming another member or key does not) and every minute
  (`auth::guarded`), by the rule opening them applied (`auth::may_drive`
  for driving a session: its starter or the project's admin), and a check
  that cannot run ends them. A person's recheck is one query. A refusal is
  403 and an audit entry, at most one per address in ten minutes and
  thirty per organization an hour; the rest are counted by the hour
  (`network_refusals_suppressed`) and written as one entry once the hour
  is over, so a scan can neither fill the log nor silence it. From outside
  the list, `GET /me` names the organization in `refusedOrganizations` and
  nothing else. A calendar feed carries an organization with a list only
  if its URL was made from an address the list admits
  (`calendar_tokens.minted_from`), since calendar servers read it from
  anywhere. Runners, tunnel agents, public status pages, share links,
  pings and inbound webhooks authenticate as nobody's session and are not
  held to it. Staff, an explicit audited grant from
  the operator, are held to it as members are. Saving a list that leaves
  out the saver's own address answers 409 until it is confirmed. The
  list's way back in is a recovery code, one per owner who takes one
  (`network_recovery_codes`, its hash, single use), and no list naming a
  network is in force unless a current owner holds one: an owner saving
  the first is issued one in the answer, anyone else is refused until an
  owner has taken one. Every path that ends someone's ownership goes
  through `release_owner`, after `ensure_another_owner` and under the
  organization's row lock (`lock_org`, `FOR NO KEY UPDATE`, taken before
  any membership's on every path), which forgets the leaver's code: the last code
  holder's own departure is refused, while one by someone else (another
  owner, SCIM, the operator) goes through, is audited
  (`network.recovery_code_lost`), emails every remaining owner, and shows
  owners a notice (`networkNeedsRecoveryCode`) until one takes a code.
  Redeemed by its own owner, signed in, from any address (five tries an
  hour, the organization's MFA policy applying), it gives that session
  alone a fifteen-minute pass to the allowlist's own routes and nothing
  else, every owner is emailed, and the answer issues the owner its
  replacement. A stolen code is worth nothing without an owner's session,
  and an owner's stolen session gains only the allowlist, for fifteen
  minutes, in plain view of every owner.
- **MFA policy**: an organization with `require_mfa` refuses a session in
  which no second factor was presented (`sessions.second_factor`: a TOTP
  or recovery code at sign-in, a passkey, or the code that turned TOTP
  on), unless the
  organization's own identity provider signed it in. Another
  organization's provider vouches for nothing here, and having TOTP
  enrolled is not presenting it. An agent is held to the same rule by the
  session that consented to its grant.
- **Isolation between organizations** is enforced in the application:
  every organization route resolves the caller through `OrgAccess` or
  `ProjectAccess` before it reads anything, and every query names the
  organization or project it was given. `tests/isolation_walk.rs` holds
  them to it: it walks every documented route with one organization's
  owner against another's slug, and against the other's ids under its own
  slug, and fails on any answer but 403 or 404 (or a body refused alike
  for an id no one has). Its first run found two routes that answered a
  foreign id with 200 or 204 and nothing in it; both answer 404 now.

  Row-level security beneath it is not worth its cost today. 69 tables
  carry an organization or project, read by 1,441 queries. Every
  request would need its tenant set on its connection inside a
  transaction it does not have now, and the parts that work across
  organizations by design (the claim, the scheduler, the notifier,
  retention, the public status pages, staff and the operator) would run
  as a role that bypasses the policies, which is where most of the
  risk the policies address lives. Each policy also adds a predicate
  the planner must carry into the partial indexes the hot paths rely on.
  The walk catches the failure RLS would, a route that forgot to scope,
  before it ships rather than as a refused query in production. If
  customers run their own SQL against the database, or a second service
  writes to it, the answer changes.

### Share links

A share link (`share_links`, `api/share_links.rs`) opens one run, suite
run, incident or ended session's recording to whoever holds its token,
until it expires (the plan's `max_share_link_days` at most) or is
revoked. The token is kept as its SHA-256 hash. Its page, `/shared/{token}`
in the web app (`shared` is a reserved slug), opens it with
`GET /api/v1/shared?token=`, which counts the open, audits it at most
once an hour and sets an HTTP-only cookie named for the link on `/api`.
`Auth` looks at such cookies before anything else the request carries,
and a link's cookie becomes an `Actor::Share` only on a `GET` of a route
in its kind's list (the routes the signed-in page reads) whose `{id}` is
the link's object; anywhere else it is ignored. The share actor is a
guest of the organization reaching the link's project alone as a viewer,
so every handler answers it as it answers a viewer and redacts the same.

### Sign-in

Password, GitHub and Google sign-ins start a session directly, unless the
account has TOTP (RFC 6238, SHA-1, 30-second steps, one step of drift):
then the sign-in leaves a five-minute challenge row named by an HTTP-only
cookie, and `POST /auth/mfa` with a code or a single-use recovery code
starts the session. The last accepted time step is stored and the user's
row locked while a code is checked, so a code cannot be used twice in its
window, even by two replicas at once. A challenge takes five wrong codes,
and an account ten in an hour through any challenge or session, which a
new challenge does not reset.

Passkeys (`api/passkeys.rs`, through `webauthn_rp`) require user
verification, so one is both factors at once: signing in with one, or
answering a password sign-in's challenge with one, presents a second
factor. Sign-in takes discoverable credentials, so no address is typed, and
starting one keeps nothing on the server: the library's encoded state goes
back in an HTTP-only cookie sealed (`Purpose::PasskeySignIn`) under a key
derived from the operator key with HKDF for that purpose alone, as a
GitHub or Google sign-in's state is (`Purpose::OauthState`), so nothing an
anonymous caller asks for spends the operator key's own nonces, which
stay for secrets at rest; it carries the relying party and its expiry, so it cannot be altered, moved to another site or kept past
five minutes. An
organization requiring single sign-on refuses a passkey for its domains
as it refuses a password. The user handle is the account's id.
Registering one needs the password (or, without one, a sign-in in the last
fifteen minutes). Each use stores the signature counter and flags back, so
a cloned authenticator's stale counter is refused. A ceremony is spent in
a statement of its own before its answer is checked (for a sign-in with
a passkey this site holds, its challenge recorded in
`passkey_sign_ins_spent` until ten minutes past its expiry, since the
replica judging expiry and the database pruning have clocks of their
own), so neither a replay nor a second try at a wrong answer passes.
Since starting a sign-in writes nothing, and an unknown passkey spends
nothing, nothing anyone else does touches a sign-in.
Removing a factor, TOTP or passkey, takes a current code, a recovery code
or a passkey verifying the person (`mfa::prove`), with the user's row
locked before the factors left are counted, so two removals cannot each
count the other's. Removing the last is refused while an organization the
person belongs to requires two-factor, and otherwise marks every session
as having presented none.

Single sign-on is per organization, OpenID Connect through the
`openidconnect` crate (`oidc.rs`): discovery, authorization code with PKCE
S256, `state` and `nonce`, ID token verification against the provider's key
set (asymmetric algorithms only), the access token hash when present. Every
request to the provider goes through the egress client, since the issuer is
a URL an admin typed. A sign-in in flight is a row in `sso_logins`, single
use, ten minutes, bound to the browser that started it by the hash of a
value only its cookie holds; the nonce and PKCE verifier never leave the
server. An organization proves an email domain with a DNS TXT record, and
its provider is trusted only for addresses in its proven domains, so it
cannot sign in as an account it does not own the address of. A first
sign-in links an existing account with the address or, with just-in-time
provisioning, creates one and a membership in the default role. An
existing account whose address was never verified may have been made by
anyone, so linking it to SSO, GitHub, Google or SCIM claims it first
(`claim_unproven`): its password, TOTP, recovery codes, sessions, keys and
agents go, it is marked verified, and `auth.unproven_account_claimed` is
audited. A verified account links as it is. Group
mappings (`group_roles`) turn the provider's groups claim, and SCIM groups,
into an organization role at each sign-in or provisioning update: the
highest any group grants, else guest when one of the person's groups holds
a project membership, else the default role. A group's role in a project
is a membership naming the group, which applies on every request to
whoever the provider last said is in it. "Require SSO" refuses
password and social sign-in for addresses in the domains, except for the
organization's owners, who keep a way back in.

An organization's provider can instead be SAML 2.0 (`saml.rs`, through
the pure-Rust `saml-rs`, with the HTTP-Redirect binding out and HTTP-POST
back). Each organization is a service provider of its own: its entity ID
is its metadata's URL (`/api/v1/auth/saml/{org}/metadata`) and its ACS is
`/api/v1/auth/saml/{org}/acs`, so no provider can answer for another
organization. Its RSA key (`saml_sp_keys`, sealed with the organization's
data key) is made the first time either is asked for and signs every
AuthnRequest. The identity provider's metadata is read from its URL
through the egress client, or uploaded, and kept; only the signing
certificates in it are trusted, never one a response carries. An
assertion must be signed itself, pass the library's wrapping checks, name
the organization's entity ID as its audience and its ACS as recipient,
answer the AuthnRequest this sign-in stored in `sso_logins`, and sit in its
time bounds with five minutes of skew; IdP-initiated sign-in is refused. The
provider's POST is cross-site, so the browser's SameSite cookie does not
ride on it: the ACS only stores the response against the sign-in its
RelayState names and redirects to `/api/v1/auth/sso/saml/finish` with a
single-use code, where the cookie does arrive and the response is verified.
Message and assertion IDs go into `saml_replay` until they expire, so none
is accepted twice by any replica. The address is the NameID unless an
attribute is named, and groups come from the attribute the groups claim
names; from there a SAML sign-in is the same as an OpenID Connect one.

An invitation is a row holding the SHA-256 hash of a token that only its
email carries, good for seven days, and only the account with that address
accepts it, or signs up through it. Revoking deletes the row. The invite
page reads `GET /api/v1/invitations/lookup?token=` without signing in: the
organization's name, the inviter's name, the role, the expiry and whether
it is pending, expired or accepted, which is all the token itself proves.
A token for no invitation, a revoked one, or one of a deleted organization
is the same 404. An invitation can carry project memberships
(`invitation_projects`), which the invitee holds from the moment they
accept. The token rides in the query, which the request log
leaves out, and lookups count against the caller's address with the
sign-in attempts.

SCIM 2.0 (`/scim/v2`, `api/scim.rs`) is authenticated by an organization's
SCIM token. Users are memberships: `active: false` suspends one, deletion
removes it. Either, like leaving or being removed, revokes the keys the
person made and the agents they connected in the organization
(`orgs::cut_off`) and announces `access.updated`, which ends their event
stream there; their sessions stay, refused in that organization by every
route, since a session is not of one organization. Only addresses in the
organization's verified domains are provisioned or changed, and a token
changes an owner only while whoever made it is an owner, since an owner's
address decides who can reset the account.

Secrets are encrypted with AES-256-GCM in two layers (`crypto.rs`). Each
organization has a data key of its own (`org_keys`), wrapped by the
operator key `FERRICHECK_SECRET_KEY`; it seals the organization's secret
variables and their versions, browser files, alert channel settings, OTLP
headers, its SSO client secret, its SAML service provider key and a test's
own values. What belongs to no
organization (TOTP secrets, short-lived tokens) is sealed by the operator
key directly. Every sealed value starts with its format and key id, and is
authenticated with its purpose (and organization), so a value copied into
another column or organization does not open. Rotating the operator key
means adding it to `FERRICHECK_SECRET_KEYS_PREVIOUS` everywhere, then
making it the active key: the rotation loop (`engine/encryption.rs`, every
15 seconds, `FOR UPDATE SKIP LOCKED`) rewraps data keys and re-seals TOTP
secrets under it, and `/readyz` fails on a replica that cannot unwrap a data
key in use. Rotating an organization's key (`POST .../encryption/rotate`)
retires its key and starts another; the loop moves values to the new one
and deletes the retired key a day after `org_key_uses` reaches zero.
Replicas ask which key is current every minute. Values sealed before data
keys existed were re-sealed once by the `data_keys` data migration.
Secrets are decrypted only into the job a runner has claimed.

Automation gets two guards. The first is `Idempotency-Key` on the `POST`
routes that start work or create something. One route layer claims the key
in `idempotency_keys`, scoped to the organization and the API key or user.
It runs the request on its own task, so a client hanging up cannot strand
it, and keeps a successful answer for 24 hours to replay. The maintenance
loop sweeps expired keys.

The second holds destructive or wide changes made with an API key or by an
agent: a deploy that deletes, a bulk delete, a pause of more than ten
checks. The first request answers `428` with its plan and a token sealed
under the secret key. The token names the organization, the API key or
agent grant, the request and the plan, and only the same request carrying
it goes ahead, on any replica.

### CI federation

A CI job can authenticate without a stored secret by exchanging its
provider's OIDC id token (`federation.rs`, `api/trust_policies.rs`).
`POST /api/v1/auth/oidc/token` takes the organization and the token, reads
its issuer unverified to find the trust policies of that organization that
name the issuer, requires one of their audiences in `aud`, then verifies the
token with the same `openidconnect` verifier single sign-on uses: RS, PS,
ES or EdDSA only (`alg: none` and HMAC are refused before anything else),
the issuer exact, expiry and issue time with a minute of skew, and `nbf`.
The issuer's discovery document must name it exactly; its key set is
fetched through the egress client, cached per process for an hour and
fetched again on an unknown key id, at most every 30 seconds per issuer.
Exactly one policy's conditions must hold for the claims (several matching
is refused until the request names one); a refusal says which condition
failed.

The token is an `api_keys` row with the policy's id and the claims
(`oidc_claims`), the policy's scopes and its project, valid an hour, and
the exchange is audited (`oidc.exchanged`, method `oidc`). On every request
`auth.rs` reads the key with its policy: a policy gone, switched off, or
whose conditions the claims no longer meet refuses the token, and the
scopes, project and releasable environments are the policy's as it stands
then. `OrgAccess::release_environment` refuses such a token any
environment its policy does not name, at the paths that tie work to an
environment: suite runs, tests of unsaved definitions, saving, patching
and deploying checks. A suite run records the policy and claims, and the
claim of each of its units checks them against the policy again before its
secrets are resolved; a unit refused there is given up with the reason.
Deleting a policy revokes its tokens; maintenance deletes exchanged keys 30
days after they expire. Exchanged tokens do not appear among API keys.

### OAuth for agents and the CLI

ferricheck is the OAuth 2.1 authorization server for its own MCP endpoint,
following the MCP authorization specification, and for its API, which
the CLI signs in to (`api/authorize.rs`, `api/agents.rs`,
`oauth_client.rs`). `/mcp` answers a request without a
live token with `401` and a `WWW-Authenticate` challenge naming its
protected resource metadata (RFC 9728), which names the server's own
authorization server metadata (RFC 8414); the issuer is the public URL.

- **Clients.** A `client_id` that is an HTTPS URL names a Client ID
  Metadata Document, the mechanism the 2025-11-25 and 2026-07-28 revisions
  recommend: it is fetched through the egress client (no private
  addresses, no redirects, 5 KiB, five seconds), checked to name itself and
  carry no secret, and cached in `oauth_clients` for its `Cache-Control`
  lifetime, at most a day, so every replica shares the copy. Clients built
  for 2025-06-18 register instead (RFC 7591, deprecated in 2026-07-28 but
  still what many clients send); registered clients may be public or hold
  a secret, stored hashed, and unapproved registrations are swept after a
  day. The CLI is a first-party public client, `ferricheck-cli`, seeded
  by a migration with loopback redirects on any port (RFC 8252) and the
  device grant; the consent screen names the server itself as vouching
  for it.
- **Resources.** Every grant is for one resource (RFC 8707,
  `resource.rs`): an MCP endpoint, `{public}/mcp` (what a request naming
  none gets, as clients built before RFC 8707 send), one organization's
  `{public}/mcp/{org}` or one project's `{public}/mcp/{org}/{project}`, or
  the API (`{public}/api`). Each has its protected resource metadata (RFC
  9728, `/.well-known/oauth-protected-resource/mcp...` and `/api`), and
  each MCP endpoint's challenge names its own, so a client connected to
  `/mcp/acme` signs in for that resource. Giving each organization its own
  URL is also what lets an MCP client that keys its servers by URL hold one
  connection per organization. An MCP token is accepted only on requests
  the endpoint it was issued for forwards in-process (`McpEndpoint`) and
  the session endpoints its tools hand the agent; an API
  token on the API directly, and `/mcp` answers it with a 401 challenge as
  it would any token not issued for it. A token request naming another
  resource than its grant's is `invalid_target`, so neither kind can be
  renewed into the other. The two never share a grant, so a token copied
  out of an MCP client's store cannot drive the API, and the CLI's cannot
  be handed to an MCP client.
- **Authorization.** The authorization endpoint validates the client, the
  exact redirect URI (any port for a loopback address), PKCE `S256` and the
  `resource`, parks the request in `oauth_requests` for ten minutes with
  the `device_name` a native client gives its machine, and sends the
  browser to the web app's consent screen. An
  unverifiable client or redirect is explained there; everything else goes
  back to the client as an OAuth error with `iss` (RFC 9207). Approving
  holds the session to the organization's two-factor and single sign-on
  policies and the scopes to what the person's role allows, then writes
  the grant (`oauth_grants`, a connected agent), the organizations the
  person ticked (`oauth_grant_orgs`, each with the scopes asked for cut
  down to what their role there and its agent policy allow), a one-minute
  single-use code, and in each organization the audit entry and an
  `agent.updated` event, in one transaction. Scopes no ticked organization
  lets the person grant are refused, as is an organization left holding
  none. A request for `/mcp/{org}` is answered for that organization
  alone, and `/mcp/{org}/{project}` for that project, which the person must
  reach.
- **Device authorization** (RFC 8628). `POST /api/v1/oauth/device`, for a
  client whose metadata allows the grant, parks a request under the
  SHA-256 of a device code and an eight-letter user code from RFC 8628's
  base-20 alphabet (`BCDF-GHJK`), for ten minutes. The person types the
  code at `/device` (or follows the link carrying it); a lookup is limited
  to ten a minute per person, and the consent screen shows the code to
  check against the terminal before anything is allowed (section 5.4).
  Approving attaches the grant to the request; the client's next poll of
  the token endpoint redeems it once, earlier polls answer
  `authorization_pending`, one sooner than its interval `slow_down` (and
  five seconds more from then on), a denial `access_denied` and an expired
  request `expired_token`.
- **Tokens.** Codes, access tokens (an hour) and refresh tokens (30 days)
  are stored as SHA-256 hashes, rows locked while redeemed so two replicas
  cannot both spend one. Refresh tokens rotate; a code or refresh token
  presented a second time revokes the whole grant. Revocation follows
  RFC 7009, a refresh token taking its grant with it.
- **Access.** An access token is accepted only where its resource is, as
  above; a forwarded request is marked by an extension, never a header.
  It resolves to `Actor::Agent`, the person and the grant; `OrgAccess`
  resolves what it holds in the organization a route names
  (`auth::agent_standings`): the token's scopes intersected with what the
  grant holds there and with what the person's role, project access and
  the organization's agent policy allow at that moment, held to its
  two-factor policy, so demotion narrows it there alone. A grant to one
  project acts as a guest given that project. An organization the grant
  does not name is not found. Leaving an organization takes it off the
  grant with the membership, and a trigger revokes a grant left in none,
  whatever took its last (it locks the grant first, so two at once cannot
  miss each other); an admin's Disconnect takes their organization off, a
  person's own the whole grant. Each organization holds the agent to its
  plan's per-key and per-organization budgets, charged once per request:
  `OrgAccess` is resolved once and kept on the request. A request an MCP
  endpoint below `/mcp` forwards is held to its path whatever the
  credential: another organization is not found, and under
  `/mcp/{org}/{project}` an API key too acts as a guest given that project
  alone. A browser session's connect URL minted through a grant holds only
  while the grant's standing there would allow it. The audit log records the person, method `mcp`, and the
  client's registered name rather than the name it reports.
- **Agent policy.** An organization's admins decide whether agents may
  connect at all, the most scope one may hold, and which clients may
  connect, by a metadata document's host or a client id
  (`agent_policy.rs`, columns on `organizations`). It is read with the
  grant's standing in each organization and applied like the role: off or
  a client off the list refuses the agent there, and the cap is
  intersected with the granted scopes and the role. Where every
  organization of a grant refuses it, the MCP endpoint answers 403 with
  the reasons, since signing in again cannot help, and the token endpoint
  refuses codes and refreshes; consent offers no more than the cap
  and explains a refusal, and an agent's event stream ends with it. Grants
  are kept, so undoing a change reopens them. Every change is audited
  (`agent.policy_updated`) and announced as `agent.updated`.
- **Scopes offered.** The challenge `/mcp` answers with and its resource
  metadata name every scope a tool needs (`mcp::offered_scopes`, read from
  the route table, with a test that fails when a tool's scope is left
  out), and a client asking for nothing is offered the same. The consent
  screen ticks what was asked within the person's role and the policy. A
  tool refused for a scope answers `insufficient_scope` naming it, and a
  policy refusal is `denied`, apart from `forbidden` for a role.
- **The CLI's login** (`crates/ferricheck/src/login.rs`). `ferricheck
  login` discovers the API resource and its authorization server from the
  well-known metadata, then either listens on `127.0.0.1` at a port the
  system picks and opens the browser (PKCE, `state`, the answer's `iss`
  checked), or, over SSH or with no display, uses the device grant. It
  stores the tokens per server and organization in
  `credentials.json` in the user's config directory (`$XDG_CONFIG_HOME` or
  `~/.config/ferricheck`, `%APPDATA%` on Windows, `FERRICHECK_CONFIG_DIR`
  above both), created 0600 in a 0700 directory and replaced through a
  temporary file. Commands take, first found, `--api-key`,
  `FERRICHECK_API_KEY`, a CI job's exchanged id token, then the login,
  which also names the server and organization. An access token due within
  a minute is renewed under a lock on `credentials.lock`, reading the file
  again inside it, so two commands never both spend one refresh token,
  which would revoke the grant. `ferricheck logout` revokes the refresh
  token, ending the grant, and forgets the login.
- **Who sees grants.** A person lists and disconnects their own, in every
  organization, at `/api/v1/me/agents`; `/orgs/{org}/agents` is every
  member's, for admins (`agents.manage`), who may disconnect any.

## Checks

- `http`: request plus assertions on status, latency, headers, body and JSON
  paths; TLS certificate expiry.
- `multistep`: HTTP requests in order. Values taken from one response
  (a JSON path, a header) fill `{{NAME}}` in later requests and are redacted
  like secrets; the run stops at the first step that fails.
- `tcp`: a connection, optionally a payload written to it, and assertions
  on connect time and the response, read until the server closes the
  connection or goes quiet.
- `dns`: one record type, from the runner's resolver or a named server,
  judged on the answers.
- `ssl`: the certificate a server presents, read whatever its state and then
  verified for the name, so an expired one fails with its details shown.
- `browser`: a ferridriver test file, run by the runner on Chromium, Firefox
  or WebKit, or on several of them in one run as ferridriver projects, in
  the browser context the check sets (device, viewport, locale, time zone,
  colour scheme, reduced motion, geolocation, permissions, user agent,
  offline, base URL, headers, HTTP credentials, a proxy, a project's storage
  state and HAR archive, and on Chromium a throttled network and CPU). The
  API refuses an option ferridriver cannot apply on a chosen browser. The
  trace is always recorded and read into steps, a verdict and a network
  log; the trace itself, video, each test's last screenshot and a HAR
  archive of its traffic are kept per the check's capture policy, with an
  outage cap and an hourly passing baseline decided by the control plane
  when it hands out the job. Every test of the script is recorded as a
  suite's tests are (below, "Tests of browser checks"). See
  `design/run-detail.md` and `capabilities.md`.
- `performance`: one page load under a Chromium trace, judged on Web Vitals
  budgets.
- `accessibility`: one page load in Chromium (optionally emulating a
  device), audited in the page by axe-core for the WCAG tags the check
  names, and optionally by Lighthouse's SEO and best-practices audits
  (`page.checkAccessibility()` and `page.checkPageQuality()` in a
  `ferridriver run` script). The check fails past its most violated rules
  per impact or under its page-quality minimums; ignored rules are reported
  and never judged. The run keeps each rule with a bounded list of failing
  elements (selector, HTML, axe's explanation), and the run page marks
  rules and elements that are new since the last pass. The page's
  Playwright trace is kept per the capture policy, a screenshot otherwise
  on failure. A runner without axe-core installed reports a platform error.
- `audit`: unified Lighthouse and security-header audit (`ferridriver audit`
  in Chromium) across Performance, Accessibility, Best Practices, SEO, and
  security headers (`Content-Security-Policy`, `Strict-Transport-Security`,
  `Cross-Origin-Opener-Policy`, `X-Frame-Options`, `Trusted-Types`). Captures
  a bounded `AuditSummary` plus `audit-report.json` and judges against
  `AuditBudgets`.
- `heap`: V8 heap memory-leak regression check in Chromium. Runs an optional
  setup script, captures a baseline heap snapshot after GC, repeats an
  interaction loop `iterations` times, captures a final heap snapshot after
  GC, and judges detached DOM count, duplicate strings, growing classes, and
  retaining paths against `HeapBudgets`.
- `mcp`: Streamable-HTTP MCP server synthetic check. Optionally verifies
  RFC 9728 OAuth protected-resource discovery, performs the JSON-RPC
  `initialize` → `notifications/initialized` → `tools/list` handshake,
  computes a canonical SHA-256 fingerprint of the tool catalog to detect
  schema drift, and executes optional `tools/call` assertions.
- `llm`: streaming LLM / AI endpoint synthetic check against OpenAI Chat,
  Anthropic Messages, or custom JSON/SSE endpoints. Measures time to first
  token (TTFT), detects mid-stream stalls, computes tokens/sec, validates
  optional JSON Schema contracts, and enforces substring rules.
- `webmcp`: Chromium WebMCP site contract check (`--enable-features=WebMCP`).
  Enumerates tools advertised via `page.webmcp.tools`, verifies expected
  tools, `readOnly`/`consequential` annotations, and canonical input-schema
  SHA-256 digests, and optionally invokes read-only tool call assertions.
- `heartbeat`: the monitored job pings `/ping/{token}`; a missed deadline is a
  failed run produced by the control plane, no runner involved.

A check runs from each of its locations every interval, or from one location
in turn (round robin). A failure with retries left is retried after its
backoff; with `retryElsewhere` the retry runs from another of the check's
locations with a runner online, and its result counts for the location
whose attempt failed (`jobs.judged_location_id`), so one location's own
network trouble never fails the check. `failureThreshold` consecutive
failures at `locationQuorum` locations open an incident;
`recoveryThreshold` consecutive passes at every failing location resolve
it. Maintenance windows and mutes suppress notifications, not runs. An
incident takes its check's severity; one opened by hand may name no check
and is resolved only by hand.

An `error` run carries a cause. A `check` error (a script that does not
compile or defines no tests) counts like a failure. A `platform` error (a
runner that stopped responding, a job that could not be prepared,
ferridriver unable to start) says nothing about the target: it is kept and
shown as not judged, retried at once from another location when one is up,
and never advances a streak, opens or holds an incident, or reaches the
uptime rollups.

A run that passes where something failed earlier in its retry chain is
`flaky`: the check passes, but only because it was given a second chance.
For a browser check that means a test that failed in an earlier attempt and
passed in this one, by the definition suites use and across the platform's
redeliveries; for every kind it also means the attempt this one retries
failed as a whole. The hourly rollup
counts flaky runs, so a check and the whole org report a flake rate, and a
check above 5% over a week is marked flaky in the list. A mute can carry a
reason and records who set it, so a check quarantined for flakiness has an
owner on its page until the mute ends.

Every save records the definition in `check_versions`, so an edit can be
compared and restored. A test of an unsaved definition is a `trial` job: its
report and artifacts live on the job, it keeps its trace whatever the
capture policy, and it is called off with a reason if no runner takes it
within two minutes.

## Executing work

Every kind of work (a scheduled or manual run, a test of an unsaved
definition, a browser session, the agent's browser among them) is a row in `jobs`, and a
runner is a worker in the pool its location stands for.

- **Capabilities.** On every claim and heartbeat a runner sends what it can
  do: the job kinds it runs, the browsers that launched when asked (each is
  launched once at startup and hourly, and one that would not launch is
  asked again after 5 seconds, twice as long each time it fails again, so
  a launch that failed on a busy machine is retried within the 30 second
  grace below), its ferridriver build, OS and architecture, free and total
  slots per resource (CPU slots for every job, browser slots for browser
  work), the labels its operator gave it
  (`--labels gpu,region:eu`) and its isolation: `process`, or `sandbox`
  when it runs each browser job in a container of its own (below).
  `runners.capabilities` keeps the latest.
- **Requirements and priority.** A `BEFORE INSERT` trigger fills each job's
  `resource`, `browser`, `browsers` and `priority` from the work, so every
  path that queues one gets them: browser checks need the browser they name
  (a check on several needs every one of them, in `browsers`, and runs them
  in turn in one browser slot),
  performance, accessibility and sessions need Chromium; `labels`
  are a check's `runner_labels` (none by default; a suite unit and a test
  of an unsaved definition set their own), and `isolation` is the pool's own for work that runs
  customer code (below) and `process` for the rest. Scheduled runs and their
  retries are priority 30, work a person waits on 20, runs triggered through
  the API 10. A test pins the trigger to `CheckKind::uses_browser`.
- **Matching.** The claim hands a runner only jobs `job_fits` its
  capabilities (kind, browser, labels it carries all of, isolation) and no
  more browser jobs than it has free browser slots, so a browser job never
  waits on a runner holding a lease. Due work no runner at its location has
  ever said it can run is settled 30 seconds after it fell due, and 30
  seconds after any runner there last changed what it says it can do
  (`runners.capabilities_changed_at`, set when anything but its free slots
  changes), with what it needs: a run as a platform error, anything else
  called off. A runner starting again, or whose browser failed to launch
  once, is not taken at its first word. Settling at
  enqueue instead would mean nine queueing paths, one of them a bulk
  `INSERT ... SELECT`, each reading every runner's advertisement, and would
  fail work while a runner restarts.
- **Deadline.** A scheduled run must start within one interval of being
  queued. One that cannot is never offered, a late acknowledgement is
  refused with `410`, and the reaper records it as not run: a platform
  error, so unjudged, and not retried, since a retry would start later
  still. It does not hold up the next scheduled run. Late runs are recorded
  in bulk (`record_late`), 2,000 a transaction taken `FOR UPDATE SKIP
  LOCKED` so replicas split them, with their runs, unjudged rollups, spans
  and events written by set, until none is left; a job whose check is
  locked is left for the next pass rather than waited for.
- **Offer, acknowledge, lease.** A claim marks jobs `offered` with a 15
  second expiry and returns each with a job token. The runner reserves the
  slots, then acknowledges with `POST /runner/v1/jobs/{job}/ack`, which turns
  the offer into a 90 second lease and answers with the job itself, secrets
  included; an offer the runner has no room for is released at once, and
  one nobody acknowledges goes back to the queue within two seconds of
  expiring. That is longer than a 10 second monitor's interval, so a
  runner never drops a claim's answer: when a freed browser slot makes it
  ask again while a claim is out, it still reads the old answer and takes
  its offers.
- **Heartbeats and cancellation.** `POST /runner/v1/heartbeat` renews the
  leases of the jobs the runner lists and long-polls for up to 20 seconds.
  A trigger on `jobs` notifies `fc_cancel` whenever a held job is
  cancelled, requeued or deleted (a cascade from its check, project or
  location included); the replica holding the runner's heartbeat answers at
  once with the job, and the runner sends its ferridriver child's process
  group SIGTERM and SIGKILL five seconds later: each ferridriver the runner
  starts outside a sandbox leads a group of its own, which the browsers it
  launches join (`groups.rs`). The groups are written down under the
  user's runtime directory, not the work directory, and a runner starting
  ends those a runner no longer running left, whatever work directory
  either had. A job the runner lists whose lease is gone is
  in the answer too, which is the pull fallback.
- **Attempts and deliveries.** `attempt` counts the check's own retries;
  `delivery` counts how often the platform handed the work to a runner that
  started it. A lost lease requeues the same attempt, and a platform error is
  retried elsewhere as the same attempt with its delivery count carried, so
  neither spends a retry or changes what an `on_retry` capture keeps. Work
  is delivered at most three times.
- **Job tokens.** A job's token is minted with its offer and stored hashed;
  it can acknowledge, release, upload, post progress, report and drive the
  session socket for that job alone, while it is offered or leased. The
  runner's own token claims and sends heartbeats: an `fcs_` session token
  it registered for, or the `fcr_` token of the embedded runner or of a
  runner added by hand before location keys (the API no longer adds one).
- **Registration.** A process started with a location key (`fcl_`) calls
  `POST /runner/v1/register` with the `instance` id it keeps in its work
  directory; the same instance at the same location is the same runner, a
  new one is a new runner named after its host. The answer is a session
  token, stored hashed beside the one before it, that expires 10 minutes
  after it was issued unless a heartbeat in its second half answers with
  the next; the previous one keeps working until it expires, so a claim
  sent while a heartbeat renews is not refused. An expired token is
  answered `401`, and the runner registers again. The key's labels are
  merged into the runner's own in the claim's advertisement, so job
  matching sees them. Revoking a key takes a lock registration shares, so
  a registration in flight finishes first and its runner is removed with
  the rest. With `FERRICHECK_MIN_RUNNER_VERSION` set, register and claim
  answer an older runner `426` with the minimum and how to upgrade; it
  finishes what it holds and exits rather than retrying (heartbeats still
  renew its leases meanwhile).
- **Control.** Claim and heartbeat answers say whether the runner is
  paused (it stops claiming until a heartbeat says otherwise) or draining
  (it stops claiming, finishes its jobs, says goodbye and exits 0).
  Pausing, resuming, draining or removing a runner notifies `fc_cancel`
  with a nil job, so its heartbeat in flight answers at once. A removed
  runner, the runners of a key revoked with `disconnect`, and a deleted
  location's are answered `410 Gone` with the reason, and the process stops
  its jobs and exits rather than retrying. `POST /runner/v1/goodbye` on a
  graceful stop closes its connection at once, so its silence reads as
  Disconnected rather than Lost.
- **Artifacts.** The runner uploads a job's files four at a time, each
  streamed from disk. `POST /runner/v1/jobs/{job}/artifacts` answers with a
  presigned `PUT` when the store is S3, or none, and then the file streams
  through `PUT .../artifacts/{name}`, which writes it to the store as it
  arrives, outside the API's 60 second timeout. Anything declared over
  512 MiB is refused with a reason, and a video over its organization's
  plan (`maxVideoMb`) likewise. The report keeps only artifacts the
  store holds, at the size it holds: S3 will not sign the size into a
  presigned URL, so an object over the limit is deleted then, and one that
  never arrived is named in the run's capture note.
- **Finished jobs.** A job stays in `jobs` once it is done or cancelled,
  for two days (seven while it is unmetered), and is then deleted a batch
  at a time; its run keeps the history. Neither partitioning `jobs` by
  state nor a history table beside it pays for itself: every index the
  claim, the heartbeat, the reaper and the queue gauges read is partial on
  the live states (`queued`, `offered`, `leased`), so finished rows never
  enter them, and a claim with 100,000 jobs waiting takes 35 ms beside
  3 million finished jobs and 33 ms beside none. Moving a row between
  tables or partitions on every finish would add a delete and an insert
  to the hottest write there is.
- **Queue depth.** `GET /api/v1/orgs/{org}/locations/{id}/queue` and the
  `ferricheck_queue_depth` gauge count due jobs per location and
  requirement, read from the database at each scrape.
- **Autoscaling signals.** `GET /api/v1/orgs/{org}/locations/{id}/signals`
  (`api/signals.rs`) groups a pool's queued, offered and running jobs by
  requirement through the `jobs_active` partial index, then matches each
  group, not each job, against the workers that called in within two
  minutes: how many can run it, their free slots of its resource, and the
  queued work none can. `desiredWorkers` divides the work more workers
  could take by the pool's usual slots per worker, never below the warm
  floor its `minimum_schedule` asks for now (`pool_desired_minimum`, read in
  the schedule's time zone). `/metrics` renders the same for every pool as
  `ferricheck_pool_*` text at each scrape, at most 16 requirement series a
  pool. A private pool's signal is its organization's; a public pool's is
  staff's. With 3 million finished and 22,000 active jobs the signal reads
  in about 20 ms for every pool and under a millisecond for one.

A suite unit (below) is a job of kind `suite` like any other: offered,
acknowledged, leased and heartbeated the same way, at CI priority, needing
the browser its run names and the labels it asks for.

The protocol is versioned (3 adds registration, session tokens, pause and
drain in answers, and goodbye; 4 carries tunnels; 5 serves every session on
`browser serve` with its replay, drops the `explore` job, and runs plain
scripts). The control plane serves runners of the current protocol only:
a register, claim or heartbeat from an older one is answered `426` with a
message naming the protocol it speaks and the one it needs, before its
body is read, and the runner stops rather than retrying. So one verdict
means one thing whichever runner gave it, and the job routes take only a
job's own token.

### Metering

Usage accrues from each job's lifecycle (`engine/metering.rs`). A trigger
stamps `jobs.finished_at` when a job becomes done or cancelled, whichever
path settles it, and the paths that settle a job as the platform's failure
(a lost lease given up on, a platform error, a session whose runner went,
a unit sent out again) mark it `platform_error`. The meter, every 30
seconds in every replica, claims finished jobs not yet metered with
`FOR UPDATE SKIP LOCKED` and in one statement adds their counts and worker
time, from `leased_at` to `finished_at` split across the hours it spans,
to `usage_hourly` (organization, hour, pool, kind, browser), and marks them
`metered_at`. It writes the rows in key order, so two replicas whose
batches share hours wait for each other in one order and never
deadlock. A lapsed lease clears `leased_at`, so only the delivery that
ran the job is timed; a platform failure counts as a platform job with no
time. Maintenance keeps unmetered jobs past the usual two days.

An hour is closed five minutes after it ends, by whichever replica claims
its `usage_hours` row: it writes each pool's peak concurrency and
time-weighted slot time (`usage_pool_hourly`, from the jobs that held a
slot in it, finished or running) and the organization's peak of open
sessions, runs and test results (`usage_org_hourly`), replacing what an
earlier close wrote. `GET /api/v1/orgs/{org}/usage/metered` sums them over
whole days for the usage page: worker time on public pools, concurrency
on the organization's own, sessions against the plan's `max_sessions`.
Usage is kept 400 days and outlives the pool it ran on. Runs a day and the
admin page's counts read `usage_hourly` too; recording a run writes no
counter of its own.

### Plans and billing (`src/cloud/` and `FERRICHECK_EDITION`)

Commercial SaaS plan limits, quotas, and Stripe billing live in a dedicated
`crates/ferricheck-server/src/cloud/` module (`plans.rs`, `api.rs`, `billing/`)
gated behind one explicit runtime switch: **`FERRICHECK_EDITION=self-hosted|cloud`**
(default: `self-hosted`). Under `self-hosted`, every feature is unlocked with
zero paywalls (`FSL-1.1-ALv2`), billing routes and background reporting loops
are disabled, and startup refuses to boot if `STRIPE_*` variables are set.
Only under `FERRICHECK_EDITION=cloud` are commercial plans enforced and billing
routes mounted.

The plan catalogue is `cloud/plans.rs`: Free, Pro, Team and Enterprise, each with
its limits, in code. Commercial billing state is normalized into the
`organization_billing` table (separate from `organizations`, introduced in the
6 squashed Postgres 18 baseline migrations `0001_identity_and_tenancy.sql` …
`0006_observability_audit_and_billing.sql`). An organization's plan is a
generated column on `organization_billing`: the plan
an operator assigned (`assigned_plan`), else the one its Stripe
subscription pays for (`billing_plan`), else Free, so no path can write a
plan neither stands behind. What Pro and Team cost is not in code:
`cloud::billing::catalogue` reads each plan's two Stripe prices, a flat base and a
metered price whose first graduated tier is the included browser minutes
and whose second is a minute's price, and the meter behind them, every ten
minutes. `GET /api/v1/public/plans` serves the catalogue to the marketing site,
the billing page and anyone else, so a price is written in Stripe
only. Under `FERRICHECK_EDITION=cloud`, a server without the Stripe key, the
webhook secret and a plan's prices runs with assigned plans only and disables
Stripe metering.

**The subscription decides the plan** (`billing::subscription`). Checkout
makes it, with a trial for an organization's first. Every webhook about a
subscription, its checkout or an invoice is verified by signature and then
only names a subscription: the server reads it from Stripe (one pinned API
version) and stores its status, plan (by base price), period, trial end and
cancellation, so late, repeated and reordered events end at the same
state, and an event about a subscription another replaced changes nothing.
`trialing`, `active` and `past_due` hold the plan; anything else is Free.
Changing plan, cancelling at the period's end, resuming and ending a trial
are calls to Stripe whose answer is stored the same way. Each is audited.

**The billable meter is browser time on public pools**, in seconds, read
from `usage_hourly` (`public` and a browser): no second counter. Closing an
hour hands billing every such second no close handed over before
(`usage_hourly.reported_ms` marks how far each row got, so time a long job
adds to an hour already closed goes out with the next), as one
`billing_usage_reports` row per organization and hour, and only for hours
wholly inside a subscription and after its trial
(`billing_billable_from`): nothing accrued before one, during a trial
however it ended, on Free, on an assigned plan or on a private pool is
ever reported. A trial's meter reads the rollup instead. For a subscribed
organization the meter the billing page shows is those rows for the period
plus what waits for its hour to close, which is what the invoice will
carry; an hour belongs to the period it ends in.

**Reporting** (`billing::report`) is a loop in every replica. It claims one
due row with `FOR UPDATE SKIP LOCKED` and an advisory lock on its
organization, since Stripe allows one meter-event call at a time for a
customer, and sends a meter event whose identifier is the organization and
the hour and whose timestamp is the hour's last second. Only a 2xx answer is a delivery. Stripe
holds identifiers unique for at least a day, so an event sent again after
its answer was lost does not count twice, but what it answers to one is
not documented and nothing depends on it: before a row is sent a second
time, Stripe's summary of that customer's hour is read, and a row whose
minutes are already there is delivered without another send. Stripe also
keeps what it answered for an idempotency key, a 500 included, so a retry
answered from that record moves to a new key. Failures back off from 30 seconds to an
hour and never drop a row; a row Stripe refuses outright stays, marked,
with its message. Stripe publishes limits but no header for what is left
of them, only `429` with `Stripe-Rate-Limited-Reason` and sometimes
`Retry-After`, so the pace is one row (`billing_pacing`) every replica
takes its turn from: a 429 halves the rate for all of them and holds the
next send until Stripe said, and successes win it back slowly. Reports
waiting 30 minutes, or refused, are a platform condition and two gauges.
Deleting an organization ends its subscription in the deleting
transaction: its time up to the last full hour becomes a report, the
subscription a row in `billing_cancellations`, and the same loop cancels
it in Stripe with a final invoice once that report has gone, retrying
until Stripe has done it; both outlive the organization's rows.

**The agent's meter** is model cost past a plan's agent credit, in
millionths of a dollar, from `ai_calls.overage_micros`, which a call
records only when the organization's subscription carries the agent's
price (`billing_agent_metered`) and is past its trial; every other plan
stops at the credit instead. Closing an hour hands billing those calls not
handed over before (`overage_reported`), as a `billing_usage_reports` row
on the `agent` meter, sent by the same loop to the agent's own Stripe
meter as cents to four places, with its own identifier. The spend limit
covers both meters.

**Refusing work** (`billing::meter`). Free has a hard monthly allowance, a
trial its plan's included minutes, a paid plan the spend limit its owners
set, if any. Whenever the job meter adds browser time to an organization,
and whenever its subscription or limit changes, its standing is judged
again and stored as `browser_blocked_until`, the end of the period that
ran out, with the reason. The paths that queue work read that one column:
the API refuses a browser job or session on a public pool with `402` and
how to continue, and the scheduler skips a browser check's turn there,
while every other check and all work on private pools goes on. The next
period lifts it with nothing running. Owners are emailed once a period at
80% and 100% of the included minutes and when a refusal starts. Browsers
on public pools also wait for an owner with a confirmed address.

### Sandboxes

Work that runs code an organization chose needs a sandbox on a pool other
organizations share. That is suites, sessions (whoever drives one over CDP,
MCP or the live view controls the browser as a script would) and every job
with a browser, since the page's JavaScript is the organization's to pick
and can read `file://` URLs and open sockets no proxy setting covers. HTTP,
TCP, DNS, SSL and multistep checks run in the runner's own code under its
address policy. `job_runs_customer_code` in SQL and
`JobKind::runs_customer_code` are the rule, pinned by a test.

- **The pool holds the rule.** `locations.isolation` is the least a pool's
  workers must give such work: `sandbox` on every public pool (an insert
  trigger sets it, the API refuses less), `process` or `sandbox` on a
  private pool, as its admins choose. The job trigger copies it onto each
  job running customer code, and changing a pool's rule rewrites its
  queued work, so the sweep of unrunnable work and the autoscaling signal
  read it from the job; the claim checks the pool as it stands as well
  (`pool_admits`). A public pool takes sandboxed workers only: one
  advertising `process` is answered `403` when it registers and on every
  claim and heartbeat (`admits` in `api/runner.rs`), and stops. A check
  constraint holds every public pool to `sandbox` except the control
  plane's own location and `local`, the pool `serve --embedded-runner`
  registers, which requires what its runner gives: that runner shares the
  control plane's process, so nothing it runs could be isolated from the
  control plane anyway. Without a sandbox it is for a single-binary install
  only: it refuses to start while another replica has called in within two
  minutes, and its replica row (`runs_jobs`) makes any replica beside it
  raise the platform's "replicas disagree" alert.
- **The runner stays outside** (`crates/ferricheck-runner/src/sandbox`). For
  each browser job it creates a container of the job image through the
  `docker` or `podman` command line, which take the same arguments for
  everything used here and find a remote daemon as the operator's own
  commands do, or a pod per job on Kubernetes (below); `sandbox::Backend` is
  the seam a microVM backend would join. Every
  ferridriver invocation of the job becomes `docker exec` of the image's
  `ferricheck-sandbox exec`, which reads the job's environment on standard
  input, so no value reaches a command line. The container sees no runner,
  session or job token. The job's directory is shared at the same path
  (a suite's tree read-only), so the executors follow ferridriver's stream
  and upload its files exactly as without a sandbox.
- **No network but the proxy.** The container has `--network none`. Its main
  process, `ferricheck-sandbox bridge` under the runtime's init, listens on
  the container's loopback at the job's egress proxy port and carries each
  connection over its standard input and output, framed for a pipe by the
  multiplexer sessions and tunnels use; the runner hands every one to the
  job's egress proxy, whatever the bridge says, and the proxy applies the
  tunnel or the private-address policy. A script that ignores its proxy
  settings has no interface to leave by. For sessions the runner opens
  streams the other way, forwarding a loopback port of its own to the
  browser's endpoint inside, each side numbering its streams in a range of
  its own.
- **Limits.** CPUs, memory with no swap beyond it, processes, a size-limited
  tmpfs for scratch and `$HOME`, `/dev/shm` sized from the memory, no core
  files; read-only root, every capability dropped, no new privileges, the
  runtime's seccomp profile (or the operator's), a non-root user. The job's
  directory is measured every two seconds and the container killed past
  the disk limit. The deadline is the job's own limit (the check's timeout,
  the unit's, the session's) plus a grace: the bridge ends the container
  then, and the runner removes it five seconds later if it has not gone.
- **One per job, with warm standby.** Each container is removed when its job
  ends; the bridge ends when the runner's pipe closes, so a crashed runner
  takes its containers with it, and a runner starting again removes any left
  under its label. One browser per job, never shared. When configured
  (`sandbox/standby.rs`, `StandbyPool`), a runner pre-boots empty sandbox
  containers so incoming browser jobs skip container startup latency; once
  leased to a job, a container is still single-use and destroyed on completion.
- **On Kubernetes** (`sandbox/pod.rs`) the job is a pod in a gVisor or Kata
  `RuntimeClass` made through `kubectl`, with the container's settings
  translated: the same user, capabilities, read-only root, limits (as
  Guaranteed requests and limits, an `emptyDir` scratch and memory-backed
  `/dev/shm`) and deadline (`activeDeadlineSeconds`). A pod cannot be given
  no network, so its bridge takes the pipe from one TCP connection the
  runner opens to it on port 7070 and that starts with a token only the pod
  and the runner know, and a NetworkPolicy the runner checks before making
  any pod denies job pods every connection of their own and admits only
  the runner's. The job's directory reaches the pod as a host path, so the
  pod runs on the runner's node, and `ferricheck-sandbox exec --dir` sets
  the directory `kubectl exec` cannot. Job pods are owned by the runner's
  pod, so deleting it deletes them.

## Suites

A suite run is a ferridriver suite, JS/TS specs or Cucumber features, run
across a location's workers instead of the machine CI runs on. The design
and its reasons are in `design/grid/README.md` and `design/suites.md`; this
is what is built.

**Suites.** A `suites` row is one ferridriver project in one repository
directory: a project's `source` (`acme/web:e2e`), unique in the project,
made in the transaction of its first run, which also gives it CI's default
branch when it has none. Every run carries `suite_id`. The suite holds its
name, its default branch (where pass rate, flakiness, the failing streak
and every run's baseline are read) and the channels it tells
(`suite_channels`, whose channel cannot be deleted while a suite names
it). Its tests are the `tests` rows of its project and source.

**Shipping code.** `ferricheck run` lists the suite with ferridriver on the
CI machine (`test --list --format json` or `bdd --list`, with only the
suite's own config, as workers will run it) and refuses a listing with
errors, such as undefined or ambiguous steps, before shipping anything. It
then chooses the files the suite needs (the test suites guide, `web/src/docs/content/automate/test-suites.md`, says which), hashes
each with SHA-256, asks
the project's `POST .../blobs/missing` which of those digests the project
lacks, and uploads only those, many to a request, as a pack: a header line
`<digest> <size>` before each file's bytes. The control plane checks every
blob against its digest as it streams into storage under
`orgs/{org}/blobs/`, keeps it once per organization in `blobs` and records
which projects sent it (`blob_projects`; a job's uploads count for the
job's project). It skips the bytes of a blob the project has, and checks
but does not write again the bytes of one only another project sent, so a
project learns nothing of another's files and knowing a digest is not
having them. The listing itself is uploaded as a blob, so a run request
stays small however many tests it has. `PUT .../manifests/{digest}` then
names the tree: every path, its blob and its executable bit, as compact
JSON sorted by path whose SHA-256 is the digest, refused unless the
project holds every blob it names; a suite run or listing names only a
manifest its project holds (`manifest_projects`). Blobs and manifests no
client names for 30 days are swept.

**Listing on a worker.** A client with no ferridriver of its own (an agent
that only speaks MCP, through `run_suite_files`) ships the files the same
way and asks `POST .../suite-listings` for a listing. That queues a job of
kind `listing` (`api/suite_listings.rs`) at a location with a worker that
advertises it, which builds the tree from the manifest as for a unit, runs
`ferridriver test --list` (or `bdd`) in it, sandboxed where the location
requires it since listing loads the specs, uploads the listing as a blob
and reports its digest, test count and problems
(`/runner/v1/jobs/{job}/listing`). `GET .../suite-listings/{id}` waits
for it like a job; the run then names that listing as `ferricheck run`
names its own, and joins the suite its `source` names like any run
(`default` when the agent gives none). Listing never runs in the control plane, which runs no
customer code.

**Runs and units.** `POST /suite-runs` names the manifest, the listing, the
mode (`test` or `bdd`), the suite's directory inside the tree and its CI
identity (provider, repository, branch, commit and its subject, pull
request, trigger, default branch, build id and attempt). A build id,
attempt and fingerprint name at most one run per project. The fingerprint
is the SHA-256 of what the run does (files, listing, mode, directory,
config, source, environment, location, browser, labels, secrets' names,
retries, workers, `maxFailures`, tunnel), so a CI step retried gets the
run it started while matrix legs that differ get runs of their own.
Without a build, the `Idempotency-Key` guard covers a retried request.
`onlyFailed` runs only the tests without a final pass in `rerunOf`, or
without `rerunOf` in the previous attempt of the same build and
fingerprint, counting what the attempts it reran passed; when that leaves
nothing, the earlier attempt's run is the answer. The tests muted when
the run starts are kept on it (`suite_runs.muted`), so a mute changes no
verdict after the fact. Each
listed test is upserted into `tests` under its stable identity: the project,
a source (the repository and directory, so two repositories' `stableId`s
never meet) and ferridriver's `stableId`. The control plane groups the tests
into units: a serial group (`groupKey`) stays whole, the rest are packed
longest first into the fullest unit they fit, aiming at 30 seconds a unit
(`unitSeconds`) and never more than 256 units, sizes taken from the median
of each test's recent passes, else its file's, else a second. The tests
that failed in the suite's previous settled run on the same branch (else
its default branch) are packed into units of their own that are queued
first, a serial group whole when any of its tests failed, and the run
records how many and from which run. Each unit is a `suite_units` row and
a `suite` job, inserted in that order, longest first within each part, so
the claim hands them out so. Workers lease units as they free up; nothing
is assigned ahead.

**Running a unit.** A worker advertising kind `suite` acknowledges the job
and is handed the unit's tests. It fetches the manifest and the blobs its
cache lacks (`POST /runner/v1/jobs/{job}/blobs`, answered as a pack), checks
each digest, keeps blobs read-only in a content-addressed cache, and puts
the tree together once per manifest by hard-linking from the cache, so the
units of a run, and later runs of the same code, share it. It runs
`ferridriver test --test-list <ids> --reporter stream=<file> --headless
--workers N` (or `bdd`) in the suite's directory through the same child
environment as a browser check (nothing of the runner's beyond what the
browser needs, ferridriver's config layers off, reserved names refused),
with the output directory moved into the unit's own scratch space and the
job's secrets and variables readable from `process.env` and redacted by
ferridriver. It follows the stream file as ferridriver writes it, redacts
the job's secrets from every string in every event, uploads each finished
test's attachments through the job's artifact routes (a trace rewritten
first, as a browser check's is), and forwards the events in numbered
batches (`POST /runner/v1/jobs/{job}/events`). A unit with more workers
takes a browser slot for each, as far as the runner has them free.

**Recording results.** Each batch is taken under the unit's row lock:
events already recorded are skipped, so a resend changes nothing; every
line but steps' is kept in `suite_unit_events` for the merged report; every
`test-finished` becomes a `test_results` row (test, delivery, attempt,
whether a retry follows, status, duration, error, steps, the artifacts
uploaded for it, the worker). Results are numbered by the run under its row
lock, so a client paging by number never skips one committed late. A
`suite.updated` event reaches the web app and anyone waiting. When the
unit's ferridriver exits the worker posts the outcome, refused until every
event it names is recorded: exit 0 or 1 settles the unit with its results;
2 (usage or config) settles it as the suite's own error; anything else, a
lost lease, or results missing sends the tests without a final result out
again as a new unit with the delivery count raised, so a dead worker never
spends a test's retries, up to three deliveries. A test is flaky in a run
when an attempt failed and a later one, in any delivery, passed.

**Verdicts.** With `maxFailures`, the run stops once that many tests have
failed for good: queued units are called off and running ones' jobs taken
away, which the workers hear on their heartbeat and stop their ferridriver.
A muted test's failure counts toward no limit and no verdict. When no unit
is left queued or running the run settles: `failed` when a test that is
not muted failed or the suite could not run, `not_judged` when the
platform gave up on some tests, otherwise `passed` (flaky tests pass, and
`muted_failed` counts the muted ones that failed). A cancel ends it at once
as `cancelled`, recording who (`stopped_by`: a person, an API key, `ci`
when `ferricheck run` got SIGTERM, or `max_failures`). Settling a run on a
branch its suite watches compares it with the branch's previous verdict
and, on a change to or from failed, queues `suite.failed` or
`suite.recovered` for the suite's channels in the same transaction, a
platform alert naming the suite and its run. Units nobody starts within an hour, or that no worker in the
pool can run, are given up on and leave the run not judged.

**Reports.** The CLI prints results as they are recorded
(`GET /suite-runs/{id}/results?after=<seq>&waitSeconds=25`), and with
`--reporter junit=...` (or `json`, `blob`, any reporter ferridriver has)
fetches each unit's events and runs `ferridriver merge-reports` on them, which
folds each test's attempts across units and deliveries by `stableId`. The
report is ferridriver's own, the same one a local run writes, rather than a
second JUnit writer in the control plane. With `--github-status` and
`--pr-comment` it posts the verdict to GitHub with the job's
`GITHUB_TOKEN`, sequentially, reading `x-ratelimit-remaining` on every
answer; the server holds no repository credential. Suite runs, units,
results and their artifacts are deleted with the organization's run
retention.

**Reading suites.** A suite's numbers are computed per request from its
runs over 30 days on its default branch: pass rate, median duration, runs,
flaky tests (a failed attempt and a pass in one run), the failing streak's
first run. Its tests' fail and flake rates, transitions (from passing to
failing or back between consecutive runs, a flaky run counting as a pass)
and p50 and p95 are read from `test_results` the same way. A run's
baseline is the latest settled run of its suite on the default branch
before it, and each of its tests says how it ended there.

## Tests of browser checks

A browser check's script is a one-file suite of its own: its tests are
`tests` rows under the source `check:<id>`, tied to the check and deleted
with it, and every attempt of every test is a `test_results` row, so flake,
duration history and the test page are one implementation for monitors and
suites.

**Styles.** A check's `style` says how its script is written. A plain
script (`script`) is written as `check.ts` and named under ferridriver's
`[test] scriptMatch`, which runs it as one test whose top level is the
body; a test file (`test`, and every check saved before styles) is
`check.test.ts` under `testMatch`. Either way the runner writes the check
API beside it as an extension (`ferricheck-core/src/check_api`), whose
`check.metric` and `check.note` travel as annotations on the test's result
and become the run's `metrics` and `notes`, redacted. See `web/src/docs/content/monitor/browser-checks.md`.

**Running.** The runner runs a check the way it runs a suite unit, sharing
the code that follows ferridriver's stream, matches events to tests,
redacts them and reads each attempt's files. It lists the script first
(`test --list --format json`, which compiles it and starts no browser), so
a script that does not compile is the check's error before any browser
starts and every test has its `stableId`. It then runs `test --test-list
<ids> --reporter stream=<file>` with the check's generated config and
follows the stream: step events become the live steps someone trying the
check watches, and each `test-finished` event is kept with its outcome,
steps and attachments. ferridriver exiting interrupted, on an
infrastructure failure or by a signal is a platform error whatever the
tests said; a platform error's tests are not recorded.

**Retries.** A check's retries stay the control plane's, after the check's
backoff and possibly from another location, so ferridriver's own are off
and each test runs once per attempt. A test result's `attempt` is the
check's attempt and its `delivery` the job's. Each attempt is a run of its
own, so a monitor's attempts are grouped by the first run of their retry
chain (`first_run_id`, found by walking `retry_of`), where a suite's are
grouped by its suite run. `final` marks an attempt no retry of the check
follows.

**Recording.** The capture policy decides what is kept once the run's
outcome is known, then each kept file (a test's trace, its video, the
screenshot ferridriver took as it ended, the HAR archive it recorded into
its output directory, secrets redacted) is uploaded as one of the run's
artifacts and named on the attempt it came from. A check on several
browsers lists each test once per browser, titled `[firefox] checkout ›
pays`, each a test of its own. The report carries the
listing and the finished events with the result, and `record_run` writes
the tests and their results in the run's own transaction, so the run, its
verdict and its tests never disagree. A test names only artifacts the
store holds for the run, with the run's expiry. The run page lists the
chain's tests with every attempt and its files
(`GET .../projects/{project}/runs/{id}/tests`), the check page each test's
flake rate over the check's latest 50 runs (`.../checks/{id}/tests`), and
the test page (`.../tests/{id}`) a test's retry chains as its runs. Runs recorded before
this keep rendering from their own detail. Results go with their runs:
the organization's run retention deletes them, and a dropped partition
takes its month's results with it.

## Visual comparisons

A screenshot comparison is a result of the test attempt that made it, for
suites and browser checks alike (`engine/visual.rs`, `api/visual.rs`,
`runner/exec/visual.rs`). ferridriver judges each `toHaveScreenshot` and
writes a record of it on the attempt's outcome (`outcome.snapshots`: name,
status, the images as attachments, pixels differing, the thresholds used);
ferricheck never decodes an image.

**Baselines.** `projects.visual_baselines` says where a project's live:
`repository` (shipped with the suite, as before) or `managed`. Managed
baselines are `visual_baselines` rows, one per test (so per project,
source and ferridriver project), screenshot name, browser, platform and
branch, naming a blob of the organization by digest and the place under a
job's baseline directory where ferridriver looks for it. A browser check's
are always managed, on the project's default branch (`visual_branch`).

**On the worker.** A job carries `visual` (managed or not, and the
`--update-snapshots` mode). For a managed one the runner names its
platform, the operating system the browser renders on (`linux` in a
sandbox) and the architecture, and fetches `GET
/runner/v1/jobs/{job}/baselines?platform=`: for each screenshot of the
job's tests, the branch's baseline, else the default branch's. It puts
them through the suite blob cache into `<job>/baselines/`, copied writable,
and sets `expect.toHaveScreenshot.pathTemplate` to
`<job>/baselines/{testFilePath}/{arg}{-projectName}{ext}`. The mode is
`missing` (a missing baseline is written and passes, a difference fails),
`default` when a missing one should fail too, and `changed` for a check
that records changes rather than alerting: the difference is written over
the job's copy, the test passes, and ferridriver still reports the
baseline, the screenshot and their diff. After each test the runner hashes
the images the records name, asks `POST /runner/v1/jobs/{job}/blobs/missing`
which the organization lacks, uploads those as a pack, and forwards one
`VisualRecord` per screenshot beside the event (`ForwardedEvent.visual`),
the images left out of the attempt's artifacts. A record names a
baseline's place relative to the baseline directory, which is what a later
approval stores.

**Recording.** The results insert returns each new attempt's id, and its
records become `visual_comparisons` rows in the same transaction (the
unit's batch, or the check's run): the baseline compared against and the
branch it was found on, a digest kept only when the organization holds its
blob, and `review = 'unreviewed'` for a change or a new screenshot with an
image, unless an earlier comparison of the same screenshot and branch
showed the very same image and was decided, whose decision it takes. A
monitor's new screenshot becomes its baseline at once, `ON CONFLICT DO
NOTHING` so two locations' first runs agree on one.

**Review, draw-to-mask, and merge.** `POST /visual/review` locks the comparisons, checks
each is a change or a new screenshot with an image and, to approve, that
its project's baselines are managed, then upserts the baseline of each
screenshot's branch (the newest comparison when two name one), marks the
decision on every unreviewed comparison of the same screenshot and image,
audits and publishes `visual.updated`, all in one transaction. Reviewers can
also persist pixel ignore regions per test screenshot and browser directly
from the diff inspector (`GET`/`PUT /visual/masks`, stored in `visual_masks`)
so dynamic areas (timestamps, charts, ads) are masked on subsequent runs. An agent's
review always takes the confirmation of destructive changes, an API key's
past ten comparisons. `POST /visual/baselines/merge` moves a branch's
baselines onto the default branch under the project's row lock, replacing
those of the same screenshots. `visual:approve` is the scope of both.
Comparisons go with their attempts (and so with run retention); the blob
sweep leaves any digest a baseline or a comparison names.

Suite runs additionally group recurring failures into **failure clusters**
(`GET .../suites/{id}/clusters`, with triage categories and linked issue URLs),
export reports as `junit`, `json`, `markdown`, `html`, `ctrf`, or `sarif`, and
report live status to both GitHub (Check Runs + PR comments) and GitLab (commit
statuses + MR notes).

## Variables, secrets and environments

A check reads `{{NAME}}` in its HTTP, multistep, TCP, DNS and SSL fields
and its browser context, and `process.env.NAME` in a script, from
variables. One table holds them (`variables`, `api/variables.rs`): a
variable is `plain`, kept and returned in clear, or `secret`, sealed and
write-only. Each lives at the organization, a project, or one of the
project's environments (`environments`, named like `staging`), unique per
name at its scope; a check targets one environment of its project or
none, and may carry plain values of its own. Each name is read from the
most specific place that defines it: a test's own values, the check's
variables, its environment, its project, the organization. That order is
written once: `variable_rank(project, environment)` in the schema ranks
the stored scopes and every query choosing between them orders by it, and
`variables::readings` puts a test's and a check's own values above them;
the claim, the check form (through the project list) and the CLI all read
the result rather than recomputing it. A narrower value hides a broader
one whatever their kinds, so a project's plain `API_TOKEN` hides the
organization's secret; the project's list marks the hidden row
(`hiddenBy`).

Every change of value or kind is a version (`variable_versions`): who set
it (person or key) and when, a plain value kept, a replaced secret's
sealed value kept 30 days and then dropped by the maintenance loop.

**What a check reads.** `CheckConfig::references` in `ferricheck-core` is
the one rule: `{{NAME}}` in non-script fields, and in a browser script
`process.env.NAME`, `process.env["NAME"]` and `const { NAME } =
process.env`. Saving a check stores the result in `checks.reads` (a
location's TLS defaults in `locations.reads`), filled for older rows by the
`reads` data migration (`data_migrations.rs`, steps that need the
application's code and run once after the SQL migrations). Saving refuses
a name nothing defines with a field error, checked again inside the save's
transaction under a shared advisory lock per organization. When a runner
claims a job the control plane sends exactly the names the definition
reads, each flagged `secret` or not, and moves each variable's
`last_used_at` at most once a minute. The runner substitutes both and
redacts only secrets from everything it reports. A performance check's
page takes plain values only: Chromium's trace keeps the URL it loaded
where no redaction reaches, so saving refuses a secret or test value there
and the claim never sends one.

**What a run read.** When a job is claimed, the values it is sent are
recorded on the job (`jobs.readings`) and copied to its run
(`runs.readings`): its environment and, for each name it reads, where the
value came from (`test`, `check`, `environment`, `project`,
`organization`), the variable and version, when that version was set,
and a plain value; never a secret's. A name nothing defines (left by a
moved check, or a race the save's lock did not cover) stops the job at
claim: the run is recorded `error` with cause `configuration`, which is
not judged like a platform error and not retried elsewhere, since every
location would read the same. `GET .../runs/{id}` returns `values`, the run
context `valueChanges` against the last pass (a rotated secret shows as
its version changing), and `GET .../checks/{id}/values` what the next run
would read, each marked `changed` against the last run. A version can be
restored (`POST .../variables/{id}/versions/{n}/restore`) while its value
is kept.

**External stores.** A secret variable can name one of the organization's
stores (`secret_stores`: Vault's KV version 2, AWS Secrets Manager, GCP
Secret Manager, Azure Key Vault or a 1Password Connect server) and a
reference in it instead of holding a value (`variables.store_id`,
`reference`). When a job that reads it is claimed, `stores.rs` signs in
and reads it, keeps it in the replica's memory for the store's cache time
and never writes it; a read the store refuses leaves the run not judged
(cause `configuration`) and records the store's words on it. To sign in,
ferricheck is an OpenID Connect issuer at its public URL (`issuer.rs`:
`/.well-known/openid-configuration` and `jwks.json`, an RS256 key in
`issuer_keys`, sealed by the operator key) and signs a five-minute token
per sign-in with subject `org:{org}:store:{store}`, which Vault's JWT
auth, an AWS IAM identity provider and role, a GCP workload identity pool
(through Google's token exchange, acting as a service account when one is
named) or an Azure application's federated credential accept, so no cloud
credential is stored. 1Password has no such trust, so its Connect token is
kept, as a Vault that cannot trust ferricheck may keep one, sealed by the
organization's data key. A store a variable names cannot be deleted.

A store reads whatever its identity reaches, so it serves the projects an
organization admin shares it with (`secret_store_projects`, the store's
`projects`) and, shared with none, the organization's own variables
alone. Writing a project's or environment's variable that names a store,
deploying one, or restoring a version that did, is refused unless the
store is shared with the project. The refusal reads as for a store that
does not exist. The claim asks again before anything is read, so taking a
project off the list stops its runs reading at once (not judged, cause
`configuration`). Every address of a store is https, since each is sent a
token, and changing where a kept token goes (the address, the tunnel or
the certificate authority) takes the token again.

A store is reached through `state.egress`, its address checked as a
webhook's is, or, on a private network, through one of a project's tunnels
(`secret_stores.tunnel_id`): the request is checked against the tunnel's
allowlist, sent over a stream one of its agents opens, and spoken over
TLS by ferricheck itself (`hyper` over the stream, `rustls` with the
public roots and the store's own `ca_certificate`), so the tunnel carries
bytes it cannot read. Only that project's secrets may read from a
tunnelled store: writing a variable that names it locks the store's row
and refuses any other scope, moving a store onto a tunnel refuses while
another project's secrets read from it, and a claim checks again. A tunnel
a store uses is kept from deletion, and a purged project takes its
tunnelled stores with it.

**Used by and safe delete.** `variable_users(id)` lists the checks a row
is what they read: in its scope, reading its name, not setting it
themselves, with no more specific value of the name; `variable_locations`
the private locations whose TLS defaults name an organization value. The
list's counts, a variable's detail and its deletion all read them.
Deleting takes the organization's advisory lock exclusively, so a check
saved at the same moment is seen, and is refused with `409` when a check
or location would read nothing; when a broader value of the name exists,
it is refused unless the request sets `fallback`, naming what the checks
would read instead (`GET .../variables/{id}/impact` says so first).
Suite runs name values per run (`suite_runs.env_names`); those of the last
30 days are listed, never a reason to refuse.

**Reading them.** The organization's own variables belong to no project:
listed and read at organization level only by callers who reach
organization-wide objects (`org_wide`), so a guest reads them only inside
its projects, as what their checks read. `GET /orgs/{org}/variables` pages
the organization's own and every reached project's, narrowed by
`?project=`, `?kind=`, `?level=` and `?q=`; `GET
/orgs/{org}/projects/{project}/variables` returns everything that
project's checks read, `?environment=` narrowing it to one environment's.

A project also keeps files a browser check starts from (`browser_files`,
`api/browser_files.rs`): storage states, so a page starts signed in, and
HAR archives to answer requests from. They are sealed like secrets and
write-only: the API shows what a file said about itself when it was saved
(cookies, origins, hosts, responses). A check names a file by kind and
name; saving refuses one its project lacks, and deleting a file a check
names is refused under the project's row lock. When a runner claims the
job the control plane opens the files the check names into the job
(`Job.files`); the runner writes them beside the script, points the
context's `storageState` at the state and replays the archive through an
automatic fixture of the extension it writes beside the script, and
redacts every cookie and local storage value of the state from what it
reports, as `<secret>STORAGE_STATE</secret>`.

Deleting an environment that checks still target, or that a CI trust
policy releases (`trust_policy_environments`, which a foreign key keeps
from naming a deleted one), is refused; deleting one otherwise takes its
values with it. `deploy` manages the checks of one
project and environment: keys are unique per pair, so one declaration
deployed with `--environment staging` and `--environment production` keeps
a set of checks in each. A declaration's `[variables]` and
`[environments.NAME.variables]` are set in the deploy's transaction (none
is deleted), and changing them needs what changing them in the app needs:
a project admin and, for a key, `secrets:write`. A declaration sets plain
values only, and refuses a name that is a secret at that scope. Export
writes the same sections back, so its output deploys unchanged.

## Browser sessions

A session is a headless browser kept on one of the organization's runners
for someone elsewhere to drive: a person recording a check, a CI suite that
runs where CI does and only needs a browser, an agent, the built-in
agent's run. It is a row in `browser_sessions` (`sessions` holds
sign-ins) and a job of kind `session`, and its kind says what it offers:
`ferridriver` (the live view only), `cdp` (a DevTools WebSocket) or `mcp`
(ferridriver's MCP server over HTTP). A recording is a session with
`recorder` on, and an agent run's browser is a session whose
`agent_run_id` names the run. There is one resource, `/projects/{project}/sessions`;
`docs/design/sessions.md` is the product design it serves.

**Browsers.** `browser_sessions.browser` is `chromium`, `firefox` or
`webkit`, and the job carries it in its payload, so `job_browser` sends it
to a runner whose advertised browsers include it. ferridriver's `browser
serve` serves Chromium alone and neither other engine speaks CDP, so a
Firefox or WebKit session is an `mcp` session whose `ferridriver mcp
--browser` launches the browser itself, its proxy, viewport and agent given
as `FERRIDRIVER_MCP__BROWSER__*` variables rather than a file a script could
read. The live view (`session/mcp_view.rs`) is an MCP client of that
server: it screenshots the agent's default page every 400 ms while someone
watches or a replay is kept, plays input as `run_script` calls with the
input bound as arguments, and offers no dropdown picker (the engines draw
their lists into the page). The replay keeps those frames and, with no
DevTools connection, no pages, console or network. The API refuses a `cdp`
session, a storage state or a profile on either engine.

**Admission.** A session is wanted now or not at all. Opening one counts the
organization's open sessions against its plan (`max_sessions` in
`plans.rs`) and refuses with `429` past it. Then it asks whether any runner
at the location that runs sessions, by its last advertisement, has a
browser slot free beyond the browser work already waiting there. It asks
again for up to five seconds, and refuses with `429` if none does, code
`no_capacity` with `Retry-After: 10` (the quota's refusal is
`quota_exceeded`), so a client that wants a session asks again then rather
than reading the refusal as a failure; `ferricheck session open` does,
until its `--timeout`, with one `Idempotency-Key` for every attempt. It is
a `429` and not a `503` on purpose: a mesh or load balancer counts 5xx
answers against the replica that gave them. Only then does it insert the
session and its job, under the organization's row lock so two opens cannot
both take the last place in the quota. The job runs at the priority of work
a person waits on, with a deadline 30 seconds out: the claim never offers a
job past it, and the reaper ends a session still unstarted at it as
`no_runner`. The check of free slots reads advertisements a heartbeat old,
so two opens can both see the last slot; the second then ends at its
deadline rather than waiting. An idle timeout at or above the time limit is
refused, and labels (16 at most) are kept on the row for the list's filter
and for ending by label.

**On the runner.** The runner that claims it checks the starting URL
against `FERRICHECK_ALLOW_PRIVATE_TARGETS` and starts the browser with the
environment a browser check gets (nothing of the runner's beyond what the
browser needs). Every kind runs `ferridriver browser serve` on loopback
behind a random token (Chromium; Firefox and WebKit below), with the
device's window and agent and the operator's `FERRICHECK_SESSION_BROWSER_ARGS`, which accepts only
`--site-per-process`: any other switch could undo the browser's sandbox,
its token or the egress proxy. A `cdp` session hands clients that endpoint; an
`mcp` session adds `ferridriver mcp --transport http --connect` to it behind
a token of its own; a recording adds a ferridriver session host connected
to the same browser, whose recorder writes the steps and through which the
driver's input reaches the page, so the recorder sees it. A session given a
browser file is signed in from its storage state, by a script connected
over CDP, before its first page opens. The live view is the runner's own
DevTools connection to the browser. It keeps a session of its own on every
tab and follows the tab in use: the one opened, navigated or given input
last, by anyone (an agent's or a test's context included, so a person
watches what a client does). Headless Chromium tells no connection when a
client brings a tab to the front, so input is what shows use: a script in
an isolated world, which the page's own scripts cannot see, reports
trusted input and the top document's title through a binding, and is put
back when a document is written over (`document.open`, `setContent`),
which erases a window's listeners. Viewers get the tab list, and the
person in control can show another tab. The live view keeps the newest
screencast frame and dispatches the driver's input to the tab shown. A
press on a dropdown (`<select>`) does not reach the page: the browser
draws its list where no screencast sees it, so the runner reads the
options and the viewer offers them, and the choice is made as choosing it
in the browser's list would (`input`, then `change`). The press is hit
tested as the browser would: a frame at the point is looked into, at the
point in its own coordinates, in a world of the watcher's own there (a
frame in another process, under site isolation, through a `DevTools`
session on its own target), and the list is offered where the page shows
the select. A session opened on
a device emulates its screen (pixel ratio, mobile layout, touch) on the
pages of its own browser context, a client's own contexts bringing their
own emulation, and on a touch screen the person's presses are touches.
Chromium screencasts an emulated screen at its CSS size whatever the
override's scale factor, so a device with a pixel ratio above 1 starts
its browser at that scale (`--force-device-scale-factor`): frames carry
device pixels, fitted to the viewer, at the same frame rate (an iPhone
at 3: 1179 by 1977 rather than 393 by 659, 59.6 frames a second fitted to
a 786 by 1318 view against 50 at CSS size). Each process started outside a sandbox reads a pipe the
runner holds and runs with ferridriver's `--exit-with-stdin`, so it closes
its browser and ends when the pipe closes, and a runner killed outright
takes its browsers with it (a sandbox's container ends with the runner
already). The runner
then opens a WebSocket out to the control plane
(`/runner/v1/sessions/{job}/socket`, the job's token), so a runner behind
NAT needs nothing opened inbound and nothing on the runner listens beyond
loopback. When the session ends it reports how, with a recording's spec,
by `POST /runner/v1/sessions/{job}/finish`, retried like a
run's report, rather than over the socket, which may be the thing that
broke.

**Replay.** Unless the session was opened with `record: false` or the
organization keeps no replays (`organizations.session_replays`), the
runner records one while the session runs: a frame of the watched page at
most every 500 ms and one after input, written into a stored zip as they
come, and from a DevTools connection of its own (auto-attached to every
target) the pages each tab opened and navigated to, their console and
their network without bodies. URLs, console text and header values are
redacted as a check's are: the session's storage-state values and
credential headers. Frames stop at the plan's `max_video_mb` and the replay
says so. Frames go into numbered stored zips (`replay-0000.zip`, ...),
each closed and uploaded once it holds 8 MiB or at the next checkpoint,
every 30 seconds, which uploads `evidence.json.gz` too, naming only
frames whose segment is up; the row's `evidence` lists each segment's
first frame. A runner that dies takes only what came since its last
checkpoint: when the control plane gives the session up (`runner_lost`,
or past its limit) it attaches the checkpoint it finds under the
session's prefix, and so does a finish report whose last upload failed.
A discarded recording's uploads are deleted at once, and maintenance
deletes every expired session's prefix, replay kept or not. A page open before the replay started (a recording's first page)
is attached both by auto-attach and by the replay's look at the pages
already open; one session is kept per page and the other let go, so its
requests are logged once. No connection hears a page's title change, so
each page is asked its title once its document is in. A page's events flow only once `Page.enable` takes effect, and a
page created blank and sent straight to a site can commit the site before
then, sending no `Page.frameNavigated` for it; so the recorder reads each
page's frame tree once its events are on, and every open page's again at
the end, which also reads what the page sent before. A session that ends
before the screencast sent the watched page's first frame gets one
captured instead. At the end the last segment and the gzipped JSON document of the rest
(`evidence.json.gz`) go up through the job's artifact routes under the
session's own storage prefix, and the finish report names them on the
row's `evidence`. `GET .../sessions/{id}/replay`, `.../replay/frames/{n}`
(one zip entry of the segment holding it, read by range), `.../console`,
`.../network` and `.../timeline` serve them; maintenance deletes the
prefix with the row. Replays kept as one `replay.zip` before segments
are read as one segment.

**Secrets typed while recording.** A recording asks ferridriver's
recorder for `"secrets": "env"`: a value typed into a password field, or
one whose `autocomplete` names a credential, a one-time code or a card,
is written `fill(process.env.NAME)`, `NAME` from the field's label, and
reaches the runner once, in a `secret` event no viewer is sent. The runner
keeps it in memory, redacts it from the replay from then on and from what
the replay kept before when it next writes it, and reports it in the
finish alone. The control plane seals each with the organization's data
key in `browser_session_secrets`, with the field's label and the page's
host, for a recording that kept its spec, and no API returns a value. The
person in control can make a fill the recorder took for plain text a
secret (`treat_as_secret` on the socket, ferridriver's `recorder.secret`),
which rewrites that step and every later one typing the value. Once the
recording ended, whoever recorded it or a project admin can still do so:
`POST .../sessions/{id}/secrets` replaces the value's TypeScript literal
in the stored spec and its actions, refusing when the spec would still
hold it, and seals it. `POST .../secrets/{name}/save` copies one into a
project secret (audited, for whoever may edit the project's values) and
`DELETE .../secrets/{name}` lets one go; Use as check does one or the
other per secret. They go with the session, and when a recording is
discarded.

**Streams.** The runner's socket carries, beside frames and recorder
messages, one byte stream per client of the session's endpoint, through
the multiplexer tunnels use too (`ferricheck_core::mux`). A CDP client's WebSocket at
`/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp` becomes a stream whose messages,
text or binary, the runner relays one for one to its own WebSocket to
`browser serve`; an MCP request at `.../mcp` becomes a stream carrying the
request's head and body up and the answer's head and body down as the
server writes them, an event stream included. Text messages on the socket
are a `Control` (stream open, response, end, credit, touch) or a recorder
message; binary ones start with a tag: a frame, or a stream's data with its
id and kind.

```
 client ──socket──> replica B ──/internal/v1/...──> replica A <──socket── runner ── browser serve / mcp / recorder
 (cdp, mcp,         (any)        (token sealed with   (holds the  (one stream          (loopback, tokens)
  live view)                      the shared key)      session)    per client)
```

**Where the sockets meet.** The replica the runner's socket lands on holds
the session in memory: the newest frame, the steps so far, the queue of
commands for the runner and the open streams. It writes its replica id and
`FERRICHECK_INTERNAL_URL` on the row and publishes `session.updated`. A
client can land on any replica, and reads the row. If this replica holds
the session, it attaches; if another does, it opens a WebSocket (or for MCP,
a request) to that replica's internal address and relays it as it is; the
request carries a token sealed with the secret key every replica shares,
naming the session and the purpose (`socket`, `cdp` or `mcp`), good for a
minute. A client of a session not started yet waits for the next
`session.updated`, a live view for as long as it stays, an endpoint for up
to a minute. The runner's side is the anchor because its connection lives
as long as the session, while clients come and go. A runner that reconnects
to another replica moves the session there and every live view finds it
again; streams end with the connection that carried them, since their
local half went with it. With one replica no internal address is needed:
everything meets locally. The holding replica counts who is connected
(viewers, CDP and MCP clients) every two seconds and writes it on the row's
`clients` when it changes, publishing `session.updated`.

**The session gateway.** `ferricheck-server gateway` serves only the routes above:
the runner's socket, the live view, the CDP and MCP endpoints and the
internal relay, with the same handlers and the same row, so it is one more
place sockets can meet rather than a second design. With
`FERRICHECK_SESSION_URL` set on the replicas, a connect URL names the
gateway, and the session task tells the runner to open its socket there;
the web app's relay sends live views to `FERRICHECK_GATEWAY_URL`. Session
bytes then never pass through a replica, so a replica's deploy no longer
drops the clients it held and a slow route shares no process with a
screencast. The gateway migrates nothing and runs no loop; it starts only
when the schema is at least its own release's, which a replica applies. A
client that still reaches a replica's endpoint is relayed to the gateway as
to any other holder. Measured with `ferricheck-load traffic` (four CDP
clients streaming a screencast and screenshots, 58 MiB/s): carried by the
replicas, they cost 0.07 cores and 30 MiB more between them, and the
gateway carried the same for 0.05 cores and 40 MiB. The cost is small, so
the gateway is optional and `serve` alone stays the single-node install;
what it buys is a session that survives an API deploy, and room to scale
the two apart.

**Control.** One person drives at a time: `POST .../control` takes it
(refused with `409` while someone else holds it, unless a project admin
takes it over) and `DELETE` gives it back, each recorded in
`browser_session_events` and published as `session.updated`. The holding
replica, and every replica that relays a live view to it, follows the
driver on the row, and the one a viewer connects to drops input from
anyone but the driver before applying or relaying it. It hears of a new
driver from the event stream a moment after the API answered, so input it
would drop is checked against the row first: a click made right after
Take control is the new driver's. Control is let go 30 seconds
after its holder's last live view closes. CDP and MCP clients are not
arbitrated.

Release, cancel, keepalive, extend and saving the browser's sign-in go
through the row, not the socket: the API records `stop_requested_at` (or
ends the session, sets `touched_at`, raises `max_seconds` within the plan's
`max_session_seconds`, or writes a `state_request`) and publishes
`session.updated`, which reaches whichever replica holds the session, and
that replica tells the runner. A runner that connects after a stop was
asked for is told at once. The runner answers a state request by
`POST /runner/v1/sessions/{job}/state` with the storage state it read, and
the API that asked waits up to 30 seconds for it and seals it as a browser
file. An agent's `request_human` is a row field too: the session's page
shows its instructions with Done and Give up, and the agent's tool call
waits for the answer.

**Profiles and proxies.** A profile (`browser_profiles`, sealed with the
organization's data key) is a project's named storage state that sessions
carry from one to the next. Opening a session on one takes it in the
session's transaction, under the organization's row lock that serializes
opens: it is made when the project has none of the name, and a session
that writes it back holds `writer_session_id`, refused (`409`) while
another open session holds it; a read-only session starts from it beside
the writer. The holder is read through the session's status, so a writer
that ended without telling anyone holds nothing, and `finish_row` lets
go of it on every way a session ends. The task carries the state as the
starting storage state and `save_profile`; the runner reads the
browser's state before it closes and reports it with its finish, which
seals it under the profile before the row ends. A session's proxy
(`proxy` on the row: scheme, host, port and the name of a secret) makes
the job read that one secret, as any job reads values, and the runner's
egress proxy for the job dials the customer's proxy (`Upstream::Proxy`)
under the runner's reachability policy, then `CONNECT` or SOCKS5 to the
target by name, so the browser's own proxy setting and its credentials
never change.

**Frames fit their viewers.** Every viewer says how large it shows the
live view in device pixels (`view` on the socket, and a `view` message when
it changes; 0 by 0 while it shows none, as on the Steps tab), and the
replica holding the session tells the runner the largest any viewer shows,
relayed viewers included. The runner screencasts at that size, sends no
frames while nobody watches, and stops the screencast altogether when
nobody watches and no replay is kept; the replay alone takes the page at
its own size. Input stays in the page's CSS pixels whatever a frame's size.
Measured scrolling an article (1280 by 720 page, a 986 by 554 view): 65 KB
a frame and 2.95 MB/s at 44.5 frames a second, against 104 KB and 4.75
MB/s at the page's own size; input reached the next frame in 7 to 30 ms.

**Nothing queues without bound.** Frames are the newest one only, at the
runner and at the holding replica: each socket is sent the latest frame
whenever it can take one, so a slow viewer, a slow replica link or a slow
runner uplink sees fewer frames, never older ones. Commands for the runner
wait in a queue of 256 that drops pointer moves when full and holds key
presses and clicks, pushing back on the person's socket. A viewer that
falls 256 updates behind is sent the whole step list again. Each stream is
flow controlled on its own, by credit. A side sends on a stream only while
fewer than 64 messages and 1 MiB it sent there are unconsumed, and the
receiver hands credit back as its client takes the data. A slow client so
holds back its own stream alone, the socket's reader never waits on one,
and each stream's queue is bounded by its window. A peer that sends past
its window loses the stream. Hops between replicas, and between a replica
and its client, are plain WebSockets whose TCP windows push back; each
direction runs on its own, so neither waits on the other.

**Who may do what.** Opening and connecting need `sessions:run` (reading
needs `checks:read`); the CDP and MCP endpoints and the live view drive the
browser, so even their `GET` needs it. A session is bound to its
organization, its project and whoever started it, and its `can` says what
the reader may do: `drive`, `end` and (for `cdp` and `mcp`) `connect` take
that person (or an agent of theirs), the same API key, or a project admin;
`take_over` a project admin; `save_state` whoever started it or holds
control, with the right to edit the project's values. Anyone in the project
may watch. Ending by label ends only the caller's own sessions. The
endpoints take an API key, an MCP client's OAuth access token, or a connect
URL's token; the routes mark themselves so an access token is accepted there
as well as at `/mcp`. A connect token is minted per session and endpoint,
for an hour at most and never past the latest the session can run to. It
is kept by its SHA-256 hash in `browser_session_tokens` and refused anywhere
but its own session's endpoint, and at every connection unless whoever
minted it (the person, through an agent's grant if one did, or the key)
could still drive the session themselves. MCP requests carry only the protocol's own
headers to the session's server.

**The agent's browser.** An agent run's session is an `mcp` session opened
with the run's own key, and the run drives it through ferridriver's MCP
server like any client; it carries the values of the variables the run may
type and the hosts they may be typed on. `fill_secret` sends the runner a
name over the session's socket (`RecorderCommand::FillSecret`); the runner
types that value into the focused element of the watched page if the
page's host is allowed, and answers by `POST
/runner/v1/sessions/{job}/filled`, never with the value. Every answer of
the session's MCP server is redacted of those values on the runner, an SSE
event at a time so a value split across chunks is still caught, before it
leaves the machine.

**Limits.** The runner ends a session at its hard limit (the plan's
`max_session_seconds`, an hour by default, a recording
`FERRICHECK_RECORDING_MAX_MINUTES`) and after its idle timeout
(`FERRICHECK_RECORDING_IDLE_SECONDS`, 300, or what it asked for) with no
stream open and nothing received, and a recording still reports its spec;
it tells the holding replica its deadlines, which the row's `idle_at`
shows. The reason is kept on the row (`time_limit`, `idle`, `stopped` with
`stopped_by`). A session whose runner stops calling in ends
(`runner_lost`) instead of being retried elsewhere, since its browser went
with the runner; the reaper ends one still open five minutes past its
limit. Ended sessions, their tokens, events and replays with them, are
deleted after 30 days; a recording's spec lives on in the check made from
it. Webhook channels may subscribe to `session.started` and
`session.ended`, sent through `state.egress`.

The web app lists sessions on its Sessions page and shows any session's live
view, through its server's relay at `/sockets/sessions/{org}/{project}/{id}`,
since the `/api` proxy is fetch-based and cannot carry a WebSocket; a CDP
connect URL names `/sockets/sessions/{org}/{project}/{id}/cdp` for the same
reason. `ferricheck session open` opens one for CI and keeps it alive,
`ferricheck session end --all --label` ends a CI run's, and the MCP server
exposes both session lifecycle/control tools (`create_session`, `list_sessions`,
`get_session`, `connect_session`, `control_session`, `extend_session`,
`end_session`, `export_session`, `get_session_evidence`, `take_session_control`,
`release_session_control`, `answer_session_human_request`) and **in-band
browser session tools** (`session_snapshot`, `session_run_script`,
`session_run_bdd`, `session_screenshot`, `session_search_page`,
`session_extract`, `session_diagnostics`, `session_webmcp_tools`,
`session_webmcp_call`) so any MCP client can drive, inspect, and extract data
from a live session without opening a separate CDP/MCP connection.
`create_session`, like the CLI, asks again through `no_capacity` until its
`timeout_seconds`, with one idempotency key. A path segment that does not
parse (a malformed id) is `404 not_found`, and every refusal of a path,
query or body carries the error envelope with its code.

## The agent

`agent` is a tool loop over ferricheck's multi-provider AI client (`ai/`),
supporting Anthropic Messages, OpenAI-compatible endpoints (including local
Ollama and vLLM via custom base URLs), and Amazon Bedrock (using dedicated
`FERRICHECK_BEDROCK_REGION`, `FERRICHECK_BEDROCK_ACCESS_KEY_ID`,
`FERRICHECK_BEDROCK_SECRET_ACCESS_KEY`, `FERRICHECK_BEDROCK_SESSION_TOKEN`, or
`AWS_BEARER_TOKEN_BEDROCK` credentials decoupled from S3 `AWS_*` storage
variables) — configured either server-wide or per-organization via BYOK
(`/api/v1/orgs/{org}/ai-provider` in `api/ai_provider.rs`, gated by the
`ai.manage` permission and envelope-encrypted under the org's data key). A run is a row in `agent_runs`:
its kind (`author` writes a browser check from a goal, `incident` investigates
an open incident, `task` executes an autonomous goal-driven browser workflow),
the conversation (`messages`), the tool calls of the last turn not yet done
(`pending`),
notes a person left for the next turn, the frozen system prompt and tool
definitions, budgets of turns, seconds and millionths of a dollar, and what
it has spent. Every replica runs the loop: it claims a due run with `FOR
UPDATE SKIP LOCKED` and a 60-second lease it renews every 20, at most 8 at
once a replica, and takes one step: finish the pending calls, or ask the
model for the next turn. A call is marked running before it is made and
done after, so a replica that dies mid-step leaves the next one to send
again a call that is safe to repeat (`tools::repeatable`; mutations carry
an idempotency key made of the run and the call) and to tell the model
another was interrupted. Every change to a run publishes
`agent_run.updated` in its transaction.

**Tools are the product's.** The model gets a fixed subset of the MCP
server's own tools for its kind (`mcp::project_tools`), wrappers of the
browser session's ferridriver tools, and the harness's own (`fill_secret`,
`recent_changes`, `report_findings`, `finish`). An MCP tool is called
in-process (`agent::inproc`) through the same router, as a client would,
with a key that belongs to the run: a member's key limited to the run's
project and its tools' scopes, excluded from every key list and from the
bearer path, revoked when the run ends and no proposal waits. The router is
reached through `AppState::routes`, a weak reference the router itself
keeps alive, since the router holds the state.

**The gate.** Before a call that changes something runs, `tools::gate`
classes it (read, work, check, incident, customer) and weighs it against
the project's autonomy (`suggest`, `checks`, `full`): what is not allowed is
stored as an `agent_actions` row, `pending`, with a diff for a check, and
answered to the model as proposed. A person's approval carries it out with
the run's key, only if they could do it themselves, and both outcomes are
told to the run as a note. `create_check` and `update_check` are refused
until a test job of the identical script passed in this run. Page text,
run output and incident titles reach the model as tool results, never as
system or user text, and the system prompt says they are data.

**Budgets and money.** A step that would pass a budget ends the run
`stopped`, naming which. Each turn first asks `billing::agent::credit` for
a key: the organization's own (sealed with its data key, never metered),
or the server's within the plan's agent credit for the billing period, or
past it when the subscription carries the agent's price and the spend
limit allows. Each call is an `ai_calls` row with its cost and the part of
it past the credit (`overage_micros`), which billing reports (below).
Requests cache the system prompt and the conversation, clear old tool
results once the input passes 50,000 tokens (`context_management`), and
set the agent's effort.

**Incidents.** `report_run` starts an incident run as the incident opens,
when the project has the agent on incidents, the check is neither muted
nor in maintenance, and the organization may spend (`agent_runs_incident_once`
holds it to one); otherwise the run that opened it gets the one-call
explanation as before. The run's first message is the incident, that
explanation, and a triage of the other open incidents from the small model.
`report_findings` writes its category, confidence and evidence on the
incident's timeline as the agent.

## Tunnels

A tunnel lets jobs on any location reach hosts only one network can reach.
It is a row in `tunnels`, owned by a project, with an allowlist and any
number of named keys (`tunnel_keys`, `fct_`, kept by their SHA-256 hash),
each of which pins the tunnel. An operator runs the standalone
`ferricheck-tunnel` binary (or `ferricheck-runner tunnel`) with
`FERRICHECK_TUNNEL_KEY` (implemented in the `ferricheck-tunnel` crate, which
also powers ephemeral CLI tunnels via `ferricheck run --tunnel` and
`ferricheck session open --tunnel`); it only connects out, keeping a few
WebSockets to `/tunnel/v1/socket` (three by default), and every agent with
one of the tunnel's keys shares its traffic. Checks (`checks.tunnel_id`,
held against deletion like an environment), suite runs and sessions name a
tunnel; `job_tunnel(jobs)` fixes a job's when a runner takes it, and the job
tells the runner. Job requirements are untouched: every runner the control
plane serves carries any tunnel.
`docs/design/tunnels.md` is the product design these serve.

```
 browser/check ──> job proxy ──job socket──> replica B ──link──> replica A ──agent socket──> agent ──> host
 (worker, 127.0.0.1,         (/runner/v1/jobs/   (allowlist   (one per    (holds the       (resolves,
  job's credentials)          {job}/tunnel)       check)       pair)       agent's row)     checks, dials)
```

**Streams.** Every hop is a `ferricheck_core::mux` stream, the multiplexer
the session socket uses: data in binary messages tagged with the stream and
a kind (raw bytes for TCP), `stream_connect` to open one at `host:port`,
`stream_response` saying whether it opened (200, or 403 refused, 502
unreachable, 503 no agent, 504 timeout, with the reason), and per-stream
credit, at most 64 messages and 1 MiB unconsumed in each direction. A replica
joins the stream it was handed to the one it opened onward, each direction
waiting for the next hop's credit, so a slow reader anywhere holds back its
own connection's writer and nothing else, and no hop queues more than a
window per stream. The side that opens a stream also gives up on it first:
an open no one answers within 15 seconds is ended, and the far side, which
opened its half as the request arrived, stops waiting when the end arrives.

**The worker's proxy.** A job naming a tunnel gets a proxy on `127.0.0.1`
with credentials of its own (`crate::egress`), so no other process on the
machine can use it. It speaks HTTP (`CONNECT` for anything, the absolute
form for plain HTTP, kept alive per host) and SOCKS5 with names resolved on
the far side. The browser context's proxy points at it with no bypass, so
loopback leaves through it too and `localhost` on the far side is reached,
on every engine; so do the script's request client, route fetches and
`HTTP(S)_PROXY` in the child's environment. HTTP, multistep, TCP and SSL
checks dial through it, and DNS checks cannot use a tunnel. A session's
`browser serve` is started with it (`FERRIDRIVER_BROWSER_PROXY`, so the
credentials stay off the command line) and answers the proxy's challenges
itself, for contexts a CDP client creates too. The proxy's upstream is the job's tunnel socket, opened with the first
connection and again after it drops; on a runner with
`FERRICHECK_EGRESS_PROXY` the same proxy carries every browser job
straight out instead, resolving each name once and refusing private,
loopback and link-local addresses unless the runner may reach them. TLS is
never opened.

**Routing.** The replica a job's socket lands on checks each connection
against the tunnel's allowlist (cached a few seconds, dropped at once on a
`tunnel.updated` event) and opens it on the least busy connection of one of
the tunnel's agents. When it holds none, it reads `tunnel_agents`, where the
replica holding each agent connection keeps a row it renews every 30 seconds
(rows older than 90 seconds belong to a replica that died), and opens it
over a link to that replica: one WebSocket per pair of replicas
(`/internal/v1/tunnels/link`, a token sealed with the shared key naming the
replica it is for), carrying every connection between them, so opening a
connection costs a message rather than a handshake. A replica asked over a
link opens the connection only on an agent it holds, so a stale route never
bounces on.

**The agent.** Its connection is told the tunnel's allowlist when it opens
and whenever it changes. For each connection asked for, it resolves the name
itself and dials only an address that every list admits (the tunnel's and,
when its operator gave one, its own `--allow`), never resolving twice, so a
name cannot answer one address to the check and another to the connection.
An entry spelling a name out may resolve anywhere, a private network being
what tunnels are for; `*` reaches public addresses only, and private,
loopback and link-local addresses are otherwise reached only through a range
listing them. With its own list set, a control plane sending a wider one
gets no further. It reconnects with backoff and jitter, and gives up for
good on a key that is wrong, expired or revoked (401), on being removed
(410) and on being too old (426). It speaks agent protocol 2: each socket
names the agent process, the sockets it keeps, its version, its own
allowlist and the `--name` it was started with, which is recorded and never
checked, so a renamed tunnel keeps its agents. Stopping, it says goodbye
(`POST /tunnel/v1/goodbye`), waits a second while the replicas stop giving
its sockets streams, then closes them. A `stop` message, sent when an admin
drops it or revokes its key with its agents, ends it for good; the same
process is refused if it dials again. With `--health-addr` it serves
`/healthz` and `/readyz` (200 while it holds a socket).

**Agents and status.** `tunnel_agent_sessions` keeps one row per agent
process from its first socket to its last: what it said about itself, the
key, and how it left (`goodbye`, `lost`, `kicked`, `key_revoked`), for 30
days. A socket's release marks the agent lost when it was its last; the
tunnel health loop (`engine::tunnels`, every 30 seconds, `FOR UPDATE SKIP
LOCKED`) marks lost the agents whose replica died holding them, at the time
they were last seen. Status is computed on read: `closed` for a run's
tunnel that ended, `online` while an agent holds a socket, `degraded` when
an agent connected for 30 seconds holds fewer sockets than it asked for or
over a fifth of the last 15 minutes' connections (at least 5) ended
unreachable or timed out, `offline` once it had one, else
`never_connected`. `attention` (checks use it) decides whether offline is
a problem. The same loop sends the offline alert, on by default at 5
minutes, through the routes covering infrastructure: once for a tunnel
whose checks have had no agent for its delay, or never had one that long
after it was made, and a recovery when an agent returns.

**Verdicts.** A tunnel job's proxy counts the connections its tunnel had no
agent for; a check run through it that failed after one is reported as an
error with cause `tunnel_offline`, never judged, never retried elsewhere
(every location goes through the same tunnel) and named on the run with
the tunnel and its traffic (`runs.tunnel_id`, `runs.tunnel_name`, and
`GET /runs/{id}/traffic`). A run that failed for another reason stays
failed.

**Records and limits.** The replica holding a job's socket counts each
connection under its job, target and outcome, with bytes, durations and the
last error, and writes the totals every five seconds into
`tunnel_streams`, adding to what is there; a job's records stop at 100
targets, the rest counted under `*`. Records go after 7 days. The plan caps
tunnels with an agent connected at once (`max_tunnels`): an agent's
connection past it is refused with 429, checked again under the
organization's row lock as its row is written. Revoking a key refuses new
sockets with it, and with `disconnect` stops the agents using it; changing
the allowlist reaches them at once; deleting a tunnel a check uses is
refused, naming the checks. `FERRICHECK_MIN_TUNNEL_VERSION` refuses older
agents with 426 and how to upgrade.

**Ephemeral tunnels.** `ferricheck run --tunnel` opens one for its run
(`POST .../tunnels/ephemeral`, which `suites:run` allows): the allowlist is
what the suite's resolved config names (`baseURL`, each `webServer`), the
agent runs inside the CLI with the same list as its own, the config's web
servers start there unless one already answers, and the run's units are
told to start none (`FERRIDRIVER_TEST__WEB_SERVER=[]`). The run ends by
closing it: its key revoked, agents dropped, records kept until they age
out. One whose CLI died is closed after an hour without an agent. A run
tunnel never alerts. Later runs, deploys and sessions trust a tunnel's
name to mean one an admin made and keyed, so a run tunnel is never
reached by name (`tunnels::resolve`), only by its id and only by whoever
opened it (`auth::Opener::opened`, which also decides who started a
browser session): the same person or key, or for a token a CI job
exchanged, the same job, since the job exchanges again whenever its token
runs out. A job is its run in the provider's claims (`federation::ci_job`:
GitHub's run, attempt and check run, GitLab's and Buildkite's job id), or
for a custom issuer the policy and the token's subject. It cannot be
renamed; naming a tunnel
takes an admin, as keying one does (`keys_need_admin`).

## Provenance and tracing

Every claim and heartbeat carries the runner's version and capabilities,
its `ferridriver --version` and browser builds among them; the runner asks
each browser for its version at startup (`ferridriver run` launching it
once) and again hourly. The run row copies the runner's id, name and versions and the
browser's name and version when it is recorded, rather than joining
through its job: jobs are deleted two days after they finish and runners
can be revoked.

When an organization leaves trace propagation on (the default), the
control plane gives each job of an HTTP, multistep or browser check fresh
W3C trace and span ids. The runner sends `traceparent` (and the
organization's `tracestate`, if any) with every request the check makes,
unless the check sets its own, and reports the ids back once a request went
out. A browser check adds them only to requests for its trace hosts,
through a ferridriver extension the runner writes beside the script whose
automatic fixture routes those requests; the run keeps them, and the run page links them through the
organization's trace URL template. The span id stands for the run itself,
so the target's spans become its children.

With an OTLP endpoint configured, recording a run also queues one span for
it in the notification outbox, in the run's transaction: the run's trace
and span ids when it has them, check, location, status, error cause and
phase timings as attributes. The notifier posts it with the OTLP/HTTP JSON
encoding through the egress client, retries like any alert, and gives up
at once on a 4xx other than 408 and 429. Sent spans are deleted after a
day. The control plane's own traces go out over OTLP when
`ferricheck-server` is built with the `otel` feature and
`OTEL_EXPORTER_OTLP_ENDPOINT` is set.

**Web Bot Auth (RFC 9421).** Projects can mint and rotate Ed25519 signing keys
(`api/bot_auth.rs`, `ferricheck_core::bot_auth`) whose private seeds are
envelope-encrypted at rest under the organization's data key and never returned
by the API. The control plane publishes each project's active and grace-period
public keys as an unauthenticated RFC 9421 JWK directory at
`GET /orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory`.
Runners sign outbound synthetic check requests with `Signature`,
`Signature-Input`, and `Signature-Agent` headers so CDNs and WAFs (such as
Cloudflare Verified Bots) can cryptographically verify ferricheck traffic
without static IP allowlists.

## Private locations

Every location route (`/api/v1/orgs/{org}/locations/{id}/...`) takes the
location's ID or its slug, resolved in one place (`location_id` in
`api/locations.rs`): a slug names the organization's own location first,
then a public one, and never another organization's, so an autoscaler or
a script can be written against `office-network` rather than a UUID. A
deleted location frees its slug for a new one while its ID stays its own,
which is why the web app's links, which outlive both, keep the ID.

A private location runs the work of every project or of chosen ones
(`locations.all_projects`, `location_projects`), and `location_grants(location,
project)` in SQL is the one test of it. Every job carries its `project_id`,
so the claim asks it of each due job with an index rather than working
the project out from the check, suite run or session behind it: a
runner is offered nothing of a project its location does not run, and the
scheduler's sweep settles such work as not run after 30 seconds, naming
the location and the project. Requests are refused earlier, in
`refuse_unusable`, which every path that names a location calls (checks,
tests, Run now, batches, suite runs, sessions, agent runs, deploys) and which
says unknown, not granted or paused. A check's locations are written after
taking them `FOR SHARE`, and a grant changes under `FOR UPDATE` on its
location, so a narrowing either waits for a check being saved there or
sees it and refuses with `409`. A check moving to another project takes
its jobs with it through the `ON UPDATE CASCADE` foreign key to `(project_id,
check_id)`.

A private location can hold TLS defaults: a CA bundle and a client
certificate and key, each usually a secret reference. When a runner takes a
job, the location's values fill in whatever the check's own `tls` leaves
unset, before the job's secrets are chosen, so the material travels only
inside the jobs that use it. HTTP, multistep and SSL checks build a rustls
config for the run with the extra roots and the client identity; the
runner's own `--ca-file` adds roots to every check and to its connection to
the control plane. HTTP, multistep and SSL checks reach their targets
through the proxy `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` name (a
`CONNECT` tunnel for TLS, the absolute request form for plain HTTP); a
runner that may not reach private addresses checks every address the
target's name has before handing it to the proxy.

The location health loop runs every 30 seconds, after a two-minute grace at
startup so an outage of the control plane is not read as one of every
location. It claims locations, runners and connections with `FOR UPDATE
SKIP LOCKED`. A location whose runners have all been silent for its
`offline_alert_minutes`, or one with checks whose runners never connected
once that long has passed since it was made, is marked and reported once;
a runner calling in again clears it with a recovery message sharing the
alert's deduplication key. Paused and deleted locations are not reported.
A runner older than the control plane is reported once per pair of
versions, saying it takes no work when it is also older than the
operator's minimum. These alerts go through the outbox to the channels of
the routes covering infrastructure (the organization's, and for a tunnel
its project's), or as the fallback route says when none does.

A runner calling in after two minutes of silence opens a row in
`runner_connections` (the claim's update returns the previous
`last_seen_at` through `RETURNING old`, so two calls at once open one);
the health loop closes it once the runner has been silent two minutes, at
the time it was last heard from, and publishes `runner.updated`. The same
pass deletes runners that registered with a key and have been offline for
`FERRICHECK_RUNNER_PRUNE_DAYS` (7), and removed ones after 30 days; their
runs keep the runner's name, and runners added by hand are kept. Status
is computed when read, in one place (`api/locations.rs`): a location is
online, offline, never connected or paused; a runner online, paused,
draining, disconnected (it said goodbye), lost (silent without one),
never connected or removed.

A paused location or runner is offered nothing: the claim's ranking
excludes them, so their runners stay parked on the location's wakeups
until a resume wakes them. A paused location's schedules move on without
queuing, its queued work is called off, retries go elsewhere, and work
asked for there is refused with `409 location_paused`. Deleting a location
is soft and refused while a check runs only there: it leaves every check,
its runners are removed and its keys revoked, its queued and held work is
called off, and the row keeps `deleted_at`. Rollups, suite runs and sessions keep
referencing it through foreign keys that no longer cascade and are checked
at commit, so an organization's deletion, which reaches them by a second
path, still succeeds, and a stray hard delete of a location fails.

## Alerting

A route is a project's, covering its checks (every one, those carrying any
of its tags, or one check), or the organization's, covering every project's
(every one, or those with its tags), narrowed by severity; an incident is
announced through its project's routes and the organization's, every
matching route applying. When none matches, the organization's fallback
route takes it: one per organization (a trigger makes it with the
organization), never deleted, sending to a channel, a policy, or with
neither the owners and admins by email. A route's subject is incidents or
infrastructure: an infrastructure route sends alerts about locations,
runners and (the organization's, or a project's for its own) tunnels to a
channel, announced but not escalated, and the fallback takes them when no
such route does. The
schema holds the shape: a route names a check only beside its project,
through a foreign key to the check in that project, and its channel or
escalation policy through keys that refuse their delete. A policy is
ordered steps, each waiting its delay after the step before (the first,
after the incident opens) and paging its targets, rows of
`escalation_targets` with keys of their own; it repeats from its first step
up to nine times while nobody acknowledges, and can page again an
acknowledged incident still open after its acknowledgement timeout, which
reopens it.

Each matching route becomes an `escalation_runs` row on the incident with a
copy of its plan (the channel, or the policy's steps as they were), so
editing or deleting a route or policy never changes an open incident's
paging. The escalation loop claims due runs with `FOR UPDATE SKIP LOCKED`
and queues their messages in the outbox the notifier delivers; a run that
comes due while a mute or maintenance window covers the check is held and
pages once the window ends, so an incident that opens in a window is never
silently forgotten. `escalation_recipients` remembers everyone a run paged:
acknowledgement and resolution go to them, whatever the routes say by
then, so an incident tool that opened an alert is always told to close it.
Acknowledging stops the runs; resolving deletes them.

A step's targets are channels, on-call schedules and members. An on-call
schedule has a time zone and rotations (`on_call_layers`), each a turn
order of members handing over every shift from a first handoff, and
optionally only in weekly hours; `layer_hours` turns those hours into
instants in the schedule's zone, daylight saving included, and
`crate::oncall` computes the shifts: a later rotation wins where both have
someone, an override wins over every rotation. Editing the rotations ends
the old rows and starts new ones from then, so past shifts stay as they
were. A step paging a schedule reaches whoever is on call when it runs;
nobody on call is a `page_failed` entry on the timeline, and the rest of
the step still pages. A person paged is queued one outbox row per way
their rules name (email to their account's address, web push to each
browser they turned it on in, or a text or call to their verified number) after its delay, for urgent (critical and
major) or not urgent (minor) incidents, and emailed at once without
rules; acknowledging or resolving withdraws pages still waiting on their
delay. Someone paged again by the same run is reminded. Web push is
encrypted per RFC 8291 and signed with a VAPID key made once
(`web_push_keys`) and sealed under the operator keys, like each browser's
push keys, so every replica signs alike and an operator key rotation
re-seals the key without changing it, which would leave every
subscription deaf.

A page by text or call (`notify/phone.rs`, through Twilio's Messages and
Calls resources with `TWILIO_API_BASE` as the seam a test points at a
stand-in) goes to a number the person proved with a six-digit code
(`phone_numbers`; a proved number is one account's, so a reply names its
sender). Each becomes a `phone_pages` row before Twilio is asked, which
counts once against the organization's month in `phone_usage` (an upsert
that refuses past the plan's `max_phone_pages`, so replicas cannot
overshoot it together) and carries a four-digit code; a retry of the same
notification reuses the row. Past the allowance the page goes by email.
A call carries its TwiML inline: the incident read out in a `<Gather>`
whose action is the page's own URL. Twilio's requests (`api/twilio.rs`: a
reply to the number, the key pressed, every status callback) are refused
unless `X-Twilio-Signature` is the HMAC-SHA1 under the auth token of the
public URL called and the sorted form; the key and the status must also
name the page's own call or message SID. A reply with a page's code, or a
1 in its call, acknowledges as the person through `incidents::acknowledge`
with the audit method `phone`, while their role still lets them respond
(`respond::may_respond`, shared with respond links). STOP, by Twilio's
`OptOutType` or the keyword, marks the number opted out, and a page is not
texted to it until START; Twilio's error 21610 does the same. A text not
delivered, or a call busy, unanswered or failed, is a `page_failed` entry
and fails the notification.

Someone leaving the
organization leaves its rotations, overrides and steps, by a trigger that
tells the owners and admins once per schedule (`schedule.left`). Each
person's shifts are a calendar feed at `/api/v1/calendar/{token}`, the
token stored hashed and replaced when renewed.

Anyone paged can respond from where the page arrived. At delivery the
notifier issues a respond link (`respond_tokens`, hashed, 14 days, refused
once the incident is resolved, its project deleted or its organization
being deleted, and withheld from the request log, since the token is in
the path) into emails, push notifications and chat
messages: one for a person acts as them without a session, while their
role still lets them respond in the project, and one in a chat room or to
the admins names nobody, so the respond page asks for sign-in and uses the
project's routes. The delivery log stores the message with the link
withheld. PagerDuty, Jira Service Management and incident.io channels can
also take back acknowledgements and resolutions at
`/api/v1/inbound/{channel}`, verified as each tool signs (PagerDuty's
`X-PagerDuty-Signature`, Standard Webhooks for incident.io, a bearer
secret for JSM) and matched to the incident by the deduplication key the
channel gave the alert; the acknowledgement the change queues back to
that channel is marked not sent. Both act through
`incidents::acknowledge` and `incidents::resolve`, the same code the
incident's own routes run, with the audit methods `link` and `inbound`.

A channel is deleted softly, kept for 30 days with its deliveries and
restorable, then purged. Deleting one is refused while a route, a policy
step, a suite or an open incident it was paged for uses it, and
a policy's while a route sends to it, a schedule's while a policy pages
it, each refusal naming what depends on
it. Channel and policy names are unique in the organization, since deploy
files, the CLI and MCP name them. Every change publishes `alerting.updated`.

A maintenance window is a project's, covering that project's checks, or
the organization's, covering every project's; it covers every check in
its reach, or those carrying any of its tags and, a project's, the checks
it names (rows of `maintenance_window_checks` carrying the window's
project, with foreign keys to the window and the check in that project,
so a deleted check leaves its windows and an organization window names
none). A route or window a deploy file declares carries its `key`. `maintenance_covers` is the one test the notifier and the run
recorder ask.

SLA reports read the hourly rollup, which counts runs inside maintenance
windows apart so availability can leave them out. Availability is the
share of judged runs that passed or were degraded; a tag's figure is the
mean of its checks.

Channels reach chat (Slack, Discord, Teams), email, signed webhooks and
incident tools: PagerDuty, Jira Service Management alerts, incident.io and
ServiceNow Event Management, each keyed by the incident id (`dedup_key`,
`alias`, `deduplication_key`, `message_key`) so opening, acknowledging and
resolving land on one alert there, and a Jira issue per incident, whose key
`incident_links` keeps so later events comment on it. The outbox sends an
incident's events to a channel one at a time and in order, so a resolve
never overtakes the open it closes. Each delivery records the status code,
latency and the start of the body; an endpoint answering `410 Gone` is
switched off with the reason.

The notifier keeps 16 deliveries going in each replica and claims more
as they end, not once a whole batch has. A claim takes each
organization's most urgent due messages first (`notification_urgency`:
pages, then acknowledgements, then recovery notices, then webhook
events, the audit stream and run spans) and lets the organizations take
turns, so a backlog of 400 run failures at one organization delays
another's page by 44 ms rather than the 16 seconds it took to drain. A
channel, or an organization's span collector, holds at most four
deliveries in a replica at once, so a hanging endpoint slows its own
messages and no one else's.

The outbox is the delivery log too: `notification_attempts` keeps every
attempt and what it got back, the row keeps the message as sent without
credentials, and a generated `kind` (incident, infrastructure, test,
event, span) lets the log leave run spans out. A channel's
`failing_since` is set when a delivery gives up and cleared when one
arrives; setting it emails the owners and admins once
(`channel.failing`, never through a channel). A page that gives up is an
incident event (`page_failed`), as each step paged is (`paged`,
`escalated`, `reminded`).

Webhooks are signed as Standard Webhooks (`webhook-id` is the outbox row,
the same on every retry and replay) and with the original
`X-Ferricheck-Signature`. Rotating a secret keeps the previous one signing
beside it for an overlap. Beyond its routes, a webhook subscribes to events
from a catalogue (`incident.*`, `check.created`/`updated`/`deleted`,
`run.failed`, `run.recovered`, `deploy.completed`, `audit.recorded`), each
queued in the outbox inside the transaction that caused it, with a body of
`{ type, timestamp, data }`.

## Incidents and status pages

`docs/design/incidents.md` is the product design; this is how it is kept.

An incident is numbered per organization by a trigger on insert
(`organizations.incident_count`), so INC-42 is unique without a sequence
per tenant. `incidents.parent_id` attaches one to another; the API keeps it
one level deep and calls `alerts::incident_attached` on the child in the
same transaction: its escalation runs stop with `stopped_for` naming the
parent, its delayed pages are withdrawn, and an acknowledgement's timeout
never re-arms a stopped run. `alerts::incident_detached` clears
`stopped_for` and, for an incident still open, makes the run due at once at
the step it had reached. Acknowledging and resolving, by hand, from a respond link
or from an incident tool, all go through `incidents::acknowledge` and
`incidents::resolve`, which take the resolution. Every
change lands in `incident_events`, whose `kind` the web app maps to a line
of the timeline (one entry per kind), and publishes `incident.updated` for
each incident whose timeline changed, the parent's included.

Status pages are the organization's (`api/status/`). `status_components`
follow any number of checks (`status_component_checks`); deleting or moving
a check a component shows answers 409 naming the pages and components.
`status_reports` hold the public story: `status_report_updates` are never
rewritten (an edit keeps the original time and marks it edited),
`status_report_components` hold what each component suffers now, and
`status_component_phases` record each impact's start and end, which is what
public uptime is computed from (`public.rs`: a major outage counts fully, a
partial outage 30%, overlaps once, days in the page's time zone from
`generate_series` in Postgres). `status_report_incidents` links reports and
incidents many to many. Component automation (`automation.rs`) runs inside
the engine's incident transactions: an incident opening drafts or publishes
a report on each page with components following its check, and the last of
its incidents resolving resolves an automatic report.

Every write to a page, component, report, subscriber or announcement calls
`status::changed` inside its transaction, publishing `status_page.updated`.
The public API caches each page's payload for 30 seconds per replica and
sends `Cache-Control: public, max-age=30` for any CDN; each replica's
`run_cache_invalidation` drops its copies on hearing a page, incident or
project change. A preview (`?preview=1`, members only) is never cached.
Public routes take a slug or `~` and a verified custom domain; the web app's
router rewrites a custom host's paths to `/status/~<host>`, telling its own
host from `FERRICHECK_PUBLIC_URL`. `dns::records` (shared with SSO's domain
proof) verifies a domain's CNAME or addresses.

Subscribers have their own outbox, `status_deliveries`, one row per
recipient and message, claimed by `run_deliveries` with `FOR UPDATE SKIP
LOCKED`, sent by email (`mail::send_subscribed`, with RFC 8058
List-Unsubscribe) or as Standard Webhooks signed JSON, retried ten times
with doubling waits, after which a webhook subscriber is disabled. Webhook
URLs go through `state.egress`.

Maintenance windows are announced on pages through
`maintenance_announcements` (with the components each takes down);
`run_announcements` claims each with `FOR UPDATE SKIP LOCKED` every 30
seconds and keeps one maintenance report per occurrence in line with the
window, using `maintenance_occurrence(w, now())`, which steps recurring
windows in their own time zone the way `maintenance_active` does.

Postmortems (`incident_postmortems`) are one per incident;
`incident_follow_ups` are listed across projects for whoever reaches them,
and their access follows the incident's project (`incidents.respond`).

## SLOs and change events

**Service Level Objectives (`api/slos.rs`, `engine/slos.rs`, `ferricheck_core::slo`).**
Projects define persisted availability and latency-budget SLOs over selected
checks or tags across rolling windows (up to 90 days; default 28 days) with
Google SRE multi-window, multi-burn-rate alerting rules. Only judged runs
count toward the error budget (`platform` and `tunnel_offline` unjudged runs
never consume budget). SLOs are managed via the UI, REST API, CLI
(`ferricheck slos`), Terraform (`ferricheck_slo`), and MCP (`list_slos`,
`get_slo`, `create_slo`, `delete_slo`).

**Change events (`api/change_events.rs`, `api/inbound.rs`).** Projects record
deployments, configuration changes, feature-flag toggles, and incident markers
via authenticated API/CLI (`ferricheck change-events`), MCP
(`create_change_event`), or signed inbound webhook sources (managed via UI,
API, or `ferricheck_change_event_source` in Terraform). Change events overlay
directly on check latency/status timelines and are passed to the built-in
incident agent (`recent_changes`) for root-cause correlation.

## The platform's own health

`engine/platform.rs`. Every replica upserts a row in `replicas` every 30
seconds (release, the id of the operator key it seals under, its internal
URL, its clock's offset from the database's) and deletes it as it stops.
Whichever replica claims the rows of `platform_conditions` (`FOR UPDATE
SKIP LOCKED`, each due every 30 seconds) reads the platform once from the
database (the oldest due schedule, the queue and pool signals, the last
15 minutes of deliveries by their UUIDv7 ids, the operator key status, the
connections in `pg_stat_activity`, the live replicas), judges each
condition, and keeps since when it has held, whether it alerted, and what
it compares the next reading with (rewrapping remembers when it last made
progress). A condition that has held for its hold queues
`platform.degraded` for `FERRICHECK_OPERATOR_ORG` through
`notify::platform::enqueue`, so it is routed like any infrastructure
alert, and `platform.recovered` when it clears. `/metrics` renders the same
reading at each scrape, so any replica answers alike and Prometheus can
alert on its own when ferricheck cannot.

**Staff Instance Admin (`api/admin.rs`).** Staff accounts (the first account on
a fresh install, or accounts granted via `ferricheck-server operator grant
--staff`) have access to instance-wide diagnostics
(`GET /api/v1/admin/diagnostics` — live Postgres ping latency, applied SQLx
migrations, runner fleet and job queue counts, org/project/check/SLO/open
incident totals, and non-secret storage, email, AI, signup, and egress policy
flags), organization listing (`GET /api/v1/admin/organizations`), manual plan
assignment, and rejected billing report retries.

## Audit

Every change, sign-in and failed sign-in writes an `audit_log` row in its
own transaction. The row keeps a snapshot of the actor (user or key id,
name, email, key name), how they authenticated (`session`, `api_key`, `mcp`
with the MCP client's name, `password`, a provider, or `system`), the
address and the user agent, so it reads the same after the actor is
deleted; the ids carry no foreign key for that reason. Check and settings
edits carry a before and after diff of the changed fields. Account events
go to every organization the person belongs to. The statement that writes
the row also queues it for each webhook subscribed to `audit.recorded`
(the audit stream) and, for check and deploy changes, to those events. The
log is filtered by actor, action prefix, resource and time, paged by its
UUIDv7 ids, exported as JSON Lines, and kept for the organization's
retention. An entry about something in a project carries its
`project_id`, and the project's admins read those at
`/projects/{project}/audit`.

Audit destinations (`audit_destinations`, `audit_stream.rs`) deliver the
log to five SIEM and archival backends: an S3-compatible bucket (`s3`), a
Splunk HTTP Event Collector (`splunk`), a generic HTTPS webhook with
HMAC-SHA256 signed NDJSON batches (`webhook`), Datadog Logs HTTP Intake v2
(`datadog`), and Elasticsearch or OpenSearch via the `_bulk` API (`elastic`).
The statement writing an entry also queues it in `audit_deliveries` for each
destination, so an entry is queued exactly when it is written. A
destination's lease (`leased_until`, claimed `FOR NO KEY UPDATE SKIP
LOCKED`, so the key-share locks the queue takes never wait on it) lets one
replica deliver for it at a time; a replica that dies lets the lease run
out. Queued entries are sealed into a batch (`audit_batches`) before
anything is sent: for a bucket, an hour's entries two minutes after it ends,
written as one gzipped JSON Lines object at
`{prefix}{yyyy}/{mm}/{dd}/{HH}/{destination}-{part}.jsonl.gz` with
create-only semantics, so a resend after a crash finds the object there
and compares it; for Splunk, up to 500 entries on a channel of the batch's
own, marked sent before they go and confirmed through indexer
acknowledgement; for generic webhooks, Datadog, and Elasticsearch/OpenSearch,
sealed batches delivered over HTTPS through the egress client with retry
backoff and idempotent batch tracking. Splunk answers an acknowledgement true once and then
forgets it, so the answer is recorded (`confirmed_at`) the moment it is
heard, and a replica dying after that finishes the batch without asking
again; a batch whose answer was lost is asked about rather than sent
again, and is resent only after ten minutes unindexed, its events marked
as possibly repeated. An object key already holding other content gets
the batch beside it, under a key naming the batch; what is there is read
no further than the batch's own length. A batch leaves the
queue in the transaction that records its delivery. Failures back off
from 30 seconds to an hour and show on the destination with its last
error. A destination switched off queues nothing; one failing for three
days or with more than 100,000 entries due (a bucket's once their hour
is closed) is switched off by
maintenance, which records the gap, audits it and emails the owners, and
deletes what waited a batch at a time (`dropped_through`, `purge`), as it
does a removed destination's queue. Credentials are sealed with the
organization's data key, given again whenever where they are sent
changes, and the endpoint goes through the egress client. Moving a
retired data key's values reads them unlocked and replaces each, by its
primary key, only if it still holds what was read, so neither a key service call nor an audit
write ever waits on the other.

## Rate limits

API requests are counted in Postgres as GCRA: `rate_limits` holds one
theoretical arrival time per key, unlogged since losing it only forgives a
window, and `rate_limit_take` moves every key of a request in one round
trip, or none when any is spent. An API key draws on its own budget and on
its organization's, which all its keys share; a browser session on the
person's own. Sign-in, signup, reset and heartbeat pings use the same
table, so every limit holds across replicas. Sign-in counts the address
and, separately, the account (by the address typed, whether or not an
account holds it), so rotating addresses gains nothing; second factors are
counted per account as above. A client address is counted by itself, or
for IPv6 by its /64, and behind `FERRICHECK_TRUST_PROXY` it is the
right-most `X-Forwarded-For` entry, the one the proxy appended. Responses carry
`RateLimit-Policy` and `RateLimit`; a refusal is 429 with `Retry-After`.

## Data controls

An organization narrows what its plan allows: days of run history,
artifacts, videos and audit log, and the most any check may keep of its
trace and video. Run history is every run for the detail term, then each
check's kept runs and hourly rollups; the rollups go with the history at
the organization's retention. Videos, the heaviest artifact, expire on their own clock: the
plan's `videoDays` (never more than its artifact days) or the
organization's shorter choice, for a check's runs and a suite's results
alike, while a suite's other files go with its run.
Maintenance deletes runs and audit rows past them each hour (partitions
still go whole at the server's own retention), a shorter artifact or video
retention brings existing expiries forward, and the capture limit is
enforced both when a check is saved and when a runner claims its job. An
export streams every record as JSON Lines without credentials. Deleting an
organization hides it at once (keys and runner tokens revoked, schedules
dropped, status pages unpublished, slug freed); the purge loop removes its
artifacts from storage and then its rows, after its audit stream has
delivered the request. Deleting a project stops it as archiving does and
hides it at once (slugs freed); it can be restored for 30 days, after
which the same purge loop claims it (`FOR UPDATE SKIP LOCKED`), deletes
its checks', suite runs' and tests' storage prefixes, then its runs and
the project's rows (`docs/design/projects.md`, Lifecycle).

## Crates

The workspace is split into **9 Rust crates** producing **6 binaries** (`ferricheck`, `ferricheck-runner`, `ferricheck-tunnel`, `ferricheck-server`, `ferricheck-sandbox`, and `ferricheck-load`):

- `ferricheck-core`: domain types shared by server, runner, tunnel, and CLI (all 14
  check configs, SLOs, Web Bot Auth RFC 9421 signing, visual masks), the
  runner wire protocol, the stream multiplexer of sessions and tunnels,
  tunnel allowlists, assertion evaluation, the shutdown signal and the MCP
  tools' documented shape.
- `ferricheck-exec`: check execution engine (all 14 check kinds via native Rust
  clients and `ferridriver v0.9.0`) and secret redactor shared by the developer
  CLI (`ferricheck test --local`) and the operator runner daemon
  (`ferricheck-runner`), with lightweight trait hooks so the CLI never pulls
  daemon or sandbox dependencies.
- `ferricheck-tunnel`: lightweight standalone outbound tunnel agent binary
  (`ferricheck-tunnel`, `ferricheck-tunnel healthcheck`) and shared client library
  powering both operator tunnel agents and ephemeral CLI tunnels (`ferricheck run
  --tunnel`, `ferricheck session open --tunnel`).
- `ferricheck-runner`: operator private-location runner & tunnel daemon binary
  (`ferricheck-runner run`, `ferricheck-runner tunnel`, `ferricheck-runner
  healthcheck`) and library: job claiming, per-job egress proxy, Docker/Podman/
  Kubernetes sandboxes with `StandbyPool` pre-booted containers, and browser
  sessions.
- `ferricheck-server`: database (6 squashed domain baseline Postgres 18
  migrations: `0001_identity_and_tenancy.sql` … `0006_observability_audit_and_billing.sql`),
  API, scheduler, engine, notifier, storage, multi-provider BYOK AI (`ai.manage`
  on `/ai-provider`, decoupled `FERRICHECK_BEDROCK_*` credentials), 129-tool
  `/mcp` server, SIEM audit streaming, Staff Instance Admin, `src/cloud/`
  commercial SaaS gating (`FERRICHECK_EDITION=self-hosted|cloud`), and the
  operator's binary, `ferricheck-server` (`src/bin`): `serve` (with
  `--embedded-runner` when compiled with the `embedded-runner` feature),
  `gateway`, `migrate`, `keys`, `operator`, `openapi`, `healthcheck`, and the
  hidden `reference` that prints its commands and the MCP tools for the docs.
  Optional Cargo features: `embedded-runner` (default; omit with
  `--no-default-features` for a slim control-plane-only binary) and `otel`
  (control-plane OTLP trace export).
- `ferricheck-sandbox`: the minimal loopback bridge and `exec` wrapper inside a
  job's sandbox (`Dockerfile.sandbox`, `ghcr.io/salamaashoush/ferricheck-job`);
  built into the job image only.
- `ferricheck`: the lean developer & CI CLI installed via the root `install.sh`
  (GitHub Releases, SHA-256 verified) or `<your-server>/install.sh`. Drives a
  control plane over its API (`login`, `selfhost`, `init`, `migrate playwright`,
  `record`, `deploy`, `export`, `test --local`, `trigger`, `run` w/ `--tunnel`,
  `session`, `agent`, `checks`, `runs`, `slos`, `change-events`, `bot-auth`,
  `incidents`, `status-pages`, `visual`, `locations`, `runners`, `tunnels`,
  `variables`, `audit-destinations`, `completions`, `upgrade`, `skills`, each
  with `--output json`). It links neither the control plane (`ferricheck-server`)
  nor the operator runner daemon (`ferricheck-runner`): no sqlx, no mail, no
  sandbox orchestrator, and `tests/dependencies.rs` fails when one comes back.
  `skills` describes the MCP tools from the reference `ferricheck-server
  reference mcp` writes into the docs, which a test holds equal to the server's.
- `ferricheck-cli-common`: what the CLI and operator binaries share: the
  options every command takes (`--output`, `--log-json`), logging and the
  `otel` feature, the `{ ok, data, error }` envelope, and the command
  reference the docs render.
- `ferricheck-load`: load and soak test harness (`just load`) that spins up
  two release `ferricheck-server` replicas, real `ferricheck-runner`
  processes, and a `ferricheck-tunnel` agent to benchmark suite scale, concurrent
  sessions, tunnel throughput, replica/runner failover, monitor isolation,
  traffic interference, and multi-tenant dispatch latency.

### Web App, Marketing Site, and Container Images

- **Web app (`web/`, `ghcr.io/salamaashoush/ferricheck-web`)**: TanStack Start
  (React 19 + SSR + shadcn/ui) dashboard and offline Markdoc `/docs` portal
  talking to `/api/v1`. Contains zero marketing-site code, so self-hosters get a
  clean app bundle and top-level org slugs (`security`, `product`, `legal`,
  `pricing`, etc.) are never reserved. Its navigation is one declaration,
  `web/src/lib/navigation.ts`: the sidebar's sections (with the routed tabs of
  Alerts and Variables), Usage and Settings at its foot, and the settings menus,
  which hold only how the organization or project is configured. The sidebar,
  Find, the project switcher and the end-to-end specs all read it
  (`docs/design/DESIGN.md`).
- **Marketing site (`site/`, `ghcr.io/salamaashoush/ferricheck-site`)**:
  standalone Vite + React static website for `ferricheck.com`, completely
  decoupled from `web/` (no `FERRICHECK_SITE` mode toggle).
- **Slim multi-target GHCR images**:
  - `ghcr.io/salamaashoush/ferricheck-server` (~45 MB): slim control plane /
    gateway / migrate (no Chromium, ffmpeg, docker, or kubectl).
  - `ghcr.io/salamaashoush/ferricheck-runner` (~220 MB): sandboxed orchestrator
    with `docker`/`kubectl` (no Chromium or ffmpeg).
  - `ghcr.io/salamaashoush/ferricheck-tunnel` (~25 MB): minimal outbound tunnel
    proxy.
  - `ghcr.io/salamaashoush/ferricheck-selfhost` (~1.4 GB): all-in-one single-box
    server with embedded runner, Chromium, axe-core, ffmpeg, and
    `ferridriver v0.9.0`.
  - `ghcr.io/salamaashoush/ferricheck-job`: per-job browser sandbox
    (`Dockerfile.sandbox`) with `ferricheck-sandbox`, `ferridriver v0.9.0`,
    Chromium, Firefox, WebKit, Lightpanda, and axe-core.
