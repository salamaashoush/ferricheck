# Current execution model

How ferricheck executes work today, as the input to a unified execution
architecture that must also carry CI test-suite runs (JS/TS specs, Cucumber,
sharded), agent browser sessions, tunnels into customer networks, and
synthetic monitoring. It describes the code at commit `c20a094`.

Path prefixes used below:

- `server/` is `crates/ferricheck-server/src/`
- `runner/` is `crates/ferricheck-runner/src/`
- `core/` is `crates/ferricheck-core/src/`
- `cli/` is `crates/ferricheck/src/`
- `mig/` is `migrations/`

## 1. Kinds of work and their lifecycle

### 1.1 What counts as work

`JobKind` has four values: `run`, `trial`, `explore`, `recording`
(`core/model.rs:115`). The jobs table enforces the same set
(`mig/0019_recordings.sql:36-37`, originally `mig/0001_init.sql:213`).

- **run**: one execution of a saved check at one location. Its result
  becomes a row in `runs` and is judged (state, incidents, rollups).
- **trial**: one execution of an unsaved definition carried in
  `jobs.payload`. Its result stays on `jobs.result` and is never judged
  (`server/api/jobs.rs:1-3`).
- **explore**: open a URL and return the accessibility snapshot, for the AI
  draft author (`core/protocol.rs:116-117`, `server/api/drafts.rs:1-4`).
- **recording**: a person drives a headless browser on a runner through a
  relayed WebSocket; the runner's recorder turns it into a spec
  (`mig/0019_recordings.sql:1-3`, `server/api/recordings.rs:1-5`).

Work that is not a job:

- **Heartbeat checks** never reach a runner (`core/model.rs:79-83`). Pings
  arrive at `/ping/{token}` and are recorded directly
  (`server/api/ping.rs:24-27,82`); missed deadlines are swept every 2 s from
  `heartbeat_deadlines` and recorded as failed runs at the synthetic
  `control-plane` location (`server/engine/scheduler.rs:94-164`,
  `mig/0001_init.sql:113-116,186-193`). A heartbeat that reaches a runner
  anyway is a platform error (`runner/exec/mod.rs:151-153`).
- **Drafts** are a control-plane state machine (`check_drafts`) that queues
  one explore job and then up to three trial jobs
  (`server/api/drafts.rs:29,159-160,372`). Each step is advanced by an
  in-process `tokio::spawn` after the job's report
  (`server/api/drafts.rs:274-281`, called from
  `server/api/runner.rs:687-689`), so a replica crash between report and
  step leaves the draft stuck; nothing re-drives it.

### 1.2 How jobs are created

Every insert into `jobs` and the path that reaches it:

- **Scheduler**: due `schedules` rows (one per check and location) become
  `kind='run', trigger='schedule'` jobs in one statement that also moves
  `next_run_at` forward; round robin multiplies the interval by the
  location count; a job is skipped while the previous one for that check
  and judged location is still queued or leased
  (`server/engine/scheduler.rs:45-92`). Ticks every 500 ms and drains in
  batches of 1000 (`:17,22-39`). Schedules are created on check save with up
  to 5 s jitter and then staggered (`server/api/checks.rs:761-781,804`).
- **Run now (API, web, MCP `run_check`)**: one `run` job per check location,
  `trigger='manual'` (`server/api/checks.rs:1137-1192`; MCP route table at
  `server/mcp.rs:555`).
- **Bulk edit "run"**: same shape for many checks
  (`server/api/check_edits.rs:552-575`).
- **Batches (API, CLI `ferricheck trigger`, MCP `trigger_checks`)**: one
  `run` job per check and location with `trigger='api'` and a shared
  `batch_id` (`server/api/batches.rs:161-198`, `mig/0003_batches.sql:3-4`).
- **Retries**: inserted by the result engine with `trigger='retry'`,
  `retry_of`, a backoff `scheduled_at` and optionally `judged_location_id`
  (`server/engine/record.rs:245-268`).
- **Trials (API `POST /checks/test`, CLI `ferricheck test`, MCP
  `test_check`, web test panel, draft attempts)**: `enqueue_trial` inserts
  `kind='trial'` with the definition, timeout (default 60 s for browser
  kinds, 10 s otherwise, clamped to 1 to 300 s), project, environment,
  variables and sealed `env` overrides in `payload`
  (`server/api/checks.rs:1322-1469`).
- **Explore**: inserted by draft create and retry with
  `trigger='draft'` (`server/api/drafts.rs:158-169,241-252`).
- **Recording**: inserted with a `recordings` row, `trigger='manual'`
  (`server/api/recordings.rs:253-342`). At most 5 active recordings per
  organization, serialized with `SELECT ... FOR UPDATE` on the org row
  (`:40,262-290`).

Every insert calls `wake_location` in the same transaction
(`server/events.rs:61-71`). MCP never creates jobs itself: each tool
forwards in-process to the HTTP API with the caller's credentials
(`server/mcp.rs:1-13,552-584`). There are no MCP tools for drafts or
recordings.

### 1.3 Tables

- **jobs** (`mig/0001_init.sql:208-231`): `id` (uuidv7), `org_id`,
  `check_id` (nullable, cascades), `location_id`, `kind`, `trigger`,
  `status`, `payload` (trial/explore definition), `attempt`,
  `scheduled_at`, `leased_at`, `lease_until`, `runner_id`, `draft_id`,
  `result` (trial/explore report), `created_by`. Later columns:
  `retry_of` (`mig/0002_run_detail.sql:5`), `batch_id`
  (`mig/0003_batches.sql:3`), `progress` (`mig/0007_job_progress.sql:2`),
  `judged_location_id` (`mig/0013_retry_elsewhere.sql:7`), `recording_id`
  (`mig/0019_recordings.sql:35`). Partial indexes for queued by
  location, leased by `lease_until`, done, active per check
  (`mig/0001_init.sql:228-231`) and batch (`mig/0003_batches.sql:4`).
  Finished jobs are deleted after 2 days, and a trial's artifact prefix with
  them (`server/engine/maintenance.rs:28-40`).
