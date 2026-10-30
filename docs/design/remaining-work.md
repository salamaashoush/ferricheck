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

## Next, in order

Visual regression testing, the capability matrix (`docs/capabilities.md`)
with its conformance tests, and the robustness pass (CI, e2e stack, toasts,
hydration, load and soak tests in `OPERATING.md` Capacity) have landed.
What follows is taken one piece at a time.

Projects are being rebuilt in five phases (`projects.md`, Phases). The
first, one access model, has landed; the project as an API resource, the
web on the project path, lifecycle, and inheritance and aggregates come
next, in that order.

1. **ferridriver fixes the capability matrix found.** The API refuses the
   combinations that cannot work today; lift each refusal as its fix lands.
   The known defects below that live in ferridriver belong here too.
   - Firefox cannot emulate `colorScheme` or `reducedMotion`
     ("BiDi/Firefox does not support `colorScheme` emulation").
   - Firefox ignores `permissions: ["notifications"]`; the state stays
     "prompt".
   - Any `permissions` value crashes WebKit on macOS (webkit-2380, a
     segfault and then "transport closed").
   - `ignoreHTTPSErrors` is dropped on WebKit.
   - There is no `clientCertificates`, so a browser check's `tls` settings
     are stored but never applied.
   - Videos are not sized to the viewport, so device emulation records grey
     padding.
   - `video = "on"` as a plain string under `[test]` fails to parse.
   - Functions passed to `defineFixtures` do not get `testInfo` as their
     third argument.
2. **Enterprise.** Not yet built, from
   `platform/reliability-agents-enterprise.md`:
   - SAML (OIDC SSO, MFA and SCIM exist);
   - custom roles (project roles exist);
   - secrets from a customer's vault (HashiCorp Vault, AWS Secrets Manager)
     and rotation of `FERRICHECK_SECRET_KEY`;
   - SLO objects with error budgets (availability reports exist);
   - a Terraform provider over the OpenAPI document;
   - git-only projects that refuse UI edits;
   - data residency by region;
   - per-key and per-organization API budgets (confirm what exists first).
3. **Kubernetes.** A compose file that runs the whole stack, a Helm chart
   (control plane replicas with `FERRICHECK_INTERNAL_URL` per pod, runners
   scaled by KEDA on `ferricheck_pool_desired_workers`, tunnel agents), and
   a Kubernetes sandbox backend behind `sandbox::Backend`: a pod per job
   with a gVisor or Kata `RuntimeClass`, a NetworkPolicy that allows only
   the egress proxy, and limits from the job's requirements.
4. **Design-system pass over every page** against `DESIGN.md`: one
   header, table, filter bar, empty state and confirmation pattern; status
   vocabulary; microcopy (server error messages reach the UI in lower case,
   for example "a variable with that name already exists"); keyboard and
   focus; screenshots of every page at 1280 and 1600 wide.
5. **Devices and browser matrix.** No real devices or native apps (iOS
   is Simulator Safari through Appium, Android is emulator Chrome); the
   runner is not verified on Windows; no branded Chrome and Edge version
   matrix; no "run from country X" exits.

## Known defects

- **Server messages mark names with backticks** (`` `{name}` must be a name
  like BASE_URL ``), which the web shows literally. The project messages
  are plain text now; the rest, and the tests and specs that quote them,
  follow in the design-system pass.

- **ferridriver ignores test files under any directory named `target`**,
  so a work directory there breaks the sandbox; the tests use
  `data/sandbox-tests`.
- **ferridriver's `page.route` misses requests the memory cache
  answers.** Playwright disables the cache while a route is set
  (`Network.setCacheDisabled` on Chromium, `network.setCacheBehavior` on
  BiDi, `Network.setResourceCachingDisabled` on WebKit); ferridriver does
  not, so a route set after a page's scripts were loaded never sees them.
  `web/e2e/hydration.test.ts` loads its slow page in a fresh context to get
  past it.
- **The same quoting bug `fill` had lives elsewhere in ferridriver.** The
  MCP steps' `select_option` (`actions::select_option`) and the BDD storage
  steps (`ferridriver-bdd/src/steps/storage.rs`) paste values into a
  single-quoted literal escaping only quotes, so a line break ends it.
  Embed them as JSON, as `fill` now does.
- **A runner killed outright leaves its sessions' browsers running** until
  a runner starts again on its work directory and sweeps them; a runner
  replaced on a fresh machine or directory never does. Ending, timing out
  and failing over a session all close its browser (`e2e.rs`,
  `no_browser_outlives_its_session`). `ferridriver browser serve` and
  `mcp` could exit when their parent goes (a pipe on stdin the runner
  holds), so nothing depends on a restart.
- **`ferricheck session open` gives up on the first refusal.** Admission
  answers `429 no_capacity` with `Retry-After` while a pool is busy; the
  CLI should ask again within `--timeout`, as the web e2e spec now does.
- **No web e2e plays a video on the run page.** The free plan refuses a
  check that keeps video, so `video.test.ts` covers the player in a form
  trial and a suite attempt only.
- **Two hundred concurrent sessions are not measured.** A `cdp` session
  costs about 365 MiB on the machine in `OPERATING.md` (Capacity), so 200
  need around 75 GiB across the runners; the load test ran 40. Run
  `just load sessions --sessions 200` on runner hosts with the room.
- **CI.** The workflow's fixes (disk, debug info, the cached ferridriver,
  the pin check) are proven only locally, by a Linux build of the test
  binaries and `actionlint`; the first run after pushing confirms them.
  ferridriver `ed89252d` has to be pushed first, or CI cannot fetch it.
