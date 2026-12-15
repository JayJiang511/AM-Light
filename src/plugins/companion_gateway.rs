//! Default-OFF local-only (`127.0.0.1`) HTTP & WebSocket companion gateway for AM-Light.
//!
//! Designed for OBS Browser Sources, desktop widgets, and local tooling with zero idle overhead:
//! - Until [`start`] / [`start_with_handle`] is called, zero TCP sockets, tokio tasks, or timers
//!   are allocated.
//! - Binds strictly to loopback `127.0.0.1:<port>` (never wildcard interfaces).
//! - Validates `Host` (`127.0.0.1`, `localhost`, `[::1]`, optional `:port`) and `Origin` (absent,
//!   or `http://127.0.0.1` / `http://localhost` with exact boundary / optional `:port`).
//! - Authenticates every request (including `/ws`) using constant-time comparison against a
//!   256-bit OS-CSPRNG Bearer token (`Authorization: Bearer <token>` or `?token=<token>`).
//! - Emits strict security headers (`Content-Security-Policy`, `X-Content-Type-Options`,
//!   `Cache-Control`, `Referrer-Policy`) on every HTTP response.
//! - Holds an RAII [`TelemetryLease`] per active WebSocket session so `audio_viz` starts on
//!   demand and stops cleanly (unless the user's own Visualizer page is active) as soon as the
//!   last companion client disconnects or the gateway stops.
//! - Streams fixed 256-byte binary WebSocket frames (`opcode 0x2`) at 60 Hz from a pre-allocated
//!   stack wire buffer with zero heap allocations per tick.

use crate::audio_viz;
use crate::plugins::clock_shm::{self, CLOCK_FLAG_PAUSED, CLOCK_FLAG_PLAYING};
use crate::plugins::secret_store::zeroize_bytes;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Default TCP port on `127.0.0.1` when enabled from Settings.
pub const DEFAULT_COMPANION_PORT: u16 = 17890;

/// Fixed payload size (in bytes) of each 60 Hz binary WebSocket telemetry frame.
pub const COMPANION_FRAME_BYTES: usize = 256;
/// 4-byte little-endian-friendly ASCII magic header for companion binary telemetry frames.
pub const COMPANION_FRAME_MAGIC: [u8; 4] = *b"AMLK";
/// Wire schema version for companion binary telemetry frames.
pub const COMPANION_FRAME_VERSION: u16 = 1;

const _: () = assert!(COMPANION_FRAME_BYTES == 256);

/// Telemetry frame flag bit 0: playback is actively advancing.
pub const TELEMETRY_FLAG_PLAYING: u16 = 1 << 0;
/// Telemetry frame flag bit 1: playback is paused.
pub const TELEMETRY_FLAG_PAUSED: u16 = 1 << 1;
/// Telemetry frame flag bit 2: an active track is loaded.
pub const TELEMETRY_FLAG_ACTIVE_TRACK: u16 = 1 << 2;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const HTTP_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_WS_CLIENTS: usize = 32;
const MAX_WS_CLIENT_PAYLOAD_BYTES: usize = 64 * 1024;
const TELEMETRY_TICK_INTERVAL: Duration = Duration::from_nanos(16_666_667); // ~60 Hz

#[cfg(target_os = "windows")]
const COMPANION_TOKEN_ENTROPY: &[u8] = b"AMLight.CompanionToken.v1";

#[cfg(test)]
const SECURITY_CSP: &str = "default-src 'none'; connect-src 'self' ws://127.0.0.1:* ws://localhost:*; img-src 'self' data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'";
const SECURITY_HEADERS_BLOCK: &str = "Content-Security-Policy: default-src 'none'; connect-src 'self' ws://127.0.0.1:* ws://localhost:*; img-src 'self' data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n";

/// Connection-lease-owned telemetry subscriber tracker.
///
/// Each active WebSocket connection holds a [`TelemetryLease`]. Whenever the active count
/// transitions `0 -> 1`, `on_active(true)` is invoked; whenever it transitions `1 -> 0`,
/// `on_active(false)` is invoked. Transitions are serialized by an internal mutex so concurrent
/// acquires and drops can never deliver out-of-order `true`/`false` notifications.
pub struct TelemetryLeaseTracker {
    active_count: AtomicUsize,
    transition_lock: Mutex<usize>,
    on_active: Box<dyn Fn(bool) + Send + Sync>,
}

impl TelemetryLeaseTracker {
    pub fn new<F>(on_active: F) -> Arc<Self>
    where
        F: Fn(bool) + Send + Sync + 'static,
    {
        Arc::new(Self {
            active_count: AtomicUsize::new(0),
            transition_lock: Mutex::new(0),
            on_active: Box::new(on_active),
        })
    }

    pub fn acquire(self: &Arc<Self>) -> TelemetryLease {
        let mut count = self
            .transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = *count;
        let next = prev.saturating_add(1);
        *count = next;
        self.active_count.store(next, Ordering::Release);
        if prev == 0 {
            (self.on_active)(true);
        }
        drop(count);
        TelemetryLease {
            tracker: Arc::clone(self),
        }
    }

    #[inline]
    pub fn active_count(&self) -> usize {
        self.active_count.load(Ordering::Acquire)
    }
}

/// RAII token representing one active companion telemetry subscriber.
pub struct TelemetryLease {
    tracker: Arc<TelemetryLeaseTracker>,
}

impl Drop for TelemetryLease {
    fn drop(&mut self) {
        let mut count = self
            .tracker
            .transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = *count;
        if prev > 0 {
            let next = prev - 1;
            *count = next;
            self.tracker.active_count.store(next, Ordering::Release);
            if next == 0 {
                (self.tracker.on_active)(false);
            }
        }
    }
}

/// Generates a 256-bit (64 lowercase hex char) Bearer token using Windows `BCryptGenRandom`.
pub fn generate_token() -> String {
    let mut raw = [0u8; 32];
    fill_secure_random(&mut raw);
    let mut out = String::with_capacity(64);
    for &b in &raw {
        let _ = write!(&mut out, "{b:02x}");
    }
    zeroize_bytes(&mut raw);
    out
}

