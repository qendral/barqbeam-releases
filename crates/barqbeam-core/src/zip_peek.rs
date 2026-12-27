//! Pure-Rust Smart ZIP Peek: inspect remote HTTP `.zip` archives via `Range` requests
//! (reading only the trailing EOCD + Central Directory, ~64 KiB) and stream/decompress
//! only the user-selected entries without downloading the full archive.

use crate::error::BarqBeamError;
use crate::USER_AGENT;
use barqbeam_types::{CoreEvent, RemoteZipEntry, RemoteZipProbeInfo};
use crc32fast::Hasher as Crc32Hasher;
use flate2::write::DeflateDecoder;
use futures::StreamExt;
use reqwest::header::{HeaderMap, ACCEPT_ENCODING, COOKIE, CONTENT_RANGE, RANGE, USER_AGENT as HDR_USER_AGENT};
use reqwest::Client;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const TAIL_PROBE_BYTES: u64 = 65_557; // max 64 KiB ZIP comment + 22B EOCD
const MAX_CD_BYTES: u64 = 64 * 1024 * 1024;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(120);

/// Persisted selective ZIP extraction plan for Download Later / Retry / Resume.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ZipPeekJob {
    pub url: String,
    pub entries: Vec<RemoteZipEntry>,
    pub folder_stem: String,
    pub cookies: Option<String>,
    pub headers: Option<HashMap<String, String>>,
}

fn job_path(destination: &Path, download_id: Uuid) -> PathBuf {
    destination.join(format!(".barqbeam_zip_{}.json", download_id))
}

pub fn save_job(destination: &Path, download_id: Uuid, job: &ZipPeekJob) -> Result<(), BarqBeamError> {
    std::fs::create_dir_all(destination)?;
    let bytes = serde_json::to_vec(job)
        .map_err(|e| BarqBeamError::Serialization(e.to_string()))?;
    std::fs::write(job_path(destination, download_id), bytes)?;
    Ok(())
}

pub fn load_job(destination: &Path, download_id: Uuid) -> Option<ZipPeekJob> {
    let raw = std::fs::read_to_string(job_path(destination, download_id)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn remove_job(destination: &Path, download_id: Uuid) {
    let _ = std::fs::remove_file(job_path(destination, download_id));
}

#[inline]
fn le_u16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

#[inline]
fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn le_u64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn parse_content_range_total(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn apply_extra_headers(
    mut req: reqwest::RequestBuilder,
    cookies: Option<&str>,
    headers: Option<&HashMap<String, String>>,
) -> reqwest::RequestBuilder {
    let mut has_ua = false;
    if let Some(hdrs) = headers {
        for (k, v) in hdrs {
            if k.eq_ignore_ascii_case("range") || k.eq_ignore_ascii_case("accept-encoding") {
                continue;
            }
            if k.eq_ignore_ascii_case("user-agent") {
                has_ua = true;
            }
            req = req.header(k.as_str(), v.as_str());
        }
    }
    if !has_ua {
        req = req.header(HDR_USER_AGENT, USER_AGENT);
    }
    if let Some(c) = cookies.filter(|s| !s.trim().is_empty()) {
        req = req.header(COOKIE, c);
    }
    req.header(ACCEPT_ENCODING, "identity")
}

async fn fetch_exact_range(
    client: &Client,
    url: &str,
    start: u64,
    end: u64,
    cookies: Option<&str>,
    headers: Option<&HashMap<String, String>>,
) -> Result<(Vec<u8>, Option<u64>, String), BarqBeamError> {
    if end < start {
        return Err(BarqBeamError::InvalidOperation("Invalid HTTP byte range".to_string()));
    }
    let req = apply_extra_headers(
        client.get(url).header(RANGE, format!("bytes={}-{}", start, end)),
        cookies,
        headers,
    );
    let resp = req.send().await?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    if status.as_u16() != 206 {
        return Err(BarqBeamError::InvalidOperation(format!(
            "Remote server does not support HTTP Range requests (HTTP {})",
            status
        )));
    }
    if let Some(ce) = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
    {
        if !ce.trim().eq_ignore_ascii_case("identity") && !ce.trim().is_empty() {
            return Err(BarqBeamError::InvalidOperation(format!(
                "Server returned compressed transport stream ({}), byte ranges unreliable",
                ce
            )));
        }
    }
    let total = parse_content_range_total(resp.headers());
    let bytes = resp.bytes().await?;
    Ok((bytes.to_vec(), total, final_url))
}

/// Sanitize an archive member path to prevent Zip Slip path traversal and invalid Windows chars.
pub fn sanitize_zip_entry_path(raw: &str) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let mut rel = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                let cleaned: String = s
                    .chars()
                    .map(|c| match c {
                        '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                        c if c.is_control() => ' ',
                        _ => c,
                    })
                    .collect();
                let trimmed = cleaned.trim().trim_end_matches('.');
                if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
                    continue;
                }
                rel.push(trimmed);
            }
            Component::ParentDir => return None,
            Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
        }
    }
    if rel.as_os_str().is_empty() {
        None
    } else {
        Some(rel)
    }
}

