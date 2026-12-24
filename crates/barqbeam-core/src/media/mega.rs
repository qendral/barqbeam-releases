//! Native Pure-Rust MEGA (`mega.nz` / `mega.co.nz`) client and AES-128-CTR decryptor.
//!
//! Resolves MEGA public embed and file links directly via the MEGA JSON API,
//! downloads byte ranges with resume alignment, and decrypts chunks in-flight
//! using FIPS-197 AES-128-CTR without writing any intermediate encrypted video.

use crate::error::BarqBeamError;
use crate::media::muxer::aes128::{decrypt_aes128_cbc_raw, Aes128Ctr};
use barqbeam_types::CoreEvent;
use futures::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaLink {
    pub file_id: String,
    pub aes_key: [u8; 16],
    pub nonce: [u8; 8],
}

#[derive(Debug, Clone)]
pub struct MegaFileInfo {
    pub download_url: String,
    pub size: u64,
    pub filename: Option<String>,
}

/// Decode URL-safe Base64 (RFC 4648 §5, also tolerating standard `+`/`/` and optional `=`).
pub fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim().trim_end_matches('=');
    if trimmed.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((trimmed.len() * 3) / 4);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;

    for byte in trimmed.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }

    Some(out)
}

fn decode_mega_key(key_b64: &str) -> Option<([u8; 16], [u8; 8])> {
    let clean_key = key_b64.split(['?', '&', '/']).next().unwrap_or(key_b64);
    let raw = base64url_decode(clean_key)?;
    if raw.len() != 32 {
        return None;
    }
    let mut aes_key = [0u8; 16];
    for i in 0..16 {
        aes_key[i] = raw[i] ^ raw[i + 16];
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&raw[16..24]);
    Some((aes_key, nonce))
}

fn valid_mega_id(id: &str) -> bool {
    let len = id.len();
    (6..=16).contains(&len) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parse `mega.nz/embed/...`, `mega.nz/file/...`, `mega.nz/#!...!...`, or `barqbeam-mega://...`.
pub fn parse_mega_url(raw_url: &str) -> Option<MegaLink> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let scheme = parsed.scheme();

    if scheme == "barqbeam-mega" || scheme == "voltget-mega" {
        let file_id = parsed.host_str().or_else(|| parsed.path().strip_prefix('/'))?;
        let key_str = parsed.fragment()?;
        if !valid_mega_id(file_id) {
            return None;
        }
        let (aes_key, nonce) = decode_mega_key(key_str)?;
        return Some(MegaLink {
            file_id: file_id.to_string(),
            aes_key,
            nonce,
        });
    }

    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_mega_host = host == "mega.nz"
        || host.ends_with(".mega.nz")
        || host == "mega.co.nz"
        || host.ends_with(".mega.co.nz");
    if !is_mega_host {
        return None;
    }

    let fragment = parsed.fragment()?;
    let segs: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    // Modern format: https://mega.nz/embed/<id>#<key> or https://mega.nz/file/<id>#<key>
    if segs.len() >= 2 && (segs[0] == "embed" || segs[0] == "file") {
        let file_id = segs[1];
        if !valid_mega_id(file_id) {
            return None;
        }
        let (aes_key, nonce) = decode_mega_key(fragment)?;
        return Some(MegaLink {
            file_id: file_id.to_string(),
            aes_key,
            nonce,
        });
    }

    // Legacy format: https://mega.nz/#!<id>!<key>
    if let Some(rest) = fragment.strip_prefix('!') {
        let (file_id, key_str) = rest.split_once('!')?;
        if !valid_mega_id(file_id) {
            return None;
        }
        let (aes_key, nonce) = decode_mega_key(key_str)?;
        return Some(MegaLink {
            file_id: file_id.to_string(),
            aes_key,
            nonce,
        });
    }

    None
}

pub fn is_mega_url(url: &str) -> bool {
    parse_mega_url(url).is_some()
}

