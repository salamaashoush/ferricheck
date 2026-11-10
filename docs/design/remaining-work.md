# Remaining work

The tracker for ferricheck and the ferridriver work it depends on: what has
landed, what is waiting on a decision, and what comes next, in order. Each
item names where the gap lives so it can be picked up cold.

## State

- ferricheck `main` is local only: nothing has been pushed since 2026-10-23,
  so CI has never run on any of the work below. Locally `just check`, the
  web gates and the web e2e (192 specs) pass; the Rust suite runs 826
  tests, server e2e (53) and conformance (6) among them, and all pass with
  a ferridriver from 7a63e2e8 on, which keeps a popup's opener past the
  page handle that opened it.
- ferridriver `main` is ahead of origin by the commits listed under Landed
  (from 164c2cb7 to adb6aace); origin is at 60d7649a, whose CI was red on
  three test fixtures that are fixed locally.
- ferricheck pins ferridriver adb6aace, so ferridriver must be pushed before
  ferricheck's CI can fetch it. The job image is built from that pin.

## Landed

Every feature has been researched and redesigned, one design document each
under `docs/design/`:

- Locations and runners (`locations.md`); projects as the path and one access
  model (`projects.md`); tunnels (`tunnels.md`); browser sessions with replays
  and AI drafts (`sessions.md`).
- Navigation on one sidebar at organization and project level, a project
  switcher in the top bar, organization-level lists across projects, one page
  width at every screen size (`DESIGN.md`).
- Alerts, Variables and Usage as sidebar sections; Settings holds only
  configuration.
- Connected agents with an organization policy, the Account pages,
  `ferricheck login` (loopback and device flow), MCP and API tokens kept
  apart, every MCP tool's scope offered, `run_suite_files` (`agents.md`).
- Suites as objects with their own pages, CI re-attempts that rerun only
  failures, commit status from the CLI; runners below protocol 5 refused
  (`suites.md`).
- Variables and secrets as one model with versions and safe delete, what each
  run read, per-organization data keys with operator key rotation, external
  secret stores (Vault, AWS, GCP, Azure, 1Password) including through a
  tunnel (`variables.md`).
- Alerts: channel pages and health, the delivery log, severity routing and a
  fallback route, escalation plan copies, on-call schedules, paging people,
  acknowledging from email links and from PagerDuty, incident.io and JSM
  (`alerts.md`).
- Incidents and status pages: incident numbers, status reports replacing
  notices, subscribers, postmortems and follow-ups, attaching incidents,
  custom domains, maintenance announcements (`incidents.md`).
- Production foundations: CI with `cargo deny` and `bun audit`, a production
  compose file (Caddy, RustFS), a Helm chart, a Kubernetes pod sandbox,
  backup/restore, disaster recovery, upgrade and key rotation runbooks,
  platform alerts with Prometheus rules and a Grafana dashboard, public pools
  requiring a sandbox, `/metrics` off unless a token or bind is set
  (the self-hosting docs, `web/src/docs/content/self-hosting/`).
