# Run detail: research

Input for `run-detail.md`, the spec of the page someone opens when a check
fails at 3am. Three parts: what ferridriver and the executors can produce and
what ferricheck keeps of it; what other products put on their run pages; and
what capturing more costs, measured rather than estimated.

Sources are ferridriver at `121b09e1` (paths relative to that repository),
ferricheck at `67ba19a`, and public vendor documentation read on 2026-10-17.
Claims about other products carry a marker: **[V]** read in a document or
source file, **[S]** seen in a documentation screenshot, **[I]** inferred.

## Findings that change the plan

1. **Browser check secrets leak into uploaded traces today.** `ferridriver
   test` never applies `[secrets]`: the config is read only under `--debug`
   (`crates/ferridriver-cli/src/commands/suite.rs:68-71`), and nothing in
   `ferridriver-test`, `trace.rs`, `tracing.rs` or `snapshotter.rs` redacts.
   A failing run with `fill(process.env.APP_PASSWORD)` produced a trace
   holding the value in the `fill` action's params, in the DOM snapshot's
   `__playwright_value_` (password inputs included), in console text, in HAR
   request URLs, query strings and headers, in `results.json` and in
   `error-context-attempt1.md`. The runner redacts only what it parses
   (`TestOutcome`, console lines, the log) and uploads `trace-*.zip` as is,
   so every failed browser run since traces were kept has stored its secrets
   in the object store, readable by any member with the viewer role.
   ARCHITECTURE.md's "the runner redacts them from everything it reports" is
   false for artifacts.
2. **The trace already holds everything the page needs**, with one clock.
   Steps (`test.step` as `class: "Test", method: "step"` actions carrying the
   reporter's step id), every browser call and `expect` nested under them
   with start, end, error and call log, screencast frames on the same
   monotonic clock, console and page errors, and HAR entries with real DNS,
   connect, TLS and wait phases on Chromium. The JSON report the runner reads
   has none of the timing: steps carry only title, duration and error.
3. **Recording is nearly free; storing is not.** Five runs each of a
   passing checkout flow: 621 ms with no trace, 637 ms with a full trace,
   657 ms with video. A trace is 0.5 to 10.6 MB and the network bodies are
   most of it. The runner should always record and decide afterwards what to
   upload, which ferridriver's own retain modes cannot express (a sampled
   passing baseline, a cap per incident).
4. **Video and the trace film strip fight over one screencast** on
   Chromium: with both on, the video failed to start (`Screencast is already
   active`). A trace without screenshots plus video works. Video also lost
   the idle tail of a run: a 5.7 s run that spent 5 s waiting for an element
   produced 1.88 s of video, so a video timestamp cannot be mapped to a step
   by offset.
5. **The HTTP executor throws away the evidence of its own failures.** A DNS
   failure, refused connection, TLS error or timeout returns
   `RunDetail::default()`, so the phases that did complete are lost.
   Redirect hops are summed into one `Timings`; the request sent, remote
   address, HTTP version and TLS details other than expiry are never kept.
6. **Retention is not per plan.** `plans.rs` declares 30, 90 and 400 days,
   but maintenance drops partitions by the global
   `FERRICHECK_RETENTION_DAYS`, and artifacts live exactly as long as their
   run rows.

## 1. What exists, what is kept, what is dropped

### Browser checks

The runner writes `ferridriver.toml` with `trace = "retain-on-failure"` and
`screenshot = "only-on-failure"`, runs `ferridriver test --reporter json`,
reads `out/results.json`, and uploads every `.zip`, `.png` and `.webm` under
`out/` (`crates/ferricheck-runner/src/exec/browser.rs`).

**Per action**, in the trace (`crates/ferridriver/src/trace.rs:146-310`):

- `before`: `callId`, `startTime` (monotonic ms), `class`, `method`, `title`,
  `params` (selector, value, options), `pageId`, `parentId`, `stepId`,
  `beforeSnapshot`, `stack` (file, line, column). Kept: no.
- `input`: input snapshot name and the viewport point of a click. Kept: no.
- `after`: `endTime`, `error {name, message}` (`TimeoutError` for deadlines),
  `afterSnapshot`, attachments. Kept: no.
