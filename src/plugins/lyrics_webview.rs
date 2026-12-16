//! Phase 4 Plan B: on-demand system Microsoft Edge `WebView2` web lyrics stage.
//!
//! Design invariants:
//! - **Zero bundled browser binaries**: detects the OS-installed Edge `WebView2` runtime via
//!   the Windows registry and dynamically loads `WebView2Loader.dll` or `EmbeddedBrowserWebView.dll`
//!   through `LoadLibraryW` / `LoadLibraryExW` and raw `#[repr(C)]` COM vtables (zero extra Cargo
//!   dependencies, `x86_64-pc-windows-gnu` compatible).
//! - **Strict zero-idle lifecycle**: [`LyricsWebViewHost::new`] allocates no sockets, no threads,
//!   no DLL handles, and no temporary user-data directories (`0` processes, `0 MB` RAM). Switching
//!   away or dropping the host immediately closes the controller, releases COM interfaces in
//!   reverse dependency order (`ICoreWebView2` -> `ICoreWebView2Controller` ->
//!   `ICoreWebView2Environment`), unloads the DLL once the last COM reference drops, stops the
//!   local bridge server, waits briefly for the browser process to exit, and removes the
//!   ephemeral `%TEMP%\amlight-wv2-<pid>-<seq>` folder.
//! - **Authenticated local bridge**: binds strictly to `127.0.0.1:0` with a fresh 256-bit
//!   `BCryptGenRandom` session token (constant-time comparison), strict `Host` / `Origin` checks,
//!   strict CSP, path-traversal and reparse-point containment for directory plugins, JSON push
//!   over RFC 6455 WebSocket (pause-frozen clock anchor, track metadata, theme palette, full
//!   word-by-word lyrics with translation/romaji/duet/background vocals), zero-allocation 60 Hz
//!   256-byte binary audio frames (`AMLK`), and bidirectional playback control commands.

use crate::audio_viz::AudioVizFrame;
use crate::lyrics::{LyricSyllable, ParsedLyrics};
use crate::plugins::discovery::is_reparse_point;
use crate::theme::{Color, Theme};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Official Microsoft Edge WebView2 download page shown when runtime or loader is unavailable.
pub const WEBVIEW2_DOWNLOAD_URL: &str =
    "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

/// Built-in reference `lyrics_webview` showcase plugin identifier.
pub const SHOWCASE_WEBVIEW_PLUGIN_ID: &str = "showcase.aurora-webview";

/// Size in bytes of the compact `AMLK` binary audio telemetry payload.
pub const AUDIO_BINARY_FRAME_BYTES: usize = 256;

/// Size in bytes of the pre-framed server-to-client WebSocket binary frame (`4 + 256`).
pub const AUDIO_WS_FRAME_BYTES: usize = 4 + AUDIO_BINARY_FRAME_BYTES;

/// Magic bytes identifying AM-Light's compact binary audio frame.
pub const AUDIO_FRAME_MAGIC: [u8; 4] = *b"AMLK";

/// Current wire schema version of the compact `AMLK` binary audio frame.
pub const AUDIO_FRAME_VERSION: u16 = 1;

/// Flag bit: playback is actively running.
pub const AUDIO_FLAG_PLAYING: u16 = 1 << 0;
/// Flag bit: active non-silent audio signal detected.
pub const AUDIO_FLAG_ACTIVE_SIGNAL: u16 = 1 << 1;
/// Flag bit: elevated energy / kiai section.
pub const AUDIO_FLAG_KIAI: u16 = 1 << 2;

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_WS_INCOMING_BYTES: usize = 16 * 1024;
const MAX_STATIC_ASSET_BYTES: u64 = 16 * 1024 * 1024;
const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;
const COMMAND_QUEUE_CAPACITY: usize = 128;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const BROWSER_EXIT_WAIT_MS: u32 = 500;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const LOADER_MISSING_MSG: &str = "未检测到 WebView2Loader.dll，请安装 Microsoft Edge WebView2 运行时或将组件置于程序目录，已自动回退至内置原生歌词页";
const RUNTIME_MISSING_MSG: &str = "未检测到系统 Microsoft Edge WebView2 运行时，已自动回退至内置原生歌词页";

/// Active live WebView2 stage instances (strictly `0` while idle).
pub static ACTIVE_WEBVIEW_INSTANCES: AtomicUsize = AtomicUsize::new(0);

/// Active authenticated local WebView2 bridge servers (strictly `0` while idle).
pub static ACTIVE_BRIDGE_SERVERS: AtomicUsize = AtomicUsize::new(0);

static SESSION_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// Returns the number of currently active `WebView2` instances.
#[inline]
pub fn active_instance_count() -> usize {
    ACTIVE_WEBVIEW_INSTANCES.load(Ordering::SeqCst)
}

/// Returns the number of currently running local `WebView2` bridge servers.
#[inline]
pub fn active_bridge_server_count() -> usize {
    ACTIVE_BRIDGE_SERVERS.load(Ordering::SeqCst)
}

// ============================================================================
// Public Availability, Geometry, Spec & Lifecycle Types
// ============================================================================

/// Result of probing the host OS for Microsoft Edge `WebView2` runtime and loader DLL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewAvailability {
    Available {
        runtime_version: String,
        loader_path: Option<PathBuf>,
    },
    RuntimeMissing {
        message: String,
        download_url: &'static str,
    },
    LoaderMissing {
        runtime_version: String,
        message: String,
        download_url: &'static str,
    },
}

/// Client-area rectangle in physical pixels for positioning the embedded `WebView2` controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebViewBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WebViewBounds {
    #[inline]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Content source mounted inside the authenticated local `WebView2` bridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewPluginSpec {
    BuiltinShowcase,
    InlineHtml {
        plugin_id: String,
        html: String,
    },
    Directory {
        plugin_id: String,
        root_dir: PathBuf,
        entry: String,
    },
}

impl WebViewPluginSpec {
    #[inline]
    pub fn plugin_id(&self) -> &str {
        match self {
            Self::BuiltinShowcase => SHOWCASE_WEBVIEW_PLUGIN_ID,
            Self::InlineHtml { plugin_id, .. } | Self::Directory { plugin_id, .. } => plugin_id,
        }
    }

    #[inline]
    pub fn entry_file(&self) -> &str {
        match self {
            Self::BuiltinShowcase | Self::InlineHtml { .. } => "index.html",
            Self::Directory { entry, .. } => {
                let trimmed = entry.trim().trim_start_matches("./").trim_start_matches('/');
                if trimmed.is_empty() {
                    "index.html"
                } else {
                    trimmed
                }
            }
        }
    }
}

/// Lifecycle state returned by [`LyricsWebViewHost::mount`] and [`LyricsWebViewHost::poll_state`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewMountState {
    Unmounted,
    Mounting {
        plugin_id: String,
        runtime_version: String,
        url: String,
    },
    Mounted {
        plugin_id: String,
        runtime_version: String,
        browser_pid: Option<u32>,
        url: String,
    },
    BypassedSafeMode,
    FallbackNative {
        reason: String,
    },
}

/// Bidirectional transport command emitted by a web lyrics plugin.
#[derive(Clone, Debug, PartialEq)]
pub enum WebViewLyricsCommand {
    Play,
    Pause,
    TogglePlay,
    Next,
    Prev,
    SeekMs(f64),
}

// ============================================================================
// Bridge Payloads (Clock, Track, Theme, Lyrics, Audio Frame)
// ============================================================================

/// Pause-frozen millisecond playback clock anchor pushed to the web lyrics stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewClockState {
    pub anchor_pos_ms: f64,
    pub anchor_unix_ms: f64,
    pub playing: bool,
    pub paused: bool,
    pub acoustic_latency_ms: f64,
    pub duration_ms: f64,
    pub playback_rate: f64,
}

impl Default for WebViewClockState {
    fn default() -> Self {
        Self {
            anchor_pos_ms: 0.0,
            anchor_unix_ms: unix_now_ms(),
            playing: false,
            paused: true,
            acoustic_latency_ms: 0.0,
            duration_ms: 0.0,
            playback_rate: 1.0,
        }
    }
}

impl WebViewClockState {
    /// Evaluates the acoustic-compensated playback position in milliseconds at `now_unix_ms`.
    /// When paused or stopped, the position remains strictly frozen at `anchor_pos_ms`.
    pub fn evaluate_ms(&self, now_unix_ms: f64) -> f64 {
        let anchor = sanitize_nonneg_f64(self.anchor_pos_ms);
        let dur = sanitize_nonneg_f64(self.duration_ms);
        let raw = if !self.playing || self.paused {
            anchor
        } else {
            let elapsed = if now_unix_ms.is_finite() && self.anchor_unix_ms.is_finite() {
                (now_unix_ms - self.anchor_unix_ms).max(0.0)
            } else {
                0.0
            };
            let rate = if self.playback_rate.is_finite() && self.playback_rate > 0.0 {
                self.playback_rate
            } else {
                1.0
            };
            let latency = if self.acoustic_latency_ms.is_finite() {
                self.acoustic_latency_ms
            } else {
                0.0
            };
            (anchor + elapsed * rate - latency).max(0.0)
        };
        if dur > 0.0 {
            raw.min(dur)
        } else {
            raw
        }
    }

    fn sanitized(mut self) -> Self {
        self.anchor_pos_ms = sanitize_nonneg_f64(self.anchor_pos_ms);
        self.anchor_unix_ms = if self.anchor_unix_ms.is_finite() {
            self.anchor_unix_ms
        } else {
            unix_now_ms()
        };
        self.acoustic_latency_ms = if self.acoustic_latency_ms.is_finite() {
            self.acoustic_latency_ms
        } else {
            0.0
        };
        self.duration_ms = sanitize_nonneg_f64(self.duration_ms);
        self.playback_rate = if self.playback_rate.is_finite() && self.playback_rate > 0.0 {
            self.playback_rate
        } else {
            1.0
        };
        self
    }
}

/// Active track metadata pushed to the web lyrics stage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewTrackState {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: f64,
    #[serde(default)]
    pub cover_url: String,
}

/// Active application theme palette pushed to the web lyrics stage.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewThemeState {
    pub is_light: bool,
    pub accent: String,
    pub canvas: String,
    pub surface: String,
    pub text: String,
}

impl Default for WebViewThemeState {
    fn default() -> Self {
        Self::from_current_theme()
    }
}

impl WebViewThemeState {
    /// Reads the live dynamic [`Theme`] tokens into CSS `#RRGGBB` strings.
    pub fn from_current_theme() -> Self {
        Self {
            is_light: Theme::is_light(),
            accent: color_to_hex(Theme::accent()),
            canvas: color_to_hex(Theme::bg_primary()),
            surface: color_to_hex(Theme::bg_elevated()),
            text: color_to_hex(Theme::text_primary()),
        }
    }
}