#[cfg(windows)]
fn fill_secure_random(buf: &mut [u8]) {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: isize,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    // SAFETY: `buf` points to `buf.len()` writable bytes; `BCRYPT_USE_SYSTEM_PREFERRED_RNG`
    // accepts a NULL (`0`) algorithm handle.
    let status = unsafe {
        BCryptGenRandom(
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    assert_eq!(
        status, 0,
        "OS CSPRNG BCryptGenRandom failed (NTSTATUS={status:#x})"
    );
}

#[cfg(not(windows))]
fn fill_secure_random(buf: &mut [u8]) {
    use std::io::Read;
    let mut f = std::fs::File::open("/dev/urandom").expect("open /dev/urandom");
    f.read_exact(buf).expect("read /dev/urandom");
}

/// Returns a display-safe masked representation of a companion Bearer token (never the full key).
pub fn mask_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.len() >= 12 && trimmed.is_ascii() {
        format!("{}••••••••{}", &trimmed[..4], &trimmed[trimmed.len() - 4..])
    } else if !trimmed.is_empty() {
        "••••••••••••".to_string()
    } else {
        "未生成".to_string()
    }
}

#[cfg(target_os = "windows")]
mod token_dpapi {
    use super::{zeroize_bytes, B64, COMPANION_TOKEN_ENTROPY};
    use base64::Engine as _;
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    struct LocalBlobGuard {
        ptr: *mut u8,
        len: usize,
        zeroize_on_drop: bool,
    }

    impl Drop for LocalBlobGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by Windows DPAPI (`LocalAlloc`) of `self.len` bytes.
                unsafe {
                    if self.zeroize_on_drop && self.len > 0 {
                        zeroize_bytes(std::slice::from_raw_parts_mut(self.ptr, self.len));
                    }
                    let _ = LocalFree(Some(HLOCAL(self.ptr.cast::<c_void>())));
                }
            }
        }
    }

    /// Encrypts `plaintext` with Windows DPAPI bound to entropy `"AMLight.CompanionToken.v1"`
    /// and encodes the ciphertext as standard base64.
    pub fn protect(plaintext: &str) -> Result<String, String> {
        let mut input = plaintext.as_bytes().to_vec();
        let mut entropy = COMPANION_TOKEN_ENTROPY.to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: input.len() as u32,
            pbData: if input.is_empty() {
                std::ptr::null_mut()
            } else {
                input.as_mut_ptr()
            },
        };
        let ent_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `in_blob` and `ent_blob` point to valid buffers for the duration of the call.
        let res = unsafe {
            CryptProtectData(
                &in_blob,
                PCWSTR::null(),
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        zeroize_bytes(&mut input);
        zeroize_bytes(&mut entropy);
        res.map_err(|e| format!("DPAPI CryptProtectData failed: {e}"))?;
        let guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_blob.cbData as usize,
            zeroize_on_drop: false,
        };
        if guard.ptr.is_null() || guard.len == 0 {
            return Err("DPAPI CryptProtectData returned empty buffer".to_string());
        }
        // SAFETY: `guard` owns `guard.len` initialized ciphertext bytes.
        let bytes = unsafe { std::slice::from_raw_parts(guard.ptr, guard.len) };
        Ok(B64.encode(bytes))
    }

    /// Decrypts a base64 DPAPI blob produced by [`protect`].
    pub fn unprotect(encoded: &str) -> Result<String, String> {
        let mut raw = B64
            .decode(encoded.trim())
            .map_err(|e| format!("invalid base64 companion token: {e}"))?;
        if raw.is_empty() {
            return Err("empty DPAPI companion token".to_string());
        }
        let mut entropy = COMPANION_TOKEN_ENTROPY.to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: raw.len() as u32,
            pbData: raw.as_mut_ptr(),
        };
        let ent_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `in_blob` and `ent_blob` are live for the call; `out_blob` is freed by `guard`.
        let res = unsafe {
            CryptUnprotectData(
                &in_blob,
                None,
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        zeroize_bytes(&mut entropy);
        res.map_err(|e| format!("DPAPI CryptUnprotectData failed: {e}"))?;
        let guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_blob.cbData as usize,
            zeroize_on_drop: true,
        };
        let plain = if guard.ptr.is_null() || guard.len == 0 {
            Vec::new()
        } else {
            // SAFETY: `guard` owns `guard.len` initialized plaintext bytes.
            unsafe { std::slice::from_raw_parts(guard.ptr, guard.len).to_vec() }
        };
        String::from_utf8(plain).map_err(|e| {
            let msg = format!("decrypted companion token is not UTF-8: {e}");
            let mut bad = e.into_bytes();
            zeroize_bytes(&mut bad);
            msg
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod token_dpapi {
    pub fn protect(_plaintext: &str) -> Result<String, String> {
        Err("DPAPI companion token protection requires Windows".to_string())
    }

    pub fn unprotect(_encoded: &str) -> Result<String, String> {
        Err("DPAPI companion token protection requires Windows".to_string())
    }
}

/// Encrypts a companion Bearer token using Windows DPAPI (`"AMLight.CompanionToken.v1"`).
pub fn protect_token(plaintext: &str) -> Result<String, String> {
    token_dpapi::protect(plaintext)
}

/// Decrypts a DPAPI-protected companion Bearer token (`"AMLight.CompanionToken.v1"`).
pub fn unprotect_token(encoded: &str) -> Result<String, String> {
    token_dpapi::unprotect(encoded)
}

/// Unpacked representation of the 256-byte binary WebSocket telemetry frame (`opcode 0x2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetrySample {
    pub flags: u16,
    pub seq: u64,
    pub position_ms: f64,
    pub duration_ms: f64,
    pub bpm: f32,
    pub beat_phase: f32,
    pub kiai: f32,
    pub rms_db: f32,
    pub peak_l: f32,
    pub peak_r: f32,
    pub spectrum: [f32; 32],
    pub waveform: [f32; 14],
}

impl Default for TelemetrySample {
    fn default() -> Self {
        Self {
            flags: 0,
            seq: 0,
            position_ms: 0.0,
            duration_ms: 0.0,
            bpm: 120.0,
            beat_phase: 0.0,
            kiai: 0.0,
            rms_db: -96.0,
            peak_l: 0.0,
            peak_r: 0.0,
            spectrum: [0.0; 32],
            waveform: [0.0; 14],
        }
    }
}

/// Encodes `sample` into a fixed 256-byte little-endian payload buffer with zero heap allocation.
pub fn encode_telemetry_frame(sample: &TelemetrySample, out: &mut [u8; COMPANION_FRAME_BYTES]) {
    out[0..4].copy_from_slice(&COMPANION_FRAME_MAGIC);
    out[4..6].copy_from_slice(&COMPANION_FRAME_VERSION.to_le_bytes());
    out[6..8].copy_from_slice(&sample.flags.to_le_bytes());
    out[8..16].copy_from_slice(&sample.seq.to_le_bytes());
    out[16..24].copy_from_slice(&sample.position_ms.to_le_bytes());
    out[24..32].copy_from_slice(&sample.duration_ms.to_le_bytes());
    out[32..36].copy_from_slice(&sample.bpm.to_le_bytes());
    out[36..40].copy_from_slice(&sample.beat_phase.to_le_bytes());
    out[40..44].copy_from_slice(&sample.kiai.to_le_bytes());
    out[44..48].copy_from_slice(&sample.rms_db.to_le_bytes());
    out[48..52].copy_from_slice(&sample.peak_l.to_le_bytes());
    out[52..56].copy_from_slice(&sample.peak_r.to_le_bytes());
    out[56..72].fill(0);
    for (i, &val) in sample.spectrum.iter().enumerate() {
        let off = 72 + i * 4;
        out[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
    for (i, &val) in sample.waveform.iter().enumerate() {
        let off = 200 + i * 4;
        out[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
}

/// Decodes and validates a 256-byte little-endian binary telemetry frame.
pub fn decode_telemetry_frame(buf: &[u8; COMPANION_FRAME_BYTES]) -> Result<TelemetrySample, String> {
    if buf[0..4] != COMPANION_FRAME_MAGIC {
        return Err(format!("invalid telemetry frame magic: {:?}", &buf[0..4]));
    }
    let version = u16::from_le_bytes([buf[4], buf[5]]);
    if version != COMPANION_FRAME_VERSION {
        return Err(format!("unsupported telemetry frame version: {version}"));
    }
    let flags = u16::from_le_bytes([buf[6], buf[7]]);
    let seq = u64::from_le_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);
    let position_ms = f64::from_le_bytes([
        buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
    ]);
    let duration_ms = f64::from_le_bytes([
        buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
    ]);
    let bpm = f32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);
    let beat_phase = f32::from_le_bytes([buf[36], buf[37], buf[38], buf[39]]);
    let kiai = f32::from_le_bytes([buf[40], buf[41], buf[42], buf[43]]);
    let rms_db = f32::from_le_bytes([buf[44], buf[45], buf[46], buf[47]]);
    let peak_l = f32::from_le_bytes([buf[48], buf[49], buf[50], buf[51]]);
    let peak_r = f32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]);

    let mut spectrum = [0.0f32; 32];
    for (i, slot) in spectrum.iter_mut().enumerate() {
        let off = 72 + i * 4;
        *slot = f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
    }
    let mut waveform = [0.0f32; 14];
    for (i, slot) in waveform.iter_mut().enumerate() {
        let off = 200 + i * 4;
        *slot = f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
    }

    Ok(TelemetrySample {
        flags,
        seq,
        position_ms,
        duration_ms,
        bpm,
        beat_phase,
        kiai,
        rms_db,
        peak_l,
        peak_r,
        spectrum,
        waveform,
    })
}

/// Snapshot served by `GET /api/v1/status`.
#[derive(Clone, Debug, Default)]
pub struct PlaybackStatusSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub paused: bool,
    pub position_ms: f64,
    pub duration_ms: f64,
    pub backend: String,
}

#[derive(Clone, Copy, Debug, Default)]
struct PlaybackTiming {
    flags: u16,
    position_ms: f64,
    duration_ms: f64,
}

static GATEWAY_RUNNING: AtomicBool = AtomicBool::new(false);
static PLAYBACK_STATUS: OnceLock<RwLock<PlaybackStatusSnapshot>> = OnceLock::new();
static PLAYBACK_TIMING: OnceLock<RwLock<PlaybackTiming>> = OnceLock::new();
static GLOBAL_GATEWAY: OnceLock<Mutex<Option<CompanionGateway>>> = OnceLock::new();

#[inline]
fn playback_status_cell() -> &'static RwLock<PlaybackStatusSnapshot> {
    PLAYBACK_STATUS.get_or_init(|| RwLock::new(PlaybackStatusSnapshot::default()))
}