- `log`: call-log lines per action ("waiting for getByText(...)"). Kept: only
  inside the error message.
- `frame-snapshot`: DOM snapshots before, at input, and after every action and
  every page-level `expect`, 2 s cap per capture, stylesheets deduplicated
  (`snapshotter.rs:33-36`). Kept: inside the zip only.
- `test.step` appears as an action with `class: "Test"`, `method: "step"` and
  `stepId` equal to the reporter's step id; browser calls nest under it
  through `parentId` (`crates/ferridriver-test/src/model.rs:943-1004`).
  Page and locator `expect` calls are `class: "Expect"` actions
  (`page.rs:407-440`); value matchers (`expect(x).toBe`) appear nowhere.
- A test failure is also an `error` event with message and stack
  (`worker.rs:2050-2081`).

**Network**, in `trace.network` as HAR `resource-snapshot` entries
(`crates/ferridriver/src/tracing.rs:352-428, 648-933`):

- Request method, URL, headers, cookies, query string, `postData`. Response
  status, status text, protocol (`h2`), headers, cookies, content size and
  MIME type, body as `resources/<sha1>`. `serverIPAddress`, `_serverPort`,
  `_securityDetails` (protocol, subject, issuer, validity), `_monotonicTime`
  (start on the trace clock), `pageref`, `_frameref`.
- Timings on Chromium: `dns`, `connect`, `ssl`, `wait` are real; `send` is
  always 0; `receive` is header receipt, not body download; no `blocked`.
  Firefox and WebKit record no phases: every request lasts 0 ms.
- Missing everywhere: `_failureText` (a failed request is status 0 with no
  reason), `_transferSize`, `bodySize`, `headersSize`, `redirectURL`, cache
  flags, resource type. At most 1000 requests per context (`state.rs:41`).
- Measured: 27 requests on the checkout flow, 139 on a Wikipedia article.
  Four `events.backtrace.io` beacons failed as status 0 with no reason.
  Kept: no.

**Console and page errors**: `console` events with type, text, args and
source location; page errors as `event` with `method: "pageError"`, name,
message and stack (`trace.rs:1129-1141, 1385-1406`). Neither reaches the
JSON report. The runner's `detail.console` is the test process's stdout, not
the page's console. Kept: no.

**Screencast**: JPEG quality 70, at most 800x600, one frame per 200 ms with
an unthrottled 500 ms burst around each action (`trace.rs:1280-1307`).
`screencast-frame` events carry `timestamp` on the action clock, so the frame
nearest any action is a lookup. 14 to 38 frames on the samples, 17 to 46 KB
each. Kept: inside the zip only.

**Screenshots**: `test-failed-attempt<N>.png` at the end of the test, full
page by default, a deliberate divergence from Playwright
(`worker.rs:2575-2588`), and mirrored into the trace as an attachment, so it
is stored twice. On the Wikipedia sample it was 1280x33897 pixels and 7.9 MB.
Mode `on` still names the file `test-failed`. Kept: uploaded, shown as an
image.

**Video**: `[test.video] mode` (not `video = "on"` at `[test]` level, which
fails config parsing although `trace = "on"` works), seven modes like trace,
1280x720 default. JPEG frames piped to an `ffmpeg` subprocess, VP8 WebM when
libvpx is present, else H.264 MP4, 25 fps (`ffmpeg.rs:25-82`); without ffmpeg
on `PATH` there is silently no video. Retain modes buffer every frame in
memory, unbounded, until the test ends (`video.rs:160-226`). Kept: would be
uploaded, never enabled.

**`error-context-attempt<N>.md`**: the error, the aria snapshot the failing
`expect` judged, and 100 source lines either side (`error_context.rs`). Good
input for the AI diagnosis. Kept: no (the runner keeps only zip, png, webm).

**JSON report** (`crates/ferridriver-test/src/reporter/json.rs`): per attempt
`status`, `duration`, `startTime`, `retry`, `error {message, stack,
location}`, `errors`, `stdout`, `stderr`, `attachments`, `steps`. Steps carry
only `title`, `duration`, `error` and children: no start time, id, location
or status, hooks dropped (`json.rs:384-400`). `--reporter blob` is lossless
(step start times, categories, ids). Kept: title, status, duration and error
per test, flattened into `TestOutcome`; steps dropped.

