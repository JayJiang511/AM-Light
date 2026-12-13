use crate::am_agent::AgentTrackInput;
use crate::am_api::{
    cache_local_artwork_bytes, local_artwork_cache_exists, register_artwork_auth_header,
    EditorialItem, EditorialShelf, EditorialShelfKind,
};
use crate::backends::{LocalNasSource, LocalSourceKind, ResolvedAudioStream};
use crate::listen_together::md5_hex;
use crate::lyrics::{register_local_track_path, sync_local_track_paths};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

pub const LOCAL_AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "m4a", "aac", "alac", "mp4", "ogg", "oga", "opus", "wma", "m4b",
];

pub const LOCAL_LYRICS_EXTENSIONS: &[&str] = &["ttml", "yrc", "lrc"];

const LYRICS_SUBFOLDER_NAMES: &[&str] = &["lyrics", "lrc", "歌词", "歌詞"];
const MAX_EMBEDDED_LYRICS_TAG_BYTES: usize = 2 * 1024 * 1024;

const SIDECAR_ARTWORK_NAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "cover.webp",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "folder.webp",
    "front.jpg",
    "front.jpeg",
    "front.png",
    "front.webp",
    "album.jpg",
    "album.jpeg",
    "album.png",
    "album.webp",
    "artwork.jpg",
    "artwork.jpeg",
    "artwork.png",
    "artwork.webp",
    "albumart.jpg",
    "albumart.jpeg",
    "albumart.png",
    "albumart.webp",
];

const SIDECAR_ARTWORK_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];
const DISK_INDEX_VERSION: u32 = 3;
const LOCAL_COVER_CACHE_VERSION: u32 = 1;
const LOCAL_COVER_CACHE_MAX_ENTRIES: usize = 4_000;
const LOCAL_COVER_NEGATIVE_TTL_SECS: u64 = 24 * 3600;
const LOCAL_COVER_POSITIVE_TTL_SECS: u64 = 180 * 24 * 3600;
const LOCAL_COVER_TRANSIENT_COOLDOWN_SECS: u64 = 5 * 60;
const ONLINE_COVER_MATCH_THRESHOLD: f32 = 0.72;
const ONLINE_COVER_MATCH_NO_ARTIST_THRESHOLD: f32 = 0.74;
const ONLINE_COVER_ALBUM_MATCH_THRESHOLD: f32 = 0.80;

const MAX_LOCAL_SCAN_DEPTH: usize = 16;
const MAX_LOCAL_FILES_PER_SOURCE: usize = 20_000;
const MAX_WEBDAV_DEPTH: usize = 5;
const MAX_WEBDAV_FILES: usize = 2_000;
const MAX_EMBEDDED_ART_BYTES: usize = 12 * 1024 * 1024;
const MAX_TAG_READ_BYTES: usize = 16 * 1024 * 1024;
const SUBSONIC_API_VERSION: &str = "1.16.1";
const SUBSONIC_CLIENT_NAME: &str = "AM-Light";

static LOCAL_HTTP: Lazy<reqwest::Client> =
    Lazy::new(|| crate::http_client::local_nas().clone());

static SALT_COUNTER: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Public Data Structures (Contract with ui-integrator)
// ============================================================================

#[derive(Clone, Debug, Default)]
pub struct LocalCard {
    pub id: String,
    pub kind: String, // "local-album", "local-artist", "local-folder", "local-playlist", "subsonic-album", "subsonic-artist", "subsonic-playlist", "webdav-folder"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_albums: Vec<LocalCard>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalHomeBundle {
    pub shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub albums: Vec<LocalCard>,
    pub artists: Vec<LocalCard>,
    pub playlists: Vec<LocalCard>,
    pub folders: Vec<LocalCard>,
    pub songs: Vec<AgentTrackInput>,
    pub track_file_sizes: HashMap<String, u64>,
    pub track_folder_paths: HashMap<String, String>,
    pub summary_note: String,
}

#[derive(Clone, Debug, Default)]
pub struct LocalSearchResult {
    pub songs: Vec<AgentTrackInput>,
    pub albums: Vec<LocalCard>,
    pub artists: Vec<LocalCard>,
    pub playlists: Vec<LocalCard>,
}

