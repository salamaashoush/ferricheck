# Wave 2 Specification: Warm Worker Daemon, Unified Sessions v2, Engine Security, Audit and Heap Checks

Wire-level implementation specification for Wave 2 across `ferridriver` (`0.9.0`) and `ferricheck` (`PROTOCOL_VERSION = 6`). See [`co-evolution-roadmap.md`](./co-evolution-roadmap.md) for track ownership, reserved migrations (`0228..=0234`), and exit gates.

---

## 1. `ferridriver worker` Long-Lived Daemon and Warm Pool

Today `ferricheck-runner` spawns a fresh `ferridriver` child process per check run and per suite unit (`crates/ferricheck-runner/src/exec/{browser,suite,perf,accessibility}.rs`). Each run pays Chromium cold launch (400-1200 ms), rolldown bundling, and QuickJS compilation even when the same monitor script executes every minute.

`ferridriver worker` runs as a long-lived daemon keeping pre-warmed browser instances and a shared QuickJS bytecode cache, isolating every job in a fresh ephemeral `BrowserContext` and a fresh QuickJS `Session` VM.

### 1.1 CLI Invocation

```text
ferridriver worker [OPTIONS]
  --stdio                        Speak NUL-delimited JSON on stdin/stdout (default)
  --socket <PATH>                Bind a Unix domain socket instead of stdio
  --browsers <LIST>              Pre-warm browser kinds: chromium,firefox,webkit (default: chromium)
  --max-contexts <N>             Max concurrent contexts per browser process (default: 8)
  --max-rss-mb <MB>              Recycle browser when process-tree RSS exceeds MB (default: 1536)
  --max-runs <N>                 Recycle browser after N completed contexts (default: 100)
  --max-age-secs <SECS>          Recycle browser after SECS uptime (default: 1800)
  --bytecode-cache-dir <DIR>     Content-addressed QuickJS bytecode cache directory
  --bytecode-cache-mb <MB>       Max disk size of bytecode cache (default: 256)
  --exit-with-stdin              Drain and exit immediately when stdin closes (default in --stdio)
```

Stdout carries protocol frames exclusively when `--stdio` is active; all diagnostics go to stderr.

### 1.2 Wire Protocol (NUL-Delimited JSON)

Uses the exact framing of `ferridriver-session/src/protocol.rs`: UTF-8 JSON frames terminated by a single `\x00` byte, capped at 64 MiB (`MAX_FRAME_BYTES = 64 * 1024 * 1024`). Multiple jobs may be in flight concurrently over one connection; every `WorkerEvent` and `WorkerResponse` echoes the originating `WorkerCommand::id`.

```rust
// ferridriver-cli/src/commands/worker.rs (protocol types re-exported in ferridriver-session::worker)

pub const WORKER_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCommand {
  pub id: u64,
  pub verb: WorkerVerb,
  #[serde(default)]
  pub args: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerVerb {
  #[serde(rename = "worker.hello")]
  Hello,
  #[serde(rename = "job.run_test")]
  RunTest,
  #[serde(rename = "job.run_script")]
  RunScript,
  #[serde(rename = "job.audit")]
  Audit,
  #[serde(rename = "job.heap_leak")]
  HeapLeak,
  #[serde(rename = "job.cancel")]
  Cancel,
  #[serde(rename = "pool.stats")]
  PoolStats,
  #[serde(rename = "worker.drain")]
  Drain,
  #[serde(rename = "worker.shutdown")]
  Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerFrame {
  Event(WorkerEvent),
  Response(WorkerResponse),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEvent {
  pub id: u64,
  #[serde(flatten)]
  pub payload: WorkerEventPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkerEventPayload {
  /// Mirrors ferridriver-test ReporterEvent JSONL line verbatim.
  Reporter { data: serde_json::Value },
  /// Live action / step progress for monitor UI.
  Step {
    phase: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Browser recycled in background.
  PoolRecycled {
    browser: String,
    instance_id: u64,
    reason: RecycleReason,
    rss_mb: u64,
    runs_completed: u64,
  },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecycleReason {
  MaxRuns,
  MaxRss,
  MaxAge,
  ContextCloseTimeout,
  BrowserCrash,
  ConfigMismatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResponse {
  pub id: u64,
  pub ok: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub result: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<WorkerError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerError {
  pub code: WorkerErrorCode,
  pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorCode {
  UnsupportedProtocol,
  InvalidArgs,
  JobNotFound,
  Cancelled,
  Draining,
  BrowserUnavailable,
  CompileError,
  ExecutionError,
  Internal,
}
```

#### Core Verb Payloads

- **`worker.hello`**: Client sends `{ "protocol": 1 }`. Server replies `{ "protocol": 1, "ferridriverVersion": "0.9.0", "bytecodeAbi": "...", "warmBrowsers": ["chromium"], "pid": 12345 }`.
- **`job.run_test`**:
  ```rust
  #[derive(Debug, Clone, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct JobRunTestArgs {
    /// Absolute path to job working directory containing spec files and ferridriver.toml.
    pub work_dir: PathBuf,
    /// Path to generated ferridriver.toml inside work_dir (always loaded with --no-inherit).
    pub config_path: PathBuf,
    /// Optional content digest of the bundled/source tree for bytecode cache lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<String>,
    /// Optional test list file (suite units).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_list: Option<PathBuf>,
    /// Per-job environment variables (only these are exposed to the job's QuickJS realm).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Per-job secret values to register in the job's Redactor (never leaked across jobs).
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// Optional navigation policy overriding config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation_policy: Option<NavigationPolicy>,
    pub timeout_ms: u64,
  }
  ```
