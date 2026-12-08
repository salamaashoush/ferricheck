//! Check execution engine and secret redactor shared by local CLI runs
//! (`ferricheck test --local`) and the remote runner daemon (`ferricheck-runner`).

pub mod egress;
pub mod exec;
pub mod hooks;
pub mod secrets;
pub mod visual;
pub mod worker;

pub use exec::{Context, LocalFile, Outcome, Owner, Policy, STOP, STOP_GRACE, execute};
pub use secrets::Secrets;
