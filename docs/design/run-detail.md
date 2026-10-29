# Run detail

The page someone opens when a check fails at 3am, and the data behind it.
`run-detail-research.md` holds the inventory, the competitor study and the
measured costs this spec is built on.

## What the page answers

In this order, and above the fold at 1440x900:

1. **What failed, in one sentence.** "Step 3, check out: getByText('Order
   confirmed') was not visible after 5.00 s." Not a stack trace.
2. **Where and since when.** "Failing in Frankfurt and Sydney since 03:12
   (7 runs). Virginia passed at the same time."
3. **What changed since it last passed.** "Last passed 03:08. Steps 1 and 2
   took the same time; step 3 took 0.31 s then. The request to /checkout
   now answers 500."
4. **The evidence for that sentence**, already open: the failing step's
   screenshot, its call log, the source line, the request that failed.

Everything else (the full step list, the waterfall, console, headers, the
trace) is one scroll or one click away and never in the way of those four.

## Data model

### Wire and storage

`RunDetail` stays the one type the runner reports and the API returns. It
grows typed fields; nothing existing is removed, so every stored run still
deserializes. Two parts of a run are too large for the runs table and move
to the object store, read only by the run page:

- **In the run row** (`runs.detail`, jsonb, target under 16 KB): verdict,
  steps with their actions, assertions, the HTTP exchange without bodies past
  the preview, timings, Web Vitals, insights, the first 200 console entries
  and page errors, counts.
- **In `detail.json.gz`** (an artifact like any other): the network log with
  headers, the full console, perf request lists. A few KB gzipped. Served by
  a typed endpoint so the web app gets generated types for it.

The run list queries do not select `detail` today and keep not doing so; the
new columns below are small and fixed-size.

### Types (`ferricheck-core::protocol`)

New fields on `RunDetail`, all `#[serde(default, skip_serializing_if)]`:

```rust
pub struct RunDetail {
  // existing: assertions, timings, response, tests, console, web_vitals,
  // insights, snapshot, log
  pub verdict: Option<Verdict>,
  pub steps: Vec<Step>,
  pub exchange: Option<HttpExchange>,   // HTTP: request, hops, TLS
  pub page_errors: Vec<PageError>,
  pub counts: Option<Counts>,           // requests, failed requests, console errors
  pub heartbeat: Option<HeartbeatMiss>,
}

/// A deterministic reading of the evidence, computed where the evidence is.
pub struct Verdict {
  pub kind: FailureKind,
  /// The sentence the hero shows; secrets already redacted.
  pub summary: String,
  pub step_id: Option<String>,
  pub action_id: Option<String>,
  pub request_id: Option<String>,
  pub expected: Option<String>,
  pub received: Option<String>,
  pub line: Option<u32>,                 // line in the check's script
  /// What the page showed instead, from the aria snapshot ferridriver writes
  /// to `error-context.md` on failure: its first heading, or the text nearest
  /// the failing locator.
  pub observed: Option<String>,
}

pub enum FailureKind {
  Dns, Connect, Tls, Timeout, HttpStatus, Assertion, ElementNotFound,
  Navigation, ScriptError, PageCrash, Budget, HeartbeatMissed, Runner,
}

pub struct Step {
  pub id: String,                // reporter step id, `test.step@2`
  pub title: String,
  pub category: StepCategory,    // step, hook, action, expect
  pub status: StepStatus,        // passed, failed, skipped, interrupted
  pub start_ms: u32,             // from the run's start
  pub duration_ms: u32,
  pub line: Option<u32>,
  pub error: Option<StepError>,  // message, call log, page snapshot
  pub frame_before: Option<Frame>,
  pub frame_after: Option<Frame>,
  pub children: Vec<Step>,       // browser calls and expects, then nested steps
}

/// A film-strip JPEG inside one of the run's trace artifacts.
pub struct Frame { pub trace: String, pub entry: String, pub at_ms: u32, pub width: u32, pub height: u32 }
```

The failing action's error is the full message (expected, received, call
log), taken from the trace's `error` event when the action's own `after`
error holds only the first line, as it does for `expect`. The aria snapshot
from `error-context.md` is kept on the failing step as `page_snapshot`.

`Step.children` holds the trace's actions with a human title ("Fill
"standard_user" into getByPlaceholder('Username')"), the selector rendered as
a locator, `frame_before` and `frame_after`. A test without `test.step` gets
one synthetic step per test, so every browser run has the same shape.
`TestOutcome` stays and keeps being filled for older readers.