- **`job.run_script`**: Same isolation fields (`work_dir`, `script_path` or inline `code`, `source_digest`, `args`, `browser`, `context_options`, `env`, `secrets`, `navigation_policy`, `timeout_ms`).
- **`job.audit`**: `{ "url": "...", "device": "...", "viewport": ..., "categories": [...], "budget": ..., "proxy": ..., "extraHeaders": ..., "storageState": ..., "navigationPolicy": ..., "outputDir": "...", "timeoutMs": 60000 }`. Returns serialized `UnifiedAuditReport` + paths to written `audit-report.html` and `audit-report.json`.
- **`job.heap_leak`**: `{ "url": "...", "setupScript": ..., "actionScript": ..., "iterations": 3, "gcBeforeSnapshot": true, "leakOptions": ..., "proxy": ..., "navigationPolicy": ..., "outputDir": "...", "timeoutMs": 90000 }`. Returns serialized `LeakReport` + `HeapSummaryReport` + optional `.heapsnapshot.gz` path.
- **`job.cancel`**: `{ "targetId": 42 }`. Cancels the job's `CancellationToken`, closes its `BrowserContext` within 5 s, and aborts its QuickJS VM via `rt.set_interrupt_handler`.
- **`pool.stats`**: Returns `PoolStats { browsers: Vec<BrowserPoolStats>, bytecode_cache_hits: u64, bytecode_cache_misses: u64, bytecode_cache_bytes: u64 }`.
- **`worker.drain`**: Stops accepting new `job.*` commands (answering `WorkerErrorCode::Draining`), waits for in-flight jobs to finish, then closes all warm browsers and responds `ok: true`.

### 1.3 Warm Browser Pool Lifecycle and Isolation (`ferridriver/src/pool.rs`)

1. **Keying by launch fingerprint**: Warm browsers are bucketed by `LaunchFingerprint { browser: BrowserKind, headless: bool, proxy_server: Option<String>, executable_path: Option<PathBuf>, extra_args_hash: u64 }`.
   - On Chromium, per-context `ProxyConfig` is supported natively via `Target.createBrowserContext({ proxyServer, proxyBypassList })` (`ferridriver` CDP backend), so jobs with different tunnels/proxies share the same warm Chromium process without relaunching.
   - On Firefox BiDi and WebKit, when a job requires a custom proxy that cannot be set per-context, the pool falls back to an isolated per-job browser process and closes it on job completion.
2. **Per-job `BrowserContext` isolation**:
   - Acquire slot from warm browser (`active_contexts < max_contexts`).
   - Call `browser.new_context(opts)` creating an incognito/ephemeral browser context (fresh cookie jar, `localStorage`, `sessionStorage`, IndexedDB, Cache API, service workers, HTTP auth cache, permissions, and trace recorder).
   - Install per-job `NavigationPolicy` (Section 3.1) and per-job `Redactor` on the context.
   - Execute job inside a fresh QuickJS `Session` VM (never sharing JS globals or `process.env` across jobs).
   - **Mandatory teardown**: `tokio::time::timeout(Duration::from_secs(5), context.close())`. If `close()` times out or errors, mark the parent `BrowserInstance` tainted (`RecycleReason::ContextCloseTimeout`), drain it, and immediately pre-spawn a replacement.
3. **RSS, run-count, and age recycling**:
   - After each context closes, increment `runs_completed` and sample process-tree RSS (summing parent + renderer children via `/proc/<pid>/statm` + `/proc/<pid>/task/*/children` on Linux, `proc_pidinfo(PROC_PIDTASKINFO)` + `proc_listchildpids` on macOS).
   - Trigger recycle when `runs_completed >= max_runs` OR `rss_mb >= max_rss_mb` OR `age >= max_age_secs` OR `!browser.is_connected()`.
   - **Zero-downtime swap**: spawn replacement browser first; once connected, atomically swap active pointer in `PoolSlot` so new jobs land on the fresh browser while old browser drains existing contexts and closes cleanly. Emit `WorkerEventPayload::PoolRecycled`.

### 1.4 QuickJS Bytecode Cache Sharing (`ferridriver-script/src/bytecode_cache.rs`, `ferridriver-testjs/src/cache.rs`)

Currently `ferridriver-testjs` bundles via rolldown and compiles to QuickJS bytecode per process invocation, and the disk cache key includes absolute paths and mtimes (`docs/design/grid/README.md`).

- **Cache key**: `SHA-256(FERRIDRIVER_VERSION || FERRIJS_BYTECODE_ABI || BUNDLER_CONFIG_CANONICAL_JSON || SOURCE_TREE_DIGEST)`.
  - For single-file monitor checks (`check.test.ts` / plain script): `SOURCE_TREE_DIGEST = SHA-256(script_bytes || style)`.
  - For CI suites (`ferricheck run`): uses the existing content-addressed manifest digest from `ferricheck_core::suite::Manifest` directly!
- **Two-tier lookup**:
  1. In-memory `DashMap<[u8; 32], Arc<CachedArtifact>>` inside `ferridriver worker` (LRU bounded to 128 entries / 64 MiB), holding `{ bytecode: Arc<[u8]>, source_map: Option<Arc<str>>, collected: Option<Arc<CollectedTests>> }`.
  2. Disk cache under `--bytecode-cache-dir/<hex[0..2]>/<hex>.qbc` written via temp file + atomic `rename()`, touched on read, LRU-evicted on write when total directory size exceeds `--bytecode-cache-mb`.
- **Cross-binary safety**: `FERRIJS_BYTECODE_ABI` encodes `(env!("CARGO_PKG_VERSION"), ferrijs::BYTECODE_FORMAT_VERSION, target_arch, target_endian)`. Cache misses gracefully fall back to rolldown + QuickJS compile; corrupt cache files are unlinked and recompiled.

### 1.5 `ferricheck-runner` Integration and Warm Standby Sandbox Pool

#### `Isolation::Process` (`crates/ferricheck-runner/src/worker/`)

`Runner` holds an optional `ProcessWorkerPool` (enabled by default; disable with `--no-worker-pool` or `FERRICHECK_WORKER_POOL=0` for debugging):

```rust
// crates/ferricheck-runner/src/worker/pool.rs
pub struct WorkerPoolConfig {
  pub enabled: bool,
  pub max_contexts_per_worker: u32,    // default: 8
  pub max_rss_mb: u64,                 // default: 1536
  pub max_runs: u64,                   // default: 100
  pub max_age_secs: u64,               // default: 1800
  pub bytecode_cache_mb: u64,          // default: 256
}
```