- **runs** (`mig/0001_init.sql:244-262`): partitioned monthly by uuidv7 id;
  `check_id NOT NULL`; `detail` and `artifacts` jsonb. Added `retry_of`,
  `check_version` (`mig/0002_run_detail.sql:3-4`), `error_cause`
  (`mig/0013_retry_elsewhere.sql:11`), provenance columns `runner_id`,
  `runner_name`, `runner_version`, `ferridriver_version`, `browser_name`,
  `browser_version`, `trace_id`, `span_id`, copied onto the run because jobs
  and runners are deleted (`mig/0017_observability.sql:12-24`), and `flaky`
  (`mig/0018_flaky.sql:3`).
- **check_state** (`mig/0001_init.sql:281-291`): one row per check and
  location with streaks; what dashboards read.
- **check_stats_hourly** (`mig/0001_init.sql:295-305`): fixed-bucket
  latency histograms, upserted inline by the result engine.
- **capture_state** (`mig/0002_run_detail.sql:10-17`): per check and
  location, failures kept in the current outage and when the last passing
  baseline was kept; read at claim time to build the capture directive.
- **artifact_expiry** (`mig/0002_run_detail.sql:21-25`): heavy artifacts
  expire before their runs.
- **recordings** (`mig/0019_recordings.sql:4-33`): status `queued`,
  `starting`, `recording`, `finished`, `failed`, `cancelled`;
  `ended_reason`; `spec`; `actions`; limits; `stop_requested_at`; and the
  relay columns `relay_replica`, `relay_url`. Deleted 30 days after ending
  (`server/engine/maintenance.rs:42`).
- **Provenance** is not a table: it is the run columns above, surfaced as
  `Run.provenance` (`server/api/runs.rs:165-179,245`).
- **runners** (`mig/0001_init.sql:118-129`): `location_id`, `name`,
  `token_hash`, `version`, `capacity`, `last_seen_at`, `revoked_at`; plus
  `ferridriver_version`, `browsers`, `slots`, `in_flight`,
  `version_checked` (`mig/0017_observability.sql:3-10`).
- **locations** (`mig/0001_init.sql:103-111`): `org_id NULL` is public,
  otherwise private to one org; plus `tls`, `offline_alert_minutes`,
  `offline_alerted_at` (`mig/0017_observability.sql:33-36`).
- **schedules**, **heartbeat_deadlines**, **check_locations**
  (`mig/0001_init.sql:170-193`).
- **idempotency_keys** (`mig/0014_agent_api.sql:5-24`).
- There is no batch table and no draft-step table; batches are a column on
  jobs and their verdict is recomputed on read
  (`server/api/batches.rs:243-317`).

### 1.4 Status lifecycle

Job status is `queued`, `leased`, `done`, `cancelled`
(`mig/0001_init.sql:215`).

- queued to leased: claim (`server/api/runner.rs:223-262`).
- leased to done: a run report through `record_run`
  (`server/engine/record.rs:139-143`); a trial or explore report
  (`server/api/runner.rs:669-690`); a recording finish
  (`server/api/recordings.rs:579`); an abandoned run job after repeated
  lease loss (`server/engine/scheduler.rs:294-305`).
- leased to queued: lease lost and attempts left
  (`server/engine/scheduler.rs:277-293`).
- to cancelled: trial cancel while queued (`server/api/jobs.rs:141-180`);
  unrunnable non-run job (`server/api/runner.rs:316-329`); trials and
  explores not claimed within 120 s or that lost their runner twice
  (`server/engine/scheduler.rs:168-197,250-254`); run jobs queued longer
  than max(2 x interval, 5 min) (`:306-315`); check deleted in flight
  (`server/engine/record.rs:105-111`); recording ended
  (`server/api/recordings.rs:455-462`); org deletion
  (`server/api/orgs.rs:304-309`).

Run status is `passed`, `degraded`, `failed`, `error`
(`core/model.rs:92`). Degraded is decided by the control plane from
`degraded_ms`, never by the runner (`server/engine/record.rs:120-127`).
`ErrorCause` (`check` or `platform`) says whether an `error` counts against
the check (`core/model.rs:102-109`, `core/protocol.rs:215-221`).

### 1.5 Leases and reaping

- `RUNNER_LEASE` is 90 s (`server/config.rs:174`). It is set at claim
  (`server/api/runner.rs:236-237`) and renewed only when the runner lists
  the job in `in_flight` on its next claim (`:133-142`). There is no
  separate heartbeat call. `Job.lease_ms` is sent but the runner never reads
  it.
- The reaper runs every 10 s (`server/engine/scheduler.rs:263-271`):
  - leased past `lease_until` with `attempt < 2` and not a recording:
    requeued with `attempt + 1` (`:277-293`);
  - run jobs past that: marked done and recorded as `error` with cause
    `platform`, "The runner stopped responding" (`:294-305,319-346`);
  - trials and explores past that, and any lost recording: cancelled with a
    `not_run` report; the draft fails and the recording ends `runner_lost`
    (`:168-248`);
  - recordings past `max_seconds` plus a 5 minute grace are ended
    (`:233-246,258-261`).
- A lease lost mid-run increments `attempt`, the same counter the result
  engine uses for retries and the capture directive uses for `OnRetry`, so a
  lost runner consumes a retry (`server/engine/scheduler.rs:278-279`,
  `server/engine/record.rs:147`, `server/api/runner.rs:468-475`).
- The runner's shutdown drain waits up to 120 s but stops claiming, so it
  stops renewing leases; a job running past 90 s of drain loses its lease
  and its report is refused with 409 (`runner/lib.rs:260-261`,
  `runner/client.rs:148`).

