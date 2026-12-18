//! Cross-platform audio fallback downloader, NetEase `.ncm` decryptor, lossless FLAC -> ALAC
//! converter (native Windows Media Foundation + optional `ffmpeg` fallback), MP4/ID3 metadata
//! tagger, AM-Light staging & Apple Music library auto-add importer, virtual/hybrid playlist
//! ledger, and Apple Music + NetEase search merger.

use crate::am_agent::AgentTrackInput;
use crate::backends::{
    edition_tag_mask, match_track_score, normalize_edition_preserving_text, normalize_match_text,
    NetEaseQuality, QQQuality, ResolvedAudioStream,
};
use crate::downloads::{resolve_media_music_dir, DownloadedTrack};
use crate::local_media::read_local_audio_metadata;
use crate::{netease_api, qq_api};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const AM_PENDING_ID_PREFIX: &str = "am-pending:";
pub const VIRTUAL_PLAYLIST_ID_PREFIX: &str = "am-virtual:";

static IMPORT_HTTP: Lazy<std::sync::Arc<reqwest::Client>> =
    Lazy::new(|| crate::http_client::long_transfer().clone());

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn app_data_root_dir() -> PathBuf {
    crate::paths::am_import_root_dir()
}

/// AM-Light's private staging directory (`%APPDATA%\AMLight\am_staging\`, or temp sandbox in tests).
/// Transcoded ALAC/MP3 files live here until cloud sync & playlist linking complete so:
/// 1. Local playback works immediately without Apple Music moving the file out from under us.
/// 2. Apple Music's hot-folder watcher never observes half-written `.tmp` files.
/// 3. Cleanup only ever deletes AM-Light's own staging copy, NEVER Apple Music's library files.
pub fn am_staging_dir() -> PathBuf {
    app_data_root_dir().join("am_staging")
}

pub fn is_virtual_playlist_id(id: &str) -> bool {
    id.starts_with(VIRTUAL_PLAYLIST_ID_PREFIX)
}

// ============================================================================
// 1. Pure-Rust FIPS-197 AES-128-ECB & NetEase `.ncm` Proprietary Format Decryptor
// ============================================================================

const NCM_MAGIC: &[u8; 8] = b"CTENFDAM";
const NCM_CORE_KEY: [u8; 16] = [
    0x68, 0x7A, 0x48, 0x52, 0x41, 0x6D, 0x73, 0x6F,
    0x35, 0x6B, 0x49, 0x6E, 0x62, 0x61, 0x78, 0x57,
];
const NCM_META_KEY: [u8; 16] = [
    0x23, 0x31, 0x34, 0x6C, 0x6A, 0x6B, 0x5F, 0x21,
    0x5C, 0x5D, 0x26, 0x30, 0x55, 0x3C, 0x27, 0x28,
];

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const AES_INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const AES_RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn aes128_expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for r in 1..=10 {
        let prev = rk[r - 1];
        let mut cur = [0u8; 16];
        cur[0] = prev[0] ^ AES_SBOX[prev[13] as usize] ^ AES_RCON[r - 1];
        cur[1] = prev[1] ^ AES_SBOX[prev[14] as usize];
        cur[2] = prev[2] ^ AES_SBOX[prev[15] as usize];
        cur[3] = prev[3] ^ AES_SBOX[prev[12] as usize];
        for i in 4..16 {
            cur[i] = prev[i] ^ cur[i - 4];
        }
        rk[r] = cur;
    }
    rk
}

pub fn aes128_encrypt_block(input: &[u8; 16], key: &[u8; 16]) -> [u8; 16] {
    let rk = aes128_expand_key(key);
    let mut s = *input;
    for i in 0..16 {
        s[i] ^= rk[0][i];
    }
    for r in 1..=10 {
        for b in &mut s {
            *b = AES_SBOX[*b as usize];
        }
        s = [
            s[0], s[5], s[10], s[15],
            s[4], s[9], s[14], s[3],
            s[8], s[13], s[2], s[7],
            s[12], s[1], s[6], s[11],
        ];
        if r < 10 {
            for col in 0..4 {
                let i = col * 4;
                let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                s[i] = gf_mul(a0, 2) ^ gf_mul(a1, 3) ^ a2 ^ a3;
                s[i + 1] = a0 ^ gf_mul(a1, 2) ^ gf_mul(a2, 3) ^ a3;
                s[i + 2] = a0 ^ a1 ^ gf_mul(a2, 2) ^ gf_mul(a3, 3);
                s[i + 3] = gf_mul(a0, 3) ^ a1 ^ a2 ^ gf_mul(a3, 2);
            }
        }
        for i in 0..16 {
            s[i] ^= rk[r][i];
        }
    }
    s
}

pub fn aes128_decrypt_block(input: &[u8; 16], key: &[u8; 16]) -> [u8; 16] {
    let rk = aes128_expand_key(key);
    let mut s = *input;
    for i in 0..16 {
        s[i] ^= rk[10][i];
    }
    for r in (0..10).rev() {
        s = [
            s[0], s[13], s[10], s[7],
            s[4], s[1], s[14], s[11],
            s[8], s[5], s[2], s[15],
            s[12], s[9], s[6], s[3],
        ];
        for b in &mut s {
            *b = AES_INV_SBOX[*b as usize];
        }
        for i in 0..16 {
            s[i] ^= rk[r][i];
        }
        if r > 0 {
            for col in 0..4 {
                let i = col * 4;
                let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                s[i] = gf_mul(a0, 0x0e) ^ gf_mul(a1, 0x0b) ^ gf_mul(a2, 0x0d) ^ gf_mul(a3, 0x09);
                s[i + 1] =
                    gf_mul(a0, 0x09) ^ gf_mul(a1, 0x0e) ^ gf_mul(a2, 0x0b) ^ gf_mul(a3, 0x0d);
                s[i + 2] =
                    gf_mul(a0, 0x0d) ^ gf_mul(a1, 0x09) ^ gf_mul(a2, 0x0e) ^ gf_mul(a3, 0x0b);
                s[i + 3] =
                    gf_mul(a0, 0x0b) ^ gf_mul(a1, 0x0d) ^ gf_mul(a2, 0x09) ^ gf_mul(a3, 0x0e);
            }
        }
    }
    s
}

fn aes128_ecb_decrypt_pkcs7(cipher: &[u8], key: &[u8; 16]) -> Result<Vec<u8>, String> {
    if cipher.is_empty() || cipher.len() % 16 != 0 {
        return Err("NCM AES 密文长度不是 16 字节对齐".to_string());
    }
    let mut out = Vec::with_capacity(cipher.len());
    for chunk in cipher.chunks_exact(16) {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(chunk);
        out.extend_from_slice(&aes128_decrypt_block(&blk, key));
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err("NCM PKCS#7 填充校验失败".to_string());
    }
    if !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("NCM PKCS#7 填充字节不一致".to_string());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

pub fn aes128_ecb_encrypt_pkcs7(plain: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let pad = 16 - (plain.len() % 16);
    let mut padded = Vec::with_capacity(plain.len() + pad);
    padded.extend_from_slice(plain);
    padded.resize(plain.len() + pad, pad as u8);
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks_exact(16) {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(chunk);
        out.extend_from_slice(&aes128_encrypt_block(&blk, key));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedAudioFormat {
    Ncm,
    Flac,
    Mp3,
    M4a,
    Wav,
    Unknown,
}

impl DetectedAudioFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Ncm => "ncm",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Wav => "wav",
            Self::Unknown => "bin",
        }
    }
}

pub fn is_ncm_bytes(data: &[u8]) -> bool {
    data.len() >= 14 && &data[..8] == NCM_MAGIC
}

pub fn detect_audio_format(bytes: &[u8], ext_hint: &str) -> DetectedAudioFormat {
    if is_ncm_bytes(bytes) {
        return DetectedAudioFormat::Ncm;
    }
    if bytes.len() >= 4 && &bytes[..4] == b"fLaC" {
        return DetectedAudioFormat::Flac;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return DetectedAudioFormat::Wav;
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return DetectedAudioFormat::M4a;
    }
    if bytes.len() >= 3 && &bytes[..3] == b"ID3" {
        return DetectedAudioFormat::Mp3;
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return DetectedAudioFormat::Mp3;
    }
    match ext_hint
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "ncm" => DetectedAudioFormat::Ncm,
        "flac" => DetectedAudioFormat::Flac,
        "mp3" => DetectedAudioFormat::Mp3,
        "m4a" | "mp4" | "aac" | "alac" => DetectedAudioFormat::M4a,
        "wav" => DetectedAudioFormat::Wav,
        _ => DetectedAudioFormat::Unknown,
    }
}

#[derive(Clone, Debug)]
pub struct DecryptedNcm {
    pub audio_bytes: Vec<u8>,
    pub format: DetectedAudioFormat,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub cover_bytes: Option<Vec<u8>>,
}

fn read_u32_le(data: &[u8], pos: &mut usize) -> Result<u32, String> {
    if *pos + 4 > data.len() {
        return Err("NCM 文件头意外截断".to_string());
    }
    let val = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;
    Ok(val)
}

/// Decrypts a NetEase Cloud Music proprietary `.ncm` payload into raw `.flac` or `.mp3` bytes
/// plus any embedded metadata and cover art.
pub fn decrypt_ncm_bytes(data: &[u8]) -> Result<DecryptedNcm, String> {
    if !is_ncm_bytes(data) {
        return Err("不是有效的网易云 NCM 专有音频格式".to_string());
    }
    let mut pos = 10usize; // 8-byte CTENFDAM magic + 2-byte gap

    let key_len = read_u32_le(data, &mut pos)? as usize;
    if key_len == 0 || pos + key_len > data.len() {
        return Err("NCM 密钥块长度异常".to_string());
    }
    let key_enc: Vec<u8> = data[pos..pos + key_len].iter().map(|b| b ^ 0x64).collect();
    pos += key_len;
    let key_dec = aes128_ecb_decrypt_pkcs7(&key_enc, &NCM_CORE_KEY)?;
    let rc4_key = key_dec
        .strip_prefix(b"neteasecloudmusic")
        .ok_or_else(|| "NCM 解密密钥前缀校验失败".to_string())?;
    if rc4_key.is_empty() {
        return Err("NCM RC4 密钥为空".to_string());
    }

    let mut key_box: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut c: u8 = 0;
    let mut key_off = 0usize;
    for i in 0..256 {
        let swap = key_box[i];
        c = swap.wrapping_add(c).wrapping_add(rc4_key[key_off]);
        key_off += 1;
        if key_off >= rc4_key.len() {
            key_off = 0;
        }
        key_box[i] = key_box[c as usize];
        key_box[c as usize] = swap;
    }

    let meta_len = read_u32_le(data, &mut pos)? as usize;
    if pos + meta_len > data.len() {
        return Err("NCM 元数据块截断".to_string());
    }
    let mut meta_fmt = String::new();
    let mut title = None;
    let mut artist = None;
    let mut album = None;
    if meta_len > 0 {
        let meta_xor: Vec<u8> = data[pos..pos + meta_len].iter().map(|b| b ^ 0x63).collect();
        pos += meta_len;
        if let Ok(meta_str) = std::str::from_utf8(&meta_xor) {
            if let Some(b64_part) = meta_str.strip_prefix("163 key(Don't modify):") {
                if let Ok(enc_meta) = general_purpose::STANDARD.decode(b64_part.trim()) {
                    if let Ok(dec_meta) = aes128_ecb_decrypt_pkcs7(&enc_meta, &NCM_META_KEY) {
                        if let Some(json_bytes) = dec_meta.strip_prefix(b"music:") {
                            if let Ok(v) = serde_json::from_slice::<Value>(json_bytes) {
                                meta_fmt = v
                                    .get("format")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_ascii_lowercase();
                                title = v
                                    .get("musicName")
                                    .and_then(Value::as_str)
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty());
                                album = v
                                    .get("album")
                                    .and_then(Value::as_str)
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty());
                                if let Some(arr) = v.get("artist").and_then(Value::as_array) {
                                    let names: Vec<String> = arr
                                        .iter()
                                        .filter_map(|item| {
                                            item.as_array()
                                                .and_then(|a| a.first())
                                                .and_then(Value::as_str)
                                                .or_else(|| item.as_str())
                                                .map(|s| s.trim().to_string())
                                                .filter(|s| !s.is_empty())
                                        })
                                        .collect();
                                    if !names.is_empty() {
                                        artist = Some(names.join(" / "));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if pos + 9 > data.len() {
        return Err("NCM 图像头截断".to_string());
    }
    pos += 9;

    let img_len = read_u32_le(data, &mut pos)? as usize;
    if pos + img_len > data.len() {
        return Err("NCM 封面数据截断".to_string());
    }
    let cover_bytes = if img_len > 0 {
        let img = data[pos..pos + img_len].to_vec();
        pos += img_len;
        Some(img)
    } else {
        None
    };

    if pos >= data.len() {
        return Err("NCM 文件不包含音频数据".to_string());
    }
    let mut audio_bytes = data[pos..].to_vec();
    for (idx, b) in audio_bytes.iter_mut().enumerate() {
        let j = ((idx + 1) & 0xff) as usize;
        let sj = key_box[j];
        let s2 = key_box[(sj.wrapping_add(j as u8)) as usize];
        let k = key_box[(sj.wrapping_add(s2)) as usize];
        *b ^= k;
    }

    let format = detect_audio_format(&audio_bytes, &meta_fmt);
    Ok(DecryptedNcm {
        audio_bytes,
        format,
        title,
        artist,
        album,
        cover_bytes,
    })
}

/// Helper to build a valid NCM payload (used by unit tests to verify NCM -> FLAC / MP3 decryption).
pub fn build_ncm_payload_for_test(
    raw_audio: &[u8],
    format: &str,
    title: &str,
    artist: &str,
    album: &str,
    cover_bytes: Option<&[u8]>,
) -> Vec<u8> {
    let rc4_key = b"amlight_test_rc4_key_123456";
    let mut key_plain = Vec::new();
    key_plain.extend_from_slice(b"neteasecloudmusic");
    key_plain.extend_from_slice(rc4_key);
    let key_enc: Vec<u8> = aes128_ecb_encrypt_pkcs7(&key_plain, &NCM_CORE_KEY)
        .into_iter()
        .map(|b| b ^ 0x64)
        .collect();

    let meta_json = serde_json::json!({
        "musicName": title,
        "artist": [[artist, 1]],
        "album": album,
        "format": format,
    })
    .to_string();
    let mut meta_plain = b"music:".to_vec();
    meta_plain.extend_from_slice(meta_json.as_bytes());
    let meta_aes = aes128_ecb_encrypt_pkcs7(&meta_plain, &NCM_META_KEY);
    let meta_b64 = format!(
        "163 key(Don't modify):{}",
        general_purpose::STANDARD.encode(meta_aes)
    );
    let meta_xor: Vec<u8> = meta_b64.bytes().map(|b| b ^ 0x63).collect();

    let mut key_box: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut c: u8 = 0;
    let mut key_off = 0usize;
    for i in 0..256 {
        let swap = key_box[i];
        c = swap.wrapping_add(c).wrapping_add(rc4_key[key_off]);
        key_off += 1;
        if key_off >= rc4_key.len() {
            key_off = 0;
        }
        key_box[i] = key_box[c as usize];
        key_box[c as usize] = swap;
    }
    let mut enc_audio = raw_audio.to_vec();
    for (idx, b) in enc_audio.iter_mut().enumerate() {
        let j = ((idx + 1) & 0xff) as usize;
        let sj = key_box[j];
        let s2 = key_box[(sj.wrapping_add(j as u8)) as usize];
        let k = key_box[(sj.wrapping_add(s2)) as usize];
        *b ^= k;
    }

    let mut out = Vec::new();
    out.extend_from_slice(NCM_MAGIC);
    out.extend_from_slice(&[0u8, 0u8]);
    out.extend_from_slice(&(key_enc.len() as u32).to_le_bytes());
    out.extend_from_slice(&key_enc);
    out.extend_from_slice(&(meta_xor.len() as u32).to_le_bytes());
    out.extend_from_slice(&meta_xor);
    out.extend_from_slice(&[0u8; 9]);
    let img = cover_bytes.unwrap_or(&[]);
    out.extend_from_slice(&(img.len() as u32).to_le_bytes());
    out.extend_from_slice(img);
    out.extend_from_slice(&enc_audio);
    out
}

// ============================================================================
// 2. FLAC StreamInfo Inspector & Lossless FLAC -> ALAC (.m4a) Converter
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacStreamInfo {
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
}

pub fn parse_flac_streaminfo(bytes: &[u8]) -> Option<FlacStreamInfo> {
    if bytes.len() < 42 || &bytes[..4] != b"fLaC" {
        return None;
    }
    let block_type = bytes[4] & 0x7F;
    if block_type != 0 {
        return None;
    }
    let block_len = ((bytes[5] as usize) << 16) | ((bytes[6] as usize) << 8) | (bytes[7] as usize);
    if block_len < 34 || 8 + block_len > bytes.len() {
        return None;
    }
    let b18 = bytes[18] as u32;
    let b19 = bytes[19] as u32;
    let b20 = bytes[20] as u32;
    let b21 = bytes[21] as u32;
    let sample_rate = (b18 << 12) | (b19 << 4) | (b20 >> 4);
    let channels = ((b20 >> 1) & 0x07) + 1;
    let bits_per_sample = (((b20 & 0x01) << 4) | ((b21 >> 4) & 0x0F)) + 1;
    if sample_rate == 0 || channels == 0 || bits_per_sample == 0 {
        return None;
    }
    Some(FlacStreamInfo {
        sample_rate,
        channels,
        bits_per_sample,
    })
}

/// Maximum number of leading bytes needed to parse the FLAC `fLaC` marker + `STREAMINFO` block
/// (4 + 4 + 34 = 42 bytes, rounded up).
pub const FLAC_STREAMINFO_HEAD_BYTES: usize = 64;

/// Reads at most [`FLAC_STREAMINFO_HEAD_BYTES`] leading bytes from `reader` (looping over short
/// reads until the buffer is full or EOF), returning the buffer and the number of valid bytes.
pub fn read_flac_head<R: std::io::Read>(
    reader: &mut R,
) -> std::io::Result<([u8; FLAC_STREAMINFO_HEAD_BYTES], usize)> {
    let mut head = [0u8; FLAC_STREAMINFO_HEAD_BYTES];
    let mut n = 0usize;
    while n < head.len() {
        match reader.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((head, n))
}

/// Parses FLAC `STREAMINFO` from a file by reading only its first 64 bytes (never the whole file).
pub fn read_flac_streaminfo_from_path(path: &Path) -> std::io::Result<Option<FlacStreamInfo>> {
    let mut file = fs::File::open(path)?;
    let (head, n) = read_flac_head(&mut file)?;
    Ok(parse_flac_streaminfo(&head[..n]))
}

#[derive(Clone, Debug, Default)]
pub struct FlacMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub cover_bytes: Option<Vec<u8>>,
}

/// Parses Vorbis Comments (`VORBIS_COMMENT`, block type 4) and embedded artwork
/// (`PICTURE`, block type 6, preferring front cover type 3) directly from a `.flac` byte stream
/// so local FLAC -> ALAC conversions preserve 100% of original tags and album cover art.
pub fn parse_flac_metadata(bytes: &[u8]) -> FlacMetadata {
    let mut out = FlacMetadata::default();
    if bytes.len() < 8 || &bytes[..4] != b"fLaC" {
        return out;
    }
    let mut pos = 4usize;
    let mut album_artist: Option<String> = None;
    let mut has_front_cover = false;

    while pos + 4 <= bytes.len() {
        let hdr = bytes[pos];
        let is_last = (hdr & 0x80) != 0;
        let block_type = hdr & 0x7F;
        let block_len = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | (bytes[pos + 3] as usize);
        pos += 4;
        if pos + block_len > bytes.len() {
            break;
        }
        let body = &bytes[pos..pos + block_len];
        pos += block_len;

        if block_type == 4 && body.len() >= 8 {
            let mut p = 0usize;
            let vendor_len = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
            p += 4;
            if p + vendor_len + 4 <= body.len() {
                p += vendor_len;
                let count =
                    u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                p += 4;
                for _ in 0..count.min(256) {
                    if p + 4 > body.len() {
                        break;
                    }
                    let clen =
                        u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]])
                            as usize;
                    p += 4;
                    if p + clen > body.len() {
                        break;
                    }
                    if let Ok(entry) = std::str::from_utf8(&body[p..p + clen]) {
                        if let Some((k, v)) = entry.split_once('=') {
                            let val = v.trim();
                            if !val.is_empty() {
                                match k.trim().to_ascii_uppercase().as_str() {
                                    "TITLE" if out.title.is_none() => {
                                        out.title = Some(val.to_string());
                                    }
                                    "ARTIST" => match out.artist {
                                        Some(ref mut existing) => {
                                            if !existing.contains(val) {
                                                existing.push_str(" / ");
                                                existing.push_str(val);
                                            }
                                        }
                                        None => out.artist = Some(val.to_string()),
                                    },
                                    "ALBUMARTIST" | "ALBUM ARTIST" if album_artist.is_none() => {
                                        album_artist = Some(val.to_string());
                                    }
                                    "ALBUM" if out.album.is_none() => {
                                        out.album = Some(val.to_string());
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    p += clen;
                }
            }
        } else if block_type == 6 && body.len() >= 32 {
            let pic_type = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
            let mime_len = u32::from_be_bytes([body[4], body[5], body[6], body[7]]) as usize;
            let mut p = 8usize + mime_len;
            if p + 4 <= body.len() {
                let desc_len =
                    u32::from_be_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                p += 4 + desc_len + 16;
                if p + 4 <= body.len() {
                    let img_len =
                        u32::from_be_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]])
                            as usize;
                    p += 4;
                    if img_len >= 16 && img_len <= 12 * 1024 * 1024 && p + img_len <= body.len() {
                        let is_front = pic_type == 3;
                        if out.cover_bytes.is_none() || (is_front && !has_front_cover) {
                            out.cover_bytes = Some(body[p..p + img_len].to_vec());
                            has_front_cover = is_front;
                        }
                    }
                }
            }
        }

        if is_last {
            break;
        }
    }

    if out.artist.is_none() {
        out.artist = album_artist;
    }
    out
}

/// Converts a `.flac` audio file losslessly to an Apple Lossless `.m4a` (ALAC) file.
/// Uses Windows built-in Media Foundation (`MSFlacDecoder.dll` + `MSAlacEncoder.dll` + `MFSinkWriter`)
/// first with zero external binary requirement, and falls back to `ffmpeg.exe` if present.
pub fn convert_flac_to_alac_file(flac_path: &Path, alac_m4a_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        match convert_flac_to_alac_mf(flac_path, alac_m4a_path) {
            Ok(()) => return Ok(()),
            Err(mf_err) => {
                if let Ok(()) = convert_flac_to_alac_ffmpeg(flac_path, alac_m4a_path) {
                    return Ok(());
                }
                return Err(mf_err);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        convert_flac_to_alac_ffmpeg(flac_path, alac_m4a_path)
    }
}

#[cfg(target_os = "windows")]
fn convert_flac_to_alac_mf(flac_path: &Path, alac_m4a_path: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, MFAudioFormat_ALAC, MFAudioFormat_PCM, MFCreateAttributes,
        MFCreateMediaType, MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL,
        MFMediaType_Audio, MFShutdown, MFStartup, MFTranscodeContainerType_MPEG4,
        MFSTARTUP_NOSOCKET, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
        MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
        MF_MT_AUDIO_VALID_BITS_PER_SAMPLE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SINK_WRITER_DISABLE_THROTTLING, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_TRANSCODE_CONTAINERTYPE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let flac_info = read_flac_streaminfo_from_path(flac_path)
        .map_err(|e| format!("读取 FLAC 文件失败: {e}"))?;

    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _com = ComGuard(com_ok);

        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
            .map_err(|e| format!("MediaFoundation 初始化失败: {e}"))?;
        struct MfGuard;
        impl Drop for MfGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
        let _mf = MfGuard;

        let h_in = HSTRING::from(flac_path.as_os_str());
        let reader = MFCreateSourceReaderFromURL(&h_in, None)
            .map_err(|e| format!("MediaFoundation 无法打开 FLAC 文件: {e}"))?;

        let target_bits = flac_info
            .map(|i| if i.bits_per_sample > 16 { 24u32 } else { 16u32 })
            .unwrap_or(16u32);

        let req_pcm = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
        req_pcm
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("SetGUID major: {e}"))?;
        req_pcm
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(|e| format!("SetGUID PCM: {e}"))?;
        let _ = req_pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, target_bits);
        if let Some(info) = flac_info {
            let _ = req_pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, info.sample_rate);
            let _ = req_pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, info.channels);
        }

        if reader
            .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &req_pcm)
            .is_err()
        {
            let fallback_pcm =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType fallback: {e}"))?;
            let _ = fallback_pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
            let _ = fallback_pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
            let _ = fallback_pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
            reader
                .SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    None,
                    &fallback_pcm,
                )
                .map_err(|e| format!("FLAC 解码为 PCM 失败: {e}"))?;
        }

        let pcm_type = reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
            .map_err(|e| format!("读取 FLAC PCM 格式失败: {e}"))?;
        let ch = pcm_type
            .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
            .unwrap_or_else(|_| flac_info.map(|i| i.channels).unwrap_or(2))
            .max(1);
        let sr = pcm_type
            .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
            .unwrap_or_else(|_| flac_info.map(|i| i.sample_rate).unwrap_or(44100))
            .max(8000);
        let bits = pcm_type
            .GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)
            .unwrap_or(16);
        let block_align = ch * (bits / 8).max(1);
        let avg_bps = sr * block_align;
        let _ = pcm_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align);
        let _ = pcm_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bps);

        if let Some(parent) = alac_m4a_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::remove_file(alac_m4a_path);

        let mut attrs_opt: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs_opt, 2).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs_opt.ok_or_else(|| "MFCreateAttributes 返回空".to_string())?;
        attrs
            .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
            .map_err(|e| format!("设置 MPEG4 容器失败: {e}"))?;
        let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);

        let h_out = HSTRING::from(alac_m4a_path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(&h_out, None, &attrs)
            .map_err(|e| format!("创建 M4A ALAC SinkWriter 失败: {e}"))?;

        let alac_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType ALAC: {e}"))?;
        alac_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("ALAC major: {e}"))?;
        alac_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_ALAC)
            .map_err(|e| format!("ALAC subtype: {e}"))?;
        alac_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch)
            .map_err(|e| format!("ALAC channels: {e}"))?;
        alac_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sr)
            .map_err(|e| format!("ALAC sample rate: {e}"))?;
        alac_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, bits)
            .map_err(|e| format!("ALAC bits: {e}"))?;
        if bits > 16 {
            let _ = alac_type.SetUINT32(&MF_MT_AUDIO_VALID_BITS_PER_SAMPLE, bits);
        }

        let stream_idx = writer
            .AddStream(&alac_type)
            .map_err(|e| format!("添加 ALAC 输出流失败 (请确认系统支持 MSAlacEncoder): {e}"))?;
        writer
            .SetInputMediaType(stream_idx, &pcm_type, None)
            .map_err(|e| format!("绑定 PCM -> ALAC 编码输入失败: {e}"))?;
        writer
            .BeginWriting()
            .map_err(|e| format!("启动 ALAC 写入失败: {e}"))?;

        let mut samples_written = 0u64;
        loop {
            let mut flags = 0u32;
            let mut sample_opt = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample_opt),
                )
                .map_err(|e| format!("读取 FLAC 解码帧失败: {e}"))?;
            if let Some(sample) = sample_opt {
                writer
                    .WriteSample(stream_idx, &sample)
                    .map_err(|e| format!("写入 ALAC 编码帧失败: {e}"))?;
                samples_written += 1;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
        }

        writer
            .Finalize()
            .map_err(|e| format!("封装 M4A ALAC 文件失败: {e}"))?;

        if samples_written == 0 {
            return Err("FLAC 源未输出任何音频采样帧".to_string());
        }
    }

    let out_meta =
        fs::metadata(alac_m4a_path).map_err(|e| format!("校验 ALAC 输出文件失败: {e}"))?;
    if out_meta.len() < 128 {
        return Err("生成的 ALAC 文件过小，转码可能不完整".to_string());
    }
    Ok(())
}