fn color_to_hex(c: Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Single timed word/syllable unit inside a [`WebViewLyricLine`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewLyricWord {
    pub text: String,
    pub start_ms: f64,
    pub end_ms: f64,
    pub emphasized: bool,
}

impl WebViewLyricWord {
    fn from_syllable(s: &LyricSyllable) -> Self {
        let start_ms = sanitize_nonneg_f64(s.start_sec * 1000.0);
        let end_ms = sanitize_nonneg_f64(s.end_sec * 1000.0).max(start_ms);
        Self {
            text: s.text.clone(),
            start_ms,
            end_ms,
            emphasized: s.is_explicit_emphasis || s.is_sustained,
        }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Single synchronized lyric line forwarded to the web lyrics stage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewLyricLine {
    pub start_ms: f64,
    pub end_ms: f64,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub romaji: Option<String>,
    pub vocal_part: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_text: Option<String>,
    #[serde(default)]
    pub bg_words: Vec<WebViewLyricWord>,
    #[serde(default)]
    pub words: Vec<WebViewLyricWord>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_rtl: bool,
}

/// Full serialized lyrics document pushed over the local WebSocket bridge.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewLyricsPayload {
    pub has_word_sync: bool,
    pub lines: Vec<WebViewLyricLine>,
}

impl WebViewLyricsPayload {
    /// Converts AM-Light's [`ParsedLyrics`] into the wire payload, preserving word-by-word
    /// `syllables`, `translation`, `romaji`, duet `is_duet_secondary`, `bg_text`, and
    /// `bg_syllables`.
    pub fn from_parsed_lyrics(parsed: &ParsedLyrics) -> Self {
        let mut has_word_sync = parsed.is_syllable_synced;
        let mut lines = Vec::with_capacity(parsed.lines.len());
        for line in &parsed.lines {
            let start_ms = sanitize_nonneg_f64(line.start_sec * 1000.0);
            let end_ms = sanitize_nonneg_f64(line.end_sec * 1000.0).max(start_ms);
            let words: Vec<WebViewLyricWord> = line
                .syllables
                .iter()
                .map(WebViewLyricWord::from_syllable)
                .collect();
            let bg_words: Vec<WebViewLyricWord> = line
                .bg_syllables
                .iter()
                .map(WebViewLyricWord::from_syllable)
                .collect();
            if line.has_word_sync || !words.is_empty() {
                has_word_sync = true;
            }
            lines.push(WebViewLyricLine {
                start_ms,
                end_ms,
                text: line.text.clone(),
                translation: line.translation.clone(),
                romaji: line.romaji.clone(),
                vocal_part: if line.is_duet_secondary {
                    "secondary".to_string()
                } else {
                    "primary".to_string()
                },
                bg_text: line.bg_text.clone(),
                bg_words,
                words,
                is_rtl: line.is_rtl,
            });
        }
        Self {
            has_word_sync,
            lines,
        }
    }
}

/// Input snapshot encoded into the 256-byte `AMLK` binary WebSocket frame.
#[derive(Clone, Copy, Debug)]
pub struct WebViewAudioFrameInput {
    pub playing: bool,
    pub active_signal: bool,
    pub position_ms: f64,
    pub duration_ms: f64,
    pub bpm: f32,
    pub beat: f32,
    pub kiai: f32,
    pub rms: f32,
    pub peak_l: f32,
    pub peak_r: f32,
    pub spectrum: [f32; 32],
    pub waveform: [f32; 14],
}

impl Default for WebViewAudioFrameInput {
    fn default() -> Self {
        Self {
            playing: false,
            active_signal: false,
            position_ms: 0.0,
            duration_ms: 0.0,
            bpm: 0.0,
            beat: 0.0,
            kiai: 0.0,
            rms: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            spectrum: [0.0; 32],
            waveform: [0.0; 14],
        }
    }
}

impl WebViewAudioFrameInput {
    /// Builds a compact frame input from AM-Light's [`AudioVizFrame`], converting dBFS meters to
    /// linear `[0.0, 1.0]` and downsampling the waveform into 14 points without heap allocation.
    pub fn from_viz_frame(
        viz: &AudioVizFrame,
        playing: bool,
        position_ms: f64,
        duration_ms: f64,
        bpm: f32,
        beat: f32,
        kiai: f32,
    ) -> Self {
        let mut spectrum = [0.0f32; 32];
        for (dst, &src) in spectrum.iter_mut().zip(viz.spectrum.iter()) {
            *dst = if src.is_finite() {
                src.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        let mut waveform = [0.0f32; 14];
        if !viz.waveform.is_empty() {
            let n = viz.waveform.len();
            for (i, dst) in waveform.iter_mut().enumerate() {
                let idx = (i * n) / 14;
                let sample = viz.waveform[idx.min(n - 1)];
                *dst = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
        Self {
            playing,
            active_signal: viz.active_signal,
            position_ms,
            duration_ms,
            bpm,
            beat,
            kiai,
            rms: db_to_linear(viz.rms_db),
            peak_l: db_to_linear(viz.peak_db_l),
            peak_r: db_to_linear(viz.peak_db_r),
            spectrum,
            waveform,
        }
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() || db <= -89.5 {
        0.0
    } else {
        10.0f32.powf(db / 20.0).clamp(0.0, 1.0)
    }
}

#[inline]
fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[inline]
fn sanitize_nonneg_f64(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

/// Encodes a 256-byte `AMLK` binary audio payload into `out` (zero heap allocation).
///
/// Layout (all multi-byte numbers little-endian):
/// - `0..4`:   magic `b"AMLK"`
/// - `4..6`:   version `u16` (`1`)
/// - `6..8`:   flags `u16` (`bit0=playing`, `bit1=active_signal`, `bit2=kiai`)
/// - `8..16`:  `seq: u64`
/// - `16..24`: `position_ms: f64`
/// - `24..32`: `duration_ms: f64`
/// - `32..56`: `bpm, beat, kiai, rms, peak_l, peak_r` (`[f32; 6]`)
/// - `56..72`: reserved (`[u8; 16]`, zeroed)
/// - `72..200`: `spectrum: [f32; 32]`
/// - `200..256`: `waveform: [f32; 14]`
pub fn encode_audio_binary_frame(
    seq: u64,
    input: &WebViewAudioFrameInput,
    out: &mut [u8; AUDIO_BINARY_FRAME_BYTES],
) {
    let mut flags = 0u16;
    if input.playing {
        flags |= AUDIO_FLAG_PLAYING;
    }
    if input.active_signal {
        flags |= AUDIO_FLAG_ACTIVE_SIGNAL;
    }
    if input.kiai.is_finite() && input.kiai > 0.5 {
        flags |= AUDIO_FLAG_KIAI;
    }

    out[0..4].copy_from_slice(&AUDIO_FRAME_MAGIC);
    out[4..6].copy_from_slice(&AUDIO_FRAME_VERSION.to_le_bytes());
    out[6..8].copy_from_slice(&flags.to_le_bytes());
    out[8..16].copy_from_slice(&seq.to_le_bytes());
    out[16..24].copy_from_slice(&sanitize_nonneg_f64(input.position_ms).to_le_bytes());
    out[24..32].copy_from_slice(&sanitize_nonneg_f64(input.duration_ms).to_le_bytes());

    let scalars = [
        sanitize_f32(input.bpm),
        sanitize_f32(input.beat),
        sanitize_f32(input.kiai),
        sanitize_f32(input.rms),
        sanitize_f32(input.peak_l),
        sanitize_f32(input.peak_r),
    ];
    for (i, val) in scalars.iter().enumerate() {
        let off = 32 + i * 4;
        out[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
    out[56..72].fill(0);
    for (i, &val) in input.spectrum.iter().enumerate() {
        let off = 72 + i * 4;
        out[off..off + 4].copy_from_slice(&sanitize_f32(val).to_le_bytes());
    }
    for (i, &val) in input.waveform.iter().enumerate() {
        let off = 200 + i * 4;
        out[off..off + 4].copy_from_slice(&sanitize_f32(val).to_le_bytes());
    }
}

/// Encodes a complete unmasked server-to-client WebSocket binary frame (`opcode 0x2`, 256-byte
/// `AMLK` payload) directly into a pre-allocated `[u8; 4 + 256]` buffer.
pub fn encode_audio_ws_frame(
    seq: u64,
    input: &WebViewAudioFrameInput,
    out: &mut [u8; AUDIO_WS_FRAME_BYTES],
) {
    out[0] = 0x82; // FIN = 1, opcode = 0x2 (binary)
    out[1] = 126; // 16-bit extended payload length, unmasked
    out[2..4].copy_from_slice(&(AUDIO_BINARY_FRAME_BYTES as u16).to_be_bytes());
    let payload: &mut [u8; AUDIO_BINARY_FRAME_BYTES] = (&mut out[4..AUDIO_WS_FRAME_BYTES])
        .try_into()
        .expect("audio frame slice length matches AUDIO_BINARY_FRAME_BYTES");
    encode_audio_binary_frame(seq, input, payload);
}

#[inline]
fn unix_now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

#[derive(Serialize)]
struct TypedEnvelope<'a, T: Serialize> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    payload: &'a T,
}

fn serialize_envelope<T: Serialize>(kind: &'static str, payload: &T) -> Arc<String> {
    let s = serde_json::to_string(&TypedEnvelope { kind, payload })
        .unwrap_or_else(|_| format!("{{\"type\":\"{kind}\"}}"));
    Arc::new(s)
}

// ============================================================================
// Constant-Time Token, CSPRNG & Minimal Pure-Rust SHA-1 (RFC 6455)
// ============================================================================

#[inline]
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    let len = a.len().max(b.len());
    for i in 0..len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= ba ^ bb;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(target_os = "windows")]
fn generate_session_token() -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut bytes = [0u8; 32];
    let status =
        unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status
        .ok()
        .map_err(|e| format!("生成 WebView2 会话令牌失败 (BCryptGenRandom): {e}"))?;
    Ok(encode_lower_hex(&bytes))
}

#[cfg(not(target_os = "windows"))]
fn generate_session_token() -> Result<String, String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    let mut f = std::fs::File::open("/dev/urandom")
        .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
    f.read_exact(&mut bytes)
        .map_err(|e| format!("failed to read /dev/urandom: {e}"))?;
    Ok(encode_lower_hex(&bytes))
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Minimal FIPS 180-4 SHA-1 implementation used solely for the RFC 6455 `Sec-WebSocket-Accept`
/// handshake header (not used for authentication or signatures).
fn sha1_digest(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((input.len() + 9 + 63) & !63);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn compute_ws_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    let digest = sha1_digest(combined.as_bytes());
    BASE64_STANDARD.encode(digest)
}

fn parse_command_json(raw: &str) -> Option<WebViewLyricsCommand> {
    let val: JsonValue = serde_json::from_str(raw).ok()?;
    let obj = match &val {
        JsonValue::Object(map) => map.clone(),
        JsonValue::String(inner) => match serde_json::from_str::<JsonValue>(inner).ok()? {
            JsonValue::Object(map) => map,
            _ => return None,
        },
        _ => return None,
    };
    let cmd = obj.get("cmd")?.as_str()?;
    match cmd {
        "play" => Some(WebViewLyricsCommand::Play),
        "pause" => Some(WebViewLyricsCommand::Pause),
        "toggle_play" => Some(WebViewLyricsCommand::TogglePlay),
        "next" => Some(WebViewLyricsCommand::Next),
        "prev" => Some(WebViewLyricsCommand::Prev),
        "seek" => {
            let ms = obj.get("ms")?.as_f64()?;
            if ms.is_finite() && ms >= 0.0 {
                Some(WebViewLyricsCommand::SeekMs(ms))
            } else {
                None
            }
        }
        _ => None,
    }
}

// ============================================================================
// Authenticated Local HTTP + RFC 6455 WebSocket Bridge Server
// ============================================================================

#[derive(Clone, Copy)]
struct AudioFrameSlot {
    seq: u64,
    frame: [u8; AUDIO_WS_FRAME_BYTES],
}

impl Default for AudioFrameSlot {
    fn default() -> Self {
        Self {
            seq: 0,
            frame: [0u8; AUDIO_WS_FRAME_BYTES],
        }
    }
}

#[derive(Clone)]
struct CoverAsset {
    bytes: Arc<Vec<u8>>,
    mime: &'static str,
    generation: u64,
}

enum BridgeSource {
    Inline {
        entry: String,
        html: String,
    },
    Directory {
        root_dir: PathBuf,
        canon_root: PathBuf,
        entry: String,
    },
}

struct BridgeShared {
    port: u16,
    token: String,
    csp: String,
    source: BridgeSource,
    cmd_tx: SyncSender<WebViewLyricsCommand>,
    ws_clients: AtomicUsize,
    clock_tx: watch::Sender<Arc<String>>,
    track_tx: watch::Sender<Arc<String>>,
    theme_tx: watch::Sender<Arc<String>>,
    lyrics_tx: watch::Sender<Arc<String>>,
    audio_tx: watch::Sender<AudioFrameSlot>,
    audio_seq: AtomicU64,
    track_state: Mutex<WebViewTrackState>,
    cover_state: Mutex<Option<CoverAsset>>,
    cover_seq: AtomicU64,
}

impl BridgeShared {
    fn current_cover_url(&self) -> String {
        let guard = self.cover_state.lock().ok();
        match guard.and_then(|g| g.as_ref().map(|c| c.generation)) {
            Some(gen) => format!("/cover?token={}&v={gen}", self.token),
            None => String::new(),
        }
    }

    fn broadcast_track_locked(&self, track: &mut WebViewTrackState, cover_gen: Option<u64>) {
        if let Some(gen) = cover_gen {
            track.cover_url = format!("/cover?token={}&v={gen}", self.token);
        } else {
            track.cover_url.clear();
        }
        let encoded = serialize_envelope("track", track);
        let _ = self.track_tx.send_replace(encoded);
    }
}

struct WsClientGuard {
    shared: Arc<BridgeShared>,
}

impl WsClientGuard {
    fn enter(shared: Arc<BridgeShared>) -> Self {
        shared.ws_clients.fetch_add(1, Ordering::SeqCst);
        Self { shared }
    }
}

impl Drop for WsClientGuard {
    fn drop(&mut self) {
        self.shared.ws_clients.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Ephemeral authenticated loopback HTTP + WebSocket bridge backing an active `WebView2` stage.
///
/// Independently startable and testable without requiring `WebView2Loader.dll` to be installed.
/// Dropping or calling [`Self::stop`] immediately closes the listener, drops all active
/// WebSocket connections, joins the single bridge thread, and decrements
/// [`ACTIVE_BRIDGE_SERVERS`].
pub struct WebViewBridgeServer {
    addr: SocketAddr,
    shared: Arc<BridgeShared>,
    cmd_rx: Option<Mutex<Receiver<WebViewLyricsCommand>>>,
    shutdown_tx: Option<watch::Sender<bool>>,
    worker_thread: Option<std::thread::JoinHandle<()>>,
    stopped: bool,
}

impl WebViewBridgeServer {
    /// Starts a new bridge server bound strictly to `127.0.0.1:0` with a fresh 256-bit token.
    pub fn start(spec: WebViewPluginSpec) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
        let mut server = Self::start_with_command_sender(spec, cmd_tx)?;
        server.cmd_rx = Some(Mutex::new(cmd_rx));
        Ok(server)
    }

    /// Starts a new bridge server forwarding client control commands to `cmd_tx`.
    pub fn start_with_command_sender(
        spec: WebViewPluginSpec,
        cmd_tx: SyncSender<WebViewLyricsCommand>,
    ) -> Result<Self, String> {
        let token = generate_session_token()?;
        let entry = spec.entry_file().to_string();
        let source = match spec {
            WebViewPluginSpec::BuiltinShowcase => BridgeSource::Inline {
                entry,
                html: REFERENCE_AURORA_WEBVIEW_HTML.to_string(),
            },
            WebViewPluginSpec::InlineHtml { html, .. } => BridgeSource::Inline { entry, html },
            WebViewPluginSpec::Directory { root_dir, .. } => {
                let canon_root = std::fs::canonicalize(&root_dir)
                    .map_err(|e| format!("无法解析 Web 歌词插件目录: {e}"))?;
                if !canon_root.is_dir() {
                    return Err("Web 歌词插件路径不是有效目录".to_string());
                }
                BridgeSource::Directory {
                    root_dir,
                    canon_root,
                    entry,
                }
            }
        };

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let (ready_tx, ready_rx) =
            mpsc::sync_channel::<Result<(SocketAddr, Arc<BridgeShared>), String>>(1);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("无法创建 WebView2 桥接运行时: {e}"))?;

        let worker_thread = std::thread::Builder::new()
            .name("amlight-wv2-bridge".to_string())
            .spawn(move || {
                rt.block_on(async move {
                    let listener = match TcpListener::bind("127.0.0.1:0").await {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("绑定本地桥接端口失败: {e}")));
                            return;
                        }
                    };
                    let addr = match listener.local_addr() {
                        Ok(a) => a,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("读取本地桥接地址失败: {e}")));
                            return;
                        }
                    };
                    let port = addr.port();
                    let csp = format!(
                        "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'self' ws://127.0.0.1:{port}; img-src 'self' data: blob:; font-src 'self' data:; frame-ancestors 'none'; object-src 'none'; base-uri 'none'"
                    );

                    let default_clock = WebViewClockState::default();
                    let default_track = WebViewTrackState::default();
                    let default_theme = WebViewThemeState::from_current_theme();
                    let default_lyrics = WebViewLyricsPayload::default();

                    let (clock_tx, _) = watch::channel(serialize_envelope("clock", &default_clock));
                    let (track_tx, _) = watch::channel(serialize_envelope("track", &default_track));
                    let (theme_tx, _) = watch::channel(serialize_envelope("theme", &default_theme));
                    let (lyrics_tx, _) =
                        watch::channel(serialize_envelope("lyrics", &default_lyrics));
                    let (audio_tx, _) = watch::channel(AudioFrameSlot::default());

                    let shared = Arc::new(BridgeShared {
                        port,
                        token,
                        csp,
                        source,
                        cmd_tx,
                        ws_clients: AtomicUsize::new(0),
                        clock_tx,
                        track_tx,
                        theme_tx,
                        lyrics_tx,
                        audio_tx,
                        audio_seq: AtomicU64::new(0),
                        track_state: Mutex::new(default_track),
                        cover_state: Mutex::new(None),
                        cover_seq: AtomicU64::new(0),
                    });

                    ACTIVE_BRIDGE_SERVERS.fetch_add(1, Ordering::SeqCst);
                    struct ActiveBridgeGuard;
                    impl Drop for ActiveBridgeGuard {
                        fn drop(&mut self) {
                            ACTIVE_BRIDGE_SERVERS.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _active_guard = ActiveBridgeGuard;

                    if ready_tx.send(Ok((addr, Arc::clone(&shared)))).is_err() {
                        return;
                    }

                    let mut tasks = tokio::task::JoinSet::new();
                    loop {
                        tokio::select! {
                            biased;
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            accepted = listener.accept() => {
                                match accepted {
                                    Ok((stream, _peer)) => {
                                        let _ = stream.set_nodelay(true);
                                        let conn_shared = Arc::clone(&shared);
                                        let conn_shutdown = shutdown_rx.clone();
                                        tasks.spawn(async move {
                                            handle_connection(stream, conn_shared, conn_shutdown).await;
                                        });
                                        while tasks.try_join_next().is_some() {}
                                    }
                                    Err(e) => {
                                        if matches!(
                                            e.kind(),
                                            ErrorKind::Interrupted | ErrorKind::WouldBlock
                                        ) {
                                            continue;
                                        }
                                        tokio::time::sleep(Duration::from_millis(5)).await;
                                    }
                                }
                            }
                        }
                    }

                    drop(listener);
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                });
                rt.shutdown_timeout(Duration::from_millis(200));
            })
            .map_err(|e| format!("无法启动 WebView2 桥接线程: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok((addr, shared))) => Ok(Self {
                addr,
                shared,
                cmd_rx: None,
                shutdown_tx: Some(shutdown_tx),
                worker_thread: Some(worker_thread),
                stopped: false,
            }),
            Ok(Err(err)) => {
                let _ = worker_thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker_thread.join();
                Err("WebView2 桥接线程在就绪前退出".to_string())
            }
        }
    }

    #[inline]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[inline]
    pub fn port(&self) -> u16 {
        self.shared.port
    }

    #[inline]
    pub fn token(&self) -> &str {
        &self.shared.token
    }

    #[inline]
    pub fn entry_url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/?token={}",
            self.shared.port, self.shared.token
        )
    }

    #[inline]
    pub fn allowed_origin_prefix(&self) -> String {
        format!("http://127.0.0.1:{}/", self.shared.port)
    }

    #[inline]
    pub fn ws_client_count(&self) -> usize {
        self.shared.ws_clients.load(Ordering::Acquire)
    }

    /// Pushes the latest pause-frozen playback clock anchor to connected WebSocket clients.
    pub fn push_clock(&self, clock: WebViewClockState) {
        let clean = clock.sanitized();
        let _ = self
            .shared
            .clock_tx
            .send_replace(serialize_envelope("clock", &clean));
    }

    /// Pushes updated track metadata, automatically attaching the authenticated `/cover` URL
    /// when a cover image is currently stored.
    pub fn push_track(&self, mut track: WebViewTrackState) {
        track.duration_ms = sanitize_nonneg_f64(track.duration_ms);
        let cover_gen = self
            .shared
            .cover_state
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.generation));
        if let Ok(mut guard) = self.shared.track_state.lock() {
            *guard = track;
            self.shared.broadcast_track_locked(&mut guard, cover_gen);
        }
    }

    /// Pushes updated theme colors to connected WebSocket clients.
    pub fn push_theme(&self, theme: WebViewThemeState) {
        let _ = self
            .shared
            .theme_tx
            .send_replace(serialize_envelope("theme", &theme));
    }

    /// Pushes a pre-converted [`WebViewLyricsPayload`] to connected WebSocket clients.
    pub fn push_lyrics(&self, payload: &WebViewLyricsPayload) {
        let _ = self
            .shared
            .lyrics_tx
            .send_replace(serialize_envelope("lyrics", payload));
    }

    /// Converts and pushes AM-Light's [`ParsedLyrics`] to connected WebSocket clients.
    pub fn push_parsed_lyrics(&self, parsed: &ParsedLyrics) {
        let payload = WebViewLyricsPayload::from_parsed_lyrics(parsed);
        self.push_lyrics(&payload);
    }

    /// Stores the authenticated cover image bytes and broadcasts an updated `track` envelope
    /// with a cache-busting `/cover?token=...&v=<gen>` URL.
    pub fn set_cover(&self, bytes: Vec<u8>, mime: &str) {
        if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
            self.clear_cover();
            return;
        }
        let safe_mime = normalize_cover_mime(mime, &bytes);
        let gen = self.shared.cover_seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = self.shared.cover_state.lock() {
            *guard = Some(CoverAsset {
                bytes: Arc::new(bytes),
                mime: safe_mime,
                generation: gen,
            });
        }
        if let Ok(mut track) = self.shared.track_state.lock() {
            self.shared.broadcast_track_locked(&mut track, Some(gen));
        }
    }

    /// Clears any stored cover image and updates the active `track` envelope.
    pub fn clear_cover(&self) {
        if let Ok(mut guard) = self.shared.cover_state.lock() {
            *guard = None;
        }
        if let Ok(mut track) = self.shared.track_state.lock() {
            self.shared.broadcast_track_locked(&mut track, None);
        }
    }

    /// Encodes and publishes a 256-byte `AMLK` binary audio frame directly into the pre-allocated
    /// `[u8; 4 + 256]` watch slot (zero heap allocation per tick).
    ///
    /// Returns `false` without locking when no WebSocket client is currently connected.
    pub fn push_audio_frame(&self, input: &WebViewAudioFrameInput) -> bool {
        if self.shared.ws_clients.load(Ordering::Acquire) == 0 {
            return false;
        }
        let seq = self.shared.audio_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared.audio_tx.send_modify(|slot| {
            slot.seq = seq;
            encode_audio_ws_frame(seq, input, &mut slot.frame);
        });
        true
    }

    /// Drains any pending commands sent by the web lyrics stage when constructed via [`Self::start`].
    pub fn drain_commands(&self) -> Vec<WebViewLyricsCommand> {
        let Some(ref rx_mutex) = self.cmd_rx else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Ok(rx) = rx_mutex.lock() {
            while let Ok(cmd) = rx.try_recv() {
                out.push(cmd);
            }
        }
        out
    }

    /// Returns the authenticated cover URL currently exposed by this server, if a cover is loaded.
    pub fn current_cover_url(&self) -> String {
        self.shared.current_cover_url()
    }

    /// Stops the bridge server synchronously, closing the listener and all WebSocket connections.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send_replace(true);
        }
        if let Some(handle) = self.worker_thread.take() {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for WebViewBridgeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn normalize_cover_mime(hint: &str, bytes: &[u8]) -> &'static str {
    let lower = hint.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => "image/png",
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/webp" => "image/webp",
        "image/gif" => "image/gif",
        _ => {
            if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
                "image/png"
            } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                "image/jpeg"
            } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                "image/webp"
            } else {
                "application/octet-stream"
            }
        }
    }
}

struct ParsedHttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    duplicate_host: bool,
}

async fn read_http_request(
    stream: &mut TcpStream,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Option<ParsedHttpRequest> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let deadline = tokio::time::Instant::now() + HTTP_READ_TIMEOUT;
    let header_end = loop {
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return None;
        }
        let n = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return None;
                }
                continue;
            }
            res = tokio::time::timeout_at(deadline, stream.read(&mut chunk)) => {
                match res {
                    Ok(Ok(0)) => return None,
                    Ok(Ok(n)) => n,
                    Ok(Err(_)) | Err(_) => return None,
                }
            }
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return None;
        }
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
    };

    let head = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let version = parts.next()?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return None;
    }

    let mut headers = HashMap::new();
    let mut duplicate_host = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once(':')?;
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_string();
        if key == "host" && headers.contains_key("host") {
            duplicate_host = true;
        }
        headers.insert(key, val);
    }

    Some(ParsedHttpRequest {
        method,
        target,
        headers,
        duplicate_host,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_allowed_host(host: &str, port: u16) -> bool {
    let expected_ip = format!("127.0.0.1:{port}");
    let expected_local = format!("localhost:{port}");
    host.eq_ignore_ascii_case(&expected_ip) || host.eq_ignore_ascii_case(&expected_local)
}

fn is_allowed_origin(origin: &str, port: u16) -> bool {
    let expected_ip = format!("http://127.0.0.1:{port}");
    let expected_local = format!("http://localhost:{port}");
    origin.eq_ignore_ascii_case(&expected_ip) || origin.eq_ignore_ascii_case(&expected_local)
}

fn extract_request_token<'a>(
    query: Option<&'a str>,
    headers: &'a HashMap<String, String>,
) -> Option<String> {
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "token" {
                    let decoded = percent_encoding::percent_decode_str(v)
                        .decode_utf8()
                        .ok()?;
                    return Some(decoded.into_owned());
                }
            }
        }
    }
    if let Some(auth) = headers.get("authorization") {
        let trimmed = auth.trim();
        if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
            return Some(trimmed[7..].trim().to_string());
        }
    }
    None
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    csp: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: {csp}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    if !body.is_empty() {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.flush().await;
}

async fn handle_connection(
    mut stream: TcpStream,
    shared: Arc<BridgeShared>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let Some(req) = read_http_request(&mut stream, &mut shutdown_rx).await else {
        return;
    };

    if req.method != "GET" {
        write_http_response(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Method Not Allowed",
        )
        .await;
        return;
    }

    // Strict Host validation (prevents DNS rebinding).
    let host_ok = !req.duplicate_host
        && req
            .headers
            .get("host")
            .is_some_and(|h| is_allowed_host(h, shared.port));
    if !host_ok {
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Forbidden Host",
        )
        .await;
        return;
    }

    // Strict Origin validation when present (prevents cross-origin browser requests / CSWSH).
    if let Some(origin) = req.headers.get("origin") {
        if !is_allowed_origin(origin, shared.port) {
            write_http_response(
                &mut stream,
                403,
                "Forbidden",
                "text/plain; charset=utf-8",
                &shared.csp,
                b"Forbidden Origin",
            )
            .await;
            return;
        }
    }

    let (raw_path, query) = match req.target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (req.target.as_str(), None),
    };

    // Strict constant-time 256-bit session token validation.
    let token_ok = extract_request_token(query, &req.headers)
        .is_some_and(|tok| constant_time_eq(tok.as_bytes(), shared.token.as_bytes()));
    if !token_ok {
        write_http_response(
            &mut stream,
            401,
            "Unauthorized",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Unauthorized",
        )
        .await;
        return;
    }

    if !raw_path.starts_with('/') {
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Forbidden Path",
        )
        .await;
        return;
    }

    // Reject path traversal & encoded separators up front before routing.
    if has_forbidden_raw_path_tokens(raw_path) {
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Forbidden Path",
        )
        .await;
        return;
    }

    match raw_path {
        "/am-lyrics-bridge.js" => {
            write_http_response(
                &mut stream,
                200,
                "OK",
                "application/javascript; charset=utf-8",
                &shared.csp,
                AM_LYRICS_BRIDGE_JS.as_bytes(),
            )
            .await;
        }
        "/cover" => {
            let cover = shared.cover_state.lock().ok().and_then(|g| g.clone());
            match cover {
                Some(asset) => {
                    write_http_response(
                        &mut stream,
                        200,
                        "OK",
                        asset.mime,
                        &shared.csp,
                        &asset.bytes,
                    )
                    .await;
                }
                None => {
                    write_http_response(
                        &mut stream,
                        404,
                        "Not Found",
                        "text/plain; charset=utf-8",
                        &shared.csp,
                        b"No Cover",
                    )
                    .await;
                }
            }
        }
        "/ws" => {
            handle_ws_upgrade(stream, &req, shared, shutdown_rx).await;
        }
        "/" => {
            serve_entry_html(&mut stream, &shared).await;
        }
        other => {
            let rel = &other[1..];
            serve_static_asset(&mut stream, &shared, rel).await;
        }
    }
}