### 1.6 Retries

- **Check retries** (0 to 3, `mig/0001_init.sql:152`): a failed or check
  error run with retries left is stored but not judged, and a `retry` job is
  queued after the backoff (`server/engine/record.rs:145-160,203-220`).
  `retryElsewhere` picks another of the check's locations with a runner seen
  in the last 2 minutes, preferring ones not failing, and sets
  `judged_location_id` so state, quorum and incident follow the original
  location (`:270-292`, `mig/0013_retry_elsewhere.sql:1-7`).
- **Platform errors** are never judged. They are retried at once at another
  location, but not twice in a row (`server/engine/record.rs:222-243`).
- **Manual and API triggers never retry**, neither failures nor platform
  errors (`server/engine/record.rs:145-156`). A batch therefore reports a
  runner fault as a failed CI verdict, because batch status treats `error`
  as failed (`server/api/batches.rs:86-88,300-308`).
- **Flaky** means a retry passed where the attempt it retried failed or
  errored with cause `check` (`server/engine/record.rs:318-338`). Only
  scheduled runs can be flaky.

### 1.7 Cancellation

- Server to runner: there is no push. A cancelled or deleted job stops being
  renewed, the next claim lists it in `ClaimResponse.cancelled`, and the
  runner drops the task, sending no report (`server/api/runner.rs:143-148`,
  `runner/lib.rs:232-235,350-353`). Latency is up to one claim cycle
  (20 s wait when idle, 20 s sleep when full).
- User-facing cancel exists only for queued trials not from a draft
  (`server/api/jobs.rs:137-180`) and for recordings
  (`server/api/recordings.rs:394-464`). There is no batch cancel, and
  `ferricheck trigger --wait` timing out leaves its jobs queued
  (`cli/trigger.rs:91-99`).

### 1.8 Idempotency

- A route-layer guard covers POST on seven routes including batches,
  `checks/test`, `checks/{id}/run`, drafts and deploy
  (`server/api/idempotency.rs:33-41`, layered at `server/api/mod.rs:205`).
  Keys are per org and principal, fingerprinted by method, path and body,
  kept 24 h, with an in-flight lease (`mig/0014_agent_api.sql:5-24`).
- The CLI sends a fresh v7 key per invocation and retries 5xx and network
  errors up to 4 times (`cli/remote.rs:25-43,64-96`); `ferricheck test`
  keys each trial as `{invocation}:{key}:{location}` (`cli/trial.rs:236-250`).
- The runner protocol has no idempotency of its own: a duplicated report on
  a job already done gets 409 because `leased_job` requires
  `status = 'leased'` (`server/api/runner.rs:579-590`).

## 2. The runner protocol

### 2.1 Identity, registration, locations

- A runner is a row created by an org admin on a location it owns; the
  token is shown once and only its hash is stored
  (`server/api/locations.rs:470-512`). Revoking sets `revoked_at`
  (`:514-537`). The runner never registers itself; it sends the static
  bearer token on every call (`runner/client.rs:28-32`).
- Auth: `RunnerAuth` resolves the token to runner, location and the
  location's `org_id` (`server/api/runner.rs:76-109`). The token carries no
  scopes; it can claim any job at its location.
- Public locations (`org_id NULL`) are created only by staff
  (`server/api/locations.rs:183-185`) and managed only by staff
  (`:347-362`); their runners take jobs of every org. Private locations
  belong to one org and their runners only ever see that org's jobs
  (`server/api/runner.rs:80-82,230`).
- `ferricheck-server serve --embedded-runner` upserts a public location `local`,
  revokes the previous embedded runner and inserts a new one
  (`cli/main.rs:186-211`), running with 16 slots, 2 browsers and
  `allow_private_targets: true` (`cli/main.rs:114-124`).

### 2.2 Claim and long-poll

Wire types are in `core/protocol.rs`:

- `ClaimRequest` (`:45-62`): `capacity` (free general slots), `wait_ms`,
  `version`, `in_flight`, `slots`, `ferridriver`, `browsers`.
- `ClaimResponse` (`:76-85`): `jobs`, `cancelled`, `queued` (due jobs at the
  location, exposed for autoscaling).
- `Job` (`:90-106`): `id`, `kind`, `attempt`, `task`, `env`, `lease_ms`,
  `capture`, `trace`.
- `Task` (`:111-121`): `Check { spec: CheckSpec }`, `Explore { url,
  browser }`, `Record(RecordTask)`. `CheckSpec` (`:126-132`) is `check_id`,
  flattened `CheckConfig`, `timeout_ms`, `degraded_ms`.

Server handling (`server/api/runner.rs:111-171`):

- Each claim updates the runner row (version, capacity, slots, in-flight
  count, ferridriver and browser builds) and renews in-flight leases.
- Capacity is capped at 32 per claim (`:33,150`); a zero-capacity claim
  returns at once (`:151-153`).
- The wait is capped at 25 s (`server/config.rs:175`, `:154`). The handler
  registers on the per-location `Notify` before looking, then runs
  `take_jobs`, and parks until woken or the deadline (`:156-170`).