fn locate_ffmpeg_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("ffmpeg.exe");
            if bundled.is_file() {
                return Some(bundled);
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for part in std::env::split_paths(&path_env) {
            let cand = part.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

const FFMPEG_CONVERT_TIMEOUT: Duration = Duration::from_secs(120);

fn wait_child_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
    label: &str,
) -> Result<std::process::ExitStatus, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{label}超时（超过 {} 秒），已自动终止子进程",
                        timeout.as_secs().max(1)
                    ));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(50)));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 {label} 状态失败: {e}"));
            }
        }
    }
}

fn convert_flac_to_alac_ffmpeg(flac_path: &Path, alac_m4a_path: &Path) -> Result<(), String> {
    let ffmpeg = locate_ffmpeg_binary()
        .ok_or_else(|| "未检测到 ffmpeg，且系统 MediaFoundation ALAC 转码失败".to_string())?;
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-y", "-v", "error", "-i"])
        .arg(flac_path)
        .args(["-vn", "-c:a", "alac"])
        .arg(alac_m4a_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("调用 ffmpeg 失败: {e}"))?;
    let status = wait_child_with_timeout(&mut child, FFMPEG_CONVERT_TIMEOUT, "ffmpeg 转码 ALAC")?;
    if !status.success() {
        return Err(format!("ffmpeg 转码 ALAC 返回错误码: {status}"));
    }
    Ok(())
}

// ============================================================================
// 3. Pure-Rust M4A (iTunes MP4 `ilst`) & MP3 (ID3v2.3) Metadata + Cover Tagger
// ============================================================================

#[derive(Clone, Debug, Default)]
pub struct AudioTagMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_bytes: Option<Vec<u8>>,
}

fn mp4_box(fourcc: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = 8u32.saturating_add(payload.len() as u32);
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(payload);
    out
}

fn mp4_ilst_text_item(fourcc: [u8; 4], text: &str) -> Vec<u8> {
    let mut data_payload = Vec::with_capacity(8 + text.len());
    data_payload.extend_from_slice(&1u32.to_be_bytes());
    data_payload.extend_from_slice(&0u32.to_be_bytes());
    data_payload.extend_from_slice(text.as_bytes());
    let data_box = mp4_box(*b"data", &data_payload);
    mp4_box(fourcc, &data_box)
}

fn mp4_ilst_cover_item(img: &[u8]) -> Option<Vec<u8>> {
    if img.len() < 16 {
        return None;
    }
    let data_type = if img.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        14u32 // PNG
    } else if img.starts_with(&[0xFF, 0xD8, 0xFF]) {
        13u32 // JPEG
    } else {
        return None;
    };
    let mut data_payload = Vec::with_capacity(8 + img.len());
    data_payload.extend_from_slice(&data_type.to_be_bytes());
    data_payload.extend_from_slice(&0u32.to_be_bytes());
    data_payload.extend_from_slice(img);
    let data_box = mp4_box(*b"data", &data_payload);
    Some(mp4_box(*b"covr", &data_box))
}

fn build_mp4_udta_box(meta: &AudioTagMetadata) -> Vec<u8> {
    let mut ilst_body = Vec::new();
    if !meta.title.trim().is_empty() {
        ilst_body.extend_from_slice(&mp4_ilst_text_item([0xA9, b'n', b'a', b'm'], meta.title.trim()));
    }
    if !meta.artist.trim().is_empty() {
        ilst_body.extend_from_slice(&mp4_ilst_text_item(
            [0xA9, b'A', b'R', b'T'],
            meta.artist.trim(),
        ));
        ilst_body.extend_from_slice(&mp4_ilst_text_item(*b"aART", meta.artist.trim()));
    }
    if !meta.album.trim().is_empty() {
        ilst_body.extend_from_slice(&mp4_ilst_text_item([0xA9, b'a', b'l', b'b'], meta.album.trim()));
    }
    ilst_body.extend_from_slice(&mp4_ilst_text_item([0xA9, b't', b'o', b'o'], "AM Light"));
    if let Some(ref img) = meta.cover_bytes {
        if let Some(covr) = mp4_ilst_cover_item(img) {
            ilst_body.extend_from_slice(&covr);
        }
    }
    let ilst_box = mp4_box(*b"ilst", &ilst_body);

    let mut hdlr_payload = Vec::with_capacity(25);
    hdlr_payload.extend_from_slice(&[0u8; 8]);
    hdlr_payload.extend_from_slice(b"mdir");
    hdlr_payload.extend_from_slice(b"appl");
    hdlr_payload.extend_from_slice(&[0u8; 9]);
    let hdlr_box = mp4_box(*b"hdlr", &hdlr_payload);

    let mut meta_payload = Vec::with_capacity(4 + hdlr_box.len() + ilst_box.len());
    meta_payload.extend_from_slice(&[0u8; 4]);
    meta_payload.extend_from_slice(&hdlr_box);
    meta_payload.extend_from_slice(&ilst_box);
    let meta_box = mp4_box(*b"meta", &meta_payload);
    mp4_box(*b"udta", &meta_box)
}

fn parse_mp4_boxes(buf: &[u8]) -> Option<Vec<(usize, usize, [u8; 4], usize)>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 8 <= buf.len() {
        let size32 =
            u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
        let fourcc = [buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]];
        let (box_size, hdr_len) = if size32 == 1 {
            if off + 16 > buf.len() {
                return None;
            }
            let sz64 = u64::from_be_bytes([
                buf[off + 8],
                buf[off + 9],
                buf[off + 10],
                buf[off + 11],
                buf[off + 12],
                buf[off + 13],
                buf[off + 14],
                buf[off + 15],
            ]) as usize;
            (sz64, 16usize)
        } else if size32 == 0 {
            (buf.len() - off, 8usize)
        } else {
            (size32, 8usize)
        };
        if box_size < hdr_len || off + box_size > buf.len() {
            return None;
        }
        out.push((off, box_size, fourcc, hdr_len));
        off += box_size;
    }
    Some(out)
}

fn adjust_stco_co64_recursive(container_payload: &mut [u8], delta: i64) {
    let mut off = 0usize;
    while off + 8 <= container_payload.len() {
        let size32 = u32::from_be_bytes([
            container_payload[off],
            container_payload[off + 1],
            container_payload[off + 2],
            container_payload[off + 3],
        ]) as usize;
        let fourcc = [
            container_payload[off + 4],
            container_payload[off + 5],
            container_payload[off + 6],
            container_payload[off + 7],
        ];
        let (box_size, hdr_len) = if size32 == 1 {
            if off + 16 > container_payload.len() {
                break;
            }
            let sz64 = u64::from_be_bytes([
                container_payload[off + 8],
                container_payload[off + 9],
                container_payload[off + 10],
                container_payload[off + 11],
                container_payload[off + 12],
                container_payload[off + 13],
                container_payload[off + 14],
                container_payload[off + 15],
            ]) as usize;
            (sz64, 16usize)
        } else if size32 == 0 {
            (container_payload.len() - off, 8usize)
        } else {
            (size32, 8usize)
        };
        if box_size < hdr_len || off + box_size > container_payload.len() {
            break;
        }
        let body = &mut container_payload[off + hdr_len..off + box_size];
        match &fourcc {
            b"trak" | b"mdia" | b"minf" | b"stbl" => {
                adjust_stco_co64_recursive(body, delta);
            }
            b"stco" if body.len() >= 8 => {
                let count = u32::from_be_bytes([body[4], body[5], body[6], body[7]]) as usize;
                for i in 0..count {
                    let p = 8 + i * 4;
                    if p + 4 > body.len() {
                        break;
                    }
                    let old =
                        u32::from_be_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as i64;
                    let new_v = (old + delta).max(0) as u32;
                    body[p..p + 4].copy_from_slice(&new_v.to_be_bytes());
                }
            }
            b"co64" if body.len() >= 8 => {
                let count = u32::from_be_bytes([body[4], body[5], body[6], body[7]]) as usize;
                for i in 0..count {
                    let p = 8 + i * 8;
                    if p + 8 > body.len() {
                        break;
                    }
                    let old = u64::from_be_bytes([
                        body[p],
                        body[p + 1],
                        body[p + 2],
                        body[p + 3],
                        body[p + 4],
                        body[p + 5],
                        body[p + 6],
                        body[p + 7],
                    ]) as i128;
                    let new_v = (old + delta as i128).max(0) as u64;
                    body[p..p + 8].copy_from_slice(&new_v.to_be_bytes());
                }
            }
            _ => {}
        }
        off += box_size;
    }
}

/// Injects iTunes metadata (`©nam`, `©ART`, `©alb`, `aART`, `covr`) into an `.m4a` file,
/// preserving full MP4 validity and automatically shifting `stco`/`co64` offsets when `moov` precedes `mdat`.
pub fn embed_m4a_tags(m4a_path: &Path, meta: &AudioTagMetadata) -> Result<(), String> {
    let raw = fs::read(m4a_path).map_err(|e| format!("读取 M4A 失败: {e}"))?;
    let boxes = parse_mp4_boxes(&raw).ok_or_else(|| "无法解析 M4A MP4 容器盒结构".to_string())?;
    let Some(moov_idx) = boxes.iter().position(|b| &b.2 == b"moov") else {
        return Err("M4A 缺少 moov 原子".to_string());
    };
    let mdat_idx = boxes.iter().position(|b| &b.2 == b"mdat");

    let (moov_off, moov_size, _, moov_hdr) = boxes[moov_idx];
    let moov_body = &raw[moov_off + moov_hdr..moov_off + moov_size];
    let moov_children =
        parse_mp4_boxes(moov_body).ok_or_else(|| "无法解析 moov 子原子".to_string())?;

    let mut new_moov_body = Vec::with_capacity(moov_body.len() + 2048);
    for (c_off, c_size, c_fourcc, _) in moov_children {
        if &c_fourcc == b"udta" {
            continue;
        }
        new_moov_body.extend_from_slice(&moov_body[c_off..c_off + c_size]);
    }
    let udta_box = build_mp4_udta_box(meta);
    new_moov_body.extend_from_slice(&udta_box);

    let new_moov_total = 8usize + new_moov_body.len();
    let delta = (new_moov_total as i64) - (moov_size as i64);
    if mdat_idx.is_some_and(|mi| moov_idx < mi) && delta != 0 {
        adjust_stco_co64_recursive(&mut new_moov_body, delta);
    }

    let new_moov_box = mp4_box(*b"moov", &new_moov_body);
    let mut out = Vec::with_capacity(raw.len() + udta_box.len() + 16);
    for (idx, &(off, size, _, _)) in boxes.iter().enumerate() {
        if idx == moov_idx {
            out.extend_from_slice(&new_moov_box);
        } else {
            out.extend_from_slice(&raw[off..off + size]);
        }
    }

    fs::write(m4a_path, &out).map_err(|e| format!("写入 M4A 元数据失败: {e}"))
}