#[inline]
fn playback_timing_cell() -> &'static RwLock<PlaybackTiming> {
    PLAYBACK_TIMING.get_or_init(|| RwLock::new(PlaybackTiming::default()))
}

#[inline]
fn global_gateway_cell() -> &'static Mutex<Option<CompanionGateway>> {
    GLOBAL_GATEWAY.get_or_init(|| Mutex::new(None))
}

#[inline]
fn sanitize_ms(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec * 1000.0
    } else {
        0.0
    }
}

/// Publishes the latest track metadata and timing to the running companion gateway.
///
/// When the gateway is OFF (the default), this returns immediately after a single atomic load
/// with zero locks and zero allocations.
#[allow(clippy::too_many_arguments)]
pub fn publish_playback_if_running(
    title: &str,
    artist: &str,
    album: &str,
    playing: bool,
    paused: bool,
    position_sec: f64,
    duration_sec: f64,
    backend: &str,
) {
    if !GATEWAY_RUNNING.load(Ordering::Acquire) {
        return;
    }
    let pos_ms = sanitize_ms(position_sec);
    let dur_ms = sanitize_ms(duration_sec);
    let active = playing || paused || !title.is_empty();
    let mut flags = 0u16;
    if playing {
        flags |= TELEMETRY_FLAG_PLAYING;
    }
    if paused {
        flags |= TELEMETRY_FLAG_PAUSED;
    }
    if active {
        flags |= TELEMETRY_FLAG_ACTIVE_TRACK;
    }
    if let Ok(mut timing) = playback_timing_cell().try_write() {
        *timing = PlaybackTiming {
            flags,
            position_ms: pos_ms,
            duration_ms: dur_ms,
        };
    }
    if let Ok(mut st) = playback_status_cell().try_write() {
        if st.title != title {
            st.title.clear();
            st.title.push_str(title);
        }
        if st.artist != artist {
            st.artist.clear();
            st.artist.push_str(artist);
        }
        if st.album != album {
            st.album.clear();
            st.album.push_str(album);
        }
        if st.backend != backend {
            st.backend.clear();
            st.backend.push_str(backend);
        }
        st.playing = playing;
        st.paused = paused;
        st.position_ms = pos_ms;
        st.duration_ms = dur_ms;
    }
}

struct SecretToken(String);

impl Drop for SecretToken {
    fn drop(&mut self) {
        // SAFETY: We overwrite all bytes of the owned `String` with `0` (valid UTF-8) before drop.
        unsafe {
            zeroize_bytes(self.0.as_bytes_mut());
        }
    }
}

struct GatewayShared {
    token: RwLock<SecretToken>,
    token_gen_tx: watch::Sender<u64>,
    shutdown_tx: watch::Sender<bool>,
    leases: Arc<TelemetryLeaseTracker>,
    active_tasks: Mutex<HashMap<u64, AbortHandle>>,
    next_task_id: AtomicU64,
    frame_seq: AtomicU64,
}

impl GatewayShared {
    fn new<F>(token: String, on_active: F) -> Self
    where
        F: Fn(bool) + Send + Sync + 'static,
    {
        let (token_gen_tx, _) = watch::channel(1u64);
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            token: RwLock::new(SecretToken(token)),
            token_gen_tx,
            shutdown_tx,
            leases: TelemetryLeaseTracker::new(on_active),
            active_tasks: Mutex::new(HashMap::new()),
            next_task_id: AtomicU64::new(1),
            frame_seq: AtomicU64::new(0),
        }
    }

    fn verify_token(&self, candidate: &str) -> bool {
        let guard = self.token.read().unwrap_or_else(|e| e.into_inner());
        let expected = guard.0.as_bytes();
        if expected.is_empty() {
            return false;
        }
        ct_eq(candidate.as_bytes(), expected)
    }

    fn replace_token(&self, new_token: String) {
        {
            let mut guard = self.token.write().unwrap_or_else(|e| e.into_inner());
            *guard = SecretToken(new_token);
        }
        let next = self.token_gen_tx.borrow().wrapping_add(1);
        let _ = self.token_gen_tx.send(next);
    }

    fn abort_all_clients(&self) {
        let mut map = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        for (_, handle) in map.drain() {
            handle.abort();
        }
    }
}

struct TaskRegistryGuard {
    shared: Arc<GatewayShared>,
    task_id: u64,
}

impl Drop for TaskRegistryGuard {
    fn drop(&mut self) {
        let mut map = self
            .shared
            .active_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.remove(&self.task_id);
    }
}

/// Owned handle to a running loopback companion HTTP/WebSocket gateway.
pub struct CompanionGateway {
    addr: SocketAddr,
    shared: Arc<GatewayShared>,
    listener_abort: Option<AbortHandle>,
}

