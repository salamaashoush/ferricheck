//! Artifact storage: a local directory or an S3-compatible bucket.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use ferricheck_core::protocol::PresignedUpload;
use object_store::aws::AmazonS3Builder;
use object_store::buffered::BufWriter;
use object_store::local::LocalFileSystem;
use object_store::path::Path;
use object_store::signer::{HeaderValue, Method, SignedUrlOptions, Signer};
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use uuid::Uuid;

/// Up to this much of an upload is held before it becomes a multipart
/// upload; a smaller file is one put.
const WRITE_BUFFER: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct Storage {
  store: Arc<dyn ObjectStore>,
  /// The same store when it can presign requests, so runners put
  /// artifacts straight into it.
  signer: Option<Arc<dyn Signer>>,
}

impl std::fmt::Debug for Storage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Storage({})", self.store)
  }
}

impl Storage {
  pub fn from_url(spec: &str) -> anyhow::Result<Self> {
    if let Some(path) = spec.strip_prefix("file://") {
      let path = PathBuf::from(path);
      let path = if path.is_absolute() {
        path
      } else {
        std::env::current_dir()?.join(path)
      };
      std::fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))?;
      Ok(Self {
        store: Arc::new(LocalFileSystem::new_with_prefix(&path)?),
        signer: None,
      })
    } else if spec.starts_with("s3://") {
      Self::s3(AmazonS3Builder::from_env().with_url(spec))
    } else if spec == "memory://" {
      // Gone with the process: for tests that look at what was stored.
      Ok(Self {
        store: Arc::new(object_store::memory::InMemory::new()),
        signer: None,
      })
    } else {
      bail!("unsupported storage {spec}: use file://, s3:// or memory://");
    }
  }

  fn s3(builder: AmazonS3Builder) -> anyhow::Result<Self> {
    let s3 = Arc::new(builder.build()?);
    Ok(Self {
      store: s3.clone(),
      signer: Some(s3),
    })
  }

  /// A `PUT` of `content_type` to `key` that the store accepts without
  /// other credentials until `expires_in` passes; `None` when the store
  /// cannot presign. The signer will not bind `content-length`, so the size
  /// is checked against the stored object when the job reports.
  pub async fn presign_put(
    &self,
    key: &str,
    content_type: &str,
    expires_in: Duration,
  ) -> anyhow::Result<Option<PresignedUpload>> {
    let Some(signer) = &self.signer else {
      return Ok(None);
    };
    let options =
      SignedUrlOptions::default().with_signed_header(http::header::CONTENT_TYPE, HeaderValue::from_str(content_type)?);
    let url = signer
      .signed_url_opts(Method::PUT, &Path::parse(key)?, expires_in, &options)
      .await?;
    Ok(Some(PresignedUpload {
      url: url.to_string(),
      headers: vec![("content-type".to_owned(), content_type.to_owned())],
    }))
  }

  /// Writes `key` as bytes arrive: held in memory up to a bound, then a
  /// multipart upload. Nothing is visible until it is shut down, and an
  /// aborted one leaves nothing behind.
  pub fn writer(&self, key: &str) -> anyhow::Result<BufWriter> {
    Ok(BufWriter::with_capacity(
      self.store.clone(),
      Path::parse(key)?,
      WRITE_BUFFER,
    ))
  }

  /// `orgs/{org}/checks/{check}/{job}/{name}`, or `orgs/{org}/trials/...`
  /// for a job with no saved check: deleting a check or an organization is
  /// deleting one prefix.
  #[must_use]
  pub fn artifact_key(org: Uuid, check: Option<Uuid>, job: Uuid, name: &str) -> String {
    match check {
      Some(check) => format!("orgs/{org}/checks/{check}/{job}/{name}"),
      None => format!("orgs/{org}/trials/{job}/{name}"),
    }
  }

  /// Everything [`Self::artifact_key`] keeps for one check's runs.
  #[must_use]
  pub fn check_prefix(org: Uuid, check: Uuid) -> String {
    format!("orgs/{org}/checks/{check}/")
  }

  /// `orgs/{org}/suites/{run}/{job}/{name}`: a suite run's evidence goes
  /// with the run, not with its jobs, which are deleted days earlier.
  #[must_use]
  pub fn suite_artifact_key(org: Uuid, run: Uuid, job: Uuid, name: &str) -> String {
    format!("orgs/{org}/suites/{run}/{job}/{name}")
  }

  #[must_use]
  pub fn suite_prefix(org: Uuid, run: Uuid) -> String {
    format!("orgs/{org}/suites/{run}/")
  }

  /// `orgs/{org}/sessions/{session}/{name}`: a session's replay goes with
  /// its row, which outlives the session's job.
  #[must_use]
  pub fn session_artifact_key(org: Uuid, session: Uuid, name: &str) -> String {
    format!("orgs/{org}/sessions/{session}/{name}")
  }

  #[must_use]
  pub fn session_prefix(org: Uuid, session: Uuid) -> String {
    format!("orgs/{org}/sessions/{session}/")
  }

  /// A file a suite run shipped, by its content's digest.
  #[must_use]
  pub fn blob_key(org: Uuid, digest: &str) -> String {
    format!("orgs/{org}/blobs/{}/{digest}", &digest[..2.min(digest.len())])
  }

  #[must_use]
  pub fn manifest_key(org: Uuid, digest: &str) -> String {
    format!("orgs/{org}/manifests/{digest}")
  }

  pub async fn put(&self, key: &str, bytes: bytes::Bytes) -> anyhow::Result<()> {
    self
      .store
      .put(&Path::parse(key)?, PutPayload::from_bytes(bytes))
      .await?;
    Ok(())
  }

  pub async fn get(&self, key: &str) -> anyhow::Result<object_store::GetResult> {
    Ok(self.store.get(&Path::parse(key)?).await?)
  }

  /// `range` of the object, streamed; the whole object when `None`.
  pub async fn get_opts(
    &self,
    key: &str,
    range: Option<std::ops::Range<u64>>,
  ) -> anyhow::Result<object_store::GetResult> {
    let options = object_store::GetOptions {
      range: range.map(object_store::GetRange::Bounded),
      ..object_store::GetOptions::default()
    };
    Ok(self.store.get_opts(&Path::parse(key)?, options).await?)
  }

  pub async fn get_range(&self, key: &str, range: std::ops::Range<u64>) -> anyhow::Result<bytes::Bytes> {
    Ok(self.store.get_range(&Path::parse(key)?, range).await?)
  }

  pub async fn size(&self, key: &str) -> anyhow::Result<u64> {
    Ok(self.store.head(&Path::parse(key)?).await?.size)
  }

  /// One entry of a zip object, read with ranged gets: the end of central
  /// directory, the directory, then the entry. A trace's film-strip frames
  /// are served this way, without fetching the whole trace per frame.
  pub async fn zip_entry(&self, key: &str, name: &str) -> anyhow::Result<Option<bytes::Bytes>> {
    let size = self.size(key).await?;
    let tail_len = size.min(64 * 1024 + 22);
    let tail = self.get_range(key, size - tail_len..size).await?;
    let (directory_offset, directory_len) = crate::zip_index::end_of_directory(&tail)?;
    let directory = self
      .get_range(key, directory_offset..directory_offset + directory_len)
      .await?;
    let Some(entry) = crate::zip_index::find(&directory, name)? else {
      return Ok(None);
    };
    let header = self
      .get_range(key, entry.header_offset..(entry.header_offset + 30).min(size))
      .await?;
    let data_offset = entry.header_offset + crate::zip_index::local_header_len(&header)?;
    let data = self
      .get_range(key, data_offset..data_offset + entry.compressed_size)
      .await?;
    Ok(Some(crate::zip_index::decompress(entry, data)?))
  }

  pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
    self.store.delete(&Path::parse(key)?).await?;
    Ok(())
  }

  /// Every key stored under `prefix`.
  pub async fn list(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
    use futures::TryStreamExt;
    let prefix = Path::parse(prefix)?;
    Ok(
      self
        .store
        .list(Some(&prefix))
        .map_ok(|meta| meta.location.to_string())
        .try_collect()
        .await?,
    )
  }

  pub async fn delete_prefix(&self, prefix: &str) -> anyhow::Result<()> {
    use futures::{StreamExt, TryStreamExt};
    let prefix = Path::parse(prefix)?;
    let locations = self.store.list(Some(&prefix)).map_ok(|meta| meta.location).boxed();
    self.store.delete_stream(locations).try_collect::<Vec<_>>().await?;
    Ok(())
  }
}

