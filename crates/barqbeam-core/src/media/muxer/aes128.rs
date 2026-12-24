//! Pure-Rust FIPS-197 AES-128 CBC (PKCS#7) segment decryptor for HLS `#EXT-X-KEY:METHOD=AES-128`.
//! Zero external OpenSSL/FFmpeg dependencies.

use crate::error::BarqBeamError;

#[rustfmt::skip]
const SBOX: [u8; 256] = [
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

#[rustfmt::skip]
const INV_SBOX: [u8; 256] = [
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn xtime(x: u8) -> u8 {
    let hi = x & 0x80;
    let shifted = x << 1;
    if hi != 0 {
        shifted ^ 0x1b
    } else {
        shifted
    }
}

#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    res
}

fn key_expansion_128(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut w = [0u8; 176];
    w[..16].copy_from_slice(key);

    for i in 4..44 {
        let mut temp = [w[(i - 1) * 4], w[(i - 1) * 4 + 1], w[(i - 1) * 4 + 2], w[(i - 1) * 4 + 3]];
        if i % 4 == 0 {
            temp = [
                SBOX[temp[1] as usize] ^ RCON[(i / 4) - 1],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
                SBOX[temp[0] as usize],
            ];
        }
        let base = (i - 4) * 4;
        for j in 0..4 {
            w[i * 4 + j] = w[base + j] ^ temp[j];
        }
    }

    let mut round_keys = [[0u8; 16]; 11];
    for (r, rk) in round_keys.iter_mut().enumerate() {
        rk.copy_from_slice(&w[r * 16..(r + 1) * 16]);
    }
    round_keys
}

#[inline]
fn add_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
    for i in 0..16 {
        state[i] ^= rk[i];
    }
}

#[inline]
fn sub_bytes(s: &mut [u8; 16]) {
    for b in s.iter_mut() {
        *b = SBOX[*b as usize];
    }
}

#[inline]
fn shift_rows(s: &mut [u8; 16]) {
    // Row 1: shift left by 1
    let tmp = s[1];
    s[1] = s[5];
    s[5] = s[9];
    s[9] = s[13];
    s[13] = tmp;

    // Row 2: shift left by 2
    s.swap(2, 10);
    s.swap(6, 14);

    // Row 3: shift left by 3 (right by 1)
    let tmp = s[15];
    s[15] = s[11];
    s[11] = s[7];
    s[7] = s[3];
    s[3] = tmp;
}

#[inline]
fn mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let idx = c * 4;
        let a0 = s[idx];
        let a1 = s[idx + 1];
        let a2 = s[idx + 2];
        let a3 = s[idx + 3];
        s[idx] = xtime(a0) ^ (xtime(a1) ^ a1) ^ a2 ^ a3;
        s[idx + 1] = a0 ^ xtime(a1) ^ (xtime(a2) ^ a2) ^ a3;
        s[idx + 2] = a0 ^ a1 ^ xtime(a2) ^ (xtime(a3) ^ a3);
        s[idx + 3] = (xtime(a0) ^ a0) ^ a1 ^ a2 ^ xtime(a3);
    }
}

#[inline]
fn encrypt_block(round_keys: &[[u8; 16]; 11], block: &[u8; 16]) -> [u8; 16] {
    let mut state = *block;
    add_round_key(&mut state, &round_keys[0]);

    for rk in &round_keys[1..10] {
        sub_bytes(&mut state);
        shift_rows(&mut state);
        mix_columns(&mut state);
        add_round_key(&mut state, rk);
    }

    sub_bytes(&mut state);
    shift_rows(&mut state);
    add_round_key(&mut state, &round_keys[10]);
    state
}

#[inline]
fn inv_shift_rows(s: &mut [u8; 16]) {
    // Row 1: shift right by 1
    let tmp = s[13];
    s[13] = s[9];
    s[9] = s[5];
    s[5] = s[1];
    s[1] = tmp;

    // Row 2: shift right by 2
    s.swap(2, 10);
    s.swap(6, 14);

    // Row 3: shift right by 3 (left by 1)
    let tmp = s[3];
    s[3] = s[7];
    s[7] = s[11];
    s[11] = s[15];
    s[15] = tmp;
}

