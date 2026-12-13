//! Bilibili DASH MP4 Video Playback Engine synced to AM-Light's audio clock.
//!
//! Downloads the selected H.264/AVC DASH video stream with Bilibili's required `Referer` & `Origin`
//! headers into a bounded temporary cache file (so Media Foundation never hits CDN HTTP 403), then
//! decodes frames on a dedicated background Windows Media Foundation (`IMFSourceReader`) worker
//! thread strictly synchronized to `native_player`'s playback clock (`position_sec`, play/pause,
//! and seek). When closed or inactive, the reader and buffers drop immediately for 0% idle CPU/VRAM.

use std::collections::hash_map::DefaultHasher;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{s, w, GUID, HRESULT, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Maximum decoded output dimension for software RGB32 scaling (1280x720 stays crisp & silky smooth).
const MAX_VIDEO_DECODE_WIDTH: u32 = 1280;
/// Maximum cached temp video files retained in `%TEMP%\am-light-bili-video\`.
const MAX_TEMP_VIDEO_FILES: usize = 2;
/// Hard safety limit on a single cached DASH video file (`320 MiB`).
const MAX_SINGLE_VIDEO_BYTES: u64 = 320 * 1024 * 1024;
/// Resync threshold (seconds): triggers a direct MF keyframe seek when drift exceeds this delta.
const SEEK_RESYNC_THRESHOLD_SEC: f64 = 1.45;
/// Catch-up skip threshold (seconds): drops stale decoded frames when behind audio clock.
const CATCHUP_DROP_THRESHOLD_SEC: f64 = 0.085;

/// Single decoded BGRA8 video frame ready for Direct2D upload.
#[derive(Clone, Debug)]
pub struct DecodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub pts_sec: f64,
    pub frame_seq: u64,
    pub bgra: Arc<Vec<u8>>,
}

/// High-level playback/buffering status reported to the Bilibili Video Stage UI.
#[derive(Clone, Debug, PartialEq)]
pub enum BiliVideoStatus {
    Idle,
    Resolving,
    Buffering {
        progress: Option<f32>,
        label: String,
    },
    Playing {
        width: u32,
        height: u32,
        codecs: String,
    },
    Unavailable(String),
}

#[derive(Clone, Debug, Default)]
struct ClockState {
    active: bool,
    session_id: u64,
    position_sec: f64,
    is_playing: bool,
    seek_epoch: u64,
    mp4_path: Option<PathBuf>,
    codecs: String,
    shutdown: bool,
}

#[derive(Default)]
struct SharedVideoState {
    clock: ClockState,
    status: Option<BiliVideoStatus>,
    latest_frame: Option<DecodedVideoFrame>,
}