fn find_eocd_offset(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    let max_start = tail.len() - 22;
    for pos in (0..=max_start).rev() {
        if tail[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06] {
            let comment_len = le_u16(&tail[pos + 20..pos + 22]) as usize;
            if pos + 22 + comment_len == tail.len() {
                return Some(pos);
            }
        }
    }
    // Fallback: accept first signature match backwards if trailing bytes exist
    (0..=max_start)
        .rev()
        .find(|&pos| tail[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06])
}

/// Parse Central Directory bytes into [`RemoteZipEntry`] list (ZIP32 + ZIP64 extra fields).
pub fn parse_central_directory(cd: &[u8]) -> Result<Vec<RemoteZipEntry>, BarqBeamError> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    let mut idx = 0usize;

    while pos + 46 <= cd.len() {
        if cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let flags = le_u16(&cd[pos + 8..pos + 10]);
        let method = le_u16(&cd[pos + 10..pos + 12]);
        let crc32 = le_u32(&cd[pos + 16..pos + 20]);
        let mut comp_size = le_u32(&cd[pos + 20..pos + 24]) as u64;
        let mut uncomp_size = le_u32(&cd[pos + 24..pos + 28]) as u64;
        let name_len = le_u16(&cd[pos + 28..pos + 30]) as usize;
        let extra_len = le_u16(&cd[pos + 30..pos + 32]) as usize;
        let comment_len = le_u16(&cd[pos + 32..pos + 34]) as usize;
        let mut lho = le_u32(&cd[pos + 42..pos + 46]) as u64;

        let rec_end = pos + 46 + name_len + extra_len + comment_len;
        if rec_end > cd.len() {
            return Err(BarqBeamError::InvalidOperation(
                "Truncated ZIP Central Directory entry".to_string(),
            ));
        }

        let name_bytes = &cd[pos + 46..pos + 46 + name_len];
        let raw_name = String::from_utf8_lossy(name_bytes).to_string();

        // Parse ZIP64 Extended Information Extra Field (0x0001) if any 32-bit sentinel is 0xFFFFFFFF
        if comp_size == 0xFFFF_FFFF || uncomp_size == 0xFFFF_FFFF || lho == 0xFFFF_FFFF {
            let extra = &cd[pos + 46 + name_len..pos + 46 + name_len + extra_len];
            let mut ep = 0usize;
            while ep + 4 <= extra.len() {
                let tag = le_u16(&extra[ep..ep + 2]);
                let sz = le_u16(&extra[ep + 2..ep + 4]) as usize;
                let data_start = ep + 4;
                if data_start + sz > extra.len() {
                    break;
                }
                if tag == 0x0001 {
                    let field = &extra[data_start..data_start + sz];
                    let mut fp = 0usize;
                    if uncomp_size == 0xFFFF_FFFF && fp + 8 <= field.len() {
                        uncomp_size = le_u64(&field[fp..fp + 8]);
                        fp += 8;
                    }
                    if comp_size == 0xFFFF_FFFF && fp + 8 <= field.len() {
                        comp_size = le_u64(&field[fp..fp + 8]);
                        fp += 8;
                    }
                    if lho == 0xFFFF_FFFF && fp + 8 <= field.len() {
                        lho = le_u64(&field[fp..fp + 8]);
                    }
                    break;
                }
                ep = data_start + sz;
            }
        }

        let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
        if !is_dir && sanitize_zip_entry_path(&raw_name).is_some() {
            let is_encrypted = (flags & 0x0001) != 0;
            let supported = !is_encrypted && (method == 0 || method == 8);
            entries.push(RemoteZipEntry {
                index: idx,
                path: raw_name,
                compressed_size: comp_size,
                uncompressed_size: uncomp_size,
                compression_method: method,
                crc32,
                local_header_offset: lho,
                is_encrypted,
                supported,
            });
            idx += 1;
        }

        pos = rec_end;
    }

    Ok(entries)
}

