//! The runner's side of the protocol in `ferricheck_core::protocol`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use ferricheck_core::protocol::{
  Artifact, ArtifactUpload, ClaimRequest, ClaimResponse, HeartbeatRequest, HeartbeatResponse, Job, LiveStep,
  PresignedUpload, RegisterRequest, RegisterResponse, RunDetail, RunReport, UploadTarget,
};
use ferricheck_core::session::SessionOutcome;
use ferricheck_core::suite::{BlobRequest, EventAck, EventBatch, UnitOutcome};
use parking_lot::RwLock;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE};
use uuid::Uuid;

/// How long one artifact upload may take, a large video on a slow link
/// included.
const UPLOAD_TIMEOUT: Duration = Duration::from_mins(15);

#[derive(Clone)]
pub struct ControlPlane {
  http: reqwest::Client,
  /// The same, held to HTTP/1.1 for the session socket: a WebSocket is
  /// an HTTP/1.1 upgrade.
  sockets: reqwest::Client,
  /// For uploads straight to the artifact store, which must not receive
  /// the runner's token.
  store: reqwest::Client,
  base: url::Url,
  /// The runner's own token: the one it was started with, or the session
  /// token it registered for, which heartbeats replace.
  credential: Arc<RwLock<String>>,
  /// The job token every request carries in place of the runner token,
  /// for a plane handed to one job.
  job_token: Option<String>,
}

/// The control plane turned the runner away.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
  /// The runner was removed, its key revoked or its location deleted, or
  /// it may not serve its pool as it is configured (a public pool without
  /// a sandbox). It must stop rather than retry.
  #[error("{0}")]
  Gone(String),
  /// The runner is older than the control plane accepts. It must stop
  /// taking work until it is upgraded.
  #[error("{0}")]
  Unsupported(String),
  /// The token is unknown or has expired; a registered runner registers
  /// again.
  #[error("the control plane rejected the runner's token")]
  Unauthorized,
}

/// Why a suite unit's events did not go through.
#[derive(Debug, thiserror::Error)]
pub enum ForwardError {
  /// The job is no longer this runner's: cancelled, stopped early, or its
  /// lease lost.
  #[error("the job was taken away")]
  Lost,
  #[error(transparent)]
  Failed(#[from] anyhow::Error),
}

/// Why the control plane would not take an artifact, said so it can be
/// told to whoever reads the run.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
  #[error("{0}")]
  Refused(String),
  #[error(transparent)]
  Failed(#[from] anyhow::Error),
}

impl ControlPlane {
  /// `extra_roots` are trusted beside the system's, for a control plane
  /// reached through a proxy that inspects TLS.
  pub fn new(
    base: url::Url,
    token: &str,
    extra_roots: &[rustls::pki_types::CertificateDer<'static>],
  ) -> anyhow::Result<Self> {
    let roots = extra_roots
      .iter()
      .map(|der| reqwest::Certificate::from_der(der))
      .collect::<Result<Vec<_>, _>>()?;
    let builder = || {
      reqwest::Client::builder()
        .user_agent(concat!("ferricheck-runner/", env!("CARGO_PKG_VERSION")))
        .tls_certs_merge(roots.clone())
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
    };
    Ok(Self {
      http: builder().build()?,
      sockets: builder().http1_only().tcp_nodelay(true).build()?,
      store: builder().build()?,
      base,
      credential: Arc::new(RwLock::new(token.to_owned())),
      job_token: None,
    })
  }

  /// The runner's own token, as requests carry it now.
  #[must_use]
  pub fn credential(&self) -> String {
    self.credential.read().clone()
  }

  /// Replaces the runner's own token for every clone of this plane.
  pub fn set_credential(&self, token: String) {
    *self.credential.write() = token;
  }

  /// The same plane acting for one job with its token: the job routes
  /// accept nothing else from a runner of this protocol.
  #[must_use]
  pub fn for_job(&self, token: &str) -> Self {
    Self {
      job_token: Some(token.to_owned()),
      ..self.clone()
    }
  }

  fn url(&self, path: &str) -> anyhow::Result<url::Url> {
    Ok(self.base.join(path)?)
  }

  fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match &self.job_token {
      Some(token) => request.bearer_auth(token),
      None => request.bearer_auth(self.credential.read().as_str()),
    }
  }