- `take_jobs` (`:223-281`) is one CTE: pick queued, due rows at the
  location, filtered by the location's org when private, `ORDER BY
  scheduled_at`, `FOR UPDATE SKIP LOCKED`, lease them, and join the check,
  `capture_state`, `org_observability` and the org's data controls.
- `build_job` (`:352-452`) turns each row into a `Job` per kind: run reads
  the check's config at claim time; trial reads `payload`; explore reads
  `payload.url`; recording calls `recordings::task`, which flips the
  recording to `starting` (`server/api/recordings.rs:488-531`). A private
  location's TLS defaults fill unset check TLS (`:425-432`). A trace context
  is minted when the org propagates and the kind supports it (`:433-438`).
- A job that cannot be built is recorded as a platform error (run) or
  cancelled with the reason (other kinds) (`:283-331`).

Wakeups (`server/events.rs`): writers `pg_notify('fc_jobs', location_id)`
inside their transaction; one `LISTEN` connection per replica wakes the
location's `Notify`; on listener reconnect every parked runner is woken
(`:117-128`). Org events (`fc_events`) share the listener and feed SSE and
`waitSeconds` long-polls.

Runner side (`runner/lib.rs:209-258`): it asks with `wait_ms` 20 000 when it
has free slots, else 0, with an HTTP timeout of wait plus 15 s
(`runner/client.rs:60`); when full it sleeps until a slot frees or 20 s
passes; claim errors back off from 1 s to 30 s.

### 2.3 Capacity and browser slots

- Two local semaphores: general `slots` (concurrency, default 16) and
  `browsers` (default 2) (`runner/lib.rs:148-150`).
- Each job takes a general slot; browser, performance, accessibility,
  explore and record also take a browser slot (`runner/lib.rs:334-360`,
  `core/model.rs:85-89`).
- The claim reports only free general slots. The server cannot see browser
  slots, so it can lease more browser jobs than the runner can run; the
  extras wait locally holding a lease and a general slot
  (`runner/lib.rs:212-217`, `core/protocol.rs:45-62`).

### 2.4 Reporting results, artifacts and progress

Endpoints (`server/api/runner.rs:35-54`, `runner/client.rs`):

- `PUT /runner/v1/jobs/{job}/artifacts/{name}`: raw body, 64 MiB limit,
  buffered as `Bytes` and stored with one `put` under
  `orgs/{org}/checks/{check}/{job}/{name}` or `orgs/{org}/trials/{job}/{name}`
  (`server/api/runner.rs:32,40,592-620`, `server/storage.rs:47-52`). Names
  are flat, at most 128 characters (`server/storage.rs:127-134`).
- `POST /runner/v1/jobs/{job}/report`: `RunReport` JSON, 8 MiB limit
  (`:44`). The report may only name artifacts under the job's prefix
  (`:629-633`), then branches on kind: run goes to `record_run`; trial and
  explore are written to `jobs.result` with `job.completed`; recording is
  refused (`:634-691`).
- `PUT /runner/v1/jobs/{job}/progress`: `Vec<LiveStep>`, 512 KiB limit,
  truncated to 500 steps, accepted only for leased `trial` jobs
  (`:56-74`, `core/protocol.rs:170-189`).
- All of these sit behind the API's 60 s request timeout, uploads included
  (`server/api/mod.rs:219-246`).

Runner side: artifacts are read whole into memory and uploaded one by one
after the executor returns; a failed upload (a 413 for anything over
64 MiB) is logged and dropped, and the report still goes
(`runner/lib.rs:414-426`). The report is retried 5 times with backoff, not
on 4xx (`runner/client.rs:134-162`). Progress is posted at most every 400 ms
and never retried (`runner/lib.rs:364-376`, `runner/client.rs:82-92`).

`RunReport` (`core/protocol.rs:194-213`) is one status, error, cause, a wide
`RunDetail` with an optional section per kind (`:226-282`), artifacts, trace
and browser build. Per-test data is only `TestOutcome { title, status,
duration_ms, error }` (`:318-324`).

### 2.5 Recordings: the runner socket and the replica relay

- Runner: `GET /runner/v1/recordings/{job}/socket` (WebSocket, 16 MiB
  messages) and `POST /runner/v1/recordings/{job}/finish`
  (`RecordingOutcome`, 4 MiB, spec at most 512 KiB)
  (`server/api/recordings.rs:48,553-614`, `server/api/runner.rs:50-53`).
  Binary frames go up as an 8-byte viewport header plus JPEG; `RunnerEvent`
  JSON goes up; `RecorderCommand` JSON comes down
  (`core/recording.rs:1-31`).
- The replica that accepts the runner socket opens a `Session` in its
  in-memory `Relay` and writes `relay_replica` and `relay_url`
  (`FERRICHECK_INTERNAL_URL`) on the recording row
  (`server/api/recordings.rs:616-708`, `server/relay.rs:28-87`,
  `server/config.rs:106-113`). Frames are a `watch` (newest wins), updates a
  broadcast of 256, commands an mpsc of 256 that drops pointer moves when
  full (`server/relay.rs:21-26,95-175`).
- A person's socket `GET /api/v1/orgs/{org}/recordings/{id}/socket` checks
  Origin for cookie sessions (`server/api/recordings.rs:756-781`). If the
  session is on this replica it attaches; otherwise it proxies to
  `/internal/v1/recordings/{id}/socket` on the holding replica with a sealed
  60 s relay token (`:783-908,986-1080`, `:45-46`). Without an internal URL
  on a multi-replica deploy the viewer gets a notice and waits (`:865-882`).
- Stop and cancel travel as `recording.updated` events that the
  runner-socket loop turns into commands (`server/api/recordings.rs:733-744`).
- On the runner the recorder opens a `ferridriver session` bound to
  loopback, speaks NUL-delimited JSON to it, and reconnects its control
  plane socket with backoff (`runner/recorder.rs:154-206,387-447,794-825`).
  The session process is swept on the next runner start if its owner died
  (`runner/recorder.rs:240-276`).
- A recording holds a general and a browser slot and renews its lease
  through claims like any job; a lost lease ends it rather than requeueing
  (`server/engine/scheduler.rs:281-283`).

### 2.6 Health, metrics, versions

- Runner: optional `--listen` server with `/healthz` (claim loop turned in
  90 s), `/readyz` (a successful claim in 120 s) and `/metrics` (queued,
  running, slots, browser slots, last poll, claim failures, build info)
  (`runner/health.rs:24-27,85-169`). The control plane never calls it.
- Control plane: `/healthz`, `/readyz` (a `SELECT 1`), `/metrics`
  (`server/api/health.rs:9-25`).
- Versions: the runner sends its crate version on every claim
  (`runner/lib.rs:34,218`), probes `ferridriver --version` hourly and each
  browser's version lazily (`runner/lib.rs:267-298`,
  `runner/environment.rs:45-94`). The location loop reports a runner older
  than the control plane once per version pair, and private locations
  offline past `offline_alert_minutes` (`server/engine/locations.rs:1-120`,
  `core/protocol.rs:28-40`). `PROTOCOL_VERSION = 1` exists but nothing
  negotiates on it (`core/protocol.rs:26`).

## 3. Execution on the runner

### 3.1 Dispatch

- `handle()` sends a record task to `recorder::record` and everything else
  to `exec::execute` (`runner/lib.rs:378-382`), which matches on
  `CheckConfig` for check tasks and calls `browser::explore` for explore
  (`runner/exec/mod.rs:127-159`).
- Outcome helpers: `passed`, `failed`, `error` (cause check) and
  `platform_error` (cause platform) (`runner/exec/mod.rs:47-97`).
- Kind-specific branches in the loop: live progress only when the job is a
  trial and the config is browser (`runner/lib.rs:389-390`); browser build
  and carried trace per kind (`:301-332`).
- After every job the job directory is removed and the slot freed
  (`runner/lib.rs:354-358`).

### 3.2 Executors

- **http** (`runner/exec/http.rs`): 4 MiB body cap, 16 KiB preview, 10
  redirects (`:29-31`); one timeout over every phase, reported as a failed
  run naming the phase (`:127-143`); network faults are failed with a
  `FailureKind`, including the fallback `Runner` kind, which is a failure,
  not a platform error (`:217-242`); dials through `net::dial` with the
  reachability policy and proxy (`:483-502`); adds `traceparent`
  (`:299-312`).
- **multistep** (`runner/exec/multistep.rs`): steps through `http::run_raw`
  sharing the remaining time (`:40-55`); extracted values become secret
  variables for later steps and redaction (`:73-77,104-105`).
- **tcp** (`runner/exec/tcp.rs`): policy on the resolved address
  (`:57-65`), one deadline (`:144-146`), 64 KiB response (`:21`).
- **dns** (`runner/exec/dns.rs`): hickory with the system or a named
  resolver, policy on the named server (`:33-56`); resolver setup failure
  is a check failure (`:63`).
- **ssl** (`runner/exec/ssl.rs`): probe through `net::dial` (`:53`),
  timeout (`:102`), untrusted certificates fail with details (`:132-135`).
- **browser** (`runner/exec/browser.rs:339-425`): writes `check.test.ts`,
  optional `ferricheck-trace.ts` and `ferridriver.json` into
  `work_dir/{job}`, then runs `ferridriver test --no-inherit -c
  ferridriver.json --reporter json --headless`; process limit is the check
  timeout plus 30 s (`:38,378`); a missing report with exit 0 is a platform
  error, a missing report with non-zero exit a check error (`:392-403`);
  `judge` folds all tests into one status (`:428-439`).
- **explore** (`runner/exec/browser.rs:818-887`): `ferridriver run --json
  explore.js -- url`, fixed 60 s, no secrets, returns `detail.snapshot`.
- **performance** (`runner/exec/perf.rs`): `perf.js` with
  `page.startTracing`, stdout up to 512 MiB held in memory (`:23,94`);
  never receives secrets (`server/api/runner.rs:517-519`).
- **accessibility** (`runner/exec/accessibility.rs`): axe-core and page
  quality through `run accessibility.js`, 64 MiB stdout (`:31,195-205`);
  missing axe-core is a platform error (`:263-288`).
- **recording**: see 2.5.

### 3.3 Spawning ferridriver

- `command()` (`runner/exec/browser.rs:246-283`): `env_clear()`, then
  `NO_COLOR` and `FERRIDRIVER_NO_INHERIT`, an allowlist of runner variables
  (`PATH`, `HOME`, `TMPDIR`, `LANG`, `XDG_CACHE_HOME`, browser paths,
  `DISPLAY`, proxy variables), stdin null, `kill_on_drop(true)`, and then
  every job value as an environment variable (`:279-281`).
- `config_json` (`runner/exec/browser.rs:54-98`): `testMatch:
  ["check.test.ts"]`, `outputDir: out`, `trace: "on"` always (steps come
  from it), `workers: 1`, `retries: 0`, video only when the directive is not
  `Never`, `scripting.allowEnv` limited to the job's value names,
  permissions read `.` write `./out` net on sys off, `secrets.env` naming the
  secret values so ferridriver redacts them too, and the browser context
  options (`:114-126,169-230`).
- Timeout: `run_child` kills the direct child on expiry and returns cause
  check (`runner/exec/browser.rs:291-329`); no process group, so browser
  teardown is ferridriver's job.
- Every job launches a fresh ferridriver and browser; only the recorder
  holds a session, and it belongs to its job
  (`runner/recorder.rs:97-108,154-208`).

### 3.4 Secrets, variables, redaction

- The control plane sends only values whose names appear as whole
  identifiers in the serialized definition, resolved most specific first:
  trial overrides, check variables, environment, project, org
  (`server/api/runner.rs:496-565`). Secrets are decrypted per job. Trial
  overrides travel sealed in `jobs.payload.env` and are removed when the job
  ends (`server/api/checks.rs:1392-1403,1438-1441`,
  `server/api/runner.rs:318,672`).
- `EnvVar.secret` defaults to true for old control planes, and `Debug`
  redacts (`core/protocol.rs:134-159`).
- The runner's `Secrets` renders `{{NAME}}` and redacts raw,
  percent-encoded and base64 forms of secrets of 4 characters or more
  (`runner/secrets.rs:17-73`). Redaction covers logs, test errors, live
  steps, evidence steps, network entries, credential headers, console and
  page errors, and the rewritten trace zip, which also blanks password
  inputs and drops media bodies (`runner/exec/browser.rs:385,431,609-632`,
  `runner/exec/live.rs:72,91`, `runner/exec/evidence.rs:18,59-117,148-160`).
- Gaps: variables are never redacted by design (`runner/secrets.rs:1-4`);
  short secrets; `TestOutcome.title` and the failed-message prefix
  (`runner/exec/browser.rs:435,784`); video and screenshots; the
  accessibility `trace.zip` is uploaded without the rewrite
  (`runner/exec/accessibility.rs:394-402`); the perf trace is safe only
  because performance never receives secrets.

### 3.5 Capture policy and artifacts

- A check's `CapturePolicy { trace, video }` with modes `always`,
  `on_failure`, `on_retry`, `never` (`core/capture.rs:9-42`) becomes a
  per-job `CaptureDirective` at claim time from `capture_state`: the first 3
  failures of an outage keep everything, then one per 600 s; a passing trace
  is kept as baseline at most hourly (`core/capture.rs:80-129`,
  `server/api/runner.rs:454-494`). Trials always keep the trace. The org's
  data controls clamp both.
- Browser runner output: `trace.zip` or `trace-N.zip` per test when kept
  (`runner/exec/browser.rs:531-566`); the first test's video only
  (`:493-503`); a last-frame `screenshot.jpeg` on failure without a kept
  trace (`:504-510`); `detail.json.gz` network log always, uncapped
  (`:512-521`). No HAR. `ErrorContext` and `Log` artifact kinds are never
  produced (`core/protocol.rs:389-398`).
- The result engine updates `capture_state` only for `browser` and
  `performance` (`server/engine/record.rs:135-137,485-513`). Accessibility
  has a capture policy (`core/check.rs:850-853`) but its `capture_state`
  never advances, so `since_baseline` stays unset and the `on_failure`
  default resolves to keeping the trace on every run
  (`core/capture.rs:107-119`).

### 3.6 Trace parsing into steps (evidence.rs)

- Input is one `TestTrace` per test (`runner/exec/evidence.rs:22-34`). Only
  the script's own actions are kept: test steps and hooks, or calls whose
  top frame is in `check.test.ts` (`:49,203-209`). The tree is rebuilt from
  `parent_id`; loose calls are grouped under a synthetic step per test
  (`:211-273`).
- `Step` (`core/detail.rs:79-100`): id, title, category, status, start,
  duration, line, error with call log and page snapshot, before and after
  frames, children. With several tests, titles get a "test ›" prefix
  (`runner/exec/evidence.rs:57-61`).
- The verdict classifies the failure text into DNS, connect, TLS,
  navigation, crash, element, assertion, timeout or script error
  (`runner/exec/evidence.rs:460-554`). Network requests map to steps by time
  (`:68-93`).

### 3.7 Live steps

A reporter module written into the job directory appends JSON lines that
the runner tails every 250 ms (`runner/exec/live.rs:17-43,98-135`). Steps
are not keyed by test, so a multi-test script shows one flat list.

## 4. Results model

- **Run detail**: `GET /runs/{id}` returns summary, kind, version, retry
  chain, detail, artifacts, diagnosis, provenance and trace link
  (`server/api/runs.rs:153-262`); artifacts are served with byte ranges and
  410 after expiry (`:279-350`); trace zip entries are read by ranged GETs
  without unpacking (`:353-388`, `server/storage.rs:90-109`,
  `server/zip_index.rs:1-92`); `/network` gunzips `detail.json.gz`
  (`:391-422`); `/context` builds streak, diff against the last pass,
  sibling locations, incident and the last 30 runs (`:442-657`).
- **record_run** (`server/engine/record.rs:89-199`), one transaction:
  degraded, artifact expiry (`:460-480`), flaky, insert run, capture state,
  job done, then either queue a retry or platform retry and stop, or rollup
  (`:538-575`), `check_state` (`:584-621`), usage metering split by
  `uses_browser` (`:652-674`), webhooks unless muted or in maintenance,
  incident open with threshold and quorum or recovery, OTLP span, and
  `run.completed`.
- **Artifact storage**: `object_store`, `file://` or `s3://`
  (`server/storage.rs:25-41`). Retention: run partitions past
  `FERRICHECK_RETENTION_DAYS` dropped, org retention in batches, heavy
  artifacts through `artifact_expiry`, plan artifact days 7, 30 or 90
  (`server/engine/maintenance.rs:77-144,237-300`, `server/plans.rs:45-85`).