/// Inspect a remote `.zip` URL via HTTP `Range` requests without downloading the full archive.
pub async fn probe_remote_zip(
    client: &Client,
    url: &str,
    cookies: Option<&str>,
    headers: Option<&HashMap<String, String>>,
) -> Result<RemoteZipProbeInfo, BarqBeamError> {
    let (_, total_opt, final_url) =
        fetch_exact_range(client, url, 0, 0, cookies, headers).await?;
    let archive_size = total_opt.filter(|&n| n >= 22).ok_or_else(|| {
        BarqBeamError::InvalidOperation("Remote file is too small or size is unknown".to_string())
    })?;

    let tail_len = archive_size.min(TAIL_PROBE_BYTES);
    let tail_start = archive_size - tail_len;
    let (tail, _, _) = fetch_exact_range(
        client,
        &final_url,
        tail_start,
        archive_size - 1,
        cookies,
        headers,
    )
    .await?;

    let eocd_pos = find_eocd_offset(&tail).ok_or_else(|| {
        BarqBeamError::InvalidOperation(
            "Not a valid ZIP archive (End of Central Directory missing)".to_string(),
        )
    })?;

    let disk_no = le_u16(&tail[eocd_pos + 4..eocd_pos + 6]);
    let cd_disk = le_u16(&tail[eocd_pos + 6..eocd_pos + 8]);
    if disk_no != 0 || cd_disk != 0 {
        return Err(BarqBeamError::InvalidOperation(
            "Multi-disk split ZIP archives are not supported".to_string(),
        ));
    }

    let mut cd_size = le_u32(&tail[eocd_pos + 12..eocd_pos + 16]) as u64;
    let mut cd_offset = le_u32(&tail[eocd_pos + 16..eocd_pos + 20]) as u64;

    // Check ZIP64 End of Central Directory Locator right before EOCD
    if eocd_pos >= 20 && tail[eocd_pos - 20..eocd_pos - 16] == [0x50, 0x4b, 0x06, 0x07] {
        let zip64_eocd_offset = le_u64(&tail[eocd_pos - 12..eocd_pos - 4]);
        let zip64_rec: Vec<u8> = if zip64_eocd_offset >= tail_start
            && (zip64_eocd_offset - tail_start + 56) <= tail.len() as u64
        {
            let rel = (zip64_eocd_offset - tail_start) as usize;
            tail[rel..rel + 56].to_vec()
        } else {
            let (rec, _, _) = fetch_exact_range(
                client,
                &final_url,
                zip64_eocd_offset,
                zip64_eocd_offset + 55,
                cookies,
                headers,
            )
            .await?;
            rec
        };
        if zip64_rec.len() >= 56 && zip64_rec[0..4] == [0x50, 0x4b, 0x06, 0x06] {
            cd_size = le_u64(&zip64_rec[40..48]);
            cd_offset = le_u64(&zip64_rec[48..56]);
        }
    }

    if cd_size == 0 || cd_size > MAX_CD_BYTES || cd_offset.saturating_add(cd_size) > archive_size {
        return Err(BarqBeamError::InvalidOperation(
            "Invalid or oversized ZIP Central Directory".to_string(),
        ));
    }

    let cd_bytes: Vec<u8> = if cd_offset >= tail_start
        && cd_offset.saturating_add(cd_size) <= archive_size
        && ((cd_offset - tail_start) as usize + cd_size as usize) <= tail.len()
    {
        let start_rel = (cd_offset - tail_start) as usize;
        tail[start_rel..start_rel + cd_size as usize].to_vec()
    } else {
        let (bytes, _, _) = fetch_exact_range(
            client,
            &final_url,
            cd_offset,
            cd_offset + cd_size - 1,
            cookies,
            headers,
        )
        .await?;
        bytes
    };

    let entries = parse_central_directory(&cd_bytes)?;
    let total_uncompressed_size = entries
        .iter()
        .fold(0u64, |acc, e| acc.saturating_add(e.uncompressed_size));

    let filename = url::Url::parse(&final_url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|segs| segs.last().map(|s| s.to_string()))
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "archive.zip".to_string());

    Ok(RemoteZipProbeInfo {
        url: final_url,
        archive_size,
        filename,
        entries,
        total_uncompressed_size,
    })
}

