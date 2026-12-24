//! End-to-End Integration Tests for BarqBeam Core Engine
//!
//! Spins up a real HTTP/1.1 range-capable server on `127.0.0.1:0` and tests:
//! 1. Multi-segment direct download (`.barqbeam` direct random-access IO + WorkCoordinator stealing + exact byte verification)
//! 2. Link expiration (`403` -> `DownloadStatus::ExpiredLink`) + `refresh_download_url` recovery
//! 3. AES-128 encrypted HLS `.m3u8` + MPEG-TS -> Pure-Rust `ts_to_mp4` `+faststart` `.mp4` output (zero FFmpeg)
//! 4. Direct Dual-Track (Video + Audio) download + Pure-Rust `mp4_muxer` remuxing
//! 5. M3U Playlist probe + dedicated subfolder + zero-padded `01 - Name` download creation

use barqbeam_core::media::muxer::mp4_muxer::{extract_mp4_tracks, TrackKind};
use barqbeam_core::BarqBeamCore;
use barqbeam_types::{CoreEvent, DownloadStatus, MediaProtocol};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{}_{}", prefix, Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct RouteResponse {
    status: u16,
    content_type: &'static str,
    body: Arc<Vec<u8>>,
    accept_ranges: bool,
    slow_first_range: bool,
    etag: Option<&'static str>,
}

async fn handle_http_conn(mut stream: TcpStream, routes: Arc<HashMap<String, RouteResponse>>) {
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let mut lines = req_str.lines();
        let Some(first_line) = lines.next() else {
            return;
        };
        let parts: Vec<&str> = first_line.split_whitespace().collect();
        if parts.len() < 2 {
            return;
        }
        let method = parts[0];
        let path = parts[1].split('?').next().unwrap_or(parts[1]);

        let mut range_hdr: Option<(u64, u64)> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("range") {
                    if let Some(spec) = v.trim().strip_prefix("bytes=") {
                        if let Some((a, b)) = spec.split_once('-') {
                            if let Ok(s) = a.trim().parse::<u64>() {
                                let e = b.trim().parse::<u64>().unwrap_or(u64::MAX);
                                range_hdr = Some((s, e));
                            }
                        }
                    }
                }
            }
        }

        let Some(route) = routes.get(path) else {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            return;
        };

        if route.status != 200 {
            let hdr = format!(
                "HTTP/1.1 {} Error\r\nContent-Length: {}\r\nContent-Type: {}\r\nConnection: close\r\n\r\n",
                route.status,
                route.body.len(),
                route.content_type
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            if method != "HEAD" {
                let _ = stream.write_all(&route.body).await;
            }
            return;
        }

        let total = route.body.len() as u64;
        if let (true, Some((start, raw_end))) = (route.accept_ranges, range_hdr) {
            if route.slow_first_range && start == 0 {
                // Deliberately stall range 0 slightly so faster trailing segments finish & steal work!
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let end = raw_end.min(total.saturating_sub(1));
            if start > end || start >= total {
                let _ = stream
                    .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                return;
            }
            let slice = &route.body[start as usize..=end as usize];
            let etag_line = route
                .etag
                .map(|e| format!("ETag: {}\r\n", e))
                .unwrap_or_default();
            let hdr = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\n{}Content-Type: {}\r\nConnection: close\r\n\r\n",
                slice.len(),
                start,
                end,
                total,
                etag_line,
                route.content_type
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            if method != "HEAD" {
                let _ = stream.write_all(slice).await;
            }
            return;
        }

        let accept_line = if route.accept_ranges {
            "Accept-Ranges: bytes\r\n"
        } else {
            ""
        };
        let etag_line = route
            .etag
            .map(|e| format!("ETag: {}\r\n", e))
            .unwrap_or_default();
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{}{}{}Content-Type: {}\r\nConnection: close\r\n\r\n",
            total,
            accept_line,
            etag_line,
            "",
            route.content_type
        );
        let _ = stream.write_all(hdr.as_bytes()).await;
        if method != "HEAD" {
            let _ = stream.write_all(&route.body).await;
        }
        return;
    }
}