/// Manages background Bilibili DASH video buffering and Media Foundation audio-clock-synced decoding.
pub struct BiliVideoEngine {
    shared: Arc<(Mutex<SharedVideoState>, Condvar)>,
    wake_hwnd: Arc<AtomicUsize>,
    worker_started: AtomicBool,
    session_counter: AtomicU64,
    frame_seq_counter: Arc<AtomicU64>,
    inflight_download: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Default for BiliVideoEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl BiliVideoEngine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(SharedVideoState::default()), Condvar::new())),
            wake_hwnd: Arc::new(AtomicUsize::new(0)),
            worker_started: AtomicBool::new(false),
            session_counter: AtomicU64::new(0),
            frame_seq_counter: Arc::new(AtomicU64::new(0)),
            inflight_download: Mutex::new(None),
        }
    }

    pub fn set_wake_hwnd(&self, hwnd: usize) {
        self.wake_hwnd.store(hwnd, Ordering::Release);
    }

    fn ensure_worker_started(&self) {
        if self
            .worker_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let wake_hwnd = Arc::clone(&self.wake_hwnd);
        let frame_seq = Arc::clone(&self.frame_seq_counter);
        let spawn_res = std::thread::Builder::new()
            .name("am-bili-video".to_string())
            .spawn(move || video_decoder_worker_loop(shared, wake_hwnd, frame_seq));
        if spawn_res.is_err() {
            self.worker_started.store(false, Ordering::Release);
        }
    }

    /// Cancels any active download, drops the Media Foundation reader & decoded frame immediately,
    /// and parks the decoder thread on its `Condvar` (0% idle CPU/VRAM).
    pub fn stop(&self) {
        if let Ok(mut dl) = self.inflight_download.lock() {
            if let Some(h) = dl.take() {
                h.abort();
            }
        }
        let _new_sess = self.session_counter.fetch_add(1, Ordering::AcqRel) + 1;
        let dropped_frame = if let Ok(mut st) = self.shared.0.lock() {
            st.clock.active = false;
            st.clock.session_id = _new_sess;
            st.clock.mp4_path = None;
            st.clock.codecs.clear();
            st.status = Some(BiliVideoStatus::Idle);
            let old = st.latest_frame.take();
            self.shared.1.notify_all();
            old
        } else {
            None
        };
        drop(dropped_frame);
    }

    /// Begins resolving + downloading a Bilibili DASH video stream for `meta` on `rt`.
    pub fn start_stream(
        &self,
        rt: &tokio::runtime::Runtime,
        meta: crate::bilibili_api::BiliVideoAndDanmakuMeta,
        initial_pos_sec: f64,
        is_playing: bool,
    ) {
        self.stop();
        if meta.video_urls.is_empty() {
            if let Ok(mut st) = self.shared.0.lock() {
                st.status = Some(BiliVideoStatus::Unavailable(
                    "该稿件未提供可用的视频流地址".to_string(),
                ));
            }
            wake_ui(self.wake_hwnd.load(Ordering::Acquire));
            return;
        }

        self.ensure_worker_started();
        let sess_id = self.session_counter.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut st) = self.shared.0.lock() {
            st.clock.active = true;
            st.clock.session_id = sess_id;
            st.clock.position_sec = initial_pos_sec.max(0.0);
            st.clock.is_playing = is_playing;
            st.clock.seek_epoch = st.clock.seek_epoch.wrapping_add(1);
            st.clock.mp4_path = None;
            st.clock.codecs = meta.codecs.clone();
            st.status = Some(BiliVideoStatus::Buffering {
                progress: Some(0.0),
                label: "正在缓冲 B 站视频流…".to_string(),
            });
            self.shared.1.notify_all();
        }
        wake_ui(self.wake_hwnd.load(Ordering::Acquire));

        let shared = Arc::clone(&self.shared);
        let wake = Arc::clone(&self.wake_hwnd);
        let handle = rt.spawn(async move {
            match download_bili_video_to_cache(&meta, sess_id, &shared, &wake).await {
                Ok(path) => {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.active && st.clock.session_id == sess_id {
                            st.clock.mp4_path = Some(path);
                            st.status = Some(BiliVideoStatus::Playing {
                                width: meta.width,
                                height: meta.height,
                                codecs: meta.codecs.clone(),
                            });
                            shared.1.notify_all();
                        }
                    }
                    wake_ui(wake.load(Ordering::Acquire));
                }
                Err(err) => {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.active && st.clock.session_id == sess_id {
                            st.status = Some(BiliVideoStatus::Unavailable(err));
                            shared.1.notify_all();
                        }
                    }
                    wake_ui(wake.load(Ordering::Acquire));
                }
            }
        });
        if let Ok(mut dl) = self.inflight_download.lock() {
            *dl = Some(handle.abort_handle());
        }
    }

    /// Sets the `Resolving` status while playurl metadata is being fetched asynchronously.
    pub fn mark_resolving(&self) {
        self.stop();
        if let Ok(mut st) = self.shared.0.lock() {
            st.clock.active = true;
            st.status = Some(BiliVideoStatus::Resolving);
        }
    }

    /// Marks the current video session unavailable with a user-facing message.
    pub fn mark_unavailable(&self, reason: String) {
        self.stop();
        if let Ok(mut st) = self.shared.0.lock() {
            st.status = Some(BiliVideoStatus::Unavailable(reason));
        }
    }

    /// Updates the decoder's audio synchronization clock from the UI / `native_player` state.
    pub fn sync_audio_clock(&self, position_sec: f64, is_playing: bool, seeked: bool) {
        if let Ok(mut st) = self.shared.0.lock() {
            if !st.clock.active {
                return;
            }
            let pos = if position_sec.is_finite() {
                position_sec.max(0.0)
            } else {
                0.0
            };
            let jumped = seeked || (pos - st.clock.position_sec).abs() > SEEK_RESYNC_THRESHOLD_SEC;
            let state_changed = st.clock.is_playing != is_playing;
            st.clock.position_sec = pos;
            st.clock.is_playing = is_playing;
            if jumped {
                st.clock.seek_epoch = st.clock.seek_epoch.wrapping_add(1);
            }
            if jumped || state_changed {
                self.shared.1.notify_all();
            }
        }
    }

    /// Returns the latest decoded BGRA video frame (if available).
    pub fn latest_frame(&self) -> Option<DecodedVideoFrame> {
        self.shared.0.lock().ok()?.latest_frame.clone()
    }

    /// Returns the current video buffering/playback status.
    pub fn status(&self) -> BiliVideoStatus {
        self.shared
            .0
            .lock()
            .ok()
            .and_then(|st| st.status.clone())
            .unwrap_or(BiliVideoStatus::Idle)
    }

    /// Returns `true` when video playback or buffering is currently active.
    pub fn is_active(&self) -> bool {
        self.shared
            .0
            .lock()
            .map(|st| st.clock.active)
            .unwrap_or(false)
    }

    /// Injects a deterministic synthetic BGRA frame (for offline tests & Direct2D visual proofs).
    pub fn inject_synthetic_frame_for_test(&self, frame: DecodedVideoFrame, codecs: &str) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.clock.active = true;
            st.status = Some(BiliVideoStatus::Playing {
                width: frame.width,
                height: frame.height,
                codecs: codecs.to_string(),
            });
            st.latest_frame = Some(frame);
        }
    }
}

impl Drop for BiliVideoEngine {
    fn drop(&mut self) {
        if let Ok(mut dl) = self.inflight_download.lock() {
            if let Some(h) = dl.take() {
                h.abort();
            }
        }
        if let Ok(mut st) = self.shared.0.lock() {
            st.clock.active = false;
            st.clock.shutdown = true;
            st.latest_frame = None;
            self.shared.1.notify_all();
        }
    }
}

fn wake_ui(raw_hwnd: usize) {
    if raw_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw_hwnd as *mut c_void)),
                crate::audio_viz::WM_APP_AUDIO_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

// ============================================================================
// Bounded Temp Cache Downloader (Referer + Mirror Failover)
// ============================================================================

fn bili_video_cache_dir() -> PathBuf {
    std::env::temp_dir().join("am-light-bili-video")
}

fn cache_filename_for_meta(bvid: &str, cid: u64, width: u32, height: u32) -> String {
    let mut h = DefaultHasher::new();
    bvid.hash(&mut h);
    cid.hash(&mut h);
    width.hash(&mut h);
    height.hash(&mut h);
    format!("bili_{:016x}.mp4", h.finish())
}

