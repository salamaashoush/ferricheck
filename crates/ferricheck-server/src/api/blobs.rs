//! Content-addressed files for suite runs. A client asks which of a tree's
//! blobs the organization lacks, uploads only those as one pack, then names
//! the tree with a manifest; a later run of the same suite uploads only
//! what changed. Blobs and manifests are kept once per organization.

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use ferricheck_core::suite::{MAX_MANIFEST_FILES, Manifest, PackDecoder, PackEvent, sha256_hex, valid_digest};
use futures::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouterExt as _};
use utoipa_axum::routes;

use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::storage::Storage;

/// The most one pack may carry; a client splits a larger upload.
pub const MAX_PACK: u64 = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(missing_blobs).layer(DefaultBodyLimit::max(16 * 1024 * 1024)))
    .routes(routes!(upload_blobs))
    .routes(routes!(put_manifest).layer(DefaultBodyLimit::max(MAX_MANIFEST_BYTES)))
}

/// Shipping code for a suite run: a member of the organization, or of any
/// project for a caller limited to some.
pub(crate) fn may_ship(access: &OrgAccess) -> ApiResult<()> {
  match access.writable() {
    None => access.write(),
    Some(projects) if !projects.is_empty() => Ok(()),
    Some(_) => Err(ApiError::Forbidden("viewers cannot make changes")),
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BlobDigests {
  /// SHA-256 digests, lowercase hex.
  pub digests: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MissingBlobs {
  /// The digests asked about that the organization has no blob for.
  pub missing: Vec<String>,
}

/// Which of these blobs the organization lacks. Those it has count as
/// used, so retention keeps them.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/blobs/missing", tag = "suites", params(("org" = String, Path)),
  request_body = BlobDigests, responses((status = 200, body = MissingBlobs)))]
async fn missing_blobs(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(request): Json<BlobDigests>,
) -> ApiResult<Json<MissingBlobs>> {
  may_ship(&access)?;
  Ok(Json(MissingBlobs {
    missing: missing(&state, access.org_id, request.digests).await?,
  }))
}

/// Which of `digests` `org` holds no blob for, sorted and once each. Those
/// it holds count as used, so the sweep keeps them.
pub(crate) async fn missing(state: &AppState, org: uuid::Uuid, digests: Vec<String>) -> ApiResult<Vec<String>> {
  let request = BlobDigests { digests };
  if request.digests.len() > MAX_MANIFEST_FILES + 2 {
    return Err(ApiError::invalid("digests", "too many digests in one request"));
  }
  if let Some(bad) = request.digests.iter().find(|digest| !valid_digest(digest)) {
    return Err(ApiError::invalid("digests", format!("`{bad}` is not a SHA-256 digest")));
  }
  let present = sqlx::query_scalar!(
    "SELECT digest FROM blobs WHERE org_id = $1 AND digest = ANY($2)",
    org,
    &request.digests,
  )
  .fetch_all(&state.db)
  .await?;
  // At most daily, so a suite shipped on every push does not rewrite every
  // row of its tree each time.
  sqlx::query!(
    "UPDATE blobs SET used_at = now() WHERE org_id = $1 AND digest = ANY($2) AND used_at < now() - interval '1 day'",
    org,
    &present,
  )
  .execute(&state.db)
  .await?;
  let present: std::collections::HashSet<String> = present.into_iter().collect();
  let mut missing: Vec<String> = request
    .digests
    .into_iter()
    .filter(|digest| !present.contains(digest))
    .collect();
  missing.sort_unstable();
  missing.dedup();
  Ok(missing)
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
pub struct UploadedBlobs {
  /// Blobs written now.
  pub stored: usize,
  /// Blobs the organization already had, whose bytes were skipped.
  pub present: usize,
  pub bytes: u64,
}

/// One blob being received: written as it arrives, made visible only once
/// its bytes match its digest.
struct Receiving {
  digest: String,
  size: u64,
  hasher: Sha256,
  received: u64,
  writer: Option<object_store::buffered::BufWriter>,
}

/// Uploads blobs as a pack: for each, a line `"<digest> <size>\n"` and then
/// exactly that many bytes. Each blob is checked against its digest before
/// it is kept, and one the organization has is skipped. A pack carries at
/// most 64 MiB, a blob at most 32 MiB.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/blobs", tag = "suites", params(("org" = String, Path)),
  request_body(content = String, content_type = "application/octet-stream",
    description = "Blobs, each a header line `<sha256> <size>` and its bytes"),
  responses((status = 200, body = UploadedBlobs)))]
async fn upload_blobs(State(state): State<AppState>, access: OrgAccess, body: Body) -> ApiResult<Json<UploadedBlobs>> {
  may_ship(&access)?;
  Ok(Json(receive_pack(&state, access.org_id, body).await?))
}

