#![cfg(target_os = "windows")]

use crate::am_agent::AgentTrackInput;
use crate::audio_viz::{self, StreamAudioSpecs, WM_APP_AUDIO_WAKE};
use crate::backends::{
    hot_disable_shuffle, hot_enable_shuffle, RepeatMode, ResolvedAudioStream,
};
use crate::smtc::SmtcState;
use crate::sync_guard::{LockFault, TrackedMutex};
use once_cell::sync::Lazy;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    eConsole, eMultimedia, eRender, IAudioClient, IAudioClock, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFShutdown, MFStartup, MFAudioFormat_Float, MFSTARTUP_FULL, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_PD_DURATION, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::Win32::System::Variant::VT_I8;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

mod bitperfect;
pub use bitperfect::{
    bitperfect_status_text, is_enabled as is_bitperfect_enabled,
    set_enabled as set_bitperfect_enabled,
};

const WAVE_FORMAT_EXTENSIBLE_TAG: u32 = 0xFFFE;
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const GUID_NULL: GUID = GUID::zeroed();
const TICKS_PER_SEC: f64 = 10_000_000.0;
const MF_SOURCE_READERF_ERROR: u32 = 0x0000_0001;
const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x0000_0002;
const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x0000_0020;
const MF_SOURCE_READERF_STREAMTICK: u32 = 0x0000_0100;

fn stream_http_client() -> std::sync::Arc<reqwest::Client> {
    crate::http_client::cdn_media()
}

static WAKE_HWND: AtomicUsize = AtomicUsize::new(0);
static NATIVE_STATE_SEQ: AtomicU64 = AtomicU64::new(0);
static NATIVE_ACTIVE: AtomicBool = AtomicBool::new(false);
static NATIVE_PAUSED: AtomicBool = AtomicBool::new(false);
static PENDING_SEEK_ARMED: AtomicBool = AtomicBool::new(false);
static PLAY_SESSION_GEN: AtomicU64 = AtomicU64::new(0);
static MIN_VALID_DOWNLOAD_SESSION_GEN: AtomicU64 = AtomicU64::new(0);

type AutoAdvanceCb = Arc<dyn Fn(String, usize, AgentTrackInput) + Send + Sync>;
pub type AutoAdvanceGenCb = Arc<dyn Fn(String, usize, AgentTrackInput, u64) + Send + Sync>;

enum AutoAdvanceDispatch {
    WithGen(AutoAdvanceGenCb, String, usize, AgentTrackInput, u64),
    Legacy(AutoAdvanceCb, String, usize, AgentTrackInput),
}

impl AutoAdvanceDispatch {
    fn invoke(self) {
        match self {
            Self::WithGen(cb, tag, idx, tr, gen) => cb(tag, idx, tr, gen),
            Self::Legacy(cb, tag, idx, tr) => cb(tag, idx, tr),
        }
    }
}

#[inline]
fn track_matches_same(a: &AgentTrackInput, b: &AgentTrackInput) -> bool {
    (!a.id.is_empty() && a.id == b.id)
        || (!a.name.is_empty() && a.name == b.name && a.artist_name == b.artist_name)
}

/// Resolves the live queue index when an async `jump_index` stream resolution completes.
/// If `set_shuffle` or `insert_next_in_queue` reordered `g.queue` (`g.queue_order_rev` changed)
/// while the URL was resolving, preserves `g.queue_index` when it already points at the resolved
/// track or re-locates the resolved track by ID/title+artist instead of corrupting `g.queue_index`
/// with a stale pre-shuffle index.
fn resolve_live_jump_index_locked(
    g: &PlayerShared,
    jump_index: usize,
    expected_gen: Option<u64>,
) -> usize {
    if g.queue.is_empty() {
        return 0;
    }
    let max_idx = g.queue.len() - 1;
    if let Some((jump_gen, saved_order_rev, ref target)) = g.in_flight_jump {
        if expected_gen.is_none_or(|eg| eg == jump_gen) && saved_order_rev != g.queue_order_rev {
            if g.queue
                .get(g.queue_index)
                .is_some_and(|cur| track_matches_same(cur, target))
            {
                return g.queue_index.min(max_idx);
            }
            if let Some(found) = g.queue.iter().position(|t| track_matches_same(t, target)) {
                return found;
            }
            return g.queue_index.min(max_idx);
        }
    }
    jump_index.min(max_idx)
}

fn build_auto_advance_dispatch_locked(
    g: &mut PlayerShared,
    tag: String,
    idx: usize,
    tr: AgentTrackInput,
    next_gen: u64,
) -> Option<AutoAdvanceDispatch> {
    g.in_flight_jump = Some((next_gen, g.queue_order_rev, tr.clone()));
    if let Some(cb) = g.auto_advance_gen_cb.clone() {
        Some(AutoAdvanceDispatch::WithGen(cb, tag, idx, tr, next_gen))
    } else {
        g.auto_advance_cb
            .clone()
            .map(|cb| AutoAdvanceDispatch::Legacy(cb, tag, idx, tr))
    }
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

#[derive(Clone)]
enum ActiveSourceSpec {
    LocalFile {
        path: PathBuf,
        stream: ResolvedAudioStream,
        cached_header: (u64, Vec<u8>, usize),
    },
    RangeStream {
        stream: ResolvedAudioStream,
        /// Persistent keyed stream-cache key for progressive write-through (NetEase / QQ).
        write_through_key: Option<u64>,
    },
}

struct PlayerShared {
    active: bool,
    paused: bool,
    switching_track: bool,
    resuming_audio_clock: bool,
    awaiting_pause_settle: bool,
    worker_alive: bool,
    repeat_mode: RepeatMode,
    shuffle: bool,
    stop_after_current: bool,
    backend_tag: String,
    queue: Vec<AgentTrackInput>,
    original_queue: Vec<AgentTrackInput>,
    queue_index: usize,
    queue_order_rev: u64,
    in_flight_jump: Option<(u64, u64, AgentTrackInput)>,
    volume: f64,
    position_sec: f64,
    duration_sec: f64,
    timeline_epoch: i64,
    audio_quality: Option<String>,
    stream_specs: Option<StreamAudioSpecs>,
    pending_seek_sec: Option<f64>,
    anchor_instant: Option<Instant>,
    last_updated: Instant,
    active_source: Option<ActiveSourceSpec>,
    auto_advance_cb: Option<AutoAdvanceCb>,
    auto_advance_gen_cb: Option<AutoAdvanceGenCb>,
    worker_stop: Option<Arc<AtomicBool>>,
    worker_join: Option<JoinHandle<()>>,
    proxy_stop: Option<(Arc<AtomicBool>, tokio::sync::watch::Sender<bool>)>,
    proxy_join: Option<JoinHandle<()>>,
}

impl Default for PlayerShared {
    fn default() -> Self {
        Self {
            active: false,
            paused: false,
            switching_track: false,
            resuming_audio_clock: false,
            awaiting_pause_settle: false,
            worker_alive: false,
            repeat_mode: RepeatMode::Off,
            shuffle: false,
            stop_after_current: false,
            backend_tag: "netease".to_string(),
            queue: Vec::new(),
            original_queue: Vec::new(),
            queue_index: 0,
            queue_order_rev: 0,
            in_flight_jump: None,
            volume: 0.85,
            position_sec: 0.0,
            duration_sec: 0.0,
            timeline_epoch: 1,
            audio_quality: None,
            stream_specs: None,
            pending_seek_sec: None,
            anchor_instant: None,
            last_updated: Instant::now(),
            active_source: None,
            auto_advance_cb: None,
            auto_advance_gen_cb: None,
            worker_stop: None,
            worker_join: None,
            proxy_stop: None,
            proxy_join: None,
        }
    }
}

#[inline]
fn set_paused_locked(g: &mut PlayerShared, paused: bool) {
    g.paused = paused;
    NATIVE_PAUSED.store(paused, Ordering::Release);
    if paused {
        g.resuming_audio_clock = false;
        g.anchor_instant = None;
    } else {
        g.awaiting_pause_settle = false;
    }
}

#[inline]
fn set_pending_seek_locked(g: &mut PlayerShared, seek: Option<f64>) {
    g.pending_seek_sec = seek;
    PENDING_SEEK_ARMED.store(seek.is_some(), Ordering::Release);
}

fn stop_range_proxy_locked(g: &mut PlayerShared) -> Option<JoinHandle<()>> {
    if let Some((flag, tx)) = g.proxy_stop.take() {
        flag.store(true, Ordering::Release);
        let _ = tx.send(true);
    }
    g.proxy_join.take()
}

const PLAYER_LOCK_TIMEOUT: Duration = Duration::from_secs(4);
const PLAYER_STOP_TIMEOUT: Duration = Duration::from_millis(400);
const PLAYER_QUICK_LOCK_TIMEOUT: Duration = Duration::from_millis(150);

struct UiPlaybackCache {
    rev: u64,
    state: SmtcState,
}

struct UiQueueCache {
    rev: u64,
    active: bool,
    queue: Vec<AgentTrackInput>,
    queue_index: usize,
}

static PLAYER: Lazy<TrackedMutex<PlayerShared>> =
    Lazy::new(|| TrackedMutex::new("native_player::PLAYER", PlayerShared::default()));
static PLAYER_WAKE: Lazy<(Mutex<(u64, usize)>, Condvar)> =
    Lazy::new(|| (Mutex::new((0, 0)), Condvar::new()));
static PLAYER_WAKE_POISON_LOGGED: AtomicBool = AtomicBool::new(false);
static ACTIVE_DOWNLOAD_ABORT: Lazy<Mutex<Option<(u64, u64, tokio::task::AbortHandle)>>> =
    Lazy::new(|| Mutex::new(None));
static ACTIVE_DOWNLOAD_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_ERROR: Lazy<RwLock<Option<String>>> = Lazy::new(|| RwLock::new(None));
static SAVED_VOLUME_BITS: AtomicU64 = AtomicU64::new(0.85_f64.to_bits());
static SNAPSHOT_REV: AtomicU64 = AtomicU64::new(0);
static QUEUE_REV: AtomicU64 = AtomicU64::new(0);
static LAST_UI_SNAPSHOT: Lazy<RwLock<UiPlaybackCache>> = Lazy::new(|| {
    RwLock::new(UiPlaybackCache {
        rev: 0,
        state: SmtcState::default(),
    })
});
static LAST_UI_QUEUE: Lazy<RwLock<UiQueueCache>> = Lazy::new(|| {
    RwLock::new(UiQueueCache {
        rev: 0,
        active: false,
        queue: Vec::new(),
        queue_index: 0,
    })
});

#[inline]
fn next_snapshot_rev() -> u64 {
    SNAPSHOT_REV.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

#[inline]
fn next_queue_rev() -> u64 {
    QUEUE_REV.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

fn snapshot_locked(g: &PlayerShared) -> SmtcState {
    if !g.active || g.queue.is_empty() {
        return SmtcState::default();
    }
    let idx = g.queue_index.min(g.queue.len() - 1);
    let tr = &g.queue[idx];
    let dur = if g.duration_sec > 0.5 {
        g.duration_sec
    } else {
        tr.duration_sec
    };
    let snap_now = Instant::now();
    let live_pos = if g.switching_track {
        0.0
    } else if !g.paused && !g.resuming_audio_clock {
        let extra = g
            .anchor_instant
            .map(|t0| {
                snap_now
                    .saturating_duration_since(t0)
                    .as_secs_f64()
                    .clamp(0.0, 0.25)
            })
            .unwrap_or(0.0);
        g.position_sec + extra
    } else {
        g.position_sec
    };
    let pos = if dur > 0.0 {
        live_pos.clamp(0.0, dur)
    } else {
        live_pos.max(0.0)
    };
    let clock_calibrated = !g.switching_track
        && !g.resuming_audio_clock
        && !(g.paused && g.awaiting_pause_settle)
        && (g.paused || g.anchor_instant.is_some());
    SmtcState {
        active: true,
        app_id: format!("AMLight.{}", g.backend_tag),
        title: tr.name.clone(),
        artist: tr.artist_name.clone(),
        album: tr.album_name.clone(),
        status: if g.paused || g.switching_track {
            "Paused".to_string()
        } else {
            "Playing".to_string()
        },
        position_sec: pos,
        duration_sec: dur,
        thumbnail_base64: None,
        artwork_url: tr.artwork_url.clone(),
        backend_mode: g.backend_tag.clone(),
        audio_quality: g.audio_quality.clone(),
        volume: Some(g.volume),
        agent_pid: None,
        adam_id: Some(tr.id.clone()),
        stream_specs: g.stream_specs.clone(),
        sampled_at: if !clock_calibrated {
            None
        } else {
            Some(snap_now)
        },
        timeline_updated_univ: g.timeline_epoch,
        position_is_calibrated: clock_calibrated,
    }
}

fn snapshot_queue_locked(g: &PlayerShared) -> (bool, Vec<AgentTrackInput>, usize) {
    (g.active, g.queue.clone(), g.queue_index)
}

fn publish_ui_snapshot(rev: u64, st: &SmtcState) {
    let mut cache = LAST_UI_SNAPSHOT
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if rev >= cache.rev {
        cache.rev = rev;
        cache.state = st.clone();
    }
}

fn publish_ui_queue(rev: u64, active: bool, queue: Vec<AgentTrackInput>, queue_index: usize) {
    let mut cache = LAST_UI_QUEUE.write().unwrap_or_else(|e| e.into_inner());
    if rev >= cache.rev {
        cache.rev = rev;
        cache.active = active;
        cache.queue = queue;
        cache.queue_index = queue_index;
    }
}

fn read_cached_ui_snapshot() -> SmtcState {
    LAST_UI_SNAPSHOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .state
        .clone()
}

fn lock_player_wake() -> std::sync::MutexGuard<'static, (u64, usize)> {
    PLAYER_WAKE.0.lock().unwrap_or_else(|e| {
        if !PLAYER_WAKE_POISON_LOGGED.swap(true, Ordering::AcqRel) {
            crate::logger::error(
                "native_player",
                "PLAYER_WAKE mutex poisoned; recovering to avoid wakeup drop or busy spin",
            );
        }
        e.into_inner()
    })
}

fn register_player_wake_event_for_gen(session_gen: u64, handle: usize) -> bool {
    let mut g = lock_player_wake();
    if PLAY_SESSION_GEN.load(Ordering::Acquire) == session_gen {
        g.1 = handle;
        true
    } else {
        false
    }
}

fn unregister_player_wake_event_if_matches(handle: usize) -> bool {
    let mut g = lock_player_wake();
    if g.1 == handle {
        g.1 = 0;
        true
    } else {
        false
    }
}

fn notify_player_worker() {
    let (_, cvar) = &*PLAYER_WAKE;
    let mut g = lock_player_wake();
    g.0 = g.0.wrapping_add(1);
    let evt = g.1;
    if evt != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(evt as *mut std::ffi::c_void));
        }
    }
    cvar.notify_all();
}

fn cancel_active_stream_download_inner() -> u64 {
    let next_gen = ACTIVE_DOWNLOAD_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let mut slot = ACTIVE_DOWNLOAD_ABORT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, handle)) = slot.take() {
        handle.abort();
    }
    next_gen
}

/// Generation-scoped download cancellation: aborts any in-flight stream download belonging to a
/// strictly older session generation (`sess_gen < min_session_gen`), while guaranteeing that an
/// older thread can NEVER cancel a newer generation's active download.
fn cancel_downloads_older_than_inner(min_session_gen: u64) -> bool {
    MIN_VALID_DOWNLOAD_SESSION_GEN.fetch_max(min_session_gen, Ordering::AcqRel);
    let mut slot = ACTIVE_DOWNLOAD_ABORT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if slot
        .as_ref()
        .is_some_and(|(_, sess_gen, _)| *sess_gen < min_session_gen)
    {
        if let Some((_, _, handle)) = slot.take() {
            handle.abort();
        }
        true
    } else {
        false
    }
}

#[inline]
fn is_download_superseded(my_dl_gen: u64, my_session_gen: u64) -> bool {
    ACTIVE_DOWNLOAD_GEN.load(Ordering::Acquire) != my_dl_gen
        || PLAY_SESSION_GEN.load(Ordering::Acquire) != my_session_gen
        || my_session_gen < MIN_VALID_DOWNLOAD_SESSION_GEN.load(Ordering::Acquire)
}

fn claim_download_gen_for_session(
    my_session_gen: u64,
    expected_session_gen: Option<u64>,
) -> Result<u64, String> {
    let mut slot = ACTIVE_DOWNLOAD_ABORT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur_sess = PLAY_SESSION_GEN.load(Ordering::Acquire);
    let min_valid = MIN_VALID_DOWNLOAD_SESSION_GEN.load(Ordering::Acquire);
    if my_session_gen < min_valid
        || my_session_gen < cur_sess
        || expected_session_gen.is_some_and(|eg| cur_sess != eg)
    {
        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
    }
    if slot
        .as_ref()
        .is_some_and(|(_, existing_sess, _)| *existing_sess > my_session_gen)
    {
        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
    }
    let next_dl_gen = ACTIVE_DOWNLOAD_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some((_, _, old_handle)) = slot.take() {
        old_handle.abort();
    }
    Ok(next_dl_gen)
}

/// Aborts any in-flight stream download belonging to a session generation strictly older than
/// `min_session_gen`.
pub fn cancel_stream_downloads_older_than(min_session_gen: u64) {
    let _ = cancel_downloads_older_than_inner(min_session_gen);
}

/// Immediately aborts any superseded in-flight streaming download so rapid track switches
/// never waste bandwidth or spike RAM with stale Hi-Res FLAC downloads.
pub fn cancel_active_stream_download() {
    let _ = cancel_active_stream_download_inner();
}

fn retire_worker_join_async(join_handle: Option<JoinHandle<()>>) {
    if let Some(j) = join_handle {
        let _ = thread::Builder::new()
            .name("am-native-reap".to_string())
            .stack_size(64 * 1024)
            .spawn(move || {
                let _ = j.join();
            });
    }
}

#[inline]
pub fn state_seq() -> u64 {
    NATIVE_STATE_SEQ.load(Ordering::Acquire)
}

#[inline]
pub fn current_session_gen() -> u64 {
    PLAY_SESSION_GEN.load(Ordering::Acquire)
}

#[inline]
pub fn is_active() -> bool {
    NATIVE_ACTIVE.load(Ordering::Acquire)
}

pub fn set_wake_hwnd(hwnd: usize) {
    WAKE_HWND.store(hwnd, Ordering::Release);
}

/// Seeds the persistent user volume into the native MF+WASAPI player (NetEase / QQ Music)
/// so startup and backend switches preserve the exact volume chosen by the user.
pub fn set_saved_volume(vol: f64) {
    let v = if vol.is_finite() {
        vol.clamp(0.0, 1.0)
    } else {
        0.75
    };
    SAVED_VOLUME_BITS.store(v.to_bits(), Ordering::Release);
    let snap_update = if let Ok(mut g) =
        PLAYER.lock_timeout(PLAYER_QUICK_LOCK_TIMEOUT, "native_player::set_saved_volume")
    {
        g.volume = v;
        Some((next_snapshot_rev(), snapshot_locked(&g)))
    } else {
        None
    };
    if let Some((rev, st)) = snap_update {
        publish_ui_snapshot(rev, &st);
    }
}

pub fn get_saved_volume() -> f64 {
    if let Ok(Some(g)) = PLAYER.try_lock_tracked("native_player::get_saved_volume") {
        let v = g.volume;
        SAVED_VOLUME_BITS.store(v.to_bits(), Ordering::Release);
        return v;
    }
    f64::from_bits(SAVED_VOLUME_BITS.load(Ordering::Acquire))
}

fn wake_ui() {
    NATIVE_STATE_SEQ.fetch_add(1, Ordering::AcqRel);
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

static REPEAT_MODE_ATOMIC: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static SHUFFLE_ENABLED_ATOMIC: AtomicBool = AtomicBool::new(false);
static SEEK_DISPATCH_SEQ: AtomicU64 = AtomicU64::new(0);
static SEEK_SETTLED_SEQ: AtomicU64 = AtomicU64::new(0);
static SEEK_SETTLED_EPOCH: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Called synchronously by the UI right before dispatching an async `"seek"` command so
/// `app_ui` can wait for the exact worker-settled post-seek audio onset without racing
/// against already-in-flight pre-seek playback snapshots.
pub fn notify_seek_dispatched() -> u64 {
    SEEK_DISPATCH_SEQ.fetch_add(1, Ordering::AcqRel) + 1
}

/// Returns `Some(timeline_epoch)` once `wait_seq` has completed post-seek sample alignment and
/// audible onset (or paused settle). Callers check `st.timeline_updated_univ >= settled_epoch`
/// so stale in-flight pre-seek channel messages can never falsely release the seek lock.
pub fn settled_seek_epoch_for(wait_seq: u64) -> Option<i64> {
    if wait_seq == 0 {
        return None;
    }
    if SEEK_SETTLED_SEQ.load(Ordering::Acquire) >= wait_seq {
        let ep = SEEK_SETTLED_EPOCH.load(Ordering::Acquire);
        if ep > 0 {
            return Some(ep);
        }
    }
    None
}

#[inline]
fn mark_seek_settled_with_epoch(seq: u64, epoch: i64) {
    if seq > 0 && epoch > 0 {
        SEEK_SETTLED_EPOCH.fetch_max(epoch, Ordering::AcqRel);
        SEEK_SETTLED_SEQ.fetch_max(seq, Ordering::Release);
    }
}

pub fn set_repeat(repeat: bool) {
    set_repeat_mode(if repeat {
        RepeatMode::All
    } else {
        RepeatMode::Off
    });
}

pub fn set_repeat_mode(mode: RepeatMode) {
    REPEAT_MODE_ATOMIC.store(mode.to_u8(), Ordering::Release);
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_QUICK_LOCK_TIMEOUT,
        "native_player::set_repeat_mode",
    ) {
        g.repeat_mode = mode;
    }
}

pub fn get_repeat_mode() -> RepeatMode {
    RepeatMode::from_u8(REPEAT_MODE_ATOMIC.load(Ordering::Acquire))
}

pub fn get_shuffle() -> bool {
    SHUFFLE_ENABLED_ATOMIC.load(Ordering::Acquire)
}

/// Hot-switches shuffle mode on the live native queue without interrupting the currently playing track.
/// Turning ON saves the unshuffled order and shuffles remaining tracks after the active track;
/// turning OFF restores the original order and locates the active track's original index.
pub fn set_shuffle(enabled: bool) {
    SHUFFLE_ENABLED_ATOMIC.store(enabled, Ordering::Release);
    let q_update = {
        let Ok(mut g) = PLAYER.lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::set_shuffle")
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
                    ^ (PLAY_SESSION_GEN.load(Ordering::Acquire).wrapping_mul(0x9e37_79b9));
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
            g.queue_order_rev = g.queue_order_rev.wrapping_add(1);
            let (active, tracks, idx) = snapshot_queue_locked(g);
            Some((next_queue_rev(), active, tracks, idx))
        }
    };
    if let Some((qrev, active, tracks, idx)) = q_update {
        publish_ui_queue(qrev, active, tracks, idx);
        wake_ui();
    }
}

/// Arms or disarms "stop after current track" (Sleep Timer `EndOfTrack` mode) so natural EOF
/// pauses cleanly at track end without firing `auto_advance_cb` into the next queued track.
pub fn set_stop_after_current(enable: bool) {
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_QUICK_LOCK_TIMEOUT,
        "native_player::set_stop_after_current",
    ) {
        g.stop_after_current = enable;
    }
}

pub fn set_auto_advance_callback(cb: AutoAdvanceCb) {
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_QUICK_LOCK_TIMEOUT,
        "native_player::set_auto_advance_callback",
    ) {
        g.auto_advance_cb = Some(cb);
    }
}

pub fn set_auto_advance_gen_callback(cb: AutoAdvanceGenCb) {
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_QUICK_LOCK_TIMEOUT,
        "native_player::set_auto_advance_gen_callback",
    ) {
        g.auto_advance_gen_cb = Some(cb);
    }
}

pub fn get_queue_tracks() -> Vec<AgentTrackInput> {
    if let Ok(Some(g)) = PLAYER.try_lock_tracked("native_player::get_queue_tracks") {
        return g.queue.clone();
    }
    LAST_UI_QUEUE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .queue
        .clone()
}

fn queue_track_dedup_key(tr: &AgentTrackInput) -> Option<String> {
    let raw = tr.id.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("ne-song:") {
        let clean = rest.trim();
        return (!clean.is_empty()).then(|| format!("ne:{clean}"));
    }
    if let Some(rest) = raw.strip_prefix("ne:") {
        let clean = rest.trim();
        return (!clean.is_empty()).then(|| format!("ne:{clean}"));
    }
    if tr.kind.as_deref() == Some("ne-song") {
        return Some(format!("ne:{raw}"));
    }
    Some(raw.to_string())
}

fn append_queue_tracks_locked(g: &mut PlayerShared, new_tracks: Vec<AgentTrackInput>) -> usize {
    if !g.active || g.queue.is_empty() || new_tracks.is_empty() {
        return 0;
    }
    let mut existing: HashSet<String> = HashSet::with_capacity(g.queue.len() + new_tracks.len());
    for tr in &g.queue {
        if let Some(key) = queue_track_dedup_key(tr) {
            existing.insert(key);
        }
    }
    let mut appended = 0usize;
    for tr in new_tracks {
        if let Some(key) = queue_track_dedup_key(&tr) {
            if !existing.insert(key) {
                continue;
            }
        }
        g.queue.push(tr);
        appended += 1;
    }
    appended
}

/// Appends deduplicated tracks to the active `native_player` queue without interrupting playback
/// or changing the current track index, bumping `STATE_SEQ`. Returns how many new tracks were appended.
pub fn append_queue_tracks(new_tracks: Vec<AgentTrackInput>) -> usize {
    if new_tracks.is_empty() {
        return 0;
    }
    let (appended, q_update) = {
        let Ok(mut g) = PLAYER.lock_timeout(
            PLAYER_QUICK_LOCK_TIMEOUT,
            "native_player::append_queue_tracks",
        ) else {
            return 0;
        };
        let n = append_queue_tracks_locked(&mut g, new_tracks);
        let q = if n > 0 {
            let (active, tracks, idx) = snapshot_queue_locked(&g);
            Some((next_queue_rev(), active, tracks, idx))
        } else {
            None
        };
        (n, q)
    };
    if let Some((qrev, active, tracks, idx)) = q_update {
        publish_ui_queue(qrev, active, tracks, idx);
    }
    if appended > 0 {
        wake_ui();
    }
    appended
}

/// Returns `(current_index, queue_len, track_ids)` for the active `native_player` queue.
/// Never blocks the Win32 UI thread: uses `try_lock_tracked` with cached fallback.
pub fn get_queue_progress() -> (usize, usize, Vec<String>) {
    if let Ok(Some(g)) = PLAYER.try_lock_tracked("native_player::get_queue_progress") {
        if !g.active || g.queue.is_empty() {
            return (0, 0, Vec::new());
        }
        let idx = g.queue_index.min(g.queue.len().saturating_sub(1));
        let ids = g.queue.iter().map(|t| t.id.clone()).collect();
        return (idx, g.queue.len(), ids);
    }
    let cache = LAST_UI_QUEUE.read().unwrap_or_else(|e| e.into_inner());
    if !cache.active || cache.queue.is_empty() {
        return (0, 0, Vec::new());
    }
    let idx = cache.queue_index.min(cache.queue.len().saturating_sub(1));
    let ids = cache.queue.iter().map(|t| t.id.clone()).collect();
    (idx, cache.queue.len(), ids)
}

/// Wakes any active native playback thread so it immediately observes `audio_viz` output-device changes.
pub fn notify_output_device_changed() {
    notify_player_worker();
}

/// Inserts a track immediately after the currently playing track in the native playback queue
/// ("下一首播放"). Returns `true` if inserted into an active queue; `false` if queue was empty.
pub fn insert_next_in_queue(track: AgentTrackInput) -> bool {
    let (inserted, did_modify, q_update) = {
        let Ok(mut g) = PLAYER.lock_timeout(
            PLAYER_QUICK_LOCK_TIMEOUT,
            "native_player::insert_next_in_queue",
        ) else {
            return false;
        };
        if g.queue.is_empty() {
            return false;
        }
        let insert_pos = (g.queue_index + 1).min(g.queue.len());
        if g.queue
            .get(insert_pos)
            .is_some_and(|t| t.id == track.id && !t.id.is_empty())
        {
            (true, false, None)
        } else {
            if !g.original_queue.is_empty() {
                if let Some(cur) = g.queue.get(g.queue_index) {
                    if let Some(orig_idx) = g.original_queue.iter().position(|t| {
                        (!t.id.is_empty() && t.id == cur.id)
                            || (t.name == cur.name && t.artist_name == cur.artist_name)
                    }) {
                        let orig_ins = (orig_idx + 1).min(g.original_queue.len());
                        g.original_queue.insert(orig_ins, track.clone());
                    }
                }
            }
            g.queue.insert(insert_pos, track);
            g.queue_order_rev = g.queue_order_rev.wrapping_add(1);
            let (active, tracks, idx) = snapshot_queue_locked(&g);
            (true, true, Some((next_queue_rev(), active, tracks, idx)))
        }
    };
    if let Some((qrev, active, tracks, idx)) = q_update {
        publish_ui_queue(qrev, active, tracks, idx);
    }
    if did_modify {
        wake_ui();
    }
    inserted
}

/// Immediately silences any outgoing track, bumps `PLAY_SESSION_GEN`, and freezes playhead at `0.0s`
/// while the incoming NetEase / QQ / Local / Bilibili track resolves & downloads, returning the new
/// transition generation token for `start_playback_*_for_gen(..., Some(gen))`.
/// Strictly non-blocking for the Win32 UI thread (`try_lock_tracked` only; the bumped
/// `PLAY_SESSION_GEN` immediately stops any outgoing worker even if `PLAYER` is momentarily busy).
pub fn begin_track_transition_gen() -> u64 {
    let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    cancel_downloads_older_than_inner(next_gen);
    let (prev_join, proxy_join, snap_update) =
        if let Ok(Some(mut g)) = PLAYER.try_lock_tracked("native_player::begin_track_transition_gen")
        {
            if let Some(flag) = g.worker_stop.take() {
                flag.store(true, Ordering::Release);
            }
            let wj = g.worker_join.take();
            let pj = stop_range_proxy_locked(&mut g);
            g.switching_track = true;
            g.worker_alive = false;
            g.active_source = None;
            g.awaiting_pause_settle = false;
            set_paused_locked(&mut g, true);
            g.position_sec = 0.0;
            set_pending_seek_locked(&mut g, None);
            g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
            g.last_updated = Instant::now();
            let rev = next_snapshot_rev();
            let st = snapshot_locked(&g);
            (wj, pj, Some((rev, st)))
        } else {
            NATIVE_PAUSED.store(true, Ordering::Release);
            (None, None, None)
        };
    if let Some((rev, st)) = snap_update {
        publish_ui_snapshot(rev, &st);
    } else {
        let mut cache = LAST_UI_SNAPSHOT
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if cache.state.active {
            cache.rev = next_snapshot_rev();
            cache.state.status = "Paused".to_string();
            cache.state.position_sec = 0.0;
            cache.state.position_is_calibrated = false;
            cache.state.sampled_at = None;
        }
    }
    retire_worker_join_async(prev_join);
    retire_worker_join_async(proxy_join);
    notify_player_worker();
    wake_ui();
    next_gen
}

/// Immediately silences any outgoing track and freezes playhead at `0.0s` while the incoming
/// NetEase / QQ / Local / Bilibili track resolves & downloads, preventing old `40s` playhead bleed into the next song's lyrics!
pub fn begin_track_transition() {
    let _ = begin_track_transition_gen();
}

pub fn get_queue_index() -> usize {
    if let Ok(Some(g)) = PLAYER.try_lock_tracked("native_player::get_queue_index") {
        return g.queue_index;
    }
    LAST_UI_QUEUE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .queue_index
}

pub fn last_error() -> Option<String> {
    LAST_ERROR.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn take_last_error() -> Option<String> {
    LAST_ERROR.write().unwrap_or_else(|e| e.into_inner()).take()
}

fn record_playback_worker_error(gen: u64, err: String) {
    let snap_update = if let Ok(mut g) = PLAYER.recover_poisoned_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::record_playback_worker_error",
    ) {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            g.awaiting_pause_settle = false;
            set_paused_locked(&mut g, true);
            g.worker_alive = false;
            g.switching_track = false;
            set_pending_seek_locked(&mut g, None);
            g.last_updated = Instant::now();
            *LAST_ERROR.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
            Some((next_snapshot_rev(), snapshot_locked(&g)))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((rev, st)) = snap_update {
        publish_ui_snapshot(rev, &st);
        wake_ui();
    }
}

fn freeze_playhead_on_pause_locked(g: &mut PlayerShared) {
    if !g.paused {
        // Never add a blind wall-clock `dt.clamp(0.0, 0.12)` bump here: the WASAPI render loop
        // syncs the exact audible hardware position (`played_src_frames` minus `cur_padding`) on
        // `IAudioClient::Stop()`, avoiding cumulative pause/resume drift.
        // Mark `awaiting_pause_settle` while a live render worker or uncalibrated clock still has
        // to stop & publish the hardware-exact paused timestamp, so this pre-`Stop()` snapshot
        // emits `position_is_calibrated = false` instead of snapping the UI backwards prematurely.
        let need_settle = !g.switching_track && (g.worker_alive || g.resuming_audio_clock);
        if !g.switching_track {
            g.position_sec = if g.duration_sec > 0.0 {
                g.position_sec.clamp(0.0, g.duration_sec)
            } else {
                g.position_sec.max(0.0)
            };
        }
        g.awaiting_pause_settle = need_settle;
        set_paused_locked(g, true);
        g.last_updated = Instant::now();
    }
}

#[inline]
fn compute_audible_position_sec(
    seek_base_sec: f64,
    played_src_frames: f64,
    padding_out_frames: u32,
    step_src_per_out: f64,
    src_sr: u32,
) -> f64 {
    let played_audible_frames =
        (played_src_frames - (padding_out_frames as f64) * step_src_per_out).max(0.0);
    seek_base_sec + (played_audible_frames / (src_sr.max(1) as f64))
}

/// Minimum audible advancement (1ms) past a fresh WASAPI `Start()` / `Reset()` anchor
/// before arming wall-clock extrapolation (`anchor_instant = Some(now)`).
/// Prevents `snapshot_locked` from extrapolating `0.0 -> 0.08s` while MF decodes and
/// fills the WASAPI DAC ring (`played_src_frames <= cur_padding * step_src_per_out`),
/// which otherwise snaps backward to `0.0` on the first render sync.
const WASAPI_AUDIBLE_ONSET_MIN_DELTA_SEC: f64 = 0.001;

#[inline]
fn has_audible_onset_crossed(pos_sec: f64, onset_base_sec: f64) -> bool {
    pos_sec > onset_base_sec + WASAPI_AUDIBLE_ONSET_MIN_DELTA_SEC
}

/// Resolves audible onset readiness and monotonic audible position for WASAPI Step 4.
/// Combines exact `played_src_frames - cur_padding * step_src_per_out` accounting with
/// `IAudioClock` cross-check and a bounded `buf_frames` drainage fallback so drivers or APOs
/// with non-standard `GetCurrentPadding()` behavior can never freeze playback at `0:00`.
#[inline]
fn resolve_audible_onset_and_pos(
    awaiting_audible_onset: bool,
    pos_sec: f64,
    audible_onset_base_sec: f64,
    hw_delta_sec: Option<f64>,
    frames_written_since_start: u64,
    buf_frames: u32,
    out_sr: u32,
    elapsed_since_start: Option<Duration>,
) -> (bool, f64) {
    if !awaiting_audible_onset || has_audible_onset_crossed(pos_sec, audible_onset_base_sec) {
        return (true, pos_sec);
    }
    if let (Some(hw_sec), Some(el)) = (hw_delta_sec, elapsed_since_start) {
        if hw_sec.is_finite()
            && hw_sec > 0.005
            && frames_written_since_start > 0
            && el >= Duration::from_millis(40)
        {
            return (true, pos_sec.max(audible_onset_base_sec + hw_sec));
        }
    }
    let buf_dur_ms = ((buf_frames as f64 / out_sr.max(1) as f64) * 1000.0).ceil() as u64;
    let fallback_ms = buf_dur_ms.saturating_add(120).clamp(150, 800);
    if frames_written_since_start > buf_frames as u64
        && elapsed_since_start.is_some_and(|el| el >= Duration::from_millis(fallback_ms))
    {
        let drained_sec =
            ((frames_written_since_start - buf_frames as u64) as f64) / (out_sr.max(1) as f64);
        return (true, pos_sec.max(audible_onset_base_sec + drained_sec));
    }
    (false, pos_sec)
}

#[inline]
fn compute_wasapi_refill_target(
    src_sr: u32,
    buf_frames: Option<u32>,
    step_src_per_out: f64,
) -> usize {
    let min_wasapi_src = buf_frames
        .map(|bf| ((bf as f64) * step_src_per_out.max(0.01)).ceil() as usize + SINC_TAPS * 4)
        .unwrap_or(0);
    (src_sr as usize / 4).max(SINC_TAPS * 4).max(min_wasapi_src)
}

#[inline]
fn clamp_wasapi_write_avail(
    raw_avail: u32,
    pcm_len: usize,
    step_src_per_out: f64,
    eof: bool,
) -> u32 {
    if eof || raw_avail == 0 {
        return raw_avail;
    }
    let usable_src = pcm_len.saturating_sub(SINC_HALF + 2);
    if usable_src == 0 {
        return 0;
    }
    let max_out = ((usable_src as f64) / step_src_per_out.max(1e-6)).floor() as u32;
    raw_avail.min(max_out)
}

#[inline]
fn subtract_discarded_padding_from_played_frames(
    played_src_frames: f64,
    discarded_padding_out_frames: u32,
    step_src_per_out: f64,
) -> f64 {
    (played_src_frames - (discarded_padding_out_frames as f64) * step_src_per_out).max(0.0)
}

/// High-precision 48-tap Kaiser-windowed (`beta = 10.5`) polyphase windowed-sinc stereo resampler.
/// Provides > 100 dB stopband image suppression across 24–96 kHz when upsampling 44.1/48 kHz streams
/// (e.g. NetEase / QQ Music 128–320 kbps) to 96/192 kHz WASAPI shared-mode mixers, eliminating the
/// ultrasonic mirror replicas at `k * Fs ± f` (32 kHz / 64 kHz / 76.5 kHz) produced by linear
/// interpolation, while bypassing 1:1 bit-identically whenever `src_sr == out_sr`.
const SINC_TAPS: usize = 48;
const SINC_HALF: usize = SINC_TAPS / 2;
const SINC_PHASES: usize = 256;
const SINC_KAISER_BETA: f64 = 10.5;

#[inline]
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let half_x = 0.5 * x;
    for k in 1..=25 {
        let ratio = half_x / (k as f64);
        term *= ratio * ratio;
        sum += term;
        if term < 1e-16 * sum {
            break;
        }
    }
    sum
}

const MAX_EXACT_INT_UPSAMPLE_RATIO: u32 = 16;
const SINC_TABLE_CACHE_CAP: usize = 32;

/// Global content-cached polyphase Kaiser-Bessel sinc tables keyed by `(src_sr, out_sr)`.
/// Reuses precomputed `Arc<[f32]>` across track switches (0 Bessel math on track change!).
static SINC_TABLE_CACHE: Lazy<Mutex<HashMap<(u32, u32), Arc<[f32]>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(crate) struct PolyphaseSincResampler {
    src_sr: u32,
    out_sr: u32,
    step: f64,
    phase: f64,
    /// Non-zero when `out_sr > src_sr` is an exact integer multiple `<= 16` (e.g. `48k -> 96/192/384k`):
    /// uses an exact `exact_ratio`-row table (`<= 3 KB` L1D resident) with single-row SIMD dot product.
    exact_ratio: usize,
    exact_phase_idx: usize,
    bypass: bool,
    /// Doubled SoA ring buffers (`[0..SINC_TAPS]` mirrored into `[SINC_TAPS..2*SINC_TAPS]`) so the
    /// 48-tap FIR dot product reads contiguous slices with zero wrap-around branches (SIMD friendly).
    ring_l: [f32; SINC_TAPS * 2],
    ring_r: [f32; SINC_TAPS * 2],
    ring_pos: usize,
    primed_frames: usize,
    table: Arc<[f32]>, // `exact_ratio * SINC_TAPS` or `(SINC_PHASES + 1) * SINC_TAPS`
}

impl PolyphaseSincResampler {
    pub(crate) fn new(src_sr: u32, out_sr: u32) -> Self {
        let s_sr = src_sr.max(8000);
        let o_sr = out_sr.max(8000);
        let bypass = s_sr == o_sr;
        let step = (s_sr as f64) / (o_sr as f64);
        let exact_ratio = if !bypass
            && o_sr > s_sr
            && o_sr % s_sr == 0
            && (o_sr / s_sr) <= MAX_EXACT_INT_UPSAMPLE_RATIO
        {
            (o_sr / s_sr) as usize
        } else {
            0
        };
        let table = if bypass {
            Arc::from(Vec::<f32>::new())
        } else {
            Self::get_or_build_table(s_sr, o_sr, exact_ratio)
        };
        Self {
            src_sr: s_sr,
            out_sr: o_sr,
            step,
            phase: 0.0,
            exact_ratio,
            exact_phase_idx: 0,
            bypass,
            ring_l: [0.0; SINC_TAPS * 2],
            ring_r: [0.0; SINC_TAPS * 2],
            ring_pos: 0,
            primed_frames: 0,
            table,
        }
    }

    fn get_or_build_table(src_sr: u32, out_sr: u32, exact_ratio: usize) -> Arc<[f32]> {
        if let Ok(guard) = SINC_TABLE_CACHE.lock() {
            if let Some(hit) = guard.get(&(src_sr, out_sr)) {
                return Arc::clone(hit);
            }
        }
        let built: Arc<[f32]> = if exact_ratio > 0 {
            Arc::from(Self::build_exact_ratio_table(src_sr, out_sr, exact_ratio))
        } else {
            Arc::from(Self::build_table(src_sr, out_sr))
        };
        if let Ok(mut guard) = SINC_TABLE_CACHE.lock() {
            if guard.len() >= SINC_TABLE_CACHE_CAP {
                guard.clear();
            }
            guard.insert((src_sr, out_sr), Arc::clone(&built));
        }
        built
    }

    fn fill_sinc_row(row: &mut [f32], fc: f64, half_span: f64, i0_beta: f64, center: f64) {
        let mut sum = 0.0f64;
        for (k, slot) in row.iter_mut().enumerate() {
            let x = (k as f64) - center;
            let norm = x / half_span;
            let w = if norm.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(SINC_KAISER_BETA * (1.0 - norm * norm).max(0.0).sqrt()) / i0_beta
            };
            let sinc = if x.abs() < 1e-12 {
                fc
            } else {
                let arg = std::f64::consts::PI * fc * x;
                arg.sin() / (std::f64::consts::PI * x)
            };
            let coeff = sinc * w;
            *slot = coeff as f32;
            sum += coeff;
        }
        if sum.abs() > 1e-12 {
            let inv = (1.0 / sum) as f32;
            for slot in row.iter_mut() {
                *slot *= inv;
            }
        }
    }

    fn build_exact_ratio_table(src_sr: u32, out_sr: u32, exact_ratio: usize) -> Vec<f32> {
        let fc = ((out_sr as f64) / (src_sr as f64)).min(1.0) * 0.92;
        let half_span = (SINC_TAPS as f64) * 0.5;
        let i0_beta = bessel_i0(SINC_KAISER_BETA);
        let center_base = (SINC_HALF - 1) as f64;
        let mut table = vec![0.0f32; exact_ratio * SINC_TAPS];
        for p in 0..exact_ratio {
            let frac = (p as f64) / (exact_ratio as f64);
            let row = &mut table[p * SINC_TAPS..(p + 1) * SINC_TAPS];
            Self::fill_sinc_row(row, fc, half_span, i0_beta, center_base + frac);
        }
        table
    }

    fn build_table(src_sr: u32, out_sr: u32) -> Vec<f32> {
        let fc = ((out_sr as f64) / (src_sr as f64)).min(1.0) * 0.92;
        let half_span = (SINC_TAPS as f64) * 0.5;
        let i0_beta = bessel_i0(SINC_KAISER_BETA);
        let center_base = (SINC_HALF - 1) as f64;
        let mut table = vec![0.0f32; (SINC_PHASES + 1) * SINC_TAPS];

        for p in 0..=SINC_PHASES {
            let frac = (p as f64) / (SINC_PHASES as f64);
            let row = &mut table[p * SINC_TAPS..(p + 1) * SINC_TAPS];
            Self::fill_sinc_row(row, fc, half_span, i0_beta, center_base + frac);
        }
        table
    }

    pub(crate) fn reconfigure(&mut self, src_sr: u32, out_sr: u32) {
        let s_sr = src_sr.max(8000);
        let o_sr = out_sr.max(8000);
        if self.src_sr == s_sr && self.out_sr == o_sr {
            return;
        }
        *self = Self::new(s_sr, o_sr);
    }

    pub(crate) fn reset(&mut self) {
        self.phase = 0.0;
        self.exact_phase_idx = 0;
        self.ring_l = [0.0; SINC_TAPS * 2];
        self.ring_r = [0.0; SINC_TAPS * 2];
        self.ring_pos = 0;
        self.primed_frames = 0;
    }

    #[inline]
    fn push_ring(&mut self, lr: [f32; 2]) {
        let p = self.ring_pos;
        self.ring_l[p] = lr[0];
        self.ring_l[p + SINC_TAPS] = lr[0];
        self.ring_r[p] = lr[1];
        self.ring_r[p + SINC_TAPS] = lr[1];
        let next = p + 1;
        self.ring_pos = if next == SINC_TAPS { 0 } else { next };
    }

    #[inline]
    pub(crate) fn next_output(
        &mut self,
        pcm_stereo: &mut VecDeque<[f32; 2]>,
        played_src_frames: &mut f64,
    ) -> [f32; 2] {
        if self.bypass {
            return if let Some(lr) = pcm_stereo.pop_front() {
                *played_src_frames += 1.0;
                lr
            } else {
                [0.0, 0.0]
            };
        }

        // Prime `SINC_HALF + 1` frames (`x[0]..=x[SINC_HALF]`) so `x[0]` sits at chronological tap
        // `SINC_TAPS - (SINC_HALF + 1) = SINC_HALF - 1 = center_base` (exact 0-sample group delay
        // relative to `played_src_frames`!).
        while self.primed_frames <= SINC_HALF {
            if let Some(lr) = pcm_stereo.pop_front() {
                self.push_ring(lr);
                self.primed_frames += 1;
            } else {
                break;
            }
        }

        let sl = &self.ring_l[self.ring_pos..self.ring_pos + SINC_TAPS];
        let sr = &self.ring_r[self.ring_pos..self.ring_pos + SINC_TAPS];

        // Exact integer-factor upsampling fast path (`48k -> 96/192/384k`, `44.1k -> 88.2/176.4/352.8k`):
        // single contiguous row dot product with zero lerp and zero floating-point phase drift.
        if self.exact_ratio > 0 {
            let base = self.exact_phase_idx * SINC_TAPS;
            let row = &self.table[base..base + SINC_TAPS];
            let mut acc_l = 0.0f32;
            let mut acc_r = 0.0f32;
            for k in 0..SINC_TAPS {
                let w = row[k];
                acc_l += sl[k] * w;
                acc_r += sr[k] * w;
            }
            self.exact_phase_idx += 1;
            if self.exact_phase_idx >= self.exact_ratio {
                self.exact_phase_idx = 0;
                if let Some(next_lr) = pcm_stereo.pop_front() {
                    self.push_ring(next_lr);
                    *played_src_frames += 1.0;
                } else {
                    self.push_ring([0.0, 0.0]);
                }
            }
            return [acc_l, acc_r];
        }

        let scaled = (self.phase * (SINC_PHASES as f64)).clamp(0.0, SINC_PHASES as f64);
        let p0 = (scaled.floor() as usize).min(SINC_PHASES - 1);
        let p1 = p0 + 1;
        let alpha = (scaled - (p0 as f64)) as f32;
        let one_minus = 1.0 - alpha;
        let row0 = &self.table[p0 * SINC_TAPS..(p0 + 1) * SINC_TAPS];
        let row1 = &self.table[p1 * SINC_TAPS..(p1 + 1) * SINC_TAPS];

        let mut acc_l = 0.0f32;
        let mut acc_r = 0.0f32;
        for k in 0..SINC_TAPS {
            let w = row0[k] * one_minus + row1[k] * alpha;
            acc_l += sl[k] * w;
            acc_r += sr[k] * w;
        }

        self.phase += self.step;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            if let Some(next_lr) = pcm_stereo.pop_front() {
                self.push_ring(next_lr);
                *played_src_frames += 1.0;
            } else {
                self.push_ring([0.0, 0.0]);
            }
        }

        [acc_l, acc_r]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SeekSampleAlignAction {
    /// Sample ends before `target_sec` (pre-roll before keyframe/OGG page/FLAC seekpoint); discard it.
    DiscardEntireSample,
    /// Sample spans `target_sec`; trim `skip_frames` leading frames and anchor clock at `actual_start_sec`.
    TrimAndAnchor {
        skip_frames: usize,
        actual_start_sec: f64,
    },
    /// Sample begins at/after `target_sec` (or far outside trim window); keep all frames and anchor at `actual_start_sec`.
    AnchorDirectly { actual_start_sec: f64 },
}

/// Computes sample-accurate post-seek alignment from Media Foundation's actual decoded sample
/// presentation timestamp (`sample_start_sec`) vs the requested `target_sec`.
/// Ensures OGG Vorbis, FLAC, M4A, and VBR MP3 keyframe seeks never drift lyrics out of sync!
pub(crate) fn plan_seek_sample_alignment(
    target_sec: f64,
    sample_start_sec: f64,
    frames: usize,
    src_sr: u32,
) -> SeekSampleAlignAction {
    if !sample_start_sec.is_finite() || sample_start_sec < 0.0 || frames == 0 || src_sr == 0 {
        return SeekSampleAlignAction::AnchorDirectly {
            actual_start_sec: target_sec.max(0.0),
        };
    }
    let sr = src_sr as f64;
    let sample_end_sec = sample_start_sec + (frames as f64) / sr;
    let pre_roll_sec = target_sec - sample_start_sec;
    if pre_roll_sec > 0.002 && pre_roll_sec <= 15.0 {
        if sample_end_sec <= target_sec + 0.001 {
            return SeekSampleAlignAction::DiscardEntireSample;
        }
        let skip_frames = ((pre_roll_sec * sr).round() as usize).min(frames.saturating_sub(1));
        let actual_start_sec = sample_start_sec + (skip_frames as f64) / sr;
        return SeekSampleAlignAction::TrimAndAnchor {
            skip_frames,
            actual_start_sec,
        };
    }
    SeekSampleAlignAction::AnchorDirectly {
        actual_start_sec: sample_start_sec,
    }
}

#[inline]
fn should_resurrect_dead_worker(
    active: bool,
    switching_track: bool,
    worker_alive: bool,
    has_source: bool,
) -> bool {
    active && !switching_track && !worker_alive && has_source
}

const MF_E_UNSUPPORTED_BYTESTREAM_TYPE: u32 = 0xC00D_36C4;

fn is_ogg_source(source_url_or_path: &str, stream: &ResolvedAudioStream) -> bool {
    crate::ogg_decoder::is_ogg_extension_or_ext(source_url_or_path, &stream.file_ext)
}

fn format_mf_decode_error(
    source_url_or_path: &str,
    stream: &ResolvedAudioStream,
    hr_u32: u32,
    prefix: &str,
    err_display: &str,
) -> String {
    if hr_u32 == MF_E_UNSUPPORTED_BYTESTREAM_TYPE && is_ogg_source(source_url_or_path, stream) {
        return format!(
            "OGG 容器或音频流无法识别（MF_E_UNSUPPORTED_BYTESTREAM_TYPE），请确认文件未损坏且编码为 Vorbis/Opus/FLAC: {err_display}"
        );
    }
    format!("{prefix}: {err_display}")
}

/// Non-blocking snapshot probe of `PLAYER`: returns `Some(state)` when uncontended (updating
/// `LAST_UI_SNAPSHOT`), or `None` when another thread momentarily holds `PLAYER`.
pub fn try_get_playback_state() -> Option<SmtcState> {
    let (rev, st) = match PLAYER.try_lock_tracked("native_player::try_get_playback_state") {
        Ok(Some(g)) => (next_snapshot_rev(), snapshot_locked(&g)),
        Ok(None) | Err(_) => return None,
    };
    publish_ui_snapshot(rev, &st);
    Some(st)
}

/// Returns the latest playback state without ever blocking the Win32 UI thread:
/// uses `try_lock_tracked` and falls back to the cached `LAST_UI_SNAPSHOT` on contention or fault.
pub fn get_playback_state() -> SmtcState {
    let snap_opt = match PLAYER.try_lock_tracked("native_player::get_playback_state") {
        Ok(Some(g)) => Some((next_snapshot_rev(), snapshot_locked(&g))),
        Ok(None) | Err(_) => None,
    };
    if let Some((rev, st)) = snap_opt {
        publish_ui_snapshot(rev, &st);
        st
    } else {
        read_cached_ui_snapshot()
    }
}

fn stream_cache_dir() -> PathBuf {
    crate::paths::stream_cache_dir()
}

pub const STREAM_CACHE_EXTENSIONS: &[&str] = &["flac", "m4a", "mp3", "wav", "ogg", "opus", "aac", "wma"];
pub const STREAM_DOWNLOAD_CHUNK_BYTES: usize = 256 * 1024;
const STREAM_DOWNLOAD_CANCELLED_PREFIX: &str = "cancelled: ";
pub const DOWNLOAD_CANCELLED_ERR: &str = "cancelled: superseded";

fn build_candidate_urls(stream: &ResolvedAudioStream) -> Vec<String> {
    let mut urls = Vec::with_capacity(1 + stream.fallback_urls.len());
    let primary = stream.url.trim();
    if !primary.is_empty() {
        urls.push(primary.to_string());
    }
    for u in &stream.fallback_urls {
        let trimmed = u.trim();
        if !trimmed.is_empty() && !urls.iter().any(|existing| existing == trimmed) {
            urls.push(trimmed.to_string());
        }
    }
    urls
}

fn apply_stream_headers(
    mut req: reqwest::RequestBuilder,
    referer: &str,
    cookie: Option<&str>,
    extra_headers: &[(String, String)],
) -> reqwest::RequestBuilder {
    let r = referer.trim();
    if !r.is_empty() {
        req = req.header("Referer", r);
    }
    if let Some(ck) = cookie {
        let c = ck.trim();
        if !c.is_empty() {
            req = req.header("Cookie", c);
        }
    }
    for (k, v) in extra_headers {
        let kn = k.trim();
        if !kn.is_empty() {
            req = req.header(kn, v.as_str());
        }
    }
    req
}

pub fn is_download_cancelled_err(err: &str) -> bool {
    err.starts_with(STREAM_DOWNLOAD_CANCELLED_PREFIX)
}

fn fnv1a_64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn normalize_cache_track_id(track_id: &str) -> String {
    let t = track_id.trim();
    let stripped = t
        .strip_prefix("ne-song:")
        .or_else(|| t.strip_prefix("ne:"))
        .or_else(|| t.strip_prefix("qq-song:"))
        .or_else(|| t.strip_prefix("qq:"))
        .or_else(|| t.strip_prefix("kg-song:"))
        .or_else(|| t.strip_prefix("kg:"))
        .unwrap_or(t);
    stripped.trim().to_ascii_lowercase()
}

/// Computes a deterministic semantic cache key from `(backend, track_id, quality)` that stays
/// stable across ephemeral signed CDN URL rotations.
pub fn stable_stream_cache_key(backend_tag: &str, track_id: &str, quality_tag: &str) -> u64 {
    let b = backend_tag.trim().to_ascii_lowercase();
    let tid = normalize_cache_track_id(track_id);
    let q = quality_tag.trim().to_ascii_lowercase();
    fnv1a_64(&format!("v2|{b}|{tid}|{q}"))
}

/// Strips ephemeral query strings, fragments, rotating NetEase CDN timestamp/MD5 path prefixes,
/// and rotating QQ CDN edge hostnames so URL-only callers achieve ~100% cache reuse.
pub fn strip_ephemeral_url_query(url: &str) -> String {
    let base = url
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let Some(scheme_pos) = base.find("://") else {
        return base.to_ascii_lowercase();
    };
    let after_scheme = &base[scheme_pos + 3..];
    let Some(slash_pos) = after_scheme.find('/') else {
        return base.to_ascii_lowercase();
    };
    let host = after_scheme[..slash_pos].to_ascii_lowercase();
    let path = &after_scheme[slash_pos..];

    if host.ends_with(".music.126.net") {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 3
            && segs[0].len() == 14
            && segs[0].bytes().all(|b| b.is_ascii_digit())
            && segs[1].len() == 32
            && segs[1].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return format!("ne-cdn/{}", segs[2..].join("/"));
        }
        return format!("ne-cdn{path}");
    }
    if host.ends_with(".qqmusic.qq.com") || host.ends_with(".tc.qq.com") {
        return format!("qq-cdn{path}");
    }
    format!("{host}{path}")
}

pub fn stable_stream_cache_key_from_url(url: &str, quality_label: &str, is_trial: bool) -> u64 {
    let norm = strip_ephemeral_url_query(url);
    let q = quality_label.trim().to_ascii_lowercase();
    let trial = if is_trial { "trial" } else { "full" };
    fnv1a_64(&format!("v2-url|{norm}|{q}|{trial}"))
}

/// Probes all supported audio extensions for `trk_{key:016x}.*` so `safe_ext` vs magic `actual_ext`
/// mismatches never cause a false cache miss.
pub fn find_cached_stream_file(dir: &Path, key: u64) -> Option<PathBuf> {
    for &ext in STREAM_CACHE_EXTENSIONS {
        let candidate = dir.join(format!("trk_{key:016x}.{ext}"));
        if let Ok(meta) = fs::metadata(&candidate) {
            if meta.is_file() && meta.len() > 8192 {
                return Some(candidate);
            }
        }
    }
    None
}

fn prune_stream_cache(dir: &Path) {
    const MAX_STREAM_CACHE_FILES: usize = 14;
    const TARGET_STREAM_CACHE_FILES: usize = 10;
    const MAX_STREAM_CACHE_BYTES: u64 = 256 * 1024 * 1024;
    const TARGET_STREAM_CACHE_BYTES: u64 = 192 * 1024 * 1024;

    let now = std::time::SystemTime::now();
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut total_bytes: u64 = 0;
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let m = e.metadata().ok()?;
            if !m.is_file() {
                return None;
            }
            let t = m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("part")) {
                if now.duration_since(t).unwrap_or_default() >= Duration::from_secs(300) {
                    let _ = fs::remove_file(&p);
                }
                return None;
            }
            let len = m.len();
            total_bytes = total_bytes.saturating_add(len);
            Some((p, len, t))
        })
        .collect();
    if entries.len() <= MAX_STREAM_CACHE_FILES && total_bytes <= MAX_STREAM_CACHE_BYTES {
        return;
    }
    entries.sort_by_key(|(_, _, t)| *t);
    let mut remaining_files = entries.len();
    for (p, len, _) in entries {
        if remaining_files <= TARGET_STREAM_CACHE_FILES && total_bytes <= TARGET_STREAM_CACHE_BYTES
        {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            remaining_files = remaining_files.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

async fn download_stream_to_cache_with_key_for_gen(
    stream: &ResolvedAudioStream,
    key: u64,
    expected_session_gen: Option<u64>,
) -> Result<PathBuf, String> {
    let my_session_gen = expected_session_gen.unwrap_or_else(|| PLAY_SESSION_GEN.load(Ordering::Acquire));
    if expected_session_gen.is_some_and(|eg| PLAY_SESSION_GEN.load(Ordering::Acquire) != eg)
        || my_session_gen < MIN_VALID_DOWNLOAD_SESSION_GEN.load(Ordering::Acquire)
    {
        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
    }

    let dir = stream_cache_dir();
    let probe_dir = dir.clone();
    if let Ok(Some(hit)) =
        tokio::task::spawn_blocking(move || find_cached_stream_file(&probe_dir, key)).await
    {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) != my_session_gen
            || my_session_gen < MIN_VALID_DOWNLOAD_SESSION_GEN.load(Ordering::Acquire)
        {
            return Err(DOWNLOAD_CANCELLED_ERR.to_string());
        }
        return Ok(hit);
    }

    let safe_ext = stream_cache_safe_ext(stream);

    let candidate_urls = build_candidate_urls(stream);
    if candidate_urls.is_empty() {
        return Err("音频流地址为空".to_string());
    }

    let my_gen = claim_download_gen_for_session(my_session_gen, expected_session_gen)?;
    let referer = stream.referer.clone();
    let cookie = stream.cookie.clone();
    let extra_headers = stream.extra_headers.clone();
    let dir_task = dir.clone();

    let join_handle = tokio::spawn(async move {
        struct PartFileCleanupGuard {
            path: PathBuf,
            committed: bool,
        }
        impl Drop for PartFileCleanupGuard {
            fn drop(&mut self) {
                if !self.committed {
                    let _ = fs::remove_file(&self.path);
                }
            }
        }

        let tmp = dir_task.join(format!("trk_{key:016x}_{my_gen}.part"));
        // Declare cleanup guard BEFORE `file_opt` so Rust drops `file_opt` (closing the Windows
        // file handle) first on cancellation/error, allowing `remove_file` to succeed cleanly!
        let mut part_guard = PartFileCleanupGuard {
            path: tmp.clone(),
            committed: false,
        };

        let mut resp_opt = None;
        let mut last_err = String::from("拉取音频流失败");
        for (idx, cand_url) in candidate_urls.iter().enumerate() {
            if is_download_superseded(my_gen, my_session_gen) {
                return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
            }
            let req = apply_stream_headers(
                stream_http_client().get(cand_url),
                &referer,
                cookie.as_deref(),
                &extra_headers,
            );
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    resp_opt = Some(resp);
                    break;
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    last_err = format!("音频流返回 HTTP {code}");
                    let retryable = code == 403 || code == 404 || code == 410 || code >= 500;
                    if !retryable || idx + 1 >= candidate_urls.len() {
                        return Err(last_err);
                    }
                }
                Err(e) => {
                    last_err = format!("拉取音频流失败: {e}");
                    if idx + 1 >= candidate_urls.len() {
                        return Err(last_err);
                    }
                }
            }
        }
        let mut resp = resp_opt.ok_or(last_err)?;
        if is_download_superseded(my_gen, my_session_gen) {
            return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
        }

        let tmp_create = tmp.clone();
        let file = tokio::task::spawn_blocking(move || File::create(&tmp_create))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("创建音频缓存文件失败: {e}"))?;

        let mut file_opt = Some(file);
        let mut chunk_buf: Vec<u8> = Vec::with_capacity(STREAM_DOWNLOAD_CHUNK_BYTES);
        let mut magic_head = [0u8; 64];
        let mut magic_len = 0usize;
        let mut total_written: u64 = 0;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读取音频流分块失败: {e}"))?
        {
            if is_download_superseded(my_gen, my_session_gen) {
                drop(file_opt.take());
                return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
            }
            if magic_len < magic_head.len() {
                let copy_n = (magic_head.len() - magic_len).min(chunk.len());
                magic_head[magic_len..magic_len + copy_n].copy_from_slice(&chunk[..copy_n]);
                magic_len += copy_n;
            }
            chunk_buf.extend_from_slice(&chunk);
            total_written = total_written.saturating_add(chunk.len() as u64);

            if chunk_buf.len() >= STREAM_DOWNLOAD_CHUNK_BYTES {
                let mut f = file_opt
                    .take()
                    .ok_or_else(|| "音频缓存文件句柄丢失".to_string())?;
                let mut write_buf = std::mem::take(&mut chunk_buf);
                let chunk_tmp = tmp.clone();
                let (f_back, buf_back) =
                    tokio::task::spawn_blocking(move || -> Result<(File, Vec<u8>), String> {
                        if is_download_superseded(my_gen, my_session_gen) {
                            drop(f);
                            let _ = fs::remove_file(&chunk_tmp);
                            return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
                        }
                        f.write_all(&write_buf)
                            .map_err(|e| format!("写入音频缓存分块失败: {e}"))?;
                        if is_download_superseded(my_gen, my_session_gen) {
                            drop(f);
                            let _ = fs::remove_file(&chunk_tmp);
                            return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
                        }
                        write_buf.clear();
                        Ok((f, write_buf))
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                file_opt = Some(f_back);
                chunk_buf = buf_back;
            }
        }

        if let Some(mut f) = file_opt.take() {
            let tail = std::mem::take(&mut chunk_buf);
            let tail_tmp = tmp.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                if is_download_superseded(my_gen, my_session_gen) {
                    drop(f);
                    let _ = fs::remove_file(&tail_tmp);
                    return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
                }
                if !tail.is_empty() {
                    f.write_all(&tail)
                        .map_err(|e| format!("写入音频缓存尾块失败: {e}"))?;
                }
                f.flush().map_err(|e| format!("刷新音频缓存失败: {e}"))?;
                if is_download_superseded(my_gen, my_session_gen) {
                    drop(f);
                    let _ = fs::remove_file(&tail_tmp);
                    return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;
        }

        if is_download_superseded(my_gen, my_session_gen) {
            return Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}superseded"));
        }
        if total_written < 4096 {
            return Err("音频流内容过小或已失效，请检查版权/登录状态".to_string());
        }

        let actual_ext = detect_audio_magic_ext(&magic_head[..magic_len]).unwrap_or(safe_ext);
        let final_dst = dir_task.join(format!("trk_{key:016x}.{actual_ext}"));
        let commit_tmp = tmp.clone();
        let commit_dst = final_dst.clone();
        let commit_dir = dir_task.clone();
        tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
            for &old_ext in STREAM_CACHE_EXTENSIONS {
                let old_p = commit_dir.join(format!("trk_{key:016x}.{old_ext}"));
                if old_p != commit_dst {
                    let _ = fs::remove_file(&old_p);
                }
            }
            let _ = fs::remove_file(&commit_dst);
            fs::rename(&commit_tmp, &commit_dst)
                .map_err(|e| format!("提交音频缓存失败: {e}"))?;
            prune_stream_cache(&commit_dir);
            Ok(commit_dst)
        })
        .await
        .map_err(|e| e.to_string())??;

        part_guard.committed = true;
        Ok(final_dst)
    });

    let abort_handle = join_handle.abort_handle();
    {
        let mut slot = ACTIVE_DOWNLOAD_ABORT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !is_download_superseded(my_gen, my_session_gen) {
            *slot = Some((my_gen, my_session_gen, abort_handle));
        } else {
            abort_handle.abort();
        }
    }

    let res = match join_handle.await {
        Ok(inner) => inner,
        Err(e) if e.is_cancelled() => Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}aborted")),
        Err(e) => Err(format!("音频流下载任务异常: {e}")),
    };

    {
        let mut slot = ACTIVE_DOWNLOAD_ABORT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(g, _, _)| *g == my_gen) {
            *slot = None;
        }
    }
    res
}

/// Fallback cache-file extension for a stream when its magic bytes are not recognized.
fn stream_cache_safe_ext(stream: &ResolvedAudioStream) -> &'static str {
    let ext = stream
        .file_ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match ext.as_str() {
        "flac" => "flac",
        "mp3" => "mp3",
        "m4a" | "m4s" | "mp4" | "m4b" | "alac" => "m4a",
        "aac" => "aac",
        "wav" => "wav",
        "ogg" => "ogg",
        "opus" => "opus",
        "wma" => "wma",
        _ => "mp3",
    }
}

/// Persistent stream-cache key for `(backend, track_id, quality)` (trial streams keyed apart),
/// identical to the one `download_stream_to_cache_keyed_for_gen` commits under.
pub fn stream_cache_key_for(
    stream: &ResolvedAudioStream,
    backend_tag: &str,
    track_id: &str,
    quality_tag: &str,
) -> u64 {
    let eff_q = if stream.is_trial {
        format!("{}|trial", quality_tag.trim())
    } else {
        quality_tag.trim().to_string()
    };
    stable_stream_cache_key(backend_tag, track_id, &eff_q)
}

/// Returns the committed persistent cache file for `key`, if any (blocking disk probe).
pub fn find_cached_stream_for_key(key: u64) -> Option<PathBuf> {
    find_cached_stream_file(&stream_cache_dir(), key)
}

/// Downloads a resolved audio stream into a bounded local cache using a deterministic semantic
/// `(backend, track_id, quality)` cache key and generation-scoped cancellation.
pub async fn download_stream_to_cache_keyed_for_gen(
    stream: &ResolvedAudioStream,
    backend_tag: &str,
    track_id: &str,
    quality_tag: &str,
    expected_gen: Option<u64>,
) -> Result<PathBuf, String> {
    let key = stream_cache_key_for(stream, backend_tag, track_id, quality_tag);
    download_stream_to_cache_with_key_for_gen(stream, key, expected_gen).await
}

/// Downloads a resolved audio stream into a bounded local cache using a deterministic semantic
/// `(backend, track_id, quality)` cache key and 256 KB streaming chunks with `AbortHandle` cancellation.
pub async fn download_stream_to_cache_keyed(
    stream: &ResolvedAudioStream,
    backend_tag: &str,
    track_id: &str,
    quality_tag: &str,
) -> Result<PathBuf, String> {
    download_stream_to_cache_keyed_for_gen(stream, backend_tag, track_id, quality_tag, None).await
}

/// Downloads a resolved audio stream with platform headers into a bounded local cache file
/// (stripping ephemeral query/CDN tokens & probing all audio extensions for ~100% cache reuse).
pub async fn download_stream_to_cache(stream: &ResolvedAudioStream) -> Result<PathBuf, String> {
    let key = stable_stream_cache_key_from_url(&stream.url, &stream.quality_label, stream.is_trial);
    download_stream_to_cache_with_key_for_gen(stream, key, None).await
}

pub fn detect_audio_magic_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 4 && &bytes[0..4] == b"fLaC" {
        return Some("flac");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("m4a");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"RIFF" {
        return Some("wav");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return Some("ogg");
    }
    // ASF / WMA header GUID: 30 26 B2 75 8E 66 CF 11 A6 D9 00 AA 00 62 CE 6C
    if bytes.len() >= 8
        && bytes[0..8] == [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11]
    {
        return Some("wma");
    }
    if bytes.len() >= 3 && (&bytes[0..3] == b"ID3" || (bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)) {
        return Some("mp3");
    }
    None
}

/// Parses FLAC STREAMINFO block (`fLaC` + metadata block 0) to extract authentic sample rate, channels & bit depth.
pub fn parse_flac_streaminfo(bytes: &[u8]) -> Option<(u32, u16, u16)> {
    if bytes.len() < 42 || &bytes[0..4] != b"fLaC" {
        return None;
    }
    let block_type = bytes[4] & 0x7F;
    if block_type != 0 {
        return None;
    }
    // STREAMINFO starts at byte 8; bytes 10..18 inside STREAMINFO hold sr(20b), ch-1(3b), bps-1(5b)
    let b = &bytes[18..26];
    let sr = ((b[0] as u32) << 12) | ((b[1] as u32) << 4) | ((b[2] as u32) >> 4);
    let ch = (((b[2] >> 1) & 0x07) as u16) + 1;
    let bps = ((((b[2] & 0x01) as u16) << 4) | ((b[3] >> 4) as u16)) + 1;
    if sr >= 8000 && ch >= 1 && bps >= 8 {
        Some((sr, ch, bps))
    } else {
        None
    }
}

/// Parses WAV `RIFF`/`WAVE` `fmt ` chunk to extract authentic `(sample_rate, channels, bits_per_sample)`.
/// In standard 44-byte canonical WAV, `bits_per_sample` sits at byte offset +34 (`12 + 8 + 14`).
pub fn parse_wav_fmt(bytes: &[u8]) -> Option<(u32, u16, u16)> {
    if bytes.len() < 36 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        if chunk_id == b"fmt " && data_start + 16 <= bytes.len() {
            let channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            let sr = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            let bps = u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);
            if sr >= 8000 && channels >= 1 && bps >= 8 {
                return Some((sr, channels, bps));
            }
            return None;
        }
        let advance = 8usize
            .saturating_add(chunk_size)
            .saturating_add(chunk_size & 1);
        if advance == 0 || pos.saturating_add(advance) <= pos {
            break;
        }
        pos = pos.saturating_add(advance);
    }
    None
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Detects embedded lossless / Dolby codec atoms (`alac`, `fLaC`, `ec-3`, `ac-3`) inside MP4/M4A headers.
fn detect_mp4_audio_atom(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    if contains_subslice(bytes, b"alac") {
        return Some("alac");
    }
    if contains_subslice(bytes, b"fLaC") {
        return Some("flac");
    }
    if contains_subslice(bytes, b"ec-3") || contains_subslice(bytes, b"ac-3") {
        return Some("ec-3");
    }
    None
}

fn is_http_media_url(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let t = s.trim_start();
    starts_with_ignore_ascii_case(t, b"http://") || starts_with_ignore_ascii_case(t, b"https://")
}

fn read_audio_file_header(path: &Path) -> (u64, Vec<u8>, usize) {
    if is_http_media_url(path) {
        return (0, Vec::new(), 0);
    }
    let mut head_buf = vec![0u8; 4096];
    match File::open(path) {
        Ok(mut f) => {
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            let mut n = 0usize;
            while n < head_buf.len() {
                match f.read(&mut head_buf[n..]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => n += k,
                }
            }
            head_buf.truncate(n);
            (len, head_buf, n)
        }
        Err(_) => (0, Vec::new(), 0),
    }
}

fn inspect_audio_file_specs_with_native_bps(
    file_len: u64,
    head: &[u8],
    stream: &ResolvedAudioStream,
    decoded_sr: u32,
    decoded_ch: u16,
    native_bps: Option<u16>,
    duration_sec: f64,
) -> StreamAudioSpecs {
    let ext = detect_audio_magic_ext(head)
        .unwrap_or(stream.file_ext.as_str())
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let codec_hint = stream.codec.trim().to_ascii_lowercase();
    let mp4_atom = if matches!(ext.as_str(), "m4a" | "mp4" | "m4s" | "m4b" | "alac") {
        detect_mp4_audio_atom(head)
    } else {
        None
    };

    let (codec, codec_label, sample_rate_hz, bit_depth, is_lossless) =
        if ext == "flac" || mp4_atom == Some("flac") || codec_hint == "flac" {
            if let Some((sr, _ch, bps)) = parse_flac_streaminfo(head) {
                ("FLAC", "FLAC 无损", sr, Some(bps), true)
            } else {
                (
                    "FLAC",
                    "FLAC 无损",
                    decoded_sr.max(44100),
                    native_bps.or(Some(16)),
                    true,
                )
            }
        } else if ext == "alac" || mp4_atom == Some("alac") || codec_hint == "alac" {
            (
                "ALAC",
                "ALAC 无损",
                decoded_sr.max(44100),
                native_bps.or(Some(16)),
                true,
            )
        } else if mp4_atom == Some("ec-3")
            || codec_hint.contains("dolby")
            || matches!(codec_hint.as_str(), "ec-3" | "eac3" | "ac-3")
        {
            ("EC-3", "杜比音频", decoded_sr.max(48000), None, false)
        } else if ext == "wav" || matches!(codec_hint.as_str(), "pcm" | "wav") {
            if let Some((sr, _ch, bps)) = parse_wav_fmt(head) {
                ("PCM", "WAV 无损", sr, Some(bps), true)
            } else {
                (
                    "PCM",
                    "WAV 无损",
                    decoded_sr.max(44100),
                    native_bps.or(Some(16)),
                    true,
                )
            }
        } else if ext == "opus"
            || codec_hint == "opus"
            || (ext == "ogg" && contains_subslice(head, b"OpusHead"))
        {
            ("Opus", "Opus", decoded_sr.max(48000), None, false)
        } else if ext == "ogg" || matches!(codec_hint.as_str(), "ogg" | "vorbis") {
            ("Ogg", "Ogg Vorbis", decoded_sr.max(44100), None, false)
        } else if ext == "wma" || codec_hint == "wma" {
            ("WMA", "WMA", decoded_sr.max(44100), None, false)
        } else if matches!(ext.as_str(), "m4a" | "aac" | "mp4" | "m4s" | "m4b")
            || codec_hint == "aac"
        {
            ("AAC", "AAC / M4A", decoded_sr.max(44100), None, false)
        } else {
            ("MP3", "MP3", decoded_sr.max(44100), None, false)
        };

    let measured_kbps = if duration_sec > 1.0 && file_len > 0 {
        ((file_len as f64 * 8.0) / (duration_sec * 1000.0)).round() as u32
    } else {
        stream.nominal_bitrate_kbps
    };
    let bitrate_kbps = if measured_kbps >= 32 {
        measured_kbps
    } else if stream.nominal_bitrate_kbps >= 32 {
        stream.nominal_bitrate_kbps
    } else {
        128
    };
    let is_hires = is_lossless && (sample_rate_hz > 48_000 || bit_depth.unwrap_or(16) >= 24);
    let tier_label = if stream.is_trial {
        format!("试听片段 · {}", stream.quality_label)
    } else if is_hires {
        "高解析度无损".to_string()
    } else if is_lossless {
        "无损".to_string()
    } else if codec == "EC-3" {
        "杜比音效".to_string()
    } else if bitrate_kbps >= 280 {
        "极高音质".to_string()
    } else {
        "标准音质".to_string()
    };

    let uncompressed_pcm_kbps = bit_depth.map(|bps| {
        (sample_rate_hz as u64 * bps as u64 * decoded_ch.max(2) as u64 / 1000) as u32
    });
    let compression_ratio_pct = uncompressed_pcm_kbps.map(|pcm| {
        if pcm > 0 {
            (bitrate_kbps as f32 / pcm as f32) * 100.0
        } else {
            100.0
        }
    });

    StreamAudioSpecs {
        codec: codec.to_string(),
        codec_label: codec_label.to_string(),
        tier_label,
        sample_rate_hz,
        bit_depth,
        channels: if decoded_ch <= 1 {
            "1.0 单声道".to_string()
        } else {
            "2.0 立体声".to_string()
        },
        bitrate_kbps,
        peak_bitrate_kbps: bitrate_kbps,
        uncompressed_pcm_kbps,
        compression_ratio_pct,
        atmos_fallback_reason: None,
        hires_catalog_trait: is_hires,
        available_variants: Vec::new(),
    }
}

pub fn inspect_audio_file_specs_from_header(
    file_len: u64,
    head: &[u8],
    stream: &ResolvedAudioStream,
    decoded_sr: u32,
    decoded_ch: u16,
    duration_sec: f64,
) -> StreamAudioSpecs {
    inspect_audio_file_specs_with_native_bps(
        file_len,
        head,
        stream,
        decoded_sr,
        decoded_ch,
        None,
        duration_sec,
    )
}

pub fn inspect_audio_file_specs(
    path: &Path,
    stream: &ResolvedAudioStream,
    decoded_sr: u32,
    decoded_ch: u16,
    duration_sec: f64,
) -> StreamAudioSpecs {
    let (file_len, head_buf, head_len) = read_audio_file_header(path);
    inspect_audio_file_specs_from_header(
        file_len,
        &head_buf[..head_len],
        stream,
        decoded_sr,
        decoded_ch,
        duration_sec,
    )
}

// ============================================================================
// Localhost HTTP Range Proxy for Zero-Buffer Streaming (Bilibili / WebDAV / Subsonic)
// ============================================================================

struct RangeProxyConfig {
    candidate_urls: Vec<String>,
    referer: String,
    cookie: Option<String>,
    extra_headers: Vec<(String, String)>,
    default_content_type: &'static str,
}

struct RangeProxyObserved {
    active_url_idx: usize,
    content_length: Option<u64>,
    content_type: Option<String>,
    head_buf: Vec<u8>,
}

impl Default for RangeProxyObserved {
    fn default() -> Self {
        Self {
            active_url_idx: 0,
            content_length: None,
            content_type: None,
            head_buf: Vec::new(),
        }
    }
}

struct RangeProxyServer {
    local_url: String,
    stop: Arc<AtomicBool>,
    expected_session_gen: Arc<AtomicU64>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    observed: Arc<Mutex<RangeProxyObserved>>,
    join: Option<JoinHandle<()>>,
    armed: bool,
}

impl RangeProxyServer {
    fn start(stream: ResolvedAudioStream) -> Result<Self, String> {
        Self::start_ex(stream, None, None)
    }

    /// Binds this proxy to an active playback session generation so any subsequent
    /// `PLAY_SESSION_GEN` bump immediately closes keep-alive sockets and aborts upstream reads.
    fn bind_session_gen(&self, gen: u64) {
        self.expected_session_gen.store(gen, Ordering::Release);
    }

    /// Starts the proxy with an optional write-through persistent cache (`write_through`) and an
    /// optional pre-fetched first block (`seed`) so the first Media Foundation reads cost 0 RTTs.
    fn start_ex(
        stream: ResolvedAudioStream,
        write_through: Option<RangeProxyWriteThrough>,
        seed: Option<ProgressiveSeed>,
    ) -> Result<Self, String> {
        let candidate_urls = build_candidate_urls(&stream);
        if candidate_urls.is_empty() {
            return Err("音频流地址为空".to_string());
        }
        let (url_ext, default_ct) = range_proxy_ext_and_mime(&stream);
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("绑定本地流代理端口失败: {e}"))?;
        let addr = std_listener
            .local_addr()
            .map_err(|e| format!("读取本地流代理地址失败: {e}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置本地流代理非阻塞失败: {e}"))?;

        let local_url = format!("http://127.0.0.1:{}/stream.{url_ext}", addr.port());
        let stop = Arc::new(AtomicBool::new(false));
        let expected_session_gen = Arc::new(AtomicU64::new(0));
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let observed = Arc::new(Mutex::new(RangeProxyObserved::default()));
        let cfg = Arc::new(RangeProxyConfig {
            candidate_urls,
            referer: stream.referer,
            cookie: stream.cookie,
            extra_headers: stream.extra_headers,
            default_content_type: default_ct,
        });
        let ctx = ProxyCtx {
            cfg,
            obs: Arc::clone(&observed),
            shared: Arc::new(RangeProxyShared::new(write_through)),
            stop: Arc::clone(&stop),
            expected_session_gen: Arc::clone(&expected_session_gen),
        };
        if let Some(seed) = seed {
            ctx.apply_seed(seed);
        }

        let join = thread::Builder::new()
            .name(format!("am-range-proxy-{}", addr.port()))
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) else {
                        return;
                    };
                    let mut rx = shutdown_rx;
                    loop {
                        if ctx.is_stopped(&rx) {
                            break;
                        }
                        let accepted = tokio::select! {
                            _ = rx.wait_for(|&v| v) => break,
                            res = listener.accept() => res,
                        };
                        match accepted {
                            Ok((socket, _peer)) => {
                                if ctx.is_stopped(&rx) {
                                    break;
                                }
                                let _ = socket.set_nodelay(true);
                                let ctx_c = ctx.clone();
                                let rx_c = rx.clone();
                                tokio::spawn(async move {
                                    handle_range_proxy_conn(socket, ctx_c, rx_c).await;
                                });
                            }
                            Err(_) => {
                                if ctx.is_stopped(&rx) {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        }
                    }
                    drop(listener);
                });
                rt.shutdown_timeout(Duration::from_millis(150));
            })
            .map_err(|e| format!("启动本地流代理线程失败: {e}"))?;

        Ok(Self {
            local_url,
            stop,
            expected_session_gen,
            shutdown_tx,
            observed,
            join: Some(join),
            armed: true,
        })
    }

    fn disarm_and_take_parts(
        &mut self,
    ) -> (
        String,
        Arc<Mutex<RangeProxyObserved>>,
        Arc<AtomicBool>,
        tokio::sync::watch::Sender<bool>,
        Option<JoinHandle<()>>,
    ) {
        self.armed = false;
        (
            self.local_url.clone(),
            Arc::clone(&self.observed),
            Arc::clone(&self.stop),
            self.shutdown_tx.clone(),
            self.join.take(),
        )
    }

    #[cfg(test)]
    fn shutdown(&mut self) {
        self.armed = false;
        self.stop.store(true, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for RangeProxyServer {
    fn drop(&mut self) {
        if self.armed {
            self.stop.store(true, Ordering::Release);
            let _ = self.shutdown_tx.send(true);
            retire_worker_join_async(self.join.take());
        }
    }
}

fn range_proxy_ext_and_mime(stream: &ResolvedAudioStream) -> (&'static str, &'static str) {
    let ext = stream
        .file_ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match ext.as_str() {
        "flac" => ("flac", "audio/flac"),
        "m4a" | "m4s" | "mp4" | "m4b" | "alac" => ("m4a", "audio/mp4"),
        "aac" => ("aac", "audio/aac"),
        "mp3" | "mpeg" => ("mp3", "audio/mpeg"),
        "wav" | "pcm" => ("wav", "audio/wav"),
        "ogg" | "opus" => ("ogg", "audio/ogg"),
        "wma" => ("wma", "audio/x-ms-wma"),
        _ => match stream.codec.trim().to_ascii_lowercase().as_str() {
            "flac" => ("flac", "audio/flac"),
            "mp3" => ("mp3", "audio/mpeg"),
            "wav" | "pcm" => ("wav", "audio/wav"),
            "ogg" | "opus" => ("ogg", "audio/ogg"),
            "wma" => ("wma", "audio/x-ms-wma"),
            _ => ("m4a", "audio/mp4"),
        },
    }
}

fn parse_content_range_bounds(header_val: &str) -> (Option<(u64, u64)>, Option<u64>) {
    // Format: "bytes 100-199/4096" or "bytes 100-199/*"
    let trimmed = header_val.trim();
    let rest = strip_prefix_ignore_ascii_case(trimmed, b"bytes ")
        .unwrap_or(trimmed)
        .trim();
    let Some((range_part, total_part)) = rest.split_once('/') else {
        return (None, None);
    };
    let total = total_part.trim().parse::<u64>().ok();
    let bounds = range_part.trim().split_once('-').and_then(|(s, e)| {
        let start = s.trim().parse::<u64>().ok()?;
        let end = e.trim().parse::<u64>().ok()?;
        if end >= start {
            Some((start, end))
        } else {
            None
        }
    });
    (bounds, total)
}

fn parse_byte_range_header(range: &str) -> Option<(Option<u64>, Option<u64>)> {
    let trimmed = range.trim();
    let rest = strip_prefix_ignore_ascii_case(trimmed, b"bytes=")?;
    let first = rest.split(',').next()?.trim();
    let (s, e) = first.split_once('-')?;
    let start = if s.trim().is_empty() {
        None
    } else {
        Some(s.trim().parse::<u64>().ok()?)
    };
    let end = if e.trim().is_empty() {
        None
    } else {
        Some(e.trim().parse::<u64>().ok()?)
    };
    if start.is_none() && end.is_none() {
        None
    } else {
        Some((start, end))
    }
}

fn is_failover_http_status(code: u16) -> bool {
    code == 403 || code == 404 || code == 410 || code >= 500
}

fn pick_proxy_content_type(
    upstream_ct: Option<&str>,
    fallback: &'static str,
) -> String {
    if let Some(raw) = upstream_ct {
        let clean = raw.split(';').next().unwrap_or("").trim();
        if starts_with_ignore_ascii_case(clean, b"audio/") {
            return clean.to_string();
        }
    }
    fallback.to_string()
}

fn http_status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        416 => "Range Not Satisfiable",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

async fn send_upstream_with_failover(
    cfg: &RangeProxyConfig,
    obs: &Mutex<RangeProxyObserved>,
    method: reqwest::Method,
    range_hdr: Option<&str>,
    stop: &AtomicBool,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<reqwest::Response, (u16, String)> {
    let total_cands = cfg.candidate_urls.len();
    if total_cands == 0 {
        return Err((502, "no upstream url".to_string()));
    }
    let start_idx = obs
        .lock()
        .map(|g| g.active_url_idx % total_cands)
        .unwrap_or(0);
    let mut last_err = (502u16, "upstream request failed".to_string());

    for attempt in 0..total_cands {
        if stop.load(Ordering::Acquire) || *shutdown_rx.borrow() {
            return Err((503, "proxy stopped".to_string()));
        }
        let idx = (start_idx + attempt) % total_cands;
        let url = &cfg.candidate_urls[idx];
        let mut req = apply_stream_headers(
            stream_http_client().request(method.clone(), url),
            &cfg.referer,
            cfg.cookie.as_deref(),
            &cfg.extra_headers,
        );
        if let Some(r) = range_hdr {
            req = req.header("Range", r);
        }
        let send_res = tokio::select! {
            _ = shutdown_rx.wait_for(|&v| v) => {
                return Err((503, "proxy stopped".to_string()));
            }
            res = req.send() => res,
        };
        match send_res {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if resp.status().is_success() || code == 206 {
                    if let Ok(mut g) = obs.lock() {
                        g.active_url_idx = idx;
                    }
                    return Ok(resp);
                }
                last_err = (code, format!("upstream HTTP {code}"));
                if is_failover_http_status(code) && attempt + 1 < total_cands {
                    continue;
                }
                return Err(last_err);
            }
            Err(e) => {
                last_err = (502, e.to_string());
                if attempt + 1 < total_cands {
                    continue;
                }
                return Err(last_err);
            }
        }
    }
    Err(last_err)
}

const RANGE_PROXY_UNPAUSED_WRITE_STALL_CAP: Duration = Duration::from_secs(300);
const RANGE_PROXY_WRITE_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Writes `buf` to the localhost MF proxy socket without dropping paused/backpressured streams.
/// Cancels immediately on `shutdown_rx` or peer socket close; while `paused_flag` is true, waits
/// indefinitely through TCP backpressure, and while unpaused applies a generous stall cap.
async fn write_all_cancelable_with_timeouts<W: tokio::io::AsyncWrite + Unpin>(
    socket: &mut W,
    buf: &[u8],
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
    paused_flag: &AtomicBool,
    check_interval: Duration,
    unpaused_stall_cap: Duration,
) -> Result<(), ()> {
    let mut written = 0usize;
    let mut unpaused_stall = Duration::ZERO;
    while written < buf.len() {
        if *shutdown_rx.borrow() {
            return Err(());
        }
        tokio::select! {
            _ = shutdown_rx.wait_for(|&v| v) => return Err(()),
            res = socket.write(&buf[written..]) => {
                match res {
                    Ok(0) | Err(_) => return Err(()),
                    Ok(n) => {
                        written += n;
                        unpaused_stall = Duration::ZERO;
                    }
                }
            }
            _ = tokio::time::sleep(check_interval) => {
                if paused_flag.load(Ordering::Acquire) {
                    unpaused_stall = Duration::ZERO;
                } else {
                    unpaused_stall = unpaused_stall.saturating_add(check_interval);
                    if unpaused_stall >= unpaused_stall_cap {
                        return Err(());
                    }
                }
            }
        }
    }
    Ok(())
}

async fn write_all_bounded(
    socket: &mut tokio::net::TcpStream,
    buf: &[u8],
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), ()> {
    write_all_cancelable_with_timeouts(
        socket,
        buf,
        shutdown_rx,
        &NATIVE_PAUSED,
        RANGE_PROXY_WRITE_CHECK_INTERVAL,
        RANGE_PROXY_UNPAUSED_WRITE_STALL_CAP,
    )
    .await
}

async fn write_http_error(
    socket: &mut tokio::net::TcpStream,
    code: u16,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) {
    let reason = http_status_reason(code);
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = write_all_bounded(socket, resp.as_bytes(), shutdown_rx).await;
}

// ----------------------------------------------------------------------------
// Range proxy: keep-alive request loop, aligned read-ahead block cache with optional
// write-through persistent cache, and single-GET spool for upstreams that ignore `Range`.
// ----------------------------------------------------------------------------

/// Aligned upstream fetch granularity (one upstream request serves many small MF reads).
const RANGE_PROXY_BLOCK_BYTES: u64 = 1024 * 1024;
/// RAM read-ahead cache bound per stream (8 x 1 MiB).
const RANGE_PROXY_RAM_BLOCKS: usize = 8;
/// Max bytes copied from the spool file per socket write.
const RANGE_PROXY_SPOOL_SLICE: u64 = 256 * 1024;
const RANGE_PROXY_FIRST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const RANGE_PROXY_KEEPALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
static RANGE_PROXY_NONCE: AtomicU64 = AtomicU64::new(1);

fn file_write_all_at(f: &File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(f, buf, off)?;
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(f, buf, off)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

fn file_read_exact_at(f: &File, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(f, buf, off)?;
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(f, buf, off)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        off += n as u64;
    }
    Ok(())
}

/// Temp/`.part` file owned by a proxy. Deleted on drop unless promoted (`keep`).
struct ProxyDiskFile {
    file: Option<File>,
    path: PathBuf,
    keep: bool,
}

impl ProxyDiskFile {
    fn create(path: PathBuf) -> Option<Self> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .ok()?;
        Some(Self {
            file: Some(file),
            path,
            keep: false,
        })
    }
}

impl Drop for ProxyDiskFile {
    fn drop(&mut self) {
        // Close the handle first so Windows allows the delete.
        drop(self.file.take());
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Write-through target: fully downloaded streams are promoted to `dir/trk_{key:016x}.{ext}`,
/// the same layout `download_stream_to_cache_keyed_for_gen` / `find_cached_stream_file` use.
#[derive(Clone, Debug)]
struct RangeProxyWriteThrough {
    dir: PathBuf,
    key: u64,
    fallback_ext: &'static str,
}

impl RangeProxyWriteThrough {
    fn for_stream(stream: &ResolvedAudioStream, key: u64) -> Self {
        Self {
            dir: stream_cache_dir(),
            key,
            fallback_ext: stream_cache_safe_ext(stream),
        }
    }

    fn part_path(&self, tag: &str, nonce: u64) -> PathBuf {
        self.dir
            .join(format!("trk_{:016x}_{tag}{nonce}.part", self.key))
    }
}

/// Atomically promotes a fully downloaded `.part` file (length verified) to the persistent keyed
/// stream cache. On success the handle is reopened read-only on the final path.
fn promote_disk_file(
    disk: &mut ProxyDiskFile,
    wt: &RangeProxyWriteThrough,
    expected_len: u64,
) -> Option<PathBuf> {
    if disk.keep {
        return Some(disk.path.clone());
    }
    let f = disk.file.take()?;
    let head_len = expected_len.min(64) as usize;
    let mut head = [0u8; 64];
    let read_ok = file_read_exact_at(&f, &mut head[..head_len], 0).is_ok();
    drop(f);
    let len_ok = fs::metadata(&disk.path)
        .map(|m| m.len() == expected_len)
        .unwrap_or(false);
    let reopen = |p: &Path| fs::OpenOptions::new().read(true).write(true).open(p).ok();
    if !read_ok || !len_ok || expected_len <= 8192 {
        disk.file = reopen(&disk.path);
        return None;
    }
    let ext = detect_audio_magic_ext(&head[..head_len]).unwrap_or(wt.fallback_ext);
    let dst = wt.dir.join(format!("trk_{:016x}.{ext}", wt.key));
    for &old_ext in STREAM_CACHE_EXTENSIONS {
        let old_p = wt.dir.join(format!("trk_{:016x}.{old_ext}", wt.key));
        if old_p != dst {
            let _ = fs::remove_file(&old_p);
        }
    }
    let _ = fs::remove_file(&dst);
    match fs::rename(&disk.path, &dst) {
        Ok(()) => {
            disk.path = dst.clone();
            disk.keep = true;
            disk.file = File::open(&dst).ok();
            prune_stream_cache(&wt.dir);
            Some(dst)
        }
        Err(_) => {
            disk.file = reopen(&disk.path);
            None
        }
    }
}

#[derive(Default)]
struct ProxyBlocks {
    ram: HashMap<u64, Arc<Vec<u8>>>,
    lru: VecDeque<u64>,
    on_disk: HashSet<u64>,
    disk: Option<ProxyDiskFile>,
    disk_disabled: bool,
    promote_tried: bool,
}

impl ProxyBlocks {
    fn touch(&mut self, blk: u64) {
        if let Some(pos) = self.lru.iter().position(|&b| b == blk) {
            self.lru.remove(pos);
        }
        self.lru.push_back(blk);
    }

    fn insert_ram(&mut self, blk: u64, data: Arc<Vec<u8>>) {
        self.ram.insert(blk, data);
        self.touch(blk);
        while self.lru.len() > RANGE_PROXY_RAM_BLOCKS {
            if let Some(old) = self.lru.pop_front() {
                self.ram.remove(&old);
            }
        }
    }

    fn lookup(&mut self, blk: u64, expected_len: Option<usize>) -> Option<Arc<Vec<u8>>> {
        if let Some(d) = self.ram.get(&blk).cloned() {
            self.touch(blk);
            return Some(d);
        }
        let len = expected_len?;
        if !self.on_disk.contains(&blk) {
            return None;
        }
        let f = self.disk.as_ref().and_then(|d| d.file.as_ref())?;
        let mut v = vec![0u8; len];
        if file_read_exact_at(f, &mut v, blk * RANGE_PROXY_BLOCK_BYTES).is_err() {
            return None;
        }
        let d = Arc::new(v);
        self.insert_ram(blk, Arc::clone(&d));
        Some(d)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SpoolProgress {
    available: u64,
    eof: bool,
    failed: bool,
}

/// Single sequential `0..EOF` download for an upstream that answers `200 OK` to `Range`.
struct ProxySpool {
    disk: Mutex<ProxyDiskFile>,
    progress: tokio::sync::watch::Receiver<SpoolProgress>,
    total: Option<u64>,
}

impl ProxySpool {
    fn read_at(&self, off: u64, len: usize) -> Option<Vec<u8>> {
        let g = self.disk.lock().ok()?;
        let f = g.file.as_ref()?;
        let mut v = vec![0u8; len];
        file_read_exact_at(f, &mut v, off).ok()?;
        Some(v)
    }

    /// Waits until byte `want` is available (or EOF / failure). `None` on proxy shutdown.
    async fn wait_for(
        &self,
        want: u64,
        shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Option<SpoolProgress> {
        let mut rx = self.progress.clone();
        loop {
            let p = *rx.borrow_and_update();
            if p.available > want || p.eof || p.failed {
                return Some(p);
            }
            if *shutdown_rx.borrow() {
                return None;
            }
            tokio::select! {
                _ = shutdown_rx.wait_for(|&v| v) => return None,
                res = rx.changed() => {
                    if res.is_err() {
                        let last = *rx.borrow();
                        return Some(SpoolProgress { failed: !last.eof, ..last });
                    }
                }
            }
        }
    }
}

struct RangeProxyShared {
    blocks: Mutex<ProxyBlocks>,
    inflight: Mutex<HashMap<u64, (Arc<tokio::sync::Mutex<()>>, usize)>>,
    spool: Mutex<Option<Arc<ProxySpool>>>,
    passthrough_only: AtomicBool,
    write_through: Option<RangeProxyWriteThrough>,
    nonce: u64,
}

impl RangeProxyShared {
    fn new(write_through: Option<RangeProxyWriteThrough>) -> Self {
        Self {
            blocks: Mutex::new(ProxyBlocks::default()),
            inflight: Mutex::new(HashMap::new()),
            spool: Mutex::new(None),
            passthrough_only: AtomicBool::new(false),
            write_through,
            nonce: RANGE_PROXY_NONCE.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// First block pre-fetched (and validated as audio) before playback starts.
pub struct ProgressiveSeed {
    /// First `min(1 MiB, total)` bytes; when `upstream_ignores_range` only the head bytes.
    data: Vec<u8>,
    total: Option<u64>,
    content_type: Option<String>,
    url_idx: usize,
    upstream_ignores_range: bool,
}

#[derive(Clone)]
struct ProxyCtx {
    cfg: Arc<RangeProxyConfig>,
    obs: Arc<Mutex<RangeProxyObserved>>,
    shared: Arc<RangeProxyShared>,
    stop: Arc<AtomicBool>,
    expected_session_gen: Arc<AtomicU64>,
}

enum BlockFetchError {
    Status(u16),
    SwitchedToSpool,
    Passthrough,
    Cancelled,
}

enum ConnOutcome {
    KeepAlive,
    Close,
}

fn block_expected_len(blk: u64, total: Option<u64>) -> Option<usize> {
    let t = total?;
    let start = blk.checked_mul(RANGE_PROXY_BLOCK_BYTES)?;
    if start >= t {
        return None;
    }
    Some((t - start).min(RANGE_PROXY_BLOCK_BYTES) as usize)
}

/// Resolves a parsed client `Range` against `total`. `Err(())` -> `416`.
fn resolve_request_range(
    range: Option<(Option<u64>, Option<u64>)>,
    total: u64,
) -> Result<(u64, u64), ()> {
    if total == 0 {
        return Err(());
    }
    match range {
        None => Ok((0, total - 1)),
        Some((Some(s), e)) => {
            if s >= total {
                return Err(());
            }
            let end = e.map(|e| e.min(total - 1)).unwrap_or(total - 1);
            if end < s {
                Err(())
            } else {
                Ok((s, end))
            }
        }
        Some((None, Some(n))) => {
            if n == 0 {
                Err(())
            } else {
                Ok((total - n.min(total), total - 1))
            }
        }
        Some((None, None)) => Err(()),
    }
}

fn proxy_conn_header(keep_alive: bool) -> &'static str {
    if keep_alive {
        "Connection: keep-alive\r\nKeep-Alive: timeout=60\r\n"
    } else {
        "Connection: close\r\n"
    }
}

impl ProxyCtx {
    fn is_stopped(&self, shutdown_rx: &tokio::sync::watch::Receiver<bool>) -> bool {
        if self.stop.load(Ordering::Acquire) || *shutdown_rx.borrow() {
            return true;
        }
        let eg = self.expected_session_gen.load(Ordering::Acquire);
        eg != 0 && PLAY_SESSION_GEN.load(Ordering::Acquire) != eg
    }

    fn known_total(&self) -> Option<u64> {
        self.obs.lock().ok().and_then(|g| g.content_length)
    }

    fn content_type(&self) -> String {
        self.obs
            .lock()
            .ok()
            .and_then(|g| g.content_type.clone())
            .unwrap_or_else(|| self.cfg.default_content_type.to_string())
    }

    fn current_spool(&self) -> Option<Arc<ProxySpool>> {
        self.shared.spool.lock().ok().and_then(|g| g.clone())
    }

    fn note_head(&self, head: &[u8]) {
        if head.is_empty() {
            return;
        }
        let n = head.len().min(4096);
        if let Ok(mut g) = self.obs.lock() {
            if g.head_buf.len() < n {
                g.head_buf = head[..n].to_vec();
            }
        }
    }

    fn apply_seed(&self, seed: ProgressiveSeed) {
        if let Ok(mut g) = self.obs.lock() {
            g.active_url_idx = seed.url_idx;
            if seed.total.is_some() {
                g.content_length = seed.total;
            }
            if seed.content_type.is_some() {
                g.content_type = seed.content_type.clone();
            }
        }
        self.note_head(&seed.data);
        if !seed.upstream_ignores_range
            && block_expected_len(0, seed.total) == Some(seed.data.len())
        {
            self.store_block(0, Arc::new(seed.data), seed.total);
        }
    }

    fn lookup_block(&self, blk: u64) -> Option<Arc<Vec<u8>>> {
        let expected = block_expected_len(blk, self.known_total());
        self.shared.blocks.lock().ok()?.lookup(blk, expected)
    }

    /// Inserts a complete aligned block into the RAM LRU and, when configured, writes it through
    /// to the `.part` file; promotes the file once every block of `[0, total)` is on disk.
    fn store_block(&self, blk: u64, data: Arc<Vec<u8>>, total: Option<u64>) {
        if blk == 0 {
            self.note_head(&data);
        }
        let Ok(mut guard) = self.shared.blocks.lock() else {
            return;
        };
        let b = &mut *guard;
        b.insert_ram(blk, Arc::clone(&data));
        let (Some(wt), Some(total)) = (self.shared.write_through.as_ref(), total) else {
            return;
        };
        if b.disk_disabled || b.promote_tried || b.on_disk.contains(&blk) {
            return;
        }
        if b.disk.is_none() {
            match ProxyDiskFile::create(wt.part_path("r", self.shared.nonce)) {
                Some(d) => b.disk = Some(d),
                None => {
                    b.disk_disabled = true;
                    return;
                }
            }
        }
        let ok = b
            .disk
            .as_ref()
            .and_then(|d| d.file.as_ref())
            .is_some_and(|f| file_write_all_at(f, &data, blk * RANGE_PROXY_BLOCK_BYTES).is_ok());
        if !ok {
            b.disk_disabled = true;
            b.disk = None;
            b.on_disk.clear();
            return;
        }
        b.on_disk.insert(blk);
        let n_blocks = total.div_ceil(RANGE_PROXY_BLOCK_BYTES);
        if b.on_disk.len() as u64 >= n_blocks {
            b.promote_tried = true;
            if let Some(d) = b.disk.as_mut() {
                let _ = promote_disk_file(d, wt, total);
            }
        }
    }

    /// Starts (at most once per stream) the background spool for an upstream that ignores `Range`.
    fn start_spool(
        &self,
        resp: reqwest::Response,
        ct: String,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Option<Arc<ProxySpool>> {
        let mut slot = self.shared.spool.lock().ok()?;
        if let Some(existing) = slot.as_ref() {
            return Some(Arc::clone(existing));
        }
        let total = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .or_else(|| resp.content_length())
            .filter(|&n| n > 0);
        let nonce = self.shared.nonce;
        let path = match self.shared.write_through.as_ref() {
            Some(wt) => wt.part_path("s", nonce),
            None => std::env::temp_dir().join(format!(
                "amlight_spool_{}_{nonce}.part",
                std::process::id()
            )),
        };
        let disk = ProxyDiskFile::create(path)?;
        if let Ok(mut g) = self.obs.lock() {
            if total.is_some() {
                g.content_length = total;
            }
            g.content_type = Some(ct);
        }
        let (tx, rx) = tokio::sync::watch::channel(SpoolProgress::default());
        let spool = Arc::new(ProxySpool {
            disk: Mutex::new(disk),
            progress: rx,
            total,
        });
        *slot = Some(Arc::clone(&spool));
        drop(slot);
        tokio::spawn(run_range_proxy_spool(
            self.clone(),
            Arc::clone(&spool),
            resp,
            tx,
            shutdown_rx,
        ));
        Some(spool)
    }
}

async fn run_range_proxy_spool(
    ctx: ProxyCtx,
    spool: Arc<ProxySpool>,
    mut resp: reqwest::Response,
    tx: tokio::sync::watch::Sender<SpoolProgress>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut avail = 0u64;
    let mut head: Vec<u8> = Vec::with_capacity(4096);
    let clean_eof = loop {
        if ctx.is_stopped(&shutdown_rx) {
            break false;
        }
        let next = tokio::select! {
            _ = shutdown_rx.wait_for(|&v| v) => break false,
            res = resp.chunk() => res,
        };
        match next {
            Ok(Some(chunk)) => {
                if head.len() < 4096 {
                    let need = 4096 - head.len();
                    head.extend_from_slice(&chunk[..need.min(chunk.len())]);
                    if head.len() >= 64 {
                        ctx.note_head(&head);
                    }
                }
                let ok = spool
                    .disk
                    .lock()
                    .ok()
                    .is_some_and(|g| g.file.as_ref().is_some_and(|f| file_write_all_at(f, &chunk, avail).is_ok()));
                if !ok {
                    break false;
                }
                avail = avail.saturating_add(chunk.len() as u64);
                tx.send_modify(|p| p.available = avail);
            }
            Ok(None) => break true,
            Err(_) => break false,
        }
    };
    ctx.note_head(&head);
    let complete = clean_eof && avail > 0 && spool.total.map_or(true, |t| avail == t);
    if complete {
        if spool.total.is_none() {
            if let Ok(mut g) = ctx.obs.lock() {
                g.content_length = Some(avail);
            }
        }
        if let Some(wt) = ctx.shared.write_through.as_ref() {
            if let Ok(mut g) = spool.disk.lock() {
                let _ = promote_disk_file(&mut g, wt, avail);
            }
        }
    }
    tx.send_replace(SpoolProgress {
        available: avail,
        eof: complete,
        failed: !complete,
    });
}

/// Returns an aligned block from RAM / write-through disk, or fetches it from upstream once
/// (concurrent requests for the same block are deduplicated).
async fn proxy_get_block(
    ctx: &ProxyCtx,
    blk: u64,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<Arc<Vec<u8>>, BlockFetchError> {
    if let Some(d) = ctx.lookup_block(blk) {
        return Ok(d);
    }
    struct InflightCleanup<'a> {
        shared: &'a RangeProxyShared,
        blk: u64,
    }
    impl Drop for InflightCleanup<'_> {
        fn drop(&mut self) {
            if let Ok(mut m) = self.shared.inflight.lock() {
                if let Some((_, waiters)) = m.get_mut(&self.blk) {
                    *waiters = waiters.saturating_sub(1);
                    if *waiters == 0 {
                        m.remove(&self.blk);
                    }
                }
            }
        }
    }
    let lock = {
        let Ok(mut m) = ctx.shared.inflight.lock() else {
            return Err(BlockFetchError::Status(500));
        };
        let entry = m
            .entry(blk)
            .or_insert_with(|| (Arc::new(tokio::sync::Mutex::new(())), 0));
        entry.1 += 1;
        Arc::clone(&entry.0)
    };
    let _cleanup = InflightCleanup {
        shared: &ctx.shared,
        blk,
    };
    let _held = tokio::select! {
        _ = shutdown_rx.wait_for(|&v| v) => return Err(BlockFetchError::Cancelled),
        g = lock.lock_owned() => g,
    };
    if ctx.is_stopped(shutdown_rx) {
        return Err(BlockFetchError::Cancelled);
    }
    if let Some(d) = ctx.lookup_block(blk) {
        return Ok(d);
    }
    if ctx.current_spool().is_some() {
        return Err(BlockFetchError::SwitchedToSpool);
    }
    if ctx.shared.passthrough_only.load(Ordering::Acquire) {
        return Err(BlockFetchError::Passthrough);
    }
    let total = ctx.known_total();
    let blk_start = blk * RANGE_PROXY_BLOCK_BYTES;
    let blk_end = match total {
        Some(t) if blk_start >= t => return Err(BlockFetchError::Status(416)),
        Some(t) => (blk_start + RANGE_PROXY_BLOCK_BYTES).min(t) - 1,
        None => blk_start + RANGE_PROXY_BLOCK_BYTES - 1,
    };
    let range = format!("bytes={blk_start}-{blk_end}");
    let mut resp = match send_upstream_with_failover(
        &ctx.cfg,
        &ctx.obs,
        reqwest::Method::GET,
        Some(&range),
        &ctx.stop,
        shutdown_rx,
    )
    .await
    {
        Ok(r) => r,
        Err(_) if ctx.is_stopped(shutdown_rx) => return Err(BlockFetchError::Cancelled),
        Err((code, _)) => return Err(BlockFetchError::Status(code)),
    };
    let status = resp.status().as_u16();
    let ct = pick_proxy_content_type(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        ctx.cfg.default_content_type,
    );
    if status == 200 {
        // Upstream ignores `Range`: switch the whole stream to ONE sequential spool download.
        return if ctx.start_spool(resp, ct, shutdown_rx.clone()).is_some() {
            Err(BlockFetchError::SwitchedToSpool)
        } else {
            ctx.shared.passthrough_only.store(true, Ordering::Release);
            Err(BlockFetchError::Passthrough)
        };
    }
    if status != 206 {
        return Err(BlockFetchError::Status(502));
    }
    let (bounds, cr_total) = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(parse_content_range_bounds)
        .unwrap_or((None, None));
    let new_total = total.or(cr_total);
    let Some((s, e)) = bounds else {
        return Err(BlockFetchError::Status(502));
    };
    let full_end = new_total.map(|t| (blk_start + RANGE_PROXY_BLOCK_BYTES).min(t) - 1);
    if s != blk_start || new_total.is_none() || Some(e) != full_end {
        // Unaligned / capped / unknown-length `206`s: fall back to plain passthrough.
        ctx.shared.passthrough_only.store(true, Ordering::Release);
        return Err(BlockFetchError::Passthrough);
    }
    if let Ok(mut g) = ctx.obs.lock() {
        g.content_length = new_total;
        g.content_type = Some(ct);
    }
    let expected = (e - s + 1) as usize;
    let mut buf: Vec<u8> = Vec::with_capacity(expected);
    while buf.len() < expected {
        if ctx.is_stopped(shutdown_rx) {
            return Err(BlockFetchError::Cancelled);
        }
        let next = tokio::select! {
            _ = shutdown_rx.wait_for(|&v| v) => return Err(BlockFetchError::Cancelled),
            res = resp.chunk() => res,
        };
        match next {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => return Err(BlockFetchError::Status(502)),
        }
    }
    if buf.len() < expected {
        return Err(BlockFetchError::Status(502));
    }
    buf.truncate(expected);
    let data = Arc::new(buf);
    ctx.store_block(blk, Arc::clone(&data), new_total);
    Ok(data)
}

async fn handle_range_proxy_conn(
    mut socket: tokio::net::TcpStream,
    ctx: ProxyCtx,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut req_buf: Vec<u8> = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let mut first = true;
    loop {
        // 1. Read one HTTP/1.x request header up to \r\n\r\n (bounded to 16 KiB).
        let header_end = loop {
            if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if ctx.is_stopped(&shutdown_rx) || req_buf.len() >= 16_384 {
                return;
            }
            let idle = if first {
                RANGE_PROXY_FIRST_REQUEST_TIMEOUT
            } else {
                RANGE_PROXY_KEEPALIVE_IDLE_TIMEOUT
            };
            let read_res = tokio::select! {
                _ = shutdown_rx.wait_for(|&v| v) => return,
                res = tokio::time::timeout(idle, socket.read(&mut tmp)) => res,
            };
            match read_res {
                Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return,
                Ok(Ok(n)) => req_buf.extend_from_slice(&tmp[..n]),
            }
        };
        let header_text = String::from_utf8_lossy(&req_buf[..header_end]).into_owned();
        req_buf.drain(..header_end + 4);
        first = false;
        if ctx.is_stopped(&shutdown_rx) {
            return;
        }

        let mut lines = header_text.lines();
        let Some(req_line) = lines.next() else {
            write_http_error(&mut socket, 400, &mut shutdown_rx).await;
            return;
        };
        let mut parts = req_line.split_whitespace();
        let method_str = parts.next().unwrap_or("").to_string();
        let _path_str = parts.next().unwrap_or("/");
        let version = parts.next().unwrap_or("HTTP/1.0");

        let mut range_hdr: Option<String> = None;
        let mut conn_hdr = String::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim();
                if k.eq_ignore_ascii_case("range") {
                    let rv = v.trim();
                    if !rv.is_empty() {
                        range_hdr = Some(rv.to_string());
                    }
                } else if k.eq_ignore_ascii_case("connection") {
                    conn_hdr = v.trim().to_ascii_lowercase();
                }
            }
        }
        let keep_alive_req = if version.eq_ignore_ascii_case("HTTP/1.0") {
            conn_hdr.contains("keep-alive")
        } else {
            !conn_hdr.contains("close")
        };

        let is_head = method_str.eq_ignore_ascii_case("HEAD");
        if !is_head && !method_str.eq_ignore_ascii_case("GET") {
            write_http_error(&mut socket, 405, &mut shutdown_rx).await;
            return;
        }
        let outcome = serve_range_proxy_request(
            &mut socket,
            &ctx,
            is_head,
            range_hdr,
            keep_alive_req,
            &mut shutdown_rx,
        )
        .await;
        match outcome {
            ConnOutcome::KeepAlive if !ctx.is_stopped(&shutdown_rx) => continue,
            _ => return,
        }
    }
}

async fn serve_range_proxy_request(
    socket: &mut tokio::net::TcpStream,
    ctx: &ProxyCtx,
    is_head: bool,
    range_hdr: Option<String>,
    keep_alive_req: bool,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> ConnOutcome {
    if ctx.shared.passthrough_only.load(Ordering::Acquire) {
        return serve_range_proxy_passthrough(socket, ctx, is_head, range_hdr, shutdown_rx).await;
    }
    if let Some(spool) = ctx.current_spool() {
        return serve_from_spool(socket, ctx, &spool, is_head, range_hdr, keep_alive_req, shutdown_rx)
            .await;
    }
    let parsed = range_hdr.as_deref().and_then(parse_byte_range_header);

    // 0. For metadata-only HEAD probes when length is still unknown, try upstream HEAD first so
    //    we never download 1 MiB or spawn a full-file spool just to answer HEAD.
    if is_head && ctx.known_total().is_none() {
        if let Ok(resp) = send_upstream_with_failover(
            &ctx.cfg,
            &ctx.obs,
            reqwest::Method::HEAD,
            None,
            &ctx.stop,
            shutdown_rx,
        )
        .await
        {
            let up_ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok());
            let ct = pick_proxy_content_type(up_ct, ctx.cfg.default_content_type);
            let cl = resp
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .or_else(|| resp.content_length())
                .filter(|&n| n > 0);
            if let Ok(mut g) = ctx.obs.lock() {
                if let Some(n) = cl {
                    g.content_length = Some(n);
                }
                g.content_type = Some(ct);
            }
        }
        if ctx.is_stopped(shutdown_rx) {
            return ConnOutcome::Close;
        }
    }

    // 1. Learn the total length (and prime the block holding `start`) if still unknown.
    let mut primed: Option<(u64, Arc<Vec<u8>>)> = None;
    if ctx.known_total().is_none() {
        let hint_blk = match parsed {
            Some((Some(s), _)) => s / RANGE_PROXY_BLOCK_BYTES,
            _ => 0,
        };
        match proxy_get_block(ctx, hint_blk, shutdown_rx).await {
            Ok(d) => primed = Some((hint_blk, d)),
            Err(err) => {
                return handle_block_error(socket, ctx, err, is_head, range_hdr, keep_alive_req, shutdown_rx)
                    .await
            }
        }
    }
    let Some(total) = ctx.known_total() else {
        return serve_range_proxy_passthrough(socket, ctx, is_head, range_hdr, shutdown_rx).await;
    };
    let ct = ctx.content_type();
    let (start, end) = match resolve_request_range(parsed, total) {
        Ok(r) => r,
        Err(()) => {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n{}\r\n",
                proxy_conn_header(keep_alive_req)
            );
            return if write_all_bounded(socket, resp.as_bytes(), shutdown_rx).await.is_ok() && keep_alive_req {
                ConnOutcome::KeepAlive
            } else {
                ConnOutcome::Close
            };
        }
    };
    if is_head {
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\n{}\r\n",
            proxy_conn_header(keep_alive_req)
        );
        return if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx).await.is_ok() && keep_alive_req {
            ConnOutcome::KeepAlive
        } else {
            ConnOutcome::Close
        };
    }

    // 2. Make sure the first block is available before committing a status line.
    let first_blk = start / RANGE_PROXY_BLOCK_BYTES;
    let first_data = match primed {
        Some((b, d)) if b == first_blk => d,
        _ => match proxy_get_block(ctx, first_blk, shutdown_rx).await {
            Ok(d) => d,
            Err(err) => {
                return handle_block_error(socket, ctx, err, is_head, range_hdr, keep_alive_req, shutdown_rx)
                    .await
            }
        },
    };

    let body_len = end - start + 1;
    let mut hdr = if parsed.is_some() {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\n"
        )
    } else {
        format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\n")
    };
    hdr.push_str(&format!("Content-Length: {body_len}\r\n"));
    hdr.push_str(proxy_conn_header(keep_alive_req));
    hdr.push_str("\r\n");
    if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx).await.is_err() {
        return ConnOutcome::Close;
    }

    // 3. Body: aligned blocks from RAM / disk / upstream.
    let mut pos = start;
    let mut cur = Some((first_blk, first_data));
    while pos <= end {
        if ctx.is_stopped(shutdown_rx) {
            return ConnOutcome::Close;
        }
        let blk = pos / RANGE_PROXY_BLOCK_BYTES;
        let data = match cur.take() {
            Some((b, d)) if b == blk => d,
            _ => match proxy_get_block(ctx, blk, shutdown_rx).await {
                Ok(d) => d,
                Err(_) => return ConnOutcome::Close,
            },
        };
        let blk_start = blk * RANGE_PROXY_BLOCK_BYTES;
        let lo = (pos - blk_start) as usize;
        let hi = ((end + 1 - blk_start) as usize).min(data.len());
        if lo >= hi {
            return ConnOutcome::Close;
        }
        if write_all_bounded(socket, &data[lo..hi], shutdown_rx).await.is_err() {
            return ConnOutcome::Close;
        }
        pos += (hi - lo) as u64;
    }
    if keep_alive_req {
        ConnOutcome::KeepAlive
    } else {
        ConnOutcome::Close
    }
}

async fn handle_block_error(
    socket: &mut tokio::net::TcpStream,
    ctx: &ProxyCtx,
    err: BlockFetchError,
    is_head: bool,
    range_hdr: Option<String>,
    keep_alive_req: bool,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> ConnOutcome {
    match err {
        BlockFetchError::Cancelled => ConnOutcome::Close,
        BlockFetchError::SwitchedToSpool => match ctx.current_spool() {
            Some(spool) => {
                serve_from_spool(socket, ctx, &spool, is_head, range_hdr, keep_alive_req, shutdown_rx)
                    .await
            }
            None => {
                write_http_error(socket, 502, shutdown_rx).await;
                ConnOutcome::Close
            }
        },
        BlockFetchError::Passthrough => {
            serve_range_proxy_passthrough(socket, ctx, is_head, range_hdr, shutdown_rx).await
        }
        BlockFetchError::Status(code) => {
            write_http_error(socket, if code == 0 { 502 } else { code }, shutdown_rx).await;
            ConnOutcome::Close
        }
    }
}

/// Serves a request from the single background spool (`O(S)` upstream bandwidth no matter how
/// many Range reads Media Foundation issues). Streams progressively as bytes arrive.
async fn serve_from_spool(
    socket: &mut tokio::net::TcpStream,
    ctx: &ProxyCtx,
    spool: &ProxySpool,
    is_head: bool,
    range_hdr: Option<String>,
    keep_alive_req: bool,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> ConnOutcome {
    let parsed = range_hdr.as_deref().and_then(parse_byte_range_header);
    let ct = ctx.content_type();
    let mut total = spool.total.or_else(|| ctx.known_total());
    if total.is_none() {
        let from_zero = matches!(parsed, None | Some((Some(0), None)));
        if from_zero {
            // Unknown length (chunked upstream): stream 0..EOF and close the connection.
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n"
            );
            if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx).await.is_err() || is_head {
                return ConnOutcome::Close;
            }
            let mut pos = 0u64;
            loop {
                let Some(p) = spool.wait_for(pos, shutdown_rx).await else {
                    return ConnOutcome::Close;
                };
                if p.available <= pos {
                    return ConnOutcome::Close;
                }
                let n = (p.available - pos).min(RANGE_PROXY_SPOOL_SLICE) as usize;
                let Some(chunk) = spool.read_at(pos, n) else {
                    return ConnOutcome::Close;
                };
                if write_all_bounded(socket, &chunk, shutdown_rx).await.is_err() {
                    return ConnOutcome::Close;
                }
                pos += n as u64;
            }
        }
        match spool.wait_for(u64::MAX, shutdown_rx).await {
            Some(p) if p.eof => total = Some(p.available),
            Some(_) => {
                write_http_error(socket, 502, shutdown_rx).await;
                return ConnOutcome::Close;
            }
            None => return ConnOutcome::Close,
        }
    }
    let total = total.unwrap_or(0);
    let (start, end) = match resolve_request_range(parsed, total) {
        Ok(r) => r,
        Err(()) => {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n{}\r\n",
                proxy_conn_header(keep_alive_req)
            );
            return if write_all_bounded(socket, resp.as_bytes(), shutdown_rx).await.is_ok() && keep_alive_req {
                ConnOutcome::KeepAlive
            } else {
                ConnOutcome::Close
            };
        }
    };
    let (status, content_len) = if is_head {
        ("HTTP/1.1 200 OK\r\n".to_string(), total)
    } else if parsed.is_some() {
        (
            format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\n"),
            end - start + 1,
        )
    } else {
        ("HTTP/1.1 200 OK\r\n".to_string(), total)
    };
    let hdr = format!(
        "{status}Content-Type: {ct}\r\nAccept-Ranges: bytes\r\nContent-Length: {content_len}\r\n{}\r\n",
        proxy_conn_header(keep_alive_req)
    );
    if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx).await.is_err() {
        return ConnOutcome::Close;
    }
    if !is_head {
        let mut pos = start;
        while pos <= end {
            if ctx.is_stopped(shutdown_rx) {
                return ConnOutcome::Close;
            }
            let Some(p) = spool.wait_for(pos, shutdown_rx).await else {
                return ConnOutcome::Close;
            };
            if p.available <= pos {
                return ConnOutcome::Close;
            }
            let upto = p.available.min(end + 1);
            let n = (upto - pos).min(RANGE_PROXY_SPOOL_SLICE) as usize;
            let Some(chunk) = spool.read_at(pos, n) else {
                return ConnOutcome::Close;
            };
            if write_all_bounded(socket, &chunk, shutdown_rx).await.is_err() {
                return ConnOutcome::Close;
            }
            pos += n as u64;
        }
    }
    if keep_alive_req {
        ConnOutcome::KeepAlive
    } else {
        ConnOutcome::Close
    }
}

/// Legacy one-request-per-connection passthrough, used only for upstreams whose `206` replies are
/// capped/unaligned/unknown-length (or when no spool file can be created).
async fn serve_range_proxy_passthrough(
    socket: &mut tokio::net::TcpStream,
    ctx: &ProxyCtx,
    is_head: bool,
    range_hdr: Option<String>,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> ConnOutcome {
    let cfg = &ctx.cfg;
    let obs = &ctx.obs;
    let stop = &ctx.stop;
    if is_head {
        let ct = ctx.content_type();
        let mut hdr = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\n");
        if let Some(cl) = ctx.known_total() {
            hdr.push_str(&format!("Content-Length: {cl}\r\n"));
        }
        hdr.push_str("Connection: close\r\n\r\n");
        let _ = write_all_bounded(socket, hdr.as_bytes(), shutdown_rx).await;
        return ConnOutcome::Close;
    }

    let mut resp = match send_upstream_with_failover(
        cfg,
        obs,
        reqwest::Method::GET,
        range_hdr.as_deref(),
        stop,
        shutdown_rx,
    )
    .await
    {
        Ok(r) => r,
        Err((code, _)) => {
            write_http_error(socket, code, shutdown_rx).await;
            return ConnOutcome::Close;
        }
    };

    let up_status = resp.status().as_u16();
    let up_ct_str = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let ct = pick_proxy_content_type(up_ct_str, cfg.default_content_type);
    let up_content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string());
    let mut up_content_length = resp
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| resp.content_length());

    if let Some(ref cr) = up_content_range {
        let (bounds, total) = parse_content_range_bounds(cr);
        if up_content_length.is_none() {
            if let Some((s, e)) = bounds {
                up_content_length = Some(e.saturating_sub(s) + 1);
            }
        }
        if let Ok(mut g) = obs.lock() {
            if let Some(t) = total {
                g.content_length = Some(t);
            }
            g.content_type = Some(ct.clone());
        }
    } else if up_status == 200 {
        if let Ok(mut g) = obs.lock() {
            if let Some(cl) = up_content_length {
                g.content_length = Some(cl);
            }
            g.content_type = Some(ct.clone());
        }
    }

    // Emulate the requested slice if the upstream ignored `Range` and returned `200 OK`.
    if let (Some(ref r_hdr), 200) = (&range_hdr, up_status) {
        if let Some((Some(req_start), req_end_opt)) = parse_byte_range_header(r_hdr) {
            if req_start > 0 || req_end_opt.is_some() {
                if let Some(total) = up_content_length {
                    if req_start >= total {
                        let resp_416 = format!(
                            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = write_all_bounded(socket, resp_416.as_bytes(), shutdown_rx).await;
                        return ConnOutcome::Close;
                    }
                    let actual_end = req_end_opt.map(|e| e.min(total - 1)).unwrap_or(total - 1);
                    if actual_end >= req_start {
                        let slice_len = actual_end - req_start + 1;
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {req_start}-{actual_end}/{total}\r\nContent-Length: {slice_len}\r\nConnection: close\r\n\r\n"
                        );
                        if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx)
                            .await
                            .is_err()
                        {
                            return ConnOutcome::Close;
                        }
                        let mut stream_pos = 0u64;
                        let mut sent = 0u64;
                        let mut cap_head: Vec<u8> = Vec::new();
                        while sent < slice_len {
                            let next = tokio::select! {
                                _ = shutdown_rx.wait_for(|&v| v) => break,
                                res = resp.chunk() => res,
                            };
                            match next {
                                Ok(Some(chunk)) => {
                                    if cap_head.len() < 4096 {
                                        let need = 4096 - cap_head.len();
                                        cap_head.extend_from_slice(&chunk[..need.min(chunk.len())]);
                                    }
                                    let c_start = stream_pos;
                                    let c_end = stream_pos.saturating_add(chunk.len() as u64);
                                    stream_pos = c_end;
                                    let want_start = req_start.max(c_start);
                                    let want_end = (actual_end + 1).min(c_end);
                                    if want_start < want_end {
                                        let lo = (want_start - c_start) as usize;
                                        let hi = (want_end - c_start) as usize;
                                        if write_all_bounded(socket, &chunk[lo..hi], shutdown_rx)
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                        sent = sent.saturating_add((hi - lo) as u64);
                                    }
                                }
                                Ok(None) | Err(_) => break,
                            }
                        }
                        ctx.note_head(&cap_head);
                        return ConnOutcome::Close;
                    }
                }
            }
        }
    }

    // Standard streaming passthrough (206 Partial Content or 200 OK) — ZERO full-file buffering!
    let status_line = if up_status == 206 {
        "HTTP/1.1 206 Partial Content\r\n"
    } else {
        "HTTP/1.1 200 OK\r\n"
    };
    let mut hdr = format!("{status_line}Content-Type: {ct}\r\nAccept-Ranges: bytes\r\n");
    if up_status == 206 {
        if let Some(ref cr) = up_content_range {
            hdr.push_str(&format!("Content-Range: {cr}\r\n"));
        }
    }
    if let Some(cl) = up_content_length {
        hdr.push_str(&format!("Content-Length: {cl}\r\n"));
    }
    hdr.push_str("Connection: close\r\n\r\n");
    if write_all_bounded(socket, hdr.as_bytes(), shutdown_rx)
        .await
        .is_err()
    {
        return ConnOutcome::Close;
    }

    let starts_at_zero = up_status == 200
        || up_content_range
            .as_deref()
            .is_some_and(|cr| parse_content_range_bounds(cr).0.is_some_and(|(s, _)| s == 0));
    let mut cap_head: Vec<u8> = Vec::new();
    loop {
        if stop.load(Ordering::Acquire) || *shutdown_rx.borrow() {
            break;
        }
        let next = tokio::select! {
            _ = shutdown_rx.wait_for(|&v| v) => break,
            res = resp.chunk() => res,
        };
        match next {
            Ok(Some(chunk)) => {
                if starts_at_zero && cap_head.len() < 4096 {
                    let need = 4096 - cap_head.len();
                    cap_head.extend_from_slice(&chunk[..need.min(chunk.len())]);
                    if cap_head.len() >= 64 {
                        ctx.note_head(&cap_head);
                    }
                }
                if write_all_bounded(socket, &chunk, shutdown_rx).await.is_err() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    if starts_at_zero {
        ctx.note_head(&cap_head);
    }
    ConnOutcome::Close
}

/// Plaintext HTTP(S) audio that Media Foundation can decode directly from the proxy.
pub fn is_progressive_stream_eligible(stream: &ResolvedAudioStream) -> bool {
    if stream
        .local_path
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty())
    {
        return false;
    }
    let url = stream.url.trim();
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    let ext = stream
        .file_ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    !matches!(
        ext.as_str(),
        "mflac" | "mgg" | "qmc" | "qmc0" | "qmc3" | "qmcflac" | "qmcogg" | "mmp4" | "ncm" | "kgm" | "kwm"
    )
}

/// Fetches and validates the first aligned block of a progressive stream (magic bytes must be a
/// known plaintext audio container). The result seeds `RangeProxyServer` so MF's first reads hit RAM.
/// Registered in `ACTIVE_DOWNLOAD_ABORT` so rapid track skips abort in-flight probes immediately.
pub async fn probe_progressive_stream(
    stream: &ResolvedAudioStream,
    expected_gen: Option<u64>,
) -> Result<ProgressiveSeed, String> {
    if !is_progressive_stream_eligible(stream) {
        return Err("stream not eligible for progressive playback".to_string());
    }
    let my_session_gen =
        expected_gen.unwrap_or_else(|| PLAY_SESSION_GEN.load(Ordering::Acquire));
    if expected_gen.is_some_and(|eg| PLAY_SESSION_GEN.load(Ordering::Acquire) != eg)
        || my_session_gen < MIN_VALID_DOWNLOAD_SESSION_GEN.load(Ordering::Acquire)
    {
        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
    }
    let candidate_urls = build_candidate_urls(stream);
    if candidate_urls.is_empty() {
        return Err("音频流地址为空".to_string());
    }
    let my_gen = claim_download_gen_for_session(my_session_gen, expected_gen)?;
    let referer = stream.referer.clone();
    let cookie = stream.cookie.clone();
    let extra_headers = stream.extra_headers.clone();
    let default_ct = range_proxy_ext_and_mime(stream).1;

    let join_handle = tokio::spawn(async move {
        let mut last_err = "音频流地址为空".to_string();
        for (idx, url) in candidate_urls.iter().enumerate() {
            if is_download_superseded(my_gen, my_session_gen) {
                return Err(DOWNLOAD_CANCELLED_ERR.to_string());
            }
            let req = apply_stream_headers(
                stream_http_client().get(url),
                &referer,
                cookie.as_deref(),
                &extra_headers,
            )
            .header("Range", format!("bytes=0-{}", RANGE_PROXY_BLOCK_BYTES - 1));
            let attempt = async {
                let mut resp = req
                    .send()
                    .await
                    .map_err(|e| (true, format!("拉取音频流失败: {e}")))?;
                let code = resp.status().as_u16();
                if code != 200 && code != 206 {
                    return Err((
                        is_failover_http_status(code),
                        format!("音频流返回 HTTP {code}"),
                    ));
                }
                let ct = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string());
                let (bounds, cr_total) = resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(parse_content_range_bounds)
                    .unwrap_or((None, None));
                let ignores_range = code == 200;
                let total = if ignores_range {
                    resp.content_length().filter(|&n| n > 0)
                } else {
                    cr_total
                };
                if total.is_some_and(|t| t < 4096) {
                    return Err((false, "音频流内容过小或已失效".to_string()));
                }
                let want = if ignores_range {
                    4096usize
                } else {
                    match (bounds, total) {
                        (Some((0, e)), Some(t))
                            if Some(e + 1) == Some(RANGE_PROXY_BLOCK_BYTES.min(t)) =>
                        {
                            (e + 1) as usize
                        }
                        _ => return Err((false, "上游 Range 响应不规范".to_string())),
                    }
                };
                let mut data: Vec<u8> = Vec::with_capacity(want);
                while data.len() < want {
                    if is_download_superseded(my_gen, my_session_gen) {
                        return Err((false, DOWNLOAD_CANCELLED_ERR.to_string()));
                    }
                    match resp.chunk().await {
                        Ok(Some(c)) => data.extend_from_slice(&c),
                        Ok(None) => break,
                        Err(e) => return Err((true, format!("读取音频流分块失败: {e}"))),
                    }
                }
                drop(resp);
                if !ignores_range && data.len() < want {
                    return Err((true, "音频流首块不完整".to_string()));
                }
                data.truncate(want);
                if data.len() < 64 || detect_audio_magic_ext(&data[..64]).is_none() {
                    return Err((false, "音频流格式无法渐进播放".to_string()));
                }
                let content_type =
                    ct.map(|c| pick_proxy_content_type(Some(&c), default_ct));
                Ok(ProgressiveSeed {
                    data,
                    total,
                    content_type,
                    url_idx: idx,
                    upstream_ignores_range: ignores_range,
                })
            };
            match tokio::time::timeout(Duration::from_secs(10), attempt).await {
                Ok(Ok(seed)) => {
                    if is_download_superseded(my_gen, my_session_gen) {
                        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
                    }
                    return Ok(seed);
                }
                Ok(Err((retryable, e))) => {
                    if is_download_cancelled_err(&e) {
                        return Err(e);
                    }
                    last_err = e;
                    if !retryable {
                        return Err(last_err);
                    }
                }
                Err(_) => last_err = "音频流首块请求超时".to_string(),
            }
        }
        Err(last_err)
    });

    let abort_handle = join_handle.abort_handle();
    {
        let mut slot = ACTIVE_DOWNLOAD_ABORT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !is_download_superseded(my_gen, my_session_gen) {
            *slot = Some((my_gen, my_session_gen, abort_handle));
        } else {
            abort_handle.abort();
        }
    }

    let res = match join_handle.await {
        Ok(inner) => inner,
        Err(e) if e.is_cancelled() => Err(format!("{STREAM_DOWNLOAD_CANCELLED_PREFIX}aborted")),
        Err(e) => Err(format!("音频流探测任务异常: {e}")),
    };

    {
        let mut slot = ACTIVE_DOWNLOAD_ABORT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(g, _, _)| *g == my_gen) {
            *slot = None;
        }
    }
    res
}

struct ProxyExitGuard(Option<(Arc<AtomicBool>, tokio::sync::watch::Sender<bool>)>);
impl Drop for ProxyExitGuard {
    fn drop(&mut self) {
        if let Some((flag, tx)) = self.0.take() {
            flag.store(true, Ordering::Release);
            let _ = tx.send(true);
        }
    }
}

struct WorkerAliveGuard {
    gen: u64,
}
impl Drop for WorkerAliveGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = PLAYER.recover_poisoned_timeout(
            PLAYER_LOCK_TIMEOUT,
            "native_player::worker_alive_drop",
        ) {
            if PLAY_SESSION_GEN.load(Ordering::Acquire) == self.gen {
                g.worker_alive = false;
            }
        }
    }
}

fn clear_player_fields_locked(
    g: &mut PlayerShared,
) -> (Option<JoinHandle<()>>, Option<JoinHandle<()>>, u64, u64) {
    if let Some(flag) = g.worker_stop.take() {
        flag.store(true, Ordering::Release);
    }
    let pj = stop_range_proxy_locked(g);
    g.active = false;
    g.awaiting_pause_settle = false;
    set_paused_locked(g, false);
    g.switching_track = false;
    g.worker_alive = false;
    g.active_source = None;
    g.stop_after_current = false;
    g.queue.clear();
    g.original_queue.clear();
    g.queue_index = 0;
    g.queue_order_rev = g.queue_order_rev.wrapping_add(1);
    g.in_flight_jump = None;
    g.position_sec = 0.0;
    g.duration_sec = 0.0;
    set_pending_seek_locked(g, None);
    g.audio_quality = None;
    g.stream_specs = None;
    g.last_updated = Instant::now();
    NATIVE_ACTIVE.store(false, Ordering::Release);
    (
        g.worker_join.take(),
        pj,
        next_snapshot_rev(),
        next_queue_rev(),
    )
}

/// Bounded-timeout stop & clear for UI / `WM_DESTROY` callers so exit can NEVER hang indefinitely.
pub fn stop_and_clear_timed(timeout: Duration) -> Result<(), LockFault> {
    let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    cancel_downloads_older_than_inner(next_gen);
    NATIVE_ACTIVE.store(false, Ordering::Release);
    NATIVE_PAUSED.store(false, Ordering::Release);
    let (join_handle, proxy_join, snap_rev, q_rev, fault_res) =
        match PLAYER.recover_poisoned_timeout(timeout, "native_player::stop_and_clear") {
            Ok(mut g) => {
                let (wj, pj, sr, qr) = clear_player_fields_locked(&mut g);
                (wj, pj, sr, qr, Ok(()))
            }
            Err(fault) => (None, None, next_snapshot_rev(), next_queue_rev(), Err(fault)),
        };
    publish_ui_snapshot(snap_rev, &SmtcState::default());
    publish_ui_queue(q_rev, false, Vec::new(), 0);
    notify_player_worker();
    retire_worker_join_async(join_handle);
    retire_worker_join_async(proxy_join);
    wake_ui();
    fault_res
}

pub fn stop_and_clear() {
    let _ = stop_and_clear_timed(PLAYER_STOP_TIMEOUT);
}

pub fn start_playback_file(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
    local_file_path: PathBuf,
) -> Result<SmtcState, String> {
    start_playback_file_for_gen(
        backend_tag,
        tracks,
        jump_index,
        stream,
        local_file_path,
        None,
    )
}

pub fn start_playback_file_for_gen(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
    local_file_path: PathBuf,
    expected_gen: Option<u64>,
) -> Result<SmtcState, String> {
    if let Some(eg) = expected_gen {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) != eg {
            return Err(DOWNLOAD_CANCELLED_ERR.to_string());
        }
    }

    // Perform blocking disk I/O BEFORE mutating `PLAYER` or bumping `PLAY_SESSION_GEN`
    // so a superseded stale track never kills a newer session or spawns a dead worker.
    let preview_dur_sec = if let Some((ref q, idx)) = tracks {
        q.get(idx.min(q.len().saturating_sub(1)))
            .map(|t| t.duration_sec)
            .unwrap_or(0.0)
    } else if let Ok(g) = PLAYER.lock_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::start_playback_file_preview_dur",
    ) {
        let idx = jump_index
            .map(|i| resolve_live_jump_index_locked(&g, i, expected_gen))
            .unwrap_or(g.queue_index);
        g.queue.get(idx).map(|t| t.duration_sec).unwrap_or(0.0)
    } else {
        0.0
    };
    let (file_len, head_buf, head_len) = read_audio_file_header(&local_file_path);
    let initial_specs = inspect_audio_file_specs_from_header(
        file_len,
        &head_buf[..head_len],
        &stream,
        44100,
        2,
        preview_dur_sec,
    );

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let stop_fallback = Arc::clone(&stop_flag);
    let source_str = local_file_path.to_string_lossy().into_owned();
    let stream_clone = stream.clone();
    let active_source_spec = ActiveSourceSpec::LocalFile {
        path: local_file_path,
        stream: stream.clone(),
        cached_header: (file_len, head_buf.clone(), head_len),
    };
    let tag_owned = backend_tag.to_string();

    let (gen, prev_join, prev_proxy, snap_rev, snap, q_rev, q_snap) = {
        let mut g = PLAYER
            .lock_timeout(
                PLAYER_LOCK_TIMEOUT,
                "native_player::start_playback_file_for_gen",
            )
            .map_err(|e| e.to_string())?;
        if let Some(eg) = expected_gen {
            if PLAY_SESSION_GEN.load(Ordering::Acquire) != eg {
                return Err(DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
        if let Some(flag) = g.worker_stop.take() {
            flag.store(true, Ordering::Release);
        }
        let prev_j = g.worker_join.take();
        let prev_p = stop_range_proxy_locked(&mut g);
        let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(gen);

        if let Some((q, idx)) = tracks {
            if !q.is_empty() {
                let g_ref = &mut *g;
                g_ref.original_queue.clear();
                g_ref.queue_index = idx.min(q.len() - 1);
                g_ref.queue = q;
                g_ref.shuffle = SHUFFLE_ENABLED_ATOMIC.load(Ordering::Acquire);
                if g_ref.shuffle && g_ref.queue.len() > 1 {
                    let seed = (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64)
                        ^ gen.wrapping_mul(0x9e37_79b9);
                    let qi = g_ref.queue_index;
                    g_ref.queue_index = hot_enable_shuffle(
                        &mut g_ref.queue,
                        &mut g_ref.original_queue,
                        qi,
                        seed,
                    );
                }
                g_ref.queue_order_rev = g_ref.queue_order_rev.wrapping_add(1);
                g_ref.in_flight_jump = None;
            }
        } else if let Some(idx) = jump_index {
            if !g.queue.is_empty() {
                g.queue_index = resolve_live_jump_index_locked(&g, idx, expected_gen);
            }
            g.in_flight_jump = None;
        }
        g.backend_tag = tag_owned;
        g.active = true;
        g.awaiting_pause_settle = false;
        set_paused_locked(&mut g, false);
        g.switching_track = false;
        g.resuming_audio_clock = true;
        g.anchor_instant = None;
        g.worker_alive = true;
        g.active_source = Some(active_source_spec);
        g.position_sec = 0.0;
        g.duration_sec = g
            .queue
            .get(g.queue_index)
            .map(|t| t.duration_sec)
            .unwrap_or(0.0);
        set_pending_seek_locked(&mut g, None);
        g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
        g.audio_quality = Some(stream.quality_label.clone());
        g.stream_specs = Some(initial_specs);
        g.last_updated = Instant::now();
        g.worker_stop = Some(stop_flag);
        NATIVE_ACTIVE.store(true, Ordering::Release);
        *LAST_ERROR.write().unwrap_or_else(|e| e.into_inner()) = None;
        let sr = next_snapshot_rev();
        let st = snapshot_locked(&g);
        let qr = next_queue_rev();
        let qs = snapshot_queue_locked(&g);
        (gen, prev_j, prev_p, sr, st, qr, qs)
    };

    publish_ui_snapshot(snap_rev, &snap);
    publish_ui_queue(q_rev, q_snap.0, q_snap.1, q_snap.2);
    notify_player_worker();
    retire_worker_join_async(prev_join);
    retire_worker_join_async(prev_proxy);

    let join = match thread::Builder::new()
        .name(format!("am-native-audio-{gen}"))
        .spawn(move || {
            let _alive_guard = WorkerAliveGuard { gen };
            if let Err(err) = render_audio_source_loop(
                &source_str,
                &stream_clone,
                (file_len, head_buf, head_len),
                None,
                None,
                0.0,
                gen,
                &stop_clone,
            ) {
                record_playback_worker_error(gen, err);
            }
        }) {
        Ok(j) => j,
        Err(e) => {
            let err = format!("启动音频播放线程失败: {e}");
            record_playback_worker_error(gen, err.clone());
            return Err(err);
        }
    };

    let mut stale_join = None;
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::start_playback_file_store_join",
    ) {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            g.worker_join = Some(join);
        } else {
            stop_fallback.store(true, Ordering::Release);
            stale_join = Some(join);
        }
    } else {
        stop_fallback.store(true, Ordering::Release);
        stale_join = Some(join);
    }
    if stale_join.is_some() {
        notify_player_worker();
    }
    retire_worker_join_async(stale_join);
    wake_ui();
    Ok(snap)
}

/// Starts instant zero-buffer HTTP Range streaming playback through an ephemeral localhost proxy
/// (`http://127.0.0.1:<port>/stream.<ext>`) fed directly to Windows Media Foundation.
/// Supports `Referer` / `Cookie` / `extra_headers` (`Authorization`, etc.), `Range` seeking (`206`),
/// and automatic `fallback_urls` CDN failover without downloading multi-hour files into RAM/disk.
pub fn start_playback_range_stream(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
) -> Result<SmtcState, String> {
    start_playback_range_stream_for_gen(backend_tag, tracks, jump_index, stream, None)
}

pub fn start_playback_range_stream_for_gen(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
    expected_gen: Option<u64>,
) -> Result<SmtcState, String> {
    start_playback_range_stream_inner(backend_tag, tracks, jump_index, stream, None, None, expected_gen)
}

/// Progressive playback for direct HTTP(S) streams (NetEase / QQ): plays through the keep-alive
/// `RangeProxyServer` seeded with the validated first block, writing every fetched block through
/// to the persistent keyed stream cache (`cache_key`) and promoting it once fully downloaded.
pub fn start_playback_progressive_for_gen(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
    cache_key: u64,
    seed: ProgressiveSeed,
    expected_gen: Option<u64>,
) -> Result<SmtcState, String> {
    start_playback_range_stream_inner(
        backend_tag,
        tracks,
        jump_index,
        stream,
        Some(cache_key),
        Some(seed),
        expected_gen,
    )
}

fn start_playback_range_stream_inner(
    backend_tag: &str,
    tracks: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    stream: ResolvedAudioStream,
    write_through_key: Option<u64>,
    seed: Option<ProgressiveSeed>,
    expected_gen: Option<u64>,
) -> Result<SmtcState, String> {
    if let Some(eg) = expected_gen {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) != eg {
            return Err(DOWNLOAD_CANCELLED_ERR.to_string());
        }
    }

    // Start RangeProxyServer BEFORE mutating `PLAYER` or bumping `PLAY_SESSION_GEN`.
    // `RangeProxyServer` stays armed so if `expected_gen` is superseded before lock commit,
    // dropping `proxy` shuts it down cleanly without disturbing the active track.
    let mut proxy = if write_through_key.is_none() && seed.is_none() {
        RangeProxyServer::start(stream.clone())?
    } else {
        RangeProxyServer::start_ex(
            stream.clone(),
            write_through_key.map(|k| RangeProxyWriteThrough::for_stream(&stream, k)),
            seed,
        )?
    };

    let preview_dur_sec = if let Some((ref q, idx)) = tracks {
        q.get(idx.min(q.len().saturating_sub(1)))
            .map(|t| t.duration_sec)
            .unwrap_or(0.0)
    } else if let Ok(g) = PLAYER.lock_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::start_playback_range_preview_dur",
    ) {
        let idx = jump_index
            .map(|i| resolve_live_jump_index_locked(&g, i, expected_gen))
            .unwrap_or(g.queue_index);
        g.queue.get(idx).map(|t| t.duration_sec).unwrap_or(0.0)
    } else {
        0.0
    };
    let initial_specs = inspect_audio_file_specs_from_header(
        0,
        &[],
        &stream,
        44100,
        2,
        preview_dur_sec,
    );

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let stop_fallback = Arc::clone(&stop_flag);
    let stream_clone = stream.clone();
    let active_source_spec = ActiveSourceSpec::RangeStream {
        stream: stream.clone(),
        write_through_key,
    };
    let tag_owned = backend_tag.to_string();

    let (gen, prev_join, prev_proxy, local_url, observed, proxy_exit_guard, snap_rev, snap, q_rev, q_snap) = {
        let mut g = PLAYER
            .lock_timeout(
                PLAYER_LOCK_TIMEOUT,
                "native_player::start_playback_range_stream_for_gen",
            )
            .map_err(|e| e.to_string())?;
        if let Some(eg) = expected_gen {
            if PLAY_SESSION_GEN.load(Ordering::Acquire) != eg {
                return Err(DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
        if let Some(flag) = g.worker_stop.take() {
            flag.store(true, Ordering::Release);
        }
        let prev_j = g.worker_join.take();
        let prev_p = stop_range_proxy_locked(&mut g);
        let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(gen);
        proxy.bind_session_gen(gen);
        let (local_url, observed, proxy_stop_flag, proxy_shutdown_tx, proxy_join) =
            proxy.disarm_and_take_parts();
        let proxy_stop_pair = (Arc::clone(&proxy_stop_flag), proxy_shutdown_tx.clone());
        let proxy_exit_guard = ProxyExitGuard(Some((proxy_stop_flag, proxy_shutdown_tx)));

        if let Some((q, idx)) = tracks {
            if !q.is_empty() {
                let g_ref = &mut *g;
                g_ref.original_queue.clear();
                g_ref.queue_index = idx.min(q.len() - 1);
                g_ref.queue = q;
                g_ref.shuffle = SHUFFLE_ENABLED_ATOMIC.load(Ordering::Acquire);
                if g_ref.shuffle && g_ref.queue.len() > 1 {
                    let seed = (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64)
                        ^ gen.wrapping_mul(0x9e37_79b9);
                    let qi = g_ref.queue_index;
                    g_ref.queue_index = hot_enable_shuffle(
                        &mut g_ref.queue,
                        &mut g_ref.original_queue,
                        qi,
                        seed,
                    );
                }
                g_ref.queue_order_rev = g_ref.queue_order_rev.wrapping_add(1);
                g_ref.in_flight_jump = None;
            }
        } else if let Some(idx) = jump_index {
            if !g.queue.is_empty() {
                g.queue_index = resolve_live_jump_index_locked(&g, idx, expected_gen);
            }
            g.in_flight_jump = None;
        }
        g.backend_tag = tag_owned;
        g.active = true;
        g.awaiting_pause_settle = false;
        set_paused_locked(&mut g, false);
        g.switching_track = false;
        g.resuming_audio_clock = true;
        g.anchor_instant = None;
        g.worker_alive = true;
        g.active_source = Some(active_source_spec);
        g.position_sec = 0.0;
        g.duration_sec = g
            .queue
            .get(g.queue_index)
            .map(|t| t.duration_sec)
            .unwrap_or(0.0);
        set_pending_seek_locked(&mut g, None);
        g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
        g.audio_quality = Some(stream.quality_label.clone());
        g.stream_specs = Some(initial_specs);
        g.last_updated = Instant::now();
        g.worker_stop = Some(stop_flag);
        g.proxy_stop = Some(proxy_stop_pair);
        g.proxy_join = proxy_join;
        NATIVE_ACTIVE.store(true, Ordering::Release);
        *LAST_ERROR.write().unwrap_or_else(|e| e.into_inner()) = None;
        let sr = next_snapshot_rev();
        let st = snapshot_locked(&g);
        let qr = next_queue_rev();
        let qs = snapshot_queue_locked(&g);
        (gen, prev_j, prev_p, local_url, observed, proxy_exit_guard, sr, st, qr, qs)
    };

    publish_ui_snapshot(snap_rev, &snap);
    publish_ui_queue(q_rev, q_snap.0, q_snap.1, q_snap.2);
    notify_player_worker();
    retire_worker_join_async(prev_join);
    retire_worker_join_async(prev_proxy);

    let join = match thread::Builder::new()
        .name(format!("am-native-stream-{gen}"))
        .spawn(move || {
            let _alive_guard = WorkerAliveGuard { gen };
            if let Err(err) = render_audio_source_loop(
                &local_url,
                &stream_clone,
                (0, Vec::new(), 0),
                Some(observed),
                Some(proxy_exit_guard),
                0.0,
                gen,
                &stop_clone,
            ) {
                record_playback_worker_error(gen, err);
            }
        }) {
        Ok(j) => j,
        Err(e) => {
            let err = format!("启动流媒体播放线程失败: {e}");
            let leaked_proxy_join = if let Ok(mut g) = PLAYER.recover_poisoned_timeout(
                PLAYER_LOCK_TIMEOUT,
                "native_player::start_playback_range_spawn_err_cleanup",
            ) {
                if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
                    if let Some(flag) = g.worker_stop.take() {
                        flag.store(true, Ordering::Release);
                    }
                    stop_range_proxy_locked(&mut g)
                } else {
                    None
                }
            } else {
                None
            };
            retire_worker_join_async(leaked_proxy_join);
            record_playback_worker_error(gen, err.clone());
            return Err(err);
        }
    };

    let mut stale_join = None;
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::start_playback_range_store_join",
    ) {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            g.worker_join = Some(join);
        } else {
            stop_fallback.store(true, Ordering::Release);
            stale_join = Some(join);
        }
    } else {
        stop_fallback.store(true, Ordering::Release);
        stale_join = Some(join);
    }
    if stale_join.is_some() {
        notify_player_worker();
    }
    retire_worker_join_async(stale_join);
    wake_ui();
    Ok(snap)
}

/// Respawns a render worker from `spec` when the previous worker exited (natural EOF on the last
/// track, `stop_after_current`, or transient error) while `PLAYER.active == true`.
fn respawn_worker_from_spec(
    spec: ActiveSourceSpec,
    initial_seek_sec: f64,
    start_paused: bool,
    expected_gen: u64,
) -> Result<SmtcState, String> {
    let target_sec = initial_seek_sec.max(0.0);
    let mut proxy_opt = match &spec {
        ActiveSourceSpec::RangeStream {
            stream,
            write_through_key,
        } => Some(RangeProxyServer::start_ex(
            stream.clone(),
            write_through_key.map(|k| RangeProxyWriteThrough::for_stream(stream, k)),
            None,
        )?),
        ActiveSourceSpec::LocalFile { .. } => None,
    };

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let stop_fallback = Arc::clone(&stop_flag);

    let (
        proceed,
        gen,
        prev_join,
        prev_proxy,
        source_str,
        stream_clone,
        cached_header,
        observed_opt,
        proxy_exit_guard_opt,
        snap_rev,
        snap,
    ) = {
        let mut g = PLAYER
            .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::respawn_worker")
            .map_err(|e| e.to_string())?;
        if !g.active
            || g.queue.is_empty()
            || g.switching_track
            || g.worker_alive
            || PLAY_SESSION_GEN.load(Ordering::Acquire) != expected_gen
        {
            let sr = next_snapshot_rev();
            let st = snapshot_locked(&g);
            (
                false,
                expected_gen,
                None,
                None,
                String::new(),
                ResolvedAudioStream::default(),
                (0u64, Vec::new(), 0usize),
                None,
                None,
                sr,
                st,
            )
        } else {
            if let Some(flag) = g.worker_stop.take() {
                flag.store(true, Ordering::Release);
            }
            let prev_j = g.worker_join.take();
            let prev_p = stop_range_proxy_locked(&mut g);
            let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            cancel_downloads_older_than_inner(gen);

            let (source_str, stream_clone, cached_header, observed_opt, proxy_exit_guard_opt) =
                match spec {
                    ActiveSourceSpec::LocalFile {
                        path,
                        stream,
                        cached_header,
                    } => (
                        path.to_string_lossy().into_owned(),
                        stream,
                        cached_header,
                        None,
                        None,
                    ),
                    ActiveSourceSpec::RangeStream { stream, .. } => {
                        let mut proxy = proxy_opt
                            .take()
                            .ok_or_else(|| "本地流代理初始化失败".to_string())?;
                        proxy.bind_session_gen(gen);
                        let (local_url, observed, p_stop, p_tx, p_join) =
                            proxy.disarm_and_take_parts();
                        let pair = (Arc::clone(&p_stop), p_tx.clone());
                        let guard = ProxyExitGuard(Some((p_stop, p_tx)));
                        g.proxy_stop = Some(pair);
                        g.proxy_join = p_join;
                        (
                            local_url,
                            stream,
                            (0u64, Vec::new(), 0usize),
                            Some(observed),
                            Some(guard),
                        )
                    }
                };

            let clamped_pos = if g.duration_sec > 0.5 && g.duration_sec.is_finite() {
                target_sec.min(g.duration_sec)
            } else {
                target_sec
            };
            g.awaiting_pause_settle = false;
            set_paused_locked(&mut g, start_paused);
            g.switching_track = false;
            g.resuming_audio_clock = !start_paused;
            g.anchor_instant = None;
            g.worker_alive = true;
            g.position_sec = clamped_pos;
            set_pending_seek_locked(&mut g, None);
            g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
            g.last_updated = Instant::now();
            g.worker_stop = Some(stop_flag);
            *LAST_ERROR.write().unwrap_or_else(|e| e.into_inner()) = None;
            let sr = next_snapshot_rev();
            let st = snapshot_locked(&g);
            (
                true,
                gen,
                prev_j,
                prev_p,
                source_str,
                stream_clone,
                cached_header,
                observed_opt,
                proxy_exit_guard_opt,
                sr,
                st,
            )
        }
    };

    publish_ui_snapshot(snap_rev, &snap);
    if !proceed {
        return Ok(snap);
    }
    notify_player_worker();
    retire_worker_join_async(prev_join);
    retire_worker_join_async(prev_proxy);

    let thread_name = if observed_opt.is_some() {
        format!("am-native-stream-{gen}")
    } else {
        format!("am-native-audio-{gen}")
    };
    let join = match thread::Builder::new().name(thread_name).spawn(move || {
        let _alive_guard = WorkerAliveGuard { gen };
        if let Err(err) = render_audio_source_loop(
            &source_str,
            &stream_clone,
            cached_header,
            observed_opt,
            proxy_exit_guard_opt,
            target_sec,
            gen,
            &stop_clone,
        ) {
            record_playback_worker_error(gen, err);
        }
    }) {
        Ok(j) => j,
        Err(e) => {
            let err = format!("重新启动音频播放线程失败: {e}");
            let leaked_proxy_join = if let Ok(mut g) = PLAYER.recover_poisoned_timeout(
                PLAYER_LOCK_TIMEOUT,
                "native_player::respawn_spawn_err_cleanup",
            ) {
                if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
                    if let Some(flag) = g.worker_stop.take() {
                        flag.store(true, Ordering::Release);
                    }
                    g.worker_alive = false;
                    stop_range_proxy_locked(&mut g)
                } else {
                    None
                }
            } else {
                None
            };
            retire_worker_join_async(leaked_proxy_join);
            record_playback_worker_error(gen, err.clone());
            return Err(err);
        }
    };

    let mut stale_join = None;
    if let Ok(mut g) = PLAYER.lock_timeout(
        PLAYER_LOCK_TIMEOUT,
        "native_player::respawn_store_join",
    ) {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            g.worker_join = Some(join);
        } else {
            stop_fallback.store(true, Ordering::Release);
            stale_join = Some(join);
        }
    } else {
        stop_fallback.store(true, Ordering::Release);
        stale_join = Some(join);
    }
    if stale_join.is_some() {
        notify_player_worker();
    }
    retire_worker_join_async(stale_join);
    wake_ui();
    Ok(snap)
}

/// Jumps directly to `index` inside the live native playback queue WITHOUT overwriting
/// `original_queue` or double-shuffling when Shuffle is active.
pub fn jump_to_queue_index(index: usize) -> Result<SmtcState, String> {
    let (next_req, prev_join, prev_proxy, snap_rev, snap, q_rev, q_snap): (
        Option<AutoAdvanceDispatch>,
        Option<JoinHandle<()>>,
        Option<JoinHandle<()>>,
        u64,
        SmtcState,
        u64,
        (bool, Vec<AgentTrackInput>, usize),
    ) = {
        let mut g = PLAYER
            .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::jump_to_queue_index")
            .map_err(|e| e.to_string())?;
        if g.queue.is_empty() {
            drop(g);
            return Ok(SmtcState::default());
        }
        let next_idx = index.min(g.queue.len() - 1);
        let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(next_gen);
        if let Some(flag) = g.worker_stop.take() {
            flag.store(true, Ordering::Release);
        }
        let wj = g.worker_join.take();
        let pj = stop_range_proxy_locked(&mut g);
        let tr = g.queue[next_idx].clone();
        g.active = true;
        g.queue_index = next_idx;
        g.position_sec = 0.0;
        g.duration_sec = tr.duration_sec;
        set_paused_locked(&mut g, true);
        g.switching_track = true;
        g.worker_alive = false;
        g.active_source = None;
        set_pending_seek_locked(&mut g, None);
        g.last_updated = Instant::now();
        NATIVE_ACTIVE.store(true, Ordering::Release);
        let tag = g.backend_tag.clone();
        let req = build_auto_advance_dispatch_locked(&mut g, tag, next_idx, tr, next_gen);
        let sr = next_snapshot_rev();
        let st = snapshot_locked(&g);
        let qr = next_queue_rev();
        let qs = snapshot_queue_locked(&g);
        (req, wj, pj, sr, st, qr, qs)
    };
    publish_ui_snapshot(snap_rev, &snap);
    publish_ui_queue(q_rev, q_snap.0, q_snap.1, q_snap.2);
    retire_worker_join_async(prev_join);
    retire_worker_join_async(prev_proxy);
    notify_player_worker();
    wake_ui();
    if let Some(req) = next_req {
        req.invoke();
    }
    Ok(snap)
}

pub fn control(action: &str, value: Option<f64>) -> Result<SmtcState, String> {
    let act = action.trim().to_ascii_lowercase();
    match act.as_str() {
        "play" => {
            let mut g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(play)")
                .map_err(|e| e.to_string())?;
            if !g.active || g.queue.is_empty() {
                drop(g);
                return Ok(SmtcState::default());
            }
            if should_resurrect_dead_worker(
                g.active,
                g.switching_track,
                g.worker_alive,
                g.active_source.is_some(),
            ) {
                let target_pos = if g.duration_sec > 0.5 && g.position_sec >= g.duration_sec - 0.5 {
                    0.0
                } else {
                    g.position_sec.max(0.0)
                };
                let spec = g.active_source.clone().unwrap();
                let expected_gen = PLAY_SESSION_GEN.load(Ordering::Acquire);
                drop(g);
                return respawn_worker_from_spec(spec, target_pos, false, expected_gen);
            }
            if g.paused {
                set_paused_locked(&mut g, false);
                g.resuming_audio_clock = true;
                g.anchor_instant = None;
                g.last_updated = Instant::now();
            }
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            notify_player_worker();
            wake_ui();
            Ok(snap)
        }
        "pause" => {
            let mut g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(pause)")
                .map_err(|e| e.to_string())?;
            if !g.active || g.queue.is_empty() {
                drop(g);
                return Ok(SmtcState::default());
            }
            freeze_playhead_on_pause_locked(&mut g);
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            notify_player_worker();
            wake_ui();
            Ok(snap)
        }
        "toggle" => {
            let mut g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(toggle)")
                .map_err(|e| e.to_string())?;
            if !g.active || g.queue.is_empty() {
                drop(g);
                return Ok(SmtcState::default());
            }
            if g.paused {
                if should_resurrect_dead_worker(
                    g.active,
                    g.switching_track,
                    g.worker_alive,
                    g.active_source.is_some(),
                ) {
                    let target_pos =
                        if g.duration_sec > 0.5 && g.position_sec >= g.duration_sec - 0.5 {
                            0.0
                        } else {
                            g.position_sec.max(0.0)
                        };
                    let spec = g.active_source.clone().unwrap();
                    let expected_gen = PLAY_SESSION_GEN.load(Ordering::Acquire);
                    drop(g);
                    return respawn_worker_from_spec(spec, target_pos, false, expected_gen);
                }
                set_paused_locked(&mut g, false);
                g.resuming_audio_clock = true;
                g.anchor_instant = None;
                g.last_updated = Instant::now();
            } else {
                freeze_playhead_on_pause_locked(&mut g);
            }
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            notify_player_worker();
            wake_ui();
            Ok(snap)
        }
        "seek" => {
            if let Some(sec) = value {
                if !sec.is_finite() {
                    return Err("无效的跳转进度值".to_string());
                }
            }
            let mut g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(seek)")
                .map_err(|e| e.to_string())?;
            if !g.active || g.queue.is_empty() {
                drop(g);
                return Ok(SmtcState::default());
            }
            let mut did_seek = false;
            if let Some(sec) = value {
                let target = sec.max(0.0);
                let max_d = if g.duration_sec > 0.5 && g.duration_sec.is_finite() {
                    g.duration_sec
                } else {
                    target
                };
                let clamped = target.min(max_d);
                if should_resurrect_dead_worker(
                    g.active,
                    g.switching_track,
                    g.worker_alive,
                    g.active_source.is_some(),
                ) {
                    let keep_paused = g.paused;
                    let spec = g.active_source.clone().unwrap();
                    let expected_gen = PLAY_SESSION_GEN.load(Ordering::Acquire);
                    drop(g);
                    return respawn_worker_from_spec(spec, clamped, keep_paused, expected_gen);
                }
                g.position_sec = clamped;
                set_pending_seek_locked(&mut g, Some(clamped));
                g.anchor_instant = None;
                if !g.paused {
                    g.resuming_audio_clock = true;
                }
                g.last_updated = Instant::now();
                did_seek = true;
            }
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            if did_seek {
                notify_player_worker();
                wake_ui();
            }
            Ok(snap)
        }
        "volume" => {
            if let Some(v) = value {
                if !v.is_finite() {
                    return Err("无效的音量数值".to_string());
                }
            }
            let mut g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(volume)")
                .map_err(|e| e.to_string())?;
            if let Some(v) = value {
                let clamped = v.clamp(0.0, 1.0);
                g.volume = clamped;
                SAVED_VOLUME_BITS.store(clamped.to_bits(), Ordering::Release);
            }
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            Ok(snap)
        }
        "stop" => {
            let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            cancel_downloads_older_than_inner(next_gen);
            NATIVE_ACTIVE.store(false, Ordering::Release);
            NATIVE_PAUSED.store(false, Ordering::Release);
            match PLAYER.lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(stop)") {
                Ok(mut g) => {
                    let (wj, pj, sr, qr) = clear_player_fields_locked(&mut g);
                    drop(g);
                    publish_ui_snapshot(sr, &SmtcState::default());
                    publish_ui_queue(qr, false, Vec::new(), 0);
                    notify_player_worker();
                    retire_worker_join_async(wj);
                    retire_worker_join_async(pj);
                    wake_ui();
                    Ok(SmtcState::default())
                }
                Err(fault) => {
                    // Best-effort cleanup on poison so audio stops even while surfacing LockFault.
                    if matches!(fault, LockFault::Poisoned { .. }) {
                        let _ = stop_and_clear_timed(PLAYER_STOP_TIMEOUT);
                    } else {
                        publish_ui_snapshot(next_snapshot_rev(), &SmtcState::default());
                        publish_ui_queue(next_queue_rev(), false, Vec::new(), 0);
                        notify_player_worker();
                        wake_ui();
                    }
                    Err(fault.to_string())
                }
            }
        }
        "next" | "prev" => {
            let (next_req, prev_join, prev_proxy, snap_rev, snap, q_rev, q_snap): (
                Option<AutoAdvanceDispatch>,
                Option<JoinHandle<()>>,
                Option<JoinHandle<()>>,
                u64,
                SmtcState,
                u64,
                (bool, Vec<AgentTrackInput>, usize),
            ) = {
                let mut g = PLAYER
                    .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(next_prev)")
                    .map_err(|e| e.to_string())?;
                if !g.active || g.queue.is_empty() {
                    drop(g);
                    return Ok(SmtcState::default());
                }
                let len = g.queue.len();
                let next_idx = if act == "next" {
                    (g.queue_index + 1) % len
                } else if g.position_sec > 4.0 && !g.switching_track {
                    // Restart current track if >4s into track on Prev; resurrect dead worker if exited!
                    if should_resurrect_dead_worker(
                        g.active,
                        g.switching_track,
                        g.worker_alive,
                        g.active_source.is_some(),
                    ) {
                        let spec = g.active_source.clone().unwrap();
                        let expected_gen = PLAY_SESSION_GEN.load(Ordering::Acquire);
                        drop(g);
                        return respawn_worker_from_spec(spec, 0.0, false, expected_gen);
                    }
                    g.position_sec = 0.0;
                    set_pending_seek_locked(&mut g, Some(0.0));
                    g.anchor_instant = None;
                    if !g.paused {
                        g.resuming_audio_clock = true;
                    }
                    g.last_updated = Instant::now();
                    let sr = next_snapshot_rev();
                    let st = snapshot_locked(&g);
                    drop(g);
                    publish_ui_snapshot(sr, &st);
                    notify_player_worker();
                    wake_ui();
                    return Ok(st);
                } else if g.queue_index == 0 {
                    len - 1
                } else {
                    g.queue_index - 1
                };
                // Immediately invalidate the outgoing track's WASAPI render thread and any strictly
                // older in-flight stream download INSIDE `PLAYER` lock right when incrementing
                // `PLAY_SESSION_GEN`, so an older thread can NEVER cancel a newer generation!
                let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
                cancel_downloads_older_than_inner(next_gen);
                if let Some(flag) = g.worker_stop.take() {
                    flag.store(true, Ordering::Release);
                }
                let wj = g.worker_join.take();
                let pj = stop_range_proxy_locked(&mut g);
                let tr = g.queue[next_idx].clone();
                g.queue_index = next_idx;
                g.position_sec = 0.0;
                g.duration_sec = tr.duration_sec;
                g.awaiting_pause_settle = false;
                set_paused_locked(&mut g, true);
                g.switching_track = true;
                g.worker_alive = false;
                g.active_source = None;
                set_pending_seek_locked(&mut g, None);
                g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
                g.last_updated = Instant::now();
                let tag = g.backend_tag.clone();
                let req = build_auto_advance_dispatch_locked(&mut g, tag, next_idx, tr, next_gen);
                let sr = next_snapshot_rev();
                let st = snapshot_locked(&g);
                let qr = next_queue_rev();
                let qs = snapshot_queue_locked(&g);
                (req, wj, pj, sr, st, qr, qs)
            };
            publish_ui_snapshot(snap_rev, &snap);
            publish_ui_queue(q_rev, q_snap.0, q_snap.1, q_snap.2);
            retire_worker_join_async(prev_join);
            retire_worker_join_async(prev_proxy);
            notify_player_worker();
            wake_ui();
            if let Some(req) = next_req {
                req.invoke();
            }
            Ok(snap)
        }
        _ => {
            let g = PLAYER
                .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::control(unknown)")
                .map_err(|e| e.to_string())?;
            let rev = next_snapshot_rev();
            let snap = snapshot_locked(&g);
            drop(g);
            publish_ui_snapshot(rev, &snap);
            Ok(snap)
        }
    }
}

fn make_i64_propvariant(val: i64) -> PROPVARIANT {
    let mut pv = PROPVARIANT::default();
    unsafe {
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_I8;
        inner.Anonymous.hVal = val;
    }
    pv
}

fn resolve_natural_eof_locked(g: &mut PlayerShared) -> Option<AutoAdvanceDispatch> {
    if g.stop_after_current {
        g.stop_after_current = false;
        set_paused_locked(g, true);
        g.switching_track = false;
        g.worker_alive = false;
        g.position_sec = g.duration_sec;
        g.last_updated = Instant::now();
        return None;
    }
    let repeat_mode = g.repeat_mode;
    if g.queue.is_empty() {
        set_paused_locked(g, true);
        g.switching_track = false;
        g.worker_alive = false;
        g.last_updated = Instant::now();
        None
    } else if repeat_mode == RepeatMode::One || (repeat_mode == RepeatMode::All && g.queue.len() == 1) {
        let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(next_gen);
        g.position_sec = 0.0;
        g.switching_track = true;
        g.worker_alive = false;
        g.active_source = None;
        set_paused_locked(g, true);
        set_pending_seek_locked(g, None);
        g.last_updated = Instant::now();
        let tr = g.queue[g.queue_index].clone();
        let tag = g.backend_tag.clone();
        let idx = g.queue_index;
        build_auto_advance_dispatch_locked(g, tag, idx, tr, next_gen)
    } else if g.queue_index + 1 < g.queue.len() {
        let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(next_gen);
        g.queue_index += 1;
        let tr = g.queue[g.queue_index].clone();
        g.position_sec = 0.0;
        g.duration_sec = tr.duration_sec;
        g.switching_track = true;
        g.worker_alive = false;
        g.active_source = None;
        set_paused_locked(g, true);
        set_pending_seek_locked(g, None);
        g.last_updated = Instant::now();
        let tag = g.backend_tag.clone();
        let idx = g.queue_index;
        build_auto_advance_dispatch_locked(g, tag, idx, tr, next_gen)
    } else if repeat_mode == RepeatMode::All {
        let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        cancel_downloads_older_than_inner(next_gen);
        g.queue_index = 0;
        let tr = g.queue[0].clone();
        g.position_sec = 0.0;
        g.duration_sec = tr.duration_sec;
        g.switching_track = true;
        g.worker_alive = false;
        g.active_source = None;
        set_paused_locked(g, true);
        set_pending_seek_locked(g, None);
        g.last_updated = Instant::now();
        let tag = g.backend_tag.clone();
        build_auto_advance_dispatch_locked(g, tag, 0, tr, next_gen)
    } else {
        set_paused_locked(g, true);
        g.switching_track = false;
        g.worker_alive = false;
        g.position_sec = g.duration_sec;
        g.last_updated = Instant::now();
        None
    }
}

struct EventHandleGuard {
    handle: HANDLE,
}
impl Drop for EventHandleGuard {
    fn drop(&mut self) {
        let _ = unregister_player_wake_event_if_matches(self.handle.0 as usize);
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

struct WasapiRenderSession {
    active_device_id: String,
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: Option<(IAudioClock, u64)>,
    out_sr: u32,
    out_ch: usize,
    buf_frames: u32,
    evt_guard: Option<EventHandleGuard>,
    use_event_callback: bool,
}

unsafe fn query_wasapi_clock_ticks(s: &WasapiRenderSession) -> Option<u64> {
    let (ref clk, _) = s.clock.as_ref()?;
    let mut pos = 0u64;
    clk.GetPosition(&mut pos, None).ok()?;
    Some(pos)
}

unsafe fn query_wasapi_clock_delta_sec(
    s: &WasapiRenderSession,
    start_ticks: Option<u64>,
) -> Option<f64> {
    let (_, freq) = s.clock.as_ref()?;
    let base = start_ticks?;
    let cur = query_wasapi_clock_ticks(s)?;
    if cur < base {
        return None;
    }
    Some(((cur - base) as f64) / (*freq as f64))
}

unsafe fn read_immdevice_id(dev: &IMMDevice) -> String {
    match dev.GetId() {
        Ok(pwstr) => {
            let s = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
            s
        }
        Err(_) => String::new(),
    }
}

unsafe fn get_default_render_endpoint(
    enumerator: &IMMDeviceEnumerator,
) -> Result<IMMDevice, String> {
    enumerator
        .GetDefaultAudioEndpoint(eRender, eMultimedia)
        .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
        .map_err(|e| format!("找不到默认音频输出设备: {e}"))
}

unsafe fn query_default_render_device_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    let dev = get_default_render_endpoint(enumerator).ok()?;
    let id = read_immdevice_id(&dev);
    (!id.is_empty()).then_some(id)
}

unsafe fn open_wasapi_render_session(
    enumerator: &IMMDeviceEnumerator,
    preferred_device_id: Option<&str>,
    session_gen: u64,
) -> Result<WasapiRenderSession, String> {
    let dev: IMMDevice = if let Some(pid) = preferred_device_id
        .map(str::trim)
        .filter(|s| !audio_viz::is_follow_system_default_device_id(s))
    {
        let h_id = HSTRING::from(pid);
        match enumerator.GetDevice(&h_id) {
            Ok(d) => d,
            Err(_) => get_default_render_endpoint(enumerator)?,
        }
    } else {
        get_default_render_endpoint(enumerator)?
    };

    let active_device_id = read_immdevice_id(&dev);
    let mut client: IAudioClient = dev
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("激活 WASAPI 输出设备失败: {e}"))?;
    let wfx_ptr = client
        .GetMixFormat()
        .map_err(|e| format!("GetMixFormat 失败: {e}"))?;
    struct WfxGuard(*mut windows::Win32::Media::Audio::WAVEFORMATEX);
    impl Drop for WfxGuard {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
    let _wfx_g = WfxGuard(wfx_ptr);
    let wfx = std::ptr::read_unaligned(wfx_ptr);
    let out_sr = wfx.nSamplesPerSec.max(8000);
    let out_ch = wfx.nChannels.max(1) as usize;
    let is_float = if wfx.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if wfx.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE_TAG {
        let ext = std::ptr::read_unaligned(wfx_ptr as *const WAVEFORMATEXTENSIBLE);
        let sf = ext.SubFormat;
        sf == SUBTYPE_IEEE_FLOAT
    } else {
        false
    };
    if !is_float || wfx.wBitsPerSample != 32 {
        return Err("默认音频设备混合格式非 32-bit Float，暂不支持输出".to_string());
    }

    let evt_guard = CreateEventW(None, false, false, PCWSTR::null())
        .ok()
        .map(|handle| EventHandleGuard { handle });
    let mut use_event_callback = false;
    if let Some(ref eg) = evt_guard {
        if client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                600_000,
                0,
                wfx_ptr,
                None,
            )
            .is_ok()
            && client.SetEventHandle(eg.handle).is_ok()
        {
            let _ = register_player_wake_event_for_gen(session_gen, eg.handle.0 as usize);
            use_event_callback = true;
        }
    }
    if !use_event_callback {
        client = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("激活 WASAPI 输出设备失败: {e}"))?;
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 600_000, 0, wfx_ptr, None)
            .map_err(|e| format!("WASAPI Initialize 失败: {e}"))?;
    }

    let buf_frames = client
        .GetBufferSize()
        .map_err(|e| format!("GetBufferSize: {e}"))?;
    let render: IAudioRenderClient = client
        .GetService()
        .map_err(|e| format!("IAudioRenderClient: {e}"))?;
    let clock = client.GetService::<IAudioClock>().ok().and_then(|clk| {
        clk.GetFrequency()
            .ok()
            .filter(|&f| f > 0)
            .map(|freq| (clk, freq))
    });

    Ok(WasapiRenderSession {
        active_device_id,
        client,
        render,
        clock,
        out_sr,
        out_ch,
        buf_frames,
        evt_guard,
        use_event_callback,
    })
}

enum AudioSourceReader {
    MediaFoundation(IMFSourceReader),
    OggBuiltIn(Box<crate::ogg_decoder::OggAudioReader>),
}

impl AudioSourceReader {
    unsafe fn seek_to(&mut self, clamped_sec: f64) -> Result<(), String> {
        match self {
            Self::MediaFoundation(reader) => {
                let ticks = (clamped_sec * TICKS_PER_SEC).round() as i64;
                let pv = make_i64_propvariant(ticks);
                reader
                    .SetCurrentPosition(&GUID_NULL, &pv)
                    .map_err(|e| e.to_string())
            }
            Self::OggBuiltIn(ogg) => ogg.seek_to(clamped_sec),
        }
    }
}

struct OpenedMfReader {
    reader: AudioSourceReader,
    src_sr: u32,
    src_ch: usize,
    native_sr: u32,
    native_ch: u16,
    native_bps: Option<u16>,
    file_dur_sec: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MfReadFlagAction {
    Error,
    EndOfStream,
    MediaTypeChanged,
    StreamTick,
    Data,
}

#[inline]
fn classify_mf_read_flags(flags: u32) -> MfReadFlagAction {
    if (flags & MF_SOURCE_READERF_ERROR) != 0 {
        MfReadFlagAction::Error
    } else if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
        MfReadFlagAction::EndOfStream
    } else if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
        MfReadFlagAction::MediaTypeChanged
    } else if (flags & MF_SOURCE_READERF_STREAMTICK) != 0 {
        MfReadFlagAction::StreamTick
    } else {
        MfReadFlagAction::Data
    }
}

fn open_builtin_ogg_reader(
    source_url_or_path: &str,
    stream: &ResolvedAudioStream,
) -> Result<OpenedMfReader, String> {
    let ogg = crate::ogg_decoder::OggAudioReader::open(source_url_or_path, &stream.file_ext)?;
    let src_sr = ogg.src_sr;
    let src_ch = ogg.src_ch;
    let native_sr = ogg.native_sr;
    let native_ch = ogg.native_ch;
    let native_bps = ogg.native_bps;
    let file_dur_sec = ogg.file_dur_sec;
    Ok(OpenedMfReader {
        reader: AudioSourceReader::OggBuiltIn(Box::new(ogg)),
        src_sr,
        src_ch,
        native_sr,
        native_ch,
        native_bps,
        file_dur_sec,
    })
}

unsafe fn open_mf_source_reader(
    source_url_or_path: &str,
    stream: &ResolvedAudioStream,
) -> Result<OpenedMfReader, String> {
    let is_local = !is_http_media_url(Path::new(source_url_or_path));
    let prefer_builtin_ogg = is_ogg_source(source_url_or_path, stream)
        || (is_local && crate::ogg_decoder::is_ogg_magic_file(Path::new(source_url_or_path)));
    if prefer_builtin_ogg {
        return open_builtin_ogg_reader(source_url_or_path, stream);
    }

    let hpath = HSTRING::from(source_url_or_path);
    let reader = match MFCreateSourceReaderFromURL(&hpath, None) {
        Ok(r) => r,
        Err(e) => {
            let hr_u32 = e.code().0 as u32;
            if hr_u32 == MF_E_UNSUPPORTED_BYTESTREAM_TYPE
                && is_local
                && crate::ogg_decoder::is_ogg_magic_file(Path::new(source_url_or_path))
            {
                return open_builtin_ogg_reader(source_url_or_path, stream);
            }
            return Err(format_mf_decode_error(
                source_url_or_path,
                stream,
                hr_u32,
                "无法解码音频流",
                &e.to_string(),
            ));
        }
    };

    // Query native compressed/lossless audio stream attributes BEFORE requesting f32 PCM decode
    let mut native_sr = 0u32;
    let mut native_ch = 0u16;
    let mut native_bps: Option<u16> = None;
    if let Ok(native_ty) =
        reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
    {
        if let Ok(sr) = native_ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
            if sr >= 8000 {
                native_sr = sr;
            }
        }
        if let Ok(ch) = native_ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) {
            if ch >= 1 {
                native_ch = ch as u16;
            }
        }
        if let Ok(bps) = native_ty.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) {
            if (8..=64).contains(&bps) {
                native_bps = Some(bps as u16);
            }
        }
    }

    let req_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
    let _ = req_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
    let _ = req_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
    reader
        .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &req_type)
        .map_err(|e| {
            format_mf_decode_error(
                source_url_or_path,
                stream,
                e.code().0 as u32,
                "设置浮点解码格式失败",
                &e.to_string(),
            )
        })?;

    let out_type = reader
        .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
        .map_err(|e| format!("读取解码格式失败: {e}"))?;
    let src_ch = out_type
        .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
        .unwrap_or(2)
        .max(1) as usize;
    let src_sr = out_type
        .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
        .unwrap_or(44100)
        .max(8000);

    let mut file_dur_sec = 0.0f64;
    if let Ok(pv) = reader.GetPresentationAttribute(
        MF_SOURCE_READER_MEDIASOURCE.0 as u32,
        &MF_PD_DURATION,
    ) {
        let h = pv.Anonymous.Anonymous.Anonymous.uhVal;
        if h > 0 {
            file_dur_sec = (h as f64) / TICKS_PER_SEC;
        }
    }

    Ok(OpenedMfReader {
        reader: AudioSourceReader::MediaFoundation(reader),
        src_sr,
        src_ch,
        native_sr,
        native_ch,
        native_bps,
        file_dur_sec,
    })
}

/// Publishes an exact hardware-synced audible playhead anchor into `PLAYER` and `LAST_UI_SNAPSHOT`.
/// When `expect_paused` is false and `arm_extrapolation` is true, clears `resuming_audio_clock`
/// and sets `anchor_instant = Some(now)` so extrapolation starts only once real audible frames
/// are draining through WASAPI. When `arm_extrapolation` is false (right after `IAudioClient::Start()`
/// before the DAC ring has drained > 1ms), keeps `resuming_audio_clock = true` and
/// `anchor_instant = None` so `snapshot_locked` holds cleanly at `pos_sec` without snapping back.
fn sync_audible_clock_to_player_ex(
    gen: u64,
    pos_sec: f64,
    expect_paused: bool,
    force_wake: bool,
    blocking_lock: bool,
    arm_extrapolation: bool,
) -> bool {
    let now = Instant::now();
    let lock_res = if blocking_lock {
        PLAYER
            .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_clock_sync")
            .ok()
    } else {
        PLAYER
            .try_lock_tracked("native_player::render_playhead_sync")
            .ok()
            .flatten()
    };
    let Some(mut g) = lock_res else {
        return false;
    };
    if PLAY_SESSION_GEN.load(Ordering::Acquire) != gen
        || g.paused != expect_paused
        || g.pending_seek_sec.is_some()
    {
        return false;
    }
    let prev_expected = if !g.paused && !g.resuming_audio_clock {
        if let Some(t0) = g.anchor_instant {
            g.position_sec + t0.elapsed().as_secs_f64()
        } else {
            g.position_sec
        }
    } else {
        g.position_sec
    };
    let clamped_pos = if g.duration_sec > 0.5 && g.duration_sec.is_finite() {
        pos_sec.clamp(0.0, g.duration_sec)
    } else {
        pos_sec.max(0.0)
    };
    let drift_sec = (clamped_pos - prev_expected).abs();
    let should_wake =
        force_wake || (arm_extrapolation && g.resuming_audio_clock) || drift_sec > 0.030;
    g.position_sec = clamped_pos;
    if expect_paused {
        g.resuming_audio_clock = false;
        g.awaiting_pause_settle = false;
        g.anchor_instant = None;
        g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
    } else if arm_extrapolation {
        g.resuming_audio_clock = false;
        g.awaiting_pause_settle = false;
        g.anchor_instant = Some(now);
        g.timeline_epoch = g.timeline_epoch.wrapping_add(1).max(1);
    } else {
        g.resuming_audio_clock = true;
        g.anchor_instant = None;
    }
    g.last_updated = now;
    let rev = next_snapshot_rev();
    let st = snapshot_locked(&g);
    let settled_epoch = g.timeline_epoch;
    drop(g);
    if expect_paused || arm_extrapolation {
        // Return epoch via side-channel helper when needed; see `sync_audible_clock_with_seek_settle`.
        let _ = settled_epoch;
    }
    publish_ui_snapshot(rev, &st);
    crate::plugins::clock_shm::publish_live_anchor(st.active, st.active && !expect_paused && arm_extrapolation, st.active && expect_paused, clamped_pos, st.duration_sec, crate::binaural_dsp::fast_binaural_latency_sec(), settled_epoch.max(0) as u64);
    crate::plugins::companion_gateway::publish_playback_if_running(&st.title, &st.artist, &st.album, st.active && !expect_paused && arm_extrapolation, st.active && expect_paused, clamped_pos, st.duration_sec, &st.backend_mode);
    if should_wake {
        wake_ui();
    }
    true
}

fn sync_audible_clock_and_settle_seek(
    gen: u64,
    pos_sec: f64,
    expect_paused: bool,
    force_wake: bool,
    blocking_lock: bool,
    arm_extrapolation: bool,
    settle_seq: &mut Option<u64>,
) -> bool {
    let synced = sync_audible_clock_to_player_ex(
        gen,
        pos_sec,
        expect_paused,
        force_wake,
        blocking_lock,
        arm_extrapolation,
    );
    if synced && (expect_paused || arm_extrapolation) {
        if let Some(seq) = settle_seq.take() {
            let ep = LAST_UI_SNAPSHOT
                .read()
                .map(|s| s.state.timeline_updated_univ)
                .unwrap_or(0);
            mark_seek_settled_with_epoch(seq, ep);
        }
    }
    synced
}

/// Publishes an exact hardware-synced audible playhead anchor into `PLAYER` and `LAST_UI_SNAPSHOT`.
/// When `expect_paused` is false, clears `resuming_audio_clock` and sets `anchor_instant = Some(now)`.
fn sync_audible_clock_to_player(
    gen: u64,
    pos_sec: f64,
    expect_paused: bool,
    force_wake: bool,
    blocking_lock: bool,
) -> bool {
    sync_audible_clock_to_player_ex(gen, pos_sec, expect_paused, force_wake, blocking_lock, true)
}

/// Publishes the decoded stream specs (codec tier, bitrate, sample rate, channels, bit depth) and
/// the real duration of the current session into `PLAYER` and the UI snapshot.
/// `quality_suffix` is appended to the quality label (for example the bit-perfect output format).
fn publish_decoded_specs(
    gen: u64,
    stream: &ResolvedAudioStream,
    cached_header: &(u64, Vec<u8>, usize),
    proxy_observed: Option<&Arc<Mutex<RangeProxyObserved>>>,
    (disp_sr, disp_ch, native_bps): (u32, u16, Option<u16>),
    file_dur_sec: f64,
    quality_suffix: Option<&str>,
) {
    let fallback_dur = if file_dur_sec > 0.5 {
        file_dur_sec
    } else {
        PLAYER
            .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_fallback_duration")
            .map(|g| g.duration_sec)
            .unwrap_or(0.0)
    };
    let (eff_len, eff_head): (u64, Vec<u8>) = if let Some(obs) = proxy_observed {
        let g = obs.lock().unwrap_or_else(|e| e.into_inner());
        (g.content_length.unwrap_or(0), g.head_buf.clone())
    } else {
        let (file_len, ref head_buf, head_len) = *cached_header;
        (file_len, head_buf[..head_len.min(head_buf.len())].to_vec())
    };
    let specs = inspect_audio_file_specs_with_native_bps(
        eff_len,
        &eff_head,
        stream,
        disp_sr,
        disp_ch,
        native_bps,
        fallback_dur,
    );
    let snap_update = if let Ok(mut g) =
        PLAYER.lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_update_specs")
    {
        if PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            if file_dur_sec > 0.5 {
                g.duration_sec = file_dur_sec;
            }
            let mut label = format!("{} · {}kbps", specs.tier_label, specs.bitrate_kbps);
            if let Some(sfx) = quality_suffix {
                label.push_str(" · ");
                label.push_str(sfx);
            }
            g.audio_quality = Some(label);
            g.stream_specs = Some(specs);
            Some((next_snapshot_rev(), snapshot_locked(&g)))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((rev, st)) = snap_update {
        publish_ui_snapshot(rev, &st);
        wake_ui();
    }
}

/// How one pass over a track ended.
enum PassEnd {
    Done,
    /// The bit-perfect switch turned on mid-track: play the track again from this position
    /// reusing the already-probed lossless source.
    RestartBitPerfect(f64, Box<bitperfect::LosslessSource>),
}

fn render_audio_source_loop(
    source_url_or_path: &str,
    stream: &ResolvedAudioStream,
    cached_header: (u64, Vec<u8>, usize),
    proxy_observed: Option<Arc<Mutex<RangeProxyObserved>>>,
    proxy_exit_guard: Option<ProxyExitGuard>,
    initial_seek_sec: f64,
    gen: u64,
    stop: &AtomicBool,
) -> Result<(), String> {
    // Kept alive across passes: the Range proxy must outlive every pass over this track.
    let _proxy_guard = proxy_exit_guard;
    let mut seek_sec = initial_seek_sec;
    let mut preopened_lossless: Option<Box<bitperfect::LosslessSource>> = None;
    loop {
        match render_audio_source_pass(
            source_url_or_path,
            stream,
            cached_header.clone(),
            proxy_observed.clone(),
            seek_sec,
            preopened_lossless.take(),
            gen,
            stop,
        )? {
            PassEnd::Done => return Ok(()),
            PassEnd::RestartBitPerfect(pos, src) => {
                seek_sec = pos;
                preopened_lossless = Some(src);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_audio_source_pass(
    source_url_or_path: &str,
    stream: &ResolvedAudioStream,
    cached_header: (u64, Vec<u8>, usize),
    proxy_observed: Option<Arc<Mutex<RangeProxyObserved>>>,
    mut initial_seek_sec: f64,
    preopened_lossless: Option<Box<bitperfect::LosslessSource>>,
    gen: u64,
    stop: &AtomicBool,
) -> Result<PassEnd, String> {
    if stop.load(Ordering::Acquire) || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen {
        return Ok(PassEnd::Done);
    }

    // Bit-perfect path: lossless integer PCM straight to a WASAPI exclusive stream.
    // Lossy or unreadable sources keep the regular shared-mode path below.
    if bitperfect::is_enabled() {
        let probe = match preopened_lossless {
            Some(src) => bitperfect::Probe::Lossless(src),
            None => bitperfect::open_lossless_source(source_url_or_path, stream),
        };
        match probe {
            bitperfect::Probe::Lossless(source) => {
                match bitperfect::render_bitperfect_loop(
                    source,
                    source_url_or_path,
                    stream,
                    &cached_header,
                    proxy_observed.as_ref(),
                    initial_seek_sec,
                    gen,
                    stop,
                )? {
                    bitperfect::BpEnd::Done => return Ok(PassEnd::Done),
                    // Switched off mid-track: continue below from where it was.
                    bitperfect::BpEnd::SwitchToRegular(pos) => initial_seek_sec = pos,
                }
            }
            other => bitperfect::note_regular_path(gen, other),
        }
    }
    // Switch changes seen from here on move the track to the bit-perfect path.
    let mut bitperfect_seen = bitperfect::switch_epoch();
    let mut restart_bp: Option<(f64, Box<bitperfect::LosslessSource>)> = None;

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

        MFStartup(MF_VERSION, MFSTARTUP_FULL)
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

        let opened = open_mf_source_reader(source_url_or_path, stream)?;
        let mut reader = opened.reader;
        let mut src_ch = opened.src_ch;
        let mut src_sr = opened.src_sr;
        let native_sr = opened.native_sr;
        let native_ch = opened.native_ch;
        let native_bps = opened.native_bps;
        let file_dur_sec = opened.file_dur_sec;

        let mut seek_base_sec: f64 = 0.0;
        let mut pending_seek_align: Option<(f64, bool, usize)> = None;
        let mut pending_seek_settle_seq: Option<u64> = None;
        if initial_seek_sec > 0.05 && initial_seek_sec.is_finite() {
            let init_seq = SEEK_DISPATCH_SEQ.load(Ordering::Acquire);
            if init_seq > 0 {
                pending_seek_settle_seq = Some(init_seq);
            }
            let clamped_init = if file_dur_sec > 0.5 {
                initial_seek_sec.clamp(0.0, (file_dur_sec - 0.05).max(0.0))
            } else {
                initial_seek_sec.max(0.0)
            };
            match reader.seek_to(clamped_init) {
                Ok(()) => {
                    seek_base_sec = clamped_init;
                    pending_seek_align = Some((clamped_init, false, 0));
                }
                Err(e) => {
                    crate::logger::warn(
                        "native_player",
                        &format!("Initial seek({clamped_init:.2}s) failed: {e}"),
                    );
                }
            }
        }

        // Update real decoded specs & duration from cached header or Range proxy observed bytes
        {
            let disp_sr = if native_sr >= 8000 { native_sr } else { src_sr };
            let disp_ch = if native_ch >= 1 {
                native_ch
            } else {
                src_ch as u16
            };
            publish_decoded_specs(
                gen,
                stream,
                &cached_header,
                proxy_observed.as_ref(),
                (disp_sr, disp_ch, native_bps),
                file_dur_sec,
                None,
            );
        }

        // Open WASAPI shared audio render endpoint (respecting preferred output device or Follow System Default)
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        let mut last_dev_epoch = audio_viz::output_device_epoch();
        let mut cur_preferred_id = audio_viz::get_preferred_output_device_id();
        let mut wasapi: Option<WasapiRenderSession> = Some(open_wasapi_render_session(
            &enumerator,
            cur_preferred_id.as_deref(),
            gen,
        )?);
        let init_out_sr = wasapi.as_ref().unwrap().out_sr;
        let mut step_src_per_out = (src_sr as f64) / (init_out_sr as f64);
        let mut resampler = PolyphaseSincResampler::new(src_sr, init_out_sr);
        let initial_paused = PLAYER
            .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_initial_paused")
            .map(|g| g.paused)
            .unwrap_or(false);
        let mut client_running = false;
        let mut force_rebind = false;
        let mut need_resume_wake = true;
        let mut awaiting_audible_onset = !initial_paused;
        let mut audible_onset_base_sec = seek_base_sec;
        let mut started_at: Option<Instant> = None;
        let mut frames_written_since_start: u64 = 0;
        let mut clock_start_ticks: Option<u64> = None;
        if !initial_paused {
            // Hold `anchor_instant = None` (`resuming_audio_clock = true`) until the first
            // aligned post-decode frames start draining through WASAPI (> 1ms).
            let _ = sync_audible_clock_to_player_ex(
                gen,
                seek_base_sec,
                false,
                true,
                true,
                false,
            );
        }
        let mut need_reset_on_resume = false;
        let mut last_default_probe = Instant::now();
        let mut consecutive_rebind_errs = 0usize;
        let mut read_error_recoveries = 0usize;
        const MAX_READ_ERROR_RECOVERIES: usize = 1;

        // Decoded stereo f32 ring buffer at `src_sr`
        let mut pcm_stereo: VecDeque<[f32; 2]> = VecDeque::with_capacity(src_sr as usize);
        let mut ogg_pcm_buf: Vec<f32> = Vec::new();
        let mut eof = false;
        let mut played_src_frames: f64 = 0.0;
        let mut last_state_sync = Instant::now();
        let mut natural_finished = false;

        while !stop.load(Ordering::Acquire) && PLAY_SESSION_GEN.load(Ordering::Acquire) == gen {
            // 1. Check pause, volume, and pending seek (lock-free fast path at 50-100 Hz;
            //    only acquires `PLAYER` mutex when a seek was actually armed!)
            let (paused, vol, seek_req) = if !PENDING_SEEK_ARMED.load(Ordering::Acquire) {
                (
                    NATIVE_PAUSED.load(Ordering::Acquire),
                    f64::from_bits(SAVED_VOLUME_BITS.load(Ordering::Acquire)) as f32,
                    None,
                )
            } else {
                let Ok(mut g) =
                    PLAYER.lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_tick")
                else {
                    break;
                };
                let sk = g.pending_seek_sec.take();
                PENDING_SEEK_ARMED.store(false, Ordering::Release);
                (g.paused, g.volume as f32, sk)
            };

            if let Some(target_sec) = seek_req {
                let req_seq = SEEK_DISPATCH_SEQ.load(Ordering::Acquire);
                if req_seq > 0 {
                    pending_seek_settle_seq = Some(req_seq);
                }
                let clamped_target = if file_dur_sec > 0.5 {
                    target_sec.clamp(0.0, (file_dur_sec - 0.05).max(0.0))
                } else {
                    target_sec.max(0.0)
                };
                let seek_ok = match reader.seek_to(clamped_target) {
                    Ok(()) => true,
                    Err(first_err) => {
                        crate::logger::warn(
                            "native_player",
                            &format!(
                                "Audio seek({clamped_target:.2}s) failed ({first_err}); reopening reader once"
                            ),
                        );
                        match open_mf_source_reader(source_url_or_path, stream) {
                            Ok(mut reopened) => {
                                let seek_res = if clamped_target > 0.05 {
                                    reopened.reader.seek_to(clamped_target)
                                } else {
                                    Ok(())
                                };
                                match seek_res {
                                    Ok(()) => {
                                        if reopened.src_sr != src_sr || reopened.src_ch != src_ch {
                                            src_sr = reopened.src_sr;
                                            src_ch = reopened.src_ch;
                                            if let Some(ref s) = wasapi {
                                                step_src_per_out =
                                                    (src_sr as f64) / (s.out_sr as f64);
                                                resampler.reconfigure(src_sr, s.out_sr);
                                            }
                                            force_rebind = true;
                                        }
                                        reader = reopened.reader;
                                        true
                                    }
                                    Err(second_err) => {
                                        crate::logger::error(
                                            "native_player",
                                            &format!(
                                                "Audio seek recovery({clamped_target:.2}s) failed: {second_err}"
                                            ),
                                        );
                                        false
                                    }
                                }
                            }
                            Err(open_err) => {
                                crate::logger::error(
                                    "native_player",
                                    &format!(
                                        "MF seek recovery reopen failed for {clamped_target:.2}s: {open_err}"
                                    ),
                                );
                                false
                            }
                        }
                    }
                };
                if seek_ok {
                    pcm_stereo.clear();
                    eof = false;
                    resampler.reset();
                    played_src_frames = 0.0;
                    seek_base_sec = clamped_target;
                    let allow_reopen_retry = !is_http_media_url(Path::new(source_url_or_path));
                    pending_seek_align = Some((clamped_target, allow_reopen_retry, 0));
                    read_error_recoveries = 0;
                    if client_running && !paused {
                        let mut wasapi_reset_ok = true;
                        if let Some(ref s) = wasapi {
                            if let Err(e) = s.client.Stop() {
                                crate::logger::warn(
                                    "native_player",
                                    &format!("WASAPI Stop() on seek failed: {e}"),
                                );
                                wasapi_reset_ok = false;
                            }
                            if wasapi_reset_ok {
                                if let Err(e) = s.client.Reset() {
                                    crate::logger::warn(
                                        "native_player",
                                        &format!("WASAPI Reset() on seek failed: {e}"),
                                    );
                                    wasapi_reset_ok = false;
                                }
                            }
                            if wasapi_reset_ok && s.client.GetCurrentPadding().unwrap_or(1) > 0 {
                                wasapi_reset_ok = false;
                            }
                        } else {
                            wasapi_reset_ok = false;
                        }
                        // Defer `IAudioClient::Start()` until Step 2 finishes `pending_seek_align`
                        // pre-roll trimming & PCM refill so the audio clock never ticks before
                        // aligned post-seek audio is ready in the buffer!
                        client_running = false;
                        started_at = None;
                        frames_written_since_start = 0;
                        clock_start_ticks = None;
                        need_reset_on_resume = false;
                        if wasapi_reset_ok {
                            awaiting_audible_onset = true;
                            audible_onset_base_sec = seek_base_sec;
                            need_resume_wake = true;
                            let _ = sync_audible_clock_to_player_ex(
                                gen,
                                seek_base_sec,
                                false,
                                true,
                                true,
                                false,
                            );
                        } else {
                            force_rebind = true;
                        }
                    } else {
                        need_reset_on_resume = true;
                        if paused {
                            let _ = sync_audible_clock_and_settle_seek(
                                gen,
                                seek_base_sec,
                                true,
                                true,
                                true,
                                true,
                                &mut pending_seek_settle_seq,
                            );
                        }
                    }
                } else {
                    // Restore truthful audible position in UI instead of silently diverging
                    let cur_padding = wasapi
                        .as_ref()
                        .and_then(|s| s.client.GetCurrentPadding().ok())
                        .unwrap_or(0);
                    let actual_pos = compute_audible_position_sec(
                        seek_base_sec,
                        played_src_frames,
                        cur_padding,
                        step_src_per_out,
                        src_sr,
                    );
                    let _ = sync_audible_clock_and_settle_seek(
                        gen,
                        actual_pos,
                        paused,
                        true,
                        true,
                        true,
                        &mut pending_seek_settle_seq,
                    );
                    if eof {
                        return Err("跳转音频进度失败，请重新播放该曲目".to_string());
                    }
                }
            }

            // Zero-wakeup pause: stop IAudioClient, sync exact audible hardware position, and park on Condvar.
            // Never nest `PLAYER` inside `PLAYER_WAKE`: read wake seq first, check `PLAYER` unlocked from `PLAYER_WAKE`,
            // then wait on `PLAYER_WAKE` only if wake seq did not advance (zero missed wakeups, leaf `PLAYER_WAKE`).
            if paused {
                if client_running {
                    let mut exact_pause_pos: Option<f64> = None;
                    if let Some(ref s) = wasapi {
                        if let Err(e) = s.client.Stop() {
                            crate::logger::warn(
                                "native_player",
                                &format!("WASAPI Stop() on pause failed: {e}; scheduling rebind"),
                            );
                            force_rebind = true;
                        }
                        let cur_padding = s.client.GetCurrentPadding().unwrap_or(0);
                        let mut p = compute_audible_position_sec(
                            seek_base_sec,
                            played_src_frames,
                            cur_padding,
                            step_src_per_out,
                            src_sr,
                        );
                        if awaiting_audible_onset {
                            if let Some(hw_sec) = query_wasapi_clock_delta_sec(s, clock_start_ticks)
                            {
                                if hw_sec.is_finite() && hw_sec > 0.005 {
                                    p = p.max(audible_onset_base_sec + hw_sec);
                                }
                            }
                        }
                        exact_pause_pos = Some(p);
                    }
                    client_running = false;
                    awaiting_audible_onset = false;
                    started_at = None;
                    frames_written_since_start = 0;
                    clock_start_ticks = None;
                    if let Some(pos) = exact_pause_pos {
                        let _ = sync_audible_clock_to_player(gen, pos, true, true, true);
                    }
                } else {
                    let need_idle_settle = PLAYER
                        .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_pause_settle")
                        .map(|pg| pg.paused && pg.awaiting_pause_settle)
                        .unwrap_or(false);
                    if need_idle_settle {
                        let idle_pos = compute_audible_position_sec(
                            seek_base_sec,
                            played_src_frames,
                            0,
                            step_src_per_out,
                            src_sr,
                        );
                        let _ = sync_audible_clock_to_player(gen, idle_pos, true, true, true);
                    }
                }
                let (_, cvar) = &*PLAYER_WAKE;
                loop {
                    if stop.load(Ordering::Acquire)
                        || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen
                    {
                        break;
                    }
                    let seen_seq = {
                        let wg = lock_player_wake();
                        wg.0
                    };
                    let still_paused = match PLAYER
                        .lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_pause_check")
                    {
                        Ok(pg) => pg.paused && pg.pending_seek_sec.is_none(),
                        Err(_) => false,
                    };
                    if !still_paused {
                        break;
                    }
                    let wg = lock_player_wake();
                    if stop.load(Ordering::Acquire)
                        || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen
                    {
                        break;
                    }
                    if wg.0 != seen_seq {
                        continue;
                    }
                    let _wg_after = cvar.wait(wg).unwrap_or_else(|e| {
                        if !PLAYER_WAKE_POISON_LOGGED.swap(true, Ordering::AcqRel) {
                            crate::logger::error(
                                "native_player",
                                "PLAYER_WAKE poisoned across cvar.wait; recovering",
                            );
                        }
                        e.into_inner()
                    });
                }
                need_resume_wake = true;
                continue;
            }

            // Bit-perfect switched on mid-track: if this track is lossless, hand over the opened
            // source at the current position without probing a second time.
            if bitperfect::switch_epoch() != bitperfect_seen {
                bitperfect_seen = bitperfect::switch_epoch();
                if bitperfect::is_enabled() {
                    match bitperfect::open_lossless_source(source_url_or_path, stream) {
                        bitperfect::Probe::Lossless(src) => {
                            restart_bp = Some((get_playback_state().position_sec.max(0.0), src));
                            break;
                        }
                        other => bitperfect::note_regular_path(gen, other),
                    }
                }
            }

            // Live WASAPI output-device rebind when user switches output device / toggles "跟随系统默认"
            // or changes the Windows OS default audio output device while playing.
            let mut need_rebind = force_rebind;
            force_rebind = false;
            let epoch_now = audio_viz::output_device_epoch();
            if epoch_now != last_dev_epoch {
                last_dev_epoch = epoch_now;
                cur_preferred_id = audio_viz::get_preferred_output_device_id();
                last_default_probe = Instant::now();
                let active_id = wasapi
                    .as_ref()
                    .map(|s| s.active_device_id.as_str())
                    .unwrap_or("");
                let desired_id = match cur_preferred_id.as_deref() {
                    Some(pid) => Some(pid.to_string()),
                    None => query_default_render_device_id(&enumerator),
                };
                if desired_id.as_deref() != Some(active_id) || active_id.is_empty() {
                    need_rebind = true;
                }
            } else if cur_preferred_id.is_none()
                && last_default_probe.elapsed() >= Duration::from_millis(650)
            {
                last_default_probe = Instant::now();
                if let (Some(def_id), Some(ref s)) =
                    (query_default_render_device_id(&enumerator), &wasapi)
                {
                    if def_id != s.active_device_id {
                        need_rebind = true;
                    }
                }
            }

            if need_rebind || wasapi.is_none() {
                if let Some(ref s) = wasapi {
                    let _ = s.client.Stop();
                    if let Ok(discarded_pad) = s.client.GetCurrentPadding() {
                        played_src_frames = subtract_discarded_padding_from_played_frames(
                            played_src_frames,
                            discarded_pad,
                            step_src_per_out,
                        );
                    }
                }
                wasapi = None;
                client_running = false;
                started_at = None;
                frames_written_since_start = 0;
                clock_start_ticks = None;
                need_reset_on_resume = false;
                cur_preferred_id = audio_viz::get_preferred_output_device_id();
                match open_wasapi_render_session(&enumerator, cur_preferred_id.as_deref(), gen) {
                    Ok(new_s) => {
                        step_src_per_out = (src_sr as f64) / (new_s.out_sr as f64);
                        resampler.reconfigure(src_sr, new_s.out_sr);
                        wasapi = Some(new_s);
                        client_running = false;
                        consecutive_rebind_errs = 0;
                    }
                    Err(_) => {
                        consecutive_rebind_errs += 1;
                        if consecutive_rebind_errs >= 3 {
                            return Err("音频输出设备切换失败，请检查输出设备设置".to_string());
                        }
                        thread::sleep(Duration::from_millis(60));
                        continue;
                    }
                }
            }

            // 2. Refill decoded PCM ring buffer if below ~0.25s (and align post-seek timestamps BEFORE starting WASAPI!)
            const MAX_CONSECUTIVE_EMPTY_READS: usize = 32;
            const MAX_CONSECUTIVE_STREAM_TICKS: usize = 256;
            const MAX_SEEK_PREROLL_SAMPLES: usize = 2048;
            let mut empty_reads = 0usize;
            let mut consecutive_stream_ticks = 0usize;
            let refill_target = compute_wasapi_refill_target(
                src_sr,
                wasapi.as_ref().map(|s| s.buf_frames),
                step_src_per_out,
            );
            while !eof && pcm_stereo.len() < refill_target {
                if stop.load(Ordering::Acquire) || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen {
                    break;
                }
                if let AudioSourceReader::OggBuiltIn(ref mut ogg) = reader {
                    let before_len = pcm_stereo.len();
                    match ogg.read_interleaved_f32(&mut ogg_pcm_buf) {
                        Ok(crate::ogg_decoder::OggReadChunk::EndOfStream) => {
                            eof = true;
                            break;
                        }
                        Ok(crate::ogg_decoder::OggReadChunk::FormatChanged {
                            src_sr: new_sr,
                            src_ch: new_ch,
                        }) => {
                            if new_sr != src_sr || new_ch != src_ch {
                                let cur_padding = wasapi
                                    .as_ref()
                                    .and_then(|s| s.client.GetCurrentPadding().ok())
                                    .unwrap_or(0);
                                seek_base_sec = compute_audible_position_sec(
                                    seek_base_sec,
                                    played_src_frames,
                                    cur_padding,
                                    step_src_per_out,
                                    src_sr,
                                );
                                played_src_frames = 0.0;
                                pcm_stereo.clear();
                                resampler.reset();
                                src_sr = new_sr;
                                src_ch = new_ch;
                                if let Some(ref s) = wasapi {
                                    step_src_per_out = (src_sr as f64) / (s.out_sr as f64);
                                    resampler.reconfigure(src_sr, s.out_sr);
                                }
                                force_rebind = true;
                                break;
                            }
                            continue;
                        }
                        Ok(crate::ogg_decoder::OggReadChunk::Data {
                            frames,
                            src_sr: buf_sr,
                            src_ch: buf_ch,
                            sample_start_sec,
                        }) => {
                            if buf_sr != src_sr || buf_ch != src_ch {
                                src_sr = buf_sr;
                                src_ch = buf_ch;
                                if let Some(ref s) = wasapi {
                                    step_src_per_out = (src_sr as f64) / (s.out_sr as f64);
                                    resampler.reconfigure(src_sr, s.out_sr);
                                }
                                force_rebind = true;
                            }
                            let mut start_frame = 0usize;
                            let mut discarded_preroll = false;
                            if let Some((target_sec, _allow_reopen, discarded_cnt)) =
                                pending_seek_align
                            {
                                match plan_seek_sample_alignment(
                                    target_sec,
                                    sample_start_sec,
                                    frames,
                                    src_sr,
                                ) {
                                    SeekSampleAlignAction::DiscardEntireSample
                                        if discarded_cnt < MAX_SEEK_PREROLL_SAMPLES =>
                                    {
                                        pending_seek_align =
                                            Some((target_sec, false, discarded_cnt + 1));
                                        discarded_preroll = true;
                                    }
                                    SeekSampleAlignAction::TrimAndAnchor {
                                        skip_frames,
                                        actual_start_sec,
                                    } => {
                                        start_frame = skip_frames;
                                        seek_base_sec = actual_start_sec;
                                        audible_onset_base_sec = actual_start_sec;
                                        played_src_frames = 0.0;
                                        pending_seek_align = None;
                                    }
                                    SeekSampleAlignAction::AnchorDirectly { actual_start_sec } => {
                                        seek_base_sec = actual_start_sec;
                                        audible_onset_base_sec = actual_start_sec;
                                        played_src_frames = 0.0;
                                        pending_seek_align = None;
                                    }
                                    SeekSampleAlignAction::DiscardEntireSample => {
                                        seek_base_sec = sample_start_sec.max(0.0);
                                        audible_onset_base_sec = seek_base_sec;
                                        played_src_frames = 0.0;
                                        pending_seek_align = None;
                                    }
                                }
                            }
                            if discarded_preroll {
                                empty_reads = 0;
                                consecutive_stream_ticks = 0;
                                continue;
                            }
                            for f in start_frame..frames {
                                let base = f * src_ch;
                                let Some(&l) = ogg_pcm_buf.get(base) else {
                                    break;
                                };
                                let r = if src_ch >= 2 {
                                    ogg_pcm_buf.get(base + 1).copied().unwrap_or(l)
                                } else {
                                    l
                                };
                                pcm_stereo.push_back([
                                    if l.is_finite() { l } else { 0.0 },
                                    if r.is_finite() { r } else { 0.0 },
                                ]);
                            }
                            if pcm_stereo.len() > before_len {
                                empty_reads = 0;
                                consecutive_stream_ticks = 0;
                                if force_rebind {
                                    break;
                                }
                            }
                            continue;
                        }
                        Err(err_str) => {
                            if stop.load(Ordering::Acquire)
                                || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen
                            {
                                break;
                            }
                            if read_error_recoveries < MAX_READ_ERROR_RECOVERIES {
                                read_error_recoveries += 1;
                                let cur_padding = wasapi
                                    .as_ref()
                                    .and_then(|s| s.client.GetCurrentPadding().ok())
                                    .unwrap_or(0);
                                let resume_pos = compute_audible_position_sec(
                                    seek_base_sec,
                                    played_src_frames,
                                    cur_padding,
                                    step_src_per_out,
                                    src_sr,
                                );
                                let mut reopened =
                                    open_mf_source_reader(source_url_or_path, stream).map_err(
                                        |open_err| {
                                            format!("OGG 音频流读取中断且恢复失败: {err_str} ({open_err})")
                                        },
                                    )?;
                                if resume_pos > 0.05 {
                                    let clamped_resume = if reopened.file_dur_sec > 0.5 {
                                        resume_pos.clamp(0.0, (reopened.file_dur_sec - 0.05).max(0.0))
                                    } else {
                                        resume_pos.max(0.0)
                                    };
                                    reopened.reader.seek_to(clamped_resume).map_err(|seek_err| {
                                        format!("OGG 音频流中断后定位恢复失败: {err_str} ({seek_err})")
                                    })?;
                                    seek_base_sec = clamped_resume;
                                    pending_seek_align = Some((clamped_resume, false, 0));
                                } else {
                                    seek_base_sec = 0.0;
                                    pending_seek_align = None;
                                }
                                reader = reopened.reader;
                                pcm_stereo.clear();
                                resampler.reset();
                                played_src_frames = 0.0;
                                empty_reads = 0;
                                continue;
                            }
                            return Err(err_str);
                        }
                    }
                }
                let mf_reader = match reader {
                    AudioSourceReader::MediaFoundation(ref r) => r,
                    AudioSourceReader::OggBuiltIn(_) => unreachable!(),
                };
                let mut flags = 0u32;
                let mut sample_ts_100ns: i64 = -1;
                let mut sample_opt = None;
                let read_res = mf_reader.ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut sample_ts_100ns),
                    Some(&mut sample_opt),
                );
                let fatal_read_err: Option<(u32, String)> = match read_res {
                    Err(e) => {
                        if stop.load(Ordering::Acquire)
                            || PLAY_SESSION_GEN.load(Ordering::Acquire) != gen
                        {
                            break;
                        }
                        Some((e.code().0 as u32, e.to_string()))
                    }
                    Ok(()) => match classify_mf_read_flags(flags) {
                        MfReadFlagAction::Error => {
                            Some((0, "MF_SOURCE_READERF_ERROR".to_string()))
                        }
                        MfReadFlagAction::EndOfStream => {
                            eof = true;
                            break;
                        }
                        MfReadFlagAction::MediaTypeChanged => {
                            let mut re_out_type = mf_reader
                                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
                                .ok();
                            if let Some(ref cur_ty) = re_out_type {
                                if cur_ty.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFAudioFormat_Float)
                                {
                                    if let Ok(req_ty) = MFCreateMediaType() {
                                        let _ = req_ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                                        let _ = req_ty.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
                                        if mf_reader
                                            .SetCurrentMediaType(
                                                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                                                None,
                                                &req_ty,
                                            )
                                            .is_ok()
                                        {
                                            re_out_type = mf_reader
                                                .GetCurrentMediaType(
                                                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                                                )
                                                .ok();
                                        }
                                    }
                                }
                            }
                            if let Some(ref cur_ty) = re_out_type {
                                let new_ch = cur_ty
                                    .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                                    .unwrap_or(src_ch as u32)
                                    .max(1) as usize;
                                let new_sr = cur_ty
                                    .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                                    .unwrap_or(src_sr)
                                    .max(8000);
                                if new_sr != src_sr || new_ch != src_ch {
                                    let cur_padding = wasapi
                                        .as_ref()
                                        .and_then(|s| s.client.GetCurrentPadding().ok())
                                        .unwrap_or(0);
                                    seek_base_sec = compute_audible_position_sec(
                                        seek_base_sec,
                                        played_src_frames,
                                        cur_padding,
                                        step_src_per_out,
                                        src_sr,
                                    );
                                    played_src_frames = 0.0;
                                    pcm_stereo.clear();
                                    resampler.reset();
                                    src_sr = new_sr;
                                    src_ch = new_ch;
                                    if let Some(ref s) = wasapi {
                                        step_src_per_out = (src_sr as f64) / (s.out_sr as f64);
                                        resampler.reconfigure(src_sr, s.out_sr);
                                    }
                                    force_rebind = true;
                                }
                            }
                            if sample_opt.is_none() {
                                if force_rebind {
                                    break;
                                }
                                continue;
                            }
                            None
                        }
                        MfReadFlagAction::StreamTick => {
                            if sample_opt.is_none() {
                                consecutive_stream_ticks += 1;
                                if consecutive_stream_ticks >= MAX_CONSECUTIVE_STREAM_TICKS {
                                    return Err(
                                        "音频流持续空帧（STREAMTICK），已中止当前解码".to_string()
                                    );
                                }
                                continue;
                            }
                            None
                        }
                        MfReadFlagAction::Data => None,
                    },
                };

                if let Some((hr_u32, err_str)) = fatal_read_err {
                    if read_error_recoveries < MAX_READ_ERROR_RECOVERIES {
                        read_error_recoveries += 1;
                        let cur_padding = wasapi
                            .as_ref()
                            .and_then(|s| s.client.GetCurrentPadding().ok())
                            .unwrap_or(0);
                        let resume_pos = compute_audible_position_sec(
                            seek_base_sec,
                            played_src_frames,
                            cur_padding,
                            step_src_per_out,
                            src_sr,
                        );
                        crate::logger::warn(
                            "native_player",
                            &format!(
                                "MF ReadSample error ({err_str}) at {resume_pos:.2}s; attempting clean reader recovery"
                            ),
                        );
                        let mut reopened = open_mf_source_reader(source_url_or_path, stream)
                            .map_err(|open_err| {
                                format!("音频流读取中断且恢复失败: {err_str} ({open_err})")
                            })?;
                        if resume_pos > 0.05 {
                            let clamped_resume = if reopened.file_dur_sec > 0.5 {
                                resume_pos.clamp(0.0, (reopened.file_dur_sec - 0.05).max(0.0))
                            } else {
                                resume_pos.max(0.0)
                            };
                            reopened
                                .reader
                                .seek_to(clamped_resume)
                                .map_err(|seek_err| {
                                    format!(
                                        "音频流读取中断后定位恢复失败: {err_str} ({seek_err})"
                                    )
                                })?;
                            seek_base_sec = clamped_resume;
                            pending_seek_align = Some((clamped_resume, false, 0));
                        } else {
                            seek_base_sec = 0.0;
                            pending_seek_align = None;
                        }
                        if reopened.src_sr != src_sr || reopened.src_ch != src_ch {
                            src_sr = reopened.src_sr;
                            src_ch = reopened.src_ch;
                            if let Some(ref s) = wasapi {
                                step_src_per_out = (src_sr as f64) / (s.out_sr as f64);
                                resampler.reconfigure(src_sr, s.out_sr);
                            }
                            force_rebind = true;
                        }
                        reader = reopened.reader;
                        pcm_stereo.clear();
                        resampler.reset();
                        played_src_frames = 0.0;
                        empty_reads = 0;
                        consecutive_stream_ticks = 0;
                        if client_running {
                            let mut reset_ok = true;
                            if let Some(ref s) = wasapi {
                                if s.client.Stop().is_err()
                                    || s.client.Reset().is_err()
                                    || s.client.Start().is_err()
                                {
                                    reset_ok = false;
                                }
                            } else {
                                reset_ok = false;
                            }
                            if !reset_ok {
                                client_running = false;
                                force_rebind = true;
                            }
                        }
                        need_resume_wake = true;
                        if force_rebind {
                            break;
                        }
                        continue;
                    }
                    return Err(format_mf_decode_error(
                        source_url_or_path,
                        stream,
                        hr_u32,
                        "音频流读取中断",
                        &err_str,
                    ));
                }

                let before_len = pcm_stereo.len();
                let Some(sample) = sample_opt else {
                    empty_reads += 1;
                    if empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                        return Err("音频流解码无进展，已中止当前解码以避免卡死".to_string());
                    }
                    continue;
                };
                let Ok(buf) = sample.ConvertToContiguousBuffer() else {
                    empty_reads += 1;
                    if empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                        return Err("音频流解码无进展，已中止当前解码以避免卡死".to_string());
                    }
                    continue;
                };
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len = 0u32;
                let mut discarded_preroll = false;
                let mut reopened_for_seek_drift = false;
                if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
                    let floats = std::slice::from_raw_parts(ptr as *const f32, cur_len as usize / 4);
                    let frames = floats.len() / src_ch;
                    let mut start_frame = 0usize;

                    if let Some((target_sec, allow_reopen_retry, discarded_cnt)) =
                        pending_seek_align
                    {
                        let sample_start_sec = if sample_ts_100ns >= 0 {
                            (sample_ts_100ns as f64) / TICKS_PER_SEC
                        } else {
                            -1.0
                        };
                        if allow_reopen_retry
                            && sample_start_sec >= 0.0
                            && (sample_start_sec - target_sec).abs() > 0.75
                        {
                            // Mid-track MF seek landed far from requested target on a local file:
                            // reopen a fresh reader once (just like start-of-track seek) before trimming!
                            let _ = buf.Unlock();
                            if let Ok(mut reopened) =
                                open_mf_source_reader(source_url_or_path, stream)
                            {
                                if reopened.reader.seek_to(target_sec).is_ok() {
                                    if reopened.src_sr != src_sr || reopened.src_ch != src_ch {
                                        src_sr = reopened.src_sr;
                                        src_ch = reopened.src_ch;
                                        if let Some(ref s) = wasapi {
                                            step_src_per_out = (src_sr as f64) / (s.out_sr as f64);
                                            resampler.reconfigure(src_sr, s.out_sr);
                                        }
                                        force_rebind = true;
                                    }
                                    reader = reopened.reader;
                                    pending_seek_align = Some((target_sec, false, 0));
                                    reopened_for_seek_drift = true;
                                } else {
                                    pending_seek_align = Some((target_sec, false, discarded_cnt));
                                }
                            } else {
                                pending_seek_align = Some((target_sec, false, discarded_cnt));
                            }
                            if reopened_for_seek_drift {
                                empty_reads = 0;
                                consecutive_stream_ticks = 0;
                                continue;
                            }
                            // Re-lock not needed since we'll fall back on next read
                            empty_reads = 0;
                            continue;
                        }

                        match plan_seek_sample_alignment(
                            target_sec,
                            sample_start_sec,
                            frames,
                            src_sr,
                        ) {
                            SeekSampleAlignAction::DiscardEntireSample
                                if discarded_cnt < MAX_SEEK_PREROLL_SAMPLES =>
                            {
                                pending_seek_align =
                                    Some((target_sec, false, discarded_cnt + 1));
                                discarded_preroll = true;
                            }
                            SeekSampleAlignAction::TrimAndAnchor {
                                skip_frames,
                                actual_start_sec,
                            } => {
                                start_frame = skip_frames;
                                seek_base_sec = actual_start_sec;
                                audible_onset_base_sec = actual_start_sec;
                                played_src_frames = 0.0;
                                pending_seek_align = None;
                            }
                            SeekSampleAlignAction::AnchorDirectly { actual_start_sec } => {
                                seek_base_sec = actual_start_sec;
                                audible_onset_base_sec = actual_start_sec;
                                played_src_frames = 0.0;
                                pending_seek_align = None;
                            }
                            SeekSampleAlignAction::DiscardEntireSample => {
                                seek_base_sec = sample_start_sec.max(0.0);
                                audible_onset_base_sec = seek_base_sec;
                                played_src_frames = 0.0;
                                pending_seek_align = None;
                            }
                        }
                    }

                    if !discarded_preroll {
                        for f in start_frame..frames {
                            let base = f * src_ch;
                            let l = floats[base];
                            let r = if src_ch >= 2 { floats[base + 1] } else { l };
                            pcm_stereo.push_back([
                                if l.is_finite() { l } else { 0.0 },
                                if r.is_finite() { r } else { 0.0 },
                            ]);
                        }
                    }
                    let _ = buf.Unlock();
                }
                if discarded_preroll {
                    empty_reads = 0;
                    consecutive_stream_ticks = 0;
                    continue;
                }
                if pcm_stereo.len() > before_len {
                    empty_reads = 0;
                    consecutive_stream_ticks = 0;
                    if force_rebind {
                        break;
                    }
                } else {
                    empty_reads += 1;
                    if empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                        return Err("音频流解码无进展，已中止当前解码以避免卡死".to_string());
                    }
                }
            }

            if force_rebind {
                continue;
            }

            // Start WASAPI ONLY after Step 2 has decoded & timestamp-aligned post-seek audio!
            // Pre-fill the initial buffer before `IAudioClient::Start()` whenever the ring is empty
            // (matching MSDN's `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` contract so strict USB/Bluetooth/APO
            // drivers drain and signal the event handle immediately without starving).
            if !client_running {
                let mut resume_ok = true;
                let mut resume_pos: Option<f64> = None;
                let mut prefilled_frames: u64 = 0;
                let mut start_clock_ticks: Option<u64> = None;
                if let Some(ref s) = wasapi {
                    if need_reset_on_resume {
                        if let Err(e) = s.client.Reset() {
                            crate::logger::warn(
                                "native_player",
                                &format!("WASAPI Reset() on resume failed: {e}; scheduling rebind"),
                            );
                            resume_ok = false;
                        }
                        need_reset_on_resume = false;
                    }
                    if resume_ok {
                        let init_pad = s.client.GetCurrentPadding().unwrap_or(0);
                        if init_pad == 0 && !pcm_stereo.is_empty() {
                            let prefill = clamp_wasapi_write_avail(
                                s.buf_frames,
                                pcm_stereo.len(),
                                step_src_per_out,
                                eof,
                            );
                            if prefill >= 64 {
                                if let Ok(ptr) = s.render.GetBuffer(prefill) {
                                    let out_ch = s.out_ch;
                                    let out_slice = std::slice::from_raw_parts_mut(
                                        ptr as *mut f32,
                                        prefill as usize * out_ch,
                                    );
                                    let frames_before_buf = played_src_frames;
                                    let gain = vol.clamp(0.0, 1.0).powf(1.35);
                                    for f in 0..prefill as usize {
                                        let lr = resampler
                                            .next_output(&mut pcm_stereo, &mut played_src_frames);
                                        let l = lr[0] * gain;
                                        let r = lr[1] * gain;
                                        let base = f * out_ch;
                                        if out_ch == 1 {
                                            out_slice[base] = (l + r) * 0.5;
                                        } else {
                                            out_slice[base] = l;
                                            out_slice[base + 1] = r;
                                            for c in 2..out_ch {
                                                out_slice[base + c] = 0.0;
                                            }
                                        }
                                    }
                                    if crate::plugins::audio_dsp::is_chain_active() {
                                        crate::plugins::audio_dsp::process_native_pcm(
                                            out_slice, s.out_sr, out_ch,
                                        );
                                    }
                                    if s.render.ReleaseBuffer(prefill, 0).is_ok() {
                                        prefilled_frames = prefill as u64;
                                    } else {
                                        played_src_frames = frames_before_buf;
                                        resume_ok = false;
                                    }
                                } else {
                                    resume_ok = false;
                                }
                            }
                        }
                    }
                    if resume_ok {
                        match s.client.Start() {
                            Ok(()) => {
                                start_clock_ticks = query_wasapi_clock_ticks(s);
                                let cur_padding = s.client.GetCurrentPadding().unwrap_or(0);
                                resume_pos = Some(compute_audible_position_sec(
                                    seek_base_sec,
                                    played_src_frames,
                                    cur_padding,
                                    step_src_per_out,
                                    src_sr,
                                ));
                            }
                            Err(e) => {
                                crate::logger::warn(
                                    "native_player",
                                    &format!(
                                        "WASAPI Start() on resume failed: {e}; scheduling rebind"
                                    ),
                                );
                                resume_ok = false;
                            }
                        }
                    }
                } else {
                    resume_ok = false;
                }
                if resume_ok {
                    client_running = true;
                    need_resume_wake = true;
                    started_at = Some(Instant::now());
                    frames_written_since_start = prefilled_frames;
                    clock_start_ticks = start_clock_ticks;
                    if let Some(pos_sec) = resume_pos {
                        awaiting_audible_onset = true;
                        audible_onset_base_sec = pos_sec;
                        let _ = sync_audible_clock_to_player_ex(
                            gen,
                            pos_sec,
                            false,
                            true,
                            true,
                            false,
                        );
                    }
                } else {
                    client_running = false;
                    started_at = None;
                    frames_written_since_start = 0;
                    clock_start_ticks = None;
                    force_rebind = true;
                    continue;
                }
            }

            // 3. Render into WASAPI buffer (recover cleanly on device invalidation/unplug)
            let Some(ref s) = wasapi else {
                continue;
            };
            let Ok(padding) = s.client.GetCurrentPadding() else {
                let _ = s.client.Stop();
                wasapi = None;
                client_running = false;
                started_at = None;
                frames_written_since_start = 0;
                clock_start_ticks = None;
                continue;
            };
            let raw_avail = s.buf_frames.saturating_sub(padding);
            let avail = clamp_wasapi_write_avail(raw_avail, pcm_stereo.len(), step_src_per_out, eof);
            if avail < 64 {
                if s.use_event_callback {
                    if let Some(ref eg) = s.evt_guard {
                        let _ = WaitForSingleObject(eg.handle, 25);
                    }
                } else {
                    thread::sleep(Duration::from_millis(8));
                }
                continue;
            }
            let Ok(ptr) = s.render.GetBuffer(avail) else {
                let _ = s.client.Stop();
                played_src_frames = subtract_discarded_padding_from_played_frames(
                    played_src_frames,
                    padding,
                    step_src_per_out,
                );
                wasapi = None;
                client_running = false;
                started_at = None;
                frames_written_since_start = 0;
                clock_start_ticks = None;
                continue;
            };
            let out_ch = s.out_ch;
            let out_slice =
                std::slice::from_raw_parts_mut(ptr as *mut f32, avail as usize * out_ch);
            let frames_before_buf = played_src_frames;

            // Perceptual loudness curve (`vol^1.35`) feels natural like Apple Music slider
            let gain = vol.clamp(0.0, 1.0).powf(1.35);
            for f in 0..avail as usize {
                let lr = resampler.next_output(&mut pcm_stereo, &mut played_src_frames);
                let l = lr[0] * gain;
                let r = lr[1] * gain;
                let base = f * out_ch;
                if out_ch == 1 {
                    out_slice[base] = (l + r) * 0.5;
                } else {
                    out_slice[base] = l;
                    out_slice[base + 1] = r;
                    for c in 2..out_ch {
                        out_slice[base + c] = 0.0;
                    }
                }
            }
            if crate::plugins::audio_dsp::is_chain_active() {
                crate::plugins::audio_dsp::process_native_pcm(out_slice, s.out_sr, out_ch);
            }
            if s.render.ReleaseBuffer(avail, 0).is_err() {
                let _ = s.client.Stop();
                played_src_frames = subtract_discarded_padding_from_played_frames(
                    frames_before_buf,
                    padding,
                    step_src_per_out,
                );
                wasapi = None;
                client_running = false;
                started_at = None;
                frames_written_since_start = 0;
                clock_start_ticks = None;
                continue;
            }
            frames_written_since_start = frames_written_since_start.saturating_add(avail as u64);
            consecutive_rebind_errs = 0;

            // 4. Sync exact audible playhead (subtracting WASAPI hardware buffer padding) every ~45ms
            //    (or immediately once the first audible frames > 1ms drain through WASAPI after Start/Reset!)
            if need_resume_wake
                || awaiting_audible_onset
                || last_state_sync.elapsed() >= Duration::from_millis(45)
            {
                let cur_padding = s
                    .client
                    .GetCurrentPadding()
                    .unwrap_or(padding.saturating_add(avail));
                let raw_pos_sec = compute_audible_position_sec(
                    seek_base_sec,
                    played_src_frames,
                    cur_padding,
                    step_src_per_out,
                    src_sr,
                );
                let hw_delta_sec = if awaiting_audible_onset {
                    query_wasapi_clock_delta_sec(s, clock_start_ticks)
                } else {
                    None
                };
                let (onset_ready, pos_sec) = resolve_audible_onset_and_pos(
                    awaiting_audible_onset,
                    raw_pos_sec,
                    audible_onset_base_sec,
                    hw_delta_sec,
                    frames_written_since_start,
                    s.buf_frames,
                    s.out_sr,
                    started_at.map(|t| t.elapsed()),
                );
                if onset_ready {
                    let critical_sync = need_resume_wake || awaiting_audible_onset;
                    let synced = sync_audible_clock_and_settle_seek(
                        gen,
                        pos_sec,
                        false,
                        critical_sync,
                        critical_sync,
                        true,
                        &mut pending_seek_settle_seq,
                    );
                    if synced {
                        last_state_sync = Instant::now();
                        awaiting_audible_onset = false;
                        need_resume_wake = false;
                    }
                }
            }

            // 5. Check clean EOF once ring drained
            if eof && pcm_stereo.is_empty() {
                thread::sleep(Duration::from_millis(45));
                natural_finished = true;
                break;
            }
        }

        if let Some(ref s) = wasapi {
            let _ = s.client.Stop();
        }

        if natural_finished {
            dispatch_natural_eof(gen, stop);
        }
    }
    Ok(match restart_bp {
        Some((pos, src)) => PassEnd::RestartBitPerfect(pos, src),
        None => PassEnd::Done,
    })

}

/// Triggers seamless auto-advance or repeat on natural track completion
/// (checks `PLAY_SESSION_GEN == gen` INSIDE the `PLAYER` lock to eliminate the EOF TOCTOU race).
fn dispatch_natural_eof(gen: u64, stop: &AtomicBool) {
    if stop.load(Ordering::Acquire) {
        return;
    }
    let (did_resolve, next_req, prev_proxy, snap_update, q_update): (
        bool,
        Option<AutoAdvanceDispatch>,
        Option<JoinHandle<()>>,
        Option<(u64, SmtcState)>,
        Option<(u64, bool, Vec<AgentTrackInput>, usize)>,
    ) = {
        if let Ok(mut g) =
            PLAYER.lock_timeout(PLAYER_LOCK_TIMEOUT, "native_player::render_natural_eof")
        {
            if PLAY_SESSION_GEN.load(Ordering::Acquire) != gen || stop.load(Ordering::Acquire) {
                (false, None, None, None, None)
            } else {
                let pj = stop_range_proxy_locked(&mut g);
                g.repeat_mode = RepeatMode::from_u8(REPEAT_MODE_ATOMIC.load(Ordering::Acquire));
                let req = resolve_natural_eof_locked(&mut g);
                let sr = next_snapshot_rev();
                let st = snapshot_locked(&g);
                let qr = next_queue_rev();
                let qs = snapshot_queue_locked(&g);
                (
                    true,
                    req,
                    pj,
                    Some((sr, st)),
                    Some((qr, qs.0, qs.1, qs.2)),
                )
            }
        } else {
            (false, None, None, None, None)
        }
    };
    if let Some((rev, st)) = snap_update {
        publish_ui_snapshot(rev, &st);
    }
    if let Some((qrev, active, tracks, idx)) = q_update {
        publish_ui_queue(qrev, active, tracks, idx);
    }
    retire_worker_join_async(prev_proxy);
    if did_resolve {
        wake_ui();
        if let Some(req) = next_req {
            req.invoke();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn spawn_mock_upstream_http(
        payload: Vec<u8>,
        always_403: bool,
        ignore_range: bool,
        recorded_headers: Arc<Mutex<Vec<HashMap<String, String>>>>,
    ) -> (String, Arc<AtomicBool>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock upstream");
        let port = listener.local_addr().expect("mock addr").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking mock listener");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let join = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut reader = BufReader::new(stream.try_clone().expect("clone sock"));
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                            continue;
                        }
                        let method = req_line.split_whitespace().next().unwrap_or("GET");
                        let mut hdrs = HashMap::new();
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = trimmed.split_once(':') {
                                hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                            }
                        }
                        if let Ok(mut rec) = recorded_headers.lock() {
                            rec.push(hdrs.clone());
                        }
                        if always_403 {
                            let _ = stream.write_all(
                                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            continue;
                        }
                        let total = payload.len();
                        if method.eq_ignore_ascii_case("HEAD") {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            continue;
                        }
                        if !ignore_range {
                            if let Some(r_val) = hdrs.get("range") {
                                if let Some((Some(s), e_opt)) = parse_byte_range_header(r_val) {
                                    let start = (s as usize).min(total.saturating_sub(1));
                                    let end = e_opt
                                        .map(|e| (e as usize).min(total.saturating_sub(1)))
                                        .unwrap_or(total.saturating_sub(1));
                                    let slice = &payload[start..=end];
                                    let resp = format!(
                                        "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/mp4\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        slice.len()
                                    );
                                    let _ = stream.write_all(resp.as_bytes());
                                    let _ = stream.write_all(slice);
                                    continue;
                                }
                            }
                        }
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(&payload);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://127.0.0.1:{port}/audio.m4s"), stop, join)
    }

    #[test]
    fn range_proxy_serves_head_get_range_headers_and_failover() {
        let payload: Vec<u8> = (0..4096u32).map(|i| ((i * 37 + 11) & 0xFF) as u8).collect();
        let rec_403 = Arc::new(Mutex::new(Vec::new()));
        let rec_ok = Arc::new(Mutex::new(Vec::new()));
        let (url_403, stop_403, join_403) =
            spawn_mock_upstream_http(Vec::new(), true, false, Arc::clone(&rec_403));
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, false, Arc::clone(&rec_ok));

        let stream = ResolvedAudioStream {
            url: url_403,
            fallback_urls: vec![url_ok],
            referer: "https://www.bilibili.com".to_string(),
            cookie: Some("buvid3=TEST_BUVID".to_string()),
            extra_headers: vec![("Authorization".to_string(), "Basic dXNlcjpwYXNz".to_string())],
            file_ext: "m4s".to_string(),
            codec: "AAC".to_string(),
            quality_label: "B站音频 192k".to_string(),
            nominal_bitrate_kbps: 192,
            use_range_stream: true,
            ..Default::default()
        };

        let mut proxy = RangeProxyServer::start(stream).expect("start range proxy");
        assert!(proxy.local_url.ends_with("/stream.m4a"));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test tokio rt");

        rt.block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("test client");

            // 1. HEAD triggers 403 -> fallback_urls failover and returns Content-Length + Accept-Ranges
            let head_resp = client.head(&proxy.local_url).send().await.expect("HEAD");
            assert_eq!(head_resp.status().as_u16(), 200);
            assert_eq!(
                head_resp
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok()),
                Some("4096")
            );
            assert_eq!(
                head_resp
                    .headers()
                    .get("accept-ranges")
                    .and_then(|v| v.to_str().ok()),
                Some("bytes")
            );
            assert_eq!(
                head_resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok()),
                Some("audio/mp4")
            );

            // 2. Range GET: bytes=100-199 -> 206 Partial Content
            let range_resp = client
                .get(&proxy.local_url)
                .header("Range", "bytes=100-199")
                .send()
                .await
                .expect("Range GET");
            assert_eq!(range_resp.status().as_u16(), 206);
            assert_eq!(
                range_resp
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok()),
                Some("bytes 100-199/4096")
            );
            assert_eq!(
                range_resp
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok()),
                Some("100")
            );
            let slice_bytes = range_resp.bytes().await.expect("range bytes");
            assert_eq!(&slice_bytes[..], &payload[100..200]);

            // 3. Full GET -> 200 OK
            let full_resp = client.get(&proxy.local_url).send().await.expect("Full GET");
            assert_eq!(full_resp.status().as_u16(), 200);
            let full_bytes = full_resp.bytes().await.expect("full bytes");
            assert_eq!(&full_bytes[..], &payload[..]);
        });

        // Verify custom headers forwarded to healthy fallback upstream & 403 primary was only hit once.
        // With the 1 MiB aligned read-ahead cache, Range GET caches the whole 4096-byte block 0 so
        // the subsequent Full GET hits RAM (2 upstream hits total: HEAD + block 0).
        {
            let h403 = rec_403.lock().unwrap();
            assert_eq!(h403.len(), 1, "primary 403 URL should be bypassed after failover");
            let hok = rec_ok.lock().unwrap();
            assert_eq!(
                hok.len(),
                2,
                "expected HEAD + single block-0 fetch (Full GET served from RAM cache)"
            );
            for h in hok.iter() {
                assert_eq!(
                    h.get("referer").map(String::as_str),
                    Some("https://www.bilibili.com")
                );
                assert_eq!(h.get("cookie").map(String::as_str), Some("buvid3=TEST_BUVID"));
                assert_eq!(
                    h.get("authorization").map(String::as_str),
                    Some("Basic dXNlcjpwYXNz")
                );
            }
        }

        proxy.shutdown();
        stop_403.store(true, Ordering::Release);
        stop_ok.store(true, Ordering::Release);
        let _ = join_403.join();
        let _ = join_ok.join();
    }

    #[test]
    fn range_proxy_emulates_range_when_upstream_ignores_range() {
        let payload: Vec<u8> = (0..1024u32).map(|i| (i & 0xFF) as u8).collect();
        let rec = Arc::new(Mutex::new(Vec::new()));
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, true, Arc::clone(&rec));

        let stream = ResolvedAudioStream {
            url: url_ok,
            file_ext: "flac".to_string(),
            codec: "FLAC".to_string(),
            use_range_stream: true,
            ..Default::default()
        };
        let mut proxy = RangeProxyServer::start(stream).expect("start proxy");
        assert!(proxy.local_url.ends_with("/stream.flac"));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client");
            let resp = client
                .get(&proxy.local_url)
                .header("Range", "bytes=100-199")
                .send()
                .await
                .expect("emulated range GET");
            assert_eq!(resp.status().as_u16(), 206);
            assert_eq!(
                resp.headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok()),
                Some("bytes 100-199/1024")
            );
            let bytes = resp.bytes().await.expect("bytes");
            assert_eq!(&bytes[..], &payload[100..200]);
        });

        proxy.shutdown();
        stop_ok.store(true, Ordering::Release);
        let _ = join_ok.join();
    }

    async fn read_http_response_on_socket(
        sock: &mut tokio::net::TcpStream,
        buf: &mut Vec<u8>,
    ) -> Option<(String, HashMap<String, String>, Vec<u8>)> {
        let mut tmp = [0u8; 4096];
        let hdr_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut tmp))
                .await
                .ok()?
                .ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let hdr_text = String::from_utf8_lossy(&buf[..hdr_end]).into_owned();
        buf.drain(..hdr_end + 4);
        let mut lines = hdr_text.lines();
        let status_line = lines.next()?.to_string();
        let mut hdrs = HashMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let cl = hdrs
            .get("content-length")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        while buf.len() < cl {
            let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut tmp))
                .await
                .ok()?
                .ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body: Vec<u8> = buf.drain(..cl).collect();
        Some((status_line, hdrs, body))
    }

    #[test]
    fn range_proxy_keep_alive_serves_multiple_ranges_on_single_tcp_socket() {
        let payload: Vec<u8> = (0..65_536u32).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        let rec = Arc::new(Mutex::new(Vec::new()));
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, false, Arc::clone(&rec));

        let stream = ResolvedAudioStream {
            url: url_ok,
            file_ext: "flac".to_string(),
            codec: "FLAC".to_string(),
            use_range_stream: true,
            ..Default::default()
        };
        let mut proxy = RangeProxyServer::start(stream).expect("start proxy");
        let addr_str = proxy
            .local_url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_string();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            // Single TCP connection reused across 4 keep-alive Range requests + 1 Connection: close
            let mut sock = tokio::net::TcpStream::connect(&addr_str)
                .await
                .expect("connect proxy");
            let mut rbuf = Vec::new();
            let ranges: [(usize, usize); 4] = [
                (0, 1023),
                (1024, 4095),
                (16_384, 24_575),
                (60_000, 65_535),
            ];
            for (s, e) in ranges {
                let req = format!(
                    "GET /stream.flac HTTP/1.1\r\nHost: {addr_str}\r\nRange: bytes={s}-{e}\r\n\r\n"
                );
                sock.write_all(req.as_bytes()).await.expect("write req");
                let (status, hdrs, body) = read_http_response_on_socket(&mut sock, &mut rbuf)
                    .await
                    .expect("keep-alive response");
                assert!(status.starts_with("HTTP/1.1 206"), "status={status}");
                assert_eq!(
                    hdrs.get("connection").map(String::as_str),
                    Some("keep-alive")
                );
                assert_eq!(
                    hdrs.get("content-range").map(String::as_str),
                    Some(format!("bytes {s}-{e}/65536").as_str())
                );
                assert_eq!(&body[..], &payload[s..=e]);
            }

            // Explicit `Connection: close` finishes cleanly and closes the socket
            let close_req = format!(
                "GET /stream.flac HTTP/1.1\r\nHost: {addr_str}\r\nRange: bytes=0-63\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(close_req.as_bytes())
                .await
                .expect("write close req");
            let (status, hdrs, body) = read_http_response_on_socket(&mut sock, &mut rbuf)
                .await
                .expect("close response");
            assert!(status.starts_with("HTTP/1.1 206"));
            assert_eq!(hdrs.get("connection").map(String::as_str), Some("close"));
            assert_eq!(&body[..], &payload[0..64]);

            let mut eof_probe = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut eof_probe))
                .await
                .expect("eof timeout")
                .expect("eof read");
            assert_eq!(n, 0, "proxy must close socket after Connection: close");
        });

        // All 5 reads fell inside block 0 -> only 1 upstream fetch!
        assert_eq!(rec.lock().unwrap().len(), 1);

        proxy.shutdown();
        stop_ok.store(true, Ordering::Release);
        let _ = join_ok.join();
    }

    #[test]
    fn range_proxy_read_ahead_cache_coalesces_reads_and_promotes_write_through() {
        // 1.5 MiB payload starting with valid `fLaC` magic so write-through promotes to `.flac`
        let total = 1536 * 1024usize;
        let mut payload: Vec<u8> = (0..total).map(|i| ((i * 17 + 3) & 0xFF) as u8).collect();
        payload[0..4].copy_from_slice(b"fLaC");

        let rec = Arc::new(Mutex::new(Vec::new()));
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, false, Arc::clone(&rec));

        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_wt_test_{}_{}",
            std::process::id(),
            RANGE_PROXY_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&tmp_dir);
        let cache_key = stable_stream_cache_key("netease", "ne:12345", "lossless");
        let wt = RangeProxyWriteThrough {
            dir: tmp_dir.clone(),
            key: cache_key,
            fallback_ext: "flac",
        };

        let stream = ResolvedAudioStream {
            url: url_ok,
            file_ext: "flac".to_string(),
            codec: "FLAC".to_string(),
            use_range_stream: true,
            ..Default::default()
        };
        let mut proxy = RangeProxyServer::start_ex(stream, Some(wt), None).expect("start proxy");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client");

            // 8 x 64 KiB reads inside the first 1 MiB -> EXACTLY 1 upstream 1 MiB block fetch!
            for idx in 0..8usize {
                let s = idx * 65_536;
                let e = s + 65_535;
                let resp = client
                    .get(&proxy.local_url)
                    .header("Range", format!("bytes={s}-{e}"))
                    .send()
                    .await
                    .expect("64k read");
                assert_eq!(resp.status().as_u16(), 206);
                let bytes = resp.bytes().await.expect("64k bytes");
                assert_eq!(&bytes[..], &payload[s..=e]);
            }
            assert_eq!(
                rec.lock().unwrap().len(),
                1,
                "8 x 64 KiB reads must coalesce into a single 1 MiB upstream fetch"
            );
            assert!(
                find_cached_stream_file(&tmp_dir, cache_key).is_none(),
                "incomplete stream must NOT be promoted to persistent cache yet"
            );

            // Read across block 1 boundary -> triggers 2nd upstream fetch and completes [0..total)
            let s2 = 1024 * 1024;
            let e2 = total - 1;
            let resp2 = client
                .get(&proxy.local_url)
                .header("Range", format!("bytes={s2}-{e2}"))
                .send()
                .await
                .expect("tail read");
            assert_eq!(resp2.status().as_u16(), 206);
            let bytes2 = resp2.bytes().await.expect("tail bytes");
            assert_eq!(&bytes2[..], &payload[s2..=e2]);
            assert_eq!(rec.lock().unwrap().len(), 2);
        });

        let promoted = find_cached_stream_file(&tmp_dir, cache_key)
            .expect("fully downloaded stream must be promoted to persistent cache");
        assert!(promoted.to_string_lossy().ends_with(".flac"));
        let disk_bytes = fs::read(&promoted).expect("read promoted cache");
        assert_eq!(disk_bytes, payload);

        proxy.shutdown();
        stop_ok.store(true, Ordering::Release);
        let _ = join_ok.join();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn range_proxy_non_range_200_ok_spools_once_for_ten_range_reads() {
        let payload: Vec<u8> = (0..262_144u32).map(|i| ((i * 53 + 19) & 0xFF) as u8).collect();
        let rec = Arc::new(Mutex::new(Vec::new()));
        // ignore_range = true -> upstream always answers 200 OK with the full body
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, true, Arc::clone(&rec));

        let stream = ResolvedAudioStream {
            url: url_ok,
            file_ext: "mp3".to_string(),
            codec: "MP3".to_string(),
            use_range_stream: true,
            ..Default::default()
        };
        let mut proxy = RangeProxyServer::start(stream).expect("start proxy");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client");

            // 10 sequential Range reads across the file (including backward seek on #9)
            let windows: [(usize, usize); 10] = [
                (0, 16_383),
                (16_384, 32_767),
                (32_768, 65_535),
                (65_536, 98_303),
                (98_304, 131_071),
                (131_072, 163_839),
                (163_840, 196_607),
                (196_608, 229_375),
                (4_096, 20_479),
                (229_376, 262_143),
            ];
            for (s, e) in windows {
                let resp = client
                    .get(&proxy.local_url)
                    .header("Range", format!("bytes={s}-{e}"))
                    .send()
                    .await
                    .expect("spooled range GET");
                assert_eq!(resp.status().as_u16(), 206);
                assert_eq!(
                    resp.headers()
                        .get("content-range")
                        .and_then(|v| v.to_str().ok()),
                    Some(format!("bytes {s}-{e}/262144").as_str())
                );
                let bytes = resp.bytes().await.expect("spooled bytes");
                assert_eq!(&bytes[..], &payload[s..=e]);
            }
        });

        // O(S) guarantee: upstream hit EXACTLY ONCE across all 10 Range reads!
        assert_eq!(
            rec.lock().unwrap().len(),
            1,
            "non-Range 200 OK upstream must be hit exactly once (single spool)"
        );

        proxy.shutdown();
        stop_ok.store(true, Ordering::Release);
        let _ = join_ok.join();
    }

    #[test]
    fn range_proxy_closes_keep_alive_on_session_gen_mismatch_and_progressive_eligibility() {
        // 1. Progressive eligibility guardrails
        let mut s = ResolvedAudioStream {
            url: "https://m8.music.126.net/song.flac".to_string(),
            file_ext: "flac".to_string(),
            ..Default::default()
        };
        assert!(is_progressive_stream_eligible(&s));
        s.file_ext = "mflac".to_string();
        assert!(!is_progressive_stream_eligible(&s));
        s.file_ext = "ncm".to_string();
        assert!(!is_progressive_stream_eligible(&s));
        s.file_ext = "mp3".to_string();
        s.local_path = Some("C:\\music\\a.mp3".to_string());
        assert!(!is_progressive_stream_eligible(&s));

        // 2. Keep-alive closes immediately once PLAY_SESSION_GEN moves past bound session_gen
        let payload: Vec<u8> = (0..16_384u32).map(|i| (i & 0xFF) as u8).collect();
        let rec = Arc::new(Mutex::new(Vec::new()));
        let (url_ok, stop_ok, join_ok) =
            spawn_mock_upstream_http(payload.clone(), false, false, Arc::clone(&rec));

        let stream = ResolvedAudioStream {
            url: url_ok,
            file_ext: "mp3".to_string(),
            use_range_stream: true,
            ..Default::default()
        };
        let mut proxy = RangeProxyServer::start(stream).expect("start proxy");
        let bound_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        proxy.bind_session_gen(bound_gen);
        let addr_str = proxy
            .local_url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_string();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let mut sock = tokio::net::TcpStream::connect(&addr_str)
                .await
                .expect("connect");
            let mut rbuf = Vec::new();
            let req1 = format!(
                "GET /stream.mp3 HTTP/1.1\r\nHost: {addr_str}\r\nRange: bytes=0-511\r\n\r\n"
            );
            sock.write_all(req1.as_bytes()).await.expect("write req1");
            let (status, _, body) = read_http_response_on_socket(&mut sock, &mut rbuf)
                .await
                .expect("resp1");
            assert!(status.starts_with("HTTP/1.1 206"));
            assert_eq!(&body[..], &payload[0..512]);

            // Simulate track skip bumping PLAY_SESSION_GEN
            let _next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            let req2 = format!(
                "GET /stream.mp3 HTTP/1.1\r\nHost: {addr_str}\r\nRange: bytes=512-1023\r\n\r\n"
            );
            let _ = sock.write_all(req2.as_bytes()).await;
            let second = read_http_response_on_socket(&mut sock, &mut rbuf).await;
            assert!(
                second.is_none(),
                "keep-alive connection must close cleanly after session_gen mismatch"
            );
        });

        proxy.shutdown();
        stop_ok.store(true, Ordering::Release);
        let _ = join_ok.join();
    }

    #[test]
    fn inspect_audio_specs_wav_mp4_atoms_ogg_opus_wma_and_http_skip() {
        // 1. Canonical 44-byte WAV header: 96kHz, 2ch, 24-bit (bit depth at offset +34)
        let mut wav = vec![0u8; 44];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[4..8].copy_from_slice(&36u32.to_le_bytes());
        wav[8..12].copy_from_slice(b"WAVE");
        wav[12..16].copy_from_slice(b"fmt ");
        wav[16..20].copy_from_slice(&16u32.to_le_bytes());
        wav[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        wav[22..24].copy_from_slice(&2u16.to_le_bytes()); // stereo
        wav[24..28].copy_from_slice(&96_000u32.to_le_bytes());
        wav[34..36].copy_from_slice(&24u16.to_le_bytes()); // bit depth at offset +34!
        let wav_stream = ResolvedAudioStream {
            file_ext: "wav".to_string(),
            ..Default::default()
        };
        let wav_specs = inspect_audio_file_specs_from_header(10_000_000, &wav, &wav_stream, 44100, 2, 18.0);
        assert_eq!(wav_specs.codec, "PCM");
        assert_eq!(wav_specs.sample_rate_hz, 96_000);
        assert_eq!(wav_specs.bit_depth, Some(24));
        assert!(wav_specs.hires_catalog_trait);

        // 2. MP4 with ALAC atom
        let mut mp4_alac = vec![0u8; 64];
        mp4_alac[4..8].copy_from_slice(b"ftyp");
        mp4_alac[8..12].copy_from_slice(b"M4A ");
        mp4_alac[24..28].copy_from_slice(b"alac");
        let m4a_stream = ResolvedAudioStream {
            file_ext: "m4a".to_string(),
            ..Default::default()
        };
        let alac_specs = inspect_audio_file_specs_from_header(0, &mp4_alac, &m4a_stream, 48_000, 2, 180.0);
        assert_eq!(alac_specs.codec, "ALAC");
        assert_eq!(alac_specs.bit_depth, Some(16));

        // 3. MP4 with fLaC atom
        let mut mp4_flac = vec![0u8; 64];
        mp4_flac[4..8].copy_from_slice(b"ftyp");
        mp4_flac[28..32].copy_from_slice(b"fLaC");
        let flac_mp4_specs = inspect_audio_file_specs_from_header(0, &mp4_flac, &m4a_stream, 96_000, 2, 180.0);
        assert_eq!(flac_mp4_specs.codec, "FLAC");
        assert!(flac_mp4_specs.hires_catalog_trait);

        // 4. MP4 with ec-3 (Dolby) atom
        let mut mp4_ec3 = vec![0u8; 64];
        mp4_ec3[4..8].copy_from_slice(b"ftyp");
        mp4_ec3[32..36].copy_from_slice(b"ec-3");
        let ec3_specs = inspect_audio_file_specs_from_header(0, &mp4_ec3, &m4a_stream, 48_000, 2, 180.0);
        assert_eq!(ec3_specs.codec, "EC-3");

        // 5. Ogg Vorbis / Opus / WMA must never be mislabeled as MP3
        let mut opus_head = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x13OpusHead".to_vec();
        opus_head.resize(64, 0);
        let ogg_stream = ResolvedAudioStream {
            file_ext: "ogg".to_string(),
            ..Default::default()
        };
        let opus_specs = inspect_audio_file_specs_from_header(0, &opus_head, &ogg_stream, 48_000, 2, 180.0);
        assert_eq!(opus_specs.codec, "Opus");

        let vorbis_specs = inspect_audio_file_specs_from_header(0, b"OggS\x00\x02vorbis", &ogg_stream, 44_100, 2, 180.0);
        assert_eq!(vorbis_specs.codec, "Ogg");

        let wma_stream = ResolvedAudioStream {
            file_ext: "wma".to_string(),
            ..Default::default()
        };
        let wma_specs = inspect_audio_file_specs_from_header(0, &[], &wma_stream, 44_100, 2, 180.0);
        assert_eq!(wma_specs.codec, "WMA");

        // 6. HTTP URL must skip File::open cleanly
        let (len, buf, n) = read_audio_file_header(Path::new("http://127.0.0.1:45678/stream.m4a"));
        assert_eq!(len, 0);
        assert_eq!(n, 0);
        assert!(buf.is_empty());
    }

    #[test]
    fn stop_after_current_suppresses_auto_advance_and_repeat_on_eof() {
        let mk_track = |id: &str, dur: f64| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: None,
            name: id.to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: dur,
            artwork_url: None,
            audio_traits: Vec::new(),
        };

        let mut shared = PlayerShared {
            active: true,
            paused: false,
            switching_track: false,
            repeat_mode: RepeatMode::All,
            stop_after_current: true,
            backend_tag: "bilibili".to_string(),
            queue: vec![mk_track("bili:BV1:1", 120.0), mk_track("bili:BV1:2", 180.0)],
            queue_index: 0,
            duration_sec: 120.0,
            position_sec: 119.5,
            auto_advance_cb: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };

        // With stop_after_current armed, EOF must pause at duration_sec without advancing or repeating
        let next = resolve_natural_eof_locked(&mut shared);
        assert!(next.is_none(), "must NOT invoke auto_advance_cb when stop_after_current is armed");
        assert!(!shared.stop_after_current, "flag must auto-disarm after firing");
        assert!(shared.paused);
        assert!(!shared.switching_track);
        assert_eq!(shared.queue_index, 0);
        assert!((shared.position_sec - 120.0).abs() < 1e-6);

        // On subsequent EOF with stop_after_current disarmed, normal auto-advance resumes
        shared.paused = false;
        let next2 = resolve_natural_eof_locked(&mut shared);
        assert!(next2.is_some());
        match next2.unwrap() {
            AutoAdvanceDispatch::Legacy(_, tag, idx, tr) => {
                assert_eq!(tag, "bilibili");
                assert_eq!(idx, 1);
                assert_eq!(tr.id, "bili:BV1:2");
            }
            AutoAdvanceDispatch::WithGen(_, _, _, _, _) => {
                panic!("expected Legacy dispatch when only auto_advance_cb is set");
            }
        }
        assert_eq!(shared.queue_index, 1);

        // When auto_advance_gen_cb is set, resolve_natural_eof_locked bumps PLAY_SESSION_GEN and
        // dispatches WithGen carrying the newly allocated generation token.
        let captured_gen = Arc::new(AtomicU64::new(0));
        let cap_clone = Arc::clone(&captured_gen);
        shared.auto_advance_gen_cb = Some(Arc::new(move |_, _, _, g| {
            cap_clone.store(g, Ordering::Release);
        }));
        shared.paused = false;
        let gen_before_eof = current_session_gen();
        let next3 = resolve_natural_eof_locked(&mut shared).expect("repeat wrap dispatch");
        match next3 {
            AutoAdvanceDispatch::WithGen(_, ref tag, idx, ref tr, gen_tok) => {
                assert_eq!(tag, "bilibili");
                assert_eq!(idx, 0);
                assert_eq!(tr.id, "bili:BV1:1");
                assert!(gen_tok > gen_before_eof);
                assert_eq!(gen_tok, current_session_gen());
            }
            AutoAdvanceDispatch::Legacy(_, _, _, _) => {
                panic!("expected WithGen dispatch when auto_advance_gen_cb is set");
            }
        }
        next3.invoke();
        assert_eq!(captured_gen.load(Ordering::Acquire), current_session_gen());
    }

    #[test]
    fn append_queue_tracks_deduplicates_preserves_index_and_bumps_seq() {
        let mk_ne = |id: &str, kind: Option<&str>| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: kind.map(str::to_string),
            name: format!("Track {id}"),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: 200.0,
            artwork_url: None,
            audio_traits: Vec::new(),
        };

        struct PlayerResetGuard;
        impl Drop for PlayerResetGuard {
            fn drop(&mut self) {
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::append_reset") {
                    g.active = false;
                    g.paused = false;
                    g.queue.clear();
    g.original_queue.clear();
                    g.queue_index = 0;
                    g.position_sec = 0.0;
                }
                NATIVE_ACTIVE.store(false, Ordering::Release);
            }
        }
        let _guard = PlayerResetGuard;

        // Inactive player: append returns 0 and get_queue_progress returns empty
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::append_inactive")
                .unwrap();
            g.active = false;
            g.queue = vec![mk_ne("ne:1", Some("ne-song"))];
            g.queue_index = 0;
        }
        assert_eq!(get_queue_progress(), (0, 0, Vec::new()));
        let seq_inactive = state_seq();
        assert_eq!(append_queue_tracks(vec![mk_ne("ne:2", Some("ne-song"))]), 0);
        assert_eq!(state_seq(), seq_inactive);

        // Active player at index 1 with 3 tracks
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::append_active")
                .unwrap();
            g.active = true;
            g.paused = false;
            g.position_sec = 42.5;
            g.queue = vec![
                mk_ne("ne:100", Some("ne-song")),
                mk_ne("ne:200", Some("ne-song")),
                mk_ne("ne:300", Some("ne-song")),
            ];
            g.queue_index = 1;
        }
        assert_eq!(
            get_queue_progress(),
            (
                1,
                3,
                vec![
                    "ne:100".to_string(),
                    "ne:200".to_string(),
                    "ne:300".to_string()
                ]
            )
        );

        let seq_before = state_seq();
        // Mix of existing IDs (exact, ne-song prefix, raw numeric ne-song) + fresh IDs + intra-batch duplicate
        let added = append_queue_tracks(vec![
            mk_ne("ne:100", Some("ne-song")),
            mk_ne("ne-song:200", Some("ne-song")),
            mk_ne("300", Some("ne-song")),
            mk_ne("ne:400", Some("ne-song")),
            mk_ne("ne:400", Some("ne-song")),
            mk_ne("ne:500", Some("ne-song")),
        ]);
        assert_eq!(added, 2);
        assert!(state_seq() > seq_before, "STATE_SEQ must bump when new tracks are appended");

        // Current index, playback position, and active/paused state must remain untouched
        let (idx, len, ids) = get_queue_progress();
        assert_eq!(idx, 1);
        assert_eq!(len, 5);
        assert_eq!(
            ids,
            vec!["ne:100", "ne:200", "ne:300", "ne:400", "ne:500"]
        );
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::append_verify")
                .unwrap();
            assert!(g.active);
            assert!(!g.paused);
            assert!((g.position_sec - 42.5).abs() < 1e-6);
        }

        // Appending only duplicates must return 0 and NOT bump STATE_SEQ
        let seq_after = state_seq();
        assert_eq!(
            append_queue_tracks(vec![
                mk_ne("ne:400", Some("ne-song")),
                mk_ne("ne:500", Some("ne-song")),
            ]),
            0
        );
        assert_eq!(state_seq(), seq_after);
    }

    #[test]
    fn utf8_paths_http_check_and_range_headers_never_panic_on_multibyte_boundaries() {
        // Bug B regression: byte index 7 falls inside `'全'` in `E:\E_全部媒体\...`
        // and byte index 7 falls inside `'乐'` in `D:\音乐\test.mp3`.
        let osu_path = Path::new(r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\1000007\audio.mp3");
        let music_path = Path::new(r"D:\音乐\test.mp3");
        let short_cjk = Path::new("全媒体音乐");

        assert!(!is_http_media_url(osu_path));
        assert!(!is_http_media_url(music_path));
        assert!(!is_http_media_url(short_cjk));

        let (len1, buf1, n1) = read_audio_file_header(osu_path);
        assert_eq!(len1, 0);
        assert_eq!(n1, 0);
        assert!(buf1.is_empty());

        let (len2, buf2, n2) = read_audio_file_header(music_path);
        assert_eq!(len2, 0);
        assert_eq!(n2, 0);
        assert!(buf2.is_empty());

        // Case-insensitive HTTP/HTTPS detection (including leading whitespace)
        assert!(is_http_media_url(Path::new("http://127.0.0.1:8080/a.mp3")));
        assert!(is_http_media_url(Path::new("HTTP://EXAMPLE.COM/track.flac")));
        assert!(is_http_media_url(Path::new("  HtTpS://cdn.example.com/a.m4a")));
        assert!(!is_http_media_url(Path::new("file:///E:/E_全部媒体/a.mp3")));

        // Range & content-type parsers on multi-byte UTF-8 inputs straddling byte index 6
        assert_eq!(parse_byte_range_header("全部媒体测试"), None);
        assert_eq!(parse_byte_range_header("音乐=0-10"), None);
        assert_eq!(parse_byte_range_header("BYTES=128-511"), Some((Some(128), Some(511))));
        assert_eq!(parse_byte_range_header("  ByTeS=64-"), Some((Some(64), None)));

        assert_eq!(parse_content_range_bounds("全部媒体 0-9/10"), (None, Some(10)));
        assert_eq!(parse_content_range_bounds("全部媒体测试"), (None, None));
        assert_eq!(
            parse_content_range_bounds("Bytes 100-199/4096"),
            (Some((100, 199)), Some(4096))
        );

        assert_eq!(
            pick_proxy_content_type(Some("全部媒体/音频"), "audio/mpeg"),
            "audio/mpeg"
        );
        assert_eq!(
            pick_proxy_content_type(Some("AUDIO/FLAC; charset=utf-8"), "audio/mpeg"),
            "AUDIO/FLAC"
        );
    }

    #[test]
    fn start_playback_for_gen_rejects_superseded_and_surfaces_last_error_and_pause_monotonicity() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
                let _ = take_last_error();
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::start_for_gen_clean") {
                    g.queue.clear();
    g.original_queue.clear();
                    g.queue_index = 0;
                    g.auto_advance_cb = None;
                    g.auto_advance_gen_cb = None;
                }
            }
        }
        let _guard = CleanGuard;

        let mk_track = |id: &str, dur: f64| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: None,
            name: id.to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: dur,
            artwork_url: None,
            audio_traits: Vec::new(),
        };

        // 1. begin_track_transition_gen returns monotonically increasing tokens, and
        //    start_playback_file_for_gen / start_playback_range_stream_for_gen reject stale tokens
        let g1 = begin_track_transition_gen();
        let g2 = begin_track_transition_gen();
        assert!(g2 > g1);
        assert_eq!(current_session_gen(), g2);

        let stream = ResolvedAudioStream {
            url: "http://127.0.0.1:9/test.mp3".to_string(),
            file_ext: "mp3".to_string(),
            quality_label: "MP3".to_string(),
            ..Default::default()
        };
        let err_file = start_playback_file_for_gen(
            "local",
            Some((vec![mk_track("local:stale", 180.0)], 0)),
            None,
            stream.clone(),
            PathBuf::from(r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\1000007\audio.mp3"),
            Some(g1),
        )
        .expect_err("stale expected_gen must be rejected for file playback");
        assert!(
            is_download_cancelled_err(&err_file),
            "expected cancelled error, got: {err_file}"
        );
        assert_eq!(
            current_session_gen(),
            g2,
            "rejected stale start must NOT mutate PLAY_SESSION_GEN"
        );

        let err_range = start_playback_range_stream_for_gen(
            "bilibili",
            Some((vec![mk_track("bili:stale", 180.0)], 0)),
            None,
            stream.clone(),
            Some(g1),
        )
        .expect_err("stale expected_gen must be rejected for range stream");
        assert!(is_download_cancelled_err(&err_range));
        assert_eq!(current_session_gen(), g2);

        // 2. OGG MF_E_UNSUPPORTED_BYTESTREAM_TYPE formatting + take_last_error() draining
        let ogg_stream = ResolvedAudioStream {
            file_ext: "ogg".to_string(),
            ..Default::default()
        };
        let ogg_msg = format_mf_decode_error(
            r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\100\audio.ogg",
            &ogg_stream,
            MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
            "无法解码音频流",
            "0xC00D36C4",
        );
        assert!(
            ogg_msg.contains("MF_E_UNSUPPORTED_BYTESTREAM_TYPE")
                && !ogg_msg.contains("Web 媒体扩展"),
            "unexpected ogg error text: {ogg_msg}"
        );

        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::start_for_gen_seed")
                .unwrap();
            g.active = true;
            g.paused = false;
            g.switching_track = false;
            g.queue = vec![mk_track("local:1", 200.0), mk_track("local:2", 210.0)];
            g.queue_index = 0;
            g.duration_sec = 200.0;
            g.position_sec = 42.0;
            g.last_updated = Instant::now() - Duration::from_millis(55);
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }
        let active_gen = current_session_gen();

        // Stale worker error must NOT pause the active track or populate LAST_ERROR
        record_playback_worker_error(active_gen.saturating_sub(1), "stale err".to_string());
        assert!(take_last_error().is_none());
        assert_eq!(get_playback_state().status, "Playing");

        // Current worker error pauses playback, bumps STATE_SEQ, and surfaces via take_last_error()
        let seq_before_err = state_seq();
        record_playback_worker_error(active_gen, ogg_msg.clone());
        assert!(state_seq() > seq_before_err);
        assert_eq!(get_playback_state().status, "Paused");
        assert_eq!(take_last_error(), Some(ogg_msg));
        assert!(take_last_error().is_none(), "take_last_error must drain once");

        // 3. Exact audible playhead freeze on Playing -> Paused (NO blind wall-clock +dt bump;
        //    clamps cleanly to duration_sec and clears anchor_instant / resuming_audio_clock)
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::pause_seed")
                .unwrap();
            set_paused_locked(&mut g, false);
            g.switching_track = false;
            g.duration_sec = 200.0;
            g.position_sec = 50.0;
            g.anchor_instant = Some(Instant::now() - Duration::from_millis(60));
            g.last_updated = Instant::now() - Duration::from_millis(60);
        }
        let paused_st = control("pause", None).expect("pause ok");
        assert_eq!(paused_st.status, "Paused");
        assert!(
            (paused_st.position_sec - 50.0).abs() < 1e-6,
            "pause must hold exact synced audible position (50.0) without blind +dt wall-clock bump, got {}",
            paused_st.position_sec
        );
        // Repeated pause while already paused must keep playhead frozen
        thread::sleep(Duration::from_millis(20));
        let paused_st2 = control("pause", None).expect("second pause ok");
        assert!(
            (paused_st2.position_sec - paused_st.position_sec).abs() < 1e-9,
            "already-paused control('pause') must not drift playhead"
        );

        // Out-of-bounds position is still clamped to duration_sec on toggle-pause
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::pause_clamp_seed")
                .unwrap();
            set_paused_locked(&mut g, false);
            g.duration_sec = 50.08;
            g.position_sec = 50.25;
            g.last_updated = Instant::now() - Duration::from_secs(2);
        }
        let clamped_st = control("toggle", None).expect("toggle to pause ok");
        assert_eq!(clamped_st.status, "Paused");
        assert!((clamped_st.position_sec - 50.08).abs() < 1e-6);

        // 4. WASAPI padding subtraction helper
        let pos_audible = compute_audible_position_sec(10.0, 48_000.0, 2880, 1.0, 48_000);
        assert!((pos_audible - 10.94).abs() < 1e-6);
        // 384kHz output -> 48kHz source: step_src_per_out = 0.125, 23040 out frames = 2880 src frames = 0.06s
        let pos_384k = compute_audible_position_sec(0.0, 48_000.0, 23_040, 0.125, 48_000);
        assert!((pos_384k - 0.94).abs() < 1e-6);

        // 5. control("next") invokes auto_advance_gen_cb with the new session gen token
        let cb_seen = Arc::new(Mutex::new(None::<(String, usize, String, u64)>));
        let cb_seen_c = Arc::clone(&cb_seen);
        set_auto_advance_gen_callback(Arc::new(move |tag, idx, tr, g| {
            *cb_seen_c.lock().unwrap() = Some((tag, idx, tr.id, g));
        }));
        let gen_before_next = current_session_gen();
        let _ = control("next", None).expect("next ok");
        let seen = cb_seen.lock().unwrap().clone().expect("gen cb fired");
        assert_eq!(seen.1, 1);
        assert_eq!(seen.2, "local:2");
        assert!(seen.3 > gen_before_next);
        assert_eq!(seen.3, current_session_gen());
    }

    #[test]
    fn control_prev_restart_branch_bumps_state_seq_and_resets_position_to_zero() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::prev_restart_clean") {
                    g.queue.clear();
    g.original_queue.clear();
                    g.queue_index = 0;
                    g.auto_advance_cb = None;
                    g.auto_advance_gen_cb = None;
                }
            }
        }
        let _guard = CleanGuard;

        let mk_track = |id: &str, dur: f64| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: None,
            name: id.to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: dur,
            artwork_url: None,
            audio_traits: Vec::new(),
        };

        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::prev_restart_seed")
                .unwrap();
            g.active = true;
            g.paused = false;
            g.switching_track = false;
            g.queue = vec![mk_track("local:1", 200.0), mk_track("local:2", 210.0)];
            g.queue_index = 1;
            g.duration_sec = 210.0;
            g.position_sec = 12.5;
            g.pending_seek_sec = None;
            g.last_updated = Instant::now();
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }

        let seq_before = state_seq();
        let st = control("prev", None).expect("prev restart ok");
        assert!(
            state_seq() > seq_before,
            "control(\"prev\") restart branch must increment NATIVE_STATE_SEQ via wake_ui()"
        );
        assert_eq!(st.position_sec, 0.0);
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::prev_restart_verify")
                .unwrap();
            assert_eq!(g.queue_index, 1, "restart branch must stay on current track");
            assert_eq!(g.position_sec, 0.0);
            assert_eq!(g.pending_seek_sec, Some(0.0));
        }
    }

    #[test]
    fn control_next_and_prev_on_empty_queue_never_deadlock_and_return_idle() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::empty_nav_clean") {
                    g.auto_advance_cb = None;
                    g.auto_advance_gen_cb = None;
                }
            }
        }
        let _guard = CleanGuard;

        stop_and_clear();
        let started = Instant::now();
        let st_next = control("next", None).expect("control('next') on empty queue must not deadlock");
        let st_prev = control("prev", None).expect("control('prev') on empty queue must not deadlock");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "empty queue next/prev should return immediately"
        );
        assert!(!st_next.active);
        assert!(!st_prev.active);
        assert!(st_next.title.is_empty());
        assert!(st_prev.title.is_empty());

        // Subsequent UI reads and track transition must NOT hang on PLAYER lock
        let snap = get_playback_state();
        assert!(!snap.active);
        let gen_before = current_session_gen();
        let gen_after = begin_track_transition_gen();
        assert!(gen_after > gen_before);
    }

    #[test]
    fn control_rejects_non_finite_volume_and_seek_and_gates_inactive_queue() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::validation_clean") {
                    g.volume = 0.85;
                    g.auto_advance_cb = None;
                    g.auto_advance_gen_cb = None;
                }
                SAVED_VOLUME_BITS.store(0.85_f64.to_bits(), Ordering::Release);
            }
        }
        let _guard = CleanGuard;

        stop_and_clear();
        set_saved_volume(0.65);

        // Non-finite volume values must return Err and leave saved volume untouched
        assert!(control("volume", Some(f64::NAN)).is_err());
        assert!(control("volume", Some(f64::INFINITY)).is_err());
        assert!(control("volume", Some(f64::NEG_INFINITY)).is_err());
        assert!((get_saved_volume() - 0.65).abs() < 1e-6);

        // Non-finite seek values must return Err
        assert!(control("seek", Some(f64::NAN)).is_err());
        assert!(control("seek", Some(f64::INFINITY)).is_err());
        assert!(control("seek", Some(f64::NEG_INFINITY)).is_err());

        // Inactive player with residual queue items: play/pause/toggle/seek/next/prev must all be no-ops
        let cb_fired = Arc::new(AtomicBool::new(false));
        let cb_clone = Arc::clone(&cb_fired);
        set_auto_advance_gen_callback(Arc::new(move |_, _, _, _| {
            cb_clone.store(true, Ordering::Release);
        }));
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::inactive_gate_seed")
                .unwrap();
            g.active = false;
            g.paused = true;
            g.position_sec = 0.0;
            g.pending_seek_sec = None;
            g.queue = vec![AgentTrackInput {
                id: "local:inactive-1".to_string(),
                catalog_id: None,
                kind: None,
                name: "Inactive 1".to_string(),
                artist_name: "Artist".to_string(),
                album_name: "Album".to_string(),
                duration_sec: 180.0,
                artwork_url: None,
                audio_traits: Vec::new(),
            }];
            g.queue_index = 0;
        }

        for act in ["play", "pause", "toggle", "next", "prev"] {
            let st = control(act, None).expect("gated inactive control ok");
            assert!(!st.active, "{act} on inactive player must return idle state");
        }
        let seek_st = control("seek", Some(30.0)).expect("gated inactive seek ok");
        assert!(!seek_st.active);
        assert!(!cb_fired.load(Ordering::Acquire), "inactive next/prev must not fire callback");
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::inactive_gate_verify")
                .unwrap();
            assert!(!g.active);
            assert!(g.paused, "play/toggle must not unpause inactive player");
            assert_eq!(g.position_sec, 0.0, "seek must not mutate inactive position");
            assert_eq!(g.pending_seek_sec, None, "seek must not arm pending_seek_sec while inactive");
        }
    }

    #[test]
    fn stop_and_clear_clears_queue_so_next_does_not_restart_playback() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
                if let Ok(mut g) = PLAYER.recover_poisoned_and_log("test::stop_clear_clean") {
                    g.auto_advance_cb = None;
                    g.auto_advance_gen_cb = None;
                }
            }
        }
        let _guard = CleanGuard;

        let cb_fired = Arc::new(AtomicBool::new(false));
        let cb_clone = Arc::clone(&cb_fired);
        set_auto_advance_gen_callback(Arc::new(move |_, _, _, _| {
            cb_clone.store(true, Ordering::Release);
        }));

        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::stop_clear_seed")
                .unwrap();
            g.active = true;
            g.paused = false;
            g.queue = vec![
                AgentTrackInput {
                    id: "local:a".to_string(),
                    catalog_id: None,
                    kind: None,
                    name: "Track A".to_string(),
                    artist_name: "Artist".to_string(),
                    album_name: "Album".to_string(),
                    duration_sec: 180.0,
                    artwork_url: None,
                    audio_traits: Vec::new(),
                },
                AgentTrackInput {
                    id: "local:b".to_string(),
                    catalog_id: None,
                    kind: None,
                    name: "Track B".to_string(),
                    artist_name: "Artist".to_string(),
                    album_name: "Album".to_string(),
                    duration_sec: 200.0,
                    artwork_url: None,
                    audio_traits: Vec::new(),
                },
            ];
            g.queue_index = 0;
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }

        stop_and_clear();
        assert!(!is_active());
        assert!(get_queue_tracks().is_empty(), "stop_and_clear must clear g.queue");
        assert_eq!(get_queue_index(), 0);
        assert_eq!(get_queue_progress(), (0, 0, Vec::new()));

        let st_next = control("next", None).expect("next after stop must succeed as idle no-op");
        let st_prev = control("prev", None).expect("prev after stop must succeed as idle no-op");
        assert!(!st_next.active);
        assert!(!st_prev.active);
        assert!(
            !cb_fired.load(Ordering::Acquire),
            "next/prev after stop_and_clear must NOT restart playback via auto_advance_gen_cb"
        );
    }

    #[test]
    fn ui_reads_and_track_transition_never_block_while_player_lock_is_held() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
            }
        }
        let _guard = CleanGuard;

        stop_and_clear();
        // Hold PLAYER on a background thread for 250ms while verifying UI-thread reads & transition
        // return in <50ms without blocking!
        let (locked_tx, locked_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let holder = thread::spawn(move || {
            let _g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::contend_holder")
                .expect("acquire PLAYER on holder thread");
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });
        locked_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("holder acquired PLAYER");

        let t0 = Instant::now();
        let _ = get_playback_state();
        let _ = try_get_playback_state();
        let _ = get_queue_tracks();
        let _ = get_queue_progress();
        let _ = get_queue_index();
        let _ = get_saved_volume();
        let g1 = begin_track_transition_gen();
        let elapsed = t0.elapsed();

        let _ = release_tx.send(());
        let _ = holder.join();

        assert!(
            elapsed < Duration::from_millis(80),
            "UI reads + begin_track_transition_gen must never block on PLAYER; took {:?}",
            elapsed
        );
        assert!(g1 > 0);
    }

    #[test]
    fn generation_scoped_download_cancel_isolates_newer_sessions() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");

        rt.block_on(async {
            // Advance PLAY_SESSION_GEN to a fresh pair (old_gen, new_gen)
            let old_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            let new_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            cancel_stream_downloads_older_than(new_gen);

            // Claiming a download for stale old_gen must fail cleanly
            assert!(
                claim_download_gen_for_session(old_gen, Some(old_gen)).is_err(),
                "stale session gen must be rejected"
            );

            // Claim and register an active download task for new_gen
            let new_dl_gen = claim_download_gen_for_session(new_gen, Some(new_gen))
                .expect("current session gen claim must succeed");
            let task = tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
            let abort_h = task.abort_handle();
            {
                let mut slot = ACTIVE_DOWNLOAD_ABORT.lock().unwrap();
                *slot = Some((new_dl_gen, new_gen, abort_h));
            }

            // Older thread trying to cancel at `old_gen` or `new_gen` MUST NOT abort `new_gen`'s task!
            assert!(!cancel_downloads_older_than_inner(old_gen));
            assert!(!cancel_downloads_older_than_inner(new_gen));
            assert!(
                !task.is_finished(),
                "older cancellation token must NEVER abort a newer generation's active download"
            );
            assert!(
                !is_download_superseded(new_dl_gen, new_gen),
                "current download must remain valid after stale cancellation"
            );

            // Stale claim from old_gen must also leave new_gen's active download untouched!
            assert!(claim_download_gen_for_session(old_gen, None).is_err());
            assert!(!task.is_finished());

            // Newer generation (`new_gen + 1`) DOES cancel `new_gen`'s active download!
            let next_gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            assert!(cancel_downloads_older_than_inner(next_gen));
            assert!(is_download_superseded(new_dl_gen, new_gen));
            let res = task.await;
            assert!(
                res.is_err() && res.unwrap_err().is_cancelled(),
                "newer session gen must abort older session's active download"
            );
        });
    }

    #[test]
    fn player_wake_event_compare_and_clear_and_gen_guard_prevent_handle_clobber() {
        let prev_handle = {
            let mut g = lock_player_wake();
            let old = g.1;
            g.1 = 0;
            old
        };
        struct WakeRestore(usize);
        impl Drop for WakeRestore {
            fn drop(&mut self) {
                lock_player_wake().1 = self.0;
            }
        }
        let _restore = WakeRestore(prev_handle);

        let gen1 = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let h1: usize = 0x1111_0001;
        let h2: usize = 0x2222_0002;

        // Current gen registers h1 successfully
        assert!(register_player_wake_event_for_gen(gen1, h1));
        assert_eq!(lock_player_wake().1, h1);

        // Advance to gen2 and register h2
        let gen2 = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        assert!(register_player_wake_event_for_gen(gen2, h2));
        assert_eq!(lock_player_wake().1, h2);

        // Stale gen1 trying to re-register h1 MUST be rejected (no clobber of gen2's h2)
        assert!(!register_player_wake_event_for_gen(gen1, h1));
        assert_eq!(lock_player_wake().1, h2);

        // Old EventHandleGuard(h1) dropping MUST NOT clear h2
        assert!(!unregister_player_wake_event_if_matches(h1));
        assert_eq!(lock_player_wake().1, h2);

        // Matching EventHandleGuard(h2) dropping DOES clear to 0
        assert!(unregister_player_wake_event_if_matches(h2));
        assert_eq!(lock_player_wake().1, 0);
    }

    #[test]
    fn rebind_padding_subtraction_prevents_forward_clock_leap() {
        // 48kHz source -> 48kHz output (`step = 1.0`), 1.0s pushed, 60ms (2880 frames) still buffered
        let seek_base = 12.0;
        let played_before = 48_000.0;
        let pad_before = 2_880u32;
        let step_1x = 1.0;
        let audible_before =
            compute_audible_position_sec(seek_base, played_before, pad_before, step_1x, 48_000);
        assert!((audible_before - 12.94).abs() < 1e-6);

        // Dropping old WASAPI session discards `pad_before` frames; new session starts with padding=0
        let played_after =
            subtract_discarded_padding_from_played_frames(played_before, pad_before, step_1x);
        let audible_after =
            compute_audible_position_sec(seek_base, played_after, 0, 0.5, 48_000);
        assert!(
            (audible_after - audible_before).abs() < 1e-6,
            "rebind must preserve exact audible position ({audible_before}), got {audible_after}"
        );

        // High-rate 384kHz output -> 48kHz source (`step = 0.125`), 23040 out frames = 2880 src frames
        let played_384k_after =
            subtract_discarded_padding_from_played_frames(48_000.0, 23_040, 0.125);
        assert!((played_384k_after - 45_120.0).abs() < 1e-6);

        // Never underflows below 0.0
        assert_eq!(
            subtract_discarded_padding_from_played_frames(100.0, 5000, 1.0),
            0.0
        );
    }

    #[test]
    fn dead_worker_detection_resuming_clock_gate_and_mf_flags() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
            }
        }
        let _guard = CleanGuard;

        // 1. Dead worker resurrection gate
        assert!(should_resurrect_dead_worker(true, false, false, true));
        assert!(!should_resurrect_dead_worker(true, false, true, true));
        assert!(!should_resurrect_dead_worker(true, true, false, true));
        assert!(!should_resurrect_dead_worker(false, false, false, true));
        assert!(!should_resurrect_dead_worker(true, false, false, false));

        // 2. MF read flag classification
        assert_eq!(
            classify_mf_read_flags(MF_SOURCE_READERF_ERROR),
            MfReadFlagAction::Error
        );
        assert_eq!(
            classify_mf_read_flags(MF_SOURCE_READERF_ENDOFSTREAM),
            MfReadFlagAction::EndOfStream
        );
        assert_eq!(
            classify_mf_read_flags(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED),
            MfReadFlagAction::MediaTypeChanged
        );
        assert_eq!(
            classify_mf_read_flags(MF_SOURCE_READERF_STREAMTICK),
            MfReadFlagAction::StreamTick
        );
        assert_eq!(classify_mf_read_flags(0), MfReadFlagAction::Data);

        // 3. control("play") marks resuming_audio_clock=true (no premature extrapolation until
        //    render thread calls Start() and sync_audible_clock_to_player)
        let mk_track = |id: &str, dur: f64| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: None,
            name: id.to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: dur,
            artwork_url: None,
            audio_traits: Vec::new(),
        };
        let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::resume_gate_seed")
                .unwrap();
            g.active = true;
            set_paused_locked(&mut g, true);
            g.switching_track = false;
            g.worker_alive = true;
            g.queue = vec![mk_track("local:resume", 180.0)];
            g.queue_index = 0;
            g.duration_sec = 180.0;
            g.position_sec = 30.0;
            g.pending_seek_sec = None;
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }

        let play_st = control("play", None).expect("play ok");
        assert_eq!(play_st.status, "Playing");
        assert!(
            !play_st.position_is_calibrated,
            "control('play') must keep position_is_calibrated=false until WASAPI Start() runs"
        );
        thread::sleep(Duration::from_millis(35));
        let mid_st = get_playback_state();
        assert!(
            (mid_st.position_sec - 30.0).abs() < 1e-6,
            "playhead must NOT extrapolate while resuming_audio_clock is true, got {}",
            mid_st.position_sec
        );

        // Once WASAPI Start() completes and syncs audible clock, calibration flips true & wakes UI
        let seq_before = state_seq();
        assert!(sync_audible_clock_to_player(gen, 30.02, false, false, true));
        assert!(
            state_seq() > seq_before,
            "first audible clock sync after resume must wake UI immediately"
        );
        let synced_st = get_playback_state();
        assert!(synced_st.position_is_calibrated);
        assert!(synced_st.position_sec >= 30.02);
        assert!(synced_st.sampled_at.is_some());
    }

    #[test]
    fn snapshot_sampled_at_avoids_double_count_and_clears_on_resume_or_switch() {
        let mut shared = PlayerShared::default();
        shared.active = true;
        shared.paused = false;
        shared.switching_track = false;
        shared.resuming_audio_clock = false;
        shared.backend_tag = "local".to_string();
        shared.queue = vec![AgentTrackInput {
            id: "local:sampled_at".to_string(),
            name: "SampledAt".to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: 200.0,
            ..AgentTrackInput::default()
        }];
        shared.queue_index = 0;
        shared.duration_sec = 200.0;
        shared.position_sec = 40.0;
        let old_anchor = Instant::now() - Duration::from_millis(120);
        shared.anchor_instant = Some(old_anchor);
        shared.last_updated = old_anchor;

        let before = Instant::now();
        let st = snapshot_locked(&shared);
        let after = Instant::now();

        // `position_sec` already includes `extra` (~120ms), and `sampled_at` MUST be `Some(snap_now)`
        // (not the aged `anchor_instant`) so downstream `sampled_at.elapsed()` never double-counts `extra`.
        assert!(
            st.position_sec >= 40.11 && st.position_sec <= 40.25,
            "snapshot position_sec must include ~120ms extra once, got {}",
            st.position_sec
        );
        let sampled = st
            .sampled_at
            .expect("live calibrated native snapshot must emit Some(snap_now)");
        assert!(
            sampled >= before && sampled <= after,
            "sampled_at must be snap_now (within [before, after]), not aged anchor_instant"
        );
        let compensated = st.position_sec + sampled.elapsed().as_secs_f64();
        assert!(
            compensated < 40.22,
            "downstream sample-age compensation must not double-count extra (got {compensated})"
        );

        // While resuming audio clock (before WASAPI Start() syncs), `sampled_at` MUST be None.
        shared.resuming_audio_clock = true;
        let st_resuming = snapshot_locked(&shared);
        assert_eq!(st_resuming.sampled_at, None);
        assert!(!st_resuming.position_is_calibrated);
        assert!((st_resuming.position_sec - 40.0).abs() < 1e-6);

        // While switching tracks, `sampled_at` MUST also be None.
        shared.resuming_audio_clock = false;
        shared.switching_track = true;
        let st_switching = snapshot_locked(&shared);
        assert_eq!(st_switching.sampled_at, None);
        assert!(!st_switching.position_is_calibrated);
        assert_eq!(st_switching.position_sec, 0.0);
    }

    #[test]
    fn range_proxy_write_survives_paused_backpressure_and_cancels_on_shutdown() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");

        rt.block_on(async {
            // 1. Paused backpressure over a deterministic 1 KiB pipe:
            //    must NEVER time out even well past `unpaused_stall_cap` (140ms > 60ms),
            //    and must complete cleanly once the reader resumes!
            let (mut writer_io, mut reader_io) = tokio::io::duplex(1024);
            let paused = Arc::new(AtomicBool::new(true));
            let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

            let payload = vec![0x5Au8; 32 * 1024];
            let payload_len = payload.len();
            let paused_c = Arc::clone(&paused);

            let writer_task = tokio::spawn(async move {
                write_all_cancelable_with_timeouts(
                    &mut writer_io,
                    &payload,
                    &mut shutdown_rx,
                    &paused_c,
                    Duration::from_millis(20),
                    Duration::from_millis(60),
                )
                .await
            });

            tokio::time::sleep(Duration::from_millis(140)).await;
            assert!(
                !writer_task.is_finished(),
                "paused backpressured write must NEVER time out"
            );

            paused.store(false, Ordering::Release);
            let mut total_read = 0usize;
            let mut buf = vec![0u8; 4096];
            while total_read < payload_len {
                let n = reader_io.read(&mut buf).await.expect("read");
                assert!(n > 0);
                total_read += n;
            }
            assert!(
                writer_task.await.expect("join").is_ok(),
                "resumed write after paused backpressure must finish cleanly"
            );
            drop(shutdown_tx);

            // 2. Unpaused stall eventually times out at `unpaused_stall_cap`
            let (mut w_unpaused, _r_unpaused) = tokio::io::duplex(1024);
            paused.store(false, Ordering::Release);
            let (_tx_u, mut rx_u) = tokio::sync::watch::channel(false);
            let big = vec![0xA5u8; 16 * 1024];
            let res_unpaused = write_all_cancelable_with_timeouts(
                &mut w_unpaused,
                &big,
                &mut rx_u,
                &paused,
                Duration::from_millis(15),
                Duration::from_millis(45),
            )
            .await;
            assert!(
                res_unpaused.is_err(),
                "unpaused stalled write should abort after unpaused_stall_cap"
            );

            // 3. Shutdown token immediately cancels a stalled paused write
            let (mut w_cancel, _r_cancel) = tokio::io::duplex(1024);
            paused.store(true, Ordering::Release);
            let (tx2, mut rx2) = tokio::sync::watch::channel(false);
            let paused2 = Arc::clone(&paused);
            let cancel_task = tokio::spawn(async move {
                write_all_cancelable_with_timeouts(
                    &mut w_cancel,
                    &big,
                    &mut rx2,
                    &paused2,
                    Duration::from_millis(50),
                    Duration::from_millis(100),
                )
                .await
            });
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert!(!cancel_task.is_finished());
            let _ = tx2.send(true);
            let cancel_res = tokio::time::timeout(Duration::from_secs(1), cancel_task)
                .await
                .expect("shutdown must cancel immediately")
                .expect("join");
            assert!(cancel_res.is_err());
        });
    }

    #[test]
    fn repeat_mode_one_all_off_and_hot_shuffle_on_live_queue() {
        let mk = |id: &str, name: &str| AgentTrackInput {
            id: id.to_string(),
            catalog_id: None,
            kind: None,
            name: name.to_string(),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: 180.0,
            artwork_url: None,
            audio_traits: Vec::new(),
        };

        // 1. RepeatMode::One on a multi-track queue replays the CURRENT track instead of advancing!
        let mut s_one = PlayerShared {
            active: true,
            paused: false,
            switching_track: false,
            repeat_mode: RepeatMode::One,
            backend_tag: "netease".to_string(),
            queue: vec![mk("ne:1", "A"), mk("ne:2", "B"), mk("ne:3", "C")],
            queue_index: 1,
            duration_sec: 180.0,
            position_sec: 179.9,
            auto_advance_cb: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };
        let next_one = resolve_natural_eof_locked(&mut s_one);
        assert_eq!(s_one.queue_index, 1, "RepeatMode::One must stay on index 1");
        match next_one.expect("RepeatMode::One must trigger replay on natural EOF") {
            AutoAdvanceDispatch::Legacy(_, _, idx, tr)
            | AutoAdvanceDispatch::WithGen(_, _, idx, tr, _) => {
                assert_eq!(idx, 1);
                assert_eq!(tr.id, "ne:2");
            }
        }

        // 2. RepeatMode::All wraps from last track back to index 0
        let mut s_all = PlayerShared {
            active: true,
            paused: false,
            switching_track: false,
            repeat_mode: RepeatMode::All,
            backend_tag: "netease".to_string(),
            queue: vec![mk("ne:1", "A"), mk("ne:2", "B"), mk("ne:3", "C")],
            queue_index: 2,
            duration_sec: 180.0,
            position_sec: 179.9,
            auto_advance_cb: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };
        let next_all = resolve_natural_eof_locked(&mut s_all);
        assert_eq!(s_all.queue_index, 0);
        match next_all.expect("RepeatMode::All must wrap on natural EOF") {
            AutoAdvanceDispatch::Legacy(_, _, idx, tr)
            | AutoAdvanceDispatch::WithGen(_, _, idx, tr, _) => {
                assert_eq!(idx, 0);
                assert_eq!(tr.id, "ne:1");
            }
        }

        // 3. RepeatMode::Off stops cleanly at the last track
        let mut s_off = PlayerShared {
            active: true,
            paused: false,
            switching_track: false,
            repeat_mode: RepeatMode::Off,
            backend_tag: "netease".to_string(),
            queue: vec![mk("ne:1", "A"), mk("ne:2", "B")],
            queue_index: 1,
            duration_sec: 180.0,
            position_sec: 179.9,
            auto_advance_cb: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };
        assert!(resolve_natural_eof_locked(&mut s_off).is_none());
        assert!(s_off.paused);

        // 4. Live set_shuffle(true/false) hot-shuffles and restores original order without dropping current track
        let prev_shuf = get_shuffle();
        let prev_rep = get_repeat_mode();
        let orig: Vec<AgentTrackInput> = (0..8)
            .map(|i| mk(&format!("ne:{i}"), &format!("Track {i}")))
            .collect();
        {
            let mut g = PLAYER
                .recover_poisoned_and_log("test::hot_shuffle_setup")
                .expect("lock");
            g.active = true;
            g.queue = orig.clone();
            g.original_queue.clear();
            g.queue_index = 3;
            g.shuffle = false;
        }
        set_shuffle(true);
        {
            let g = PLAYER
                .recover_poisoned_and_log("test::hot_shuffle_on")
                .expect("lock");
            assert!(g.shuffle);
            assert_eq!(g.queue.len(), 8);
            assert_eq!(g.queue_index, 0);
            assert_eq!(
                g.queue[0].id, "ne:3",
                "active track must remain playing at index 0"
            );
            assert_eq!(g.original_queue.len(), 8);
        }
        set_shuffle(false);
        {
            let g = PLAYER
                .recover_poisoned_and_log("test::hot_shuffle_off")
                .expect("lock");
            assert!(!g.shuffle);
            assert_eq!(g.queue.len(), 8);
            assert_eq!(
                g.queue_index, 3,
                "disabling shuffle must restore active track's original index"
            );
            let ids: Vec<&str> = g.queue.iter().map(|t| t.id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["ne:0", "ne:1", "ne:2", "ne:3", "ne:4", "ne:5", "ne:6", "ne:7"]
            );
        }
        {
            let mut g = PLAYER
                .recover_poisoned_and_log("test::hot_shuffle_cleanup")
                .expect("lock");
            g.active = false;
            g.queue.clear();
            g.original_queue.clear();
            g.queue_index = 0;
            g.shuffle = prev_shuf;
        }
        set_shuffle(prev_shuf);
        set_repeat_mode(prev_rep);
    }

    #[test]
    fn wasapi_startup_ring_fill_holds_zero_until_audible_onset_prevents_snapback() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                stop_and_clear();
            }
        }
        let _guard = CleanGuard;

        // 1. Pure audible-onset crossing checks while WASAPI DAC ring buffer fills
        let src_sr = 48_000u32;
        let step = 1.0f64;
        // Ring just filled with 4800 frames, cur_padding == 4800 -> audible == 0.0 -> NOT crossed
        let pos_ring_filling = compute_audible_position_sec(0.0, 4_800.0, 4_800, step, src_sr);
        assert_eq!(pos_ring_filling, 0.0);
        assert!(!has_audible_onset_crossed(pos_ring_filling, 0.0));
        // Sub-1ms trace (24 frames = 0.5ms) -> still NOT crossed
        let pos_sub_ms = compute_audible_position_sec(0.0, 4_824.0, 4_800, step, src_sr);
        assert!(!has_audible_onset_crossed(pos_sub_ms, 0.0));
        // First real 10ms WASAPI period drained (480 audible frames = 10ms) -> CROSSED!
        let pos_first_audible = compute_audible_position_sec(0.0, 5_280.0, 4_800, step, src_sr);
        assert!(pos_first_audible >= 0.0099);
        assert!(has_audible_onset_crossed(pos_first_audible, 0.0));

        // 2. End-to-end startup clock behavior: Start() calls sync_audible_clock_to_player_ex
        //    with arm_extrapolation=false -> holds exact 0.0 with position_is_calibrated=false
        //    and sampled_at=None even across a 60ms ring-fill delay, then advances monotonically
        //    once first audible frames cross > 1ms with ZERO snap-back to 0.0!
        let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::wasapi_onset_seed")
                .unwrap();
            *g = PlayerShared::default();
            g.active = true;
            set_paused_locked(&mut g, false);
            g.switching_track = false;
            g.resuming_audio_clock = true;
            g.worker_alive = true;
            g.queue = vec![AgentTrackInput {
                id: "local:onset".to_string(),
                name: "Onset Test".to_string(),
                artist_name: "Artist".to_string(),
                album_name: "Album".to_string(),
                duration_sec: 180.0,
                ..AgentTrackInput::default()
            }];
            g.queue_index = 0;
            g.duration_sec = 180.0;
            g.position_sec = 0.0;
            g.anchor_instant = None;
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }

        assert!(sync_audible_clock_to_player_ex(
            gen, 0.0, false, true, true, false
        ));
        thread::sleep(Duration::from_millis(60));
        let st_filling = get_playback_state();
        assert_eq!(st_filling.status, "Playing");
        assert_eq!(
            st_filling.position_sec, 0.0,
            "WASAPI Start() before audible onset must hold position_sec at 0.0, got {}",
            st_filling.position_sec
        );
        assert!(
            !st_filling.position_is_calibrated,
            "WASAPI ring-fill before audible onset must report position_is_calibrated=false"
        );
        assert_eq!(
            st_filling.sampled_at, None,
            "WASAPI ring-fill before audible onset must emit sampled_at=None"
        );

        // First render tick once DAC drains 10ms (> 1ms): arms anchor_instant and calibrates!
        assert!(sync_audible_clock_to_player_ex(
            gen,
            pos_first_audible,
            false,
            true,
            true,
            true,
        ));
        let st_onset = get_playback_state();
        assert!(st_onset.position_is_calibrated);
        assert!(st_onset.sampled_at.is_some());
        assert!(
            st_onset.position_sec >= pos_first_audible,
            "calibrated onset must advance monotonically from 0.0 -> {pos_first_audible}, got {}",
            st_onset.position_sec
        );
    }

    #[test]
    fn test_polyphase_sinc_resampler_suppresses_ultrasonic_images_and_bypasses_1to1() {
        // 1. 1:1 bypass (44.1 kHz -> 44.1 kHz) must be bit-exact with exact frame accounting.
        let mut bypass = PolyphaseSincResampler::new(44_100, 44_100);
        let mut q = VecDeque::new();
        let src_vals = [[0.25f32, -0.5], [-0.125, 0.75], [0.5, 0.125], [-0.75, 0.25]];
        for s in src_vals {
            q.push_back(s);
        }
        let mut played = 0.0f64;
        for expected in src_vals {
            let out = bypass.next_output(&mut q, &mut played);
            assert_eq!(out, expected);
        }
        assert!((played - 4.0).abs() < 1e-9);

        // 2. 44.1 kHz -> 192 kHz upsampling of a 4 kHz + 12 kHz multi-tone:
        //    Passband tones must remain within ±0.5 dB while ultrasonic mirror images around
        //    32.1 kHz (44.1 - 12), 40.1 kHz (44.1 - 4), 56.1 kHz (44.1 + 12), 76.2 kHz (88.2 - 12),
        //    and 84.2 kHz (88.2 - 4) must be suppressed by > 85 dB (eliminating the 32k/64k/76.5k
        //    false Hi-Res spectral copies from linear interpolation!).
        let src_sr = 44_100u32;
        let out_sr = 192_000u32;
        let mut resampler = PolyphaseSincResampler::new(src_sr, out_sr);
        let mut pcm = VecDeque::with_capacity(6000);
        for n in 0..6000usize {
            let t = (n as f64) / (src_sr as f64);
            let s = 0.5 * (2.0 * std::f64::consts::PI * 4_000.0 * t).sin()
                + 0.5 * (2.0 * std::f64::consts::PI * 12_000.0 * t).sin();
            pcm.push_back([s as f32, -s as f32]);
        }
        let mut played_src = 0.0f64;
        let total_out = 12_288usize;
        let mut out_l = Vec::with_capacity(total_out);
        for _ in 0..total_out {
            let lr = resampler.next_output(&mut pcm, &mut played_src);
            assert!((lr[0] + lr[1]).abs() < 1e-5, "anti-symmetric stereo must stay exact");
            out_l.push(lr[0] as f64);
        }

        // Compute Hann-windowed Goertzel/DFT power on steady-state interior `[2048..10240]` (8192 samples)
        let slice = &out_l[2048..10240];
        let n_fft = slice.len();
        let dft_db = |freq_hz: f64| -> f64 {
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            let mut win_sum = 0.0f64;
            for (i, &x) in slice.iter().enumerate() {
                let w = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * (i as f64) / (n_fft as f64)).cos());
                win_sum += w;
                let ang = 2.0 * std::f64::consts::PI * freq_hz * (i as f64) / (out_sr as f64);
                re += x * w * ang.cos();
                im -= x * w * ang.sin();
            }
            let mag = 2.0 * (re * re + im * im).sqrt() / win_sum;
            20.0 * mag.max(1e-12).log10()
        };

        let db_4k = dft_db(4_000.0);
        let db_12k = dft_db(12_000.0);
        assert!(
            (db_4k - (-6.02)).abs() < 0.5,
            "4 kHz passband tone expected ~-6.02 dBFS, got {db_4k:.2} dBFS"
        );
        assert!(
            (db_12k - (-6.02)).abs() < 0.5,
            "12 kHz passband tone expected ~-6.02 dBFS, got {db_12k:.2} dBFS"
        );

        for &mirror_hz in &[
            32_100.0, 40_100.0, 48_100.0, 56_100.0, 64_000.0, 76_200.0, 84_200.0, 92_200.0,
        ] {
            let db_img = dft_db(mirror_hz);
            let suppression = db_4k - db_img;
            assert!(
                suppression > 85.0,
                "ultrasonic image at {mirror_hz:.0} Hz must be suppressed > 85 dB below passband (pass={db_4k:.2} dB, img={db_img:.2} dB, supp={suppression:.2} dB)"
            );
        }
    }

    #[test]
    fn test_plan_seek_sample_alignment_trims_preroll_and_anchors_exact_timestamps() {
        // Pre-roll sample ending before target -> discard entire sample
        assert_eq!(
            plan_seek_sample_alignment(60.0, 58.5, 44_100, 44_100),
            SeekSampleAlignAction::DiscardEntireSample
        );
        // Sample spanning target (starts 0.25s early, 1.0s long) -> trim 11,025 frames & anchor at 60.0s
        match plan_seek_sample_alignment(60.0, 59.75, 44_100, 44_100) {
            SeekSampleAlignAction::TrimAndAnchor {
                skip_frames,
                actual_start_sec,
            } => {
                assert_eq!(skip_frames, 11_025);
                assert!((actual_start_sec - 60.0).abs() < 1e-4);
            }
            other => panic!("expected TrimAndAnchor, got {other:?}"),
        }
        // Sample starting at/after target -> anchor directly at MF's true sample_start_sec
        assert_eq!(
            plan_seek_sample_alignment(60.0, 60.12, 44_100, 44_100),
            SeekSampleAlignAction::AnchorDirectly {
                actual_start_sec: 60.12
            }
        );
        // Missing/invalid timestamp -> fall back safely to requested target_sec
        assert_eq!(
            plan_seek_sample_alignment(60.0, -1.0, 44_100, 44_100),
            SeekSampleAlignAction::AnchorDirectly {
                actual_start_sec: 60.0
            }
        );
    }

    #[test]
    fn shuffle_toggle_during_in_flight_jump_and_jump_to_queue_index_preserve_order_and_index() {
        let mk_track = |id: &str| AgentTrackInput {
            id: format!("local:{id}"),
            name: format!("Song {id}"),
            artist_name: "Artist".to_string(),
            duration_sec: 195.0,
            ..Default::default()
        };
        let orig = vec![
            mk_track("0"),
            mk_track("1"),
            mk_track("2"),
            mk_track("3"),
            mk_track("4"),
            mk_track("5"),
        ];

        // Install a mock auto-advance callback that records dispatched `(idx, track_id, gen)`
        let dispatched = Arc::new(Mutex::new(Vec::<(usize, String, u64)>::new()));
        let dispatched_c = Arc::clone(&dispatched);
        set_auto_advance_gen_callback(Arc::new(move |_tag, idx, tr, gen| {
            dispatched_c.lock().unwrap().push((idx, tr.id, gen));
        }));

        // Seed active player at index 1 ("local:1") with shuffle OFF
        SHUFFLE_ENABLED_ATOMIC.store(false, Ordering::Release);
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.seed")
                .unwrap();
            let _ = clear_player_fields_locked(&mut g);
            g.active = true;
            g.backend_tag = "local".to_string();
            g.queue = orig.clone();
            g.original_queue.clear();
            g.queue_index = 1;
            g.shuffle = false;
            g.queue_order_rev = 10;
            g.in_flight_jump = None;
        }
        NATIVE_ACTIVE.store(true, Ordering::Release);

        // 1. Trigger `control("next")` -> advances to index 2 ("local:2") with async resolution in flight
        let _ = control("next", None).expect("control next");
        let (stale_jump_idx, target_id, inflight_gen) = dispatched
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("auto-advance fired");
        assert_eq!(stale_jump_idx, 2);
        assert_eq!(target_id, "local:2");

        // 2. While "local:2" URL resolution is STILL in flight, user toggles Shuffle ON!
        //    `set_shuffle(true)` moves "local:2" to index 0 and bumps `queue_order_rev`.
        set_shuffle(true);
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.inflight_check")
                .unwrap();
            assert_eq!(g.queue_index, 0);
            assert_eq!(g.queue[0].id, "local:2");
            assert_eq!(g.original_queue, orig);
            // Resolving the stale pre-shuffle `jump_index = 2` MUST return 0 ("local:2"), NOT 2!
            let resolved = resolve_live_jump_index_locked(&g, stale_jump_idx, Some(inflight_gen));
            assert_eq!(
                resolved, 0,
                "stale pre-shuffle jump_index={stale_jump_idx} must resolve to post-shuffle index 0"
            );
            assert_eq!(g.queue[resolved].id, "local:2");
        }

        // 3. If user toggles Shuffle OFF while STILL in flight, `resolve_live_jump_index_locked`
        //    re-locates "local:2" at its restored index 2 cleanly!
        set_shuffle(false);
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.inflight_off_check")
                .unwrap();
            assert_eq!(g.queue, orig);
            let resolved_off =
                resolve_live_jump_index_locked(&g, 0, Some(inflight_gen));
            assert_eq!(resolved_off, 2);
            assert_eq!(g.queue[resolved_off].id, "local:2");
        }

        // 4. Enable shuffle again, then jump directly inside the live shuffled queue via
        //    `jump_to_queue_index(4)`: MUST preserve `original_queue`, MUST NOT double-shuffle,
        //    and turning shuffle OFF afterwards MUST restore `orig` at the jumped track's true index!
        set_shuffle(true);
        let (shuffled_before_jump, jumped_track_id) = {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.before_jump")
                .unwrap();
            assert_eq!(g.original_queue, orig);
            (g.queue.clone(), g.queue[4].id.clone())
        };
        let _ = jump_to_queue_index(4).expect("jump_to_queue_index(4)");
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.after_jump")
                .unwrap();
            assert_eq!(
                g.queue, shuffled_before_jump,
                "jump_to_queue_index must not re-shuffle or overwrite live queue"
            );
            assert_eq!(
                g.original_queue, orig,
                "jump_to_queue_index must preserve unshuffled original_queue"
            );
            assert_eq!(g.queue_index, 4);
            assert_eq!(g.queue[g.queue_index].id, jumped_track_id);
        }

        let expected_restored_idx = orig
            .iter()
            .position(|t| t.id == jumped_track_id)
            .expect("jumped track in orig");
        set_shuffle(false);
        {
            let g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::np_shuffle.restored")
                .unwrap();
            assert_eq!(g.queue, orig);
            assert_eq!(g.queue_index, expected_restored_idx);
        }

        // Clean up global state for sibling tests
        set_auto_advance_gen_callback(Arc::new(|_, _, _, _| {}));
        SHUFFLE_ENABLED_ATOMIC.store(false, Ordering::Release);
        let _ = stop_and_clear_timed(Duration::from_millis(400));
    }

    #[test]
    fn wasapi_onset_fallback_refill_target_and_pause_settle_prevent_zero_freeze_and_rewind() {
        struct CleanGuard;
        impl Drop for CleanGuard {
            fn drop(&mut self) {
                let _ = stop_and_clear_timed(Duration::from_millis(500));
            }
        }
        let _guard = CleanGuard;

        // 1. Refill target covers large WASAPI buffers (e.g. 500ms Bluetooth/APO + Hi-Res FLAC)
        //    so `played_src_frames` never suffers a permanent zero-fill underrun deficit.
        let target_bt = compute_wasapi_refill_target(44_100, Some(24_000), 44_100.0 / 48_000.0);
        assert!(
            target_bt >= 22_050 + SINC_TAPS * 4,
            "refill_target must cover large buf_frames * step, got {target_bt}"
        );
        let clamped_avail = clamp_wasapi_write_avail(24_000, 4_000, 44_100.0 / 48_000.0, false);
        assert!(
            clamped_avail < 5_000 && clamped_avail > 4_000,
            "clamp_wasapi_write_avail must prevent zero-fill deficit while !eof, got {clamped_avail}"
        );
        assert_eq!(
            clamp_wasapi_write_avail(24_000, 100, 1.0, true),
            24_000,
            "EOF drains cleanly without clamping"
        );

        // 2. Onset resolver settles cleanly via exact delta, IAudioClock cross-check, or bounded buf drainage
        let (ok_hold, pos_hold) = resolve_audible_onset_and_pos(
            true,
            0.0,
            0.0,
            Some(0.0),
            2_880,
            2_880,
            48_000,
            Some(Duration::from_millis(10)),
        );
        assert!(!ok_hold && pos_hold == 0.0);

        let (ok_clk, pos_clk) = resolve_audible_onset_and_pos(
            true,
            0.0,
            0.0,
            Some(0.025),
            2_880,
            2_880,
            48_000,
            Some(Duration::from_millis(60)),
        );
        assert!(ok_clk && pos_clk >= 0.024);

        let (ok_fb, pos_fb) = resolve_audible_onset_and_pos(
            true,
            0.0,
            0.0,
            None,
            5_760,
            2_880,
            48_000,
            Some(Duration::from_millis(260)),
        );
        assert!(ok_fb && pos_fb >= 0.055);

        // 3. Pause while `worker_alive` or `resuming_audio_clock` emits `position_is_calibrated=false`
        //    until the worker calls `sync_audible_clock_to_player(..., expect_paused=true)`.
        let gen = PLAY_SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut g = PLAYER
                .lock_timeout(Duration::from_secs(2), "test::pause_settle_seed")
                .unwrap();
            *g = PlayerShared::default();
            g.active = true;
            g.backend_tag = "local".to_string();
            g.worker_alive = true;
            g.resuming_audio_clock = true;
            g.position_sec = 36.0;
            g.duration_sec = 240.0;
            g.timeline_epoch = 10;
            g.queue = vec![AgentTrackInput {
                id: "local:pause_test".to_string(),
                name: "Pause Test".to_string(),
                artist_name: "Artist".to_string(),
                duration_sec: 240.0,
                ..Default::default()
            }];
            NATIVE_ACTIVE.store(true, Ordering::Release);
        }
        let pre_stop = control("pause", None).expect("pause ok");
        assert_eq!(pre_stop.status, "Paused");
        assert!(
            !pre_stop.position_is_calibrated,
            "pre-Stop() control('pause') must emit position_is_calibrated=false so UI never rewinds"
        );
        assert_eq!(pre_stop.timeline_updated_univ, 10);

        assert!(sync_audible_clock_to_player(gen, 44.12, true, true, true));
        let settled = get_playback_state();
        assert_eq!(settled.status, "Paused");
        assert!(settled.position_is_calibrated);
        assert!((settled.position_sec - 44.12).abs() < 1e-4);
        assert!(settled.timeline_updated_univ > pre_stop.timeline_updated_univ);

        // 4. End-to-end silent local WAV (`volume=0.0`): starts, calibrates past 0:00, seeks,
        //    and settles pause cleanly without premature calibrated rewind.
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("native_wav_onset_pause");
        let wav_path = _sandbox.root().join("silent_44k.wav");
        let _ = std::fs::create_dir_all(wav_path.parent().unwrap());
        let sr = 44_100u32;
        let ch = 2u16;
        let bps = 16u16;
        let secs = 10u32;
        let data_bytes = sr * secs * (ch as u32) * ((bps / 8) as u32);
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&ch.to_le_bytes());
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * (ch as u32) * ((bps / 8) as u32)).to_le_bytes());
        wav.extend_from_slice(&(ch * (bps / 8)).to_le_bytes());
        wav.extend_from_slice(&bps.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.resize(44 + data_bytes as usize, 0u8);
        std::fs::write(&wav_path, &wav).expect("write silent wav");

        let _ = control("volume", Some(0.0));
        let track = AgentTrackInput {
            id: "local:silent_verify".to_string(),
            name: "Silent Verify".to_string(),
            artist_name: "Test".to_string(),
            duration_sec: secs as f64,
            ..Default::default()
        };
        let stream = ResolvedAudioStream {
            file_ext: "wav".to_string(),
            quality_label: "本地 WAV".to_string(),
            codec: "WAV".to_string(),
            local_path: Some(wav_path.to_string_lossy().to_string()),
            ..Default::default()
        };
        let init = start_playback_file("local", Some((vec![track], 0)), None, stream, wav_path)
            .expect("start silent local wav");
        let _ = control("volume", Some(0.0));
        assert!(init.timeline_updated_univ > settled.timeline_updated_univ);

        let mut calibrated_st = None;
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(40));
            let st = get_playback_state();
            if st.position_is_calibrated && st.position_sec > 0.02 {
                calibrated_st = Some(st);
                break;
            }
            if last_error().is_some() {
                break;
            }
        }
        // On headless/no-audio CI hosts WASAPI open may return an error; assert strictly whenever audio device exists.
        if last_error().is_none() {
            let st = calibrated_st.expect("local WAV must calibrate and advance past 0:00");
            assert!(st.position_sec > 0.02 && st.timeline_updated_univ > init.timeline_updated_univ);
            let pause_ret = control("pause", None).expect("pause silent wav");
            assert!(
                !pause_ret.position_is_calibrated,
                "pre-Stop() pause snapshot must stay uncalibrated until worker settles"
            );
            let mut settled_pause = None;
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(20));
                let cur = get_playback_state();
                if cur.status == "Paused"
                    && cur.position_is_calibrated
                    && cur.timeline_updated_univ > pause_ret.timeline_updated_univ
                {
                    settled_pause = Some(cur);
                    break;
                }
            }
            let sp = settled_pause.expect("worker must settle calibrated pause position & bump epoch");
            assert!(sp.position_sec >= st.position_sec - 0.05);
        }
    }

    #[test]
    fn polyphase_sinc_soa_exact_ratio_and_table_cache_reuse() {
        // 1. Exact integer ratio (48k -> 192k): 4-row L1D table (`4 * 48` floats) + global Arc cache reuse
        let mut r1 = PolyphaseSincResampler::new(48_000, 192_000);
        let r2 = PolyphaseSincResampler::new(48_000, 192_000);
        assert_eq!(r1.exact_ratio, 4);
        assert_eq!(r1.table.len(), 4 * SINC_TAPS);
        assert!(
            Arc::ptr_eq(&r1.table, &r2.table),
            "reconstructing resampler with same (src_sr, out_sr) must reuse cached Arc<[f32]>"
        );

        // Feed constant stereo DC signal [0.75, -0.5] and verify exact steady-state DC preservation
        let mut pcm: VecDeque<[f32; 2]> = (0..512).map(|_| [0.75f32, -0.5f32]).collect();
        let mut played = 0.0f64;
        for _ in 0..200 {
            let _ = r1.next_output(&mut pcm, &mut played);
        }
        for _ in 0..32 {
            let out = r1.next_output(&mut pcm, &mut played);
            assert!((out[0] - 0.75).abs() < 1e-4, "L DC drift: {}", out[0]);
            assert!((out[1] + 0.5).abs() < 1e-4, "R DC drift: {}", out[1]);
        }
        // 232 outputs at 4x upsample == 58 source frames advanced with zero drift
        assert!((played - 58.0).abs() < 1e-9, "played_src_frames={played}");

        // 2. Arbitrary ratio (44.1k -> 48k): 257-row table cached & reused + DC accuracy
        let mut a1 = PolyphaseSincResampler::new(44_100, 48_000);
        let a2 = PolyphaseSincResampler::new(44_100, 48_000);
        assert_eq!(a1.exact_ratio, 0);
        assert_eq!(a1.table.len(), (SINC_PHASES + 1) * SINC_TAPS);
        assert!(Arc::ptr_eq(&a1.table, &a2.table));
        let mut pcm2: VecDeque<[f32; 2]> = (0..512).map(|_| [0.4f32, -0.8f32]).collect();
        let mut played2 = 0.0f64;
        for _ in 0..160 {
            let _ = a1.next_output(&mut pcm2, &mut played2);
        }
        for _ in 0..32 {
            let out = a1.next_output(&mut pcm2, &mut played2);
            assert!((out[0] - 0.4).abs() < 1e-3, "arbitrary L DC drift: {}", out[0]);
            assert!((out[1] + 0.8).abs() < 1e-3, "arbitrary R DC drift: {}", out[1]);
        }
    }
}