/// Decrypt MEGA's `at` attribute block (`AES-128-CBC` with zero IV, `MEGA{...}` payload).
pub fn decrypt_mega_attributes(at_b64: &str, aes_key: &[u8; 16]) -> Option<String> {
    let enc = base64url_decode(at_b64)?;
    let mut plain = decrypt_aes128_cbc_raw(&enc, aes_key, &[0u8; 16]).ok()?;
    while plain.last() == Some(&0) {
        plain.pop();
    }
    let text = std::str::from_utf8(&plain).ok()?;
    let json_str = text.strip_prefix("MEGA")?;
    let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
    val.get("n").and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn map_mega_api_error(code: i64) -> BarqBeamError {
    let msg = match code {
        -2 => "Invalid MEGA file link or arguments (-2)".to_string(),
        -3 | -4 => "MEGA temporary congestion (-3/-4) — please retry".to_string(),
        -6 => "MEGA API rate limit reached (-6) — please retry shortly".to_string(),
        -9 => "MEGA file not found or removed (-9)".to_string(),
        -11 => "Access denied by MEGA (-11)".to_string(),
        -14 => "MEGA decryption key mismatch (-14)".to_string(),
        -16 => "MEGA file unavailable or blocked (-16)".to_string(),
        -17 => "MEGA free transfer quota exceeded (-17)".to_string(),
        -18 => "MEGA resource temporarily unavailable (-18) — please retry".to_string(),
        other => format!("MEGA API returned error code {}", other),
    };
    BarqBeamError::ServerError {
        status: 400,
        message: msg,
    }
}

/// Query `g.api.mega.co.nz/cs` to obtain temporary CDN URL, size, and decrypted filename.
pub async fn fetch_mega_metadata(
    client: &reqwest::Client,
    link: &MegaLink,
) -> Result<MegaFileInfo, BarqBeamError> {
    let body = serde_json::json!([
        {
            "a": "g",
            "g": 1,
            "p": link.file_id
        }
    ]);

    let resp = client
        .post("https://g.api.mega.co.nz/cs?id=1")
        .header(reqwest::header::USER_AGENT, crate::USER_AGENT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        return Err(BarqBeamError::ServerError {
            status: status.as_u16(),
            message: format!("MEGA API HTTP {}", status),
        });
    }

    let val: serde_json::Value = resp.json().await?;
    let first = val
        .as_array()
        .and_then(|arr| arr.first())
        .ok_or_else(|| BarqBeamError::Unknown("Unexpected empty response from MEGA API".to_string()))?;

    if let Some(err_code) = first.as_i64() {
        return Err(map_mega_api_error(err_code));
    }

    let download_url = first
        .get("g")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| BarqBeamError::Unknown("MEGA API did not return a download URL".to_string()))?
        .to_string();

    let size = first.get("s").and_then(|v| v.as_u64()).unwrap_or(0);
    let filename = first
        .get("at")
        .and_then(|v| v.as_str())
        .and_then(|at| decrypt_mega_attributes(at, &link.aes_key));

    Ok(MegaFileInfo {
        download_url,
        size,
        filename,
    })
}