impl CompanionGateway {
    /// Starts a companion gateway bound to `127.0.0.1:<port>` on `handle`, wiring telemetry lease
    /// transitions directly to [`audio_viz::set_companion_viz_lease`].
    pub fn start_with_handle(
        handle: &tokio::runtime::Handle,
        port: u16,
        token: String,
    ) -> io::Result<Self> {
        Self::start_with_lease_callback(handle, port, token, |active| {
            audio_viz::set_companion_viz_lease(active);
        })
    }

    /// Starts a companion gateway bound to `127.0.0.1:<port>` on `handle` with a custom
    /// `TelemetryLeaseTracker` transition callback.
    pub fn start_with_lease_callback<F>(
        handle: &tokio::runtime::Handle,
        port: u16,
        token: String,
        on_active: F,
    ) -> io::Result<Self>
    where
        F: Fn(bool) + Send + Sync + 'static,
    {
        if token.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "companion gateway token must not be empty",
            ));
        }
        let std_listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
        std_listener.set_nonblocking(true)?;
        let addr = std_listener.local_addr()?;
        let _enter = handle.enter();
        let listener = TcpListener::from_std(std_listener)?;
        let shared = Arc::new(GatewayShared::new(token, on_active));
        let shared_loop = Arc::clone(&shared);
        let mut shutdown_rx = shared.shutdown_tx.subscribe();
        let spawn_handle = handle.clone();

        let join = handle.spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        let Ok((stream, _peer)) = accept_res else {
                            break;
                        };
                        let task_id = shared_loop.next_task_id.fetch_add(1, Ordering::Relaxed);
                        let shared_conn = Arc::clone(&shared_loop);
                        let shared_reg = Arc::clone(&shared_loop);
                        let mut tasks = shared_loop
                            .active_tasks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if *shared_loop.shutdown_tx.borrow() {
                            break;
                        }
                        let conn_join = spawn_handle.spawn(async move {
                            let _reg_guard = TaskRegistryGuard {
                                shared: shared_reg,
                                task_id,
                            };
                            let _ = handle_connection(stream, shared_conn).await;
                        });
                        tasks.insert(task_id, conn_join.abort_handle());
                    }
                }
            }
        });

        Ok(Self {
            addr,
            shared,
            listener_abort: Some(join.abort_handle()),
        })
    }

    #[inline]
    pub fn bound_addr(&self) -> SocketAddr {
        self.addr
    }

    #[inline]
    pub fn active_client_count(&self) -> usize {
        self.shared.leases.active_count()
    }

    /// Generates a new 256-bit token, activates it immediately, and disconnects existing WS clients.
    pub fn reset_token(&self) -> String {
        let next = generate_token();
        self.shared.replace_token(next.clone());
        next
    }

    /// Replaces the active token with `new_token` and disconnects existing WS clients.
    pub fn reset_token_with(&self, new_token: String) {
        self.shared.replace_token(new_token);
    }

    fn matches_config(&self, port: u16, token: &str) -> bool {
        self.addr.port() == port && self.shared.verify_token(token)
    }

    /// Cancels the listener and all active connection tasks so every [`TelemetryLease`] drops.
    pub fn stop(&mut self) {
        let _ = self.shared.shutdown_tx.send(true);
        if let Some(abort) = self.listener_abort.take() {
            abort.abort();
        }
        self.shared.abort_all_clients();
    }
}

impl Drop for CompanionGateway {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the process-wide companion gateway on the current tokio runtime (`127.0.0.1:<port>`).
pub fn start(port: u16, token: String) -> io::Result<SocketAddr> {
    let handle = tokio::runtime::Handle::try_current().map_err(|e| {
        io::Error::new(
            io::ErrorKind::Other,
            format!("no active tokio runtime for companion gateway: {e}"),
        )
    })?;
    start_with_handle(&handle, port, token)
}

/// Starts (or updates) the process-wide companion gateway on `handle` (`127.0.0.1:<port>`).
pub fn start_with_handle(
    handle: &tokio::runtime::Handle,
    port: u16,
    token: String,
) -> io::Result<SocketAddr> {
    let mut guard = global_gateway_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref existing) = *guard {
        if port != 0 && existing.matches_config(port, &token) {
            GATEWAY_RUNNING.store(true, Ordering::Release);
            return Ok(existing.bound_addr());
        }
    }
    if let Some(mut old) = guard.take() {
        GATEWAY_RUNNING.store(false, Ordering::Release);
        old.stop();
        audio_viz::set_companion_viz_lease(false);
    }
    let gw = CompanionGateway::start_with_handle(handle, port, token)?;
    let addr = gw.bound_addr();
    *guard = Some(gw);
    GATEWAY_RUNNING.store(true, Ordering::Release);
    Ok(addr)
}

/// Stops the process-wide companion gateway, aborting all tasks and releasing `audio_viz`'s lease.
pub fn stop() {
    GATEWAY_RUNNING.store(false, Ordering::Release);
    if let Some(cell) = GLOBAL_GATEWAY.get() {
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut gw) = guard.take() {
            gw.stop();
        }
    }
    audio_viz::set_companion_viz_lease(false);
}

#[inline]
pub fn is_running() -> bool {
    GATEWAY_RUNNING.load(Ordering::Acquire)
}

/// Returns the bound loopback address of the process-wide companion gateway, if running.
pub fn bound_addr() -> Option<SocketAddr> {
    let cell = GLOBAL_GATEWAY.get()?;
    let guard = cell.lock().ok()?;
    guard.as_ref().map(CompanionGateway::bound_addr)
}

/// Returns the number of active WebSocket telemetry clients on the process-wide gateway.
pub fn active_client_count() -> usize {
    let Some(cell) = GLOBAL_GATEWAY.get() else {
        return 0;
    };
    cell.try_lock()
        .ok()
        .and_then(|g| g.as_ref().map(CompanionGateway::active_client_count))
        .unwrap_or(0)
}

/// Rotates the active Bearer token on the process-wide gateway and disconnects existing WS clients.
pub fn reset_token() -> Option<String> {
    let cell = GLOBAL_GATEWAY.get()?;
    let guard = cell.lock().ok()?;
    guard.as_ref().map(CompanionGateway::reset_token)
}

/// Replaces the active Bearer token on the process-wide gateway and disconnects existing WS clients.
pub fn reset_token_with(new_token: String) -> bool {
    let Some(cell) = GLOBAL_GATEWAY.get() else {
        return false;
    };
    let Ok(guard) = cell.lock() else {
        return false;
    };
    if let Some(ref gw) = *guard {
        gw.reset_token_with(new_token);
        true
    } else {
        false
    }
}

/// Constant-time byte slice equality (no early exit on differing byte values).
#[inline]
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff: usize = a.len() ^ b.len();
    let shared_len = a.len().min(b.len());
    for i in 0..shared_len {
        diff |= (a[i] ^ b[i]) as usize;
    }
    std::hint::black_box(diff) == 0
}

fn is_valid_optional_port(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    let Some(port_str) = rest.strip_prefix(':') else {
        return false;
    };
    !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok()
}

