#![cfg(target_os = "windows")]

//! Clean-room zero-SPA Spotify playback & login engine for AM-Light:
//! - One-time race-free CDP login window (captures `sp_dc` cookies + `accessToken` +
//!   `client-token`, seals via Windows DPAPI, then closes immediately).
//! - Lightweight localhost HLS + Widevine EME audio micro-host (pure-Rust media resolver,
//!   `.m3u8` parser, CDN mirror failover, 256 MiB encrypted-segment LRU disk cache,
//!   next-track prefetch, Free-tier 256k->128k auto-downgrade, and ~170-line zero-dep
//!   W3C MSE+EME `<audio>` host inside `--headless=new` Edge with `FallbackHiddenWindow`
//!   and 5-minute idle auto-shutdown).

use crate::am_agent::AgentTrackInput;
use crate::audio_viz::WM_APP_AUDIO_WAKE;
use crate::backends::{hot_disable_shuffle, hot_enable_shuffle, RepeatMode, SpotifyQuality};
use crate::smtc::SmtcState;
use crate::spotify_api;
use crate::spotify_api::auth::{self, SpotifyIdentity};
use crate::sync_guard::{LockFault, TrackedMutex};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read as StdRead, Write as StdWrite};
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER,
    SMTO_ABORTIFHUNG, SWP_ASYNCWINDOWPOS, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE,
    WM_GETTEXTLENGTH, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

/// Hard caps for Chromium/Edge HTTP disk cache and media cache.
pub const SPOTIFY_DISK_CACHE_BYTES: u64 = 67_108_864; // 64 MiB
pub const SPOTIFY_MEDIA_CACHE_BYTES: u64 = 67_108_864; // 64 MiB

/// Encrypted segment disk LRU cache limits (`%LOCALAPPDATA%\AMLight\spotify_media_cache`).
pub const MEDIA_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const MEDIA_CACHE_TARGET_BYTES: u64 = 192 * 1024 * 1024;
const IDLE_SHUTDOWN_SECS: u64 = 300; // 5 minutes
const PREFETCH_TTL_SECS: u64 = 600; // 10 minutes
const MIRROR_TTL_SECS: u64 = 23 * 3600;

static CDP_LOCAL_HTTP: Lazy<std::sync::Arc<reqwest::Client>> =
    Lazy::new(|| crate::http_client::local_cdp().clone());

fn spotify_cdn_http_client() -> std::sync::Arc<reqwest::Client> {
    crate::http_client::spotify_cdn_media()
}

static WAKE_HWND: AtomicUsize = AtomicUsize::new(0);
static SPOTIFY_ACTIVE: AtomicBool = AtomicBool::new(false);
static SPOTIFY_SEQ: AtomicU64 = AtomicU64::new(0);
static CDP_CMD_ID: AtomicU64 = AtomicU64::new(1);
static DESIRED_VOLUME_BITS: AtomicU32 = AtomicU32::new(0x3f40_0000); // 0.75f32
static DESIRED_QUALITY: AtomicU8 = AtomicU8::new(1); // 0 = Standard128, 1 = High256
static REPEAT_MODE: AtomicU8 = AtomicU8::new(0); // 0 = Off, 1 = All, 2 = One
static SHUFFLE_ENABLED: AtomicBool = AtomicBool::new(false);
static FREE_DOWNGRADE_LATCHED: AtomicBool = AtomicBool::new(false);
static ZERO_RENDER_WIDEVINE_FAILED: AtomicBool = AtomicBool::new(false);
static LIFECYCLE_GEN: AtomicU64 = AtomicU64::new(1);
static HOOK_REGISTERED: Once = Once::new();

/// Serializes Spotify Edge browser lifecycle transitions (`ensure_started`, `ensure_micro_host_started`, `shutdown_async`)
/// so concurrent callers can never spawn duplicate Edge instances against the same profile.
/// Strict lock ordering across this module: `LIFECYCLE_LOCK` -> `LOGIN_PROFILE_LOCK` -> `RUNTIME`.
static LIFECYCLE_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));
/// Serializes operations that access or wipe `spotify_edge_profile` (`ensure_started(true)`,
/// `zero_render_edge_refresh_once`, `logout_async`).
static LOGIN_PROFILE_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

// Keep rate limiting independent of the browser host and playback generations.
// A rejected local request never extends this window or reaches the upstream server.
#[derive(Default)]
struct LicenseCooldown {
    blocked_at: Option<Instant>,
    delay: Duration,
    consecutive_429: u32,
}

impl LicenseCooldown {
    fn remaining(&self, now: Instant) -> Option<u64> {
        let elapsed = now.saturating_duration_since(self.blocked_at?);
        let remaining = self.delay.checked_sub(elapsed)?;
        if remaining.is_zero() {
            return None;
        }
        Some(remaining.as_secs().saturating_add(u64::from(remaining.subsec_nanos() != 0)))
    }

    fn record_429(&mut self, now: Instant, wall_now: SystemTime, retry_after: Option<&str>) {
        self.consecutive_429 = self.consecutive_429.saturating_add(1);
        let fallback = 1800u64 * (1u64 << self.consecutive_429.saturating_sub(1).min(2));
        let delay = retry_after
            .and_then(|value| retry_after_seconds(value, wall_now))
            .unwrap_or(fallback)
            .max(1);
        self.blocked_at = Some(now);
        self.delay = Duration::from_secs(delay);
    }

    fn record_success(&mut self) {
        *self = Self::default();
    }
}

// Retry-After allows delta-seconds or an IMF-fixdate. Parse the latter without
// a new dependency; malformed values fall back to the conservative cooldown.
fn retry_after_seconds(value: &str, wall_now: SystemTime) -> Option<u64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let parts: Vec<_> = value.split_ascii_whitespace().collect();
    if parts.len() != 6 || !parts[0].ends_with(',') || parts[5] != "GMT" {
        return None;
    }
    let day = parts[1].parse::<u64>().ok()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter().position(|&m| m == parts[2])?;
    let year = parts[3].parse::<u64>().ok()?;
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let leap = |y: u64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let mut months = [31u64, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if leap(year) { months[1] = 29; }
    if day == 0 || day > months[month] { return None; }
    let clock: Vec<u64> = parts[4].split(':').map(str::parse).collect::<Result<_, _>>().ok()?;
    if clock.len() != 3 || clock[0] > 23 || clock[1] > 59 || clock[2] > 59 {
        return None;
    }
    let days = (1970..year).map(|y| if leap(y) { 366u64 } else { 365 }).sum::<u64>()
        + months[..month].iter().sum::<u64>() + day - 1;
    let target = UNIX_EPOCH + Duration::from_secs(days * 86400 + clock[0] * 3600 + clock[1] * 60 + clock[2]);
    Some(target.duration_since(wall_now).map(|d| d.as_secs().saturating_add(u64::from(d.subsec_nanos() != 0))).unwrap_or(0))
}

static LICENSE_GATE: Lazy<tokio::sync::Mutex<LicenseCooldown>> =
    Lazy::new(|| tokio::sync::Mutex::new(LicenseCooldown::default()));

const RUNTIME_LOCK_TIMEOUT: Duration = Duration::from_secs(3);
const CDP_WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const CDP_WRITE_TIMEOUT_ERR: &str = "Edge CDP 写入超时";

#[inline]
pub fn current_lifecycle_gen() -> u64 {
    LIFECYCLE_GEN.load(Ordering::Acquire)
}