fn has_forbidden_raw_path_tokens(raw_path: &str) -> bool {
    let lower = raw_path.to_ascii_lowercase();
    lower.contains("..")
        || lower.contains('\\')
        || lower.contains('\0')
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains("%00")
        || lower.contains(':')
}

fn inject_bridge_script(html: &str, token: &str) -> String {
    if html.contains("am-lyrics-bridge.js") {
        return html.to_string();
    }
    let tag = format!("<script src=\"/am-lyrics-bridge.js?token={token}\"></script>");
    // `to_ascii_lowercase` strictly preserves UTF-8 byte offsets in Rust.
    let lower = html.to_ascii_lowercase();
    if let Some(pos) = lower.find("</head>") {
        let mut out = String::with_capacity(html.len() + tag.len() + 1);
        out.push_str(&html[..pos]);
        out.push_str(&tag);
        out.push('\n');
        out.push_str(&html[pos..]);
        out
    } else {
        let mut out = String::with_capacity(html.len() + tag.len() + 1);
        out.push_str(&tag);
        out.push('\n');
        out.push_str(html);
        out
    }
}

async fn serve_entry_html(stream: &mut TcpStream, shared: &BridgeShared) {
    match &shared.source {
        BridgeSource::Inline { html, .. } => {
            let body = inject_bridge_script(html, &shared.token);
            write_http_response(
                stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                &shared.csp,
                body.as_bytes(),
            )
            .await;
        }
        BridgeSource::Directory {
            root_dir,
            canon_root,
            entry,
        } => {
            if has_forbidden_raw_path_tokens(entry) {
                write_http_response(
                    stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    &shared.csp,
                    b"Forbidden Entry",
                )
                .await;
                return;
            }
            match read_contained_file(root_dir, canon_root, entry) {
                Ok(bytes) => {
                    let html = String::from_utf8_lossy(&bytes);
                    let body = inject_bridge_script(&html, &shared.token);
                    write_http_response(
                        stream,
                        200,
                        "OK",
                        "text/html; charset=utf-8",
                        &shared.csp,
                        body.as_bytes(),
                    )
                    .await;
                }
                Err(code) => {
                    let reason = if code == 403 { "Forbidden" } else { "Not Found" };
                    write_http_response(
                        stream,
                        code,
                        reason,
                        "text/plain; charset=utf-8",
                        &shared.csp,
                        reason.as_bytes(),
                    )
                    .await;
                }
            }
        }
    }
}

async fn serve_static_asset(stream: &mut TcpStream, shared: &BridgeShared, rel: &str) {
    match &shared.source {
        BridgeSource::Inline { entry, html } => {
            if rel == entry.as_str() {
                let body = inject_bridge_script(html, &shared.token);
                write_http_response(
                    stream,
                    200,
                    "OK",
                    "text/html; charset=utf-8",
                    &shared.csp,
                    body.as_bytes(),
                )
                .await;
            } else {
                write_http_response(
                    stream,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    &shared.csp,
                    b"Not Found",
                )
                .await;
            }
        }
        BridgeSource::Directory {
            root_dir,
            canon_root,
            entry,
        } => {
            let Ok(decoded) = percent_encoding::percent_decode_str(rel).decode_utf8() else {
                write_http_response(
                    stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    &shared.csp,
                    b"Forbidden Path",
                )
                .await;
                return;
            };
            let decoded_str = decoded.as_ref();
            if decoded_str.is_empty()
                || decoded_str.contains('\\')
                || decoded_str.contains('\0')
                || decoded_str.contains("..")
                || decoded_str.contains(':')
            {
                write_http_response(
                    stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    &shared.csp,
                    b"Forbidden Path",
                )
                .await;
                return;
            }
            match read_contained_file(root_dir, canon_root, decoded_str) {
                Ok(bytes) => {
                    let is_entry = decoded_str.eq_ignore_ascii_case(entry);
                    let mime = mime_for_path(decoded_str);
                    if is_entry || mime.starts_with("text/html") {
                        let html = String::from_utf8_lossy(&bytes);
                        let body = inject_bridge_script(&html, &shared.token);
                        write_http_response(
                            stream,
                            200,
                            "OK",
                            "text/html; charset=utf-8",
                            &shared.csp,
                            body.as_bytes(),
                        )
                        .await;
                    } else {
                        write_http_response(stream, 200, "OK", mime, &shared.csp, &bytes).await;
                    }
                }
                Err(code) => {
                    let reason = if code == 403 { "Forbidden" } else { "Not Found" };
                    write_http_response(
                        stream,
                        code,
                        reason,
                        "text/plain; charset=utf-8",
                        &shared.csp,
                        reason.as_bytes(),
                    )
                    .await;
                }
            }
        }
    }
}

fn read_contained_file(root_dir: &Path, canon_root: &Path, rel: &str) -> Result<Vec<u8>, u16> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err(403);
    }
    let mut cursor = root_dir.to_path_buf();
    let mut saw_normal = false;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => {
                saw_normal = true;
                cursor.push(part);
                match std::fs::symlink_metadata(&cursor) {
                    Ok(meta) => {
                        if is_reparse_point(&meta) {
                            return Err(403);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => return Err(404),
                    Err(_) => return Err(403),
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(403),
        }
    }
    if !saw_normal {
        return Err(403);
    }
    let canon = std::fs::canonicalize(&cursor).map_err(|_| 403u16)?;
    if !canon.starts_with(canon_root) || canon == canon_root {
        return Err(403);
    }
    let meta = std::fs::metadata(&canon).map_err(|_| 403u16)?;
    if !meta.is_file() || meta.len() > MAX_STATIC_ASSET_BYTES {
        return Err(403);
    }
    std::fs::read(&canon).map_err(|_| 403u16)
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn write_ws_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = [0u8; 10];
    header[0] = 0x80 | (opcode & 0x0F);
    let len = payload.len();
    let hdr_len = if len < 126 {
        header[1] = len as u8;
        2
    } else if len <= u16::MAX as usize {
        header[1] = 126;
        header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        4
    } else {
        header[1] = 127;
        header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };
    writer.write_all(&header[..hdr_len]).await?;
    if !payload.is_empty() {
        writer.write_all(payload).await?;
    }
    Ok(())
}

enum WsClientFrame {
    Text(String),
    Ping(Vec<u8>),
    Pong,
    Close,
    Ignore,
}

async fn read_ws_client_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    frag_buf: &mut Vec<u8>,
    frag_is_text: &mut bool,
) -> std::io::Result<WsClientFrame> {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr).await?;
    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    if !masked {
        // RFC 6455 section 5.1: all client-to-server frames MUST be masked.
        return Ok(WsClientFrame::Close);
    }
    let len7 = (hdr[1] & 0x7F) as u64;
    let payload_len = match len7 {
        0..=125 => len7 as usize,
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).await?;
            u16::from_be_bytes(ext) as usize
        }
        _ => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).await?;
            let v = u64::from_be_bytes(ext);
            if v > MAX_WS_INCOMING_BYTES as u64 {
                return Ok(WsClientFrame::Close);
            }
            v as usize
        }
    };
    if payload_len > MAX_WS_INCOMING_BYTES {
        return Ok(WsClientFrame::Close);
    }
    let mut mask = [0u8; 4];
    reader.read_exact(&mut mask).await?;
    let mut data = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut data).await?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }

    match opcode {
        0x8 => Ok(WsClientFrame::Close),
        0x9 => Ok(WsClientFrame::Ping(data)),
        0xA => Ok(WsClientFrame::Pong),
        0x1 => {
            frag_buf.clear();
            if fin {
                *frag_is_text = false;
                Ok(String::from_utf8(data)
                    .map(WsClientFrame::Text)
                    .unwrap_or(WsClientFrame::Close))
            } else {
                *frag_is_text = true;
                frag_buf.extend_from_slice(&data);
                Ok(WsClientFrame::Ignore)
            }
        }
        0x0 if *frag_is_text => {
            if frag_buf.len().saturating_add(data.len()) > MAX_WS_INCOMING_BYTES {
                return Ok(WsClientFrame::Close);
            }
            frag_buf.extend_from_slice(&data);
            if fin {
                *frag_is_text = false;
                let taken = std::mem::take(frag_buf);
                Ok(String::from_utf8(taken)
                    .map(WsClientFrame::Text)
                    .unwrap_or(WsClientFrame::Close))
            } else {
                Ok(WsClientFrame::Ignore)
            }
        }
        _ => Ok(WsClientFrame::Ignore),
    }
}

async fn handle_ws_upgrade(
    mut stream: TcpStream,
    req: &ParsedHttpRequest,
    shared: Arc<BridgeShared>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let upgrade_ok = req
        .headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let conn_ok = req.headers.get("connection").is_some_and(|v| {
        v.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
    });
    let ws_key = req.headers.get("sec-websocket-key").map(String::as_str);
    let version_ok = req
        .headers
        .get("sec-websocket-version")
        .is_none_or(|v| v.trim() == "13");

    let (true, true, Some(key), true) = (upgrade_ok, conn_ok, ws_key, version_ok) else {
        write_http_response(
            &mut stream,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            &shared.csp,
            b"Invalid WebSocket Upgrade",
        )
        .await;
        return;
    };

    let accept = compute_ws_accept_key(key);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         Content-Security-Policy: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\r\n",
        shared.csp
    );
    if stream.write_all(response.as_bytes()).await.is_err() {
        return;
    }

    let _client_guard = WsClientGuard::enter(Arc::clone(&shared));
    let mut clock_rx = shared.clock_tx.subscribe();
    let mut track_rx = shared.track_tx.subscribe();
    let mut theme_rx = shared.theme_tx.subscribe();
    let mut lyrics_rx = shared.lyrics_tx.subscribe();
    let mut audio_rx = shared.audio_tx.subscribe();
    let _ = audio_rx.borrow_and_update();

    let (mut reader, mut writer) = stream.into_split();

    // Emit initial snapshot envelopes immediately upon connection.
    let initial = [
        Arc::clone(&*clock_rx.borrow_and_update()),
        Arc::clone(&*track_rx.borrow_and_update()),
        Arc::clone(&*theme_rx.borrow_and_update()),
        Arc::clone(&*lyrics_rx.borrow_and_update()),
    ];
    for msg in &initial {
        if write_ws_frame(&mut writer, 0x1, msg.as_bytes()).await.is_err() {
            return;
        }
    }

    let mut frag_buf = Vec::new();
    let mut frag_is_text = false;
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = write_ws_frame(&mut writer, 0x8, &[]).await;
                    let _ = writer.shutdown().await;
                    break;
                }
            }
            res = clock_rx.changed() => {
                if res.is_err() { break; }
                let msg = Arc::clone(&*clock_rx.borrow_and_update());
                if write_ws_frame(&mut writer, 0x1, msg.as_bytes()).await.is_err() { break; }
            }
            res = track_rx.changed() => {
                if res.is_err() { break; }
                let msg = Arc::clone(&*track_rx.borrow_and_update());
                if write_ws_frame(&mut writer, 0x1, msg.as_bytes()).await.is_err() { break; }
            }
            res = theme_rx.changed() => {
                if res.is_err() { break; }
                let msg = Arc::clone(&*theme_rx.borrow_and_update());
                if write_ws_frame(&mut writer, 0x1, msg.as_bytes()).await.is_err() { break; }
            }
            res = lyrics_rx.changed() => {
                if res.is_err() { break; }
                let msg = Arc::clone(&*lyrics_rx.borrow_and_update());
                if write_ws_frame(&mut writer, 0x1, msg.as_bytes()).await.is_err() { break; }
            }
            res = audio_rx.changed() => {
                if res.is_err() { break; }
                let slot = *audio_rx.borrow_and_update();
                if slot.seq != 0 && writer.write_all(&slot.frame).await.is_err() {
                    break;
                }
            }
            incoming = read_ws_client_frame(&mut reader, &mut frag_buf, &mut frag_is_text) => {
                match incoming {
                    Ok(WsClientFrame::Text(text)) => {
                        if let Some(cmd) = parse_command_json(&text) {
                            let _ = shared.cmd_tx.try_send(cmd);
                        }
                    }
                    Ok(WsClientFrame::Ping(payload)) => {
                        let bounded = &payload[..payload.len().min(125)];
                        if write_ws_frame(&mut writer, 0xA, bounded).await.is_err() { break; }
                    }
                    Ok(WsClientFrame::Pong | WsClientFrame::Ignore) => {}
                    Ok(WsClientFrame::Close) | Err(_) => {
                        let _ = write_ws_frame(&mut writer, 0x8, &[]).await;
                        break;
                    }
                }
            }
        }
    }
}

// ============================================================================
// System Edge WebView2 Detection & Dynamic Raw COM Loader (Windows)
// ============================================================================