struct HashingWriter<W: Write> {
    inner: W,
    hasher: Crc32Hasher,
    written: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Crc32Hasher::new(),
            written: 0,
        }
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Stream, decompress (`Store` / `Deflate`), and CRC-32 verify selected entries from a remote ZIP.
/// Single selected entry is written directly as `<destination>/<basename>`; multiple entries are
/// written under `<destination>/<folder_stem>/<entry_rel_path>`.
#[allow(clippy::too_many_arguments)]
pub async fn execute_zip_peek_download(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &Client,
    url: &str,
    entries: &[RemoteZipEntry],
    destination: &Path,
    folder_stem: &str,
    cookies: Option<&str>,
    headers: Option<&HashMap<String, String>>,
    cancel_token: &AtomicBool,
) -> Result<(PathBuf, u64), BarqBeamError> {
    if entries.is_empty() {
        return Err(BarqBeamError::InvalidOperation(
            "No ZIP entries selected for extraction".to_string(),
        ));
    }

    let single_mode = entries.len() == 1;
    let base_out = if single_mode {
        destination.to_path_buf()
    } else {
        destination.join(folder_stem)
    };
    tokio::fs::create_dir_all(&base_out).await?;

    let total_uncompressed: u64 = entries
        .iter()
        .fold(0u64, |acc, e| acc.saturating_add(e.uncompressed_size));
    let mut overall_written: u64 = 0;
    let started = Instant::now();
    let mut last_emit = Instant::now();
    let mut last_single_path = base_out.clone();

    for entry in entries {
        if cancel_token.load(Ordering::Acquire) {
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".to_string(),
            ));
        }
        if !entry.supported {
            return Err(BarqBeamError::InvalidOperation(format!(
                "Unsupported or encrypted ZIP entry '{}'",
                entry.path
            )));
        }
        let rel_path = sanitize_zip_entry_path(&entry.path).ok_or_else(|| {
            BarqBeamError::InvalidOperation(format!("Unsafe ZIP entry path '{}'", entry.path))
        })?;
        let target_path = if single_mode {
            let fname = rel_path
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| rel_path.clone());
            base_out.join(fname)
        } else {
            base_out.join(&rel_path)
        };
        if let Some(parent) = target_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        last_single_path = target_path.clone();

        if entry.compressed_size == 0 {
            let f = File::create(&target_path)?;
            f.sync_data()?;
            if entry.crc32 != 0 {
                return Err(BarqBeamError::InvalidOperation(format!(
                    "CRC mismatch on empty ZIP entry '{}'",
                    entry.path
                )));
            }
            continue;
        }

        // Parse the 30-byte Local File Header to get exact compressed payload offset
        let (lfh, _, final_url) = fetch_exact_range(
            client,
            url,
            entry.local_header_offset,
            entry.local_header_offset + 29,
            cookies,
            headers,
        )
        .await?;
        if lfh.len() < 30 || lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(BarqBeamError::InvalidOperation(format!(
                "Invalid ZIP Local File Header for '{}'",
                entry.path
            )));
        }
        let lfh_name_len = le_u16(&lfh[26..28]) as u64;
        let lfh_extra_len = le_u16(&lfh[28..30]) as u64;
        let data_start = entry.local_header_offset + 30 + lfh_name_len + lfh_extra_len;
        let data_end = data_start + entry.compressed_size - 1;

        let req = apply_extra_headers(
            client
                .get(&final_url)
                .header(RANGE, format!("bytes={}-{}", data_start, data_end)),
            cookies,
            headers,
        );
        let resp = req.send().await?;
        if resp.status().as_u16() != 206 {
            return Err(BarqBeamError::InvalidOperation(format!(
                "Server refused HTTP Range for ZIP entry '{}' (HTTP {})",
                entry.path,
                resp.status()
            )));
        }

        enum EntryDecoder {
            Store(HashingWriter<BufWriter<File>>),
            Deflate(DeflateDecoder<HashingWriter<BufWriter<File>>>),
        }

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&target_path)?;
        let hw = HashingWriter::new(BufWriter::with_capacity(256 * 1024, file));
        let mut dec = match entry.compression_method {
            0 => EntryDecoder::Store(hw),
            8 => EntryDecoder::Deflate(DeflateDecoder::new(hw)),
            other => {
                return Err(BarqBeamError::InvalidOperation(format!(
                    "Unsupported ZIP compression method {} for '{}'",
                    other, entry.path
                )));
            }
        };

        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            if cancel_token.load(Ordering::Acquire) {
                drop(dec);
                let _ = tokio::fs::remove_file(&target_path).await;
                return Err(BarqBeamError::InvalidOperation(
                    "Download cancelled/paused by user".to_string(),
                ));
            }
            let chunk = chunk_res?;
            let cur_written = match &mut dec {
                EntryDecoder::Store(w) => {
                    w.write_all(&chunk)?;
                    w.written
                }
                EntryDecoder::Deflate(d) => {
                    d.write_all(&chunk)?;
                    d.get_ref().written
                }
            };
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                last_emit = Instant::now();
                let done_now = overall_written.saturating_add(cur_written);
                let elapsed = started.elapsed().as_secs_f64().max(0.05);
                let speed = (done_now as f64 / elapsed) as u64;
                let eta = (speed > 0 && total_uncompressed > done_now)
                    .then(|| (total_uncompressed - done_now) / speed);
                core.emit(CoreEvent::DownloadProgress {
                    id: download_id,
                    downloaded: done_now,
                    total: (total_uncompressed > 0).then_some(total_uncompressed),
                    speed,
                    eta,
                });
            }
        }

        let (hw_done, raw_len) = match dec {
            EntryDecoder::Store(mut w) => {
                w.flush()?;
                let n = w.written;
                (w, n)
            }
            EntryDecoder::Deflate(d) => {
                let mut hw = d.finish()?;
                hw.flush()?;
                let n = hw.written;
                (hw, n)
            }
        };
        let actual_crc = hw_done.hasher.finalize();
        let inner_file = hw_done
            .inner
            .into_inner()
            .map_err(|e| BarqBeamError::Io(e.into_error()))?;
        inner_file.sync_data()?;

        if actual_crc != entry.crc32 {
            let _ = tokio::fs::remove_file(&target_path).await;
            return Err(BarqBeamError::InvalidOperation(format!(
                "CRC-32 mismatch for '{}' (expected {:08x}, got {:08x})",
                entry.path, entry.crc32, actual_crc
            )));
        }

        overall_written = overall_written.saturating_add(raw_len);
    }

    let final_path = if single_mode {
        last_single_path
    } else {
        base_out
    };
    Ok((final_path, overall_written))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_zip_cd_entry(
        name: &str,
        method: u16,
        flags: u16,
        comp: u32,
        uncomp: u32,
        lho: u32,
        extra: &[u8],
    ) -> Vec<u8> {
        let mut buf = vec![0u8; 46];
        buf[0..4].copy_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        buf[8..10].copy_from_slice(&flags.to_le_bytes());
        buf[10..12].copy_from_slice(&method.to_le_bytes());
        buf[16..20].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        buf[20..24].copy_from_slice(&comp.to_le_bytes());
        buf[24..28].copy_from_slice(&uncomp.to_le_bytes());
        buf[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        buf[30..32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        buf[42..46].copy_from_slice(&lho.to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(extra);
        buf
    }

    #[test]
    fn test_sanitize_zip_entry_path_blocks_zip_slip() {
        assert!(sanitize_zip_entry_path("../../Windows/System32/evil.dll").is_none());
        assert!(sanitize_zip_entry_path("foo/../bar.txt").is_none());
        assert_eq!(
            sanitize_zip_entry_path("/folder/sub\\file.txt"),
            Some(PathBuf::from("folder").join("sub").join("file.txt"))
        );
    }

    #[test]
    fn test_parse_cd_and_zip64_extra() {
        let mut zip64_extra = Vec::new();
        zip64_extra.extend_from_slice(&0x0001u16.to_le_bytes());
        zip64_extra.extend_from_slice(&24u16.to_le_bytes());
        zip64_extra.extend_from_slice(&(5_000_000_000u64).to_le_bytes()); // uncomp
        zip64_extra.extend_from_slice(&(3_000_000_000u64).to_le_bytes()); // comp
        zip64_extra.extend_from_slice(&(4_500_000_000u64).to_le_bytes()); // lho

        let mut cd = Vec::new();
        cd.extend_from_slice(&build_synthetic_zip_cd_entry("dir/", 0, 0, 0, 0, 0, &[]));
        cd.extend_from_slice(&build_synthetic_zip_cd_entry(
            "docs/readme.txt",
            8,
            0,
            120,
            340,
            0,
            &[],
        ));
        cd.extend_from_slice(&build_synthetic_zip_cd_entry(
            "iso/huge.img",
            0,
            0,
            0xFFFF_FFFF,
            0xFFFF_FFFF,
            0xFFFF_FFFF,
            &zip64_extra,
        ));
        cd.extend_from_slice(&build_synthetic_zip_cd_entry("secret.bin", 8, 1, 50, 50, 500, &[]));

        let entries = parse_central_directory(&cd).expect("parses CD");
        assert_eq!(entries.len(), 3); // directory skipped
        assert_eq!(entries[0].path, "docs/readme.txt");
        assert!(entries[0].supported);
        assert_eq!(entries[1].uncompressed_size, 5_000_000_000);
        assert_eq!(entries[1].compressed_size, 3_000_000_000);
        assert_eq!(entries[1].local_header_offset, 4_500_000_000);
        assert!(entries[1].supported);
        assert!(entries[2].is_encrypted);
        assert!(!entries[2].supported);
    }
}
