use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const AMP_API_BASE: &str = "https://amp-api.music.apple.com/";
const WEB_ORIGIN: &str = "https://music.apple.com";
const OFFICIAL_AM_PFN: &str = "AppleInc.AppleMusicWin_nzyj5cx40ttqa";

static HTTP_CLIENT: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_api);

static HERO_ART_SEM: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(2));

static ARTWORK_SEM: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(6));

/// Bounded concurrency semaphore for `art_cache` NVMe/SATA reads so fast scrolling never
/// floods Tokio's blocking thread pool with 50-140 simultaneous NTFS `fs::read` calls.
static ART_DISK_READ_SEM: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(8));

/// Bounded concurrency semaphore for fire-and-forget `art_cache` disk writes so bursty artwork
/// caching never starves playback-control `spawn_blocking` threads.
static ART_WRITE_SEM: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(4));

pub const ART_CACHE_MAX_FILES: usize = 640;
pub const ART_CACHE_TARGET_FILES: usize = 440;
pub const ART_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const ART_CACHE_TARGET_BYTES: u64 = 48 * 1024 * 1024;
const ART_CACHE_PRUNE_WRITE_INTERVAL: u64 = 100;

static ART_CACHE_WRITE_COUNT: AtomicU64 = AtomicU64::new(0);
static ART_CACHE_PRUNE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static ART_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Atomically writes artwork bytes into `target` via a unique sibling `.tmp` file + `rename`
/// so readers never observe truncated/half-written covers.
pub fn write_artwork_cache_file_atomic(
    target: &std::path::Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    let seq = ART_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_extension(format!("img.{seq}.tmp"));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    match std::fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::remove_file(target);
            match std::fs::rename(&tmp, target) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(e)
                }
            }
        }
    }
}

/// Single-pass mtime-LRU pruner for `art_cache` enforcing BOTH file-count and total-byte caps
/// (`max_files` -> `target_files`, `max_bytes` -> `target_bytes`) while cleaning stale `.tmp` files.
/// Returns the number of deleted files.
pub fn prune_art_cache_dir(
    dir: &std::path::Path,
    max_files: usize,
    target_files: usize,
    max_bytes: u64,
    target_bytes: u64,
) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut entries: Vec<(std::path::PathBuf, SystemTime, u64)> = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut removed = 0usize;

    for e in rd.flatten() {
        let Ok(meta) = e.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let path = e.path();
        let mt = meta.modified().unwrap_or(UNIX_EPOCH);
        if path.extension().and_then(|x| x.to_str()) == Some("tmp") {
            let age_ok = now
                .duration_since(mt)
                .map(|d| d >= Duration::from_secs(60))
                .unwrap_or(false);
            if age_ok && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
            continue;
        }
        let len = meta.len();
        total_bytes = total_bytes.saturating_add(len);
        entries.push((path, mt, len));
    }

    if entries.len() > max_files || total_bytes > max_bytes {
        entries.sort_by_key(|(_, mt, _)| *mt);
        let mut remaining_files = entries.len();
        let mut remaining_bytes = total_bytes;
        for (p, _, len) in entries {
            if remaining_files <= target_files && remaining_bytes <= target_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
            remaining_files = remaining_files.saturating_sub(1);
            remaining_bytes = remaining_bytes.saturating_sub(len);
        }
    }

    removed
}

fn maybe_trigger_runtime_art_cache_prune(dir: std::path::PathBuf) {
    let writes = ART_CACHE_WRITE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if writes % ART_CACHE_PRUNE_WRITE_INTERVAL != 0 {
        return;
    }
    if ART_CACHE_PRUNE_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    tokio::task::spawn_blocking(move || {
        struct PruneGuard;
        impl Drop for PruneGuard {
            fn drop(&mut self) {
                ART_CACHE_PRUNE_IN_FLIGHT.store(false, Ordering::Release);
            }
        }
        let _guard = PruneGuard;
        let _ = prune_art_cache_dir(
            &dir,
            ART_CACHE_MAX_FILES,
            ART_CACHE_TARGET_FILES,
            ART_CACHE_MAX_BYTES,
            ART_CACHE_TARGET_BYTES,
        );
    });
}

static ART_DISK_DIR: Lazy<Option<std::path::PathBuf>> = Lazy::new(|| {
    let dir = crate::paths::art_cache_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    // Prune disk cache asynchronously off the Tokio worker thread using true mtime LRU!
    let prune_dir = dir.clone();
    let _ = std::thread::Builder::new()
        .name("am-art-cache-prune".to_string())
        .spawn(move || {
            let _ = prune_art_cache_dir(
                &prune_dir,
                ART_CACHE_MAX_FILES,
                ART_CACHE_TARGET_FILES,
                ART_CACHE_MAX_BYTES,
                ART_CACHE_TARGET_BYTES,
            );
        });
    Some(dir)
});

fn fnv1a_64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Default maximum number of pages to fetch for Apple Music playlists (100 pages * 100/page = 10,000 tracks).
pub const DEFAULT_PLAYLIST_MAX_PAGES: usize = 100;
/// Safe batch size for Apple Music library playlist write endpoints (`POST /v1/me/library/playlists` and `/tracks`).
pub const DEFAULT_LIBRARY_WRITE_BATCH: usize = 50;

pub use crate::viz_support::{artwork_canonical_stem, artwork_canonical_stem_ref};

fn is_apple_mzstatic_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(after_scheme) = rest else {
        return false;
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    host.eq_ignore_ascii_case("mzstatic.com")
        || host.to_ascii_lowercase().ends_with(".mzstatic.com")
}

/// Rewrites standard Apple Music `mzstatic.com` artwork URLs to `target_dim` (e.g. `1200` or
/// `1400`) for uncompressed Lyrics page covers while preserving crop suffixes (`bb`, `cc`, `sr`,
/// etc.) and file extensions (`.jpg`, `.webp`, `.png`).
///
/// Strictly leaves signed/generated query URLs (`?...`, `/gen/...`), `smtc://`, `file://`,
/// local/NAS URLs, and non-Apple providers (NetEase, QQ, Bilibili, Spotify) completely untouched.
pub fn upscale_apple_artwork_url_for_lyrics(url: &str, target_dim: u32) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() || target_dim == 0 {
        return trimmed.to_string();
    }
    if !is_apple_mzstatic_url(trimmed) || trimmed.contains('?') {
        return trimmed.to_string();
    }
    if trimmed.to_ascii_lowercase().contains("/gen/") {
        return trimmed.to_string();
    }
    let Some(slash) = trimmed.rfind('/') else {
        return trimmed.to_string();
    };
    let (prefix, tail) = trimmed.split_at(slash + 1);
    let dim = target_dim.clamp(64, 3000);

    // Handle unresolved Apple artwork templates like `/{w}x{h}bb.jpg` or `/{w}x{h}{c}.{f}`
    if let Some(rest) = tail.strip_prefix("{w}x{h}") {
        let mut suffix = rest.replace("{c}", "bb").replace("{f}", "jpg");
        if suffix.starts_with('.') {
            suffix = format!("bb{suffix}");
        }
        return format!("{prefix}{dim}x{dim}{suffix}");
    }

    let Some((w_str, rest)) = tail.split_once('x') else {
        return trimmed.to_string();
    };
    if w_str.is_empty() || w_str.len() > 4 || !w_str.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed.to_string();
    }
    let h_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if h_len == 0 || h_len > 4 {
        return trimmed.to_string();
    }
    let h_str = &rest[..h_len];
    let suffix = &rest[h_len..];
    if suffix.is_empty() || !suffix.contains('.') || suffix.starts_with("AM.") {
        return trimmed.to_string();
    }
    let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) else {
        return trimmed.to_string();
    };
    if !(16..=8192).contains(&w) || !(16..=8192).contains(&h) {
        return trimmed.to_string();
    }
    // Never downgrade an already higher-resolution URL
    if w.max(h) >= dim {
        return trimmed.to_string();
    }
    let (new_w, new_h) = if w == h {
        (dim, dim)
    } else if w > h {
        let nh = ((h as u64 * dim as u64 + (w as u64 / 2)) / w as u64).max(1) as u32;
        (dim, nh)
    } else {
        let nw = ((w as u64 * dim as u64 + (h as u64 / 2)) / h as u64).max(1) as u32;
        (nw, dim)
    };
    format!("{prefix}{new_w}x{new_h}{suffix}")
}

static ARTWORK_AUTH_HEADERS: Lazy<std::sync::RwLock<Vec<(String, String, String)>>> =
    Lazy::new(|| std::sync::RwLock::new(Vec::new()));

/// Registers an HTTP auth/custom header for artwork URLs matching `url_prefix` (e.g. WebDAV Basic Auth).
/// Deduplicates by `(url_prefix, header_name)` case-insensitively on header name so credential updates replace cleanly.
pub fn register_artwork_auth_header(url_prefix: &str, header_name: &str, header_value: &str) {
    let prefix = url_prefix.trim();
    let name = header_name.trim();
    if prefix.is_empty() || name.is_empty() {
        return;
    }
    if let Ok(mut list) = ARTWORK_AUTH_HEADERS.write() {
        if let Some(existing) = list
            .iter_mut()
            .find(|(p, n, _)| p == prefix && n.eq_ignore_ascii_case(name))
        {
            existing.2 = header_value.to_string();
        } else {
            list.push((prefix.to_string(), name.to_string(), header_value.to_string()));
        }
    }
}

fn sanitize_local_artwork_key(raw: &str) -> String {
    let t = raw.trim();
    if !t.is_empty()
        && t.len() <= 96
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        t.to_string()
    } else {
        format!("{:016x}", fnv1a_64(t))
    }
}

/// Caches embedded or sidecar local artwork bytes into the dedicated, never-LRU-pruned
/// `local_art_cache/{cache_key}.img` (skipping redundant writes if already present) and returns
/// `"local-art://{cache_key}"`.
pub fn cache_local_artwork_bytes(cache_key: &str, bytes: &[u8]) -> Option<String> {
    if bytes.len() < 16 {
        return None;
    }
    let dir = local_art_disk_dir()?;
    let safe_key = sanitize_local_artwork_key(cache_key);
    let target = dir.join(format!("{safe_key}.img"));
    let already_ok = std::fs::metadata(&target)
        .map(|m| m.is_file() && m.len() >= 16)
        .unwrap_or(false);
    if !already_ok {
        if write_artwork_cache_file_atomic(&target, bytes).is_err() {
            // Directory may have been removed at runtime: recreate once and retry.
            std::fs::create_dir_all(&dir).ok()?;
            write_artwork_cache_file_atomic(&target, bytes).ok()?;
        }
    }
    Some(format!("local-art://{safe_key}"))
}

/// Dedicated directory for embedded/sidecar local artwork (`local-art://` keys), isolated from the
/// HTTP `art_cache` so `prune_art_cache_dir`'s 640-file / 64 MiB LRU can never evict local covers.
/// Lives next to `art_cache` (same `paths` helper and test-sandbox override).
#[cfg(not(test))]
static LOCAL_ART_DISK_DIR: Lazy<Option<std::path::PathBuf>> = Lazy::new(|| {
    let dir = crate::paths::legacy_hyphen_local_root()?.join("local_art_cache");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
});

#[cfg(test)]
static TEST_LOCAL_ART_DIRS: Lazy<std::sync::Mutex<(Option<std::path::PathBuf>, Option<std::path::PathBuf>)>> =
    Lazy::new(|| std::sync::Mutex::new((None, None)));

/// Test-only: redirects `local_art_cache` (first) and the legacy `art_cache` fallback (second) into
/// `%TEMP%` sandboxes. `None` for local resolves to a per-process temp dir; `None` for legacy
/// disables the legacy fallback so tests never touch the real `%LOCALAPPDATA%` art cache.
#[cfg(test)]
pub(crate) fn set_test_local_art_dirs(
    local: Option<std::path::PathBuf>,
    legacy: Option<std::path::PathBuf>,
) {
    if let Ok(mut g) = TEST_LOCAL_ART_DIRS.lock() {
        *g = (local, legacy);
    }
}

#[cfg(not(test))]
fn local_art_disk_dir() -> Option<std::path::PathBuf> {
    LOCAL_ART_DISK_DIR.clone()
}

#[cfg(test)]
fn local_art_disk_dir() -> Option<std::path::PathBuf> {
    let dir = TEST_LOCAL_ART_DIRS
        .lock()
        .ok()
        .and_then(|g| g.0.clone())
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "amlight_local_art_cache_test_{}",
                std::process::id()
            ))
        });
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Legacy location of `local-art://` files (pre-isolation builds wrote them into `art_cache`).
#[cfg(not(test))]
fn legacy_local_art_disk_dir() -> Option<std::path::PathBuf> {
    ART_DISK_DIR.clone()
}

#[cfg(test)]
fn legacy_local_art_disk_dir() -> Option<std::path::PathBuf> {
    TEST_LOCAL_ART_DIRS.lock().ok().and_then(|g| g.1.clone())
}

#[inline]
fn local_art_file_ok(p: &std::path::Path) -> bool {
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.len() >= 16)
        .unwrap_or(false)
}

/// Returns `true` for keys produced by local embedded/sidecar artwork extraction (`emb-`, `dir-`,
/// `stem-`), used to recognise legacy local covers inside the shared HTTP `art_cache`.
fn is_local_art_key_prefix(key: &str) -> bool {
    key.starts_with("emb-") || key.starts_with("dir-") || key.starts_with("stem-")
}

/// Resolves the on-disk file for a `local-art://<key>`: `local_art_cache/` first, then legacy
/// `art_cache/` for backwards compatibility with caches written by older builds.
fn resolve_local_artwork_path(raw_key: &str) -> Option<std::path::PathBuf> {
    let file_name = format!("{}.img", sanitize_local_artwork_key(raw_key));
    let primary = local_art_disk_dir().map(|d| d.join(&file_name));
    if let Some(ref p) = primary {
        if local_art_file_ok(p) {
            return primary;
        }
    }
    if let Some(legacy) = legacy_local_art_disk_dir().map(|d| d.join(&file_name)) {
        if local_art_file_ok(&legacy) {
            return Some(legacy);
        }
    }
    primary
}

/// Returns the sanitized cache key of a `local-art://<key>` URL (`None` for any other URL).
pub fn local_artwork_url_cache_key(url: &str) -> Option<String> {
    url.trim()
        .strip_prefix("local-art://")
        .map(sanitize_local_artwork_key)
}

/// Returns `true` if a `local-art://<key>` cache file still exists and is non-empty on disk
/// (returns `true` for non-`local-art://` URLs so callers only re-extract broken local cache refs).
pub fn local_artwork_cache_exists(url: &str) -> bool {
    let Some(raw_key) = url.trim().strip_prefix("local-art://") else {
        return true;
    };
    resolve_local_artwork_path(raw_key).is_some_and(|p| local_art_file_ok(&p))
}

fn collect_local_art_keys(
    dir: &std::path::Path,
    legacy_only: bool,
    out: &mut std::collections::HashSet<String>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".img") else {
            continue;
        };
        if stem.is_empty() || (legacy_only && !is_local_art_key_prefix(stem)) {
            continue;
        }
        // `DirEntry::metadata` is served from the FindNextFileW record on Windows (no extra stat).
        if e.metadata().is_ok_and(|m| m.is_file() && m.len() >= 16) {
            out.insert(stem.to_string());
        }
    }
}

/// Builds the set of all valid (`>= 16` bytes) local artwork cache keys with a SINGLE `read_dir`
/// pass over `local_art_cache/` (plus one pass over legacy `art_cache/` for `emb-`/`dir-`/`stem-`
/// keys), so library scans check `local-art://` liveness in O(1) RAM instead of one `stat` per track.
pub fn snapshot_local_artwork_cache_keys() -> std::collections::HashSet<String> {
    let mut keys = std::collections::HashSet::new();
    if let Some(dir) = local_art_disk_dir() {
        collect_local_art_keys(&dir, false, &mut keys);
    }
    if let Some(legacy) = legacy_local_art_disk_dir() {
        collect_local_art_keys(&legacy, true, &mut keys);
    }
    keys
}

/// Deletes every `.img` in `local_art_cache/` whose key is not in `live_keys` (plus stale `.tmp`
/// leftovers older than 60s). Never touches the HTTP `art_cache`. Only call this when the caller
/// owns ALL live `local-art://` references (e.g. after a complete library scan). Returns the number
/// of deleted files.
pub fn prune_orphan_local_artwork_cache(live_keys: &std::collections::HashSet<String>) -> usize {
    let Some(dir) = local_art_disk_dir() else {
        return 0;
    };
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0usize;
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.ends_with(".tmp") {
            let stale = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|mt| now.duration_since(mt).ok())
                .is_some_and(|d| d >= Duration::from_secs(60));
            if stale && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
            continue;
        }
        let Some(stem) = name.strip_suffix(".img") else {
            continue;
        };
        if !live_keys.contains(stem) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Deletes only the `retired` keys (keys a scan previously referenced but no longer does) that are
/// absent from `live_keys`, inside `local_art_cache/` only. Safer than a full orphan sweep because
/// covers produced outside library scans (direct file opens, imports) are never candidates.
pub fn prune_retired_local_artwork_keys(
    retired: &std::collections::HashSet<String>,
    live_keys: &std::collections::HashSet<String>,
) -> usize {
    let Some(dir) = local_art_disk_dir() else {
        return 0;
    };
    let mut removed = 0usize;
    for key in retired {
        if live_keys.contains(key) {
            continue;
        }
        let safe_key = sanitize_local_artwork_key(key);
        if safe_key != *key {
            continue;
        }
        if std::fs::remove_file(dir.join(format!("{safe_key}.img"))).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &[u8]) -> bool {
    debug_assert!(prefix.is_ascii());
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix))
}

#[inline]
fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &[u8]) -> Option<&'a str> {
    if starts_with_ignore_ascii_case(s, prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn normalize_artwork_fetch_url(url: &str) -> String {
    let t = url.trim();
    if t.starts_with("//") && t.to_ascii_lowercase().contains("hdslb.com") {
        return format!("https:{t}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(t, b"http://") {
        if !rest.is_empty() {
            let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
            if host == "hdslb.com" || host.ends_with(".hdslb.com") {
                return format!("https://{rest}");
            }
        }
    }
    t.to_string()
}

fn parse_file_artwork_path(url: &str) -> Option<std::path::PathBuf> {
    let trimmed = url.trim();
    // Windows/SMB paths can legally contain `#` (e.g. `E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\bg.jpg`),
    // which `url::Url::parse` would otherwise truncate as a URL fragment.
    let parse_input: std::borrow::Cow<'_, str> =
        if starts_with_ignore_ascii_case(trimmed, b"file:") && trimmed.contains('#') {
            std::borrow::Cow::Owned(trimmed.replace('#', "%23"))
        } else {
            std::borrow::Cow::Borrowed(trimmed)
        };
    if let Ok(parsed) = url::Url::parse(parse_input.as_ref()) {
        if parsed.scheme().eq_ignore_ascii_case("file") && parsed.fragment().is_none() {
            if let Ok(pb) = parsed.to_file_path() {
                return Some(pb);
            }
        }
    }
    let rest = strip_prefix_ignore_ascii_case(trimmed, b"file://")?;
    let decoded = percent_decode_str(rest).decode_utf8_lossy().into_owned();
    let cleaned = if decoded.starts_with('/')
        && decoded.len() >= 3
        && decoded.as_bytes()[2] == b':'
    {
        decoded[1..].to_string()
    } else if !decoded.starts_with('/') && !decoded.starts_with('\\') && decoded.contains('/') {
        // UNC file://server/share/cover.jpg -> \\server\share\cover.jpg
        format!("\\\\{}", decoded.replace('/', "\\"))
    } else {
        decoded
    };
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(cleaned))
    }
}

/// Fetches album/playlist artwork bytes with bounded disk-read concurrency (`ART_DISK_READ_SEM(8)`),
/// atomic `.tmp -> rename` disk caching, periodic runtime LRU pruning (`640 files / 64 MiB`),
/// and immediate post-semaphore `art_epoch` cancellation checks to eliminate HOL blocking and
/// stale off-route downloads after page navigation.
/// When `epoch_guard` is `Some((epoch_atomic, expected_epoch))` and the atomic has moved past
/// `expected_epoch`, aborts immediately with `Err("CANCELLED".to_string())`.
pub async fn fetch_artwork_bytes_if_current(
    url: &str,
    high_priority: bool,
    epoch_guard: Option<(&AtomicU64, u64)>,
) -> Result<Vec<u8>, String> {
    let is_stale = || {
        epoch_guard.is_some_and(|(ep, want)| ep.load(Ordering::Acquire) != want)
    };
    if is_stale() {
        return Err("CANCELLED".to_string());
    }

    let trimmed_url = url.trim();

    // Fast-path 1: cached embedded/sidecar local artwork (`local-art://<cache_key>`), read from the
    // isolated `local_art_cache/` first with a legacy `art_cache/` fallback for older caches.
    if let Some(raw_key) = trimmed_url.strip_prefix("local-art://") {
        let file_name = format!("{}.img", sanitize_local_artwork_key(raw_key));
        let primary = local_art_disk_dir().map(|d| d.join(&file_name));
        let legacy = legacy_local_art_disk_dir().map(|d| d.join(&file_name));
        if primary.is_none() && legacy.is_none() {
            return Err("本地封面缓存目录不可用".to_string());
        }
        let disk_permit = ART_DISK_READ_SEM
            .acquire()
            .await
            .map_err(|e| format!("disk semaphore closed: {e}"))?;
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        let read_res = tokio::task::spawn_blocking(move || {
            for p in [primary, legacy].into_iter().flatten() {
                if let Ok(bytes) = std::fs::read(&p) {
                    if bytes.len() >= 16 {
                        return Some(bytes);
                    }
                }
            }
            None
        })
        .await;
        drop(disk_permit);
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        match read_res {
            Ok(Some(bytes)) => return Ok(bytes),
            _ => return Err("本地封面缓存缺失".to_string()),
        }
    }

    // Fast-path 2: direct local/SMB image (`file://...`)
    if starts_with_ignore_ascii_case(trimmed_url, b"file://") {
        let path = parse_file_artwork_path(trimmed_url)
            .ok_or_else(|| "无效的本地封面文件路径".to_string())?;
        let disk_permit = ART_DISK_READ_SEM
            .acquire()
            .await
            .map_err(|e| format!("disk semaphore closed: {e}"))?;
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        let read_res = tokio::task::spawn_blocking(move || std::fs::read(path)).await;
        drop(disk_permit);
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        match read_res {
            Ok(Ok(bytes)) if bytes.len() >= 16 => return Ok(bytes),
            Ok(Err(e)) => return Err(format!("读取本地封面失败: {e}")),
            _ => return Err("本地封面内容无效".to_string()),
        }
    }

    let effective_url = normalize_artwork_fetch_url(trimmed_url);

    let disk_path = ART_DISK_DIR
        .as_ref()
        .map(|d| d.join(format!("{:016x}.img", fnv1a_64(&effective_url))));

    // Check local NVMe disk cache FIRST behind bounded disk-read semaphore — NEVER block cache hits
    // behind slow network semaphore slots, and NEVER flood blocking pool with 100+ concurrent NTFS reads!
    if let Some(ref p) = disk_path {
        let disk_permit = ART_DISK_READ_SEM
            .acquire()
            .await
            .map_err(|e| format!("disk semaphore closed: {e}"))?;
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        let p_read = p.clone();
        let read_res = tokio::task::spawn_blocking(move || std::fs::read(p_read)).await;
        drop(disk_permit);
        if let Ok(Ok(cached)) = read_res {
            if cached.len() >= 16 {
                if is_stale() {
                    return Err("CANCELLED".to_string());
                }
                return Ok(cached);
            }
        }
    }

    if is_stale() {
        return Err("CANCELLED".to_string());
    }

    let sem = if high_priority {
        &*HERO_ART_SEM
    } else {
        &*ARTWORK_SEM
    };
    let _permit = sem
        .acquire()
        .await
        .map_err(|e| format!("semaphore closed: {e}"))?;

    // CRITICAL (P1-2): Re-check `art_epoch` IMMEDIATELY AFTER acquiring `ARTWORK_SEM(6)`!
    // Tasks queued before a page navigation drop their permit in <1us with ZERO HTTP traffic!
    if is_stale() {
        return Err("CANCELLED".to_string());
    }

    let referer = if effective_url.contains("hdslb.com")
        || effective_url.contains("bilibili.com")
        || effective_url.contains("biliimg.com")
        || effective_url.contains("bilivideo.com")
    {
        "https://www.bilibili.com".to_string()
    } else if effective_url.contains("126.net") || effective_url.contains("163.com") {
        "https://music.163.com/".to_string()
    } else if effective_url.contains("gtimg.cn") || effective_url.contains("qq.com") {
        "https://y.qq.com/".to_string()
    } else {
        format!("{WEB_ORIGIN}/")
    };

    let matched_auth_headers: Vec<(String, String)> = ARTWORK_AUTH_HEADERS
        .read()
        .map(|list| {
            list.iter()
                .filter(|(prefix, _, _)| {
                    effective_url.starts_with(prefix.as_str())
                        || trimmed_url.starts_with(prefix.as_str())
                })
                .map(|(_, k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();

    for attempt in 0..2 {
        if is_stale() {
            return Err("CANCELLED".to_string());
        }
        let mut req = HTTP_CLIENT
            .get(&effective_url)
            .timeout(Duration::from_secs(8))
            .header("Referer", &referer);
        for (h_name, h_val) in &matched_auth_headers {
            req = req.header(h_name.as_str(), h_val.as_str());
        }
        let res = req.send().await;
        match res {
            Ok(resp) if resp.status().is_success() => {
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("读取封面字节失败: {e}"))?;
                if bytes.len() >= 16 {
                    if let Some(p) = disk_path.clone() {
                        if let Ok(write_permit) = Lazy::force(&ART_WRITE_SEM).try_acquire() {
                            let wb = bytes.clone();
                            let dir_opt = ART_DISK_DIR.clone();
                            tokio::task::spawn_blocking(move || {
                                let _write_permit = write_permit;
                                let _ = write_artwork_cache_file_atomic(&p, &wb);
                            });
                            if let Some(d) = dir_opt {
                                maybe_trigger_runtime_art_cache_prune(d);
                            }
                        }
                    }
                    if is_stale() {
                        return Err("CANCELLED".to_string());
                    }
                    return Ok(bytes.to_vec());
                }
            }
            Ok(resp) if resp.status().as_u16() == 404 => {
                return Err("封面 HTTP 404".to_string());
            }
            _ => {
                if attempt == 0 {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
            }
        }
    }
    Err("获取封面超时或失败".to_string())
}

/// Fetches album/playlist artwork bytes using zero-RAM local NVMe disk cache + keep-alive TLS connection pool,
/// with a dedicated priority lane for hero/now-playing artwork so route switches never starve behind grid thumbnails.
pub async fn fetch_artwork_bytes(url: &str, high_priority: bool) -> Result<Vec<u8>, String> {
    fetch_artwork_bytes_if_current(url, high_priority, None).await
}

/// Async singleflight coordinator for Apple Music Developer Token fetches so concurrent cold-start
/// or 401-refresh callers share ONE JS bundle download instead of a 3-5x thundering herd.
pub struct DevTokenSingleflight {
    cache: Mutex<Option<CachedDevToken>>,
    fetch_lock: tokio::sync::Mutex<()>,
    refresh_gen: AtomicU64,
}

impl Default for DevTokenSingleflight {
    fn default() -> Self {
        Self::new()
    }
}

impl DevTokenSingleflight {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(None),
            fetch_lock: tokio::sync::Mutex::new(()),
            refresh_gen: AtomicU64::new(0),
        }
    }

    fn token_is_valid(tok: &CachedDevToken, now_secs: u64) -> bool {
        !tok.token.is_empty()
            && tok
                .exp
                .map(|exp| exp > now_secs.saturating_add(120))
                .unwrap_or(true)
    }

    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            *guard = None;
        }
    }

    pub fn get_cached(&self, now_secs: u64) -> Option<CachedDevToken> {
        self.cache
            .lock()
            .ok()
            .and_then(|g| g.as_ref().filter(|t| Self::token_is_valid(t, now_secs)).cloned())
    }

    pub fn put_cached(&self, tok: CachedDevToken) {
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(tok);
        }
        self.refresh_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns a valid cached token immediately, or serializes behind `fetch_lock` so only one
    /// concurrent caller executes `fetcher`; waiters reuse the freshly fetched token.
    pub async fn get_or_fetch<F, Fut>(
        &self,
        force_refresh: bool,
        now_secs: u64,
        fetcher: F,
    ) -> Result<CachedDevToken, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<CachedDevToken, String>>,
    {
        if !force_refresh {
            if let Some(tok) = self.get_cached(now_secs) {
                return Ok(tok);
            }
        }
        let gen_before = self.refresh_gen.load(Ordering::Acquire);
        let _sf_guard = self.fetch_lock.lock().await;
        if !force_refresh || self.refresh_gen.load(Ordering::Acquire) != gen_before {
            if let Some(tok) = self.get_cached(now_secs) {
                return Ok(tok);
            }
        }
        let tok = fetcher().await?;
        self.put_cached(tok.clone());
        Ok(tok)
    }
}

