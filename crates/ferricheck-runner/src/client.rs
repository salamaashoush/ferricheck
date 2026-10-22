//! The runner's side of the protocol in `ferricheck_core::protocol`.

use std::time::Duration;

use anyhow::{Context, bail};
use ferricheck_core::protocol::{Artifact, ClaimRequest, ClaimResponse, LiveStep, RunReport};
use ferricheck_core::recording::RecordingOutcome;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use uuid::Uuid;

#[derive(Clone)]
pub struct ControlPlane {
  http: reqwest::Client,
  /// The same, held to HTTP/1.1 for the recording socket: a WebSocket is
  /// an HTTP/1.1 upgrade.
  sockets: reqwest::Client,
  base: url::Url,
}

impl ControlPlane {
  /// `extra_roots` are trusted beside the system's, for a control plane
  /// reached through a proxy that inspects TLS.
  pub fn new(
    base: url::Url,
    token: &str,
    extra_roots: &[rustls::pki_types::CertificateDer<'static>],
  ) -> anyhow::Result<Self> {
    let mut headers = HeaderMap::new();
    let mut auth =
      HeaderValue::from_str(&format!("Bearer {token}")).context("the runner token has invalid characters")?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);
    let roots = extra_roots
      .iter()
      .map(|der| reqwest::Certificate::from_der(der))
      .collect::<Result<Vec<_>, _>>()?;
    let builder = || {
      reqwest::Client::builder()
        .user_agent(concat!("ferricheck-runner/", env!("CARGO_PKG_VERSION")))
        .default_headers(headers.clone())
        .tls_certs_merge(roots.clone())
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
    };
    Ok(Self {
      http: builder().build()?,
      sockets: builder().http1_only().build()?,
      base,
    })
  }

  fn url(&self, path: &str) -> anyhow::Result<url::Url> {
    Ok(self.base.join(path)?)
  }

  pub async fn claim(&self, request: &ClaimRequest) -> anyhow::Result<ClaimResponse> {
    let response = self
      .http
      .post(self.url("runner/v1/claim")?)
      .timeout(Duration::from_millis(u64::from(request.wait_ms)) + Duration::from_secs(15))
      .json(request)
      .send()
      .await?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
      bail!("the control plane rejected the runner token");
    }
    Ok(response.error_for_status()?.json().await?)
  }

  pub async fn upload(&self, job: Uuid, name: &str, content_type: &str, bytes: Vec<u8>) -> anyhow::Result<Artifact> {
    let response = self
      .http
      .put(self.url(&format!("runner/v1/jobs/{job}/artifacts/{name}"))?)
      .timeout(Duration::from_secs(120))
      .header(CONTENT_TYPE, content_type)
      .body(bytes)
      .send()
      .await?;
    Ok(response.error_for_status()?.json().await?)
  }

  pub async fn progress(&self, job: Uuid, steps: &[LiveStep]) -> anyhow::Result<()> {
    self
      .http
      .put(self.url(&format!("runner/v1/jobs/{job}/progress"))?)
      .timeout(Duration::from_secs(5))
      .json(steps)
      .send()
      .await?
      .error_for_status()?;
    Ok(())
  }

  /// The socket a recording's frames, steps and commands cross.
  pub async fn recording_socket(
    &self,
    job: Uuid,
  ) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
    let url = self.url(&format!("runner/v1/recordings/{job}/socket"))?;
    ferricheck_core::recording::websocket(self.sockets.get(url)).await
  }

  /// Reports how a recording ended, retrying transient failures: the spec
  /// exists nowhere else.
  pub async fn finish_recording(&self, job: Uuid, outcome: &RecordingOutcome) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/recordings/{job}/finish"))?;
    let mut delay = Duration::from_millis(500);
    for attempt in 1..=5 {
      let result = self
        .http
        .post(url.clone())
        .timeout(Duration::from_secs(30))
        .json(outcome)
        .send()
        .await;
      match result {
        Ok(response) if response.status().is_success() => return Ok(()),
        Ok(response) if response.status().is_client_error() => {
          bail!(
            "the control plane refused how the recording ended: {}",
            response.text().await.unwrap_or_default()
          )
        },
        Ok(response) => tracing::warn!(attempt, status = %response.status(), "reporting a recording failed"),
        Err(error) => tracing::warn!(attempt, %error, "reporting a recording failed"),
      }
      tokio::time::sleep(delay).await;
      delay *= 2;
    }
    bail!("gave up reporting the recording after 5 attempts")
  }

  /// Retries transient failures: losing a finished result costs a rerun.
  pub async fn report(&self, job: Uuid, report: &RunReport) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/jobs/{job}/report"))?;
    let mut delay = Duration::from_millis(500);
    for attempt in 1..=5 {
      let result = self
        .http
        .post(url.clone())
        .timeout(Duration::from_secs(30))
        .json(report)
        .send()
        .await;
      match result {
        Ok(response) if response.status().is_success() => return Ok(()),
        // The job is no longer ours; retrying cannot help.
        Ok(response) if response.status() == reqwest::StatusCode::CONFLICT => bail!("the job's lease was lost"),
        Ok(response) if response.status().is_client_error() => {
          bail!(
            "the control plane refused the report: {}",
            response.text().await.unwrap_or_default()
          )
        },
        Ok(response) => tracing::warn!(attempt, status = %response.status(), "report failed"),
        Err(error) => tracing::warn!(attempt, %error, "report failed"),
      }
      tokio::time::sleep(delay).await;
      delay *= 2;
    }
    bail!("gave up reporting after 5 attempts")
  }
}