- **Run page** (`web/src/routes/_app/$org/runs/$runId.tsx`): branches on
  `checkKind` (`:190-259`), shows `detail.tests` through `<Tests>`
  (`:592-594`), uses only the first trace (`:116`), embeds the trace viewer
  at `/trace/index.html?trace=...` (`:784`, `server/api/trace_viewer.rs`).
  Trials reuse the run components in `check-form/trial-result.tsx`, polling
  `GET /jobs/{id}` every second (`web/src/api/queries.ts:180-186`).
- **Batches**: no table; `GET /batches/{id}?waitSeconds=` derives per-job
  state from jobs left-joined to runs and recomputes the verdict on each
  read (`server/api/batches.rs:213-317`). Degraded counts as passed; error
  and cancelled as failed. It disappears when its jobs are purged after 2
  days. A batch job no runner takes is cancelled without an event, so a
  waiter notices only on its 5 s recheck (`server/engine/scheduler.rs:306-315`,
  `server/api/wait.rs:19-23`). There is no batch view in the web app.
- **CLI**: `ferricheck trigger` posts a batch and with `--wait` long-polls
  until `--timeout`, printing a line per run; no JUnit (`cli/trigger.rs:48-140`).
  `ferricheck test` reads `ferricheck.toml`, posts one trial per check and
  location, waits, and reports human, JSON or JUnit; JUnit has one
  `<testcase>` per check and location and ignores `detail.tests`
  (`cli/trial.rs:121-600`). Exit 0 on success, 2 for confirmation, 1
  otherwise (`cli/output.rs:62`).