/// Public lightweight metadata extracted from a local audio file (ID3v2/ID3v1, FLAC, MP4/M4A, WAV, AIFF, Ogg/Opus).
#[derive(Clone, Debug, Default)]
pub struct LocalAudioMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub artwork_url: Option<String>,
    pub audio_traits: Vec<String>,
}

// ============================================================================
// Internal Runtime State & Disk Index
// ============================================================================

#[derive(Clone, Debug, Default)]
struct TrackRecord {
    track: AgentTrackInput,
    source_id: String,
    source_kind: LocalSourceKind,
    file_ext: String,
    codec: String,
    bitrate_kbps: u32,
    sample_rate: u32,
    bit_depth: u32,
    track_number: Option<u32>,
    file_size_bytes: u64,
    mtime_secs: u64,
    folder_id: String,
    folder_name: String,
    folder_kind: String, // "local-folder" or "webdav-folder"
    album_from_tag: bool,
    local_path: Option<PathBuf>,
    webdav_url: Option<String>,
}

#[derive(Clone, Debug)]
struct PlaylistRecord {
    card: LocalCard,
    source_id: String,
    tracks: Vec<AgentTrackInput>,
}

#[derive(Clone, Debug)]
struct CachedSnapshot {
    sources_fingerprint: String,
    bundle: LocalHomeBundle,
    records: Vec<TrackRecord>,
    local_playlists: HashMap<String, PlaylistRecord>,
    album_tracks: HashMap<String, (LocalCard, Vec<usize>)>,
    artist_tracks: HashMap<String, (LocalCard, Vec<usize>, Vec<LocalCard>)>,
    folder_tracks: HashMap<String, (LocalCard, Vec<usize>)>,
    subsonic_albums_by_id: HashMap<String, LocalCard>,
    subsonic_artists_by_id: HashMap<String, LocalCard>,
    subsonic_playlists_by_id: HashMap<String, LocalCard>,
    subsonic_songs: Vec<AgentTrackInput>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DiskIndexFile {
    version: u32,
    entries: HashMap<String, DiskIndexEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DiskIndexEntry {
    #[serde(default)]
    file_size: u64,
    mtime_secs: u64,
    title: String,
    artist: String,
    album: String,
    track_number: Option<u32>,
    year: Option<String>,
    duration_sec: f64,
    sample_rate: u32,
    bit_depth: u32,
    bitrate_kbps: u32,
    codec: String,
    audio_traits: Vec<String>,
    artwork_url: Option<String>,
    #[serde(default)]
    album_from_tag: bool,
}

static LOCAL_TRACK_PATHS: Lazy<RwLock<HashMap<String, PathBuf>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));
static TRACK_RECORDS_BY_ID: Lazy<RwLock<HashMap<String, TrackRecord>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));
static LAST_SNAPSHOT: Lazy<RwLock<Option<Arc<CachedSnapshot>>>> = Lazy::new(|| RwLock::new(None));
static SNAPSHOT_SCAN_LOCK: Lazy<tokio::sync::Mutex<()>> =
    Lazy::new(|| tokio::sync::Mutex::new(()));

pub(crate) fn is_test_sandbox() -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var_os("AM_LIGHT_TEST_SANDBOX").is_some()
        || std::env::var_os("RUST_TEST_THREADS").is_some()
    {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()) {
            if parent.eq_ignore_ascii_case("deps") {
                return true;
            }
        }
    }
    false
}

fn local_disk_index_path() -> Option<PathBuf> {
    if is_test_sandbox() {
        return None;
    }
    crate::paths::local_library_index_path()
}

#[cfg(test)]
static TEST_LYRICS_DIR_OVERRIDE: Lazy<Mutex<Option<PathBuf>>> = Lazy::new(|| Mutex::new(None));

#[cfg(test)]
pub(crate) fn set_test_lyrics_library_dir_override(dir: Option<PathBuf>) {
    if let Ok(mut g) = TEST_LYRICS_DIR_OVERRIDE.lock() {
        *g = dir;
    }
}