fn prune_temp_video_cache(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p != keep && p.extension().is_some_and(|ex| ex == "mp4" || ex == "part"))
        .map(|p| {
            let mtime = p
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (p, mtime)
        })
        .collect();
    files.sort_by(|a, b| b.1.cmp(&a.1));
    for (p, _) in files.into_iter().skip(MAX_TEMP_VIDEO_FILES.saturating_sub(1)) {
        let _ = std::fs::remove_file(p);
    }
}

async fn download_bili_video_to_cache(
    meta: &crate::bilibili_api::BiliVideoAndDanmakuMeta,
    sess_id: u64,
    shared: &Arc<(Mutex<SharedVideoState>, Condvar)>,
    wake: &Arc<AtomicUsize>,
) -> Result<PathBuf, String> {
    let dir = bili_video_cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let final_path = dir.join(cache_filename_for_meta(
        &meta.bvid,
        meta.cid,
        meta.width,
        meta.height,
    ));
    if final_path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() >= 16_384)
    {
        prune_temp_video_cache(&dir, &final_path);
        return Ok(final_path);
    }

    let part_path = final_path.with_extension("mp4.part");
    let mut last_err = "所有 B 站视频 CDN 节点均不可用".to_string();

    for url in &meta.video_urls {
        let req = crate::http_client::browser_api()
            .get(url)
            .header("Referer", &meta.referer)
            .header("Origin", "https://www.bilibili.com")
            .timeout(Duration::from_secs(60));
        let mut resp = match req.send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                last_err = format!("B 站视频流返回 HTTP {}", r.status().as_u16());
                continue;
            }
            Err(e) => {
                last_err = format!("请求 B 站视频流失败: {e}");
                continue;
            }
        };
        let total = resp.content_length();
        if total.is_some_and(|t| t > MAX_SINGLE_VIDEO_BYTES) {
            last_err = "视频文件体积超过内置缓存上限，已保持纯音频播放".to_string();
            continue;
        }
        let mut file = match std::fs::File::create(&part_path) {
            Ok(f) => f,
            Err(e) => return Err(format!("创建临时视频缓存失败: {e}")),
        };
        let mut written = 0u64;
        let mut last_pct_ui = 999u32;
        let mut failed = false;
        while let Ok(Some(chunk)) = resp.chunk().await {
            // Abort immediately if the user closed video stage or switched tracks
            let still_active = shared
                .0
                .lock()
                .map(|st| st.clock.active && st.clock.session_id == sess_id)
                .unwrap_or(false);
            if !still_active {
                drop(file);
                let _ = std::fs::remove_file(&part_path);
                return Err("已取消视频缓冲".to_string());
            }
            written = written.saturating_add(chunk.len() as u64);
            if written > MAX_SINGLE_VIDEO_BYTES {
                last_err = "视频流超出安全缓存上限".to_string();
                failed = true;
                break;
            }
            if std::io::Write::write_all(&mut file, &chunk).is_err() {
                last_err = "写入临时视频缓存失败".to_string();
                failed = true;
                break;
            }
            let pct = total
                .filter(|&t| t > 0)
                .map(|t| ((written as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as u32);
            let bucket = pct.unwrap_or((written / (512 * 1024)) as u32);
            if bucket != last_pct_ui {
                last_pct_ui = bucket;
                if let Ok(mut st) = shared.0.lock() {
                    if st.clock.active && st.clock.session_id == sess_id {
                        st.status = Some(BiliVideoStatus::Buffering {
                            progress: pct.map(|p| p as f32 / 100.0),
                            label: match pct {
                                Some(p) => format!("正在缓冲视频流 {p}%…"),
                                None => format!(
                                    "正在缓冲视频流 {:.1} MB…",
                                    written as f64 / (1024.0 * 1024.0)
                                ),
                            },
                        });
                    }
                }
                wake_ui(wake.load(Ordering::Acquire));
            }
        }
        drop(file);
        if failed || written < 4096 {
            let _ = std::fs::remove_file(&part_path);
            continue;
        }
        let _ = std::fs::remove_file(&final_path);
        if std::fs::rename(&part_path, &final_path).is_ok() {
            prune_temp_video_cache(&dir, &final_path);
            return Ok(final_path);
        }
        let _ = std::fs::remove_file(&part_path);
        last_err = "完成临时视频缓存重命名失败".to_string();
    }

    Err(last_err)
}

// ============================================================================
// Pure Frame Sync Decision Logic (Unit-Tested)
// ============================================================================

/// Outcome of comparing the decoder's current frame PTS against the audio master clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VideoSyncAction {
    /// Seek decoder directly via `IMFSourceReader::SetCurrentPosition` to `target_sec`.
    SeekTo(f64),
    /// Frame is behind audio clock — decode & discard up to `count` frames to catch up.
    DropBehind,
    /// Frame is slightly ahead — sleep `wait` before publishing/advancing.
    Wait(Duration),
    /// Frame matches audio clock — present immediately.
    PresentNow,
}

/// Pure audio-to-video synchronization decision helper.
pub fn evaluate_video_sync_action(
    decoder_pts_sec: Option<f64>,
    audio_pos_sec: f64,
    seek_requested: bool,
) -> VideoSyncAction {
    let target = if audio_pos_sec.is_finite() {
        audio_pos_sec.max(0.0)
    } else {
        0.0
    };
    if seek_requested {
        return VideoSyncAction::SeekTo(target);
    }
    let Some(pts) = decoder_pts_sec else {
        return if target > 0.5 {
            VideoSyncAction::SeekTo(target)
        } else {
            VideoSyncAction::PresentNow
        };
    };
    let delta = pts - target; // positive = video ahead of audio, negative = video behind audio
    if delta.abs() > SEEK_RESYNC_THRESHOLD_SEC {
        VideoSyncAction::SeekTo(target)
    } else if delta < -CATCHUP_DROP_THRESHOLD_SEC {
        VideoSyncAction::DropBehind
    } else if delta > 0.018 {
        VideoSyncAction::Wait(Duration::from_secs_f64(delta.min(0.25)))
    } else {
        VideoSyncAction::PresentNow
    }
}