fn id3v2_text_frame_utf16(frame_id: &[u8; 4], text: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(3 + text.len() * 2);
    payload.push(0x01); // UTF-16 with BOM
    payload.extend_from_slice(&[0xFF, 0xFE]); // UTF-16LE BOM
    for unit in text.encode_utf16() {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    let mut frame = Vec::with_capacity(10 + payload.len());
    frame.extend_from_slice(frame_id);
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0u8, 0u8]);
    frame.extend_from_slice(&payload);
    frame
}

fn id3v2_apic_frame(img: &[u8]) -> Option<Vec<u8>> {
    if img.len() < 16 {
        return None;
    }
    let mime: &[u8] = if img.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        b"image/png\0"
    } else if img.starts_with(&[0xFF, 0xD8, 0xFF]) {
        b"image/jpeg\0"
    } else {
        return None;
    };
    let mut payload = Vec::with_capacity(1 + mime.len() + 2 + img.len());
    payload.push(0x00);
    payload.extend_from_slice(mime);
    payload.push(0x03); // Front cover
    payload.push(0x00);
    payload.extend_from_slice(img);

    let mut frame = Vec::with_capacity(10 + payload.len());
    frame.extend_from_slice(b"APIC");
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0u8, 0u8]);
    frame.extend_from_slice(&payload);
    Some(frame)
}

fn encode_syncsafe_u32(val: u32) -> [u8; 4] {
    [
        ((val >> 21) & 0x7F) as u8,
        ((val >> 14) & 0x7F) as u8,
        ((val >> 7) & 0x7F) as u8,
        (val & 0x7F) as u8,
    ]
}

/// Prepends clean ID3v2.3 metadata + embedded cover art to an `.mp3` file,
/// replacing any stale ID3v2 header (including ID3v2.4 optional 10-byte footer when `raw[5] & 0x10 != 0`).
pub fn embed_mp3_tags(mp3_path: &Path, meta: &AudioTagMetadata) -> Result<(), String> {
    let raw = fs::read(mp3_path).map_err(|e| format!("读取 MP3 失败: {e}"))?;
    let mut audio_start = 0usize;
    if raw.len() >= 10 && &raw[..3] == b"ID3" {
        let ver_major = raw[3];
        let flags = raw[5];
        let sz = (((raw[6] & 0x7F) as usize) << 21)
            | (((raw[7] & 0x7F) as usize) << 14)
            | (((raw[8] & 0x7F) as usize) << 7)
            | ((raw[9] & 0x7F) as usize);
        let footer_len = if ver_major == 4 && (flags & 0x10) != 0 {
            10usize
        } else {
            0usize
        };
        let total_tag = 10usize.saturating_add(sz).saturating_add(footer_len);
        if total_tag <= raw.len() {
            audio_start = total_tag;
        }
    }

    let mut frames = Vec::new();
    if !meta.title.trim().is_empty() {
        frames.extend_from_slice(&id3v2_text_frame_utf16(b"TIT2", meta.title.trim()));
    }
    if !meta.artist.trim().is_empty() {
        frames.extend_from_slice(&id3v2_text_frame_utf16(b"TPE1", meta.artist.trim()));
        frames.extend_from_slice(&id3v2_text_frame_utf16(b"TPE2", meta.artist.trim()));
    }
    if !meta.album.trim().is_empty() {
        frames.extend_from_slice(&id3v2_text_frame_utf16(b"TALB", meta.album.trim()));
    }
    if let Some(ref img) = meta.cover_bytes {
        if let Some(apic) = id3v2_apic_frame(img) {
            frames.extend_from_slice(&apic);
        }
    }

    let mut out = Vec::with_capacity(10 + frames.len() + (raw.len() - audio_start));
    out.extend_from_slice(b"ID3");
    out.extend_from_slice(&[3u8, 0u8, 0u8]); // ID3v2.3.0, flags=0
    out.extend_from_slice(&encode_syncsafe_u32(frames.len() as u32));
    out.extend_from_slice(&frames);
    out.extend_from_slice(&raw[audio_start..]);
    fs::write(mp3_path, &out).map_err(|e| format!("写入 MP3 ID3 标签失败: {e}"))
}

// ============================================================================
// 4. Apple Music Auto-Add Directory, AM-Light Private Staging & Safe Handoff
// ============================================================================

/// Resolves Apple Music's watched `"Automatically Add to Apple Music"` (or `"Automatically Add to Music"`
/// / localized equivalent) directory from `library_location_url` (never double-appending `Media\Media`).
pub fn resolve_am_auto_add_dir(library_hint: Option<&str>) -> PathBuf {
    let media_music_dir = resolve_media_music_dir(library_hint);
    let media_root = media_music_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| media_music_dir.clone());

    for cand_name in [
        "Automatically Add to Apple Music",
        "Automatically Add to Music",
        "自动添加到 Apple Music",
        "自动添加到音乐",
        "自動加入到 Apple Music",
        "自動加入到音樂",
        "Apple Music に自動的に追加",
        "ミュージックに自動的に追加",
    ] {
        let p = media_root.join(cand_name);
        if p.exists() {
            return p;
        }
    }
    media_root.join("Automatically Add to Apple Music")
}

pub fn sanitize_windows_filename(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    for ch in raw.chars() {
        if out.chars().count() >= max_chars {
            break;
        }
        let bad = matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || ch.is_control();
        if bad {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Track".to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_staged_filename(artist: &str, title: &str, ext: &str) -> String {
    let clean_artist = sanitize_windows_filename(artist, 48);
    let clean_title = sanitize_windows_filename(title, 64);
    let base_stem = if clean_artist.is_empty() || clean_artist == "Track" {
        clean_title
    } else {
        format!("{clean_artist} - {clean_title}")
    };
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let final_ext = if clean_ext.is_empty() {
        "m4a"
    } else {
        clean_ext.as_str()
    };
    format!("{base_stem}.{final_ext}")
}

/// Atomically writes a converted audio file into AM-Light's private staging directory
/// (`%APPDATA%\AMLight\am_staging\`, or temp sandbox in tests) so it remains locally playable
/// without interference from Apple Music's hot-folder watcher.
pub fn stage_file_into_am_staging(
    src_file: &Path,
    artist: &str,
    title: &str,
    ext: &str,
) -> Result<PathBuf, String> {
    let staging_dir = am_staging_dir();
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("创建 AM-Light 暂存目录失败 ({}): {e}", staging_dir.display()))?;

    let filename = build_staged_filename(artist, title, ext);
    let primary_dest = staging_dir.join(&filename);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dest = staging_dir.join(format!(".amlight_stage_{seq}.tmp"));

    fs::copy(src_file, &tmp_dest)
        .map_err(|e| format!("写入 AM-Light 暂存音频失败: {e}"))?;

    if primary_dest.exists() {
        if fs::remove_file(&primary_dest).is_ok() && fs::rename(&tmp_dest, &primary_dest).is_ok() {
            return Ok(primary_dest);
        }
        let stem = Path::new(&filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Track");
        let fext = Path::new(&filename)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("m4a");
        let mut dest = primary_dest.clone();
        let mut suffix = 2u32;
        while dest.exists() && suffix < 100 {
            dest = staging_dir.join(format!("{stem} ({suffix}).{fext}"));
            suffix += 1;
        }
        if let Err(e) = fs::rename(&tmp_dest, &dest) {
            let _ = fs::remove_file(&tmp_dest);
            return Err(format!("保存 AM-Light 暂存音频失败: {e}"));
        }
        return Ok(dest);
    }

    if let Err(e) = fs::rename(&tmp_dest, &primary_dest) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(format!("保存 AM-Light 暂存音频失败: {e}"));
    }
    Ok(primary_dest)
}

/// Atomically delivers a dedicated audio copy into Apple Music's watched
/// `Automatically Add to Apple Music` folder WITHOUT ever writing `.tmp` files inside
/// the watched folder (preventing Apple Music from swallowing incomplete `.tmp` files into `Not Added`!).
pub fn stage_file_into_am_auto_add(
    src_file: &Path,
    artist: &str,
    title: &str,
    ext: &str,
    library_hint: Option<&str>,
) -> Result<PathBuf, String> {
    let auto_add_dir = resolve_am_auto_add_dir(library_hint);
    fs::create_dir_all(&auto_add_dir).map_err(|e| {
        format!(
            "创建 Apple Music 自动导入目录失败 ({}): {e}",
            auto_add_dir.display()
        )
    })?;

    let filename = build_staged_filename(artist, title, ext);
    let primary_dest = auto_add_dir.join(&filename);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);

    // Stage temp file OUTSIDE `Automatically Add to Apple Music`:
    // prefer sibling `.amlight_handoff_tmp` (same filesystem -> atomic rename across volumes!)
    // and fall back to `am_staging_dir()` if sibling dir cannot be created.
    let off_watcher_dir = auto_add_dir
        .parent()
        .map(|p| p.join(".amlight_handoff_tmp"))
        .filter(|d| fs::create_dir_all(d).is_ok())
        .unwrap_or_else(|| {
            let d = am_staging_dir();
            let _ = fs::create_dir_all(&d);
            d
        });

    let tmp_dest = off_watcher_dir.join(format!("handoff_{seq}.tmp"));
    fs::copy(src_file, &tmp_dest)
        .map_err(|e| format!("复制转码音频到导入暂存区失败: {e}"))?;

    let move_into_place = |src_tmp: &Path, dest: &Path| -> Result<(), std::io::Error> {
        match fs::rename(src_tmp, dest) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Cross-volume fallback (when off_watcher_dir fell back to am_staging on another drive)
                fs::copy(src_tmp, dest)?;
                let _ = fs::remove_file(src_tmp);
                Ok(())
            }
        }
    };

    let result = if primary_dest.exists() {
        if fs::remove_file(&primary_dest).is_ok() && move_into_place(&tmp_dest, &primary_dest).is_ok() {
            Ok(primary_dest)
        } else {
            let stem = Path::new(&filename)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Track");
            let fext = Path::new(&filename)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("m4a");
            let mut dest = primary_dest.clone();
            let mut suffix = 2u32;
            while dest.exists() && suffix < 100 {
                dest = auto_add_dir.join(format!("{stem} ({suffix}).{fext}"));
                suffix += 1;
            }
            match move_into_place(&tmp_dest, &dest) {
                Ok(()) => Ok(dest),
                Err(e) => {
                    let _ = fs::remove_file(&tmp_dest);
                    Err(format!("提交音频文件至 Apple Music 自动导入目录失败: {e}"))
                }
            }
        }
    } else {
        match move_into_place(&tmp_dest, &primary_dest) {
            Ok(()) => Ok(primary_dest),
            Err(e) => {
                let _ = fs::remove_file(&tmp_dest);
                Err(format!("提交音频文件至 Apple Music 自动导入目录失败: {e}"))
            }
        }
    };

    // Remove temporary sibling folder if empty so Apple Music's Media folder stays spotless
    if off_watcher_dir
        .file_name()
        .and_then(|n| n.to_str())
        == Some(".amlight_handoff_tmp")
    {
        let _ = fs::remove_dir(&off_watcher_dir);
    }

    result
}

#[derive(Clone, Debug)]
pub struct AutoAddCopyOutcome {
    pub entry_id: String,
    pub auto_add_path: PathBuf,
    pub auto_add_filename: String,
}

/// Copies pending entries' locally staged files (in AM-Light's `am_staging` dir) into Apple Music's
/// `Automatically Add to Apple Music` hot-folder ONLY when the user triggers Sync.
/// Keeps `entry.staged_path` intact in `am_staging` so local playback never breaks while syncing!
pub fn copy_staged_files_to_am_auto_add(
    entries: &mut [AmPendingSyncEntry],
    library_hint: Option<&str>,
) -> Result<Vec<AutoAddCopyOutcome>, String> {
    let auto_add_dir = resolve_am_auto_add_dir(library_hint);
    let auto_add_canon = fs::canonicalize(&auto_add_dir).ok();
    let mut outcomes = Vec::new();

    for entry in entries.iter_mut() {
        if matches!(
            entry.status,
            AmSyncVerifyStatus::VerifiedSynced | AmSyncVerifyStatus::LocalIngestedAwaitingCloud
        ) {
            continue;
        }
        let staged_raw = entry.staged_path.trim();
        if staged_raw.is_empty() {
            continue;
        }
        let staged = Path::new(staged_raw);
        if !staged.is_file() {
            continue;
        }

        // Legacy entries whose `staged_path` is already inside `Automatically Add`
        let already_in_auto_add_dir = auto_add_canon.as_ref().is_some_and(|ac| {
            fs::canonicalize(staged)
                .ok()
                .is_some_and(|sc| sc.starts_with(ac))
        });
        if already_in_auto_add_dir {
            let fname = staged
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if !fname.is_empty() {
                entry.auto_add_filename = fname.clone();
                outcomes.push(AutoAddCopyOutcome {
                    entry_id: entry.id.clone(),
                    auto_add_path: staged.to_path_buf(),
                    auto_add_filename: fname,
                });
            }
            continue;
        }

        // If an identical import copy is already waiting in `Automatically Add`, reuse it
        if !entry.auto_add_filename.trim().is_empty() {
            let existing_dest = auto_add_dir.join(&entry.auto_add_filename);
            if existing_dest.is_file() {
                outcomes.push(AutoAddCopyOutcome {
                    entry_id: entry.id.clone(),
                    auto_add_path: existing_dest,
                    auto_add_filename: entry.auto_add_filename.clone(),
                });
                continue;
            }
        }

        let ext = staged
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("m4a");
        let dest = stage_file_into_am_auto_add(
            staged,
            &entry.artist,
            &entry.title,
            ext,
            library_hint,
        )?;
        let fname = dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        entry.auto_add_filename = fname.clone();
        outcomes.push(AutoAddCopyOutcome {
            entry_id: entry.id.clone(),
            auto_add_path: dest,
            auto_add_filename: fname,
        });
    }

    Ok(outcomes)
}

/// Safely removes a staged audio file ONLY if it lives inside AM-Light's own `am_staging_dir()`.
/// Guarantees we NEVER delete Apple Music's in-place library files or user music files!
pub fn remove_staging_file_if_owned(staged_path: &str) -> bool {
    let trimmed = staged_path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    if !p.is_file() {
        return false;
    }
    let staging_root = am_staging_dir();
    let Ok(canon_root) = fs::canonicalize(&staging_root) else {
        return false;
    };
    let Ok(canon_file) = fs::canonicalize(p) else {
        return false;
    };
    if !canon_file.starts_with(&canon_root) || canon_file == canon_root {
        return false;
    }
    fs::remove_file(&canon_file).is_ok()
}

pub fn is_supported_local_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "flac" | "ncm" | "mp3" | "m4a" | "alac" | "wav" | "aif" | "aiff"
            )
        })
}

fn list_audio_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            if p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| {
                    matches!(
                        e.to_ascii_lowercase().as_str(),
                        "m4a" | "mp3" | "wav" | "aif" | "aiff" | "mp4"
                    )
                })
            {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

pub fn list_staged_am_auto_add_files(library_hint: Option<&str>) -> Vec<PathBuf> {
    let dir = resolve_am_auto_add_dir(library_hint);
    list_audio_files_in_dir(&dir)
}

pub fn list_am_staging_files() -> Vec<PathBuf> {
    list_audio_files_in_dir(&am_staging_dir())
}

pub fn infer_artist_title_from_filename(path: &Path) -> (String, String) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .trim();
    if let Some((left, right)) = stem.split_once(" - ") {
        let a = left.trim();
        let t = right.trim();
        if !a.is_empty() && !t.is_empty() {
            return (a.to_string(), t.to_string());
        }
    }
    (String::new(), stem.to_string())
}

#[derive(Clone, Debug)]
pub struct AmImportConfig {
    pub netease_cookie: Option<String>,
    pub netease_quality: NetEaseQuality,
    pub qq_cookie: Option<String>,
    pub qq_quality: QQQuality,
    pub library_location_hint: Option<String>,
    pub allow_other_streams: bool,
}