#[inline]
pub fn bump_lifecycle_gen() -> u64 {
    LIFECYCLE_GEN.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

#[inline]
pub fn is_lifecycle_gen_cancelled(expected_gen: u64, current_gen: u64) -> bool {
    current_gen != expected_gen
}

#[inline]
fn lifecycle_cancelled(expected_gen: u64) -> bool {
    is_lifecycle_gen_cancelled(expected_gen, current_lifecycle_gen())
}

fn ensure_auth_hook_registered() {
    HOOK_REGISTERED.call_once(|| {
        auth::register_edge_refresh_hook(|| Box::pin(zero_render_edge_refresh_once()));
    });
}

// ============================================================================
// Public Status, Quality, and Pause-Latch Types
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SpotifyWebStatus {
    pub running: bool,
    pub logged_in: bool,
    pub window_visible: bool,
    pub token_captured: bool,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub status_text: String,
    pub last_error: Option<String>,
}

type StatusFingerprint = (
    bool,
    bool,
    bool,
    bool,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
);

#[derive(Clone, Debug, Default)]
pub(crate) struct SpotifyPauseLatch {
    pub track_key: String,
    pub last_playing_pos_sec: Option<f64>,
    pub latched_paused_pos_sec: Option<f64>,
}

impl SpotifyPauseLatch {
    pub(crate) fn reset(&mut self) {
        self.track_key.clear();
        self.last_playing_pos_sec = None;
        self.latched_paused_pos_sec = None;
    }

    /// Synchronizes the pause latch to the browser's authoritative `"pause"` event position
    /// so subsequent pause reads and resume transitions stay continuous with `raw_pos_sec`,
    /// while rejecting anomalous 1.0s-2.5s browser `<audio>` backward jumps on pause.
    pub(crate) fn sync_authoritative_pause(&mut self, state: &mut SmtcState) {
        let tkey = Self::track_identity(state);
        let same_track = self.track_key == tkey;
        self.track_key = tkey;
        let mut pos = if state.duration_sec > 0.0 {
            state.position_sec.clamp(0.0, state.duration_sec)
        } else {
            state.position_sec.max(0.0)
        };
        if same_track {
            if let Some(ref_pos) = self.latched_paused_pos_sec.or(self.last_playing_pos_sec) {
                let drop = ref_pos - pos;
                if drop > 1.0 && drop <= 2.5 {
                    pos = if state.duration_sec > 0.0 {
                        ref_pos.clamp(0.0, state.duration_sec)
                    } else {
                        ref_pos.max(0.0)
                    };
                }
            }
        }
        state.position_sec = pos;
        self.last_playing_pos_sec = None;
        self.latched_paused_pos_sec = Some(pos);
    }

    #[inline]
    fn track_identity(state: &SmtcState) -> String {
        if let Some(id) = state
            .adam_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("id:{id}");
        }
        format!(
            "meta:{}|{}",
            state.title.trim().to_ascii_lowercase(),
            state.artist.trim().to_ascii_lowercase()
        )
    }

    pub(crate) fn apply(&mut self, state: &mut SmtcState) {
        let tkey = Self::track_identity(state);
        if tkey != self.track_key {
            self.track_key = tkey;
            self.last_playing_pos_sec = None;
            self.latched_paused_pos_sec = None;
        }

        let clamp_dur = |p: f64| -> f64 {
            if state.duration_sec > 0.0 {
                p.clamp(0.0, state.duration_sec)
            } else {
                p.max(0.0)
            }
        };

        match state.status.as_str() {
            "Playing" => {
                let pos = clamp_dur(state.position_sec);
                state.position_sec = pos;
                self.last_playing_pos_sec = Some(pos);
                self.latched_paused_pos_sec = None;
            }
            "Paused" => {
                let raw_pos = clamp_dur(state.position_sec);
                if let Some(latched) = self.latched_paused_pos_sec {
                    let drop = latched - raw_pos;
                    if (0.0..=2.5).contains(&drop)
                        || (raw_pos > latched && (raw_pos - latched) <= 0.25)
                    {
                        let held = clamp_dur(latched);
                        self.latched_paused_pos_sec = Some(held);
                        state.position_sec = held;
                    } else {
                        self.latched_paused_pos_sec = Some(raw_pos);
                        state.position_sec = raw_pos;
                    }
                } else if let Some(prev_play) = self.last_playing_pos_sec.take() {
                    let drop = prev_play - raw_pos;
                    if drop > 0.0 && drop <= 2.5 {
                        let held = clamp_dur(prev_play);
                        self.latched_paused_pos_sec = Some(held);
                        state.position_sec = held;
                    } else {
                        self.latched_paused_pos_sec = Some(raw_pos);
                        state.position_sec = raw_pos;
                    }
                } else {
                    self.latched_paused_pos_sec = Some(raw_pos);
                    state.position_sec = raw_pos;
                }
            }
            _ => {
                self.last_playing_pos_sec = None;
                self.latched_paused_pos_sec = None;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotifyLaunchMode {
    ZeroRenderMicroAudio,
    FallbackHiddenWindow,
    InteractiveLogin,
}

// ============================================================================
// Pure-Rust HLS Media Playlist Parser & Media Resolver
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct HlsSegmentSpec {
    pub index: usize,
    pub url: String,
    pub byte_range: Option<(u64, u64)>, // inclusive (start, end) for HTTP Range header
    pub start_sec: f64,
    pub duration_sec: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedHlsStream {
    pub init_url: Option<String>,
    pub init_byte_range: Option<(u64, u64)>,
    pub pssh_base64: Option<String>,
    pub codec: String,
    pub segments: Vec<HlsSegmentSpec>,
    pub total_duration_sec: f64,
}

#[derive(Clone, Debug)]
struct ResolvedSpotifyMedia {
    track_id: String,
    file_id: String,
    bitrate_bps: u32,
    has_lower_fallback: bool,
    duration_sec: f64,
    hls: ParsedHlsStream,
    resolved_at: Instant,
}

fn parse_byte_range_spec(spec: &str, prev_end: Option<u64>) -> Option<(u64, u64)> {
    let clean = spec.trim().trim_matches('"');
    if let Some((len_s, off_s)) = clean.split_once('@') {
        let len: u64 = len_s.trim().parse().ok()?;
        let off: u64 = off_s.trim().parse().ok()?;
        if len == 0 {
            return None;
        }
        Some((off, off.saturating_add(len - 1)))
    } else {
        let len: u64 = clean.parse().ok()?;
        let off = prev_end.map(|e| e.saturating_add(1)).unwrap_or(0);
        if len == 0 {
            return None;
        }
        Some((off, off.saturating_add(len - 1)))
    }
}

fn extract_quoted_attr(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn resolve_maybe_relative_url(raw: &str, base: Option<&url::Url>) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    if let Some(b) = base {
        if let Ok(joined) = b.join(trimmed) {
            return joined.to_string();
        }
    }
    trimmed.to_string()
}

/// Clean-room RFC 8216 HLS media playlist parser extracting fMP4 init map, Widevine PSSH
/// (if present in `#EXT-X-KEY`), and per-segment byte ranges & timeline timestamps.
pub fn parse_hls_media_playlist(
    m3u8: &str,
    base_url: Option<&str>,
) -> Result<ParsedHlsStream, String> {
    let parsed_base = base_url.and_then(|u| url::Url::parse(u).ok());
    let mut init_url: Option<String> = None;
    let mut init_byte_range: Option<(u64, u64)> = None;
    let mut pssh_base64: Option<String> = None;
    let mut segments: Vec<HlsSegmentSpec> = Vec::new();

    let mut pending_dur: Option<f64> = None;
    let mut pending_br: Option<String> = None;
    let mut cursor_sec = 0.0f64;
    let mut last_end_by_url: HashMap<String, u64> = HashMap::new();
    let mut last_end_by_path: HashMap<String, u64> = HashMap::new();

    let url_path_only = |u: &str| -> String {
        url::Url::parse(u)
            .map(|p| p.path().to_string())
            .unwrap_or_else(|_| u.split('?').next().unwrap_or(u).to_string())
    };

    for raw_line in m3u8.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(uri) = extract_quoted_attr(rest, "URI") {
                let resolved = resolve_maybe_relative_url(&uri, parsed_base.as_ref());
                let br = extract_quoted_attr(rest, "BYTERANGE")
                    .and_then(|s| parse_byte_range_spec(&s, None));
                if let Some((_, end)) = br {
                    last_end_by_path.insert(url_path_only(&resolved), end);
                    last_end_by_url.insert(resolved.clone(), end);
                }
                init_url = Some(resolved);
                init_byte_range = br;
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            // Capture Widevine PSSH if advertised directly in `#EXT-X-KEY`.
            if rest
                .to_ascii_lowercase()
                .contains("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed")
            {
                if let Some(uri) = extract_quoted_attr(rest, "URI") {
                    if let Some((_, b64)) = uri.split_once("base64,") {
                        let clean = b64.trim();
                        if !clean.is_empty() {
                            pssh_base64 = Some(clean.to_string());
                        }
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let dur_str = rest.split(',').next().unwrap_or("0").trim();
            if let Ok(d) = dur_str.parse::<f64>() {
                if d.is_finite() && d > 0.0 {
                    pending_dur = Some(d);
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_br = Some(rest.trim().to_string());
        } else if !line.starts_with('#') {
            let seg_url = resolve_maybe_relative_url(line, parsed_base.as_ref());
            let seg_path = url_path_only(&seg_url);
            let prev_end = last_end_by_url
                .get(&seg_url)
                .copied()
                .or_else(|| last_end_by_path.get(&seg_path).copied());
            let br = pending_br
                .take()
                .and_then(|s| parse_byte_range_spec(&s, prev_end));
            if let Some((_, end)) = br {
                last_end_by_path.insert(seg_path, end);
                last_end_by_url.insert(seg_url.clone(), end);
            }
            let dur = pending_dur.take().unwrap_or(5.0);
            segments.push(HlsSegmentSpec {
                index: segments.len(),
                url: seg_url,
                byte_range: br,
                start_sec: cursor_sec,
                duration_sec: dur,
            });
            cursor_sec += dur;
        }
    }

    if segments.is_empty() {
        return Err("Spotify HLS 清单未包含可播放分段".to_string());
    }

    Ok(ParsedHlsStream {
        init_url,
        init_byte_range,
        pssh_base64,
        codec: "audio/mp4; codecs=\"mp4a.40.2\"".to_string(),
        segments,
        total_duration_sec: cursor_sec,
    })
}

fn parse_loose_u32(v: Option<&Value>) -> u32 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0) as u32,
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(0),
        _ => 0,
    }
}

fn normalize_candidate_bitrate_bps(entry: &Value) -> u32 {
    let raw = parse_loose_u32(entry.get("bitrate"));
    if raw > 1_000 {
        return raw;
    }
    if raw > 0 {
        return raw.saturating_mul(1_000);
    }
    let hint = entry
        .get("file_type")
        .or_else(|| entry.get("format"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    if hint.contains("256") {
        256_000
    } else if hint.contains("128") {
        128_000
    } else if hint.contains("96") {
        96_000
    } else {
        0
    }
}

/// Selects the optimal Widevine MP4 audio candidate (`(bitrate_bps, file_id, has_lower_fallback)`)
/// from a Spotify `track-playback/v1/media` manifest object.
/// - When `allow_high` is true: picks the highest bitrate candidate and reports `has_lower_fallback`
///   whenever a distinct lower-bitrate stream exists (so Free-tier 403 can seamlessly downgrade).
/// - When `allow_high` is false: prefers the highest candidate `<= 128_000` bps (e.g. 128k over 96k),
///   falling back to the lowest available candidate if none are `<= 128_000`.
pub fn select_mp4_audio_candidate(
    manifest_obj: &serde_json::Map<String, Value>,
    allow_high: bool,
) -> Option<(u32, String, bool)> {
    let collect_from = |key: &str| -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(arr) = manifest_obj.get(key).and_then(Value::as_array) {
            for f in arr {
                let tt = f
                    .get("track_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !tt.is_empty() && tt != "AUDIO" {
                    continue;
                }
                let Some(fid) = f
                    .get("file_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.len() >= 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                else {
                    continue;
                };
                let fid_low = fid.to_ascii_lowercase();
                if !seen.insert(fid_low.clone()) {
                    continue;
                }
                let br = normalize_candidate_bitrate_bps(f);
                out.push((br, fid_low));
            }
        }
        out.sort_by_key(|(br, _)| *br);
        out
    };

    let mut candidates = collect_from("file_ids_mp4");
    let dual_candidates = collect_from("file_ids_mp4_dual");
    let std_pick_from = |primary: &[(u32, String)], dual: &[(u32, String)]| -> Option<(u32, String)> {
        let pool = if primary.is_empty() {
            dual
        } else if !primary.iter().any(|(br, _)| *br > 0 && *br <= 128_000)
            && dual.iter().any(|(br, _)| *br > 0 && *br <= 128_000)
        {
            dual
        } else {
            primary
        };
        pool.iter()
            .rev()
            .find(|(br, _)| *br > 0 && *br <= 128_000)
            .or_else(|| pool.first())
            .cloned()
    };

    if candidates.is_empty() {
        candidates = dual_candidates.clone();
    }
    if candidates.is_empty() {
        return None;
    }

    if allow_high {
        let (br, fid) = candidates.last()?.clone();
        // `has_lower_fallback` is true iff switching to `!allow_high` selects a strictly
        // different file_id (covering both primary `file_ids_mp4` and `file_ids_mp4_dual`),
        // guaranteeing a Free-tier 403 downgrade can never loop on the same stream.
        let has_lower_fallback = std_pick_from(&candidates, &dual_candidates)
            .is_some_and(|(_, lower_fid)| lower_fid != fid);
        Some((br, fid, has_lower_fallback))
    } else {
        let (br, fid) = std_pick_from(&candidates, &dual_candidates)?;
        Some((br, fid, false))
    }
}

static DENIED_HIGH_QUALITY_URIS: Lazy<Mutex<HashSet<String>>> =
    Lazy::new(|| Mutex::new(HashSet::new()));
static PREFETCH_CACHE: Lazy<Mutex<HashMap<String, ResolvedSpotifyMedia>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static CDN_MIRRORS: Lazy<Mutex<HashMap<String, (Vec<String>, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static WIDEVINE_CERT_CACHE: Lazy<Mutex<Option<Vec<u8>>>> = Lazy::new(|| Mutex::new(None));

async fn resolve_track_media(
    clean_track_id: &str,
    quality: SpotifyQuality,
    explicit_cred: Option<&str>,
) -> Result<ResolvedSpotifyMedia, String> {
    let uri = format!("spotify:track:{clean_track_id}");
    let allow_high = quality == SpotifyQuality::High256
        && !FREE_DOWNGRADE_LATCHED.load(Ordering::Acquire)
        && DENIED_HIGH_QUALITY_URIS
            .lock()
            .map(|s| !s.contains(&uri))
            .unwrap_or(true);

    let cache_key = format!("{clean_track_id}:{}", if allow_high { "hi" } else { "std" });
    if let Ok(mut g) = PREFETCH_CACHE.lock() {
        if let Some(hit) = g.get(&cache_key) {
            if hit.resolved_at.elapsed() < Duration::from_secs(PREFETCH_TTL_SECS) {
                return Ok(hit.clone());
            }
            g.remove(&cache_key);
        }
    }

    let media_path = format!(
        "/track-playback/v1/media/{uri}?manifestFileFormat=file_ids_mp4&manifestFileFormat=file_ids_mp4_dual"
    );
    let (status, bytes, retry_after) =
        spotify_api::spclient_get_raw(&media_path, "application/json", true, explicit_cred).await?;
    if status == 429 {
        return Err(match retry_after {
            Some(ra) => format!("Spotify 媒体接口限流 (429)，请等待 {ra} 秒后重试"),
            None => "Spotify 媒体接口限流 (429)，请稍后重试".to_string(),
        });
    }
    if status != 200 {
        return Err(format!("获取 Spotify 音频清单失败 (HTTP {status})"));
    }

    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析 Spotify 媒体响应失败: {e}"))?;
    let media_map = val
        .get("media")
        .and_then(Value::as_object)
        .ok_or_else(|| "Spotify 媒体响应缺少 media 字段".to_string())?;

    let entry = media_map
        .get(&uri)
        .or_else(|| {
            media_map.values().find(|e| {
                e.pointer("/item/track_type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    != "VIDEO"
            })
        })
        .ok_or_else(|| "该 Spotify 曲目在当前区域不可播放".to_string())?;

    let duration_ms = entry
        .pointer("/item/metadata/duration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let manifest_obj = entry
        .pointer("/item/manifest")
        .and_then(Value::as_object)
        .ok_or_else(|| "Spotify 曲目缺少加密 MP4 清单".to_string())?;

    let Some((bitrate_bps, file_id, has_lower_fallback)) =
        select_mp4_audio_candidate(manifest_obj, allow_high)
    else {
        return Err("未找到该曲目可用的 Widevine AAC 音频流".to_string());
    };

    let hls_path = format!("/sneaktables/v2/hls/1/{file_id}/audio.m3u8");
    let (h_status, h_bytes, _) = spotify_api::spclient_get_raw(
        &hls_path,
        "application/vnd.apple.mpegurl",
        true,
        explicit_cred,
    )
    .await?;
    if h_status != 200 {
        crate::logger::warn(
            "spotify",
            &format!("HLS playlist fetch failed: track={clean_track_id} http={h_status}"),
        );
        return Err(format!("获取 Spotify HLS 音频清单失败 (HTTP {h_status})"));
    }
    let m3u8_text = String::from_utf8_lossy(&h_bytes);
    let hls_base = format!("{}{}", spotify_api::SPCLIENT_BASE, hls_path);
    let hls = parse_hls_media_playlist(&m3u8_text, Some(&hls_base))?;
    let duration_sec = if duration_ms > 0.0 {
        duration_ms / 1000.0
    } else {
        hls.total_duration_sec
    };
    crate::logger::info(
        "spotify",
        &format!(
            "Resolved media: track={clean_track_id} bitrate={}k allow_high={allow_high} fallback={has_lower_fallback} segs={} dur={duration_sec:.1}s init={} pssh={}",
            bitrate_bps / 1000,
            hls.segments.len(),
            hls.init_url.is_some(),
            hls.pssh_base64.is_some()
        ),
    );

    let resolved = ResolvedSpotifyMedia {
        track_id: clean_track_id.to_string(),
        file_id,
        bitrate_bps,
        has_lower_fallback,
        duration_sec,
        hls,
        resolved_at: Instant::now(),
    };
    if let Ok(mut g) = PREFETCH_CACHE.lock() {
        if g.len() >= 8 {
            g.retain(|_, v| v.resolved_at.elapsed() < Duration::from_secs(PREFETCH_TTL_SECS));
        }
        g.insert(cache_key, resolved.clone());
    }
    Ok(resolved)
}

async fn resolve_cdn_mirrors(file_id: &str, explicit_cred: Option<&str>) -> Vec<String> {
    let key = file_id.to_ascii_lowercase();
    if let Ok(g) = CDN_MIRRORS.lock() {
        if let Some((urls, at)) = g.get(&key) {
            if at.elapsed() < Duration::from_secs(MIRROR_TTL_SECS) {
                return urls.clone();
            }
        }
    }
    let path = format!(
        "/storage-resolve/v2/files/audio/interactive/10/{key}?version=10000000&product=9&platform=39&alt=json"
    );
    let Ok((200, bytes, _)) =
        spotify_api::spclient_get_raw(&path, "application/json", true, explicit_cred).await
    else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let urls: Vec<String> = val
        .get("cdnurl")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    if !urls.is_empty() {
        if let Ok(mut g) = CDN_MIRRORS.lock() {
            if g.len() > 48 {
                g.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(MIRROR_TTL_SECS));
            }
            g.insert(key, (urls.clone(), Instant::now()));
        }
    }
    urls
}

// ============================================================================
// Encrypted-Segment On-Disk LRU Cache (256 MiB Cap, Query-Signature Independent)
// ============================================================================

fn media_cache_dir() -> PathBuf {
    let dir = auth::spotify_data_dir().join("spotify_media_cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Deterministic cache key built ONLY from the CDN URL's path + byte range, ignoring
/// daily-rotating query signatures so cached tracks replay from disk across sessions.
pub fn segment_cache_key(cdn_url: &str, byte_range: Option<(u64, u64)>) -> String {
    let path_part = url::Url::parse(cdn_url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| cdn_url.split('?').next().unwrap_or(cdn_url).to_string());
    let range_part = match byte_range {
        Some((s, e)) => format!("{s}-{e}"),
        None => "full".to_string(),
    };
    let hash = crate::updater::sha256_hex(format!("{path_part}\n{range_part}").as_bytes());
    hash[..32].to_string()
}

fn read_cached_segment(key: &str) -> Option<Vec<u8>> {
    let path = media_cache_dir().join(format!("{key}.seg"));
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    // Touch mtime for LRU ordering (best-effort).
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .and_then(|f| f.set_modified(SystemTime::now()));
    Some(bytes)
}

static CACHE_PRUNE_BUSY: AtomicBool = AtomicBool::new(false);
static CACHE_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_cached_segment(key: &str, bytes: &[u8]) {
    if bytes.is_empty() || bytes.len() as u64 > MEDIA_CACHE_MAX_BYTES / 16 {
        return;
    }
    let path = media_cache_dir().join(format!("{key}.seg"));
    let _ = auth::write_file_atomic(&path, bytes);
    let n = CACHE_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    if n % 24 == 0 && !CACHE_PRUNE_BUSY.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            prune_media_cache_dir(&media_cache_dir(), MEDIA_CACHE_MAX_BYTES, MEDIA_CACHE_TARGET_BYTES);
            CACHE_PRUNE_BUSY.store(false, Ordering::Release);
        });
    }
}

pub fn prune_media_cache_dir(dir: &Path, max_bytes: u64, target_bytes: u64) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let mut total = 0u64;
    let mut removed = 0usize;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let p = entry.path();
        let mt = meta.modified().unwrap_or(UNIX_EPOCH);
        if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
            let _ = std::fs::remove_file(&p);
            removed += 1;
            continue;
        }
        let len = meta.len();
        total = total.saturating_add(len);
        files.push((p, mt, len));
    }
    if total > max_bytes {
        files.sort_by_key(|(_, mt, _)| *mt);
        for (p, _, len) in files {
            if total <= target_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
                removed += 1;
            }
        }
    }
    removed
}

pub fn get_media_cache_bytes() -> u64 {
    let Ok(rd) = std::fs::read_dir(media_cache_dir()) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        if let Ok(m) = entry.metadata() {
            if m.is_file() {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

pub fn clear_media_cache() -> Result<u64, String> {
    let dir = media_cache_dir();
    let mut freed = 0u64;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if let Ok(m) = entry.metadata() {
                if m.is_file() && std::fs::remove_file(entry.path()).is_ok() {
                    freed = freed.saturating_add(m.len());
                }
            }
        }
    }
    Ok(freed)
}

async fn fetch_segment_bytes(
    file_id: &str,
    primary_url: &str,
    byte_range: Option<(u64, u64)>,
    explicit_cred: Option<&str>,
) -> Result<Vec<u8>, String> {
    let key = segment_cache_key(primary_url, byte_range);
    if let Some(hit) = tokio::task::spawn_blocking({
        let k = key.clone();
        move || read_cached_segment(&k)
    })
    .await
    .ok()
    .flatten()
    {
        return Ok(hit);
    }

    let range_hdr = byte_range.map(|(s, e)| format!("bytes={s}-{e}"));

    let try_url = |u: String, rh: Option<String>| async move {
        let mut req = spotify_cdn_http_client().get(&u);
        if let Some(r) = rh {
            req = req.header("Range", r);
        }
        let resp = req.send().await.map_err(|e| e.without_url().to_string())?;
        let st = resp.status().as_u16();
        if st == 200 || st == 206 {
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| e.without_url().to_string())
        } else {
            Err(format!("CDN HTTP {st}"))
        }
    };

    match try_url(primary_url.to_string(), range_hdr.clone()).await {
        Ok(bytes) => {
            let bytes_c = bytes.clone();
            tokio::task::spawn_blocking(move || write_cached_segment(&key, &bytes_c));
            return Ok(bytes);
        }
            Err(first_err) => {
            // Fail over to `storage-resolve` mirror CDNs for the same file_id.
            let primary_host = url::Url::parse(primary_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string));
            crate::logger::warn(
                "spotify",
                &format!(
                    "Primary CDN segment fetch failed (host={}, range={:?}): {first_err}; trying mirrors",
                    primary_host.as_deref().unwrap_or("unknown"),
                    byte_range
                ),
            );
            let mirrors = resolve_cdn_mirrors(file_id, explicit_cred).await;
            for mirror in mirrors {
                let mhost = url::Url::parse(&mirror)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string));
                if mhost.is_some() && mhost == primary_host {
                    continue;
                }
                if let Ok(bytes) = try_url(mirror, range_hdr.clone()).await {
                    let bytes_c = bytes.clone();
                    tokio::task::spawn_blocking(move || write_cached_segment(&key, &bytes_c));
                    return Ok(bytes);
                }
            }
            crate::logger::error(
                "spotify",
                &format!(
                    "All CDN mirrors failed for segment (range={:?}): {first_err}",
                    byte_range
                ),
            );
            Err(format!("拉取 Spotify 音频分段失败: {first_err}"))
        }
    }
}

// ============================================================================
// Clean-Room Zero-Dependency W3C MSE + Widevine EME Micro-Player HTML
// ============================================================================

/// Minimal clean-room HTML5 `<audio>` + W3C MSE (`MediaSource` / `SourceBuffer`) +
/// Widevine EME (`com.widevine.alpha`) segment feeder. Zero third-party JS bundles,
/// zero Spotify SPA, zero DOM scraping.
const MICRO_PLAYER_HTML: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>AM-Light Spotify Audio Engine</title>
<script>
(() => {
  const hashMatch = /^#k=([0-9a-f]{32,64})$/i.exec(location.hash || '');
  const AUTH_KEY = hashMatch ? hashMatch[1] : '';
  try { history.replaceState(null, '', '/'); } catch (_) {}

  const HDRS = { 'X-AMLight-Key': AUTH_KEY };
  const postEvent = (ev) => {
    fetch('/event', {
      method: 'POST',
      headers: Object.assign({ 'Content-Type': 'application/json' }, HDRS),
      body: JSON.stringify(ev),
    }).catch(() => {});
  };

  let cur = null;
  let loadSeq = 0;
  let loadingGen = 0;
  let pendingSeekGen = 0;
  let pendingSeekSec = null;
  let pendingWantPlayGen = 0;
  let pendingWantPlay = null;
  let desiredVol = 0.75;
  let widevineCert = null;

  async function ensureCert() {
    if (widevineCert) return widevineCert;
    const r = await fetch('/cert', { headers: HDRS });
    if (!r.ok) return null;
    widevineCert = new Uint8Array(await r.arrayBuffer());
    return widevineCert;
  }

  function b64ToBytes(b64) {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }

  function bytesToHex(u8) {
    let s = '';
    for (let i = 0; i < u8.length; i++) s += u8[i].toString(16).padStart(2, '0');
    return s;
  }

  function normalizeWidevinePsshBox(rawBytes) {
    if (!rawBytes || rawBytes.byteLength === 0) return null;
    const u8 = rawBytes instanceof Uint8Array ? rawBytes : new Uint8Array(rawBytes);
    // Already a full MP4 `pssh` box (`[size:4]['pssh':4]...`)
    if (u8.byteLength >= 32 && u8[4] === 0x70 && u8[5] === 0x73 && u8[6] === 0x73 && u8[7] === 0x68) {
      return u8;
    }
    // Wrap raw Widevine PSSH protobuf data in a standard ISO BMFF v0 `pssh` box.
    const total = 32 + u8.byteLength;
    const box = new Uint8Array(total);
    const dv = new DataView(box.buffer);
    dv.setUint32(0, total, false);
    box.set([0x70, 0x73, 0x73, 0x68], 4); // "pssh"
    dv.setUint32(8, 0, false); // version=0, flags=0
    box.set([0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d, 0x21, 0xed], 12);
    dv.setUint32(28, u8.byteLength, false);
    box.set(u8, 32);
    return box;
  }

  function waitUpdateEnd(sb) {
    if (!sb || !sb.updating) return Promise.resolve();
    return new Promise((res) => sb.addEventListener('updateend', res, { once: true }));
  }

  function teardown(session) {
    if (!session) return;
    session.alive = false;
    try { session.abort.abort(); } catch (_) {}
    try { session.licenseAbort.abort(); } catch (_) {}
    clearInterval(session.pumpTimer);
    clearInterval(session.timeTimer);
    if (session.keySessions) {
      for (const ks of session.keySessions) {
        try { ks.close().catch(() => {}); } catch (_) {}
      }
      session.keySessions.length = 0;
    }
    if (session.audio) {
      try { session.audio.pause(); } catch (_) {}
      try { session.audio.setMediaKeys(null).catch(() => {}); } catch (_) {}
      try { session.audio.removeAttribute('src'); session.audio.load(); } catch (_) {}
      try { session.audio.remove(); } catch (_) {}
    }
    if (session.objUrl) {
      try { URL.revokeObjectURL(session.objUrl); } catch (_) {}
    }
  }

  async function setupWidevine(session, codec, psshBase64) {
    const access = await navigator.requestMediaKeySystemAccess('com.widevine.alpha', [{
      initDataTypes: ['cenc'],
      audioCapabilities: [{ contentType: codec, robustness: '' }],
      distinctiveIdentifier: 'optional',
      persistentState: 'optional',
    }]);
    const keys = await access.createMediaKeys();
    const cert = await ensureCert();
    if (cert && cert.byteLength > 0) {
      try { await keys.setServerCertificate(cert); } catch (_) {}
    }
    await session.audio.setMediaKeys(keys);

    const requestLicense = async (initDataType, initData, isPreload) => {
      if (!session.alive || session.licenseRateLimited || !initData || initData.byteLength === 0) return;
      const u8 = initData instanceof Uint8Array ? initData : new Uint8Array(initData);
      const dedupKey = (initDataType || 'cenc') + ':' + bytesToHex(u8);
      const origin = isPreload ? 'manifest' : 'encrypted';
      if (session.requestedInitKeys.has(dedupKey)) {
        postEvent({ gen: session.gen, type: 'diag', t: session.audio.currentTime || 0, code: 0, msg: 'license_init_duplicate origin=' + origin });
        return;
      }
      session.requestedInitKeys.add(dedupKey);
      postEvent({ gen: session.gen, type: 'diag', t: session.audio.currentTime || 0, code: 0, msg: 'license_init origin=' + origin + ' init_count=' + session.requestedInitKeys.size });
      const requestSeq = session.requestedInitKeys.size;
      const ks = keys.createSession('temporary');
      session.keySessions.push(ks);
      ks.addEventListener('keystatuseschange', () => {
        if (!session.alive) return;
        for (const [, st] of ks.keyStatuses) {
          if (st === 'usable') {
            postEvent({ gen: session.gen, type: 'diag', t: session.audio.currentTime || 0, code: 0, msg: 'key_usable' });
          } else if (st === 'output-restricted' || st === 'internal-error' || st === 'expired') {
            postEvent({ gen: session.gen, type: 'error', t: session.audio.currentTime || 0, code: 0, msg: 'key_status=' + st });
          }
        }
      });
      ks.addEventListener('message', async (me) => {
        if (!session.alive || session.licenseRateLimited) return;
        const signal = session.licenseAbort.signal;
        postEvent({ gen: session.gen, type: 'diag', t: session.audio.currentTime || 0, code: 0, msg: 'license_message origin=' + origin + ' request=' + requestSeq + ' type=' + me.messageType });
        try {
          const resp = await fetch('/license?gen=' + session.gen, {
            method: 'POST',
            headers: Object.assign({ 'Content-Type': 'application/octet-stream' }, HDRS),
            body: me.message,
            signal,
          });
          if (!session.alive || session.licenseRateLimited || signal.aborted) return;
          postEvent({ gen: session.gen, type: 'diag', t: session.audio.currentTime || 0, code: resp.status, msg: 'license_response request=' + requestSeq + ' status=' + resp.status });
          if (!resp.ok) {
            if (resp.status === 429) {
              // No automatic retries or new requests for this failed generation.
              session.licenseRateLimited = true;
              session.wantPlay = false;
              session.audio.pause();
              session.licenseAbort.abort();
            }
            postEvent({ gen: session.gen, type: 'error', t: session.audio.currentTime || 0, code: resp.status, msg: 'license http=' + resp.status });
            return;
          }
          const lic = new Uint8Array(await resp.arrayBuffer());
          if (!session.alive || session.licenseRateLimited || signal.aborted) return;
          await ks.update(lic);
        } catch (err) {
          if (!session.alive || signal.aborted || session.licenseRateLimited) return;
          postEvent({ gen: session.gen, type: 'error', t: session.audio.currentTime || 0, code: 0, msg: 'license err: ' + err });
        }
      });
      try {
        await ks.generateRequest(initDataType || 'cenc', u8);
      } catch (err) {
        session.requestedInitKeys.delete(dedupKey);
        if (isPreload) {
          postEvent({ gen: session.gen, type: 'diag', t: 0, code: 0, msg: 'preload_pssh_skip: ' + err });
        } else {
          throw err;
        }
      }
    };

    session.audio.addEventListener('encrypted', (ev) => {
      requestLicense(ev.initDataType, ev.initData, false).catch((err) => {
        postEvent({ gen: session.gen, type: 'error', t: 0, code: 0, msg: 'eme req err: ' + err });
      });
    });

    // When the stream has an initialization segment, use the browser's actual
    // encrypted events. Eager manifest initialization can create a second session
    // for different container bytes before the media initialization is parsed.
    // Streams without an initialization segment retain the manifest path.
    if (psshBase64 && !session.meta.hasInit) {
      try {
        const raw = b64ToBytes(psshBase64);
        const isFullBox = raw.byteLength >= 32 && raw[4] === 0x70 && raw[5] === 0x73 && raw[6] === 0x73 && raw[7] === 0x68;
        const box = isFullBox ? raw : (!session.meta.hasInit ? normalizeWidevinePsshBox(raw) : null);
        if (box) requestLicense('cenc', box, true).catch(() => {});
      } catch (err) {
        postEvent({ gen: session.gen, type: 'diag', t: 0, code: 0, msg: 'pssh_b64_err: ' + err });
      }
    }
  }

  function findSegmentIndex(segments, sec) {
    for (let i = 0; i < segments.length; i++) {
      const s = segments[i];
      if (sec < s.start + s.dur - 0.05) return i;
    }
    return Math.max(0, segments.length - 1);
  }

  function findNextSegmentAfter(segments, sec) {
    for (let i = 0; i < segments.length; i++) {
      const s = segments[i];
      if (sec < s.start + s.dur - 0.05) return i;
    }
    return segments.length;
  }

  function findBufferedRangeCovering(buffered, pos) {
    if (!buffered) return null;
    for (let i = 0; i < buffered.length; i++) {
      const start = buffered.start(i);
      const end = buffered.end(i);
      if (pos >= start - 0.05 && pos <= end) {
        return { start, end };
      }
    }
    return null;
  }

  // Scan ALL buffered ranges to snap over small forward priming/seek gaps (<1.5s)
  // even when earlier ranges remain in `buffered[0]` after a forward seek.
  function snapOverPrimingGap(audio) {
    if (!audio || audio.readyState >= 3 || !audio.buffered || audio.buffered.length === 0) {
      return false;
    }
    const ct = audio.currentTime || 0;
    let covered = false;
    let nearestStart = null;
    for (let i = 0; i < audio.buffered.length; i++) {
      const start = audio.buffered.start(i);
      const end = audio.buffered.end(i);
      if (ct >= start && ct < end) {
        covered = true;
        break;
      }
      if (start > ct && start - ct < 1.5) {
        if (nearestStart === null || start < nearestStart) {
          nearestStart = start;
        }
      }
    }
    if (!covered && nearestStart !== null) {
      try {
        audio.currentTime = nearestStart;
        return true;
      } catch (_) {}
    }
    return false;
  }

  async function loadTrack(gen, startSec, wantPlay) {
    const mySeq = ++loadSeq;
    teardown(cur);
    cur = null;
    loadingGen = gen;
    if (pendingSeekGen !== gen) {
      pendingSeekGen = 0;
      pendingSeekSec = null;
    }
    if (pendingWantPlayGen !== gen) {
      pendingWantPlayGen = 0;
      pendingWantPlay = null;
    }
    const metaResp = await fetch('/m/' + gen + '/meta.json', { headers: HDRS });
    if (mySeq !== loadSeq) return;
    if (!metaResp.ok) {
      loadingGen = 0;
      postEvent({ gen, type: 'error', t: 0, code: metaResp.status, msg: 'meta http=' + metaResp.status });
      return;
    }
    const meta = await metaResp.json();
    if (mySeq !== loadSeq) return;
    const deferredSeek = (pendingSeekGen === gen && pendingSeekSec !== null)
      ? Math.max(0, Math.min(pendingSeekSec, meta.duration || pendingSeekSec))
      : null;
    pendingSeekGen = 0;
    pendingSeekSec = null;
    const effectiveInitPos = deferredSeek !== null ? deferredSeek : (startSec || 0);
    const effectiveWantPlay = (pendingWantPlayGen === gen && pendingWantPlay !== null)
      ? pendingWantPlay
      : !!wantPlay;
    pendingWantPlayGen = 0;
    pendingWantPlay = null;
    loadingGen = 0;

    const audio = document.createElement('audio');
    audio.volume = desiredVol;
    audio.preload = 'auto';
    document.body.appendChild(audio);

    const ms = new MediaSource();
    const objUrl = URL.createObjectURL(ms);
    const session = {
      gen,
      meta,
      audio,
      ms,
      sb: null,
      initReady: false,
      pendingSeek: deferredSeek,
      objUrl,
      alive: true,
      wantPlay: effectiveWantPlay,
      abort: new AbortController(),
      licenseAbort: new AbortController(),
      licenseRateLimited: false,
      nextIdx: findSegmentIndex(meta.segments, effectiveInitPos),
      fetching: false,
      seeking: false,
      seekSeq: 0,
      endedStream: false,
      endedSent: false,
      requestedInitKeys: new Set(),
      keySessions: [],
      lastPos: 0,
      stallTicks: 0,
      pumpTimer: null,
      timeTimer: null,
    };
    cur = session;

    try {
      await setupWidevine(session, meta.codec, meta.psshBase64 || '');
    } catch (err) {
      if (session.alive && mySeq === loadSeq && cur === session) {
        postEvent({ gen, type: 'error', t: 0, code: 0, msg: 'widevine init failed: ' + err });
      }
      if (!session.alive || mySeq !== loadSeq || cur !== session) {
        teardown(session);
      }
      return;
    }
    if (!session.alive || mySeq !== loadSeq || cur !== session) {
      teardown(session);
      return;
    }

    const sendEnded = (reason) => {
      if (!session.alive || session.endedSent) return;
      session.endedSent = true;
      postEvent({ gen, type: 'ended', t: audio.currentTime || meta.duration || 0, code: 0, msg: reason });
    };

    const maybeResumePlayback = () => {
      if (cur === session && session.alive && session.wantPlay && audio.paused && !audio.ended) {
        audio.play().catch(() => {});
      }
    };
    session.maybeResumePlayback = maybeResumePlayback;

    // Diagnostic-only: do not log media URLs, auth headers, or key material.
    const bufferDiag = (reason) => {
      if (!session.alive || cur !== session) return;
      const ranges = [];
      for (let i = 0; i < Math.min(audio.buffered.length, 6); i++) {
        ranges.push(audio.buffered.start(i).toFixed(2) + '-' + audio.buffered.end(i).toFixed(2));
      }
      postEvent({ gen, type: 'diag', t: audio.currentTime || 0, code: 0,
        msg: reason + ' next_idx=' + session.nextIdx + '/' + meta.segments.length +
          ' buffered=' + (ranges.join(',') || 'empty') + ' ready=' + audio.readyState +
          ' fetching=' + session.fetching + ' seeking=' + session.seeking +
          ' sb_updating=' + !!(session.sb && session.sb.updating) + ' ms=' + ms.readyState });
    };
    audio.addEventListener('waiting', () => bufferDiag('buffer_waiting'));
    audio.addEventListener('stalled', () => bufferDiag('buffer_stalled'));

    for (const evName of ['playing', 'pause', 'waiting', 'seeked']) {
      audio.addEventListener(evName, () => {
        if (cur === session && session.alive) {
          postEvent({ gen, type: evName, t: audio.currentTime || 0, code: 0, msg: '' });
        }
      });
    }
    for (const evName of ['canplay', 'canplaythrough', 'seeked']) {
      audio.addEventListener(evName, maybeResumePlayback);
    }
    audio.addEventListener('ended', () => sendEnded('media_ended'));
    audio.addEventListener('error', () => {
      const code = audio.error ? audio.error.code : 0;
      const msg = audio.error ? (audio.error.message || ('media_err_' + code)) : 'media_err';
      postEvent({ gen, type: 'error', t: audio.currentTime || 0, code, msg });
    });

    const pump = async () => {
      if (!session.alive || session.licenseRateLimited || !session.sb || session.fetching || session.seeking || session.endedStream) return;
      if (ms.readyState === 'closed') return;
      const myAbort = session.abort;
      const tNow = audio.currentTime || 0;
      const cov = findBufferedRangeCovering(audio.buffered, tNow);
      if (cov && (cov.end - tNow) >= 28 && session.nextIdx > 0) {
        snapOverPrimingGap(audio);
        maybeResumePlayback();
        return;
      }
      if (session.nextIdx >= meta.segments.length) {
        try {
          await waitUpdateEnd(session.sb);
          if (session.alive && session.abort === myAbort && !session.seeking) {
            if (ms.readyState === 'open' && !session.endedStream) {
              session.endedStream = true;
              ms.endOfStream();
            } else if (ms.readyState === 'ended') {
              session.endedStream = true;
            }
            snapOverPrimingGap(audio);
            maybeResumePlayback();
          }
        } catch (_) {}
        return;
      }
      session.fetching = true;
      const idx = session.nextIdx;
      try {
        let buf = null;
        let lastErr = null;
        for (let attempt = 0; attempt < 3; attempt++) {
          if (!session.alive || session.abort !== myAbort) return;
          try {
            const resp = await fetch('/m/' + gen + '/' + idx, { headers: HDRS, signal: myAbort.signal });
            if (!resp.ok) throw new Error('seg http=' + resp.status);
            buf = await resp.arrayBuffer();
            break;
          } catch (e) {
            if (e && e.name === 'AbortError') return;
            lastErr = e;
            if (attempt < 2) {
              await new Promise((res) => setTimeout(res, 300 * (attempt + 1)));
            }
          }
        }
        if (!buf) throw (lastErr || new Error('seg fetch failed'));
        if (!session.alive || session.abort !== myAbort || session.seeking) return;
        await waitUpdateEnd(session.sb);
        if (!session.alive || session.abort !== myAbort || session.seeking || ms.readyState === 'closed') return;
        const curT = audio.currentTime || 0;
        // Evict far back-buffer (>35s behind playhead) to keep RAM tiny.
        if (ms.readyState === 'open' && curT > 40 && audio.buffered.length > 0 && audio.buffered.start(0) < curT - 35) {
          try {
            session.sb.remove(0, curT - 32);
            await waitUpdateEnd(session.sb);
          } catch (_) {}
        }
        if (!session.alive || session.abort !== myAbort || session.seeking || ms.readyState === 'closed') return;
        try {
          session.sb.appendBuffer(buf);
          await waitUpdateEnd(session.sb);
        } catch (qErr) {
          if (qErr && qErr.name === 'QuotaExceededError' && ms.readyState === 'open' && curT > 8) {
            try {
              session.sb.remove(0, Math.max(0, curT - 5));
              await waitUpdateEnd(session.sb);
              if (!session.alive || session.abort !== myAbort || session.seeking || ms.readyState === 'closed') return;
              session.sb.appendBuffer(buf);
              await waitUpdateEnd(session.sb);
            } catch (retryErr) {
              throw retryErr;
            }
          } else {
            throw qErr;
          }
        }
        if (!session.alive || session.abort !== myAbort || session.seeking) return;
        session.nextIdx = idx + 1;
        if (idx < 4) bufferDiag('segment_appended idx=' + idx);
        snapOverPrimingGap(audio);
        maybeResumePlayback();
      } catch (err) {
        if (err && err.name !== 'AbortError' && session.alive && session.abort === myAbort) {
          postEvent({ gen, type: 'error', t: audio.currentTime || 0, code: 0, msg: 'seg_err(#' + idx + '): ' + err });
        }
      } finally {
        if (session.abort === myAbort) {
          session.fetching = false;
        }
      }
    };

    session.pump = pump;

    ms.addEventListener('sourceopen', async () => {
      if (!session.alive) return;
      try {
        const sb = ms.addSourceBuffer(meta.codec);
        sb.mode = 'segments';
        if (meta.duration > 0) {
          try { ms.duration = meta.duration; } catch (_) {}
        }
        if (meta.hasInit) {
          const ir = await fetch('/m/' + gen + '/init', { headers: HDRS, signal: session.abort.signal });
          if (!ir.ok) throw new Error('init http=' + ir.status);
          const ibuf = await ir.arrayBuffer();
          if (!session.alive || ms.readyState === 'closed') return;
          sb.appendBuffer(ibuf);
          await waitUpdateEnd(sb);
        }
        if (!session.alive || ms.readyState === 'closed') return;
        session.sb = sb;
        session.initReady = true;
        const hadPendingSeek = session.pendingSeek !== null;
        const effectiveStart = hadPendingSeek ? session.pendingSeek : (startSec || 0);
        session.pendingSeek = null;
        if (hadPendingSeek) {
          session.nextIdx = findSegmentIndex(meta.segments, effectiveStart);
          try { audio.currentTime = effectiveStart; } catch (_) {}
        } else if (effectiveStart > 0.25) {
          try { audio.currentTime = effectiveStart; } catch (_) {}
        }
        await pump();
        if (!session.alive) return;
        if (session.wantPlay) {
          audio.play().catch(() => {});
        }
        session.pumpTimer = setInterval(() => { pump(); }, 500);
        session.timeTimer = setInterval(() => {
          if (!session.alive) return;
          const pos = audio.currentTime || 0;
          if (!audio.paused && audio.readyState >= 3) {
            postEvent({ gen, type: 'time', t: pos, code: 0, msg: '' });
          }
          // Tail-stall watchdog in case Chromium skips native `ended`.
          const dur = Number.isFinite(audio.duration) && audio.duration > 0 ? audio.duration : (meta.duration || 0);
          const nearEnd = dur > 0 && pos >= dur - 0.35;
          const moved = Math.abs(pos - session.lastPos) > 0.01;
          session.lastPos = pos;
          if (session.wantPlay && !audio.paused && (session.endedStream || ms.readyState === 'ended') && nearEnd && !moved) {
            if (++session.stallTicks >= 8) sendEnded('tail_stall');
          } else {
            session.stallTicks = 0;
          }
        }, 500);
      } catch (err) {
        if (err && err.name !== 'AbortError' && session.alive) {
          postEvent({ gen, type: 'error', t: 0, code: 0, msg: 'sourceopen_err: ' + err });
        }
      }
    }, { once: true });

    audio.src = objUrl;
  }

  async function seekTrack(gen, sec) {
    const clampedSec = Math.max(0, Number(sec) || 0);
    if (!cur || cur.gen !== gen || !cur.alive) {
      if (gen && loadingGen === gen) {
        pendingSeekGen = gen;
        pendingSeekSec = clampedSec;
      }
      return;
    }
    const target = Math.max(0, Math.min(clampedSec, cur.meta.duration || clampedSec));
    if (!cur.initReady || !cur.sb) {
      cur.pendingSeek = target;
      return;
    }
    const session = cur;
    const mySeekSeq = ++session.seekSeq;
    session.seeking = true;
    session.endedSent = false;
    session.endedStream = false;
    session.stallTicks = 0;
    try { session.abort.abort(); } catch (_) {}
    session.abort = new AbortController();
    session.fetching = false;
    try {
      await waitUpdateEnd(session.sb);
      if (!session.alive || cur !== session || session.seekSeq !== mySeekSeq) return;
      if (session.ms.readyState === 'closed') return;
      if (cur.sb && cur.ms && cur.ms.readyState === 'open') {
        try { cur.sb.abort(); } catch (_) {}
        if (cur.sb.updating) await waitUpdateEnd(cur.sb);
      }
      if (!session.alive || cur !== session || session.seekSeq !== mySeekSeq) return;
      if (session.ms.readyState === 'closed') return;
      const cov = findBufferedRangeCovering(session.audio.buffered, target);
      if (cov) {
        session.nextIdx = findNextSegmentAfter(session.meta.segments, cov.end);
      } else {
        session.nextIdx = findSegmentIndex(session.meta.segments, target);
      }
      try { session.audio.currentTime = target; } catch (_) {}
    } finally {
      if (session.seekSeq === mySeekSeq) {
        session.seeking = false;
      }
    }
    if (!session.alive || cur !== session || session.seekSeq !== mySeekSeq) return;
    if (session.pump) session.pump();
    const dur = session.meta.duration || Infinity;
    if (session.wantPlay && session.audio.paused && (!session.audio.ended || target < dur - 0.1)) {
      session.audio.play().catch(() => {});
    }
  }

  function handleCommand(cmd) {
    if (!cmd || !cmd.op) return;
    if (cmd.op === 'load') {
      loadTrack(cmd.gen, cmd.pos || 0, cmd.play !== false).catch((e) => {
        postEvent({ gen: cmd.gen || 0, type: 'error', t: 0, code: 0, msg: String(e) });
      });
    } else if (cmd.op === 'play') {
      if (cur && (!cmd.gen || cur.gen === cmd.gen)) {
        if (cur.licenseRateLimited) return;
        cur.wantPlay = true;
        cur.audio.play().catch(() => {});
      } else if (!cur && loadingGen && (!cmd.gen || cmd.gen === loadingGen)) {
        pendingWantPlayGen = loadingGen;
        pendingWantPlay = true;
      }
    } else if (cmd.op === 'pause') {
      if (cur && (!cmd.gen || cur.gen === cmd.gen)) {
        cur.wantPlay = false;
        cur.audio.pause();
      } else if (!cur && loadingGen && (!cmd.gen || cmd.gen === loadingGen)) {
        pendingWantPlayGen = loadingGen;
        pendingWantPlay = false;
      }
    } else if (cmd.op === 'seek') {
      seekTrack(cmd.gen || (cur ? cur.gen : loadingGen), Number(cmd.pos || 0));
    } else if (cmd.op === 'volume') {
      desiredVol = Math.max(0, Math.min(1, Number(cmd.val)));
      if (cur && cur.audio) cur.audio.volume = desiredVol;
    } else if (cmd.op === 'unload') {
      ++loadSeq;
      loadingGen = 0;
      pendingSeekGen = 0;
      pendingSeekSec = null;
      pendingWantPlayGen = 0;
      pendingWantPlay = null;
      teardown(cur);
      cur = null;
    } else if (cmd.op === 'shutdown') {
      ++loadSeq;
      loadingGen = 0;
      pendingSeekGen = 0;
      pendingSeekSec = null;
      pendingWantPlayGen = 0;
      pendingWantPlay = null;
      teardown(cur);
      cur = null;
      try { window.close(); } catch (_) {}
    }
  }

  // Boot probe: verify Widevine EME access immediately.
  (async () => {
    try {
      if (!navigator.requestMediaKeySystemAccess) throw new Error('NO_EME');
      await navigator.requestMediaKeySystemAccess('com.widevine.alpha', [{
        initDataTypes: ['cenc'],
        audioCapabilities: [{ contentType: 'audio/mp4; codecs="mp4a.40.2"', robustness: '' }],
      }]);
      postEvent({ gen: 0, type: 'eme_ok', t: 0, code: 0, msg: '' });
    } catch (e) {
      postEvent({ gen: 0, type: 'eme_fail', t: 0, code: 0, msg: String(e) });
    }
    postEvent({ gen: 0, type: 'ready', t: 0, code: 0, msg: '' });
  })();

  // Command long-poll loop.
  (async () => {
    let consecutiveNetFails = 0;
    for (;;) {
      try {
        const r = await fetch('/commands', { headers: HDRS });
        consecutiveNetFails = 0;
        if (r.status === 410 || r.status === 403) {
          teardown(cur);
          cur = null;
          try { window.close(); } catch (_) {}
          return;
        }
        if (r.ok) {
          const list = await r.json();
          if (Array.isArray(list)) {
            for (const cmd of list) handleCommand(cmd);
          }
        }
      } catch (_) {
        consecutiveNetFails++;
        if (consecutiveNetFails >= 12) {
          teardown(cur);
          cur = null;
          try { window.close(); } catch (_) {}
          return;
        }
        await new Promise((res) => setTimeout(res, 250));
      }
    }
  })();
})();
</script>
"#;

// ============================================================================
// Windows Job Object & Stale Profile Process Reaper (Zero-Orphan Guarantee)
// ============================================================================

const CHROME_EXIT_CODE_PROFILE_IN_USE: i32 = 21;
const JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION: u32 = 1;
const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

#[repr(C)]
#[derive(Default)]
struct WinIoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct WinJobBasicLimitInfo {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct WinJobExtendedLimitInfo {
    basic_limit_information: WinJobBasicLimitInfo,
    io_info: WinIoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[repr(C)]
#[derive(Default)]
struct WinJobBasicAccountingInfo {
    total_user_time: i64,
    total_kernel_time: i64,
    this_period_total_user_time: i64,
    this_period_total_kernel_time: i64,
    total_page_fault_count: u32,
    total_processes: u32,
    active_processes: u32,
    total_terminated_processes: u32,
}

#[repr(C)]
struct WinJobProcessIdList {
    number_of_assigned_processes: u32,
    number_of_process_ids_in_list: u32,
    process_id_list: [usize; 64],
}

#[repr(C)]
struct WinProcessEntry32W {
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

#[repr(C)]
struct WinUnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(
        lp_job_attributes: *mut std::ffi::c_void,
        lp_name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn SetInformationJobObject(
        h_job: *mut std::ffi::c_void,
        job_object_information_class: u32,
        lp_job_object_information: *mut std::ffi::c_void,
        cb_job_object_information_length: u32,
    ) -> i32;
    fn QueryInformationJobObject(
        h_job: *mut std::ffi::c_void,
        job_object_information_class: u32,
        lp_job_object_information: *mut std::ffi::c_void,
        cb_job_object_information_length: u32,
        lp_return_length: *mut u32,
    ) -> i32;
    fn AssignProcessToJobObject(
        h_job: *mut std::ffi::c_void,
        h_process: *mut std::ffi::c_void,
    ) -> i32;
    fn TerminateJobObject(h_job: *mut std::ffi::c_void, u_exit_code: u32) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut std::ffi::c_void;
    fn Process32FirstW(h_snapshot: *mut std::ffi::c_void, lppe: *mut WinProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: *mut std::ffi::c_void, lppe: *mut WinProcessEntry32W) -> i32;
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process_handle: *mut std::ffi::c_void,
        process_information_class: u32,
        process_information: *mut std::ffi::c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

/// RAII Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Every child/grandchild spawned by Edge (including compat-layer relaunches, GPU, Network,
/// Renderer, and Widevine CdmServiceBroker) inherits this Job Object automatically, so
/// teardown or unexpected AM-Light exit leaves ZERO orphan processes locking the profile.
struct MicroHostJob {
    handle: usize,
}

impl MicroHostJob {
    fn create_kill_on_close() -> Option<Self> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut ext = WinJobExtendedLimitInfo::default();
            ext.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &mut ext as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<WinJobExtendedLimitInfo>() as u32,
            );
            if ok == 0 {
                let _ = CloseHandle(HANDLE(h));
                return None;
            }
            Some(Self { handle: h as usize })
        }
    }

    fn assign_raw_process_handle(&self, proc_handle: *mut std::ffi::c_void) -> bool {
        if self.handle == 0 || proc_handle.is_null() {
            return false;
        }
        unsafe { AssignProcessToJobObject(self.handle as *mut std::ffi::c_void, proc_handle) != 0 }
    }

    fn active_processes(&self) -> Option<u32> {
        if self.handle == 0 {
            return None;
        }
        unsafe {
            let mut info = WinJobBasicAccountingInfo::default();
            let mut ret = 0u32;
            let ok = QueryInformationJobObject(
                self.handle as *mut std::ffi::c_void,
                JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION,
                &mut info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<WinJobBasicAccountingInfo>() as u32,
                &mut ret,
            );
            if ok != 0 {
                Some(info.active_processes)
            } else {
                None
            }
        }
    }

    fn process_ids(&self) -> Vec<u32> {
        if self.handle == 0 {
            return Vec::new();
        }
        unsafe {
            let mut list = WinJobProcessIdList {
                number_of_assigned_processes: 0,
                number_of_process_ids_in_list: 0,
                process_id_list: [0; 64],
            };
            let mut ret = 0u32;
            let ok = QueryInformationJobObject(
                self.handle as *mut std::ffi::c_void,
                JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                &mut list as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<WinJobProcessIdList>() as u32,
                &mut ret,
            );
            if ok == 0 {
                return Vec::new();
            }
            let cnt = (list.number_of_process_ids_in_list as usize).min(list.process_id_list.len());
            list.process_id_list[..cnt]
                .iter()
                .filter_map(|&pid| u32::try_from(pid).ok().filter(|&p| p > 0))
                .collect()
        }
    }

    fn terminate(&self) {
        if self.handle != 0 {
            unsafe {
                let _ = TerminateJobObject(self.handle as *mut std::ffi::c_void, 1);
            }
        }
    }
}

impl Drop for MicroHostJob {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                let h = self.handle as *mut std::ffi::c_void;
                let _ = TerminateJobObject(h, 1);
                let _ = CloseHandle(HANDLE(h));
            }
            self.handle = 0;
        }
    }
}