async fn start_test_server(routes: HashMap<String, RouteResponse>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shared = Arc::new(routes);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let routes_c = shared.clone();
            tokio::spawn(async move {
                handle_http_conn(stream, routes_c).await;
            });
        }
    });
    format!("http://{}", addr)
}

async fn wait_for_terminal_status(
    core: &BarqBeamCore,
    target_id: Uuid,
    timeout_secs: u64,
) -> DownloadStatus {
    let mut rx = core.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Ok(dl) = core.get_download(target_id).await {
            if matches!(
                dl.status,
                DownloadStatus::Completed
                    | DownloadStatus::Failed
                    | DownloadStatus::ExpiredLink
                    | DownloadStatus::Cancelled
            ) {
                return dl.status;
            }
        }
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            panic!("Timed out waiting for download {}", target_id);
        }
        if let Ok(Ok(CoreEvent::DownloadStatusChanged { id, status, .. })) =
            tokio::time::timeout(Duration::from_millis(250).min(rem), rx.recv()).await
        {
            if id == target_id
                && matches!(
                    status,
                    DownloadStatus::Completed
                        | DownloadStatus::Failed
                        | DownloadStatus::ExpiredLink
                        | DownloadStatus::Cancelled
                )
            {
                return status;
            }
        }
    }
}

// ============================================================================
// Pure-Rust AES-128-CBC Encrypt Helper for End-to-End HLS Test
// ============================================================================

#[rustfmt::skip]
const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

fn xtime(x: u8) -> u8 {
    let hi = x & 0x80;
    let s = x << 1;
    if hi != 0 { s ^ 0x1b } else { s }
}

fn aes128_cbc_encrypt_pkcs7(plain: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];
    let mut w = [0u8; 176];
    w[..16].copy_from_slice(key);
    for i in 4..44 {
        let mut t = [w[(i - 1) * 4], w[(i - 1) * 4 + 1], w[(i - 1) * 4 + 2], w[(i - 1) * 4 + 3]];
        if i % 4 == 0 {
            t = [
                AES_SBOX[t[1] as usize] ^ RCON[i / 4 - 1],
                AES_SBOX[t[2] as usize],
                AES_SBOX[t[3] as usize],
                AES_SBOX[t[0] as usize],
            ];
        }
        for j in 0..4 {
            w[i * 4 + j] = w[(i - 4) * 4 + j] ^ t[j];
        }
    }

    let pad_len = 16 - (plain.len() % 16);
    let mut padded = plain.to_vec();
    padded.resize(plain.len() + pad_len, pad_len as u8);

    let mut out = Vec::with_capacity(padded.len());
    let mut prev = *iv;
    for chunk in padded.chunks_exact(16) {
        let mut s = [0u8; 16];
        for i in 0..16 {
            s[i] = chunk[i] ^ prev[i] ^ w[i];
        }
        for r in 1..=10 {
            for b in &mut s {
                *b = AES_SBOX[*b as usize];
            }
            // ShiftRows
            let t1 = s[1]; s[1] = s[5]; s[5] = s[9]; s[9] = s[13]; s[13] = t1;
            s.swap(2, 10); s.swap(6, 14);
            let t3 = s[15]; s[15] = s[11]; s[11] = s[7]; s[7] = s[3]; s[3] = t3;
            if r < 10 {
                for c in 0..4 {
                    let i = c * 4;
                    let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                    let x = a0 ^ a1 ^ a2 ^ a3;
                    s[i] ^= x ^ xtime(a0 ^ a1);
                    s[i + 1] ^= x ^ xtime(a1 ^ a2);
                    s[i + 2] ^= x ^ xtime(a2 ^ a3);
                    s[i + 3] ^= x ^ xtime(a3 ^ a0);
                }
            }
            for i in 0..16 {
                s[i] ^= w[r * 16 + i];
            }
        }
        out.extend_from_slice(&s);
        prev = s;
    }
    out
}