/// Computes aspect-preserving decoded output dimensions capped at `max_w` (always even >= 2).
pub fn compute_video_output_size(src_w: u32, src_h: u32, max_w: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (0, 0);
    }
    if max_w == 0 || src_w <= max_w {
        return (src_w, src_h);
    }
    let mut dst_w = max_w;
    let mut dst_h = ((src_h as u64 * max_w as u64 + (src_w as u64 / 2)) / src_w as u64).max(2) as u32;
    if dst_w >= 4 && (dst_w & 1) != 0 {
        dst_w -= 1;
    }
    if dst_h >= 4 && (dst_h & 1) != 0 {
        dst_h -= 1;
    }
    (dst_w.min(src_w).max(2), dst_h.min(src_h).max(2))
}

// ============================================================================
// Windows Media Foundation Background Decoder (Dynamic COM Vtable Pattern)
// ============================================================================

const MF_VERSION: u32 = 0x0002_0070;
const MFSTARTUP_NOSOCKET: u32 = 0x1;
const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x0000_0002;
const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x0000_0020;

const MF_MT_MAJOR_TYPE: GUID = GUID::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: GUID = GUID::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const MF_MT_FRAME_SIZE: GUID = GUID::from_u128(0x1652c33d_d6b2_4012_b834_72030849a37d);
const MF_MT_DEFAULT_STRIDE: GUID = GUID::from_u128(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);
const MF_MEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
const MF_VIDEO_FORMAT_RGB32: GUID = GUID::from_u128(0x00000016_0000_0010_8000_00aa00389b71);
const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: GUID =
    GUID::from_u128(0xfb394f3d_ccf1_42ee_bbb3_f9b845d5681d);
const IID_IMF2DBUFFER: GUID = GUID::from_u128(0x7dc9d5f9_9ed9_44ec_9bbf_0600bb589fbb);
const GUID_NULL: GUID = GUID::from_u128(0);

#[repr(C)]
struct UnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct PropVariantI8 {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    val: i64,
    pad: u64,
}

#[repr(C)]
struct MfAttributesVtbl {
    base: UnknownVtbl,
    get_item: *const c_void,
    get_item_type: *const c_void,
    compare_item: *const c_void,
    compare: *const c_void,
    get_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> HRESULT,
    get_uint64: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u64) -> HRESULT,
    get_double: *const c_void,
    get_guid: *const c_void,
    get_string_length: *const c_void,
    get_string: *const c_void,
    get_allocated_string: *const c_void,
    get_blob_size: *const c_void,
    get_blob: *const c_void,
    get_allocated_blob: *const c_void,
    get_unknown: *const c_void,
    set_item: *const c_void,
    delete_item: *const c_void,
    delete_all_items: *const c_void,
    set_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> HRESULT,
    set_uint64: *const c_void,
    set_double: *const c_void,
    set_guid: unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> HRESULT,
    set_string: *const c_void,
    set_blob: *const c_void,
    set_unknown: *const c_void,
    lock_store: *const c_void,
    unlock_store: *const c_void,
    get_count: *const c_void,
    get_item_by_index: *const c_void,
    copy_all_items: *const c_void,
}

#[repr(C)]
struct MfSourceReaderVtbl {
    base: UnknownVtbl,
    get_stream_selection: *const c_void,
    set_stream_selection: *const c_void,
    get_native_media_type: *const c_void,
    get_current_media_type:
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
    set_current_media_type:
        unsafe extern "system" fn(*mut c_void, u32, *const u32, *mut c_void) -> HRESULT,
    set_current_position:
        unsafe extern "system" fn(*mut c_void, *const GUID, *const PropVariantI8) -> HRESULT,
    read_sample: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut i64,
        *mut *mut c_void,
    ) -> HRESULT,
    flush: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    get_service_for_stream: *const c_void,
    get_presentation_attribute: *const c_void,
}

#[repr(C)]
struct MfSampleVtbl {
    base: MfAttributesVtbl,
    get_sample_flags: *const c_void,
    set_sample_flags: *const c_void,
    get_sample_time: *const c_void,
    set_sample_time: *const c_void,
    get_sample_duration: *const c_void,
    set_sample_duration: *const c_void,
    get_buffer_count: *const c_void,
    get_buffer_by_index: *const c_void,
    convert_to_contiguous_buffer:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    add_buffer: *const c_void,
    remove_buffer_by_index: *const c_void,
    remove_all_buffers: *const c_void,
    get_total_length: *const c_void,
    copy_to_buffer: *const c_void,
}

#[repr(C)]
struct MfMediaBufferVtbl {
    base: UnknownVtbl,
    lock: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT,
    unlock: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    get_current_length: *const c_void,
    set_current_length: *const c_void,
    get_max_length: *const c_void,
}

#[repr(C)]
struct Mf2dBufferVtbl {
    base: UnknownVtbl,
    lock2d: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT,
    unlock2d: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    get_scanline0_and_pitch: *const c_void,
    is_contiguous_format: *const c_void,
    get_contiguous_length: *const c_void,
    contiguous_copy_to: *const c_void,
    contiguous_copy_from: *const c_void,
}

struct ComPtr(*mut c_void);