/// Names a runner may give an artifact: no separators, no traversal.
#[must_use]
pub fn valid_artifact_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= 128
    && !name.starts_with('.')
    && name
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn artifact_names_cannot_escape() {
    assert!(valid_artifact_name("trace.zip"));
    assert!(valid_artifact_name("screenshot-1.png"));
    assert!(!valid_artifact_name("../x"));
    assert!(!valid_artifact_name("a/b"));
    assert!(!valid_artifact_name(".hidden"));
    assert!(!valid_artifact_name(""));
  }

  #[tokio::test]
  async fn s3_presigns_a_put_of_one_size() {
    let storage = Storage::s3(
      AmazonS3Builder::new()
        .with_bucket_name("artifacts")
        .with_region("eu-west-1")
        .with_access_key_id("AKIDEXAMPLE")
        .with_secret_access_key("secret"),
    )
    .unwrap();
    let upload = storage
      .presign_put("orgs/a/trials/b/trace.zip", "application/zip", Duration::from_mins(15))
      .await
      .unwrap()
      .unwrap();
    let url = url::Url::parse(&upload.url).unwrap();
    assert!(url.path().ends_with("orgs/a/trials/b/trace.zip"), "{url}");
    let query: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(query["X-Amz-Expires"], "900");
    assert_eq!(query["X-Amz-SignedHeaders"], "content-type;host");
    assert_eq!(
      upload.headers,
      [("content-type".to_owned(), "application/zip".to_owned())]
    );
  }

  #[tokio::test]
  async fn local_storage_streams_without_presigning() {
    use tokio::io::AsyncWriteExt as _;
    let dir = std::env::temp_dir().join(format!("ferricheck-storage-{}", Uuid::now_v7()));
    let storage = Storage::from_url(&format!("file://{}", dir.display())).unwrap();
    let key = Storage::artifact_key(Uuid::nil(), None, Uuid::nil(), "video.webm");
    assert!(
      storage
        .presign_put(&key, "video/webm", Duration::from_secs(60))
        .await
        .unwrap()
        .is_none()
    );
    let mut writer = storage.writer(&key).unwrap();
    writer.put(bytes::Bytes::from_static(b"abc")).await.unwrap();
    writer.put(bytes::Bytes::from_static(b"def")).await.unwrap();
    writer.shutdown().await.unwrap();
    assert_eq!(storage.size(&key).await.unwrap(), 6);
    std::fs::remove_dir_all(dir).ok();
  }

  #[tokio::test]
  async fn local_round_trip() {
    let dir = std::env::temp_dir().join(format!("ferricheck-storage-{}", Uuid::now_v7()));
    let storage = Storage::from_url(&format!("file://{}", dir.display())).unwrap();
    let key = Storage::artifact_key(Uuid::nil(), Some(Uuid::nil()), Uuid::nil(), "a.txt");
    storage.put(&key, bytes::Bytes::from_static(b"hello")).await.unwrap();
    let body = storage.get(&key).await.unwrap().bytes().await.unwrap();
    assert_eq!(&body[..], b"hello");
    storage.delete_prefix(&format!("orgs/{}", Uuid::nil())).await.unwrap();
    assert!(storage.get(&key).await.is_err());
    std::fs::remove_dir_all(dir).ok();
  }
}