fn make_synthetic_mpegts_h264_aac() -> Vec<u8> {
    fn pkt(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; 188] {
        let mut p = [0xFFu8; 188];
        p[0] = 0x47;
        p[1] = (if pusi { 0x40 } else { 0x00 }) | ((pid >> 8) as u8 & 0x1F);
        p[2] = (pid & 0xFF) as u8;
        p[3] = 0x10 | (cc & 0x0F);
        let n = payload.len().min(184);
        p[4..4 + n].copy_from_slice(&payload[..n]);
        p
    }
    let mut ts = Vec::new();
    let pat = [0x00, 0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xE1, 0x00, 0, 0, 0, 0];
    ts.extend_from_slice(&pkt(0x0000, true, 0, &pat));
    let pmt = [
        0x00, 0x02, 0xB0, 0x17, 0x00, 0x01, 0xC1, 0x00, 0x00, 0xE1, 0x01, 0xF0, 0x00,
        0x1B, 0xE1, 0x01, 0xF0, 0x00,
        0x0F, 0xE1, 0x02, 0xF0, 0x00,
        0, 0, 0, 0,
    ];
    ts.extend_from_slice(&pkt(0x0100, true, 0, &pmt));

    let sps = [0x67, 0x42, 0xE0, 0x1F, 0xDA, 0x01, 0x40, 0x16, 0xE8, 0x04];
    let pps = [0x68, 0xCE, 0x3C, 0x80];
    let idr = [0x65, 0x88, 0x84, 0x21, 0xAA, 0xBB];
    let mut v1 = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xDF, 0x21];
    v1.extend_from_slice(&[0, 0, 0, 1]); v1.extend_from_slice(&sps);
    v1.extend_from_slice(&[0, 0, 0, 1]); v1.extend_from_slice(&pps);
    v1.extend_from_slice(&[0, 0, 0, 1]); v1.extend_from_slice(&idr);
    ts.extend_from_slice(&pkt(0x0101, true, 0, &v1));

    let mut v2 = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xF6, 0x91];
    v2.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9A, 0x11, 0x22, 0x33]);
    ts.extend_from_slice(&pkt(0x0101, true, 1, &v2));

    let adts = [0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x9F, 0xFC];
    let mut a1 = vec![0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xDF, 0x21];
    a1.extend_from_slice(&adts);
    a1.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01]);
    ts.extend_from_slice(&pkt(0x0102, true, 0, &a1));
    ts
}

// ============================================================================
// Tests
// ============================================================================

#[tokio::test]
async fn test_e2e_multisegment_direct_barqbeam_work_stealing_and_exact_bytes() {
    let data_dir = TempDirGuard::new("barqbeam_e2e_data");
    let dest_dir = TempDirGuard::new("barqbeam_e2e_dest");

    // 1.2 MB deterministic non-repeating payload
    let payload: Vec<u8> = (0..1_200_000usize)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8)
        .collect();
    let payload_arc = Arc::new(payload.clone());

    let mut routes = HashMap::new();
    routes.insert(
        "/big.bin".to_string(),
        RouteResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: payload_arc,
            accept_ranges: true,
            slow_first_range: true,
            etag: Some("\"volt-etag-1\""),
        },
    );
    let base = start_test_server(routes).await;

    let core = BarqBeamCore::new(data_dir.0.clone()).await.unwrap();
    let dl = core
        .add_download(
            &format!("{}/big.bin", base),
            dest_dir.0.clone(),
            Uuid::nil(),
            None,
            None,
            true,
        )
        .await
        .unwrap();

    let status = wait_for_terminal_status(&core, dl.id, 15).await;
    assert_eq!(status, DownloadStatus::Completed);

    let final_path = dest_dir.0.join(&dl.filename);
    assert!(final_path.exists());
    assert!(!dest_dir.0.join(format!("{}.barqbeam", dl.filename)).exists());
    let actual = std::fs::read(&final_path).unwrap();
    assert_eq!(actual.len(), payload.len());
    assert_eq!(actual, payload);
}