static DEV_TOKEN_SF: Lazy<DevTokenSingleflight> = Lazy::new(DevTokenSingleflight::new);

static JWT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}")
        .expect("valid JWT regex")
});

static SCRIPT_SRC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(/assets/index[^"'\s<>]+\.js)"#).expect("valid bundle script regex")
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedDevToken {
    pub token: String,
    pub kid: Option<String>,
    pub exp: Option<u64>,
}

fn dev_token_disk_path() -> Option<std::path::PathBuf> {
    crate::paths::dev_token_disk_path()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthVerifyResult {
    pub dev_token_ok: bool,
    pub dev_token_kid: Option<String>,
    pub dev_token_exp: Option<u64>,
    pub has_user_token: bool,
    pub normalized_token_len: usize,
    pub user_token_ok: bool,
    pub detected_storefront: Option<String>,
    pub subscription_active: Option<bool>,
    pub http_status: Option<u16>,
    pub message: String,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn decode_jwt_json(segment: &str) -> Option<Value> {
    let bytes = general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .or_else(|_| general_purpose::URL_SAFE.decode(segment))
        .ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

pub fn extract_best_dev_token(bundle_text: &str, now_secs: u64) -> Option<CachedDevToken> {
    let mut seen = HashSet::new();
    let mut best: Option<(i32, CachedDevToken)> = None;

    for m in JWT_RE.find_iter(bundle_text) {
        let token = m.as_str();
        if !seen.insert(token) {
            continue;
        }
        let mut parts = token.split('.');
        let Some(header_b64) = parts.next() else { continue };
        let Some(payload_b64) = parts.next() else { continue };
        let Some(_sig_b64) = parts.next() else { continue };
        if parts.next().is_some() {
            continue;
        }

        let Some(header) = decode_jwt_json(header_b64) else { continue };
        let Some(payload) = decode_jwt_json(payload_b64) else { continue };

        let exp = payload.get("exp").and_then(|v| v.as_u64());
        if let Some(exp_ts) = exp {
            if exp_ts <= now_secs.saturating_add(60) {
                continue;
            }
        }

        let mut score = 0;
        if payload.get("iss").and_then(|v| v.as_str()) == Some("AMPWebPlay") {
            score += 100;
        }
        let kid = header
            .get("kid")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if kid.as_deref() == Some("WebPlayKid") {
            score += 50;
        }
        if header.get("alg").and_then(|v| v.as_str()) == Some("ES256") {
            score += 20;
        }
        if header.get("typ").and_then(|v| v.as_str()) == Some("JWT") {
            score += 10;
        }
        if exp.is_some() {
            score += 5;
        }

        let candidate = CachedDevToken {
            token: token.to_string(),
            kid,
            exp,
        };

        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, candidate));
        }
    }

    best.map(|(_, tok)| tok)
}

/// Normalizes user input into a clean `Media-User-Token` header value.
/// Supports raw token, `media-user-token=...`, full HTTP `Cookie:` strings,
/// `Media-User-Token: ...` headers, surrounding quotes/newlines, and URL-encoding.
pub fn normalize_user_token(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut extracted = trimmed;

    // Handle pasted full Cookie string or semicolon/newline delimited pairs
    if trimmed.to_ascii_lowercase().contains("media-user-token") {
        for part in trimmed.split(|c| c == ';' || c == '\n' || c == '\r') {
            let seg = part.trim();
            if seg.is_empty() {
                continue;
            }
            // Strip optional "Cookie:" prefix on the first segment
            let seg = strip_prefix_ignore_ascii_case(seg, b"cookie:")
                .map(str::trim)
                .unwrap_or(seg);

            if let Some(pos) = seg.find(['=', ':']) {
                let (k, v) = seg.split_at(pos);
                let v = &v[1..];
                if k.trim().eq_ignore_ascii_case("media-user-token") {
                    extracted = v.trim();
                    break;
                }
            }
        }
    }

    let cleaned = extracted
        .trim()
        .trim_end_matches(';')
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim();

    if cleaned.is_empty() {
        return String::new();
    }

    let decoded = if cleaned.contains('%') {
        percent_decode_str(cleaned)
            .decode_utf8()
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| cleaned.to_string())
    } else {
        cleaned.to_string()
    };

    decoded
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
}

pub fn invalidate_dev_token_cache() {
    DEV_TOKEN_SF.invalidate();
    if let Some(p) = dev_token_disk_path() {
        let _ = std::fs::remove_file(p);
    }
}

pub async fn get_public_dev_token(
    force_refresh: bool,
    storefront_hint: Option<&str>,
) -> Result<CachedDevToken, String> {
    let now = now_unix_secs();
    let sf_hint_owned = storefront_hint.map(str::to_string);
    DEV_TOKEN_SF
        .get_or_fetch(force_refresh, now, move || async move {
            if !force_refresh {
                if let Some(p) = dev_token_disk_path() {
                    let disk_opt = tokio::task::spawn_blocking(move || {
                        let txt = std::fs::read_to_string(p).ok()?;
                        serde_json::from_str::<CachedDevToken>(&txt).ok()
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(disk_tok) = disk_opt {
                        if DevTokenSingleflight::token_is_valid(&disk_tok, now_unix_secs()) {
                            return Ok(disk_tok);
                        }
                    }
                }
            }

            let mut storefronts = Vec::new();
            if let Some(ref sf) = sf_hint_owned {
                let sf_clean = sf.trim().to_ascii_lowercase();
                if !sf_clean.is_empty() && sf_clean.chars().all(|c| c.is_ascii_alphanumeric()) {
                    storefronts.push(sf_clean);
                }
            }
            for fallback in ["cn", "us"] {
                if !storefronts.iter().any(|s| s == fallback) {
                    storefronts.push(fallback.to_string());
                }
            }

            let mut errors = Vec::new();
            for sf in storefronts {
                let page_url = format!("{WEB_ORIGIN}/{sf}/browse");
                let html = match HTTP_CLIENT.get(&page_url).send().await {
                    Ok(resp) if resp.status().is_success() => match resp.text().await {
                        Ok(t) => t,
                        Err(e) => {
                            errors.push(format!("{page_url}: 读取 HTML 失败 ({e})"));
                            continue;
                        }
                    },
                    Ok(resp) => {
                        errors.push(format!("{page_url}: HTTP {}", resp.status()));
                        continue;
                    }
                    Err(e) => {
                        errors.push(format!("{page_url}: 网络请求失败 ({e})"));
                        continue;
                    }
                };

                let mut bundle_paths = Vec::new();
                for cap in SCRIPT_SRC_RE.captures_iter(&html) {
                    let p = cap[1].to_string();
                    if !bundle_paths.contains(&p) {
                        bundle_paths.push(p);
                    }
                }

                if bundle_paths.is_empty() {
                    errors.push(format!("{page_url}: 未找到 index-*.js bundle"));
                    continue;
                }

                for bundle_path in bundle_paths {
                    let bundle_url = format!("{WEB_ORIGIN}{bundle_path}");
                    let js_text = match HTTP_CLIENT.get(&bundle_url).send().await {
                        Ok(resp) if resp.status().is_success() => match resp.text().await {
                            Ok(t) => t,
                            Err(e) => {
                                errors.push(format!("{bundle_url}: 读取 JS 失败 ({e})"));
                                continue;
                            }
                        },
                        Ok(resp) => {
                            errors.push(format!("{bundle_url}: HTTP {}", resp.status()));
                            continue;
                        }
                        Err(e) => {
                            errors.push(format!("{bundle_url}: 网络失败 ({e})"));
                            continue;
                        }
                    };

                    if let Some(tok) = extract_best_dev_token(&js_text, now_unix_secs()) {
                        if let Some(p) = dev_token_disk_path() {
                            if let Ok(json_str) = serde_json::to_string(&tok) {
                                tokio::task::spawn_blocking(move || {
                                    let _ = std::fs::write(p, json_str);
                                });
                            }
                        }
                        return Ok(tok);
                    }
                    errors.push(format!("{bundle_url}: bundle 中未匹配到有效 Developer JWT"));
                }
            }

            Err(format!(
                "获取 Apple Music Developer Token 失败: {}",
                errors.join(" | ")
            ))
        })
        .await
}

fn build_amp_url(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("API 路径不能为空".to_string());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        if trimmed.starts_with(AMP_API_BASE) {
            return Ok(trimmed.to_string());
        }
        return Err("仅允许请求 amp-api.music.apple.com 接口".to_string());
    }
    Ok(format!("{AMP_API_BASE}{}", trimmed.trim_start_matches('/')))
}

fn format_apple_api_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        if let Some(first) = json.get("errors").and_then(|e| e.as_array()).and_then(|a| a.first()) {
            let title = first.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let detail = first.get("detail").and_then(|v| v.as_str()).unwrap_or("");
            let combined = [title, detail]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" - ");
            if !combined.is_empty() {
                return format!("Apple Music API HTTP {} ({})", status.as_u16(), combined);
            }
        }
    }
    let snippet: String = body.trim().chars().take(180).collect();
    if snippet.is_empty() {
        format!("Apple Music API HTTP {}", status.as_u16())
    } else {
        format!("Apple Music API HTTP {}: {snippet}", status.as_u16())
    }
}

async fn send_amp_get(
    url: &str,
    dev_token: &str,
    user_token: Option<&str>,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut req = HTTP_CLIENT
        .get(url)
        .header("Authorization", format!("Bearer {dev_token}"))
        .header("Origin", WEB_ORIGIN)
        .header("Referer", format!("{WEB_ORIGIN}/"));

    if let Some(ut) = user_token {
        if !ut.is_empty() {
            req = req.header("Media-User-Token", ut);
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求 amp-api 失败: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取响应体失败: {e}"))?;
    Ok((status, body))
}

fn is_retryable_amp_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504)
}

pub async fn fetch_am_api(
    path: String,
    user_token: Option<String>,
    dev_token: Option<String>,
    storefront_hint: Option<String>,
) -> Result<Value, String> {
    let url = build_amp_url(&path)?;
    let normalized_user = user_token
        .as_deref()
        .map(normalize_user_token)
        .filter(|s| !s.is_empty());

    if url.contains("/v1/me/") && normalized_user.is_none() {
        return Err("此接口需要有效的 Media-User-Token，请先在设置中登录或粘贴 Cookie".to_string());
    }

    let custom_dev = dev_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut effective_dev = match &custom_dev {
        Some(t) => t.clone(),
        None => {
            get_public_dev_token(false, storefront_hint.as_deref())
                .await?
                .token
        }
    };

    let mut last_err: Option<String> = None;
    let mut refreshed_dev = false;
    let backoffs_ms = [250u64, 650];

    for attempt in 0..=backoffs_ms.len() {
        match send_amp_get(&url, &effective_dev, normalized_user.as_deref()).await {
            Ok((mut status, mut body)) => {
                // Retry once with refreshed public Developer Token on 401
                if status == reqwest::StatusCode::UNAUTHORIZED
                    && custom_dev.is_none()
                    && !refreshed_dev
                {
                    refreshed_dev = true;
                    invalidate_dev_token_cache();
                    if let Ok(fresh) = get_public_dev_token(true, storefront_hint.as_deref()).await
                    {
                        effective_dev = fresh.token;
                        if let Ok(retry) =
                            send_amp_get(&url, &effective_dev, normalized_user.as_deref()).await
                        {
                            status = retry.0;
                            body = retry.1;
                        }
                    }
                }

                if status.is_success() {
                    return serde_json::from_str::<Value>(&body)
                        .map_err(|e| format!("解析 Apple Music JSON 失败: {e}"));
                }

                let err_msg = format_apple_api_error(status, &body);
                if is_retryable_amp_status(status) && attempt < backoffs_ms.len() {
                    last_err = Some(err_msg);
                    tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
                    continue;
                }
                return Err(err_msg);
            }
            Err(e) => {
                if attempt < backoffs_ms.len() {
                    last_err = Some(e);
                    tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
                    continue;
                }
                return Err(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| "请求 amp-api 失败".to_string()))
}

/// Splits an AMP relative or absolute path into `(base_path_without_leading_slash, query_pairs)`.
fn split_amp_path_query(path: &str) -> (String, Vec<(String, String)>) {
    let trimmed = path.trim();
    let stripped = trimmed
        .strip_prefix(AMP_API_BASE)
        .unwrap_or(trimmed)
        .trim_start_matches('/');
    let Some((base, query)) = stripped.split_once('?') else {
        return (stripped.to_string(), Vec::new());
    };
    let pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|seg| match seg.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (seg.to_string(), String::new()),
        })
        .collect();
    (base.to_string(), pairs)
}