/// Probes the host Windows installation for Microsoft Edge `WebView2` runtime and loader DLL
/// without loading any DLL into the current process.
pub fn detect_system_webview2() -> WebViewAvailability {
    #[cfg(target_os = "windows")]
    {
        win32_com::detect_system_webview2_impl()
    }
    #[cfg(not(target_os = "windows"))]
    {
        WebViewAvailability::RuntimeMissing {
            message: RUNTIME_MISSING_MSG.to_string(),
            download_url: WEBVIEW2_DOWNLOAD_URL,
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_com {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::AtomicU32;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, FreeLibrary, HMODULE, HWND, RECT};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LoadLibraryW, LOAD_WITH_ALTERED_SEARCH_PATH,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
    const E_POINTER: i32 = 0x8000_4003_u32 as i32;

    const WEBVIEW2_RUNTIME_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

    const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
    const IID_ENV_COMPLETED_HANDLER: GUID =
        GUID::from_u128(0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d);
    const IID_CONTROLLER_COMPLETED_HANDLER: GUID =
        GUID::from_u128(0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c);
    const IID_NAVIGATION_STARTING_HANDLER: GUID =
        GUID::from_u128(0x9adbe429_f36d_432b_9ddc_f8881fbd76e3);
    const IID_NEW_WINDOW_REQUESTED_HANDLER: GUID =
        GUID::from_u128(0xd4c185fe_c81c_4989_97af_2d3fa7ab5651);
    const IID_WEB_MESSAGE_RECEIVED_HANDLER: GUID =
        GUID::from_u128(0x57213f19_00e6_49fa_8e07_898ea01ecbd2);

    type FnCreateEnvWithOptions = unsafe extern "system" fn(
        browser_executable_folder: *const u16,
        user_data_folder: *const u16,
        environment_options: *mut c_void,
        environment_created_handler: *mut c_void,
    ) -> i32;

    type FnCreateEnvWithOptionsInternal = unsafe extern "system" fn(
        check_running_instance: u8,
        runtime_type: i32,
        user_data_folder: *const u16,
        environment_options: *mut c_void,
        environment_created_handler: *mut c_void,
    ) -> i32;

    type FnDllCanUnloadNow = unsafe extern "system" fn() -> i32;

    // ------------------------------------------------------------------------
    // Raw #[repr(C)] COM Vtables (Microsoft WebView2.h 1.0 exact slot order)
    // ------------------------------------------------------------------------

    #[repr(C)]
    #[allow(dead_code)]
    struct IUnknownVtbl {
        // slot 0
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        // slot 1
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        // slot 2
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2EnvironmentVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        create_core_webview2_controller:
            unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32,
        // slot 4
        create_web_resource_response: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            i32,
            *const u16,
            *const u16,
            *mut *mut c_void,
        ) -> i32,
        // slot 5
        get_browser_version_string:
            unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 6
        add_new_browser_version_available:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 7
        remove_new_browser_version_available:
            unsafe extern "system" fn(*mut c_void, i64) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2ControllerVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_is_visible: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 4
        put_is_visible: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 5
        get_bounds: unsafe extern "system" fn(*mut c_void, *mut RECT) -> i32,
        // slot 6
        put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32,
        // slot 7
        get_zoom_factor: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32,
        // slot 8
        put_zoom_factor: unsafe extern "system" fn(*mut c_void, f64) -> i32,
        // slot 9
        add_zoom_factor_changed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 10
        remove_zoom_factor_changed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 11
        set_bounds_and_zoom_factor: unsafe extern "system" fn(*mut c_void, RECT, f64) -> i32,
        // slot 12
        move_focus: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 13
        add_move_focus_requested:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 14
        remove_move_focus_requested: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 15
        add_got_focus: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 16
        remove_got_focus: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 17
        add_lost_focus: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 18
        remove_lost_focus: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 19
        add_accelerator_key_pressed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 20
        remove_accelerator_key_pressed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 21
        get_parent_window: unsafe extern "system" fn(*mut c_void, *mut HWND) -> i32,
        // slot 22
        put_parent_window: unsafe extern "system" fn(*mut c_void, HWND) -> i32,
        // slot 23
        notify_parent_window_position_changed: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 24
        close: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 25
        get_core_webview2: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2Vtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_settings: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
        // slot 4
        get_source: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 5
        navigate: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 6
        navigate_to_string: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 7
        add_navigation_starting:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 8
        remove_navigation_starting: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 9
        add_content_loading: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 10
        remove_content_loading: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 11
        add_source_changed: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 12
        remove_source_changed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 13
        add_history_changed: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 14
        remove_history_changed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 15
        add_navigation_completed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 16
        remove_navigation_completed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 17
        add_frame_navigation_starting:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 18
        remove_frame_navigation_starting: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 19
        add_frame_navigation_completed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 20
        remove_frame_navigation_completed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 21
        add_script_dialog_opening:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 22
        remove_script_dialog_opening: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 23
        add_permission_requested:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 24
        remove_permission_requested: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 25
        add_process_failed: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 26
        remove_process_failed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 27
        add_script_to_execute_on_document_created:
            unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32,
        // slot 28
        remove_script_to_execute_on_document_created:
            unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 29
        execute_script: unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32,
        // slot 30
        capture_preview:
            unsafe extern "system" fn(*mut c_void, i32, *mut c_void, *mut c_void) -> i32,
        // slot 31
        reload: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 32
        post_web_message_as_json: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 33
        post_web_message_as_string: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 34
        add_web_message_received:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 35
        remove_web_message_received: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 36
        call_dev_tools_protocol_method:
            unsafe extern "system" fn(*mut c_void, *const u16, *const u16, *mut c_void) -> i32,
        // slot 37
        get_browser_process_id: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        // slot 38
        get_can_go_back: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 39
        get_can_go_forward: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 40
        go_back: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 41
        go_forward: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 42
        get_dev_tools_protocol_event_receiver:
            unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32,
        // slot 43
        stop: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 44
        add_new_window_requested:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 45
        remove_new_window_requested: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 46
        add_document_title_changed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 47
        remove_document_title_changed: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 48
        get_document_title: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 49
        add_host_object_to_script:
            unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32,
        // slot 50
        remove_host_object_to_script: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // slot 51
        open_dev_tools_window: unsafe extern "system" fn(*mut c_void) -> i32,
        // slot 52
        add_contains_full_screen_element_changed:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 53
        remove_contains_full_screen_element_changed:
            unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 54
        get_contains_full_screen_element: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 55
        add_web_resource_requested:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 56
        remove_web_resource_requested: unsafe extern "system" fn(*mut c_void, i64) -> i32,
        // slot 57
        add_web_resource_requested_filter:
            unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
        // slot 58
        remove_web_resource_requested_filter:
            unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
        // slot 59
        add_window_close_requested:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32,
        // slot 60
        remove_window_close_requested: unsafe extern "system" fn(*mut c_void, i64) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2SettingsVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_is_script_enabled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 4
        put_is_script_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 5
        get_is_web_message_enabled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 6
        put_is_web_message_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 7
        get_are_default_script_dialogs_enabled:
            unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 8
        put_are_default_script_dialogs_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 9
        get_is_status_bar_enabled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 10
        put_is_status_bar_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 11
        get_are_dev_tools_enabled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 12
        put_are_dev_tools_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 13
        get_are_default_context_menus_enabled:
            unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 14
        put_are_default_context_menus_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 15
        get_are_host_objects_allowed: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 16
        put_are_host_objects_allowed: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 17
        get_is_zoom_control_enabled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 18
        put_is_zoom_control_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 19
        get_is_built_in_error_page_enabled:
            unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 20
        put_is_built_in_error_page_enabled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2NavigationStartingEventArgsVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_uri: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 4
        get_is_user_initiated: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 5
        get_is_redirected: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 6
        get_request_headers: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
        // slot 7
        get_cancel: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 8
        put_cancel: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 9
        get_navigation_id: unsafe extern "system" fn(*mut c_void, *mut u64) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2NewWindowRequestedEventArgsVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_uri: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 4
        put_new_window: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        // slot 5
        get_new_window: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
        // slot 6
        put_handled: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        // slot 7
        get_handled: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 8
        get_is_user_initiated: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
        // slot 9
        get_deferral: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
        // slot 10
        get_window_features: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct ICoreWebView2WebMessageReceivedEventArgsVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        get_source: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 4
        get_web_message_as_json: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
        // slot 5
        try_get_web_message_as_string:
            unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
    }

    #[repr(C)]
    struct CompletedHandlerVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        invoke: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
    }

    #[repr(C)]
    struct EventHandlerVtbl {
        // slots 0..=2
        base: IUnknownVtbl,
        // slot 3
        invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
    }

    #[inline]
    unsafe fn vtbl_of<V>(obj: *mut c_void) -> &'static V {
        &**(obj as *const *const V)
    }

    #[inline]
    unsafe fn com_add_ref(obj: *mut c_void) {
        if !obj.is_null() {
            (vtbl_of::<IUnknownVtbl>(obj).add_ref)(obj);
        }
    }

    #[inline]
    unsafe fn com_release(obj: *mut c_void) {
        if !obj.is_null() {
            (vtbl_of::<IUnknownVtbl>(obj).release)(obj);
        }
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn take_co_task_mem_string(ptr: *mut u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        CoTaskMemFree(Some(ptr.cast::<c_void>()));
        Some(text)
    }

    fn bounds_to_rect(b: WebViewBounds) -> RECT {
        RECT {
            left: b.x,
            top: b.y,
            right: b.x.saturating_add(b.width.max(0)),
            bottom: b.y.saturating_add(b.height.max(0)),
        }
    }

    // ------------------------------------------------------------------------
    // Registry Probe & Candidate Loader Discovery
    // ------------------------------------------------------------------------

    fn read_reg_sz(hkey_root: isize, subkey: &str, value_name: &str) -> Option<String> {
        const KEY_READ: u32 = 0x0002_0019;
        const REG_SZ: u32 = 1;
        const REG_EXPAND_SZ: u32 = 2;

        #[link(name = "advapi32")]
        extern "system" {
            fn RegOpenKeyExW(
                hkey: isize,
                subkey: *const u16,
                options: u32,
                sam_desired: u32,
                result: *mut isize,
            ) -> i32;
            fn RegQueryValueExW(
                hkey: isize,
                value_name: *const u16,
                reserved: *const u32,
                val_type: *mut u32,
                data: *mut u8,
                data_len: *mut u32,
            ) -> i32;
            fn RegCloseKey(hkey: isize) -> i32;
        }

        let subkey_w = to_wide_nul(subkey);
        let value_w = to_wide_nul(value_name);
        unsafe {
            let mut hkey: isize = 0;
            if RegOpenKeyExW(hkey_root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 || hkey == 0
            {
                return None;
            }
            let mut val_type: u32 = 0;
            let mut data_len: u32 = 0;
            let status_size = RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                ptr::null(),
                &mut val_type,
                ptr::null_mut(),
                &mut data_len,
            );
            if status_size != 0
                || data_len == 0
                || data_len > 32 * 1024
                || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
            {
                let _ = RegCloseKey(hkey);
                return None;
            }
            let mut wide = vec![0u16; (data_len as usize).div_ceil(2)];
            let mut actual_len = (wide.len() * 2) as u32;
            let status_val = RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                ptr::null(),
                &mut val_type,
                wide.as_mut_ptr().cast::<u8>(),
                &mut actual_len,
            );
            let _ = RegCloseKey(hkey);
            if status_val != 0 {
                return None;
            }
            let units = (actual_len as usize / 2).min(wide.len());
            let mut s = String::from_utf16_lossy(&wide[..units]);
            while s.ends_with('\0') {
                s.pop();
            }
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
    }

    fn probe_registry_runtime() -> Option<(String, Option<String>)> {
        const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
        const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;

        let wow64 = format!(
            "SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_RUNTIME_GUID}"
        );
        let native = format!("SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_RUNTIME_GUID}");
        let probes = [
            (HKEY_LOCAL_MACHINE, wow64.as_str()),
            (HKEY_CURRENT_USER, native.as_str()),
            (HKEY_LOCAL_MACHINE, native.as_str()),
        ];

        for (root, subkey) in probes {
            if let Some(pv) = read_reg_sz(root, subkey, "pv") {
                if !pv.is_empty() && pv != "0.0.0.0" {
                    let location = read_reg_sz(root, subkey, "location");
                    return Some((pv, location));
                }
            }
        }
        None
    }

    fn current_ebwebview_arch() -> &'static str {
        if cfg!(target_arch = "x86_64") {
            "x64"
        } else if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86"
        }
    }

    fn candidate_loader_paths(runtime_version: &str, reg_location: Option<&str>) -> Vec<PathBuf> {
        let mut out = Vec::with_capacity(6);
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                out.push(dir.join("WebView2Loader.dll"));
            }
        }
        let sys_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        out.push(sys_root.join("System32").join("WebView2Loader.dll"));

        let arch = current_ebwebview_arch();
        if let Some(loc) = reg_location {
            out.push(
                PathBuf::from(loc)
                    .join(runtime_version)
                    .join("EBWebView")
                    .join(arch)
                    .join("EmbeddedBrowserWebView.dll"),
            );
        }
        let pf86 = PathBuf::from(r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application")
            .join(runtime_version)
            .join("EBWebView")
            .join(arch)
            .join("EmbeddedBrowserWebView.dll");
        if !out.contains(&pf86) {
            out.push(pf86);
        }
        let pf = PathBuf::from(r"C:\Program Files\Microsoft\EdgeWebView\Application")
            .join(runtime_version)
            .join("EBWebView")
            .join(arch)
            .join("EmbeddedBrowserWebView.dll");
        if !out.contains(&pf) {
            out.push(pf);
        }
        out
    }

    pub(super) fn detect_system_webview2_impl() -> WebViewAvailability {
        let Some((runtime_version, reg_location)) = probe_registry_runtime() else {
            return WebViewAvailability::RuntimeMissing {
                message: RUNTIME_MISSING_MSG.to_string(),
                download_url: WEBVIEW2_DOWNLOAD_URL,
            };
        };
        let candidates = candidate_loader_paths(&runtime_version, reg_location.as_deref());
        if let Some(loader_path) = candidates.into_iter().find(|p| p.is_file()) {
            WebViewAvailability::Available {
                runtime_version,
                loader_path: Some(loader_path),
            }
        } else {
            WebViewAvailability::LoaderMissing {
                runtime_version,
                message: LOADER_MISSING_MSG.to_string(),
                download_url: WEBVIEW2_DOWNLOAD_URL,
            }
        }
    }

    // ------------------------------------------------------------------------
    // Ref-Counted Dynamic DLL Guard (FreeLibrary after last COM Release)
    // ------------------------------------------------------------------------

    #[derive(Clone, Copy)]
    enum CreateEnvEntry {
        Loader(FnCreateEnvWithOptions),
        Embedded(FnCreateEnvWithOptionsInternal),
    }

    pub(super) struct WebView2Module {
        hmodule: isize,
        entry: CreateEnvEntry,
        dll_can_unload_now: Option<FnDllCanUnloadNow>,
        is_embedded: bool,
    }

    // SAFETY: `HMODULE` and resolved function pointers are process-wide immutable values;
    // `FreeLibrary` runs only once when the final `Arc<WebView2Module>` drops after every
    // COM interface and callback has been released.
    unsafe impl Send for WebView2Module {}
    unsafe impl Sync for WebView2Module {}

    impl WebView2Module {
        fn load(path: &Path) -> Result<Arc<Self>, String> {
            let wide = to_wide_nul(&path.to_string_lossy());
            let is_embedded = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("EmbeddedBrowserWebView.dll"));

            let hmodule = unsafe {
                if is_embedded {
                    LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
                        .or_else(|_| LoadLibraryW(PCWSTR(wide.as_ptr())))
                } else {
                    LoadLibraryW(PCWSTR(wide.as_ptr()))
                }
            }
            .map_err(|e| format!("加载 {} 失败: {e}", path.display()))?;

            if hmodule.is_invalid() {
                return Err(format!("加载 {} 返回无效模块句柄", path.display()));
            }

            let entry = unsafe {
                if let Some(f) =
                    GetProcAddress(hmodule, windows::core::s!("CreateCoreWebView2EnvironmentWithOptions"))
                {
                    Some(CreateEnvEntry::Loader(std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        FnCreateEnvWithOptions,
                    >(f)))
                } else if let Some(f) = GetProcAddress(
                    hmodule,
                    windows::core::s!("CreateWebViewEnvironmentWithOptionsInternal"),
                ) {
                    Some(CreateEnvEntry::Embedded(std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        FnCreateEnvWithOptionsInternal,
                    >(f)))
                } else {
                    None
                }
            };

            let Some(entry) = entry else {
                unsafe {
                    let _ = FreeLibrary(hmodule);
                }
                return Err(format!("{} 缺少 WebView2 环境创建导出函数", path.display()));
            };

            let dll_can_unload_now = unsafe {
                GetProcAddress(hmodule, windows::core::s!("DllCanUnloadNow")).map(|f| {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, FnDllCanUnloadNow>(
                        f,
                    )
                })
            };

            Ok(Arc::new(Self {
                hmodule: hmodule.0 as isize,
                entry,
                dll_can_unload_now,
                is_embedded,
            }))
        }

        unsafe fn create_environment(
            &self,
            user_data_folder: &[u16],
            handler: *mut c_void,
        ) -> i32 {
            match self.entry {
                CreateEnvEntry::Loader(f) => {
                    f(ptr::null(), user_data_folder.as_ptr(), ptr::null_mut(), handler)
                }
                CreateEnvEntry::Embedded(f) => {
                    // `check_running_instance = 1`, `runtime_type = 0` (`kInstalled` / Evergreen).
                    f(1, 0, user_data_folder.as_ptr(), ptr::null_mut(), handler)
                }
            }
        }
    }

    impl Drop for WebView2Module {
        fn drop(&mut self) {
            if self.hmodule == 0 {
                return;
            }
            let hmodule = HMODULE(self.hmodule as *mut c_void);
            unsafe {
                if let Some(can_unload) = self.dll_can_unload_now {
                    let mut ok = can_unload() == S_OK;
                    if !ok && self.is_embedded {
                        for _ in 0..10 {
                            std::thread::sleep(Duration::from_millis(5));
                            if can_unload() == S_OK {
                                ok = true;
                                break;
                            }
                        }
                    }
                    if ok {
                        let _ = FreeLibrary(hmodule);
                    }
                } else {
                    let _ = FreeLibrary(hmodule);
                }
            }
            self.hmodule = 0;
        }
    }

    // ------------------------------------------------------------------------
    // Ref-Counted Rust COM Callback Implementations
    // ------------------------------------------------------------------------

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) enum ComPhase {
        CreatingEnv,
        CreatingController,
        Ready,
        Failed(String),
        Closed,
    }

    pub(super) struct ComSessionSlot {
        pub(super) phase: ComPhase,
        parent_hwnd: isize,
        bounds: WebViewBounds,
        visible: bool,
        entry_url: String,
        allowed_prefix: String,
        cmd_tx: SyncSender<WebViewLyricsCommand>,
        cancelled: Arc<AtomicBool>,
        // Raw COM interface pointers stored as `usize`; touched strictly on the STA UI thread.
        env: usize,
        controller: usize,
        webview: usize,
        nav_token: i64,
        frame_nav_token: i64,
        new_win_token: i64,
        msg_token: i64,
        pub(super) browser_pid: Option<u32>,
        module: Option<Arc<WebView2Module>>,
        counted_active: bool,
    }

    impl ComSessionSlot {
        fn release_all_interfaces(&mut self) {
            self.cancelled.store(true, Ordering::SeqCst);
            self.phase = ComPhase::Closed;

            let webview = std::mem::take(&mut self.webview) as *mut c_void;
            let controller = std::mem::take(&mut self.controller) as *mut c_void;
            let env = std::mem::take(&mut self.env) as *mut c_void;

            unsafe {
                if !webview.is_null() {
                    let vt = vtbl_of::<ICoreWebView2Vtbl>(webview);
                    let _ = (vt.stop)(webview);
                    if self.nav_token != 0 {
                        let _ = (vt.remove_navigation_starting)(webview, self.nav_token);
                        self.nav_token = 0;
                    }
                    if self.frame_nav_token != 0 {
                        let _ =
                            (vt.remove_frame_navigation_starting)(webview, self.frame_nav_token);
                        self.frame_nav_token = 0;
                    }
                    if self.new_win_token != 0 {
                        let _ = (vt.remove_new_window_requested)(webview, self.new_win_token);
                        self.new_win_token = 0;
                    }
                    if self.msg_token != 0 {
                        let _ = (vt.remove_web_message_received)(webview, self.msg_token);
                        self.msg_token = 0;
                    }
                }
                if !controller.is_null() {
                    let vt = vtbl_of::<ICoreWebView2ControllerVtbl>(controller);
                    let _ = (vt.put_is_visible)(controller, 0);
                    let _ = (vt.close)(controller);
                }
                // Release strictly in reverse dependency order: WebView -> Controller -> Environment.
                com_release(webview);
                com_release(controller);
                com_release(env);
            }

            if self.counted_active {
                self.counted_active = false;
                ACTIVE_WEBVIEW_INSTANCES.fetch_sub(1, Ordering::SeqCst);
            }
            // Drop the `WebView2Module` reference ONLY after all COM interfaces are released.
            let _ = self.module.take();
        }
    }

    #[repr(C)]
    struct EnvCompletedHandler {
        vtbl: &'static CompletedHandlerVtbl,
        ref_count: AtomicU32,
        slot: Arc<Mutex<ComSessionSlot>>,
        _module: Arc<WebView2Module>,
    }

    static ENV_COMPLETED_VTBL: CompletedHandlerVtbl = CompletedHandlerVtbl {
        base: IUnknownVtbl {
            query_interface: env_qi,
            add_ref: env_add_ref,
            release: env_release,
        },
        invoke: env_invoke,
    };

    unsafe extern "system" fn env_qi(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        if riid.is_null() {
            return E_NOINTERFACE;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_ENV_COMPLETED_HANDLER {
            *ppv = this;
            env_add_ref(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn env_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const EnvCompletedHandler);
        me.ref_count.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    unsafe extern "system" fn env_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const EnvCompletedHandler);
        let prev = me.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut EnvCompletedHandler));
            0
        } else {
            prev.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn env_invoke(
        this: *mut c_void,
        error_code: i32,
        created_env: *mut c_void,
    ) -> i32 {
        let me = &*(this as *const EnvCompletedHandler);
        let Ok(mut slot) = me.slot.lock() else {
            return S_OK;
        };
        if slot.cancelled.load(Ordering::SeqCst) || slot.phase == ComPhase::Closed {
            return S_OK;
        }
        let wake_hwnd = slot.parent_hwnd;
        if error_code != S_OK || created_env.is_null() {
            let msg = format!(
                "创建 WebView2 环境失败 (HRESULT 0x{:08X})",
                error_code as u32
            );
            crate::logger::warn("webview", &msg);
            slot.phase = ComPhase::Failed(msg);
            drop(slot);
            if wake_hwnd != 0 {
                crate::app_ui::AppUi::post_ui_wake(wake_hwnd as usize);
            }
            return S_OK;
        }
        let Some(module) = slot.module.clone() else {
            return S_OK;
        };
        com_add_ref(created_env);
        slot.env = created_env as usize;
        slot.phase = ComPhase::CreatingController;
        let hwnd = HWND(wake_hwnd as *mut c_void);
        drop(slot);

        let ctrl_handler = Box::into_raw(Box::new(ControllerCompletedHandler {
            vtbl: &CONTROLLER_COMPLETED_VTBL,
            ref_count: AtomicU32::new(1),
            slot: Arc::clone(&me.slot),
            _module: module,
        })) as *mut c_void;

        let hr = (vtbl_of::<ICoreWebView2EnvironmentVtbl>(created_env)
            .create_core_webview2_controller)(created_env, hwnd, ctrl_handler);
        com_release(ctrl_handler);

        if hr != S_OK {
            let msg = format!(
                "创建 WebView2 控制器失败 (HRESULT 0x{:08X})",
                hr as u32
            );
            crate::logger::warn("webview", &msg);
            if let Ok(mut slot) = me.slot.lock() {
                if !slot.cancelled.load(Ordering::SeqCst) {
                    slot.phase = ComPhase::Failed(msg);
                }
            }
            if wake_hwnd != 0 {
                crate::app_ui::AppUi::post_ui_wake(wake_hwnd as usize);
            }
        }
        S_OK
    }

    #[repr(C)]
    struct ControllerCompletedHandler {
        vtbl: &'static CompletedHandlerVtbl,
        ref_count: AtomicU32,
        slot: Arc<Mutex<ComSessionSlot>>,
        _module: Arc<WebView2Module>,
    }

    static CONTROLLER_COMPLETED_VTBL: CompletedHandlerVtbl = CompletedHandlerVtbl {
        base: IUnknownVtbl {
            query_interface: ctrl_qi,
            add_ref: ctrl_add_ref,
            release: ctrl_release,
        },
        invoke: ctrl_invoke,
    };

    unsafe extern "system" fn ctrl_qi(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        if riid.is_null() {
            return E_NOINTERFACE;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_CONTROLLER_COMPLETED_HANDLER {
            *ppv = this;
            ctrl_add_ref(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn ctrl_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const ControllerCompletedHandler);
        me.ref_count.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    unsafe extern "system" fn ctrl_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const ControllerCompletedHandler);
        let prev = me.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut ControllerCompletedHandler));
            0
        } else {
            prev.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn ctrl_invoke(
        this: *mut c_void,
        error_code: i32,
        created_ctrl: *mut c_void,
    ) -> i32 {
        let me = &*(this as *const ControllerCompletedHandler);
        let (wake_hwnd, bounds, visible, entry_url, allowed_prefix, cmd_tx, cancelled) = {
            let Ok(mut slot) = me.slot.lock() else {
                if !created_ctrl.is_null() {
                    let _ = (vtbl_of::<ICoreWebView2ControllerVtbl>(created_ctrl).close)(
                        created_ctrl,
                    );
                }
                return S_OK;
            };
            if slot.cancelled.load(Ordering::SeqCst) || slot.phase == ComPhase::Closed {
                if !created_ctrl.is_null() {
                    let _ = (vtbl_of::<ICoreWebView2ControllerVtbl>(created_ctrl).close)(
                        created_ctrl,
                    );
                }
                return S_OK;
            }
            let wake_hwnd = slot.parent_hwnd;
            if error_code != S_OK || created_ctrl.is_null() {
                let msg = format!(
                    "WebView2 控制器初始化失败 (HRESULT 0x{:08X})",
                    error_code as u32
                );
                crate::logger::warn("webview", &msg);
                slot.phase = ComPhase::Failed(msg);
                drop(slot);
                if wake_hwnd != 0 {
                    crate::app_ui::AppUi::post_ui_wake(wake_hwnd as usize);
                }
                return S_OK;
            }
            com_add_ref(created_ctrl);
            slot.controller = created_ctrl as usize;
            (
                wake_hwnd,
                slot.bounds,
                slot.visible,
                slot.entry_url.clone(),
                slot.allowed_prefix.clone(),
                slot.cmd_tx.clone(),
                Arc::clone(&slot.cancelled),
            )
        };

        let ctrl_vt = vtbl_of::<ICoreWebView2ControllerVtbl>(created_ctrl);
        let _ = (ctrl_vt.put_bounds)(created_ctrl, bounds_to_rect(bounds));
        let _ = (ctrl_vt.put_zoom_factor)(created_ctrl, 1.0);
        let _ = (ctrl_vt.put_is_visible)(created_ctrl, if visible { 1 } else { 0 });

        let mut webview: *mut c_void = ptr::null_mut();
        let hr = (ctrl_vt.get_core_webview2)(created_ctrl, &mut webview);
        if hr != S_OK || webview.is_null() {
            if let Ok(mut slot) = me.slot.lock() {
                if !slot.cancelled.load(Ordering::SeqCst) {
                    slot.phase = ComPhase::Failed(format!(
                        "获取 ICoreWebView2 失败 (HRESULT 0x{:08X})",
                        hr as u32
                    ));
                }
            }
            return S_OK;
        }

        let wv_vt = vtbl_of::<ICoreWebView2Vtbl>(webview);

        // Apply hardened settings.
        let mut settings: *mut c_void = ptr::null_mut();
        if (wv_vt.get_settings)(webview, &mut settings) == S_OK && !settings.is_null() {
            let s_vt = vtbl_of::<ICoreWebView2SettingsVtbl>(settings);
            let _ = (s_vt.put_is_script_enabled)(settings, 1);
            let _ = (s_vt.put_is_web_message_enabled)(settings, 1);
            let _ = (s_vt.put_are_default_script_dialogs_enabled)(settings, 0);
            let _ = (s_vt.put_is_status_bar_enabled)(settings, 0);
            let _ = (s_vt.put_are_dev_tools_enabled)(
                settings,
                if cfg!(debug_assertions) { 1 } else { 0 },
            );
            let _ = (s_vt.put_are_default_context_menus_enabled)(settings, 0);
            let _ = (s_vt.put_are_host_objects_allowed)(settings, 0);
            let _ = (s_vt.put_is_zoom_control_enabled)(settings, 0);
            let _ = (s_vt.put_is_built_in_error_page_enabled)(settings, 0);
            com_release(settings);
        }

        let mut pid: u32 = 0;
        let browser_pid = if (wv_vt.get_browser_process_id)(webview, &mut pid) == S_OK && pid != 0 {
            Some(pid)
        } else {
            None
        };

        // Attach navigation isolation (main frame + subframe), popup blocker, and message bridge.
        let nav_handler = Box::into_raw(Box::new(NavigationStartingHandler {
            vtbl: &NAV_STARTING_VTBL,
            ref_count: AtomicU32::new(1),
            allowed_prefix: allowed_prefix.clone(),
        })) as *mut c_void;
        let mut nav_token: i64 = 0;
        let _ = (wv_vt.add_navigation_starting)(webview, nav_handler, &mut nav_token);
        let mut frame_nav_token: i64 = 0;
        let _ = (wv_vt.add_frame_navigation_starting)(webview, nav_handler, &mut frame_nav_token);
        com_release(nav_handler);

        let new_win_handler = Box::into_raw(Box::new(NewWindowRequestedHandler {
            vtbl: &NEW_WIN_VTBL,
            ref_count: AtomicU32::new(1),
        })) as *mut c_void;
        let mut new_win_token: i64 = 0;
        let _ = (wv_vt.add_new_window_requested)(webview, new_win_handler, &mut new_win_token);
        com_release(new_win_handler);

        let msg_handler = Box::into_raw(Box::new(WebMessageReceivedHandler {
            vtbl: &WEB_MSG_VTBL,
            ref_count: AtomicU32::new(1),
            allowed_prefix,
            cmd_tx,
        })) as *mut c_void;
        let mut msg_token: i64 = 0;
        let _ = (wv_vt.add_web_message_received)(webview, msg_handler, &mut msg_token);
        com_release(msg_handler);

        // Inject idempotent bridge script and navigate strictly to the authenticated loopback URL.
        let script_w = to_wide_nul(AM_LYRICS_BRIDGE_JS);
        let _ = (wv_vt.add_script_to_execute_on_document_created)(
            webview,
            script_w.as_ptr(),
            ptr::null_mut(),
        );
        let url_w = to_wide_nul(&entry_url);
        let nav_hr = (wv_vt.navigate)(webview, url_w.as_ptr());

        if let Ok(mut slot) = me.slot.lock() {
            if cancelled.load(Ordering::SeqCst) || slot.phase == ComPhase::Closed {
                com_release(webview);
                return S_OK;
            }
            slot.webview = webview as usize;
            slot.nav_token = nav_token;
            slot.frame_nav_token = frame_nav_token;
            slot.new_win_token = new_win_token;
            slot.msg_token = msg_token;
            slot.browser_pid = browser_pid;
            if nav_hr == S_OK {
                slot.phase = ComPhase::Ready;
                crate::logger::info(
                    "webview",
                    &format!(
                        "WebView2 lyrics stage ready (browser_pid={browser_pid:?}, bounds={}x{}@{},{}, visible={visible})",
                        bounds.width, bounds.height, bounds.x, bounds.y
                    ),
                );
            } else {
                let msg = format!(
                    "WebView2 导航至本地桥接页失败 (HRESULT 0x{:08X})",
                    nav_hr as u32
                );
                crate::logger::warn("webview", &msg);
                slot.phase = ComPhase::Failed(msg);
            }
        } else {
            com_release(webview);
        }
        if wake_hwnd != 0 {
            crate::app_ui::AppUi::post_ui_wake(wake_hwnd as usize);
        }
        S_OK
    }

    #[repr(C)]
    struct NavigationStartingHandler {
        vtbl: &'static EventHandlerVtbl,
        ref_count: AtomicU32,
        allowed_prefix: String,
    }

    static NAV_STARTING_VTBL: EventHandlerVtbl = EventHandlerVtbl {
        base: IUnknownVtbl {
            query_interface: nav_qi,
            add_ref: nav_add_ref,
            release: nav_release,
        },
        invoke: nav_invoke,
    };

    unsafe extern "system" fn nav_qi(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        if riid.is_null() {
            return E_NOINTERFACE;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_NAVIGATION_STARTING_HANDLER {
            *ppv = this;
            nav_add_ref(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn nav_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const NavigationStartingHandler);
        me.ref_count.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    unsafe extern "system" fn nav_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const NavigationStartingHandler);
        let prev = me.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut NavigationStartingHandler));
            0
        } else {
            prev.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn nav_invoke(
        this: *mut c_void,
        _sender: *mut c_void,
        args: *mut c_void,
    ) -> i32 {
        if args.is_null() {
            return S_OK;
        }
        let me = &*(this as *const NavigationStartingHandler);
        let vt = vtbl_of::<ICoreWebView2NavigationStartingEventArgsVtbl>(args);
        let mut uri_ptr: *mut u16 = ptr::null_mut();
        let allowed = if (vt.get_uri)(args, &mut uri_ptr) == S_OK {
            take_co_task_mem_string(uri_ptr)
                .is_some_and(|uri| uri.starts_with(&me.allowed_prefix))
        } else {
            false
        };
        if !allowed {
            let _ = (vt.put_cancel)(args, 1);
        }
        S_OK
    }

    #[repr(C)]
    struct NewWindowRequestedHandler {
        vtbl: &'static EventHandlerVtbl,
        ref_count: AtomicU32,
    }

    static NEW_WIN_VTBL: EventHandlerVtbl = EventHandlerVtbl {
        base: IUnknownVtbl {
            query_interface: new_win_qi,
            add_ref: new_win_add_ref,
            release: new_win_release,
        },
        invoke: new_win_invoke,
    };

    unsafe extern "system" fn new_win_qi(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        if riid.is_null() {
            return E_NOINTERFACE;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_NEW_WINDOW_REQUESTED_HANDLER {
            *ppv = this;
            new_win_add_ref(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn new_win_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const NewWindowRequestedHandler);
        me.ref_count.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    unsafe extern "system" fn new_win_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const NewWindowRequestedHandler);
        let prev = me.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut NewWindowRequestedHandler));
            0
        } else {
            prev.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn new_win_invoke(
        _this: *mut c_void,
        _sender: *mut c_void,
        args: *mut c_void,
    ) -> i32 {
        if !args.is_null() {
            let vt = vtbl_of::<ICoreWebView2NewWindowRequestedEventArgsVtbl>(args);
            let _ = (vt.put_handled)(args, 1);
        }
        S_OK
    }

    #[repr(C)]
    struct WebMessageReceivedHandler {
        vtbl: &'static EventHandlerVtbl,
        ref_count: AtomicU32,
        allowed_prefix: String,
        cmd_tx: SyncSender<WebViewLyricsCommand>,
    }

    static WEB_MSG_VTBL: EventHandlerVtbl = EventHandlerVtbl {
        base: IUnknownVtbl {
            query_interface: msg_qi,
            add_ref: msg_add_ref,
            release: msg_release,
        },
        invoke: msg_invoke,
    };

    unsafe extern "system" fn msg_qi(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32 {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        if riid.is_null() {
            return E_NOINTERFACE;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_WEB_MESSAGE_RECEIVED_HANDLER {
            *ppv = this;
            msg_add_ref(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn msg_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const WebMessageReceivedHandler);
        me.ref_count.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    unsafe extern "system" fn msg_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const WebMessageReceivedHandler);
        let prev = me.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut WebMessageReceivedHandler));
            0
        } else {
            prev.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn msg_invoke(
        this: *mut c_void,
        _sender: *mut c_void,
        args: *mut c_void,
    ) -> i32 {
        if args.is_null() {
            return S_OK;
        }
        let me = &*(this as *const WebMessageReceivedHandler);
        let vt = vtbl_of::<ICoreWebView2WebMessageReceivedEventArgsVtbl>(args);
        let mut src_ptr: *mut u16 = ptr::null_mut();
        let source_ok = if (vt.get_source)(args, &mut src_ptr) == S_OK {
            take_co_task_mem_string(src_ptr)
                .is_some_and(|src| src.starts_with(&me.allowed_prefix))
        } else {
            false
        };
        if !source_ok {
            return S_OK;
        }
        let mut json_ptr: *mut u16 = ptr::null_mut();
        if (vt.get_web_message_as_json)(args, &mut json_ptr) == S_OK {
            if let Some(raw) = take_co_task_mem_string(json_ptr) {
                if let Some(cmd) = parse_command_json(&raw) {
                    let _ = me.cmd_tx.try_send(cmd);
                }
            }
        }
        S_OK
    }

    // ------------------------------------------------------------------------
    // Live Handle Owned by `LyricsWebViewHost`
    // ------------------------------------------------------------------------

    pub(super) struct LiveWebViewCom {
        slot: Arc<Mutex<ComSessionSlot>>,
        com_init_thread: Option<std::thread::ThreadId>,
    }

    impl LiveWebViewCom {
        #[allow(clippy::too_many_arguments)]
        pub(super) fn create(
            loader_path: &Path,
            parent_hwnd: isize,
            bounds: WebViewBounds,
            user_data_dir: &Path,
            entry_url: String,
            allowed_prefix: String,
            cmd_tx: SyncSender<WebViewLyricsCommand>,
        ) -> Result<Self, String> {
            let co_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.0;
            let com_init_thread = if co_hr == S_OK || co_hr == S_FALSE {
                Some(std::thread::current().id())
            } else {
                None
            };

            let module = match WebView2Module::load(loader_path) {
                Ok(m) => m,
                Err(e) => {
                    if com_init_thread.is_some() {
                        unsafe { CoUninitialize() };
                    }
                    return Err(e);
                }
            };

            ACTIVE_WEBVIEW_INSTANCES.fetch_add(1, Ordering::SeqCst);
            let slot = Arc::new(Mutex::new(ComSessionSlot {
                phase: ComPhase::CreatingEnv,
                parent_hwnd,
                bounds,
                visible: true,
                entry_url,
                allowed_prefix,
                cmd_tx,
                cancelled: Arc::new(AtomicBool::new(false)),
                env: 0,
                controller: 0,
                webview: 0,
                nav_token: 0,
                frame_nav_token: 0,
                new_win_token: 0,
                msg_token: 0,
                browser_pid: None,
                module: Some(Arc::clone(&module)),
                counted_active: true,
            }));

            let env_handler = Box::into_raw(Box::new(EnvCompletedHandler {
                vtbl: &ENV_COMPLETED_VTBL,
                ref_count: AtomicU32::new(1),
                slot: Arc::clone(&slot),
                _module: Arc::clone(&module),
            })) as *mut c_void;

            let udf_w = to_wide_nul(&user_data_dir.to_string_lossy());
            let hr = unsafe { module.create_environment(&udf_w, env_handler) };
            unsafe { com_release(env_handler) };
            drop(module);

            if hr != S_OK {
                if let Ok(mut guard) = slot.lock() {
                    guard.release_all_interfaces();
                }
                if com_init_thread.is_some() {
                    unsafe { CoUninitialize() };
                }
                return Err(format!(
                    "调用 WebView2 环境初始化失败 (HRESULT 0x{:08X})",
                    hr as u32
                ));
            }

            Ok(Self {
                slot,
                com_init_thread,
            })
        }

        pub(super) fn set_bounds(&self, bounds: WebViewBounds) {
            let Ok(mut slot) = self.slot.lock() else {
                return;
            };
            if slot.bounds == bounds {
                return;
            }
            slot.bounds = bounds;
            if slot.controller != 0 && slot.phase != ComPhase::Closed {
                let ctrl = slot.controller as *mut c_void;
                drop(slot);
                unsafe {
                    let _ = (vtbl_of::<ICoreWebView2ControllerVtbl>(ctrl).put_bounds)(
                        ctrl,
                        bounds_to_rect(bounds),
                    );
                }
            }
        }

        pub(super) fn set_visible(&self, visible: bool) {
            let Ok(mut slot) = self.slot.lock() else {
                return;
            };
            if slot.visible == visible {
                return;
            }
            slot.visible = visible;
            if slot.controller != 0 && slot.phase != ComPhase::Closed {
                let ctrl = slot.controller as *mut c_void;
                drop(slot);
                unsafe {
                    let _ = (vtbl_of::<ICoreWebView2ControllerVtbl>(ctrl).put_is_visible)(
                        ctrl,
                        if visible { 1 } else { 0 },
                    );
                }
            }
        }

        pub(super) fn phase_and_pid(&self) -> (ComPhase, Option<u32>) {
            match self.slot.lock() {
                Ok(slot) => (slot.phase.clone(), slot.browser_pid),
                Err(_) => (ComPhase::Closed, None),
            }
        }

        pub(super) fn close(&mut self) -> Option<u32> {
            let pid = if let Ok(mut slot) = self.slot.lock() {
                let pid = slot.browser_pid;
                slot.release_all_interfaces();
                pid
            } else {
                None
            };
            if let Some(tid) = self.com_init_thread.take() {
                if tid == std::thread::current().id() {
                    unsafe { CoUninitialize() };
                }
            }
            pid
        }
    }

    impl Drop for LiveWebViewCom {
        fn drop(&mut self) {
            let _ = self.close();
        }
    }

    /// Waits briefly (up to `timeout_ms`) for the `WebView2` browser process to exit without
    /// terminating unrelated processes or stalling the UI thread indefinitely.
    pub(super) fn wait_for_process_exit(pid: u32, timeout_ms: u32) -> bool {
        if pid == 0 {
            return true;
        }
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
                // Process already exited (or inaccessible).
                return true;
            };
            let wait = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
            wait.0 == 0 // WAIT_OBJECT_0
        }
    }
}

