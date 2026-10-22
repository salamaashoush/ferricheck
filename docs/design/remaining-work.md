# Remaining work

What is left after the grid build (`grid/README.md`, steps 1 to 7) landed:
monitors, CI suites, browser sessions and tunnels on one queue, with OIDC
for CI, autoscaling signals, metering and sandboxed public pools. Each
item names where the gap lives so it can be picked up cold.

## Decisions waiting on the owner

- **WebKit loopback through a proxy on macOS.** ferridriver branch
  `proxy-loopback` (two commits, not merged) sends loopback through a
  configured proxy on Chromium and Firefox, matching Playwright, and lets
  `ferridriver browser serve --proxy` answer proxy credentials. Playwright's
  macOS WebKit build dials loopback directly whatever the proxy says, so the
  branch marks those cases `test.fixme`. Choose between keeping a red test,
  intercepting loopback requests on WebKit pages that have a proxy (touches
  caching, WebSockets and route order), or documenting the platform limit
  some other way. Once merged: bump ferricheck's pin, drop the runner's
  Chromium-only `<-loopback>` handling and its own proxy credential
  answerer for sessions in favour of `browser serve --proxy`.
- **The embedded runner's pool stays `process`.** `serve --embedded-runner`
  registers the public `local` pool and is allowed to run customer code
  without a sandbox, with a startup warning (`embedded::register` in
  `crates/ferricheck/src/main.rs`). Forbidding it makes sandboxing mandatory
  for single-binary installs and breaks `just serve` and the web e2e as
  they stand.
- **`11.0.0.1` in `crates/ferricheck-core/src/tunnel.rs`** tests the edge
  just outside `10.0.0.0/8`; the private-content check flags it as a
  public address and no allowed address can stand in for it.

## Grid follow-ups

- **ferridriver bundles and a long-lived runner** (design changes 8 and 9):
  `ferridriver bundle`, `test --from-bundle` with a path-independent
  bytecode cache key, and a `test` mode taking further assignments on stdin,
  so a suite unit stops paying start-up per unit.
- **QUIC for tunnels.** WebSockets carry everything; measured about 8 ms to
  open a connection with 50 opening at once and 726 MiB/s on one stream
  (debug build, one machine, two replicas).
- **Firecracker sandboxes.** `sandbox::Backend` is the seam; only the
  Docker/Podman CLI backend exists. Rootless Podman shares the code path but
  has not run the tests, and its user-ID mapping is left at defaults.
- **Sandbox limits.** Disk is bounded by a sized tmpfs and a 2-second scan
  of the job directory, not a filesystem quota. A job killed for disk or
  deadline reports a platform error ("ended by a signal") rather than its
  own failure. Performance, accessibility and explore jobs take the sandbox
  path without a sandbox-specific e2e test.
- **Sessions.** ferridriver's session protocol scripts are not reachable
  from outside the live view, and `explore` jobs have not folded into
  sessions.
- **Operating pools.** Warm-floor schedules are set through the API only
  (`PATCH` on a location); the web app has no editor. The CLI's GitLab
  support reads a fixed `FERRICHECK_ID_TOKEN` variable.
- **Docs.** OPERATING.md says browser checks do not run on arm64, but the
  arm64 job image runs Chrome; check and correct it.

## Reliability, agents and enterprise

`platform/reliability-agents-enterprise.md` holds the research and the
gap list; work through what it recommends that is not yet built, starting
with verdicts that say whose fault a failure was, quorum across locations,
and secrets backends.

## Known defects

- **Hydration race in the web e2e.** `settings.test.ts` "an API key says
  when it expires" fails about one run in five: the spec fills the name
  before React hydrates, hydration resets the form state, and submit reports
  an empty name while the input shows the text. Fix the wait in
  `web/e2e/support.ts` (or the form's initial state), not the assertion.
- **Toasts cover form actions.** Sonner toasts stack bottom right, over
  `FormSection` actions; two specs press keys to get past them. Move the
  toaster or show save errors inside the form.
- **`run-detail.test.ts` hard-codes `origin: http://localhost:3000`** on
  its API writes, so it fails against a web server on any other port.
- **The web e2e fallback writes to whatever `DATABASE_URL` it names.**
  `web/e2e/ferridriver.toml` starts a control plane on
  `localhost:5433` when nothing answers on 8080. It should refuse to start
  without an explicit database.
- **The built web server fixes its `/api` target at build time**
  (`FERRICHECK_API_URL`), so the e2e build has to be made with it set.
- **ferridriver `fill()` breaks on multi-line text**; the tunnels spec
  works around it.
- **ferridriver ignores test files under any directory named `target`**,
  so a work directory there breaks the sandbox; the tests use
  `data/sandbox-tests`.
- **CI.** The `rust` job failed on 2026-10-18 in
  `browser_checks_run_through_ferridriver` (`tests/e2e.rs:531`); confirm the
  run for the current `main` is green.