#[tokio::test]
async fn test_e2e_expired_link_and_url_refresh_completes() {
    let data_dir = TempDirGuard::new("barqbeam_e2e_exp_data");
    let dest_dir = TempDirGuard::new("barqbeam_e2e_exp_dest");

    let payload = b"BARQBEAM_REFRESH_SUCCESS_PAYLOAD_VERIFIED_2026".repeat(2048);
    let mut routes = HashMap::new();
    routes.insert(
        "/expired.bin".to_string(),
        RouteResponse {
            status: 403,
            content_type: "text/plain",
            body: Arc::new(b"Forbidden".to_vec()),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    routes.insert(
        "/fresh.bin".to_string(),
        RouteResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: Arc::new(payload.clone()),
            accept_ranges: true,
            slow_first_range: false,
            etag: Some("\"fresh\""),
        },
    );
    let base = start_test_server(routes).await;

    let core = BarqBeamCore::new(data_dir.0.clone()).await.unwrap();
    let dl = core
        .add_download(
            &format!("{}/expired.bin?expires=1700000000&signature=deadbeef", base),
            dest_dir.0.clone(),
            Uuid::nil(),
            None,
            None,
            true,
        )
        .await
        .unwrap();

    let status = wait_for_terminal_status(&core, dl.id, 10).await;
    assert_eq!(status, DownloadStatus::ExpiredLink);

    let refreshed = core
        .refresh_download_url(dl.id, &format!("{}/fresh.bin", base), None, None, true)
        .await
        .unwrap();
    assert_eq!(refreshed.url, format!("{}/fresh.bin", base));

    let final_status = wait_for_terminal_status(&core, dl.id, 10).await;
    assert_eq!(final_status, DownloadStatus::Completed);

    let saved = std::fs::read(dest_dir.0.join(&refreshed.filename)).unwrap();
    assert_eq!(saved, payload);
}

#[tokio::test]
async fn test_e2e_hls_aes128_and_pure_rust_ts_to_mp4_remux() {
    let data_dir = TempDirGuard::new("barqbeam_e2e_hls_data");
    let dest_dir = TempDirGuard::new("barqbeam_e2e_hls_dest");

    let key: [u8; 16] = [0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c];
    let iv: [u8; 16] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f];
    let ts_plain = make_synthetic_mpegts_h264_aac();
    let seg_enc = aes128_cbc_encrypt_pkcs7(&ts_plain, &key, &iv);

    let playlist_body = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-KEY:METHOD=AES-128,URI=\"/enc.key\",IV=0x000102030405060708090a0b0c0d0e0f\n#EXTINF:4.0,\n/seg0.ts\n#EXT-X-ENDLIST\n".to_vec();

    let mut routes = HashMap::new();
    routes.insert(
        "/index.m3u8".to_string(),
        RouteResponse {
            status: 200,
            content_type: "application/vnd.apple.mpegurl",
            body: Arc::new(playlist_body),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    routes.insert(
        "/enc.key".to_string(),
        RouteResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: Arc::new(key.to_vec()),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    routes.insert(
        "/seg0.ts".to_string(),
        RouteResponse {
            status: 200,
            content_type: "video/mp2t",
            body: Arc::new(seg_enc),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    let base = start_test_server(routes).await;

    let core = BarqBeamCore::new(data_dir.0.clone()).await.unwrap();
    let mut settings = core.get_settings().await;
    settings.default_download_path = dest_dir.0.clone();
    core.update_settings(settings).await.unwrap();

    let dl = core
        .download_media_stream(
            &format!("{}/index.m3u8", base),
            MediaProtocol::Hls,
            None,
            None,
            Some("hls_aes_clip.mp4".to_string()),
            Some("HLS AES Clip".to_string()),
            None,
            None,
            None,
            Some(dest_dir.0.clone()),
            true,
        )
        .await
        .unwrap();

    let status = wait_for_terminal_status(&core, dl.id, 15).await;
    assert_eq!(status, DownloadStatus::Completed);

    let out_dl = core.get_download(dl.id).await.unwrap();
    let mp4_path = dest_dir.0.join(&out_dl.filename);
    assert!(mp4_path.exists());
    let mp4_bytes = std::fs::read(&mp4_path).unwrap();
    assert_eq!(&mp4_bytes[4..8], b"ftyp");
    let moov_pos = mp4_bytes.windows(4).position(|w| w == b"moov").unwrap();
    let mdat_pos = mp4_bytes.windows(4).position(|w| w == b"mdat").unwrap();
    assert!(moov_pos < mdat_pos, "Expected +faststart moov before mdat");

    let tracks = extract_mp4_tracks(&mp4_path, 0).unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].kind, TrackKind::Video);
    assert_eq!(tracks[1].kind, TrackKind::Audio);
}

#[tokio::test]
async fn test_e2e_playlist_creates_subfolder_and_numbered_files() {
    let data_dir = TempDirGuard::new("barqbeam_e2e_pl_data");
    let dest_dir = TempDirGuard::new("barqbeam_e2e_pl_dest");

    let body_a = b"EPISODE_ONE_CONTENT_12345".repeat(256);
    let body_b = b"EPISODE_TWO_CONTENT_67890".repeat(256);
    let m3u = b"#EXTM3U\n#PLAYLIST:Rust: Mastery / Course?\n#EXTINF:12,Intro Lesson\n/ep1.mp4\n#EXTINF:24,Ownership Deep Dive\n/ep2.mp4\n".to_vec();

    let mut routes = HashMap::new();
    routes.insert(
        "/course.m3u".to_string(),
        RouteResponse {
            status: 200,
            content_type: "audio/x-mpegurl",
            body: Arc::new(m3u),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    routes.insert(
        "/ep1.mp4".to_string(),
        RouteResponse {
            status: 200,
            content_type: "video/mp4",
            body: Arc::new(body_a.clone()),
            accept_ranges: true,
            slow_first_range: false,
            etag: None,
        },
    );
    routes.insert(
        "/ep2.mp4".to_string(),
        RouteResponse {
            status: 200,
            content_type: "video/mp4",
            body: Arc::new(body_b.clone()),
            accept_ranges: true,
            slow_first_range: false,
            etag: None,
        },
    );
    let base = start_test_server(routes).await;

    let core = BarqBeamCore::new(data_dir.0.clone()).await.unwrap();
    let pl = core
        .probe_playlist(&format!("{}/course.m3u", base), None, None)
        .await
        .unwrap();
    assert_eq!(pl.title, "Rust: Mastery / Course?");
    assert_eq!(pl.items.len(), 2);

    let opts = barqbeam_types::PlaylistDownloadOptions {
        title: pl.title.clone(),
        source_url: pl.source_url.clone(),
        base_destination: Some(dest_dir.0.clone()),
        create_subfolder: true,
        prefix_index: true,
        preferred_quality: None,
        audio_only: false,
        start_immediately: true,
        queue_id: None,
        cookies: None,
        headers: None,
        items: pl.items.clone(),
    };

    let target_dir = core.prepare_playlist_dir(&opts).await.unwrap();
    assert!(target_dir.ends_with("Rust Mastery Course"));
    assert!(target_dir.exists());

    let mut ids = Vec::new();
    for (i, item) in pl.items.iter().enumerate() {
        let dl = core
            .enqueue_playlist_item(
                &target_dir,
                Uuid::nil(),
                pl.items.len(),
                i + 1,
                item,
                true,
                false,
                None,
                None,
                None,
                true,
            )
            .await
            .unwrap();
        ids.push((dl.id, dl.filename));
    }

    assert_eq!(ids[0].1, "01 - Intro Lesson.mp4");
    assert_eq!(ids[1].1, "02 - Ownership Deep Dive.mp4");

    assert_eq!(wait_for_terminal_status(&core, ids[0].0, 10).await, DownloadStatus::Completed);
    assert_eq!(wait_for_terminal_status(&core, ids[1].0, 10).await, DownloadStatus::Completed);

    assert_eq!(std::fs::read(target_dir.join(&ids[0].1)).unwrap(), body_a);
    assert_eq!(std::fs::read(target_dir.join(&ids[1].1)).unwrap(), body_b);
}

#[tokio::test]
async fn test_e2e_sabr_ump_dual_track_mux_mp4() {
    use barqbeam_core::media::muxer::mp4_muxer::{write_muxed_mp4, MuxTrack, SampleRef};
    use barqbeam_core::media::sabr::{encode_sabr_url, SabrFormatId, SabrStreamRequest};

    let data_dir = TempDirGuard::new("barqbeam_e2e_sabr_data");
    let dest_dir = TempDirGuard::new("barqbeam_e2e_sabr_dest");
    let fixture_dir = TempDirGuard::new("barqbeam_e2e_sabr_fix");

    // 1. Generate valid video & audio MP4 tracks cleanly via write_muxed_mp4
    let v_raw = fixture_dir.0.join("v.raw");
    let a_raw = fixture_dir.0.join("a.raw");
    let v_mp4 = fixture_dir.0.join("v.mp4");
    let a_mp4 = fixture_dir.0.join("a.mp4");
    std::fs::write(&v_raw, vec![0xABu8; 2000]).unwrap();
    std::fs::write(&a_raw, vec![0xCDu8; 800]).unwrap();

    let mut avc1 = vec![0u8; 86];
    // avc1 visual sample entry inside stsd: count=1, entry_size=86, "avc1", width=640@32..34, height=360@34..36
    avc1[0..4].copy_from_slice(&1u32.to_be_bytes());
    avc1[4..8].copy_from_slice(&82u32.to_be_bytes());
    avc1[8..12].copy_from_slice(b"avc1");
    avc1[18..20].copy_from_slice(&1u16.to_be_bytes());
    avc1[32..34].copy_from_slice(&640u16.to_be_bytes());
    avc1[34..36].copy_from_slice(&360u16.to_be_bytes());
    avc1[36..40].copy_from_slice(&0x0048_0000u32.to_be_bytes());
    avc1[40..44].copy_from_slice(&0x0048_0000u32.to_be_bytes());
    avc1[48..50].copy_from_slice(&1u16.to_be_bytes());
    avc1[82..84].copy_from_slice(&24u16.to_be_bytes());
    avc1[84..86].copy_from_slice(&0xFFFFu16.to_be_bytes());

    let mut mp4a = vec![0u8; 40];
    mp4a[0..4].copy_from_slice(&1u32.to_be_bytes());
    mp4a[4..8].copy_from_slice(&36u32.to_be_bytes());
    mp4a[8..12].copy_from_slice(b"mp4a");
    mp4a[18..20].copy_from_slice(&1u16.to_be_bytes());
    mp4a[28..30].copy_from_slice(&2u16.to_be_bytes());
    mp4a[30..32].copy_from_slice(&16u16.to_be_bytes());
    mp4a[36..40].copy_from_slice(&(44100u32 << 16).to_be_bytes());

    let v_track = MuxTrack {
        kind: TrackKind::Video,
        timescale: 90000,
        width: 640,
        height: 360,
        stsd_payload: avc1,
        samples: vec![
            SampleRef {
                source_idx: 0,
                offset: 0,
                size: 1000,
                duration: 3000,
                cts_offset: 0,
                is_sync: true,
            },
            SampleRef {
                source_idx: 0,
                offset: 1000,
                size: 1000,
                duration: 3000,
                cts_offset: 0,
                is_sync: false,
            },
        ],
    };
    let a_track = MuxTrack {
        kind: TrackKind::Audio,
        timescale: 44100,
        width: 0,
        height: 0,
        stsd_payload: mp4a,
        samples: vec![SampleRef {
            source_idx: 0,
            offset: 0,
            size: 800,
            duration: 1024,
            cts_offset: 0,
            is_sync: true,
        }],
    };
    write_muxed_mp4(&[&v_raw], &[v_track], &v_mp4).unwrap();
    write_muxed_mp4(&[&a_raw], &[a_track], &a_mp4).unwrap();
    let v_bytes = std::fs::read(&v_mp4).unwrap();
    let a_bytes = std::fs::read(&a_mp4).unwrap();

    // 2. Encode valid UMP stream wrapping init + segment parts + END_OF_TRACK for itags 135 & 140
    fn pb_v(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                out.push(b | 0x80);
            } else {
                out.push(b);
                break;
            }
        }
    }
    fn pb_i(out: &mut Vec<u8>, f: u32, v: u64) {
        pb_v(out, (f as u64) << 3);
        pb_v(out, v);
    }
    fn pb_b(out: &mut Vec<u8>, f: u32, d: &[u8]) {
        pb_v(out, ((f as u64) << 3) | 2);
        pb_v(out, d.len() as u64);
        out.extend_from_slice(d);
    }
    fn push_ump(out: &mut Vec<u8>, pt: u8, payload: &[u8]) {
        assert!(pt < 128);
        out.push(pt);
        let len = payload.len() as u32;
        if len < 128 {
            out.push(len as u8);
        } else {
            out.push(0xF0);
            out.extend_from_slice(&len.to_le_bytes());
        }
        out.extend_from_slice(payload);
    }

    let mut ump = Vec::new();
    for (hid, itag, payload) in [(0u64, 135u64, &v_bytes), (1u64, 140u64, &a_bytes)] {
        // FORMAT_INITIALIZATION_METADATA (42): field 2 (FormatId { 1: itag }), field 4 (end_seg=1)
        let mut fid = Vec::new();
        pb_i(&mut fid, 1, itag);
        let mut fim = Vec::new();
        pb_b(&mut fim, 2, &fid);
        pb_i(&mut fim, 4, 1);
        push_ump(&mut ump, 42, &fim);

        // Split payload into init + seg1 cleanly inside MEDIA_HEADER -> MEDIA -> MEDIA_END
        let split = payload.len() / 2;
        for (idx, (is_init, seg_num, chunk)) in [
            (1u64, 0u64, &payload[..split]),
            (0u64, 1u64, &payload[split..]),
        ]
        .into_iter()
        .enumerate()
        {
            let h = hid * 2 + idx as u64;
            let mut mh = Vec::new();
            pb_i(&mut mh, 1, h);
            pb_i(&mut mh, 3, itag);
            pb_i(&mut mh, 8, is_init);
            pb_i(&mut mh, 9, seg_num);
            pb_i(&mut mh, 12, 5000);
            push_ump(&mut ump, 20, &mh);

            let mut media_part = Vec::with_capacity(chunk.len() + 1);
            media_part.push(h as u8);
            media_part.extend_from_slice(chunk);
            push_ump(&mut ump, 21, &media_part);

            push_ump(&mut ump, 22, &[h as u8]);
        }

        // END_OF_TRACK (62)
        let mut eot = Vec::new();
        pb_b(&mut eot, 1, &fid);
        push_ump(&mut ump, 62, &eot);
    }

    let mut routes = HashMap::new();
    routes.insert(
        "/sabr".to_string(),
        RouteResponse {
            status: 200,
            content_type: "application/vnd.yt-ump",
            body: Arc::new(ump),
            accept_ranges: false,
            slow_first_range: false,
            etag: None,
        },
    );
    let base = start_test_server(routes).await;

    let spec = SabrStreamRequest {
        sabr_url: format!("{}/sabr?sabr=1", base),
        ustreamer_config: "CgJVUw".to_string(),
        po_token: None,
        client_name: 28,
        client_version: "1.65.10".to_string(),
        user_agent: "BarqBeam-Test".to_string(),
        cookies: None,
        video: Some(SabrFormatId {
            itag: 135,
            last_modified: None,
            xtags: None,
        }),
        audio: Some(SabrFormatId {
            itag: 140,
            last_modified: None,
            xtags: None,
        }),
        estimated_size: Some((v_bytes.len() + a_bytes.len()) as u64),
        video_id: Some("mock_sabr_vid".to_string()),
    };
    let sabr_url = encode_sabr_url(&spec);

    let core = BarqBeamCore::new(data_dir.0.clone()).await.unwrap();
    let dl = core
        .download_media_stream(
            &sabr_url,
            MediaProtocol::Direct,
            None,
            None,
            Some("sabr_video.mp4".to_string()),
            Some("Mock SABR Video".to_string()),
            None,
            Some("https://www.youtube.com/watch?v=mock_sabr_vid".to_string()),
            None,
            Some(dest_dir.0.clone()),
            true,
        )
        .await
        .unwrap();

    let status = wait_for_terminal_status(&core, dl.id, 15).await;
    assert_eq!(status, DownloadStatus::Completed);

    let out_dl = core.get_download(dl.id).await.unwrap();
    let out_path = dest_dir.0.join(&out_dl.filename);
    assert!(out_path.exists());
    let out_bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(&out_bytes[4..8], b"ftyp");
    let tracks = extract_mp4_tracks(&out_path, 0).unwrap();
    assert_eq!(tracks.len(), 2);
}
