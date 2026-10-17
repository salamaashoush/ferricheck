//! Artifact storage: a local directory or an S3-compatible bucket.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use object_store::aws::AmazonS3Builder;
use object_store::local::LocalFileSystem;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use uuid::Uuid;

#[derive(Clone)]
pub struct Storage {
  store: Arc<dyn ObjectStore>,
}

impl std::fmt::Debug for Storage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Storage({})", self.store)
  }
}

impl Storage {
  pub fn from_url(spec: &str) -> anyhow::Result<Self> {
    let store: Arc<dyn ObjectStore> = if let Some(path) = spec.strip_prefix("file://") {
      let path = PathBuf::from(path);
      let path = if path.is_absolute() {
        path
      } else {
        std::env::current_dir()?.join(path)
      };
      std::fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))?;
      Arc::new(LocalFileSystem::new_with_prefix(&path)?)
    } else if spec.starts_with("s3://") {
      Arc::new(AmazonS3Builder::from_env().with_url(spec).build()?)
    } else {
      bail!("unsupported storage `{spec}`: use file:// or s3://");
    };
    Ok(Self { store })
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