  /// Exchanges the location key for a runner identity and a session
  /// token, which every clone of this plane carries from then on.
  pub async fn register(&self, key: &str, request: &RegisterRequest) -> anyhow::Result<RegisterResponse> {
    let response = self
      .http
      .post(self.url("runner/v1/register")?)
      .bearer_auth(key)
      .timeout(Duration::from_secs(30))
      .json(request)
      .send()
      .await?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
      return Err(Refused::Gone("the control plane does not know this location key".to_owned()).into());
    }
    let registered: RegisterResponse = refused(response).await?.json().await?;
    self.set_credential(registered.session_token.clone());
    Ok(registered)
  }

  pub async fn claim(&self, request: &ClaimRequest) -> anyhow::Result<ClaimResponse> {
    let response = self
      .authed(self.http.post(self.url("runner/v1/claim")?))
      .timeout(Duration::from_millis(u64::from(request.wait_ms)) + Duration::from_secs(15))
      .json(request)
      .send()
      .await?;
    Ok(refused(response).await?.json().await?)
  }

  pub async fn heartbeat(&self, request: &HeartbeatRequest) -> anyhow::Result<HeartbeatResponse> {
    let response = self
      .authed(self.http.post(self.url("runner/v1/heartbeat")?))
      .timeout(Duration::from_millis(u64::from(request.wait_ms)) + Duration::from_secs(15))
      .json(request)
      .send()
      .await?;
    Ok(refused(response).await?.json().await?)
  }

  /// Says the runner is stopping, so it reads as disconnected rather than
  /// lost.
  pub async fn goodbye(&self) -> anyhow::Result<()> {
    let response = self
      .authed(self.http.post(self.url("runner/v1/goodbye")?))
      .timeout(Duration::from_secs(5))
      .send()
      .await?;
    refused(response).await?;
    Ok(())
  }

  /// Starts an offered job, getting what to run. An error means the job
  /// is not this runner's to run.
  pub async fn ack(&self, job: Uuid) -> anyhow::Result<Job> {
    let response = self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/ack"))?))
      .timeout(Duration::from_secs(30))
      .send()
      .await?;
    if !response.status().is_success() {
      bail!(
        "the control plane did not hand the job over ({}): {}",
        response.status(),
        response.text().await.unwrap_or_default()
      );
    }
    Ok(response.json().await?)
  }

  /// Hands an offer back unstarted.
  pub async fn release(&self, job: Uuid) -> anyhow::Result<()> {
    self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/release"))?))
      .timeout(Duration::from_secs(10))
      .send()
      .await?
      .error_for_status()?;
    Ok(())
  }