### HTTP checks

`crates/ferricheck-runner/src/exec/http.rs` drives each phase by hand.

- Kept: status, response headers (values redacted), the first 16 KB of the
  body, body size, certificate expiry, DNS, connect, TLS and first-byte times
  summed across redirect hops, assertion results with the actual value.
- Dropped: the request (method, final URL, headers sent, body), each redirect
  hop (URL, status, `Location`, its own phases), remote address, HTTP version
  (the code knows whether ALPN chose `h2`), TLS protocol, cipher, issuer,
  subject and SANs, the download phase (total minus the rest, never stored),
  and every partial timing when the request fails or times out.

### Performance checks

`perf.rs` loads the page under a DevTools trace and analyses it with
`ferridriver-perf`. Kept: Web Vitals, request count and transfer bytes,
failing and informative insights, `trace.json.gz` on every run. Dropped:
`Report.requests` (URL, status, MIME, protocol, transfer bytes, duration,
server response time, render blocking per request), the per-phase `Timing`
struct (pub, not `Serialize`), and the DevTools screenshots in the raw trace,
which would make a load filmstrip.

### TCP and heartbeat

TCP keeps DNS and connect times and loses both on failure, keeping only the
message. A missed heartbeat is a failed run with an error string ("No ping
since ..."); the deadline, period and grace are not recorded. A ping's body
(first 10 KB) becomes the run log; its source address and user agent are not
kept.

### Retries

Each attempt is its own run row with `attempt` and `trigger = 'retry'`
(`engine/record.rs:94-103`); nothing links an attempt to the run it retried
except check, location and time.

### ferridriver-viewer as the parser

`ferridriver_viewer::model::TraceModel::load` (`model.rs:268`) turns a zip
into actions with parent and step ids, timing, errors, logs and stacks,
console, page errors and run errors; `dump::to_json` (`dump.rs:353`) prints
it. Four things stop the page using it as is.

- Screencast frames are counted, not kept (`model.rs:388`).
- Network keeps method, URL, status, MIME type and duration, losing start
  time, phases, sizes, headers and remote address (`model.rs:494-517`).
- Nothing derives `Serialize`.
- The crate depends on the whole `ferridriver` crate, axum, tower-http and
  750 KB of embedded Playwright viewer assets, with no features to trim them.

`model.rs` itself needs only `serde_json` and `zip`. The right home is a
small ferridriver crate, say `ferridriver-trace`, holding the model with
frames, full HAR entries and serde derives, which `ferridriver-viewer` and
ferricheck's runner both depend on. The same crate is the natural place for
a redaction pass over a finished zip.

The embedded viewer can be hosted: assets mounted at `/trace/`,
`index.html?trace=<url>`, `sw.bundle.js` served with `no-cache`, a secure
context for the service worker, and the zip served from the same origin with
range support (`crates/ferridriver-viewer/src/lib.rs:33-67`, `apps.rs:62-88`).

### Upstream work this points at

Proposed for ferridriver, in order of importance:

1. Apply `[secrets]` in `ferridriver test`: action params, call logs, console
   text and args, page errors, HAR URLs, headers, cookies and text bodies,
   DOM snapshot attributes and input values (and never record password input
   values), the JSON report and `error-context.md`; mask filled secret inputs
   in screenshots, frames and video. Until then ferricheck's runner must
   rewrite the zip itself before upload.
2. A `ferridriver-trace` crate as above.
3. HAR completeness: failure text, transfer size, `blocked`, body download
   time, redirect entries linked by `redirectURL`, phases on Firefox and
   WebKit.
4. Video: pad to the end of the test, record the video's start on the trace
   clock, and share one screencast between video and film strip.
5. Small ones: `[test] video = "on"` accepted like `trace`; mode `on`
   screenshots named `test-finished`; the failure screenshot not duplicated
   into the trace; `context.addCookies` before the first page in
   `ferridriver run` fails with `'context-0' not found in this instance`.

## 2. Other products

### What each page has

**Catchpoint** has the densest per-run page, the Record: header with run time,
node and node IPs; summary tiles; step selector; an activity timeline; a
Gantt chart; a waterfall coloured by phase (DNS, connect, SSL, wait, send,
TTFB, download) with Start Render, DOM Load and Onload markers; a request
table with filters [V] https://docs.catchpoint.com/docs/records,
https://docs.catchpoint.com/docs/how-to-read-waterfalls. A red banner names
the failed Playwright verb and line [S]
https://docs.catchpoint.com/docs/2024-12-snow-leopard-release-notes. A
filmstrip at 500 to 2000 ms with an "only changed frames" mode, FCP and LCP
frames bordered [V] https://docs.catchpoint.com/docs/2024-05-lion-release-notes.
Records Compare puts up to four runs side by side, matching requests by URL
and interleaving their waterfall rows [V, S]
https://docs.catchpoint.com/docs/2023-05-eagle-release-notes; runs are picked
by hand [I]. Public share links [V]
https://docs.catchpoint.com/docs/public-waterfalls. No sentence says what
failed and why [I].

**Checkly** is the closest analogue: Playwright checks, locations, retries.
Hero: check name, "Failed at Ireland (eu-west-1)", start time, runner IPv4
and IPv6, then "Seen 6 times since about 6 hours ago in [flags]" and an AI
category chip [S] https://www.checklyhq.com/docs/guides/reading-traces/.
Attempt tabs "Run 8.02s | Retry 1 7.73s | Retry 2 7.88s"; under them View
Trace, Screenshots (n), Video (n), then the error with call log and a code
frame with a caret [S] same page. Checkly hosts the Playwright trace viewer
[V] https://feedback.checklyhq.com/changelog/whats-new-in-july. Per page
navigation: Web Vitals, a "Network & Timing" ribbon, console and network
logs [V, S]
https://www.checklyhq.com/docs/detect/synthetic-monitoring/browser-checks/overview/.
API results: an assertion table with source, property, comparison, target
and actual; tabs for body, headers, query parameters and job log; phases dns,
tcp, firstByte, download with no TLS [V, S]
https://www.checklyhq.com/docs/detect/synthetic-monitoring/api-checks/overview/.
Scheduled runs keep traces and video only on failure [V]
https://www.checklyhq.com/docs/detect/synthetic-monitoring/browser-checks/playwright-support/.
No comparison with the last pass, no redirect chain [I].

**Datadog Synthetics** has the most complete feature list. Hero chips: URL,
steps 11/12, duration, location, device, browser [S]. An AI "Why is this
run failing?" with next-step buttons, labelled not authoritative [V, S]
https://docs.datadoghq.com/synthetics/browser_tests/test_results/. Step rows:
number, status, screenshot thumbnail, action text, pills for errors,
resources and traces, and a duration bar that is red on the failed step [S]
same page. Compare Screenshots: a step rail, "Last passed result" beside
"Current failed result", "View Failed Step", keyboard navigation [S, V] same
page; it only matches runs of the same version, URL, device and browser [V],
so it disappears after an edit [I]. Resources show one duration, no phases
[V]. No video for browser tests; RUM session replay instead [V]
https://docs.datadoghq.com/synthetics/guide/explore-rum-through-synthetics/.
Fast retries are sibling rows [V]
https://docs.datadoghq.com/synthetics/guide/synthetic-test-retries-monitor-status.
API tests: redirect, DNS, TCP, SSL, TTFB, download, with redirect summed and
the rest for the last hop only [V]
https://docs.datadoghq.com/synthetics/guide/api_test_timing_variations/; the
body is kept only when a body assertion failed [V]
https://docs.datadoghq.com/synthetics/api_tests/http_tests/.

**Grafana Synthetic Monitoring** has no run page. The time point explorer
plots one dot per probe per tick, shades the alerting window, and lists each
probe's result on hover [S, V]
https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/analyze-results/visualize-check-execution/.
HTTP logs carry resolve, connect, TLS, processing and transfer [V]
`LogHTTPResponseTimings.tsx` in grafana/synthetic-monitoring-app. A run
cannot be linked [I].

**Better Stack** is incident-centred: acknowledge, comments, grouping. The
failure screenshot is taken "at a slight delay" and never on timeout [V]
https://betterstack.com/docs/uptime/incident-details/. A Playwright script
can label its failure reason through `metadata.json` [V]
https://betterstack.com/docs/uptime/playwright-monitor/. No step list,
waterfall or attempts [I].

**Sentry Replay** is not synthetic monitoring but the best single clock:
player, breadcrumbs, console, network and errors follow one playhead; lists
auto-scroll; a "jump to current" button appears when you scroll away; `?t=`
and `?event_t=` put the moment in the URL [V]
https://docs.sentry.io/product/session-replay/replay-details/,
`useInitialTimeOffsetMs.tsx`, `jumpButtons.tsx` in getsentry/sentry.

**Playwright Trace Viewer** is what users already know: film strip on top,
actions on the left, Action / Before / After DOM snapshots in the middle,
tabs for Locator, Call, Log, Errors, Console, Network, Source and Attachments
[V] https://playwright.dev/docs/trace-viewer. It selects the failed action
when nothing is selected (`model.failedAction()` in `workbench.tsx`) [V];
dragging across the film strip filters actions, console and network [V].
Its network tab has no phases or bars [V] `networkTab.tsx`. The HTML report
shows attempts as tabs [V] `testCaseView.tsx`. CI's usual `on-first-retry`
means the first failure has no trace [V]
https://playwright.dev/docs/trace-viewer-intro.

### Patterns to take

1. Open on the failure: the failed step selected, its evidence open
   (Playwright).
2. A verdict hero with blast radius: status, location, time, then "failing
   in 2 of 3 locations since 03:12, 7 runs" (Checkly).
3. Error with a code frame: expected and received, call log, source lines
   with a caret (Checkly).
4. Step rows as a small Gantt: thumbnail, action, evidence counts, duration
   bar, red when failed (Datadog).
5. One clock across media, steps, console and network, with "jump to
   current" (Sentry).
6. A range on the film strip filters everything (Playwright).
7. Before / after for the selected step, click point marked (Playwright).
8. A waterfall coloured by phase with page milestones (Catchpoint).
9. Last pass against this run, step by step (Datadog).
10. Requests matched across runs (Catchpoint).
11. Attempt tabs with status and duration (Checkly, Playwright).
12. An assertion table with target and actual (Checkly).
13. One tick across locations (Grafana).
14. View state in the URL: step, attempt, request, time (Sentry).
15. Previous and next run from inside the run (Grafana).

### Gaps nobody fills

- **Diff against the last pass** that survives an edit: step status,
  duration delta, screenshot, and requests that are new, missing or changed.
  Datadog compares screenshots only and only within one version; Catchpoint
  makes you pick runs.
- **Media synced to steps on the hosted page.** Every synthetic vendor
  delegates to the Playwright viewer, RUM replay, or nothing.
- **Phase timings for browser-check requests**, outside Catchpoint.
- **Redirect chains.** Nobody shows the hops.
- **Attempts compared**, not listed: "all 3 attempts failed at step 3 with
  the same error".
- **One tick across locations**, side by side, with where they diverged.
- **Deterministic failure classification** (DNS, TLS, refused, timeout before
  first byte, selector not found, assertion mismatch, 5xx on the document)
  rather than an AI guess with a disclaimer.
- **Evidence from the first failure**, not from the first retry.
- **A deep link from the alert to the failing step, attempt and request.**
- **Visible redaction**: nobody marks where a secret was removed.

## 3. Cost

### Measured sizes

Chromium through ferridriver at `121b09e1` (debug build), from this machine
over a home connection, failing variants unless noted. The samples bracket
the range: a small app (saucedemo.com: log in, add to cart, check out, 27
requests, 5.7 s) and a heavy page (a Wikipedia article, scrolled, 139
requests, 9.3 s).

Checkout flow:

- Trace with film strip, snapshots and bodies: 676 KB (passing: 648 KB).
  Inside: `trace.trace` 146 KB, of which DOM snapshots 130 KB;
  `trace.network` 74 KB; 20 JPEG frames 332 KB; bodies 704 KB
  uncompressed.
- Trace without film strip: 487 KB.
- Video, 1280x720 VP8: 140 KB (1.88 s of video for a 5.7 s run); 800x450:
  101 KB.
- Failure screenshot, PNG, 1280x752: 42 KB.
- Compact detail (actions, network entries without bodies or headers,
  console) as JSON: 12.4 KB, 2.9 KB gzipped.

Wikipedia:

- Trace: 10.6 MB. Bodies 10.5 MB uncompressed, of which the duplicated
  failure screenshot is 7.9 MB; `trace.trace` 1.97 MB; `trace.network`
  586 KB; 38 frames 1.76 MB. Without the film strip: 8.8 MB.
- Failure screenshot, full page, 1280x33897: 7.9 MB.
- Video, 720p, 10.7 s: 798 KB, about 75 KB per second while scrolling.
- Compact detail: 51 KB, 7.1 KB gzipped.

Performance traces, uploaded on every run today: 348 KB gzipped for the
saucedemo home page, 1.0 MB for the Wikipedia article.

Overhead of recording, five runs each of the passing checkout flow: no trace
621 ms, trace 637 ms, video 657 ms.

### What that means at our intervals

Runs per day per location: 144 at 10 minutes (free, browser), 1440 at 1
minute (team), 2880 at 30 seconds (enterprise). Take a team-plan browser
check every minute from three locations: 4320 runs a day, 389k runs inside
90 days.

- Full trace on every run: 2.8 GB a day for the checkout flow, 46 GB for the
  heavy page; 250 GB to 4 TB per check retained. Not viable.
- Video on every run: 0.6 to 3.4 GB a day. Not viable either.
- Compact detail on every run, gzipped: 13 to 31 MB a day, 1.1 to 2.7 GB per
  check over 90 days. Too much for the runs table as jsonb; fine as an
  object, and the step summary alone (titles, status, timings) is under 1 KB.
- Evidence on failure only, at a 1% failure rate: 43 failures a day, 30 MB
  to 0.5 GB a day per check. But during an outage every run fails: 4320
  failures a day at 0.7 to 11 MB is 3 to 47 GB, so failures need a cap.

### Policy this suggests

- **Always**: the step summary in the run row (status, timings, failing step
  and request, error class), small enough for the hot path to ignore.
- **Always, as an object**: compact detail (steps, actions, network
  metadata, console, page errors), gzipped, a few KB, read only by the run
  page. One PUT per run.
- **On failure**: trace, video, failure screenshot, per-step frames. Capped
  per incident and location: the first three failing runs in full, then one
  every ten minutes, so an outage costs a bounded amount.
- **Sampled passing baseline**: one full capture per check and location per
  hour, so "compared with the last pass" always has screenshots and requests
  to compare against.
- **Never**: response bodies of images, fonts and media in the trace kept
  long term; full-page PNG failure screenshots (viewport, WebP, about 40 KB).
- **Retention by plan for artifacts**, shorter than run rows: run rows keep
  the plan's days; heavy artifacts keep, say, 7, 30 and 90.

### Limits and storage

- Upload: `MAX_ARTIFACT` is 64 MiB per file (`api/runner.rs:24`). The
  largest measured file is 10.6 MB; a 60 s run at 75 KB/s of video is 4.5 MB.
  A per-run total cap is needed, not a larger per-file one.
- Video seeking needs range requests: `object_store` supports ranged gets on
  both the local filesystem and S3, and the artifact route currently streams
  whole objects with no `Accept-Ranges`.
- fs works for one control plane; several replicas need S3 or a shared
  volume. With S3, expiry can be a bucket lifecycle rule per prefix (for
  example `ttl/30/...`) rather than a sweep; on fs the maintenance loop
  deletes by the same prefix and the run id's timestamp.
- At S3 Standard list price (USD 0.023 per GB-month and 0.005 per thousand
  PUTs at the time of writing), the capped policy above stays under a dollar
  per check per month for the team example. Most of that is the 130k PUTs of
  compact detail. An always-on trace would cost 6 to 90 dollars per check
  per month in storage alone.