// ============================================================================
// Zero-Idle On-Demand Host (`LyricsWebViewHost`)
// ============================================================================

const WEBVIEW_MOUNT_TIMEOUT: Duration = Duration::from_secs(15);

struct ActiveWebViewSession {
    plugin_id: String,
    parent_hwnd: isize,
    runtime_version: String,
    entry_url: String,
    user_data_dir: PathBuf,
    bridge: WebViewBridgeServer,
    started_at: Instant,
    #[cfg(target_os = "windows")]
    com: win32_com::LiveWebViewCom,
}

/// On-demand host managing a single system `WebView2` lyrics stage with strict zero-idle cost.
///
/// Calling [`Self::new`] performs zero allocations, starts no thread, binds no socket, loads no
/// DLL, and creates no directory.
pub struct LyricsWebViewHost {
    session: Option<ActiveWebViewSession>,
    cmd_rx: Option<Receiver<WebViewLyricsCommand>>,
    last_state: WebViewMountState,
    last_clock: Option<WebViewClockState>,
    last_clock_instant: Option<Instant>,
}

impl Default for LyricsWebViewHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LyricsWebViewHost {
    /// Creates an idle host with zero allocations, zero processes, and zero open sockets.
    pub const fn new() -> Self {
        Self {
            session: None,
            cmd_rx: None,
            last_state: WebViewMountState::Unmounted,
            last_clock: None,
            last_clock_instant: None,
        }
    }

    /// Mounts `spec` inside `parent_hwnd` using the OS-installed Edge `WebView2` runtime.
    ///
    /// Returns [`WebViewMountState::BypassedSafeMode`] when `safe_mode` is `true`, and
    /// [`WebViewMountState::FallbackNative`] whenever `parent_hwnd == 0`, the runtime/loader is
    /// unavailable, or initialization fails — guaranteeing full teardown with
    /// `active_instance_count() == 0` and `active_bridge_server_count() == 0`.
    pub fn mount(
        &mut self,
        parent_hwnd: isize,
        bounds: WebViewBounds,
        spec: WebViewPluginSpec,
        safe_mode: bool,
    ) -> WebViewMountState {
        if safe_mode {
            self.unmount();
            self.last_state = WebViewMountState::BypassedSafeMode;
            return self.last_state.clone();
        }

        let target_id = spec.plugin_id().to_string();
        if let Some(ref active) = self.session {
            if active.plugin_id == target_id && active.parent_hwnd == parent_hwnd {
                self.set_bounds(bounds);
                return self.poll_state();
            }
            self.unmount();
        }

        if parent_hwnd == 0 {
            self.last_state = WebViewMountState::FallbackNative {
                reason: "宿主窗口句柄为空，已自动回退至内置原生歌词页".to_string(),
            };
            return self.last_state.clone();
        }

        let seq = SESSION_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let user_data_dir =
            std::env::temp_dir().join(format!("amlight-wv2-{}-{seq}", std::process::id()));
        if let Err(e) = std::fs::create_dir_all(&user_data_dir) {
            self.last_state = WebViewMountState::FallbackNative {
                reason: format!("创建 WebView2 临时数据目录失败: {e}"),
            };
            return self.last_state.clone();
        }

        let (cmd_tx, cmd_rx) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
        let mut bridge = match WebViewBridgeServer::start_with_command_sender(spec, cmd_tx.clone()) {
            Ok(b) => b,
            Err(reason) => {
                let _ = std::fs::remove_dir_all(&user_data_dir);
                self.last_state = WebViewMountState::FallbackNative { reason };
                return self.last_state.clone();
            }
        };

        let (runtime_version, loader_path) = match detect_system_webview2() {
            WebViewAvailability::Available {
                runtime_version,
                loader_path: Some(path),
            } => (runtime_version, path),
            WebViewAvailability::Available {
                loader_path: None, ..
            } => {
                bridge.stop();
                let _ = std::fs::remove_dir_all(&user_data_dir);
                self.last_state = WebViewMountState::FallbackNative {
                    reason: LOADER_MISSING_MSG.to_string(),
                };
                return self.last_state.clone();
            }
            WebViewAvailability::RuntimeMissing { message, .. }
            | WebViewAvailability::LoaderMissing { message, .. } => {
                crate::logger::warn(
                    "webview",
                    &format!("WebView2 unavailable for '{target_id}': {message}"),
                );
                bridge.stop();
                let _ = std::fs::remove_dir_all(&user_data_dir);
                self.last_state = WebViewMountState::FallbackNative { reason: message };
                return self.last_state.clone();
            }
        };

        #[cfg(target_os = "windows")]
        {
            let entry_url = bridge.entry_url();
            let allowed_prefix = bridge.allowed_origin_prefix();
            crate::logger::info(
                "webview",
                &format!(
                    "mounting WebView2 lyrics plugin '{target_id}' (runtime={runtime_version}, loader={})",
                    loader_path.display()
                ),
            );
            let com = match win32_com::LiveWebViewCom::create(
                &loader_path,
                parent_hwnd,
                bounds,
                &user_data_dir,
                entry_url.clone(),
                allowed_prefix,
                cmd_tx,
            ) {
                Ok(c) => c,
                Err(reason) => {
                    crate::logger::warn(
                        "webview",
                        &format!("mount failed for '{target_id}': {reason}"),
                    );
                    bridge.stop();
                    let _ = std::fs::remove_dir_all(&user_data_dir);
                    self.last_state = WebViewMountState::FallbackNative { reason };
                    return self.last_state.clone();
                }
            };

            self.cmd_rx = Some(cmd_rx);
            self.session = Some(ActiveWebViewSession {
                plugin_id: target_id,
                parent_hwnd,
                runtime_version,
                entry_url,
                user_data_dir,
                bridge,
                started_at: Instant::now(),
                com,
            });
            self.poll_state()
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (runtime_version, loader_path, cmd_rx);
            bridge.stop();
            let _ = std::fs::remove_dir_all(&user_data_dir);
            self.last_state = WebViewMountState::FallbackNative {
                reason: RUNTIME_MISSING_MSG.to_string(),
            };
            self.last_state.clone()
        }
    }