```rust
pub struct HttpExchange {
  pub request: HttpRequest,        // method, URL, headers sent, body preview, all redacted
  pub hops: Vec<HttpHop>,          // one per request, redirects included
  pub tls: Option<TlsDetails>,     // protocol, cipher, subject, issuer, SANs, validity
}

pub struct HttpHop {
  pub url: String,
  pub status: Option<u16>,         // None when the hop failed before a response
  pub http_version: Option<String>,
  pub remote_address: Option<String>,
  pub location: Option<String>,
  pub timings: Timings,            // gains download_ms
  pub headers: Vec<(String, String)>,
  pub error: Option<String>,       // the phase that failed and why
}

pub struct NetworkEntry {          // in detail.json.gz
  pub id: String,
  pub method: String,
  pub url: String,
  pub status: u16,                 // 0 when it failed
  pub failure: Option<String>,
  pub mime_type: String,
  pub size_bytes: u64,
  pub start_ms: u32,
  pub phases: RequestPhases,       // dns, connect, tls, wait, receive; None when unknown
  pub protocol: Option<String>,
  pub server_ip: Option<String>,
  pub step_id: Option<String>,
  pub request_headers: Vec<(String, String)>,
  pub response_headers: Vec<(String, String)>,
}
```

`console` changes element type from `String` to `ConsoleEntry { at_ms,
source: page | script, level, text, location }`. It deserializes from a bare
string as `{ source: script, level: log, text }`, so stored runs read as
before, and always serializes the struct.

`Artifact` gains `kind` (trace, video, screenshot, perf_trace, detail,
error_context, log), `expires_at`, and for screenshots `step_id`. Old rows
deserialize with `kind` inferred from the content type and no expiry.

### New columns

`runs.retry_of uuid` (the run an attempt retried; null for first attempts,
filled for new runs only), `runs.check_version integer` (so a comparison can
say "the check was edited since"), and `jobs.retry_of uuid` carrying it
from the engine to the retry's run. No index beyond `runs_check`, which
already orders a check's runs.

### API

- `GET /runs/{id}` unchanged in shape, richer `detail`.
- `GET /runs/{id}/network` returns `NetworkLog { entries, console }` from
  `detail.json.gz`; 404 when the run has none (older runs, expired).
- `GET /runs/{id}/context` returns what the hero and the comparison need,
  computed on the server so the rules are tested in Rust:
  - `streak`: failing since, consecutive failures at this location, open
    incident;
  - `lastPass`: the last passed run at this location (and its detail), its
    check version;
  - `diff`: steps (status, duration delta), requests new, missing and changed
    status (matched by method plus URL without query), HTTP status, headers
    added, removed and changed (ignoring `date`, `age`, request ids and rate
    limit counters), body changed, timings delta per phase;
  - `siblings`: the same check at other locations within half an interval of
    this run, with status, duration and verdict;
  - `attempts`: this run's retry chain;
  - `neighbours`: previous and next run ids at this location.
- `GET /runs/{id}/artifacts/{name}` adds `Accept-Ranges` and answers `Range`
  with 206, using `object_store`'s ranged get, so video seeks.
- `GET /runs/{id}/artifacts/{name}/entries/{entry}` streams one entry (a
  film-strip JPEG) out of a trace artifact, the entry name percent-encoded:
  the server reads the zip's central directory (a ranged read of the tail)
  and the entry (stored uncompressed), so frames cost no extra uploads or
  storage and expire with the trace.
- `/trace/*` serves the Playwright trace viewer assets, same origin, so the
  page embeds `/trace/index.html?trace=<artifact URL>` in an iframe.

`just openapi` regenerates the web types; nothing in the page is typed by
hand.

### Where the trace is parsed

On the runner. It has the zip on local disk, it must rewrite the zip anyway
to redact it, and it is the only place that knows the secrets. The server
never opens a trace except to stream a frame. Parsing comes from the
`ferridriver-trace` crate (below).

## Capture

### What the runner does

1. Always run ferridriver with the trace on (snapshots, screencast, sources)
   and the screenshot off: recording costs about 16 ms on the sample, and
   the trace is where every step timing comes from. Video on only when the
   policy might keep it, with the trace's screencast off (one screencast per
   page, see below).
2. Parse the trace into `steps`, `verdict`, the network log, console and
   page errors; redact all of it.
3. Decide what to keep from the job's `CaptureDirective` and the outcome.
4. Rewrite the trace zip with secrets replaced, password input values
   blanked, the duplicated failure screenshot dropped, and response bodies of
   images, fonts and media removed (a 10.6 MB trace becomes about 2 MB).