fn join_amp_path_query(base: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return base.to_string();
    }
    let q = pairs
        .iter()
        .map(|(k, v)| {
            if v.is_empty() {
                k.clone()
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{q}")
}

/// Extracts numeric `limit=...` from an AMP path if present and > 0.
pub fn parse_amp_limit(path: &str) -> Option<usize> {
    let (_, pairs) = split_amp_path_query(path);
    pairs
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("limit"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
}

/// Builds the next AMP API page path from Apple Music's `"next"` link while preserving important
/// query parameters (`limit`, `include`, `extend`, `l`, etc.) from `initial_path` that Apple's
/// pagination cursor frequently drops on page 2+, and guarding against Apple's library API quirk
/// where `"next"` omits the `/tracks` suffix.
pub fn build_next_amp_path(initial_path: &str, next_href: &str) -> String {
    let (init_base, init_pairs) = split_amp_path_query(initial_path);
    let (mut next_base, mut next_pairs) = split_amp_path_query(next_href);

    // Guard against known Apple Music library API bug where `next` drops `/tracks`
    // (e.g. `/v1/me/library/playlists/{id}?offset=100` instead of `.../tracks?offset=100`).
    if init_base.ends_with("/tracks") && !next_base.ends_with("/tracks") {
        let stripped_init = init_base.trim_end_matches("/tracks");
        if next_base.is_empty() || next_base == stripped_init {
            next_base = init_base.clone();
        }
    } else if next_base.is_empty() {
        next_base = init_base.clone();
    }

    for (k, v) in init_pairs {
        if k.eq_ignore_ascii_case("offset") {
            continue;
        }
        let already = next_pairs
            .iter()
            .any(|(nk, _)| nk.eq_ignore_ascii_case(&k));
        if !already {
            next_pairs.push((k, v));
        }
    }

    // Ensure `/tracks` endpoints always retain `limit=100` on page 2+ rather than dropping to Apple's default 25.
    if next_base.ends_with("/tracks")
        && !next_pairs
            .iter()
            .any(|(nk, _)| nk.eq_ignore_ascii_case("limit"))
    {
        next_pairs.push(("limit".to_string(), "100".to_string()));
    }

    join_amp_path_query(&next_base, &next_pairs)
}

/// Builds a stripped fallback path from Apple's raw `"next"` link keeping only `limit` and `l`
/// (dropping `include`/`extend`) in case an endpoint rejects extra query params with HTTP 400 on page 2+.
fn build_minimal_next_amp_path(initial_path: &str, next_href: &str) -> String {
    let (init_base, init_pairs) = split_amp_path_query(initial_path);
    let (mut next_base, mut next_pairs) = split_amp_path_query(next_href);
    if init_base.ends_with("/tracks") && !next_base.ends_with("/tracks") {
        let stripped_init = init_base.trim_end_matches("/tracks");
        if next_base.is_empty() || next_base == stripped_init {
            next_base = init_base;
        }
    } else if next_base.is_empty() {
        next_base = init_base;
    }
    for (k, v) in init_pairs {
        if k.eq_ignore_ascii_case("limit") || k.eq_ignore_ascii_case("l") {
            if !next_pairs.iter().any(|(nk, _)| nk.eq_ignore_ascii_case(&k)) {
                next_pairs.push((k, v));
            }
        }
    }
    join_amp_path_query(&next_base, &next_pairs)
}

/// Replaces or appends `offset={offset}` on an AMP path while preserving all other query params.
pub fn build_offset_amp_path(initial_path: &str, offset: usize) -> String {
    let (base, init_pairs) = split_amp_path_query(initial_path);
    let mut pairs: Vec<(String, String)> = init_pairs
        .into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("offset"))
        .collect();
    pairs.push(("offset".to_string(), offset.to_string()));
    join_amp_path_query(&base, &pairs)
}

/// Builds an offset-paginated path combining `initial_path` and Apple's `"next"` link (when present)
/// so both `initial_path`'s query params and any extra base/params from `next_href` are preserved.
pub fn build_offset_from_next_amp_path(
    initial_path: &str,
    next_href: Option<&str>,
    offset: usize,
) -> String {
    match next_href {
        Some(nh) if !nh.trim().is_empty() => {
            let merged = build_next_amp_path(initial_path, nh);
            build_offset_amp_path(&merged, offset)
        }
        _ => build_offset_amp_path(initial_path, offset),
    }
}

/// Extracts numeric `offset=...` from an Apple Music `"next"` link if present.
pub fn parse_next_offset(next_href: &str) -> Option<usize> {
    let (_, pairs) = split_amp_path_query(next_href);
    pairs
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("offset"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
}

fn page_fingerprint(items: &[Value]) -> Option<(usize, String, String)> {
    if items.is_empty() {
        return None;
    }
    let item_sig = |v: &Value| -> String {
        if let Some(id) = v.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return id.to_string();
        }
        let nm = v
            .pointer("/attributes/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let ar = v
            .pointer("/attributes/artistName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        format!("{nm}\x1f{ar}")
    };
    Some((
        items.len(),
        item_sig(items.first().unwrap()),
        item_sig(items.last().unwrap()),
    ))
}

fn push_amp_items(
    out: &mut Vec<Value>,
    seen_ids: &mut HashSet<String>,
    items: Vec<Value>,
    dedupe_by_id: bool,
) {
    for item in items {
        if dedupe_by_id {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                if !id.is_empty() && !seen_ids.insert(id.to_string()) {
                    continue;
                }
            }
        }
        out.push(item);
    }
}

async fn fetch_amp_page_with_400_fallback<F, Fut>(
    fetcher: &F,
    initial_path: &str,
    primary_path: &str,
    raw_next_href: Option<&str>,
) -> Result<Value, String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    match fetcher(primary_path.to_string()).await {
        Ok(json) => Ok(json),
        Err(err) => {
            if err.contains("HTTP 400") {
                if let Some(nh) = raw_next_href {
                    let minimal = build_minimal_next_amp_path(initial_path, nh);
                    if minimal != primary_path {
                        if let Ok(json) = fetcher(minimal).await {
                            return Ok(json);
                        }
                    }
                    let raw_clean = nh.trim().trim_start_matches('/').to_string();
                    if !raw_clean.is_empty() && raw_clean != primary_path {
                        if let Ok(json) = fetcher(raw_clean).await {
                            return Ok(json);
                        }
                    }
                }
            }
            Err(err)
        }
    }
}

async fn join_batch_up_to_4<F, Fut>(
    fetcher: &F,
    chunk: &[(usize, String)],
) -> Vec<(usize, String, Result<Value, String>)>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    match chunk {
        [] => Vec::new(),
        [(o0, p0)] => {
            let r0 = fetcher(p0.clone()).await;
            vec![(*o0, p0.clone(), r0)]
        }
        [(o0, p0), (o1, p1)] => {
            let (r0, r1) = tokio::join!(fetcher(p0.clone()), fetcher(p1.clone()));
            vec![(*o0, p0.clone(), r0), (*o1, p1.clone(), r1)]
        }
        [(o0, p0), (o1, p1), (o2, p2)] => {
            let (r0, r1, r2) =
                tokio::join!(fetcher(p0.clone()), fetcher(p1.clone()), fetcher(p2.clone()));
            vec![
                (*o0, p0.clone(), r0),
                (*o1, p1.clone(), r1),
                (*o2, p2.clone(), r2),
            ]
        }
        [(o0, p0), (o1, p1), (o2, p2), (o3, p3), ..] => {
            let (r0, r1, r2, r3) = tokio::join!(
                fetcher(p0.clone()),
                fetcher(p1.clone()),
                fetcher(p2.clone()),
                fetcher(p3.clone()),
            );
            vec![
                (*o0, p0.clone(), r0),
                (*o1, p1.clone(), r1),
                (*o2, p2.clone(), r2),
                (*o3, p3.clone(), r3),
            ]
        }
    }
}

/// Core Apple Music pagination engine decoupled from the network transport so both production
/// HTTP calls and offline unit tests exercise the exact same pagination, parallel fast-path,
/// partial-failure sequential recovery, implicit offset probing, and duplicate-page protection.
pub async fn paginate_am_pages_with_fetcher<F, Fut>(
    initial_path: &str,
    first_items: Vec<Value>,
    mut next_href: Option<String>,
    total_hint: Option<usize>,
    max_pages: usize,
    dedupe_by_id: bool,
    fetcher: F,
) -> Vec<Value>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let first_len = first_items.len();
    let mut out = Vec::with_capacity(
        total_hint
            .map(|t| t.min(first_len.max(100).saturating_mul(max_pages.max(1))))
            .unwrap_or(first_len),
    );
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_page_fps: HashSet<(usize, String, String)> = HashSet::new();
    if let Some(fp) = page_fingerprint(&first_items) {
        seen_page_fps.insert(fp);
    }
    push_amp_items(&mut out, &mut seen_ids, first_items, dedupe_by_id);

    let max_extra_pages = max_pages.saturating_sub(1);
    if max_extra_pages == 0 {
        return out;
    }

    let (init_base, _) = split_amp_path_query(initial_path);
    let requested_limit = parse_amp_limit(initial_path).unwrap_or(100);
    let mut effective_total = total_hint;
    let mut probing_implicit_offset = false;

    // Synthesize offset continuation when Apple omits `"next"` despite `meta.total > first_len`,
    // or when a `/tracks` page hits the full `limit` ceiling (e.g. 100 tracks) with no `meta.total`
    // (guards against Apple Music's known omitted-`next` bug on large playlists).
    if next_href.is_none() && first_len > 0 {
        if effective_total.is_some_and(|t| t > first_len) {
            next_href = Some(build_offset_amp_path(initial_path, first_len));
            probing_implicit_offset = true;
        } else if effective_total.is_none()
            && init_base.ends_with("/tracks")
            && first_len >= requested_limit
        {
            next_href = Some(build_offset_amp_path(initial_path, first_len));
            probing_implicit_offset = true;
        }
    }

    if next_href.is_none() {
        return out;
    }

    let mut pages_fetched = 0usize;
    let mut visited: HashSet<String> = HashSet::new();

    // Fast path: when Apple returns `meta.total` AND numeric `offset == first_len`, fetch pages 2..N
    // concurrently in ordered chunks of 4 over HTTP/2 keep-alive. On any partial batch failure,
    // NEVER discard `next_href` — seamlessly hand off the failed offset to the sequential recovery loop!
    if let (Some(total), Some(orig_nh)) = (effective_total, next_href.clone()) {
        if first_len > 0 && total > first_len {
            if let Some(next_off) = parse_next_offset(&orig_nh) {
                if next_off == first_len {
                    let mut offsets: Vec<(usize, String)> = Vec::new();
                    let mut off = first_len;
                    while off < total && offsets.len() < max_extra_pages {
                        let p = build_offset_from_next_amp_path(initial_path, Some(&orig_nh), off);
                        offsets.push((off, p));
                        off = off.saturating_add(first_len);
                    }
                    let mut last_page_next: Option<String> = None;
                    let mut recovery_next: Option<String> = None;
                    let mut stopped_early = false;
                    let mut batch_cache: HashMap<usize, Value> = HashMap::new();

                    for chunk in offsets.chunks(4) {
                        let results = join_batch_up_to_4(&fetcher, chunk).await;
                        for (idx_in_chunk, (o, p, res)) in results.into_iter().enumerate() {
                            if stopped_early {
                                if let Ok(ok_json) = res {
                                    batch_cache.insert(o, ok_json);
                                }
                                continue;
                            }
                            match res {
                                Ok(json) => {
                                    visited.insert(p);
                                    pages_fetched += 1;
                                    let items = json
                                        .get("data")
                                        .and_then(Value::as_array)
                                        .cloned()
                                        .unwrap_or_default();
                                    let got_empty = items.is_empty();
                                    let dup_page = page_fingerprint(&items)
                                        .is_some_and(|fp| !seen_page_fps.insert(fp));
                                    if got_empty || dup_page {
                                        last_page_next = None;
                                        recovery_next = None;
                                        stopped_early = true;
                                        continue;
                                    }
                                    push_amp_items(&mut out, &mut seen_ids, items, dedupe_by_id);
                                    last_page_next = json
                                        .get("next")
                                        .and_then(Value::as_str)
                                        .map(|s| s.to_string())
                                        .filter(|s| !s.trim().is_empty());
                                }
                                Err(err) => {
                                    // If a trailing page past actual playlist length returns 404 after
                                    // the prior page already had no `"next"`, treat as clean EOF.
                                    let clean_eof = err.contains("HTTP 404")
                                        && idx_in_chunk > 0
                                        && last_page_next.is_none();
                                    if clean_eof {
                                        last_page_next = None;
                                        recovery_next = None;
                                    } else {
                                        // Hand off the exact failed offset to sequential recovery loop
                                        // (which also handles HTTP 400 stripped-param fallback)!
                                        recovery_next = Some(
                                            last_page_next.take().unwrap_or_else(|| {
                                                build_offset_from_next_amp_path(
                                                    initial_path,
                                                    Some(&orig_nh),
                                                    o,
                                                )
                                            }),
                                        );
                                    }
                                    stopped_early = true;
                                }
                            }
                        }
                        if stopped_early {
                            break;
                        }
                    }

                    // If recovery_next is set and we already cached later pages from the same chunk,
                    // keep them ready for instant consumption once the single failed offset succeeds!
                    if recovery_next.is_some() {
                        next_href = recovery_next;
                    } else if stopped_early {
                        next_href = None;
                    } else {
                        next_href = last_page_next;
                    }

                    // Drain sequential loop with `batch_cache` reuse below
                    while pages_fetched < max_extra_pages {
                        let Some(nh) = next_href.take() else {
                            break;
                        };
                        let next_path = build_next_amp_path(initial_path, &nh);
                        if !visited.insert(next_path.clone()) {
                            break;
                        }
                        let cur_off = parse_next_offset(&next_path);
                        let res = if let Some(cached_json) =
                            cur_off.and_then(|co| batch_cache.remove(&co))
                        {
                            Ok(cached_json)
                        } else {
                            fetch_amp_page_with_400_fallback(
                                &fetcher,
                                initial_path,
                                &next_path,
                                Some(&nh),
                            )
                            .await
                        };
                        match res {
                            Ok(json) => {
                                pages_fetched += 1;
                                let items = json
                                    .get("data")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                if items.is_empty() {
                                    break;
                                }
                                if page_fingerprint(&items)
                                    .is_some_and(|fp| !seen_page_fps.insert(fp))
                                {
                                    break;
                                }
                                let page_len = items.len();
                                push_amp_items(&mut out, &mut seen_ids, items, dedupe_by_id);
                                if let Some(t) = json
                                    .pointer("/meta/total")
                                    .and_then(Value::as_u64)
                                    .map(|n| n as usize)
                                {
                                    effective_total = Some(effective_total.map_or(t, |e| e.max(t)));
                                }
                                let json_next = json
                                    .get("next")
                                    .and_then(Value::as_str)
                                    .map(|s| s.to_string())
                                    .filter(|s| !s.trim().is_empty());
                                if json_next.is_some() {
                                    next_href = json_next;
                                } else if let Some(co) = cur_off {
                                    let advance = co.saturating_add(page_len);
                                    if effective_total.is_some_and(|t| advance < t) {
                                        next_href = Some(build_offset_from_next_amp_path(
                                            initial_path,
                                            Some(&nh),
                                            advance,
                                        ));
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    return out;
                }
            }
        }
    }

    // Sequential `"next"` cursor & implicit-offset traversal (handles opaque cursors,
    // missing `meta.total`, omitted `"next"` at full-page ceiling, or overflow past `meta.total`)
    while pages_fetched < max_extra_pages {
        let Some(nh) = next_href.take() else {
            break;
        };
        let next_path = build_next_amp_path(initial_path, &nh);
        if !visited.insert(next_path.clone()) {
            break;
        }
        let cur_off = parse_next_offset(&next_path);
        match fetch_amp_page_with_400_fallback(&fetcher, initial_path, &next_path, Some(&nh)).await
        {
            Ok(json) => {
                pages_fetched += 1;
                let items = json
                    .get("data")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if items.is_empty() {
                    break;
                }
                if page_fingerprint(&items).is_some_and(|fp| !seen_page_fps.insert(fp)) {
                    break;
                }
                let page_len = items.len();
                push_amp_items(&mut out, &mut seen_ids, items, dedupe_by_id);
                if let Some(t) = json
                    .pointer("/meta/total")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                {
                    effective_total = Some(effective_total.map_or(t, |e| e.max(t)));
                }
                let json_next = json
                    .get("next")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
                    .filter(|s| !s.trim().is_empty());
                if json_next.is_some() {
                    next_href = json_next;
                } else if let Some(co) = cur_off {
                    let advance = co.saturating_add(page_len);
                    let more_by_total = effective_total.is_some_and(|t| advance < t);
                    let more_by_full_page = effective_total.is_none()
                        && (probing_implicit_offset || init_base.ends_with("/tracks"))
                        && page_len >= requested_limit;
                    if more_by_total || more_by_full_page {
                        probing_implicit_offset = true;
                        next_href = Some(build_offset_from_next_amp_path(
                            initial_path,
                            Some(&nh),
                            advance,
                        ));
                    }
                }
            }
            Err(_) => break,
        }
    }

    out
}

/// Follows remaining Apple Music API pages given page 1's `data`, optional `"next"` href,
/// and optional `meta.total` hint. Uses bounded 4-way parallel offset fetching when `meta.total`
/// and numeric `offset=` align, and safely falls back to sequential `"next"` traversal otherwise.
pub async fn fetch_am_remaining_pages(
    initial_path: &str,
    first_items: Vec<Value>,
    next_href: Option<String>,
    total_hint: Option<usize>,
    user_token: Option<String>,
    storefront_hint: Option<String>,
    max_pages: usize,
    dedupe_by_id: bool,
) -> Vec<Value> {
    paginate_am_pages_with_fetcher(
        initial_path,
        first_items,
        next_href,
        total_hint,
        max_pages,
        dedupe_by_id,
        move |p| {
            let ut = user_token.clone();
            let sf = storefront_hint.clone();
            async move { fetch_am_api(p, ut, None, sf).await }
        },
    )
    .await
}

/// Fetches all pages of an Apple Music API collection endpoint (`data` + `"next"` cursor),
/// preserving query parameters (`include`, `extend`, `limit`, `l`) across every page.
pub async fn fetch_am_paginated_data(
    initial_path: &str,
    user_token: Option<String>,
    storefront_hint: Option<String>,
    max_pages: usize,
    dedupe_by_id: bool,
) -> Result<Vec<Value>, String> {
    let first_json = fetch_am_api(
        initial_path.to_string(),
        user_token.clone(),
        None,
        storefront_hint.clone(),
    )
    .await?;
    let first_items = first_json
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let first_next = first_json
        .get("next")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty());
    let total_hint = first_json
        .pointer("/meta/total")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    Ok(fetch_am_remaining_pages(
        initial_path,
        first_items,
        first_next,
        total_hint,
        user_token,
        storefront_hint,
        max_pages,
        dedupe_by_id,
    )
    .await)
}

/// Fetches all tracks of an Apple Music catalog playlist or album given the container root JSON
/// (`data[0]` from `v1/catalog/{sf}/{kind}/{id}?include=tracks...`), transparently paginating
/// beyond Apple's 100-item inline relationship cap even when `relationships.tracks.next` is omitted.
pub async fn fetch_catalog_container_remaining_tracks(
    sf: &str,
    kind: &str,
    id: &str,
    root: &Value,
    user_token: Option<String>,
    max_pages: usize,
) -> Vec<Value> {
    let first_items = root
        .pointer("/relationships/tracks/data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tracks_next = root
        .pointer("/relationships/tracks/next")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty());
    let tracks_total = root
        .pointer("/relationships/tracks/meta/total")
        .and_then(Value::as_u64)
        .map(|n| n as usize);

    let needs_more = tracks_next.is_some()
        || tracks_total.is_some_and(|t| t > first_items.len())
        || (kind == "playlists" && first_items.len() >= 100);
    if !needs_more {
        return first_items;
    }

    let base_tracks_path =
        format!("v1/catalog/{sf}/{kind}/{id}/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN");
    fetch_am_remaining_pages(
        &base_tracks_path,
        first_items,
        tracks_next,
        tracks_total,
        user_token,
        Some(sf.to_string()),
        max_pages.max(1),
        false,
    )
    .await
}

/// Fetches all tracks of an Apple Music library playlist or library album across all pages
/// (`v1/me/library/{sub}/{id}/tracks?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN`),
/// transparently falling back to `v1/catalog/{sf}/{sub}/{catalog_id}/tracks` when the library
/// endpoint returns 404/empty (subscribed catalog playlists) or truncates a subscribed playlist at 100.
pub async fn fetch_library_container_tracks(
    sub: &str,
    id: &str,
    catalog_id_hint: Option<&str>,
    user_token: Option<String>,
    storefront: &str,
    max_pages: usize,
) -> Result<Vec<Value>, String> {
    let sf = if storefront.trim().is_empty() {
        "cn"
    } else {
        storefront.trim()
    };
    let tracks_path = format!(
        "v1/me/library/{sub}/{id}/tracks?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN"
    );
    let tr_res = fetch_am_paginated_data(
        &tracks_path,
        user_token.clone(),
        Some(sf.to_string()),
        max_pages.max(1),
        false,
    )
    .await;

    let mut items = match tr_res {
        Ok(v) => v,
        Err(err) => {
            if let Some(cid) = catalog_id_hint.map(str::trim).filter(|s| !s.is_empty()) {
                let cat_path = format!(
                    "v1/catalog/{sf}/{sub}/{cid}/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN"
                );
                match fetch_am_paginated_data(
                    &cat_path,
                    user_token.clone(),
                    Some(sf.to_string()),
                    max_pages.max(1),
                    false,
                )
                .await
                {
                    Ok(cat_items) => return Ok(cat_items),
                    Err(_) => return Err(err),
                }
            }
            return Err(err);
        }
    };

    // Subscribed catalog playlists occasionally return empty or truncate at 100 on the library endpoint;
    // cross-check the catalog endpoint when `catalog_id_hint` is known!
    if (items.is_empty() || (sub == "playlists" && items.len() == 100))
        && catalog_id_hint.is_some_and(|s| !s.trim().is_empty())
    {
        if let Some(cid) = catalog_id_hint.map(str::trim).filter(|s| !s.is_empty()) {
            let cat_path = format!(
                "v1/catalog/{sf}/{sub}/{cid}/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN"
            );
            if let Ok(cat_items) = fetch_am_paginated_data(
                &cat_path,
                user_token,
                Some(sf.to_string()),
                max_pages.max(1),
                false,
            )
            .await
            {
                if cat_items.len() > items.len() {
                    items = cat_items;
                }
            }
        }
    }

    Ok(items)
}

async fn send_amp_post(
    url: &str,
    dev_token: &str,
    user_token: &str,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut req = HTTP_CLIENT
        .post(url)
        .header("Authorization", format!("Bearer {dev_token}"))
        .header("Origin", WEB_ORIGIN)
        .header("Referer", format!("{WEB_ORIGIN}/"))
        .header("Content-Length", "0")
        .body("");
    if !user_token.trim().is_empty() {
        req = req.header("Media-User-Token", user_token.trim())
            .header("Music-User-Token", user_token.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求 amp-api 写入失败: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取响应失败: {e}"))?;
    Ok((status, body))
}

async fn send_amp_post_json(
    url: &str,
    dev_token: &str,
    user_token: &str,
    payload: &Value,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut req = HTTP_CLIENT
        .post(url)
        .header("Authorization", format!("Bearer {dev_token}"))
        .header("Origin", WEB_ORIGIN)
        .header("Referer", format!("{WEB_ORIGIN}/"))
        .header("Content-Type", "application/json")
        .json(payload);
    if !user_token.trim().is_empty() {
        req = req
            .header("Media-User-Token", user_token.trim())
            .header("Music-User-Token", user_token.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求 amp-api JSON 写入失败: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取响应失败: {e}"))?;
    Ok((status, body))
}

/// Sanitizes and partitions song IDs into ordered Apple Music library playlist write batches.
pub fn chunk_library_playlist_song_ids(song_ids: &[String], batch_size: usize) -> Vec<Vec<String>> {
    let step = batch_size.max(1);
    let clean: Vec<String> = song_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        })
        .collect();
    clean.chunks(step).map(|c| c.to_vec()).collect()
}

/// Creates a new cloud library playlist on Apple Music (`POST /v1/me/library/playlists`)
/// and optionally seeds it with matched catalog song IDs (chunked cleanly for arbitrarily large playlists).
pub async fn create_library_playlist(
    name: &str,
    description: &str,
    catalog_song_ids: &[String],
    user_token: Option<String>,
    storefront_hint: Option<String>,
) -> Result<String, String> {
    let normalized_user = user_token
        .as_deref()
        .map(normalize_user_token)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "创建 Apple Music 歌单需要有效的 Media-User-Token，请先在设置中登录 Apple Music 账号"
                .to_string()
        })?;

    let batches = chunk_library_playlist_song_ids(catalog_song_ids, DEFAULT_LIBRARY_WRITE_BATCH);
    let first_batch: Vec<Value> = batches
        .first()
        .map(|ids| {
            ids.iter()
                .map(|id| {
                    let ty = if id.starts_with("i.") {
                        "library-songs"
                    } else {
                        "songs"
                    };
                    serde_json::json!({ "id": id, "type": ty })
                })
                .collect()
        })
        .unwrap_or_default();

    let payload = if first_batch.is_empty() {
        serde_json::json!({
            "attributes": {
                "name": name.trim(),
                "description": description.trim(),
            }
        })
    } else {
        serde_json::json!({
            "attributes": {
                "name": name.trim(),
                "description": description.trim(),
            },
            "relationships": {
                "tracks": { "data": first_batch }
            }
        })
    };

    let url = format!("{AMP_API_BASE}v1/me/library/playlists");
    let dev = get_public_dev_token(false, storefront_hint.as_deref()).await?;
    let (mut status, mut body) = send_amp_post_json(&url, &dev.token, &normalized_user, &payload).await?;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        invalidate_dev_token_cache();
        if let Ok(fresh) = get_public_dev_token(true, storefront_hint.as_deref()).await {
            let retry = send_amp_post_json(&url, &fresh.token, &normalized_user, &payload).await?;
            status = retry.0;
            body = retry.1;
        }
    }
    if !status.is_success() {
        return Err(format_apple_api_error(status, &body));
    }

    let playlist_id = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|j| j.pointer("/data/0/id").and_then(Value::as_str).map(|s| s.to_string()))
        .unwrap_or_default();

    if !playlist_id.is_empty() && batches.len() > 1 {
        let remaining: Vec<String> = batches[1..].iter().flatten().cloned().collect();
        add_tracks_to_library_playlist_internal(
            &playlist_id,
            &remaining,
            Some(normalized_user),
            storefront_hint,
            true,
        )
        .await?;
    }

    Ok(playlist_id)
}

async fn add_tracks_to_library_playlist_internal(
    playlist_id: &str,
    song_ids: &[String],
    user_token: Option<String>,
    storefront_hint: Option<String>,
    retry_404_after_create: bool,
) -> Result<(), String> {
    let normalized_user = user_token
        .as_deref()
        .map(normalize_user_token)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "添加到 Apple Music 歌单需要有效的 Media-User-Token，请先在设置中登录绑定 Cookie"
                .to_string()
        })?;
    let pid = playlist_id.trim();
    if pid.is_empty() {
        return Err("无效的目标歌单 ID".to_string());
    }
    let batches = chunk_library_playlist_song_ids(song_ids, DEFAULT_LIBRARY_WRITE_BATCH);
    if batches.is_empty() {
        return Err("没有可添加的有效歌曲 ID".to_string());
    }
    let url = format!("{AMP_API_BASE}v1/me/library/playlists/{pid}/tracks");
    let mut dev_tok = get_public_dev_token(false, storefront_hint.as_deref())
        .await?
        .token;
    let backoffs_ms = [350u64, 800, 1500];

    for (batch_idx, chunk) in batches.iter().enumerate() {
        if batch_idx > 0 {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        let items: Vec<Value> = chunk
            .iter()
            .map(|id| {
                let ty = if id.starts_with("i.") {
                    "library-songs"
                } else {
                    "songs"
                };
                serde_json::json!({ "id": id, "type": ty })
            })
            .collect();
        let payload = serde_json::json!({ "data": items });
        let mut refreshed_dev = false;

        for attempt in 0..=backoffs_ms.len() {
            match send_amp_post_json(&url, &dev_tok, &normalized_user, &payload).await {
                Ok((mut status, mut body)) => {
                    if status == reqwest::StatusCode::UNAUTHORIZED && !refreshed_dev {
                        refreshed_dev = true;
                        invalidate_dev_token_cache();
                        if let Ok(fresh) =
                            get_public_dev_token(true, storefront_hint.as_deref()).await
                        {
                            dev_tok = fresh.token;
                            if let Ok(retry) =
                                send_amp_post_json(&url, &dev_tok, &normalized_user, &payload).await
                            {
                                status = retry.0;
                                body = retry.1;
                            }
                        }
                    }
                    if status.is_success() {
                        break;
                    }
                    let should_retry = is_retryable_amp_status(status)
                        || (retry_404_after_create && status == reqwest::StatusCode::NOT_FOUND);
                    if should_retry && attempt < backoffs_ms.len() {
                        tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
                        continue;
                    }
                    return Err(format_apple_api_error(status, &body));
                }
                Err(e) => {
                    if attempt < backoffs_ms.len() {
                        tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

/// Appends catalog/library tracks to an existing Apple Music cloud library playlist
/// (`POST /v1/me/library/playlists/{playlist_id}/tracks`), automatically chunking large lists.
pub async fn add_tracks_to_library_playlist(
    playlist_id: &str,
    song_ids: &[String],
    user_token: Option<String>,
    storefront_hint: Option<String>,
) -> Result<(), String> {
    add_tracks_to_library_playlist_internal(playlist_id, song_ids, user_token, storefront_hint, false)
        .await
}

fn artist_name_looks_like_tribute_or_cover(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.contains("翻唱")
        || lower.contains("伴奏")
        || lower.contains("致敬")
        || lower.contains("卡拉ok")
        || lower.contains("钢琴版")
        || lower.contains("純音樂")
        || lower.contains("纯音乐")
    {
        return true;
    }
    let is_tribute_tok = |t: &str| {
        matches!(
            t,
            "tribute"
                | "cover"
                | "covers"
                | "karaoke"
                | "instrumental"
                | "lullaby"
                | "ringtone"
                | "soundalike"
        )
    };
    let mut tok = String::new();
    for ch in name.chars() {
        let folded = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if folded.is_ascii_alphanumeric() {
            tok.push(folded.to_ascii_lowercase());
        } else if !tok.is_empty() {
            if is_tribute_tok(&tok) {
                return true;
            }
            tok.clear();
        }
    }
    !tok.is_empty() && is_tribute_tok(&tok)
}

fn artist_exact_fold_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        let folded = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            '\u{2018}' | '\u{2019}' | '\u{2032}' | '\u{02BC}' | '`' => '\'',
            _ => ch,
        };
        if folded.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        for lc in folded.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn artist_resolve_query_chain(artist_name: &str) -> Vec<String> {
    let clean = artist_name.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    let mut queries = vec![clean.to_string()];
    let parsed = crate::backends::split_artist_names(clean, None);
    if let Some(first) = parsed.first() {
        if !first.eq_ignore_ascii_case(clean) {
            queries.push(first.clone());
        }
    }
    queries
}

fn select_best_resolved_artist_candidate<'a>(
    arr: &'a [Value],
    want_name: &str,
) -> Option<&'a Value> {
    let want_trimmed = want_name.trim();
    if want_trimmed.is_empty() || arr.is_empty() {
        return None;
    }
    let want_exact = artist_exact_fold_key(want_trimmed);
    let want_ed = crate::backends::normalize_edition_preserving_text(want_trimmed);
    let want_norm = crate::backends::normalize_match_text(want_trimmed);
    let want_is_tribute = artist_name_looks_like_tribute_or_cover(want_trimmed);

    let cand_name_of = |n: &'a Value| -> Option<&'a str> {
        n.pointer("/attributes/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };

    // Tier 1: Strict case/width/apostrophe-folded exact match (preserves symbols and
    // parentheticals so "SZA" beats "SZA (Tribute)" and "Aimer" beats "Aimer (Cover)").
    if let Some(hit) = arr
        .iter()
        .find(|n| cand_name_of(n).is_some_and(|nm| artist_exact_fold_key(nm) == want_exact))
    {
        return Some(hit);
    }

    // Tier 2: Punctuation-folded exact match WITHOUT stripping parenthetical text
    // (e.g. "Tyler, The Creator" == "Tyler The Creator", while rejecting "Aimer (Cover)").
    if !want_ed.is_empty() {
        if let Some(hit) = arr.iter().find(|n| {
            cand_name_of(n).is_some_and(|nm| {
                crate::backends::normalize_edition_preserving_text(nm) == want_ed
            })
        }) {
            return Some(hit);
        }
    }

    // Tier 3: Parenthetical-stripped alias match (e.g. "周杰伦 (Jay Chou)" for "周杰伦"),
    // skipping tribute/cover/karaoke impersonators unless explicitly requested.
    if !want_norm.is_empty() {
        if let Some(hit) = arr.iter().find(|n| {
            cand_name_of(n).is_some_and(|nm| {
                crate::backends::normalize_match_text(nm) == want_norm
                    && (want_is_tribute || !artist_name_looks_like_tribute_or_cover(nm))
            })
        }) {
            return Some(hit);
        }
    }

    // Tier 4: Fallback to first non-tribute/cover candidate (preserving cross-language hits
    // like "Jay Chou" -> "周杰伦"), then the first search result overall.
    if !want_is_tribute {
        if let Some(hit) = arr.iter().find(|n| {
            cand_name_of(n).is_some_and(|nm| !artist_name_looks_like_tribute_or_cover(nm))
        }) {
            return Some(hit);
        }
    }

    arr.first()
}

/// Resolves an Apple Music artist ID & canonical name from an artist display string.
/// Respects the exact artist name passed in without blindly truncating `&`, `,`, or `/`
/// (preserving names like `"Tyler, The Creator"`, `"AC/DC"`, `"Simon & Garfunkel"`),
/// ranks exact case-insensitive matches ahead of tribute/cover/substring results, and
/// only falls back to the first parsed artist when an unsplit combined string returns no hits.
pub async fn resolve_artist_by_name(
    artist_name: &str,
    storefront: &str,
    user_token: Option<String>,
) -> Option<(String, String)> {
    let queries = artist_resolve_query_chain(artist_name);
    if queries.is_empty() {
        return None;
    }
    let sf = if storefront.trim().is_empty() { "cn" } else { storefront.trim() };
    for term in queries {
        let enc: String = url::form_urlencoded::byte_serialize(term.as_bytes()).collect();
        let path = format!("v1/catalog/{sf}/search?term={enc}&types=artists&limit=10&l=zh-Hans-CN");
        let Ok(json) = fetch_am_api(path, user_token.clone(), None, Some(sf.to_string())).await
        else {
            continue;
        };
        let Some(arr) = json.pointer("/results/artists/data").and_then(Value::as_array) else {
            continue;
        };
        let Some(best) = select_best_resolved_artist_candidate(arr, &term) else {
            continue;
        };
        let Some(id) = best
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let name = best
            .pointer("/attributes/name")
            .and_then(Value::as_str)
            .unwrap_or(&term)
            .to_string();
        return Some((id, name));
    }
    None
}

/// Canonical Apple Music catalog artist release views in display order: `(view_key, zh_cn_title)`.
pub const ARTIST_RELEASE_VIEWS: &[(&str, &str)] = &[
    ("full-albums", "专辑"),
    ("singles", "单曲与 EP"),
    ("live-albums", "现场专辑"),
    ("compilation-albums", "合辑"),
    ("appears-on-albums", "参与作品"),
];

/// Builds the single-request multi-view Apple Music catalog artist path (URL-encoding `[` / `]` as `%5B`/`%5D`).
/// Fetches `top-songs` (limit 20) plus all 5 release views (limit 100 each) with
/// `extend=editorialArtwork,audioTraits` so artist editorial hero/portrait artwork is returned
/// even when `attributes.artwork` is absent.
pub fn build_catalog_artist_views_path(storefront: &str, artist_id: &str, locale: &str) -> String {
    let sf = {
        let s = storefront.trim();
        if s.is_empty() {
            "cn"
        } else {
            s
        }
    };
    let id = artist_id.trim();
    let loc = {
        let l = locale.trim();
        if l.is_empty() {
            "zh-Hans-CN"
        } else {
            l
        }
    };
    let mut views = String::from("top-songs");
    let mut limits = String::from("limit%5Bartists:top-songs%5D=20");
    for (view_key, _) in ARTIST_RELEASE_VIEWS {
        views.push(',');
        views.push_str(view_key);
        limits.push_str("&limit%5Bartists:");
        limits.push_str(view_key);
        limits.push_str("%5D=100");
    }
    format!(
        "v1/catalog/{sf}/artists/{id}?views={views}&{limits}&extend=editorialArtwork,audioTraits&l={loc}"
    )
}

/// Builds the view-specific pagination path for `fetch_am_remaining_pages` when a view returns `next` (>100 items):
/// `v1/catalog/{sf}/artists/{id}/view/{view_key}?limit=100&extend=audioTraits&l={locale}`
pub fn build_catalog_artist_view_page_path(
    storefront: &str,
    artist_id: &str,
    view_key: &str,
    locale: &str,
) -> String {
    let sf = {
        let s = storefront.trim();
        if s.is_empty() {
            "cn"
        } else {
            s
        }
    };
    let id = artist_id.trim();
    let vk = view_key.trim();
    let loc = {
        let l = locale.trim();
        if l.is_empty() {
            "zh-Hans-CN"
        } else {
            l
        }
    };
    format!("v1/catalog/{sf}/artists/{id}/view/{vk}?limit=100&extend=audioTraits&l={loc}")
}

/// Extracts a 4-digit release year from Apple Music `attributes.releaseDate` (e.g. `"2021-10-30"` -> `Some("2021")`).
pub fn extract_release_year(item: &serde_json::Value) -> Option<String> {
    let raw = item
        .pointer("/attributes/releaseDate")
        .or_else(|| item.get("releaseDate"))
        .and_then(Value::as_str)?
        .trim();
    if raw.len() < 4 {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes[..4].iter().all(|b| b.is_ascii_digit())
        && bytes.get(4).is_none_or(|b| !b.is_ascii_digit())
    {
        Some(raw[..4].to_string())
    } else {
        None
    }
}

fn select_best_resolved_album_candidate<'a>(
    arr: &'a [Value],
    album_name: &str,
    artist_name: &str,
) -> Option<&'a Value> {
    let alb = album_name.trim();
    if alb.is_empty() {
        return None;
    }
    let want_ed = crate::backends::normalize_edition_preserving_text(alb);
    if want_ed.is_empty() {
        return None;
    }
    let want_tags = crate::backends::edition_tag_mask(alb);
    let art = artist_name.trim();

    let is_matching_edition = |n: &Value| -> bool {
        let Some(cand_name) = n
            .pointer("/attributes/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        crate::backends::normalize_edition_preserving_text(cand_name) == want_ed
            && crate::backends::edition_tag_mask(cand_name) == want_tags
    };

    if art.is_empty() {
        return arr.iter().find(|n| is_matching_edition(n));
    }

    // Prefer exact edition-preserving album match whose artist also matches.
    if let Some(exact) = arr.iter().find(|n| {
        if !is_matching_edition(n) {
            return false;
        }
        let cand_art = n
            .pointer("/attributes/artistName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        artist_tokens_match(art, cand_art)
    }) {
        return Some(exact);
    }

    // Allow compilation/soundtrack albums credited to Various Artists / 群星 (or omitted artist)
    // when the edition-preserving album name and edition tags still strictly match.
    arr.iter().find(|n| {
        if !is_matching_edition(n) {
            return false;
        }
        let cand_art = n
            .pointer("/attributes/artistName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        cand_art.is_empty()
            || cand_art.eq_ignore_ascii_case("various artists")
            || cand_art == "群星"
    })
}

/// Resolves an Apple Music album ID & canonical name from album/artist strings.
pub async fn resolve_album_by_name(
    album_name: &str,
    artist_name: &str,
    storefront: &str,
    user_token: Option<String>,
) -> Option<(String, String)> {
    let alb = album_name.trim();
    if alb.is_empty() {
        return None;
    }
    let sf = if storefront.trim().is_empty() { "cn" } else { storefront.trim() };
    let q = if artist_name.trim().is_empty() {
        alb.to_string()
    } else {
        format!("{alb} {}", artist_name.trim())
    };
    let enc: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    let path = format!("v1/catalog/{sf}/search?term={enc}&types=albums&limit=10&l=zh-Hans-CN");
    let json = fetch_am_api(path, user_token, None, Some(sf.to_string())).await.ok()?;
    let arr = json.pointer("/results/albums/data").and_then(Value::as_array)?;
    let best = select_best_resolved_album_candidate(arr, alb, artist_name)?;
    let id = best.get("id").and_then(Value::as_str)?.trim().to_string();
    let name = best
        .pointer("/attributes/name")
        .and_then(Value::as_str)
        .unwrap_or(alb)
        .to_string();
    Some((id, name))
}

/// Cross-platform song matcher targeting Apple Music catalog (`v1/catalog/{sf}/search`).
pub async fn search_best_song_match(
    title: &str,
    artist: &str,
    duration_sec: f64,
    storefront: &str,
    user_token: Option<String>,
) -> Option<crate::am_agent::AgentTrackInput> {
    let clean_t = title.trim();
    if clean_t.is_empty() {
        return None;
    }
    let sf = if storefront.trim().is_empty() { "cn" } else { storefront.trim() };
    let primary_artist = artist
        .split(&['/', ',', '&', '、', '，'][..])
        .next()
        .unwrap_or(artist)
        .trim();
    let q = if primary_artist.is_empty() {
        clean_t.to_string()
    } else {
        format!("{clean_t} {primary_artist}")
    };
    let enc: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    let path = format!("v1/catalog/{sf}/search?term={enc}&types=songs&limit=8&l=zh-Hans-CN");
    let json = fetch_am_api(path, user_token, None, Some(sf.to_string())).await.ok()?;
    let arr = json.pointer("/results/songs/data").and_then(Value::as_array)?;
    let mut best: Option<(f32, crate::am_agent::AgentTrackInput)> = None;
    for node in arr {
        let Some(tr) = crate::am_agent::parse_track_from_am_json(node, None, None) else {
            continue;
        };
        let sc = crate::backends::match_track_score(
            clean_t,
            artist,
            duration_sec,
            &tr.name,
            &tr.artist_name,
            tr.duration_sec,
        );
        if sc >= 0.54 && best.as_ref().is_none_or(|(bs, _)| sc > *bs) {
            best = Some((sc, tr));
        }
    }
    best.map(|(_, tr)| tr)
}

// ============================================================================
// Apple Music Personal Cloud Library Detection & Playlist Membership Dedup
// ============================================================================

/// Structured match returned when locating an uploaded or matched song in the user's
/// personal Apple Music Cloud Library (`i.*`).
#[derive(Clone, Debug, PartialEq)]
pub struct LibrarySongMatch {
    pub library_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
}

/// Typed error surface for Apple Music Cloud Library checks so callers can stop on expired
/// tokens (`401`/`403`), back off on rate limiting (`429`), and retry transient failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryCheckError {
    AuthExpired,
    RateLimited,
    Transient(String),
}

impl std::fmt::Display for LibraryCheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthExpired => write!(f, "Apple Music 登录态已过期 (HTTP 401/403)，请重新登录或更新 Token"),
            Self::RateLimited => write!(f, "Apple Music 接口触发限流 (HTTP 429)，请稍后重试"),
            Self::Transient(msg) => write!(f, "{msg}"),
        }
    }
}

async fn fetch_am_api_status(
    path: &str,
    user_token: &str,
    storefront_hint: Option<&str>,
) -> Result<(reqwest::StatusCode, String), LibraryCheckError> {
    let normalized_user = normalize_user_token(user_token);
    if normalized_user.is_empty() {
        return Err(LibraryCheckError::AuthExpired);
    }
    let url = build_amp_url(path).map_err(LibraryCheckError::Transient)?;
    let mut effective_dev = get_public_dev_token(false, storefront_hint)
        .await
        .map_err(LibraryCheckError::Transient)?
        .token;

    let mut refreshed_dev = false;
    for attempt in 0..=1usize {
        match send_amp_get(&url, &effective_dev, Some(&normalized_user)).await {
            Ok((mut status, mut body)) => {
                if status == reqwest::StatusCode::UNAUTHORIZED && !refreshed_dev {
                    refreshed_dev = true;
                    invalidate_dev_token_cache();
                    if let Ok(fresh) = get_public_dev_token(true, storefront_hint).await {
                        effective_dev = fresh.token;
                        if let Ok(retry) =
                            send_amp_get(&url, &effective_dev, Some(&normalized_user)).await
                        {
                            status = retry.0;
                            body = retry.1;
                        }
                    }
                }
                match status.as_u16() {
                    401 | 403 => return Err(LibraryCheckError::AuthExpired),
                    429 => return Err(LibraryCheckError::RateLimited),
                    200..=299 | 404 => return Ok((status, body)),
                    500 | 502 | 503 | 504 if attempt == 0 => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        continue;
                    }
                    _ => {
                        return Err(LibraryCheckError::Transient(format_apple_api_error(
                            status, &body,
                        )));
                    }
                }
            }
            Err(e) => {
                if attempt == 0 {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                return Err(LibraryCheckError::Transient(e));
            }
        }
    }
    Err(LibraryCheckError::Transient("请求 Apple Music 资料库接口失败".to_string()))
}

fn parse_library_song_match_node(node: &Value) -> Option<LibrarySongMatch> {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or_default();
    if !node_type.is_empty() && node_type != "library-songs" && node_type != "songs" {
        return None;
    }
    let library_id = node.get("id").and_then(Value::as_str)?.trim().to_string();
    if library_id.is_empty() {
        return None;
    }
    let attrs = node.get("attributes")?;
    let title = attrs.get("name").and_then(Value::as_str)?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let artist = attrs
        .get("artistName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let album = attrs
        .get("albumName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let dur_ms = attrs
        .get("durationInMillis")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let duration_sec = if dur_ms > 0.0 { dur_ms / 1000.0 } else { 0.0 };
    Some(LibrarySongMatch {
        library_id,
        title,
        artist,
        album,
        duration_sec,
    })
}

fn collect_library_songs_from_node(
    node: &Value,
    seen: &mut HashSet<String>,
    out: &mut Vec<LibrarySongMatch>,
) {
    if let Some(m) = parse_library_song_match_node(node) {
        if seen.insert(m.library_id.clone()) {
            out.push(m);
        }
        return;
    }
    // `v1/me/library/recently-added?include=tracks` returns `library-albums` / `library-playlists`
    // containing nested `relationships.tracks.data` with the actual `library-songs` items!
    if let Some(tracks) = node
        .pointer("/relationships/tracks/data")
        .and_then(Value::as_array)
    {
        for child in tracks {
            if let Some(m) = parse_library_song_match_node(child) {
                if seen.insert(m.library_id.clone()) {
                    out.push(m);
                }
            }
        }
    }
}

fn lib_has_ascii_word(raw: &str, target_lower: &str) -> bool {
    let mut tok = String::new();
    for ch in raw.chars() {
        let folded = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if folded.is_ascii_alphanumeric() {
            tok.push(folded.to_ascii_lowercase());
        } else if !tok.is_empty() {
            if tok == target_lower {
                return true;
            }
            tok.clear();
        }
    }
    tok == target_lower
}

fn lib_extra_edition_flags(raw: &str) -> u32 {
    let mut f = 0u32;
    if lib_has_ascii_word(raw, "dj") {
        f |= 1 << 0;
    }
    if lib_has_ascii_word(raw, "cover") || raw.contains("翻唱") {
        f |= 1 << 1;
    }
    if lib_has_ascii_word(raw, "piano") || raw.contains("钢琴版") {
        f |= 1 << 2;
    }
    if raw.contains("混音") {
        f |= 1 << 3;
    }
    if raw.contains("木吉他") {
        f |= 1 << 4;
    }
    f
}

fn lib_artists_compatible(src_artist: &str, cand_artist: &str) -> bool {
    let sa = crate::backends::normalize_match_text(src_artist);
    let ca = crate::backends::normalize_match_text(cand_artist);
    if sa.is_empty() || ca.is_empty() {
        return false;
    }
    if sa == ca || sa.contains(&ca) || ca.contains(&sa) {
        return true;
    }
    let split_parts = |raw: &str| -> Vec<String> {
        raw.split(&['/', ',', '&', '、', '，'][..])
            .map(crate::backends::normalize_match_text)
            .filter(|s| !s.is_empty())
            .collect()
    };
    let pa = split_parts(src_artist);
    let pb = split_parts(cand_artist);
    pa.iter()
        .any(|xa| pb.iter().any(|xb| xa == xb || xa.contains(xb) || xb.contains(xa)))
}

fn clean_library_search_term(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        let folded = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if folded.is_alphanumeric() {
            out.push(folded);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Fetches a fast snapshot of the user's personal Apple Music Cloud Library songs by querying:
/// 1. `v1/me/library/recently-added?limit=25&include=tracks` (detects newly uploaded tracks within
///    seconds without waiting 2–10 minutes for `v1/me/library/search` indexing lag!)
/// 2. Paginated `v1/me/library/songs?limit=100` up to a safe cap (10 pages / 1,000 songs).
pub async fn fetch_library_songs_snapshot(
    user_token: &str,
    storefront: &str,
) -> Result<Vec<LibrarySongMatch>, LibraryCheckError> {
    let sf_hint = (!storefront.trim().is_empty()).then_some(storefront.trim());
    let mut out: Vec<LibrarySongMatch> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut recent_ok = false;

    // Stage 1: Recently Added (up to 2 pages = 50 recent library additions with nested album tracks)
    let recent_init = "v1/me/library/recently-added?limit=25&include=tracks&l=zh-Hans-CN";
    let mut recent_path = recent_init.to_string();
    for _ in 0..2usize {
        match fetch_am_api_status(&recent_path, user_token, sf_hint).await {
            Ok((status, body)) => {
                if status == reqwest::StatusCode::NOT_FOUND {
                    break;
                }
                recent_ok = true;
                let Ok(json) = serde_json::from_str::<Value>(&body) else {
                    break;
                };
                if let Some(arr) = json.get("data").and_then(Value::as_array) {
                    for node in arr {
                        collect_library_songs_from_node(node, &mut seen, &mut out);
                    }
                }
                let Some(next_href) = json
                    .get("next")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    break;
                };
                let next_p = build_next_amp_path(recent_init, next_href);
                if next_p == recent_path {
                    break;
                }
                recent_path = next_p;
            }
            Err(LibraryCheckError::AuthExpired) => return Err(LibraryCheckError::AuthExpired),
            Err(LibraryCheckError::RateLimited) => return Err(LibraryCheckError::RateLimited),
            Err(LibraryCheckError::Transient(_)) => break,
        }
    }

    // Stage 2: Paginated `v1/me/library/songs` (safe cap: 10 pages = 1,000 tracks)
    const MAX_SNAPSHOT_PAGES: usize = 10;
    let songs_init = "v1/me/library/songs?limit=100&l=zh-Hans-CN";
    let mut songs_path = songs_init.to_string();
    let mut last_transient: Option<LibraryCheckError> = None;

    for _ in 0..MAX_SNAPSHOT_PAGES {
        match fetch_am_api_status(&songs_path, user_token, sf_hint).await {
            Ok((status, body)) => {
                if status == reqwest::StatusCode::NOT_FOUND {
                    break;
                }
                let json = serde_json::from_str::<Value>(&body)
                    .map_err(|e| LibraryCheckError::Transient(format!("解析资料库曲目 JSON 失败: {e}")))?;
                let mut page_added = 0usize;
                if let Some(arr) = json.get("data").and_then(Value::as_array) {
                    for node in arr {
                        let before = out.len();
                        collect_library_songs_from_node(node, &mut seen, &mut out);
                        if out.len() > before {
                            page_added += 1;
                        }
                    }
                }
                let Some(next_href) = json
                    .get("next")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    break;
                };
                if page_added == 0 {
                    break;
                }
                let next_p = build_next_amp_path(songs_init, next_href);
                if next_p == songs_path {
                    break;
                }
                songs_path = next_p;
            }
            Err(LibraryCheckError::AuthExpired) => return Err(LibraryCheckError::AuthExpired),
            Err(LibraryCheckError::RateLimited) => return Err(LibraryCheckError::RateLimited),
            Err(err @ LibraryCheckError::Transient(_)) => {
                last_transient = Some(err);
                break;
            }
        }
    }

    if out.is_empty() && !recent_ok {
        if let Some(err) = last_transient {
            return Err(err);
        }
    }

    Ok(out)
}

/// Strictly matches a track against a snapshot of personal Cloud Library songs, enforcing:
/// - `exclude_ids` exclusion (prevents pre-existing songs from falsely matching a newly uploaded edition)
/// - Bidirectional `edition_tag_mask` + DJ/Cover/Piano/Remix parity (Studio NEVER matches Live/Remix/Acoustic!)
/// - `normalize_edition_preserving_text` + normalized base title equality
/// - Non-wildcard artist matching (empty artist never matches arbitrary artists)
/// - Duration tolerance (`<= 12s` when both durations are > 10s)
pub fn match_library_song_in_snapshot<'a>(
    snapshot: &'a [LibrarySongMatch],
    title: &str,
    artist: &str,
    duration_sec: f64,
    exclude_ids: &std::collections::HashSet<String>,
) -> Option<&'a LibrarySongMatch> {
    let clean_t = title.trim();
    if clean_t.is_empty() {
        return None;
    }
    let src_ep = crate::backends::normalize_edition_preserving_text(clean_t);
    let src_ep_compact = src_ep.replace(' ', "");
    let src_base = crate::backends::normalize_match_text(clean_t);
    if src_base.is_empty() {
        return None;
    }
    let src_mask = crate::backends::edition_tag_mask(clean_t);
    let src_extra = lib_extra_edition_flags(clean_t);
    let src_artist_trimmed = artist.trim();

    let mut best: Option<(f32, &'a LibrarySongMatch)> = None;

    for cand in snapshot {
        if cand.library_id.trim().is_empty() || exclude_ids.contains(&cand.library_id) {
            continue;
        }
        let cand_t = cand.title.trim();
        if cand_t.is_empty() {
            continue;
        }

        // 1. Strict bidirectional edition parity (Live, Remix, Acoustic, Deluxe, Instrumental, DJ, Cover, etc.)
        if crate::backends::edition_tag_mask(cand_t) != src_mask
            || lib_extra_edition_flags(cand_t) != src_extra
        {
            continue;
        }

        // 2. Edition-preserving OR base-title equality (zero loose substring false positives!)
        let cand_ep = crate::backends::normalize_edition_preserving_text(cand_t);
        let cand_ep_compact = cand_ep.replace(' ', "");
        let cand_base = crate::backends::normalize_match_text(cand_t);
        if cand_base.is_empty() {
            continue;
        }
        let exact_ep = cand_ep == src_ep || cand_ep_compact == src_ep_compact;
        if !exact_ep && cand_base != src_base {
            continue;
        }

        // 3. Artist compatibility (never wildcard-match empty artist against an arbitrary artist!)
        let cand_artist_trimmed = cand.artist.trim();
        if !src_artist_trimmed.is_empty() {
            if cand_artist_trimmed.is_empty()
                || !lib_artists_compatible(src_artist_trimmed, cand_artist_trimmed)
            {
                continue;
            }
        } else {
            // When source artist is empty, require exact edition-preserving title AND either
            // matching empty candidate artist OR tight duration confirmation (<= 5s) with title >= 2 chars.
            if !exact_ep {
                continue;
            }
            if !cand_artist_trimmed.is_empty() {
                let dur_confirmed = duration_sec > 10.0
                    && cand.duration_sec > 10.0
                    && (duration_sec - cand.duration_sec).abs() <= 5.0
                    && src_base.chars().count() >= 2;
                if !dur_confirmed {
                    continue;
                }
            }
        }

        // 4. Duration tolerance gate when both durations are known
        if duration_sec > 10.0 && cand.duration_sec > 10.0 {
            let diff = (duration_sec - cand.duration_sec).abs();
            if diff > 12.0 {
                continue;
            }
        }

        let mut score = crate::backends::match_track_score(
            clean_t,
            artist,
            duration_sec,
            cand_t,
            &cand.artist,
            cand.duration_sec,
        );
        if exact_ep {
            score += 0.30;
        }
        if duration_sec > 10.0 && cand.duration_sec > 10.0 {
            let diff = (duration_sec - cand.duration_sec).abs() as f32;
            score += (12.0 - diff).max(0.0) * 0.01;
        }

        if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
            best = Some((score, cand));
        }
    }

    best.map(|(_, m)| m)
}

/// Searches the user's personal Apple Music Cloud Library (`v1/me/library/search`) with cleaned
/// query terms, explicit error classification (`AuthExpired` / `RateLimited` / `Transient`),
/// strict edition-tag parity, duration tolerance, and `exclude_ids` filtering.
pub async fn search_library_song_checked(
    user_token: &str,
    storefront: &str,
    title: &str,
    artist: &str,
    duration_sec: f64,
    exclude_ids: &std::collections::HashSet<String>,
) -> Result<Option<LibrarySongMatch>, LibraryCheckError> {
    let clean_t = title.trim();
    if clean_t.is_empty() {
        return Ok(None);
    }
    let sf_hint = (!storefront.trim().is_empty()).then_some(storefront.trim());
    let primary_artist = artist
        .split(&['/', ',', '&', '、', '，'][..])
        .next()
        .unwrap_or(artist)
        .trim();

    let cleaned_title = clean_library_search_term(clean_t);
    let cleaned_artist = clean_library_search_term(primary_artist);
    let base_title_clean = clean_library_search_term(&crate::backends::normalize_match_text(clean_t));

    let mut queries: Vec<String> = Vec::new();
    let mut push_q = |q: String| {
        let qt = q.trim().to_string();
        if !qt.is_empty() && !queries.iter().any(|x| x.eq_ignore_ascii_case(&qt)) {
            queries.push(qt);
        }
    };

    if !cleaned_artist.is_empty() {
        push_q(format!("{cleaned_title} {cleaned_artist}"));
    }
    push_q(cleaned_title.clone());
    if !base_title_clean.is_empty() && !base_title_clean.eq_ignore_ascii_case(&cleaned_title) {
        if !cleaned_artist.is_empty() {
            push_q(format!("{base_title_clean} {cleaned_artist}"));
        } else {
            push_q(base_title_clean);
        }
    }

    let mut candidates: Vec<LibrarySongMatch> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut last_transient: Option<LibraryCheckError> = None;
    let mut any_success = false;

    for q in queries {
        let enc: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
        let path = format!("v1/me/library/search?term={enc}&types=library-songs&limit=25&l=zh-Hans-CN");
        match fetch_am_api_status(&path, user_token, sf_hint).await {
            Ok((status, body)) => {
                any_success = true;
                if status == reqwest::StatusCode::NOT_FOUND {
                    continue;
                }
                let Ok(json) = serde_json::from_str::<Value>(&body) else {
                    continue;
                };
                if let Some(arr) = json
                    .pointer("/results/library-songs/data")
                    .and_then(Value::as_array)
                {
                    for node in arr {
                        collect_library_songs_from_node(node, &mut seen, &mut candidates);
                    }
                }
                if let Some(hit) = match_library_song_in_snapshot(
                    &candidates,
                    clean_t,
                    artist,
                    duration_sec,
                    exclude_ids,
                ) {
                    return Ok(Some(hit.clone()));
                }
            }
            Err(LibraryCheckError::AuthExpired) => return Err(LibraryCheckError::AuthExpired),
            Err(LibraryCheckError::RateLimited) => return Err(LibraryCheckError::RateLimited),
            Err(err @ LibraryCheckError::Transient(_)) => {
                last_transient = Some(err);
            }
        }
    }

    if !any_success {
        if let Some(err) = last_transient {
            return Err(err);
        }
    }

    Ok(match_library_song_in_snapshot(
        &candidates,
        clean_t,
        artist,
        duration_sec,
        exclude_ids,
    )
    .cloned())
}

/// Fetches all track IDs currently belonging to an Apple Music cloud library playlist so sync
/// callers can deduplicate before calling `POST .../tracks` (preventing duplicate rows on retry).
/// Returns an empty `HashSet` if the newly created playlist has 0 tracks (Apple HTTP 404).
pub async fn fetch_library_playlist_track_ids(
    user_token: &str,
    storefront: &str,
    playlist_id: &str,
) -> Result<std::collections::HashSet<String>, LibraryCheckError> {
    let pid = playlist_id.trim();
    if pid.is_empty() {
        return Ok(HashSet::new());
    }
    let sf_hint = (!storefront.trim().is_empty()).then_some(storefront.trim());
    let init_path = format!(
        "v1/me/library/playlists/{pid}/tracks?include=catalog&limit=100&l=zh-Hans-CN"
    );
    let mut cur_path = init_path.clone();
    let mut ids: HashSet<String> = HashSet::new();

    for _ in 0..50usize {
        let (status, body) = fetch_am_api_status(&cur_path, user_token, sf_hint).await?;
        if status == reqwest::StatusCode::NOT_FOUND {
            break;
        }
        let json = serde_json::from_str::<Value>(&body).map_err(|e| {
            LibraryCheckError::Transient(format!("解析歌单曲目列表 JSON 失败: {e}"))
        })?;
        let mut page_count = 0usize;
        if let Some(arr) = json.get("data").and_then(Value::as_array) {
            page_count = arr.len();
            for node in arr {
                if let Some(id) = node.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    ids.insert(id.to_string());
                }
                if let Some(pid_play) = node
                    .pointer("/attributes/playParams/id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.insert(pid_play.to_string());
                }
                if let Some(cid) = node
                    .pointer("/attributes/playParams/catalogId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.insert(cid.to_string());
                }
                if let Some(cat_id) = node
                    .pointer("/relationships/catalog/data/0/id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.insert(cat_id.to_string());
                }
            }
        }
        let Some(next_href) = json
            .get("next")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        if page_count == 0 {
            break;
        }
        let next_p = build_next_amp_path(&init_path, next_href);
        if next_p == cur_path {
            break;
        }
        cur_path = next_p;
    }

    Ok(ids)
}

/// Convenience wrapper around `search_library_song_checked` returning only the matched `library_id`.
pub async fn search_library_song_id(
    title: &str,
    artist: &str,
    duration_sec: f64,
    user_token: Option<String>,
    storefront_hint: Option<String>,
) -> Option<String> {
    let utok = user_token.filter(|s| !normalize_user_token(s).is_empty())?;
    let sf = storefront_hint.as_deref().unwrap_or("cn");
    let empty = HashSet::new();
    search_library_song_checked(&utok, sf, title, artist, duration_sec, &empty)
        .await
        .ok()
        .flatten()
        .map(|m| m.library_id)
}

/// Apple Music `POST /v1/me/stations/next-tracks/{station_id}` strictly enforces `limit <= 10`
/// (any larger value returns HTTP 400 `Invalid Parameter Value`).
pub const STATION_NEXT_TRACKS_MAX_LIMIT: usize = 10;

#[inline]
pub fn clamp_station_next_tracks_limit(limit: usize) -> usize {
    limit.clamp(1, STATION_NEXT_TRACKS_MAX_LIMIT)
}

/// Fetches the next playable track queue for an Apple Music radio/personal/mood station via
/// `POST /v1/me/stations/next-tracks/{station_id}` so stations play natively via `AMPLibraryAgent`
/// without launching the official Apple Music desktop GUI.
pub async fn fetch_station_next_tracks(
    station_id: &str,
    user_token: Option<String>,
    storefront_hint: Option<String>,
    limit: usize,
) -> Result<Value, String> {
    let clean_id = station_id.trim();
    if clean_id.is_empty() {
        return Err("电台 ID 不能为空".to_string());
    }
    let normalized_user = user_token
        .as_deref()
        .map(normalize_user_token)
        .unwrap_or_default();
    let lim = clamp_station_next_tracks_limit(limit);
    let url = format!(
        "{AMP_API_BASE}v1/me/stations/next-tracks/{clean_id}?limit={lim}&extend=audioTraits&l=zh-Hans-CN"
    );

    let dev = get_public_dev_token(false, storefront_hint.as_deref()).await?;
    let (mut status, mut body) = send_amp_post(&url, &dev.token, &normalized_user).await?;

    if status.as_u16() == 401 {
        if let Ok(fresh) = get_public_dev_token(true, storefront_hint.as_deref()).await {
            let retry = send_amp_post(&url, &fresh.token, &normalized_user).await?;
            status = retry.0;
            body = retry.1;
        }
    }

    if !status.is_success() {
        return Err(format_apple_api_error(status, &body));
    }

    serde_json::from_str::<Value>(&body)
        .map_err(|e| format!("解析电台曲目列表 JSON 失败: {e}"))
}

pub async fn add_to_library(
    kind: &str,
    id: &str,
    user_token: Option<String>,
    storefront_hint: Option<String>,
) -> Result<(), String> {
    let normalized_user = user_token
        .as_deref()
        .map(normalize_user_token)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "添加到 Apple Music 资料库需要有效的 Media-User-Token，请先在设置中登录绑定 Cookie"
                .to_string()
        })?;

    let resource_type = match kind.trim() {
        "song" | "songs" | "library-songs" => "songs",
        "album" | "albums" | "library-albums" => "albums",
        "playlist" | "playlists" | "library-playlists" => "playlists",
        other => return Err(format!("不支持添加到资料库的类型: {other}")),
    };

    let clean_id = id.trim();
    if clean_id.is_empty()
        || !clean_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return Err("无效的曲目或合集 ID".to_string());
    }

    let url = format!("{AMP_API_BASE}v1/me/library?ids[{resource_type}]={clean_id}");
    let dev = get_public_dev_token(false, storefront_hint.as_deref()).await?;
    let (mut status, mut body) = send_amp_post(&url, &dev.token, &normalized_user).await?;

    if status == reqwest::StatusCode::UNAUTHORIZED {
        invalidate_dev_token_cache();
        if let Ok(fresh) = get_public_dev_token(true, storefront_hint.as_deref()).await {
            let retry = send_amp_post(&url, &fresh.token, &normalized_user).await?;
            status = retry.0;
            body = retry.1;
        }
    }

    if !status.is_success() {
        return Err(format_apple_api_error(status, &body));
    }

    Ok(())
}