impl ComPtr {
    fn from_raw_opt(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    unsafe fn vtbl<T>(&self) -> &T {
        &*(*(self.0 as *const *const T))
    }

    fn as_raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let unk = &**(self.0 as *const *const UnknownVtbl);
                (unk.release)(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

type FnMfStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type FnMfShutdown = unsafe extern "system" fn() -> HRESULT;
type FnMfCreateAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT;
type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type FnMfCreateSourceReaderFromURL =
    unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut c_void) -> HRESULT;

struct MfVideoRuntime {
    mfplat: HMODULE,
    mfreadwrite: HMODULE,
    fn_shutdown: FnMfShutdown,
    fn_create_attributes: FnMfCreateAttributes,
    fn_create_media_type: FnMfCreateMediaType,
    fn_create_source_reader: FnMfCreateSourceReaderFromURL,
}

unsafe fn load_proc<T>(module: HMODULE, name: PCSTR) -> Option<T> {
    let proc = GetProcAddress(module, name)?;
    Some(std::mem::transmute_copy(&proc))
}

impl MfVideoRuntime {
    fn load() -> Result<Self, String> {
        unsafe {
            let mfplat =
                LoadLibraryW(w!("mfplat.dll")).map_err(|e| format!("加载 mfplat.dll 失败: {e}"))?;
            let mfreadwrite = match LoadLibraryW(w!("mfreadwrite.dll")) {
                Ok(h) => h,
                Err(e) => {
                    let _ = FreeLibrary(mfplat);
                    return Err(format!("加载 mfreadwrite.dll 失败: {e}"));
                }
            };
            let cleanup = || {
                let _ = FreeLibrary(mfreadwrite);
                let _ = FreeLibrary(mfplat);
            };
            let Some(fn_startup) = load_proc::<FnMfStartup>(mfplat, s!("MFStartup")) else {
                cleanup();
                return Err("缺少 MFStartup".to_string());
            };
            let Some(fn_shutdown) = load_proc::<FnMfShutdown>(mfplat, s!("MFShutdown")) else {
                cleanup();
                return Err("缺少 MFShutdown".to_string());
            };
            let Some(fn_create_attributes) =
                load_proc::<FnMfCreateAttributes>(mfplat, s!("MFCreateAttributes"))
            else {
                cleanup();
                return Err("缺少 MFCreateAttributes".to_string());
            };
            let Some(fn_create_media_type) =
                load_proc::<FnMfCreateMediaType>(mfplat, s!("MFCreateMediaType"))
            else {
                cleanup();
                return Err("缺少 MFCreateMediaType".to_string());
            };
            let Some(fn_create_source_reader) = load_proc::<FnMfCreateSourceReaderFromURL>(
                mfreadwrite,
                s!("MFCreateSourceReaderFromURL"),
            ) else {
                cleanup();
                return Err("缺少 MFCreateSourceReaderFromURL".to_string());
            };
            let hr = fn_startup(MF_VERSION, MFSTARTUP_NOSOCKET);
            if hr.is_err() {
                cleanup();
                return Err(format!("MFStartup 失败: 0x{:08X}", hr.0 as u32));
            }
            Ok(Self {
                mfplat,
                mfreadwrite,
                fn_shutdown,
                fn_create_attributes,
                fn_create_media_type,
                fn_create_source_reader,
            })
        }
    }
}

impl Drop for MfVideoRuntime {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fn_shutdown)();
            let _ = FreeLibrary(self.mfreadwrite);
            let _ = FreeLibrary(self.mfplat);
        }
    }
}

struct MfStreamReader {
    reader: ComPtr,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    last_pts_sec: Option<f64>,
    eof: bool,
}

impl MfStreamReader {
    fn open(mf: &MfVideoRuntime, path: &Path) -> Result<Self, String> {
        unsafe {
            let mut attrs_raw: *mut c_void = std::ptr::null_mut();
            let hr = (mf.fn_create_attributes)(&mut attrs_raw, 1);
            let attrs = ComPtr::from_raw_opt(attrs_raw)
                .ok_or_else(|| format!("MFCreateAttributes 失败: 0x{:08X}", hr.0 as u32))?;
            let _ = (attrs.vtbl::<MfAttributesVtbl>().set_uint32)(
                attrs.as_raw(),
                &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
                1,
            );

            let wide: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut reader_raw: *mut c_void = std::ptr::null_mut();
            let hr = (mf.fn_create_source_reader)(wide.as_ptr(), attrs.as_raw(), &mut reader_raw);
            let reader = ComPtr::from_raw_opt(reader_raw).ok_or_else(|| {
                format!("打开视频解码器失败: 0x{:08X}", hr.0 as u32)
            })?;

            let mut mtype_raw: *mut c_void = std::ptr::null_mut();
            let hr = (mf.fn_create_media_type)(&mut mtype_raw);
            let mtype = ComPtr::from_raw_opt(mtype_raw)
                .ok_or_else(|| format!("MFCreateMediaType 失败: 0x{:08X}", hr.0 as u32))?;
            let _ = (mtype.vtbl::<MfAttributesVtbl>().set_guid)(
                mtype.as_raw(),
                &MF_MT_MAJOR_TYPE,
                &MF_MEDIA_TYPE_VIDEO,
            );
            let _ = (mtype.vtbl::<MfAttributesVtbl>().set_guid)(
                mtype.as_raw(),
                &MF_MT_SUBTYPE,
                &MF_VIDEO_FORMAT_RGB32,
            );
            let hr = (reader.vtbl::<MfSourceReaderVtbl>().set_current_media_type)(
                reader.as_raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                std::ptr::null(),
                mtype.as_raw(),
            );
            if hr.is_err() {
                return Err(format!("配置视频 RGB32 输出失败: 0x{:08X}", hr.0 as u32));
            }

            let mut s = Self {
                reader,
                src_w: 0,
                src_h: 0,
                default_stride: 0,
                last_pts_sec: None,
                eof: false,
            };
            s.refresh_geometry()?;
            Ok(s)
        }
    }