- `exec/browser.rs`, `exec/suite.rs`, `exec/perf.rs`, `exec/accessibility.rs`, `exec/audit.rs`, and `exec/heap.rs` submit `job.*` commands to `WorkerClient` over stdin/stdout pipes.
- `WorkerClient` forwards `WorkerEventPayload::Reporter` lines directly into `exec/stream.rs` (zero temp-file tailing needed in worker mode) and translates `STOP` (`CancellationToken`) into `job.cancel`.
- If the worker process dies unexpectedly, `WorkerClient` fails only the jobs currently in flight on that worker with `Outcome::platform_error` (retried elsewhere) and respawns a fresh worker daemon with exponential backoff.

#### `Isolation::Sandbox` Warm Standby Pool (`crates/ferricheck-runner/src/sandbox/standby.rs`)

Public pools require `Isolation::Sandbox` (Docker, Podman, or Kubernetes gVisor/Kata pods). Cold-starting a container + booting Chromium takes 2-5 seconds per job.

**Invariant: zero cross-tenant reuse.** Every standby container is created empty, bound to at most one job, and destroyed unconditionally when that job completes, cancels, or fails.

```rust
// crates/ferricheck-runner/src/sandbox/standby.rs
#[derive(Debug, Clone, clap::Args)]
pub struct StandbyConfig {
  /// Number of pre-booted empty sandbox containers kept ready per browser kind.
  /// 0 disables pre-warming (current cold-start behavior).
  #[arg(long = "sandbox-standby", env = "FERRICHECK_SANDBOX_STANDBY", default_value_t = 2)]
  pub target_depth: u32,
  /// Maximum lifetime of an unclaimed standby sandbox before recycling.
  #[arg(long = "sandbox-standby-ttl-secs", env = "FERRICHECK_SANDBOX_STANDBY_TTL_SECS", default_value_t = 300)]
  pub max_idle_secs: u64,
}
```

Lifecycle:
1. **Pre-boot**: Background replenisher creates a standby container/pod with a fresh empty host scratch directory `/work/standby-<uuid>` (mode `0700`), no network (`--network none`), `ferricheck-sandbox` bridge listening on loopback proxy port, and `ferridriver worker --stdio --browsers chromium --max-runs 1` pre-warming one empty Chromium process on `about:blank`.
2. **Claim**: When a sandboxed browser job arrives matching default resource limits (`cpus`, `memory_mb`, `pids`, `disk_mb`, `seccomp`), the runner pops one `StandbyHandle` from the queue, binds the job's egress proxy/tunnel to the sandbox bridge's upstream mux, writes the job's files into `/work/standby-<uuid>/job/` (outside container, visible inside at the bind mount), and sends `job.run_test` / `job.audit` / `job.heap_leak` over the already-open worker stdio channel.
3. **Disposal**: On response, timeout, or cancellation, the runner reads uploaded artifacts from the host scratch dir, closes stdin (triggering `--exit-with-stdin`), and unconditionally executes `Container::destroy()` (`docker rm -f` / `kubectl delete pod --grace-period=0`). The replenisher immediately spawns a replacement standby container.
4. **Fallback**: If the standby queue is empty (burst traffic) or the job requires non-default limits (e.g., multi-worker suite unit needing `2 * cpus`), the runner falls back transparently to existing cold `Sandbox::start()`.

---

## 2. Unified Live Sessions in `ferridriver-session` and `browser serve`

Today `ferricheck-runner` maintains two completely separate live-session implementations:
- `crates/ferricheck-runner/src/session/cdp.rs` (3,751 lines): hand-rolled CDP client implementing `FramePacer`, adaptive JPEG quality tiers (`72`/`52`), 220 ms lossless PNG settle frames, runtime `Emulation.*` overrides, cross-frame `<select>` hit-testing, and tab chrome.
- `crates/ferricheck-runner/src/session/engine.rs` (1,352 lines): inline JavaScript strings (`EMULATE`, `CHROME`, `INPUT`, `PICK`, `LOGS`, `FRAME`) dispatched repeatedly over `ferridriver run` / MCP to emulate the same features for Firefox and WebKit.
- `crates/ferricheck-runner/src/session/evidence.rs` (2,499 lines): separate CDP observer vs. scripted log polling for replay evidence.

Wave 2 moves all five capabilities natively into `ferridriver-session` and extends `ferridriver browser serve` to Chromium, Firefox (BiDi), and WebKit.

### 2.1 `ferridriver browser serve` Cross-Engine and Co-Hosted Session Socket

Extend `crates/ferridriver-cli/src/commands/browser.rs` and `ferridriver/src/browser_server.rs`:

```text
ferridriver browser serve
  --browser <chromium|firefox|webkit>   (previously Chromium-only in serve)
  --session-socket <unix:///path|tcp://127.0.0.1:PORT>
  --session-token <SECRET>              (or FERRIDRIVER_SESSION_TOKEN)
  --emulate-device <NAME>               (initial device preset applied to managed pages)
  --viewport <WxH>
  --extra-headers-file <PATH>           (JSON object, redacted)
  --allow-navigate <GLOB>               (repeatable, see Section 3.1)
  --block-private-networks
```

When `--browser` is `firefox` or `webkit`, `browser serve` launches the browser via `ferridriver`'s BiDi or WebKit backend, binds `BrowserDispatcher` on `--session-socket`, and emits a single JSON line on stdout (when `--json` is passed, else the existing WebSocket endpoint line for backward compatibility):

```json
{
  "browser": "firefox",
  "wsEndpoint": "ws://127.0.0.1:41234/session",
  "sessionEndpoint": "unix:///tmp/fd-sess-abc.sock"
}
```

On Chromium, both the raw CDP `wsEndpoint` (needed for `SessionKind::Cdp` external Playwright/Puppeteer clients and `ferridriver mcp --connect`) AND the co-hosted `sessionEndpoint` share the same browser instance.

### 2.2 `ferridriver-session` Wire Protocol Extensions (`crates/ferridriver-session/src/protocol.rs`)

All additions are backward-compatible (additive verbs and `#[serde(default)]` fields on existing structs).

#### New Verb Constants