#[derive(Clone, Debug)]
pub struct AmImportedTrackResult {
    pub final_path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub artwork_url: Option<String>,
    pub source_platform: &'static str,
    pub source_format: String,
    pub output_format: String,
    pub converted_ncm: bool,
    pub converted_alac: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AmImportFailureKind {
    VipTrialOnly,
    NoCopyright,
    DownloadOrConvertError,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct AmImportError {
    pub kind: AmImportFailureKind,
    pub message: String,
}

fn make_work_temp_dir() -> Result<PathBuf, String> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dir = std::env::temp_dir()
        .join("AMLight_am_import")
        .join(format!("job_{ts}_{seq}"));
    fs::create_dir_all(&dir).map_err(|e| format!("创建临时转码目录失败: {e}"))?;
    Ok(dir)
}

async fn resolve_best_netease_full_stream(
    ne_song_id: &str,
    preferred: NetEaseQuality,
    cookie: Option<&str>,
) -> Result<ResolvedAudioStream, (AmImportFailureKind, String)> {
    let order = match preferred {
        NetEaseQuality::HiRes => [
            NetEaseQuality::HiRes,
            NetEaseQuality::Lossless,
            NetEaseQuality::ExHigh,
            NetEaseQuality::Standard,
        ],
        NetEaseQuality::Lossless => [
            NetEaseQuality::Lossless,
            NetEaseQuality::ExHigh,
            NetEaseQuality::Standard,
            NetEaseQuality::HiRes,
        ],
        NetEaseQuality::ExHigh => [
            NetEaseQuality::Lossless,
            NetEaseQuality::ExHigh,
            NetEaseQuality::Standard,
            NetEaseQuality::HiRes,
        ],
        NetEaseQuality::Standard => [
            NetEaseQuality::Lossless,
            NetEaseQuality::ExHigh,
            NetEaseQuality::Standard,
            NetEaseQuality::HiRes,
        ],
    };

    let mut saw_trial = false;
    let mut last_err = String::new();
    let mut tried = Vec::new();
    for q in order {
        if tried.contains(&q) {
            continue;
        }
        tried.push(q);
        match netease_api::resolve_song_stream(ne_song_id, q, cookie).await {
            Ok(stream) => {
                if !stream.is_trial {
                    return Ok(stream);
                }
                saw_trial = true;
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    if saw_trial {
        Err((
            AmImportFailureKind::VipTrialOnly,
            "网易云该曲目仅可 VIP 试听片段，无法下载完整音频（请在设置登录黑胶 VIP 账号）"
                .to_string(),
        ))
    } else {
        Err((
            AmImportFailureKind::NoCopyright,
            if last_err.is_empty() {
                "网易云暂无可用音源".to_string()
            } else {
                last_err
            },
        ))
    }
}

async fn download_stream_bytes(
    stream: &ResolvedAudioStream,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>, AmImportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(AmImportError {
            kind: AmImportFailureKind::Cancelled,
            message: "已取消".to_string(),
        });
    }
    let mut req = IMPORT_HTTP.get(&stream.url);
    if !stream.referer.is_empty() {
        req = req.header("Referer", &stream.referer);
    }
    if let Some(ref ck) = stream.cookie {
        if !ck.trim().is_empty() {
            req = req.header("Cookie", ck.as_str());
        }
    }
    let resp = req.send().await.map_err(|e| AmImportError {
        kind: AmImportFailureKind::DownloadOrConvertError,
        message: format!("下载音频流失败: {e}"),
    })?;
    if !resp.status().is_success() {
        return Err(AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: format!("音频流 HTTP {}", resp.status().as_u16()),
        });
    }
    let bytes = resp.bytes().await.map_err(|e| AmImportError {
        kind: AmImportFailureKind::DownloadOrConvertError,
        message: format!("读取音频流内容失败: {e}"),
    })?;
    if cancel.load(Ordering::Acquire) {
        return Err(AmImportError {
            kind: AmImportFailureKind::Cancelled,
            message: "已取消".to_string(),
        });
    }
    if bytes.len() < 4096 {
        return Err(AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: "下载的音频流过小或已失效".to_string(),
        });
    }
    Ok(bytes.to_vec())
}

async fn fetch_cover_bytes(url: Option<&str>) -> Option<Vec<u8>> {
    let raw = url?.trim();
    if !raw.starts_with("http") {
        return None;
    }
    let resp = IMPORT_HTTP.get(raw).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() >= 128 && bytes.len() <= 8 * 1024 * 1024 {
        Some(bytes.to_vec())
    } else {
        None
    }
}

/// Full fallback pipeline for an unmatched track (or a specific NetEase/QQ track):
/// 1. Resolve full audio stream (NetEase preferred, with QQ Music fallback; detects VIP trial on both!)
/// 2. Download raw audio bytes
/// 3. If NetEase proprietary `.ncm`, decrypt NCM -> `.flac` / `.mp3`
/// 4. If `.flac`, losslessly transcode FLAC -> ALAC `.m4a` (Media Foundation + ffmpeg fallback)
/// 5. Embed Title / Artist / Album / Cover Art tags
/// 6. Atomically stage into AM-Light's private `am_staging` folder (copied to Apple Music Auto-Add on Sync)
pub async fn download_convert_and_import_track_to_am_library(
    track: &AgentTrackInput,
    cfg: &AmImportConfig,
    cancel: Arc<AtomicBool>,
) -> Result<AmImportedTrackResult, AmImportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(AmImportError {
            kind: AmImportFailureKind::Cancelled,
            message: "已取消".to_string(),
        });
    }

    let ne_cookie = cfg.netease_cookie.as_deref().filter(|s| !s.trim().is_empty());
    let qq_cookie = cfg.qq_cookie.as_deref().filter(|s| !s.trim().is_empty());

    let mut chosen_stream: Option<(&'static str, ResolvedAudioStream, Option<String>)> = None;
    let mut primary_fail: Option<(AmImportFailureKind, String)> = None;

    let try_qq_first = track.id.starts_with("qq:") && cfg.allow_other_streams;
    // Prefer lossless FLAC / Hi-Res -> ALAC when importing (fallback chain degrades smoothly)
    let qq_import_quality = match cfg.qq_quality {
        QQQuality::HiRes => QQQuality::HiRes,
        QQQuality::M4a | QQQuality::Mp3_128 | QQQuality::Mp3_320 | QQQuality::Flac => {
            QQQuality::Flac
        }
    };

    if try_qq_first {
        let clean_media_mid = track
            .catalog_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("qq:"));
        match qq_api::resolve_song_stream(&track.id, clean_media_mid, qq_import_quality, qq_cookie)
            .await
        {
            Ok(st) if !st.is_trial => {
                chosen_stream = Some(("QQ 音乐", st, track.artwork_url.clone()));
            }
            Ok(_) => {
                primary_fail = Some((
                    AmImportFailureKind::VipTrialOnly,
                    "QQ 音乐该曲目仅可 VIP 试听片段，无法下载完整音频（请在设置登录绿钻 VIP 账号）"
                        .to_string(),
                ));
            }
            Err(_) => {}
        }
    }

    if chosen_stream.is_none() {
        let ne_candidate: Option<(String, Option<String>)> = if track.id.starts_with("ne:") {
            Some((track.id.clone(), track.artwork_url.clone()))
        } else {
            netease_api::search_best_song_match(
                &track.name,
                &track.artist_name,
                track.duration_sec,
                ne_cookie,
            )
            .await
            .map(|m| (m.id, m.artwork_url))
        };

        if let Some((ne_id, ne_art)) = ne_candidate {
            match resolve_best_netease_full_stream(&ne_id, cfg.netease_quality, ne_cookie).await {
                Ok(st) => {
                    chosen_stream = Some((
                        "网易云音乐",
                        st,
                        ne_art.or_else(|| track.artwork_url.clone()),
                    ));
                }
                Err(fail) => {
                    if primary_fail.is_none() || fail.0 == AmImportFailureKind::VipTrialOnly {
                        primary_fail = Some(fail);
                    }
                }
            }
        }
    }

    if chosen_stream.is_none() && cfg.allow_other_streams && !try_qq_first {
        let qq_candidate: Option<(String, Option<String>, Option<String>)> =
            if track.id.starts_with("qq:") {
                Some((
                    track.id.clone(),
                    track
                        .catalog_id
                        .clone()
                        .filter(|s| !s.trim().is_empty() && !s.starts_with("qq:")),
                    track.artwork_url.clone(),
                ))
            } else {
                qq_api::search_best_song_match(
                    &track.name,
                    &track.artist_name,
                    track.duration_sec,
                    qq_cookie,
                )
                .await
                .map(|m| {
                    (
                        m.id,
                        m.catalog_id
                            .filter(|s| !s.trim().is_empty() && !s.starts_with("qq:")),
                        m.artwork_url,
                    )
                })
            };
        if let Some((qq_id, media_mid, qq_art)) = qq_candidate {
            match qq_api::resolve_song_stream(
                &qq_id,
                media_mid.as_deref(),
                qq_import_quality,
                qq_cookie,
            )
            .await
            {
                Ok(st) if !st.is_trial => {
                    chosen_stream = Some((
                        "QQ 音乐",
                        st,
                        qq_art.or_else(|| track.artwork_url.clone()),
                    ));
                }
                Ok(_) => {
                    if primary_fail.is_none() {
                        primary_fail = Some((
                            AmImportFailureKind::VipTrialOnly,
                            "QQ 音乐该曲目仅可 VIP 试听片段，无法下载完整音频（请在设置登录绿钻 VIP 账号）"
                                .to_string(),
                        ));
                    }
                }
                Err(_) => {}
            }
        }
    }

    let Some((source_platform, stream, best_art_url)) = chosen_stream else {
        let (kind, msg) = primary_fail.unwrap_or((
            AmImportFailureKind::NoCopyright,
            "未在网易云或其他音源找到可下载的完整音频".to_string(),
        ));
        return Err(AmImportError { kind, message: msg });
    };

    let (raw_bytes_res, fetched_cover) = tokio::join!(
        download_stream_bytes(&stream, &cancel),
        fetch_cover_bytes(best_art_url.as_deref()),
    );
    let raw_bytes = raw_bytes_res?;

    let track_owned = track.clone();
    let _lib_hint = cfg.library_location_hint.clone();
    let ext_hint = stream.file_ext.clone();
    let cancel_blk = Arc::clone(&cancel);

    tokio::task::spawn_blocking(move || {
        if cancel_blk.load(Ordering::Acquire) {
            return Err(AmImportError {
                kind: AmImportFailureKind::Cancelled,
                message: "已取消".to_string(),
            });
        }
        let work_dir = make_work_temp_dir().map_err(|m| AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: m,
        })?;
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = TempDirGuard(work_dir.clone());

        let mut audio_bytes = raw_bytes;
        let mut fmt = detect_audio_format(&audio_bytes, &ext_hint);
        let mut converted_ncm = false;
        let mut cover_bytes = fetched_cover;
        let mut tag_title = track_owned.name.clone();
        let mut tag_artist = track_owned.artist_name.clone();
        let mut tag_album = track_owned.album_name.clone();
        let mut duration_sec = track_owned.duration_sec;

        if fmt == DetectedAudioFormat::Ncm {
            let dec = decrypt_ncm_bytes(&audio_bytes).map_err(|m| AmImportError {
                kind: AmImportFailureKind::DownloadOrConvertError,
                message: format!("网易云 NCM 解密失败: {m}"),
            })?;
            audio_bytes = dec.audio_bytes;
            fmt = dec.format;
            converted_ncm = true;
            if tag_title.trim().is_empty() {
                if let Some(t) = dec.title {
                    tag_title = t;
                }
            }
            if tag_artist.trim().is_empty() {
                if let Some(a) = dec.artist {
                    tag_artist = a;
                }
            }
            if tag_album.trim().is_empty() {
                if let Some(al) = dec.album {
                    tag_album = al;
                }
            }
            if cover_bytes.is_none() {
                cover_bytes = dec.cover_bytes;
            }
        }

        let source_format = if converted_ncm {
            format!("NCM→{}", fmt.ext().to_ascii_uppercase())
        } else {
            fmt.ext().to_ascii_uppercase()
        };

        let meta = AudioTagMetadata {
            title: tag_title.clone(),
            artist: tag_artist.clone(),
            album: tag_album.clone(),
            cover_bytes,
        };

        let (staged_src, final_ext, output_format, converted_alac) = match fmt {
            DetectedAudioFormat::Flac => {
                let flac_tmp = work_dir.join("input.flac");
                let mut f = fs::File::create(&flac_tmp).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("写入临时 FLAC 失败: {e}"),
                })?;
                f.write_all(&audio_bytes).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("保存临时 FLAC 失败: {e}"),
                })?;
                drop(f);

                if duration_sec <= 1.0 {
                    let parsed = read_local_audio_metadata(&flac_tmp);
                    if parsed.duration_sec > 1.0 {
                        duration_sec = parsed.duration_sec;
                    }
                }

                let alac_tmp = work_dir.join("output_alac.m4a");
                convert_flac_to_alac_file(&flac_tmp, &alac_tmp).map_err(|m| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("FLAC 转 ALAC 失败: {m}"),
                })?;
                let _ = embed_m4a_tags(&alac_tmp, &meta);
                (alac_tmp, "m4a", "ALAC (.m4a)".to_string(), true)
            }
            DetectedAudioFormat::Mp3 => {
                let mp3_tmp = work_dir.join("output.mp3");
                fs::write(&mp3_tmp, &audio_bytes).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("写入临时 MP3 失败: {e}"),
                })?;
                if duration_sec <= 1.0 {
                    let parsed = read_local_audio_metadata(&mp3_tmp);
                    if parsed.duration_sec > 1.0 {
                        duration_sec = parsed.duration_sec;
                    }
                }
                let _ = embed_mp3_tags(&mp3_tmp, &meta);
                (mp3_tmp, "mp3", "MP3".to_string(), false)
            }
            DetectedAudioFormat::M4a => {
                let m4a_tmp = work_dir.join("output.m4a");
                fs::write(&m4a_tmp, &audio_bytes).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("写入临时 M4A 失败: {e}"),
                })?;
                if duration_sec <= 1.0 {
                    let parsed = read_local_audio_metadata(&m4a_tmp);
                    if parsed.duration_sec > 1.0 {
                        duration_sec = parsed.duration_sec;
                    }
                }
                let _ = embed_m4a_tags(&m4a_tmp, &meta);
                (m4a_tmp, "m4a", "M4A".to_string(), false)
            }
            DetectedAudioFormat::Wav => {
                let wav_tmp = work_dir.join("output.wav");
                fs::write(&wav_tmp, &audio_bytes).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("写入临时 WAV 失败: {e}"),
                })?;
                if duration_sec <= 1.0 {
                    let parsed = read_local_audio_metadata(&wav_tmp);
                    if parsed.duration_sec > 1.0 {
                        duration_sec = parsed.duration_sec;
                    }
                }
                (wav_tmp, "wav", "WAV".to_string(), false)
            }
            _ => {
                return Err(AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("不支持的音频流格式 ({})", fmt.ext()),
                });
            }
        };

        if cancel_blk.load(Ordering::Acquire) {
            return Err(AmImportError {
                kind: AmImportFailureKind::Cancelled,
                message: "已取消".to_string(),
            });
        }

        // Stage into AM-Light's private `am_staging` dir so local playback stays alive & safe
        let final_path =
            stage_file_into_am_staging(&staged_src, &tag_artist, &tag_title, final_ext).map_err(
                |m| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: m,
                },
            )?;

        Ok(AmImportedTrackResult {
            final_path,
            title: tag_title,
            artist: tag_artist,
            album: tag_album,
            duration_sec,
            artwork_url: best_art_url.or(track_owned.artwork_url),
            source_platform,
            source_format,
            output_format,
            converted_ncm,
            converted_alac,
        })
    })
    .await
    .map_err(|e| AmImportError {
        kind: AmImportFailureKind::DownloadOrConvertError,
        message: format!("后台转码任务异常: {e}"),
    })?
}

/// Converts and stages a local audio file (`.ncm`, `.flac`, `.mp3`, `.m4a`, `.wav`, `.aiff`)
/// into AM-Light's private `am_staging` folder for Apple Music Library sync:
/// - Reads REAL embedded tags + duration + artwork across MP3/M4A/WAV/FLAC/AIFF via `local_media::read_local_audio_metadata`
/// - Decrypts `.ncm` losslessly to `.flac` / `.mp3`
/// - Converts `.flac` losslessly to ALAC (`.m4a`) preserving tags and cover art
/// - Passes `.mp3` / `.m4a` / `.wav` / `.aiff` through losslessly with intact tags
pub fn import_local_audio_file_to_am_library(
    src_path: &Path,
    _library_hint: Option<&str>,
) -> Result<AmImportedTrackResult, AmImportError> {
    if !src_path.is_file() {
        return Err(AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: format!("找不到本地文件：{}", src_path.display()),
        });
    }
    let raw_bytes = fs::read(src_path).map_err(|e| AmImportError {
        kind: AmImportFailureKind::DownloadOrConvertError,
        message: format!("读取本地音频失败: {e}"),
    })?;
    if raw_bytes.len() < 128 {
        return Err(AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: "音频文件为空或已损坏".to_string(),
        });
    }

    let ext_hint = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (fname_artist, fname_title) = infer_artist_title_from_filename(src_path);

    let work_dir = make_work_temp_dir().map_err(|m| AmImportError {
        kind: AmImportFailureKind::DownloadOrConvertError,
        message: m,
    })?;
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempDirGuard(work_dir.clone());

    let mut audio_bytes = raw_bytes;
    let mut fmt = detect_audio_format(&audio_bytes, &ext_hint);
    let mut converted_ncm = false;
    let mut tag_title = String::new();
    let mut tag_artist = String::new();
    let mut tag_album = String::new();
    let mut duration_sec = 0.0f64;
    let mut artwork_url: Option<String> = None;
    let mut cover_bytes: Option<Vec<u8>> = None;

    if fmt == DetectedAudioFormat::Ncm {
        let dec = decrypt_ncm_bytes(&audio_bytes).map_err(|m| AmImportError {
            kind: AmImportFailureKind::DownloadOrConvertError,
            message: format!("网易云 NCM 解密失败: {m}"),
        })?;
        audio_bytes = dec.audio_bytes;
        fmt = dec.format;
        converted_ncm = true;
        if let Some(t) = dec.title {
            tag_title = t;
        }
        if let Some(a) = dec.artist {
            tag_artist = a;
        }
        if let Some(al) = dec.album {
            tag_album = al;
        }
        cover_bytes = dec.cover_bytes;

        // Parse decrypted payload with `local_media::read_local_audio_metadata` for exact duration & tags
        let dec_probe = work_dir.join(format!("ncm_probe.{}", fmt.ext()));
        if fs::write(&dec_probe, &audio_bytes).is_ok() {
            let parsed = read_local_audio_metadata(&dec_probe);
            if duration_sec <= 0.0 && parsed.duration_sec > 0.0 {
                duration_sec = parsed.duration_sec;
            }
            if tag_title.trim().is_empty() && !parsed.title.trim().is_empty() && parsed.title != "ncm_probe" {
                tag_title = parsed.title;
            }
            if tag_artist.trim().is_empty() && !parsed.artist.trim().is_empty() {
                tag_artist = parsed.artist;
            }
            if tag_album.trim().is_empty() && !parsed.album.trim().is_empty() {
                tag_album = parsed.album;
            }
            if artwork_url.is_none() {
                artwork_url = parsed.artwork_url;
            }
            let _ = fs::remove_file(&dec_probe);
        }
    } else {
        // Parse real embedded ID3v2/ID3v1, FLAC Vorbis/STREAMINFO, MP4 `ilst`/`mvhd`, WAV, AIFF tags & duration!
        let parsed = read_local_audio_metadata(src_path);
        if !parsed.title.trim().is_empty() {
            tag_title = parsed.title;
        }
        if !parsed.artist.trim().is_empty() {
            tag_artist = parsed.artist;
        }
        if !parsed.album.trim().is_empty() {
            tag_album = parsed.album;
        }
        duration_sec = parsed.duration_sec;
        artwork_url = parsed.artwork_url;
    }

    if fmt == DetectedAudioFormat::Flac {
        let flac_meta = parse_flac_metadata(&audio_bytes);
        if tag_title.trim().is_empty() {
            if let Some(t) = flac_meta.title {
                tag_title = t;
            }
        }
        if tag_artist.trim().is_empty() {
            if let Some(a) = flac_meta.artist {
                tag_artist = a;
            }
        }
        if tag_album.trim().is_empty() {
            if let Some(al) = flac_meta.album {
                tag_album = al;
            }
        }
        if cover_bytes.is_none() {
            cover_bytes = flac_meta.cover_bytes;
        }
    }

    if tag_title.trim().is_empty() {
        tag_title = fname_title;
    }
    if tag_artist.trim().is_empty() {
        tag_artist = fname_artist;
    }

    let source_format = if converted_ncm {
        format!("NCM→{}", fmt.ext().to_ascii_uppercase())
    } else if matches!(ext_hint.as_str(), "aif" | "aiff") {
        "AIFF".to_string()
    } else {
        fmt.ext().to_ascii_uppercase()
    };

    let meta = AudioTagMetadata {
        title: tag_title.clone(),
        artist: tag_artist.clone(),
        album: tag_album.clone(),
        cover_bytes,
    };

    let (staged_src, final_ext, output_format, converted_alac) = match fmt {
        DetectedAudioFormat::Flac => {
            let flac_tmp = work_dir.join("local_input.flac");
            fs::write(&flac_tmp, &audio_bytes).map_err(|e| AmImportError {
                kind: AmImportFailureKind::DownloadOrConvertError,
                message: format!("写入临时 FLAC 失败: {e}"),
            })?;
            let alac_tmp = work_dir.join("local_output_alac.m4a");
            convert_flac_to_alac_file(&flac_tmp, &alac_tmp).map_err(|m| AmImportError {
                kind: AmImportFailureKind::DownloadOrConvertError,
                message: format!("FLAC 转 ALAC 失败: {m}"),
            })?;
            let _ = embed_m4a_tags(&alac_tmp, &meta);
            (alac_tmp, "m4a", "ALAC (.m4a)".to_string(), true)
        }
        DetectedAudioFormat::Mp3 => {
            if converted_ncm || !(audio_bytes.len() >= 3 && &audio_bytes[..3] == b"ID3") {
                let mp3_tmp = work_dir.join("local_output.mp3");
                fs::write(&mp3_tmp, &audio_bytes).map_err(|e| AmImportError {
                    kind: AmImportFailureKind::DownloadOrConvertError,
                    message: format!("写入临时 MP3 失败: {e}"),
                })?;
                let _ = embed_mp3_tags(&mp3_tmp, &meta);
                (mp3_tmp, "mp3", "MP3".to_string(), false)
            } else {
                (src_path.to_path_buf(), "mp3", "MP3".to_string(), false)
            }
        }
        DetectedAudioFormat::M4a => (src_path.to_path_buf(), "m4a", "M4A".to_string(), false),
        DetectedAudioFormat::Wav => (src_path.to_path_buf(), "wav", "WAV".to_string(), false),
        _ if matches!(ext_hint.as_str(), "aif" | "aiff") => {
            (src_path.to_path_buf(), "aiff", "AIFF".to_string(), false)
        }
        _ => {
            return Err(AmImportError {
                kind: AmImportFailureKind::DownloadOrConvertError,
                message: format!(
                    "不支持的音频格式 (.{ext_hint})，支持 FLAC / NCM / MP3 / M4A / WAV / AIFF"
                ),
            });
        }
    };

    let final_path =
        stage_file_into_am_staging(&staged_src, &tag_artist, &tag_title, final_ext).map_err(
            |m| AmImportError {
                kind: AmImportFailureKind::DownloadOrConvertError,
                message: m,
            },
        )?;

    Ok(AmImportedTrackResult {
        final_path,
        title: tag_title,
        artist: tag_artist,
        album: tag_album,
        duration_sec,
        artwork_url,
        source_platform: "本地文件",
        source_format,
        output_format,
        converted_ncm,
        converted_alac,
    })
}

