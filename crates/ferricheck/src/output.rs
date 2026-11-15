//! What a command prints ([`ferricheck_cli_common::output`]), and the exit
//! codes and error codes of the CLI's own: 2 when the command needs
//! confirming (`--yes`), 3 when `run` has no verdict (the platform could
//! not run the suite, or it was cancelled), and the API's code for a
//! request it refused.

pub use ferricheck_cli_common::output::{Failure, Output, print, table};

use crate::remote::ApiFailure;

pub const CONFIRMATION_EXIT: u8 = 2;
/// A suite run without a verdict, so CI can tell "the grid failed" from
/// "your tests failed".
pub const NOT_JUDGED_EXIT: u8 = 3;

/// The code `--output json` names for an error that is no [`Failure`].
pub fn error_code(error: &anyhow::Error) -> Option<String> {
  if let Some(api) = error.downcast_ref::<ApiFailure>() {
    Some(api.code.clone())
  } else if error.downcast_ref::<reqwest::Error>().is_some() {
    Some("unreachable".to_owned())
  } else {
    None
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use reqwest::StatusCode;
  use serde_json::json;

  use super::error_code;
  use crate::remote::ApiFailure;

  #[test]
  fn a_refused_request_is_named_by_the_api_code() {
    let refused = ApiFailure {
      status: StatusCode::NOT_FOUND,
      code: "not_found".to_owned(),
      message: "check not found".to_owned(),
      body: json!({}),
      retry_after: Some(Duration::from_secs(1)),
    };
    assert_eq!(error_code(&refused.into()).as_deref(), Some("not_found"));
    assert_eq!(error_code(&anyhow::anyhow!("reading ferricheck.toml")), None);
  }
}