    /// Immediately destroys the active `WebView2` controller, releases COM interfaces in reverse
    /// dependency order, stops the local bridge server, waits briefly for the browser process to
    /// exit, and removes the ephemeral temporary user-data directory.
    pub fn unmount(&mut self) {
        self.cmd_rx = None;
        self.last_clock = None;
        self.last_clock_instant = None;
        let Some(mut active) = self.session.take() else {
            self.last_state = WebViewMountState::Unmounted;
            return;
        };
        crate::logger::info(
            "webview",
            &format!("unmounting WebView2 lyrics plugin '{}'", active.plugin_id),
        );

        #[cfg(target_os = "windows")]
        let browser_pid = active.com.close();
        #[cfg(not(target_os = "windows"))]
        let browser_pid: Option<u32> = None;

        active.bridge.stop();

        #[cfg(target_os = "windows")]
        if let Some(pid) = browser_pid {
            let _ = win32_com::wait_for_process_exit(pid, BROWSER_EXIT_WAIT_MS);
        }

        cleanup_ephemeral_dir(active.user_data_dir);
        self.last_state = WebViewMountState::Unmounted;
    }

    /// Polls asynchronous `WebView2` initialization status, tearing down cleanly and returning
    /// [`WebViewMountState::FallbackNative`] if creation failed in a COM callback.
    pub fn poll_state(&mut self) -> WebViewMountState {
        #[cfg(target_os = "windows")]
        {
            let outcome = self.session.as_ref().map(|s| {
                (
                    s.com.phase_and_pid(),
                    s.plugin_id.clone(),
                    s.runtime_version.clone(),
                    s.entry_url.clone(),
                    s.started_at.elapsed(),
                )
            });
            match outcome {
                None => self.last_state.clone(),
                Some(((win32_com::ComPhase::Ready, browser_pid), plugin_id, runtime_version, url, _)) => {
                    self.last_state = WebViewMountState::Mounted {
                        plugin_id,
                        runtime_version,
                        browser_pid,
                        url,
                    };
                    self.last_state.clone()
                }
                Some((
                    (phase @ (win32_com::ComPhase::CreatingEnv | win32_com::ComPhase::CreatingController), _),
                    plugin_id,
                    runtime_version,
                    url,
                    elapsed,
                )) => {
                    if elapsed >= WEBVIEW_MOUNT_TIMEOUT {
                        let reason = format!(
                            "WebView2 歌词舞台启动超时（阶段：{phase:?}，已等待 {} 秒），已回退至内置原生歌词页",
                            elapsed.as_secs()
                        );
                        crate::logger::warn("webview", &reason);
                        self.unmount();
                        self.last_state = WebViewMountState::FallbackNative { reason };
                        return self.last_state.clone();
                    }
                    self.last_state = WebViewMountState::Mounting {
                        plugin_id,
                        runtime_version,
                        url,
                    };
                    self.last_state.clone()
                }
                Some(((win32_com::ComPhase::Failed(reason), _), _, _, _, _)) => {
                    self.unmount();
                    self.last_state = WebViewMountState::FallbackNative { reason };
                    self.last_state.clone()
                }
                Some(((win32_com::ComPhase::Closed, _), _, _, _, _)) => {
                    self.unmount();
                    self.last_state.clone()
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.last_state.clone()
        }
    }

    #[inline]
    pub fn state(&self) -> WebViewMountState {
        self.last_state.clone()
    }

    #[inline]
    pub fn is_mounted(&self) -> bool {
        self.session.is_some()
    }

    #[inline]
    pub fn is_mounting(&self) -> bool {
        matches!(self.last_state, WebViewMountState::Mounting { .. })
    }

    #[inline]
    pub fn active_plugin_id(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.plugin_id.as_str())
    }

    #[inline]
    pub fn bridge_addr(&self) -> Option<SocketAddr> {
        self.session.as_ref().map(|s| s.bridge.addr())
    }

    #[inline]
    pub fn user_data_dir(&self) -> Option<&Path> {
        self.session.as_ref().map(|s| s.user_data_dir.as_path())
    }

    pub fn browser_pid(&self) -> Option<u32> {
        #[cfg(target_os = "windows")]
        {
            self.session.as_ref().and_then(|s| s.com.phase_and_pid().1)
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    /// Resizes the live `WebView2` controller bounds (or queues the bounds while mounting).
    pub fn set_bounds(&mut self, bounds: WebViewBounds) {
        #[cfg(target_os = "windows")]
        if let Some(ref active) = self.session {
            active.com.set_bounds(bounds);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = bounds;
    }

    /// Shows or hides the live `WebView2` controller.
    pub fn set_visible(&mut self, visible: bool) {
        #[cfg(target_os = "windows")]
        if let Some(ref active) = self.session {
            active.com.set_visible(visible);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = visible;
    }

    /// Drains all queued commands received over WebSocket or `window.chrome.webview.postMessage`.
    pub fn drain_commands(&mut self) -> Vec<WebViewLyricsCommand> {
        let Some(ref rx) = self.cmd_rx else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            out.push(cmd);
        }
        out
    }

    /// Pushes a playback clock update, freezing the acoustic position smoothly across play -> pause.
    pub fn push_clock(&mut self, mut clock: WebViewClockState) {
        let now_inst = Instant::now();
        let was_playing = self
            .last_clock
            .as_ref()
            .is_some_and(|c| c.playing && !c.paused);
        if was_playing && (!clock.playing || clock.paused) {
            if let (Some(prev), Some(prev_inst)) = (&self.last_clock, self.last_clock_instant) {
                let dt_ms = now_inst.saturating_duration_since(prev_inst).as_secs_f64() * 1000.0;
                let frozen = prev.evaluate_ms(prev.anchor_unix_ms + dt_ms);
                // If caller handed back the raw uncompensated anchor, snap without jumping back.
                if (clock.anchor_pos_ms - prev.anchor_pos_ms).abs() < 250.0 {
                    clock.anchor_pos_ms = frozen;
                }
            }
            clock.acoustic_latency_ms = 0.0;
        }
        let clean = clock.sanitized();
        if let Some(ref active) = self.session {
            active.bridge.push_clock(clean.clone());
            self.last_clock = Some(clean);
            self.last_clock_instant = Some(now_inst);
        }
    }

    pub fn push_track(&mut self, track: WebViewTrackState) {
        if let Some(ref active) = self.session {
            active.bridge.push_track(track);
        }
    }

    pub fn push_theme(&mut self, theme: WebViewThemeState) {
        if let Some(ref active) = self.session {
            active.bridge.push_theme(theme);
        }
    }

    pub fn push_current_theme(&mut self) {
        if let Some(ref active) = self.session {
            active.bridge.push_theme(WebViewThemeState::from_current_theme());
        }
    }

    pub fn push_lyrics(&mut self, parsed: &ParsedLyrics) {
        if let Some(ref active) = self.session {
            active.bridge.push_parsed_lyrics(parsed);
        }
    }

    pub fn push_lyrics_payload(&mut self, payload: &WebViewLyricsPayload) {
        if let Some(ref active) = self.session {
            active.bridge.push_lyrics(payload);
        }
    }

    pub fn set_cover(&mut self, bytes: Vec<u8>, mime: &str) {
        if let Some(ref active) = self.session {
            active.bridge.set_cover(bytes, mime);
        }
    }

    pub fn clear_cover(&mut self) {
        if let Some(ref active) = self.session {
            active.bridge.clear_cover();
        }
    }

    /// Pushes a 256-byte `AMLK` binary audio frame when mounted and at least one client is active.
    pub fn push_audio_frame(&self, input: &WebViewAudioFrameInput) -> bool {
        self.session
            .as_ref()
            .is_some_and(|active| active.bridge.push_audio_frame(input))
    }

    /// Convenience adapter pushing an [`AudioVizFrame`] directly without allocating while idle.
    #[allow(clippy::too_many_arguments)]
    pub fn push_viz_frame(
        &self,
        viz: &AudioVizFrame,
        playing: bool,
        position_ms: f64,
        duration_ms: f64,
        bpm: f32,
        beat: f32,
        kiai: f32,
    ) -> bool {
        let Some(ref active) = self.session else {
            return false;
        };
        if active.bridge.ws_client_count() == 0 {
            return false;
        }
        let input = WebViewAudioFrameInput::from_viz_frame(
            viz,
            playing,
            position_ms,
            duration_ms,
            bpm,
            beat,
            kiai,
        );
        active.bridge.push_audio_frame(&input)
    }
}

impl Drop for LyricsWebViewHost {
    fn drop(&mut self) {
        self.unmount();
    }
}

fn cleanup_ephemeral_dir(dir: PathBuf) {
    if !dir.exists() {
        return;
    }
    if std::fs::remove_dir_all(&dir).is_ok() {
        return;
    }
    // Edge may hold a transient lock while flushing profile files after `Close()`.
    let _ = std::thread::Builder::new()
        .name("amlight-wv2-cleanup".to_string())
        .spawn(move || {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(120));
                if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
            }
        });
}

// ============================================================================
// Client Bridge Script (`am-lyrics-bridge.js`)
// ============================================================================

/// Self-contained browser bridge injected into `lyrics_webview` plugins, exposing
/// `window.AMLyrics`.
pub const AM_LYRICS_BRIDGE_JS: &str = r####"(function () {
  "use strict";

  function readToken() {
    try {
      var p = new URLSearchParams(window.location.search || "");
      var t = p.get("token");
      if (t) return t;
    } catch (_) {}
    try {
      var cs = document.currentScript;
      if (cs && cs.src) {
        var u = new URL(cs.src, window.location.href);
        var st = u.searchParams.get("token");
        if (st) return st;
      }
    } catch (_) {}
    return "";
  }

  var existing = window.AMLyrics;
  if (existing && existing.__initialized) {
    var lateToken = readToken();
    if (lateToken && !existing.__token) {
      existing.__attachToken(lateToken);
    }
    return;
  }

  var listeners = {
    clock: new Set(),
    lyrics: new Set(),
    track: new Set(),
    theme: new Set(),
    audio: new Set()
  };

  var state = {
    clock: {
      anchorPosMs: 0,
      anchorUnixMs: Date.now(),
      playing: false,
      paused: true,
      acousticLatencyMs: 0,
      durationMs: 0,
      playbackRate: 1
    },
    lyrics: null,
    track: null,
    theme: null,
    audio: null
  };

  var audioSpectrum = new Float32Array(32);
  var audioWaveform = new Float32Array(14);
  var audioFrameObj = {
    version: 1,
    flags: 0,
    seq: 0,
    positionMs: 0,
    durationMs: 0,
    bpm: 0,
    beat: 0,
    kiai: 0,
    rms: 0,
    peakL: 0,
    peakR: 0,
    spectrum: audioSpectrum,
    waveform: audioWaveform
  };

  var token = readToken();
  var ws = null;
  var reconnectTimer = null;
  var reconnectDelay = 250;
  var closedByPage = false;

  function emit(kind, payload) {
    listeners[kind].forEach(function (fn) {
      try {
        fn(payload);
      } catch (err) {
        if (typeof console !== "undefined" && console.error) {
          console.error("[AMLyrics]", kind, err);
        }
      }
    });
  }

  function parseBinaryAudio(buffer) {
    if (!(buffer instanceof ArrayBuffer) || buffer.byteLength < 256) return null;
    var dv = new DataView(buffer);
    if (
      dv.getUint8(0) !== 0x41 ||
      dv.getUint8(1) !== 0x4d ||
      dv.getUint8(2) !== 0x4c ||
      dv.getUint8(3) !== 0x4b
    ) {
      return null;
    }
    audioFrameObj.version = dv.getUint16(4, true);
    audioFrameObj.flags = dv.getUint16(6, true);
    var lo = dv.getUint32(8, true);
    var hi = dv.getUint32(12, true);
    audioFrameObj.seq = hi * 4294967296 + lo;
    audioFrameObj.positionMs = dv.getFloat64(16, true);
    audioFrameObj.durationMs = dv.getFloat64(24, true);
    audioFrameObj.bpm = dv.getFloat32(32, true);
    audioFrameObj.beat = dv.getFloat32(36, true);
    audioFrameObj.kiai = dv.getFloat32(40, true);
    audioFrameObj.rms = dv.getFloat32(44, true);
    audioFrameObj.peakL = dv.getFloat32(48, true);
    audioFrameObj.peakR = dv.getFloat32(52, true);
    for (var i = 0; i < 32; i++) {
      audioSpectrum[i] = dv.getFloat32(72 + i * 4, true);
    }
    for (var j = 0; j < 14; j++) {
      audioWaveform[j] = dv.getFloat32(200 + j * 4, true);
    }
    return audioFrameObj;
  }

  function scheduleReconnect() {
    if (closedByPage || !token || reconnectTimer !== null) return;
    reconnectTimer = window.setTimeout(function () {
      reconnectTimer = null;
      connect();
    }, reconnectDelay);
    reconnectDelay = Math.min(reconnectDelay * 2, 2000);
  }

  function connect() {
    if (closedByPage || !token || !window.location.host) return;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      return;
    }
    var proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    var url = proto + "//" + window.location.host + "/ws?token=" + encodeURIComponent(token);
    try {
      ws = new WebSocket(url);
    } catch (_) {
      scheduleReconnect();
      return;
    }
    ws.binaryType = "arraybuffer";
    ws.onopen = function () {
      reconnectDelay = 250;
    };
    ws.onmessage = function (ev) {
      if (ev.data instanceof ArrayBuffer) {
        var frame = parseBinaryAudio(ev.data);
        if (frame) {
          state.audio = frame;
          emit("audio", frame);
        }
        return;
      }
      if (typeof ev.data !== "string") return;
      var msg;
      try {
        msg = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      if (!msg || typeof msg.type !== "string") return;
      if (msg.type === "clock") {
        state.clock = msg;
        emit("clock", msg);
      } else if (msg.type === "lyrics") {
        state.lyrics = msg;
        emit("lyrics", msg);
      } else if (msg.type === "track") {
        state.track = msg;
        emit("track", msg);
      } else if (msg.type === "theme") {
        state.theme = msg;
        emit("theme", msg);
      }
    };
    ws.onclose = function () {
      ws = null;
      scheduleReconnect();
    };
    ws.onerror = function () {
      if (ws) {
        try { ws.close(); } catch (_) {}
      }
    };
  }

  function sendCommand(payload) {
    if (ws && ws.readyState === WebSocket.OPEN) {
      try {
        ws.send(JSON.stringify(payload));
        return true;
      } catch (_) {}
    }
    if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === "function") {
      try {
        window.chrome.webview.postMessage(payload);
        return true;
      } catch (_) {}
    }
    return false;
  }

  function subscribe(kind, fn) {
    if (typeof fn !== "function") return function () {};
    listeners[kind].add(fn);
    if (state[kind] !== null) {
      try { fn(state[kind]); } catch (_) {}
    }
    return function () {
      listeners[kind].delete(fn);
    };
  }

  function nowMs() {
    var c = state.clock;
    if (!c) return 0;
    var anchor = Number.isFinite(c.anchorPosMs) && c.anchorPosMs > 0 ? c.anchorPosMs : 0;
    var dur = Number.isFinite(c.durationMs) && c.durationMs > 0 ? c.durationMs : 0;
    var pos;
    if (!c.playing || c.paused) {
      pos = anchor;
    } else {
      var elapsed = Number.isFinite(c.anchorUnixMs) ? Math.max(0, Date.now() - c.anchorUnixMs) : 0;
      var rate = Number.isFinite(c.playbackRate) && c.playbackRate > 0 ? c.playbackRate : 1;
      var latency = Number.isFinite(c.acousticLatencyMs) ? c.acousticLatencyMs : 0;
      pos = Math.max(0, anchor + elapsed * rate - latency);
    }
    return dur > 0 ? Math.min(pos, dur) : pos;
  }

  window.addEventListener("pagehide", function () {
    closedByPage = true;
    if (reconnectTimer !== null) {
      window.clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    if (ws) {
      try { ws.close(); } catch (_) {}
      ws = null;
    }
  });

  var api = {
    __initialized: true,
    __token: token,
    __attachToken: function (nextToken) {
      token = nextToken || "";
      api.__token = token;
      connect();
    },
    assetUrl: function (relPath) {
      var clean = String(relPath || "").replace(/^\/+/, "");
      var sep = clean.indexOf("?") === -1 ? "?" : "&";
      return "/" + clean + sep + "token=" + encodeURIComponent(token);
    },
    onClock: function (fn) { return subscribe("clock", fn); },
    onLyrics: function (fn) { return subscribe("lyrics", fn); },
    onTrack: function (fn) { return subscribe("track", fn); },
    onTheme: function (fn) { return subscribe("theme", fn); },
    onAudioFrame: function (fn) { return subscribe("audio", fn); },
    nowMs: nowMs,
    play: function () { return sendCommand({ cmd: "play" }); },
    pause: function () { return sendCommand({ cmd: "pause" }); },
    togglePlay: function () { return sendCommand({ cmd: "toggle_play" }); },
    next: function () { return sendCommand({ cmd: "next" }); },
    prev: function () { return sendCommand({ cmd: "prev" }); },
    seek: function (ms) {
      var n = Number(ms);
      if (!Number.isFinite(n) || n < 0) return false;
      return sendCommand({ cmd: "seek", ms: n });
    }
  };

  window.AMLyrics = api;
  connect();
})();
"####;

// ============================================================================
// Reference Showcase Plugin (`showcase.aurora-webview`)
// ============================================================================

/// Manifest JSON matching [`crate::plugins::PluginManifest`] for the built-in reference
/// `Aurora Web Lyrics` plugin.
pub const SHOWCASE_WEBVIEW_MANIFEST_JSON: &str = r####"{
  "schema_version": 1,
  "id": "showcase.aurora-webview",
  "name": "Aurora Web Lyrics",
  "version": "1.0.0",
  "author": "AM-Light",
  "description": "极光频谱网页歌词示例，支持逐字进度、翻译、罗马音、合唱与点击跳转。",
  "kind": "lyrics_web_view",
  "capabilities": ["lyrics_web_view"],
  "entry": "index.html"
}"####;