- **Waiting**: `waitSeconds` capped at 25 s, woken by `job.completed` or
  `run.completed` naming the job, rechecked every 5 s
  (`server/api/wait.rs:19-49`).
- **Flaky and stats**: `runs.flaky` (`mig/0018_flaky.sql:3`),
  `check_stats_hourly.flaky`; stats windows 24h to 90d with uptime, flake
  rate and percentiles from summed buckets (`server/api/stats.rs:69-195`,
  `core/stats.rs:5-50`); SLA reports subtract maintenance
  (`server/api/reports.rs:186-260`). No background rollup loop: everything
  is upserted inline in `record_run`.

## 5. Multi-tenancy and security boundaries

- **Job scoping**: every job carries `org_id`; private-location runners
  claim only their org's jobs (`server/api/runner.rs:230`); public runners
  take every org's. Project scoping is derived per read from the check, the
  trial payload's `projectId` or the draft
  (`server/api/jobs.rs:84-106`). A trial with no project needs org-wide
  write access because it sees org-wide secrets
  (`server/api/checks.rs:1330-1335`).
- **Runner routes** bypass `OrgAccess` and scopes entirely; the runner
  token is the only credential and the `leased_job` checks
  (`runner_id = $runner AND status = 'leased'`) are the authorization for
  upload, report and progress (`server/api/runner.rs:579-590`). Artifact
  keys are bound to the job prefix (`:629-633`). Runner routes are not rate
  limited (the limiter wraps only `/api`, `server/api/mod.rs:212`).