/// Strictly checks whether a Chromium/Edge command line targets the exact given
/// `--user-data-dir=<profile_dir>` path with quote-aware prefix and suffix boundaries
/// (handling both value-quoted `--user-data-dir="C:\Users\John Doe\..."` and whole-arg
/// quoted `"--user-data-dir=C:\Users\John Doe\..."` from Rust `Command::arg`), while
/// rejecting sibling profiles, prefix collisions, and trailing non-whitespace suffixes.
pub fn matches_profile_cmdline(cmdline: &str, profile_dir: &Path) -> bool {
    let norm_profile = profile_dir
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let norm_profile = norm_profile.trim_end_matches('\\');
    if norm_profile.is_empty() {
        return false;
    }

    let norm_cmd = cmdline.replace('/', "\\").to_ascii_lowercase();
    const FLAG: &str = "--user-data-dir=";

    let mut search_from = 0usize;
    while let Some(rel_idx) = norm_cmd[search_from..].find(FLAG) {
        let flag_start = search_from + rel_idx;
        let prev_char = norm_cmd[..flag_start].chars().next_back();
        let prev_quote = prev_char == Some('"');
        let valid_prefix =
            flag_start == 0 || prev_char.is_some_and(|c| c.is_whitespace() || c == '"');
        let value_start = flag_start + FLAG.len();
        if valid_prefix {
            let after_eq = &norm_cmd[value_start..];
            let is_quoted = prev_quote || after_eq.starts_with('"');
            let after_quote = after_eq.strip_prefix('"').unwrap_or(after_eq);
            if let Some(rest) = after_quote.strip_prefix(norm_profile) {
                let rest = rest.trim_start_matches('\\');
                let bounded = if is_quoted {
                    rest.strip_prefix('"').is_some_and(|after_close| {
                        after_close.is_empty()
                            || after_close.chars().next().is_some_and(char::is_whitespace)
                    })
                } else {
                    rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
                };
                if bounded {
                    return true;
                }
            }
        }
        search_from = value_start;
    }
    false
}

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;

fn query_process_cmdline_by_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
    struct CloseOnDrop(HANDLE);
    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = CloseOnDrop(h);

    const INITIAL_BYTES: usize = 8192;
    const MAX_BYTES: usize = 65_536;
    let mut buf_bytes = INITIAL_BYTES;

    loop {
        let word_len = buf_bytes.div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; word_len];
        let actual_bytes = buf.len() * std::mem::size_of::<u64>();
        let mut ret_len = 0u32;

        let st = unsafe {
            NtQueryInformationProcess(
                h.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                actual_bytes as u32,
                &mut ret_len,
            )
        };

        if st == STATUS_INFO_LENGTH_MISMATCH
            || st == STATUS_BUFFER_TOO_SMALL
            || st == STATUS_BUFFER_OVERFLOW
        {
            let requested = ret_len as usize;
            if requested > MAX_BYTES || actual_bytes >= MAX_BYTES {
                return None;
            }
            let next_bytes = requested.max(actual_bytes.saturating_mul(2)).min(MAX_BYTES);
            if next_bytes <= actual_bytes {
                return None;
            }
            buf_bytes = next_bytes;
            continue;
        }

        if st < 0 || actual_bytes < std::mem::size_of::<WinUnicodeString>() {
            return None;
        }

        let us = unsafe { std::ptr::read(buf.as_ptr() as *const WinUnicodeString) };
        let byte_len = us.length as usize;
        if byte_len == 0 {
            return Some(String::new());
        }
        if us.buffer.is_null() || (byte_len & 1) != 0 {
            return None;
        }

        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start.checked_add(actual_bytes)?;
        let str_start = us.buffer as usize;
        if str_start < buf_start
            || str_start > buf_end
            || (str_start % std::mem::align_of::<u16>()) != 0
        {
            return None;
        }
        let str_end = str_start.checked_add(byte_len)?;
        if str_end > buf_end {
            return None;
        }

        let offset = str_start - buf_start;
        let u16_ptr = unsafe { (buf.as_ptr() as *const u8).add(offset) as *const u16 };
        let slice = unsafe { std::slice::from_raw_parts(u16_ptr, byte_len / 2) };
        return Some(String::from_utf16_lossy(slice));
    }
}

/// Terminates any orphaned `msedge.exe` / `chrome.exe` processes specifically locking our
/// dedicated `profile_dir` (e.g. left over from an earlier crash or pre-fix relaunch).
/// Never touches the user's normal browser or unrelated profiles.
fn reap_stale_profile_processes(profile_dir: &Path) -> usize {
    let my_pid = std::process::id();
    let mut matched_pids: Vec<u32> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || (snap as isize) == -1 {
            return 0;
        }
        let mut pe: WinProcessEntry32W = std::mem::zeroed();
        pe.dw_size = std::mem::size_of::<WinProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let nul_pos = pe
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.sz_exe_file.len());
                let exe = String::from_utf16_lossy(&pe.sz_exe_file[..nul_pos]).to_ascii_lowercase();
                if (exe == "msedge.exe" || exe == "chrome.exe") && pe.th32_process_id != my_pid {
                    if let Some(cmdline) = query_process_cmdline_by_pid(pe.th32_process_id) {
                        if matches_profile_cmdline(&cmdline, profile_dir) {
                            matched_pids.push(pe.th32_process_id);
                        }
                    }
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(HANDLE(snap));
    }

    let mut terminated = 0usize;
    for pid in matched_pids {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(h, 1).is_ok() {
                    terminated += 1;
                }
                let _ = CloseHandle(h);
            }
        }
    }
    terminated
}

fn collect_process_tree_pids(root_pid: u32) -> HashSet<u32> {
    let mut pids = HashSet::new();
    if root_pid == 0 {
        return pids;
    }
    pids.insert(root_pid);

    let invalid = -1isize as *mut std::ffi::c_void;
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == invalid {
        return pids;
    }

    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(128);
    let mut entry: WinProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<WinProcessEntry32W>() as u32;
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            if entry.th32_process_id != 0 {
                pairs.push((entry.th32_process_id, entry.th32_parent_process_id));
            }
            entry.dw_size = std::mem::size_of::<WinProcessEntry32W>() as u32;
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(HANDLE(snap));
    }

    loop {
        let mut added = false;
        for &(pid, ppid) in &pairs {
            if pid != 0 && pids.contains(&ppid) && pids.insert(pid) {
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    pids
}

fn terminate_process_tree(root_pid: u32) {
    let self_pid = std::process::id();
    for pid in collect_process_tree_pids(root_pid) {
        if pid == 0 || pid == self_pid {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
}

static MONO_EPOCH: Lazy<Instant> = Lazy::new(Instant::now);

#[inline]
fn monotonic_now_ms() -> u64 {
    MONO_EPOCH.elapsed().as_millis() as u64
}

// ============================================================================
// Runtime State & Micro-Host Local Server
// ============================================================================

struct ActiveGenMedia {
    gen: u64,
    track: AgentTrackInput,
    media: ResolvedSpotifyMedia,
    explicit_cred: Option<String>,
    downgrade_triggered: AtomicBool,
    license_rate_limited: AtomicBool,
}

struct ActivePollGuard {
    host: Arc<MicroHostState>,
}

impl ActivePollGuard {
    fn new(host: &Arc<MicroHostState>) -> Self {
        host.active_command_polls.fetch_add(1, Ordering::AcqRel);
        host.touch_activity();
        Self { host: host.clone() }
    }
}

impl Drop for ActivePollGuard {
    fn drop(&mut self) {
        self.host.active_command_polls.fetch_sub(1, Ordering::AcqRel);
        self.host.touch_activity();
    }
}

struct MicroHostState {
    server_port: u16,
    auth_key: String,
    profile_dir: Option<PathBuf>,
    child: Mutex<Option<Child>>,
    child_pid: Option<u32>,
    job: Mutex<Option<MicroHostJob>>,
    launch_mode: SpotifyLaunchMode,
    server_stop: Option<watch::Sender<bool>>,
    cmd_queue: Mutex<VecDeque<Value>>,
    cmd_notify: Arc<Notify>,
    ready_notify: Arc<Notify>,
    page_ready: AtomicBool,
    eme_status: AtomicU8, // 0=pending, 1=ok, 2=fail
    eme_error: Mutex<Option<String>>,
    active_command_polls: AtomicUsize,
    last_activity_ms: AtomicU64,
    gens: Mutex<HashMap<u64, Arc<ActiveGenMedia>>>,
}

/// Pure liveness evaluation helper (also unit-tested directly) combining page readiness,
/// Job Object active process count, live `/commands` long-poll presence, and recent HTTP activity.
/// Survives Edge compat-layer trampoline relaunches where the initial launcher PID exits with 0.
pub fn evaluate_micro_host_liveness(
    page_ready: bool,
    job_active_procs: Option<u32>,
    active_command_polls: usize,
    ms_since_last_activity: u64,
) -> bool {
    if !page_ready {
        return false;
    }
    if job_active_procs == Some(0) {
        return false;
    }
    if active_command_polls > 0 {
        return true;
    }
    ms_since_last_activity <= 8_000
}

impl MicroHostState {
    #[inline]
    fn touch_activity(&self) {
        self.last_activity_ms
            .store(monotonic_now_ms(), Ordering::Release);
    }

    fn job_active_processes(&self) -> Option<u32> {
        self.job
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(MicroHostJob::active_processes))
    }

    fn job_process_ids(&self) -> Vec<u32> {
        self.job
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(MicroHostJob::process_ids))
            .unwrap_or_default()
    }

    fn is_process_alive(&self) -> bool {
        let ready = self.page_ready.load(Ordering::Acquire);
        let job_active = self.job_active_processes();
        let active_polls = self.active_command_polls.load(Ordering::Acquire);
        let since_ms = monotonic_now_ms().saturating_sub(self.last_activity_ms.load(Ordering::Acquire));
        evaluate_micro_host_liveness(ready, job_active, active_polls, since_ms)
    }

    fn push_command(&self, cmd: Value) {
        if let Ok(mut q) = self.cmd_queue.lock() {
            match cmd.get("op").and_then(Value::as_str) {
                Some("volume") => {
                    // Coalesce consecutive volume commands to avoid flooding.
                    q.retain(|c| c.get("op").and_then(Value::as_str) != Some("volume"));
                }
                Some("load") => {
                    // Drop superseded queued load/transport commands for earlier generations.
                    q.retain(|c| {
                        !matches!(
                            c.get("op").and_then(Value::as_str),
                            Some("load" | "play" | "pause" | "seek")
                        )
                    });
                }
                _ => {}
            }
            q.push_back(cmd);
        }
        self.cmd_notify.notify_waiters();
    }

    fn commit_active_gen_load(
        &self,
        active_gen: u64,
        next_gen: u64,
        active_media: Arc<ActiveGenMedia>,
        pos_clamped: f64,
        want_play: bool,
    ) -> bool {
        if active_gen != next_gen {
            return false;
        }
        if let Ok(mut gm) = self.gens.lock() {
            if gm.keys().any(|&k| k > next_gen) {
                return false;
            }
            gm.clear();
            gm.insert(next_gen, active_media);
        } else {
            return false;
        }
        self.push_command(json!({
            "op": "load",
            "gen": next_gen,
            "pos": pos_clamped,
            "play": want_play
        }));
        true
    }

    fn drain_commands(&self) -> Vec<Value> {
        self.cmd_queue
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

struct LoginWindowState {
    child: Option<Child>,
    child_pid: Option<u32>,
    job: Option<MicroHostJob>,
    cdp_port: u16,
    last_ws_url: Option<String>,
    window_visible: bool,
}

impl LoginWindowState {
    fn is_alive(&mut self) -> bool {
        if let Some(ref job) = self.job {
            if let Some(active) = job.active_processes() {
                return active > 0;
            }
        }
        if let Some(ref mut ch) = self.child {
            if ch.try_wait().ok().flatten().is_some() {
                return false;
            }
        }
        true
    }

    fn visible_pids(&self) -> HashSet<u32> {
        if let Some(ref job) = self.job {
            let pids = job.process_ids();
            if !pids.is_empty() {
                return pids.into_iter().collect();
            }
        }
        self.child_pid
            .map(collect_process_tree_pids)
            .unwrap_or_default()
    }
}

struct SpotifyRuntime {
    micro_host: Option<Arc<MicroHostState>>,
    login_win: Option<LoginWindowState>,
    logged_in: bool,
    captured_bearer_token: Option<String>,
    active_gen: u64,
    load_seq: u64,
    active_reaper_gen: u64,
    queue: Vec<AgentTrackInput>,
    original_queue: Vec<AgentTrackInput>,
    queue_index: usize,
    shuffle: bool,
    explicit_cred: Option<String>,
    last_state: SmtcState,
    raw_pos_sec: f64,
    raw_pos_at: Option<Instant>,
    is_playing_live: bool,
    saved_resume_pos_sec: f64,
    idle_since: Option<Instant>,
    pause_latch: SpotifyPauseLatch,
    last_emitted_status_fp: Option<StatusFingerprint>,
    last_error: Option<String>,
    active_bitrate_kbps: u32,
}

impl SpotifyRuntime {
    #[inline]
    fn apply_pause_latch(&mut self) {
        self.pause_latch.apply(&mut self.last_state);
    }

    #[inline]
    fn sync_authoritative_pause_latch(&mut self) {
        self.pause_latch.sync_authoritative_pause(&mut self.last_state);
    }
}

impl Default for SpotifyRuntime {
    fn default() -> Self {
        Self {
            micro_host: None,
            login_win: None,
            logged_in: false,
            captured_bearer_token: None,
            active_gen: 0,
            load_seq: 0,
            active_reaper_gen: 0,
            queue: Vec::new(),
            original_queue: Vec::new(),
            queue_index: 0,
            shuffle: false,
            explicit_cred: None,
            last_state: SmtcState::default(),
            raw_pos_sec: 0.0,
            raw_pos_at: None,
            is_playing_live: false,
            saved_resume_pos_sec: 0.0,
            idle_since: None,
            pause_latch: SpotifyPauseLatch::default(),
            last_emitted_status_fp: None,
            last_error: None,
            active_bitrate_kbps: 0,
        }
    }
}

static RUNTIME: Lazy<TrackedMutex<SpotifyRuntime>> =
    Lazy::new(|| TrackedMutex::new("spotify_player::RUNTIME", SpotifyRuntime::default()));
static CACHED_PLAYBACK_STATE: Lazy<Mutex<SmtcState>> =
    Lazy::new(|| Mutex::new(SmtcState::default()));
static CACHED_STATUS: Lazy<Mutex<SpotifyWebStatus>> =
    Lazy::new(|| Mutex::new(SpotifyWebStatus::default()));
static CACHED_QUEUE: Lazy<Mutex<Vec<AgentTrackInput>>> = Lazy::new(|| Mutex::new(Vec::new()));
static RUNTIME_POISON_REPORTED: AtomicBool = AtomicBool::new(false);

fn update_cached_state(st: &SmtcState) {
    if let Ok(mut c) = CACHED_PLAYBACK_STATE.try_lock() {
        *c = st.clone();
    }
}

fn read_cached_state() -> SmtcState {
    CACHED_PLAYBACK_STATE
        .try_lock()
        .map(|c| c.clone())
        .unwrap_or_default()
}

fn update_cached_status(st: &SpotifyWebStatus) {
    if let Ok(mut c) = CACHED_STATUS.try_lock() {
        *c = st.clone();
    }
}

fn read_cached_status() -> SpotifyWebStatus {
    CACHED_STATUS
        .try_lock()
        .map(|c| c.clone())
        .unwrap_or_default()
}

fn update_cached_queue(q: &[AgentTrackInput]) {
    if let Ok(mut c) = CACHED_QUEUE.try_lock() {
        *c = q.to_vec();
    }
}

fn read_cached_queue() -> Vec<AgentTrackInput> {
    CACHED_QUEUE
        .try_lock()
        .map(|c| c.clone())
        .unwrap_or_default()
}

fn note_runtime_try_lock_fault(fault: LockFault) {
    if matches!(fault, LockFault::Poisoned { .. }) {
        RUNTIME_POISON_REPORTED.store(true, Ordering::Release);
    }
}

// ============================================================================
// Public Accessors & Settings Helpers
// ============================================================================

pub fn set_wake_hwnd(hwnd: usize) {
    WAKE_HWND.store(hwnd, Ordering::Release);
}

#[inline]
pub fn state_seq() -> u64 {
    SPOTIFY_SEQ.load(Ordering::Acquire)
}

#[inline]
pub fn is_active() -> bool {
    SPOTIFY_ACTIVE.load(Ordering::Acquire)
}

fn wake_ui() {
    SPOTIFY_SEQ.fetch_add(1, Ordering::AcqRel);
    let h = WAKE_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut std::ffi::c_void)),
                WM_APP_AUDIO_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn set_saved_volume(vol: f64) {
    let v = if vol.is_finite() {
        vol.clamp(0.0, 1.0) as f32
    } else {
        0.75f32
    };
    DESIRED_VOLUME_BITS.store(v.to_bits(), Ordering::Release);
}

pub fn get_saved_volume() -> f64 {
    f32::from_bits(DESIRED_VOLUME_BITS.load(Ordering::Acquire)) as f64
}

pub fn set_quality(q: SpotifyQuality) {
    let v = match q {
        SpotifyQuality::Standard128 => 0,
        SpotifyQuality::High256 => 1,
    };
    DESIRED_QUALITY.store(v, Ordering::Release);
}

pub fn get_quality() -> SpotifyQuality {
    match DESIRED_QUALITY.load(Ordering::Acquire) {
        0 => SpotifyQuality::Standard128,
        _ => SpotifyQuality::High256,
    }
}

pub fn set_repeat_one(enabled: bool) {
    set_repeat_mode(if enabled {
        RepeatMode::One
    } else {
        RepeatMode::Off
    });
}

pub fn set_repeat_mode(mode: RepeatMode) {
    REPEAT_MODE.store(mode.to_u8(), Ordering::Release);
}

pub fn get_repeat_mode() -> RepeatMode {
    RepeatMode::from_u8(REPEAT_MODE.load(Ordering::Acquire))
}

pub fn get_shuffle() -> bool {
    SHUFFLE_ENABLED.load(Ordering::Acquire)
}

/// Hot-switches shuffle mode on the live Spotify queue without interrupting active playback,
/// immediately refreshing the UI queue and next-track prefetch target.
pub fn set_shuffle(enabled: bool) {
    SHUFFLE_ENABLED.store(enabled, Ordering::Release);
    let post = {
        let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::set_shuffle")
        else {
            return;
        };
        let g = &mut *g;
        let was = g.shuffle;
        g.shuffle = enabled;
        if g.queue.len() <= 1 || (was == enabled && (!enabled || !g.original_queue.is_empty())) {
            None
        } else {
            let qi = g.queue_index;
            if enabled {
                let seed = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64)
                    ^ g.active_gen.wrapping_mul(0x9e37_79b9);
                g.queue_index = hot_enable_shuffle(
                    &mut g.queue,
                    &mut g.original_queue,
                    qi,
                    seed,
                );
            } else {
                g.queue_index = hot_disable_shuffle(
                    &mut g.queue,
                    &mut g.original_queue,
                    qi,
                    |a, b| {
                        (!a.id.is_empty() && a.id == b.id)
                            || (a.name == b.name && a.artist_name == b.artist_name)
                    },
                );
            }
            Some((
                g.queue.clone(),
                g.active_gen,
                g.explicit_cred.clone(),
                g.is_playing_live,
            ))
        }
    };
    if let Some((q, active_gen, cred, is_live)) = post {
        update_cached_queue(&q);
        wake_ui();
        if is_live && active_gen != 0 {
            schedule_next_track_prefetch(active_gen, cred);
        }
    }
}

pub fn get_queue_tracks() -> Vec<AgentTrackInput> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return read_cached_queue();
    }
    match RUNTIME.try_lock_tracked("spotify_player::get_queue_tracks") {
        Ok(Some(g)) => {
            let q = g.queue.clone();
            drop(g);
            update_cached_queue(&q);
            q
        }
        Ok(None) => read_cached_queue(),
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            read_cached_queue()
        }
    }
}

pub fn get_playback_state() -> SmtcState {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return read_cached_state();
    }
    match RUNTIME.try_lock_tracked("spotify_player::get_playback_state") {
        Ok(Some(mut g)) => {
            let mut st = g.last_state.clone();
            if g.is_playing_live {
                if let Some(at) = g.raw_pos_at {
                    let snap_now = Instant::now();
                    let mut pos =
                        g.raw_pos_sec + snap_now.saturating_duration_since(at).as_secs_f64();
                    if st.duration_sec > 0.0 {
                        pos = pos.clamp(0.0, st.duration_sec);
                    }
                    st.position_sec = pos;
                    st.sampled_at = Some(snap_now);
                } else {
                    st.sampled_at = None;
                }
            } else {
                st.sampled_at = None;
            }
            g.pause_latch.apply(&mut st);
            drop(g);
            update_cached_state(&st);
            st
        }
        Ok(None) => read_cached_state(),
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            read_cached_state()
        }
    }
}

pub fn take_captured_bearer_token() -> Option<String> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return None;
    }
    match RUNTIME.try_lock_tracked("spotify_player::take_captured_bearer_token") {
        Ok(Some(mut g)) => g.captured_bearer_token.take(),
        Ok(None) => None,
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            None
        }
    }
}

fn build_status_from_runtime(g: &SpotifyRuntime) -> SpotifyWebStatus {
    let micro_running = g.micro_host.is_some();
    let login_open = g.login_win.is_some();
    let running = micro_running || login_open;
    let logged_in = g.logged_in || auth::has_user_session();
    let token_captured = logged_in || g.captured_bearer_token.is_some();
    let window_visible = g.login_win.as_ref().is_some_and(|w| w.window_visible);

    let device_name = g.micro_host.as_ref().map(|host| {
        let kbps = if g.active_bitrate_kbps > 0 {
            format!("{}k AAC", g.active_bitrate_kbps)
        } else {
            get_quality().short_label().to_string()
        };
        let mode_tag = match host.launch_mode {
            SpotifyLaunchMode::ZeroRenderMicroAudio => "零渲染",
            SpotifyLaunchMode::FallbackHiddenWindow => "后台窗口",
            SpotifyLaunchMode::InteractiveLogin => "交互窗口",
        };
        format!("Widevine 本地音频引擎 ({mode_tag}) · {kbps}")
    });

    let status_text = if let Some(ref e) = g.last_error {
        format!("播放异常：{e}")
    } else if login_open {
        "请在弹出的登录窗口中完成 Spotify 登录（完成后将自动安全保存并关闭窗口）".to_string()
    } else if micro_running && logged_in {
        format!(
            "Spotify 本地音频引擎运行中 · {}",
            device_name.as_deref().unwrap_or("Widevine AAC")
        )
    } else if logged_in {
        "已登录 Spotify（自动静默续签，播放时按需启动轻量音频引擎）".to_string()
    } else {
        "游客浏览模式已就绪（点击「登录 Spotify」或粘贴 sp_dc Cookie 解锁完整播放与资料库）"
            .to_string()
    };

    SpotifyWebStatus {
        running,
        logged_in,
        window_visible,
        token_captured,
        device_id: micro_running.then(|| "amlight-widevine-micro".to_string()),
        device_name,
        status_text,
        last_error: g.last_error.clone(),
    }
}

fn status_fingerprint(st: &SpotifyWebStatus) -> StatusFingerprint {
    (
        st.running,
        st.logged_in,
        st.window_visible,
        st.token_captured,
        st.device_id.clone(),
        st.device_name.clone(),
        st.status_text.clone(),
        st.last_error.clone(),
    )
}

pub fn get_status() -> SpotifyWebStatus {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return read_cached_status();
    }
    match RUNTIME.try_lock_tracked("spotify_player::get_status") {
        Ok(Some(g)) => {
            let st = build_status_from_runtime(&g);
            drop(g);
            update_cached_status(&st);
            st
        }
        Ok(None) => read_cached_status(),
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            read_cached_status()
        }
    }
}

pub fn take_status_if_changed() -> Option<SpotifyWebStatus> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return None;
    }
    match RUNTIME.try_lock_tracked("spotify_player::take_status_if_changed") {
        Ok(Some(mut g)) => {
            let st = build_status_from_runtime(&g);
            let fp = status_fingerprint(&st);
            let changed = if g.last_emitted_status_fp.as_ref() == Some(&fp) {
                None
            } else {
                g.last_emitted_status_fp = Some(fp);
                Some(st.clone())
            };
            drop(g);
            update_cached_status(&st);
            changed
        }
        Ok(None) => None,
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            None
        }
    }
}

// ============================================================================
// Browser Discovery, Launch Arguments & Window Visibility Helpers
// ============================================================================

fn find_chromium_browser() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
        PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
        candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn spotify_login_profile_dir_readonly() -> PathBuf {
    auth::spotify_data_dir().join("spotify_edge_profile")
}

fn spotify_login_profile_dir() -> PathBuf {
    let dir = spotify_login_profile_dir_readonly();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn spotify_audio_profile_dir() -> PathBuf {
    let dir = auth::spotify_data_dir().join("spotify_audio_profile");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn allocate_local_port() -> Result<u16, String> {
    let listener = StdTcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法分配 Spotify 本地端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取本地端口失败: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Builds Chromium/Edge launch arguments for a given `SpotifyLaunchMode`.
/// Preserves Widevine CDM (never passes `--disable-component-update`).
pub fn build_edge_launch_args_for_mode(
    profile: &Path,
    cdp_port: Option<u16>,
    start_url: &str,
    mode: SpotifyLaunchMode,
) -> Vec<String> {
    let mut args = match mode {
        SpotifyLaunchMode::ZeroRenderMicroAudio => vec![
            "--headless=new".to_string(),
            format!("--user-data-dir={}", profile.display()),
            format!("--disk-cache-size={SPOTIFY_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={SPOTIFY_MEDIA_CACHE_BYTES}"),
            "--autoplay-policy=no-user-gesture-required".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--disable-extensions".to_string(),
            "--disable-sync".to_string(),
            "--disable-default-apps".to_string(),
            "--disable-translate".to_string(),
            "--disable-component-extensions-with-background-pages".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            "--disable-gpu".to_string(),
            "--renderer-process-limit=1".to_string(),
            "--disable-features=HardwareMediaKeyHandling,MediaSessionService,msEdgeSidebarV2,EdgeDiscover,Translate,OptimizationHints,MediaRouter".to_string(),
            "--window-size=320,240".to_string(),
            start_url.to_string(),
        ],
        SpotifyLaunchMode::FallbackHiddenWindow => vec![
            format!("--user-data-dir={}", profile.display()),
            format!("--app={start_url}"),
            format!("--disk-cache-size={SPOTIFY_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={SPOTIFY_MEDIA_CACHE_BYTES}"),
            "--autoplay-policy=no-user-gesture-required".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--disable-extensions".to_string(),
            "--disable-sync".to_string(),
            "--disable-default-apps".to_string(),
            "--disable-translate".to_string(),
            "--disable-component-extensions-with-background-pages".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            "--renderer-process-limit=1".to_string(),
            "--disable-features=HardwareMediaKeyHandling,MediaSessionService,msEdgeSidebarV2,EdgeDiscover,Translate,OptimizationHints,MediaRouter".to_string(),
            "--window-position=-2400,-2400".to_string(),
            "--window-size=320,240".to_string(),
        ],
        SpotifyLaunchMode::InteractiveLogin => vec![
            format!("--user-data-dir={}", profile.display()),
            format!("--app={start_url}"),
            format!("--disk-cache-size={SPOTIFY_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={SPOTIFY_MEDIA_CACHE_BYTES}"),
            "--autoplay-policy=no-user-gesture-required".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--window-size=980,720".to_string(),
        ],
    };
    if let Some(p) = cdp_port {
        args.insert(1, format!("--remote-debugging-port={p}"));
    }
    args
}

/// Backwards-compatible helper preserved for external callers/tests.
pub fn build_edge_launch_args(
    profile: &Path,
    port: u16,
    start_url: &str,
    show_window: bool,
) -> Vec<String> {
    let mode = if show_window {
        SpotifyLaunchMode::InteractiveLogin
    } else {
        SpotifyLaunchMode::FallbackHiddenWindow
    };
    build_edge_launch_args_for_mode(profile, Some(port), start_url, mode)
}

/// Shows or hides Chromium/Edge windows belonging to `pids` by matching class `Chrome_WidgetWin_1`.
/// Uses strictly non-blocking cross-process Win32 calls (`SendMessageTimeoutW` with
/// `SMTO_ABORTIFHUNG`, `ShowWindowAsync`, `SWP_ASYNCWINDOWPOS`) so a hung Edge window can
/// never freeze AM-Light.
fn hide_or_show_pids_windows(pids: &HashSet<u32>, visible: bool) -> bool {
    if pids.is_empty() {
        return false;
    }
    struct EnumCtx<'a> {
        pids: &'a HashSet<u32>,
        visible: bool,
        matched: bool,
    }
    let mut ctx = EnumCtx {
        pids,
        visible,
        matched: false,
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx<'_>);
        let mut wpid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut wpid));
        if !ctx.pids.contains(&wpid) {
            return windows::core::BOOL(1);
        }

        let mut cls_buf = [0u16; 96];
        let cls_len = GetClassNameW(hwnd, &mut cls_buf);
        if cls_len <= 0 {
            return windows::core::BOOL(1);
        }
        let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
        if cls_name.starts_with("UAC_InputIndicator") || cls_name != "Chrome_WidgetWin_1" {
            return windows::core::BOOL(1);
        }

        // Skip owned helper windows and zero-title / hung windows without blocking cross-process.
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.0.is_null() {
                return windows::core::BOOL(1);
            }
        }
        let mut title_len: usize = 0;
        let smt_ok = SendMessageTimeoutW(
            hwnd,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            150,
            Some(&mut title_len),
        );
        if smt_ok.0 == 0 || title_len == 0 {
            return windows::core::BOOL(1);
        }

        ctx.matched = true;
        if ctx.visible {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_ex = (ex & !(WS_EX_TOOLWINDOW.0 as isize)) | (WS_EX_APPWINDOW.0 as isize);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok()
                && (rc.left < -500 || rc.top < -500 || rc.right < 80 || rc.bottom < 80)
            {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    140,
                    80,
                    980,
                    720,
                    SWP_NOZORDER | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
                );
            }
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        } else {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_ex = (ex | (WS_EX_TOOLWINDOW.0 as isize)) & !(WS_EX_APPWINDOW.0 as isize);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
            }
        }
        windows::core::BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx<'_> as isize));
    }
    ctx.matched
}