const OFFICIAL_APPLE_MUSIC_AUMID: &str = "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App";

/// Returns `true` if the official Microsoft Store `AppleMusic.exe` desktop process is already running.
pub fn is_apple_music_app_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};

        #[repr(C)]
        struct ProcessEntry32W {
            dw_size: u32,
            cnt_usage: u32,
            th32_process_id: u32,
            th32_default_heap_id: usize,
            th32_module_id: u32,
            cnt_threads: u32,
            th32_parent_process_id: u32,
            pc_pri_class_base: i32,
            dw_flags: u32,
            sz_exe_file: [u16; 260],
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
            fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
            fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
            fn CloseHandle(h_object: *mut c_void) -> i32;
        }

        const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
        const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut found = false;
            let mut entry: ProcessEntry32W = zeroed();
            entry.dw_size = size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry
                        .sz_exe_file
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.sz_exe_file.len());
                    let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                    if name.eq_ignore_ascii_case("AppleMusic.exe") {
                        found = true;
                        break;
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            found
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Silently ensures the official Microsoft Store Apple Music app is running so its built-in
/// watcher ingests files placed in `Automatically Add to Apple Music`.
/// NEVER calls `ActivateForFile("open")` (which causes duplicate imports AND playback hijack!).
pub fn launch_apple_music_app_for_sync() -> Result<(), String> {
    if is_apple_music_app_running() {
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{
            ApplicationActivationManager, IApplicationActivationManager, ShellExecuteW,
            AO_NOERRORUI, AO_NOSPLASHSCREEN,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;

        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            struct ComGuard(bool);
            impl Drop for ComGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe { CoUninitialize() };
                    }
                }
            }
            let _com = ComGuard(com_ok);

            // Prefer minimized/no-activate ShellExecute first so Apple Music launches unobtrusively
            let op = HSTRING::from("open");
            let target = HSTRING::from(format!("shell:AppsFolder\\{OFFICIAL_APPLE_MUSIC_AUMID}"));
            let h = ShellExecuteW(None, &op, &target, None, None, SW_SHOWMINNOACTIVE);
            if h.0 as isize > 32 {
                return Ok(());
            }

            if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
                &ApplicationActivationManager,
                None,
                CLSCTX_LOCAL_SERVER,
            ) {
                let aumid = HSTRING::from(OFFICIAL_APPLE_MUSIC_AUMID);
                if mgr
                    .ActivateApplication(
                        &aumid,
                        PCWSTR::null(),
                        AO_NOERRORUI | AO_NOSPLASHSCREEN,
                    )
                    .is_ok()
                {
                    return Ok(());
                }
            }

            Err("未能唤起官方 Apple Music 客户端，请确认已安装 Microsoft Store 版 Apple Music"
                .to_string())
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("当前系统不支持自动唤起 Windows 版 Apple Music".to_string())
    }
}

// ============================================================================
// 4B. Persistent Apple Music Pending Sync Ledger & Virtual/Hybrid Playlist API
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AmSyncVerifyStatus {
    PendingLocal,
    Syncing,
    LocalIngestedAwaitingCloud,
    VerifiedSynced,
    VerifyFailed(String),
}

impl Default for AmSyncVerifyStatus {
    fn default() -> Self {
        Self::PendingLocal
    }
}

impl AmSyncVerifyStatus {
    pub fn short_badge(&self) -> &'static str {
        match self {
            Self::PendingLocal => "待同步",
            Self::Syncing => "同步中...",
            Self::LocalIngestedAwaitingCloud => "等待云端确认",
            Self::VerifiedSynced => "已同步",
            Self::VerifyFailed(_) => "未验证 · 重试",
        }
    }
}