- **API key scopes**: `runs:trigger` for run, batch and job cancel;
  `checks:write` for trials, drafts, recordings and the recording socket;
  `admin` for locations and runners (`server/scopes.rs:12-47,237-246`). MCP
  hides tools by the same table (`server/mcp.rs:586-597`).
- **Egress from the control plane** (webhooks, OIDC, OTLP) goes through
  `state.egress`, which resolves names itself and refuses private,
  loopback and link-local addresses, and never follows redirects
  (`server/egress.rs:1-65`); `FERRICHECK_ALLOW_PRIVATE_EGRESS` lifts it
  (`server/config.rs:96-99`).
- **Egress from runners** is a separate policy, `allow_private_targets`
  (`runner/lib.rs:65,167`), enforced in `net::dial` for http, multistep,
  ssl and tcp and on the named DNS server
  (`runner/exec/net.rs:91-140`), and as a DNS-time pre-check on the start
  URL for explore, performance, accessibility and recording
  (`runner/exec/browser.rs:889-906`), which a rebinding name can pass.
  Browser checks are not restricted at all (`runner/exec/browser.rs:5-6`).
  The embedded runner enables private targets on a public location
  (`cli/main.rs:123`).
- **Secrets** leave the server only inside the job that names them, and
  sealed trial overrides are stripped from `payload` when the job ends
  (section 3.4). Org data controls clamp what captures are kept
  (`server/api/runner.rs:479-493`).
- **Job values become process environment** (`runner/exec/browser.rs:279-281`).
  Names are validated only as `UPPER_SNAKE_CASE`
  (`server/api/variables.rs:117-123`), so a value named `PATH`, `HOME`,
  `LD_PRELOAD` or `NODE_OPTIONS` that the definition mentions overrides the
  runner's own variable for the ferridriver child. On a shared public
  runner that is a path around ferridriver's permission sandbox.
- **Private-location TLS** is applied to http, multistep and ssl, but the
  browser executor never reads `BrowserConfig.tls`
  (`core/check.rs:214-216`, filled at `server/api/runner.rs:428-431`; no
  use in `runner/exec/browser.rs`), so a private CA or client certificate
  silently does nothing for browser checks.

## 6. Where the current design would fight a unified model

### 6.1 One job is one check run is one script is one browser

- `runs.check_id` is `NOT NULL` (`mig/0001_init.sql:247`), and
  `check_state`, the hourly rollup, incidents and the run page context are
  all keyed by check and location (`mig/0001_init.sql:290,304`,
  `server/engine/record.rs:720-724`, `server/api/runs.rs:543-547`). A CI
  suite run, its shards and its test cases have no row to live in.
- The browser executor hard-codes one file `check.test.ts`, `workers: 1`,
  `retries: 0` (`runner/exec/browser.rs:73-82`, `runner/exec/evidence.rs:49`);
  the script is one string of at most 256 KiB (`core/check.rs:7,205-208`);
  `--no-inherit` with read access to `.` only. There is no file tree,
  dependency install, project config, Cucumber feature or step definition.
- `judge` folds all tests into one status and error
  (`runner/exec/browser.rs:428-439`); one video is kept; live steps are not
  keyed by test; the run page reads only the first trace.
- `TestOutcome` has no id, file, line, suite path, tags, retries,
  attachments or shard (`core/protocol.rs:318-324`).
- One browser slot per job regardless of how many workers or contexts the
  job would use (`runner/lib.rs:343-347`).

### 6.2 Four parallel result paths

- Run results go to `runs` through `record_run`; trial and explore results
  to `jobs.result` (deleted after 2 days); recordings to the `recordings`
  row through a separate `finish` endpoint; heartbeats skip jobs entirely
  (`server/api/runner.rs:634-691`, `server/api/recordings.rs:553-593`,
  `server/api/ping.rs:82`). Artifacts follow two key layouts
  (`server/storage.rs:47-52`) and two serving routers
  (`server/api/runs.rs:303-388`, `server/api/jobs.rs:182-242`).