  /// Uploads a file as the job's artifact `name` without reading it into
  /// memory: straight to the store when it presigns, otherwise streamed
  /// through the control plane.
  pub async fn upload(&self, job: Uuid, name: &str, content_type: &str, path: &Path) -> Result<Artifact, UploadError> {
    let size = tokio::fs::metadata(path)
      .await
      .with_context(|| format!("reading {}", path.display()))?
      .len();
    let response = self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/artifacts"))?))
      .timeout(Duration::from_secs(30))
      .json(&ArtifactUpload {
        name: name.to_owned(),
        content_type: content_type.to_owned(),
        size,
      })
      .send()
      .await
      .map_err(anyhow::Error::from)?;
    if response.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
      return Err(UploadError::Refused(refusal(response).await));
    }
    let target: UploadTarget = response
      .error_for_status()
      .map_err(anyhow::Error::from)?
      .json()
      .await
      .map_err(anyhow::Error::from)?;
    if let Some(presigned) = &target.presigned {
      // A runner that cannot reach the store, behind a proxy that allows
      // only the control plane, still gets its artifact through.
      match self.put_presigned(presigned, path, size).await {
        Ok(()) => return Ok(target.artifact),
        Err(error) => {
          tracing::warn!(%job, file = name, error = %format!("{error:#}"), "direct upload failed; going through the control plane");
        },
      }
    }
    self.stream(job, name, content_type, path, size).await
  }

  /// S3 refuses a PUT without its length (411), and a streamed body would
  /// otherwise go chunked, so the file's size is sent with it.
  async fn put_presigned(&self, presigned: &PresignedUpload, path: &Path, size: u64) -> anyhow::Result<()> {
    let file = tokio::fs::File::open(path).await?;
    let mut request = self
      .store
      .put(&presigned.url)
      .timeout(UPLOAD_TIMEOUT)
      .header(CONTENT_LENGTH, size)
      .body(reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file)));
    for (name, value) in &presigned.headers {
      request = request.header(name, value);
    }
    request.send().await?.error_for_status()?;
    Ok(())
  }

  async fn stream(
    &self,
    job: Uuid,
    name: &str,
    content_type: &str,
    path: &Path,
    size: u64,
  ) -> Result<Artifact, UploadError> {
    let file = tokio::fs::File::open(path).await.map_err(anyhow::Error::from)?;
    let response = self
      .authed(
        self
          .http
          .put(self.url(&format!("runner/v1/jobs/{job}/artifacts/{name}"))?),
      )
      .timeout(UPLOAD_TIMEOUT)
      .header(CONTENT_TYPE, content_type)
      .header(CONTENT_LENGTH, size)
      .body(reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file)))
      .send()
      .await
      .map_err(anyhow::Error::from)?;
    if response.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
      return Err(UploadError::Refused(refusal(response).await));
    }
    Ok(
      response
        .error_for_status()
        .map_err(anyhow::Error::from)?
        .json()
        .await
        .map_err(anyhow::Error::from)?,
    )
  }

  pub async fn progress(&self, job: Uuid, steps: &[LiveStep]) -> anyhow::Result<()> {
    self
      .authed(self.http.put(self.url(&format!("runner/v1/jobs/{job}/progress"))?))
      .timeout(Duration::from_secs(5))
      .json(steps)
      .send()
      .await?
      .error_for_status()?;
    Ok(())
  }

  /// The socket a session's frames, steps, commands and streams cross: at
  /// the session gateway when the job names one, else at the control plane.
  pub async fn session_socket(
    &self,
    job: Uuid,
    gateway: Option<&url::Url>,
  ) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
    let path = format!("runner/v1/sessions/{job}/socket");
    let url = match gateway {
      Some(gateway) => gateway.join(&path)?,
      None => self.url(&path)?,
    };
    ferricheck_core::recording::websocket(self.authed(self.sockets.get(url))).await
  }

  /// The job's tunnel socket, carrying its connections to the tunnel it
  /// names.
  pub async fn tunnel_socket(
    &self,
    job: Uuid,
  ) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
    let url = self.url(&format!("runner/v1/jobs/{job}/tunnel"))?;
    ferricheck_core::recording::websocket(self.authed(self.sockets.get(url))).await
  }

  /// Reports how a session ended, retrying transient failures: a
  /// recording's spec exists nowhere else.
  pub async fn finish_session(&self, job: Uuid, outcome: &SessionOutcome) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/sessions/{job}/finish"))?;
    let mut delay = Duration::from_millis(500);
    for attempt in 1..=5 {
      let result = self
        .authed(self.http.post(url.clone()))
        .timeout(Duration::from_secs(30))
        .json(outcome)
        .send()
        .await;
      match result {
        Ok(response) if response.status().is_success() => return Ok(()),
        Ok(response) if response.status().is_client_error() => {
          bail!(
            "the control plane refused how the session ended: {}",
            response.text().await.unwrap_or_default()
          )
        },
        Ok(response) => tracing::warn!(attempt, status = %response.status(), "reporting a session failed"),
        Err(error) => tracing::warn!(attempt, %error, "reporting a session failed"),
      }
      tokio::time::sleep(delay).await;
      delay *= 2;
    }
    bail!("gave up reporting the session after 5 attempts")
  }

  /// Hands the control plane the storage state it asked a session for.
  pub async fn saved_state(&self, job: Uuid, saved: &ferricheck_core::session::SavedState) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/sessions/{job}/state"))?;
    let response = self
      .authed(self.http.post(url))
      .timeout(Duration::from_secs(30))
      .json(saved)
      .send()
      .await?;
    if !response.status().is_success() {
      bail!(
        "the control plane refused the session's state: {}",
        response.text().await.unwrap_or_default()
      );
    }
    Ok(())
  }

  /// Tells the control plane whether a value it asked a session to type
  /// went into the page. Never the value.
  pub async fn filled_secret(&self, job: Uuid, filled: &ferricheck_core::session::FilledSecret) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/sessions/{job}/filled"))?;
    let response = self
      .authed(self.http.post(url))
      .timeout(Duration::from_secs(30))
      .json(filled)
      .send()
      .await?;
    if !response.status().is_success() {
      bail!(
        "the control plane refused the answer to a fill: {}",
        response.text().await.unwrap_or_default()
      );
    }
    Ok(())
  }

  /// The manifest of the tree a suite unit runs in, as stored.
  pub async fn manifest(&self, job: Uuid) -> anyhow::Result<bytes::Bytes> {
    let response = self
      .authed(self.http.get(self.url(&format!("runner/v1/jobs/{job}/manifest"))?))
      .timeout(Duration::from_secs(60))
      .send()
      .await?
      .error_for_status()?;
    Ok(response.bytes().await?)
  }

  /// Asks for blobs a suite unit needs, answered as a pack to read as it
  /// streams.
  pub async fn blobs(&self, job: Uuid, digests: &[String]) -> anyhow::Result<reqwest::Response> {
    Ok(
      self
        .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/blobs"))?))
        .timeout(UPLOAD_TIMEOUT)
        .json(&BlobRequest {
          digests: digests.to_vec(),
        })
        .send()
        .await?
        .error_for_status()?,
    )
  }

  /// The baselines a job puts in place before it runs, for the platform its
  /// browser renders on.
  pub async fn baselines(&self, job: Uuid, platform: &str) -> anyhow::Result<ferricheck_core::visual::BaselineSet> {
    let mut url = self.url(&format!("runner/v1/jobs/{job}/baselines"))?;
    url.query_pairs_mut().append_pair("platform", platform);
    Ok(
      self
        .authed(self.http.get(url))
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?,
    )
  }

  /// Which of a job's images the organization has no blob for.
  pub async fn missing_blobs(&self, job: Uuid, digests: &[String]) -> anyhow::Result<Vec<String>> {
    let answer: serde_json::Value = self
      .authed(
        self
          .http
          .post(self.url(&format!("runner/v1/jobs/{job}/blobs/missing"))?),
      )
      .timeout(Duration::from_secs(30))
      .json(&BlobRequest {
        digests: digests.to_vec(),
      })
      .send()
      .await?
      .error_for_status()?
      .json()
      .await?;
    Ok(
      answer["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|digest| digest.as_str().map(str::to_owned))
        .collect(),
    )
  }

  /// Uploads a pack of a job's images.
  pub async fn upload_blobs(&self, job: Uuid, pack: Vec<u8>) -> anyhow::Result<()> {
    self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/blobs/upload"))?))
      .timeout(UPLOAD_TIMEOUT)
      .header(CONTENT_TYPE, "application/octet-stream")
      .body(pack)
      .send()
      .await?
      .error_for_status()?;
    Ok(())
  }

  /// Forwards a batch of a suite unit's events.
  pub async fn events(&self, job: Uuid, batch: &EventBatch) -> Result<EventAck, ForwardError> {
    let response = self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/events"))?))
      .timeout(Duration::from_secs(30))
      .json(batch)
      .send()
      .await
      .map_err(anyhow::Error::from)?;
    if response.status() == reqwest::StatusCode::CONFLICT {
      return Err(ForwardError::Lost);
    }
    Ok(
      response
        .error_for_status()
        .map_err(anyhow::Error::from)?
        .json()
        .await
        .map_err(anyhow::Error::from)?,
    )
  }

  /// Says how a suite unit ended, retrying transient failures.
  pub async fn outcome(&self, job: Uuid, outcome: &UnitOutcome) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/jobs/{job}/outcome"))?;
    let mut delay = Duration::from_millis(500);
    for attempt in 1..=5 {
      let result = self
        .authed(self.http.post(url.clone()))
        .timeout(Duration::from_secs(30))
        .json(outcome)
        .send()
        .await;
      match result {
        Ok(response) if response.status().is_success() => return Ok(()),
        Ok(response) if response.status().is_client_error() => {
          bail!(
            "the control plane refused how the unit ended ({}): {}",
            response.status(),
            response.text().await.unwrap_or_default()
          )
        },
        Ok(response) => tracing::warn!(attempt, status = %response.status(), "reporting a unit failed"),
        Err(error) => tracing::warn!(attempt, %error, "reporting a unit failed"),
      }
      tokio::time::sleep(delay).await;
      delay *= 2;
    }
    bail!("gave up reporting the unit after 5 attempts")
  }

  /// Retries transient failures: losing a finished result costs a rerun.
  /// What a listing job listed (`ListingOutcome`).
  pub async fn listing(&self, job: Uuid, outcome: &ferricheck_core::suite::ListingOutcome) -> anyhow::Result<()> {
    let response = self
      .authed(self.http.post(self.url(&format!("runner/v1/jobs/{job}/listing"))?))
      .json(outcome)
      .send()
      .await?;
    if !response.status().is_success() {
      anyhow::bail!(
        "the control plane refused the listing: {} {}",
        response.status(),
        response.text().await.unwrap_or_default()
      );
    }
    Ok(())
  }

  /// Reports how a job ended. A report the control plane will not take,
  /// refusing it or failing past every retry, goes again as the verdict
  /// alone with a note that its detail was lost: the run still counts, and
  /// is not leased out and run again for a report that would fail the same
  /// way.
  pub async fn report(&self, job: Uuid, report: &RunReport) -> anyhow::Result<()> {
    let Err(error) = self.send_report(job, report).await else {
      return Ok(());
    };
    if error.is::<LeaseLost>() {
      return Err(error);
    }
    tracing::warn!(%job, error = %format!("{error:#}"), "the control plane did not take the report; reporting the verdict alone");
    let verdict = RunReport {
      detail: RunDetail {
        capture_note: Some(format!(
          "The control plane could not store this run's detail ({error:#}), so only its verdict is kept."
        )),
        ..RunDetail::default()
      },
      results: None,
      ..report.clone()
    };
    self.send_report(job, &verdict).await
  }

  async fn send_report(&self, job: Uuid, report: &RunReport) -> anyhow::Result<()> {
    let url = self.url(&format!("runner/v1/jobs/{job}/report"))?;
    let mut delay = Duration::from_millis(500);
    let mut last = String::new();
    for attempt in 1..=5 {
      let result = self
        .authed(self.http.post(url.clone()))
        .timeout(Duration::from_secs(30))
        .json(report)
        .send()
        .await;
      match result {
        Ok(response) if response.status().is_success() => return Ok(()),
        // The job is no longer ours; retrying cannot help.
        Ok(response) if response.status() == reqwest::StatusCode::CONFLICT => return Err(LeaseLost.into()),
        Ok(response) if response.status().is_client_error() => {
          bail!("the control plane refused the report: {}", refusal(response).await)
        },
        Ok(response) => {
          last = response.status().to_string();
          tracing::warn!(attempt, status = %response.status(), "report failed");
        },
        Err(error) => {
          last = error.to_string();
          tracing::warn!(attempt, %error, "report failed");
        },
      }
      tokio::time::sleep(delay).await;
      delay *= 2;
    }
    bail!("the control plane answered {last} five times")
  }
}

