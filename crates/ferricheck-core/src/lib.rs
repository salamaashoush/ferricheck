//! Types shared by the control plane and the runner: what a check is, how a
//! result is judged, and the wire protocol between them.

pub mod assertion;
pub mod capture;
pub mod check;
pub mod compare;
pub mod detail;
pub mod model;
pub mod net;
pub mod policy;
pub mod protocol;
pub mod stats;

pub use assertion::{Assertion, AssertionResult, Comparison, Source};
pub use check::{
  BrowserConfig, BrowserContext, BrowserName, Budget, CheckConfig, ColorScheme, ConfigError, Credentials, Device,
  Geolocation, HeartbeatConfig, HttpConfig, Metric, PerformanceConfig, TcpConfig, Viewport,
};
pub use model::{ChannelKind, CheckKind, IncidentStatus, JobKind, RetryBackoff, Role, RunStatus, RunStrategy, Trigger};
pub use policy::RunPolicy;