/// Stores the blobs of a pack for `org`, each checked against its digest
/// before it is kept; one `org` holds already is skipped.
pub(crate) async fn receive_pack(state: &AppState, org: uuid::Uuid, body: Body) -> ApiResult<UploadedBlobs> {
  let mut decoder = PackDecoder::new();
  let mut stream = body.into_data_stream();
  let mut uploaded = UploadedBlobs::default();
  let mut current: Option<Receiving> = None;
  let mut total = 0u64;
  let outcome: ApiResult<()> = async {
    while let Some(chunk) = stream.next().await {
      let chunk: Bytes = chunk.map_err(|error| ApiError::BadRequest(format!("the upload was interrupted: {error}")))?;
      total += chunk.len() as u64;
      if total > MAX_PACK {
        return Err(ApiError::TooLarge(format!(
          "a pack carries at most {} MiB; split the upload",
          MAX_PACK / (1024 * 1024)
        )));
      }
      let events = decoder
        .push(chunk)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
      for event in events {
        match event {
          PackEvent::Start { digest, size } => {
            let known = sqlx::query_scalar!(
              r#"SELECT EXISTS (SELECT 1 FROM blobs WHERE org_id = $1 AND digest = $2) AS "e!""#,
              org,
              digest,
            )
            .fetch_one(&state.db)
            .await?;
            let writer = if known {
              None
            } else {
              Some(state.storage.writer(&Storage::blob_key(org, &digest))?)
            };
            current = Some(Receiving {
              digest,
              size,
              hasher: Sha256::new(),
              received: 0,
              writer,
            });
          },
          PackEvent::Data(bytes) => {
            let blob = current
              .as_mut()
              .ok_or_else(|| ApiError::BadRequest("data outside a blob".to_owned()))?;
            blob.received += bytes.len() as u64;
            if let Some(writer) = &mut blob.writer {
              blob.hasher.update(&bytes);
              writer.put(bytes).await.map_err(anyhow::Error::from)?;
            }
          },
          PackEvent::End => {
            let blob = current
              .take()
              .ok_or_else(|| ApiError::BadRequest("a blob ended twice".to_owned()))?;
            uploaded.bytes += blob.received;
            let Some(mut writer) = blob.writer else {
              uploaded.present += 1;
              continue;
            };
            if hex::encode(blob.hasher.finalize()) != blob.digest {
              writer.abort().await.map_err(anyhow::Error::from)?;
              return Err(ApiError::BadRequest(format!(
                "the bytes sent for {} do not match that digest",
                blob.digest
              )));
            }
            tokio::io::AsyncWriteExt::shutdown(&mut writer)
              .await
              .map_err(anyhow::Error::from)?;
            sqlx::query!(
              "INSERT INTO blobs (org_id, digest, size) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
              org,
              blob.digest,
              i64::try_from(blob.size).unwrap_or(i64::MAX),
            )
            .execute(&state.db)
            .await?;
            uploaded.stored += 1;
          },
        }
      }
    }
    decoder
      .finish()
      .map_err(|error| ApiError::BadRequest(error.to_string()))
  }
  .await;
  if let Err(error) = outcome {
    if let Some(mut writer) = current.and_then(|blob| blob.writer) {
      let _ = writer.abort().await;
    }
    return Err(error);
  }
  metrics::counter!("ferricheck_blobs_stored_total").increment(uploaded.stored as u64);
  Ok(uploaded)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ManifestInfo {
  pub digest: String,
  pub files: usize,
  /// The tree's size in bytes.
  pub size: u64,
}

/// Names a tree: every file's path, blob and executable bit, as compact
/// JSON with files sorted by path, sent as the bytes `digest` is the
/// SHA-256 of. Every blob it names must have been uploaded.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/manifests/{digest}", tag = "suites",
  params(("org" = String, Path), ("digest" = String, Path)), request_body = Manifest,
  responses((status = 201, body = ManifestInfo), (status = 200, body = ManifestInfo)))]
async fn put_manifest(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
  body: Bytes,
) -> ApiResult<(StatusCode, Json<ManifestInfo>)> {
  let (_, digest) = path;
  may_ship(&access)?;
  if sha256_hex(&body) != digest {
    return Err(ApiError::invalid(
      "digest",
      "the body's SHA-256 is not the digest it is sent as",
    ));
  }
  let manifest: Manifest =
    serde_json::from_slice(&body).map_err(|error| ApiError::BadRequest(format!("not a manifest: {error}")))?;
  manifest.validate().map_err(|error| ApiError::invalid("files", error))?;
  if manifest.to_bytes() != body {
    return Err(ApiError::invalid(
      "files",
      "send the manifest as compact JSON with files sorted by path, so one tree has one digest",
    ));
  }
  let info = ManifestInfo {
    digest: digest.clone(),
    files: manifest.files.len(),
    size: manifest.size(),
  };
  let known = sqlx::query_scalar!(
    "UPDATE manifests SET used_at = now() WHERE org_id = $1 AND digest = $2 RETURNING digest",
    access.org_id,
    digest,
  )
  .fetch_optional(&state.db)
  .await?;
  if known.is_some() {
    return Ok((StatusCode::OK, Json(info)));
  }
  let digests: Vec<String> = manifest.files.iter().map(|file| file.digest.clone()).collect();
  let sizes: Vec<i64> = manifest
    .files
    .iter()
    .map(|file| i64::try_from(file.size).unwrap_or(i64::MAX))
    .collect();
  let absent = sqlx::query_scalar!(
    r#"SELECT f.digest AS "digest!" FROM unnest($2::text[], $3::bigint[]) AS f(digest, size)
       WHERE NOT EXISTS (SELECT 1 FROM blobs b WHERE b.org_id = $1 AND b.digest = f.digest AND b.size = f.size)
       LIMIT 20"#,
    access.org_id,
    &digests,
    &sizes,
  )
  .fetch_all(&state.db)
  .await?;
  if !absent.is_empty() {
    return Err(ApiError::invalid(
      "files",
      format!(
        "upload these blobs first (or their sizes differ): {}",
        absent.join(", ")
      ),
    ));
  }
  state
    .storage
    .put(&Storage::manifest_key(access.org_id, &digest), body)
    .await?;
  sqlx::query!(
    "INSERT INTO manifests (org_id, digest, files, size) VALUES ($1, $2, $3, $4)
     ON CONFLICT (org_id, digest) DO UPDATE SET used_at = now()",
    access.org_id,
    digest,
    i32::try_from(info.files).unwrap_or(i32::MAX),
    i64::try_from(info.size).unwrap_or(i64::MAX),
  )
  .execute(&state.db)
  .await?;
  Ok((StatusCode::CREATED, Json(info)))
}
