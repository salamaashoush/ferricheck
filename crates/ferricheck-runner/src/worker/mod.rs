//! Warm `ferridriver worker` client and process pool for `Isolation::Process`.
//!
//! Keeps long-lived `ferridriver worker --stdio --exit-with-stdin` daemons warm
//! so checks avoid repeated browser cold-launches and JS re-bundling while
//! falling back cleanly to cold CLI execution when the installed `ferridriver`
//! binary does not yet support the `worker` subcommand.

pub mod client;
pub mod pool;

pub use client::{
  BrowserPoolStats, ClientError, HelloResponse, JobAuditArgs, JobHeapCheckArgs, JobRunScriptArgs, JobRunTestArgs,
  MAX_FRAME_BYTES, NavigationPolicy, PoolRecycleArgs, PoolStats, RecycleReason, WORKER_PROTOCOL_VERSION, WorkerClient,
  WorkerCommand, WorkerError, WorkerErrorCode, WorkerEvent, WorkerEventPayload, WorkerFrame, WorkerResponse,
  WorkerSpawnConfig, WorkerVerb,
};
pub use pool::{
  ProcessWorkerFactory, ProcessWorkerPool, SlotSnapshot, WorkerFactory, WorkerPoolConfig, probe_worker_support,
};