/// Returns the default AM-Light local lyrics library directory (`%LOCALAPPDATA%\AMLight\lyrics`),
/// creating it lazily when needed (sandbox-isolated under tests).
pub fn default_lyrics_library_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Ok(g) = TEST_LYRICS_DIR_OVERRIDE.lock() {
        if let Some(ref custom) = *g {
            let _ = fs::create_dir_all(custom);
            return Some(custom.clone());
        }
    }
    if is_test_sandbox() {
        return None;
    }
    crate::paths::local_lyrics_library_dir()
}

fn is_lyrics_subfolder_name(name: &str) -> bool {
    let low = name.trim().to_lowercase();
    LYRICS_SUBFOLDER_NAMES.iter().any(|&n| n == low)
}

/// Discovers sibling/child `Lyrics/` / `LRC/` / `歌词/` folders inside enabled `LocalFolder` sources.
pub fn discover_lyrics_subfolders(sources: &[LocalNasSource]) -> Vec<PathBuf> {
    const MAX_DISCOVERY_DEPTH: usize = 3;
    const MAX_DIRS_PER_SOURCE: usize = 512;

    let mut out = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for src in sources {
        if !src.enabled || src.kind != LocalSourceKind::LocalFolder {
            continue;
        }
        let root = normalize_local_or_smb_path(&src.path_or_url);
        if !root.is_dir() {
            continue;
        }
        let max_depth = if src.recursive { MAX_DISCOVERY_DEPTH } else { 1 };
        let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
        let mut visited = 0usize;

        while let Some((dir, depth)) = stack.pop() {
            if visited >= MAX_DIRS_PER_SOURCE {
                break;
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if should_skip_dir_name(name) {
                    continue;
                }
                visited += 1;
                if is_lyrics_subfolder_name(name) {
                    let key = canonical_path_key(&path);
                    if seen_keys.insert(key) {
                        out.push(path);
                    }
                    continue;
                }
                if depth + 1 < max_depth && visited < MAX_DIRS_PER_SOURCE {
                    stack.push((path, depth + 1));
                }
            }
        }
    }

    out.sort();
    out
}

fn load_disk_index_from_path(path: &Path) -> DiskIndexFile {
    let Ok(text) = fs::read_to_string(path) else {
        return DiskIndexFile {
            version: DISK_INDEX_VERSION,
            entries: HashMap::new(),
        };
    };
    match serde_json::from_str::<DiskIndexFile>(&text) {
        Ok(idx) if idx.version == DISK_INDEX_VERSION => idx,
        _ => DiskIndexFile {
            version: DISK_INDEX_VERSION,
            entries: HashMap::new(),
        },
    }
}

fn save_disk_index_to_path(path: &Path, index: &DiskIndexFile) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string(index)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let seq = SALT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("local_library.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, json.as_bytes())?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(path);
            let res = fs::rename(&tmp, path);
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        }
    }
}

// ============================================================================
// Path, Source ID & Extension Helpers
// ============================================================================

fn normalize_local_or_smb_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"').trim();
    if let Some(rest) = trimmed
        .strip_prefix("smb://")
        .or_else(|| trimmed.strip_prefix("SMB://"))
    {
        let converted = rest.replace('/', "\\");
        return PathBuf::from(format!("\\\\{}", converted.trim_start_matches('\\')));
    }
    if trimmed.starts_with("//") {
        let converted = trimmed[2..].replace('/', "\\");
        return PathBuf::from(format!("\\\\{}", converted.trim_start_matches('\\')));
    }
    PathBuf::from(trimmed)
}

fn normalize_http_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    let replaced = if let Some(rest) = trimmed.strip_prefix("davs://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("dav://") {
        format!("http://{rest}")
    } else if !trimmed.contains("://") && !trimmed.is_empty() {
        format!("http://{trimmed}")
    } else {
        trimmed.to_string()
    };
    replaced.trim_end_matches('/').to_string()
}

fn canonical_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(ver) = raw.strip_prefix(r"\\?\") {
        ver.to_string()
    } else {
        raw.to_string()
    };
    let mut normalized = stripped.replace('/', "\\");
    // Preserve drive root `C:\` and UNC prefix `\\server\share`
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized.to_ascii_lowercase()
}