```rust
pub const SCREENCAST_ACK_VERB: &str = "screencast.ack";
pub const SCREENCAST_RESIZE_VERB: &str = "screencast.resize";
pub const EMULATION_SET_VERB: &str = "emulation.set";
pub const PICKER_HIT_TEST_VERB: &str = "picker.hit_test";
pub const PICKER_SELECT_VERB: &str = "picker.select";
pub const CHROME_VERB: &str = "chrome";
pub const EVIDENCE_SUBSCRIBE_VERB: &str = "evidence.subscribe";
pub const SECRET_FILL_VERB: &str = "secret.fill";
```

#### Adaptive Screencast and Lossless Settle Frames

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameFormat {
  #[default]
  Jpeg,
  Png,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
  #[default]
  Normal,
  Low,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quality: Option<u8>,              // Normal tier JPEG quality (default 72)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub low_quality: Option<u8>,          // Congested tier JPEG quality (default 52)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_width: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_height: Option<u32>,
  /// Enable congestion-based quality hysteresis & ack pacing.
  #[serde(default)]
  pub adaptive: bool,
  /// Emit a lossless PNG settle frame after motion stops.
  #[serde(default)]
  pub settle_png: bool,
  /// Idle delay before capturing settle PNG (default 220 ms).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub settle_delay_ms: Option<u64>,
  /// Drop settle PNG if encoded bytes exceed cap (default 2 MiB).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_settle_bytes: Option<usize>,
  /// Max deferral waiting for screencast.ack before self-pacing (default 50 ms).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ack_pacing_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastAckRequest {
  /// Highest frame sequence number flushed by the client to its downstream viewer.
  pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastResizeRequest {
  pub max_width: u32,
  pub max_height: u32,
  /// Pause frame capture when no viewers are watching and replay is inactive.
  #[serde(default)]
  pub paused: bool,
}
```

`EventPayload::Frame` adds four defaulted fields (no floats, keeping `arbitrary_precision` compatibility):

```rust
Frame {
  data: String,
  timestamp_ms: u64,
  viewport_width: u32,
  viewport_height: u32,
  #[serde(default)]
  seq: u64,
  #[serde(default)]
  format: FrameFormat,
  #[serde(default)]
  settle: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  quality_tier: Option<QualityTier>,
}
```

**Pacer state machine (`ferridriver-session/src/pacer.rs`):**
Ported directly from `ferricheck-runner/src/session/cdp.rs`:
- `in_flight = produced.saturating_sub(acked)`.
- `in_flight >= 2` for `CONGESTION_DROP_STREAK = 4` consecutive frames transitions `QualityTier::Normal -> Low`.
- `in_flight < 2` for `CONGESTION_RECOVER_STREAK = 12` consecutive frames transitions `Low -> Normal`, subject to `QUALITY_SWITCH_COOLDOWN = 2s`.
- Resize updates are debounced by `RESIZE_DEBOUNCE = 120ms`.
- Backend frame capture:
  - **Chromium**: native `Page.startScreencast` + deferred `Page.screencastFrameAck` (bounded by `ack_pacing_ms = 50ms`) + `Page.captureScreenshot(format: "png")` settle frame guarded by monotonic `frame_seq`.
  - **Firefox BiDi**: compositor-paced `browsingContext.captureScreenshot` loop (80 ms while input active within 2 s, 300 ms idle, JPEG encoding via `image` crate when `format == Jpeg`, direct PNG on settle), gated by the same `FramePacer` so congested links automatically lower JPEG quality and skip intermediate frames.
  - **WebKit**: native WebKit `Page.startScreencast` (already wired in `ferridriver/src/backend/webkit/`) with the same `FramePacer` + `Page.snapshotRect` lossless PNG settle frame.

#### Runtime Emulation (`emulation.set`)

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulationPatch {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<ViewportSize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub is_mobile: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub has_touch: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<String>,     // "light" | "dark" | "no-preference"
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<GeolocationPatch>,
  #[serde(default)]
  pub clear_geolocation: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub extra_http_headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulationResult {
  pub applied: Vec<String>,
  pub unsupported: Vec<String>,
}
```

Engine capability matrix for `emulation.set` (applied immediately to all open pages in the context and remembered for newly opened popups/tabs):

| Field | Chromium (CDP) | Firefox (BiDi) | WebKit |
| --- | --- | --- | --- |
| `viewport` | `Emulation.setDeviceMetricsOverride` | `browsingContext.setViewport` | `Page.setScreenSizeOverride` / `setViewportSize` |
| `deviceScaleFactor` / `isMobile` / `hasTouch` | `Emulation.setDeviceMetricsOverride` + `setTouchEmulationEnabled` | `devicePixelRatio` via `setViewport`; `isMobile`/`hasTouch` reported `unsupported` | Supported via WebKit emulation override |
| `colorScheme` | `Emulation.setEmulatedMedia` | `page.emulateMedia` | `Page.setForcedAppearance` |
| `geolocation` / `clearGeolocation` | `Emulation.setGeolocationOverride` + grant | `emulation.setGeolocationOverride` | `Emulation.setGeolocationOverride` |
| `locale` / `timezoneId` | `Emulation.setLocaleOverride` / `setTimezoneOverride` | `emulation.setLocaleOverride` / `setTimezoneOverride` (BiDi) | Reported `unsupported` mid-session |
| `userAgent` | `Emulation.setUserAgentOverride` | `emulation.setUserAgentOverride` (when supported) else `unsupported` | `Page.overrideUserAgent` |
| `extraHttpHeaders` | `Network.setExtraHTTPHeaders` | `network.addIntercept` header injection | `Network.setExtraHTTPHeaders` |

#### Native `<select>` Picker (`picker.hit_test`, `picker.select`) and Chrome Navigation (`chrome`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerHitTestRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  pub x: f64,
  pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerHitTestResult {
  /// None when (x, y) does not hit an enabled single-select <select>.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub picker: Option<NativePicker>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePicker {
  /// Frame chain indices from main frame to owning iframe (max depth 8).
  pub frame_path: Vec<usize>,
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
  pub options: Vec<NativePickerOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePickerOption {
  pub label: String,
  pub selected: bool,
  pub disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerSelectRequest {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page: Option<String>,
  pub x: f64,
  pub y: f64,
  pub index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ChromeRequest {
  Navigate { #[serde(default)] page: Option<String>, url: String },
  Back { #[serde(default)] page: Option<String> },
  Forward { #[serde(default)] page: Option<String> },
  Reload { #[serde(default)] page: Option<String> },
  NewTab { #[serde(default)] url: Option<String> },
  CloseTab { page: String },
}
```

Implemented once in `ferridriver/src/picker.rs` using `Frame::evaluate` + `Frame::child_frames()` walking up to 8 iframe levels — identical across Chromium, Firefox, and WebKit.

#### Unified Replay Evidence Stream (`evidence.subscribe`)

Replaces both `cdp.rs`/`evidence.rs` raw CDP subscriptions and `engine.rs` `LOGS` polling scripts:

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSubscribeRequest {
  #[serde(default = "yes")]
  pub console: bool,
  #[serde(default = "yes")]
  pub network: bool,
  #[serde(default = "yes")]
  pub pages: bool,
  #[serde(default)]
  pub include_headers: bool,
  #[serde(default = "default_max_text")]
  pub max_text_bytes: usize,     // default 4000
}
```

New `EventPayload` variants emitted on the `evidence.subscribe` stream (already secret-redacted via `ferridriver-trace::redact::Redactor` before leaving `ferridriver`):

```rust
EvidenceConsole {
  page: String,
  ts_ms: u64,
  source: String,        // "console" | "pageerror"
  level: String,
  text: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  line: Option<u32>,
},
EvidenceNetwork {
  page: String,
  request_id: String,
  ts_ms: u64,
  method: String,
  url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  status: Option<u16>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  duration_ms: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  mime_type: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  transfer_bytes: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  failure: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  request_headers: Vec<(String, String)>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  response_headers: Vec<(String, String)>,
},
EvidencePage {
  page: String,
  ts_ms: u64,
  kind: String,          // "opened" | "navigated" | "title" | "closed"
  url: String,
  #[serde(default)]
  title: String,
},
```

### 2.3 `ferricheck-runner/src/session/` Shrinkage Plan

| File | Current LOC | Wave 2 Target | Responsibility after Wave 2 |
| --- | --- | --- | --- |
| `session/cdp.rs` | 3,751 | Removed (deleted) | All screencast pacing, settle PNG, emulation, picker, and tab chrome moved into `ferridriver-session`. |
| `session/engine.rs` | 1,352 | Removed (deleted) | All Firefox/WebKit JS script workarounds replaced by native `ferridriver-session` verbs. |
| `session/driver.rs` (new) | 0 | ~450 | Single engine-agnostic client over `ferridriver-session` (`screencast`, `screencast.ack`, `screencast.resize`, `input`, `chrome`, `emulation.set`, `picker.*`, `evidence.subscribe`, `recorder.*`, `secret.fill`) for Chromium, Firefox, and WebKit. |
| `session/evidence.rs` | 2,499 | ~650 | Pure replay segment zip writer (`replay-NNNN.zip`), 30 s `evidence.json.gz` checkpoint uploader, and `RunnerEvent` forwarder consuming `EventPayload::Evidence*` (all CDP/JS collection code deleted). |
| `session/served.rs` | 799 | ~500 | Launches `ferridriver browser serve --browser <engine> --session-socket ...` uniformly for all three engines; retains `wlandr` Wayland display path and raw CDP mux pass-through for `SessionKind::Cdp`. |

Net reduction in `ferricheck-runner`: **~6,000 lines deleted, ~450 lines added**.

---

## 3. Engine-Level Agent Security in `ferridriver`

Today `ferridriver` sandboxes only the QuickJS script realm (`[scripting].permissions`), while the browser itself has unrestricted navigation (relying on `ferricheck`'s external egress proxy for SSRF defense), secret filling relies on `ferricheck` runner-side workarounds, and WebMCP `consequential` annotations are informational only.

Wave 2 enforces all three security boundaries inside `ferridriver` itself so local MCP agents, CLI runs, and `ferricheck` runners inherit identical defense-in-depth.

### 3.1 Browser Navigation Egress Policy (`allow.navigate`)

#### Configuration Schema (`ferridriver-config/src/navigation.rs`)

```toml
[browser.policy]
allowNavigate = ["https://app.example.com/**", "https://*.example.com/**"]
denyNavigate = ["https://admin.example.com/**"]
blockPrivateNetworks = true
allowSchemes = ["http", "https"]
enforceSubresources = false
```

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigationPolicy {
  /// Empty means allow all origins not matching `deny_navigate` / private-network rules.
  /// Non-empty acts as a strict allowlist (glob patterns matched against origin + path).
  pub allow_navigate: Vec<String>,
  /// Always takes precedence over `allow_navigate`.
  pub deny_navigate: Vec<String>,
  /// Block navigation (and redirects) resolving to loopback, RFC 1918, RFC 4193,
  /// link-local (169.254.0.0/16 incl. cloud IMDS), multicast, or CGNAT (100.64.0.0/10).
  pub block_private_networks: bool,
  /// Permitted URL schemes. Defaults to `["http", "https"]` whenever any policy rule is set;
  /// `about:blank` is always permitted for initial page creation.
  pub allow_schemes: Vec<String>,
  /// When true, also enforce allow/deny/private-network checks on subresource requests
  /// (fetch, XHR, script, img, WebSocket) in addition to document/iframe navigations.
  pub enforce_subresources: bool,
}
```

#### Enforcement Architecture (`ferridriver/src/navigation_policy.rs`)

1. **Pre-navigation check**: `Page::goto`, `Frame::goto`, `chrome.navigate`, and MCP `navigate` validate the URL synchronously against `NavigationPolicy` before sending the protocol command.
2. **Protocol-level redirect and link-click interception**: Installed automatically on every `BrowserContext` when `policy.is_active()`:
   - **Chromium (CDP)**: `Fetch.enable` with `RequestPattern { resource_type: Some("Document"), request_stage: Some("Request") }` (or all types when `enforce_subresources = true`). On `Fetch.requestPaused`, evaluate URL + redirect target; abort with `Fetch.failRequest(BlockedByClient)` if denied.
   - **Firefox (BiDi)**: `network.addIntercept(phases: ["beforeRequestSent"])` -> `network.failRequest` if denied.
   - **WebKit**: route interceptor failing disallowed document navigations before network send.
3. **DNS-rebinding defense**: When `block_private_networks == true`, before approving a paused request, resolve the host via `tokio::net::lookup_host` (with 2 s timeout and 30 s per-host cache) and reject if *any* returned `IpAddr` is non-global (`is_loopback`, RFC 1918, `169.254.0.0/16`, `100.64.0.0/10`, `fc00::/7`, `fe80::/10`, `::ffff:0:0/96` mapped private IPv4). When running behind an explicit corporate/tunnel proxy (`ProxyConfig`), skip local DNS resolution and delegate IP validation to the proxy while still enforcing scheme and glob rules.
4. **Typed error**: `FerriError::NavigationBlocked { url, reason }` returned to scripts, MCP callers, and session clients.

### 3.2 Origin-Scoped Native `fill_secret`

#### Configuration Schema (`ferridriver-config/src/secrets.rs`)

Extends existing `SecretsConfig`:

```toml
[secrets]
env = ["APP_PASSWORD", "MFA_SEED"]

[secrets.scopes]
APP_PASSWORD = ["https://login.acme.com", "https://*.acme.com"]
MFA_SEED = ["https://login.acme.com"]
```

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SecretsConfig {
  pub file: Option<String>,
  pub env: Vec<String>,
  /// Optional origin allowlist per secret name.
  /// Entries are scheme + host (+ optional port), supporting leading `*.` subdomain wildcards.
  /// If `require_scope` is true (default in MCP/agent mode), a secret without a scope entry
  /// cannot be filled on any origin.
  pub scopes: BTreeMap<String, Vec<String>>,
  #[serde(default)]
  pub require_scope: bool,
}
```

#### Execution Contract (`ferridriver/src/secret_fill.rs`)

Exposed on three surfaces:
- Rust/JS API: `locator.fillSecret(secretName, options?)` and `page.fillSecret(selector, secretName, options?)`.
- MCP tool: `fill_secret { session?, ref_or_selector, secret_name, press_enter? }` in `ferridriver-mcp/src/tools/content.rs`.
- Session verb: `secret.fill { page?, selector, secretName, pressEnter? }`.

Strict 6-step execution sequence:
1. Resolve secret name in host-side `SecretStore` (never passed from the LLM or JS caller as a literal value). If missing -> `FerriError::SecretNotFound { name }`.
2. Resolve target element and its **owning frame URL** plus **every ancestor frame URL** up to the top-level document.
3. Parse exact RFC 6454 origin `(scheme, host, port)` of the owning frame (and require top-level origin match unless `allowCrossOriginFrame` is explicitly configured for SSO iframes). Reject `about:blank`, `data:`, `javascript:`, or non-HTTPS origins (except `http://localhost` / `http://127.0.0.1` when explicitly listed in `scopes`).
4. Check `SecretPolicy::matches(secret_name, origin)`. On mismatch -> return `FerriError::SecretOriginDenied { secret_name, actual_origin }` **without focusing or typing into the element**.
5. Focus the element and inject the value directly via backend keyboard/input dispatch (`Input.insertText` / BiDi `input.performActions`), never returning the value in JS eval results or tool output.
6. Register the value with the context's `Redactor` and record the trace action with `params: { secretName, redacted: true }` so neither `trace.trace` nor `error-context.md` ever contains plaintext.

#### `ferricheck` Integration (Migration `0228_secret_origin_scopes.sql`)

```sql
-- 0228_secret_origin_scopes.sql
ALTER TABLE project_variables
  ADD COLUMN allowed_origins text[] NOT NULL DEFAULT '{}';

COMMENT ON COLUMN project_variables.allowed_origins IS
  'Origin patterns (e.g. https://app.example.com) where native fill_secret may inject this secret.';
```

- `SessionTask` adds `pub secret_origins: BTreeMap<String, Vec<String>>` (populated for every secret listed in `SessionTask::fill`).
- `ferricheck-server/src/agent/tools.rs` replaces the custom harness `fill_secret` script injection with `ferridriver`'s native `fill_secret` MCP tool, keeping raw secrets strictly out of LLM context and protected against prompt-injection origin spoofing.

### 3.3 WebMCP `consequential` Confirmation Hook

`ferridriver/src/web_mcp.rs` already parses `annotations.consequential: Option<bool>` from `document.modelContext` and declarative `<form toolname>` tools.

#### Configuration (`ferridriver-config/src/mcp.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebMcpConsequentialPolicy {
  /// Always allow (backward-compatible for local unattended scripts).
  Allow,
  /// Require MCP elicitation approval or one-time confirmation_token (default for MCP server).
  #[default]
  RequireConfirmation,
  /// Refuse all consequential WebMCP tool invocations.
  Deny,
}
```

#### Hook & Wire Contract (`ferridriver/src/web_mcp.rs`, `ferridriver-mcp/src/tools/webmcp.rs`)

1. Before `webmcp_call` invokes a tool, `ferridriver-mcp` inspects the tool's metadata (fetching via `webmcp.tools()` if not cached on the current document navigation generation).
2. A tool is considered consequential if `annotations.consequential == Some(true)` OR `annotations.read_only == Some(false)` when `policy == RequireConfirmation` and `strict_mode == true` (default triggers on `annotations.consequential == Some(true)`).
3. If consequential and policy is `Deny`: immediately return MCP tool error `consequential_tool_denied`.
4. If consequential and policy is `RequireConfirmation`:
   - If the caller supplied `confirmation_token: Option<String>` matching a pending single-use HMAC-bound token `(session_id, frame_origin, tool_name, canonical_input_sha256, expires_at <= now + 300s)`, consume the token and execute.
   - Else if the connected MCP client advertised `elicitation` capability, send an MCP `elicitation/create` request showing `{ tool, frameOrigin, description, input }` and proceed only if `action == "accept"`.
   - Else mint a single-use `confirmation_token` (valid 300 s, stored in server session memory) and return a structured `CallToolResult` with `is_error = false`:
     ```json
     {
       "status": "confirmation_required",
       "tool": "checkout_submit_order",
       "frameOrigin": "https://shop.example.com",
       "reason": "Tool is annotated consequential=true and requires explicit human approval.",
       "input": { "cartId": "c_123" },
       "confirmationToken": "wmc_019..."
     }
     ```
5. In `ferricheck-server/src/agent/run.rs`, when `browser_webmcp_call` returns `status == "confirmation_required"`, the agent loop automatically surfaces an approval prompt via `request_human` (or creates a proposal when no human is watching) and replays `browser_webmcp_call` with `confirmationToken` only after approval.

---

## 4. Unified `audit` and `heap` Check Kinds in `ferricheck`

`ferridriver` already ships `ferridriver-audits` (24 Lighthouse SEO/Best-Practices/Security header audits + unified `AuditReport`/`AuditBudget` combining Performance, Accessibility, Best Practices, SEO, and Security) and `ferridriver-heap` (V8 heap snapshot graph, dominators, retaining paths, detached DOM, and `Analysis::detect_leaks`). Wave 2 exposes both as first-class scheduled check kinds in `ferricheck`.

### 4.1 `CheckKind` and `CheckConfig` (`crates/ferricheck-core/src/`)

Add two variants to `CheckKind` (`model.rs`) and `CheckConfig` (`check.rs`):

```rust
// model.rs
CheckKind {
  // ... existing variants ...
  Audit = "audit",
  Heap = "heap",
}
// Both return true for CheckKind::uses_browser() and CheckKind::needs_runner().
```

#### `AuditConfig` (`crates/ferricheck-core/src/audit.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AuditCategoryKind {
  Performance,
  Accessibility,
  BestPractices,
  Seo,
  Security,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditConfig {
  pub url: String,
  /// Preset ("mobile" | "desktop") or Playwright device name from device registry.
  #[serde(default = "default_preset")]
  pub preset: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// Categories to evaluate; empty defaults to all five.
  #[serde(default = "default_audit_categories")]
  pub categories: Vec<AuditCategoryKind>,
  /// Optional setup script run before auditing (e.g. sign-in or dismiss cookie banner).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  /// Optional extra HTTP headers (supports {{SECRET}} interpolation).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub headers: Vec<Header>,
  /// Thresholds evaluated via ferridriver_audits::AuditBudget.
  #[serde(default)]
  pub budget: AuditBudgetConfig,
  /// Security audit IDs that MUST pass regardless of aggregate security score
  /// (subset of: csp-xss, has-hsts, origin-isolation, clickjacking-mitigation, trusted-types-xss).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub required_security_audits: Vec<String>,
  /// Audit IDs excluded from evaluation (max 50).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub exclude_audits: Vec<String>,
  /// Axe-core rule tags when Accessibility category is enabled.
  #[serde(default)]
  pub a11y_tags: Vec<String>,
  #[serde(default)]
  pub capture: CapturePolicy,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditBudgetConfig {
  pub min_performance: Option<u8>,
  pub min_accessibility: Option<u8>,
  pub min_best_practices: Option<u8>,
  pub min_seo: Option<u8>,
  pub min_security: Option<u8>,
  pub max_lcp_ms: Option<f64>,
  pub max_fcp_ms: Option<f64>,
  pub max_tbt_ms: Option<f64>,
  pub max_cls: Option<f64>,
  pub max_a11y_violations: Option<u32>,
}
```

#### `HeapConfig` (`crates/ferricheck-core/src/heap.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeapConfig {
  /// Target URL loaded before baseline snapshot (optional if setup_script navigates).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Optional one-time setup script executed before the baseline heap snapshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  /// User interaction loop repeated `iterations` times between baseline and final snapshots.
  /// Must leave the page in the same logical state (e.g., open/close modal, navigate A -> B -> A).
  pub action_script: String,
  /// Number of action iterations between baseline and final snapshot (1..=20, default 3).
  #[serde(default = "default_iterations")]
  pub iterations: u8,
  /// Force explicit V8 GC (`HeapProfiler.collectGarbage`) before baseline and final snapshots.
  #[serde(default = "yes")]
  pub gc_before_snapshot: bool,
  /// Leak report tuning (mapped to ferridriver_heap::LeakOptions).
  #[serde(default = "default_min_delta_bytes")]
  pub min_class_delta_bytes: i64,     // default 10_000
  #[serde(default = "default_top_classes")]
  pub top_classes: u8,                // 1..=25, default 10
  /// Budgets that fail the check when breached.
  #[serde(default)]
  pub budgets: HeapBudgets,
  /// Keep raw gzipped .heapsnapshot files on failure/always (capped at 64 MiB compressed).
  #[serde(default)]
  pub capture: CapturePolicy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeapBudgets {
  pub max_v8_delta_bytes: Option<i64>,
  pub max_native_delta_bytes: Option<i64>,
  pub max_total_delta_bytes: Option<i64>,
  pub max_detached_dom_delta_count: Option<i64>,
  pub max_detached_dom_delta_bytes: Option<i64>,
  pub max_single_class_delta_bytes: Option<i64>,
}
```

### 4.2 Bounded `RunDetail` Payloads and Artifacts

To keep Postgres `runs.detail` JSONB small (< 64 KiB):
- `RunDetail::audit: Option<AuditRunSummary>`: stores `scores: AuditScores`, `metrics: AuditMetrics`, `budget_violations: Vec<BudgetViolation>`, `security_audits: Vec<AuditItemSummary>` (the 5 security headers with pass/fail and clipped explanations), and top 25 failing audits with at most 5 items each. Full interactive scorecard (`audit-report.html`) and full report (`audit-report.json`) upload to object storage as `ArtifactKind::AuditHtml` / `ArtifactKind::AuditJson`.
- `RunDetail::heap: Option<HeapLeakRunSummary>`: stores `baseline_bytes`, `final_bytes`, `v8_delta_bytes`, `native_delta_bytes`, `total_delta_bytes`, `detached_dom_delta_count`, `detached_dom_delta_bytes`, top 10 `LeakedClass` entries (each with up to 2 retaining paths of depth <= 12, clipped to 512 chars), top 5 `DetachedDomItem`, and `budget_violations`. Full report uploads as `heap-leak.json` (`ArtifactKind::HeapReport`); raw snapshots upload only when `capture` requests them as `baseline.heapsnapshot.gz` / `final.heapsnapshot.gz`.

### 4.3 Runner Execution (`exec/audit.rs` and `exec/heap.rs`)

- **Audit executor**: dispatches `job.audit` to the warm `ferridriver worker` (falling back to `ferridriver audit <url> --format json --html out/audit-report.html`). Evaluates `AuditBudget::evaluate` + `required_security_audits` breaches. Missing `axe-core` when `Accessibility` is requested returns `ErrorCause::Platform` (matching `exec/accessibility.rs`).
- **Heap executor**: Chromium-only (`Requirements::browser = Some(BrowserName::Chromium)`). Dispatches `job.heap_leak` to `ferridriver worker`:
  1. Run `url` navigation + optional `setup_script` + 1 warmup iteration (eliminates lazy JIT/cache first-use noise).
  2. Collect GC (`HeapProfiler.collectGarbage`), take baseline `HeapSnapshot`.
  3. Run `action_script` for `iterations` times.
  4. Collect GC, take final `HeapSnapshot`.
  5. Run `after.detect_leaks(&before, &opts)` in Rust via `ferridriver-heap`.
  6. Judge against `HeapBudgets`; emit `FailureKind::Budget` verdict naming the worst leaking class and its shortest retaining path.

### 4.4 SQL Migrations (`0229` and `0230`)

```sql
-- 0229_audit_heap_checks.sql
ALTER TABLE checks DROP CONSTRAINT checks_kind_check;
ALTER TABLE checks ADD CONSTRAINT checks_kind_check
  CHECK (kind IN (
    'http', 'tcp', 'browser', 'performance', 'heartbeat',
    'dns', 'ssl', 'multistep', 'accessibility', 'audit', 'heap'
  ));

-- 0230_audit_scores_hourly.sql
CREATE TABLE check_audit_scores_hourly (
  check_id          uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id       uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  hour              timestamptz NOT NULL,
  samples           int4 NOT NULL DEFAULT 0,
  perf_sum          int4 NOT NULL DEFAULT 0,
  a11y_sum          int4 NOT NULL DEFAULT 0,
  bp_sum            int4 NOT NULL DEFAULT 0,
  seo_sum           int4 NOT NULL DEFAULT 0,
  security_sum      int4 NOT NULL DEFAULT 0,
  heap_delta_max    int8,
  detached_dom_max  int8,
  PRIMARY KEY (check_id, location_id, hour)
);
CREATE INDEX check_audit_scores_hourly_hour ON check_audit_scores_hourly (hour);
```

Upserted inside the single run-recording transaction in `crates/ferricheck-server/src/engine/record.rs` alongside `check_vitals_hourly`, powering trend charts on check detail pages without scanning `runs`.

### 4.5 API and Protocol Surface

- Existing check CRUD endpoints (`/api/v1/orgs/{org}/projects/{project}/checks`) accept `kind: "audit"` and `kind: "heap"` directly via `CheckConfig`.
- New trend endpoint: `GET /api/v1/orgs/{org}/projects/{project}/checks/{check}/audit-trends?from=...&to=...` reading `check_audit_scores_hourly`.
- `PROTOCOL_VERSION` bumps from `5` to `6`:
  - `Capabilities` gains `worker_pool: bool` and `standby_sandboxes: u32` (default false/0).
  - `SessionTask` gains `secret_origins: BTreeMap<String, Vec<String>>` and `navigation_policy: Option<NavigationPolicy>`.
  - `ArtifactKind` gains `AuditHtml`, `AuditJson`, `HeapReport`, `HeapSnapshot`.

---

## 5. Wave 2 Verification Plan

1. **Worker daemon (`ferridriver` unit & integration)**:
   - Roundtrip tests for all `WorkerCommand` / `WorkerFrame` types; verify > 64 MiB frame rejection.
   - Context isolation test: parallel jobs writing distinct cookies/localStorage/service workers verify zero cross-contamination.
   - Recycle tests: `--max-runs 2`, `--max-rss-mb 1`, and artificial hung-context timeout all emit `PoolRecycled` and leave zero orphaned Chromium processes (`pgrep` check).
   - Bytecode cache hit/miss test: second run skips rolldown/compile (`bytecode_cache_hits == 1`) and executes in < 80 ms startup overhead.
2. **Standby sandbox pool (`ferricheck-runner` integration)**:
   - Verify standby container holds zero job files prior to assignment, executes a check in < 200 ms launch overhead, and is unconditionally removed after job completion.
3. **Unified sessions (`ferridriver-session` + `ferricheck-server/tests/sessions.rs`)**:
   - Matrix test across Chromium, Firefox, and WebKit for `screencast` + `screencast.ack` congestion hysteresis, settle PNG emission, `emulation.set` (asserting accurate `applied` vs `unsupported`), nested-iframe `picker.hit_test` + `picker.select`, `chrome`, and secret-redacted `evidence.subscribe`.
4. **Engine security (`ferridriver` + `ferricheck-server/tests/agent.rs`)**:
   - `allow.navigate`: direct deny, 302 redirect to `http://169.254.169.254/latest/meta-data/`, DNS-rebinding mock resolver returning `127.0.0.1`, `file:///etc/passwd` — all fail with `NavigationBlocked`.
   - `fill_secret`: allowed origin succeeds, trace & MCP response contain `[REDACTED:...]`; mismatched origin and cross-origin iframe fail with `SecretOriginDenied` before focus.
   - WebMCP confirmation: `consequential = true` tool returns `confirmation_required` token; replaying with mismatched input or expired token fails; replaying with valid token executes once and rejects replay.
5. **Audit & Heap checks (`ferricheck-runner` + `ferricheck-server/tests/execution.rs`)**:
   - `kind: audit` against local fixture missing CSP/HSTS fails `required_security_audits` and persists `check_audit_scores_hourly`.
   - `kind: heap` against deterministic detached-DOM + global-array leak fixture fails `max_detached_dom_delta_count` and surfaces retaining path in `Verdict`.