fn hide_or_show_pid_windows(root_pid: u32, visible: bool) -> bool {
    let pids = collect_process_tree_pids(root_pid);
    hide_or_show_pids_windows(&pids, visible)
}

// ============================================================================
// Localhost HTTP/1.1 Server for Zero-SPA Micro-Player
// ============================================================================

const MAX_LOCAL_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;
const LOCAL_HTTP_BODY_TIMEOUT_SECS: u64 = 15;

fn generate_auth_key_64() -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut bytes = [0u8; 32];
    unsafe {
        BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
            .ok()
            .map_err(|e| format!("生成本地音频通信密钥失败 (BCryptGenRandom): {e}"))?;
    }
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

async fn write_http_response_with_conn(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
    close_conn: bool,
) -> Result<(), std::io::Error> {
    let conn = if close_conn { "close" } else { "keep-alive" };
    let header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: {conn}\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn write_http_response(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    write_http_response_with_conn(stream, status_line, content_type, body, false).await
}

async fn write_http_error_close(
    stream: &mut TcpStream,
    status_line: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    write_http_response_with_conn(stream, status_line, "text/plain", body, true).await
}

async fn handle_micro_http_connection(
    mut stream: TcpStream,
    host: Arc<MicroHostState>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let expected_host = format!("127.0.0.1:{}", host.server_port);

    loop {
        let mut head_buf = Vec::with_capacity(1024);
        let mut byte = [0u8; 1];
        let read_ok = tokio::select! {
            _ = stop_rx.changed() => false,
            res = async {
                loop {
                    match stream.read(&mut byte).await {
                        Ok(0) => return false,
                        Ok(_) => {
                            head_buf.push(byte[0]);
                            if head_buf.ends_with(b"\r\n\r\n") {
                                return true;
                            }
                            if head_buf.len() > 16384 {
                                return false;
                            }
                        }
                        Err(_) => return false,
                    }
                }
            } => res,
        };
        if !read_ok {
            break;
        }

        let head_str = String::from_utf8_lossy(&head_buf);
        let mut lines = head_str.lines();
        let Some(req_line) = lines.next() else {
            break;
        };
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let target = parts.next().unwrap_or("/").to_string();

        let mut req_host = String::new();
        let mut req_key = String::new();
        let mut content_len: Option<usize> = None;
        let mut bad_content_len = false;
        let mut payload_too_large = false;
        let mut wants_close = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vv = v.trim();
                match kl.as_str() {
                    "host" => req_host = vv.to_string(),
                    "x-amlight-key" => req_key = vv.to_string(),
                    "content-length" => match vv.parse::<usize>() {
                        Ok(n) if n > MAX_LOCAL_HTTP_BODY_BYTES => {
                            payload_too_large = true;
                        }
                        Ok(n) => {
                            if content_len.is_some_and(|prev| prev != n) {
                                bad_content_len = true;
                            } else {
                                content_len = Some(n);
                            }
                        }
                        Err(_) => {
                            bad_content_len = true;
                        }
                    },
                    "connection" if vv.eq_ignore_ascii_case("close") => wants_close = true,
                    _ => {}
                }
            }
        }

        if bad_content_len {
            let _ = write_http_error_close(&mut stream, "400 Bad Request", b"bad content-length")
                .await;
            break;
        }

        // Strict Host header validation prevents DNS rebinding attacks.
        if req_host != expected_host {
            let _ = write_http_error_close(&mut stream, "403 Forbidden", b"forbidden").await;
            break;
        }

        if payload_too_large {
            let _ = write_http_error_close(
                &mut stream,
                "413 Payload Too Large",
                b"payload too large",
            )
            .await;
            break;
        }

        let content_len = content_len.unwrap_or(0);
        let mut req_body = vec![0u8; content_len];
        if content_len > 0 {
            let body_ok = tokio::select! {
                _ = stop_rx.changed() => false,
                res = tokio::time::timeout(
                    Duration::from_secs(LOCAL_HTTP_BODY_TIMEOUT_SECS),
                    stream.read_exact(&mut req_body),
                ) => matches!(res, Ok(Ok(_))),
            };
            if !body_ok {
                break;
            }
        }

        let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));

        // Root HTML page is served without header key (hash fragment carries key to JS).
        if method == "GET" && path == "/" {
            host.touch_activity();
            if write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                MICRO_PLAYER_HTML.as_bytes(),
            )
            .await
            .is_err()
            {
                break;
            }
            if wants_close {
                break;
            }
            continue;
        }

        // Ignore browser favicon probes cleanly without closing the keep-alive socket.
        if method == "GET" && path == "/favicon.ico" {
            if write_http_response(&mut stream, "204 No Content", "text/plain", b"")
                .await
                .is_err()
                || wants_close
            {
                break;
            }
            continue;
        }

        // All API endpoints require the per-run secret key.
        if req_key != host.auth_key {
            let _ = write_http_error_close(&mut stream, "403 Forbidden", b"forbidden").await;
            break;
        }
        host.touch_activity();

        let write_res = match (method.as_str(), path) {
            ("GET", "/commands") => {
                let _poll_guard = ActivePollGuard::new(&host);
                // Register Notify waiter BEFORE draining so a concurrent `push_command()`
                // can never race past `notify_waiters()` and stall the poll for 20s.
                let notified = host.cmd_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let mut cmds = host.drain_commands();
                if cmds.is_empty() {
                    tokio::select! {
                        _ = &mut notified => { cmds = host.drain_commands(); }
                        _ = tokio::time::sleep(Duration::from_secs(20)) => {}
                        _ = stop_rx.changed() => {
                            let _ = write_http_response(&mut stream, "410 Gone", "application/json", b"[]").await;
                            break;
                        }
                    }
                }
                let body = serde_json::to_vec(&cmds).unwrap_or_else(|_| b"[]".to_vec());
                write_http_response(&mut stream, "200 OK", "application/json", &body).await
            }
            ("POST", "/event") => {
                if let Ok(ev) = serde_json::from_slice::<Value>(&req_body) {
                    handle_micro_player_event(&host, &ev);
                }
                write_http_response(&mut stream, "204 No Content", "text/plain", b"").await
            }
            ("GET", "/cert") => {
                let cert_res = fetch_widevine_certificate().await;
                match cert_res {
                    Ok(bytes) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/octet-stream",
                            &bytes,
                        )
                        .await
                    }
                    Err(e) => {
                        write_http_response(
                            &mut stream,
                            "502 Bad Gateway",
                            "text/plain",
                            e.as_bytes(),
                        )
                        .await
                    }
                }
            }
            ("POST", "/license") => {
                let gen_id = parse_query_u64(query, "gen").unwrap_or(0);
                // Serialize upstream requests. Recheck generation after waiting:
                // a queued request may have been superseded by a track change.
                let mut gate = LICENSE_GATE.lock().await;
                let active = host
                    .gens
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&gen_id).cloned());
                match active {
                    None => {
                        drop(gate);
                        write_http_response(&mut stream, "410 Gone", "text/plain", b"stale gen")
                            .await
                    }
                    Some(_) if *stop_rx.borrow() => {
                        drop(gate);
                        write_http_response(&mut stream, "410 Gone", "text/plain", b"stale host")
                            .await
                    }
                    Some(gmedia) => {
                        if let Some(wait) = gate.remaining(Instant::now()) {
                            gmedia.license_rate_limited.store(true, Ordering::Release);
                            drop(gate);
                            crate::logger::info("spotify", &format!("Widevine local cooldown: gen={} remaining={wait}s", gmedia.gen));
                            handle_license_rejection(&gmedia, 429, Some(&wait.to_string()));
                            write_http_response(&mut stream, "429 Too Many Requests", "text/plain", b"authorization cooldown").await
                        } else if gmedia.license_rate_limited.load(Ordering::Acquire) {
                            drop(gate);
                            write_http_response(&mut stream, "410 Gone", "text/plain", b"rejected generation").await
                        } else {
                            let outcome = spotify_api::spclient_post_bytes(
                                "/widevine-license/v1/audio/license",
                                &req_body,
                                "application/octet-stream",
                                gmedia.explicit_cred.as_deref(),
                            )
                            .await;
                            match &outcome {
                                Ok((429, _, retry_after)) => {
                                    gate.record_429(Instant::now(), SystemTime::now(), retry_after.as_deref());
                                    let wait = gate.remaining(Instant::now()).unwrap_or(1);
                                    crate::logger::warn("spotify", &format!("Widevine cooldown opened: {wait}s"));
                                }
                                Ok((200, _, _)) => gate.record_success(),
                                _ => {}
                            }
                            let remaining = gate.remaining(Instant::now());
                            if remaining.is_some() {
                                gmedia.license_rate_limited.store(true, Ordering::Release);
                            }
                            drop(gate);
                            match outcome {
                                Ok((200, bytes, _)) => {
                                    crate::logger::info(
                                        "spotify",
                                        &format!(
                                            "Widevine license granted: gen={} track={} bitrate={}k resp={}B",
                                            gmedia.gen,
                                            gmedia.media.track_id,
                                            gmedia.media.bitrate_bps / 1000,
                                            bytes.len()
                                        ),
                                    );
                                    write_http_response(
                                        &mut stream,
                                        "200 OK",
                                        "application/octet-stream",
                                        &bytes,
                                    )
                                    .await
                                }
                                Ok((status, bytes, retry_after)) => {
                                    let remaining = remaining.map(|seconds| seconds.to_string());
                                    handle_license_rejection(&gmedia, status, remaining.as_deref().or(retry_after.as_deref()));
                                    let status_line = match status {
                                        401 => "401 Unauthorized",
                                        403 => "403 Forbidden",
                                        429 => "429 Too Many Requests",
                                        _ => "502 Bad Gateway",
                                    };
                                    write_http_response(
                                        &mut stream,
                                        status_line,
                                        "application/octet-stream",
                                        &bytes,
                                    )
                                    .await
                                }
                                Err(e) => {
                                    crate::logger::error(
                                        "spotify",
                                        &format!(
                                            "Widevine license network error: gen={} track={} err={e}",
                                            gmedia.gen, gmedia.media.track_id
                                        ),
                                    );
                                    write_http_response(
                                        &mut stream,
                                        "502 Bad Gateway",
                                        "text/plain",
                                        e.as_bytes(),
                                    )
                                    .await
                                }
                            }
                        }
                    }
                }
            }
            ("GET", p) if p.starts_with("/m/") => {
                let rest = &p[3..];
                if let Some((gen_s, part)) = rest.split_once('/') {
                    let gen_id: u64 = gen_s.parse().unwrap_or(0);
                    let active = host
                        .gens
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&gen_id).cloned());
                    match active {
                        None => {
                            write_http_response(&mut stream, "404 Not Found", "text/plain", b"")
                                .await
                        }
                        Some(gmedia) => match part {
                            "meta.json" => {
                                let segs: Vec<Value> = gmedia
                                    .media
                                    .hls
                                    .segments
                                    .iter()
                                    .map(|s| {
                                        json!({
                                            "i": s.index,
                                            "start": s.start_sec,
                                            "dur": s.duration_sec
                                        })
                                    })
                                    .collect();
                                let meta = json!({
                                    "duration": gmedia.media.duration_sec,
                                    "codec": gmedia.media.hls.codec,
                                    "psshBase64": gmedia.media.hls.pssh_base64,
                                    "hasInit": gmedia.media.hls.init_url.is_some(),
                                    "segments": segs
                                });
                                let body = serde_json::to_vec(&meta).unwrap_or_default();
                                write_http_response(&mut stream, "200 OK", "application/json", &body)
                                    .await
                            }
                            "init" => {
                                if let Some(ref init_u) = gmedia.media.hls.init_url {
                                    match fetch_segment_bytes(
                                        &gmedia.media.file_id,
                                        init_u,
                                        gmedia.media.hls.init_byte_range,
                                        gmedia.explicit_cred.as_deref(),
                                    )
                                    .await
                                    {
                                        Ok(bytes) => {
                                            write_http_response(
                                                &mut stream,
                                                "200 OK",
                                                "application/octet-stream",
                                                &bytes,
                                            )
                                            .await
                                        }
                                        Err(e) => {
                                            write_http_response(
                                                &mut stream,
                                                "502 Bad Gateway",
                                                "text/plain",
                                                e.as_bytes(),
                                            )
                                            .await
                                        }
                                    }
                                } else {
                                    write_http_response(
                                        &mut stream,
                                        "404 Not Found",
                                        "text/plain",
                                        b"",
                                    )
                                    .await
                                }
                            }
                            idx_str => {
                                if let Ok(idx) = idx_str.parse::<usize>() {
                                    if let Some(seg) = gmedia.media.hls.segments.get(idx) {
                                        match fetch_segment_bytes(
                                            &gmedia.media.file_id,
                                            &seg.url,
                                            seg.byte_range,
                                            gmedia.explicit_cred.as_deref(),
                                        )
                                        .await
                                        {
                                            Ok(bytes) => {
                                                write_http_response(
                                                    &mut stream,
                                                    "200 OK",
                                                    "application/octet-stream",
                                                    &bytes,
                                                )
                                                .await
                                            }
                                            Err(e) => {
                                                write_http_response(
                                                    &mut stream,
                                                    "502 Bad Gateway",
                                                    "text/plain",
                                                    e.as_bytes(),
                                                )
                                                .await
                                            }
                                        }
                                    } else {
                                        write_http_response(
                                            &mut stream,
                                            "404 Not Found",
                                            "text/plain",
                                            b"",
                                        )
                                        .await
                                    }
                                } else {
                                    write_http_response(
                                        &mut stream,
                                        "404 Not Found",
                                        "text/plain",
                                        b"",
                                    )
                                    .await
                                }
                            }
                        },
                    }
                } else {
                    write_http_response(&mut stream, "404 Not Found", "text/plain", b"").await
                }
            }
            _ => write_http_response(&mut stream, "404 Not Found", "text/plain", b"").await,
        };

        if write_res.is_err() || wants_close {
            break;
        }
    }
}

fn parse_query_u64(query: &str, key: &str) -> Option<u64> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return v.parse::<u64>().ok();
            }
        }
    }
    None
}

async fn fetch_widevine_certificate() -> Result<Vec<u8>, String> {
    if let Ok(g) = WIDEVINE_CERT_CACHE.lock() {
        if let Some(ref c) = *g {
            return Ok(c.clone());
        }
    }
    let (status, bytes, _) = spotify_api::spclient_get_raw(
        "/widevine-license/v1/application-certificate",
        "application/octet-stream",
        false,
        None,
    )
    .await?;
    if status != 200 || bytes.is_empty() {
        return Err(format!("获取 Widevine 证书失败 (HTTP {status})"));
    }
    if let Ok(mut g) = WIDEVINE_CERT_CACHE.lock() {
        *g = Some(bytes.clone());
    }
    Ok(bytes)
}

fn should_trigger_free_downgrade(
    status: u16,
    has_lower_fallback: bool,
    downgrade_triggered: &AtomicBool,
) -> bool {
    status == 403 && has_lower_fallback && !downgrade_triggered.swap(true, Ordering::AcqRel)
}

fn handle_license_rejection(gmedia: &Arc<ActiveGenMedia>, status: u16, retry_after: Option<&str>) {
    if status == 429 {
        gmedia.license_rate_limited.store(true, Ordering::Release);
    }
    if should_trigger_free_downgrade(
        status,
        gmedia.media.has_lower_fallback,
        &gmedia.downgrade_triggered,
    ) {
        // Free account cannot license 256k: latch downgrade to 128k and reload seamlessly on the live host!
        crate::logger::info(
            "spotify",
            &format!(
                "Widevine license 403 on {}k stream (gen={} track={}); latching 128k fallback and reloading",
                gmedia.media.bitrate_bps / 1000,
                gmedia.gen,
                gmedia.media.track_id
            ),
        );
        let uri = format!("spotify:track:{}", gmedia.media.track_id);
        FREE_DOWNGRADE_LATCHED.store(true, Ordering::Release);
        if let Ok(mut s) = DENIED_HIGH_QUALITY_URIS.lock() {
            s.insert(uri);
        }
        let gen_expected = gmedia.gen;
        let track = gmedia.track.clone();
        let cred = gmedia.explicit_cred.clone();
        tokio::spawn(async move {
            let still_current = RUNTIME
                .lock_timeout(
                    RUNTIME_LOCK_TIMEOUT,
                    "spotify_player::widevine_downgrade.check",
                )
                .map(|g| g.active_gen == gen_expected)
                .unwrap_or(false);
            if still_current {
                if let Err(err) =
                    load_and_play_single_track(track, 0.0, true, cred.as_deref()).await
                {
                    crate::logger::error(
                        "spotify",
                        &format!("128k downgrade reload failed (prev_gen={gen_expected}): {err}"),
                    );
                    let snaps = RUNTIME
                        .lock_timeout(
                            RUNTIME_LOCK_TIMEOUT,
                            "spotify_player::widevine_downgrade.err",
                        )
                        .ok()
                        .and_then(|mut g| {
                            if g.active_gen == gen_expected {
                                g.last_error = Some(err);
                                g.is_playing_live = false;
                                g.raw_pos_at = None;
                                g.idle_since = Some(Instant::now());
                                g.last_state.status = "Paused".to_string();
                                Some((g.last_state.clone(), build_status_from_runtime(&g)))
                            } else {
                                None
                            }
                        });
                    if let Some((state_snap, st_snap)) = snaps {
                        update_cached_state(&state_snap);
                        update_cached_status(&st_snap);
                    }
                    wake_ui();
                }
            }
        });
        return;
    }

    crate::logger::warn(
        "spotify",
        &format!(
            "Widevine license rejected: status={status} gen={} track={} bitrate={}k retry_after={:?}",
            gmedia.gen,
            gmedia.media.track_id,
            gmedia.media.bitrate_bps / 1000,
            retry_after
        ),
    );
    let err_msg = match status {
        401 => "Spotify Widevine 授权认证失败 (401)，请重新登录".to_string(),
        403 => "当前 Spotify 账号或地区无权播放此曲目 (403)".to_string(),
        429 => match retry_after {
            Some(ra) => format!("Spotify 播放授权请求过于频繁 (429)，请等待 {ra} 秒后重试"),
            None => "Spotify 播放授权请求过于频繁 (429)，请稍后再试".to_string(),
        },
        _ => format!("Spotify Widevine 授权失败 (HTTP {status})"),
    };
    let snaps = RUNTIME
        .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::widevine_license_err")
        .ok()
        .and_then(|mut g| {
            if g.active_gen == gmedia.gen {
                g.last_error = Some(err_msg);
                g.is_playing_live = false;
                g.raw_pos_at = None;
                g.idle_since = Some(Instant::now());
                g.last_state.status = "Paused".to_string();
                g.last_state.sampled_at = None;
                Some((g.last_state.clone(), build_status_from_runtime(&g)))
            } else {
                None
            }
        });
    if let Some((state_snap, st_snap)) = snaps {
        update_cached_state(&state_snap);
        update_cached_status(&st_snap);
    }
    wake_ui();
}

/// Minimum reported `<audio>.currentTime` (20ms) required before a fresh Spotify
/// `"playing"` or `"time"` event arms live wall-clock extrapolation. Chromium MSE
/// often fires `"playing"` at `t == 0.0` while Widevine CDM is still decrypting the
/// first AAC frame; holding `is_playing_live = false`, `sampled_at = None`, and
/// `position_is_calibrated = false` until `t > 0.02` eliminates `0:00 -> 0:01 -> 0:00`
/// startup snap-back.
const SPOTIFY_ONSET_MIN_POS_SEC: f64 = 0.02;

fn handle_micro_player_event(host: &Arc<MicroHostState>, ev: &Value) {
    let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    let gen = ev.get("gen").and_then(Value::as_u64).unwrap_or(0);
    let pos_sec = ev.get("t").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
    let code = ev.get("code").and_then(Value::as_u64).unwrap_or(0);
    let msg = ev.get("msg").and_then(Value::as_str).unwrap_or_default();

    match ev_type {
        "ready" => {
            host.page_ready.store(true, Ordering::Release);
            host.ready_notify.notify_waiters();
            return;
        }
        "eme_ok" => {
            crate::logger::info("spotify", "Micro-host Widevine EME probe succeeded");
            host.eme_status.store(1, Ordering::Release);
            host.ready_notify.notify_waiters();
            return;
        }
        "eme_fail" => {
            crate::logger::warn(
                "spotify",
                &format!("Micro-host Widevine EME probe failed: {msg}"),
            );
            if let Ok(mut e) = host.eme_error.lock() {
                if !msg.is_empty() {
                    *e = Some(msg.to_string());
                }
            }
            host.eme_status.store(2, Ordering::Release);
            host.ready_notify.notify_waiters();
            return;
        }
        "diag" => {
            if !msg.is_empty() {
                crate::logger::info(
                    "spotify",
                    &format!("Micro-host diag: gen={gen} t={pos_sec:.2}s msg={msg}"),
                );
            }
            return;
        }
        _ => {}
    }

    let mut auto_advance_next: Option<(AgentTrackInput, Option<String>)> = None;
    let mut cache_snaps: Option<(SmtcState, SpotifyWebStatus)> = None;

    if let Ok(mut g) = RUNTIME.lock_timeout(
        RUNTIME_LOCK_TIMEOUT,
        "spotify_player::handle_micro_player_event",
    ) {
        if !g.micro_host.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, host)) {
            return;
        }
        if gen != 0 && gen != g.active_gen {
            return;
        }
        // A late playing/ended event cannot revive or advance a rejected session.
        if matches!(ev_type, "playing" | "time" | "ended")
            && host.gens.lock().ok().and_then(|m| m.get(&gen).cloned())
                .is_some_and(|media| media.license_rate_limited.load(Ordering::Acquire))
        {
            return;
        }
        let clamped_pos = if g.last_state.duration_sec > 0.0 {
            pos_sec.clamp(0.0, g.last_state.duration_sec)
        } else {
            pos_sec.max(0.0)
        };
        let now = Instant::now();
        match ev_type {
            "playing" => {
                let onset_ready = clamped_pos > SPOTIFY_ONSET_MIN_POS_SEC;
                g.idle_since = None;
                g.raw_pos_sec = clamped_pos;
                g.saved_resume_pos_sec = clamped_pos;
                g.last_error = None;
                g.last_state.status = "Playing".to_string();
                g.last_state.position_sec = clamped_pos;
                if onset_ready {
                    g.is_playing_live = true;
                    g.raw_pos_at = Some(now);
                    g.last_state.sampled_at = Some(now);
                    g.last_state.position_is_calibrated = true;
                } else {
                    g.is_playing_live = false;
                    g.raw_pos_at = None;
                    g.last_state.sampled_at = None;
                    g.last_state.position_is_calibrated = false;
                }
                g.apply_pause_latch();
            }
            "pause" => {
                g.is_playing_live = false;
                g.raw_pos_at = None;
                g.idle_since = Some(now);
                g.last_state.status = "Paused".to_string();
                g.last_state.position_sec = clamped_pos;
                g.last_state.sampled_at = None;
                g.sync_authoritative_pause_latch();
                g.last_state.position_is_calibrated = true;
                g.raw_pos_sec = g.last_state.position_sec;
                g.saved_resume_pos_sec = g.last_state.position_sec;
            }
            "waiting" => {
                g.is_playing_live = false;
                g.raw_pos_at = None;
                g.raw_pos_sec = clamped_pos;
                g.last_state.position_sec = clamped_pos;
                g.last_state.sampled_at = None;
                g.last_state.position_is_calibrated = false;
            }
            "time" => {
                if g.last_state.status == "Playing" {
                    let should_promote = g.is_playing_live
                        || (clamped_pos > g.raw_pos_sec + 0.01
                            && clamped_pos > SPOTIFY_ONSET_MIN_POS_SEC);
                    if should_promote {
                        g.is_playing_live = true;
                        g.idle_since = None;
                        g.raw_pos_sec = clamped_pos;
                        g.raw_pos_at = Some(now);
                        g.saved_resume_pos_sec = clamped_pos;
                        g.last_state.position_sec = clamped_pos;
                        g.last_state.sampled_at = Some(now);
                        g.last_state.position_is_calibrated = true;
                        g.apply_pause_latch();
                    }
                }
            }
            "seeked" => {
                let seek_live = g.is_playing_live && clamped_pos > SPOTIFY_ONSET_MIN_POS_SEC;
                if g.last_state.status == "Playing" && !seek_live {
                    g.is_playing_live = false;
                    g.last_state.position_is_calibrated = false;
                }
                g.raw_pos_sec = clamped_pos;
                g.raw_pos_at = if seek_live { Some(now) } else { None };
                g.saved_resume_pos_sec = clamped_pos;
                g.last_state.position_sec = clamped_pos;
                g.last_state.sampled_at = if seek_live { Some(now) } else { None };
                g.pause_latch.reset();
                g.apply_pause_latch();
            }
            "ended" => {
                crate::logger::info(
                    "spotify",
                    &format!("Track ended: gen={gen} t={pos_sec:.2}s reason={msg}"),
                );
                g.is_playing_live = false;
                g.raw_pos_at = None;
                g.idle_since = Some(now);
                g.last_state.status = "Paused".to_string();
                g.last_state.sampled_at = None;
                g.saved_resume_pos_sec = 0.0;
                let repeat_mode = RepeatMode::from_u8(REPEAT_MODE.load(Ordering::Acquire));
                if repeat_mode == RepeatMode::One
                    || (repeat_mode == RepeatMode::All && g.queue.len() == 1)
                {
                    if let Some(tr) = g.queue.get(g.queue_index).cloned() {
                        auto_advance_next = Some((tr, g.explicit_cred.clone()));
                    }
                } else if g.queue_index + 1 < g.queue.len() {
                    g.queue_index += 1;
                    if let Some(tr) = g.queue.get(g.queue_index).cloned() {
                        auto_advance_next = Some((tr, g.explicit_cred.clone()));
                    }
                } else if repeat_mode == RepeatMode::All && !g.queue.is_empty() {
                    g.queue_index = 0;
                    if let Some(tr) = g.queue.first().cloned() {
                        auto_advance_next = Some((tr, g.explicit_cred.clone()));
                    }
                }
            }
            "error" => {
                // Ignore transient 403 when Free downgrade reload is already running.
                if !(code == 403 && FREE_DOWNGRADE_LATCHED.load(Ordering::Acquire)) {
                    crate::logger::error(
                        "spotify",
                        &format!(
                            "Micro-host playback error: gen={gen} t={pos_sec:.2}s code={code} msg={msg}"
                        ),
                    );
                    g.is_playing_live = false;
                    g.raw_pos_at = None;
                    g.idle_since = Some(Instant::now());
                    g.last_state.status = "Paused".to_string();
                    g.last_state.sampled_at = None;
                    if g.last_error.is_none() && !msg.is_empty() {
                        g.last_error = Some(format!("Spotify 播放错误: {msg}"));
                    }
                } else {
                    crate::logger::info(
                        "spotify",
                        &format!("Ignoring transient 403 event during 128k downgrade (gen={gen})"),
                    );
                }
            }
            _ => {}
        }
        cache_snaps = Some((g.last_state.clone(), build_status_from_runtime(&g)));
    }
    if let Some((state_snap, st_snap)) = cache_snaps {
        update_cached_state(&state_snap);
        update_cached_status(&st_snap);
    }

    wake_ui();

    if let Some((next_track, cred)) = auto_advance_next {
        tokio::spawn(async move {
            if let Err(err) =
                load_and_play_single_track(next_track, 0.0, true, cred.as_deref()).await
            {
                crate::logger::error(
                    "spotify",
                    &format!("Auto-advance next track failed: {err}"),
                );
            }
        });
    }
}

// ============================================================================
// Micro-Host Lifecycle (Zero-Render -> FallbackHiddenWindow + 5-min Idle Reap)
// ============================================================================

fn hide_host_windows(host: &MicroHostState, fallback_pid: u32) -> bool {
    let pids = host.job_process_ids();
    if pids.is_empty() {
        return hide_or_show_pid_windows(fallback_pid, false);
    }
    let pid_set: HashSet<u32> = pids.into_iter().collect();
    hide_or_show_pids_windows(&pid_set, false)
}

struct MicroHostStartupGuard {
    host: Option<Arc<MicroHostState>>,
}

impl MicroHostStartupGuard {
    fn new(host: Arc<MicroHostState>) -> Self {
        Self { host: Some(host) }
    }

    fn disarm(&mut self) -> Option<Arc<MicroHostState>> {
        self.host.take()
    }
}

impl Drop for MicroHostStartupGuard {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            // Immediately break the localhost accept loop & any active HTTP connections,
            // terminate the Win32 Job Object synchronously, and offload remaining reaping.
            host.push_command(json!({ "op": "shutdown" }));
            if let Some(ref tx) = host.server_stop {
                let _ = tx.send(true);
            }
            host.cmd_notify.notify_waiters();
            if let Ok(mut jg) = host.job.lock() {
                if let Some(job) = jg.take() {
                    job.terminate();
                    drop(job);
                }
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || teardown_micro_host_instance(host));
            } else {
                std::thread::spawn(move || teardown_micro_host_instance(host));
            }
        }
    }
}