fn host_allowed(host: Option<&str>, duplicate: bool) -> bool {
    if duplicate {
        return false;
    }
    let Some(raw) = host.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    for allowed in ["127.0.0.1", "localhost", "[::1]"] {
        if let Some(rest) = lower.strip_prefix(allowed) {
            return is_valid_optional_port(rest);
        }
    }
    false
}

fn origin_allowed(origin: Option<&str>, duplicate: bool) -> bool {
    if duplicate {
        return false;
    }
    let Some(raw) = origin else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["http://127.0.0.1", "http://localhost"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return is_valid_optional_port(rest);
        }
    }
    false
}

fn extract_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn token_authorized(
    headers: &HashMap<String, String>,
    query: Option<&str>,
    shared: &GatewayShared,
) -> bool {
    if let Some(auth) = headers.get("authorization") {
        if auth.len() > 7 && auth[..7].eq_ignore_ascii_case("bearer ") {
            if shared.verify_token(auth[7..].trim()) {
                return true;
            }
        }
    }
    if let Some(q) = query {
        if let Some(tok) = extract_query_param(q, "token") {
            if shared.verify_token(tok.trim()) {
                return true;
            }
        }
    }
    false
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    let mut head = String::with_capacity(384);
    let _ = write!(
        &mut head,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{SECURITY_HEADERS_BLOCK}",
        body.len()
    );
    for (k, v) in extra_headers {
        let _ = write!(&mut head, "{k}: {v}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn read_http_head(stream: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    tokio::time::timeout(HTTP_HEADER_READ_TIMEOUT, read_http_head_inner(stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "http header read timed out"))?
}

async fn read_http_head_inner(stream: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "eof before http header end",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head_end = pos + 4;
            let leftover = buf.split_off(head_end);
            let head = String::from_utf8_lossy(&buf).into_owned();
            return Ok((head, leftover));
        }
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "http headers too large",
            ));
        }
    }
}

async fn handle_connection(mut stream: TcpStream, shared: Arc<GatewayShared>) -> io::Result<()> {
    let (raw, leftover) = read_http_head(&mut stream).await?;
    let mut lines = raw.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut dup_host = false;
    let mut dup_origin = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "host" && headers.contains_key("host") {
                dup_host = true;
            }
            if key == "origin" && headers.contains_key("origin") {
                dup_origin = true;
            }
            headers.insert(key, val);
        }
    }

    if !host_allowed(headers.get("host").map(String::as_str), dup_host) {
        return write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            &[],
            b"forbidden host",
        )
        .await;
    }

    if !origin_allowed(headers.get("origin").map(String::as_str), dup_origin) {
        return write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            &[],
            b"forbidden origin",
        )
        .await;
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };

    if !token_authorized(&headers, query, &shared) {
        return write_http_response(
            &mut stream,
            "401 Unauthorized",
            "text/plain; charset=utf-8",
            &[("WWW-Authenticate", "Bearer")],
            b"unauthorized",
        )
        .await;
    }

    if method == "GET" && path == "/api/v1/status" {
        let body = build_status_json();
        return write_http_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            body.as_bytes(),
        )
        .await;
    }

    if method == "GET" && path == "/api/v1/clock" {
        let body = build_clock_json();
        return write_http_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            body.as_bytes(),
        )
        .await;
    }

    if method == "GET" && path == "/ws" {
        if shared.leases.active_count() >= MAX_WS_CLIENTS {
            return write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "text/plain; charset=utf-8",
                &[],
                b"too many websocket clients",
            )
            .await;
        }
        let is_ws_upgrade = headers
            .get("upgrade")
            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
        let Some(ws_key) = headers
            .get("sec-websocket-key")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        else {
            return write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                &[],
                b"missing Sec-WebSocket-Key",
            )
            .await;
        };
        if !is_ws_upgrade {
            return write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                &[],
                b"missing Upgrade: websocket header",
            )
            .await;
        }
        let accept = compute_ws_accept(ws_key);
        let handshake = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{SECURITY_HEADERS_BLOCK}\r\n"
        );
        stream.write_all(handshake.as_bytes()).await?;
        stream.flush().await?;
        let _ = stream.set_nodelay(true);
        return run_ws_session(stream, shared, leftover).await;
    }

    write_http_response(
        &mut stream,
        "404 Not Found",
        "text/plain; charset=utf-8",
        &[],
        b"not found",
    )
    .await
}

fn build_status_json() -> String {
    let st = playback_status_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let shm_name = clock_shm::current_process_shm_name();
    let clock_active = clock_shm::is_shm_active();
    let (playing, paused, position_ms, duration_ms) = if let Some(clk) = clock_shm::latest_snapshot()
    {
        if clk.is_active_track() {
            let now = clock_shm::query_qpc();
            (
                clk.is_playing(),
                clk.is_paused(),
                clk.position_ms_at_qpc(now),
                (clk.duration_us.max(0) as f64) / 1000.0,
            )
        } else {
            (st.playing, st.paused, st.position_ms, st.duration_ms)
        }
    } else {
        (st.playing, st.paused, st.position_ms, st.duration_ms)
    };
    serde_json::json!({
        "title": st.title,
        "artist": st.artist,
        "album": st.album,
        "playing": playing,
        "paused": paused,
        "position_ms": position_ms,
        "duration_ms": duration_ms,
        "backend": st.backend,
        "shm_name": shm_name,
        "clock_active": clock_active,
    })
    .to_string()
}

fn build_clock_json() -> String {
    let shm_name = clock_shm::current_process_shm_name();
    let dsp_latency_ms = clock_shm::extra_dsp_latency_sec() * 1000.0;
    let snap = clock_shm::latest_snapshot().unwrap_or_else(|| clock_shm::ClockSnapshot {
        qpc_freq: clock_shm::query_qpc_freq(),
        ..clock_shm::ClockSnapshot::default()
    });
    serde_json::json!({
        "shm_name": shm_name,
        "qpc_freq": snap.qpc_freq,
        "anchor_qpc": snap.anchor_qpc,
        "anchor_pos_ms": (snap.anchor_pos_us.max(0) as f64) / 1000.0,
        "acoustic_latency_ms": (snap.acoustic_latency_us.max(0) as f64) / 1000.0,
        "dsp_latency_ms": dsp_latency_ms,
        "playing": snap.is_playing(),
        "paused": snap.is_paused(),
    })
    .to_string()
}

#[inline]
fn sample_playback_timing_no_alloc() -> (u16, f64, f64) {
    if let Some(clk) = clock_shm::latest_snapshot() {
        if clk.is_active_track() {
            let now = clock_shm::query_qpc();
            let mut flags = TELEMETRY_FLAG_ACTIVE_TRACK;
            if (clk.flags & CLOCK_FLAG_PLAYING) != 0 {
                flags |= TELEMETRY_FLAG_PLAYING;
            }
            if (clk.flags & CLOCK_FLAG_PAUSED) != 0 {
                flags |= TELEMETRY_FLAG_PAUSED;
            }
            return (
                flags,
                clk.position_ms_at_qpc(now),
                (clk.duration_us.max(0) as f64) / 1000.0,
            );
        }
    }
    if let Ok(t) = playback_timing_cell().try_read() {
        (t.flags, t.position_ms, t.duration_ms)
    } else {
        (0, 0.0, 0.0)
    }
}