- Each path has its own expiry rules: `run` jobs cancelled after 2 x
  interval, trials and explores after 120 s, recordings by
  `max_seconds` plus grace (`server/engine/scheduler.rs:168-261,306-315`).

### 6.3 Closed enums and kind-specific branches

- `Task` has three variants and dispatch matches `CheckConfig`
  (`core/protocol.rs:111-121`, `runner/exec/mod.rs:127-159`); `build_job`
  matches `JobKind` with payload shapes read by string keys
  (`server/api/runner.rs:352-424`).
- Branches keyed on kind: progress only for `kind = 'trial'` on the server
  and trial plus browser on the runner (`server/api/runner.rs:66`,
  `runner/lib.rs:389-390`); capture directive differs for trials
  (`server/api/runner.rs:460-467`); `note_capture` only for browser and
  performance (`server/engine/record.rs:135`); usage metering by
  `uses_browser` (`:658`); secrets withheld from performance
  (`server/api/runner.rs:519`); reaper requeue excludes recordings
  (`server/engine/scheduler.rs:283`); trial timeout cap 300 s versus check
  cap 600 s (`server/api/checks.rs:1433`, `mig/0001_init.sql:151`).
- `RunDetail` is one struct with a field per check kind
  (`core/protocol.rs:226-282`), and the run page branches on `checkKind`
  (`web/src/routes/_app/$org/runs/$runId.tsx:190-259`).

### 6.4 Scheduling and capacity

- The queue is per location with `ORDER BY scheduled_at` and no priority,
  fairness, per-org quota or resource class
  (`server/api/runner.rs:227-234`). A large CI batch at a public location
  delays every org's scheduled checks behind it.
- The server cannot see browser capacity (`core/protocol.rs:45-62`), so
  browser jobs over-lease and wait locally with their lease ticking.
- No placement beyond location: no labels, no browser or ferridriver
  version matching (the runner reports `browsers` but `take_jobs` ignores
  them), no affinity for shards that should share a runner.

### 6.5 Leases, attempts and cancellation

- Lease renewal rides on the claim loop; there is no per-job heartbeat or
  progress-based liveness (`server/api/runner.rs:133-142`). A long job on a
  runner whose claim loop stalls loses its lease at 90 s.
- `attempt` conflates lease loss, check retries and capture `on_retry`
  (`server/engine/scheduler.rs:278-279`, `server/engine/record.rs:147`).
- Cancellation is pull-only with up to a claim cycle of latency, and there
  is no batch or suite cancel (`server/api/jobs.rs:152-156`).
- Manual and API runs never retry platform errors, so CI verdicts include
  runner faults (`server/engine/record.rs:145-156`,
  `server/api/batches.rs:86-88`).

### 6.6 Payload and transport limits

- Report 8 MiB, artifact 64 MiB buffered in memory on both sides, single
  PUT, sequential, after the run, under the 60 s request timeout; no
  multipart, presigned or streaming upload
  (`server/api/runner.rs:32,40,44,597-611`, `server/api/mod.rs:242-245`,
  `runner/lib.rs:414-426`). Oversize artifacts are dropped silently.
- `detail.json.gz`, steps and the network log are uncapped and can push the
  report past 8 MiB (`runner/exec/browser.rs:512-521`).
- Progress 512 KiB and 500 steps (`server/api/runner.rs:48,64`); public API
  bodies 1 MiB, which also bounds a trial definition
  (`server/api/mod.rs:211`); flat 128-character artifact names
  (`server/storage.rs:127-134`).

### 6.7 Batches are not an entity

`jobs.batch_id` only (`mig/0003_batches.sql:3-4`): no persisted verdict,
no metadata (commit, branch, CI URL), no `ci` trigger value
(`core/model.rs:111`), no cancel, no JUnit from `trigger`, gone after 2
days.

### 6.8 Sessions and tunnels have no home

- Only recordings hold a long-lived browser, bound to one job, one URL, a
  `max_seconds` and `idle_seconds` cap, a hard limit of 5 per org, and a
  relay held in one replica's memory (`server/api/recordings.rs:40`,
  `server/relay.rs:28-87`). An agent session needs its own lifecycle,
  lease, reconnection and teardown; the recorder's loopback session protocol
  (`runner/recorder.rs:387-447`) and the replica relay are the nearest
  building blocks.
- The runner is outbound-only and its only bidirectional channel is the
  recording WebSocket (`runner/client.rs:94-101`). "Tunnel" today means an
  HTTP CONNECT proxy for the runner's own requests
  (`runner/exec/net.rs:198-210`). Egress policy is per runner, not per org
  or per job, and does not cover browser checks.

### 6.9 Durability of in-process steps

Draft steps (`server/api/drafts.rs:274-281`) and automatic diagnosis
(`server/api/runner.rs:655-662`) run in `tokio::spawn` after the commit,
outside any claimable queue, contrary to the "never assume a single
replica" rule for background work.

### 6.10 Config read at claim, version read at report

A run job reads the check's config when claimed
(`server/api/runner.rs:244`) but `record_run` stores the check's version
at report time (`server/engine/record.rs:93-95,134`), so a run that straddles
an edit is labelled with the newer version.

## Incidental findings

- `web/src/api/openapi.json` is 0 bytes at `HEAD` (`c20a094`); it was
  451 100 bytes in `91e666f`. `just openapi` redirects into the file, so a
  failed run truncates it.
- Browser checks ignore private-location TLS (section 5).
- Job value names can override the ferridriver child's `PATH`,
  `LD_PRELOAD` and similar (section 5).
- Accessibility checks keep their trace on every run because
  `capture_state` is never updated for them (section 3.5).
