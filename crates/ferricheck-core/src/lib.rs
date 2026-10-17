//! Types shared by the control plane and the runner: what a check is, how a
//! result is judged, and the wire protocol between them.

pub mod assertion;
pub mod capture;
pub mod check;
pub mod compare;
pub mod detail;
pub mod model;
pub mod net;
pub mod protocol;
pub mod stats;

pub use assertion::{Assertion, AssertionResult, Comparison, Source};
pub use check::{
  BrowserConfig, BrowserName, Budget, CheckConfig, ConfigError, Device, HeartbeatConfig, HttpConfig, Metric,
  PerformanceConfig, TcpConfig,
};
pub use model::{ChannelKind, CheckKind, IncidentStatus, JobKind, Role, RunStatus, Trigger};