pub async fn fetch_enhanced_hls_manifest(m3u8_url: &str) -> Result<String, String> {
    let parsed = url::Url::parse(m3u8_url.trim())
        .map_err(|e| format!("无效的 HLS 清单地址: {e}"))?;
    if parsed.scheme() != "https" {
        return Err("仅允许 HTTPS HLS 清单地址".to_string());
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if !host.ends_with(".apple.com") && !host.ends_with(".mzstatic.com") {
        return Err("仅允许请求 Apple 官方音频清单域名".to_string());
    }

    let resp = HTTP_CLIENT
        .get(parsed.as_str())
        .send()
        .await
        .map_err(|e| format!("读取 HLS 音质清单失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HLS 清单 HTTP {}", resp.status().as_u16()));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("解码 HLS 清单文本失败: {e}"))?;
    if !text.contains("#EXTM3U") {
        return Err("响应不是有效的 M3U8 清单".to_string());
    }
    Ok(text)
}

pub async fn verify_am_auth(
    user_token: Option<String>,
    storefront: Option<String>,
) -> Result<AuthVerifyResult, String> {
    let dev = match get_public_dev_token(false, storefront.as_deref()).await {
        Ok(d) => d,
        Err(err) => {
            return Ok(AuthVerifyResult {
                dev_token_ok: false,
                dev_token_kid: None,
                dev_token_exp: None,
                has_user_token: false,
                normalized_token_len: 0,
                user_token_ok: false,
                detected_storefront: None,
                subscription_active: None,
                http_status: None,
                message: err,
            });
        }
    };

    let normalized = user_token
        .as_deref()
        .map(normalize_user_token)
        .unwrap_or_default();

    if normalized.is_empty() {
        return Ok(AuthVerifyResult {
            dev_token_ok: true,
            dev_token_kid: dev.kid,
            dev_token_exp: dev.exp,
            has_user_token: false,
            normalized_token_len: 0,
            user_token_ok: false,
            detected_storefront: None,
            subscription_active: None,
            http_status: None,
            message: "Developer JWT 获取正常；未填写 Media-User-Token（仅可浏览排行榜和搜索）"
                .to_string(),
        });
    }

    let account_url = format!("{AMP_API_BASE}v1/me/account?meta=subscription");
    let (mut status, mut body) = send_amp_get(&account_url, &dev.token, Some(&normalized)).await?;

    if status == reqwest::StatusCode::UNAUTHORIZED {
        invalidate_dev_token_cache();
        if let Ok(fresh) = get_public_dev_token(true, storefront.as_deref()).await {
            let retry = send_amp_get(&account_url, &fresh.token, Some(&normalized)).await?;
            status = retry.0;
            body = retry.1;
        }
    }

    if status.is_success() {
        let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let detected_storefront = json
            .pointer("/data/0/attributes/storefront/id")
            .or_else(|| json.pointer("/meta/subscription/storefront"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase());
        let subscription_active = json
            .pointer("/meta/subscription/active")
            .or_else(|| json.pointer("/data/0/attributes/active"))
            .and_then(|v| v.as_bool());

        let msg = match (&detected_storefront, subscription_active) {
            (Some(sf), Some(true)) => format!("验证成功：已连接 Apple Music（区域 {sf}，订阅有效）"),
            (Some(sf), _) => format!("验证成功：已连接 Apple Music 账户（区域 {sf}）"),
            _ => "验证成功：Media-User-Token 有效".to_string(),
        };

        return Ok(AuthVerifyResult {
            dev_token_ok: true,
            dev_token_kid: dev.kid,
            dev_token_exp: dev.exp,
            has_user_token: true,
            normalized_token_len: normalized.len(),
            user_token_ok: true,
            detected_storefront,
            subscription_active,
            http_status: Some(status.as_u16()),
            message: msg,
        });
    }

    // Fallback check against /v1/me/recommendations in case /v1/me/account is restricted
    let rec_url = format!("{AMP_API_BASE}v1/me/recommendations?l=zh-Hans-CN&limit=1");
    let (rec_status, rec_body) = send_amp_get(&rec_url, &dev.token, Some(&normalized)).await?;
    if rec_status.is_success() {
        return Ok(AuthVerifyResult {
            dev_token_ok: true,
            dev_token_kid: dev.kid,
            dev_token_exp: dev.exp,
            has_user_token: true,
            normalized_token_len: normalized.len(),
            user_token_ok: true,
            detected_storefront: None,
            subscription_active: None,
            http_status: Some(rec_status.as_u16()),
            message: "验证成功：已可访问个人推荐与资料库接口".to_string(),
        });
    }

    let detail = format_apple_api_error(rec_status, &rec_body);
    let hint = if rec_status == reqwest::StatusCode::UNAUTHORIZED
        || rec_status == reqwest::StatusCode::FORBIDDEN
        || status == reqwest::StatusCode::UNAUTHORIZED
        || status == reqwest::StatusCode::FORBIDDEN
    {
        "Media-User-Token 无效或已过期，请使用下方「网页登录自动获取」或重新复制完整的 media-user-token 值"
    } else {
        "Apple Music 个性化接口返回异常"
    };

    Ok(AuthVerifyResult {
        dev_token_ok: true,
        dev_token_kid: dev.kid,
        dev_token_exp: dev.exp,
        has_user_token: true,
        normalized_token_len: normalized.len(),
        user_token_ok: false,
        detected_storefront: None,
        subscription_active: None,
        http_status: Some(rec_status.as_u16()),
        message: format!("{hint}（{detail}）"),
    })
}

pub fn convert_to_musics_uri(uri: &str) -> Result<String, String> {
    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("https://") {
        if rest.starts_with("music.apple.com/") || rest == "music.apple.com" {
            return Ok(format!("musics://{rest}"));
        }
        return Err("仅支持打开 music.apple.com 链接".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        if rest.starts_with("music.apple.com/") || rest == "music.apple.com" {
            return Ok(format!("musics://{rest}"));
        }
        return Err("仅支持打开 music.apple.com 链接".to_string());
    }
    if trimmed.starts_with("musics://") {
        return Ok(trimmed.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("music://") {
        return Ok(format!("musics://{rest}"));
    }
    Err(format!("不支持的协议 URI: {trimmed}"))
}

#[cfg(target_os = "windows")]
const OFFICIAL_AM_LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "windows")]
enum WinrtLaunchOutcome {
    Launched,
    NotInstalled,
    TimedOut,
    Failed(String),
}

#[cfg(target_os = "windows")]
fn run_with_bounded_thread<T: Send + 'static>(
    name: &str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<T>(1);
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let res = f();
            let _ = tx.send(res);
        })
        .map_err(|e| format!("创建拉起 Apple Music 工作线程失败: {e}"))?;

    match rx.recv_timeout(timeout) {
        Ok(val) => Ok(val),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "拉起官方 Apple Music 超时（{} 秒内未响应）",
            timeout.as_secs().max(1)
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err("拉起官方 Apple Music 工作线程异常中断".to_string())
        }
    }
}