fn spawn_micro_http_accept_loop(
    listener: TcpListener,
    host_weak: Weak<MicroHostState>,
    mut accept_stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = accept_stop.changed() => break,
                acc = listener.accept() => {
                    match acc {
                        Ok((stream, _)) => {
                            let Some(h) = host_weak.upgrade() else {
                                break;
                            };
                            let sr = accept_stop.clone();
                            tokio::spawn(handle_micro_http_connection(stream, h, sr));
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    })
}

async fn ensure_micro_host_started() -> Result<Arc<MicroHostState>, String> {
    ensure_auth_hook_registered();

    let dead_host_pre = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::ensure_micro_host_started.pre",
            )
            .map_err(|e| e.to_string())?;
        let mut dead = None;
        if let Some(ref host) = g.micro_host {
            if host.is_process_alive() {
                return Ok(host.clone());
            }
            crate::logger::warn(
                "spotify",
                &format!(
                    "Existing micro-host no longer alive (port={} polls={} job_procs={:?}); tearing down before restart",
                    host.server_port,
                    host.active_command_polls.load(Ordering::Acquire),
                    host.job_active_processes()
                ),
            );
            dead = g.micro_host.take();
        }
        g.last_error = None;
        dead
    };
    if let Some(dead) = dead_host_pre {
        let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(dead)).await;
    }

    let _guard = LIFECYCLE_LOCK.lock().await;
    let expected_gen = current_lifecycle_gen();

    let dead_host_post = if let Ok(mut g) = RUNTIME.lock_timeout(
        RUNTIME_LOCK_TIMEOUT,
        "spotify_player::ensure_micro_host_started.post",
    ) {
        if let Some(ref host) = g.micro_host {
            if host.is_process_alive() {
                return Ok(host.clone());
            }
            g.micro_host.take()
        } else {
            None
        }
    } else {
        None
    };
    if let Some(dead) = dead_host_post {
        let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(dead)).await;
    }

    let browser = find_chromium_browser().ok_or_else(|| {
        crate::logger::error("spotify", "No Chromium/Edge executable found on system");
        "未在本机找到 Microsoft Edge 或 Chrome，无法启动 Spotify Widevine 音频引擎".to_string()
    })?;
    let profile = spotify_audio_profile_dir();

    // Proactively reap any orphaned Edge/Chrome holding `spotify_audio_profile` (e.g. from
    // a prior crash or pre-fix compat-layer relaunch) so startup never hits exit code 21.
    let profile_for_reap = profile.clone();
    let pre_reaped = tokio::task::spawn_blocking(move || reap_stale_profile_processes(&profile_for_reap))
        .await
        .unwrap_or(0);
    if pre_reaped > 0 {
        crate::logger::warn(
            "spotify",
            &format!("Reaped {pre_reaped} orphaned browser process(es) locking spotify_audio_profile"),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let mut attempt_mode = if ZERO_RENDER_WIDEVINE_FAILED.load(Ordering::Acquire) {
        SpotifyLaunchMode::FallbackHiddenWindow
    } else {
        SpotifyLaunchMode::ZeroRenderMicroAudio
    };
    let mut retried_profile_lock = false;
    let mut tried_fallback = attempt_mode == SpotifyLaunchMode::FallbackHiddenWindow;
    let mut last_eme_err: Option<String> = None;

    for attempt in 0..3u8 {
        if lifecycle_cancelled(expected_gen) {
            return Err("Spotify 引擎已关闭".to_string());
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("绑定 Spotify 本地音频代理端口失败: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("读取本地音频代理端口失败: {e}"))?
            .port();
        let auth_key = generate_auth_key_64()?;
        let (stop_tx, stop_rx) = watch::channel(false);

        let url = format!("http://127.0.0.1:{port}/#k={auth_key}");
        let args = build_edge_launch_args_for_mode(&profile, None, &url, attempt_mode);

        let job = MicroHostJob::create_kill_on_close();
        let mut cmd = Command::new(&browser);
        cmd.env_remove("__COMPAT_LAYER");
        for a in args {
            cmd.arg(a);
        }
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd
            .spawn()
            .map_err(|e| format!("启动 Spotify Widevine 轻量音频引擎失败: {e}"))?;
        let pid = child.id();

        let job_assigned = job
            .as_ref()
            .is_some_and(|j| j.assign_raw_process_handle(child.as_raw_handle()));
        crate::logger::info(
            "spotify",
            &format!(
                "Launching micro-host attempt={attempt} mode={attempt_mode:?} browser={} port={port} pid={pid} job_assigned={job_assigned}",
                browser.file_name().and_then(|s| s.to_str()).unwrap_or("browser")
            ),
        );

        let host = Arc::new(MicroHostState {
            server_port: port,
            auth_key,
            profile_dir: Some(profile.clone()),
            child: Mutex::new(Some(child)),
            child_pid: Some(pid),
            job: Mutex::new(if job_assigned { job } else { None }),
            launch_mode: attempt_mode,
            server_stop: Some(stop_tx),
            cmd_queue: Mutex::new(VecDeque::new()),
            cmd_notify: Arc::new(Notify::new()),
            ready_notify: Arc::new(Notify::new()),
            page_ready: AtomicBool::new(false),
            eme_status: AtomicU8::new(0),
            eme_error: Mutex::new(None),
            active_command_polls: AtomicUsize::new(0),
            last_activity_ms: AtomicU64::new(monotonic_now_ms()),
            gens: Mutex::new(HashMap::new()),
        });
        let mut startup_guard = MicroHostStartupGuard::new(host.clone());

        // Spawn localhost HTTP accept loop holding ONLY `Weak<MicroHostState>` to break any
        // `Arc<MicroHostState> <-> server_stop` reference cycle on cancellation.
        let _accept_task =
            spawn_micro_http_accept_loop(listener, Arc::downgrade(&host), stop_rx.clone());

        // Wait up to 12 seconds for `ready` + Widevine EME probe, with instant early-break
        // on profile lock (exit code 21) or full Job tree termination.
        let started_at = Instant::now();
        let deadline = started_at + Duration::from_secs(12);
        let mut hid_once = false;
        let mut profile_in_use = false;
        let mut logged_trampoline_exit = false;
        while Instant::now() < deadline {
            if lifecycle_cancelled(expected_gen) {
                let cancelled_host = startup_guard.disarm().unwrap_or(host);
                let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(cancelled_host)).await;
                return Err("Spotify 引擎已关闭".to_string());
            }
            if attempt_mode == SpotifyLaunchMode::FallbackHiddenWindow && !hid_once {
                hid_once = hide_host_windows(&host, pid);
            }
            let ready = host.page_ready.load(Ordering::Acquire);
            let eme = host.eme_status.load(Ordering::Acquire);
            if ready && eme != 0 {
                break;
            }
            // Check whether the initial launcher process exited early.
            let early_exit_code: Option<Option<i32>> = host
                .child
                .lock()
                .ok()
                .and_then(|mut g| g.as_mut().and_then(|c| c.try_wait().ok().flatten()))
                .map(|st| st.code());
            if let Some(code_opt) = early_exit_code {
                if code_opt == Some(CHROME_EXIT_CODE_PROFILE_IN_USE) {
                    profile_in_use = true;
                    crate::logger::warn(
                        "spotify",
                        &format!(
                            "Micro-host launcher exited with code 21 (PROFILE_IN_USE) after {}ms",
                            started_at.elapsed().as_millis()
                        ),
                    );
                    break;
                }
                let job_procs = host.job_active_processes();
                if job_procs == Some(0) {
                    crate::logger::warn(
                        "spotify",
                        &format!(
                            "Micro-host exited early with code={code_opt:?} and 0 active job processes after {}ms",
                            started_at.elapsed().as_millis()
                        ),
                    );
                    break;
                }
                if !logged_trampoline_exit {
                    logged_trampoline_exit = true;
                    crate::logger::info(
                        "spotify",
                        &format!(
                            "Micro-host launcher PID {pid} exited with code={code_opt:?} (relaunch trampoline; job_procs={job_procs:?}); continuing wait"
                        ),
                    );
                }
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(120),
                host.ready_notify.notified(),
            )
            .await;
        }

        let ready = host.page_ready.load(Ordering::Acquire);
        let eme = host.eme_status.load(Ordering::Acquire);
        if ready && eme == 1 {
            if attempt_mode == SpotifyLaunchMode::FallbackHiddenWindow {
                let _ = hide_host_windows(&host, pid);
            }
            host.touch_activity();
            host.push_command(json!({ "op": "volume", "val": get_saved_volume() }));
            crate::logger::info(
                "spotify",
                &format!(
                    "Micro-host ready in {}ms (mode={attempt_mode:?} port={port} job_procs={:?})",
                    started_at.elapsed().as_millis(),
                    host.job_active_processes()
                ),
            );
            let installed_snap = {
                let mut g = RUNTIME
                    .lock_timeout(
                        RUNTIME_LOCK_TIMEOUT,
                        "spotify_player::ensure_micro_host_started.install",
                    )
                    .map_err(|e| e.to_string())?;
                if lifecycle_cancelled(expected_gen) {
                    None
                } else {
                    g.micro_host = Some(host.clone());
                    g.active_reaper_gen = g.active_reaper_gen.wrapping_add(1).max(1);
                    let reaper_gen = g.active_reaper_gen;
                    g.last_error = None;
                    SPOTIFY_ACTIVE.store(true, Ordering::Release);
                    let _ = startup_guard.disarm();
                    Some((reaper_gen, build_status_from_runtime(&g)))
                }
            };
            let Some((reaper_gen, st_snap)) = installed_snap else {
                let cancelled_host = startup_guard.disarm().unwrap_or(host);
                let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(cancelled_host)).await;
                return Err("Spotify 引擎已关闭".to_string());
            };
            update_cached_status(&st_snap);
            spawn_idle_reaper(expected_gen, reaper_gen, Arc::downgrade(&host));
            wake_ui();
            return Ok(host);
        }

        if let Ok(e) = host.eme_error.lock() {
            if e.is_some() {
                last_eme_err = e.clone();
            }
        }
        crate::logger::warn(
            "spotify",
            &format!(
                "Micro-host attempt={attempt} failed after {}ms (mode={attempt_mode:?} ready={ready} eme={eme} profile_in_use={profile_in_use})",
                started_at.elapsed().as_millis()
            ),
        );

        let failed_host = startup_guard.disarm().unwrap_or(host);
        let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(failed_host)).await;

        if profile_in_use && !retried_profile_lock {
            retried_profile_lock = true;
            let profile_retry = profile.clone();
            let reaped = tokio::task::spawn_blocking(move || reap_stale_profile_processes(&profile_retry))
                .await
                .unwrap_or(0);
            crate::logger::warn(
                "spotify",
                &format!("Retrying same mode after profile lock (reaped={reaped})"),
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }

        if attempt_mode == SpotifyLaunchMode::ZeroRenderMicroAudio && !tried_fallback {
            if ready && eme == 2 {
                ZERO_RENDER_WIDEVINE_FAILED.store(true, Ordering::Release);
            }
            tried_fallback = true;
            attempt_mode = SpotifyLaunchMode::FallbackHiddenWindow;
            continue;
        }

        if ready && eme == 2 {
            let detail = last_eme_err.as_deref().unwrap_or("Widevine EME unavailable");
            return Err(format!("浏览器不支持 Widevine DRM 或组件未就绪 ({detail})"));
        }
        if profile_in_use {
            return Err("Spotify 音频引擎配置目录被占用，请稍后重试".to_string());
        }
        return Err("Spotify Widevine 音频引擎启动超时或浏览器不支持 Widevine DRM".to_string());
    }

    Err("无法启动 Spotify Widevine 音频引擎".to_string())
}

fn teardown_micro_host_instance(host: Arc<MicroHostState>) {
    host.push_command(json!({ "op": "shutdown" }));
    if let Some(ref tx) = host.server_stop {
        let _ = tx.send(true);
    }
    host.cmd_notify.notify_waiters();

    let mut terminated_via_job = false;
    if let Ok(mut jg) = host.job.lock() {
        if let Some(job) = jg.take() {
            job.terminate();
            // Briefly wait for OS kernel to finish reaping all job descendants so `lockfile`
            // is immediately released before any retry launches on the same profile.
            for _ in 0..16 {
                if job.active_processes() == Some(0) {
                    terminated_via_job = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            drop(job);
        }
    }

    if !terminated_via_job {
        if let Some(pid) = host.child_pid {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if let Some(ref pdir) = host.profile_dir {
            let reaped = reap_stale_profile_processes(pdir);
            if reaped > 0 {
                crate::logger::info(
                    "spotify",
                    &format!("Fallback profile reaper terminated {reaped} leftover browser process(es)"),
                );
            }
        }
    }

    if let Ok(mut ch_g) = host.child.lock() {
        if let Some(mut ch) = ch_g.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

fn spawn_idle_reaper(expected_gen: u64, reaper_gen: u64, target_weak: Weak<MicroHostState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.tick().await;
        loop {
            interval.tick().await;
            if lifecycle_cancelled(expected_gen) {
                break;
            }
            let Some(target) = target_weak.upgrade() else {
                break;
            };
            let check = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::idle_reaper.check")
                .map(|g| {
                    if g.active_reaper_gen != reaper_gen {
                        return (true, false);
                    }
                    let same_host = g
                        .micro_host
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(cur, &target));
                    if !same_host {
                        return (true, false);
                    }
                    let ready_to_reap = !g.is_playing_live
                        && g.idle_since
                            .is_some_and(|t| t.elapsed() >= Duration::from_secs(IDLE_SHUTDOWN_SECS));
                    (false, ready_to_reap)
                })
                .unwrap_or((false, false));
            drop(target);

            let (should_exit, should_reap) = check;
            if should_exit {
                break;
            }
            if !should_reap {
                continue;
            }

            let _lifecycle = LIFECYCLE_LOCK.lock().await;
            if lifecycle_cancelled(expected_gen) {
                break;
            }
            let Some(target) = target_weak.upgrade() else {
                break;
            };
            let (still_ours, host_opt, st_snap) = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::idle_reaper.take")
                .ok()
                .map(|mut g| {
                    let ours = g.active_reaper_gen == reaper_gen
                        && g.micro_host
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &target));
                    let taken = if ours
                        && !g.is_playing_live
                        && g.idle_since
                            .is_some_and(|t| t.elapsed() >= Duration::from_secs(IDLE_SHUTDOWN_SECS))
                    {
                        g.micro_host.take()
                    } else {
                        None
                    };
                    (ours, taken, build_status_from_runtime(&g))
                })
                .unwrap_or((false, None, read_cached_status()));
            drop(target);
            update_cached_status(&st_snap);
            if let Some(h) = host_opt {
                crate::logger::info("spotify", "Idle micro-host exceeded 5-minute timeout; shutting down");
                let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(h)).await;
                wake_ui();
                break;
            }
            if !still_ours {
                break;
            }
        }
    });
}

// ============================================================================
// Playback & Queue Control
// ============================================================================

async fn load_and_play_single_track(
    track: AgentTrackInput,
    start_pos_sec: f64,
    want_play: bool,
    explicit_cred: Option<&str>,
) -> Result<SmtcState, String> {
    let clean_id = track
        .catalog_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(spotify_api::strip_sp_prefix)
        .unwrap_or_else(|| spotify_api::strip_sp_prefix(&track.id))
        .to_string();
    if clean_id.is_empty() {
        return Err("无效的 Spotify 曲目 ID".to_string());
    }

    // Reserve a monotonic `load_seq`, snapshot `LIFECYCLE_GEN`, and clear `idle_since`
    // BEFORE awaiting so idle reaping can never kill the host mid-load and stale/cancelled
    // loads can never hijack a newer track or resurrect "Playing" after shutdown.
    let lifecycle_gen = current_lifecycle_gen();
    let my_load_seq = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::load_and_play_single_track.reserve",
            )
            .map_err(|e| e.to_string())?;
        g.load_seq = g.load_seq.wrapping_add(1).max(1);
        g.idle_since = None;
        g.load_seq
    };

    let quality = get_quality();
    let joined = tokio::try_join!(
        ensure_micro_host_started(),
        resolve_track_media(&clean_id, quality, explicit_cred)
    );
    let (host, media) = match joined {
        Ok(pair) => pair,
        Err(err) => {
            if let Ok(mut g) = RUNTIME.lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::load_and_play_single_track.err_idle",
            ) {
                if g.load_seq == my_load_seq && !g.is_playing_live && g.idle_since.is_none() {
                    g.idle_since = Some(Instant::now());
                }
            }
            return Err(err);
        }
    };

    let kbps = (media.bitrate_bps / 1000).max(96);
    let dur = if media.duration_sec > 0.0 {
        media.duration_sec
    } else {
        track.duration_sec
    };
    let pos_clamped = if dur > 0.0 {
        start_pos_sec.clamp(0.0, dur)
    } else {
        start_pos_sec.max(0.0)
    };

    enum CommitDecision {
        Committed(u64, SmtcState, SpotifyWebStatus),
        Superseded(SmtcState),
        Cancelled(&'static str),
    }

    let decision = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::load_and_play_single_track",
            )
            .map_err(|e| e.to_string())?;
        if lifecycle_cancelled(lifecycle_gen) {
            CommitDecision::Cancelled("Spotify 引擎已关闭")
        } else if g.load_seq != my_load_seq {
            CommitDecision::Superseded(g.last_state.clone())
        } else if !g
            .micro_host
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &host))
        {
            CommitDecision::Cancelled("Spotify 音频引擎已重置，请重试")
        } else {
            g.active_gen = g.active_gen.wrapping_add(1).max(1);
            let next_gen = g.active_gen;
            g.active_bitrate_kbps = kbps;
            g.raw_pos_sec = pos_clamped;
            g.raw_pos_at = None;
            g.saved_resume_pos_sec = pos_clamped;
            g.is_playing_live = false;
            g.idle_since = if want_play { None } else { Some(Instant::now()) };
            g.last_error = None;
            g.pause_latch.reset();
            g.last_state = SmtcState {
                active: true,
                app_id: "AMLight.Spotify".to_string(),
                title: track.name.clone(),
                artist: track.artist_name.clone(),
                album: track.album_name.clone(),
                status: if want_play {
                    "Playing".to_string()
                } else {
                    "Paused".to_string()
                },
                position_sec: pos_clamped,
                duration_sec: dur,
                thumbnail_base64: None,
                artwork_url: track.artwork_url.clone(),
                backend_mode: "spotify".to_string(),
                audio_quality: Some(format!("Spotify AAC {kbps}k")),
                volume: Some(get_saved_volume()),
                agent_pid: None,
                adam_id: Some(format!("sp:{clean_id}")),
                stream_specs: None,
                sampled_at: None,
                timeline_updated_univ: 0,
                position_is_calibrated: false,
            };
            let active_media = Arc::new(ActiveGenMedia {
                gen: next_gen,
                track: track.clone(),
                media: media.clone(),
                explicit_cred: explicit_cred.map(str::to_string),
                downgrade_triggered: AtomicBool::new(false),
                license_rate_limited: AtomicBool::new(false),
            });
            // Atomically update `host.gens` + enqueue `"load"` while holding `RUNTIME` so rapid
            // Prev/Next tasks can never interleave and wipe a newer generation's media.
            let _ = host.commit_active_gen_load(
                g.active_gen,
                next_gen,
                active_media,
                pos_clamped,
                want_play,
            );
            CommitDecision::Committed(
                next_gen,
                g.last_state.clone(),
                build_status_from_runtime(&g),
            )
        }
    };

    let (next_gen, state_snap, st_snap) = match decision {
        CommitDecision::Committed(gen_id, st, status) => (gen_id, st, status),
        CommitDecision::Superseded(current_state) => {
            crate::logger::info(
                "spotify",
                &format!("Skipping superseded Spotify track load (seq={my_load_seq} track={clean_id})"),
            );
            return Ok(current_state);
        }
        CommitDecision::Cancelled(msg) => {
            return Err(msg.to_string());
        }
    };
    update_cached_state(&state_snap);
    update_cached_status(&st_snap);

    // Kick off non-blocking prefetch of the next track's manifest + init + first segment
    // after a short settle delay so a Free-tier 256k -> 128k downgrade latches first.
    schedule_next_track_prefetch(next_gen, explicit_cred.map(str::to_string));

    wake_ui();
    Ok(get_playback_state())
}

fn schedule_next_track_prefetch(expected_gen: u64, explicit_cred: Option<String>) {
    let next_track_id = RUNTIME
        .lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "spotify_player::schedule_next_track_prefetch.pick",
        )
        .ok()
        .and_then(|g| {
            g.queue.get(g.queue_index + 1).map(|tr| {
                tr.catalog_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(spotify_api::strip_sp_prefix)
                    .unwrap_or_else(|| spotify_api::strip_sp_prefix(&tr.id))
                    .to_string()
            })
        });
    let Some(tid) = next_track_id.filter(|s| !s.is_empty()) else {
        return;
    };
    let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    rt_handle.spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let still_valid = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::schedule_next_track_prefetch.check",
            )
            .map(|g| g.active_gen == expected_gen && g.last_error.is_none())
            .unwrap_or(false);
        if !still_valid {
            return;
        }
        let quality = get_quality();
        if let Ok(media) = resolve_track_media(&tid, quality, explicit_cred.as_deref()).await {
            if let Some(ref init_u) = media.hls.init_url {
                let _ = fetch_segment_bytes(
                    &media.file_id,
                    init_u,
                    media.hls.init_byte_range,
                    explicit_cred.as_deref(),
                )
                .await;
            }
            if let Some(seg0) = media.hls.segments.first() {
                let _ = fetch_segment_bytes(
                    &media.file_id,
                    &seg0.url,
                    seg0.byte_range,
                    explicit_cred.as_deref(),
                )
                .await;
            }
        }
    });
}

pub async fn play_tracks(
    tracks: Vec<AgentTrackInput>,
    start_index: usize,
    bearer_token: Option<&str>,
) -> Result<SmtcState, String> {
    if tracks.is_empty() {
        return Err("Spotify 播放队列为空".to_string());
    }
    ensure_auth_hook_registered();

    let clamped_idx = start_index.min(tracks.len() - 1);
    let target = tracks[clamped_idx].clone();
    let cred_opt = bearer_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut queue_to_store = tracks;
    let mut orig_to_store = Vec::new();
    let mut active_idx = clamped_idx;
    let shuffle_on = SHUFFLE_ENABLED.load(Ordering::Acquire);
    if shuffle_on && queue_to_store.len() > 1 {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        active_idx = hot_enable_shuffle(&mut queue_to_store, &mut orig_to_store, clamped_idx, seed);
    }

    update_cached_queue(&queue_to_store);
    if let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::play_tracks.queue")
    {
        g.queue = queue_to_store;
        g.original_queue = orig_to_store;
        g.queue_index = active_idx;
        g.shuffle = shuffle_on;
        g.explicit_cred = cred_opt.clone();
    }

    load_and_play_single_track(target, 0.0, true, cred_opt.as_deref()).await
}

/// Jumps directly to `index` inside the live Spotify playback queue WITHOUT overwriting
/// `original_queue` or double-shuffling when Shuffle is active.
pub async fn jump_to_queue_index(
    index: usize,
    bearer_token: Option<&str>,
) -> Result<SmtcState, String> {
    ensure_auth_hook_registered();
    let (target, eff_cred) = {
        let mut g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::jump_to_queue_index")
            .map_err(|e| e.to_string())?;
        if g.queue.is_empty() {
            return Err("Spotify 播放队列为空".to_string());
        }
        let clamped_idx = index.min(g.queue.len() - 1);
        g.pause_latch.reset();
        g.queue_index = clamped_idx;
        let cred = bearer_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| g.explicit_cred.clone());
        if cred.is_some() {
            g.explicit_cred = cred.clone();
        }
        (g.queue[clamped_idx].clone(), cred)
    };
    load_and_play_single_track(target, 0.0, true, eff_cred.as_deref()).await
}

pub async fn control(
    action: &str,
    value: Option<f64>,
    bearer_token: Option<&str>,
) -> Result<SmtcState, String> {
    let act = action.trim().to_ascii_lowercase();
    if matches!(act.as_str(), "seek" | "volume") && value.is_some_and(|v| !v.is_finite()) {
        return Err("无效的数值参数".to_string());
    }
    if act == "volume" {
        if let Some(v) = value {
            set_saved_volume(v);
        }
    }

    let (host_opt, cur_gen, was_playing, resume_track, resume_pos, cred_opt) = {
        let mut g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control")
            .map_err(|e| e.to_string())?;
        if matches!(act.as_str(), "seek" | "next" | "prev" | "previous" | "stop") {
            g.pause_latch.reset();
        }
        let eff_cred = bearer_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| g.explicit_cred.clone());
        let tr = g.queue.get(g.queue_index).cloned();
        (
            g.micro_host.clone(),
            g.active_gen,
            g.is_playing_live || g.last_state.status == "Playing",
            tr,
            g.saved_resume_pos_sec,
            eff_cred,
        )
    };

    // Verify micro-host liveness for active playback/seek commands so commands never target
    // a crashed host and fabricate a silent "Playing" state.
    let mut host_was_dead = false;
    let host_opt = if matches!(act.as_str(), "play" | "toggle" | "seek") {
        match host_opt {
            Some(host) if host.is_process_alive() => Some(host),
            Some(dead_host) => {
                host_was_dead = true;
                crate::logger::warn(
                    "spotify",
                    &format!("Micro-host not alive during control({act}); clearing dead host"),
                );
                let taken = RUNTIME
                    .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.clear_dead")
                    .ok()
                    .and_then(|mut g| {
                        if g.micro_host
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &dead_host))
                        {
                            g.is_playing_live = false;
                            g.raw_pos_at = None;
                            g.idle_since = None;
                            g.last_state.status = "Paused".to_string();
                            let h = g.micro_host.take();
                            let ps = g.last_state.clone();
                            let st = build_status_from_runtime(&g);
                            Some((h, ps, st))
                        } else {
                            None
                        }
                    });
                if let Some((h_opt, ps, st)) = taken {
                    update_cached_state(&ps);
                    update_cached_status(&st);
                    if let Some(h) = h_opt {
                        let _ = tokio::task::spawn_blocking(move || teardown_micro_host_instance(h))
                            .await;
                    }
                    wake_ui();
                }
                None
            }
            None => None,
        }
    } else {
        host_opt
    };

    match act.as_str() {
        "volume" => {
            let v = value.unwrap_or_else(get_saved_volume).clamp(0.0, 1.0);
            if let Some(host) = host_opt {
                host.push_command(json!({ "op": "volume", "val": v }));
            }
            let state_snap = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.volume")
                .ok()
                .map(|mut g| {
                    g.last_state.volume = Some(v);
                    g.last_state.clone()
                });
            if let Some(st) = state_snap {
                update_cached_state(&st);
            }
            wake_ui();
            Ok(get_playback_state())
        }
        "next" | "prev" | "previous" => {
            let next_track = {
                let mut g = RUNTIME
                    .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.skip")
                    .map_err(|e| e.to_string())?;
                if g.queue.is_empty() {
                    return Err("Spotify 播放队列为空".to_string());
                }
                let next_i = if act == "next" {
                    (g.queue_index + 1) % g.queue.len()
                } else if g.queue_index == 0 {
                    g.queue.len() - 1
                } else {
                    g.queue_index - 1
                };
                g.queue_index = next_i;
                g.queue[next_i].clone()
            };
            load_and_play_single_track(next_track, 0.0, true, cred_opt.as_deref()).await
        }
        "play" | "toggle" => {
            let want_play = if act == "play" { true } else { !was_playing };
            if let Some(host) = host_opt {
                if want_play {
                    let rate_limited = host.gens.lock().ok()
                        .and_then(|m| m.get(&cur_gen).cloned())
                        .is_some_and(|media| media.license_rate_limited.load(Ordering::Acquire));
                    if rate_limited {
                        let remaining = LICENSE_GATE.lock().await.remaining(Instant::now());
                        if let Some(wait) = remaining {
                            return Err(format!("Spotify 播放授权请求过于频繁 (429)，请等待 {wait} 秒后重试"));
                        }
                        // A rejected EME session must not be resumed; a user retry
                        // starts a fresh generation and requests normal authorization.
                        let track = resume_track.ok_or_else(|| "Spotify 播放队列为空".to_string())?;
                        return load_and_play_single_track(track, resume_pos, true, cred_opt.as_deref()).await;
                    }
                    host.push_command(json!({ "op": "play", "gen": cur_gen }));
                    let state_snap = RUNTIME
                        .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.play")
                        .ok()
                        .map(|mut g| {
                            // Keep position anchored without premature clock extrapolation until
                            // the micro-host confirms live audio via `"playing"` / `"time"`.
                            g.idle_since = None;
                            if !g.is_playing_live {
                                g.raw_pos_at = None;
                                g.last_state.position_sec = g.raw_pos_sec;
                                g.last_state.position_is_calibrated = false;
                            }
                            g.last_state.status = "Playing".to_string();
                            g.last_state.sampled_at = if g.is_playing_live {
                                Some(Instant::now())
                            } else {
                                None
                            };
                            g.last_state.clone()
                        });
                    if let Some(st) = state_snap {
                        update_cached_state(&st);
                    }
                } else {
                    host.push_command(json!({ "op": "pause", "gen": cur_gen }));
                    let state_snap = RUNTIME
                        .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.toggle_pause")
                        .ok()
                        .map(|mut g| {
                            let mut cur_pos = if g.is_playing_live {
                                if let Some(at) = g.raw_pos_at {
                                    g.raw_pos_sec + at.elapsed().as_secs_f64()
                                } else {
                                    g.raw_pos_sec
                                }
                            } else {
                                g.raw_pos_sec
                            };
                            if g.last_state.duration_sec > 0.0 {
                                cur_pos = cur_pos.clamp(0.0, g.last_state.duration_sec);
                            }
                            let now = Instant::now();
                            g.is_playing_live = false;
                            g.raw_pos_at = None;
                            g.idle_since = Some(now);
                            g.raw_pos_sec = cur_pos;
                            g.saved_resume_pos_sec = cur_pos;
                            g.last_state.status = "Paused".to_string();
                            g.last_state.position_sec = cur_pos;
                            g.last_state.sampled_at = None;
                            g.apply_pause_latch();
                            g.raw_pos_sec = g.last_state.position_sec;
                            g.saved_resume_pos_sec = g.last_state.position_sec;
                            g.last_state.clone()
                        });
                    if let Some(st) = state_snap {
                        update_cached_state(&st);
                    }
                }
                wake_ui();
                Ok(get_playback_state())
            } else if want_play {
                // Micro-host was idle-reaped or exited: transparently relaunch from saved position.
                if let Some(tr) = resume_track {
                    return load_and_play_single_track(tr, resume_pos, true, cred_opt.as_deref())
                        .await;
                }
                if host_was_dead {
                    Err("Spotify 音频引擎已停止且无可恢复曲目，请重新选择曲目播放".to_string())
                } else {
                    Err("Spotify 尚未加载曲目".to_string())
                }
            } else {
                Ok(get_playback_state())
            }
        }
        "pause" | "stop" => {
            if let Some(host) = host_opt {
                host.push_command(json!({ "op": "pause", "gen": cur_gen }));
            }
            let state_snap = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.pause")
                .ok()
                .map(|mut g| {
                    if act == "stop" {
                        g.load_seq = g.load_seq.wrapping_add(1).max(1);
                    }
                    if g.is_playing_live {
                        if let Some(at) = g.raw_pos_at {
                            g.raw_pos_sec += at.elapsed().as_secs_f64();
                        }
                    }
                    if g.last_state.duration_sec > 0.0 {
                        g.raw_pos_sec = g.raw_pos_sec.clamp(0.0, g.last_state.duration_sec);
                    }
                    let now = Instant::now();
                    g.is_playing_live = false;
                    g.raw_pos_at = None;
                    g.idle_since = Some(now);
                    g.saved_resume_pos_sec = g.raw_pos_sec;
                    g.last_state.status = if act == "stop" {
                        "Stopped".to_string()
                    } else {
                        "Paused".to_string()
                    };
                    g.last_state.position_sec = g.raw_pos_sec;
                    g.last_state.sampled_at = None;
                    g.apply_pause_latch();
                    g.raw_pos_sec = g.last_state.position_sec;
                    g.saved_resume_pos_sec = g.last_state.position_sec;
                    g.last_state.clone()
                });
            if let Some(st) = state_snap {
                update_cached_state(&st);
            }
            wake_ui();
            Ok(get_playback_state())
        }
        "seek" => {
            let target_sec = value.unwrap_or(0.0).max(0.0);
            if let Some(host) = host_opt {
                host.push_command(json!({ "op": "seek", "gen": cur_gen, "pos": target_sec }));
                let state_snap = RUNTIME
                    .lock_timeout(RUNTIME_LOCK_TIMEOUT, "spotify_player::control.seek")
                    .ok()
                    .map(|mut g| {
                        let now = Instant::now();
                        g.raw_pos_sec = target_sec;
                        g.raw_pos_at = if g.is_playing_live { Some(now) } else { None };
                        g.saved_resume_pos_sec = target_sec;
                        g.last_state.position_sec = target_sec;
                        g.last_state.sampled_at = if g.is_playing_live { Some(now) } else { None };
                        g.last_state.clone()
                    });
                if let Some(st) = state_snap {
                    update_cached_state(&st);
                }
                wake_ui();
                Ok(get_playback_state())
            } else if let Some(tr) = resume_track {
                load_and_play_single_track(tr, target_sec, was_playing, cred_opt.as_deref()).await
            } else if host_was_dead {
                Err("Spotify 音频引擎已停止，请重新选择曲目播放".to_string())
            } else {
                Ok(get_playback_state())
            }
        }
        _ => Ok(get_playback_state()),
    }
}

// ============================================================================
// One-Time Race-Free CDP Login Window & Zero-Render Fallback Renewal
// ============================================================================

