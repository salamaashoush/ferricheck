//! Artifact storage: a local directory or an S3-compatible bucket.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use ferricheck_core::protocol::PresignedUpload;
use object_store::aws::{AmazonS3Builder, AmazonS3ConfigKey};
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
  /// Where in the bucket every key lives: the path of `s3://bucket/prefix`.
  prefix: Option<Path>,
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
        prefix: None,
      })
    } else if spec.starts_with("s3://") {
      let url = url::Url::parse(spec).with_context(|| format!("storage {spec}"))?;
      let bucket = url
        .host_str()
        .with_context(|| format!("storage {spec} names no bucket"))?;
      let prefix = Some(url.path().trim_matches('/'))
        .filter(|prefix| !prefix.is_empty())
        .map(Path::parse)
        .transpose()
        .with_context(|| format!("storage {spec}"))?;
      Self::s3(AmazonS3Builder::from_env().with_bucket_name(bucket), prefix)
    } else if spec == "memory://" {
      // Gone with the process: for tests that look at what was stored.
      Ok(Self {
        store: Arc::new(object_store::memory::InMemory::new()),
        signer: None,
        prefix: None,
      })
    } else {
      bail!("unsupported storage {spec}: use file://, s3:// or memory://");
    }
  }

  fn s3(builder: AmazonS3Builder, prefix: Option<Path>) -> anyhow::Result<Self> {
    refuse_empty_credentials(&builder)?;
    let s3 = Arc::new(bucket_in_host(builder)?.build()?);
    Ok(Self {
      store: s3.clone(),
      signer: Some(s3),
      prefix,
    })
  }

  /// Where `key` is in the store: under the bucket's prefix, if it has one.
  fn path(&self, key: &str) -> anyhow::Result<Path> {
    let key = Path::parse(key)?;
    Ok(match &self.prefix {
      Some(prefix) => prefix.parts().chain(key.parts()).collect(),
      None => key,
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
      .signed_url_opts(Method::PUT, &self.path(key)?, expires_in, &options)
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
      self.path(key)?,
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
    self.store.put(&self.path(key)?, PutPayload::from_bytes(bytes)).await?;
    Ok(())
  }

  pub async fn get(&self, key: &str) -> anyhow::Result<object_store::GetResult> {
    Ok(self.store.get(&self.path(key)?).await?)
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
    Ok(self.store.get_opts(&self.path(key)?, options).await?)
  }

  pub async fn get_range(&self, key: &str, range: std::ops::Range<u64>) -> anyhow::Result<bytes::Bytes> {
    Ok(self.store.get_range(&self.path(key)?, range).await?)
  }

  pub async fn size(&self, key: &str) -> anyhow::Result<u64> {
    Ok(self.store.head(&self.path(key)?).await?.size)
  }

  /// One entry of a zip object, read with ranged gets: the end of central
  /// directory, the directory, then the entry. A trace's film-strip frames
  /// are served this way, without fetching the whole trace per frame.
  pub async fn zip_entry(&self, key: &str, name: &str) -> anyhow::Result<Option<bytes::Bytes>> {
    let size = self.size(key).await?;
    let tail_len = size.min(64 * 1024 + 22);
    let tail = self.get_range(key, size - tail_len..size).await?;
    let (directory_offset, directory_len) = crate::zip_index::end_of_directory(&tail)?;
    if directory_len > crate::zip_index::MAX_DIRECTORY_BYTES {
      bail!(
        "zip central directory exceeds maximum size of {} bytes",
        crate::zip_index::MAX_DIRECTORY_BYTES
      );
    }
    let directory_end = directory_offset
      .checked_add(directory_len)
      .filter(|&end| end <= size)
      .context("zip central directory out of bounds")?;
    let directory = self.get_range(key, directory_offset..directory_end).await?;
    let Some(entry) = crate::zip_index::find(&directory, name)? else {
      return Ok(None);
    };
    if entry.compressed_size > crate::zip_index::MAX_ENTRY_COMPRESSED_BYTES {
      bail!(
        "zip entry compressed size exceeds maximum of {} bytes",
        crate::zip_index::MAX_ENTRY_COMPRESSED_BYTES
      );
    }
    if entry.header_offset >= size {
      bail!("zip entry header offset out of bounds");
    }
    let header_end = entry.header_offset.saturating_add(30).min(size);
    let header = self.get_range(key, entry.header_offset..header_end).await?;
    let data_offset = entry
      .header_offset
      .checked_add(crate::zip_index::local_header_len(&header)?)
      .context("zip entry data offset overflow")?;
    let data_end = data_offset
      .checked_add(entry.compressed_size)
      .filter(|&end| end <= size)
      .context("zip entry data out of bounds")?;
    let data = self.get_range(key, data_offset..data_end).await?;
    let decompressed = tokio::task::spawn_blocking(move || crate::zip_index::decompress(entry, data))
      .await
      .context("zip decompression task failed")??;
    Ok(Some(decompressed))
  }

  /// Deletes `key`; one already gone is deleted.
  pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
    match self.store.delete(&self.path(key)?).await {
      Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
      Err(error) => Err(error.into()),
    }
  }

  /// Every key stored under `prefix`.
  pub async fn list(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
    use futures::TryStreamExt;
    let locations: Vec<Path> = self
      .store
      .list(Some(&self.path(prefix)?))
      .map_ok(|meta| meta.location)
      .try_collect()
      .await?;
    Ok(
      locations
        .into_iter()
        .map(|location| match &self.prefix {
          Some(prefix) => location
            .prefix_match(prefix)
            .map_or_else(|| location.to_string(), |rest| rest.collect::<Path>().to_string()),
          None => location.to_string(),
        })
        .collect(),
    )
  }

  pub async fn delete_prefix(&self, prefix: &str) -> anyhow::Result<()> {
    use futures::{StreamExt, TryStreamExt};
    let prefix = self.path(prefix)?;
    let locations = self.store.list(Some(&prefix)).map_ok(|meta| meta.location).boxed();
    self.store.delete_stream(locations).try_collect::<Vec<_>>().await?;
    Ok(())
  }
}