#[cfg(target_os = "windows")]
pub fn launch_official_apple_music_uri(uri: &str) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Foundation::Uri;
    use windows::System::{Launcher, LauncherOptions};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let musics_uri = convert_to_musics_uri(uri)?;

    struct ComApartmentGuard(bool);
    impl Drop for ComApartmentGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    // Run WinRT Launcher on a dedicated fresh MTA thread so it NEVER hits `RPC_E_CHANGED_MODE`
    // when invoked from an STA thread (or mixed `spawn_blocking` thread) and ALWAYS bounds both
    // RPC dispatch and `IAsyncOperation` completion within `OFFICIAL_AM_LAUNCH_TIMEOUT` (5s).
    let winrt_uri = musics_uri.clone();
    let timeout = OFFICIAL_AM_LAUNCH_TIMEOUT;
    let winrt_outcome = match run_with_bounded_thread("am-uri-winrt", timeout, move || {
        let _com_guard = unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = crate::am_agent::init_process_com_security();
            ComApartmentGuard(hr.is_ok())
        };
        let target = match Uri::CreateUri(&HSTRING::from(&winrt_uri)) {
            Ok(u) => u,
            Err(e) => return WinrtLaunchOutcome::Failed(format!("构造 URI 失败: {e}")),
        };
        let options = match LauncherOptions::new() {
            Ok(o) => o,
            Err(e) => return WinrtLaunchOutcome::Failed(format!("创建 LauncherOptions 失败: {e}")),
        };
        if let Err(e) = options.SetTargetApplicationPackageFamilyName(&HSTRING::from(OFFICIAL_AM_PFN)) {
            return WinrtLaunchOutcome::Failed(format!("设置目标 Apple Music 包名失败: {e}"));
        }
        let op = match Launcher::LaunchUriWithOptionsAsync(&target, &options) {
            Ok(op) => op,
            Err(e) => return WinrtLaunchOutcome::Failed(format!("调用 Launcher 失败: {e}")),
        };

        // Poll `IAsyncInfo::Status` up to `timeout` instead of unbounded `.join()`.
        // Windows `AsyncStatus`: 0 = Started, 1 = Completed, 2 = Canceled, 3 = Error.
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match op.Status() {
                Ok(st) if st.0 == 0 => {
                    let rem = deadline.saturating_duration_since(std::time::Instant::now());
                    if rem.is_zero() {
                        let _ = op.Cancel();
                        return WinrtLaunchOutcome::TimedOut;
                    }
                    std::thread::sleep(rem.min(Duration::from_millis(25)));
                }
                Ok(st) if st.0 == 1 => match op.GetResults() {
                    Ok(true) => return WinrtLaunchOutcome::Launched,
                    Ok(false) => return WinrtLaunchOutcome::NotInstalled,
                    Err(e) => {
                        return WinrtLaunchOutcome::Failed(format!("读取 Launcher 返回失败: {e}"));
                    }
                },
                Ok(st) if st.0 == 2 => {
                    return WinrtLaunchOutcome::Failed("Launcher 请求已取消".to_string());
                }
                Ok(_) => match op.GetResults() {
                    Ok(true) => return WinrtLaunchOutcome::Launched,
                    Ok(false) => return WinrtLaunchOutcome::NotInstalled,
                    Err(e) => {
                        return WinrtLaunchOutcome::Failed(format!("等待 Launcher 返回失败: {e}"));
                    }
                },
                Err(e) => {
                    return WinrtLaunchOutcome::Failed(format!("查询 Launcher 状态失败: {e}"));
                }
            }
        }
    }) {
        Ok(outcome) => outcome,
        Err(timeout_err) => return Err(timeout_err),
    };

    let winrt_msg = match winrt_outcome {
        WinrtLaunchOutcome::Launched => return Ok(()),
        WinrtLaunchOutcome::TimedOut => {
            return Err(format!(
                "拉起官方 Apple Music 超时（{} 秒内未响应）",
                OFFICIAL_AM_LAUNCH_TIMEOUT.as_secs()
            ));
        }
        WinrtLaunchOutcome::NotInstalled => "（未检测到官方 Apple Music UWP 包）".to_string(),
        WinrtLaunchOutcome::Failed(e) => format!("（定向拉起失败: {e}）"),
    };

    // Fallback to ShellExecuteW on a dedicated fresh STA thread with a bounded 5s timeout if the
    // Store Apple Music package is not registered under that PFN.
    let shell_uri = musics_uri;
    let shell_code = run_with_bounded_thread("am-uri-shell", timeout, move || {
        let _sta_guard = unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            ComApartmentGuard(hr.is_ok())
        };
        let wide_uri: Vec<u16> = shell_uri.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_open: Vec<u16> = "open\0".encode_utf16().collect();
        let hinst = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(wide_open.as_ptr()),
                PCWSTR(wide_uri.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        hinst.0 as isize
    })?;

    if shell_code <= 32 {
        return Err(format!(
            "拉起 Apple Music 失败（ShellExecuteW={shell_code}）{winrt_msg}"
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn launch_official_apple_music_uri(_uri: &str) -> Result<(), String> {
    Err("仅支持 Windows 平台".to_string())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficialClientAccountInfo {
    pub signed_in: bool,
    pub dsid: Option<String>,
    pub storefront: Option<String>,
    pub subscription_active: bool,
    pub display_name: Option<String>,
    pub library_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LegacyAmLightCredentials {
    pub user_token: Option<String>,
    pub storefront: Option<String>,
}

pub fn apple_storefront_id_to_code(raw: &str) -> Option<String> {
    let digits: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let code = match digits.as_str() {
        "143465" => "cn",
        "143462" => "jp",
        "143441" => "us",
        "143463" => "hk",
        "143470" => "tw",
        "143444" => "gb",
        "143464" => "sg",
        "143466" => "kr",
        "143460" => "au",
        "143455" => "ca",
        "143443" => "de",
        "143442" => "fr",
        "143450" => "it",
        "143454" => "es",
        "143452" => "nl",
        "143459" => "ch",
        "143467" => "in",
        "143473" => "my",
        "143475" => "th",
        "143474" => "ph",
        "143476" => "id",
        "143471" => "vn",
        "143503" => "br",
        "143468" => "mx",
        _ => return None,
    };
    Some(code.to_string())
}

fn normalize_cjk_profile_name(raw: &str) -> String {
    let trimmed = raw.trim();
    for honorific in ["先生", "女士", "同学", "老师"] {
        if let Some(rest) = trimmed.strip_prefix(honorific) {
            let surname = rest.trim();
            if !surname.is_empty() && surname.chars().count() <= 3 {
                return format!("{surname}{honorific}");
            }
        }
    }
    trimmed.to_string()
}

/// Reads the signed-in Apple Music desktop client (`AppleInc.AppleMusicWin_nzyj5cx40ttqa`)
/// account metadata, active subscription flag, storefront region, and profile display name.
pub fn detect_official_am_account() -> OfficialClientAccountInfo {
    let mut info = OfficialClientAccountInfo::default();

    let user_profile = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    let local_appdata = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);

    // 1. PlayActivityFeed.plist in user's Apple Music Library (`DSID`, `store-front`, `sb-enabled`)
    if let Some(ref home) = user_profile {
        let feed_path = home
            .join("Music")
            .join("Apple Music")
            .join("Apple Music Library.musiclibrary")
            .join("preferences")
            .join("PlayActivityFeed.plist");
        if let Ok(bytes) = std::fs::read(&feed_path) {
            if let Ok(plist) = crate::bplist::decode_bplist(&bytes) {
                if let Some(dict) = plist.as_dict() {
                    for (k, v) in dict {
                        if k.len() >= 5 && k.chars().all(|c| c.is_ascii_digit()) {
                            info.signed_in = true;
                            if info.dsid.is_none() {
                                info.dsid = Some(k.clone());
                            }
                            if let Some(events) = v.get("events").and_then(|e| e.as_array()) {
                                for ev in events.iter().rev() {
                                    if ev.get("sb-enabled").and_then(|b| b.as_bool()) == Some(true)
                                    {
                                        info.subscription_active = true;
                                    }
                                    if info.storefront.is_none() {
                                        if let Some(sf_raw) =
                                            ev.get("store-front").and_then(|s| s.as_str())
                                        {
                                            info.storefront = apple_storefront_id_to_code(sf_raw);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(ref local) = local_appdata {
        let pkg_root = local.join("Packages").join(OFFICIAL_AM_PFN);

        // 2. SubscriptionPlayCache/PlayCacheInfo.xml (`cloud-dsid`)
        let play_cache_xml = pkg_root
            .join("LocalCache")
            .join("Local")
            .join("Apple")
            .join("AMPLibraryAgent")
            .join("SubscriptionPlayCache")
            .join("PlayCacheInfo.xml");
        if let Ok(xml) = std::fs::read_to_string(&play_cache_xml) {
            if let Some(pos) = xml.find("<key>cloud-dsid</key>") {
                let tail = &xml[pos + "<key>cloud-dsid</key>".len()..];
                if let (Some(i0), Some(i1)) = (tail.find("<integer>"), tail.find("</integer>")) {
                    let start = i0 + "<integer>".len();
                    if i1 > start {
                        let dsid = tail[start..i1].trim();
                        if !dsid.is_empty()
                            && dsid != "0"
                            && dsid.chars().all(|c| c.is_ascii_digit())
                        {
                            info.signed_in = true;
                            info.subscription_active = true;
                            if info.dsid.is_none() {
                                info.dsid = Some(dsid.to_string());
                            }
                        }
                    }
                }
            }
        }

        // 3. Cached MusicUI social profile JSON (`AC/INetCache/*/profile*.json`)
        let inet_cache = pkg_root.join("AC").join("INetCache");
        if let Ok(subdirs) = std::fs::read_dir(&inet_cache) {
            let mut profile_files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
            for sub in subdirs.flatten() {
                if let Ok(entries) = std::fs::read_dir(sub.path()) {
                    for ent in entries.flatten() {
                        let p = ent.path();
                        let fname = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if fname.starts_with("profile") && fname.ends_with(".json") {
                            let mtime = ent
                                .metadata()
                                .and_then(|m| m.modified())
                                .unwrap_or(std::time::UNIX_EPOCH);
                            profile_files.push((mtime, p));
                        }
                    }
                }
            }
            profile_files.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, p) in profile_files {
                if let Ok(txt) = std::fs::read_to_string(&p) {
                    if let Ok(json) = serde_json::from_str::<Value>(&txt) {
                        if info.display_name.is_none() {
                            if let Some(name) = json
                                .pointer("/resources/personal-social-profiles/me/attributes/name")
                                .and_then(Value::as_str)
                            {
                                let clean = normalize_cjk_profile_name(name);
                                if !clean.is_empty() {
                                    info.display_name = Some(clean);
                                    info.signed_in = true;
                                }
                            }
                        }
                        if info.storefront.is_none() {
                            if let Some(href) = json
                                .pointer("/resources/personal-social-profiles/me/relationships/social-profile/data/0/href")
                                .and_then(Value::as_str)
                            {
                                // Format: "/v1/social/jp/social-profiles/..."
                                if let Some(rest) = href.strip_prefix("/v1/social/") {
                                    if let Some(sf) = rest.split('/').next() {
                                        let sf_low = sf.trim().to_ascii_lowercase();
                                        if (2..=4).contains(&sf_low.len())
                                            && sf_low.chars().all(|c| c.is_ascii_alphabetic())
                                        {
                                            info.storefront = Some(sf_low);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. MediaSharing preferences (`shared-library-name`)
        let sharing_plist = pkg_root
            .join("LocalCache")
            .join("Roaming")
            .join("Apple Computer")
            .join("Preferences")
            .join("com.apple.amp.mediasharingd.plist");
        if let Ok(bytes) = std::fs::read(&sharing_plist) {
            if let Ok(plist) = crate::bplist::decode_bplist(&bytes) {
                if let Some(lib_name) = plist.get("shared-library-name").and_then(|v| v.as_str()) {
                    let trimmed = lib_name.trim();
                    if !trimmed.is_empty() {
                        info.library_name = Some(trimmed.to_string());
                    }
                }
            }
        }
    }

    info
}

fn decode_leveldb_varint(buf: &[u8]) -> Option<(usize, usize)> {
    let mut result: usize = 0;
    let mut shift = 0usize;
    for (i, &b) in buf.iter().take(5).enumerate() {
        result |= ((b & 0x7F) as usize) << shift;
        if (b & 0x80) == 0 {
            return Some((result, i + 1));
        }
        shift += 7;
    }
    None
}

fn extract_leveldb_dom_value_after_key(raw: &[u8], key: &[u8]) -> Option<String> {
    let mut latest: Option<String> = None;
    let mut search_from = 0usize;
    while search_from + key.len() < raw.len() {
        let Some(rel) = raw[search_from..]
            .windows(key.len())
            .position(|w| w == key)
        else {
            break;
        };
        let after_key = search_from + rel + key.len();
        search_from = after_key;

        if let Some((val_len, varint_bytes)) = decode_leveldb_varint(&raw[after_key..]) {
            let val_start = after_key + varint_bytes;
            if (2..=4096).contains(&val_len) && val_start + val_len <= raw.len() {
                let fmt = raw[val_start];
                let payload = &raw[val_start + 1..val_start + val_len];
                let decoded = match fmt {
                    0x01 => Some(String::from_utf8_lossy(payload).into_owned()),
                    0x00 if payload.len() % 2 == 0 => {
                        let u16s: Vec<u16> = payload
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        Some(String::from_utf16_lossy(&u16s))
                    }
                    _ => None,
                };
                if let Some(s) = decoded {
                    let clean = s.trim().to_string();
                    if !clean.is_empty() {
                        latest = Some(clean);
                    }
                }
            }
        }
    }
    latest
}

/// Automatically migrates saved `am_user_token` and `am_storefront` from the previous
/// Tauri/WebView2 `am-light` installation (`%LOCALAPPDATA%\com.local.amlight\EBWebView\Default\Local Storage\leveldb`).
pub fn import_legacy_amlight_credentials() -> LegacyAmLightCredentials {
    let mut out = LegacyAmLightCredentials::default();
    let mut candidate_dirs = Vec::new();
    for env_key in ["LOCALAPPDATA", "APPDATA"] {
        if let Some(base) = std::env::var_os(env_key).map(std::path::PathBuf::from) {
            for folder in ["com.local.amlight", "am-light"] {
                candidate_dirs.push(
                    base.join(folder)
                        .join("EBWebView")
                        .join("Default")
                        .join("Local Storage")
                        .join("leveldb"),
                );
            }
        }
    }

    for dir in candidate_dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if ext == "log" || ext == "ldb" {
                    let mt = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    Some((mt, p))
                } else {
                    None
                }
            })
            .collect();
        // Sort oldest -> newest so newer log entries overwrite older ones
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        for (_, fp) in files {
            let Ok(raw) = std::fs::read(&fp) else {
                continue;
            };
            if let Some(tok_raw) = extract_leveldb_dom_value_after_key(&raw, b"am_user_token") {
                let norm = normalize_user_token(&tok_raw);
                if looks_like_media_user_token(&norm) {
                    out.user_token = Some(norm);
                }
            }
            if let Some(sf_raw) = extract_leveldb_dom_value_after_key(&raw, b"am_storefront") {
                let sf = sf_raw.trim().to_ascii_lowercase();
                if (2..=4).contains(&sf.len()) && sf.chars().all(|c| c.is_ascii_alphabetic()) {
                    out.storefront = Some(sf);
                }
            }
        }
    }

    out
}

pub fn looks_like_media_user_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.to_ascii_lowercase().contains("media-user-token") {
        return !normalize_user_token(trimmed).is_empty();
    }
    let norm = normalize_user_token(trimmed);
    if norm.len() < 56 || norm.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    norm.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '.' | '-' | '_' | ':'))
}

pub fn mask_user_token_preview(token: &str) -> String {
    let t = token.trim();
    if t.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 18 {
        return format!("{}••••", chars.iter().take(4).collect::<String>());
    }
    let head: String = chars[..10].iter().collect();
    let tail: String = chars[chars.len() - 6..].iter().collect();
    format!("{head}••••••••{tail}")
}

// ============================================================================
// Official Apple Music Web SSR Shelves (`/new`, `/radio`) & Motion Video URLs
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditorialShelfKind {
    HomeTopPicks,
    NewFeatureHero,
    HeroFlowcase,
    TrackGrid,
    SquareShelf,
    RadioStationRow,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EditorialItem {
    pub id: String,
    pub kind: String,
    pub play_kind: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub artwork_url: String,
    pub motion_video_url: Option<String>,
    #[serde(default)]
    pub motion_tall_video_url: Option<String>,
    pub storefront: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditorialShelf {
    pub title: String,
    pub subtitle: String,
    pub kind: EditorialShelfKind,
    pub items: Vec<EditorialItem>,
}

/// Drops redundant bilingual English boilerplate subtitles (such as `"Top Picks for You"`,
/// `"Recently Played"`, `"Made For You"`, etc.) when attached under a CJK shelf title, or
/// exact title duplicates, while preserving genuinely informative editorial metadata.
fn sanitize_editorial_shelf_subtitle(title: &str, raw_subtitle: &str) -> String {
    let sub = raw_subtitle.trim();
    if sub.is_empty() {
        return String::new();
    }
    let ttl = title.trim();
    if !ttl.is_empty() && sub.eq_ignore_ascii_case(ttl) {
        return String::new();
    }
    let has_cjk = ttl.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c)
    });
    if has_cjk {
        let lower = sub.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "top picks for you"
                | "top picks"
                | "recently played"
                | "made for you"
                | "official charts"
                | "top albums"
                | "top songs"
                | "personal & recommended stations"
                | "featured live radio"
                | "station genre"
        ) {
            return String::new();
        }
    }
    sub.to_string()
}

fn format_artwork_template_with_crop(raw: &str, w: u32, h: u32, default_crop: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let w_s = w.max(1).to_string();
    let h_s = h.max(1).to_string();
    let mut out = trimmed.to_string();
    if out.contains("{c}") {
        out = out.replace("{c}", default_crop);
    } else if is_apple_mzstatic_url(&out) && out.contains("/{w}x{h}.") {
        // Apple mzstatic.com rejects URLs missing a crop token (e.g. `600x600.jpg` -> HTTP 400);
        // inject `default_crop` only when no explicit Apple crop token (`cc`, `bb`, `sr`, `ac`,
        // `bf`, `mv`) already sits next to `{w}x{h}`.
        out = out.replace("/{w}x{h}.", &format!("/{{w}}x{{h}}{default_crop}."));
    }
    out.replace("{w}", &w_s)
        .replace("{h}", &h_s)
        .replace("{f}", "jpg")
}

fn fill_artwork_template(raw: &str, w: u32, h: u32) -> String {
    format_artwork_template_with_crop(raw, w, h, "bb")
}

/// Formats an Apple Music artist artwork template URL for portrait avatar display:
/// - Replaces `{w}` and `{h}` with `size` (defaults to `600` when `0`), `{c}` with `"cc"`
///   (Apple's face-centered portrait crop), and `{f}` with `"jpg"`.
/// - Preserves any explicit Apple crop token (`cc`, `bb`, `sr`, `ac`, `bf`, `mv`) already
///   present next to `{w}x{h}`.
pub fn format_artist_artwork_template(raw: &str, size: u32) -> String {
    let effective_size = if size == 0 { 600 } else { size };
    format_artwork_template_with_crop(raw, effective_size, effective_size, "cc")
}

const ARTIST_EDITORIAL_ARTWORK_SLOTS: &[&str] = &[
    "storeFlowcase",
    "subscriptionHero",
    "bannerUber",
    "superHeroWide",
    "centeredFullscreenBackground",
    "vipHero",
    "staticDetailSquare",
    "staticDetailTall",
];

fn extract_editorial_artwork_url_from_obj(ed: &Value) -> Option<&str> {
    for slot in ARTIST_EDITORIAL_ARTWORK_SLOTS {
        if let Some(u) = ed
            .get(*slot)
            .and_then(|entry| entry.get("url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(u);
        }
    }
    if let Some(obj) = ed.as_object() {
        for (_, entry) in obj {
            if let Some(u) = entry
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(u);
            }
        }
    }
    None
}

/// Cascading Apple Music artist avatar extractor (handles both catalog and library artist items):
/// 1. `/attributes/artwork/url` (or `/relationships/catalog/data/0/attributes/artwork/url`)
/// 2. `/attributes/editorialArtwork` (or `/relationships/catalog/data/0/attributes/editorialArtwork`),
///    preferring portrait/avatar-friendly slots (`storeFlowcase`, `subscriptionHero`, `bannerUber`,
///    `superHeroWide`, `centeredFullscreenBackground`, `vipHero`, `staticDetailSquare`,
///    `staticDetailTall`) and falling back to any remaining entry with a non-empty `url`
/// 3. `fallback_album_artwork` (e.g. first album's artwork URL from artist views)
pub fn extract_artist_avatar_url(
    artist_item: &Value,
    fallback_album_artwork: Option<&str>,
    size: u32,
) -> Option<String> {
    let effective_size = if size == 0 { 600 } else { size };

    // 1. Direct artist artwork (catalog root or library artist -> catalog relationship)
    if let Some(raw) = artist_item
        .pointer("/attributes/artwork/url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            artist_item
                .pointer("/relationships/catalog/data/0/attributes/artwork/url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    {
        return Some(format_artist_artwork_template(raw, effective_size));
    }

    // 2. Editorial artwork slots (catalog root or library artist -> catalog relationship)
    if let Some(raw) = artist_item
        .pointer("/attributes/editorialArtwork")
        .and_then(extract_editorial_artwork_url_from_obj)
        .or_else(|| {
            artist_item
                .pointer("/relationships/catalog/data/0/attributes/editorialArtwork")
                .and_then(extract_editorial_artwork_url_from_obj)
        })
    {
        return Some(format_artist_artwork_template(raw, effective_size));
    }

    // 3. Fallback album artwork (first album from artist views)
    if let Some(fb) = fallback_album_artwork
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if fb.contains("{w}") || fb.contains("{h}") || fb.contains("{c}") || fb.contains("{f}") {
            return Some(fill_artwork_template(fb, effective_size, effective_size));
        }
        return Some(fb.to_string());
    }

    None
}

fn normalize_editorial_kind(raw: &str) -> (String, String) {
    let low = raw.trim().to_ascii_lowercase();
    match low.as_str() {
        "song" | "songs" | "track" => ("song".to_string(), "songs".to_string()),
        "album" | "albums" => ("album".to_string(), "albums".to_string()),
        "playlist" | "playlists" | "curator" => ("playlist".to_string(), "playlists".to_string()),
        "station" | "stations" | "radiostation" | "radio-station" | "radio-stations"
        | "apple-radio" | "broadcast" => ("station".to_string(), "stations".to_string()),
        "music-video" | "musicvideo" | "music-videos" => {
            ("music-video".to_string(), "music-videos".to_string())
        }
        other => (other.to_string(), other.to_string()),
    }
}

pub fn extract_editorial_motion_video_from_attrs(attrs: &Value) -> Option<String> {
    let ev = attrs.get("editorialVideo").or_else(|| attrs.pointer("/editorialVideo"))?;
    for slot in [
        "motionSquareVideo1x1",
        "motionDetailSquare",
        "motionDetailTall",
        "motionTallVideo3x4",
        "motionDetailHorizontal",
    ] {
        if let Some(v) = ev.pointer(&format!("/{slot}/video")).and_then(Value::as_str) {
            let trimmed = v.trim();
            if !trimmed.is_empty() && (trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn extract_editorial_tall_motion_video_from_attrs(attrs: &Value) -> Option<String> {
    let ev = attrs.get("editorialVideo").or_else(|| attrs.pointer("/editorialVideo"))?;
    for slot in [
        "motionTallVideo3x4",
        "motionDetailTall",
        "motionSquareVideo1x1",
        "motionDetailSquare",
    ] {
        if let Some(v) = ev.pointer(&format!("/{slot}/video")).and_then(Value::as_str) {
            let trimmed = v.trim();
            if !trimmed.is_empty() && (trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_editorial_motion_video_from_node(node: &Value) -> Option<String> {
    if let Some(u) = extract_editorial_motion_video_from_attrs(node) {
        return Some(u);
    }
    if let Some(attrs) = node.get("attributes") {
        if let Some(u) = extract_editorial_motion_video_from_attrs(attrs) {
            return Some(u);
        }
    }
    for key in [
        "motionDetailSquare",
        "motionSquareVideo1x1",
        "motionDetailTall",
        "video",
    ] {
        if let Some(v) = node.pointer(&format!("/{key}/video")).and_then(Value::as_str) {
            let t = v.trim();
            if t.starts_with("http://") || t.starts_with("https://") {
                return Some(t.to_string());
            }
        }
        if let Some(v) = node.get(key).and_then(Value::as_str) {
            let t = v.trim();
            if (t.starts_with("http://") || t.starts_with("https://")) && t.contains(".m3u8") {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn extract_web_item_descriptor(item: &Value) -> (String, String, String) {
    for ptr in [
        "/contentDescriptor",
        "/playAction/contentDescriptor",
        "/link/segue/destination/contentDescriptor",
        "/overlay/playAction/contentDescriptor",
    ] {
        if let Some(cd) = item.pointer(ptr) {
            let raw_kind = cd.get("kind").and_then(Value::as_str).unwrap_or("");
            let id = cd
                .pointer("/identifiers/storeAdamID")
                .or_else(|| cd.pointer("/identifiers/cloudLibraryID"))
                .or_else(|| cd.get("id"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            if !id.is_empty() {
                let (k, pk) = normalize_editorial_kind(raw_kind);
                return (id, k, pk);
            }
        }
    }
    if let Some(id) = item
        .pointer("/identifiers/storeAdamID")
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)
    {
        let raw_kind = item.get("type").and_then(Value::as_str).unwrap_or("album");
        let (k, pk) = normalize_editorial_kind(raw_kind);
        return (id.to_string(), k, pk);
    }
    (String::new(), String::new(), String::new())
}

fn extract_web_artwork_url_for_kind(item: &Value, is_wide: bool, kind: &str) -> String {
    let is_artist = matches!(kind, "artist" | "artists" | "library-artists");
    if is_artist {
        if let Some(u) = extract_artist_avatar_url(item, None, 600) {
            return u;
        }
    }
    let raw = item
        .pointer("/artwork/dictionary/url")
        .or_else(|| item.pointer("/artwork/url"))
        .or_else(|| {
            if is_artist {
                item.pointer("/editorialArtwork/storeFlowcase/url")
                    .or_else(|| item.pointer("/editorialArtwork/subscriptionHero/url"))
                    .or_else(|| item.pointer("/editorialArtwork/bannerUber/url"))
                    .or_else(|| item.pointer("/editorialArtwork/superHeroWide/url"))
            } else {
                item.pointer("/editorialArtwork/superHeroWide/url")
                    .or_else(|| item.pointer("/editorialArtwork/subscriptionHero/url"))
                    .or_else(|| item.pointer("/editorialArtwork/storeFlowcase/url"))
            }
        })
        .or_else(|| item.pointer("/attributes/artwork/url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if is_artist {
        format_artist_artwork_template(raw, 600)
    } else if is_wide {
        fill_artwork_template(raw, 960, 540)
    } else {
        fill_artwork_template(raw, 600, 600)
    }
}

#[allow(dead_code)]
fn extract_web_artwork_url(item: &Value, is_wide: bool) -> String {
    extract_web_artwork_url_for_kind(item, is_wide, "")
}

pub fn parse_serialized_server_data_shelves(html: &str, storefront: &str) -> Vec<EditorialShelf> {
    let Some(id_pos) = html.find("id=\"serialized-server-data\"") else {
        return Vec::new();
    };
    let Some(gt_rel) = html[id_pos..].find('>') else {
        return Vec::new();
    };
    let json_start = id_pos + gt_rel + 1;
    let Some(end_rel) = html[json_start..].find("</script>") else {
        return Vec::new();
    };
    let json_str = html[json_start..json_start + end_rel].trim();
    let Ok(root) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };

    let sf = if storefront.trim().is_empty() {
        "cn".to_string()
    } else {
        storefront.trim().to_ascii_lowercase()
    };

    let mut shelves = Vec::new();
    let Some(data_arr) = root.get("data").and_then(Value::as_array) else {
        return shelves;
    };

    for page_entry in data_arr {
        let Some(sections) = page_entry
            .pointer("/data/sections")
            .and_then(Value::as_array)
        else {
            continue;
        };

        for sec in sections {
            let sec_kind_hint = sec.get("itemKind").and_then(Value::as_str).unwrap_or("");
            let title = sec
                .pointer("/header/item/titleLink/title")
                .or_else(|| sec.pointer("/header/item/title"))
                .or_else(|| sec.pointer("/header/title"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let shelf_sub = sec
                .pointer("/header/item/subtitle")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            let Some(raw_items) = sec.get("items").and_then(Value::as_array) else {
                continue;
            };
            if raw_items.is_empty() {
                continue;
            }

            let first_ik = raw_items
                .first()
                .and_then(|x| x.get("itemKind").and_then(Value::as_str))
                .unwrap_or(sec_kind_hint);
            let shelf_kind = match first_ik {
                "flowcaseLockup" | "heroLockup" | "superHeroBanner" => {
                    EditorialShelfKind::NewFeatureHero
                }
                "trackLockup" | "songLockup" => EditorialShelfKind::TrackGrid,
                "stationLockup" | "liveRadioLockup" | "radioStationLockup" => {
                    EditorialShelfKind::RadioStationRow
                }
                _ => {
                    if title.contains("广播") || title.contains("电台") || title.contains("Radio") {
                        EditorialShelfKind::RadioStationRow
                    } else {
                        EditorialShelfKind::SquareShelf
                    }
                }
            };
            let is_wide = matches!(
                shelf_kind,
                EditorialShelfKind::HeroFlowcase | EditorialShelfKind::NewFeatureHero
            );

            let mut parsed_items = Vec::new();
            for it in raw_items.iter().take(24) {
                let it_title = it
                    .get("title")
                    .or_else(|| it.get("heading"))
                    .or_else(|| it.pointer("/titleLink/title"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mut sub = it
                    .get("subtitle")
                    .or_else(|| it.get("subheading"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if sub.is_empty() {
                    if let Some(links) = it.get("subtitleLinks").and_then(Value::as_array) {
                        let names: Vec<&str> = links
                            .iter()
                            .filter_map(|l| l.get("title").and_then(Value::as_str))
                            .collect();
                        sub = names.join("、");
                    }
                }
                let badge = it
                    .get("heading")
                    .or_else(|| it.get("badge"))
                    .or_else(|| it.get("editorialBadge"))
                    .or_else(|| it.get("eyebrow"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();

                let (mut id, mut kind, mut play_kind) = extract_web_item_descriptor(it);
                if id.is_empty() && is_wide {
                    // Promo banner may link via action URL or child lockup
                    if let Some(url) = it.pointer("/link/segue/destination/url").and_then(Value::as_str) {
                        if let Some(seg) = url.trim_end_matches('/').rsplit('/').next() {
                            id = seg.to_string();
                        }
                    }
                }
                if kind.is_empty() {
                    if shelf_kind == EditorialShelfKind::TrackGrid {
                        kind = "song".to_string();
                        play_kind = "songs".to_string();
                    } else if shelf_kind == EditorialShelfKind::RadioStationRow {
                        kind = "station".to_string();
                        play_kind = "stations".to_string();
                    } else {
                        kind = "album".to_string();
                        play_kind = "albums".to_string();
                    }
                }
                let artwork_url = extract_web_artwork_url_for_kind(it, is_wide, &kind);
                let motion_video_url = extract_editorial_motion_video_from_node(it);

                if it_title.is_empty() && artwork_url.is_empty() {
                    continue;
                }
                if id.is_empty() && !is_wide {
                    continue;
                }

                parsed_items.push(EditorialItem {
                    id,
                    kind: kind.clone(),
                    play_kind,
                    title: if it_title.is_empty() {
                        badge.clone()
                    } else {
                        it_title
                    },
                    subtitle: sub,
                    badge: if is_wide && !badge.is_empty() {
                        badge
                    } else if kind == "station" {
                        "LIVE".to_string()
                    } else {
                        String::new()
                    },
                    artwork_url,
                    motion_video_url,
                    motion_tall_video_url: None,
                    storefront: sf.clone(),
                });
            }

            if !parsed_items.is_empty() {
                let final_title = if title.is_empty() {
                    match shelf_kind {
                        EditorialShelfKind::HomeTopPicks => "为你精选".to_string(),
                        EditorialShelfKind::NewFeatureHero | EditorialShelfKind::HeroFlowcase => {
                            String::new()
                        }
                        EditorialShelfKind::TrackGrid => "热门新歌".to_string(),
                        EditorialShelfKind::RadioStationRow => "Apple Music 广播电台".to_string(),
                        EditorialShelfKind::SquareShelf => "推荐精选".to_string(),
                    }
                } else {
                    title
                };
                let final_sub = sanitize_editorial_shelf_subtitle(&final_title, &shelf_sub);
                shelves.push(EditorialShelf {
                    title: final_title,
                    subtitle: final_sub,
                    kind: shelf_kind,
                    items: parsed_items,
                });
            }
        }
    }

    shelves
}

pub async fn fetch_apple_music_web_shelves(
    storefront: &str,
    page: &str,
) -> Result<Vec<EditorialShelf>, String> {
    let sf = if storefront.trim().is_empty() {
        "cn"
    } else {
        storefront.trim()
    };
    let clean_page = match page.trim() {
        "radio" => "radio",
        _ => "new",
    };
    let url = format!("{WEB_ORIGIN}/{sf}/{clean_page}");
    let resp = HTTP_CLIENT
        .get(&url)
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .send()
        .await
        .map_err(|e| format!("拉取 Apple Music 官方网页失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Apple Music 官方网页 HTTP {}", resp.status()));
    }
    let html = resp
        .text()
        .await
        .map_err(|e| format!("读取官方网页内容失败: {e}"))?;
    let mut shelves = parse_serialized_server_data_shelves(&html, sf);
    // Official Browse (/new) & Radio (/radio) use crisp static artwork; dynamic covers are Home & Lyrics only
    for sh in &mut shelves {
        for it in &mut sh.items {
            it.motion_video_url = None;
            it.motion_tall_video_url = None;
        }
    }
    if shelves.is_empty() {
        return Err("未能从官方网页解析出推荐栏目".to_string());
    }
    Ok(shelves)
}

fn parse_amp_resource_to_editorial_item(v: &Value, sf: &str, artwork_dim: u32) -> Option<EditorialItem> {
    let id = v.get("id").and_then(Value::as_str)?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let raw_type = v.get("type").and_then(Value::as_str).unwrap_or("albums");
    let (kind, play_kind) = normalize_editorial_kind(raw_type);
    let attrs = v.get("attributes")?;
    let title = attrs
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }
    let subtitle = attrs
        .get("artistName")
        .or_else(|| attrs.get("curatorName"))
        .or_else(|| attrs.pointer("/editorialNotes/short"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let subtitle = if subtitle.is_empty() && kind == "station" {
        "广播电台".to_string()
    } else {
        subtitle
    };
    let badge = if attrs
        .get("audioTraits")
        .and_then(Value::as_array)
        .map(|a| a.iter().any(|t| t.as_str() == Some("atmos")))
        .unwrap_or(false)
    {
        "空间音频".to_string()
    } else if kind == "station" {
        "广播电台".to_string()
    } else {
        String::new()
    };
    let artwork_url = if matches!(kind.as_str(), "artist" | "artists" | "library-artists") {
        extract_artist_avatar_url(v, None, artwork_dim).unwrap_or_default()
    } else {
        let raw_art = attrs
            .pointer("/artwork/url")
            .and_then(Value::as_str)
            .unwrap_or("");
        fill_artwork_template(raw_art, artwork_dim, artwork_dim)
    };
    let motion_video_url = extract_editorial_motion_video_from_attrs(attrs);
    let motion_tall_video_url = extract_editorial_tall_motion_video_from_attrs(attrs);
    Some(EditorialItem {
        id,
        kind,
        play_kind,
        title,
        subtitle,
        badge,
        artwork_url,
        motion_video_url,
        motion_tall_video_url,
        storefront: sf.to_string(),
    })
}

/// Batch-verifies `editorialVideo` availability once for ALL Home items (albums, playlists,
/// personal stations, and mood stations) whose initial response did not inline `editorialVideo`.
async fn confirm_home_shelves_motion_artwork(
    shelves: &mut [EditorialShelf],
    sf: &str,
    utok: Option<&str>,
) {
    let mut album_ids: Vec<String> = Vec::new();
    let mut playlist_ids: Vec<String> = Vec::new();
    let mut station_ids: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for sh in shelves.iter() {
        for it in &sh.items {
            if it.motion_video_url.is_some()
                && (sh.kind != EditorialShelfKind::HomeTopPicks
                    || it.motion_tall_video_url.is_some())
            {
                continue;
            }
            let id = it.id.trim();
            if id.is_empty()
                || id.starts_with("i.")
                || id.starts_with("l.")
                || id.starts_with("p.")
            {
                continue;
            }
            let dedup_key = format!("{}:{}", it.play_kind, id);
            if !seen.insert(dedup_key) {
                continue;
            }
            match it.play_kind.as_str() {
                "albums" => album_ids.push(id.to_string()),
                "playlists" => playlist_ids.push(id.to_string()),
                "stations" => station_ids.push(id.to_string()),
                _ => {}
            }
        }
    }

    let mut found_sq: HashMap<String, String> = HashMap::new();
    let mut found_tall: HashMap<String, String> = HashMap::new();

    let mut batch_tasks = Vec::new();
    for (resource, ids) in [
        ("stations", station_ids),
        ("playlists", playlist_ids),
        ("albums", album_ids),
    ] {
        for chunk in ids.chunks(25) {
            if chunk.is_empty() {
                continue;
            }
            let joined = chunk.join(",");
            let encoded_ids: String = url::form_urlencoded::byte_serialize(joined.as_bytes()).collect();
            let path = format!(
                "v1/catalog/{sf}/{resource}?ids={encoded_ids}&extend=editorialVideo&l=zh-Hans-CN"
            );
            let tok_opt = utok.map(str::to_string);
            let sf_s = sf.to_string();
            batch_tasks.push(tokio::spawn(async move {
                fetch_am_api(path, tok_opt, None, Some(sf_s)).await.ok()
            }));
        }
    }

    for task in batch_tasks {
        if let Ok(Some(json)) = task.await {
            if let Some(arr) = json.get("data").and_then(Value::as_array) {
                for entry in arr {
                    let Some(id) = entry.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(attrs) = entry.get("attributes") else {
                        continue;
                    };
                    if let Some(sq) = extract_editorial_motion_video_from_attrs(attrs) {
                        found_sq.insert(id.to_string(), sq);
                    }
                    if let Some(tl) = extract_editorial_tall_motion_video_from_attrs(attrs) {
                        found_tall.insert(id.to_string(), tl);
                    }
                }
            }
        }
    }

    if found_sq.is_empty() && found_tall.is_empty() {
        return;
    }
    for sh in shelves.iter_mut() {
        for it in &mut sh.items {
            if it.motion_video_url.is_none() {
                if let Some(u) = found_sq.get(&it.id) {
                    it.motion_video_url = Some(u.clone());
                }
            }
            if it.motion_tall_video_url.is_none() {
                if let Some(u) = found_tall.get(&it.id) {
                    it.motion_tall_video_url = Some(u.clone());
                }
            }
        }
    }
}

fn build_personalized_home_shelves(
    rec_groups: Vec<(String, Vec<EditorialItem>)>,
    recent_items: Vec<EditorialItem>,
) -> Vec<EditorialShelf> {
    let mut shelves: Vec<EditorialShelf> = Vec::new();

    // Build Shelf 1: `为你精选` (`HomeTopPicks` tall 3:4 portrait cards matching official Apple Music!)
    // Priority: Personal/Mood stations -> Top animated Mixes/Playlists -> Latest Releases / Recent Picks
    let mut top_picks: Vec<EditorialItem> = Vec::new();
    let mut picked_ids = std::collections::HashSet::new();
    let mut push_pick = |it: &EditorialItem, eyebrow: &str, max_n: usize| {
        if top_picks.len() >= max_n || !picked_ids.insert(it.id.clone()) {
            return;
        }
        let mut p = it.clone();
        p.badge = eyebrow.to_string();
        top_picks.push(p);
    };

    // 1. User's personal station & animated stations first (e.g. "xxx的电台", Discovery Station, Mood Stations)
    for (gt, items) in &rec_groups {
        let is_station_group = gt.contains("电台")
            || gt.contains("ステーション")
            || gt.contains("心情")
            || gt.contains("ムード")
            || gt.to_ascii_lowercase().contains("station")
            || gt.to_ascii_lowercase().contains("mood");
        if is_station_group {
            for it in items
                .iter()
                .filter(|x| x.motion_video_url.is_some() || x.kind == "station")
                .take(2)
            {
                let lbl = if gt.contains("心情") || gt.contains("ムード") {
                    "符合心情的音乐"
                } else {
                    "为你推荐"
                };
                push_pick(it, lbl, 8);
            }
        }
    }
    // 2. Top personalized mixes & new releases
    for (gt, items) in &rec_groups {
        if gt.contains("最近播放") || gt.contains("最近の再生") {
            continue;
        }
        let lbl = if gt.contains("新发行") || gt.contains("ニューリリース") {
            "新发行"
        } else if gt.contains("歌单") || gt.contains("Mix") {
            "为你推荐"
        } else {
            gt.as_str()
        };
        if let Some(best) = items
            .iter()
            .find(|x| x.motion_tall_video_url.is_some() || x.motion_video_url.is_some())
            .or_else(|| items.first())
        {
            push_pick(best, lbl, 8);
        }
    }
    // 3. Fill remaining slots up to 6 with animated items from recent/recommendations
    for it in &recent_items {
        if it.motion_video_url.is_some() {
            push_pick(it, "为你推荐", 6);
        }
    }

    if !top_picks.is_empty() {
        shelves.push(EditorialShelf {
            title: "为你精选".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: top_picks,
        });
    }

    // Build Shelf 2: `最近播放` (prefer recommendations `最近播放` if it already has inline motion, else `v1/me/recent/played`)
    let mut added_recent = false;
    if let Some((_, rec_recent)) = rec_groups
        .iter()
        .find(|(gt, _)| gt.contains("最近播放") || gt.contains("最近の再生"))
    {
        shelves.push(EditorialShelf {
            title: "最近播放".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: rec_recent.clone(),
        });
        added_recent = true;
    } else if !recent_items.is_empty() {
        shelves.push(EditorialShelf {
            title: "最近播放".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: recent_items,
        });
        added_recent = true;
    }

    // Remaining personalized recommendation shelves (Mixes, New Releases, Anime/Genres, Recommended Stations, Moods, Decades...)
    for (gt, items) in rec_groups {
        if added_recent && (gt.contains("最近播放") || gt.contains("最近の再生")) {
            continue;
        }
        if shelves.len() >= 14 {
            break;
        }
        shelves.push(EditorialShelf {
            title: gt,
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items,
        });
    }

    shelves
}

fn build_fallback_chart_home_shelves(cj: &Value, sf: &str) -> Vec<EditorialShelf> {
    let mut shelves: Vec<EditorialShelf> = Vec::new();
    let mut picks: Vec<EditorialItem> = Vec::new();
    let mut chart_shelves: Vec<EditorialShelf> = Vec::new();

    if let Some(pl_arr) = cj
        .pointer("/results/playlists/0/data")
        .and_then(Value::as_array)
    {
        let items: Vec<EditorialItem> = pl_arr
            .iter()
            .filter_map(|v| parse_amp_resource_to_editorial_item(v, sf, 480))
            .collect();
        for it in &items {
            if it.motion_video_url.is_some() && picks.len() < 4 {
                let mut p = it.clone();
                p.badge = "编辑精选歌单".to_string();
                picks.push(p);
            }
        }
        if !items.is_empty() {
            chart_shelves.push(EditorialShelf {
                title: "热门精选歌单".to_string(),
                subtitle: String::new(),
                kind: EditorialShelfKind::SquareShelf,
                items,
            });
        }
    }
    if let Some(alb_arr) = cj
        .pointer("/results/albums/0/data")
        .and_then(Value::as_array)
    {
        let items: Vec<EditorialItem> = alb_arr
            .iter()
            .filter_map(|v| parse_amp_resource_to_editorial_item(v, sf, 480))
            .collect();
        for it in &items {
            if it.motion_video_url.is_some() && picks.len() < 6 {
                let mut p = it.clone();
                p.badge = "热门精选专辑".to_string();
                picks.push(p);
            }
        }
        if !items.is_empty() {
            chart_shelves.push(EditorialShelf {
                title: "热门专辑".to_string(),
                subtitle: String::new(),
                kind: EditorialShelfKind::SquareShelf,
                items,
            });
        }
    }
    if let Some(song_arr) = cj
        .pointer("/results/songs/0/data")
        .and_then(Value::as_array)
    {
        let items: Vec<EditorialItem> = song_arr
            .iter()
            .take(12)
            .filter_map(|v| parse_amp_resource_to_editorial_item(v, sf, 160))
            .collect();
        if !items.is_empty() {
            chart_shelves.push(EditorialShelf {
                title: "飙升单曲榜单".to_string(),
                subtitle: String::new(),
                kind: EditorialShelfKind::TrackGrid,
                items,
            });
        }
    }
    if !picks.is_empty() {
        shelves.push(EditorialShelf {
            title: "为你精选".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: picks,
        });
    }
    shelves.extend(chart_shelves);
    shelves
}

pub async fn fetch_home_editorial_shelves(
    storefront: &str,
    user_token: Option<&str>,
) -> Result<Vec<EditorialShelf>, String> {
    let sf = if storefront.trim().is_empty() {
        "cn"
    } else {
        storefront.trim()
    };
    let utok = user_token
        .map(normalize_user_token)
        .filter(|s| !s.is_empty());

    let mut shelves: Vec<EditorialShelf> = Vec::new();
    let loc = crate::i18n::am_api_locale();

    if let Some(ref tok) = utok {
        // Official Apple Music Personalized Home: Recommendations (up to 20 groups: Top Picks, Mixes,
        // Recently Played, New Releases, Stations / Personal Station, Mood Stations) + Recent Played!
        let rec_path = format!("v1/me/recommendations?l={loc}&limit=20&extend=editorialVideo&extend%5Balbums%5D=editorialVideo&extend%5Bplaylists%5D=editorialVideo&extend%5Bstations%5D=editorialVideo");
        let recent_path = format!("v1/me/recent/played?l={loc}&limit=12&extend=editorialVideo&extend%5Balbums%5D=editorialVideo&extend%5Bplaylists%5D=editorialVideo&extend%5Bstations%5D=editorialVideo");
        let tok1 = tok.clone();
        let sf1 = sf.to_string();
        let rec_task = tokio::spawn(async move {
            fetch_am_api(rec_path, Some(tok1), None, Some(sf1)).await
        });
        let tok2 = tok.clone();
        let sf2 = sf.to_string();
        let recent_task = tokio::spawn(async move {
            fetch_am_api(recent_path, Some(tok2), None, Some(sf2)).await
        });
        let rec_res = rec_task
            .await
            .unwrap_or_else(|e| Err(format!("rec task join err: {e}")));
        let recent_res = recent_task
            .await
            .unwrap_or_else(|e| Err(format!("recent task join err: {e}")));

        let mut rec_groups: Vec<(String, Vec<EditorialItem>)> = Vec::new();
        let mut recent_items: Vec<EditorialItem> = Vec::new();

        if let Ok(rec_json) = rec_res {
            if let Some(groups) = rec_json.get("data").and_then(Value::as_array) {
                for g in groups.iter().take(18) {
                    let g_title = g
                        .pointer("/attributes/title/stringForDisplay")
                        .and_then(Value::as_str)
                        .unwrap_or("为你推荐")
                        .trim()
                        .to_string();
                    let items: Vec<EditorialItem> = g
                        .pointer("/relationships/contents/data")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| parse_amp_resource_to_editorial_item(v, sf, 600))
                                .collect()
                        })
                        .unwrap_or_default();
                    if !items.is_empty() {
                        rec_groups.push((g_title, items));
                    }
                }
            }
        }
        if let Ok(rj) = recent_res {
            if let Some(arr) = rj.get("data").and_then(Value::as_array) {
                recent_items = arr
                    .iter()
                    .filter_map(|v| parse_amp_resource_to_editorial_item(v, sf, 600))
                    .collect();
            }
        }

        shelves.extend(build_personalized_home_shelves(rec_groups, recent_items));
    }

    // Fallback (signed out or empty recommendations): official Charts + Spotlight
    if shelves.is_empty() {
        let charts_path = format!(
            "v1/catalog/{sf}/charts?types=albums,playlists,songs&extend=editorialVideo,editorialArtwork,editorialNotes,audioTraits&limit=18&l={loc}"
        );
        if let Ok(cj) = fetch_am_api(charts_path, utok.clone(), None, Some(sf.to_string())).await {
            shelves.extend(build_fallback_chart_home_shelves(&cj, sf));
        }
    }

    if shelves.is_empty() {
        return fetch_apple_music_web_shelves(sf, "new").await;
    }

    // Automatically confirm motion cover availability once for EVERY Home item (albums, playlists, stations)
    confirm_home_shelves_motion_artwork(&mut shelves, sf, utok.as_deref()).await;

    Ok(shelves)
}

/// Fetches authentic Apple Music Radio shelves directly via `amp-api.music.apple.com`
/// (avoiding `music.apple.com/{sf}/radio` GeoIP redirects to `/cn/new`):
/// 1. User's personal, mood, artist & recently played stations (`v1/me/recent/radio-stations` + `v1/me/recommendations`)
/// 2. Official Apple Music Live Radio channels (`filter[featured]=apple-music-live-radio`)
/// 3. Official Station Genres & their track-based stations (`v1/catalog/{sf}/station-genres`)
pub async fn fetch_official_radio_shelves(
    storefront: &str,
    user_token: Option<String>,
) -> Result<Vec<EditorialShelf>, String> {
    let sf = if storefront.trim().is_empty() {
        "cn"
    } else {
        storefront.trim()
    };
    let utok = user_token
        .as_deref()
        .map(normalize_user_token)
        .filter(|s| !s.is_empty());

    let mut shelves: Vec<EditorialShelf> = Vec::new();

    // 1. Personal / Recent / Recommended Stations + 2. Live Radio + 3. Station Genres — all in PARALLEL!
    let loc = crate::i18n::am_api_locale();

    let personal_fut = async {
        let Some(utok_ref) = utok.as_ref() else {
            return None;
        };
        let rec_recent_path = format!("v1/me/recent/radio-stations?limit=12&l={loc}");
        let rec_path = format!("v1/me/recommendations?limit=15&l={loc}");
        let (recent_res, rec_res) = tokio::join!(
            fetch_am_api(rec_recent_path, Some(utok_ref.clone()), None, Some(sf.to_string())),
            fetch_am_api(rec_path, Some(utok_ref.clone()), None, Some(sf.to_string())),
        );

        let mut seen = HashSet::new();
        let mut personal_items: Vec<EditorialItem> = Vec::new();
        if let Ok(rj) = recent_res {
            if let Some(arr) = rj.get("data").and_then(Value::as_array) {
                for v in arr {
                    if let Some(mut it) = parse_amp_resource_to_editorial_item(v, sf, 600) {
                        it.motion_video_url = None;
                        it.motion_tall_video_url = None;
                        it.badge = if v
                            .pointer("/attributes/isLive")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            "LIVE".to_string()
                        } else {
                            String::new()
                        };
                        if seen.insert(it.id.clone()) {
                            personal_items.push(it);
                        }
                    }
                }
            }
        }
        if let Ok(recj) = rec_res {
            if let Some(groups) = recj.get("data").and_then(Value::as_array) {
                for g in groups {
                    if let Some(arr) = g
                        .pointer("/relationships/contents/data")
                        .and_then(Value::as_array)
                    {
                        for v in arr {
                            if v.get("type").and_then(Value::as_str) != Some("stations") {
                                continue;
                            }
                            if let Some(mut it) = parse_amp_resource_to_editorial_item(v, sf, 600) {
                                it.motion_video_url = None;
                                it.motion_tall_video_url = None;
                                it.badge = if v
                                    .pointer("/attributes/isLive")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false)
                                {
                                    "LIVE".to_string()
                                } else {
                                    String::new()
                                };
                                if seen.insert(it.id.clone()) {
                                    personal_items.push(it);
                                }
                            }
                        }
                    }
                }
            }
        }
        (!personal_items.is_empty()).then(|| EditorialShelf {
            title: "你的专属与常用电台".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::RadioStationRow,
            items: personal_items,
        })
    };

    let live_fut = async {
        let mut live_items: Vec<EditorialItem> = Vec::new();
        for live_sf in [sf, "jp", "us"] {
            let p = format!(
                "v1/catalog/{live_sf}/stations?filter[featured]=apple-music-live-radio&l={loc}"
            );
            if let Ok(lj) = fetch_am_api(p, utok.clone(), None, Some(live_sf.to_string())).await {
                if let Some(arr) = lj.get("data").and_then(Value::as_array) {
                    for v in arr {
                        if let Some(mut it) = parse_amp_resource_to_editorial_item(v, live_sf, 600) {
                            it.motion_video_url = None;
                            it.motion_tall_video_url = None;
                            it.badge = "LIVE".to_string();
                            if it.subtitle.is_empty() || it.subtitle == "广播电台" {
                                if let Some(tag) = v
                                    .pointer("/attributes/editorialNotes/tagline")
                                    .or_else(|| v.pointer("/attributes/editorialNotes/short"))
                                    .and_then(Value::as_str)
                                {
                                    let t = tag.trim();
                                    if !t.is_empty() {
                                        it.subtitle = t.to_string();
                                    }
                                }
                            }
                            live_items.push(it);
                        }
                    }
                }
            }
            if !live_items.is_empty() {
                break;
            }
        }
        (!live_items.is_empty()).then(|| EditorialShelf {
            title: "Apple Music 广播电台".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::RadioStationRow,
            items: live_items,
        })
    };

    let genres_fut = async {
        let mut genres: Vec<(String, String, String)> = Vec::new();
        for g_sf in [sf, "jp", "us"] {
            let gp = format!("v1/catalog/{g_sf}/station-genres?limit=8&l={loc}");
            if let Ok(gj) = fetch_am_api(gp, utok.clone(), None, Some(g_sf.to_string())).await {
                if let Some(arr) = gj.get("data").and_then(Value::as_array) {
                    for g in arr.iter().take(4) {
                        let gid = g.get("id").and_then(Value::as_str).unwrap_or("").trim();
                        let gname = g
                            .pointer("/attributes/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !gid.is_empty() && !gname.is_empty() {
                            genres.push((g_sf.to_string(), gid.to_string(), gname.to_string()));
                        }
                    }
                }
            }
            if !genres.is_empty() {
                break;
            }
        }

        let mut genre_futs = Vec::new();
        for (g_sf, gid, gname) in genres {
            let ut = utok.clone();
            genre_futs.push(async move {
                let sp = format!("v1/catalog/{g_sf}/station-genres/{gid}/stations?limit=12&l={loc}");
                let json = fetch_am_api(sp, ut, None, Some(g_sf.clone())).await.ok()?;
                let arr = json.get("data").and_then(Value::as_array)?;
                let mut items = Vec::new();
                for v in arr {
                    if let Some(mut it) = parse_amp_resource_to_editorial_item(v, &g_sf, 600) {
                        it.motion_video_url = None;
                        it.motion_tall_video_url = None;
                        it.badge.clear();
                        items.push(it);
                    }
                }
                (!items.is_empty()).then(|| EditorialShelf {
                    title: format!("{gname} 电台"),
                    subtitle: String::new(),
                    kind: EditorialShelfKind::RadioStationRow,
                    items,
                })
            });
        }
        futures_join_all_bounded(genre_futs).await
    };

    let (personal_opt, live_opt, genre_shelves) = tokio::join!(personal_fut, live_fut, genres_fut);
    if let Some(s) = personal_opt {
        shelves.push(s);
    }
    if let Some(s) = live_opt {
        shelves.push(s);
    }
    for sh in genre_shelves {
        if let Some(s) = sh {
            shelves.push(s);
        }
    }

    if shelves.is_empty() {
        return Err("未能加载 Apple Music 广播电台栏目".to_string());
    }
    Ok(shelves)
}

async fn futures_join_all_bounded<F, T>(futs: Vec<F>) -> Vec<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let mut handles = Vec::with_capacity(futs.len());
    for f in futs {
        handles.push(tokio::spawn(f));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(v) = h.await {
            out.push(v);
        }
    }
    out
}

#[inline]
pub fn is_apple_catalog_numeric_id(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

fn strip_single_suffix(raw: &str) -> Option<&str> {
    let t = raw.trim();
    for sep in [" - ", " – ", " — ", " － "] {
        if let Some((prefix, suffix)) = t.rsplit_once(sep) {
            if suffix.trim().eq_ignore_ascii_case("single") {
                return Some(prefix.trim());
            }
        }
    }
    None
}

fn artist_tokens_match(want_artist: &str, cand_artist: &str) -> bool {
    let wa = crate::backends::normalize_match_text(want_artist);
    let ca = crate::backends::normalize_match_text(cand_artist);
    if wa.is_empty() || ca.is_empty() {
        return false;
    }
    if wa == ca {
        return true;
    }
    let split_tokens = |s: &str| -> Vec<String> {
        s.split(&['/', ',', '&', '、', '，', ';'][..])
            .map(crate::backends::normalize_match_text)
            .filter(|p| !p.is_empty())
            .collect()
    };
    let w_parts = split_tokens(want_artist);
    let c_parts = split_tokens(cand_artist);
    w_parts.iter().any(|wp| {
        c_parts.iter().any(|cp| {
            cp == wp
                || (wp.chars().count() >= 2
                    && cp.chars().count() >= 2
                    && (cp.contains(wp) || wp.contains(cp)))
        })
    })
}

/// Strictly validates whether an Apple Music album search candidate matches the playing track's
/// artist AND exact edition-preserving album (or `<title> - Single` when album is absent) with
/// bidirectional edition-tag parity before adopting its editorial motion video.
/// Prevents unrelated albums or different editions (e.g., Studio/Deluxe vs Vevo Live EP) from
/// overwriting the playing song's real cover artwork.
pub fn motion_album_candidate_matches(
    want_title: &str,
    want_artist: &str,
    want_album: &str,
    cand_album_name: &str,
    cand_artist_name: &str,
) -> bool {
    if !artist_tokens_match(want_artist, cand_artist_name) {
        return false;
    }
    let cand_norm = crate::backends::normalize_edition_preserving_text(cand_album_name);
    if cand_norm.is_empty() {
        return false;
    }
    let want_album_trimmed = want_album.trim();
    if !want_album_trimmed.is_empty() {
        let alb_norm = crate::backends::normalize_edition_preserving_text(want_album_trimmed);
        if alb_norm.is_empty() || cand_norm != alb_norm {
            return false;
        }
        let want_tags = crate::backends::edition_tag_mask(want_title)
            | crate::backends::edition_tag_mask(want_album_trimmed);
        let cand_tags = crate::backends::edition_tag_mask(cand_album_name);
        return want_tags == cand_tags;
    }

    // Only when `want_album` is empty (single-track metadata with no album name) allow matching
    // `want_title` against `<want_title>` or `<want_title> - Single`, still enforcing strict
    // edition-preserving equality and bidirectional edition-tag parity.
    let want_title_trimmed = want_title.trim();
    let title_norm = crate::backends::normalize_edition_preserving_text(want_title_trimmed);
    if title_norm.is_empty() {
        return false;
    }
    let want_tags = crate::backends::edition_tag_mask(want_title_trimmed);
    if cand_norm == title_norm && crate::backends::edition_tag_mask(cand_album_name) == want_tags {
        return true;
    }
    if let Some(cand_single_base) = strip_single_suffix(cand_album_name) {
        let base_norm = crate::backends::normalize_edition_preserving_text(cand_single_base);
        return !base_norm.is_empty()
            && base_norm == title_norm
            && crate::backends::edition_tag_mask(cand_single_base) == want_tags;
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MotionVideoLookup {
    Found(String),
    ConfirmedNoMotion,
    NotFound,
}

fn parse_motion_video_lookup_from_json(json: &Value) -> MotionVideoLookup {
    let Some(root) = json.pointer("/data/0") else {
        return MotionVideoLookup::NotFound;
    };
    if let Some(attrs) = root.get("attributes") {
        if let Some(v) = extract_editorial_motion_video_from_attrs(attrs) {
            return MotionVideoLookup::Found(v);
        }
    }
    if let Some(attrs) = root.pointer("/relationships/albums/data/0/attributes") {
        if let Some(v) = extract_editorial_motion_video_from_attrs(attrs) {
            return MotionVideoLookup::Found(v);
        }
    }
    if let Some(inc) = json.get("included").and_then(Value::as_array) {
        for item in inc {
            if let Some(attrs) = item.get("attributes") {
                if let Some(v) = extract_editorial_motion_video_from_attrs(attrs) {
                    return MotionVideoLookup::Found(v);
                }
            }
        }
    }
    MotionVideoLookup::ConfirmedNoMotion
}

async fn fetch_album_motion_video_lookup(
    storefront: &str,
    album_or_song_id: &str,
    is_song: bool,
) -> MotionVideoLookup {
    let clean_id = album_or_song_id.trim();
    if !is_apple_catalog_numeric_id(clean_id) {
        return MotionVideoLookup::NotFound;
    }
    let sf = if storefront.trim().is_empty() {
        "cn"
    } else {
        storefront.trim()
    };
    let path = if is_song {
        format!(
            "v1/catalog/{sf}/songs/{clean_id}?include=albums&extend%5Balbums%5D=editorialVideo&l=zh-Hans-CN"
        )
    } else {
        format!("v1/catalog/{sf}/albums/{clean_id}?extend=editorialVideo&l=zh-Hans-CN")
    };
    let Ok(json) = fetch_am_api(path, None, None, Some(sf.to_string())).await else {
        return MotionVideoLookup::NotFound;
    };

    match parse_motion_video_lookup_from_json(&json) {
        MotionVideoLookup::Found(v) => return MotionVideoLookup::Found(v),
        MotionVideoLookup::NotFound => return MotionVideoLookup::NotFound,
        MotionVideoLookup::ConfirmedNoMotion => {}
    }

    if is_song {
        if let Some(alb_id) = json
            .pointer("/data/0/relationships/albums/data/0/id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| is_apple_catalog_numeric_id(s))
        {
            let alb_path =
                format!("v1/catalog/{sf}/albums/{alb_id}?extend=editorialVideo&l=zh-Hans-CN");
            if let Ok(alb_json) = fetch_am_api(alb_path, None, None, Some(sf.to_string())).await {
                if let Some(attrs) = alb_json.pointer("/data/0/attributes") {
                    if let Some(v) = extract_editorial_motion_video_from_attrs(attrs) {
                        return MotionVideoLookup::Found(v);
                    }
                }
            }
        }
    }
    MotionVideoLookup::ConfirmedNoMotion
}

pub async fn fetch_album_motion_video_url(
    storefront: &str,
    album_or_song_id: &str,
    is_song: bool,
) -> Option<String> {
    match fetch_album_motion_video_lookup(storefront, album_or_song_id, is_song).await {
        MotionVideoLookup::Found(v) => Some(v),
        MotionVideoLookup::ConfirmedNoMotion | MotionVideoLookup::NotFound => None,
    }
}

/// Returns the ordered list of Apple Music storefronts to probe sequentially for motion artwork:
/// always queries the active storefront FIRST and only falls back to `"us"` when active != `"us"`.
pub fn ordered_motion_probe_storefronts(storefront: &str) -> Vec<String> {
    let sf = storefront.trim().to_ascii_lowercase();
    let active = if sf.is_empty() {
        "cn".to_string()
    } else {
        sf
    };
    if active == "us" {
        vec![active]
    } else {
        vec![active, "us".to_string()]
    }
}

async fn resolve_track_motion_video_url_with_probes<IdF, IdFut, SearchF, SearchFut>(
    storefront: &str,
    adam_id: Option<&str>,
    title: &str,
    artist: &str,
    album: &str,
    id_probe: IdF,
    album_search: SearchF,
) -> Option<String>
where
    IdF: Fn(String, String) -> IdFut,
    IdFut: std::future::Future<Output = MotionVideoLookup>,
    SearchF: Fn(String, String) -> SearchFut,
    SearchFut: std::future::Future<Output = Option<Vec<Value>>>,
{
    // P1-5: Query the active storefront FIRST and only fall back to `"us"` on miss,
    // halving per-track-switch motion probe API requests on non-US accounts!
    let storefronts = ordered_motion_probe_storefronts(storefront);
    if let Some(id) = adam_id
        .map(str::trim)
        .filter(|s| is_apple_catalog_numeric_id(s))
    {
        let mut confirmed_no_motion = false;
        for try_sf in &storefronts {
            match id_probe(try_sf.clone(), id.to_string()).await {
                MotionVideoLookup::Found(url) => return Some(url),
                MotionVideoLookup::ConfirmedNoMotion => {
                    confirmed_no_motion = true;
                }
                MotionVideoLookup::NotFound => {}
            }
        }
        // Authoritative ID gate: once the exact numeric catalog ID is confirmed to exist
        // with no editorialVideo across exact-ID storefront probes, return None immediately
        // and NEVER fall through to fuzzy album text search.
        if confirmed_no_motion {
            return None;
        }
    }
    let query_raw = if !album.trim().is_empty() && !artist.trim().is_empty() {
        format!("{} {}", album.trim(), artist.trim())
    } else if !title.trim().is_empty() && !artist.trim().is_empty() {
        format!("{} {}", title.trim(), artist.trim())
    } else {
        return None;
    };
    let encoded: String = url::form_urlencoded::byte_serialize(query_raw.as_bytes()).collect();
    let title_s = title.trim();
    let artist_s = artist.trim();
    let album_s = album.trim();
    for try_sf in storefronts {
        let Some(albums) = album_search(try_sf, encoded.clone()).await else {
            continue;
        };
        for alb in &albums {
            if let Some(attrs) = alb.get("attributes") {
                if let Some(v) = extract_editorial_motion_video_from_attrs(attrs) {
                    let cand_name = attrs
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let cand_artist = attrs
                        .get("artistName")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if motion_album_candidate_matches(
                        title_s,
                        artist_s,
                        album_s,
                        cand_name,
                        cand_artist,
                    ) {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

pub async fn fetch_track_motion_video_url(
    storefront: &str,
    adam_id: Option<&str>,
    title: &str,
    artist: &str,
    album: &str,
) -> Option<String> {
    resolve_track_motion_video_url_with_probes(
        storefront,
        adam_id,
        title,
        artist,
        album,
        |try_sf, id| async move { fetch_album_motion_video_lookup(&try_sf, &id, true).await },
        |try_sf, encoded| async move {
            let search_path = format!(
                "v1/catalog/{try_sf}/search?types=albums&term={encoded}&limit=5&extend=editorialVideo&l=zh-Hans-CN"
            );
            let json = fetch_am_api(search_path, None, None, Some(try_sf))
                .await
                .ok()?;
            json.pointer("/results/albums/data")
                .and_then(Value::as_array)
                .cloned()
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn test_local_art_cache_isolated_from_http_lru_with_legacy_fallback_and_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "amlight_local_art_iso_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(3)
        ));
        let local_dir = root.join("local_art_cache");
        let legacy_dir = root.join("art_cache");
        std::fs::create_dir_all(&local_dir).expect("create local dir");
        std::fs::create_dir_all(&legacy_dir).expect("create legacy dir");
        set_test_local_art_dirs(Some(local_dir.clone()), Some(legacy_dir.clone()));

        let img = |tag: &str| {
            let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
            v.extend_from_slice(format!("LOCAL_ART_PAYLOAD_{tag}_0123456789").as_bytes());
            v
        };

        // 1. New local covers land in the isolated `local_art_cache/`, never in HTTP `art_cache/`
        let url = cache_local_artwork_bytes("emb-aaaaaaaaaaaaaaaaaaaa", &img("emb")).expect("cache emb");
        assert_eq!(url, "local-art://emb-aaaaaaaaaaaaaaaaaaaa");
        assert!(local_dir.join("emb-aaaaaaaaaaaaaaaaaaaa.img").is_file());
        assert!(!legacy_dir.join("emb-aaaaaaaaaaaaaaaaaaaa.img").exists());
        let dir_url = cache_local_artwork_bytes("dir-bbbbbbbbbbbbbbbbbbbb", &img("dir")).expect("cache dir");
        assert!(cache_local_artwork_bytes("stem-tiny", b"short").is_none());

        // 2. Flooding + LRU-pruning the HTTP art cache (640 cap) can never evict local covers
        for i in 0..12u64 {
            std::fs::write(legacy_dir.join(format!("{:016x}.img", i + 1)), img(&i.to_string()))
                .expect("write http cache file");
        }
        let pruned = prune_art_cache_dir(&legacy_dir, 4, 2, u64::MAX, u64::MAX);
        assert!(pruned >= 10);
        assert!(local_artwork_cache_exists(&url));
        assert!(local_artwork_cache_exists(&dir_url));

        // 3. Legacy `art_cache/{key}.img` written by older builds still resolves (exists + load)
        std::fs::write(legacy_dir.join("stem-cccccccccccccccccccc.img"), img("legacy"))
            .expect("write legacy local art");
        std::fs::write(legacy_dir.join("emb-tinytinytinytinytiny.img"), b"tiny").expect("tiny");
        let legacy_url = "local-art://stem-cccccccccccccccccccc";
        assert!(local_artwork_cache_exists(legacy_url));
        assert!(!local_artwork_cache_exists("local-art://emb-tinytinytinytinytiny"));
        assert!(!local_artwork_cache_exists("local-art://emb-missingmissingmissing"));
        assert!(local_artwork_cache_exists("https://example.com/a.jpg"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        assert_eq!(
            rt.block_on(fetch_artwork_bytes(legacy_url, false)).expect("load legacy"),
            img("legacy")
        );
        assert_eq!(
            rt.block_on(fetch_artwork_bytes(&url, false)).expect("load local"),
            img("emb")
        );

        // 4. Single-pass key snapshot: all valid local keys + legacy local-prefixed keys only
        let keys = snapshot_local_artwork_cache_keys();
        assert!(keys.contains("emb-aaaaaaaaaaaaaaaaaaaa"));
        assert!(keys.contains("dir-bbbbbbbbbbbbbbbbbbbb"));
        assert!(keys.contains("stem-cccccccccccccccccccc"));
        assert!(!keys.contains("emb-tinytinytinytinytiny"), "files < 16 bytes are invalid");
        assert!(
            !keys.iter().any(|k| k.len() == 16 && k.bytes().all(|b| b.is_ascii_hexdigit())),
            "HTTP art_cache hash files must not be reported as local art keys"
        );
        assert_eq!(
            local_artwork_url_cache_key(" local-art://emb-aaaaaaaaaaaaaaaaaaaa ").as_deref(),
            Some("emb-aaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(local_artwork_url_cache_key("file:///C:/a.jpg"), None);

        // 5. Retired-key pruning only deletes retired keys that are no longer live
        let mut retired = std::collections::HashSet::new();
        retired.insert("dir-bbbbbbbbbbbbbbbbbbbb".to_string());
        retired.insert("emb-aaaaaaaaaaaaaaaaaaaa".to_string());
        let mut live = std::collections::HashSet::new();
        live.insert("emb-aaaaaaaaaaaaaaaaaaaa".to_string());
        assert_eq!(prune_retired_local_artwork_keys(&retired, &live), 1);
        assert!(local_artwork_cache_exists(&url));
        assert!(!local_artwork_cache_exists(&dir_url));

        // 6. Full orphan sweep touches ONLY `local_art_cache/` (legacy dir untouched)
        cache_local_artwork_bytes("stem-dddddddddddddddddddd", &img("orphan")).expect("orphan");
        assert_eq!(prune_orphan_local_artwork_cache(&live), 1);
        assert!(local_artwork_cache_exists(&url));
        assert!(!local_dir.join("stem-dddddddddddddddddddd.img").exists());
        assert!(legacy_dir.join("stem-cccccccccccccccccccc.img").is_file());

        set_test_local_art_dirs(None, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn artist_release_views_and_path_builders_match_amp_contract() {
        assert_eq!(
            ARTIST_RELEASE_VIEWS,
            &[
                ("full-albums", "专辑"),
                ("singles", "单曲与 EP"),
                ("live-albums", "现场专辑"),
                ("compilation-albums", "合辑"),
                ("appears-on-albums", "参与作品"),
            ]
        );

        assert_eq!(
            build_catalog_artist_views_path("cn", "412778295", "zh-Hans-CN"),
            "v1/catalog/cn/artists/412778295?views=top-songs,full-albums,singles,live-albums,compilation-albums,appears-on-albums&limit%5Bartists:top-songs%5D=20&limit%5Bartists:full-albums%5D=100&limit%5Bartists:singles%5D=100&limit%5Bartists:live-albums%5D=100&limit%5Bartists:compilation-albums%5D=100&limit%5Bartists:appears-on-albums%5D=100&extend=editorialArtwork,audioTraits&l=zh-Hans-CN"
        );
        assert_eq!(
            build_catalog_artist_view_page_path("cn", "412778295", "live-albums", "zh-Hans-CN"),
            "v1/catalog/cn/artists/412778295/view/live-albums?limit=100&extend=audioTraits&l=zh-Hans-CN"
        );

        // Blank storefront/locale fallbacks
        assert_eq!(
            build_catalog_artist_view_page_path(" ", "412778295", "singles", ""),
            "v1/catalog/cn/artists/412778295/view/singles?limit=100&extend=audioTraits&l=zh-Hans-CN"
        );

        assert_eq!(
            extract_release_year(&json!({ "attributes": { "releaseDate": "2021-10-30" } })),
            Some("2021".to_string())
        );
        assert_eq!(
            extract_release_year(&json!({ "attributes": { "releaseDate": "2004" } })),
            Some("2004".to_string())
        );
        assert_eq!(
            extract_release_year(&json!({ "attributes": { "releaseDate": "2021-10-30T00:00:00Z" } })),
            Some("2021".to_string())
        );
        assert_eq!(
            extract_release_year(&json!({ "attributes": { "releaseDate": "TBD" } })),
            None
        );
        assert_eq!(
            extract_release_year(&json!({ "attributes": {} })),
            None
        );
    }

    #[test]
    fn motion_album_candidate_matches_enforces_edition_equality_and_bidirectional_parity() {
        // Issue #2 regression: Vevo Live EP must NEVER match studio or Deluxe Positions
        assert!(!motion_album_candidate_matches(
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions (Vevo Live Performances) - EP",
            "Positions",
            "Ariana Grande",
        ));
        assert!(!motion_album_candidate_matches(
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions (Vevo Live Performances) - EP",
            "Positions (Deluxe)",
            "Ariana Grande",
        ));
        // Even if album metadata is truncated to "Positions", live track title blocks studio Positions
        assert!(!motion_album_candidate_matches(
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions",
            "Positions",
            "Ariana Grande",
        ));
        // Exact Vevo Live EP matches itself (including en-dash normalization)
        assert!(motion_album_candidate_matches(
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions (Vevo Live Performances) - EP",
            "Positions (Vevo Live Performances) – EP",
            "Ariana Grande",
        ));
        // Exact Deluxe matches exact Deluxe, but never plain studio album (both directions)
        assert!(motion_album_candidate_matches(
            "positions",
            "Ariana Grande",
            "Positions (Deluxe)",
            "Positions (Deluxe)",
            "Ariana Grande",
        ));
        assert!(!motion_album_candidate_matches(
            "positions",
            "Ariana Grande",
            "Positions",
            "Positions (Deluxe)",
            "Ariana Grande",
        ));
        assert!(!motion_album_candidate_matches(
            "positions",
            "Ariana Grande",
            "Positions (Deluxe)",
            "Positions",
            "Ariana Grande",
        ));
        // Standard vs 3am Edition have different artwork
        assert!(!motion_album_candidate_matches(
            "Anti-Hero",
            "Taylor Swift",
            "Midnights",
            "Midnights (3am Edition)",
            "Taylor Swift",
        ));
        assert!(motion_album_candidate_matches(
            "Anti-Hero",
            "Taylor Swift",
            "Midnights (3am Edition)",
            "Midnights (3am Edition)",
            "Taylor Swift",
        ));
        // Jay Chou studio vs live concert
        assert!(!motion_album_candidate_matches(
            "七里香",
            "周杰伦",
            "七里香",
            "地表最強",
            "周杰伦",
        ));
        // Empty album allows `<title> - Single` ONLY when edition tags match bidirectionally
        assert!(motion_album_candidate_matches(
            "Hello",
            "Adele",
            "",
            "Hello - Single",
            "Adele",
        ));
        assert!(!motion_album_candidate_matches(
            "Hello",
            "Adele",
            "",
            "Hello (Live) - Single",
            "Adele",
        ));
        assert!(!motion_album_candidate_matches(
            "Hello (Live)",
            "Adele",
            "",
            "Hello - Single",
            "Adele",
        ));
        assert!(!motion_album_candidate_matches(
            "Hello",
            "Adele",
            "",
            "Hello - EP",
            "Adele",
        ));
    }

    #[test]
    fn parse_motion_video_lookup_distinguishes_found_confirmed_none_and_not_found() {
        let with_video = json!({
            "data": [{
                "id": "1553944254",
                "attributes": {
                    "editorialVideo": {
                        "motionDetailSquare": { "video": "https://mvod.itunes.apple.com/studio.m3u8" }
                    }
                }
            }]
        });
        assert_eq!(
            parse_motion_video_lookup_from_json(&with_video),
            MotionVideoLookup::Found("https://mvod.itunes.apple.com/studio.m3u8".to_string())
        );

        let no_video = json!({
            "data": [{
                "id": "1849204391",
                "attributes": { "name": "safety net (feat. Ty Dolla $ign) [live from Vevo]" },
                "relationships": { "albums": { "data": [{ "id": "1849204134", "attributes": { "name": "Positions (Vevo Live Performances) - EP" } }] } }
            }]
        });
        assert_eq!(
            parse_motion_video_lookup_from_json(&no_video),
            MotionVideoLookup::ConfirmedNoMotion
        );

        let empty = json!({ "data": [] });
        assert_eq!(
            parse_motion_video_lookup_from_json(&empty),
            MotionVideoLookup::NotFound
        );
    }

    #[test]
    fn authoritative_id_gate_never_falls_back_to_fuzzy_search_after_confirmed_no_motion() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        // 1. Live track 1849204391 exists in cn & us with ConfirmedNoMotion:
        //    probed exact ID in cn and us, NEVER calls fuzzy album_search, returns None.
        let id_calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let search_calls = Arc::new(AtomicUsize::new(0));
        let id_calls_c = id_calls.clone();
        let search_calls_c = search_calls.clone();
        let res = rt.block_on(resolve_track_motion_video_url_with_probes(
            "cn",
            Some("1849204391"),
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions (Vevo Live Performances) - EP",
            move |sf, id| {
                let log = id_calls_c.clone();
                async move {
                    log.lock().unwrap().push((sf, id));
                    MotionVideoLookup::ConfirmedNoMotion
                }
            },
            move |_sf, _enc| {
                let cnt = search_calls_c.clone();
                async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    Some(vec![json!({
                        "attributes": {
                            "name": "Positions (Vevo Live Performances) - EP",
                            "artistName": "Ariana Grande",
                            "editorialVideo": {
                                "motionDetailSquare": { "video": "https://mvod.itunes.apple.com/wrong.m3u8" }
                            }
                        }
                    })])
                }
            },
        ));
        assert_eq!(res, None);
        assert_eq!(
            *id_calls.lock().unwrap(),
            vec![
                ("cn".to_string(), "1849204391".to_string()),
                ("us".to_string(), "1849204391".to_string()),
            ]
        );
        assert_eq!(
            search_calls.load(Ordering::SeqCst),
            0,
            "fuzzy album search MUST NOT run after exact ID confirmed no motion"
        );

        // 2. ConfirmedNoMotion in cn, but exact same numeric ID has motion in fallback us -> returns us URL!
        let search_calls_2 = Arc::new(AtomicUsize::new(0));
        let search_calls_2c = search_calls_2.clone();
        let res2 = rt.block_on(resolve_track_motion_video_url_with_probes(
            "cn",
            Some("1553944254"),
            "positions",
            "Ariana Grande",
            "Positions (Deluxe)",
            |sf, _id| async move {
                if sf == "us" {
                    MotionVideoLookup::Found("https://mvod.itunes.apple.com/us_exact.m3u8".to_string())
                } else {
                    MotionVideoLookup::ConfirmedNoMotion
                }
            },
            move |_sf, _enc| {
                let cnt = search_calls_2c.clone();
                async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    None
                }
            },
        ));
        assert_eq!(
            res2.as_deref(),
            Some("https://mvod.itunes.apple.com/us_exact.m3u8")
        );
        assert_eq!(search_calls_2.load(Ordering::SeqCst), 0);

        // 3. When adam_id is None (or NotFound in all storefronts), hardened search runs and
        //    still rejects studio Positions (Deluxe) for Vevo Live EP while accepting exact match.
        let res3 = rt.block_on(resolve_track_motion_video_url_with_probes(
            "cn",
            None,
            "safety net (feat. Ty Dolla $ign) [live from Vevo]",
            "Ariana Grande",
            "Positions (Vevo Live Performances) - EP",
            |_sf, _id| async { MotionVideoLookup::NotFound },
            |_sf, _enc| async {
                Some(vec![json!({
                    "attributes": {
                        "name": "Positions (Deluxe)",
                        "artistName": "Ariana Grande",
                        "editorialVideo": {
                            "motionDetailSquare": { "video": "https://mvod.itunes.apple.com/deluxe.m3u8" }
                        }
                    }
                })])
            },
        ));
        assert_eq!(res3, None);
    }

    #[test]
    fn resolve_album_candidate_preserves_editions_without_blind_first_fallback() {
        let candidates = vec![
            json!({
                "id": "1537476578",
                "attributes": { "name": "Positions", "artistName": "Ariana Grande" }
            }),
            json!({
                "id": "1553944254",
                "attributes": { "name": "Positions (Deluxe)", "artistName": "Ariana Grande" }
            }),
        ];

        // Live EP absent from candidates -> MUST return None (never blindly pick arr.first())
        assert!(select_best_resolved_album_candidate(
            &candidates,
            "Positions (Vevo Live Performances) - EP",
            "Ariana Grande"
        )
        .is_none());

        // Exact Deluxe resolves to 1553944254, NOT arr.first() (1537476578)
        let deluxe = select_best_resolved_album_candidate(
            &candidates,
            "Positions (Deluxe)",
            "Ariana Grande",
        )
        .expect("exact Deluxe album must resolve");
        assert_eq!(deluxe.get("id").and_then(Value::as_str), Some("1553944254"));

        // Exact studio Positions resolves to 1537476578
        let studio = select_best_resolved_album_candidate(
            &candidates,
            "Positions",
            "Ariana Grande",
        )
        .expect("exact studio album must resolve");
        assert_eq!(studio.get("id").and_then(Value::as_str), Some("1537476578"));

        // Wrong artist must not match
        assert!(select_best_resolved_album_candidate(
            &candidates,
            "Positions",
            "Different Artist"
        )
        .is_none());
    }

    #[test]
    fn artwork_helpers_normalize_hdslb_dedup_auth_and_read_local_file() {
        assert_eq!(
            normalize_artwork_fetch_url("http://i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
        assert_eq!(
            normalize_artwork_fetch_url("//i2.hdslb.com/bfs/archive/xyz.png"),
            "https://i2.hdslb.com/bfs/archive/xyz.png"
        );
        assert_eq!(
            normalize_artwork_fetch_url("http://192.168.1.10:5244/dav/cover.jpg"),
            "http://192.168.1.10:5244/dav/cover.jpg"
        );

        register_artwork_auth_header(
            "http://nas.local/webdav/",
            "Authorization",
            "Basic AAA",
        );
        register_artwork_auth_header(
            "http://nas.local/webdav/",
            "authorization",
            "Basic BBB",
        );
        {
            let guard = ARTWORK_AUTH_HEADERS.read().unwrap();
            let matches: Vec<_> = guard
                .iter()
                .filter(|(p, _, _)| p == "http://nas.local/webdav/")
                .collect();
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].2, "Basic BBB");
        }

        // Test `file://` artwork read from temp file (clean up immediately)
        let tmp_img = std::env::temp_dir().join(format!(
            "am_light_art_test_{}.jpg",
            std::process::id()
        ));
        let fake_jpg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00";
        std::fs::write(&tmp_img, fake_jpg).expect("write temp art");
        let file_url = url::Url::from_file_path(&tmp_img)
            .expect("file url")
            .to_string();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let loaded = rt
            .block_on(fetch_artwork_bytes_if_current(&file_url, true, None))
            .expect("load file:// art");
        let _ = std::fs::remove_file(&tmp_img);
        assert_eq!(&loaded[..], &fake_jpg[..]);
    }

    #[test]
    fn match_library_song_in_snapshot_enforces_edition_parity_duration_and_excludes() {
        let snapshot = vec![
            LibrarySongMatch {
                library_id: "i.studio_old".to_string(),
                title: "晴天".to_string(),
                artist: "周杰伦".to_string(),
                album: "叶惠美".to_string(),
                duration_sec: 269.0,
            },
            LibrarySongMatch {
                library_id: "i.live_new".to_string(),
                title: "晴天 (Live)".to_string(),
                artist: "周杰伦".to_string(),
                album: "地表最强演唱会".to_string(),
                duration_sec: 295.0,
            },
            LibrarySongMatch {
                library_id: "i.remix".to_string(),
                title: "晴天 (Remix)".to_string(),
                artist: "周杰伦".to_string(),
                album: "Remix".to_string(),
                duration_sec: 270.0,
            },
            LibrarySongMatch {
                library_id: "i.other_artist".to_string(),
                title: "晴天".to_string(),
                artist: "其他歌手".to_string(),
                album: "合集".to_string(),
                duration_sec: 210.0,
            },
        ];

        let empty = HashSet::new();

        // Studio query must NEVER match Live or Remix; matches studio_old cleanly
        let hit_studio = match_library_song_in_snapshot(&snapshot, "晴天", "周杰伦", 269.0, &empty)
            .expect("studio must match studio");
        assert_eq!(hit_studio.library_id, "i.studio_old");

        // Excluding pre-existing studio_old must return None (NEVER fall back to Live or Remix!)
        let mut excluded = HashSet::new();
        excluded.insert("i.studio_old".to_string());
        assert!(
            match_library_song_in_snapshot(&snapshot, "晴天", "周杰伦", 269.0, &excluded).is_none(),
            "excluded studio track must NOT falsely match Live/Remix/other artist"
        );

        // Live query matches Live (including fullwidth punctuation) and NEVER studio
        let hit_live =
            match_library_song_in_snapshot(&snapshot, "晴天（Live）", "周杰伦", 294.0, &empty)
                .expect("live must match live");
        assert_eq!(hit_live.library_id, "i.live_new");

        // Acoustic query must NOT match studio, live, or remix
        assert!(
            match_library_song_in_snapshot(&snapshot, "晴天 (Acoustic)", "周杰伦", 269.0, &empty)
                .is_none()
        );

        // Wildcard empty-artist must NOT match unrelated song with different duration
        assert!(
            match_library_song_in_snapshot(&snapshot, "晴天", "", 0.0, &empty).is_none(),
            "empty artist without duration confirmation must not wildcard-match"
        );

        // Large duration mismatch (>12s) must reject
        assert!(
            match_library_song_in_snapshot(&snapshot, "晴天", "周杰伦", 180.0, &empty).is_none(),
            "duration delta >12s must not match"
        );
    }

    #[test]
    fn upscale_apple_artwork_url_for_lyrics_rewrites_mzstatic_and_preserves_other_urls() {
        let base_600 = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/aabbcc/600x600bb.jpg";
        let up_1400 = upscale_apple_artwork_url_for_lyrics(base_600, 1400);
        assert_eq!(
            up_1400,
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/aabbcc/1400x1400bb.jpg"
        );
        assert_eq!(
            artwork_canonical_stem(base_600),
            artwork_canonical_stem(&up_1400),
            "upscaled Apple CDN URL must share canonical stem for in-place hero_cache upgrade"
        );

        assert_eq!(
            upscale_apple_artwork_url_for_lyrics(
                "https://is2-ssl.mzstatic.com/image/thumb/Music115/v4/11/22/33/480x480bb.jpg",
                1200
            ),
            "https://is2-ssl.mzstatic.com/image/thumb/Music115/v4/11/22/33/1200x1200bb.jpg"
        );
        assert_eq!(
            upscale_apple_artwork_url_for_lyrics(
                "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/300x300cc.jpg",
                1400
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/1400x1400cc.jpg"
        );
        assert_eq!(
            upscale_apple_artwork_url_for_lyrics(
                "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/600x600sr.webp",
                1400
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/1400x1400sr.webp"
        );
        assert_eq!(
            upscale_apple_artwork_url_for_lyrics(
                "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/{w}x{h}bb.jpg",
                1400
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/1400x1400bb.jpg"
        );
        assert_eq!(
            upscale_apple_artwork_url_for_lyrics(
                "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/{w}x{h}{c}.{f}",
                1200
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/1200x1200bb.jpg"
        );
        // Never downgrade an already higher-resolution URL
        let already_hi = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/2000x2000bb.jpg";
        assert_eq!(upscale_apple_artwork_url_for_lyrics(already_hi, 1400), already_hi);

        // Signed / generated / non-Apple URLs MUST stay strictly untouched
        for untouched in [
            "https://is1-ssl.mzstatic.com/image/thumb/Features126/v4/aa/bb/gen/1200x1200AM.SCM01.jpg?c1=abc&t=123",
            "https://is1-ssl.mzstatic.com/image/thumb/Features126/v4/aa/bb/gen/600x600bb.jpg",
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/600x600bb.jpg?sig=deadbeef",
            "smtc://track-42",
            "file:///C:/Music/cover.jpg",
            "http://192.168.1.50:5000/music/600x600bb.jpg",
            "https://p1.music.126.net/abc/600x600bb.jpg",
            "https://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg",
            "https://i0.hdslb.com/bfs/archive/600x600bb.jpg",
            "https://i.scdn.co/image/ab67616d0000b273abcdef",
        ] {
            assert_eq!(
                upscale_apple_artwork_url_for_lyrics(untouched, 1400),
                untouched,
                "URL must remain untouched: {untouched}"
            );
        }
    }

    #[test]
    fn format_artist_artwork_template_and_fill_artwork_template_preserve_crop_tokens() {
        assert_eq!(
            format_artist_artwork_template(
                "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/cc/file.png/{w}x{h}{c}.{f}",
                600
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/cc/file.png/600x600cc.jpg"
        );
        // Missing crop token on mzstatic template gets `cc` injected so Apple CDN never returns HTTP 400
        assert_eq!(
            format_artist_artwork_template(
                "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/cc/file.png/{w}x{h}.{f}",
                600
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/cc/file.png/600x600cc.jpg"
        );
        // Explicit Apple crop tokens next to `{w}x{h}` must be preserved verbatim
        for crop in ["cc", "bb", "sr", "ac", "bf", "mv"] {
            let tpl = format!(
                "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/file.png/{{w}}x{{h}}{crop}.{{f}}"
            );
            let expected = format!(
                "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/aa/bb/file.png/600x600{crop}.jpg"
            );
            assert_eq!(
                format_artist_artwork_template(&tpl, 600),
                expected,
                "explicit crop token `{crop}` must be preserved"
            );
        }
        // General `fill_artwork_template` defaults `{c}` to `"bb"` instead of stripping it
        assert_eq!(
            fill_artwork_template(
                "https://is1-ssl.mzstatic.com/image/thumb/Features126/v4/aa/bb/hero.jpg/{w}x{h}{c}.{f}",
                960,
                540
            ),
            "https://is1-ssl.mzstatic.com/image/thumb/Features126/v4/aa/bb/hero.jpg/960x540bb.jpg"
        );
    }

    #[test]
    fn extract_artist_avatar_url_follows_three_step_cascade_and_library_catalog() {
        // 1. Direct `/attributes/artwork/url` has top priority
        let catalog_direct = json!({
            "attributes": {
                "artwork": {
                    "url": "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/11/direct.png/{w}x{h}{c}.{f}"
                },
                "editorialArtwork": {
                    "storeFlowcase": {
                        "url": "https://is1-ssl.mzstatic.com/image/thumb/Features/v4/22/flow.png/{w}x{h}{c}.{f}"
                    }
                }
            }
        });
        assert_eq!(
            extract_artist_avatar_url(&catalog_direct, Some("https://fallback/600x600bb.jpg"), 600).as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages116/v4/11/direct.png/600x600cc.jpg")
        );

        // 1b. Library artist -> `/relationships/catalog/data/0/attributes/artwork/url`
        let lib_direct = json!({
            "id": "r.abc123",
            "type": "library-artists",
            "attributes": { "name": "Jay Chou" },
            "relationships": {
                "catalog": {
                    "data": [{
                        "id": "300117743",
                        "type": "artists",
                        "attributes": {
                            "artwork": {
                                "url": "https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages/v4/lib/art.png/{w}x{h}bb.jpg"
                            }
                        }
                    }]
                }
            }
        });
        assert_eq!(
            extract_artist_avatar_url(&lib_direct, Some("https://fallback/600x600bb.jpg"), 600).as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/AMCArtistImages/v4/lib/art.png/600x600bb.jpg")
        );

        // 2. No direct artwork -> editorialArtwork prefers portrait/avatar slots in priority order
        let ed_priority = json!({
            "attributes": {
                "editorialArtwork": {
                    "staticDetailTall": {
                        "url": "https://is1-ssl.mzstatic.com/image/thumb/ed/tall.png/{w}x{h}{c}.{f}"
                    },
                    "subscriptionHero": {
                        "url": "https://is1-ssl.mzstatic.com/image/thumb/ed/subhero.png/{w}x{h}{c}.{f}"
                    },
                    "bannerUber": {
                        "url": "https://is1-ssl.mzstatic.com/image/thumb/ed/uber.png/{w}x{h}{c}.{f}"
                    }
                }
            }
        });
        assert_eq!(
            extract_artist_avatar_url(&ed_priority, Some("https://fallback/600x600bb.jpg"), 600).as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/ed/subhero.png/600x600cc.jpg")
        );

        // 2b. Unlisted editorialArtwork slot fallback
        let ed_other = json!({
            "attributes": {
                "editorialArtwork": {
                    "storeFlowcase": { "url": "   " },
                    "customArtistPortrait": {
                        "url": "https://is1-ssl.mzstatic.com/image/thumb/ed/custom.png/{w}x{h}sr.{f}"
                    }
                }
            }
        });
        assert_eq!(
            extract_artist_avatar_url(&ed_other, Some("https://fallback/600x600bb.jpg"), 500).as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/ed/custom.png/500x500sr.jpg")
        );

        // 2c. Library artist -> `/relationships/catalog/data/0/attributes/editorialArtwork`
        let lib_ed = json!({
            "type": "library-artists",
            "attributes": { "name": "Eason Chan" },
            "relationships": {
                "catalog": {
                    "data": [{
                        "attributes": {
                            "editorialArtwork": {
                                "storeFlowcase": {
                                    "url": "https://is1-ssl.mzstatic.com/image/thumb/ed/libflow.png/{w}x{h}{c}.{f}"
                                }
                            }
                        }
                    }]
                }
            }
        });
        assert_eq!(
            extract_artist_avatar_url(&lib_ed, Some("https://fallback/600x600bb.jpg"), 600).as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/ed/libflow.png/600x600cc.jpg")
        );

        // 3. Fallback album artwork when artist has neither artwork nor editorialArtwork
        let empty_artist = json!({ "attributes": { "name": "Indie Artist" } });
        assert_eq!(
            extract_artist_avatar_url(
                &empty_artist,
                Some("https://is1-ssl.mzstatic.com/image/thumb/Music/v4/alb/600x600bb.jpg"),
                600
            )
            .as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/Music/v4/alb/600x600bb.jpg")
        );
        assert_eq!(
            extract_artist_avatar_url(
                &empty_artist,
                Some("https://is1-ssl.mzstatic.com/image/thumb/Music/v4/alb/{w}x{h}bb.jpg"),
                600
            )
            .as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/Music/v4/alb/600x600bb.jpg")
        );
        assert_eq!(extract_artist_avatar_url(&empty_artist, Some("  "), 600), None);
        assert_eq!(extract_artist_avatar_url(&empty_artist, None, 600), None);
    }

    #[test]
    fn artist_resolve_query_chain_preserves_exact_names_without_blind_truncation() {
        for exact_single in [
            "Tyler, The Creator",
            "AC/DC",
            "Simon & Garfunkel",
            "Earth, Wind & Fire",
            "Above & Beyond",
            "费玉清",
            "Ty Dolla $ign",
            "Bruno Mars",
        ] {
            assert_eq!(
                artist_resolve_query_chain(exact_single),
                vec![exact_single.to_string()],
                "single artist must not be truncated on ',', '&', or '/': {exact_single}"
            );
        }
        // Unsplit multi-artist input still tries exact first, then falls back to primary artist
        assert_eq!(
            artist_resolve_query_chain("周杰伦 & 费玉清"),
            vec!["周杰伦 & 费玉清".to_string(), "周杰伦".to_string()]
        );
        assert!(artist_resolve_query_chain("   ").is_empty());
    }

    #[test]
    fn select_best_resolved_artist_candidate_prefers_exact_match_over_tribute_or_cover() {
        // SZA: exact match at index 2 must beat parenthetical tribute & tribute band at indices 0-1
        let sza_results = vec![
            json!({ "id": "10", "attributes": { "name": "SZA (Tribute)" } }),
            json!({ "id": "11", "attributes": { "name": "SZA Tribute Band" } }),
            json!({ "id": "605800394", "attributes": { "name": "SZA" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&sza_results, "sza").expect("sza");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("605800394"));

        // Aimer: exact match must beat "Aimer (Cover)" (parenthetical-stripping would have misfired!)
        let aimer_results = vec![
            json!({ "id": "20", "attributes": { "name": "Aimer (Cover)" } }),
            json!({ "id": "457799732", "attributes": { "name": "Aimer" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&aimer_results, "Aimer").expect("aimer");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("457799732"));

        // 费玉清: exact match at index 2 beats cover/compilation artists
        let fyq_results = vec![
            json!({ "id": "30", "attributes": { "name": "费玉清精选" } }),
            json!({ "id": "31", "attributes": { "name": "费玉清 (翻唱)" } }),
            json!({ "id": "40407368", "attributes": { "name": "费玉清" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&fyq_results, "费玉清").expect("fyq");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("40407368"));

        // Ty Dolla $ign: exact match with symbol beats tribute
        let ty_results = vec![
            json!({ "id": "40", "attributes": { "name": "Ty Dolla Sign Tribute" } }),
            json!({ "id": "41", "attributes": { "name": "Ty Dolla $ign" } }),
        ];
        let picked =
            select_best_resolved_artist_candidate(&ty_results, "Ty Dolla $ign").expect("ty");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("41"));

        // Tyler, The Creator: exact match beats bare "Tyler"
        let tyler_results = vec![
            json!({ "id": "50", "attributes": { "name": "Tyler" } }),
            json!({ "id": "420368335", "attributes": { "name": "Tyler, The Creator" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&tyler_results, "Tyler, The Creator")
            .expect("tyler");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("420368335"));

        // Unicode case-insensitive exact match (ROSÉ vs rosé)
        let rose_results = vec![
            json!({ "id": "60", "attributes": { "name": "ROSÉ Piano Cover" } }),
            json!({ "id": "61", "attributes": { "name": "ROSÉ" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&rose_results, "rosé").expect("rose");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("61"));

        // Tier 3 alias match: "周杰伦 (Jay Chou)" beats "周杰伦 (翻唱)"
        let alias_results = vec![
            json!({ "id": "70", "attributes": { "name": "周杰伦 (翻唱)" } }),
            json!({ "id": "300117743", "attributes": { "name": "周杰伦 (Jay Chou)" } }),
        ];
        let picked = select_best_resolved_artist_candidate(&alias_results, "周杰伦").expect("jay");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("300117743"));

        // Tier 4 cross-language fallback skips cover artists when real localized artist is present
        let xlang_results = vec![
            json!({ "id": "80", "attributes": { "name": "Jay Chou Piano Cover" } }),
            json!({ "id": "300117743", "attributes": { "name": "周杰伦" } }),
        ];
        let picked =
            select_best_resolved_artist_candidate(&xlang_results, "Jay Chou").expect("xlang");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("300117743"));

        // Explicit tribute query still resolves tribute artist cleanly
        let tribute_only = vec![
            json!({ "id": "90", "attributes": { "name": "Vitamin String Quartet Tribute" } }),
        ];
        let picked =
            select_best_resolved_artist_candidate(&tribute_only, "Vitamin String Quartet Tribute")
                .expect("explicit tribute");
        assert_eq!(picked.get("id").and_then(Value::as_str), Some("90"));
    }

    #[test]
    fn utf8_prefix_checks_and_file_artwork_path_preserve_hash_without_panicking() {
        // Bug B-2: `#` inside `MC#` must NOT be truncated as a URL fragment
        let raw_hash_url = "file:///E:/E_全部媒体/OLD_G/G/MC#/osu!/Songs/bg.jpg";
        let parsed = parse_file_artwork_path(raw_hash_url).expect("file artwork path with #");
        assert_eq!(
            parsed,
            std::path::PathBuf::from(r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\bg.jpg")
        );

        // Already percent-encoded `#` (`%23`) continues to decode cleanly
        let encoded_hash_url = "file:///E:/E_%E5%85%A8%E9%83%A8%E5%AA%92%E4%BD%93/OLD_G/G/MC%23/osu!/Songs/bg.jpg";
        assert_eq!(
            parse_file_artwork_path(encoded_hash_url),
            Some(std::path::PathBuf::from(
                r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\bg.jpg"
            ))
        );

        // Multi-byte UTF-8 strings straddling byte index 7 must NEVER panic
        let boundary_cjk = r"E:\E_全部媒体\cover.jpg";
        let short_cjk = "全部媒体测试";
        assert_eq!(parse_file_artwork_path(boundary_cjk), None);
        assert_eq!(parse_file_artwork_path(short_cjk), None);
        assert_eq!(normalize_artwork_fetch_url(boundary_cjk), boundary_cjk);
        assert_eq!(normalize_artwork_fetch_url(short_cjk), short_cjk);
        assert_eq!(
            normalize_artwork_fetch_url("HTTP://i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
        assert_eq!(
            normalize_user_token("全部媒体测试; media-user-token=TokenVal123=="),
            "TokenVal123=="
        );
        assert_eq!(
            normalize_user_token("COOKIE: media-user-token=TokenVal456=="),
            "TokenVal456=="
        );
    }

    #[test]
    fn art_write_semaphore_caps_concurrent_writes_at_four() {
        let sem = Lazy::force(&ART_WRITE_SEM);
        let p1 = sem.try_acquire().expect("permit 1");
        let p2 = sem.try_acquire().expect("permit 2");
        let p3 = sem.try_acquire().expect("permit 3");
        let p4 = sem.try_acquire().expect("permit 4");
        assert!(
            sem.try_acquire().is_err(),
            "5th concurrent artwork disk write must be shed instead of starving spawn_blocking"
        );
        drop((p1, p2, p3, p4));
        assert!(sem.try_acquire().is_ok());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn bounded_uri_launch_thread_enforces_timeout() {
        assert_eq!(OFFICIAL_AM_LAUNCH_TIMEOUT, Duration::from_secs(5));
        let ok = run_with_bounded_thread("test-ok", Duration::from_secs(1), || 42u32)
            .expect("fast closure");
        assert_eq!(ok, 42);

        let err = run_with_bounded_thread("test-timeout", Duration::from_millis(80), || {
            std::thread::sleep(Duration::from_millis(400));
            1u32
        })
        .expect_err("slow closure must time out");
        assert!(err.contains("超时"), "expected timeout error, got: {err}");
    }

    #[test]
    fn apple_music_home_shelves_omit_redundant_english_subtitles_and_preserve_item_metadata() {
        let mk_item = |id: &str, title: &str, sub: &str, motion: bool| EditorialItem {
            id: id.to_string(),
            kind: "album".to_string(),
            play_kind: "albums".to_string(),
            title: title.to_string(),
            subtitle: sub.to_string(),
            badge: String::new(),
            artwork_url: "https://example.com/art.jpg".to_string(),
            motion_video_url: motion.then(|| "https://example.com/motion.m3u8".to_string()),
            motion_tall_video_url: None,
            storefront: "cn".to_string(),
        };

        // 1. Personalized Home shelves (Top Picks, Recently Played, Made For You groups)
        let rec_groups = vec![
            (
                "为你推荐的歌单".to_string(),
                vec![mk_item("pl.1", "深夜歌单", "Apple Music 流行", true)],
            ),
            (
                "最近播放".to_string(),
                vec![mk_item("alb.2", "叶惠美", "周杰伦", false)],
            ),
            (
                "新发行".to_string(),
                vec![mk_item("alb.3", "新专辑", "林俊杰", false)],
            ),
        ];
        let recent_items = vec![mk_item("alb.4", "七里香", "周杰伦", true)];
        let personalized = build_personalized_home_shelves(rec_groups, recent_items);
        assert!(personalized.len() >= 3);
        assert_eq!(personalized[0].title, "为你精选");
        assert_eq!(personalized[1].title, "最近播放");
        for shelf in &personalized {
            assert!(
                shelf.subtitle.is_empty(),
                "Apple Music Home shelf `{}` must not carry redundant English subtitle, got `{}`",
                shelf.title,
                shelf.subtitle
            );
            assert!(
                shelf.items.iter().all(|it| !it.subtitle.is_empty()),
                "per-card EditorialItem.subtitle metadata must remain intact"
            );
        }

        // 2. Fallback Charts Home shelves (signed out / empty recommendations)
        let charts_json = json!({
            "results": {
                "playlists": [{
                    "data": [{
                        "id": "pl.chart1",
                        "type": "playlists",
                        "attributes": {
                            "name": "今日热门",
                            "curatorName": "Apple Music",
                            "artwork": { "url": "https://example.com/{w}x{h}bb.jpg" },
                            "editorialVideo": {
                                "motionDetailSquare": { "video": "https://example.com/pl.m3u8" }
                            }
                        }
                    }]
                }],
                "albums": [{
                    "data": [{
                        "id": "1001",
                        "type": "albums",
                        "attributes": {
                            "name": "热榜专辑",
                            "artistName": "歌手 A",
                            "artwork": { "url": "https://example.com/{w}x{h}bb.jpg" }
                        }
                    }]
                }],
                "songs": [{
                    "data": [{
                        "id": "2001",
                        "type": "songs",
                        "attributes": {
                            "name": "热榜单曲",
                            "artistName": "歌手 B",
                            "artwork": { "url": "https://example.com/{w}x{h}bb.jpg" }
                        }
                    }]
                }]
            }
        });
        let fallback = build_fallback_chart_home_shelves(&charts_json, "cn");
        assert_eq!(fallback.len(), 4);
        for shelf in &fallback {
            assert!(
                shelf.subtitle.is_empty(),
                "Fallback Home chart shelf `{}` must have empty subtitle, got `{}`",
                shelf.title,
                shelf.subtitle
            );
        }

        // 3. SSR shelf subtitle sanitizer strips redundant English boilerplate & exact duplicates,
        //    while preserving genuinely informative editorial subtitles.
        assert_eq!(
            sanitize_editorial_shelf_subtitle("为你精选", "Top Picks for You"),
            ""
        );
        assert_eq!(
            sanitize_editorial_shelf_subtitle("最近播放", "Recently Played"),
            ""
        );
        assert_eq!(
            sanitize_editorial_shelf_subtitle("专属歌单", "Made For You"),
            ""
        );
        assert_eq!(
            sanitize_editorial_shelf_subtitle("热门专辑", "热门专辑"),
            ""
        );
        assert_eq!(
            sanitize_editorial_shelf_subtitle("编辑推荐", "每周五精选全球新声"),
            "每周五精选全球新声"
        );
    }

    #[test]
    fn artwork_canonical_stem_ref_normalizes_netease_param_without_collapsing_signed_queries() {
        let ne_480 = "https://p2.music.126.net/hashXYZ==/109951165432109876.jpg?param=480y480";
        let ne_600 = "https://p2.music.126.net/hashXYZ==/109951165432109876.jpg?param=600y600";
        let ne_raw = "https://p2.music.126.net/hashXYZ==/109951165432109876.jpg";
        assert_eq!(artwork_canonical_stem_ref(ne_480), ne_raw);
        assert_eq!(artwork_canonical_stem_ref(ne_600), ne_raw);
        assert_eq!(
            artwork_canonical_stem_ref(ne_480),
            artwork_canonical_stem_ref(ne_600)
        );

        // Distinct NetEase covers remain distinct
        let ne_other = "https://p2.music.126.net/otherHash==/109951169999999999.jpg?param=480y480";
        assert_ne!(
            artwork_canonical_stem_ref(ne_480),
            artwork_canonical_stem_ref(ne_other)
        );

        // Extra query params or non-music.126.net hosts stay strictly verbatim
        let ne_signed =
            "https://p2.music.126.net/hashXYZ==/109951165432109876.jpg?param=480y480&sig=abc";
        assert_eq!(artwork_canonical_stem_ref(ne_signed), ne_signed);

        let other_host = "https://cdn.example.com/cover.jpg?param=480y480";
        assert_eq!(artwork_canonical_stem_ref(other_host), other_host);

        let apple_gen =
            "https://is1-ssl.mzstatic.com/image/thumb/gen/1200x1200AM.PDCXS19.jpg?c1=aaa&t=1";
        assert_eq!(artwork_canonical_stem_ref(apple_gen), apple_gen);
    }
}