/// Download a MEGA file with 16-byte block-aligned resume and real-time AES-128-CTR decryption.
pub async fn download_mega_file(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    link: &MegaLink,
    work_dir: &Path,
    desired_out_path: &Path,
    cancel_token: &AtomicBool,
) -> Result<(PathBuf, u64), BarqBeamError> {
    if cancel_token.load(Ordering::Acquire) {
        return Err(BarqBeamError::Cancelled);
    }

    let info = fetch_mega_metadata(client, link).await?;
    let part_path = work_dir.join("mega_part.bin");

    let mut resume_offset = if part_path.exists() {
        let existing_len = tokio::fs::metadata(&part_path).await.map(|m| m.len()).unwrap_or(0);
        // Align resume point to 16-byte AES-CTR block boundary so keystream counter matches seamlessly.
        let aligned = existing_len & !15u64;
        if existing_len != aligned {
            let f = tokio::fs::OpenOptions::new()
                .write(true)
                .open(&part_path)
                .await?;
            f.set_len(aligned).await?;
        }
        aligned
    } else {
        0
    };

    core.emit(CoreEvent::DownloadProgress {
        id: download_id,
        downloaded: resume_offset,
        total: if info.size > 0 { Some(info.size) } else { None },
        speed: 0,
        eta: None,
    });

    if info.size == 0 || resume_offset < info.size {
        let mut req = client
            .get(&info.download_url)
            .header(reqwest::header::USER_AGENT, crate::USER_AGENT);
        if resume_offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={}-", resume_offset));
        }

        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() && status != reqwest::StatusCode::PARTIAL_CONTENT {
            if status.as_u16() == 403 || status.as_u16() == 410 {
                return Err(BarqBeamError::LinkExpired {
                    status: status.as_u16(),
                    url: info.download_url,
                });
            }
            return Err(BarqBeamError::ServerError {
                status: status.as_u16(),
                message: format!("MEGA storage HTTP {}", status),
            });
        }

        let mut file = if resume_offset > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&part_path)
                .await?
        } else {
            resume_offset = 0;
            tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .await?
        };

        let expected_total = if info.size > 0 {
            Some(info.size)
        } else {
            resp.content_length().map(|len| resume_offset.saturating_add(len))
        };

        let mut ctr = Aes128Ctr::new(&link.aes_key, &link.nonce, resume_offset / 16);
        let mut downloaded = resume_offset;
        let session_start_bytes = resume_offset;
        let started_at = Instant::now();
        let mut last_emit = Instant::now();
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            if cancel_token.load(Ordering::Acquire) {
                file.flush().await?;
                return Err(BarqBeamError::Cancelled);
            }

            let bytes = chunk_res?;
            if bytes.is_empty() {
                continue;
            }
            let mut plain = bytes.to_vec();
            ctr.apply_keystream(&mut plain);
            file.write_all(&plain).await?;
            downloaded = downloaded.saturating_add(plain.len() as u64);

            if last_emit.elapsed().as_millis() >= 200 {
                last_emit = Instant::now();
                let elapsed = started_at.elapsed().as_secs_f64().max(0.05);
                let session_bytes = downloaded.saturating_sub(session_start_bytes);
                let speed = (session_bytes as f64 / elapsed) as u64;
                let eta = expected_total.and_then(|tot| {
                    if speed > 0 {
                        Some(tot.saturating_sub(downloaded) / speed)
                    } else {
                        None
                    }
                });
                core.emit(CoreEvent::DownloadProgress {
                    id: download_id,
                    downloaded,
                    total: expected_total,
                    speed,
                    eta,
                });
            }
        }

        file.flush().await?;
        drop(file);
        resume_offset = downloaded;
    }

    if let Some(parent) = desired_out_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if desired_out_path.exists() {
        let _ = tokio::fs::remove_file(desired_out_path).await;
    }
    if tokio::fs::rename(&part_path, desired_out_path).await.is_err() {
        tokio::fs::copy(&part_path, desired_out_path).await?;
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    let final_size = tokio::fs::metadata(desired_out_path)
        .await
        .map(|m| m.len())
        .unwrap_or(resume_offset);

    Ok((desired_out_path.to_path_buf(), final_size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::muxer::aes128::encrypt_aes128_cbc_raw;

    #[test]
    fn test_parse_mega_url_variants() {
        // 32-byte key material encoded as URL-safe Base64 (43 chars)
        let raw_key: Vec<u8> = (0u8..32).collect();
        // Encode with simple test expectations via known 43-char URL-safe base64 for 0..32:
        // Verified: 0x00..0x1f -> "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
        let key_b64 = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        assert_eq!(base64url_decode(key_b64).unwrap(), raw_key);

        let urls = [
            format!("https://mega.nz/embed/AbCdEf12#{}", key_b64),
            format!("https://mega.nz/file/AbCdEf12#{}", key_b64),
            format!("https://mega.co.nz/#!AbCdEf12!{}", key_b64),
            format!("barqbeam-mega://AbCdEf12#{}", key_b64),
        ];

        for u in &urls {
            let link = parse_mega_url(u).expect(u);
            assert_eq!(link.file_id, "AbCdEf12");
            // raw[i] ^ raw[i + 16] = i ^ (i + 16) = 16 for i in 0..16
            assert_eq!(link.aes_key, [16u8; 16]);
            assert_eq!(link.nonce, [16, 17, 18, 19, 20, 21, 22, 23]);
        }

        assert!(parse_mega_url("https://mega.nz/folder/AbCdEf12#badkey").is_none());
        assert!(parse_mega_url("https://example.com/video.mp4").is_none());
    }

    #[test]
    fn test_decrypt_mega_attributes_roundtrip() {
        let key = [0x42u8; 16];
        let mut padded = b"MEGA{\"n\":\"episode_02.mp4\"}".to_vec();
        while padded.len() % 16 != 0 {
            padded.push(0);
        }
        let ct = encrypt_aes128_cbc_raw(&padded, &key, &[0u8; 16]);

        // Encode `ct` into URL-safe base64 without padding
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut b64 = String::new();
        for chunk in ct.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
            let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            b64.push(TBL[((n >> 18) & 63) as usize] as char);
            b64.push(TBL[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                b64.push(TBL[((n >> 6) & 63) as usize] as char);
            }
            if chunk.len() > 2 {
                b64.push(TBL[(n & 63) as usize] as char);
            }
        }

        let name = decrypt_mega_attributes(&b64, &key).unwrap();
        assert_eq!(name, "episode_02.mp4");
    }
}
