//! Just enough of the zip format to find one entry in an archive read by
//! ranges: the end-of-central-directory record, the directory itself, and
//! the local header in front of an entry's data. Zip64 archives are
//! refused; a trace is nowhere near 4 GiB or 65,535 entries.

use std::io::Read as _;

use anyhow::{Context, bail};
use bytes::Bytes;

const END_OF_DIRECTORY: u32 = 0x0605_4b50;
const DIRECTORY_ENTRY: u32 = 0x0201_4b50;
const LOCAL_HEADER: u32 = 0x0403_4b50;

/// Maximum central directory size read into memory (16 MiB).
pub const MAX_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum compressed entry size read into memory (32 MiB).
pub const MAX_ENTRY_COMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum decompressed entry size produced in memory (32 MiB).
pub const MAX_ENTRY_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
/// Cap on initial vector allocation derived from untrusted zip header sizes.
const MAX_INITIAL_ALLOC: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Entry {
  pub method: u16,
  pub compressed_size: u64,
  pub size: u64,
  pub header_offset: u64,
}

fn u16_at(bytes: &[u8], at: usize) -> anyhow::Result<u16> {
  let slice = bytes.get(at..at + 2).context("truncated zip record")?;
  Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> anyhow::Result<u32> {
  let slice = bytes.get(at..at + 4).context("truncated zip record")?;
  Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// The central directory's offset and length, from the archive's tail.
pub fn end_of_directory(tail: &[u8]) -> anyhow::Result<(u64, u64)> {
  let at = (0..tail.len().saturating_sub(21))
    .rev()
    .find(|&at| u32_at(tail, at).is_ok_and(|sig| sig == END_OF_DIRECTORY))
    .context("not a zip archive")?;
  let len = u32_at(tail, at + 12)?;
  let offset = u32_at(tail, at + 16)?;
  if len == u32::MAX || offset == u32::MAX {
    bail!("zip64 archives are not supported");
  }
  Ok((u64::from(offset), u64::from(len)))
}

/// The directory record for `name`, if the archive has one.
pub fn find(directory: &[u8], name: &str) -> anyhow::Result<Option<Entry>> {
  let mut at = 0;
  while at + 46 <= directory.len() {
    if u32_at(directory, at)? != DIRECTORY_ENTRY {
      bail!("corrupt zip directory");
    }
    let name_len = usize::from(u16_at(directory, at + 28)?);
    let extra_len = usize::from(u16_at(directory, at + 30)?);
    let comment_len = usize::from(u16_at(directory, at + 32)?);
    let entry_name = directory
      .get(at + 46..at + 46 + name_len)
      .context("truncated zip directory")?;
    if entry_name == name.as_bytes() {
      return Ok(Some(Entry {
        method: u16_at(directory, at + 10)?,
        compressed_size: u64::from(u32_at(directory, at + 20)?),
        size: u64::from(u32_at(directory, at + 24)?),
        header_offset: u64::from(u32_at(directory, at + 42)?),
      }));
    }
    at += 46 + name_len + extra_len + comment_len;
  }
  Ok(None)
}

/// Length of the local header in front of an entry's data.
pub fn local_header_len(header: &[u8]) -> anyhow::Result<u64> {
  if u32_at(header, 0)? != LOCAL_HEADER {
    bail!("corrupt zip entry");
  }
  Ok(30 + u64::from(u16_at(header, 26)?) + u64::from(u16_at(header, 28)?))
}

pub fn decompress(entry: Entry, data: Bytes) -> anyhow::Result<Bytes> {
  match entry.method {
    0 => {
      if data.len() > MAX_ENTRY_DECOMPRESSED_BYTES {
        bail!("zip entry exceeds maximum decompressed size of {MAX_ENTRY_DECOMPRESSED_BYTES} bytes");
      }
      Ok(data)
    },
    8 => {
      let initial = usize::try_from(entry.size).unwrap_or(0).min(MAX_INITIAL_ALLOC);
      let mut out = Vec::with_capacity(initial);
      let limit = u64::try_from(MAX_ENTRY_DECOMPRESSED_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
      flate2::read::DeflateDecoder::new(&data[..])
        .take(limit)
        .read_to_end(&mut out)?;
      if out.len() > MAX_ENTRY_DECOMPRESSED_BYTES {
        bail!("zip entry exceeds maximum decompressed size of {MAX_ENTRY_DECOMPRESSED_BYTES} bytes");
      }
      Ok(Bytes::from(out))
    },
    other => bail!("zip compression method {other} is not supported"),
  }
}

#[cfg(test)]
mod tests {
  use std::io::Write as _;

  use super::*;

  #[test]
  fn finds_stored_and_deflated_entries() {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
      let mut zip = zip::ZipWriter::new(&mut buffer);
      let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
      let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
      zip.start_file("trace.trace", deflated).unwrap();
      zip.write_all(&b"{\"type\":\"before\"}\n".repeat(50)).unwrap();
      zip.start_file("resources/page@1-1.jpeg", stored).unwrap();
      zip.write_all(b"\xff\xd8jpeg").unwrap();
      zip.finish().unwrap();
    }
    let archive = buffer.into_inner();
    let (offset, len) = end_of_directory(&archive).unwrap();
    let directory = &archive[usize::try_from(offset).unwrap()..usize::try_from(offset + len).unwrap()];
    for (name, want) in [
      ("resources/page@1-1.jpeg", b"\xff\xd8jpeg".to_vec()),
      ("trace.trace", b"{\"type\":\"before\"}\n".repeat(50)),
    ] {
      let entry = find(directory, name).unwrap().unwrap();
      let start = usize::try_from(entry.header_offset).unwrap();
      let data_start = start + usize::try_from(local_header_len(&archive[start..start + 30]).unwrap()).unwrap();
      let data =
        Bytes::copy_from_slice(&archive[data_start..data_start + usize::try_from(entry.compressed_size).unwrap()]);
      assert_eq!(decompress(entry, data).unwrap().as_ref(), want.as_slice());
    }
    assert!(find(directory, "missing").unwrap().is_none());
  }

  #[test]
  fn forged_uncompressed_size_header_does_not_oom() {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"small payload").unwrap();
    let compressed = Bytes::from(encoder.finish().unwrap());
    let entry = Entry {
      method: 8,
      compressed_size: u64::try_from(compressed.len()).unwrap(),
      size: u64::from(u32::MAX),
      header_offset: 0,
    };
    let out = decompress(entry, compressed).unwrap();
    assert_eq!(out.as_ref(), b"small payload");
  }

  #[test]
  fn zip_bomb_exceeding_decompressed_limit_is_rejected() {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0_u8; 64 * 1024];
    let target = MAX_ENTRY_DECOMPRESSED_BYTES + 64 * 1024;
    let mut written = 0;
    while written < target {
      encoder.write_all(&zeros).unwrap();
      written += zeros.len();
    }
    let compressed = Bytes::from(encoder.finish().unwrap());
    let entry = Entry {
      method: 8,
      compressed_size: u64::try_from(compressed.len()).unwrap(),
      size: 0,
      header_offset: 0,
    };
    let err = decompress(entry, compressed).unwrap_err();
    assert!(
      err.to_string().contains("exceeds maximum decompressed size"),
      "unexpected error: {err}"
    );
  }
}
