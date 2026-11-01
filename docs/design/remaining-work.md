# Remaining work

The tracker for ferricheck and the ferridriver work it depends on: what has
landed, what is waiting on a decision, and what comes next, in order. Each
item names where the gap lives so it can be picked up cold.

## State

- ferricheck `main` is local only: nothing has been pushed since 2026-10-23,
  so CI has never run on any of the work below. Every gate passes locally:
  `just check`, the Rust suite (753 tests), the web gates and the web e2e
  (154 specs).
- ferridriver `main` is pushed (60d7649a). Its CI run for that commit was
  still in its test matrix when work stopped; check it first (see
  ferridriver below).
- ferricheck pins ferridriver 9d170cb4, behind ferridriver `main`.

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
  (`OPERATING.md`).
- Fixed along the way: a runner that said goodbye being marked online again
  by a late call; due browser jobs settling as unrunnable while a restarted
  runner was still detecting browsers; a short session's replay losing its
  first navigation and frame.

## Decisions waiting on the owner

- **Push ferricheck.** Push ferridriver first (done), then ferricheck, and
  watch the first CI run: the test job's disk (test binaries are about 16 GB),
  the `sqlx-cli` install, image pulls for the deploy job, Postgres started
  with `max_connections=300`, and the first cold ferridriver build.
- **Test users on the shared development database.** About 25
  `e2e-17*@example.com` users and organizations were written to it by an old
  e2e fallback on 2026-10-22. Deleting them means writing to that database.
- **Old local scratch containers** from earlier work, no longer used.

## Next, in order

1. **ferridriver follow-ups.**
   - Confirm CI on 60d7649a is green, including the macOS `e2e-webkit` job.
     The four proxied-loopback specs expect what Playwright's own tests
     expect; on macOS 27 Playwright's WebKit build itself proxies loopback
     only some of the time, which is accepted while ferridriver matches
     Playwright.
   - Headless Chromium resolution checks Playwright's browser cache before
     ferridriver's own, so whatever Playwright last installed on the machine
     changes the browser ferridriver runs. Prefer ferridriver's own cache.
   - Bump ferricheck's ferridriver pin to the latest `main`, then drop the
     runner's Chromium-only loopback handling and its own proxy-credential
     answerer for sessions in favour of `browser serve --proxy` and
     `--proxy-bypass`.
2. **Security review** by someone who did not build it: authentication (the
   OAuth server, CLI login, SSO, SCIM, respond links), egress and private
   addresses, the Docker and Kubernetes sandboxes, secrets and external
   stores, and guest and viewer access across every section.
3. **Onboarding and customer documentation.** A first-run flow (create a
   project, write the first check, invite people, connect CI or an agent) and
   a public documentation site: guides, the CLI and API reference, MCP setup.
4. **Load proof.** `just load sessions --sessions 200` on runner hosts with
   room (a `cdp` session costs about 365 MiB; 40 were measured), and the soak
   tests on the final build.
5. **First deployment.** The cheapest reliable setup: one Hetzner ARM server
   running the production compose file, off-machine backups to a Storage Box,
   an SMTP provider on port 587 (Hetzner blocks 25), Cloudflare DNS in front,
   and an external dead-man's switch watching ferricheck itself. Runners in
   two more regions once customers depend on it.

## Not yet verified

From the production foundations work, checked only partly on a laptop:

- gVisor and Kata runtime classes (the local cluster used `runc`).
- KEDA scaling and the ServiceMonitor and PrometheusRule resources (validated
  with kubeconform, never installed).
- A real ACME certificate for a verified status page domain.
- The images workflow, which runs only on a tag.
- An amd64 build (the local Linux build was arm64).

## Later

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
  `ignoreHTTPSErrors`. There is no `clientCertificates`. Videos are not sized
  to the viewport, and `video = "on"` under `[test]` fails to parse.
  `defineFixtures` functions do not get `testInfo`. `page.route` misses
  requests the memory cache answers. The MCP `select_option` and the BDD
  storage steps paste values into a single-quoted literal.
- **Performance.** ferridriver bundles and a long-lived runner taking further
  assignments on stdin; QUIC for tunnels; Firecracker sandboxes; rootless
  Podman tested end to end; disk quotas instead of a sized tmpfs, and a job
  killed for disk or deadline reporting its own failure.
- **Devices and browsers.** Real devices and native apps, the runner on
  Windows, a branded Chrome and Edge version matrix, running from a chosen
  country.

## Known issues

- `crates/ferricheck/tests/run.rs` `suites_run_on_the_grid_through_the_cli`
  times out when the machine is heavily loaded: the CLI gives up following a
  run after about two minutes. It passes alone in a few seconds.
- A runner killed outright leaves its sessions' browsers running until a
  runner sweeps them; ferridriver's `browser serve` and `mcp` could exit when
  their parent goes, so nothing depends on a sweep.
- No web e2e plays a video on the run page: the free plan refuses a check that
  keeps video, so the player is covered in a form trial and a suite attempt.