    fn refresh_geometry(&mut self) -> Result<(), String> {
        unsafe {
            let mut cur_raw: *mut c_void = std::ptr::null_mut();
            let hr = (self.reader.vtbl::<MfSourceReaderVtbl>().get_current_media_type)(
                self.reader.as_raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                &mut cur_raw,
            );
            let cur = ComPtr::from_raw_opt(cur_raw)
                .ok_or_else(|| format!("GetCurrentMediaType 失败: 0x{:08X}", hr.0 as u32))?;
            let mut packed = 0u64;
            let hr = (cur.vtbl::<MfAttributesVtbl>().get_uint64)(
                cur.as_raw(),
                &MF_MT_FRAME_SIZE,
                &mut packed,
            );
            if hr.is_err() {
                return Err(format!("读取视频分辨率失败: 0x{:08X}", hr.0 as u32));
            }
            let w = (packed >> 32) as u32;
            let h = (packed & 0xFFFF_FFFF) as u32;
            if w == 0 || h == 0 || w > 4096 || h > 4096 {
                return Err(format!("不支持的视频分辨率: {w}x{h}"));
            }
            let mut stride_u32 = 0u32;
            let stride = if (cur.vtbl::<MfAttributesVtbl>().get_uint32)(
                cur.as_raw(),
                &MF_MT_DEFAULT_STRIDE,
                &mut stride_u32,
            )
            .is_ok()
                && stride_u32 != 0
            {
                stride_u32 as i32
            } else {
                (w * 4) as i32
            };
            self.src_w = w;
            self.src_h = h;
            self.default_stride = stride;
            Ok(())
        }
    }

    fn seek_to(&mut self, pos_sec: f64) {
        unsafe {
            let pos_100ns = (pos_sec.max(0.0) * 10_000_000.0).round() as i64;
            let pv = PropVariantI8 {
                vt: 20, // VT_I8
                reserved1: 0,
                reserved2: 0,
                reserved3: 0,
                val: pos_100ns,
                pad: 0,
            };
            let _ = (self.reader.vtbl::<MfSourceReaderVtbl>().flush)(
                self.reader.as_raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            );
            let _ = (self.reader.vtbl::<MfSourceReaderVtbl>().set_current_position)(
                self.reader.as_raw(),
                &GUID_NULL,
                &pv,
            );
            self.eof = false;
            self.last_pts_sec = Some(pos_sec.max(0.0));
        }
    }

    fn read_frame(&mut self, decode_pixels: bool, seq: u64) -> Result<Option<DecodedVideoFrame>, String> {
        unsafe {
            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut ts_100ns = 0i64;
            let mut sample_raw: *mut c_void = std::ptr::null_mut();
            let hr = (self.reader.vtbl::<MfSourceReaderVtbl>().read_sample)(
                self.reader.as_raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                0,
                &mut actual_idx,
                &mut flags,
                &mut ts_100ns,
                &mut sample_raw,
            );
            if hr.is_err() {
                return Err(format!("视频帧读取失败: 0x{:08X}", hr.0 as u32));
            }
            let sample = ComPtr::from_raw_opt(sample_raw);
            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
                let _ = self.refresh_geometry();
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                self.eof = true;
                return Ok(None);
            }
            let pts_sec = (ts_100ns as f64 / 10_000_000.0).max(0.0);
            self.last_pts_sec = Some(pts_sec);
            let Some(sample) = sample else {
                return Ok(None);
            };
            if !decode_pixels {
                return Ok(None);
            }

            let mut buf_raw: *mut c_void = std::ptr::null_mut();
            let hr_buf = (sample.vtbl::<MfSampleVtbl>().convert_to_contiguous_buffer)(
                sample.as_raw(),
                &mut buf_raw,
            );
            let buf = ComPtr::from_raw_opt(buf_raw)
                .ok_or_else(|| format!("转换视频帧缓冲区失败: 0x{:08X}", hr_buf.0 as u32))?;

            let (dst_w, dst_h) = compute_video_output_size(self.src_w, self.src_h, MAX_VIDEO_DECODE_WIDTH);
            let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];

            let mut buf2d_raw: *mut c_void = std::ptr::null_mut();
            let mut copied = false;
            if (buf.vtbl::<UnknownVtbl>().query_interface)(
                buf.as_raw(),
                &IID_IMF2DBUFFER,
                &mut buf2d_raw,
            )
            .is_ok()
            {
                if let Some(b2d) = ComPtr::from_raw_opt(buf2d_raw) {
                    let mut scan0: *mut u8 = std::ptr::null_mut();
                    let mut pitch: i32 = 0;
                    if (b2d.vtbl::<Mf2dBufferVtbl>().lock2d)(b2d.as_raw(), &mut scan0, &mut pitch)
                        .is_ok()
                    {
                        if !scan0.is_null() && pitch.unsigned_abs() >= self.src_w * 4 {
                            copy_scale_rgb32_to_bgra_opaque(
                                scan0,
                                pitch as isize,
                                self.src_w as usize,
                                self.src_h as usize,
                                &mut out,
                                dst_w as usize,
                                dst_h as usize,
                            );
                            copied = true;
                        }
                        let _ = (b2d.vtbl::<Mf2dBufferVtbl>().unlock2d)(b2d.as_raw());
                    }
                }
            }