5. Upload `detail.json.gz` always, the trace and video when kept, and a
   viewport screenshot as WebP from the last frame when failed.

### Policy

Per check, `capture: { trace, video }`, each one of `always`, `on_failure`,
`on_retry` (attempts after the first), `never`. Defaults: trace
`on_failure`, video `never`. Plans:

- Free: trace `on_failure` or `never`; video unavailable; artifacts kept 7
  days.
- Team: any mode except `always` for video; artifacts kept 30 days.
- Enterprise: any mode; artifacts kept 90 days.

Run rows keep their summary for the server's `FERRICHECK_RETENTION_DAYS`,
which drops whole monthly partitions and so stays one number for every
organization; it should be at least the longest plan's. The step summary
and verdict live in the row, so an old run keeps its story after its media
expired, and the artifact list says when each file went.

The control plane turns the policy into a `CaptureDirective` on each job,
because only it knows two things:

- **Outage cap.** After three failures with kept artifacts at one location
  within an incident, keep one every ten minutes. An outage costs a bounded
  amount, and the first failure always has full evidence.
- **Baseline.** At most once an hour per check and location, keep a passing
  run's trace, so "compared with the last pass" has screenshots and requests
  to compare.

Performance traces follow the same policy (kept on failure and as hourly
baseline), not every run as today.

### Redaction

Every value of every secret the job carries is replaced by
`<secret>NAME</secret>`, the marker `ferridriver run` already writes, in
everything the runner reports or uploads. `ferridriver test` now applies
`[secrets]` itself (trace, JSON report, error context), and the runner
redacts again with the same redactor from `ferridriver-trace`. That covers:

- trace actions (params, call logs, titles), console text and args, page
  errors, run errors;
- HAR URLs, query strings, headers, cookies and text bodies, plus the
  URL-encoded and base64 forms of each value;
- DOM snapshot attributes and input values; password inputs are blanked
  whether or not they hold a known secret;
- `results.json`, `error-context.md`, the log, `detail.json.gz`;
- HTTP checks: the rendered URL, headers and body of the request, response
  headers and body preview.

`Authorization`, `Proxy-Authorization`, `Cookie` and `Set-Cookie` values are
replaced by `<secret>credentials</secret>` in network logs regardless, since they carry the
site's credentials even when no ferricheck secret is in them.

Pixels cannot be redacted. A secret typed into a visible text field shows in
frames and video; password fields render as dots. The check form says this
next to the capture setting, and `never` turns media off for such a check.

The UI renders `<secret>NAME</secret>` as a pill naming the secret, so redaction
is visible rather than silent.

Tests: runner unit tests redact a recorded fixture trace holding a secret in
every one of the places above and assert the secret's bytes appear in no zip
entry; the e2e test runs a failing browser check that fills, logs, sends in
a header and a query a secret, then scans every artifact and API response for
it.

## Page design

All kinds use the Detail template (DESIGN.md): PageHeader with status lead,
meta row, actions; the story in the main column; metadata in the 300px rail
at `lg`. Below the verdict the evidence is split into routed tabs (DESIGN.md,
"Detail page"): the steps or result first, then recording, tests,
network, console, the comparison with the last pass, trace and runner
output, each only when the run has it. Browser runs need more width than the main column gives a step list
with screenshots; option B below widens the template for them, which means
extending DESIGN.md first.

### Common to every kind

- **Header**: status dot, check name, meta (status, absolute time, location,
  duration, attempt). Actions: Previous and Next run (icon buttons with
  tooltips), View check, Explain this failure.
- **Verdict**: an InlineAlert in `bad` (or `warn` for degraded) carrying the
  verdict sentence, then a second line with the streak and the last pass,
  then the locations at the same tick as status badges. On a passing run, a
  quiet `ok` line: "Passed in 1.84 s, 0.12 s faster than the median."
- **Attempts**: when a run has retries, `line` tabs above the evidence,
  "Attempt 1, Failed, 5.69 s" and so on, with one sentence comparing them
  ("Both attempts failed at step 3 with the same error").
- **Compared with the last pass**: a Section listing only what differs,
  each line a sentence with its numbers; "Nothing else changed" when that is
  true. Hidden on passing runs.
- **Rail**: Details (KeyValue: started, location, runner, duration, trigger,
  check version, run ID); Same time elsewhere (one row per location);
  Recent runs (the last 30 at this location as compact bars, this one
  outlined, each a link); Artifacts (name, size, expiry, download).