/// The job was leased to another runner, or ended, while this one ran it.
#[derive(Debug, thiserror::Error)]
#[error("the job's lease was lost")]
struct LeaseLost;

/// The response, or why the control plane turned the runner away.
async fn refused(response: reqwest::Response) -> anyhow::Result<reqwest::Response> {
  match response.status() {
    reqwest::StatusCode::UNAUTHORIZED => Err(Refused::Unauthorized.into()),
    reqwest::StatusCode::GONE | reqwest::StatusCode::FORBIDDEN => Err(Refused::Gone(refusal(response).await).into()),
    reqwest::StatusCode::UPGRADE_REQUIRED => Err(Refused::Unsupported(refusal(response).await).into()),
    status if !status.is_success() => bail!("{status}: {}", refusal(response).await),
    _ => Ok(response),
  }
}

/// The message in a control plane's error body, or its status.
async fn refusal(response: reqwest::Response) -> String {
  let status = response.status();
  let body: serde_json::Value = response.json().await.unwrap_or_default();
  body["error"]["message"]
    .as_str()
    .map_or_else(|| status.to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A bucket that takes a presigned PUT as S3 does: with its length, or
  /// not at all (411), never chunked.
  async fn bucket() -> (String, Arc<parking_lot::Mutex<Option<Vec<u8>>>>) {
    use axum::http::StatusCode;
    let stored = Arc::new(parking_lot::Mutex::new(None));
    let kept = stored.clone();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
      let kept = kept.clone();
      async move {
        if !request.headers().contains_key(CONTENT_LENGTH) {
          return StatusCode::LENGTH_REQUIRED;
        }
        let body = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
        *kept.lock() = Some(body.to_vec());
        StatusCode::OK
      }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
      format!("http://{address}/artifacts/trace.zip?X-Amz-Signature=x"),
      stored,
    )
  }

  #[tokio::test]
  async fn a_presigned_upload_carries_its_length() {
    let (url, stored) = bucket().await;
    let plane = ControlPlane::new("http://127.0.0.1:1".parse().unwrap(), "token", &[]).unwrap();
    let file = std::env::temp_dir().join(format!("ferricheck-presigned-{}", Uuid::now_v7()));
    let bytes = vec![7_u8; 300 * 1024];
    tokio::fs::write(&file, &bytes).await.unwrap();
    let presigned = PresignedUpload {
      url,
      headers: vec![("content-type".to_owned(), "application/zip".to_owned())],
    };
    let result = plane.put_presigned(&presigned, &file, bytes.len() as u64).await;
    tokio::fs::remove_file(&file).await.ok();
    result.unwrap();
    assert_eq!(stored.lock().as_deref(), Some(bytes.as_slice()));
  }

  /// A report whose detail the control plane cannot store still lands, as
  /// the verdict with a note saying why the detail is missing.
  #[tokio::test]
  async fn a_report_the_plane_cannot_store_lands_as_its_verdict() {
    use axum::http::StatusCode;
    let received = Arc::new(parking_lot::Mutex::new(Vec::<serde_json::Value>::new()));
    let kept = received.clone();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
      let kept = kept.clone();
      async move {
        let body = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
        let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let whole = report["detail"]["captureNote"].is_null();
        kept.lock().push(report);
        if whole {
          StatusCode::UNPROCESSABLE_ENTITY
        } else {
          StatusCode::NO_CONTENT
        }
      }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let plane = ControlPlane::new(format!("http://{address}").parse().unwrap(), "token", &[]).unwrap();
    let report: RunReport = serde_json::from_value(serde_json::json!({
      "status": "passed", "startedAt": "2026-11-10T04:58:08Z", "durationMs": 262,
      "detail": { "response": { "status": 200, "headers": [], "bodyPreview": "\u{89}PNG", "bodyBytes": 4, "certExpiresAt": null } },
    }))
    .unwrap();

    plane.report(Uuid::now_v7(), &report).await.unwrap();

    let received = received.lock();
    assert_eq!(received.len(), 2, "{received:?}");
    let verdict = &received[1];
    assert_eq!(verdict["status"], "passed");
    assert_eq!(verdict["durationMs"], 262);
    assert!(verdict["detail"]["response"].is_null(), "{verdict}");
    let note = verdict["detail"]["captureNote"].as_str().unwrap();
    assert!(
      note.contains("could not store this run's detail") && note.contains("422"),
      "{note}"
    );
  }
}