enum ParsedWsFrame {
    Incomplete,
    Frame { opcode: u8, payload: Vec<u8> },
    Invalid,
}

/// Parses one masked client-to-server RFC 6455 frame from `buf`, draining consumed bytes.
fn try_parse_client_ws_frame(buf: &mut Vec<u8>) -> ParsedWsFrame {
    if buf.len() < 2 {
        return ParsedWsFrame::Incomplete;
    }
    let opcode = buf[0] & 0x0F;
    let masked = (buf[1] & 0x80) != 0;
    if !masked {
        return ParsedWsFrame::Invalid;
    }
    let len7 = buf[1] & 0x7F;
    let (payload_len, header_len) = if len7 < 126 {
        (len7 as usize, 2usize)
    } else if len7 == 126 {
        if buf.len() < 4 {
            return ParsedWsFrame::Incomplete;
        }
        (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4usize)
    } else {
        if buf.len() < 10 {
            return ParsedWsFrame::Incomplete;
        }
        let n = u64::from_be_bytes([
            buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
        ]);
        if n > MAX_WS_CLIENT_PAYLOAD_BYTES as u64 {
            return ParsedWsFrame::Invalid;
        }
        (n as usize, 10usize)
    };
    if payload_len > MAX_WS_CLIENT_PAYLOAD_BYTES {
        return ParsedWsFrame::Invalid;
    }
    let total_len = header_len + 4 + payload_len;
    if buf.len() < total_len {
        return ParsedWsFrame::Incomplete;
    }
    let mask_key = [
        buf[header_len],
        buf[header_len + 1],
        buf[header_len + 2],
        buf[header_len + 3],
    ];
    let mut payload = buf[header_len + 4..total_len].to_vec();
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask_key[i & 3];
    }
    buf.drain(..total_len);
    ParsedWsFrame::Frame { opcode, payload }
}

async fn write_control_frame(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    opcode: u8,
    payload: &[u8],
) -> io::Result<()> {
    let capped = payload.len().min(125);
    let mut frame = [0u8; 2 + 125];
    frame[0] = 0x80 | (opcode & 0x0F);
    frame[1] = capped as u8;
    if capped > 0 {
        frame[2..2 + capped].copy_from_slice(&payload[..capped]);
    }
    tokio::time::timeout(WS_WRITE_TIMEOUT, writer.write_all(&frame[..2 + capped]))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ws control write timed out"))?
}

async fn run_ws_session(
    stream: TcpStream,
    shared: Arc<GatewayShared>,
    leftover: Vec<u8>,
) -> io::Result<()> {
    let _lease = shared.leases.acquire();
    let mut shutdown_rx = shared.shutdown_tx.subscribe();
    let mut token_gen_rx = shared.token_gen_tx.subscribe();
    let (mut reader, mut writer) = stream.into_split();

    let mut inbound = Vec::with_capacity(leftover.len().max(512));
    inbound.extend_from_slice(&leftover);
    let mut read_scratch = [0u8; 512];

    // Pre-allocated stack wire buffer: FIN=1 opcode=0x2, unmasked len=126, 16-bit BE len=256.
    let mut wire = [0u8; 4 + COMPANION_FRAME_BYTES];
    wire[0] = 0x82;
    wire[1] = 0x7E;
    wire[2] = 0x01;
    wire[3] = 0x00;

    let mut ticker = tokio::time::interval(TELEMETRY_TICK_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        // Drain any complete pipelined frames already buffered before awaiting socket read.
        let mut should_close = false;
        loop {
            match try_parse_client_ws_frame(&mut inbound) {
                ParsedWsFrame::Incomplete => break,
                ParsedWsFrame::Invalid => {
                    let _ = write_control_frame(&mut writer, 0x8, &1002u16.to_be_bytes()).await;
                    should_close = true;
                    break;
                }
                ParsedWsFrame::Frame { opcode, payload } => match opcode {
                    0x8 => {
                        let _ = write_control_frame(&mut writer, 0x8, &[]).await;
                        should_close = true;
                        break;
                    }
                    0x9 => {
                        if write_control_frame(&mut writer, 0xA, &payload)
                            .await
                            .is_err()
                        {
                            should_close = true;
                            break;
                        }
                    }
                    _ => {}
                },
            }
        }
        if should_close {
            break;
        }

        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = write_control_frame(&mut writer, 0x8, &1001u16.to_be_bytes()).await;
                    break;
                }
            }
            changed = token_gen_rx.changed() => {
                if changed.is_err() || *token_gen_rx.borrow() > 0 {
                    let _ = write_control_frame(&mut writer, 0x8, &1008u16.to_be_bytes()).await;
                    break;
                }
            }
            _ = ticker.tick() => {
                let (flags, position_ms, duration_ms) = sample_playback_timing_no_alloc();
                let (spectrum, waveform, rms_db, peak_l, peak_r, bpm, beat_phase, kiai) =
                    audio_viz::latest_viz_telemetry_snapshot();
                let seq = shared.frame_seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                let sample = TelemetrySample {
                    flags,
                    seq,
                    position_ms,
                    duration_ms,
                    bpm,
                    beat_phase,
                    kiai,
                    rms_db,
                    peak_l,
                    peak_r,
                    spectrum,
                    waveform,
                };
                let payload_buf: &mut [u8; COMPANION_FRAME_BYTES] =
                    (&mut wire[4..]).try_into().expect("256-byte wire payload slice");
                encode_telemetry_frame(&sample, payload_buf);
                let write_res =
                    tokio::time::timeout(WS_WRITE_TIMEOUT, writer.write_all(&wire)).await;
                if !matches!(write_res, Ok(Ok(()))) {
                    break;
                }
            }
            read_res = reader.read(&mut read_scratch) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if inbound.len().saturating_add(n) > MAX_WS_CLIENT_PAYLOAD_BYTES + 16 {
                            let _ = write_control_frame(&mut writer, 0x8, &1009u16.to_be_bytes()).await;
                            break;
                        }
                        inbound.extend_from_slice(&read_scratch[..n]);
                    }
                }
            }
        }
    }

    drop(_lease);
    Ok(())
}

/// Computes RFC 6455 `Sec-WebSocket-Accept = base64(SHA-1(client_key + GUID))`.
pub fn compute_ws_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&input);
    B64.encode(digest)
}

/// Minimal pure-Rust RFC 3174 SHA-1 used exclusively for RFC 6455 WebSocket handshake framing.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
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