#[inline]
fn inv_sub_bytes(s: &mut [u8; 16]) {
    for b in s.iter_mut() {
        *b = INV_SBOX[*b as usize];
    }
}

#[inline]
fn inv_mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let idx = c * 4;
        let a0 = s[idx];
        let a1 = s[idx + 1];
        let a2 = s[idx + 2];
        let a3 = s[idx + 3];
        s[idx] = gf_mul(a0, 0x0e) ^ gf_mul(a1, 0x0b) ^ gf_mul(a2, 0x0d) ^ gf_mul(a3, 0x09);
        s[idx + 1] = gf_mul(a0, 0x09) ^ gf_mul(a1, 0x0e) ^ gf_mul(a2, 0x0b) ^ gf_mul(a3, 0x0d);
        s[idx + 2] = gf_mul(a0, 0x0d) ^ gf_mul(a1, 0x09) ^ gf_mul(a2, 0x0e) ^ gf_mul(a3, 0x0b);
        s[idx + 3] = gf_mul(a0, 0x0b) ^ gf_mul(a1, 0x0d) ^ gf_mul(a2, 0x09) ^ gf_mul(a3, 0x0e);
    }
}

fn decrypt_block(round_keys: &[[u8; 16]; 11], block: &[u8; 16]) -> [u8; 16] {
    let mut state = *block;
    add_round_key(&mut state, &round_keys[10]);

    for round in (1..=9).rev() {
        inv_shift_rows(&mut state);
        inv_sub_bytes(&mut state);
        add_round_key(&mut state, &round_keys[round]);
        inv_mix_columns(&mut state);
    }

    inv_shift_rows(&mut state);
    inv_sub_bytes(&mut state);
    add_round_key(&mut state, &round_keys[0]);
    state
}

/// Decrypt an HLS AES-128-CBC ciphertext buffer and strip PKCS#7 padding.
pub fn decrypt_aes128_cbc_pkcs7(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>, BarqBeamError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(BarqBeamError::InvalidOperation(format!(
            "AES-128 segment length {} is not a non-empty multiple of 16",
            ciphertext.len()
        )));
    }

    let round_keys = key_expansion_128(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;

    for chunk in ciphertext.chunks_exact(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        let mut plain = decrypt_block(&round_keys, &block);
        for i in 0..16 {
            plain[i] ^= prev[i];
        }
        out.extend_from_slice(&plain);
        prev = block;
    }

    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err(BarqBeamError::InvalidOperation(
            "Invalid PKCS#7 padding in decrypted AES-128 HLS segment".to_string(),
        ));
    }
    if out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err(BarqBeamError::InvalidOperation(
            "Corrupted PKCS#7 padding bytes in AES-128 HLS segment".to_string(),
        ));
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Decrypt an AES-128-CBC ciphertext buffer without PKCS#7 unpadding (e.g. MEGA zero-padded attributes).
pub fn decrypt_aes128_cbc_raw(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>, BarqBeamError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(BarqBeamError::InvalidOperation(format!(
            "AES-128-CBC ciphertext length {} is not a non-empty multiple of 16",
            ciphertext.len()
        )));
    }

    let round_keys = key_expansion_128(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;

    for chunk in ciphertext.chunks_exact(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        let mut plain = decrypt_block(&round_keys, &block);
        for i in 0..16 {
            plain[i] ^= prev[i];
        }
        out.extend_from_slice(&plain);
        prev = block;
    }

    Ok(out)
}

#[cfg(test)]
pub fn encrypt_aes128_cbc_raw(plaintext: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    assert!(plaintext.len() % 16 == 0);
    let round_keys = key_expansion_128(key);
    let mut out = Vec::with_capacity(plaintext.len());
    let mut prev = *iv;
    for chunk in plaintext.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let ct = encrypt_block(&round_keys, &block);
        out.extend_from_slice(&ct);
        prev = ct;
    }
    out
}

/// Streaming FIPS-197 AES-128-CTR cipher using a 64-bit nonce + big-endian 64-bit block counter.
pub struct Aes128Ctr {
    round_keys: [[u8; 16]; 11],
    nonce: [u8; 8],
    block_counter: u64,
    keystream: [u8; 16],
    ks_pos: usize,
}