- ferridriver follow-ups: CI fixtures fixed (a fake server answering before
  the request, a timing test measuring one run, cookie tests not waiting for
  WebKit's asynchronous write); every browser resolved from ferridriver's own
  cache before Playwright's, by one lookup; `--exit-with-stdin` on `browser
  serve`, `mcp` and `session open`. ferricheck dropped its own proxy
  answerer, Chromium-only loopback handling and per-process watchman for
  them.
- ferridriver gaps closed: `video = "on"` under `[test]`, videos sized from
  the viewport within 800x800, fixtures given `testInfo` or `workerInfo`,
  routes seeing requests the browser's caches would answer, step values
  passed to the page rather than spliced into its source.
- Security review by reviewers who did not build it, every finding fixed:
  - A runner reads a job's files only beneath its directory, by descriptor,
    and writes what it derives only into a directory of its own: a
    sandboxed suite could have had any runner file uploaded as an artifact.
  - Account claims scrub unverified accounts; SCIM tokens cannot outrank
    their creator; a session counts as MFA only where a factor was
    presented or the organization's own SSO vouched; per-account sign-in
    limits; respond links end with their incident; removing a member
    revokes their keys; invitations bind to the invited address.
  - Secret stores are shared with chosen projects, a kept token is resent
    only where it was given and only over https, and the egress client
    checks every address itself, IP literals included, with no proxy from
    the environment; NAT64 and 6to4 are judged by the IPv4 they carry.
  - Credentials and cookies are blanked in HARs and traces, secrets are
    found in form, lowercase-hex, JSON-escaped and URL-safe base64 spellings
    and in binary bodies, every text attachment is redacted, and values are
    redacted before they are cut.
  - Event streams lose reach on group-sync demotion, connect URLs die with
    their minter's access, suite blobs belong to the project that shipped
    them, and the Helm chart runs job pods in a namespace of their own.
- Recording sessions showed a white live view. ferridriver opened a page
  for a browser it connected to with none, left it frozen waiting for a
  debugger, and the runner watched it while the recorder drove a second
  page. ferridriver now resumes that page and hands it to the session, and
  the runner follows the page that loads something. A viewer's clicks and
  keys are read while its frames are still being sent, so a slow link
  costs frames rather than input.
- A suite run whose last two units finished together stayed running, and
  automatic status reports could stay open the same way.
- Sessions made robust for people and agents (2026-11-05), each fix with a
  regression test and a negative control:
  - Frames fit the largest viewer and stop while nobody watches: scrolling
    an article fell from 104 KB a frame and 4.75 MB/s to 65 KB and 2.95
    MB/s at 44.5 frames a second; input reaches the next frame in 7 to 30 ms.
  - The live view follows the tab in use, given input or loaded last by
    anyone (it showed the tab opened last while an agent worked in
    another), lists tabs by title, and the person in control switches them;
    pages written in place (`setContent`) are followed too.
  - Dropdowns open in the viewer, which the screencast never showed;
    modifiers are held, so select-all and Shift+click work, with the
    person's shortcut key sent as `ControlOrMeta`; a click right after Take
    control is no longer dropped; the steps list no longer scrolls the page
    out from under the pointer.
  - A session opened on a device emulates its screen and touch, and the
    person's presses are touches there.
  - Replays log a page's requests once and name pages by title; the header
    counts down the time limit rather than the idle deadline; an ended
    session without a replay says why.
  - A malformed id is a 404, and every refusal of a path, query or body
    carries the error envelope; a `no_capacity` refusal says whether no
    runner is online, none runs sessions or every browser is busy; MCP
    `create_session` waits for a browser as the CLI does, and the CLI
    reports a full plan as `quota_exceeded`.
  - ferridriver's keyboard keeps held modifiers across calls on every
    backend, with the US layout and macOS editing commands shared in
    `ferridriver-types` (b427ea56).
  - ferridriver's recorder matches Playwright's codegen line for line: the
    click into a field, `selectOption` from a select set by script, frames
    (`contentFrame()`), popups (`waitForEvent('popup')`); `fill` types
    through the input domain; a `noopener` popup is paused until its routes
    are on; a served browser's popups become pages of the session host's
    context, whose `input` verb takes the tab a viewer shows; `mcp.browser`
    takes a device and its context options, applied to taken-over pages
    too. A recording therefore follows its tabs and is made on its device.
- Sessions, second pass (2026-11-05), each with a regression test and a
  negative control:
  - A session whose runner dies keeps its replay up to the last
    checkpoint: frames go up in numbered zip segments as they fill and
    the log every 30 seconds, and `runner_lost` attaches what is up. A
    CLI test kills a real runner mid-session and reads the replay.
  - A dropdown inside a frame is offered where the page shows it, chosen
    in the frame, and recorded as `contentFrame()` and `selectOption`.
  - A phone session's frames carry device pixels (1179 by 1977 for an
    iPhone rather than 393 by 659) at the same frame rate: its browser
    draws at the device's scale, the only way Chromium screencasts device
    pixels under emulation.
  - Secrets typed while recording stay out of the steps, the spec, the
    viewers and the replay, sealed per session; Treat as secret while
    recording and after; Use as check saves, maps or types each. Tested
    end to end on ferridriver 6ea884be's `"secrets": "env"` recorder, in
    the server e2e and the web recorder spec.
- Fixed along the way: a runner that said goodbye being marked online again
  by a late call; due browser jobs settling as unrunnable while a restarted
  runner was still detecting browsers; a short session's replay losing its
  first navigation and frame.

- Onboarding and documentation (2026-11-07, `onboarding.md`):
  - Sign-up makes an account; one onboarding screen makes the
    organization with its first project in one request. Until its first
    run an empty project's overview is a setup guide of five steps, each
    done because the thing exists whoever made it, dismissed per person
    and reopened from Find; MCP reads it with `get_project_setup`.
  - Invitations name their address, inviter and projects; an invitee
    signs up without retyping the address and lands in the one project
    they were invited to. Organization slugs no longer take a page of
    the web app (`/device` was the device sign-in page for an
    organization named Device).
  - `/docs` in the web app: Get started, Monitor, Respond, Automate,
    Administer, Reference and Self-hosting, from Markdoc content validated
    at build against the CLI, the MCP tools, the API and the route tree;
    search, Markdown twins and `llms.txt`; the CLI, API, MCP and
    `ferricheck.toml` references generated from the binary and the OpenAPI
    document, which now titles every operation and names its scope.
    `docs/OPERATING.md` and `docs/scripting.md` moved into it.
  - `/api/docs`, blank behind the web app's CSP, redirects to the API
    reference; Scalar is gone.
  - The CLI: `ferricheck init`; every server's `/install.sh` installs the
    release of its own version after checking its checksum; `release.yml`
    builds macOS and Linux on arm64 and amd64 for a version tag.

- First deployment prepared (2026-11-07), proven on Lima VMs of Ubuntu
  24.04 arm64 (the CAX image) against stand-ins for Let's Encrypt (Pebble),
  the SMTP provider (a relay requiring STARTTLS and auth on 587), the
  Storage Box (SFTP-only on port 23), healthchecks.io (its own image) and
  ghcr.io (a registry); the runbook is Deploy on Hetzner in the
  self-hosting docs:
  - `deploy/hetzner`: cloud-init for a control plane host and a runner
    host (users, SSH hardening, ufw, Docker with live-restore, chrony,
    unattended upgrades with a 04:30 reboot, swap, the metadata service
    closed to containers), Hetzner Cloud Firewall rules, and
    `ferricheck-host` (install a deploy bundle, up, a rolling `upgrade` that
    also rolls back and rolls settings, backups, restores). A fresh VM
    provisioned from the user data alone, twice.
  - Backups: pgBackRest archiving WAL every minute and a daily full backup
    (14 days of PITR), restic for a nightly dump and the artifact store,
    both encrypted on the host (the Storage Box held only `Salted__` files),
    each job pinging healthchecks.io and `/fail` on failure. Drill: the
    control plane VM deleted, a new one made from the user data and the two
    env files, `restore-db` to a moment between two changes (Postgres
    stopped before the later commit, through migrations applied after the
    base backup), `restore-files`; the organization, its checks, a sealed
    secret (a check sending it passed), runs and a screenshot (same
    SHA-256) came back, and heartbeats resumed.
  - Upgrades: main to the branch build, the branch build back to the one
    before and forward again, each under a probe of the public URL five
    times a second: 0 errors once Caddy held requests for the restarting
    web app and reloaded its Caddyfile in place (5 502s and 10 seconds of
    refused connections before).
  - TLS from Pebble for the domain and, on demand, for a verified status
    page domain (CNAME checked through `FERRICHECK_DNS_RESOLVER`); an
    unverified name got none.
  - The dead-man's switch: `FERRICHECK_OPERATOR_HEARTBEAT_URL`, pinged
    through the alert outbox when a scheduled run of the operator's
    organization passes. Stopping the runner took the stand-in switch down
    after its period and grace; starting it brought it back.
  - Bugs fixed, each with a regression test or drill and a negative
    control: the compose stack refused to start before a runner existed
    (`DOCKER_GID`); the control plane saw the web app's address for every
    client, sharing one sign-in limit across the internet; runners and
    tunnel agents elsewhere (every private location) were redirected to
    the sign-in page by the web app, in compose and the Helm Ingress; a
    release refused a schema a later one migrated, so no rollback or
    mid-rollout restart was possible; sign-up, invitation and reset emails
    were lost when SMTP was down (now an outbox retrying until links
    expire, with a platform alert); the images were amd64 only; the Intel
    macOS release job asked for a retired runner label.

- Frames of another process in sessions, and the docs' labels
  (2026-11-07), each with a regression test and a negative control:
  - `FERRICHECK_SESSION_BROWSER_ARGS` starts every session's browser with
    operator switches, refusing all but `--site-per-process` at start, so
    none can undo the sandbox, the DevTools token or the egress proxy;
    checks and suites do not get them. An e2e test proves the cross-site
    frame is a target of its own (`Target.getTargets`), then picks its
    dropdown in a live view and a recording. It fails without the switch
    and with the live view's path into another process cut.
  - The API reference's rail named two sections Authentication; the
    operation group is now Accounts and sign-in. Three sidebar titles
    were cut at 1280 (two only as the current page): now Variables and
    environments, Runs not judged and Testing before deploying. Specs
    hold every rail free of repeats and every sidebar label whole.

- Production deploy and its playbooks (2026-11-07), proven on Lima VMs of
  Ubuntu 24.04 arm64 against stand-ins, each with a drill, a regression
  test or both, and a negative control:
  - IPv6 clients: the stack's network has IPv6, so the published ports
    reach Caddy with the client's own address. Before, every IPv6 client
    was the network's gateway (172.19.0.1) in sessions, the audit log and
    the sign-in limits. A release that changes a network's settings now
    takes the stack down and up whole: Compose reconnected running
    containers to a remade network without their service names (502s).
  - `deploy/hetzner/smoke.sh`: the Hetzner control plane installed by
    ferricheck-host on one disposable host, against stand-ins (registry,
    SFTP Storage Box, MinIO for Object Storage and B2, Mailpit, a
    healthchecks recorder): 44 checks from routing and IPv6 to every
    backup and restore and a runaway stopped at its ceiling. CI runs it
    (`smoke` job) on a GitHub Ubuntu 24.04 runner.
  - Deploys from 1Password: `deploy/hetzner/deploy` renders each env file
    with `op inject` straight into the host over SSH, swapped in only once
    whole, after the host confirmed the images are published. The owner's
    local `~/Workspace/ferricheck-ops` holds the templates and a wrapper.
  - An offsite copy: the nightly dump and every artifact, encrypted by
    rclone, to a B2 bucket with object lock and a key without delete;
    `restore-dump` and `restore-artifacts`.
  - Artifacts in Hetzner Object Storage by its virtual-hosted name, RustFS
    staying the compose default; memory ceilings and OOM order for every
    service, Postgres last and jobs first; images for every commit on
    main once its checks pass, and `/install.sh` installing the newest
    release a build contains.
  - Bugs fixed: the storage URL's prefix was ignored (every key at the
    bucket's root); a virtual-hosted endpoint without the bucket addressed
    the bare host; runners' presigned uploads went chunked and S3 refused
    them (411), so every artifact went through the control plane; the
    runbook's dead-man's switch and uptime check watched `/sign-in`, which
    redirects to `/login`.

## Decisions waiting on the owner

- **Behaviour changes from the security fixes**, each the safer default:
  - Agents in organizations that require MFA reconnect once, since existing
    grants have no presented factor.
  - Per-account limits let anyone hold an account out of password sign-in
    for 15 minutes.
  - IdP syncs get 403 on owners from admin-made SCIM tokens, and 400 on
    people outside verified domains.
  - Stores must be shared with a project before its secrets read them, and
    http stores stop reading until moved to https.
  - The old organization-level blob and manifest routes are gone.
- **Push ferridriver, then ferricheck**, and
  watch the first CI run: the test job's disk (test binaries are about 16 GB),
  the `sqlx-cli` install, image pulls for the deploy job, Postgres started
  with `max_connections=300`, and the first cold ferridriver build.
- **Test users on the shared development database.** About 25
  `e2e-17*@example.com` users and organizations were written to it by an old
  e2e fallback on 2026-10-22. Deleting them means writing to that database.
- **Old local scratch containers** from earlier work, no longer used.
- **No CLI release exists.** Production's `/install.sh` answers that its
  build predates every release and installs nothing, so the documented
  install does not work. Cutting the first `v*` tag (`release.yml`) fixes
  it; the muted check `installer: /install.sh installs the CLI` in
  `ops/product` passes once it does, and its incident resolves.
- **AI is not configured in production.** `diagnose_run` and drafts answer
  `not_configured` until the control plane's env has a model key.
- **GitHub Actions is stopped for the private repository** by billing ("recent
  account payments have failed or your spending limit needs to be
  increased"): CI no longer publishes images. Until it runs again, images
  are built on the Mac (colima with Rosetta) and pushed by hand, multi-arch,
  under the commit and `main`.

## Next, in order

1. **The first release tag.** `release.yml` has built nothing yet: only a
   pushed `v0.1.0` proves the Linux and Intel macOS builds on GitHub's
   runners, the upload, and `/install.sh` against real assets (proven
   locally against a stand-in release with the macOS arm64 build, and the
   Linux arm64 musl build in Alpine).
2. **Load proof.** `just load sessions --sessions 200` on runner hosts with
   room (a `cdp` session costs about 365 MiB; 40 were measured), and the soak
   tests on the final build.
3. **First deployment.** Prepared and drilled (Landed); the owner follows
   Deploy on Hetzner, in this order:
   1. Push ferridriver, then ferricheck, and watch CI: the `smoke` job's
      first run on GitHub's runner, then `publish` making the SHA's images.
   2. Accounts: a Hetzner Cloud project of its own, a Storage Box, an
      Object Storage bucket and key, a B2 bucket with object lock and a key
      without `deleteFiles`, Resend's SMTP (an API key for ferricheck),
      healthchecks.io, an uptime service, a ghcr.io token.
   3. Secrets into one 1Password item; fill `<vault>` and `<item>` in
      `~/Workspace/ferricheck-ops/env/*.env.op` and the plain values.
   4. The two servers from the user data (CAX in nbg1 or hel1, where
      Hetzner lists them), SSH config names, DNS `A` and `AAAA`.
   5. ghcr.io login on each host, then `./deploy.sh main-head ferricheck-1`.
   6. Sign up, the `ops` organization on Enterprise, `backup init`.
   7. The location and its key into the item, then the runner's deploy.
   8. The dead-man's switch on `/login`, the healthchecks.io checks, the
      uptime monitor, the first-day checks, the reputation check from the
      runner, and the restore drill on a scratch server.
   Runners in more regions once customers depend on them (Add a region).

## Security hardening left

Lower than anything fixed, each with its design:

- On a runner with `FERRICHECK_ALLOW_PRIVATE_TARGETS`, a job reaches the
  runner's own loopback listeners. Every one requires its own token, so
  nothing is drivable; refusing the runner's own listener addresses in the
  egress policy would close it entirely.
- Behind an operator's upstream proxy the runner checks a name, then the
  proxy resolves it again (DNS rebinding). Hand the proxy the address the
  runner checked rather than the name.
- Docker jobs run as the runner's own uid without a user namespace;
  document rootless or userns-remap runtimes as the hardened setup.
- Kubernetes job pods mount work directories with hostPath, so their
  namespace enforces only `privileged` (warn and audit at `restricted`).
  Moving the work directory to an emptyDir or CSI volume allows `restricted`.
  Pods a deleted runner pod leaves stop at their deadline but are not
  garbage-collected.
- JWT-signed stores (AWS, GCP, Azure, Vault with a role) accept an endpoint
  change without re-confirmation, so a short-lived signed token can be sent
  to a new endpoint by an admin.

## Not yet verified

- From the production deploy work, what only the real accounts show:
  Hetzner Object Storage's own S3 (DeleteObjects, presigned PUTs, the
  `fsn1` signing region; the stand-in was MinIO), B2's object lock and a
  key without `deleteFiles` (whether S3 DeleteObject hides or is refused),
  `op inject` against the real item (a fake `op` echoed fixed values), the
  `smoke` and `publish` jobs on GitHub's runners, `ferricheck-host
  published` against ghcr.io with a private package, IPv6 from a real
  client to a Hetzner server, and whether Cloudflare or Akamai challenge
  the runners' addresses.

From the production foundations work, checked only partly on a laptop:

- gVisor and Kata runtime classes (the local cluster used `runc`).
- KEDA scaling and the ServiceMonitor and PrometheusRule resources (validated
  with kubeconform, never installed).
- A real ACME certificate for a verified status page domain (proven
  against Pebble only).
- The images workflow, which runs only on a tag, now with a native arm64
  job and a manifest of both architectures (actionlint only).
- An amd64 build (the local Linux build was arm64).
- What only the real deployment shows: Hetzner's datasource handing the
  user data over (the drill seeded the same file through NoCloud), the
  `ubuntu-24.04` image name for Arm, the Storage Box's own SFTP on port 23
  with pgBackRest's libssh2 and its host key fingerprint, Let's Encrypt's
  HTTP-01/TLS-ALPN against the real DNS, the SMTP provider's acceptance and
  SPF/DKIM alignment, healthchecks.io's alert reaching the owner, and
  memory under real load on a CAX11 runner.

## Later

- **Contract `oauth_grants.org_id`.** Migration 115 moved a grant's
  organizations to `oauth_grant_orgs`; the column stays, nullable, written
  with the first organization picked, and the `oauth_grants_org_column`
  trigger maps the release before's grants onto the new table. Once no
  replica of that release runs, drop the trigger, its function, the
  column (its foreign key and the `oauth_grants_org` index with it) and
  the write in `api/agents.rs` `approve`.
- **Distribution.** A Homebrew tap for the CLI, fed by the same release
  assets; ferridriver for CI jobs comes from its own installer until then.
- **Docs.** A chart of `check.metric` history (the API has it, the check
  page does not); per-section guides deeper than one page where readers
  ask for them; the docs' own example values picked from a switcher.
- **Features.** Secrets resolved on a private location's own runner, for a
  store no tunnel reaches. AI drafts of status updates and postmortems. SMS
  and voice paging through a metered provider. A warm-floor schedule editor
  for pools (the API has it, the web app does not). GitLab's CI federation
  reads a fixed `FERRICHECK_ID_TOKEN`.
- **Enterprise.** SAML (OIDC SSO, MFA and SCIM exist), custom roles, SLO
  objects with error budgets, a Terraform provider over the OpenAPI document,
  git-only projects that refuse UI edits, data residency, per-key and
  per-organization API budgets.
- **ferridriver capability gaps.** Firefox cannot emulate `colorScheme` or
  `reducedMotion`, and it ignores `permissions: ["notifications"]`. Any
  `permissions` value crashes WebKit on macOS, and WebKit drops
  `ignoreHTTPSErrors`. There is no `clientCertificates`. Firefox reuses a
  stylesheet its document already parsed without a request, so a route
  added later does not see it.
- **Performance.** ferridriver bundles and a long-lived runner taking further
  assignments on stdin; QUIC for tunnels; Firecracker sandboxes; rootless
  Podman tested end to end; disk quotas instead of a sized tmpfs, and a job
  killed for disk or deadline reporting its own failure.
- **Devices and browsers.** Real devices and native apps, the runner on
  Windows, a branded Chrome and Edge version matrix, running from a chosen
  country.

## Known issues

- ferridriver names the screenshot it keeps with `screenshot: "on"`
  `test-failed-attempt1.png` (attachment `screenshot-on-failure`) even for a
  test that passed, so a trial's passing screenshot reads as a failure's.
- A remote ferridriver MCP session's instructions name the runner's local
  artifacts root as a path "to reach a file from outside this server",
  which an agent connected through ferricheck cannot reach.
- Claude Code keeps the tool schemas it listed when a server was first
  added, so after an MCP server gains an argument (`org`) the client keeps
  sending calls without it in the schema until it is re-added; ferricheck
  accepts the argument anyway.
- A browser check's `config.tls` (a private CA to trust, a client
  certificate) is accepted, validated and stored, but the runner never
  applies it: the browser rejects a private CA's certificate
  (`ERR_CERT_AUTHORITY_INVALID`). Design: for Chromium, start the job's
  browser with `--ignore-certificate-errors-spki-list` naming the CA's
  SPKI (it needs `--user-data-dir`, which the job has), and refuse `tls` on
  Firefox and WebKit until ferridriver has client certificates and a trust
  store per context; or refuse `tls` on browser checks until then. The
  owner's call which.

- `ferridriver-types` reads files outside its crate (`include_str!` of
  `packages/ferridriver-test/*.d.ts` and the device descriptors), so
  `cargo vendor` and a crates.io package of it fail to build; git
  dependencies work because the whole repository is checked out. The
  local image builds replaced the git source with a bare clone instead.

- `crates/ferricheck/tests/run.rs` `suites_run_on_the_grid_through_the_cli`
  can exceed the `--timeout 120` it gives the CLI when the whole suite runs
  at once on one machine; it passes alone in a few seconds. The limit is the
  test's own, not the CLI's (3600 seconds by default).
- ferridriver's WebKit `goBack` in `navigation-overlap.test.ts` timed out
  once on macOS CI and never in 180 runs under load locally.
- ferridriver's WebKit `proxy-loopback.test.ts` (three cases) fails in the
  full four-project run on main and passes alone.
- Replays kept before 2026-11-05 name a redirect's hops with one id, so
  their network tab warns about duplicate keys until they expire.
- Something emptied 33 cached suite trees under the runner's default work
  directory (`$TMPDIR/ferricheck-runner/suites/trees`) in one second during
  a full local test run, leaving their folders and markers, along with
  hundreds of other folders in the same temporary directory. The runner
  now rebuilds a tree that lost a file; what deleted them is not known.
  Every test runner shares that default directory, so a sweep racing a
  build is one candidate; giving each test runner its own work directory
  would rule it out.
- ferridriver's napi `browser.test.ts` expects `fill(..., { force: true })`
  to write into a readonly input; it fails on adb6aace and later on CDP and
  WebKit. Force skips the editable check, then the text goes in as
  insertion, which a readonly field refuses. Which behaviour is wanted is
  the owner's call before the test or the fill changes.
- No web e2e plays a video on the run page: the free plan refuses a check that
  keeps video, so the player is covered in a form trial and a suite attempt.
- Once, the first spec on each of the web e2e's two workers waited 60 s for
  `html[data-hydrated]` on a production build just started: the browser had
  asked for 168 modules and 84 never got a response. It came straight after
  the full Rust suite, and six later runs from a cold stack (two full) did
  not repeat it; curl fetching all 168 twice at once from a fresh server got
  every one. Whether the browser or the server held them is not known; the
  traces' network logs are the evidence to start from.
- ferridriver on Firefox (BiDi) names a second download of the same file
  `greeting(1).txt` in `suggestedFilename()`, where the server's name is
  expected. `waits-listen-from-call` asserts on the URL instead.
- A ferridriver script that runs synchronously for a long time holds a
  runtime thread, and any task parked on that thread waits it out. The busy
  specs share a lock so they do not slow the rest of the suite.
- ferridriver's CI ran its test jobs on 2026-11-08 for the first time in
  weeks (a spell check had stopped them at the basics gate). Beyond the
  napi force fill above, three Linux jobs failed: the Rust suite's
  `a_session_host_leaves_the_pages_of_another_apps_context_alone`, and on
  BiDi `page.url() reads a pushState the moment the evaluate that made it
  returns` and `actions > script_press_options` (a timing bound). Not yet
  reproduced locally.
- A ferridriver project whose `browser` block names only the engine runs
  headed: the block's fields are read against their defaults and
  `headless` defaults to false, so the merge turns the run's headless off.
  ferricheck's projects set `headless` in the block themselves. The fix
  is a project block whose `headless` is unset unless written.
- ferridriver projects that differ only in `use.browserName` list one test
  per project but run only the first project's: three projects naming
  chromium, firefox and webkit that way ran one test, where `--list`
  showed three.