/// Clean-room script injected via `Page.addScriptToEvaluateOnNewDocument` BEFORE navigating
/// from `about:blank` to `accounts.spotify.com/login` -> `open.spotify.com`. Captures the
/// `/api/token` JSON payload (including `isAnonymous` and `accessTokenExpirationTimestampMs`)
/// and `client-token`.
const LOGIN_CAPTURE_SCRIPT: &str = r#"(() => {
  if (window.__amLightSpAuthHooked) return;
  window.__amLightSpAuthHooked = true;
  const store = (window.__amLightSpAuth = window.__amLightSpAuth || {
    tokenObj: null,
    clientToken: "",
    clientTokenTtlSecs: 0,
    bearer: ""
  });

  const inspectJson = (url, text) => {
    try {
      const u = String(url || '');
      if (u.includes('/api/token')) {
        const j = JSON.parse(text);
        if (j && typeof j.accessToken === 'string' && j.accessToken.length >= 40) {
          store.tokenObj = {
            accessToken: j.accessToken,
            expiresMs: Number(j.accessTokenExpirationTimestampMs || 0),
            isAnonymous: !!j.isAnonymous,
            clientId: String(j.clientId || '')
          };
        }
      } else if (u.includes('clienttoken')) {
        const j = JSON.parse(text);
        const ct = j && j.granted_token && j.granted_token.token;
        if (typeof ct === 'string' && ct.length >= 20) {
          store.clientToken = ct;
          const exp = Number(j && j.granted_token && j.granted_token.expires_after_seconds);
          if (Number.isFinite(exp) && exp > 0) {
            store.clientTokenTtlSecs = Math.floor(exp);
          }
        }
      }
    } catch (_) {}
  };

  const inspectHeader = (k, v) => {
    if (!k || !v) return;
    const kl = String(k).toLowerCase();
    const vs = String(v);
    if (kl === 'client-token' && vs.length >= 20) store.clientToken = vs;
    if (kl === 'authorization' && /^bearer\s+\S{40,}/i.test(vs)) {
      store.bearer = vs.replace(/^bearer\s+/i, '').trim();
    }
  };

  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {
    window.fetch = function(input, init) {
      try {
        const url = typeof input === 'string' ? input : (input && input.url) || '';
        const hlist = [init && init.headers, input && input.headers];
        for (const h of hlist) {
          if (!h) continue;
          if (h instanceof Headers) {
            inspectHeader('client-token', h.get('client-token'));
            inspectHeader('authorization', h.get('authorization'));
          } else if (Array.isArray(h)) {
            for (const p of h) if (Array.isArray(p) && p.length >= 2) inspectHeader(p[0], p[1]);
          } else if (typeof h === 'object') {
            for (const k of Object.keys(h)) inspectHeader(k, h[k]);
          }
        }
        const p = origFetch.apply(this, arguments);
        if (url.includes('/api/token') || url.includes('clienttoken')) {
          p.then((r) => r.clone().text()).then((t) => inspectJson(url, t)).catch(() => {});
        }
        return p;
      } catch (_) {
        return origFetch.apply(this, arguments);
      }
    };
  }

  if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype) {
    const origOpen = XMLHttpRequest.prototype.open;
    const origSet = XMLHttpRequest.prototype.setRequestHeader;
    XMLHttpRequest.prototype.open = function(method, url) {
      const u = String(url || '');
      if (u.includes('/api/token') || u.includes('clienttoken')) {
        this.addEventListener('load', () => {
          try { inspectJson(u, this.responseText); } catch (_) {}
        });
      }
      return origOpen.apply(this, arguments);
    };
    XMLHttpRequest.prototype.setRequestHeader = function(k, v) {
      try { inspectHeader(k, v); } catch (_) {}
      return origSet.apply(this, arguments);
    };
  }
})();"#;

pub async fn start_login_window() -> Result<SpotifyWebStatus, String> {
    ensure_started(true).await
}

pub async fn ensure_started(visible: bool) -> Result<SpotifyWebStatus, String> {
    ensure_auth_hook_registered();

    if !visible {
        // Non-visible `ensure_started(false)` ensures the lightweight audio micro-host is ready.
        let _ = ensure_micro_host_started().await?;
        return Ok(get_status());
    }

    let _guard = LIFECYCLE_LOCK.lock().await;
    let expected_gen = current_lifecycle_gen();

    // If login window is already open, bring it to foreground.
    let (existing_pids, existing_snap) = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::ensure_started.login_check",
            )
            .map_err(|e| e.to_string())?;
        let pids = if let Some(ref mut lw) = g.login_win {
            if !lw.is_alive() {
                g.login_win = None;
                None
            } else {
                lw.window_visible = true;
                Some(lw.visible_pids())
            }
        } else {
            None
        };
        (pids, build_status_from_runtime(&g))
    };
    update_cached_status(&existing_snap);
    if let Some(pids) = existing_pids {
        let _ = tokio::task::spawn_blocking(move || hide_or_show_pids_windows(&pids, true)).await;
        wake_ui();
        return Ok(get_status());
    }

    if lifecycle_cancelled(expected_gen) {
        return Err("Spotify 引擎已关闭".to_string());
    }

    let browser = find_chromium_browser()
        .ok_or_else(|| "未在本机找到 Microsoft Edge 或 Chrome，无法打开 Spotify 登录窗口".to_string())?;
    let port = allocate_local_port()?;
    let profile = spotify_login_profile_dir();
    let epoch = auth::current_cookie_epoch();

    // Serialize access to `spotify_edge_profile` against zero-render refresh / logout wipe,
    // and proactively reap any orphaned browser process locking the login profile.
    let login_profile_guard = LOGIN_PROFILE_LOCK.lock().await;
    if lifecycle_cancelled(expected_gen) {
        return Err("Spotify 引擎已关闭".to_string());
    }
    let profile_for_reap = profile.clone();
    let pre_reaped =
        tokio::task::spawn_blocking(move || reap_stale_profile_processes(&profile_for_reap))
            .await
            .unwrap_or(0);
    if pre_reaped > 0 {
        crate::logger::warn(
            "spotify",
            &format!("Reaped {pre_reaped} stale browser process(es) locking spotify_edge_profile"),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if lifecycle_cancelled(expected_gen) {
        return Err("Spotify 引擎已关闭".to_string());
    }

    // Launch at `about:blank` FIRST so CDP hooks arm BEFORE navigating to Spotify login!
    let args = build_edge_launch_args_for_mode(
        &profile,
        Some(port),
        "about:blank",
        SpotifyLaunchMode::InteractiveLogin,
    );
    let login_job = MicroHostJob::create_kill_on_close();
    let mut cmd = Command::new(&browser);
    cmd.env_remove("__COMPAT_LAYER");
    for a in args {
        cmd.arg(a);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 Spotify 登录窗口失败: {e}"))?;
    let pid = child.id();
    let job_assigned = login_job
        .as_ref()
        .is_some_and(|j| j.assign_raw_process_handle(child.as_raw_handle()));

    let mut child_slot = Some(child);
    let mut job_slot = if job_assigned { login_job } else { None };
    let install_snap = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::ensure_started.login_install",
            )
            .map_err(|e| e.to_string())?;
        if lifecycle_cancelled(expected_gen) {
            None
        } else {
            g.login_win = Some(LoginWindowState {
                child: child_slot.take(),
                child_pid: Some(pid),
                job: job_slot.take(),
                cdp_port: port,
                last_ws_url: None,
                window_visible: true,
            });
            g.last_error = None;
            SPOTIFY_ACTIVE.store(true, Ordering::Release);
            Some(build_status_from_runtime(&g))
        }
    };
    drop(login_profile_guard);

    let Some(st_snap) = install_snap else {
        if child_slot.is_some() || job_slot.is_some() {
            let lw = LoginWindowState {
                child: child_slot,
                child_pid: Some(pid),
                job: job_slot,
                cdp_port: port,
                last_ws_url: None,
                window_visible: false,
            };
            let _ = tokio::task::spawn_blocking(move || teardown_login_window_blocking(lw)).await;
        }
        return Err("Spotify 引擎已关闭".to_string());
    };
    update_cached_status(&st_snap);

    // Wait up to 6s for CDP page, arm `Page.addScriptToEvaluateOnNewDocument` + `Network.enable`,
    // then navigate to Spotify login page; fail & tear down cleanly if CDP attach/navigate fails.
    let mut cdp_navigated = false;
    let mut last_cdp_err: Option<String> = None;
    for _ in 0..30 {
        if lifecycle_cancelled(expected_gen) {
            let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
            return Err("Spotify 引擎已关闭".to_string());
        }
        let still_alive = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::ensure_started.login_alive",
            )
            .ok()
            .is_some_and(|mut g| g.login_win.as_mut().is_some_and(LoginWindowState::is_alive));
        if !still_alive {
            last_cdp_err = Some("登录浏览器进程已提前退出".to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        if lifecycle_cancelled(expected_gen) {
            let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
            return Err("Spotify 引擎已关闭".to_string());
        }
        match find_page_ws_url(port).await {
            Ok(ws_url) => match CdpConn::connect(&ws_url).await {
                Ok(mut cdp) => {
                    if let Ok(mut g) = RUNTIME.lock_timeout(
                        RUNTIME_LOCK_TIMEOUT,
                        "spotify_player::ensure_started.login_ws",
                    ) {
                        if let Some(ref mut lw) = g.login_win {
                            lw.last_ws_url = Some(ws_url);
                        }
                    }
                    let _ = cdp.send("Page.enable", json!({}), 4).await;
                    let _ = cdp.send("Network.enable", json!({}), 4).await;
                    if let Err(e) = cdp
                        .send(
                            "Page.addScriptToEvaluateOnNewDocument",
                            json!({ "source": LOGIN_CAPTURE_SCRIPT }),
                            4,
                        )
                        .await
                    {
                        last_cdp_err = Some(e);
                        continue;
                    }
                    match cdp
                        .send("Page.navigate", json!({ "url": auth::SPOTIFY_LOGIN_URL }), 6)
                        .await
                    {
                        Ok(_) => {
                            cdp_navigated = true;
                            break;
                        }
                        Err(e) => {
                            last_cdp_err = Some(e);
                        }
                    }
                }
                Err(e) => {
                    last_cdp_err = Some(e);
                }
            },
            Err(e) => {
                last_cdp_err = Some(e);
            }
        }
    }

    if !cdp_navigated {
        let detail = last_cdp_err.unwrap_or_else(|| "CDP 初始化超时".to_string());
        crate::logger::warn(
            "spotify",
            &format!("Login window failed to attach/navigate via CDP: {detail}"),
        );
        let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
        wake_ui();
        return Err(format!("打开 Spotify 登录窗口失败：{detail}"));
    }

    // Spawn background login watcher that seals cookies via DPAPI and closes the window once signed in!
    tokio::spawn(async move {
        monitor_login_window(port, epoch, expected_gen).await;
    });

    wake_ui();
    Ok(get_status())
}

async fn monitor_login_window(port: u16, epoch: u64, expected_gen: u64) {
    loop {
        tokio::time::sleep(Duration::from_millis(750)).await;
        if lifecycle_cancelled(expected_gen) || auth::current_cookie_epoch() != epoch {
            let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
            wake_ui();
            return;
        }
        let still_open = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::monitor_login_window.check",
            )
            .ok()
            .is_some_and(|mut g| {
                if let Some(ref mut lw) = g.login_win {
                    if lw.cdp_port != port {
                        return false;
                    }
                    if !lw.is_alive() {
                        g.login_win = None;
                        return false;
                    }
                    true
                } else {
                    false
                }
            });
        if !still_open {
            wake_ui();
            return;
        }

        if let Ok(Some((identity, cookie_hdr))) = try_harvest_cdp_login(port, epoch, true).await {
            if auth::current_cookie_epoch() != epoch {
                let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
                wake_ui();
                return;
            }
            if identity.is_valid_user() {
                auth::install_captured_identity(identity.clone(), cookie_hdr.clone(), epoch);
                if auth::current_cookie_epoch() != epoch {
                    let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
                    wake_ui();
                    return;
                }
                let st_snap = RUNTIME
                    .lock_timeout(
                        RUNTIME_LOCK_TIMEOUT,
                        "spotify_player::monitor_login_window.capture",
                    )
                    .ok()
                    .map(|mut g| {
                        g.logged_in = true;
                        g.last_error = None;
                        // Pass cookie if captured (so app_ui saves/verifies renewable session) or token.
                        g.captured_bearer_token = Some(
                            cookie_hdr.unwrap_or_else(|| identity.access_token.clone()),
                        );
                        build_status_from_runtime(&g)
                    });
                if let Some(st) = st_snap {
                    update_cached_status(&st);
                }
                let _ = tokio::task::spawn_blocking(close_login_window_sync).await;
                wake_ui();
                return;
            }
        }
    }
}

/// Strictly checks that `href` is an HTTPS URL whose host is `open.spotify.com`
/// (rejecting `accounts.spotify.com/login?continue=https://open.spotify.com/`).
fn is_spotify_web_player_href(href: &str) -> bool {
    url::Url::parse(href.trim()).ok().is_some_and(|u| {
        u.scheme() == "https"
            && u.host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("open.spotify.com"))
    })
}

async fn try_harvest_cdp_login(
    port: u16,
    epoch: u64,
    allow_totp_cookie_import: bool,
) -> Result<Option<(SpotifyIdentity, Option<String>)>, String> {
    let ws_url = find_page_ws_url(port).await?;
    let mut cdp = CdpConn::connect(&ws_url).await?;

    let eval_res = cdp
        .send(
            "Runtime.evaluate",
            json!({
                "expression": "JSON.stringify({ href: String(location.href || ''), auth: window.__amLightSpAuth || null })",
                "returnByValue": true
            }),
            3,
        )
        .await?;
    let raw = eval_res
        .pointer("/result/value")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    let href = parsed.get("href").and_then(Value::as_str).unwrap_or("");
    if !is_spotify_web_player_href(href) {
        return Ok(None);
    }

    // Extract cookies via CDP `Network.getCookies` (includes HttpOnly `sp_dc`!).
    let cookie_res = cdp
        .send(
            "Network.getCookies",
            json!({ "urls": ["https://open.spotify.com", "https://accounts.spotify.com"] }),
            4,
        )
        .await
        .ok();

    let mut has_sp_dc = false;
    let mut cookie_pairs = Vec::new();
    if let Some(arr) = cookie_res
        .as_ref()
        .and_then(|v| v.get("cookies"))
        .and_then(Value::as_array)
    {
        for c in arr {
            let name = c.get("name").and_then(Value::as_str).unwrap_or("");
            let val = c.get("value").and_then(Value::as_str).unwrap_or("");
            if !name.is_empty() && !val.is_empty() {
                if name == "sp_dc" && val.len() >= 24 {
                    has_sp_dc = true;
                }
                if matches!(name, "sp_dc" | "sp_key" | "sp_t" | "sp_landing") {
                    cookie_pairs.push(format!("{name}={val}"));
                }
            }
        }
    }

    let cookie_hdr = if has_sp_dc {
        Some(cookie_pairs.join("; "))
    } else {
        None
    };

    let auth_obj = parsed.get("auth").unwrap_or(&Value::Null);
    let client_token = auth_obj
        .get("clientToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let client_token_ttl_secs = auth_obj
        .get("clientTokenTtlSecs")
        .and_then(Value::as_u64)
        .filter(|&s| s > 0);

    if let Some(tok_obj) = auth_obj.get("tokenObj").filter(|v| v.is_object()) {
        let is_anon = tok_obj
            .get("isAnonymous")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let access_token = tok_obj
            .get("accessToken")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !is_anon && access_token.len() >= 40 {
            let exp_ms = tok_obj
                .get("expiresMs")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let now_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let expires_at_unix = if exp_ms > 1_000_000_000_000 {
                exp_ms / 1000
            } else {
                now_s + 2700
            };
            let client_id = tok_obj
                .get("clientId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            return Ok(Some((
                SpotifyIdentity {
                    access_token,
                    client_token,
                    expires_at_unix,
                    is_anonymous: false,
                    client_id,
                    client_token_ttl_secs,
                },
                cookie_hdr,
            )));
        }
    }

    // In interactive login mode, if cookies already contain `sp_dc` on open.spotify.com,
    // mint via `/api/token` bound strictly to the pre-captured `COOKIE_EPOCH`.
    // Disabled in `zero_render_edge_refresh_once` so TOTP failures never re-enter TOTP + JS scrape!
    if allow_totp_cookie_import {
        if let Some(ref chdr) = cookie_hdr {
            if let Ok(mut id) = auth::import_sp_dc_cookie_for_epoch(chdr, epoch).await {
                if !client_token.is_empty() && id.client_token.is_empty() {
                    id.client_token = client_token;
                    id.client_token_ttl_secs = client_token_ttl_secs;
                }
                return Ok(Some((id, cookie_hdr)));
            }
        }
    }

    Ok(None)
}

struct ZeroRenderRefreshGuard {
    inner: Option<(u16, Option<MicroHostJob>, Child)>,
}

impl ZeroRenderRefreshGuard {
    fn new(port: u16, job: Option<MicroHostJob>, child: Child) -> Self {
        Self {
            inner: Some((port, job, child)),
        }
    }

    fn teardown_blocking(port: u16, job: Option<MicroHostJob>, mut child: Child) {
        try_send_cdp_browser_close_sync(port, None);
        if let Some(j) = job {
            j.terminate();
            for _ in 0..12 {
                if j.active_processes() == Some(0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(j);
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    async fn teardown_async(mut self) {
        if let Some((port, job, child)) = self.inner.take() {
            let _ = tokio::task::spawn_blocking(move || {
                Self::teardown_blocking(port, job, child);
            })
            .await;
        }
    }
}

impl Drop for ZeroRenderRefreshGuard {
    fn drop(&mut self) {
        if let Some((port, mut job, child)) = self.inner.take() {
            if let Some(j) = job.take() {
                j.terminate();
                drop(j);
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || Self::teardown_blocking(port, None, child));
            } else {
                std::thread::spawn(move || Self::teardown_blocking(port, None, child));
            }
        }
    }
}

/// Self-healing zero-render Edge cookie/token refresh fallback invoked by `spotify_auth` ONLY if
/// Spotify rotates the Web Player TOTP scheme before dynamic bundle extraction catches up.
async fn zero_render_edge_refresh_once() -> Result<(SpotifyIdentity, Option<String>), String> {
    if !auth::has_saved_cookies() {
        return Err("未登录 Spotify 账号，跳过静默令牌刷新".to_string());
    }
    let Ok(_profile_guard) = LOGIN_PROFILE_LOCK.try_lock() else {
        return Err("Spotify 登录配置目录正在使用中，跳过静默令牌刷新".to_string());
    };
    let login_win_active = RUNTIME
        .lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "spotify_player::zero_render_edge_refresh_once.login_check",
        )
        .ok()
        .is_some_and(|mut g| {
            if let Some(ref mut lw) = g.login_win {
                if lw.is_alive() {
                    true
                } else {
                    g.login_win = None;
                    false
                }
            } else {
                false
            }
        });
    if login_win_active {
        return Err("Spotify 登录窗口正在运行，跳过静默令牌刷新".to_string());
    }

    let epoch = auth::current_cookie_epoch();
    let browser =
        find_chromium_browser().ok_or_else(|| "未找到 Edge/Chrome 进行静默令牌刷新".to_string())?;
    let port = allocate_local_port()?;
    let profile = spotify_login_profile_dir();

    let profile_for_reap = profile.clone();
    let _ = tokio::task::spawn_blocking(move || reap_stale_profile_processes(&profile_for_reap))
        .await;
    if auth::current_cookie_epoch() != epoch {
        return Err("Spotify 已退出登录，取消静默令牌刷新".to_string());
    }

    let args = build_edge_launch_args_for_mode(
        &profile,
        Some(port),
        "about:blank",
        SpotifyLaunchMode::ZeroRenderMicroAudio,
    );
    let refresh_job = MicroHostJob::create_kill_on_close();
    let mut cmd = Command::new(&browser);
    cmd.env_remove("__COMPAT_LAYER");
    for a in args {
        cmd.arg(a);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let child = cmd
        .spawn()
        .map_err(|e| format!("启动静默令牌刷新进程失败: {e}"))?;
    let job_assigned = refresh_job
        .as_ref()
        .is_some_and(|j| j.assign_raw_process_handle(child.as_raw_handle()));
    let refresh_guard = ZeroRenderRefreshGuard::new(
        port,
        if job_assigned { refresh_job } else { None },
        child,
    );

    let mut result = Err("静默刷新未捕获到已登录 Spotify 令牌".to_string());
    let deadline = Instant::now() + Duration::from_secs(9);
    let mut navigated = false;

    while Instant::now() < deadline {
        if auth::current_cookie_epoch() != epoch {
            result = Err("Spotify 已退出登录，中止静默令牌刷新".to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        if auth::current_cookie_epoch() != epoch {
            result = Err("Spotify 已退出登录，中止静默令牌刷新".to_string());
            break;
        }
        if !navigated {
            if let Ok(ws) = find_page_ws_url(port).await {
                if let Ok(mut cdp) = CdpConn::connect(&ws).await {
                    let _ = cdp.send("Page.enable", json!({}), 3).await;
                    let _ = cdp.send("Network.enable", json!({}), 3).await;
                    let hooked = cdp
                        .send(
                            "Page.addScriptToEvaluateOnNewDocument",
                            json!({ "source": LOGIN_CAPTURE_SCRIPT }),
                            3,
                        )
                        .await
                        .is_ok();
                    if hooked
                        && cdp
                            .send(
                                "Page.navigate",
                                json!({ "url": auth::SPOTIFY_WEB_ORIGIN }),
                                5,
                            )
                            .await
                            .is_ok()
                    {
                        navigated = true;
                    }
                }
            }
            continue;
        }
        // `allow_totp_cookie_import = false`: wait for browser's live `tokenObj` without
        // re-entering failing pure-Rust TOTP + JS scrape while `USER_RENEW_LOCK` is held!
        if let Ok(Some((id, cookies))) = try_harvest_cdp_login(port, epoch, false).await {
            if id.is_valid_user() {
                result = Ok((id, cookies));
                break;
            }
        }
    }

    refresh_guard.teardown_async().await;
    result
}

fn teardown_login_window_blocking(mut lw: LoginWindowState) {
    if lw.cdp_port != 0 {
        try_send_cdp_browser_close_sync(lw.cdp_port, lw.last_ws_url.as_deref());
    }
    let mut terminated_via_job = false;
    if let Some(job) = lw.job.take() {
        job.terminate();
        for _ in 0..16 {
            if job.active_processes() == Some(0) {
                terminated_via_job = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        drop(job);
    }
    if let Some(mut ch) = lw.child.take() {
        let mut exited = terminated_via_job;
        if !exited {
            for _ in 0..10 {
                if ch.try_wait().ok().flatten().is_some() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        if !exited {
            let _ = ch.kill();
            if let Some(pid) = lw.child_pid {
                terminate_process_tree(pid);
            }
        }
        let _ = ch.wait();
    } else if !terminated_via_job {
        if let Some(pid) = lw.child_pid {
            terminate_process_tree(pid);
        }
    }
}

fn close_login_window_sync() {
    let (lw_opt, st_snap) = RUNTIME
        .recover_poisoned_and_log("spotify_player::close_login_window_sync")
        .ok()
        .map(|mut g| {
            let lw = g.login_win.take();
            (lw, build_status_from_runtime(&g))
        })
        .unwrap_or((None, read_cached_status()));
    update_cached_status(&st_snap);
    if let Some(lw) = lw_opt {
        teardown_login_window_blocking(lw);
    }
}

fn apply_window_visibility(visible: bool) -> bool {
    let (target_pids, st_snap) = {
        let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "spotify_player::apply_window_visibility",
        ) else {
            return false;
        };
        let pids = if let Some(ref mut lw) = g.login_win {
            if !lw.is_alive() {
                g.login_win = None;
                None
            } else {
                lw.window_visible = visible;
                Some(lw.visible_pids())
            }
        } else {
            None
        };
        (pids, build_status_from_runtime(&g))
    };
    update_cached_status(&st_snap);
    let Some(pids) = target_pids else {
        wake_ui();
        return false;
    };
    let matched = hide_or_show_pids_windows(&pids, visible);
    wake_ui();
    matched
}

/// Non-blocking async window visibility helper offloading Win32 `EnumWindows` to `spawn_blocking`.
pub async fn set_window_visible_async(visible: bool) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || apply_window_visibility(visible))
        .await
        .map_err(|e| format!("切换 Spotify 窗口可见性任务失败: {e}"))
}

pub fn toggle_window_visibility() -> Result<bool, String> {
    let (pids, next_vis, st_snap) = {
        let mut g = RUNTIME
            .lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "spotify_player::toggle_window_visibility",
            )
            .map_err(|e| e.to_string())?;
        if let Some(ref mut lw) = g.login_win {
            if !lw.is_alive() {
                g.login_win = None;
            }
        }
        let Some(ref mut lw) = g.login_win else {
            return Err("当前未打开 Spotify 登录窗口（音频播放已在后台轻量无界面运行）".to_string());
        };
        let pids = lw.visible_pids();
        if pids.is_empty() {
            return Err("Spotify 登录窗口未就绪".to_string());
        }
        lw.window_visible = !lw.window_visible;
        let vis = lw.window_visible;
        (pids, vis, build_status_from_runtime(&g))
    };
    update_cached_status(&st_snap);
    let _ = hide_or_show_pids_windows(&pids, next_vis);
    wake_ui();
    Ok(next_vis)
}

/// Non-blocking async wrapper for `toggle_window_visibility`, offloading Win32 window enumeration
/// off the UI thread and Tokio async workers.
pub async fn toggle_window_visibility_async() -> Result<bool, String> {
    tokio::task::spawn_blocking(toggle_window_visibility)
        .await
        .map_err(|e| format!("切换 Spotify 窗口任务失败: {e}"))?
}

/// Zero-cost cached playback state snapshot (during playback, events are pushed over
/// localhost HTTP `/event` -> `wake_ui()`, with zero CDP polling!).
pub async fn poll_and_sync_state() -> Result<SmtcState, String> {
    let Ok(_lc) = LIFECYCLE_LOCK.try_lock() else {
        return Ok(get_playback_state());
    };
    Ok(get_playback_state())
}

fn reset_runtime_for_shutdown() -> (Option<LoginWindowState>, Option<Arc<MicroHostState>>) {
    let (lw_opt, host_opt, st_snap) = {
        let Ok(mut g) =
            RUNTIME.recover_poisoned_and_log("spotify_player::reset_runtime_for_shutdown")
        else {
            SPOTIFY_ACTIVE.store(false, Ordering::Release);
            return (None, None);
        };
        g.active_gen = g.active_gen.wrapping_add(1);
        g.load_seq = g.load_seq.wrapping_add(1);
        g.active_reaper_gen = g.active_reaper_gen.wrapping_add(1);
        g.is_playing_live = false;
        g.raw_pos_at = None;
        g.idle_since = None;
        g.last_state = SmtcState::default();
        g.pause_latch.reset();
        g.last_emitted_status_fp = None;
        g.last_error = None;
        SPOTIFY_ACTIVE.store(false, Ordering::Release);
        let lw = g.login_win.take();
        let host = g.micro_host.take();
        let st_snap = build_status_from_runtime(&g);
        (lw, host, st_snap)
    };
    update_cached_state(&SmtcState::default());
    update_cached_status(&st_snap);
    (lw_opt, host_opt)
}

/// Shuts down both the lightweight audio micro-host and any open login window cleanly
/// (synchronous path for `WM_DESTROY` exit).
pub fn shutdown() {
    bump_lifecycle_gen();
    let (lw_opt, host_opt) = reset_runtime_for_shutdown();
    if let Some(lw) = lw_opt {
        teardown_login_window_blocking(lw);
    }
    if let Some(host) = host_opt {
        crate::logger::info("spotify", "Shutting down Spotify micro-host");
        teardown_micro_host_instance(host);
    }
    wake_ui();
}

/// Non-blocking async shutdown for UI actions (never blocks the Win32 UI thread).
/// Bumps `LIFECYCLE_GEN` first so any in-flight startup cancels cleanly, then acquires
/// `LIFECYCLE_LOCK`, clears runtime state, and tears down Edge in `spawn_blocking`.
pub async fn shutdown_async() {
    bump_lifecycle_gen();
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    let (lw_opt, host_opt) = reset_runtime_for_shutdown();
    if lw_opt.is_some() || host_opt.is_some() {
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(lw) = lw_opt {
                teardown_login_window_blocking(lw);
            }
            if let Some(host) = host_opt {
                crate::logger::info("spotify", "Shutting down Spotify micro-host");
                teardown_micro_host_instance(host);
            }
        })
        .await;
    }
    wake_ui();
}

fn clear_logout_state() {
    spotify_api::logout_account();
    FREE_DOWNGRADE_LATCHED.store(false, Ordering::Release);
    if let Ok(mut s) = DENIED_HIGH_QUALITY_URIS.lock() {
        s.clear();
    }
    if let Ok(mut p) = PREFETCH_CACHE.lock() {
        p.clear();
    }
    let st_snap = RUNTIME
        .recover_poisoned_and_log("spotify_player::logout")
        .ok()
        .map(|mut g| {
            g.logged_in = false;
            g.captured_bearer_token = None;
            g.explicit_cred = None;
            g.queue.clear();
            g.queue_index = 0;
            g.saved_resume_pos_sec = 0.0;
            build_status_from_runtime(&g)
        });
    update_cached_queue(&[]);
    if let Some(st) = st_snap {
        update_cached_status(&st);
    }
    wake_ui();
}

fn wipe_login_profile_dir_blocking() {
    let profile_dir = spotify_login_profile_dir_readonly();
    let reaped = reap_stale_profile_processes(&profile_dir);
    if reaped > 0 {
        crate::logger::info(
            "spotify",
            &format!("Reaped {reaped} login browser process(es) before wiping spotify_edge_profile"),
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    if !profile_dir.exists() {
        return;
    }
    for attempt in 0..5u8 {
        match std::fs::remove_dir_all(&profile_dir) {
            Ok(()) => {
                crate::logger::info("spotify", "Wiped spotify_edge_profile on logout");
                return;
            }
            Err(_) if attempt < 4 => {
                if attempt == 1 {
                    let _ = reap_stale_profile_processes(&profile_dir);
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(err) => {
                // Fallback: remove cookie/session storage artifacts even if an unrelated cache file is locked.
                for rel in [
                    "Default/Network/Cookies",
                    "Default/Network/Cookies-journal",
                    "Default/Cookies",
                    "Default/Cookies-journal",
                    "Default/Local Storage",
                    "Default/Session Storage",
                    "Default/IndexedDB",
                ] {
                    let p = profile_dir.join(rel);
                    if p.is_dir() {
                        let _ = std::fs::remove_dir_all(&p);
                    } else if p.is_file() {
                        let _ = std::fs::remove_file(&p);
                    }
                }
                crate::logger::warn(
                    "spotify",
                    &format!("Partial wipe of spotify_edge_profile after retries: {err}"),
                );
            }
        }
    }
}

/// Logs out of Spotify completely: shuts down playback/login processes, clears DPAPI cookies
/// and `client-token`, wipes `spotify_edge_profile` so sessions cannot resurrect, resets
/// cached quality denials, and clears runtime state.
pub fn logout() {
    shutdown();
    clear_logout_state();
    wipe_login_profile_dir_blocking();
}

/// Non-blocking async variant of `logout()` for UI actions.
pub async fn logout_async() {
    bump_lifecycle_gen();
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    let (lw_opt, host_opt) = reset_runtime_for_shutdown();
    // Bump `COOKIE_EPOCH` & clear DPAPI vault / client-token first so any concurrent
    // `zero_render_edge_refresh_once()` aborts promptly and releases `LOGIN_PROFILE_LOCK`.
    clear_logout_state();
    let _login_profile_guard = LOGIN_PROFILE_LOCK.lock().await;
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(lw) = lw_opt {
            teardown_login_window_blocking(lw);
        }
        if let Some(host) = host_opt {
            crate::logger::info("spotify", "Shutting down Spotify micro-host");
            teardown_micro_host_instance(host);
        }
        wipe_login_profile_dir_blocking();
    })
    .await;
    wake_ui();
}

// ============================================================================
// Minimal Local Loopback CDP WebSocket Client (Used ONLY for One-Time Login)
// ============================================================================

async fn find_page_ws_url(port: u16) -> Result<String, String> {
    let url = format!("http://127.0.0.1:{port}/json");
    let resp = CDP_LOCAL_HTTP
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Spotify 登录 CDP 端口不可达: {e}"))?;
    let tabs: Vec<Value> = resp
        .json()
        .await
        .map_err(|e| format!("解析 CDP 页面列表失败: {e}"))?;
    for tab in &tabs {
        if tab.get("type").and_then(Value::as_str) == Some("page") {
            let turl = tab.get("url").and_then(Value::as_str).unwrap_or("");
            if turl.contains("spotify.com") || turl == "about:blank" {
                if let Some(ws) = tab.get("webSocketDebuggerUrl").and_then(Value::as_str) {
                    return Ok(ws.to_string());
                }
            }
        }
    }
    for tab in &tabs {
        if tab.get("type").and_then(Value::as_str) == Some("page") {
            if let Some(ws) = tab.get("webSocketDebuggerUrl").and_then(Value::as_str) {
                return Ok(ws.to_string());
            }
        }
    }
    Err("未找到已打开的登录页面标签".to_string())
}

struct CdpConn {
    reader: tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl CdpConn {
    async fn connect(ws_url: &str) -> Result<Self, String> {
        let stripped = ws_url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("无效 CDP WS 地址: {ws_url}"))?;
        let (host_port, path) = stripped
            .split_once('/')
            .ok_or_else(|| "无效 CDP WS 路径".to_string())?;
        let mut stream =
            tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(host_port))
                .await
                .map_err(|_| "连接 CDP 超时".to_string())?
                .map_err(|e| format!("连接 CDP 失败: {e}"))?;
        let _ = stream.set_nodelay(true);

        let ws_key = general_purpose::STANDARD.encode(b"amlight-sp-auth!");
        let req = format!(
            "GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        tokio::time::timeout(CDP_WRITE_TIMEOUT, stream.write_all(req.as_bytes()))
            .await
            .map_err(|_| CDP_WRITE_TIMEOUT_ERR.to_string())?
            .map_err(|e| format!("CDP 握手发送失败: {e}"))?;

        let (read_half, writer) = stream.into_split();
        let mut reader = tokio::io::BufReader::with_capacity(2048, read_half);
        let mut hdr_buf = Vec::with_capacity(512);
        loop {
            let mut line = Vec::with_capacity(128);
            let n = tokio::time::timeout(
                Duration::from_secs(3),
                reader.read_until(b'\n', &mut line),
            )
            .await
            .map_err(|_| "CDP 握手读取超时".to_string())?
            .map_err(|e| format!("CDP 握手读取失败: {e}"))?;
            if n == 0 {
                break;
            }
            hdr_buf.extend_from_slice(&line);
            if hdr_buf.ends_with(b"\r\n\r\n") || hdr_buf.len() > 8192 {
                break;
            }
        }
        if !String::from_utf8_lossy(&hdr_buf).contains("101") {
            return Err("CDP WebSocket 握手被拒绝".to_string());
        }
        Ok(Self { reader, writer })
    }

    async fn send(&mut self, method: &str, params: Value, timeout_sec: u64) -> Result<Value, String> {
        let id = CDP_CMD_ID.fetch_add(1, Ordering::Relaxed);
        let payload = json!({ "id": id, "method": method, "params": params }).to_string();
        tokio::time::timeout(
            CDP_WRITE_TIMEOUT,
            ws_write_frame(&mut self.writer, 0x81, payload.as_bytes()),
        )
        .await
        .map_err(|_| CDP_WRITE_TIMEOUT_ERR.to_string())??;

        let deadline = Instant::now() + Duration::from_secs(timeout_sec);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!("CDP 命令超时 ({method})"));
            }
            let txt = tokio::time::timeout(
                rem,
                ws_read_text(&mut self.reader, &mut self.writer),
            )
            .await
            .map_err(|_| format!("CDP 响应超时 ({method})"))??;
            let Ok(resp) = serde_json::from_str::<Value>(&txt) else {
                continue;
            };
            if resp.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = resp.pointer("/error/message").and_then(Value::as_str) {
                return Err(format!("CDP 错误: {err}"));
            }
            return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// Builds a masked client-to-server RFC 6455 WebSocket frame.
fn build_masked_ws_frame(first_byte: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x37u8, 0xFA, 0x21, 0x9C];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(first_byte);
    let n = payload.len();
    if n < 126 {
        frame.push(0x80 | (n as u8));
    } else if n < 65536 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(n as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    frame
}

async fn ws_write_frame_with_timeout<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    first_byte: u8,
    payload: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let frame = build_masked_ws_frame(first_byte, payload);
    tokio::time::timeout(timeout, stream.write_all(&frame))
        .await
        .map_err(|_| CDP_WRITE_TIMEOUT_ERR.to_string())?
        .map_err(|e| format!("CDP 发送失败: {e}"))
}

async fn ws_write_frame<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    first_byte: u8,
    payload: &[u8],
) -> Result<(), String> {
    ws_write_frame_with_timeout(stream, first_byte, payload, CDP_WRITE_TIMEOUT).await
}

const MAX_CDP_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CDP_VERSION_RESPONSE_BYTES: u64 = 65_536;

async fn ws_read_text<R, W>(reader: &mut R, writer: &mut W) -> Result<String, String>
where
    R: AsyncReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    let mut acc = Vec::new();
    loop {
        let mut hdr = [0u8; 2];
        reader
            .read_exact(&mut hdr)
            .await
            .map_err(|e| format!("CDP 帧头读取失败: {e}"))?;
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let mut len = (hdr[1] & 0x7F) as u64;
        if len == 126 {
            let mut ext = [0u8; 2];
            reader
                .read_exact(&mut ext)
                .await
                .map_err(|e| format!("CDP 长度读取失败: {e}"))?;
            len = u16::from_be_bytes(ext) as u64;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            reader
                .read_exact(&mut ext)
                .await
                .map_err(|e| format!("CDP 长度读取失败: {e}"))?;
            len = u64::from_be_bytes(ext);
        }
        let mut mask_key = [0u8; 4];
        if masked {
            reader
                .read_exact(&mut mask_key)
                .await
                .map_err(|e| format!("CDP 掩码读取失败: {e}"))?;
        }
        // Reject abnormally large single frames AND aggregate fragmented messages > 16 MiB.
        if len > MAX_CDP_WS_MESSAGE_BYTES as u64 {
            return Err("CDP 帧超过 16 MiB 上限".to_string());
        }
        if !matches!(opcode, 0x8 | 0x9 | 0xA)
            && acc.len().saturating_add(len as usize) > MAX_CDP_WS_MESSAGE_BYTES
        {
            return Err("CDP 消息总长度超过 16 MiB 上限".to_string());
        }
        let mut buf = vec![0u8; len as usize];
        if !buf.is_empty() {
            reader
                .read_exact(&mut buf)
                .await
                .map_err(|e| format!("CDP 载荷读取失败: {e}"))?;
        }
        if masked {
            for (i, b) in buf.iter_mut().enumerate() {
                *b ^= mask_key[i & 3];
            }
        }
        match opcode {
            0x8 => return Err("CDP 连接已关闭".to_string()),
            0x9 => {
                ws_write_frame(writer, 0x8A, &buf).await?;
                continue;
            }
            0xA => continue,
            _ => {
                acc.extend_from_slice(&buf);
                if fin {
                    return Ok(String::from_utf8_lossy(&acc).to_string());
                }
            }
        }
    }
}

fn try_send_cdp_browser_close_sync(port: u16, fallback_ws_url: Option<&str>) {
    let ws_url = fetch_browser_ws_url_sync(port).or_else(|| fallback_ws_url.map(str::to_string));
    let Some(ws) = ws_url else {
        return;
    };
    let Some(stripped) = ws.strip_prefix("ws://") else {
        return;
    };
    let Some((host_port, path)) = stripped.split_once('/') else {
        return;
    };
    let Ok(addr) = host_port.parse::<SocketAddr>() else {
        return;
    };
    let Ok(mut stream) = StdTcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));

