//! Warm `ferridriver worker` client and process pool for `Isolation::Process`.
//!
//! Keeps long-lived `ferridriver worker --stdio --exit-with-stdin` daemons warm
//! so checks avoid repeated browser cold-launches and JS re-bundling while
//! falling back cleanly to cold CLI execution when the installed `ferridriver`
//! binary does not yet support the `worker` subcommand.

pub mod client;
pub mod pool;

pub use client::{
  BrowserSlotState, BrowserSlotStats, ClientError, JobAuditArgs, JobHeapCheckArgs, JobRunScriptArgs, JobRunTestArgs,
  MAX_FRAME_BYTES, NavigationPolicy, PingResponse, RecycleArgs, WORKER_PROTOCOL_VERSION, WireContextOptions,
  WireProxyConfig, WireViewport, WorkerClient, WorkerCommand, WorkerError, WorkerErrorCode, WorkerEvent,
  WorkerEventPayload, WorkerFrame, WorkerResponse, WorkerSpawnConfig, WorkerStatsResponse, WorkerVerb,
};
pub use pool::{
  ProcessWorkerFactory, ProcessWorkerPool, SlotSnapshot, WorkerFactory, WorkerPoolConfig, probe_worker_support,
};