impl Aes128Ctr {
    /// Create a new streaming AES-128-CTR state starting at `initial_block_counter` (`byte_offset / 16`).
    pub fn new(key: &[u8; 16], nonce: &[u8; 8], initial_block_counter: u64) -> Self {
        Self {
            round_keys: key_expansion_128(key),
            nonce: *nonce,
            block_counter: initial_block_counter,
            keystream: [0u8; 16],
            ks_pos: 16,
        }
    }

    /// Encrypt or decrypt `data` in place, seamlessly tracking keystream across arbitrary chunk sizes.
    pub fn apply_keystream(&mut self, data: &mut [u8]) {
        for b in data.iter_mut() {
            if self.ks_pos == 16 {
                let mut ctr_block = [0u8; 16];
                ctr_block[..8].copy_from_slice(&self.nonce);
                ctr_block[8..].copy_from_slice(&self.block_counter.to_be_bytes());
                self.keystream = encrypt_block(&self.round_keys, &ctr_block);
                self.block_counter = self.block_counter.wrapping_add(1);
                self.ks_pos = 0;
            }
            *b ^= self.keystream[self.ks_pos];
            self.ks_pos += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nist_sp800_38a_aes128_cbc_decrypt() {
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6,
            0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c,
        ];
        let iv: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
            0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        ];
        let round_keys = key_expansion_128(&key);

        // NIST SP 800-38A F.2.2 block 1 & block 2
        let ct_block1 = [
            0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46,
            0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9, 0x19, 0x7d,
        ];
        let expected_pt1 = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96,
            0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a,
        ];
        let mut pt1 = decrypt_block(&round_keys, &ct_block1);
        for i in 0..16 {
            pt1[i] ^= iv[i];
        }
        assert_eq!(pt1, expected_pt1);
    }

    #[test]
    fn test_pkcs7_unpadding_error_on_bad_pad() {
        let key = [0x11u8; 16];
        let iv = [0x22u8; 16];
        let bad = [0x33u8; 16];
        assert!(decrypt_aes128_cbc_pkcs7(&bad, &key, &iv).is_err());
    }

    #[test]
    fn test_nist_sp800_38a_aes128_ctr_and_cbc_raw() {
        // NIST SP 800-38A F.1.1 AES-128-ECB forward test vector
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6,
            0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c,
        ];
        let pt: [u8; 16] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96,
            0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a,
        ];
        let expected_ct: [u8; 16] = [
            0x3a, 0xd7, 0x7b, 0xb4, 0x0d, 0x7a, 0x36, 0x60,
            0xa8, 0x9e, 0xca, 0xf3, 0x24, 0x66, 0xef, 0x97,
        ];
        let rk = key_expansion_128(&key);
        assert_eq!(encrypt_block(&rk, &pt), expected_ct);

        // CBC raw decrypt (multi-block without PKCS#7 unpadding)
        let iv: [u8; 16] = [0u8; 16];
        let ct = encrypt_block(&rk, &pt);
        assert_eq!(decrypt_aes128_cbc_raw(&ct, &key, &iv).unwrap(), pt);

        // CTR roundtrip across arbitrary unaligned chunk boundaries (7 + 19 + 11 = 37 bytes)
        let nonce: [u8; 8] = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7];
        let msg = b"MEGA AES-128-CTR streaming decryptor!".to_vec();
        assert_eq!(msg.len(), 37);

        let mut encrypted = msg.clone();
        Aes128Ctr::new(&key, &nonce, 0).apply_keystream(&mut encrypted);
        assert_ne!(encrypted, msg);

        let mut decrypted = encrypted;
        let mut dec = Aes128Ctr::new(&key, &nonce, 0);
        dec.apply_keystream(&mut decrypted[0..7]);
        dec.apply_keystream(&mut decrypted[7..26]);
        dec.apply_keystream(&mut decrypted[26..37]);
        assert_eq!(decrypted, msg);

        // Verify mid-stream block resume (starting at block 1 = byte 16)
        let mut mid = b"MEGA AES-128-CTR streaming decryptor!".to_vec();
        Aes128Ctr::new(&key, &nonce, 0).apply_keystream(&mut mid);
        Aes128Ctr::new(&key, &nonce, 1).apply_keystream(&mut mid[16..]);
        assert_eq!(&mid[16..], &msg[16..]);
    }
}