/// Returns the expected `Content-Security-Policy` header value emitted by the gateway.
#[cfg(test)]
pub(crate) fn expected_csp_header() -> &'static str {
    SECURITY_CSP
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    async fn http_raw(addr: SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).await.expect("connect");
        s.write_all(req.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf))
            .await
            .expect("http read timeout")
            .expect("http read");
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn wait_for_flag(flag: &AtomicBool, expected: bool) {
        for _ in 0..100 {
            if flag.load(Ordering::Acquire) == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "timed out waiting for flag == {expected} (actual={})",
            flag.load(Ordering::Acquire)
        );
    }

    async fn read_http_headers_and_leftover(stream: &mut TcpStream) -> (String, Vec<u8>) {
        let mut buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 256];
        loop {
            let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut tmp))
                .await
                .expect("handshake timeout")
                .expect("handshake read");
            assert!(n > 0, "eof during ws handshake");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let leftover = buf.split_off(pos + 4);
                return (String::from_utf8_lossy(&buf).into_owned(), leftover);
            }
        }
    }

    #[test]
    fn default_gateway_is_stopped_and_idle() {
        stop();
        assert!(!is_running());
        assert!(bound_addr().is_none());
        assert_eq!(active_client_count(), 0);
        assert!(!audio_viz::is_companion_viz_lease_active());
    }

    #[test]
    fn rfc6455_accept_and_token_generation_and_dpapi_roundtrip() {
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let t1 = generate_token();
        let t2 = generate_token();
        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert_ne!(t1, t2);
        assert!(t1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        let masked = mask_token(&t1);
        assert!(!masked.contains(&t1));
        assert!(masked.starts_with(&t1[..4]));
        assert!(masked.ends_with(&t1[60..]));

        #[cfg(target_os = "windows")]
        {
            let enc = protect_token(&t1).expect("dpapi protect");
            assert!(!enc.contains(&t1));
            let dec = unprotect_token(&enc).expect("dpapi unprotect");
            assert_eq!(dec, t1);
        }
    }

    #[test]
    fn telemetry_frame_encode_decode_roundtrip_is_256_bytes() {
        let mut sample = TelemetrySample {
            flags: TELEMETRY_FLAG_ACTIVE_TRACK | TELEMETRY_FLAG_PLAYING,
            seq: 123_456_789,
            position_ms: 42_125.5,
            duration_ms: 215_000.0,
            bpm: 128.25,
            beat_phase: 0.75,
            kiai: 0.9,
            rms_db: -14.25,
            peak_l: 0.82,
            peak_r: 0.79,
            spectrum: [0.0; 32],
            waveform: [0.0; 14],
        };
        for i in 0..32 {
            sample.spectrum[i] = (i as f32) / 31.0;
        }
        for i in 0..14 {
            sample.waveform[i] = ((i as f32) / 6.5) - 1.0;
        }
        let mut buf = [0u8; COMPANION_FRAME_BYTES];
        assert_eq!(buf.len(), 256);
        encode_telemetry_frame(&sample, &mut buf);
        assert_eq!(&buf[0..4], b"AMLK");
        assert_eq!(u16::from_le_bytes([buf[4], buf[5]]), 1);
        let decoded = decode_telemetry_frame(&buf).expect("decode telemetry frame");
        assert_eq!(decoded, sample);

        buf[0] = b'X';
        assert!(decode_telemetry_frame(&buf).is_err());
    }

    #[test]
    fn host_and_origin_validation_enforces_exact_boundaries() {
        assert!(host_allowed(Some("127.0.0.1"), false));
        assert!(host_allowed(Some("127.0.0.1:17890"), false));
        assert!(host_allowed(Some("localhost"), false));
        assert!(host_allowed(Some("LOCALHOST:8080"), false));
        assert!(host_allowed(Some("[::1]:17890"), false));
        assert!(!host_allowed(None, false));
        assert!(!host_allowed(Some(""), false));
        assert!(!host_allowed(Some("127.0.0.1"), true));
        assert!(!host_allowed(Some("evil.com"), false));
        assert!(!host_allowed(Some("127.0.0.1.evil.com"), false));
        assert!(!host_allowed(Some("localhost.evil.com:17890"), false));
        assert!(!host_allowed(Some("127.0.0.1:99999"), false));

        assert!(origin_allowed(None, false));
        assert!(origin_allowed(Some("http://127.0.0.1"), false));
        assert!(origin_allowed(Some("http://127.0.0.1:17890"), false));
        assert!(origin_allowed(Some("http://localhost:3000"), false));
        assert!(!origin_allowed(Some("http://127.0.0.1"), true));
        assert!(!origin_allowed(Some("null"), false));
        assert!(!origin_allowed(Some(""), false));
        assert!(!origin_allowed(Some("https://evil.com"), false));
        assert!(!origin_allowed(Some("http://127.0.0.1.evil.com"), false));
        assert!(!origin_allowed(Some("http://localhost/path"), false));
        assert!(!origin_allowed(Some("https://127.0.0.1:17890"), false));
    }

    #[test]
    fn companion_viz_lease_preserves_user_visualizer_subscription() {
        let prev = audio_viz::viz_sub_mode();
        audio_viz::set_companion_viz_lease(false);
        audio_viz::set_viz_sub_mode(audio_viz::VizSubMode::Off);
        assert!(!audio_viz::is_viz_subscribed());

        audio_viz::set_companion_viz_lease(true);
        assert!(audio_viz::is_viz_subscribed());
        assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::FullVisualizer);

        audio_viz::set_viz_sub_mode(audio_viz::VizSubMode::MiniBars5);
        audio_viz::set_companion_viz_lease(false);
        assert!(audio_viz::is_viz_subscribed());
        assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::MiniBars5);

        audio_viz::set_viz_sub_mode(audio_viz::VizSubMode::Off);
        assert!(!audio_viz::is_viz_subscribed());
        audio_viz::set_viz_sub_mode(prev);
    }

    #[tokio::test]
    async fn http_auth_security_headers_and_token_reset() {
        let tok = generate_token();
        let gw = CompanionGateway::start_with_lease_callback(
            &tokio::runtime::Handle::current(),
            0,
            tok.clone(),
            |_| {},
        )
        .expect("start gateway");
        let addr = gw.bound_addr();
        let host = format!("127.0.0.1:{}", addr.port());

        // Valid Bearer token -> 200 JSON + all required security headers.
        let r_ok = http_raw(
            addr,
            &format!(
                "GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {tok}\r\n\r\n"
            ),
        )
        .await;
        assert!(r_ok.starts_with("HTTP/1.1 200 OK"), "{r_ok}");
        assert!(r_ok.contains("X-Content-Type-Options: nosniff"), "{r_ok}");
        assert!(
            r_ok.contains(&format!("Content-Security-Policy: {}", expected_csp_header())),
            "{r_ok}"
        );
        assert!(r_ok.contains("Cache-Control: no-store"), "{r_ok}");
        assert!(r_ok.contains("Referrer-Policy: no-referrer"), "{r_ok}");
        let body = r_ok.split_once("\r\n\r\n").expect("body split").1;
        let parsed: serde_json::Value = serde_json::from_str(body).expect("valid status json");
        assert!(parsed.get("shm_name").and_then(|v| v.as_str()).is_some());

        // /api/v1/clock -> 200 JSON.
        let r_clk = http_raw(
            addr,
            &format!("GET /api/v1/clock?token={tok} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        )
        .await;
        assert!(r_clk.starts_with("HTTP/1.1 200 OK"), "{r_clk}");
        let clk_body = r_clk.split_once("\r\n\r\n").expect("clock split").1;
        let clk_json: serde_json::Value = serde_json::from_str(clk_body).expect("valid clock json");
        assert!(clk_json.get("qpc_freq").and_then(|v| v.as_i64()).unwrap_or(0) > 0);

        // Missing & wrong token -> 401.
        let r_no_tok = http_raw(addr, &format!("GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
        assert!(r_no_tok.starts_with("HTTP/1.1 401"), "{r_no_tok}");
        let r_bad_tok = http_raw(
            addr,
            &format!("GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer wrong\r\n\r\n"),
        )
        .await;
        assert!(r_bad_tok.starts_with("HTTP/1.1 401"), "{r_bad_tok}");

        // Bad Host -> 403.
        let r_bad_host = http_raw(
            addr,
            &format!("GET /api/v1/status HTTP/1.1\r\nHost: evil.com\r\nAuthorization: Bearer {tok}\r\n\r\n"),
        )
        .await;
        assert!(r_bad_host.starts_with("HTTP/1.1 403"), "{r_bad_host}");

        // Bad Origin -> 403.
        let r_bad_origin = http_raw(
            addr,
            &format!(
                "GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nOrigin: https://evil.com\r\nAuthorization: Bearer {tok}\r\n\r\n"
            ),
        )
        .await;
        assert!(r_bad_origin.starts_with("HTTP/1.1 403"), "{r_bad_origin}");

        // reset_token() invalidates old token (401) and accepts new token (200).
        let new_tok = gw.reset_token();
        assert_ne!(new_tok, tok);
        let r_old = http_raw(
            addr,
            &format!("GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {tok}\r\n\r\n"),
        )
        .await;
        assert!(r_old.starts_with("HTTP/1.1 401"), "{r_old}");
        let r_new = http_raw(
            addr,
            &format!("GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {new_tok}\r\n\r\n"),
        )
        .await;
        assert!(r_new.starts_with("HTTP/1.1 200 OK"), "{r_new}");
    }

    #[tokio::test]
    async fn ws_upgrade_acquires_lease_streams_256b_binary_and_releases_on_close() {
        let lease_active = Arc::new(AtomicBool::new(false));
        let lease_cb = Arc::clone(&lease_active);
        let tok = generate_token();
        let mut gw = CompanionGateway::start_with_lease_callback(
            &tokio::runtime::Handle::current(),
            0,
            tok.clone(),
            move |active| {
                lease_cb.store(active, Ordering::Release);
            },
        )
        .expect("start gateway");
        let addr = gw.bound_addr();
        let host = format!("127.0.0.1:{}", addr.port());

        // Unauthorized WS upgrade -> 401.
        let r401 = http_raw(
            addr,
            &format!(
                "GET /ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            ),
        )
        .await;
        assert!(r401.starts_with("HTTP/1.1 401"), "{r401}");
        assert!(!lease_active.load(Ordering::Acquire));

        // Authorized WS upgrade -> 101 + lease active + 256-byte binary frame.
        let mut ws = TcpStream::connect(addr).await.expect("connect ws");
        let upgrade_req = format!(
            "GET /ws?token={tok} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        ws.write_all(upgrade_req.as_bytes()).await.expect("send upgrade");
        let (head, mut buf) = read_http_headers_and_leftover(&mut ws).await;
        assert!(head.starts_with("HTTP/1.1 101 Switching Protocols"), "{head}");
        assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{head}");

        wait_for_flag(&lease_active, true).await;
        assert_eq!(gw.active_client_count(), 1);

        let needed = 4 + COMPANION_FRAME_BYTES;
        while buf.len() < needed {
            let mut tmp = [0u8; 512];
            let n = tokio::time::timeout(Duration::from_secs(2), ws.read(&mut tmp))
                .await
                .expect("ws frame timeout")
                .expect("ws frame read");
            assert!(n > 0, "ws closed before sending telemetry frame");
            buf.extend_from_slice(&tmp[..n]);
        }
        assert_eq!(&buf[0..4], &[0x82, 0x7E, 0x01, 0x00]);
        let payload: [u8; COMPANION_FRAME_BYTES] = buf[4..needed].try_into().unwrap();
        assert_eq!(&payload[0..4], b"AMLK");
        let decoded = decode_telemetry_frame(&payload).expect("decode live telemetry frame");
        assert!(decoded.seq >= 1);

        // Send a masked Ping and verify Pong (0x8A) carrying "hi" comes back between 60Hz frames.
        let ping_frame = [0x89u8, 0x82, 0x11, 0x22, 0x33, 0x44, b'h' ^ 0x11, b'i' ^ 0x22];
        ws.write_all(&ping_frame).await.expect("send ping");
        let mut cursor = needed;
        let mut saw_pong = false;
        let pong_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < pong_deadline && !saw_pong {
            if buf.len() - cursor >= 2 {
                let op = buf[cursor] & 0x0F;
                let len7 = buf[cursor + 1] & 0x7F;
                let (plen, hlen) = if len7 < 126 {
                    (len7 as usize, 2usize)
                } else if len7 == 126 && buf.len() - cursor >= 4 {
                    (u16::from_be_bytes([buf[cursor + 2], buf[cursor + 3]]) as usize, 4usize)
                } else {
                    (usize::MAX, 4usize)
                };
                if plen != usize::MAX && buf.len() - cursor >= hlen + plen {
                    if op == 0xA && &buf[cursor + hlen..cursor + hlen + plen] == b"hi" {
                        saw_pong = true;
                        break;
                    }
                    cursor += hlen + plen;
                    continue;
                }
            }
            let mut tmp = [0u8; 512];
            let n = tokio::time::timeout(Duration::from_secs(1), ws.read(&mut tmp))
                .await
                .expect("pong timeout")
                .expect("pong read");
            assert!(n > 0, "ws closed before pong");
            buf.extend_from_slice(&tmp[..n]);
        }
        assert!(saw_pong, "expected Pong (0xA) echo for Ping");

        // Close socket -> lease MUST drop back to false.
        drop(ws);
        wait_for_flag(&lease_active, false).await;
        assert_eq!(gw.active_client_count(), 0);

        // Open a second WS, then call reset_token() and verify it disconnects & drops lease.
        let mut ws2 = TcpStream::connect(addr).await.expect("connect ws2");
        ws2.write_all(upgrade_req.as_bytes()).await.expect("send upgrade2");
        let (head2, _) = read_http_headers_and_leftover(&mut ws2).await;
        assert!(head2.starts_with("HTTP/1.1 101"), "{head2}");
        wait_for_flag(&lease_active, true).await;

        let _ = gw.reset_token();
        wait_for_flag(&lease_active, false).await;
        drop(ws2);

        gw.stop();
        assert_eq!(gw.active_client_count(), 0);
    }

    #[tokio::test]
    async fn global_gateway_start_stop_updates_bound_addr_and_status() {
        stop();
        assert!(!is_running());
        assert!(bound_addr().is_none());

        let tok = generate_token();
        let addr = start(0, tok.clone()).expect("start global");
        assert!(is_running());
        assert_eq!(bound_addr(), Some(addr));

        publish_playback_if_running("Song A", "Artist B", "Album C", true, false, 12.5, 200.0, "native");
        let r = http_raw(
            addr,
            &format!(
                "GET /api/v1/status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {tok}\r\n\r\n",
                addr.port()
            ),
        )
        .await;
        assert!(r.contains("\"title\":\"Song A\""), "{r}");
        assert!(r.contains("\"artist\":\"Artist B\""), "{r}");

        stop();
        assert!(!is_running());
        assert!(bound_addr().is_none());
        assert!(!audio_viz::is_companion_viz_lease_active());
    }
}