/// Self-contained HTML5 + CSS + Canvas reference web lyrics plugin subscribing to
/// `window.AMLyrics`.
pub const REFERENCE_AURORA_WEBVIEW_HTML: &str = r####"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Aurora Web Lyrics</title>
  <style>
    :root {
      --accent: #fa2d48;
      --canvas: #101013;
      --surface: rgba(26, 26, 31, 0.72);
      --text: #f5f5f7;
      --text-muted: rgba(245, 245, 247, 0.42);
      --text-sub: rgba(245, 245, 247, 0.64);
      --hairline: rgba(255, 255, 255, 0.12);
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body {
      width: 100%;
      height: 100%;
      overflow: hidden;
      background: var(--canvas);
      color: var(--text);
      font-family: "Inter", "Segoe UI Variable Text", "Microsoft YaHei UI", system-ui, sans-serif;
      -webkit-font-smoothing: antialiased;
      user-select: none;
    }
    #aurora {
      position: fixed;
      inset: 0;
      width: 100%;
      height: 100%;
      z-index: 0;
      pointer-events: none;
    }
    .stage {
      position: relative;
      z-index: 1;
      display: grid;
      grid-template-columns: minmax(260px, 38%) 1fr;
      gap: 40px;
      width: 100%;
      height: 100%;
      padding: 40px 56px;
      align-items: center;
    }
    .deck {
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: 20px;
      text-align: center;
    }
    .cover-wrap {
      position: relative;
      width: min(300px, 30vw);
      aspect-ratio: 1 / 1;
      border-radius: 18px;
      overflow: hidden;
      background: var(--surface);
      border: 1px solid var(--hairline);
      box-shadow: 0 24px 60px rgba(0, 0, 0, 0.45);
    }
    .cover-wrap img {
      width: 100%;
      height: 100%;
      object-fit: cover;
      display: block;
      opacity: 0;
      transition: opacity 280ms ease;
    }
    .cover-wrap img.loaded { opacity: 1; }
    .meta {
      max-width: 340px;
      display: flex;
      flex-direction: column;
      gap: 6px;
    }
    .title {
      font-size: 20px;
      font-weight: 600;
      letter-spacing: -0.01em;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .artist {
      font-size: 14px;
      color: var(--text-sub);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .controls {
      display: flex;
      align-items: center;
      gap: 14px;
      margin-top: 4px;
    }
    .btn {
      width: 40px;
      height: 40px;
      border-radius: 999px;
      border: 1px solid var(--hairline);
      background: var(--surface);
      color: var(--text);
      font-size: 15px;
      cursor: pointer;
      display: grid;
      place-items: center;
      transition: transform 140ms ease, background 140ms ease, border-color 140ms ease;
      backdrop-filter: blur(16px);
    }
    .btn:hover { transform: scale(1.06); border-color: var(--accent); }
    .btn:active { transform: scale(0.96); }
    .btn.primary {
      width: 48px;
      height: 48px;
      background: var(--accent);
      border-color: transparent;
      color: #ffffff;
      font-size: 16px;
    }
    .lyrics-pane {
      height: 100%;
      overflow-y: auto;
      padding: 36vh 12px 44vh 0;
      scrollbar-width: none;
      mask-image: linear-gradient(to bottom, transparent 0%, #000 16%, #000 84%, transparent 100%);
      -webkit-mask-image: linear-gradient(to bottom, transparent 0%, #000 16%, #000 84%, transparent 100%);
    }
    .lyrics-pane::-webkit-scrollbar { display: none; }
    .line {
      margin: 0 0 26px 0;
      cursor: pointer;
      text-align: left;
      opacity: 0.42;
      transform: scale(0.97);
      transform-origin: left center;
      transition: opacity 220ms ease, transform 240ms cubic-bezier(0.22, 1, 0.36, 1);
    }
    .line.secondary {
      text-align: right;
      transform-origin: right center;
    }
    .line.rtl { direction: rtl; }
    .line:hover { opacity: 0.72; }
    .line.active {
      opacity: 1;
      transform: scale(1);
    }
    .line-romaji {
      font-size: 13px;
      color: var(--text-sub);
      margin-bottom: 4px;
      letter-spacing: 0.01em;
    }
    .line-main {
      font-size: clamp(22px, 2.6vw, 34px);
      font-weight: 700;
      line-height: 1.28;
      letter-spacing: -0.015em;
    }
    .word {
      display: inline;
      background-image: linear-gradient(
        90deg,
        var(--text) 0%,
        var(--text) var(--p, 0%),
        var(--text-muted) calc(var(--p, 0%) + 0.1%),
        var(--text-muted) 100%
      );
      -webkit-background-clip: text;
      background-clip: text;
      color: transparent;
    }
    .word.emph {
      text-shadow: 0 0 18px color-mix(in srgb, var(--accent) 42%, transparent);
    }
    .line-bg {
      margin-top: 4px;
      font-size: 14px;
      color: var(--text-muted);
      font-weight: 500;
    }
    .line-trans {
      margin-top: 6px;
      font-size: 16px;
      font-weight: 500;
      color: var(--text-sub);
      line-height: 1.4;
    }
    .empty {
      color: var(--text-muted);
      font-size: 16px;
      margin-top: 12px;
    }
    @media (max-width: 780px) {
      .stage {
        grid-template-columns: 1fr;
        grid-template-rows: auto 1fr;
        padding: 24px;
        gap: 16px;
      }
      .cover-wrap { width: 120px; }
      .lyrics-pane { padding: 14vh 0 28vh 0; }
    }
    @media (prefers-reduced-motion: reduce) {
      .line, .btn, .cover-wrap img { transition: none; }
    }
  </style>
</head>
<body>
  <canvas id="aurora"></canvas>
  <main class="stage">
    <section class="deck">
      <div class="cover-wrap" id="coverWrap">
        <img id="coverImg" alt="" />
      </div>
      <div class="meta">
        <div class="title" id="trackTitle">等待播放</div>
        <div class="artist" id="trackArtist">AM-Light</div>
      </div>
      <div class="controls">
        <button class="btn" id="btnPrev" type="button" aria-label="上一首">&#9198;</button>
        <button class="btn primary" id="btnToggle" type="button" aria-label="播放或暂停">&#9654;</button>
        <button class="btn" id="btnNext" type="button" aria-label="下一首">&#9197;</button>
      </div>
    </section>
    <section class="lyrics-pane" id="lyricsPane">
      <div class="empty">暂无歌词</div>
    </section>
  </main>
  <script>
    (function () {
      "use strict";
      var canvas = document.getElementById("aurora");
      var ctx = canvas.getContext("2d");
      var coverWrap = document.getElementById("coverWrap");
      var coverImg = document.getElementById("coverImg");
      var trackTitle = document.getElementById("trackTitle");
      var trackArtist = document.getElementById("trackArtist");
      var btnPrev = document.getElementById("btnPrev");
      var btnToggle = document.getElementById("btnToggle");
      var btnNext = document.getElementById("btnNext");
      var lyricsPane = document.getElementById("lyricsPane");

      var theme = { isLight: false, accent: "#FA2D48", canvas: "#101013", surface: "#1A1A1F", text: "#F5F5F7" };
      var lineNodes = [];
      var activeIndex = -1;
      var smoothBands = new Float32Array(32);
      var smoothRms = 0;
      var smoothBeat = 0;
      var lastCoverUrl = "";
      var reducedMotion = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

      function hexToRgb(hex) {
        var m = /^#?([0-9a-f]{6})$/i.exec(String(hex || "").trim());
        if (!m) return [250, 45, 72];
        var n = parseInt(m[1], 16);
        return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
      }

      function applyTheme(t) {
        theme = t;
        var root = document.documentElement.style;
        root.setProperty("--accent", t.accent || "#FA2D48");
        root.setProperty("--canvas", t.canvas || (t.isLight ? "#F7F9FC" : "#101013"));
        root.setProperty("--text", t.text || (t.isLight ? "#1D1D1F" : "#F5F5F7"));
        root.setProperty("--text-muted", t.isLight ? "rgba(29,29,31,0.36)" : "rgba(245,245,247,0.40)");
        root.setProperty("--text-sub", t.isLight ? "rgba(29,29,31,0.62)" : "rgba(245,245,247,0.66)");
        root.setProperty("--surface", t.isLight ? "rgba(255,255,255,0.72)" : "rgba(26,26,31,0.72)");
        root.setProperty("--hairline", t.isLight ? "rgba(0,0,0,0.10)" : "rgba(255,255,255,0.12)");
      }

      function renderLyrics(doc) {
        lyricsPane.textContent = "";
        lineNodes = [];
        activeIndex = -1;
        var lines = doc && Array.isArray(doc.lines) ? doc.lines : [];
        if (lines.length === 0) {
          var empty = document.createElement("div");
          empty.className = "empty";
          empty.textContent = "暂无歌词";
          lyricsPane.appendChild(empty);
          return;
        }
        lines.forEach(function (line) {
          var el = document.createElement("div");
          el.className = "line" + (line.vocalPart === "secondary" ? " secondary" : "") + (line.isRtl ? " rtl" : "");
          el.addEventListener("click", function () {
            if (window.AMLyrics && Number.isFinite(line.startMs)) {
              window.AMLyrics.seek(line.startMs);
            }
          });
          if (line.romaji) {
            var rom = document.createElement("div");
            rom.className = "line-romaji";
            rom.textContent = line.romaji;
            el.appendChild(rom);
          }
          var main = document.createElement("div");
          main.className = "line-main";
          var wordEls = [];
          if (Array.isArray(line.words) && line.words.length > 0) {
            line.words.forEach(function (w) {
              var span = document.createElement("span");
              span.className = "word" + (w.emphasized ? " emph" : "");
              span.textContent = w.text || "";
              main.appendChild(span);
              wordEls.push({ el: span, startMs: w.startMs, endMs: w.endMs });
            });
          } else {
            main.textContent = line.text || "";
          }
          el.appendChild(main);
          if (line.bgText) {
            var bg = document.createElement("div");
            bg.className = "line-bg";
            bg.textContent = line.bgText;
            el.appendChild(bg);
          }
          if (line.translation) {
            var tr = document.createElement("div");
            tr.className = "line-trans";
            tr.textContent = line.translation;
            el.appendChild(tr);
          }
          lyricsPane.appendChild(el);
          lineNodes.push({
            el: el,
            startMs: Number(line.startMs) || 0,
            endMs: Number(line.endMs) || 0,
            words: wordEls
          });
        });
      }

      function resize() {
        var dpr = Math.min(window.devicePixelRatio || 1, 2);
        var w = Math.max(1, window.innerWidth);
        var h = Math.max(1, window.innerHeight);
        if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
          canvas.width = Math.round(w * dpr);
          canvas.height = Math.round(h * dpr);
          ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        }
      }
      window.addEventListener("resize", resize);
      resize();

      function updateLyricsHighlight(posMs) {
        var nextIdx = -1;
        for (var i = 0; i < lineNodes.length; i++) {
          var ln = lineNodes[i];
          if (posMs >= ln.startMs) {
            nextIdx = i;
          } else {
            break;
          }
        }
        if (nextIdx !== activeIndex) {
          if (activeIndex >= 0 && lineNodes[activeIndex]) {
            lineNodes[activeIndex].el.classList.remove("active");
          }
          activeIndex = nextIdx;
          if (activeIndex >= 0 && lineNodes[activeIndex]) {
            lineNodes[activeIndex].el.classList.add("active");
            lineNodes[activeIndex].el.scrollIntoView({
              block: "center",
              behavior: reducedMotion ? "auto" : "smooth"
            });
          }
        }
        for (var k = 0; k < lineNodes.length; k++) {
          var item = lineNodes[k];
          if (item.words.length === 0) continue;
          for (var w = 0; w < item.words.length; w++) {
            var wd = item.words[w];
            var pct;
            if (posMs <= wd.startMs) {
              pct = 0;
            } else if (posMs >= wd.endMs || wd.endMs <= wd.startMs) {
              pct = 100;
            } else {
              pct = ((posMs - wd.startMs) / (wd.endMs - wd.startMs)) * 100;
            }
            wd.el.style.setProperty("--p", pct.toFixed(1) + "%");
          }
        }
      }

      function drawAurora(ts) {
        var w = window.innerWidth;
        var h = window.innerHeight;
        ctx.clearRect(0, 0, w, h);
        var accent = hexToRgb(theme.accent);
        var t = reducedMotion ? 0 : ts * 0.00028;
        var alphaBase = theme.isLight ? 0.16 : 0.24;
        var pulse = smoothRms * 0.22 + smoothBeat * 0.12;

        var g1 = ctx.createRadialGradient(
          w * (0.28 + Math.cos(t) * 0.09),
          h * (0.34 + Math.sin(t * 1.2) * 0.08),
          20,
          w * 0.30,
          h * 0.36,
          Math.max(w, h) * (0.55 + pulse * 0.25)
        );
        g1.addColorStop(0, "rgba(" + accent[0] + "," + accent[1] + "," + accent[2] + "," + (alphaBase + pulse * 0.2) + ")");
        g1.addColorStop(1, "rgba(0,0,0,0)");
        ctx.fillStyle = g1;
        ctx.fillRect(0, 0, w, h);

        var g2 = ctx.createRadialGradient(
          w * (0.76 + Math.sin(t * 0.9) * 0.08),
          h * (0.68 + Math.cos(t * 1.1) * 0.07),
          20,
          w * 0.75,
          h * 0.68,
          Math.max(w, h) * 0.52
        );
        g2.addColorStop(0, theme.isLight ? "rgba(64,128,255,0.14)" : "rgba(74,116,255,0.18)");
        g2.addColorStop(1, "rgba(0,0,0,0)");
        ctx.fillStyle = g2;
        ctx.fillRect(0, 0, w, h);

        // Smooth radial spectrum halo anchored behind the album artwork.
        var rect = coverWrap.getBoundingClientRect();
        if (rect.width > 0 && !reducedMotion) {
          var cx = rect.left + rect.width * 0.5;
          var cy = rect.top + rect.height * 0.5;
          var baseR = rect.width * 0.58;
          ctx.save();
          ctx.beginPath();
          for (var i = 0; i <= 32; i++) {
            var band = smoothBands[i % 32];
            var ang = (i / 32) * Math.PI * 2 + t * 2.0;
            var r = baseR + band * 34 + smoothBeat * 8;
            var px = cx + Math.cos(ang) * r;
            var py = cy + Math.sin(ang) * r;
            if (i === 0) ctx.moveTo(px, py);
            else ctx.lineTo(px, py);
          }
          ctx.closePath();
          ctx.strokeStyle = "rgba(" + accent[0] + "," + accent[1] + "," + accent[2] + "," + (0.28 + smoothRms * 0.35) + ")";
          ctx.lineWidth = 2;
          ctx.stroke();
          ctx.restore();
        }
      }

      function tick(ts) {
        resize();
        for (var i = 0; i < 32; i++) {
          smoothBands[i] *= 0.90;
        }
        smoothRms *= 0.90;
        smoothBeat *= 0.88;
        drawAurora(ts);
        if (window.AMLyrics && lineNodes.length > 0) {
          updateLyricsHighlight(window.AMLyrics.nowMs());
        }
        window.requestAnimationFrame(tick);
      }

      function bindBridge() {
        var api = window.AMLyrics;
        if (!api) return;
        api.onTheme(applyTheme);
        api.onClock(function (c) {
          btnToggle.textContent = c && c.playing && !c.paused ? "\u23F8" : "\u25B6";
        });
        api.onTrack(function (tr) {
          trackTitle.textContent = tr && tr.title ? tr.title : "等待播放";
          trackArtist.textContent = tr && tr.artist ? tr.artist : "AM-Light";
          var url = tr && tr.coverUrl ? tr.coverUrl : "";
          if (url !== lastCoverUrl) {
            lastCoverUrl = url;
            if (url) {
              coverImg.classList.remove("loaded");
              coverImg.onload = function () { coverImg.classList.add("loaded"); };
              coverImg.src = url;
            } else {
              coverImg.classList.remove("loaded");
              coverImg.removeAttribute("src");
            }
          }
        });
        api.onLyrics(renderLyrics);
        api.onAudioFrame(function (frame) {
          if (!frame) return;
          smoothRms = Math.max(smoothRms, frame.rms || 0);
          smoothBeat = Math.max(smoothBeat, frame.beat || 0);
          if (frame.spectrum) {
            for (var i = 0; i < 32; i++) {
              var v = frame.spectrum[i] || 0;
              smoothBands[i] = smoothBands[i] + (v - smoothBands[i]) * 0.45;
            }
          }
        });
        btnPrev.addEventListener("click", function () { api.prev(); });
        btnToggle.addEventListener("click", function () { api.togglePlay(); });
        btnNext.addEventListener("click", function () { api.next(); });
      }

      bindBridge();
      window.requestAnimationFrame(tick);
    })();
  </script>
</body>
</html>
"####;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::LyricLine;
    use crate::plugins::{PluginCapability, PluginKind, PluginManifest};
    use std::io::{Read, Write};
    use std::net::TcpStream as StdTcpStream;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let seq = SESSION_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "amlight-wv2-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn http_get_raw(addr: SocketAddr, request: &str) -> (u16, String, Vec<u8>) {
        let mut stream = StdTcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .expect("connect to local bridge");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set read timeout");
        stream
            .write_all(request.as_bytes())
            .expect("write http request");
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw);
        let split = find_subslice(&raw, b"\r\n\r\n").expect("HTTP response must contain CRLFCRLF");
        let header_str = String::from_utf8_lossy(&raw[..split]).to_string();
        let status_line = header_str.lines().next().expect("status line");
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status code");
        (code, header_str, raw[split + 4..].to_vec())
    }

    fn ws_connect_blocking(addr: SocketAddr, token: &str) -> StdTcpStream {
        let mut stream = StdTcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .expect("connect ws");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set ws read timeout");
        let port = addr.port();
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let req = format!(
            "GET /ws?token={token} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Origin: http://127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("send ws upgrade");
        let mut hdr_buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).expect("read ws handshake");
            hdr_buf.push(byte[0]);
            if hdr_buf.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(hdr_buf.len() < 4096, "oversized handshake response");
        }
        let hdr = String::from_utf8_lossy(&hdr_buf);
        assert!(
            hdr.starts_with("HTTP/1.1 101 "),
            "expected 101 Switching Protocols, got: {hdr}"
        );
        assert!(
            hdr.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            "missing RFC 6455 Sec-WebSocket-Accept header: {hdr}"
        );
        stream
    }

    fn ws_read_server_frame(stream: &mut StdTcpStream) -> std::io::Result<(u8, Vec<u8>)> {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr)?;
        let opcode = hdr[0] & 0x0F;
        let len7 = hdr[1] & 0x7F;
        let len = match len7 {
            0..=125 => len7 as usize,
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext)?;
                u16::from_be_bytes(ext) as usize
            }
            _ => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext)?;
                u64::from_be_bytes(ext) as usize
            }
        };
        let mut payload = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut payload)?;
        }
        Ok((opcode, payload))
    }

    fn ws_send_masked_text(stream: &mut StdTcpStream, text: &str) {
        let bytes = text.as_bytes();
        let mask = [0x37u8, 0xFA, 0x21, 0x3D];
        let mut frame = Vec::with_capacity(bytes.len() + 8);
        frame.push(0x81);
        if bytes.len() < 126 {
            frame.push(0x80 | bytes.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in bytes.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        stream.write_all(&frame).expect("send masked ws frame");
    }

    fn sample_parsed_lyrics() -> ParsedLyrics {
        ParsedLyrics {
            source_name: "ttml".to_string(),
            is_syllable_synced: true,
            source_lang: Some("ja".to_string()),
            songwriters: vec!["Test Writer".to_string()],
            lines: vec![
                LyricLine {
                    start_sec: 1.5,
                    end_sec: 4.0,
                    text: "夜明け前".to_string(),
                    has_word_sync: true,
                    syllables: vec![
                        LyricSyllable {
                            text: "夜明け".to_string(),
                            start_sec: 1.5,
                            end_sec: 3.0,
                            is_explicit_emphasis: true,
                            ..Default::default()
                        },
                        LyricSyllable {
                            text: "前".to_string(),
                            start_sec: 3.0,
                            end_sec: 4.0,
                            ..Default::default()
                        },
                    ],
                    translation: Some("Before dawn".to_string()),
                    romaji: Some("yoake mae".to_string()),
                    is_duet_secondary: false,
                    bg_text: Some("(ah)".to_string()),
                    bg_syllables: vec![LyricSyllable {
                        text: "ah".to_string(),
                        start_sec: 3.2,
                        end_sec: 4.0,
                        is_sustained: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                LyricLine {
                    start_sec: 4.5,
                    end_sec: 7.0,
                    text: "Echo back".to_string(),
                    is_duet_secondary: true,
                    translation: Some("回声回应".to_string()),
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn rfc6455_sha1_and_showcase_manifest_valid() {
        assert_eq!(
            compute_ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let manifest: PluginManifest = serde_json::from_str(SHOWCASE_WEBVIEW_MANIFEST_JSON)
            .expect("showcase manifest must deserialize into PluginManifest");
        assert_eq!(manifest.id, SHOWCASE_WEBVIEW_PLUGIN_ID);
        assert_eq!(manifest.kind, PluginKind::LyricsWebView);
        assert_eq!(manifest.capabilities, vec![PluginCapability::LyricsWebView]);
        assert_eq!(manifest.entry.as_deref(), Some("index.html"));
        assert!(REFERENCE_AURORA_WEBVIEW_HTML.contains("window.AMLyrics"));
        assert!(AM_LYRICS_BRIDGE_JS.contains("window.AMLyrics"));
    }

    #[test]
    fn zero_idle_invariant_and_safe_mode_bypass() {
        let mut host = LyricsWebViewHost::new();
        assert_eq!(active_instance_count(), 0);
        assert_eq!(active_bridge_server_count(), 0);
        assert!(!host.is_mounted());
        assert_eq!(host.state(), WebViewMountState::Unmounted);
        assert!(host.drain_commands().is_empty());

        let state = host.mount(
            0x1234,
            WebViewBounds::new(0, 0, 800, 600),
            WebViewPluginSpec::BuiltinShowcase,
            true,
        );
        assert_eq!(state, WebViewMountState::BypassedSafeMode);
        assert_eq!(active_instance_count(), 0);
        assert_eq!(active_bridge_server_count(), 0);
        assert!(!host.is_mounted());
    }

    #[test]
    fn null_hwnd_falls_back_cleanly_without_leaks() {
        let mut host = LyricsWebViewHost::new();
        let state = host.mount(
            0,
            WebViewBounds::new(0, 0, 640, 360),
            WebViewPluginSpec::BuiltinShowcase,
            false,
        );
        assert!(
            matches!(state, WebViewMountState::FallbackNative { .. }),
            "expected FallbackNative for null hwnd, got {state:?}"
        );
        assert_eq!(active_instance_count(), 0);
        assert_eq!(active_bridge_server_count(), 0);
    }

    #[test]
    fn detect_system_webview2_never_panics_and_logs_variant() {
        let avail = detect_system_webview2();
        eprintln!("[test] detect_system_webview2() => {avail:?}");
        match avail {
            WebViewAvailability::Available {
                ref runtime_version,
                ..
            } => {
                assert!(!runtime_version.is_empty());
                assert_ne!(runtime_version, "0.0.0.0");
            }
            WebViewAvailability::RuntimeMissing {
                ref message,
                download_url,
            } => {
                assert!(!message.is_empty());
                assert_eq!(download_url, WEBVIEW2_DOWNLOAD_URL);
            }
            WebViewAvailability::LoaderMissing {
                ref runtime_version,
                ref message,
                download_url,
            } => {
                assert!(!runtime_version.is_empty());
                assert!(message.contains("WebView2Loader.dll"));
                assert_eq!(download_url, WEBVIEW2_DOWNLOAD_URL);
            }
        }
    }

    #[test]
    fn lyrics_payload_preserves_syllables_translation_romaji_duet_and_bg() {
        let parsed = sample_parsed_lyrics();
        let payload = WebViewLyricsPayload::from_parsed_lyrics(&parsed);
        assert!(payload.has_word_sync);
        assert_eq!(payload.lines.len(), 2);

        let l0 = &payload.lines[0];
        assert_eq!(l0.start_ms, 1500.0);
        assert_eq!(l0.end_ms, 4000.0);
        assert_eq!(l0.translation.as_deref(), Some("Before dawn"));
        assert_eq!(l0.romaji.as_deref(), Some("yoake mae"));
        assert_eq!(l0.vocal_part, "primary");
        assert_eq!(l0.bg_text.as_deref(), Some("(ah)"));
        assert_eq!(l0.bg_words.len(), 1);
        assert_eq!(l0.bg_words[0].text, "ah");
        assert!(l0.bg_words[0].emphasized);
        assert_eq!(l0.words.len(), 2);
        assert_eq!(l0.words[0].text, "夜明け");
        assert_eq!(l0.words[0].start_ms, 1500.0);
        assert_eq!(l0.words[0].end_ms, 3000.0);
        assert!(l0.words[0].emphasized);
        assert!(!l0.words[1].emphasized);

        let l1 = &payload.lines[1];
        assert_eq!(l1.vocal_part, "secondary");
        assert_eq!(l1.translation.as_deref(), Some("回声回应"));

        // Verify pause-frozen clock evaluation.
        let paused = WebViewClockState {
            anchor_pos_ms: 12_345.0,
            anchor_unix_ms: 1_000_000.0,
            playing: false,
            paused: true,
            acoustic_latency_ms: 48.0,
            duration_ms: 180_000.0,
            playback_rate: 1.0,
        };
        assert_eq!(paused.evaluate_ms(1_050_000.0), 12_345.0);
        let playing = WebViewClockState {
            playing: true,
            paused: false,
            ..paused
        };
        assert_eq!(playing.evaluate_ms(1_001_000.0), 12_345.0 + 1000.0 - 48.0);
    }

    #[test]
    fn bridge_http_security_csp_cover_and_traversal_gates() {
        let outer = make_temp_dir("outer");
        let root = outer.join("plugin");
        let outside_dir = outer.join("secret_dir");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outer.join("secret.txt"), b"TOP_SECRET").unwrap();
        std::fs::write(outside_dir.join("leak.txt"), b"JUNCTION_SECRET").unwrap();
        std::fs::write(
            root.join("index.html"),
            b"<!doctype html><html><head><title>T</title></head><body>ok</body></html>",
        )
        .unwrap();
        std::fs::write(root.join("style.css"), b"body{color:#fff}").unwrap();

        // Create a directory junction (works without Administrator privilege on Windows!)
        // pointing from `plugin/escape` -> `../secret_dir`.
        let junction = root.join("escape");
        #[cfg(target_os = "windows")]
        let junction_created = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                outside_dir.to_str().unwrap(),
            ])
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(not(target_os = "windows"))]
        let junction_created = false;

        let server = WebViewBridgeServer::start(WebViewPluginSpec::Directory {
            plugin_id: "test.dir".to_string(),
            root_dir: root.clone(),
            entry: "index.html".to_string(),
        })
        .expect("start bridge server");
        assert_eq!(active_bridge_server_count(), 1);
        let addr = server.addr();
        let port = addr.port();
        let tok = server.token().to_string();
        assert_eq!(tok.len(), 64, "256-bit hex token must be 64 chars");

        // 1. Valid GET /?token=...
        let (code, hdr, body) = http_get_raw(
            addr,
            &format!("GET /?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 200);
        let body_str = String::from_utf8_lossy(&body);
        assert!(body_str.contains("am-lyrics-bridge.js"));
        assert!(hdr.contains("Content-Security-Policy:"));
        assert!(hdr.contains(&format!("connect-src 'self' ws://127.0.0.1:{port}")));
        assert!(hdr.contains("X-Content-Type-Options: nosniff"));
        assert!(hdr.contains("Cache-Control: no-store"));
        assert!(hdr.contains("Referrer-Policy: no-referrer"));

        // 2. Valid static asset & Authorization: Bearer header
        let (code, _, body) = http_get_raw(
            addr,
            &format!(
                "GET /style.css HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {tok}\r\n\r\n"
            ),
        );
        assert_eq!(code, 200);
        assert_eq!(body, b"body{color:#fff}");

        // 3. Missing / wrong token -> 401
        let (code, _, _) = http_get_raw(
            addr,
            &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 401);
        let (code, _, _) = http_get_raw(
            addr,
            &format!("GET /?token=deadbeef HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 401);

        // 4. Bad Host -> 403
        let (code, _, _) = http_get_raw(
            addr,
            &format!("GET /?token={tok} HTTP/1.1\r\nHost: evil.com\r\n\r\n"),
        );
        assert_eq!(code, 403);

        // 5. Bad Origin -> 403
        let (code, _, _) = http_get_raw(
            addr,
            &format!(
                "GET /?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.com\r\n\r\n"
            ),
        );
        assert_eq!(code, 403);

        // 6. Path traversal -> 403 (raw & percent-encoded & backslash)
        for bad in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/..\\secret.txt",
            "/%2E%2E%2Fsecret.txt",
        ] {
            let (code, _, _) = http_get_raw(
                addr,
                &format!("GET {bad}?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            );
            assert_eq!(code, 403, "expected 403 for {bad}, got {code}");
        }

        // 7. Junction pointing outside root_dir -> 403
        assert!(junction_created, "mklink /J should succeed on Windows");
        let (code, _, _) = http_get_raw(
            addr,
            &format!(
                "GET /escape/leak.txt?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        );
        assert_eq!(code, 403, "expected 403 for junction escape");

        // 8. Authenticated /cover endpoint
        let (code, _, _) = http_get_raw(
            addr,
            &format!("GET /cover HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 401);
        let (code, _, _) = http_get_raw(
            addr,
            &format!("GET /cover?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 404);

        let fake_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        server.set_cover(fake_png.clone(), "image/png");
        let (code, hdr, body) = http_get_raw(
            addr,
            &format!("GET /cover?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(code, 200);
        assert!(hdr.contains("Content-Type: image/png"));
        assert_eq!(body, fake_png);

        drop(server);
        assert_eq!(active_bridge_server_count(), 0);
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&outer);
    }

    #[test]
    fn bridge_ws_protocol_binary_frame_commands_and_full_teardown() {
        let temp_udf = make_temp_dir("udf-sim");
        let server = WebViewBridgeServer::start(WebViewPluginSpec::BuiltinShowcase)
            .expect("start bridge");
        assert_eq!(active_bridge_server_count(), 1);
        let addr = server.addr();
        let tok = server.token().to_string();

        // Pushing audio while 0 clients are connected returns false immediately.
        assert!(!server.push_audio_frame(&WebViewAudioFrameInput::default()));

        server.push_clock(WebViewClockState {
            anchor_pos_ms: 5000.0,
            anchor_unix_ms: unix_now_ms(),
            playing: true,
            paused: false,
            acoustic_latency_ms: 35.0,
            duration_ms: 210_000.0,
            playback_rate: 1.0,
        });
        server.push_track(WebViewTrackState {
            title: "Starlight".to_string(),
            artist: "Aurora".to_string(),
            album: "Night".to_string(),
            duration_ms: 210_000.0,
            cover_url: String::new(),
        });
        server.set_cover(vec![0xFF, 0xD8, 0xFF, 0xE0, 9, 8], "image/jpeg");
        server.push_theme(WebViewThemeState {
            is_light: false,
            accent: "#FA2D48".to_string(),
            canvas: "#101013".to_string(),
            surface: "#1A1A1F".to_string(),
            text: "#F5F5F7".to_string(),
        });
        server.push_parsed_lyrics(&sample_parsed_lyrics());

        let mut ws = ws_connect_blocking(addr, &tok);

        // Wait briefly for server to register client count.
        let mut seen = HashMap::<String, JsonValue>::new();
        while seen.len() < 4 {
            let (op, payload) = ws_read_server_frame(&mut ws).expect("read initial ws frame");
            assert_eq!(op, 0x1, "expected text JSON frame");
            let val: JsonValue = serde_json::from_slice(&payload).expect("valid json");
            let kind = val["type"].as_str().expect("type field").to_string();
            seen.insert(kind, val);
        }
        assert_eq!(seen["clock"]["anchorPosMs"], 5000.0);
        assert_eq!(seen["clock"]["acousticLatencyMs"], 35.0);
        assert_eq!(seen["track"]["title"], "Starlight");
        assert!(seen["track"]["coverUrl"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/cover?token={tok}&v=")));
        assert_eq!(seen["theme"]["accent"], "#FA2D48");
        assert_eq!(seen["lyrics"]["hasWordSync"], true);
        assert_eq!(seen["lyrics"]["lines"][0]["romaji"], "yoake mae");
        assert_eq!(seen["lyrics"]["lines"][0]["translation"], "Before dawn");
        assert_eq!(seen["lyrics"]["lines"][0]["words"][0]["text"], "夜明け");
        assert_eq!(seen["lyrics"]["lines"][0]["bgText"], "(ah)");
        assert_eq!(seen["lyrics"]["lines"][1]["vocalPart"], "secondary");

        // Push a real 256-byte binary audio frame.
        assert!(server.ws_client_count() >= 1);
        let mut audio_in = WebViewAudioFrameInput {
            playing: true,
            active_signal: true,
            position_ms: 6123.5,
            duration_ms: 210_000.0,
            bpm: 128.0,
            beat: 0.75,
            kiai: 0.9,
            rms: 0.42,
            peak_l: 0.88,
            peak_r: 0.81,
            ..Default::default()
        };
        audio_in.spectrum[0] = 0.95;
        audio_in.spectrum[31] = 0.25;
        audio_in.waveform[13] = -0.5;
        assert!(server.push_audio_frame(&audio_in));

        let (op, bin) = ws_read_server_frame(&mut ws).expect("read binary audio frame");
        assert_eq!(op, 0x2, "expected binary opcode 0x2");
        assert_eq!(bin.len(), AUDIO_BINARY_FRAME_BYTES);
        assert_eq!(&bin[0..4], b"AMLK");
        assert_eq!(u16::from_le_bytes([bin[4], bin[5]]), 1);
        let flags = u16::from_le_bytes([bin[6], bin[7]]);
        assert_eq!(
            flags,
            AUDIO_FLAG_PLAYING | AUDIO_FLAG_ACTIVE_SIGNAL | AUDIO_FLAG_KIAI
        );
        assert_eq!(f64::from_le_bytes(bin[16..24].try_into().unwrap()), 6123.5);
        assert_eq!(f32::from_le_bytes(bin[32..36].try_into().unwrap()), 128.0);
        assert_eq!(f32::from_le_bytes(bin[72..76].try_into().unwrap()), 0.95);
        assert_eq!(f32::from_le_bytes(bin[196..200].try_into().unwrap()), 0.25);
        assert_eq!(f32::from_le_bytes(bin[252..256].try_into().unwrap()), -0.5);

        // Send masked client command `seek` + `toggle_play` and verify receipt.
        ws_send_masked_text(&mut ws, r#"{"cmd":"seek","ms":42500}"#);
        ws_send_masked_text(&mut ws, r#"{"cmd":"toggle_play"}"#);
        let mut received = Vec::new();
        let start = Instant::now();
        while received.len() < 2 && start.elapsed() < Duration::from_secs(2) {
            received.extend(server.drain_commands());
            if received.len() < 2 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(
            received,
            vec![
                WebViewLyricsCommand::SeekMs(42500.0),
                WebViewLyricsCommand::TogglePlay,
            ]
        );

        // Full teardown: dropping server drops active count to 0, refuses new TCP connections,
        // and closes the existing WS stream cleanly (close frame or EOF).
        drop(server);
        assert_eq!(active_bridge_server_count(), 0);
        assert!(
            StdTcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_err(),
            "old bridge address must refuse new TCP connections after drop"
        );
        let _ = ws.set_read_timeout(Some(Duration::from_secs(1)));
        let mut closed = false;
        for _ in 0..4 {
            match ws_read_server_frame(&mut ws) {
                Ok((0x8, _)) => {
                    closed = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        assert!(closed, "existing WS stream must close cleanly on teardown");

        // Verify ephemeral dir helper removes temp user-data folder cleanly.
        cleanup_ephemeral_dir(temp_udf.clone());
        assert!(!temp_udf.exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn real_webview2_mount_and_unmount_when_available() {
        let avail = detect_system_webview2();
        if !matches!(avail, WebViewAvailability::Available { .. }) {
            eprintln!("[test] skipping live WebView2 mount (host returned {avail:?})");
            return;
        }
        eprintln!("[test] running live WebView2 mount/unmount with {avail:?}");

        let (done_tx, done_rx) = mpsc::sync_channel::<Result<String, String>>(1);
        let th = std::thread::Builder::new()
            .name("wv2-sta-test".to_string())
            .spawn(move || {
                use windows::core::PCWSTR;
                use windows::Win32::System::Com::{
                    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
                };
                use windows::Win32::UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW,
                    TranslateMessage, MSG, PM_REMOVE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
                    WS_POPUP,
                };

                let co_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.0;
                let class_w: Vec<u16> = "STATIC\0".encode_utf16().collect();
                let title_w: Vec<u16> = "AMLightWv2Test\0".encode_utf16().collect();
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                        PCWSTR(class_w.as_ptr()),
                        PCWSTR(title_w.as_ptr()),
                        WS_POPUP,
                        -32000,
                        -32000,
                        640,
                        360,
                        None,
                        None,
                        None,
                        None,
                    )
                };
                let Ok(hwnd) = hwnd else {
                    if co_hr == 0 || co_hr == 1 {
                        unsafe { CoUninitialize() };
                    }
                    let _ = done_tx.send(Err("CreateWindowExW failed".to_string()));
                    return;
                };

                let pump_once = || unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                };

                let mut host = LyricsWebViewHost::new();
                let initial = host.mount(
                    hwnd.0 as isize,
                    WebViewBounds::new(0, 0, 640, 360),
                    WebViewPluginSpec::BuiltinShowcase,
                    false,
                );
                let udf = host.user_data_dir().map(Path::to_path_buf);

                let deadline = Instant::now() + Duration::from_secs(6);
                let mut final_state = initial.clone();
                while Instant::now() < deadline {
                    pump_once();
                    final_state = host.poll_state();
                    if matches!(
                        final_state,
                        WebViewMountState::Mounted { .. }
                            | WebViewMountState::FallbackNative { .. }
                    ) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }

                let pid = host.browser_pid();
                host.set_bounds(WebViewBounds::new(0, 0, 800, 480));
                pump_once();

                host.unmount();
                pump_once();

                let inst_after = active_instance_count();
                let bridge_after = active_bridge_server_count();

                // Wait briefly for Edge's browser process to finish tearing down if it launched.
                let mut pid_exited = true;
                if let Some(p) = pid {
                    let wait_deadline = Instant::now() + Duration::from_secs(6);
                    pid_exited = false;
                    while Instant::now() < wait_deadline {
                        pump_once();
                        if win32_com::wait_for_process_exit(p, 50) {
                            pid_exited = true;
                            break;
                        }
                    }
                }
                if let Some(ref dir) = udf {
                    let dir_deadline = Instant::now() + Duration::from_secs(3);
                    while dir.exists() && Instant::now() < dir_deadline {
                        let _ = std::fs::remove_dir_all(dir);
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }

                unsafe {
                    let _ = DestroyWindow(hwnd);
                    if co_hr == 0 || co_hr == 1 {
                        CoUninitialize();
                    }
                }

                if inst_after != 0 || bridge_after != 0 {
                    let _ = done_tx.send(Err(format!(
                        "leaked active counts after unmount: instances={inst_after}, bridges={bridge_after}"
                    )));
                    return;
                }
                let udf_gone = udf.as_ref().is_none_or(|d| !d.exists());
                let summary = format!(
                    "initial={initial:?} final={final_state:?} browser_pid={pid:?} pid_exited={pid_exited} udf_gone={udf_gone}"
                );
                let _ = done_tx.send(Ok(summary));
            })
            .expect("spawn STA test thread");

        let res = done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("STA test thread timed out");
        let _ = th.join();
        let summary = res.expect("live WebView2 mount/unmount failed");
        eprintln!("[test] live WebView2 summary: {summary}");
        assert_eq!(active_instance_count(), 0);
        assert_eq!(active_bridge_server_count(), 0);
        assert!(
            summary.contains("pid_exited=true"),
            "WebView2 browser process did not exit cleanly: {summary}"
        );
    }
}