- **URL state**: `?step=`, `?attempt=`, `?request=`, `?t=` (ms into the run).
  The alert's link carries `step` and `request`, so it lands on the failing
  moment.

### Browser

- **Player** across the top of the evidence: the frame at the selected
  moment, 16:9, with a step ruler under it (each step a segment sized by its
  duration, the failing one red, the frame ticks as marks) and a playhead.
  Play steps through the frames at their real timing. Selecting a step or
  action moves the playhead; moving the playhead selects the step. With
  video kept, the player shows the video and the ruler drives `currentTime`.
- **Steps**: one row per step: status icon, title, duration bar on a shared
  scale, and on the right counts of requests, failed requests and console
  errors in that step. The failing step is expanded on load: its actions with
  their call logs, the error with expected and received, the script lines
  around the failing line (the script is the check's), and Before / After
  frames of the failing action side by side.
- **Network**: a waterfall table: method, path (host faint), status, type,
  size, and a bar split into DNS, connect, TLS, wait and receive on the run's
  time axis zoomed to the requests shown (most requests happen in the first
  half second of a five-second run). Failed and 4xx/5xx rows
  in `bad`. Filters: All, Failed, This step. A row opens headers in a sheet.
- **Console and errors**: one list, page errors first, each with time into
  the run and the step it belongs to.
- **Trace**: "Open trace viewer" loads the Playwright viewer in an iframe
  below (it downloads the whole trace, so never on page load), with "Open in
  new tab".

### HTTP

- **Assertions** first: a table of assertion, expected, actual; the failing
  row's actual in `bad` text with the delta ("365 ms, 115 ms over").
- **Request and response** side by side at `lg`, stacked below: method and
  URL, headers sent; status line, protocol, remote address, body (JSON
  pretty-printed, the asserted path highlighted), then the response headers
  folded under their count (the sample API answers 27).
- **Redirect chain**: one row per hop: status, URL, `Location`, time; hops
  share one time axis.
- **Timing**: phases per hop on one axis with the last pass's total and the
  24-hour median as reference ticks; the phase that grew is named in words.
- **Compared with the last pass**: status, changed headers (volatile ones
  ignored), body changed or identical, timing delta per phase.
- **TLS**: protocol, cipher, subject, issuer, SANs, expiry with days left.

### TCP

Verdict, phases (DNS, connect) per address tried, resolved addresses, the
same tick elsewhere. A failed connect names the phase and the OS error.

### Heartbeat

Verdict ("No ping since 02:00, expected every hour with 5 minutes grace,
so overdue since 03:05"), the last 30 pings on a time axis with the missed
window marked, the last ping's body, source address and user agent.

### Performance

Web Vitals strip with each budget and the last pass beside the value; a load
filmstrip from the DevTools trace's screenshots; the request waterfall from
`ferridriver-perf`'s request list; insights as today.

## Upstream (ferridriver)

1. `ferridriver-trace`: the trace model from `ferridriver-viewer/model.rs`,
   with screencast frames, complete HAR entries, serde derives, and a
   redaction pass over a zip. Dependencies: serde, serde_json, zip.
   `ferridriver-viewer` re-exports it. ferricheck's runner depends on it.
2. `[secrets]` applied in `ferridriver test` (research, upstream item 1). The
   runner's own pass stays as defence in depth.
3. Video: one screencast shared with the film strip; pad to the end of the
   test; record the video's start on the trace clock.
4. HAR: failure text, transfer size, download time, redirects.
5. `ferridriver-viewer` assets behind a feature so the server can serve
   `/trace/` without the automation crate.


## Verification

- Core: serde round trips for old and new `RunDetail`, `console` from
  strings, `Artifact` without `kind`.
- Runner: trace parsing against recorded fixtures (passing, failing in an
  expect, failing in navigation, crashed page); redaction as above; capture
  decisions per directive.
- Server: ranged artifact reads, frame extraction from a zip, context and
  diff rules, retention per plan, the outage cap.
- `e2e.rs`: a failing browser check produces steps with timings, a verdict
  naming the failing step, a kept trace, video, network entries and frames,
  all visible through the API, with the secret absent everywhere.
- Web e2e: open the run page, find the failing step expanded, its frame, and
  the failed request in the waterfall.

## Decisions

- Browser runs use the Detail template as it is (option A): main column and
  rail, the player above the step list.
- The ferridriver side is built in ferridriver: `ferridriver-trace`,
  `[secrets]` in `ferridriver test`, the shared screencast, `_failureText`,
  and the viewer's `server` feature.
- Capture defaults and artifact retention as proposed above.