            if !copied {
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut max_len = 0u32;
                let mut cur_len = 0u32;
                if (buf.vtbl::<MfMediaBufferVtbl>().lock)(
                    buf.as_raw(),
                    &mut data_ptr,
                    &mut max_len,
                    &mut cur_len,
                )
                .is_ok()
                {
                    let stride = self.default_stride as isize;
                    let abs_stride = stride.unsigned_abs();
                    if !data_ptr.is_null() && cur_len as usize >= abs_stride * (self.src_h as usize)
                    {
                        let scan0 = if stride < 0 {
                            data_ptr.add(abs_stride * (self.src_h as usize - 1))
                        } else {
                            data_ptr
                        };
                        copy_scale_rgb32_to_bgra_opaque(
                            scan0,
                            stride,
                            self.src_w as usize,
                            self.src_h as usize,
                            &mut out,
                            dst_w as usize,
                            dst_h as usize,
                        );
                    }
                    let _ = (buf.vtbl::<MfMediaBufferVtbl>().unlock)(buf.as_raw());
                }
            }

            Ok(Some(DecodedVideoFrame {
                width: dst_w,
                height: dst_h,
                pts_sec,
                frame_seq: seq,
                bgra: Arc::new(out),
            }))
        }
    }
}

unsafe fn copy_scale_rgb32_to_bgra_opaque(
    scan0: *const u8,
    pitch: isize,
    src_w: usize,
    src_h: usize,
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
) {
    if src_w == dst_w && src_h == dst_h {
        let row_bytes = dst_w * 4;
        for y in 0..dst_h {
            let src_row = scan0.offset(y as isize * pitch);
            let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
            std::ptr::copy_nonoverlapping(src_row, dst_row.as_mut_ptr(), row_bytes);
            for px in dst_row.chunks_exact_mut(4) {
                px[3] = 0xFF;
            }
        }
        return;
    }
    for dy in 0..dst_h {
        let sy = (dy * src_h) / dst_h;
        let src_row = scan0.offset(sy as isize * pitch);
        let dst_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for dx in 0..dst_w {
            let sx = (dx * src_w) / dst_w;
            let sp = src_row.add(sx * 4);
            let dp = dx * 4;
            dst_row[dp] = *sp;
            dst_row[dp + 1] = *sp.add(1);
            dst_row[dp + 2] = *sp.add(2);
            dst_row[dp + 3] = 0xFF;
        }
    }
}