/// The store takes a key set to nothing as that key, so an empty secret
/// (a compose file falling back to an unset password) builds cleanly and
/// then fails every request on its signature. Unset, the store would look
/// for the host's own credentials instead, which is what an empty value
/// never means.
fn refuse_empty_credentials(builder: &AmazonS3Builder) -> anyhow::Result<()> {
  for (key, name) in [
    (AmazonS3ConfigKey::AccessKeyId, "AWS_ACCESS_KEY_ID"),
    (AmazonS3ConfigKey::SecretAccessKey, "AWS_SECRET_ACCESS_KEY"),
    (AmazonS3ConfigKey::Token, "AWS_SESSION_TOKEN"),
  ] {
    if builder.get_config_value(&key).is_some_and(|value| value.is_empty()) {
      bail!("{name} is set but empty: give the bucket's credentials, or unset it to use the host's own");
    }
  }
  Ok(())
}

/// With virtual-hosted requests the store sends every request to its
/// endpoint as given, so that endpoint must already name the bucket.
/// Providers document the endpoint without it (Hetzner's
/// `https://fsn1.your-objectstorage.com`), which would send the bucket's
/// requests, and the runners' presigned uploads, to the bare host. Such an
/// endpoint gets the bucket in front of its host.
fn bucket_in_host(builder: AmazonS3Builder) -> anyhow::Result<AmazonS3Builder> {
  let virtual_hosted = builder
    .get_config_value(&AmazonS3ConfigKey::VirtualHostedStyleRequest)
    .is_some_and(|value| value.eq_ignore_ascii_case("true"));
  let Some(bucket) = builder
    .get_config_value(&AmazonS3ConfigKey::Bucket)
    .filter(|_| virtual_hosted)
  else {
    return Ok(builder);
  };
  // The S3-specific endpoint wins over the general one, as in the store.
  for key in [AmazonS3ConfigKey::S3Endpoint, AmazonS3ConfigKey::Endpoint] {
    let Some(endpoint) = builder.get_config_value(&key) else {
      continue;
    };
    let mut url = url::Url::parse(&endpoint).with_context(|| format!("the storage endpoint {endpoint}"))?;
    let host = url
      .host_str()
      .with_context(|| format!("the storage endpoint {endpoint} names no host"))?
      .to_owned();
    if host.starts_with(&format!("{bucket}.")) {
      return Ok(builder);
    }
    url
      .set_host(Some(&format!("{bucket}.{host}")))
      .with_context(|| format!("the storage endpoint {endpoint}"))?;
    return Ok(builder.with_config(key, url.as_str().trim_end_matches('/')));
  }
  Ok(builder)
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
      None,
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

  /// The presigned upload a store configured as `builder` hands a runner.
  async fn presigned_url(builder: AmazonS3Builder) -> url::Url {
    let storage = Storage::s3(
      builder
        .with_bucket_name("artifacts")
        .with_region("fsn1")
        .with_access_key_id("AKIDEXAMPLE")
        .with_secret_access_key("secret"),
      None,
    )
    .unwrap();
    let upload = storage
      .presign_put("orgs/a/trials/b/trace.zip", "application/zip", Duration::from_mins(15))
      .await
      .unwrap()
      .unwrap();
    url::Url::parse(&upload.url).unwrap()
  }

  #[tokio::test]
  async fn a_virtual_hosted_store_puts_the_bucket_in_its_endpoints_host() {
    let url = presigned_url(
      AmazonS3Builder::new()
        .with_endpoint("https://fsn1.your-objectstorage.com")
        .with_virtual_hosted_style_request(true),
    )
    .await;
    assert_eq!(url.host_str(), Some("artifacts.fsn1.your-objectstorage.com"), "{url}");
    assert_eq!(url.path(), "/orgs/a/trials/b/trace.zip", "{url}");
  }

  #[tokio::test]
  async fn an_endpoint_naming_the_bucket_is_kept() {
    let url = presigned_url(
      AmazonS3Builder::new()
        .with_endpoint("http://artifacts.objectstorage.test:9000")
        .with_virtual_hosted_style_request(true),
    )
    .await;
    assert_eq!(url.host_str(), Some("artifacts.objectstorage.test"), "{url}");
    assert_eq!(url.port(), Some(9000));
    assert_eq!(url.path(), "/orgs/a/trials/b/trace.zip", "{url}");
  }

  #[tokio::test]
  async fn a_path_style_store_keeps_the_bucket_in_the_path() {
    let url = presigned_url(AmazonS3Builder::new().with_endpoint("http://storage:9000")).await;
    assert_eq!(url.host_str(), Some("storage"), "{url}");
    assert_eq!(url.path(), "/artifacts/orgs/a/trials/b/trace.zip", "{url}");
  }

  #[test]
  fn an_empty_credential_is_refused_before_any_request() {
    let bucket = || AmazonS3Builder::new().with_bucket_name("artifacts");
    let err = Storage::s3(
      bucket().with_access_key_id("ferricheck").with_secret_access_key(""),
      None,
    )
    .unwrap_err();
    assert!(
      err.to_string().contains("AWS_SECRET_ACCESS_KEY is set but empty"),
      "{err}"
    );
    let err = Storage::s3(bucket().with_access_key_id("").with_secret_access_key("secret"), None).unwrap_err();
    assert!(err.to_string().contains("AWS_ACCESS_KEY_ID is set but empty"), "{err}");
    let err = Storage::s3(
      bucket()
        .with_access_key_id("ferricheck")
        .with_secret_access_key("secret")
        .with_token(""),
      None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("AWS_SESSION_TOKEN is set but empty"), "{err}");
    Storage::s3(bucket(), None).unwrap();
  }

  #[test]
  fn an_s3_url_names_the_bucket_and_the_prefix_keys_live_under() {
    let storage = Storage::from_url("s3://artifacts/prod/eu/").unwrap();
    assert_eq!(storage.prefix, Some(Path::from("prod/eu")));
    let storage = Storage::from_url("s3://artifacts").unwrap();
    assert_eq!(storage.prefix, None);
  }

  #[tokio::test]
  async fn keys_live_under_the_prefix_and_leave_the_rest_of_the_bucket_alone() {
    use tokio::io::AsyncWriteExt as _;
    let bucket: Arc<dyn ObjectStore> = Arc::new(object_store::memory::InMemory::new());
    let storage = Storage {
      store: bucket.clone(),
      signer: None,
      prefix: Some(Path::from("artifacts")),
    };
    bucket
      .put(
        &Path::from("orgs/a/neighbour.txt"),
        PutPayload::from_static(b"not ours"),
      )
      .await
      .unwrap();
    storage
      .put("orgs/a/trials/b/trace.zip", bytes::Bytes::from_static(b"trace"))
      .await
      .unwrap();
    let mut writer = storage.writer("orgs/a/trials/b/video.webm").unwrap();
    writer.put(bytes::Bytes::from_static(b"video")).await.unwrap();
    writer.shutdown().await.unwrap();

    assert!(
      bucket
        .head(&Path::from("artifacts/orgs/a/trials/b/trace.zip"))
        .await
        .is_ok()
    );
    assert!(
      bucket
        .head(&Path::from("artifacts/orgs/a/trials/b/video.webm"))
        .await
        .is_ok()
    );
    let mut listed = storage.list("orgs/a/").await.unwrap();
    listed.sort();
    assert_eq!(listed, ["orgs/a/trials/b/trace.zip", "orgs/a/trials/b/video.webm"]);
    assert_eq!(storage.size("orgs/a/trials/b/trace.zip").await.unwrap(), 5);

    storage.delete_prefix("orgs/a/").await.unwrap();
    assert_eq!(storage.list("orgs/a/").await.unwrap(), Vec::<String>::new());
    assert!(
      bucket.head(&Path::from("orgs/a/neighbour.txt")).await.is_ok(),
      "a key outside the prefix stays"
    );
  }

  #[tokio::test]
  async fn a_presigned_upload_goes_under_the_prefix() {
    let storage = Storage::s3(
      AmazonS3Builder::new()
        .with_endpoint("http://storage:9000")
        .with_bucket_name("artifacts")
        .with_region("us-east-1")
        .with_access_key_id("AKIDEXAMPLE")
        .with_secret_access_key("secret"),
      Some(Path::from("prod")),
    )
    .unwrap();
    let upload = storage
      .presign_put("orgs/a/trials/b/trace.zip", "application/zip", Duration::from_mins(15))
      .await
      .unwrap()
      .unwrap();
    let url = url::Url::parse(&upload.url).unwrap();
    assert_eq!(url.path(), "/artifacts/prod/orgs/a/trials/b/trace.zip", "{url}");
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