    let ws_key = general_purpose::STANDARD.encode(b"amlight-sp-quit!");
    let req = format!(
        "GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return;
    }
    let mut hdr_buf = [0u8; 1024];
    let n = stream.read(&mut hdr_buf).unwrap_or(0);
    if n == 0 || !String::from_utf8_lossy(&hdr_buf[..n]).contains("101") {
        return;
    }
    let close_cmd = r#"{"id":999999,"method":"Browser.close","params":{}}"#;
    let frame = build_masked_ws_frame(0x81, close_cmd.as_bytes());
    let _ = stream.write_all(&frame);
    let _ = stream.flush();
}

fn fetch_browser_ws_url_sync(port: u16) -> Option<String> {
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut stream = StdTcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let req = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut resp = Vec::with_capacity(1024);
    let _ = stream
        .take(MAX_CDP_VERSION_RESPONSE_BYTES)
        .read_to_end(&mut resp);
    let txt = String::from_utf8_lossy(&resp);
    let (_, body) = txt.split_once("\r\n\r\n")?;
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Parses `"mm:ss"` or `"hh:mm:ss"` strings into seconds.
pub fn parse_clock_time_sec(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            let m = parts[0].trim().parse::<u64>().ok()?;
            let sec = parts[1].trim().parse::<u64>().ok()?;
            Some((m * 60 + sec) as f64)
        }
        3 => {
            let h = parts[0].trim().parse::<u64>().ok()?;
            let m = parts[1].trim().parse::<u64>().ok()?;
            let sec = parts[2].trim().parse::<u64>().ok()?;
            Some((h * 3600 + m * 60 + sec) as f64)
        }
        _ => None,
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_media_playlist_parser_handles_map_byteranges_and_widevine_key() {
        let sample_m3u8 = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:6
#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI="data:text/plain;base64,AAAAPnBzc2gAAAAA7e+LqXnWSs6jyCfc1R0h7QAAAB4iFnNwb3RpZnktZmlsZS1pZC10ZXN0SG9sZGVy",KEYFORMAT="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"
#EXT-X-MAP:URI="https://audio-ak-spotify-com.akamaized.net/audio/0123456789abcdef?token=sig1",BYTERANGE="1024@0"
#EXTINF:5.500,
#EXT-X-BYTERANGE:16384@1024
https://audio-ak-spotify-com.akamaized.net/audio/0123456789abcdef?token=sig1
#EXTINF:5.250,
#EXT-X-BYTERANGE:20480
https://audio-ak-spotify-com.akamaized.net/audio/0123456789abcdef?token=sig1
#EXT-X-ENDLIST
"#;
        let parsed = parse_hls_media_playlist(sample_m3u8, None).expect("parse hls");
        assert_eq!(
            parsed.init_url.as_deref(),
            Some("https://audio-ak-spotify-com.akamaized.net/audio/0123456789abcdef?token=sig1")
        );
        assert_eq!(parsed.init_byte_range, Some((0, 1023)));
        assert!(parsed.pssh_base64.is_some());
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].byte_range, Some((1024, 17407)));
        assert!((parsed.segments[0].start_sec - 0.0).abs() < 1e-6);
        assert!((parsed.segments[0].duration_sec - 5.5).abs() < 1e-6);
        // Second segment omitted `@offset`, so it continues at 17408..=37887 per RFC 8216.
        assert_eq!(parsed.segments[1].byte_range, Some((17408, 37887)));
        assert!((parsed.segments[1].start_sec - 5.5).abs() < 1e-6);
        assert!((parsed.total_duration_sec - 10.75).abs() < 1e-6);
    }

    #[test]
    fn segment_cache_key_ignores_daily_cdn_query_signatures() {
        let u1 = "https://cdn-a.spotifycdn.com/audio/abcdef1234567890?__token__=exp=1700000000~hmac=aaa";
        let u2 = "https://cdn-b.spotifycdn.com/audio/abcdef1234567890?__token__=exp=1700099999~hmac=bbb";
        let k1 = segment_cache_key(u1, Some((1024, 17407)));
        let k2 = segment_cache_key(u2, Some((1024, 17407)));
        let k3 = segment_cache_key(u1, Some((17408, 37887)));
        assert_eq!(k1, k2, "different CDN hosts/signatures with same path & range must share cache key");
        assert_ne!(k1, k3, "different byte ranges must produce distinct cache keys");
        assert_eq!(k1.len(), 32);
    }

    #[test]
    fn launch_args_preserve_widevine_and_isolate_profiles() {
        let audio_prof = PathBuf::from(r"C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile");
        let zero_render = build_edge_launch_args_for_mode(
            &audio_prof,
            None,
            "http://127.0.0.1:45678/#k=abc",
            SpotifyLaunchMode::ZeroRenderMicroAudio,
        );
        assert!(zero_render.iter().any(|a| a == "--headless=new"));
        assert!(zero_render.iter().any(|a| a == "--disable-gpu"));
        assert!(!zero_render.iter().any(|a| a.contains("--disable-component-update")));
        assert!(zero_render.iter().any(|a| a.contains("spotify_audio_profile")));

        let login = build_edge_launch_args_for_mode(
            &audio_prof,
            Some(54321),
            "about:blank",
            SpotifyLaunchMode::InteractiveLogin,
        );
        assert!(!login.iter().any(|a| a == "--headless=new"));
        assert!(login.iter().any(|a| a == "--remote-debugging-port=54321"));
        assert!(login.iter().any(|a| a == "--app=about:blank"));
    }

    #[test]
    fn pause_latch_holds_extrapolated_position_and_clears_on_seek_resume_or_track_change() {
        let mut latch = SpotifyPauseLatch::default();
        let make_state = |id: &str, status: &str, pos: f64| SmtcState {
            active: true,
            title: format!("Track {id}"),
            artist: "Artist".to_string(),
            status: status.to_string(),
            position_sec: pos,
            duration_sec: 210.0,
            adam_id: Some(id.to_string()),
            backend_mode: "spotify".to_string(),
            ..SmtcState::default()
        };

        let mut s_play = make_state("sp:aaa", "Playing", 42.8);
        latch.apply(&mut s_play);
        assert!((s_play.position_sec - 42.8).abs() < 1e-9);

        let mut s_pause1 = make_state("sp:aaa", "Paused", 41.0);
        latch.apply(&mut s_pause1);
        assert!((s_pause1.position_sec - 42.8).abs() < 1e-9);

        let mut s_seek_back = make_state("sp:aaa", "Paused", 20.0);
        latch.apply(&mut s_seek_back);
        assert!((s_seek_back.position_sec - 20.0).abs() < 1e-9);

        let mut s_new_track = make_state("sp:bbb", "Paused", 0.5);
        latch.apply(&mut s_new_track);
        assert!((s_new_track.position_sec - 0.5).abs() < 1e-9);
    }

    #[test]
    fn parse_clock_time_variants() {
        assert_eq!(parse_clock_time_sec("0:42"), Some(42.0));
        assert_eq!(parse_clock_time_sec("3:33"), Some(213.0));
        assert_eq!(parse_clock_time_sec("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock_time_sec("invalid"), None);
    }

    #[test]
    fn hls_parser_handles_relative_urls_and_rejects_empty_playlist() {
        let rel = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4.0,\nseg0.m4s\n#EXTINF:4.5,\nseg1.m4s\n";
        let parsed = parse_hls_media_playlist(rel, Some("https://cdn.example.com/tracks/1/audio.m3u8"))
            .expect("relative m3u8");
        assert_eq!(
            parsed.init_url.as_deref(),
            Some("https://cdn.example.com/tracks/1/init.mp4")
        );
        assert_eq!(parsed.segments[0].url, "https://cdn.example.com/tracks/1/seg0.m4s");
        assert_eq!(parsed.segments[1].url, "https://cdn.example.com/tracks/1/seg1.m4s");
        assert!(parsed.segments[0].byte_range.is_none());
        assert!((parsed.total_duration_sec - 8.5).abs() < 1e-6);

        assert!(parse_hls_media_playlist("#EXTM3U\n#EXT-X-ENDLIST\n", None).is_err());
    }

    #[test]
    fn media_cache_lru_pruner_evicts_oldest_files_to_target() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_sp_cache_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create temp cache dir");

        let p1 = tmp_dir.join("a.seg");
        let p2 = tmp_dir.join("b.seg");
        let p3 = tmp_dir.join("c.seg");
        let stale_tmp = tmp_dir.join("leftover.tmp");
        std::fs::write(&p1, vec![1u8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&p2, vec![2u8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&p3, vec![3u8; 60]).unwrap();
        std::fs::write(&stale_tmp, b"partial").unwrap();

        let removed = prune_media_cache_dir(&tmp_dir, 150, 100);
        assert!(removed >= 3, "must remove .tmp + 2 oldest segments");
        assert!(!stale_tmp.exists());
        assert!(!p1.exists());
        assert!(!p2.exists());
        assert!(p3.exists());
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn csprng_auth_key_is_64_hex_and_unique() {
        let k1 = generate_auth_key_64().expect("csprng key 1");
        let k2 = generate_auth_key_64().expect("csprng key 2");
        assert_eq!(k1.len(), 64);
        assert_eq!(k2.len(), 64);
        assert!(k1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(k2.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(k1, k2);
    }

    #[test]
    fn micro_player_html_allows_seek_when_mediasource_ended() {
        assert!(
            !MICRO_PLAYER_HTML.contains("ms.readyState !== 'open'"),
            "pump() must allow readyState === 'ended' so seeking back re-opens MediaSource"
        );
        assert!(MICRO_PLAYER_HTML.contains("ms.readyState === 'closed'"));
        assert!(MICRO_PLAYER_HTML.contains("cur.sb && cur.ms && cur.ms.readyState === 'open'"));
    }

    #[test]
    fn micro_http_server_rejects_oversized_body_with_413_and_closes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let (stop_tx, stop_rx) = watch::channel(false);
            let auth_key = generate_auth_key_64().expect("key");
            let host = Arc::new(MicroHostState {
                server_port: port,
                auth_key: auth_key.clone(),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx.clone()),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(false),
                eme_status: AtomicU8::new(0),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(monotonic_now_ms()),
                gens: Mutex::new(HashMap::new()),
            });

            let srv = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    handle_micro_http_connection(stream, host, stop_rx).await;
                }
            });

            let mut client = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            let req = format!(
                "POST /event HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-AMLight-Key: {auth_key}\r\nContent-Length: 3000000\r\n\r\n"
            );
            client.write_all(req.as_bytes()).await.expect("write");
            let mut resp = Vec::new();
            client.read_to_end(&mut resp).await.expect("read");
            let resp_str = String::from_utf8_lossy(&resp);
            assert!(
                resp_str.starts_with("HTTP/1.1 413 Payload Too Large"),
                "unexpected response: {resp_str}"
            );
            assert!(resp_str.contains("Connection: close"));
            let _ = stop_tx.send(true);
            let _ = srv.await;
        });
    }

    #[test]
    fn micro_host_liveness_survives_relaunch_trampoline_and_detects_dead_job() {
        // Relaunched Edge: initial launcher PID exited, but Job Object has 9 processes & `/commands` is open.
        assert!(evaluate_micro_host_liveness(true, Some(9), 1, 15_000));
        // Brief turnaround gap between 20s `/commands` polls while Job is alive.
        assert!(evaluate_micro_host_liveness(true, Some(9), 0, 250));
        // External termination: Job Object has 0 active processes -> dead immediately even if recently active!
        assert!(!evaluate_micro_host_liveness(true, Some(0), 0, 50));
        assert!(!evaluate_micro_host_liveness(true, Some(0), 1, 50));
        // Hung/closed page: no active `/commands` poll and silent beyond grace window.
        assert!(!evaluate_micro_host_liveness(true, Some(2), 0, 12_000));
        // Not yet ready.
        assert!(!evaluate_micro_host_liveness(false, Some(5), 1, 0));
    }

    #[test]
    fn matches_profile_cmdline_exact_match_and_rejects_sibling_profiles() {
        let audio_dir = PathBuf::from(r"C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile");
        let space_dir = PathBuf::from(r"C:\Users\John Doe\AppData\Local\AMLight\spotify_audio_profile");
        let quoted = r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --headless=new --user-data-dir="C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile" --disable-gpu"#;
        let whole_arg_quoted_spaces = r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" "--user-data-dir=C:\Users\John Doe\AppData\Local\AMLight\spotify_audio_profile" --disable-gpu"#;
        let value_quoted_spaces = r#"msedge.exe --user-data-dir="C:\Users\John Doe\AppData\Local\AMLight\spotify_audio_profile" --disable-gpu"#;
        let unquoted = r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --type=crashpad-handler --user-data-dir=C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile /prefetch:4"#;
        let trailing_slash = r#"msedge.exe --user-data-dir="c:/users/test/appdata/local/amlight/spotify_audio_profile/""#;
        let sibling_login = r#"msedge.exe --user-data-dir="C:\Users\Test\AppData\Local\AMLight\spotify_edge_profile""#;
        let prefix_collision = r#"msedge.exe --user-data-dir="C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile_v2""#;
        let quote_suffix_collision = r#"msedge.exe --user-data-dir="C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile"suffix"#;
        let bad_flag_prefix = r#"msedge.exe foo--user-data-dir="C:\Users\Test\AppData\Local\AMLight\spotify_audio_profile""#;
        let user_browser = r#"msedge.exe --user-data-dir="C:\Users\Test\AppData\Local\Microsoft\Edge\User Data""#;

        assert!(matches_profile_cmdline(quoted, &audio_dir));
        assert!(matches_profile_cmdline(whole_arg_quoted_spaces, &space_dir));
        assert!(matches_profile_cmdline(value_quoted_spaces, &space_dir));
        assert!(matches_profile_cmdline(unquoted, &audio_dir));
        assert!(matches_profile_cmdline(trailing_slash, &audio_dir));
        assert!(!matches_profile_cmdline(sibling_login, &audio_dir));
        assert!(!matches_profile_cmdline(prefix_collision, &audio_dir));
        assert!(!matches_profile_cmdline(quote_suffix_collision, &audio_dir));
        assert!(!matches_profile_cmdline(bad_flag_prefix, &audio_dir));
        assert!(!matches_profile_cmdline(user_browser, &audio_dir));
    }

    #[test]
    fn select_mp4_audio_candidate_handles_downgrade_kbps_normalization_and_128k_pref() {
        let manifest_val = json!({
            "file_ids_mp4": [
                { "bitrate": 96000,  "file_id": "00000000000000000000000000000096", "track_type": "AUDIO" },
                { "bitrate": 128000, "file_id": "00000000000000000000000000000128", "track_type": "AUDIO" },
                { "bitrate": 256000, "file_id": "00000000000000000000000000000256", "track_type": "AUDIO" }
            ]
        });
        let map = manifest_val.as_object().unwrap();
        let hi = select_mp4_audio_candidate(map, true).expect("high candidate");
        assert_eq!(hi.0, 256_000);
        assert_eq!(hi.1, "00000000000000000000000000000256");
        assert!(hi.2, "256k must advertise lower fallback when 128k exists");

        let std = select_mp4_audio_candidate(map, false).expect("std candidate");
        assert_eq!(std.0, 128_000, "Standard128 must prefer 128k over 96k");
        assert_eq!(std.1, "00000000000000000000000000000128");
        assert!(!std.2, "downgraded tier must not trigger infinite downgrade");

        // Handle kbps-unit bitrate and file_type inference.
        let kbps_manifest = json!({
            "file_ids_mp4": [
                { "bitrate": 128, "file_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
                { "file_type": "MP4_256", "file_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" }
            ]
        });
        let hi2 = select_mp4_audio_candidate(kbps_manifest.as_object().unwrap(), true).unwrap();
        assert_eq!(hi2.0, 256_000);
        assert!(hi2.2);
        let std2 = select_mp4_audio_candidate(kbps_manifest.as_object().unwrap(), false).unwrap();
        assert_eq!(std2.0, 128_000);

        // Single 256k-only manifest MUST NOT advertise lower fallback (prevents infinite 403 reload loop!).
        let single_high_only = json!({
            "file_ids_mp4": [
                { "bitrate": 256000, "file_id": "cccccccccccccccccccccccccccccccc" }
            ]
        });
        let only_hi =
            select_mp4_audio_candidate(single_high_only.as_object().unwrap(), true).unwrap();
        assert_eq!(only_hi.0, 256_000);
        assert!(!only_hi.2, "single 256k stream must report has_lower_fallback = false");
        let only_std =
            select_mp4_audio_candidate(single_high_only.as_object().unwrap(), false).unwrap();
        assert_eq!(only_std.0, 256_000);
        assert!(!only_std.2);

        // Fallback to `file_ids_mp4_dual` when `file_ids_mp4` only offers 256k:
        // both `allow_high = true` (detects fallback!) and `allow_high = false` (picks 128k dual!).
        let dual_fallback = json!({
            "file_ids_mp4": [
                { "bitrate": 256000, "file_id": "dddddddddddddddddddddddddddddddd" }
            ],
            "file_ids_mp4_dual": [
                { "bitrate": 128000, "file_id": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee" }
            ]
        });
        let hi_dual =
            select_mp4_audio_candidate(dual_fallback.as_object().unwrap(), true).unwrap();
        assert_eq!(hi_dual.0, 256_000);
        assert_eq!(hi_dual.1, "dddddddddddddddddddddddddddddddd");
        assert!(hi_dual.2, "must detect lower 128k fallback available in file_ids_mp4_dual");
        let chosen_dual =
            select_mp4_audio_candidate(dual_fallback.as_object().unwrap(), false).unwrap();
        assert_eq!(chosen_dual.0, 128_000);
        assert_eq!(chosen_dual.1, "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee");
        assert!(!chosen_dual.2);

        // Free downgrade trigger fires strictly once per generation and never when `has_lower_fallback` is false.
        let flag = AtomicBool::new(false);
        assert!(!should_trigger_free_downgrade(403, false, &flag));
        assert!(!should_trigger_free_downgrade(401, true, &flag));
        assert!(should_trigger_free_downgrade(403, true, &flag));
        assert!(!should_trigger_free_downgrade(403, true, &flag), "duplicate 403 on same gen must not retrigger");
    }

    #[test]
    fn hls_parser_handles_implicit_byterange_across_rotated_cdn_query_tokens() {
        let m3u8 = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MAP:URI="https://cdn-a.spotifycdn.com/audio/abcdef0123456789?__token__=sig0",BYTERANGE="1352@0"
#EXTINF:10.018,
#EXT-X-BYTERANGE:323734
https://cdn-a.spotifycdn.com/audio/abcdef0123456789?__token__=sig1
#EXTINF:9.985,
#EXT-X-BYTERANGE:324967
https://cdn-a.spotifycdn.com/audio/abcdef0123456789?__token__=sig2
#EXT-X-ENDLIST
"#;
        let parsed = parse_hls_media_playlist(m3u8, None).expect("parse rotated query m3u8");
        assert_eq!(parsed.init_byte_range, Some((0, 1351)));
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].byte_range, Some((1352, 325085)));
        assert_eq!(parsed.segments[1].byte_range, Some((325086, 650052)));
    }

    #[test]
    fn micro_player_html_hardens_eme_dedup_pump_abort_and_shutdown() {
        assert!(MICRO_PLAYER_HTML.contains("requestedInitKeys"));
        assert!(MICRO_PLAYER_HTML.contains("normalizeWidevinePsshBox"));
        assert!(MICRO_PLAYER_HTML.contains("keystatuseschange"));
        assert!(MICRO_PLAYER_HTML.contains("const myAbort = session.abort;"));
        assert!(MICRO_PLAYER_HTML.contains("QuotaExceededError"));
        assert!(MICRO_PLAYER_HTML.contains("cmd.op === 'shutdown'"));
        assert!(!MICRO_PLAYER_HTML.contains("session.licenseRequested = true"));
    }

    #[test]
    fn micro_http_server_tracks_active_command_poll_and_handles_favicon_cleanly() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let (stop_tx, stop_rx) = watch::channel(false);
            let auth_key = generate_auth_key_64().expect("key");
            let host = Arc::new(MicroHostState {
                server_port: port,
                auth_key: auth_key.clone(),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx.clone()),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(true),
                eme_status: AtomicU8::new(1),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(0),
                gens: Mutex::new(HashMap::new()),
            });

            let host_srv = host.clone();
            let srv = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    handle_micro_http_connection(stream, host_srv, stop_rx).await;
                }
            });

            let mut client = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");

            // 1. `/favicon.ico` returns 204 without closing keep-alive connection.
            let fav_req = format!("GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
            client.write_all(fav_req.as_bytes()).await.expect("write fav");
            let mut buf = [0u8; 256];
            let n = client.read(&mut buf).await.expect("read fav");
            let fav_resp = String::from_utf8_lossy(&buf[..n]);
            assert!(fav_resp.starts_with("HTTP/1.1 204 No Content"), "got: {fav_resp}");

            // 2. `/commands` long-poll keeps `active_command_polls == 1` and `is_process_alive() == true`
            //    even when `child` is None (simulating compat-layer launcher exit!).
            let cmd_req = format!(
                "GET /commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-AMLight-Key: {auth_key}\r\nConnection: close\r\n\r\n"
            );
            client.write_all(cmd_req.as_bytes()).await.expect("write cmd");
            for _ in 0..30 {
                if host.active_command_polls.load(Ordering::Acquire) == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(host.active_command_polls.load(Ordering::Acquire), 1);
            assert!(
                host.is_process_alive(),
                "active /commands long-poll must keep micro-host alive after launcher exit"
            );

            // Push a command to release the long-poll cleanly.
            host.push_command(json!({ "op": "volume", "val": 0.5 }));
            let mut cmd_resp_bytes = Vec::new();
            client
                .read_to_end(&mut cmd_resp_bytes)
                .await
                .expect("read cmd");
            let cmd_resp = String::from_utf8_lossy(&cmd_resp_bytes);
            assert!(cmd_resp.starts_with("HTTP/1.1 200 OK"), "got: {cmd_resp}");
            assert!(cmd_resp.contains("\"op\":\"volume\""));

            let _ = stop_tx.send(true);
            let _ = srv.await;
            assert_eq!(host.active_command_polls.load(Ordering::Acquire), 0);
        });
    }

    #[test]
    fn micro_host_job_object_creates_and_queries_cleanly() {
        let job = MicroHostJob::create_kill_on_close().expect("create Windows Job Object");
        assert_eq!(job.active_processes(), Some(0));
        assert!(job.process_ids().is_empty());
        job.terminate();
    }

    #[test]
    fn win32_job_and_cmdline_abi_layouts_and_self_query_are_sound() {
        assert_eq!(std::mem::size_of::<WinIoCounters>(), 48);
        assert_eq!(std::mem::size_of::<WinJobBasicAccountingInfo>(), 48);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<WinJobBasicLimitInfo>(), 64);
            assert_eq!(std::mem::size_of::<WinJobExtendedLimitInfo>(), 144);
            assert_eq!(std::mem::size_of::<WinJobProcessIdList>(), 8 + 64 * 8);
            assert_eq!(std::mem::size_of::<WinProcessEntry32W>(), 568);
            assert_eq!(std::mem::size_of::<WinUnicodeString>(), 16);
        }
        let self_cmd = query_process_cmdline_by_pid(std::process::id())
            .expect("query_process_cmdline_by_pid on current test process");
        assert!(
            !self_cmd.trim().is_empty(),
            "current process command line must be non-empty"
        );
    }

    #[test]
    fn lifecycle_gen_job_object_and_poll_skip_guards_work() {
        let job = MicroHostJob::create_kill_on_close()
            .expect("Spotify Win32 Job Object must initialize cleanly");
        assert_eq!(job.active_processes(), Some(0));
        drop(job);

        assert!(collect_process_tree_pids(std::process::id()).contains(&std::process::id()));
        assert!(collect_process_tree_pids(0).is_empty());

        let gen_before = current_lifecycle_gen();
        assert!(!is_lifecycle_gen_cancelled(gen_before, gen_before));
        let gen_after = bump_lifecycle_gen();
        assert!(gen_after > gen_before);
        assert!(is_lifecycle_gen_cancelled(gen_before, gen_after));
        assert!(lifecycle_cancelled(gen_before));

        // Verify poll_and_sync_state skips probing an invalid port while LIFECYCLE_LOCK is held
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let guard = LIFECYCLE_LOCK.lock().await;
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::sp_poll_skip.setup")
                    .unwrap();
                g.login_win = Some(LoginWindowState {
                    child: None,
                    child_pid: None,
                    job: None,
                    cdp_port: 1, // intentionally invalid unbound port
                    last_ws_url: None,
                    window_visible: false,
                });
                g.last_state = SmtcState {
                    title: "Cached Spotify Track".to_string(),
                    status: "Paused".to_string(),
                    ..SmtcState::default()
                };
            }
            let st = poll_and_sync_state()
                .await
                .expect("poll must skip while LIFECYCLE_LOCK is held");
            assert_eq!(st.title, "Cached Spotify Track");
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::sp_poll_skip.cleanup")
                    .unwrap();
                *g = SpotifyRuntime::default();
            }
            drop(guard);
        });
    }

    #[test]
    fn hot_ui_reads_use_try_lock_with_cached_fallback_without_blocking() {
        let seeded_track = AgentTrackInput {
            id: "sp:4cOdK2wGLETKBW3PvgPWqT".to_string(),
            name: "Never Gonna Give You Up".to_string(),
            ..AgentTrackInput::default()
        };
        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_hot_reads.seed")
                .unwrap();
            g.login_win = Some(LoginWindowState {
                child: None,
                child_pid: None,
                job: None,
                cdp_port: 9333,
                last_ws_url: None,
                window_visible: false,
            });
            g.logged_in = true;
            g.last_state = SmtcState {
                title: "Spotify Cached Song".to_string(),
                status: "Playing".to_string(),
                ..SmtcState::default()
            };
            g.queue = vec![seeded_track];
        }
        assert_eq!(get_playback_state().title, "Spotify Cached Song");
        assert_eq!(get_queue_tracks().len(), 1);
        assert!(get_status().running);

        let (locked_tx, locked_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let holder = std::thread::spawn(move || {
            let _g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_hot_reads.holder")
                .unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let started = Instant::now();
        assert_eq!(get_playback_state().title, "Spotify Cached Song");
        assert_eq!(get_queue_tracks().len(), 1);
        assert!(get_status().running);
        assert!(take_status_if_changed().is_none());
        assert!(
            started.elapsed() < Duration::from_millis(80),
            "Spotify UI hot reads must never block while RUNTIME is contended"
        );

        let _ = release_tx.send(());
        holder.join().unwrap();

        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_hot_reads.cleanup")
                .unwrap();
            *g = SpotifyRuntime::default();
        }
        update_cached_state(&SmtcState::default());
        update_cached_status(&SpotifyWebStatus::default());
        update_cached_queue(&[]);
    }

    #[test]
    fn ws_write_frame_times_out_on_stalled_writer() {
        struct PendingWriter;
        impl tokio::io::AsyncWrite for PendingWriter {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Pending
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Pending
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Pending
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let mut w = PendingWriter;
            let err = ws_write_frame_with_timeout(&mut w, 0x81, b"ping", Duration::from_millis(60))
                .await
                .expect_err("stalled writer must time out");
            assert_eq!(err, CDP_WRITE_TIMEOUT_ERR);
        });
    }

    #[test]
    fn control_rejects_non_finite_seek_and_volume_without_mutating_saved_volume() {
        let prev_vol = get_saved_volume();
        set_saved_volume(0.37);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");

        for act in ["seek", "volume"] {
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let err = rt
                    .block_on(control(act, Some(bad), None))
                    .expect_err("spotify_player::control must reject non-finite values");
                assert_eq!(err, "无效的数值参数");
            }
        }
        assert!(
            (get_saved_volume() - 0.37).abs() < 1e-5,
            "saved volume must not be mutated when non-finite value is rejected"
        );
        set_saved_volume(prev_vol);
    }

    #[test]
    fn micro_host_accept_loop_weak_ref_breaks_cycle_and_exits_on_drop() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let (stop_tx, stop_rx) = watch::channel(false);
            let auth_key = generate_auth_key_64().expect("key");
            let host = Arc::new(MicroHostState {
                server_port: port,
                auth_key,
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(false),
                eme_status: AtomicU8::new(0),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(monotonic_now_ms()),
                gens: Mutex::new(HashMap::new()),
            });

            let weak = Arc::downgrade(&host);
            let accept_task = spawn_micro_http_accept_loop(listener, weak.clone(), stop_rx);
            // Yield once so the accept task starts polling `select!`.
            tokio::task::yield_now().await;
            assert!(weak.upgrade().is_some());

            // Dropping the sole owner of `Arc<MicroHostState>` must immediately break the cycle
            // (dropping `server_stop`) and terminate the detached accept loop without hanging.
            drop(host);
            assert!(
                weak.upgrade().is_none(),
                "Weak<MicroHostState> must drop cleanly with zero strong reference cycle"
            );
            tokio::time::timeout(Duration::from_secs(2), accept_task)
                .await
                .expect("accept loop must exit when MicroHostState drops")
                .expect("accept task clean join");
        });
    }

    #[test]
    fn micro_host_startup_guard_triggers_stop_on_cancellation_drop() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let (stop_tx, stop_rx) = watch::channel(false);
            let host = Arc::new(MicroHostState {
                server_port: 0,
                auth_key: "0".repeat(64),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(false),
                eme_status: AtomicU8::new(0),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(monotonic_now_ms()),
                gens: Mutex::new(HashMap::new()),
            });

            {
                let _guard = MicroHostStartupGuard::new(host.clone());
                assert!(!*stop_rx.borrow());
            }
            assert!(
                *stop_rx.borrow(),
                "dropping MicroHostStartupGuard before disarm must signal server_stop"
            );

            // Disarmed guard must not trigger stop.
            let (stop_tx2, stop_rx2) = watch::channel(false);
            let host2 = Arc::new(MicroHostState {
                server_port: 0,
                auth_key: "1".repeat(64),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx2),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(false),
                eme_status: AtomicU8::new(0),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(monotonic_now_ms()),
                gens: Mutex::new(HashMap::new()),
            });
            {
                let mut guard = MicroHostStartupGuard::new(host2.clone());
                assert!(guard.disarm().is_some());
            }
            assert!(!*stop_rx2.borrow());
        });
    }

    #[test]
    fn spotify_web_player_href_requires_exact_open_spotify_host() {
        assert!(!is_spotify_web_player_href(auth::SPOTIFY_LOGIN_URL));
        assert!(!is_spotify_web_player_href(
            "https://accounts.spotify.com/login?continue=https://open.spotify.com/"
        ));
        assert!(!is_spotify_web_player_href(
            "https://evil.example/open.spotify.com"
        ));
        assert!(!is_spotify_web_player_href("http://open.spotify.com/"));
        assert!(!is_spotify_web_player_href("about:blank"));
        assert!(is_spotify_web_player_href("https://open.spotify.com/"));
        assert!(is_spotify_web_player_href(
            "https://open.spotify.com/intl-zh/collection/tracks"
        ));
        assert!(is_spotify_web_player_href(
            "https://OPEN.SPOTIFY.COM/track/4cOdK2wGLETKBW3PvgPWqT"
        ));
    }

    #[test]
    fn micro_player_html_guards_concurrent_load_and_defers_seek_during_init() {
        assert!(MICRO_PLAYER_HTML.contains("let loadSeq = 0;"));
        assert!(MICRO_PLAYER_HTML.contains("const mySeq = ++loadSeq;"));
        assert!(MICRO_PLAYER_HTML.contains("if (mySeq !== loadSeq) return;"));
        assert!(MICRO_PLAYER_HTML.contains("if (!cur.initReady || !cur.sb)"));
        assert!(MICRO_PLAYER_HTML.contains("cur.pendingSeek = target;"));
        let init_append_pos = MICRO_PLAYER_HTML
            .find("sb.appendBuffer(ibuf);")
            .expect("init append present");
        let expose_sb_pos = MICRO_PLAYER_HTML
            .find("session.sb = sb;")
            .expect("session.sb assignment present");
        assert!(
            expose_sb_pos > init_append_pos,
            "session.sb must only be exposed after /init appendBuffer completes"
        );
    }

    #[test]
    fn ws_read_text_rejects_oversized_aggregate_fragmented_message() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            // Frame 1: 9 MiB (fin=0, opcode=1 text), Frame 2: 8 MiB header (fin=1, opcode=0 cont)
            // Aggregate = 17 MiB > 16 MiB cap -> must reject before reading frame 2 payload.
            let frag1_len: u64 = 9 * 1024 * 1024;
            let frag2_len: u64 = 8 * 1024 * 1024;
            let mut wire = Vec::with_capacity(frag1_len as usize + 32);
            wire.push(0x01); // fin=0, opcode=text
            wire.push(127); // unmasked, 64-bit length
            wire.extend_from_slice(&frag1_len.to_be_bytes());
            wire.resize(wire.len() + frag1_len as usize, b'a');
            wire.push(0x80); // fin=1, opcode=continuation
            wire.push(127);
            wire.extend_from_slice(&frag2_len.to_be_bytes());

            let mut reader: &[u8] = &wire;
            let mut writer = Vec::<u8>::new();
            let err = ws_read_text(&mut reader, &mut writer)
                .await
                .expect_err("aggregate > 16 MiB must fail");
            assert!(err.contains("16 MiB"), "unexpected error: {err}");
        });
    }

    #[test]
    fn control_play_and_seek_clear_dead_micro_host_instead_of_fake_playing() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let (stop_tx, _stop_rx) = watch::channel(false);
            let dead_host = Arc::new(MicroHostState {
                server_port: 0,
                auth_key: "2".repeat(64),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(false), // dead / not ready
                eme_status: AtomicU8::new(0),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(0),
                last_activity_ms: AtomicU64::new(0),
                gens: Mutex::new(HashMap::new()),
            });
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::dead_host.setup")
                    .unwrap();
                *g = SpotifyRuntime::default();
                g.micro_host = Some(dead_host.clone());
                g.is_playing_live = false;
                g.last_state.status = "Paused".to_string();
            }

            let err = control("play", None, None)
                .await
                .expect_err("play against dead host with empty queue must return Err");
            assert!(err.contains("停止") || err.contains("曲目"), "got: {err}");
            assert_ne!(get_playback_state().status, "Playing");
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::dead_host.verify")
                    .unwrap();
                assert!(g.micro_host.is_none(), "dead host must be cleared");
            }

            // Re-seed dead host and verify seek also clears dead host & returns Err.
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::dead_host.setup2")
                    .unwrap();
                g.micro_host = Some(dead_host);
            }
            let seek_err = control("seek", Some(12.0), None)
                .await
                .expect_err("seek against dead host with empty queue must return Err");
            assert!(seek_err.contains("停止"), "got: {seek_err}");

            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::dead_host.cleanup")
                    .unwrap();
                *g = SpotifyRuntime::default();
            }
            update_cached_state(&SmtcState::default());
            update_cached_status(&SpotifyWebStatus::default());
        });
    }

    #[test]
    fn micro_player_html_snaps_all_buffered_ranges_and_serializes_seek_races() {
        assert!(MICRO_PLAYER_HTML.contains("function snapOverPrimingGap(audio)"));
        assert!(MICRO_PLAYER_HTML.contains("for (let i = 0; i < audio.buffered.length; i++)"));
        assert!(MICRO_PLAYER_HTML.contains("start > ct && start - ct < 1.5"));
        assert!(MICRO_PLAYER_HTML.contains("let pendingSeekSec = null;"));
        assert!(MICRO_PLAYER_HTML.contains("function findBufferedRangeCovering(buffered, pos)"));
        assert!(MICRO_PLAYER_HTML.contains("await waitUpdateEnd(session.sb);"));
        assert!(MICRO_PLAYER_HTML.contains("['canplay', 'canplaythrough', 'seeked']"));
        assert!(MICRO_PLAYER_HTML.contains("if (!audio.paused && audio.readyState >= 3)"));
    }

    #[test]
    fn micro_player_events_waiting_pause_and_control_play_toggle_prevent_clock_drift() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let (stop_tx, _stop_rx) = watch::channel(false);
            let live_host = Arc::new(MicroHostState {
                server_port: 0,
                auth_key: "3".repeat(64),
                profile_dir: None,
                child: Mutex::new(None),
                child_pid: None,
                job: Mutex::new(None),
                launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
                server_stop: Some(stop_tx),
                cmd_queue: Mutex::new(VecDeque::new()),
                cmd_notify: Arc::new(Notify::new()),
                ready_notify: Arc::new(Notify::new()),
                page_ready: AtomicBool::new(true),
                eme_status: AtomicU8::new(1),
                eme_error: Mutex::new(None),
                active_command_polls: AtomicUsize::new(1),
                last_activity_ms: AtomicU64::new(monotonic_now_ms()),
                gens: Mutex::new(HashMap::new()),
            });

            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.setup")
                    .unwrap();
                *g = SpotifyRuntime::default();
                g.micro_host = Some(live_host.clone());
                g.active_gen = 7;
                g.last_state = SmtcState {
                    active: true,
                    title: "Drift Test".to_string(),
                    artist: "Tester".to_string(),
                    status: "Playing".to_string(),
                    position_sec: 30.0,
                    duration_sec: 200.0,
                    adam_id: Some("sp:drift1".to_string()),
                    backend_mode: "spotify".to_string(),
                    ..SmtcState::default()
                };
            }

            // 1. Live playing event enables live extrapolation and emits sampled_at = Some(snap_now).
            handle_micro_player_event(&live_host, &json!({ "gen": 7, "type": "playing", "t": 30.0 }));
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.playing")
                    .unwrap();
                assert!(g.is_playing_live);
                assert!(g.raw_pos_at.is_some());
                assert!(g.last_state.position_is_calibrated);
                assert!(g.last_state.sampled_at.is_some());
            }
            {
                let t_before = Instant::now();
                let st_live = get_playback_state();
                let t_after = Instant::now();
                let sampled = st_live
                    .sampled_at
                    .expect("live playing state must emit Some(snap_now)");
                assert!(sampled >= t_before && sampled <= t_after);
            }

            // 2. Buffering `waiting` event MUST stop live extrapolation, clear `raw_pos_at`,
            //    and emit `sampled_at = None` so app_ui never extrapolates a frozen playhead.
            handle_micro_player_event(&live_host, &json!({ "gen": 7, "type": "waiting", "t": 35.0 }));
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.waiting")
                    .unwrap();
                assert!(!g.is_playing_live, "waiting must clear is_playing_live");
                assert!(g.raw_pos_at.is_none(), "waiting must clear raw_pos_at");
                assert!(!g.last_state.position_is_calibrated);
                assert_eq!(
                    g.last_state.sampled_at, None,
                    "waiting must clear last_state.sampled_at"
                );
            }
            let st_wait = get_playback_state();
            assert!((st_wait.position_sec - 35.0).abs() < 1e-6);
            assert_eq!(
                st_wait.sampled_at, None,
                "get_playback_state must emit sampled_at=None while !is_playing_live (waiting)"
            );
            assert_eq!(
                read_cached_state().sampled_at,
                None,
                "cached state must also keep sampled_at=None while waiting"
            );

            // 3. Even if `raw_pos_at` were somehow stale while `!is_playing_live`, `toggle` pause
            //    MUST NOT add elapsed time onto `raw_pos_sec` and MUST clear `raw_pos_at`.
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.inject_stale")
                    .unwrap();
                g.raw_pos_at = Some(Instant::now() - Duration::from_secs(20));
                assert!(!g.is_playing_live);
                assert_eq!(g.last_state.status, "Playing");
            }
            let st_paused = control("toggle", None, None).await.expect("toggle to pause");
            assert_eq!(st_paused.status, "Paused");
            assert!(
                (st_paused.position_sec - 35.0).abs() < 0.05,
                "toggle pause while !is_playing_live must not add stale elapsed: got {}",
                st_paused.position_sec
            );
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.verify_pause")
                    .unwrap();
                assert!(!g.is_playing_live);
                assert!(g.raw_pos_at.is_none());
            }

            // 4. Authoritative browser `pause` event syncs both `pause_latch` and `raw_pos_sec`
            //    and keeps `raw_pos_at == None`.
            handle_micro_player_event(&live_host, &json!({ "gen": 7, "type": "pause", "t": 34.4 }));
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.auth_pause")
                    .unwrap();
                assert!(!g.is_playing_live);
                assert!(g.raw_pos_at.is_none(), "pause event must clear raw_pos_at");
                assert!((g.raw_pos_sec - 34.4).abs() < 1e-6);
                assert_eq!(g.pause_latch.latched_paused_pos_sec, Some(34.4));
                assert!((g.last_state.position_sec - 34.4).abs() < 1e-6);
            }

            // 5. `control("play")` MUST NOT prematurely set `is_playing_live = true`, `raw_pos_at = Some(...)`,
            //    or `sampled_at = Some(...)` before the browser confirms `"playing"`/`"time"`, keeping playhead cleanly anchored at 34.4s.
            let st_resuming = control("play", None, None).await.expect("play command");
            assert_eq!(st_resuming.status, "Playing");
            assert!(
                (st_resuming.position_sec - 34.4).abs() < 1e-6,
                "resume before browser confirm must stay anchored at 34.4s, got {}",
                st_resuming.position_sec
            );
            assert_eq!(
                st_resuming.sampled_at, None,
                "control('play') before live confirmation must emit sampled_at=None"
            );
            assert_eq!(
                read_cached_state().sampled_at,
                None,
                "cached state after control('play') before live confirmation must keep sampled_at=None"
            );
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.pre_confirm")
                    .unwrap();
                assert!(!g.is_playing_live, "play cmd must not set is_playing_live prematurely");
                assert!(g.raw_pos_at.is_none(), "play cmd must not set raw_pos_at prematurely");
                assert!(!g.last_state.position_is_calibrated);
                assert_eq!(
                    g.last_state.sampled_at, None,
                    "play cmd while !is_playing_live must keep last_state.sampled_at=None"
                );
            }

            // 6. Browser confirms `"playing"` -> live tracking resumes smoothly with sampled_at = Some(...).
            handle_micro_player_event(&live_host, &json!({ "gen": 7, "type": "playing", "t": 34.4 }));
            {
                let g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.confirmed_play")
                    .unwrap();
                assert!(g.is_playing_live);
                assert!(g.raw_pos_at.is_some());
                assert!(g.last_state.position_is_calibrated);
                assert!(g.last_state.sampled_at.is_some());
            }
            assert!(
                get_playback_state().sampled_at.is_some(),
                "confirmed live playing state must emit sampled_at=Some"
            );

            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::clock_drift.cleanup")
                    .unwrap();
                *g = SpotifyRuntime::default();
            }
            update_cached_state(&SmtcState::default());
            update_cached_status(&SpotifyWebStatus::default());
        });
    }

    #[test]
    fn commit_active_gen_load_rejects_stale_gen_without_wiping_newer_gen() {
        let (stop_tx, _stop_rx) = watch::channel(false);
        let host = MicroHostState {
            server_port: 0,
            auth_key: "4".repeat(64),
            profile_dir: None,
            child: Mutex::new(None),
            child_pid: None,
            job: Mutex::new(None),
            launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
            server_stop: Some(stop_tx),
            cmd_queue: Mutex::new(VecDeque::new()),
            cmd_notify: Arc::new(Notify::new()),
            ready_notify: Arc::new(Notify::new()),
            page_ready: AtomicBool::new(true),
            eme_status: AtomicU8::new(1),
            eme_error: Mutex::new(None),
            active_command_polls: AtomicUsize::new(1),
            last_activity_ms: AtomicU64::new(monotonic_now_ms()),
            gens: Mutex::new(HashMap::new()),
        };

        let make_media = |gen: u64, id: &str| {
            Arc::new(ActiveGenMedia {
                gen,
                track: AgentTrackInput {
                    id: format!("sp:{id}"),
                    name: format!("Track {gen}"),
                    ..AgentTrackInput::default()
                },
                media: ResolvedSpotifyMedia {
                    track_id: id.to_string(),
                    file_id: format!("file_{id}"),
                    bitrate_bps: 256_000,
                    has_lower_fallback: false,
                    duration_sec: 180.0,
                    hls: ParsedHlsStream {
                        init_url: None,
                        init_byte_range: None,
                        pssh_base64: None,
                        codec: "audio/mp4; codecs=\"mp4a.40.2\"".to_string(),
                        segments: Vec::new(),
                        total_duration_sec: 180.0,
                    },
                    resolved_at: Instant::now(),
                },
                explicit_cred: None,
                downgrade_triggered: AtomicBool::new(false),
                license_rate_limited: AtomicBool::new(false),
            })
        };

        // Newer gen=2 commits cleanly.
        assert!(host.commit_active_gen_load(2, 2, make_media(2, "bbb"), 0.0, true));

        // Stale gen=1 MUST NOT wipe gen=2 (both when active_gen has moved to 2 and even if
        // called with matching arg against a host already holding a higher gen).
        assert!(!host.commit_active_gen_load(2, 1, make_media(1, "aaa"), 0.0, true));
        assert!(!host.commit_active_gen_load(1, 1, make_media(1, "aaa"), 0.0, true));

        let gens_guard = host.gens.lock().unwrap();
        assert_eq!(gens_guard.len(), 1);
        assert!(gens_guard.contains_key(&2), "newer gen=2 must remain intact");
        assert!(!gens_guard.contains_key(&1), "stale gen=1 must not be inserted");
        drop(gens_guard);

        let cmds = host.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].get("op").and_then(Value::as_str), Some("load"));
        assert_eq!(cmds[0].get("gen").and_then(Value::as_u64), Some(2));
    }

    #[test]
    fn playing_event_at_zero_holds_until_advancing_time_tick_prevents_snapback() {
        let (stop_tx, _stop_rx) = watch::channel(false);
        let live_host = Arc::new(MicroHostState {
            server_port: 0,
            auth_key: "5".repeat(64),
            profile_dir: None,
            child: Mutex::new(None),
            child_pid: None,
            job: Mutex::new(None),
            launch_mode: SpotifyLaunchMode::ZeroRenderMicroAudio,
            server_stop: Some(stop_tx),
            cmd_queue: Mutex::new(VecDeque::new()),
            cmd_notify: Arc::new(Notify::new()),
            ready_notify: Arc::new(Notify::new()),
            page_ready: AtomicBool::new(true),
            eme_status: AtomicU8::new(1),
            eme_error: Mutex::new(None),
            active_command_polls: AtomicUsize::new(1),
            last_activity_ms: AtomicU64::new(monotonic_now_ms()),
            gens: Mutex::new(HashMap::new()),
        });

        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::startup_onset.setup")
                .unwrap();
            *g = SpotifyRuntime::default();
            g.micro_host = Some(live_host.clone());
            g.active_gen = 11;
            g.last_state = SmtcState {
                active: true,
                title: "Onset Song".to_string(),
                artist: "Tester".to_string(),
                status: "Playing".to_string(),
                position_sec: 0.0,
                duration_sec: 200.0,
                adam_id: Some("sp:onset1".to_string()),
                backend_mode: "spotify".to_string(),
                sampled_at: None,
                position_is_calibrated: false,
                ..SmtcState::default()
            };
        }

        // 1. Browser fires `"playing"` at t=0.0 before Widevine CDM produces audible frames,
        //    followed by non-advancing `"time"` ticks at 0.0 and 0.015s: MUST NOT arm live
        //    extrapolation, MUST keep position_is_calibrated=false and sampled_at=None.
        handle_micro_player_event(&live_host, &json!({ "gen": 11, "type": "playing", "t": 0.0 }));
        handle_micro_player_event(&live_host, &json!({ "gen": 11, "type": "time", "t": 0.0 }));
        handle_micro_player_event(&live_host, &json!({ "gen": 11, "type": "time", "t": 0.015 }));
        std::thread::sleep(Duration::from_millis(50));

        let st_hold = get_playback_state();
        assert_eq!(st_hold.status, "Playing");
        assert_eq!(
            st_hold.position_sec, 0.0,
            "playing at t=0.0 must hold position_sec at 0.0 without wall-clock drift, got {}",
            st_hold.position_sec
        );
        assert!(
            !st_hold.position_is_calibrated,
            "playing at t=0.0 must stay uncalibrated until real advancing time tick"
        );
        assert_eq!(
            st_hold.sampled_at, None,
            "playing at t=0.0 must emit sampled_at=None"
        );
        assert_eq!(read_cached_state().sampled_at, None);

        // 2. First real advancing `"time"` tick (> 20ms): promotes cleanly & calibrates!
        handle_micro_player_event(&live_host, &json!({ "gen": 11, "type": "time", "t": 0.08 }));
        let st_live = get_playback_state();
        assert!(st_live.position_is_calibrated);
        assert!(st_live.sampled_at.is_some());
        assert!(
            st_live.position_sec >= 0.08 && st_live.position_sec < 0.5,
            "advancing time tick must lock live clock at ~0.08s without snap-back, got {}",
            st_live.position_sec
        );

        // 3. Seeking back to 0.0 while playing re-arms the zero-onset hold until audio advances!
        handle_micro_player_event(&live_host, &json!({ "gen": 11, "type": "seeked", "t": 0.0 }));
        std::thread::sleep(Duration::from_millis(35));
        let st_seek0 = get_playback_state();
        assert_eq!(st_seek0.position_sec, 0.0);
        assert!(!st_seek0.position_is_calibrated);
        assert_eq!(st_seek0.sampled_at, None);

        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::startup_onset.cleanup")
                .unwrap();
            *g = SpotifyRuntime::default();
        }
        update_cached_state(&SmtcState::default());
        update_cached_status(&SpotifyWebStatus::default());
    }

    #[test]
    fn set_shuffle_outside_tokio_runtime_does_not_panic_and_is_idempotent() {
        let mk_track = |id: &str| AgentTrackInput {
            id: format!("sp:{id}"),
            catalog_id: Some(id.to_string()),
            kind: Some("sp-track".to_string()),
            name: format!("Song {id}"),
            artist_name: "Artist".to_string(),
            duration_sec: 180.0,
            ..Default::default()
        };
        let initial_tracks = vec![
            mk_track("1"),
            mk_track("2"),
            mk_track("3"),
            mk_track("4"),
            mk_track("5"),
        ];

        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_shuffle.setup")
                .unwrap();
            *g = SpotifyRuntime::default();
            g.queue = initial_tracks.clone();
            g.original_queue.clear();
            g.queue_index = 2; // "sp:3"
            g.shuffle = false;
            g.is_playing_live = true;
            g.active_gen = 7;
        }
        SHUFFLE_ENABLED.store(false, Ordering::Release);

        // SP-1: Calling `set_shuffle(true)` on a bare OS thread OUTSIDE any Tokio runtime
        // with `is_playing_live == true && active_gen != 0` MUST NOT panic in
        // `schedule_next_track_prefetch`.
        let handle = std::thread::spawn(|| {
            set_shuffle(true);
        });
        handle
            .join()
            .expect("spotify_player::set_shuffle(true) outside Tokio runtime must NOT panic");

        let (shuffled_once, orig_once, qi_once, flag_once) = {
            let g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_shuffle.after_on")
                .unwrap();
            (
                g.queue.clone(),
                g.original_queue.clone(),
                g.queue_index,
                g.shuffle,
            )
        };
        assert!(flag_once);
        assert_eq!(qi_once, 0);
        assert_eq!(shuffled_once[0].id, "sp:3");
        assert_eq!(orig_once, initial_tracks);

        // SP-2: Calling `set_shuffle(true)` again is strictly idempotent (no double-shuffle).
        std::thread::spawn(|| {
            set_shuffle(true);
        })
        .join()
        .expect("repeated set_shuffle(true) must not panic");

        let (shuffled_twice, orig_twice) = {
            let g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_shuffle.after_dup")
                .unwrap();
            (g.queue.clone(), g.original_queue.clone())
        };
        assert_eq!(shuffled_twice, shuffled_once);
        assert_eq!(orig_twice, initial_tracks);

        // Turning shuffle OFF restores exact `original_queue` and active track's true original index.
        std::thread::spawn(|| {
            set_shuffle(false);
        })
        .join()
        .expect("set_shuffle(false) outside Tokio runtime must not panic");

        let (restored, qi_off, flag_off) = {
            let g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_shuffle.after_off")
                .unwrap();
            (g.queue.clone(), g.queue_index, g.shuffle)
        };
        assert!(!flag_off);
        assert_eq!(restored, initial_tracks);
        assert_eq!(qi_off, 2);

        // Clean up global state
        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::sp_shuffle.cleanup")
                .unwrap();
            *g = SpotifyRuntime::default();
        }
        SHUFFLE_ENABLED.store(false, Ordering::Release);
        update_cached_queue(&[]);
        update_cached_state(&SmtcState::default());
        update_cached_status(&SpotifyWebStatus::default());
    }
}