fn video_decoder_worker_loop(
    shared: Arc<(Mutex<SharedVideoState>, Condvar)>,
    wake_hwnd: Arc<AtomicUsize>,
    frame_seq: Arc<AtomicU64>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mf_opt = MfVideoRuntime::load().ok();
    let mut active_reader: Option<(u64, PathBuf, MfStreamReader)> = None;
    let mut last_seek_epoch = 0u64;
    let mut last_clock_snapshot_at = Instant::now();
    let mut last_clock_pos = 0.0f64;

    loop {
        let (clock, should_sleep_indefinitely) = {
            let Ok(mut guard) = shared.0.lock() else {
                break;
            };
            loop {
                if guard.clock.shutdown {
                    drop(active_reader);
                    unsafe {
                        CoUninitialize();
                    }
                    return;
                }
                let ready = guard.clock.active && guard.clock.mp4_path.is_some();
                if !ready {
                    // Drop any active decoder immediately when video stage closes -> 0% idle CPU/VRAM!
                    active_reader = None;
                    guard = match shared.1.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    continue;
                }
                let paused_with_frame =
                    !guard.clock.is_playing && guard.latest_frame.is_some() && guard.clock.seek_epoch == last_seek_epoch;
                if paused_with_frame {
                    guard = match shared.1.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    continue;
                }
                break (guard.clock.clone(), false);
            }
        };
        let _ = should_sleep_indefinitely;

        let Some(ref mf) = mf_opt else {
            if let Ok(mut st) = shared.0.lock() {
                st.status = Some(BiliVideoStatus::Unavailable(
                    "系统 Media Foundation 初始化失败".to_string(),
                ));
                st.clock.active = false;
            }
            wake_ui(wake_hwnd.load(Ordering::Acquire));
            continue;
        };

        let Some(ref target_path) = clock.mp4_path else {
            continue;
        };

        let need_open = match active_reader.as_ref() {
            Some((sid, p, _)) => *sid != clock.session_id || p != target_path,
            None => true,
        };
        if need_open {
            active_reader = None;
            match MfStreamReader::open(mf, target_path) {
                Ok(reader) => {
                    last_clock_pos = clock.position_sec;
                    last_clock_snapshot_at = Instant::now();
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.session_id == clock.session_id {
                            st.status = Some(BiliVideoStatus::Playing {
                                width: reader.src_w,
                                height: reader.src_h,
                                codecs: st.clock.codecs.clone(),
                            });
                        }
                    }
                    active_reader = Some((clock.session_id, target_path.clone(), reader));
                    wake_ui(wake_hwnd.load(Ordering::Acquire));
                }
                Err(err) => {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.session_id == clock.session_id {
                            st.status = Some(BiliVideoStatus::Unavailable(err));
                            st.clock.active = false;
                        }
                    }
                    wake_ui(wake_hwnd.load(Ordering::Acquire));
                    continue;
                }
            }
        }

        let Some((_, _, ref mut reader)) = active_reader else {
            continue;
        };

        // Extrapolate smooth master audio clock between UI updates while playing
        if (clock.position_sec - last_clock_pos).abs() > 0.001 || clock.seek_epoch != last_seek_epoch
        {
            last_clock_pos = clock.position_sec;
            last_clock_snapshot_at = Instant::now();
        }
        let target_pos = if clock.is_playing {
            last_clock_pos + last_clock_snapshot_at.elapsed().as_secs_f64().min(0.25)
        } else {
            clock.position_sec
        };

        let seek_req = clock.seek_epoch != last_seek_epoch;
        if seek_req {
            last_seek_epoch = clock.seek_epoch;
        }

        match evaluate_video_sync_action(reader.last_pts_sec, target_pos, seek_req) {
            VideoSyncAction::SeekTo(pos) => {
                reader.seek_to(pos);
                // Decode up to 24 keyframes/frames to land right on target position
                let mut landed: Option<DecodedVideoFrame> = None;
                for _ in 0..24 {
                    let seq = frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    match reader.read_frame(true, seq) {
                        Ok(Some(frame)) => {
                            let pts = frame.pts_sec;
                            landed = Some(frame);
                            if pts >= pos - 0.05 {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
                if let Some(frame) = landed {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.active && st.clock.session_id == clock.session_id {
                            st.latest_frame = Some(frame);
                        }
                    }
                    wake_ui(wake_hwnd.load(Ordering::Acquire));
                }
            }
            VideoSyncAction::DropBehind => {
                let mut newest: Option<DecodedVideoFrame> = None;
                for step in 0..6 {
                    let seq = frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    let want_pixels = step == 5;
                    match reader.read_frame(want_pixels, seq) {
                        Ok(Some(f)) => {
                            newest = Some(f);
                            break;
                        }
                        Ok(None) => {
                            if reader.eof {
                                break;
                            }
                            if reader.last_pts_sec.is_some_and(|p| p >= target_pos - 0.04) {
                                if let Ok(Some(f)) = reader.read_frame(true, seq + 1) {
                                    newest = Some(f);
                                }
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if let Some(frame) = newest {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.clock.active && st.clock.session_id == clock.session_id {
                            st.latest_frame = Some(frame);
                        }
                    }
                    wake_ui(wake_hwnd.load(Ordering::Acquire));
                }
            }
            VideoSyncAction::Wait(wait_dur) => {
                if let Ok(guard) = shared.0.lock() {
                    let _ = shared.1.wait_timeout(guard, wait_dur);
                }
            }
            VideoSyncAction::PresentNow => {
                if reader.eof {
                    if let Ok(guard) = shared.0.lock() {
                        let _ = shared.1.wait_timeout(guard, Duration::from_millis(80));
                    }
                    continue;
                }
                let seq = frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                match reader.read_frame(true, seq) {
                    Ok(Some(frame)) => {
                        if let Ok(mut st) = shared.0.lock() {
                            if st.clock.active && st.clock.session_id == clock.session_id {
                                st.latest_frame = Some(frame);
                            }
                        }
                        wake_ui(wake_hwnd.load(Ordering::Acquire));
                    }
                    Ok(None) => {
                        if let Ok(guard) = shared.0.lock() {
                            let _ = shared.1.wait_timeout(guard, Duration::from_millis(20));
                        }
                    }
                    Err(err) => {
                        if let Ok(mut st) = shared.0.lock() {
                            if st.clock.session_id == clock.session_id {
                                st.status = Some(BiliVideoStatus::Unavailable(err));
                                st.clock.active = false;
                            }
                        }
                        wake_ui(wake_hwnd.load(Ordering::Acquire));
                    }
                }
            }
        }
    }

    drop(active_reader);
    unsafe {
        CoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_sync_action_handles_seek_behind_ahead_and_in_sync() {
        assert_eq!(
            evaluate_video_sync_action(Some(10.0), 10.01, false),
            VideoSyncAction::PresentNow
        );
        assert_eq!(
            evaluate_video_sync_action(Some(10.0), 42.0, false),
            VideoSyncAction::SeekTo(42.0)
        );
        assert_eq!(
            evaluate_video_sync_action(Some(10.0), 10.2, true),
            VideoSyncAction::SeekTo(10.2)
        );
        assert_eq!(
            evaluate_video_sync_action(Some(9.7), 10.0, false),
            VideoSyncAction::DropBehind
        );
        match evaluate_video_sync_action(Some(10.12), 10.0, false) {
            VideoSyncAction::Wait(d) => assert!(d.as_millis() >= 100 && d.as_millis() <= 130),
            other => panic!("expected Wait, got {other:?}"),
        }
    }

    #[test]
    fn compute_video_output_size_caps_width_and_preserves_aspect() {
        assert_eq!(compute_video_output_size(1920, 1080, 1280), (1280, 720));
        assert_eq!(compute_video_output_size(1280, 720, 1280), (1280, 720));
        assert_eq!(compute_video_output_size(854, 480, 1280), (854, 480));
        assert_eq!(compute_video_output_size(0, 1080, 1280), (0, 0));
    }

    #[test]
    fn video_engine_stop_clears_active_state_and_synthetic_frame() {
        let eng = BiliVideoEngine::new();
        assert!(!eng.is_active());
        assert_eq!(eng.status(), BiliVideoStatus::Idle);

        eng.inject_synthetic_frame_for_test(
            DecodedVideoFrame {
                width: 64,
                height: 36,
                pts_sec: 1.5,
                frame_seq: 1,
                bgra: Arc::new(vec![0xFF; 64 * 36 * 4]),
            },
            "avc1.640028",
        );
        assert!(eng.is_active());
        assert!(eng.latest_frame().is_some());

        eng.stop();
        assert!(!eng.is_active());
        assert!(eng.latest_frame().is_none());
        assert_eq!(eng.status(), BiliVideoStatus::Idle);
    }
}
