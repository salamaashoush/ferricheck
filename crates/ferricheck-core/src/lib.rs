//! Types shared by the control plane, the runner and the CLI: what a check
//! is, how a result is judged, and the wire protocol between them.

pub mod accessibility;
pub mod assertion;
pub mod audit;
pub mod bot_auth;
pub mod browser;
pub mod capture;
pub mod check;
pub mod check_api;
pub mod compare;
pub mod detail;
pub mod heap;
pub mod llm_check;
pub mod mcp_check;
pub mod mobile;
pub mod model;
pub mod mux;
pub mod net;
pub mod policy;
pub mod protocol;
pub mod recording;
pub mod sandbox;
pub mod session;
#[cfg(feature = "shutdown")]
pub mod shutdown;
pub mod slo;
pub mod stats;
pub mod suite;
pub mod text;
pub mod tls;
pub mod tool_doc;
pub mod trace;
pub mod tunnel;
pub mod visual;
pub mod webmcp_check;

pub use accessibility::AccessibilityConfig;
pub use assertion::{Assertion, AssertionResult, Comparison, Source};
pub use audit::{AuditBudgets, AuditCategory, AuditConfig};
pub use check::{
  ApiStep, BrowserConfig, BrowserContext, BrowserName, Budget, CheckConfig, ColorScheme, ConfigError, Credentials,
  Device, DnsConfig, Extract, Geolocation, HeartbeatConfig, HttpConfig, Metric, MetricBudget, MultistepConfig, Network,
  NetworkPreset, PerformanceConfig, RecordType, ScriptStyle, SslConfig, TcpConfig, Viewport,
};
pub use heap::{HeapBudgets, HeapConfig};
pub use llm_check::{LlmCheckConfig, LlmProviderFormat};
pub use mcp_check::{McpCheckConfig, McpToolCallCheck};
pub use model::{
  ChannelKind, CheckKind, DefaultAccess, ErrorCause, IncidentStatus, Isolation, JobKind, ProjectRole, Resource,
  RetryBackoff, Role, RunStatus, RunStrategy, SessionKind, Severity, SuiteMode, Trigger,
};
pub use policy::RunPolicy;
pub use session::{ActiveDisplay, SessionDisplay};
pub use tls::TlsOptions;
pub use trace::TraceContext;
pub use webmcp_check::{ExpectedWebmcpTool, WebmcpCallAssertion, WebmcpCheckConfig};