pub fn make_source_id(kind: LocalSourceKind, path_or_url: &str) -> String {
    let (prefix, norm) = match kind {
        LocalSourceKind::LocalFolder => (
            "local",
            canonical_path_key(&normalize_local_or_smb_path(path_or_url)),
        ),
        LocalSourceKind::SmbShare => (
            "smb",
            canonical_path_key(&normalize_local_or_smb_path(path_or_url)),
        ),
        LocalSourceKind::WebDav => (
            "webdav",
            normalize_http_base_url(path_or_url).to_ascii_lowercase(),
        ),
        LocalSourceKind::Subsonic => (
            "subsonic",
            normalize_subsonic_base_url(path_or_url).to_ascii_lowercase(),
        ),
    };
    let hash = md5_hex(format!("{prefix}|{norm}").as_bytes());
    format!("{prefix}-{}", &hash[..16])
}

fn make_local_track_id(path: &Path) -> String {
    let key = canonical_path_key(path);
    let hash = md5_hex(key.as_bytes());
    format!("local:{}", &hash[..20])
}

fn is_audio_extension(ext: &str) -> bool {
    let lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    LOCAL_AUDIO_EXTENSIONS.iter().any(|&e| e == lower)
}

fn path_ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn codec_from_ext(ext: &str) -> String {
    match ext.to_ascii_lowercase().as_str() {
        "flac" => "FLAC".to_string(),
        "alac" => "ALAC".to_string(),
        "wav" => "WAV".to_string(),
        "mp3" => "MP3".to_string(),
        "m4a" | "mp4" | "m4b" | "aac" => "AAC".to_string(),
        "ogg" | "oga" => "Vorbis".to_string(),
        "opus" => "Opus".to_string(),
        "wma" => "WMA".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

fn format_quality_label(
    prefix: &str,
    codec: &str,
    sample_rate: u32,
    bit_depth: u32,
    bitrate_kbps: u32,
) -> String {
    let upper = codec.to_ascii_uppercase();
    let is_lossless = matches!(upper.as_str(), "FLAC" | "ALAC" | "WAV" | "PCM");
    if is_lossless {
        if sample_rate > 0 && bit_depth > 0 {
            let khz = if sample_rate % 1000 == 0 {
                format!("{}kHz", sample_rate / 1000)
            } else {
                format!("{:.1}kHz", sample_rate as f64 / 1000.0)
            };
            if sample_rate > 48_000 || bit_depth >= 24 {
                return format!("{prefix} Hi-Res {upper} {bit_depth}bit/{khz}");
            }
            return format!("{prefix} 无损 {upper} {bit_depth}bit/{khz}");
        }
        return format!("{prefix} 无损 {upper}");
    }
    if bitrate_kbps > 0 {
        format!("{prefix} {upper} {bitrate_kbps}k")
    } else if !upper.is_empty() {
        format!("{prefix} {upper}")
    } else {
        prefix.to_string()
    }
}

fn register_local_path_and_lyrics(track_id: &str, path: &Path) {
    if let Ok(mut guard) = LOCAL_TRACK_PATHS.write() {
        guard.insert(track_id.to_string(), path.to_path_buf());
    }
    register_local_track_path(track_id, path.to_path_buf());
}

fn store_track_record(rec: &TrackRecord) {
    if let Ok(mut guard) = TRACK_RECORDS_BY_ID.write() {
        guard.insert(rec.track.id.clone(), rec.clone());
    }
}

pub fn find_local_track_path(track_id: &str) -> Option<PathBuf> {
    LOCAL_TRACK_PATHS
        .read()
        .ok()
        .and_then(|g| g.get(track_id).cloned())
}

/// Formats a track's file size in compact human-readable form matching the Local Music table:
/// `0` -> `"--"`, `< 1024` -> `"512B"`, `< 1 MiB` -> `"845K"`, `< 1 GiB` -> `"90.2M"`, `>= 1 GiB` -> `"1.25G"`.
pub fn format_file_size_mb(bytes: u64) -> String {
    if bytes == 0 {
        return "--".to_string();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        let k = (b / KB).round().max(1.0) as u64;
        format!("{k}K")
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1}M", b / MB)
    } else {
        format!("{:.2}G", b / GB)
    }
}

/// Parses a parent directory path from path-encoded track IDs such as `"local:D:\\Music\\Album\\01.flac"`.
/// Returns `None` for hash-only IDs (`"local:0123456789abcdef0123"`) or remote IDs.
pub fn extract_parent_folder_from_track_id(track_id: &str) -> Option<String> {
    let raw = track_id.strip_prefix("local:")?;
    if !raw.contains('\\') && !raw.contains('/') {
        return None;
    }
    let normalized = raw.replace('/', "\\");
    let p = Path::new(&normalized);
    let parent = p.parent()?.to_string_lossy().trim().to_string();
    if parent.is_empty() {
        None
    } else {
        Some(parent)
    }
}

/// Looks up a local/NAS track's cached file size in bytes (returns `None` if unknown/0).
pub fn find_local_track_file_size(track_id: &str) -> Option<u64> {
    if let Ok(guard) = TRACK_RECORDS_BY_ID.read() {
        if let Some(rec) = guard.get(track_id) {
            if rec.file_size_bytes > 0 {
                return Some(rec.file_size_bytes);
            }
        }
    }
    None
}

/// Looks up a local/NAS track's parent directory display path from runtime index or path-encoded ID.
pub fn find_local_track_folder_path(track_id: &str) -> Option<String> {
    if let Ok(guard) = TRACK_RECORDS_BY_ID.read() {
        if let Some(rec) = guard.get(track_id) {
            if let Some(parent) = rec.local_path.as_ref().and_then(|p| p.parent()) {
                let s = parent.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
            let fn_trim = rec.folder_name.trim();
            if !fn_trim.is_empty() {
                return Some(fn_trim.to_string());
            }
        }
    }
    if let Some(p) = find_local_track_path(track_id) {
        if let Some(parent) = p.parent() {
            let s = parent.to_string_lossy().trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    extract_parent_folder_from_track_id(track_id)
}

fn sources_fingerprint(sources: &[LocalNasSource]) -> String {
    let mut parts: Vec<String> = sources
        .iter()
        .filter(|s| s.enabled)
        .map(|s| {
            format!(
                "{}|{:?}|{}|{}|{}|{}",
                s.id,
                s.kind,
                s.path_or_url.trim(),
                s.username.trim(),
                s.recursive,
                s.name.trim()
            )
        })
        .collect();
    parts.sort();
    md5_hex(parts.join("\n").as_bytes())
}

fn source_display_name(source: &LocalNasSource) -> String {
    let n = source.name.trim();
    if !n.is_empty() {
        return n.to_string();
    }
    match source.kind {
        LocalSourceKind::LocalFolder | LocalSourceKind::SmbShare => {
            let p = normalize_local_or_smb_path(&source.path_or_url);
            p.file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| source.path_or_url.trim().to_string())
        }
        LocalSourceKind::WebDav | LocalSourceKind::Subsonic => {
            Url::parse(&normalize_http_base_url(&source.path_or_url))
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_string()))
                .unwrap_or_else(|| source.path_or_url.trim().to_string())
        }
    }
}

fn mtime_secs_from_meta(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn looks_like_image_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 16 {
        return false;
    }
    // JPEG
    if bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return true;
    }
    // PNG
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return true;
    }
    // GIF
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return true;
    }
    // WebP
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    // BMP
    if bytes.starts_with(b"BM") {
        return true;
    }
    false
}

/// Scans up to `max_scan` bytes for a known image magic header (JPEG/PNG/GIF/WebP/BMP).
/// Used as a resilient fallback when ID3v2 APIC/PIC taggers write malformed description terminators.
fn find_embedded_image_start(bytes: &[u8], max_scan: usize) -> Option<usize> {
    if bytes.len() < 16 {
        return None;
    }
    let limit = bytes.len().saturating_sub(16).min(max_scan);
    for i in 0..=limit {
        let s = &bytes[i..];
        if (s[0] == 0xFF && s[1] == 0xD8 && s[2] == 0xFF)
            || s.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
            || s.starts_with(b"GIF87a")
            || s.starts_with(b"GIF89a")
            || (&s[0..4] == b"RIFF" && &s[8..12] == b"WEBP")
        {
            return Some(i);
        }
    }
    None
}


mod api_and_watcher;
mod audio_tags;
mod cover_matching;
mod embedded_lyrics;
mod remote_sources;
#[cfg(test)]
mod tests;

pub use api_and_watcher::*;
pub use audio_tags::*;
pub use cover_matching::*;
pub use embedded_lyrics::*;
use remote_sources::*;