/// Tri-state local ingestion check returned by `check_local_am_media_ingested`, distinguishing
/// files still waiting from files ingested by Apple Music vs files rejected into `Not Added`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalIngestState {
    Pending,
    Ingested,
    RejectedNotAdded(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AmPendingSyncEntry {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_sec: f64,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub staged_path: String,
    #[serde(default)]
    pub source_track_id: String,
    #[serde(default)]
    pub source_platform: String,
    #[serde(default)]
    pub output_format: String,
    #[serde(default)]
    pub target_playlists: Vec<(String, String)>,
    #[serde(default)]
    pub linked_playlist_ids: Vec<String>,
    #[serde(default)]
    pub auto_add_filename: String,
    #[serde(default)]
    pub pre_sync_existing_ids: Vec<String>,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub added_at_unix: u64,
    #[serde(default)]
    pub status: AmSyncVerifyStatus,
    #[serde(default)]
    pub synced_lib_id: Option<String>,
}

/// Stable edition-preserving deduplication key for a pending sync entry.
/// Preserves distinguishing edition qualifiers (`Live`, `Remix`, `Acoustic`, `Deluxe`, etc.)
/// so `"晴天"` and `"晴天 (Live)"` NEVER collide or overwrite each other!
pub fn make_pending_entry_key(artist: &str, title: &str) -> String {
    let ep_title = normalize_edition_preserving_text(title);
    let na = normalize_match_text(artist);
    let mask = edition_tag_mask(title);
    let base = if na.is_empty() {
        ep_title
    } else {
        format!("{na}|{ep_title}")
    };
    if mask != 0 {
        format!("{base}|ed:{mask:x}")
    } else {
        base
    }
}

/// Extracts the pending entry ledger key (`AmPendingSyncEntry::id`) from a hybrid track row,
/// supporting both `am-pending:<key>` track IDs and `am-pending-key:<key>` audio traits.
pub fn pending_entry_key_from_track(track: &AgentTrackInput) -> Option<String> {
    if let Some(rest) = track.id.strip_prefix(AM_PENDING_ID_PREFIX) {
        if !rest.is_empty() {
            return Some(rest.to_string());
        }
    }
    for tr in &track.audio_traits {
        if let Some(rest) = tr.strip_prefix("am-pending-key:") {
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// Returns the playable local file path on disk for a pending entry if `staged_path` still exists.
pub fn resolve_pending_playable_path(entry: &AmPendingSyncEntry) -> Option<PathBuf> {
    let raw = entry.staged_path.trim();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn is_apple_music_track_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with("ne:")
        && !id.starts_with("qq:")
        && !id.starts_with("kg:")
        && !id.starts_with("local:")
        && !id.starts_with("webdav:")
        && !id.starts_with("subsonic:")
        && !id.starts_with("bili:")
        && !id.starts_with(AM_PENDING_ID_PREFIX)
}

impl AmPendingSyncEntry {
    /// Converts this pending/virtual entry into a playable hybrid `AgentTrackInput` row so it shows up
    /// immediately inside Apple Music playlists, virtual playlists, and Library -> Songs.
    ///
    /// - Uses `am-pending:<entry_id>` (NEVER `local:...`) for local staging files.
    /// - Emits native Apple Music catalog/library IDs (`songs` / `library-songs`) for synced or
    ///   Apple Music-backed virtual playlist tracks, omitting pending sync badges when `VerifiedSynced`.
    /// - Prefers the already-transcoded local `staged_path` when present on disk for unsynced entries.
    /// - Never writes `"qq:..."` into `catalog_id` (fixes QQ `media_mid` playback bug).
    /// - Uses `"ne:play-full"` (fixes `"ne-play:full"` typo).
    pub fn to_hybrid_track(&self) -> AgentTrackInput {
        let has_playable_staged = resolve_pending_playable_path(self).is_some();
        let src_id = self.source_track_id.trim();
        let am_id_opt = self
            .synced_lib_id
            .as_deref()
            .map(str::trim)
            .filter(|s| is_apple_music_track_id(s))
            .or_else(|| is_apple_music_track_id(src_id).then_some(src_id));
        let is_verified = self.status == AmSyncVerifyStatus::VerifiedSynced;

        let (tid, catalog_id, kind, is_ne_stream, uses_staged_file) =
            if is_verified && am_id_opt.is_some() {
                let am_id = am_id_opt.unwrap();
                let k = if am_id.starts_with("i.") {
                    "library-songs"
                } else {
                    "songs"
                };
                (
                    am_id.to_string(),
                    Some(am_id.to_string()),
                    Some(k.to_string()),
                    false,
                    false,
                )
            } else if has_playable_staged {
                (
                    format!("{AM_PENDING_ID_PREFIX}{}", self.id),
                    None,
                    Some("am-pending-local".to_string()),
                    false,
                    true,
                )
            } else if let Some(raw_ne) = src_id.strip_prefix("ne:") {
                (
                    src_id.to_string(),
                    (!raw_ne.is_empty()).then(|| raw_ne.to_string()),
                    Some("ne-song".to_string()),
                    true,
                    false,
                )
            } else if src_id.starts_with("qq:") {
                // Never store `"qq:..."` inside `catalog_id`: `qq_api::resolve_song_stream` treats
                // `catalog_id` as `media_mid` and does not strip `"qq:"`.
                (
                    src_id.to_string(),
                    None,
                    Some("qq-song".to_string()),
                    false,
                    false,
                )
            } else if let Some(am_id) = am_id_opt {
                let k = if am_id.starts_with("i.") {
                    "library-songs"
                } else {
                    "songs"
                };
                (
                    am_id.to_string(),
                    Some(am_id.to_string()),
                    Some(k.to_string()),
                    false,
                    false,
                )
            } else {
                (
                    format!("{AM_PENDING_ID_PREFIX}{}", self.id),
                    None,
                    Some("am-pending-local".to_string()),
                    false,
                    false,
                )
            };

        let mut traits = vec![format!("am-pending-key:{}", self.id)];
        if !is_verified {
            traits.push("am-pending-sync".to_string());
            if uses_staged_file {
                traits.push("am-pending-local-file".to_string());
            }
            traits.push(format!("am-pending-badge:{}", self.status.short_badge()));
            if !self.source_platform.is_empty() {
                traits.push(format!("am-pending-src:{}", self.source_platform));
            }
        }
        if is_ne_stream {
            traits.push("netease-source".to_string());
            traits.push("ne:play-full".to_string());
            traits.push("ne:dl-ok".to_string());
        }

        AgentTrackInput {
            id: tid,
            catalog_id,
            kind,
            name: self.title.clone(),
            artist_name: self.artist.clone(),
            album_name: self.album.clone(),
            duration_sec: self.duration_sec,
            artwork_url: self.artwork_url.clone(),
            audio_traits: traits,
        }
    }

    pub fn targets_playlist(&self, playlist_id: &str) -> bool {
        !playlist_id.is_empty()
            && self
                .target_playlists
                .iter()
                .any(|(pid, _)| pid == playlist_id)
    }

    pub fn targets_any_virtual_playlist(&self) -> bool {
        self.target_playlists
            .iter()
            .any(|(pid, _)| is_virtual_playlist_id(pid))
    }

    /// Returns `true` when this entry must remain in the persisted ledger:
    /// either it still needs cloud syncing, OR it belongs to an `am-virtual:*` playlist!
    pub fn should_retain_in_ledger(&self) -> bool {
        self.status != AmSyncVerifyStatus::VerifiedSynced || self.targets_any_virtual_playlist()
    }

    pub fn targets_unlinked_playlist(&self, playlist_id: &str) -> bool {
        self.status != AmSyncVerifyStatus::VerifiedSynced
            && self.targets_playlist(playlist_id)
            && !self.linked_playlist_ids.iter().any(|x| x == playlist_id)
    }

    /// Returns all non-virtual cloud playlists still awaiting linking for this entry.
    pub fn unlinked_cloud_playlists(&self) -> Vec<(String, String)> {
        self.target_playlists
            .iter()
            .filter(|(pid, _)| {
                !pid.is_empty()
                    && !is_virtual_playlist_id(pid)
                    && !self.linked_playlist_ids.iter().any(|l| l == pid)
            })
            .cloned()
            .collect()
    }

    /// Returns `true` when every cloud playlist in `target_playlists` has been verified as linked.
    pub fn all_cloud_playlists_linked(&self) -> bool {
        self.unlinked_cloud_playlists().is_empty()
    }

    pub fn mark_playlist_linked(&mut self, playlist_id: &str) {
        let pid = playlist_id.trim();
        if !pid.is_empty() && !self.linked_playlist_ids.iter().any(|x| x == pid) {
            self.linked_playlist_ids.push(pid.to_string());
        }
    }
}

/// Inserts or merges a pending sync entry cleanly by edition-preserving `id` key,
/// preserving and deduplicating `target_playlists`, `linked_playlist_ids`, and `pre_sync_existing_ids`.
pub fn upsert_pending_sync_entry(
    list: &mut Vec<AmPendingSyncEntry>,
    mut incoming: AmPendingSyncEntry,
) {
    if incoming.id.trim().is_empty() && !incoming.title.trim().is_empty() {
        incoming.id = make_pending_entry_key(&incoming.artist, &incoming.title);
    }
    if let Some(existing) = list.iter_mut().find(|e| e.id == incoming.id) {
        if !incoming.staged_path.is_empty() {
            existing.staged_path = incoming.staged_path;
        }
        if !incoming.auto_add_filename.is_empty() {
            existing.auto_add_filename = incoming.auto_add_filename;
        }
        if !incoming.source_track_id.is_empty() {
            existing.source_track_id = incoming.source_track_id;
        }
        if !incoming.source_platform.is_empty() {
            existing.source_platform = incoming.source_platform;
        }
        if !incoming.output_format.is_empty() {
            existing.output_format = incoming.output_format;
        }
        if existing.artwork_url.is_none() && incoming.artwork_url.is_some() {
            existing.artwork_url = incoming.artwork_url;
        }
        if existing.duration_sec <= 1.0 && incoming.duration_sec > 1.0 {
            existing.duration_sec = incoming.duration_sec;
        }
        if existing.album.is_empty() && !incoming.album.is_empty() {
            existing.album = incoming.album;
        }
        let mut added_unlinked_cloud_playlist = false;
        for (pid, pname) in incoming.target_playlists {
            if !pid.is_empty() && !existing.target_playlists.iter().any(|(x, _)| x == &pid) {
                if !is_virtual_playlist_id(&pid)
                    && !existing.linked_playlist_ids.iter().any(|l| l == &pid)
                {
                    added_unlinked_cloud_playlist = true;
                }
                existing.target_playlists.push((pid, pname));
            }
        }
        for lpid in incoming.linked_playlist_ids {
            existing.mark_playlist_linked(&lpid);
        }
        for pre in incoming.pre_sync_existing_ids {
            if !pre.is_empty() && !existing.pre_sync_existing_ids.iter().any(|x| x == &pre) {
                existing.pre_sync_existing_ids.push(pre);
            }
        }
        if existing.synced_lib_id.is_none() && incoming.synced_lib_id.is_some() {
            existing.synced_lib_id = incoming.synced_lib_id;
        }
        if added_unlinked_cloud_playlist
            || matches!(existing.status, AmSyncVerifyStatus::VerifyFailed(_))
            || (existing.status == AmSyncVerifyStatus::VerifiedSynced
                && incoming.status != AmSyncVerifyStatus::VerifiedSynced)
        {
            existing.status = if existing.synced_lib_id.is_some() {
                AmSyncVerifyStatus::LocalIngestedAwaitingCloud
            } else {
                AmSyncVerifyStatus::PendingLocal
            };
            existing.last_error.clear();
        }
        existing.added_at_unix = incoming.added_at_unix.max(existing.added_at_unix);
    } else {
        list.push(incoming);
    }
}

/// Adds `(pid, pname)` to an existing pending entry's `target_playlists` in-place.
pub fn add_target_playlist_to_pending_entry(
    entries: &mut [AmPendingSyncEntry],
    key: &str,
    pid: &str,
    pname: &str,
) -> bool {
    let clean_pid = pid.trim();
    if key.trim().is_empty() || clean_pid.is_empty() {
        return false;
    }
    let Some(entry) = entries.iter_mut().find(|e| e.id == key) else {
        return false;
    };
    if let Some((_, existing_name)) = entry
        .target_playlists
        .iter_mut()
        .find(|(p, _)| p == clean_pid)
    {
        if existing_name.trim().is_empty() && !pname.trim().is_empty() {
            *existing_name = pname.trim().to_string();
            return true;
        }
        return false;
    }
    entry
        .target_playlists
        .push((clean_pid.to_string(), pname.trim().to_string()));
    if entry.status == AmSyncVerifyStatus::VerifiedSynced && !is_virtual_playlist_id(clean_pid) {
        entry.status = if entry.synced_lib_id.is_some() {
            AmSyncVerifyStatus::LocalIngestedAwaitingCloud
        } else {
            AmSyncVerifyStatus::PendingLocal
        };
    }
    true
}

/// Removes `playlist_id` from a pending entry's `target_playlists` (and `linked_playlist_ids`).
/// If the entry was `VerifiedSynced` and no longer belongs to any virtual playlist, prunes it.
/// Returns `true` if the playlist target existed and was removed.
pub fn remove_pending_entry_from_playlist(
    entries: &mut Vec<AmPendingSyncEntry>,
    key: &str,
    playlist_id: &str,
) -> bool {
    let clean_pid = playlist_id.trim();
    if key.trim().is_empty() || clean_pid.is_empty() {
        return false;
    }
    let Some(entry) = entries.iter_mut().find(|e| e.id == key) else {
        return false;
    };
    let before = entry.target_playlists.len();
    entry.target_playlists.retain(|(p, _)| p != clean_pid);
    entry.linked_playlist_ids.retain(|p| p != clean_pid);
    let removed = entry.target_playlists.len() < before;
    if removed {
        entries.retain(|e| e.should_retain_in_ledger());
    }
    removed
}

/// Deletes a pending sync entry completely and safely cleans up AM-Light's own `am_staging` copy.
pub fn delete_pending_entry(entries: &mut Vec<AmPendingSyncEntry>, key: &str) -> bool {
    let Some(pos) = entries.iter().position(|e| e.id == key) else {
        return false;
    };
    let removed = entries.remove(pos);
    let _ = remove_staging_file_if_owned(&removed.staged_path);
    true
}

/// Counts unreconciled pending entries targeting `playlist_id` (excluding already-linked entries).
pub fn count_pending_for_playlist(entries: &[AmPendingSyncEntry], playlist_id: &str) -> usize {
    entries
        .iter()
        .filter(|e| e.targets_unlinked_playlist(playlist_id))
        .count()
}

/// Checks whether a pending track already appears in a real Apple Music cloud track list,
/// enforcing strict bidirectional `edition_tag_mask` + version parity, duration tolerance,
/// and non-wildcard artist matching (empty artist NEVER wildcard-matches arbitrary artists!).
pub fn pending_entry_matches_track(entry: &AmPendingSyncEntry, track: &AgentTrackInput) -> bool {
    if let Some(ref sid) = entry.synced_lib_id {
        if !sid.is_empty()
            && (track.id == *sid || track.catalog_id.as_deref() == Some(sid.as_str()))
        {
            return true;
        }
    }

    // Never match a synthetic pending track against itself
    if track.id.starts_with(AM_PENDING_ID_PREFIX)
        || track.audio_traits.iter().any(|t| t == "am-pending-sync")
    {
        return false;
    }

    // 1. Bidirectional edition-tag + version-flag parity
    if edition_tag_mask(&entry.title) != edition_tag_mask(&track.name)
        || extract_version_flags(&entry.title) != extract_version_flags(&track.name)
    {
        return false;
    }

    // 2. Title match (edition-preserving or exact normalized base with matching edition masks)
    let e_ep = normalize_edition_preserving_text(&entry.title);
    let t_ep = normalize_edition_preserving_text(&track.name);
    let e_base = normalize_match_text(&entry.title);
    let t_base = normalize_match_text(&track.name);
    if e_base.is_empty() || t_base.is_empty() {
        return false;
    }
    let exact_ep = e_ep == t_ep || e_ep.replace(' ', "") == t_ep.replace(' ', "");
    if !exact_ep && e_base != t_base {
        return false;
    }

    // 3. Artist match — NEVER wildcard-match empty artist against a populated artist!
    let ea = entry.artist.trim();
    let ta = track.artist_name.trim();
    match (ea.is_empty(), ta.is_empty()) {
        (false, false) => {
            if !artists_match(ea, ta) {
                return false;
            }
        }
        (true, true) => {
            if !exact_ep {
                return false;
            }
        }
        (true, false) | (false, true) => {
            return false;
        }
    }

    // 4. Duration tolerance when both durations are known
    if entry.duration_sec > 10.0 && track.duration_sec > 10.0 {
        if (entry.duration_sec - track.duration_sec).abs() > 12.0 {
            return false;
        }
    }

    true
}

/// Passively reconciles pending entries against freshly fetched Apple Music cloud tracks
/// (either a specific cloud playlist when `playlist_id_opt = Some(pid)`, or `Library -> Songs`
/// when `playlist_id_opt = None`). Clears ghost red dots & `同步歌单 (N)` counts automatically
/// when iCloud sync completes in the background, while preserving entries that still have
/// unlinked target playlists!
pub fn reconcile_pending_entries_with_cloud_tracks(
    entries: &mut Vec<AmPendingSyncEntry>,
    playlist_id_opt: Option<&str>,
    cloud_tracks: &[AgentTrackInput],
) -> usize {
    if cloud_tracks.is_empty() || entries.is_empty() {
        return 0;
    }
    if let Some(pid) = playlist_id_opt {
        if is_virtual_playlist_id(pid) {
            return 0;
        }
    }

    let mut reconciled_count = 0usize;
    let mut to_cleanup_paths: Vec<String> = Vec::new();

    for entry in entries.iter_mut() {
        if entry.status == AmSyncVerifyStatus::VerifiedSynced {
            continue;
        }

        match playlist_id_opt {
            Some(pid) => {
                if !entry.targets_unlinked_playlist(pid) {
                    continue;
                }
                if let Some(cloud_tr) = cloud_tracks
                    .iter()
                    .find(|tr| pending_entry_matches_track(entry, tr))
                {
                    entry.mark_playlist_linked(pid);
                    if entry.synced_lib_id.is_none() && !cloud_tr.id.trim().is_empty() {
                        entry.synced_lib_id = Some(cloud_tr.id.clone());
                    }
                    reconciled_count += 1;

                    if entry.all_cloud_playlists_linked() {
                        entry.status = AmSyncVerifyStatus::VerifiedSynced;
                        if !entry.staged_path.trim().is_empty() {
                            to_cleanup_paths.push(entry.staged_path.clone());
                            entry.staged_path.clear();
                        }
                    }
                }
            }
            None => {
                if let Some(cloud_tr) = cloud_tracks
                    .iter()
                    .find(|tr| pending_entry_matches_track(entry, tr))
                {
                    let mut changed = false;
                    if entry.synced_lib_id.is_none() && !cloud_tr.id.trim().is_empty() {
                        entry.synced_lib_id = Some(cloud_tr.id.clone());
                        changed = true;
                    }
                    if entry.all_cloud_playlists_linked() {
                        entry.status = AmSyncVerifyStatus::VerifiedSynced;
                        if !entry.staged_path.trim().is_empty() {
                            to_cleanup_paths.push(entry.staged_path.clone());
                            entry.staged_path.clear();
                        }
                        changed = true;
                    } else if entry.status == AmSyncVerifyStatus::PendingLocal {
                        entry.status = AmSyncVerifyStatus::LocalIngestedAwaitingCloud;
                        changed = true;
                    }
                    if changed {
                        reconciled_count += 1;
                    }
                }
            }
        }
    }

    entries.retain(|e| e.should_retain_in_ledger());
    for path in to_cleanup_paths {
        let _ = remove_staging_file_if_owned(&path);
    }
    reconciled_count
}

fn find_file_in_not_added_dir(
    auto_add_dir: &Path,
    target_filenames: &[String],
) -> Option<PathBuf> {
    if target_filenames.is_empty() {
        return None;
    }
    let lowered: Vec<String> = target_filenames
        .iter()
        .map(|f| f.to_ascii_lowercase())
        .collect();
    let stems: Vec<(String, String)> = target_filenames
        .iter()
        .filter_map(|f| {
            let p = Path::new(f);
            let st = p.file_stem()?.to_str()?.to_ascii_lowercase();
            let ex = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            (!st.is_empty()).then_some((st, ex))
        })
        .collect();

    fn walk_not_added(
        dir: &Path,
        depth: usize,
        lowered: &[String],
        stems: &[(String, String)],
    ) -> Option<PathBuf> {
        if depth > 3 {
            return None;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            return None;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if let Some(hit) = walk_not_added(&p, depth + 1, lowered, stems) {
                    return Some(hit);
                }
            } else if ft.is_file() {
                let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if lowered.iter().any(|t| *t == fname) {
                    return Some(p);
                }
                let fstem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let fext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                // Apple Music may append ` 1`, ` 2`, or ` (2)` when moving duplicate rejected files
                for (st, ex) in stems {
                    if fext == *ex
                        && (fstem == *st
                            || fstem
                                .strip_prefix(st.as_str())
                                .is_some_and(|rest| {
                                    let r = rest.trim();
                                    !r.is_empty()
                                        && (r.chars().all(|c| c.is_ascii_digit())
                                            || (r.starts_with('(')
                                                && r.ends_with(')')
                                                && r[1..r.len() - 1]
                                                    .chars()
                                                    .all(|c| c.is_ascii_digit())))
                                }))
                    {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    for sub in ["Not Added", "未添加", "未加入", "追加されませんでした"] {
        let dir = auto_add_dir.join(sub);
        if dir.is_dir() {
            if let Some(hit) = walk_not_added(&dir, 0, &lowered, &stems) {
                return Some(hit);
            }
        }
    }
    None
}

/// Checks whether a pending staged track has been ingested by Apple Music locally, is still
/// pending, or was REJECTED by Apple Music into `Automatically Add to Apple Music\Not Added`!
/// Takes a pre-fetched `media_items` snapshot (hoisted once per sync round, zero inner-loop disk walks).
pub fn check_local_am_media_ingested(
    entry: &AmPendingSyncEntry,
    media_items: &[DownloadedTrack],
    library_hint: Option<&str>,
) -> LocalIngestState {
    let auto_add_dir = resolve_am_auto_add_dir(library_hint);
    let staged = Path::new(entry.staged_path.trim());
    let staged_canon = if !entry.staged_path.trim().is_empty() {
        fs::canonicalize(staged).ok()
    } else {
        None
    };
    let auto_add_canon = fs::canonicalize(&auto_add_dir).ok();
    let staged_is_in_auto_add = staged_canon
        .as_ref()
        .zip(auto_add_canon.as_ref())
        .is_some_and(|(sc, ac)| sc.starts_with(ac))
        || (!entry.staged_path.trim().is_empty()
            && staged.parent().is_some_and(|par| par == auto_add_dir));

    // Candidate filenames that were handed off into `Automatically Add to Apple Music`
    let mut candidate_names: Vec<String> = Vec::new();
    if !entry.auto_add_filename.trim().is_empty() {
        candidate_names.push(entry.auto_add_filename.trim().to_string());
    }
    if staged_is_in_auto_add {
        if let Some(fname) = staged.file_name().and_then(|n| n.to_str()) {
            if !fname.is_empty() && !candidate_names.iter().any(|x| x.eq_ignore_ascii_case(fname)) {
                candidate_names.push(fname.to_string());
            }
        }
    }

    let handed_off_to_auto_add = !candidate_names.is_empty();
    let still_waiting_in_auto_add = candidate_names
        .iter()
        .any(|fname| auto_add_dir.join(fname).is_file());

    // 1. EXPLICIT `"Not Added"` rejection check BEFORE trusting disappearance from Auto-Add!
    if handed_off_to_auto_add && !still_waiting_in_auto_add {
        if let Some(rejected_path) = find_file_in_not_added_dir(&auto_add_dir, &candidate_names) {
            return LocalIngestState::RejectedNotAdded(format!(
                "被 Apple Music 拒收 (Not Added): {}",
                rejected_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("未知文件")
            ));
        }
    }

    // 2. Strict match against hoisted `Media\Music` snapshot (edition parity + min-len + Compilations)
    let nt_ep = normalize_edition_preserving_text(&entry.title);
    let nt_ep_compact = nt_ep.replace(' ', "");
    let nt_base = normalize_match_text(&entry.title);
    let entry_ed = edition_tag_mask(&entry.title);
    let entry_ver = extract_version_flags(&entry.title);

    if !nt_base.is_empty() {
        let entry_artist_trimmed = entry.artist.trim();
        let entry_album_norm = normalize_match_text(&entry.album);

        let matched_in_media = media_items.iter().any(|item| {
            if let Some(ref sc) = staged_canon {
                if fs::canonicalize(&item.path).ok().as_ref() == Some(sc) {
                    return false;
                }
            }
            if edition_tag_mask(&item.title) != entry_ed
                || extract_version_flags(&item.title) != entry_ver
            {
                return false;
            }
            let it_ep = normalize_edition_preserving_text(&item.title);
            let it_base = normalize_match_text(&item.title);
            if it_base.is_empty() {
                return false;
            }
            let exact_ep = it_ep == nt_ep || it_ep.replace(' ', "") == nt_ep_compact;
            let title_hit = if exact_ep || it_base == nt_base {
                true
            } else {
                // Only permit prefix containment for long Apple Music truncated filenames (>= 6 chars, >= 70% overlap)
                let min_len = it_base.chars().count().min(nt_base.chars().count());
                let max_len = it_base.chars().count().max(nt_base.chars().count()).max(1);
                min_len >= 6
                    && (min_len as f32 / max_len as f32) >= 0.70
                    && (it_base.starts_with(&nt_base) || nt_base.starts_with(&it_base))
            };
            if !title_hit {
                return false;
            }

            let is_compilation = item.artist.eq_ignore_ascii_case("Compilations")
                || item.artist == "合辑"
                || item.artist == "精选集"
                || item.artist == "本地缓存";

            if entry_artist_trimmed.is_empty() {
                exact_ep && nt_base.chars().count() >= 2
            } else if is_compilation {
                // Handle `Media\Music\Compilations\<Album>\<Track>` cleanly
                let item_alb_norm = normalize_match_text(&item.album);
                if !entry_album_norm.is_empty() && !item_alb_norm.is_empty() {
                    item_alb_norm == entry_album_norm
                        || item_alb_norm.contains(&entry_album_norm)
                        || entry_album_norm.contains(&item_alb_norm)
                } else {
                    exact_ep && handed_off_to_auto_add && !still_waiting_in_auto_add
                }
            } else {
                artists_match(entry_artist_trimmed, &item.artist)
            }
        });

        if matched_in_media {
            return LocalIngestState::Ingested;
        }
    }

    // 3. If the import copy was handed to `Automatically Add`, has vanished from `Automatically Add`,
    //    AND was NOT moved to `Not Added`, Apple Music consumed it (e.g. "Copy files" OFF or custom layout).
    if handed_off_to_auto_add && !still_waiting_in_auto_add {
        return LocalIngestState::Ingested;
    }

    LocalIngestState::Pending
}

pub fn pending_sync_store_path() -> PathBuf {
    app_data_root_dir().join("am_pending_sync.json")
}

pub fn load_pending_sync_entries() -> Vec<AmPendingSyncEntry> {
    let path = pending_sync_store_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut entries: Vec<AmPendingSyncEntry> = serde_json::from_str(&text).unwrap_or_default();
    entries.retain(|e| e.should_retain_in_ledger());
    for e in &mut entries {
        if !e.title.trim().is_empty() {
            e.id = make_pending_entry_key(&e.artist, &e.title);
        }
        if e.status == AmSyncVerifyStatus::Syncing {
            e.status = AmSyncVerifyStatus::PendingLocal;
        }
    }
    entries
}

pub fn save_pending_sync_entries(entries: &[AmPendingSyncEntry]) {
    let path = pending_sync_store_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let filtered: Vec<&AmPendingSyncEntry> = entries
        .iter()
        .filter(|e| e.should_retain_in_ledger())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&filtered) {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!("am_pending_sync.{seq}.tmp"));
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::remove_file(&path);
            let _ = fs::rename(&tmp, &path);
        }
    }
}

/// Builds a hybrid tracklist combining official Apple Music cloud tracks with pending
/// unsynced external/local tracks (deduplicated against tracks already synced in `base_tracks`
/// and excluding entries already linked to `playlist_id`).
/// For pure local virtual playlists (`am-virtual:*`), also retains `VerifiedSynced` tracks so
/// synced Apple Music tracks remain visible and playable inside virtual playlists!
pub fn merge_hybrid_tracks(
    base_tracks: &[AgentTrackInput],
    pending: &[AmPendingSyncEntry],
    playlist_id: Option<&str>,
) -> Vec<AgentTrackInput> {
    let mut out = base_tracks.to_vec();
    let is_virtual_view = playlist_id.is_some_and(is_virtual_playlist_id);
    for entry in pending {
        if is_virtual_view {
            let pid = playlist_id.unwrap();
            if !entry.targets_playlist(pid) {
                continue;
            }
        } else {
            if entry.status == AmSyncVerifyStatus::VerifiedSynced {
                continue;
            }
            if let Some(pid) = playlist_id {
                if !entry.targets_unlinked_playlist(pid) {
                    continue;
                }
            }
        }
        let already_in_cloud = base_tracks
            .iter()
            .any(|tr| pending_entry_matches_track(entry, tr));
        if !already_in_cloud {
            out.push(entry.to_hybrid_track());
        }
    }
    out
}

// ============================================================================
// 4C. Pure Local Virtual Playlists Ledger (Works Without Apple Music Token!)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualPlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub created_at_ms: u64,
}

pub fn make_virtual_playlist_id(name: &str) -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let norm = normalize_match_text(name);
    let slug: String = norm.chars().take(16).collect();
    if slug.is_empty() {
        format!("{VIRTUAL_PLAYLIST_ID_PREFIX}{now_ms}_{seq}")
    } else {
        format!("{VIRTUAL_PLAYLIST_ID_PREFIX}{slug}_{now_ms}_{seq}")
    }
}

pub fn virtual_playlists_store_path() -> PathBuf {
    app_data_root_dir().join("am_virtual_playlists.json")
}

pub fn load_virtual_playlists() -> Vec<VirtualPlaylist> {
    let path = virtual_playlists_store_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut list: Vec<VirtualPlaylist> = serde_json::from_str(&text).unwrap_or_default();
    list.retain(|p| !p.id.trim().is_empty() && !p.name.trim().is_empty());
    list
}

pub fn save_virtual_playlists(playlists: &[VirtualPlaylist]) {
    let path = virtual_playlists_store_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(playlists) {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!("am_virtual_playlists.{seq}.tmp"));
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::remove_file(&path);
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn create_virtual_playlist(
    playlists: &mut Vec<VirtualPlaylist>,
    name: &str,
) -> VirtualPlaylist {
    let clean_name = if name.trim().is_empty() {
        "本地虚拟歌单".to_string()
    } else {
        name.trim().to_string()
    };
    let created_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let vp = VirtualPlaylist {
        id: make_virtual_playlist_id(&clean_name),
        name: clean_name,
        created_at_ms,
    };
    playlists.push(vp.clone());
    vp
}

pub fn delete_virtual_playlist(
    playlists: &mut Vec<VirtualPlaylist>,
    entries: &mut Vec<AmPendingSyncEntry>,
    playlist_id: &str,
) -> bool {
    let before = playlists.len();
    playlists.retain(|p| p.id != playlist_id);
    for entry in entries.iter_mut() {
        entry.target_playlists.retain(|(p, _)| p != playlist_id);
        entry.linked_playlist_ids.retain(|p| p != playlist_id);
    }
    entries.retain(|e| e.should_retain_in_ledger());
    playlists.len() < before
}

// ============================================================================
// 5. Apple Music + NetEase Search Merger, Deduplicator & Overlap-Priority Ranker
// ============================================================================

fn extract_version_flags(title: &str) -> u16 {
    let low = title.to_ascii_lowercase();
    let mut flags = 0u16;
    if low.contains("live") || low.contains("现场") || low.contains("演唱会") {
        flags |= 1 << 0;
    }
    if low.contains("remix") || low.contains("混音") {
        flags |= 1 << 1;
    }
    if low.contains("dj") {
        flags |= 1 << 2;
    }
    if low.contains("伴奏")
        || low.contains("instrumental")
        || low.contains("karaoke")
        || low.contains("纯音乐")
    {
        flags |= 1 << 3;
    }
    if low.contains("翻唱") || low.contains("cover") {
        flags |= 1 << 4;
    }
    if low.contains("acoustic") || low.contains("木吉他") || low.contains("不插电") {
        flags |= 1 << 5;
    }
    if low.contains("demo") {
        flags |= 1 << 6;
    }
    if low.contains("piano") || low.contains("钢琴版") {
        flags |= 1 << 7;
    }
    flags
}

fn artists_match(a: &str, b: &str) -> bool {
    let na = normalize_match_text(a);
    let nb = normalize_match_text(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb || na.contains(&nb) || nb.contains(&na) {
        return true;
    }
    let pa: Vec<String> = a
        .split(&['/', ',', '&', '、', '，'][..])
        .map(normalize_match_text)
        .filter(|s| !s.is_empty())
        .collect();
    let pb: Vec<String> = b
        .split(&['/', ',', '&', '、', '，'][..])
        .map(normalize_match_text)
        .filter(|s| !s.is_empty())
        .collect();
    pa.iter()
        .any(|xa| pb.iter().any(|xb| xa == xb || xa.contains(xb) || xb.contains(xa)))
}

/// Returns `true` when an Apple Music song and a NetEase song represent the exact same recording
/// ("一致": same normalized base title, same version qualifiers, matching artist, compatible duration).
pub fn tracks_are_identical(am: &AgentTrackInput, ne: &AgentTrackInput) -> bool {
    let t_am = normalize_match_text(&am.name);
    let t_ne = normalize_match_text(&ne.name);
    if t_am.is_empty() || t_am != t_ne {
        return false;
    }
    if extract_version_flags(&am.name) != extract_version_flags(&ne.name) {
        return false;
    }
    if edition_tag_mask(&am.name) != edition_tag_mask(&ne.name) {
        return false;
    }
    let artist_ok = artists_match(&am.artist_name, &ne.artist_name);
    if !artist_ok {
        return false;
    }
    if am.duration_sec > 10.0 && ne.duration_sec > 10.0 {
        let diff = (am.duration_sec - ne.duration_sec).abs();
        if diff > 10.0 {
            return false;
        }
    }
    true
}

/// Returns `true` when an Apple Music song and a NetEase song are similar ("相似", e.g. same base
/// title with different version/artist/arrangement, or strong cross-match score).
pub fn tracks_are_similar(am: &AgentTrackInput, ne: &AgentTrackInput) -> bool {
    let t_am = normalize_match_text(&am.name);
    let t_ne = normalize_match_text(&ne.name);
    if !t_am.is_empty()
        && !t_ne.is_empty()
        && (t_am == t_ne || t_am.contains(&t_ne) || t_ne.contains(&t_am))
    {
        return true;
    }
    match_track_score(
        &am.name,
        &am.artist_name,
        am.duration_sec,
        &ne.name,
        &ne.artist_name,
        ne.duration_sec,
    ) >= 0.48
}

/// Computes query-to-track overlap relevance in `[0.0, 1.0]`.
pub fn query_overlap_score(query: &str, track: &AgentTrackInput) -> f32 {
    let nq = normalize_match_text(query);
    if nq.is_empty() {
        return 0.0;
    }
    let nt = normalize_match_text(&track.name);
    let na = normalize_match_text(&track.artist_name);
    let combined = format!("{nt}{na}");
    let combined_rev = format!("{na}{nt}");

    let mut score = if nt == nq {
        1.00f32
    } else if !combined.is_empty() && (combined == nq || combined_rev == nq) {
        0.97f32
    } else if !nt.is_empty() && nt.starts_with(&nq) {
        let ratio = (nq.chars().count() as f32) / (nt.chars().count().max(1) as f32);
        0.84 + 0.12 * ratio
    } else if !nt.is_empty() && nt.contains(&nq) {
        let ratio = (nq.chars().count() as f32) / (nt.chars().count().max(1) as f32);
        0.74 + 0.14 * ratio
    } else if !nt.is_empty() && nq.contains(&nt) {
        let ratio = (nt.chars().count() as f32) / (nq.chars().count().max(1) as f32);
        let artist_hit = !na.is_empty() && nq.contains(&na);
        if artist_hit {
            0.94
        } else {
            0.68 + 0.20 * ratio
        }
    } else if !na.is_empty() && (na == nq || na.contains(&nq) || nq.contains(&na)) {
        let ratio = (na.chars().count().min(nq.chars().count()) as f32)
            / (na.chars().count().max(nq.chars().count()).max(1) as f32);
        0.60 + 0.18 * ratio
    } else {
        let q_tokens: Vec<String> = query
            .split_whitespace()
            .map(normalize_match_text)
            .filter(|s| !s.is_empty())
            .collect();
        let token_ratio = if !q_tokens.is_empty() {
            let hits = q_tokens
                .iter()
                .filter(|tk| nt.contains(tk.as_str()) || na.contains(tk.as_str()))
                .count() as f32;
            hits / (q_tokens.len() as f32)
        } else {
            0.0
        };

        let q_chars: Vec<char> = nq.chars().collect();
        let t_set: HashSet<char> = nt.chars().collect();
        let c_set: HashSet<char> = combined.chars().collect();
        let t_hits = q_chars.iter().filter(|c| t_set.contains(c)).count() as f32;
        let c_hits = q_chars.iter().filter(|c| c_set.contains(c)).count() as f32;
        let q_len = q_chars.len().max(1) as f32;
        let char_ratio = (0.70 * (t_hits / q_len) + 0.30 * (c_hits / q_len)).min(1.0);
        (0.55 * token_ratio + 0.45 * char_ratio) * 0.72
    };

    let q_ver = extract_version_flags(query);
    let t_ver = extract_version_flags(&track.name);
    if q_ver != 0 {
        if (q_ver & t_ver) == q_ver {
            score = (score + 0.08).min(1.05);
        }
    } else if t_ver != 0 {
        let penalty = if (t_ver & ((1 << 2) | (1 << 3) | (1 << 4))) != 0 {
            0.14
        } else {
            0.05
        };
        score = (score - penalty).max(0.0);
    }

    score.clamp(0.0, 1.05)
}

/// Merges Apple Music and NetEase song search results for Apple Music source mode.
pub fn merge_am_and_netease_search_songs(
    query: &str,
    am_songs: Vec<AgentTrackInput>,
    ne_songs: Vec<AgentTrackInput>,
) -> Vec<AgentTrackInput> {
    if ne_songs.is_empty() {
        return am_songs;
    }
    if am_songs.is_empty() {
        return ne_songs;
    }

    let am_len = am_songs.len().max(1) as f32;
    let ne_len = ne_songs.len().max(1) as f32;

    let mut am_cross_matched = vec![false; am_songs.len()];
    let mut kept_ne: Vec<(usize, AgentTrackInput, Option<usize>)> = Vec::new();

    for (ne_idx, ne_tr) in ne_songs.into_iter().enumerate() {
        let mut identical_am_idx = None;
        let mut best_similar_am_idx = None;
        for (am_idx, am_tr) in am_songs.iter().enumerate() {
            if tracks_are_identical(am_tr, &ne_tr) {
                identical_am_idx = Some(am_idx);
                break;
            }
            if best_similar_am_idx.is_none() && tracks_are_similar(am_tr, &ne_tr) {
                best_similar_am_idx = Some(am_idx);
            }
        }
        if let Some(ai) = identical_am_idx {
            am_cross_matched[ai] = true;
            continue;
        }
        kept_ne.push((ne_idx, ne_tr, best_similar_am_idx));
    }

    #[derive(Clone)]
    struct RankedItem {
        track: AgentTrackInput,
        is_am: bool,
        overlap_score: f32,
        band: i32,
        orig_idx: usize,
    }

    let mut am_scores = Vec::with_capacity(am_songs.len());
    let mut ranked: Vec<RankedItem> = Vec::with_capacity(am_songs.len() + kept_ne.len());

    for (i, tr) in am_songs.into_iter().enumerate() {
        let base = query_overlap_score(query, &tr);
        let cross_bonus = if am_cross_matched[i] { 0.04 } else { 0.0 };
        let rank_tie = 0.025 * (1.0 - (i as f32) / am_len);
        let score = (base + cross_bonus + rank_tie).clamp(0.0, 1.15);
        am_scores.push(score);
        let band = (score * 10.0).floor() as i32;
        ranked.push(RankedItem {
            track: tr,
            is_am: true,
            overlap_score: score,
            band,
            orig_idx: i,
        });
    }

    for (ne_idx, tr, sim_am_idx) in kept_ne {
        let base = query_overlap_score(query, &tr);
        let rank_tie = 0.02 * (1.0 - (ne_idx as f32) / ne_len);
        let mut score = (base + rank_tie).clamp(0.0, 1.10);
        let mut band = (score * 10.0).floor() as i32;
        if let Some(ai) = sim_am_idx {
            let am_sc = am_scores[ai];
            let am_band = (am_sc * 10.0).floor() as i32;
            if band > am_band {
                band = am_band;
            }
            if score >= am_sc {
                score = (am_sc - 0.001).max(0.0);
            }
        }
        ranked.push(RankedItem {
            track: tr,
            is_am: false,
            overlap_score: score,
            band,
            orig_idx: ne_idx,
        });
    }

    ranked.sort_by(|a, b| {
        b.band
            .cmp(&a.band)
            .then_with(|| b.is_am.cmp(&a.is_am))
            .then_with(|| {
                b.overlap_score
                    .partial_cmp(&a.overlap_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.orig_idx.cmp(&b.orig_idx))
    });

    ranked.into_iter().take(24).map(|r| r.track).collect()
}

// ============================================================================
// 6. Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flac_streaminfo_reads_only_64_byte_head_of_multi_mb_file() {
        struct CountingReader<R> {
            inner: R,
            bytes_read: usize,
        }
        impl<R: std::io::Read> std::io::Read for CountingReader<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.bytes_read += n;
                Ok(n)
            }
        }

        // fLaC + last-block STREAMINFO header (len 34) + 44.1 kHz / 2 ch / 16-bit body
        let mut flac = Vec::with_capacity(4 * 1024 * 1024);
        flac.extend_from_slice(b"fLaC");
        flac.extend_from_slice(&[0x80, 0x00, 0x00, 34]);
        let mut si = [0u8; 34];
        si[0..2].copy_from_slice(&4096u16.to_be_bytes());
        si[2..4].copy_from_slice(&4096u16.to_be_bytes());
        // sample_rate(20) | channels-1(3) | bps-1(5) packed into bytes 10..13
        let packed: u32 = (44_100u32 << 12) | (1 << 9) | (15 << 4);
        si[10..14].copy_from_slice(&packed.to_be_bytes());
        flac.extend_from_slice(&si);
        flac.resize(4 * 1024 * 1024, 0xA5);

        let dir = std::env::temp_dir().join(format!(
            "amlight_flac_head_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(1)
        ));
        fs::create_dir_all(&dir).expect("create tmp dir");
        let path = dir.join("big.flac");
        fs::write(&path, &flac).expect("write synthetic flac");

        let expected = FlacStreamInfo {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
        };
        let mut reader = CountingReader {
            inner: fs::File::open(&path).expect("open flac"),
            bytes_read: 0,
        };
        let (head, n) = read_flac_head(&mut reader).expect("read head");
        assert_eq!(n, FLAC_STREAMINFO_HEAD_BYTES);
        assert!(reader.bytes_read <= 64, "read {} bytes", reader.bytes_read);
        assert_eq!(parse_flac_streaminfo(&head[..n]), Some(expected));
        assert_eq!(
            read_flac_streaminfo_from_path(&path).expect("path parse"),
            Some(expected)
        );

        // Truncated (< 42 bytes) and non-FLAC files parse to None without errors
        let short = dir.join("short.flac");
        fs::write(&short, &flac[..20]).expect("write short");
        assert_eq!(read_flac_streaminfo_from_path(&short).expect("short"), None);
        assert!(read_flac_streaminfo_from_path(&dir.join("missing.flac")).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    fn sample_entry(artist: &str, title: &str) -> AmPendingSyncEntry {
        AmPendingSyncEntry {
            id: make_pending_entry_key(artist, title),
            title: title.to_string(),
            artist: artist.to_string(),
            album: "叶惠美".to_string(),
            duration_sec: 269.0,
            artwork_url: None,
            staged_path: String::new(),
            source_track_id: String::new(),
            source_platform: "网易云音乐".to_string(),
            output_format: "ALAC (.m4a)".to_string(),
            target_playlists: vec![("p.pl_a".to_string(), "歌单 A".to_string())],
            linked_playlist_ids: Vec::new(),
            auto_add_filename: String::new(),
            pre_sync_existing_ids: Vec::new(),
            last_error: String::new(),
            added_at_unix: 1_700_000_000,
            status: AmSyncVerifyStatus::PendingLocal,
            synced_lib_id: None,
        }
    }

    fn sample_cloud_track(id: &str, artist: &str, title: &str, dur: f64) -> AgentTrackInput {
        AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: Some("library-songs".to_string()),
            name: title.to_string(),
            artist_name: artist.to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: dur,
            artwork_url: None,
            audio_traits: Vec::new(),
        }
    }

    #[test]
    fn edition_preserving_key_and_matching_prevent_live_studio_collision() {
        let k_studio = make_pending_entry_key("周杰伦", "晴天");
        let k_live = make_pending_entry_key("周杰伦", "晴天 (Live)");
        let k_live_fw = make_pending_entry_key("周杰伦", "晴天（Live）");
        let k_remix = make_pending_entry_key("周杰伦", "晴天 (Remix)");

        assert_ne!(k_studio, k_live, "studio and Live must have distinct ledger keys");
        assert_eq!(k_live, k_live_fw, "fullwidth and ASCII punctuation Live keys must fold identically");
        assert_ne!(k_live, k_remix, "Live and Remix must have distinct ledger keys");

        let mut ledger = Vec::new();
        let mut e1 = sample_entry("周杰伦", "晴天");
        e1.staged_path = "C:\\staging\\studio.m4a".to_string();
        let mut e2 = sample_entry("周杰伦", "晴天 (Live)");
        e2.duration_sec = 295.0;
        e2.staged_path = "C:\\staging\\live.m4a".to_string();
        upsert_pending_sync_entry(&mut ledger, e1.clone());
        upsert_pending_sync_entry(&mut ledger, e2.clone());
        assert_eq!(ledger.len(), 2, "upserting studio + Live must preserve BOTH entries");

        let cloud_studio = sample_cloud_track("i.100", "周杰伦", "晴天", 269.0);
        let cloud_live = sample_cloud_track("i.101", "周杰伦", "晴天 (Live)", 295.0);
        let cloud_other = sample_cloud_track("i.102", "其他艺人", "晴天", 269.0);

        assert!(pending_entry_matches_track(&e1, &cloud_studio));
        assert!(!pending_entry_matches_track(&e1, &cloud_live));
        assert!(!pending_entry_matches_track(&e2, &cloud_studio));
        assert!(pending_entry_matches_track(&e2, &cloud_live));

        // Duration mismatch > 12s rejects
        let cloud_studio_wrong_dur = sample_cloud_track("i.103", "周杰伦", "晴天", 190.0);
        assert!(!pending_entry_matches_track(&e1, &cloud_studio_wrong_dur));

        // Empty artist must NEVER wildcard-match an entry with an artist or vice versa
        let e_no_artist = sample_entry("", "晴天");
        assert!(!pending_entry_matches_track(&e_no_artist, &cloud_other));
        assert!(!pending_entry_matches_track(&e_no_artist, &cloud_studio));
    }

    #[test]
    fn hybrid_track_uses_am_pending_id_fixes_qq_catalog_id_and_prefers_staged_file() {
        // 1. QQ entry without staged file on disk -> keeps qq: ID, catalog_id MUST be None (never "qq:...")!
        let mut qq_entry = sample_entry("周杰伦", "晴天");
        qq_entry.source_track_id = "qq:002lzYCa14usQ5".to_string();
        qq_entry.staged_path = "C:\\nonexistent\\missing.m4a".to_string();
        let qq_tr = qq_entry.to_hybrid_track();
        assert_eq!(qq_tr.id, "qq:002lzYCa14usQ5");
        assert_eq!(qq_tr.catalog_id, None, "QQ hybrid track must NOT put qq: into catalog_id");
        assert_eq!(qq_tr.kind.as_deref(), Some("qq-song"));
        assert_eq!(
            pending_entry_key_from_track(&qq_tr).as_deref(),
            Some(qq_entry.id.as_str())
        );

        // 2. NetEase entry without staged file on disk -> fixes "ne:play-full" trait!
        let mut ne_entry = sample_entry("周杰伦", "夜曲");
        ne_entry.source_track_id = "ne:186016".to_string();
        let ne_tr = ne_entry.to_hybrid_track();
        assert_eq!(ne_tr.id, "ne:186016");
        assert_eq!(ne_tr.catalog_id.as_deref(), Some("186016"));
        assert!(ne_tr.audio_traits.iter().any(|t| t == "ne:play-full"));
        assert!(!ne_tr.audio_traits.iter().any(|t| t == "ne-play:full"));

        // 3. Local entry (no source_track_id) -> uses am-pending:<id>, NEVER local:!
        let local_entry = sample_entry("周杰伦", "稻香");
        let local_tr = local_entry.to_hybrid_track();
        assert!(local_tr.id.starts_with(AM_PENDING_ID_PREFIX));
        assert!(!local_tr.id.starts_with("local:"));

        // 4. When staged_path exists on disk, even ne:/qq: prefers am-pending:<id> for offline local ALAC playback!
        let tmp_file = am_staging_dir().join(format!("test_staged_{}.m4a", std::process::id()));
        fs::create_dir_all(tmp_file.parent().unwrap()).unwrap();
        fs::write(&tmp_file, b"fake_alac_audio_bytes").unwrap();
        qq_entry.staged_path = tmp_file.to_string_lossy().to_string();
        let staged_tr = qq_entry.to_hybrid_track();
        assert_eq!(staged_tr.id, format!("{AM_PENDING_ID_PREFIX}{}", qq_entry.id));
        assert!(staged_tr.audio_traits.iter().any(|t| t == "am-pending-local-file"));
        assert_eq!(
            resolve_pending_playable_path(&qq_entry),
            Some(tmp_file.clone())
        );
        let _ = fs::remove_file(&tmp_file);
    }

    #[test]
    fn not_added_rejection_detection_and_strict_media_matching() {
        let tmp_root = std::env::temp_dir().join(format!(
            "amlight_not_added_test_{}_{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let media_root = tmp_root.join("Media");
        let auto_add = media_root.join("Automatically Add to Apple Music");
        let not_added_ts = auto_add.join("Not Added").join("2026-12-01 13.40.00");
        fs::create_dir_all(&not_added_ts).unwrap();
        let lib_hint = media_root.to_string_lossy().to_string();

        // Confirm resolve_am_auto_add_dir works when hint ends in `Media`!
        assert_eq!(resolve_am_auto_add_dir(Some(&lib_hint)), auto_add);

        // Stage a real file inside `am_staging`, copy to Auto-Add via `copy_staged_files_to_am_auto_add`
        let staged = stage_file_into_am_staging(
            &{
                let p = tmp_root.join("src.m4a");
                fs::write(&p, b"fake_alac_payload_0123456789").unwrap();
                p
            },
            "周杰伦",
            "晴天",
            "m4a",
        )
        .unwrap();

        let mut entries = vec![{
            let mut e = sample_entry("周杰伦", "晴天");
            e.staged_path = staged.to_string_lossy().to_string();
            e
        }];

        // Before handoff -> Pending
        assert_eq!(
            check_local_am_media_ingested(&entries[0], &[], Some(&lib_hint)),
            LocalIngestState::Pending
        );

        let outcomes = copy_staged_files_to_am_auto_add(&mut entries, Some(&lib_hint)).unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].auto_add_path.is_file());
        assert!(staged.is_file(), "staging copy must remain intact after Auto-Add copy");

        // While sitting in Auto-Add -> Pending
        assert_eq!(
            check_local_am_media_ingested(&entries[0], &[], Some(&lib_hint)),
            LocalIngestState::Pending
        );

        // Unrelated Live version in Media/Music must NOT trigger false Ingested
        let wrong_edition = vec![DownloadedTrack {
            path: media_root.join("Music\\周杰伦\\演唱会\\01 晴天 (Live).m4a").to_string_lossy().to_string(),
            title: "晴天 (Live)".to_string(),
            artist: "周杰伦".to_string(),
            album: "演唱会".to_string(),
            complete: true,
            ..Default::default()
        }];
        assert_eq!(
            check_local_am_media_ingested(&entries[0], &wrong_edition, Some(&lib_hint)),
            LocalIngestState::Pending
        );

        // Simulate Apple Music REJECTING file into `Not Added\<timestamp>\`!
        let rejected_dest = not_added_ts.join(&entries[0].auto_add_filename);
        fs::rename(&outcomes[0].auto_add_path, &rejected_dest).unwrap();
        let state = check_local_am_media_ingested(&entries[0], &[], Some(&lib_hint));
        assert!(
            matches!(state, LocalIngestState::RejectedNotAdded(_)),
            "file moved to Not Added MUST return RejectedNotAdded, got {state:?}"
        );

        // Remove rejected file and test Compilations match in Media/Music -> Ingested!
        let _ = fs::remove_file(&rejected_dest);
        let comp_items = vec![DownloadedTrack {
            path: media_root.join("Music\\Compilations\\叶惠美\\03 晴天.m4a").to_string_lossy().to_string(),
            title: "晴天".to_string(),
            artist: "Compilations".to_string(),
            album: "叶惠美".to_string(),
            complete: true,
            ..Default::default()
        }];
        assert_eq!(
            check_local_am_media_ingested(&entries[0], &comp_items, Some(&lib_hint)),
            LocalIngestState::Ingested
        );

        let _ = remove_staging_file_if_owned(&entries[0].staged_path);
        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn partial_playlist_links_passive_reconciliation_and_safe_deletion() {
        let staging_file = stage_file_into_am_staging(
            &{
                let p = std::env::temp_dir().join(format!(
                    "amlight_part_src_{}.m4a",
                    TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                fs::write(&p, b"audio_payload_test_123456").unwrap();
                p
            },
            "周杰伦",
            "以父之名",
            "m4a",
        )
        .unwrap();

        let mut e = sample_entry("周杰伦", "以父之名");
        e.staged_path = staging_file.to_string_lossy().to_string();
        e.target_playlists = vec![
            ("p.pl_a".to_string(), "歌单 A".to_string()),
            ("p.pl_b".to_string(), "歌单 B".to_string()),
        ];

        let mut ledger = vec![e.clone()];
        assert!(add_target_playlist_to_pending_entry(&mut ledger, &e.id, "p.pl_c", "歌单 C"));
        assert_eq!(ledger[0].target_playlists.len(), 3);
        assert!(remove_pending_entry_from_playlist(&mut ledger, &e.id, "p.pl_c"));
        assert_eq!(ledger[0].target_playlists.len(), 2);

        // Passive reconciliation on playlist A marks ONLY p.pl_a linked — entry stays alive for p.pl_b!
        let cloud_a = vec![sample_cloud_track("i.cloud_99", "周杰伦", "以父之名", 269.0)];
        let rec1 = reconcile_pending_entries_with_cloud_tracks(&mut ledger, Some("p.pl_a"), &cloud_a);
        assert_eq!(rec1, 1);
        assert_eq!(ledger.len(), 1, "entry must persist while p.pl_b is still unlinked");
        assert_eq!(count_pending_for_playlist(&ledger, "p.pl_a"), 0);
        assert_eq!(count_pending_for_playlist(&ledger, "p.pl_b"), 1);
        assert!(staging_file.is_file(), "staging file must NOT be deleted before all playlists link");

        // Passive reconciliation on playlist B finishes all target links -> removes entry & cleans up staging file!
        let rec2 = reconcile_pending_entries_with_cloud_tracks(&mut ledger, Some("p.pl_b"), &cloud_a);
        assert_eq!(rec2, 1);
        assert!(ledger.is_empty(), "entry must clear once all cloud playlists are linked");
        assert!(!staging_file.exists(), "owned am_staging file must be cleaned up after full sync");

        // Safety check: delete_pending_entry MUST NEVER delete a file outside `am_staging`!
        let outside_file = std::env::temp_dir().join(format!(
            "amlight_outside_lib_{}.m4a",
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&outside_file, b"apple_music_library_original").unwrap();
        let mut e_out = sample_entry("周杰伦", "七里香");
        e_out.staged_path = outside_file.to_string_lossy().to_string();
        let mut ledger2 = vec![e_out.clone()];
        assert!(delete_pending_entry(&mut ledger2, &e_out.id));
        assert!(outside_file.is_file(), "must NEVER delete files outside am_staging_dir!");
        let _ = fs::remove_file(&outside_file);
    }

    #[test]
    fn virtual_playlists_ledger_persists_in_test_sandbox() {
        let mut vps = Vec::new();
        let vp = create_virtual_playlist(&mut vps, "离线歌单");
        assert!(is_virtual_playlist_id(&vp.id));
        save_virtual_playlists(&vps);
        let reloaded = load_virtual_playlists();
        assert!(reloaded.iter().any(|p| p.id == vp.id && p.name == "离线歌单"));

        let mut ledger = vec![{
            let mut e = sample_entry("周杰伦", "晴天");
            e.target_playlists = vec![(vp.id.clone(), vp.name.clone())];
            e
        }];
        assert!(delete_virtual_playlist(&mut vps, &mut ledger, &vp.id));
        assert!(ledger[0].target_playlists.is_empty());
        save_virtual_playlists(&vps);
    }

    #[test]
    fn embed_mp3_tags_strips_id3v24_footer_flag_cleanly() {
        let tmp_mp3 = std::env::temp_dir().join(format!(
            "amlight_id3v24_footer_{}.mp3",
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        // Build an ID3v2.4 tag with footer flag (0x10), 10-byte body, 10-byte "3DI" footer,
        // followed immediately by MP3 frame sync bytes 0xFF 0xFB 0x90 0x00!
        let mut raw = Vec::new();
        raw.extend_from_slice(b"ID3");
        raw.extend_from_slice(&[4, 0, 0x10]); // ID3v2.4.0 with footer flag!
        raw.extend_from_slice(&encode_syncsafe_u32(10));
        raw.extend_from_slice(&[0u8; 10]); // dummy body
        raw.extend_from_slice(b"3DI");
        raw.extend_from_slice(&[4, 0, 0x10, 0, 0, 0, 10]); // 10-byte footer
        let mp3_audio = [0xFF, 0xFB, 0x90, 0x00, 0xAA, 0xBB, 0xCC, 0xDD];
        raw.extend_from_slice(&mp3_audio);
        fs::write(&tmp_mp3, &raw).unwrap();

        embed_mp3_tags(
            &tmp_mp3,
            &AudioTagMetadata {
                title: "夜曲".to_string(),
                artist: "周杰伦".to_string(),
                album: "十一月的萧邦".to_string(),
                cover_bytes: None,
            },
        )
        .unwrap();

        let written = fs::read(&tmp_mp3).unwrap();
        assert_eq!(&written[..3], b"ID3");
        let new_sz = (((written[6] & 0x7F) as usize) << 21)
            | (((written[7] & 0x7F) as usize) << 14)
            | (((written[8] & 0x7F) as usize) << 7)
            | ((written[9] & 0x7F) as usize);
        let audio_slice = &written[10 + new_sz..];
        assert_eq!(
            audio_slice, &mp3_audio,
            "ID3v2.4 10-byte 3DI footer must be completely stripped before MP3 audio frames!"
        );
        let _ = fs::remove_file(&tmp_mp3);
    }

    #[test]
    fn local_mp3_wav_flac_upload_extracts_real_embedded_tags_and_duration() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_local_meta_import_{}",
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. MP3 with generic filename `track_04.mp3` but real ID3v2 tags + CBR 128kbps MP3 frames!
        let mp3_path = tmp_dir.join("track_04.mp3");
        {
            // 10 MPEG-1 Layer III 128kbps 44.1kHz stereo frames (each frame = 417 bytes, ~26.12ms each)
            let mut frames = Vec::new();
            for _ in 0..40 {
                frames.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
                frames.extend_from_slice(&vec![0u8; 413]);
            }
            fs::write(&mp3_path, &frames).unwrap();
            embed_mp3_tags(
                &mp3_path,
                &AudioTagMetadata {
                    title: "夜曲".to_string(),
                    artist: "周杰伦".to_string(),
                    album: "十一月的萧邦".to_string(),
                    cover_bytes: None,
                },
            )
            .unwrap();
        }
        let mp3_res = import_local_audio_file_to_am_library(&mp3_path, None).unwrap();
        assert_eq!(mp3_res.title, "夜曲", "must read real ID3 title instead of track_04");
        assert_eq!(mp3_res.artist, "周杰伦", "must read real ID3 artist");
        assert_eq!(mp3_res.album, "十一月的萧邦", "must read real ID3 album");
        assert!(mp3_res.duration_sec > 0.5, "must compute real MP3 duration, got {}", mp3_res.duration_sec);
        assert!(mp3_res.final_path.starts_with(am_staging_dir()));
        let _ = remove_staging_file_if_owned(&mp3_res.final_path.to_string_lossy());

        // 2. WAV with generic filename `rec_01.wav` + RIFF LIST/INFO tags + 1 second PCM audio
        let wav_path = tmp_dir.join("rec_01.wav");
        {
            let sample_rate: u32 = 44100;
            let channels: u16 = 2;
            let bits: u16 = 16;
            let byte_rate: u32 = sample_rate * (channels as u32) * (bits as u32 / 8);
            let block_align: u16 = channels * (bits / 8);
            let pcm_data = vec![0u8; byte_rate as usize]; // 1.0s exact

            let mut info_chunk = Vec::new();
            info_chunk.extend_from_slice(b"INFO");
            for (tag, val) in [
                (b"INAM", "稻香\0"),
                (b"IART", "周杰伦\0"),
                (b"IPRD", "魔杰座\0"),
            ] {
                let bytes = val.as_bytes();
                info_chunk.extend_from_slice(tag);
                info_chunk.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                info_chunk.extend_from_slice(bytes);
                if bytes.len() % 2 == 1 {
                    info_chunk.push(0);
                }
            }

            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&0u32.to_le_bytes()); // patched below
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
            wav.extend_from_slice(&channels.to_le_bytes());
            wav.extend_from_slice(&sample_rate.to_le_bytes());
            wav.extend_from_slice(&byte_rate.to_le_bytes());
            wav.extend_from_slice(&block_align.to_le_bytes());
            wav.extend_from_slice(&bits.to_le_bytes());
            wav.extend_from_slice(b"LIST");
            wav.extend_from_slice(&(info_chunk.len() as u32).to_le_bytes());
            wav.extend_from_slice(&info_chunk);
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&(pcm_data.len() as u32).to_le_bytes());
            wav.extend_from_slice(&pcm_data);
            let riff_sz = (wav.len() - 8) as u32;
            wav[4..8].copy_from_slice(&riff_sz.to_le_bytes());
            fs::write(&wav_path, &wav).unwrap();
        }
        let wav_res = import_local_audio_file_to_am_library(&wav_path, None).unwrap();
        assert_eq!(wav_res.title, "稻香");
        assert_eq!(wav_res.artist, "周杰伦");
        assert_eq!(wav_res.album, "魔杰座");
        assert!((wav_res.duration_sec - 1.0).abs() < 0.05);
        let _ = remove_staging_file_if_owned(&wav_res.final_path.to_string_lossy());

        // 3. FLAC metadata extraction (STREAMINFO total_samples + VORBIS_COMMENT)
        let flac_path = tmp_dir.join("raw_09.flac");
        {
            let mut flac = Vec::new();
            flac.extend_from_slice(b"fLaC");
            // STREAMINFO block (type 0, not last, len 34): 44100 Hz, 2 ch, 16-bit, 88200 samples = 2.0s
            flac.extend_from_slice(&[0x00, 0x00, 0x00, 34]);
            let mut si = [0u8; 34];
            let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36) | 88200u64;
            si[10..18].copy_from_slice(&packed.to_be_bytes());
            flac.extend_from_slice(&si);

            // VORBIS_COMMENT block (type 4, last = 0x84)
            let mut vc = Vec::new();
            vc.extend_from_slice(&6u32.to_le_bytes());
            vc.extend_from_slice(b"amtest");
            let comments = ["TITLE=七里香", "ARTIST=周杰伦", "ALBUM=七里香"];
            vc.extend_from_slice(&(comments.len() as u32).to_le_bytes());
            for c in comments {
                vc.extend_from_slice(&(c.len() as u32).to_le_bytes());
                vc.extend_from_slice(c.as_bytes());
            }
            let vc_len = vc.len();
            flac.push(0x84);
            flac.push(((vc_len >> 16) & 0xFF) as u8);
            flac.push(((vc_len >> 8) & 0xFF) as u8);
            flac.push((vc_len & 0xFF) as u8);
            flac.extend_from_slice(&vc);
            fs::write(&flac_path, &flac).unwrap();
        }
        let flac_meta = read_local_audio_metadata(&flac_path);
        assert_eq!(flac_meta.title, "七里香");
        assert_eq!(flac_meta.artist, "周杰伦");
        assert_eq!(flac_meta.album, "七里香");
        assert!((flac_meta.duration_sec - 2.0).abs() < 0.05);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn virtual_playlist_retains_verified_synced_am_tracks_across_sync_and_restart() {
        let vp_id = "am-virtual:persist_test_1";

        // 1. Apple Music catalog track inside virtual playlist (VerifiedSynced)
        let mut am_cat = sample_entry("周杰伦", "花海");
        am_cat.source_track_id = "1440857781".to_string();
        am_cat.synced_lib_id = Some("1440857781".to_string());
        am_cat.source_platform = "Apple Music".to_string();
        am_cat.target_playlists = vec![(vp_id.to_string(), "离线歌单".to_string())];
        am_cat.status = AmSyncVerifyStatus::VerifiedSynced;

        let am_cat_tr = am_cat.to_hybrid_track();
        assert_eq!(am_cat_tr.id, "1440857781");
        assert_eq!(am_cat_tr.catalog_id.as_deref(), Some("1440857781"));
        assert_eq!(am_cat_tr.kind.as_deref(), Some("songs"));
        assert!(!am_cat_tr.audio_traits.iter().any(|t| t == "am-pending-sync"));
        assert!(!am_cat_tr
            .audio_traits
            .iter()
            .any(|t| t.starts_with("am-pending-badge:")));
        assert_eq!(
            pending_entry_key_from_track(&am_cat_tr).as_deref(),
            Some(am_cat.id.as_str())
        );

        // 2. Apple Music library track (`i.*`) inside virtual playlist (VerifiedSynced)
        let mut am_lib = sample_entry("周杰伦", "兰亭序");
        am_lib.source_track_id = "ne:999".to_string();
        am_lib.synced_lib_id = Some("i.LibTrack777".to_string());
        am_lib.target_playlists = vec![(vp_id.to_string(), "离线歌单".to_string())];
        am_lib.status = AmSyncVerifyStatus::VerifiedSynced;

        let am_lib_tr = am_lib.to_hybrid_track();
        assert_eq!(am_lib_tr.id, "i.LibTrack777");
        assert_eq!(am_lib_tr.catalog_id.as_deref(), Some("i.LibTrack777"));
        assert_eq!(am_lib_tr.kind.as_deref(), Some("library-songs"));
        assert!(!am_lib_tr.audio_traits.iter().any(|t| t == "am-pending-sync"));

        // 3. Unsynced entry with an AM catalog ID (no staged file) still plays via AM, never errors as missing staged file
        let mut am_pending_id = sample_entry("周杰伦", "说好的幸福呢");
        am_pending_id.source_track_id = "1440857789".to_string();
        am_pending_id.target_playlists = vec![(vp_id.to_string(), "离线歌单".to_string())];
        am_pending_id.status = AmSyncVerifyStatus::PendingLocal;
        let am_pending_tr = am_pending_id.to_hybrid_track();
        assert_eq!(am_pending_tr.id, "1440857789");
        assert_eq!(am_pending_tr.kind.as_deref(), Some("songs"));
        assert!(am_pending_tr.audio_traits.iter().any(|t| t == "am-pending-sync"));

        // 4. Non-virtual VerifiedSynced entry must be pruned on save/load while virtual entries survive!
        let mut cloud_only_done = sample_entry("周杰伦", "退后");
        cloud_only_done.synced_lib_id = Some("i.CloudDone".to_string());
        cloud_only_done.target_playlists = vec![("p.cloud_1".to_string(), "云歌单".to_string())];
        cloud_only_done.linked_playlist_ids = vec!["p.cloud_1".to_string()];
        cloud_only_done.status = AmSyncVerifyStatus::VerifiedSynced;

        let mut ledger = vec![am_cat.clone(), am_lib.clone(), am_pending_id.clone(), cloud_only_done];

        // Virtual playlist merge shows ALL 3 virtual tracks; Library Songs merge shows ONLY the 1 unsynced track!
        let vp_merged = merge_hybrid_tracks(&[], &ledger, Some(vp_id));
        assert_eq!(vp_merged.len(), 3, "virtual playlist must include VerifiedSynced + Pending tracks");
        let lib_merged = merge_hybrid_tracks(&[], &ledger, None);
        assert_eq!(lib_merged.len(), 1, "Library Songs must NOT show VerifiedSynced virtual entries as pending");
        assert_eq!(count_pending_for_playlist(&ledger, vp_id), 1);

        // Passive cloud reconciliation transitions pending virtual track to VerifiedSynced WITHOUT deleting it!
        let cloud_match = vec![sample_cloud_track("i.SyncedHappy", "周杰伦", "说好的幸福呢", 269.0)];
        let rec = reconcile_pending_entries_with_cloud_tracks(&mut ledger, None, &cloud_match);
        assert_eq!(rec, 1);
        assert_eq!(
            count_pending_for_playlist(&ledger, vp_id),
            0,
            "red dot count clears once synced"
        );
        let vp_after_sync = merge_hybrid_tracks(&[], &ledger, Some(vp_id));
        assert_eq!(
            vp_after_sync.len(),
            3,
            "all 3 virtual playlist tracks must survive sync!"
        );
        assert!(vp_after_sync.iter().any(|t| t.id == "i.SyncedHappy" && t.kind.as_deref() == Some("library-songs")));

        // Persist and reload across simulated app restart!
        save_pending_sync_entries(&ledger);
        let reloaded = load_pending_sync_entries();
        assert_eq!(reloaded.len(), 3, "virtual VerifiedSynced tracks must survive restart while cloud-only VerifiedSynced prunes");
        assert!(reloaded.iter().all(|e| e.targets_playlist(vp_id)));

        // Removing the last virtual playlist from a VerifiedSynced entry prunes it cleanly
        let mut ledger_cleanup = reloaded;
        assert!(remove_pending_entry_from_playlist(&mut ledger_cleanup, &am_cat.id, vp_id));
        assert_eq!(ledger_cleanup.len(), 2);
        save_pending_sync_entries(&[]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn wait_child_with_timeout_completes_and_kills_stalled_process() {
        assert_eq!(FFMPEG_CONVERT_TIMEOUT, Duration::from_secs(120));

        // 1. Fast exiting child completes cleanly
        let mut fast = std::process::Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn fast cmd");
        let st = wait_child_with_timeout(&mut fast, Duration::from_secs(3), "ffmpeg 转码 ALAC")
            .expect("fast child should succeed");
        assert!(st.success());

        // 2. Stalled child exceeds short timeout -> killed and returns clear Chinese timeout error
        let mut slow = std::process::Command::new("ping.exe")
            .args(["-n", "10", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn slow ping");
        let started = std::time::Instant::now();
        let err = wait_child_with_timeout(&mut slow, Duration::from_millis(160), "ffmpeg 转码 ALAC")
            .expect_err("slow child must time out");
        assert!(err.contains("超时"), "expected Chinese timeout error, got: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout kill should return promptly"
        );
        assert!(
            slow.try_wait().ok().flatten().is_some(),
            "killed child must already be reaped"
        );
    }
}