#[cfg(test)]
mod license_cooldown_tests {
    use super::*;
    #[test]
    fn honors_retry_after_and_does_not_extend_on_blocked_checks() {
        let start = Instant::now();
        let mut gate = LicenseCooldown::default();
        assert_eq!(gate.remaining(start), None);
        gate.record_429(start, UNIX_EPOCH, Some("120"));
        assert_eq!(gate.remaining(start + Duration::from_secs(30)), Some(90));
        assert_eq!(gate.remaining(start + Duration::from_secs(120)), None);
    }
    #[test]
    fn fallback_backs_off_conservatively() {
        let start = Instant::now();
        let mut gate = LicenseCooldown::default();
        gate.record_429(start, UNIX_EPOCH, None);
        assert_eq!(gate.remaining(start), Some(1800));
        let next = start + Duration::from_secs(1800);
        gate.record_429(next, UNIX_EPOCH, None);
        assert_eq!(gate.remaining(next), Some(3600));
        gate.record_success();
        gate.record_429(next + Duration::from_secs(3600), UNIX_EPOCH, None);
        assert_eq!(gate.remaining(next + Duration::from_secs(3600)), Some(1800));
    }
    #[test]
    fn accepts_http_date_and_malformed_uses_fallback() {
        let start = Instant::now();
        let mut gate = LicenseCooldown::default();
        gate.record_429(start, UNIX_EPOCH + Duration::from_secs(784111700), Some("Sun, 06 Nov 1994 08:49:37 GMT"));
        assert_eq!(gate.remaining(start), Some(77));
        let mut gate = LicenseCooldown::default();
        gate.record_429(start, UNIX_EPOCH, Some("nonsense"));
        assert_eq!(gate.remaining(start), Some(1800));
    }
    #[test]
    fn rounds_remaining_up_and_never_uses_zero_delay() {
        let start = Instant::now();
        let mut gate = LicenseCooldown::default();
        gate.record_429(start, UNIX_EPOCH, Some("0"));
        assert_eq!(gate.remaining(start), Some(1));
        assert_eq!(gate.remaining(start + Duration::from_millis(999)), Some(1));
        assert_eq!(gate.remaining(start + Duration::from_secs(1)), None);
    }
}
