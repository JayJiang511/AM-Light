#![cfg(target_os = "windows")]

use crate::am_agent::{format_artwork_template, AgentTrackInput};
use crate::audio_viz::WM_APP_AUDIO_WAKE;
use crate::backends::{RepeatMode, WebAmStatus};
use crate::smtc::SmtcState;
use crate::sync_guard::{LockFault, TrackedMutex};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream as StdTcpStream};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER,
    SMTO_ABORTIFHUNG, SWP_ASYNCWINDOWPOS, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE,
    WM_GETTEXTLENGTH, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

static WEB_AM_HTTP: Lazy<std::sync::Arc<reqwest::Client>> =
    Lazy::new(|| crate::http_client::local_cdp().clone());

static WAKE_HWND: AtomicUsize = AtomicUsize::new(0);
static WEB_AM_ACTIVE: AtomicBool = AtomicBool::new(false);
static WEB_AM_SEQ: AtomicU64 = AtomicU64::new(0);
static CDP_CMD_ID: AtomicU64 = AtomicU64::new(1);

/// Serializes browser lifecycle transitions (`ensure_started`, `start_interactive_login`,
/// `set_window_visible_async`, `shutdown_async`, and post-login auto-hide transitions) so
/// concurrent actions never spawn two Edge instances against `web_am_profile` and 360ms polling
/// never collides with in-flight startup or mode switching.
static LIFECYCLE_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

/// Monotonic generation counter bumped at the start of every `shutdown()` and `shutdown_async()`
/// call so any in-flight `start_mode_locked` aborts promptly without installing a zombie child,
/// latching `bg_widevine_failed`, or retrying `FallbackHiddenWindow`.
static LIFECYCLE_GEN: AtomicU64 = AtomicU64::new(1);

const ENGINE_SHUTDOWN_ERR: &str = "网页 Apple Music 引擎已关闭";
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

/// Pure helper: returns `true` when `start_mode_locked` may perform a one-time fallback attempt
/// to `FallbackHiddenWindow` (in `BackgroundZeroRender`, fallback not yet attempted, and NOT
/// cancelled by shutdown). Does NOT by itself latch `bg_widevine_failed`.
pub fn should_retry_fallback_window(
    current_mode: WebAmLaunchMode,
    fallback_attempted: bool,
    expected_gen: u64,
    current_gen: u64,
) -> bool {
    !is_lifecycle_gen_cancelled(expected_gen, current_gen)
        && current_mode == WebAmLaunchMode::BackgroundZeroRender
        && !fallback_attempted
}

/// Pure helper: returns `true` ONLY when `bg_widevine_failed` should be latched for the session
/// (in `BackgroundZeroRender` after CDP actually connected and the Widevine EME probe explicitly
/// failed, fallback not yet attempted, and NOT cancelled by shutdown).
pub fn should_latch_widevine_fallback(
    current_mode: WebAmLaunchMode,
    fallback_attempted: bool,
    widevine_probe_failed: bool,
    expected_gen: u64,
    current_gen: u64,
) -> bool {
    widevine_probe_failed
        && should_retry_fallback_window(current_mode, fallback_attempted, expected_gen, current_gen)
}

/// Optional `media-user-token` from app settings used to seed a fresh zero-render profile
/// ONLY when no `media-user-token` cookie already exists in `web_am_profile`.
static SEED_USER_TOKEN: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

/// Hard 100 MiB caps for Chromium/Edge HTTP disk cache and media cache so `web_am_profile`
/// never grows unboundedly (sealing 0.5-2+ GB profile disk leak!).
pub const WEB_AM_DISK_CACHE_BYTES: u64 = 104_857_600;
pub const WEB_AM_MEDIA_CACHE_BYTES: u64 = 104_857_600;

/// Launch strategy for the isolated Edge/Chromium MusicKit JS audio engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebAmLaunchMode {
    /// Zero-render silent background audio engine (`--headless=new` + visual resource block + DOM pruning).
    BackgroundZeroRender,
    /// Full visible interactive Edge app window for Apple ID login / inspection.
    InteractiveWindow,
    /// Win32-hidden slim window fallback if Widevine EME fails in zero-render background mode.
    FallbackHiddenWindow,
}

/// CDP `Network.setBlockedURLs` patterns for Zero-Render Silent Background Audio Mode.
///
/// CRITICAL AUDIO STREAM SAFETY: NEVER block `*.mp4*`, `*.m4s*`, `*.m4a*`, `*.m3u8*`, `*.aac*`,
/// `aod*.itunes.apple.com`, `audio*.itunes.apple.com`, `play.itunes.apple.com`, or `*.js*` —
/// Apple Music DRM audio streams use fMP4 (`.mp4`/`.m4s`) segments!
pub const ZERO_RENDER_BLOCKED_URLS: &[&str] = &[
    "*.jpg*",
    "*.jpeg*",
    "*.png*",
    "*.webp*",
    "*.avif*",
    "*.gif*",
    "*.ico*",
    "*mzstatic.com/image/*",
    "*mvod.itunes.apple.com/*",
    "*video-ssl.itunes.apple.com/*",
    "*.m4v*",
    "*.mov*",
    "*.woff*",
    "*.ttf*",
    "*.otf*",
    "*.css*",
    "*amp-api.music.apple.com/v1/editorial/*",
];

const ZERO_RENDER_NEW_DOC_SCRIPT: &str = r#"(() => {
    const CSS = 'html,body{display:none!important;}*{animation:none!important;transition:none!important;}';
    const inject = () => {
        if (document.getElementById('amlight-zero-render')) return true;
        const parent = document.head || document.documentElement;
        if (!parent) return false;
        const s = document.createElement('style');
        s.id = 'amlight-zero-render';
        s.textContent = CSS;
        parent.appendChild(s);
        return true;
    };
    if (!inject()) {
        const mo = new MutationObserver(() => {
            if (inject()) mo.disconnect();
        });
        mo.observe(document, { childList: true, subtree: true });
        document.addEventListener('DOMContentLoaded', () => {
            inject();
            mo.disconnect();
        }, { once: true });
    }
})();"#;

const ZERO_RENDER_DOM_PRUNE_JS: &str = r#"(() => {
    try {
        const keep = new Set(['AUDIO', 'VIDEO', 'SCRIPT', 'STYLE']);
        const prune = (node) => {
            if (!node || !node.children) return;
            for (const el of Array.from(node.children)) {
                if (keep.has(el.tagName)) continue;
                if (el.querySelector && el.querySelector('audio, video')) {
                    prune(el);
                } else {
                    el.remove();
                }
            }
        };
        if (document.body) prune(document.body);
        if (document.head) {
            for (const el of Array.from(document.head.children)) {
                if (el.tagName === 'LINK') {
                    const rel = String(el.rel || '').toLowerCase();
                    if (rel === 'stylesheet' || rel === 'preload' || rel === 'icon' || rel === 'shortcut icon') {
                        el.remove();
                    }
                }
            }
        }
        return true;
    } catch (e) {
        return false;
    }
})()"#;

const WIDEVINE_EME_CHECK_JS: &str = r#"(async () => {
    try {
        if (!navigator.requestMediaKeySystemAccess) return "NO_EME";
        await navigator.requestMediaKeySystemAccess('com.widevine.alpha', [{
            initDataTypes: ['cenc'],
            audioCapabilities: [{ contentType: 'audio/mp4; codecs="mp4a.40.2"' }]
        }]);
        return "OK";
    } catch (e) {
        return "FAIL:" + String(e && e.message ? e.message : e);
    }
})()"#;

/// Builds the Chromium/Edge command-line arguments for a specific `WebAmLaunchMode`.
pub fn build_edge_launch_args_for_mode(
    profile: &std::path::Path,
    port: u16,
    start_url: &str,
    mode: WebAmLaunchMode,
) -> Vec<String> {
    match mode {
        WebAmLaunchMode::BackgroundZeroRender => vec![
            "--headless=new".to_string(),
            format!("--user-data-dir={}", profile.display()),
            format!("--remote-debugging-port={port}"),
            format!("--disk-cache-size={WEB_AM_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={WEB_AM_MEDIA_CACHE_BYTES}"),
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
            "about:blank".to_string(),
        ],
        WebAmLaunchMode::InteractiveWindow => vec![
            format!("--user-data-dir={}", profile.display()),
            format!("--remote-debugging-port={port}"),
            format!("--app={start_url}"),
            format!("--disk-cache-size={WEB_AM_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={WEB_AM_MEDIA_CACHE_BYTES}"),
            "--autoplay-policy=no-user-gesture-required".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            "--disable-features=HardwareMediaKeyHandling,MediaSessionService".to_string(),
            "--window-size=980,700".to_string(),
        ],
        WebAmLaunchMode::FallbackHiddenWindow => vec![
            format!("--user-data-dir={}", profile.display()),
            format!("--remote-debugging-port={port}"),
            "--app=about:blank".to_string(),
            format!("--disk-cache-size={WEB_AM_DISK_CACHE_BYTES}"),
            format!("--media-cache-size={WEB_AM_MEDIA_CACHE_BYTES}"),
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
    }
}

/// Builds the Chromium/Edge command-line arguments for the isolated Apple Music Web engine.
pub fn build_edge_launch_args(
    profile: &std::path::Path,
    port: u16,
    start_url: &str,
    show_window: bool,
) -> Vec<String> {
    let mode = if show_window {
        WebAmLaunchMode::InteractiveWindow
    } else {
        WebAmLaunchMode::BackgroundZeroRender
    };
    build_edge_launch_args_for_mode(profile, port, start_url, mode)
}

/// Pure decision helper: determines whether an armed interactive login window should
/// automatically transition to the silent zero-render background engine.
pub fn should_auto_switch_after_login(
    mode: WebAmLaunchMode,
    auto_hide_armed: bool,
    authorized: bool,
    authorized_elapsed: Option<Duration>,
    is_playing: bool,
) -> bool {
    mode == WebAmLaunchMode::InteractiveWindow
        && auto_hide_armed
        && authorized
        && authorized_elapsed.is_some_and(|d| d >= Duration::from_millis(1500))
        && !is_playing
}

/// Pure decision helper: determines whether requesting a visible interactive window from
/// `current_mode` must cleanly relaunch in `InteractiveWindow` mode instead of merely unhiding
/// a zero-render / DOM-pruned window (`BackgroundZeroRender` or `FallbackHiddenWindow`).
pub fn should_relaunch_as_interactive(current_mode: WebAmLaunchMode, show_window: bool) -> bool {
    show_window && current_mode != WebAmLaunchMode::InteractiveWindow
}

/// Pure helper computing `(ids, target_idx, clear_stale_queue)` when resuming playback across
/// an engine mode switch:
/// - Prefers an exact `current_adam_id` match over `queue_index` (never letting `queue_index`
///   overwrite an earlier match after skipping backward).
/// - When `current_adam_id` is non-empty and not in `queue` (e.g. a track started via
///   `play_container` or clicked inside the web UI), resumes `[current_adam_id]` at index `0`
///   and flags `clear_stale_queue = true`.
/// - When `current_adam_id` is empty, falls back cleanly to `queue_index` clamped to `ids`.
pub fn build_resume_queue_plan(
    queue: &[AgentTrackInput],
    queue_index: usize,
    current_adam_id: &str,
) -> (Vec<String>, usize, bool) {
    let current_adam_id = current_adam_id.trim();
    let mut ids: Vec<String> = Vec::with_capacity(queue.len().max(1));
    let mut target_idx = 0usize;
    let mut matched_by_adam = false;
    let mut fallback_idx: Option<usize> = None;

    for (orig_i, t) in queue.iter().enumerate() {
        let aid = t.effective_adam_id();
        if !aid.is_empty() {
            if !current_adam_id.is_empty() && aid == current_adam_id && !matched_by_adam {
                target_idx = ids.len();
                matched_by_adam = true;
            }
            if orig_i == queue_index {
                fallback_idx = Some(ids.len());
            }
            ids.push(aid);
        }
    }

    if !current_adam_id.is_empty() && !matched_by_adam {
        return (vec![current_adam_id.to_string()], 0, true);
    }
    if matched_by_adam {
        return (ids, target_idx, false);
    }
    if !ids.is_empty() {
        let idx = fallback_idx.unwrap_or(0).min(ids.len() - 1);
        return (ids, idx, false);
    }
    (Vec::new(), 0, false)
}

// ============================================================================
// Win32 Job Object (`KILL_ON_JOB_CLOSE`) & Process Tree Helpers
// ============================================================================

const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_OBJECT_0: u32 = 0x0000_0000;
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;

#[repr(C)]
struct UnicodeString {
    length: u16,
    max_length: u16,
    #[cfg(target_pointer_width = "64")]
    _pad: u32,
    buffer: *const u16,
}

struct WinHandle(*mut c_void);

impl Drop for WinHandle {
    fn drop(&mut self) {
        let invalid = -1isize as *mut c_void;
        if !self.0.is_null() && self.0 != invalid {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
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
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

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

impl Default for ProcessEntry32W {
    fn default() -> Self {
        Self {
            dw_size: std::mem::size_of::<Self>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0u16; 260],
        }
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(
        h_job: *mut c_void,
        job_object_information_class: u32,
        lp_job_object_information: *mut c_void,
        cb_job_object_information_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
    fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32)
        -> *mut c_void;
    fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
    fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process_handle: *mut c_void,
        process_information_class: u32,
        process_information: *mut c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

/// Process-wide Win32 Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`,
/// ensuring Windows automatically terminates all spawned Edge children if AM Light exits or crashes.
static WEB_AM_JOB_OBJECT: Lazy<usize> = Lazy::new(|| unsafe {
    let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
    if job.is_null() {
        return 0;
    }
    let mut info = JobObjectExtendedLimitInformation::default();
    info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = SetInformationJobObject(
        job,
        JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
        &mut info as *mut _ as *mut c_void,
        std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
    );
    if ok == 0 {
        let _ = CloseHandle(job);
        return 0;
    }
    job as usize
});

fn assign_child_to_job_object(child: &Child) {
    let job = *WEB_AM_JOB_OBJECT;
    if job != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(job as *mut c_void, child.as_raw_handle());
        }
    }
}

/// Collects `root_pid` and all its descendant PIDs from a `TH32CS_SNAPPROCESS` snapshot.
fn collect_process_tree_pids(root_pid: u32) -> HashSet<u32> {
    let mut pids = HashSet::new();
    if root_pid == 0 {
        return pids;
    }
    pids.insert(root_pid);

    let invalid = -1isize as *mut c_void;
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == invalid {
        return pids;
    }

    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(128);
    let mut entry = ProcessEntry32W::default();
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            if entry.th32_process_id != 0 {
                pairs.push((entry.th32_process_id, entry.th32_parent_process_id));
            }
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snap);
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
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                let _guard = WinHandle(h);
                let _ = TerminateProcess(h, 1);
            }
        }
    }
}

fn assign_pid_to_job_object(pid: u32) {
    let job = *WEB_AM_JOB_OBJECT;
    if job == 0 || pid == 0 {
        return;
    }
    unsafe {
        let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            let _guard = WinHandle(h);
            let _ = AssignProcessToJobObject(job as *mut c_void, h);
        }
    }
}

fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let _guard = WinHandle(h);
        WaitForSingleObject(h, 0) != WAIT_OBJECT_0
    }
}

/// Reads a running process's command line from an already-opened process handle via
/// `NtQueryInformationProcess(ProcessCommandLineInformation)` (requires
/// `PROCESS_QUERY_LIMITED_INFORMATION`). Validates all returned `UNICODE_STRING` buffer bounds
/// strictly within the allocated buffer before reading UTF-16.
fn query_process_command_line_handle(handle: *mut c_void) -> Option<String> {
    if handle.is_null() {
        return None;
    }

    const INITIAL_BYTES: usize = 8192;
    const MAX_BYTES: usize = 65536;
    let mut buf_bytes = INITIAL_BYTES;

    loop {
        let word_len = buf_bytes.div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; word_len];
        let actual_bytes = buf.len() * std::mem::size_of::<u64>();
        let mut ret_len: u32 = 0;

        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                actual_bytes as u32,
                &mut ret_len,
            )
        };

        if status == STATUS_INFO_LENGTH_MISMATCH
            || status == STATUS_BUFFER_TOO_SMALL
            || status == STATUS_BUFFER_OVERFLOW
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

        if status < 0 || actual_bytes < std::mem::size_of::<UnicodeString>() {
            return None;
        }

        let us = unsafe { std::ptr::read(buf.as_ptr() as *const UnicodeString) };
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

/// Reads a running process's command line via `NtQueryInformationProcess(ProcessCommandLineInformation)`.
/// Opens the process with `PROCESS_QUERY_LIMITED_INFORMATION` only and delegates to
/// [`query_process_command_line_handle`].
fn query_process_command_line(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let guard = WinHandle(handle);
    query_process_command_line_handle(guard.0)
}

/// Pure helper: returns `true` ONLY when `cmdline` specifies `--user-data-dir=` targeting the
/// exact normalized `profile` path with strict quote-aware boundary checks (allowing optional
/// trailing backslashes before the closing `"` when quoted, or before whitespace/end-of-string
/// when unquoted), preventing prefix, space-suffixed sibling, and subdirectory collisions while
/// never matching a user's personal browser profile.
pub fn cmdline_matches_profile(cmdline: &str, profile: &Path) -> bool {
    let norm_profile = profile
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
                    rest.starts_with('"')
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

/// Pure helper: extracts the non-zero TCP port from `--remote-debugging-port=<N>` in a browser
/// command line, handling optional surrounding quotes and whitespace boundaries.
pub fn parse_remote_debugging_port_from_cmdline(cmdline: &str) -> Option<u16> {
    let lower = cmdline.to_ascii_lowercase();
    const FLAG: &str = "--remote-debugging-port=";

    let mut search_from = 0usize;
    while let Some(rel_idx) = lower[search_from..].find(FLAG) {
        let flag_start = search_from + rel_idx;
        let valid_prefix = flag_start == 0
            || lower[..flag_start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '"');
        let value_start = flag_start + FLAG.len();
        if valid_prefix {
            let after_eq = &lower[value_start..];
            let after_quote = after_eq.strip_prefix('"').unwrap_or(after_eq);
            let tok_end = after_quote
                .find(|c: char| c.is_whitespace() || c == '"')
                .unwrap_or(after_quote.len());
            let tok = &after_quote[..tok_end];
            if !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(port) = tok.parse::<u16>() {
                    if port != 0 {
                        return Some(port);
                    }
                }
            }
        }
        search_from = value_start;
    }
    None
}

/// Pure helper: returns `true` for a Chromium/Edge root browser process (no `--type=` child switch).
pub fn is_chromium_browser_root_cmdline(cmdline: &str) -> bool {
    !cmdline.to_ascii_lowercase().contains("--type=")
}

struct MatchedProfileProcess {
    pid: u32,
    is_browser_root: bool,
    cdp_port: Option<u16>,
}

fn exe_name_from_process_entry(entry: &ProcessEntry32W) -> String {
    let len = entry
        .sz_exe_file
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(entry.sz_exe_file.len());
    String::from_utf16_lossy(&entry.sz_exe_file[..len])
}

fn is_chromium_exe_name(exe_name: &str) -> bool {
    exe_name.eq_ignore_ascii_case("msedge.exe") || exe_name.eq_ignore_ascii_case("chrome.exe")
}

fn find_profile_browser_processes(profile: &Path) -> Vec<MatchedProfileProcess> {
    let self_pid = std::process::id();
    let invalid = -1isize as *mut c_void;
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == invalid {
        return Vec::new();
    }
    let _snap_guard = WinHandle(snap);

    let mut matched = Vec::new();
    let mut entry = ProcessEntry32W::default();
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            let pid = entry.th32_process_id;
            if pid != 0 && pid != self_pid {
                let exe_name = exe_name_from_process_entry(&entry);
                if is_chromium_exe_name(&exe_name) {
                    if let Some(cmd) = query_process_command_line(pid) {
                        if cmdline_matches_profile(&cmd, profile) {
                            matched.push(MatchedProfileProcess {
                                pid,
                                is_browser_root: is_chromium_browser_root_cmdline(&cmd),
                                cdp_port: parse_remote_debugging_port_from_cmdline(&cmd),
                            });
                        }
                    }
                }
            }
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    matched
}

fn find_live_profile_browser_root_pid(profile: &Path, port: u16) -> Option<u32> {
    let procs = find_profile_browser_processes(profile);
    if let Some(exact) = procs
        .iter()
        .find(|p| p.is_browser_root && p.cdp_port == Some(port))
    {
        return Some(exact.pid);
    }
    procs.iter().find(|p| p.is_browser_root).map(|p| p.pid)
}

/// Gracefully closes and (if still wedged) terminates ONLY stale `msedge.exe` / `chrome.exe`
/// processes holding `profile`'s `--user-data-dir=` singleton lock. Never touches user browsers.
fn cleanup_stale_profile_browsers_blocking(profile: &Path) {
    let matched = find_profile_browser_processes(profile);
    if matched.is_empty() {
        return;
    }

    let mut closed_ports = HashSet::new();
    let mut any_cdp_close_sent = false;
    for proc in &matched {
        if proc.is_browser_root {
            if let Some(old_port) = proc.cdp_port {
                if closed_ports.insert(old_port)
                    && try_send_cdp_browser_close_sync(old_port, None)
                {
                    any_cdp_close_sent = true;
                }
            }
        }
    }

    if any_cdp_close_sent {
        // Wait up to 1500ms for graceful exit so Edge flushes Apple ID cookies & Widevine state.
        for _ in 0..30 {
            if matched.iter().all(|p| !is_process_alive(p.pid)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // Re-scan live processes matching `profile` and re-verify the command line on the exact
    // handle opened for termination (zero TOCTOU PID-reuse window) before calling
    // `TerminateProcess`.
    let remaining = find_profile_browser_processes(profile);
    if remaining.is_empty() {
        return;
    }

    let self_pid = std::process::id();
    let mut terminated_pids = Vec::new();
    for proc in &remaining {
        if proc.pid == 0 || proc.pid == self_pid {
            continue;
        }
        unsafe {
            let raw = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                proc.pid,
            );
            if raw.is_null() {
                continue;
            }
            let h = WinHandle(raw);
            if let Some(cmd) = query_process_command_line_handle(h.0) {
                if cmdline_matches_profile(&cmd, profile) {
                    let _ = TerminateProcess(h.0, 1);
                    terminated_pids.push(proc.pid);
                }
            }
        }
    }

    // Wait up to 400ms for kernel exit so `web_am_profile\lockfile` is cleanly released.
    if !terminated_pids.is_empty() {
        for _ in 0..8 {
            if terminated_pids.iter().all(|&pid| !is_process_alive(pid)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// ============================================================================
// Runtime State & Status Reporting
// ============================================================================

type StatusFingerprint = (bool, bool, bool, bool, bool, String, String);

struct WebAmRuntime {
    child: Option<Child>,
    child_pid: Option<u32>,
    cdp_port: u16,
    last_ws_url: Option<String>,
    launch_mode: WebAmLaunchMode,
    bg_widevine_failed: bool,
    window_visible: bool,
    auto_hide_on_auth: bool,
    authorized_since: Option<Instant>,
    auto_hidden_notice: Option<String>,
    storefront: String,
    authorized: bool,
    ready: bool,
    starting_in_progress: bool,
    captured_user_token: Option<String>,
    last_state: SmtcState,
    last_emitted_status_fp: Option<StatusFingerprint>,
    queue: Vec<AgentTrackInput>,
    queue_index: usize,
    last_error: Option<String>,
    last_poll: Instant,
}

impl Default for WebAmRuntime {
    fn default() -> Self {
        Self {
            child: None,
            child_pid: None,
            cdp_port: 0,
            last_ws_url: None,
            launch_mode: WebAmLaunchMode::BackgroundZeroRender,
            bg_widevine_failed: false,
            window_visible: false,
            auto_hide_on_auth: false,
            authorized_since: None,
            auto_hidden_notice: None,
            storefront: "cn".to_string(),
            authorized: false,
            ready: false,
            starting_in_progress: false,
            captured_user_token: None,
            last_state: SmtcState::default(),
            last_emitted_status_fp: None,
            queue: Vec::new(),
            queue_index: 0,
            last_error: None,
            last_poll: Instant::now() - Duration::from_secs(10),
        }
    }
}

static RUNTIME: Lazy<TrackedMutex<WebAmRuntime>> =
    Lazy::new(|| TrackedMutex::new("web_am_player::RUNTIME", WebAmRuntime::default()));
static CACHED_PLAYBACK_STATE: Lazy<Mutex<SmtcState>> =
    Lazy::new(|| Mutex::new(SmtcState::default()));
static CACHED_STATUS: Lazy<Mutex<WebAmStatus>> = Lazy::new(|| Mutex::new(WebAmStatus::default()));
static CACHED_QUEUE: Lazy<Mutex<Vec<AgentTrackInput>>> = Lazy::new(|| Mutex::new(Vec::new()));
static CACHED_PENDING_AUTO_HIDE: AtomicBool = AtomicBool::new(false);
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

fn update_cached_status(st: &WebAmStatus) {
    if let Ok(mut c) = CACHED_STATUS.try_lock() {
        *c = st.clone();
    }
}

fn read_cached_status() -> WebAmStatus {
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

pub fn set_wake_hwnd(hwnd: usize) {
    WAKE_HWND.store(hwnd, Ordering::Release);
}

#[inline]
pub fn is_active() -> bool {
    WEB_AM_ACTIVE.load(Ordering::Acquire)
}

#[inline]
pub fn state_seq() -> u64 {
    WEB_AM_SEQ.load(Ordering::Acquire)
}

/// Stores an optional `media-user-token` from settings to seed `web_am_profile` during
/// zero-render bootstrap ONLY when no `media-user-token` cookie already exists.
pub fn set_seed_user_token(token: &str) {
    let mut g = match SEED_USER_TOKEN.lock() {
        Ok(g) => g,
        Err(p) => {
            let msg = crate::sync_guard::format_poison_recovered_banner(
                "web_am_player::SEED_USER_TOKEN",
                "set_seed_user_token",
            );
            crate::logger::error("web_am_player", &msg);
            crate::sync_guard::push_lock_fault_banner(msg);
            p.into_inner()
        }
    };
    let trimmed = token.trim();
    *g = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };
}

fn get_seed_user_token() -> Option<String> {
    match SEED_USER_TOKEN.lock() {
        Ok(g) => g.clone(),
        Err(p) => {
            let msg = crate::sync_guard::format_poison_recovered_banner(
                "web_am_player::SEED_USER_TOKEN",
                "get_seed_user_token",
            );
            crate::logger::error("web_am_player", &msg);
            crate::sync_guard::push_lock_fault_banner(msg);
            p.into_inner().clone()
        }
    }
}

/// Returns `true` when an interactive login window is currently open with auto-hide armed,
/// so the UI background monitor keeps polling login status even while browsing other backends.
pub fn has_pending_login_auto_hide() -> bool {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return CACHED_PENDING_AUTO_HIDE.load(Ordering::Acquire);
    }
    match RUNTIME.try_lock_tracked("web_am_player::has_pending_login_auto_hide") {
        Ok(Some(g)) => {
            let pending = g.cdp_port != 0
                && g.launch_mode == WebAmLaunchMode::InteractiveWindow
                && g.auto_hide_on_auth;
            drop(g);
            CACHED_PENDING_AUTO_HIDE.store(pending, Ordering::Release);
            pending
        }
        Ok(None) => CACHED_PENDING_AUTO_HIDE.load(Ordering::Acquire),
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            CACHED_PENDING_AUTO_HIDE.load(Ordering::Acquire)
        }
    }
}

fn wake_ui() {
    WEB_AM_SEQ.fetch_add(1, Ordering::AcqRel);
    let h = WAKE_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut c_void)),
                WM_APP_AUDIO_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn get_queue_tracks() -> Vec<AgentTrackInput> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return read_cached_queue();
    }
    match RUNTIME.try_lock_tracked("web_am_player::get_queue_tracks") {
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
    match RUNTIME.try_lock_tracked("web_am_player::get_playback_state") {
        Ok(Some(g)) => {
            let st = g.last_state.clone();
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

pub fn take_captured_user_token() -> Option<String> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return None;
    }
    match RUNTIME.try_lock_tracked("web_am_player::take_captured_user_token") {
        Ok(Some(mut g)) => g.captured_user_token.take(),
        Ok(None) => None,
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            None
        }
    }
}

pub fn take_auto_hidden_notice() -> Option<String> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return None;
    }
    match RUNTIME.try_lock_tracked("web_am_player::take_auto_hidden_notice") {
        Ok(Some(mut g)) => g.auto_hidden_notice.take(),
        Ok(None) => None,
        Err(fault) => {
            note_runtime_try_lock_fault(fault);
            None
        }
    }
}

fn build_status_from_runtime(g: &WebAmRuntime) -> WebAmStatus {
    let running = g.cdp_port != 0;
    let zero_render_background =
        running && g.launch_mode == WebAmLaunchMode::BackgroundZeroRender;
    let status_text = if !running {
        "未启动（点击「启动 / 网页登录」或在曲库点击播放自动拉起后台零渲染引擎）".to_string()
    } else if let Some(ref e) = g.last_error {
        format!("连接异常：{e}")
    } else if !g.ready {
        if zero_render_background {
            "正在启动后台无窗零渲染音频引擎...".to_string()
        } else {
            "正在加载 music.apple.com MusicKit JS 引擎...".to_string()
        }
    } else if g.authorized {
        if zero_render_background {
            format!(
                "后台无窗零渲染引擎已就绪 · 已登录 Apple ID ({} 区 · 完整曲库)",
                g.storefront.to_uppercase()
            )
        } else if g.launch_mode == WebAmLaunchMode::FallbackHiddenWindow && !g.window_visible {
            format!(
                "后台隐藏窗口引擎已就绪 · 已登录 Apple ID ({} 区 · 完整曲库)",
                g.storefront.to_uppercase()
            )
        } else {
            format!(
                "网页窗口已就绪 · 已登录 Apple ID ({} 区 · 完整曲库)",
                g.storefront.to_uppercase()
            )
        }
    } else if zero_render_background {
        "后台无窗零渲染引擎已就绪（未登录 Apple ID：可播官方试听，点击「启动 / 网页登录」解锁完整版）"
            .to_string()
    } else {
        "引擎已就绪（未登录 Apple ID：可播放官方试听，点击「启动 / 网页登录」解锁完整版）"
            .to_string()
    };
    WebAmStatus {
        running,
        ready: g.ready,
        authorized: g.authorized,
        window_visible: g.window_visible,
        zero_render_background,
        storefront: g.storefront.clone(),
        status_text,
    }
}

fn status_fingerprint(st: &WebAmStatus) -> StatusFingerprint {
    (
        st.running,
        st.ready,
        st.authorized,
        st.window_visible,
        st.zero_render_background,
        st.storefront.clone(),
        st.status_text.clone(),
    )
}

pub fn status_eq(a: &WebAmStatus, b: &WebAmStatus) -> bool {
    a.running == b.running
        && a.ready == b.ready
        && a.authorized == b.authorized
        && a.window_visible == b.window_visible
        && a.zero_render_background == b.zero_render_background
        && a.storefront == b.storefront
        && a.status_text == b.status_text
}

pub fn get_status() -> WebAmStatus {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return read_cached_status();
    }
    match RUNTIME.try_lock_tracked("web_am_player::get_status") {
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

/// Returns `Some(WebAmStatus)` ONLY when at least one status field changed since the last
/// emitted snapshot, eliminating redundant `AsyncMsg::WebAmStatusUpdated` spam every 360ms.
pub fn take_status_if_changed() -> Option<WebAmStatus> {
    if RUNTIME_POISON_REPORTED.load(Ordering::Acquire) {
        return None;
    }
    match RUNTIME.try_lock_tracked("web_am_player::take_status_if_changed") {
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

fn web_profile_dir_path() -> PathBuf {
    crate::paths::web_am_profile_dir()
}

fn web_profile_dir() -> PathBuf {
    let dir = web_profile_dir_path();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn allocate_local_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("无法分配本地调试端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取端口失败: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn normalize_storefront(storefront: &str) -> String {
    let s = storefront.trim();
    if s.is_empty() {
        "cn".to_string()
    } else {
        s.to_string()
    }
}

fn reap_exited_child_in_runtime(g: &mut WebAmRuntime) -> bool {
    if g.starting_in_progress {
        return false;
    }
    let exited = if let Some(ref mut ch) = g.child {
        ch.try_wait().ok().flatten().is_some()
    } else if let Some(pid) = g.child_pid {
        !is_process_alive(pid)
    } else {
        false
    };
    if exited {
        g.child = None;
        g.child_pid = None;
        g.cdp_port = 0;
        g.last_ws_url = None;
        g.ready = false;
        g.authorized_since = None;
        WEB_AM_ACTIVE.store(false, Ordering::Release);
    }
    exited
}

// ============================================================================
// Lifecycle: Zero-Render Bootstrap, Mode Switching & Graceful Shutdown
// ============================================================================

struct StartingGuard;

impl Drop for StartingGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = RUNTIME.recover_poisoned_and_log("web_am_player::StartingGuard::drop") {
            g.starting_in_progress = false;
        }
    }
}

struct PlaybackResumeSnapshot {
    queue: Vec<AgentTrackInput>,
    queue_index: usize,
    adam_id: Option<String>,
    position_sec: f64,
    was_playing: bool,
}

fn close_child_gracefully_blocking(
    port: u16,
    last_ws: Option<String>,
    child_opt: Option<Child>,
    root_pid: Option<u32>,
) {
    let cdp_close_sent = if port != 0 {
        try_send_cdp_browser_close_sync(port, last_ws.as_deref())
    } else {
        false
    };
    let mut graceful_ok = false;
    let mut exited_before_wait = false;
    if let Some(mut ch) = child_opt {
        // Wait up to ~1.5s for Chromium to flush SQLite cookies & Widevine state cleanly.
        for iter in 0..30 {
            if ch.try_wait().ok().flatten().is_some() {
                graceful_ok = true;
                if iter == 0 {
                    // Launcher may have already exited via compat-layer relaunch before shutdown.
                    exited_before_wait = true;
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !graceful_ok {
            let _ = ch.kill();
            if let Some(pid) = root_pid {
                terminate_process_tree(pid);
            }
            let _ = ch.wait();
        }
    } else if let Some(pid) = root_pid {
        // Relaunched browser root tracked by PID (original launcher `Child` already exited).
        for iter in 0..30 {
            if !is_process_alive(pid) {
                graceful_ok = true;
                if iter == 0 {
                    exited_before_wait = true;
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !graceful_ok {
            terminate_process_tree(pid);
        }
    }

    // Sweep the isolated profile if CDP `Browser.close` was NOT sent, graceful exit failed, or the
    // tracked process had already exited before wait, keeping normal graceful shutdown instant
    // while guaranteeing no compat-relaunched orphan holds `web_am_profile\lockfile`.
    if port != 0 && (!cdp_close_sent || !graceful_ok || exited_before_wait) {
        cleanup_stale_profile_browsers_blocking(&web_profile_dir_path());
    }
}

async fn stop_running_locked() {
    {
        let mut sess_guard = CDP_SESSION.lock().await;
        *sess_guard = None;
    }
    let (port, last_ws, child_opt, root_pid, st_snap) = {
        let Ok(mut g) = RUNTIME.recover_poisoned_and_log("web_am_player::stop_running_locked") else {
            return;
        };
        let p = g.cdp_port;
        let ws = g.last_ws_url.take();
        let pid = g.child_pid.take();
        g.cdp_port = 0;
        g.ready = false;
        g.starting_in_progress = false;
        g.authorized_since = None;
        g.last_error = None;
        WEB_AM_ACTIVE.store(false, Ordering::Release);
        CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
        let st_snap = build_status_from_runtime(&g);
        (p, ws, g.child.take(), pid, st_snap)
    };
    update_cached_status(&st_snap);
    if port != 0 || child_opt.is_some() || root_pid.is_some() {
        let _ = tokio::task::spawn_blocking(move || {
            close_child_gracefully_blocking(port, last_ws, child_opt, root_pid);
        })
        .await;
    }
}

async fn bootstrap_zero_render_session(port: u16, sf: &str) -> Result<(), String> {
    let _ = cdp_call_on_port(port, "Page.enable", json!({}), 4).await?;
    let _ = cdp_call_on_port(port, "Network.enable", json!({}), 4).await?;
    let _ = cdp_call_on_port(
        port,
        "Network.setBlockedURLs",
        json!({ "urls": ZERO_RENDER_BLOCKED_URLS }),
        4,
    )
    .await?;
    let _ = cdp_call_on_port(
        port,
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": ZERO_RENDER_NEW_DOC_SCRIPT }),
        4,
    )
    .await?;

    // Optional seed cookie: NEVER overwrite an existing real `media-user-token` cookie in web_am_profile.
    if let Some(seed_tok) = get_seed_user_token() {
        if let Ok(cookies_res) = cdp_call_on_port(
            port,
            "Network.getCookies",
            json!({ "urls": ["https://music.apple.com"] }),
            4,
        )
        .await
        {
            let already_has_token = cookies_res
                .get("cookies")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|c| {
                        c.get("name").and_then(Value::as_str) == Some("media-user-token")
                            && !c
                                .get("value")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .trim()
                                .is_empty()
                    })
                });
            if !already_has_token {
                let _ = cdp_call_on_port(
                    port,
                    "Network.setCookie",
                    json!({
                        "name": "media-user-token",
                        "value": seed_tok,
                        "domain": ".music.apple.com",
                        "path": "/",
                        "secure": true
                    }),
                    4,
                )
                .await;
            }
        }
    }

    let target_url = format!("https://music.apple.com/{sf}/search");
    let _ = cdp_call_on_port(port, "Page.navigate", json!({ "url": target_url }), 6).await?;
    Ok(())
}

async fn terminate_uninstalled_child(mut child: Child, pid: u32, profile: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = child.kill();
        terminate_process_tree(pid);
        let _ = child.wait();
        cleanup_stale_profile_browsers_blocking(&profile);
    })
    .await;
}

async fn refresh_relaunched_browser_pid_if_needed(
    profile: &Path,
    port: u16,
    my_gen: u64,
    force_lookup: bool,
) -> Result<(), String> {
    let mut needs_lookup = force_lookup;
    if !needs_lookup {
        if let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::refresh_relaunched_browser_pid_if_needed.check",
        ) {
            if g.cdp_port == port {
                if let Some(ref mut ch) = g.child {
                    if ch.try_wait().ok().flatten().is_some() {
                        g.child = None;
                        g.child_pid = None;
                        needs_lookup = true;
                    }
                } else if g.child_pid.is_none() {
                    needs_lookup = true;
                }
            }
        }
    }
    if !needs_lookup {
        return Ok(());
    }

    let profile_owned = profile.to_path_buf();
    let live_pid = tokio::task::spawn_blocking(move || {
        find_live_profile_browser_root_pid(&profile_owned, port)
    })
    .await
    .ok()
    .flatten();
    if lifecycle_cancelled(my_gen) {
        stop_running_locked().await;
        return Err(ENGINE_SHUTDOWN_ERR.to_string());
    }
    if let Some(real_pid) = live_pid {
        assign_pid_to_job_object(real_pid);
    }
    if let Ok(mut g) = RUNTIME.lock_timeout(
        RUNTIME_LOCK_TIMEOUT,
        "web_am_player::refresh_relaunched_browser_pid_if_needed.store",
    ) {
        if g.cdp_port == port {
            g.child = None;
            g.child_pid = live_pid;
        }
    }
    Ok(())
}

async fn start_mode_locked(
    sf: &str,
    initial_mode: WebAmLaunchMode,
    auto_hide_on_auth: bool,
    my_gen: u64,
) -> Result<u16, String> {
    if lifecycle_cancelled(my_gen) {
        return Err(ENGINE_SHUTDOWN_ERR.to_string());
    }
    let browser = find_chromium_browser().ok_or_else(|| {
        "未在本机找到 Microsoft Edge 或 Chrome，无法启动网页 Apple Music 引擎".to_string()
    })?;
    let profile = web_profile_dir();
    let interactive_url = format!("https://music.apple.com/{sf}/home");

    let mut current_mode = initial_mode;
    let mut fallback_attempted = false;

    loop {
        if lifecycle_cancelled(my_gen) {
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        // Release any stale orphan Edge/Chrome holding `web_am_profile`'s singleton lock
        // before spawning a new browser (runs off the async runtime; <1ms when none exist).
        let profile_for_cleanup = profile.clone();
        let _ = tokio::task::spawn_blocking(move || {
            cleanup_stale_profile_browsers_blocking(&profile_for_cleanup);
        })
        .await;
        if lifecycle_cancelled(my_gen) {
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        let port = allocate_local_port()?;
        let mut cmd = Command::new(&browser);
        for arg in build_edge_launch_args_for_mode(&profile, port, &interactive_url, current_mode) {
            cmd.arg(arg);
        }
        cmd.stdout(Stdio::null()).stderr(Stdio::null());

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动 Edge 网页播放引擎失败: {e}"))?;
        assign_child_to_job_object(&child);
        let pid = child.id();

        if lifecycle_cancelled(my_gen) {
            terminate_uninstalled_child(child, pid, profile.clone()).await;
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        let is_visible = current_mode == WebAmLaunchMode::InteractiveWindow;
        let mut child_slot = Some(child);
        let (starting_guard, st_snap) = {
            let mut g = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::start_mode_locked.install")
                .map_err(|e| e.to_string())?;
            if lifecycle_cancelled(my_gen) {
                (None, None)
            } else {
                g.child = child_slot.take();
                g.child_pid = Some(pid);
                g.cdp_port = port;
                g.last_ws_url = None;
                g.launch_mode = current_mode;
                g.window_visible = is_visible;
                g.auto_hide_on_auth =
                    current_mode == WebAmLaunchMode::InteractiveWindow && auto_hide_on_auth;
                g.authorized_since = None;
                g.storefront = sf.to_string();
                g.ready = false;
                g.starting_in_progress = true;
                g.last_error = None;
                WEB_AM_ACTIVE.store(true, Ordering::Release);
                CACHED_PENDING_AUTO_HIDE.store(g.auto_hide_on_auth, Ordering::Release);
                (Some(StartingGuard), Some(build_status_from_runtime(&g)))
            }
        };
        if let Some(st) = st_snap {
            update_cached_status(&st);
        }
        let Some(_starting_guard) = starting_guard else {
            if let Some(local_child) = child_slot {
                terminate_uninstalled_child(local_child, pid, profile.clone()).await;
            }
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        };
        wake_ui();

        // Wait up to 5 seconds for Edge CDP `/json` page tab (`about:blank` or `music.apple.com`).
        // Do NOT break on the first tick if the launcher process exits early: Edge may self-relaunch
        // via `--edge-skip-compat-layer-relaunch` and bind `port` 200-500ms later.
        let mut tab_ready = false;
        let mut child_exited_at: Option<Instant> = None;
        for _ in 0..40 {
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            if find_am_tab_ws_url(port).await.is_ok() {
                tab_ready = true;
                break;
            }
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            if child_exited_at.is_none() {
                if let Ok(mut g) = RUNTIME.lock_timeout(
                    RUNTIME_LOCK_TIMEOUT,
                    "web_am_player::start_mode_locked.try_wait",
                ) {
                    if let Some(ref mut ch) = g.child {
                        if ch.try_wait().ok().flatten().is_some() {
                            g.child = None;
                            g.child_pid = None;
                            child_exited_at = Some(Instant::now());
                        }
                    }
                }
            }
            if let Some(exited_at) = child_exited_at {
                if exited_at.elapsed() >= Duration::from_millis(2500) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(125)).await;
        }
        if lifecycle_cancelled(my_gen) {
            stop_running_locked().await;
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        if tab_ready {
            refresh_relaunched_browser_pid_if_needed(
                &profile,
                port,
                my_gen,
                child_exited_at.is_some(),
            )
            .await?;
        }

        if current_mode == WebAmLaunchMode::FallbackHiddenWindow {
            let _ = apply_win32_window_visibility_async(false).await;
        }

        if !tab_ready {
            // Do NOT latch `bg_widevine_failed = true` when CDP never bound (Widevine was never
            // tested); still perform a one-time fallback attempt in case `--headless=new` itself
            // failed to bind CDP on an older Edge/Chrome build.
            if should_retry_fallback_window(
                current_mode,
                fallback_attempted,
                my_gen,
                current_lifecycle_gen(),
            ) {
                stop_running_locked().await;
                if lifecycle_cancelled(my_gen) {
                    return Err(ENGINE_SHUTDOWN_ERR.to_string());
                }
                current_mode = WebAmLaunchMode::FallbackHiddenWindow;
                fallback_attempted = true;
                continue;
            }
            stop_running_locked().await;
            if lifecycle_cancelled(my_gen) {
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            return Err("Edge 网页音频引擎调试接口未就绪，请重试".to_string());
        }

        if current_mode != WebAmLaunchMode::InteractiveWindow {
            let boot_res = bootstrap_zero_render_session(port, sf).await;
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            if let Err(e) = boot_res {
                let st_snap = RUNTIME
                    .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::start_mode_locked.boot_err")
                    .ok()
                    .and_then(|mut g| {
                        if g.cdp_port == port {
                            g.last_error = Some(e);
                            Some(build_status_from_runtime(&g))
                        } else {
                            None
                        }
                    });
                if let Some(st) = st_snap {
                    update_cached_status(&st);
                }
            }
        }

        // Wait up to 9 seconds for `window.MusicKit.getInstance()`.
        let mut musickit_ready = false;
        for step in 0..36 {
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            if current_mode == WebAmLaunchMode::FallbackHiddenWindow && step % 4 == 0 {
                let _ = apply_win32_window_visibility_async(false).await;
            }
            let eval_res = cdp_eval_on_port(
                port,
                "Boolean(window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance())",
                false,
            )
            .await;
            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }
            if let Ok(val) = eval_res {
                if val.as_bool() == Some(true) {
                    musickit_ready = true;
                    break;
                }
            }
        }
        if lifecycle_cancelled(my_gen) {
            stop_running_locked().await;
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        refresh_relaunched_browser_pid_if_needed(&profile, port, my_gen, false).await?;

        if current_mode != WebAmLaunchMode::InteractiveWindow {
            if musickit_ready {
                let _ = cdp_eval_on_port(port, ZERO_RENDER_DOM_PRUNE_JS, false).await;
                if lifecycle_cancelled(my_gen) {
                    stop_running_locked().await;
                    return Err(ENGINE_SHUTDOWN_ERR.to_string());
                }
            }

            if should_retry_fallback_window(
                current_mode,
                fallback_attempted,
                my_gen,
                current_lifecycle_gen(),
            ) {
                let eme_res = cdp_eval_on_port(port, WIDEVINE_EME_CHECK_JS, true).await;
                if lifecycle_cancelled(my_gen) {
                    stop_running_locked().await;
                    return Err(ENGINE_SHUTDOWN_ERR.to_string());
                }
                if let Ok(eme_val) = eme_res {
                    let eme_str = eme_val.as_str().unwrap_or("");
                    let widevine_probe_failed =
                        eme_str == "NO_EME" || eme_str.starts_with("FAIL:");
                    if should_latch_widevine_fallback(
                        current_mode,
                        fallback_attempted,
                        widevine_probe_failed,
                        my_gen,
                        current_lifecycle_gen(),
                    ) {
                        if let Ok(mut g) = RUNTIME.lock_timeout(
                            RUNTIME_LOCK_TIMEOUT,
                            "web_am_player::start_mode_locked.widevine_latch",
                        ) {
                            if !lifecycle_cancelled(my_gen) {
                                g.bg_widevine_failed = true;
                            }
                        }
                        stop_running_locked().await;
                        if lifecycle_cancelled(my_gen) {
                            return Err(ENGINE_SHUTDOWN_ERR.to_string());
                        }
                        current_mode = WebAmLaunchMode::FallbackHiddenWindow;
                        fallback_attempted = true;
                        continue;
                    }
                }
            }

            if lifecycle_cancelled(my_gen) {
                stop_running_locked().await;
                return Err(ENGINE_SHUTDOWN_ERR.to_string());
            }

            if current_mode == WebAmLaunchMode::FallbackHiddenWindow {
                let _ = apply_win32_window_visibility_async(false).await;
            }
        }

        if lifecycle_cancelled(my_gen) {
            stop_running_locked().await;
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }

        if musickit_ready {
            let st_snap = RUNTIME
                .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::start_mode_locked.ready")
                .ok()
                .and_then(|mut g| {
                    if g.cdp_port == port {
                        g.ready = true;
                        g.last_error = None;
                        Some(build_status_from_runtime(&g))
                    } else {
                        None
                    }
                });
            if let Some(st) = st_snap {
                update_cached_status(&st);
            }
        }

        let _ = poll_playback_state_core(false).await;
        if lifecycle_cancelled(my_gen) {
            stop_running_locked().await;
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }
        wake_ui();
        return Ok(port);
    }
}

async fn resume_playback_snapshot_on_port(
    port: u16,
    snap: PlaybackResumeSnapshot,
    expected_gen: u64,
) {
    if lifecycle_cancelled(expected_gen) {
        return;
    }
    let target_adam = snap.adam_id.as_deref().unwrap_or("");
    let (ids, target_idx, clear_stale_queue) =
        build_resume_queue_plan(&snap.queue, snap.queue_index, target_adam);

    let updated_queue = {
        let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::resume_playback_snapshot_on_port",
        ) else {
            return;
        };
        if g.cdp_port != port || lifecycle_cancelled(expected_gen) {
            return;
        }
        if clear_stale_queue {
            g.queue.clear();
            g.queue_index = 0;
        } else {
            g.queue = snap.queue;
            g.queue_index = target_idx;
        }
        g.queue.clone()
    };
    update_cached_queue(&updated_queue);

    if !snap.was_playing || ids.is_empty() {
        return;
    }

    let ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
    let desired_vol = get_saved_volume().clamp(0.0, 1.0);
    let seek_pos = snap.position_sec.max(0.0);
    let seek_clause = if seek_pos > 2.0 {
        format!("try {{ await mk.seekToTime({seek_pos:.3}); }} catch (e) {{}}")
    } else {
        String::new()
    };
    let js = format!(
        r#"(async () => {{
            const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
            if (!mk) return "NO_MK";
            mk.volume = {desired_vol:.3};
            await mk.setQueue({{ songs: {ids_json}, startWith: {target_idx}, startPlaying: true }});
            if (mk.playbackState !== 2) {{
                try {{ await mk.play(); }} catch (e) {{}}
            }}
            {seek_clause}
            return "OK";
        }})()"#
    );
    let _ = cdp_eval_on_port(port, &js, true).await;
    if lifecycle_cancelled(expected_gen) {
        return;
    }
    tokio::time::sleep(Duration::from_millis(240)).await;
    if lifecycle_cancelled(expected_gen) {
        return;
    }
    let _ = poll_playback_state_core(false).await;
}

/// Ensures isolated Edge/Chrome MusicKit web engine is running and responsive on CDP.
pub async fn ensure_started(storefront: &str, show_window: bool) -> Result<u16, String> {
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    let my_gen = current_lifecycle_gen();
    let sf = normalize_storefront(storefront);

    let (existing_port, current_mode, fallback_latched) = {
        let mut g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::ensure_started")
            .map_err(|e| e.to_string())?;
        reap_exited_child_in_runtime(&mut g);
        (g.cdp_port, g.launch_mode, g.bg_widevine_failed)
    };

    if existing_port != 0 && find_am_tab_ws_url(existing_port).await.is_ok() {
        if lifecycle_cancelled(my_gen) {
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }
        if should_relaunch_as_interactive(current_mode, show_window) {
            stop_running_locked().await;
            return start_mode_locked(&sf, WebAmLaunchMode::InteractiveWindow, false, my_gen).await;
        }
        if show_window {
            let _ = apply_win32_window_visibility_async(true).await;
        }
        return Ok(existing_port);
    }

    if lifecycle_cancelled(my_gen) {
        return Err(ENGINE_SHUTDOWN_ERR.to_string());
    }

    if existing_port != 0 {
        stop_running_locked().await;
    }

    let target_mode = if show_window {
        WebAmLaunchMode::InteractiveWindow
    } else if fallback_latched {
        WebAmLaunchMode::FallbackHiddenWindow
    } else {
        WebAmLaunchMode::BackgroundZeroRender
    };

    start_mode_locked(&sf, target_mode, false, my_gen).await
}

/// Starts or switches to the visible interactive login window, optionally arming automatic
/// transition back to the silent zero-render background engine once Apple ID login succeeds.
pub async fn start_interactive_login(
    storefront: &str,
    auto_hide_on_auth: bool,
) -> Result<u16, String> {
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    let my_gen = current_lifecycle_gen();
    let sf = normalize_storefront(storefront);

    let (existing_port, current_mode) = {
        let mut g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::start_interactive_login")
            .map_err(|e| e.to_string())?;
        reap_exited_child_in_runtime(&mut g);
        (g.cdp_port, g.launch_mode)
    };

    if existing_port != 0
        && current_mode == WebAmLaunchMode::InteractiveWindow
        && find_am_tab_ws_url(existing_port).await.is_ok()
    {
        if lifecycle_cancelled(my_gen) {
            return Err(ENGINE_SHUTDOWN_ERR.to_string());
        }
        if let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::start_interactive_login.arm",
        ) {
            g.auto_hide_on_auth = auto_hide_on_auth;
            g.authorized_since = None;
            CACHED_PENDING_AUTO_HIDE.store(auto_hide_on_auth, Ordering::Release);
        }
        let _ = apply_win32_window_visibility_async(true).await;
        let _ = poll_playback_state_core(false).await;
        wake_ui();
        return Ok(existing_port);
    }

    if lifecycle_cancelled(my_gen) {
        return Err(ENGINE_SHUTDOWN_ERR.to_string());
    }

    if existing_port != 0 {
        stop_running_locked().await;
    }

    start_mode_locked(
        &sf,
        WebAmLaunchMode::InteractiveWindow,
        auto_hide_on_auth,
        my_gen,
    )
    .await
}

/// Async window/mode toggle:
/// - `BackgroundZeroRender` or `FallbackHiddenWindow` + `visible == true`: snapshot playback,
///   gracefully close via `Browser.close`, launch full `InteractiveWindow` (`auto_hide_on_auth = false`),
///   and resume playback smoothly (never merely unhiding a blank DOM-pruned window).
/// - `InteractiveWindow` + `visible == false`: snapshot playback, gracefully close via `Browser.close`
///   (flushing cookies), launch `BackgroundZeroRender` (or `FallbackHiddenWindow`), and resume smoothly if playing.
/// - `FallbackHiddenWindow` + `visible == false`: idempotently ensure the Win32 fallback window stays hidden.
pub async fn set_window_visible_async(visible: bool) -> Result<(), String> {
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    let my_gen = current_lifecycle_gen();

    let (mode, sf, fallback_latched, snapshot) = {
        let mut g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::set_window_visible_async")
            .map_err(|e| e.to_string())?;
        reap_exited_child_in_runtime(&mut g);
        if g.cdp_port == 0 {
            g.window_visible = visible;
            let st_snap = build_status_from_runtime(&g);
            drop(g);
            update_cached_status(&st_snap);
            wake_ui();
            return Ok(());
        }
        let snap = PlaybackResumeSnapshot {
            queue: g.queue.clone(),
            queue_index: g.queue_index,
            adam_id: g.last_state.adam_id.clone(),
            position_sec: g.last_state.position_sec,
            was_playing: g.last_state.status == "Playing",
        };
        (
            g.launch_mode,
            g.storefront.clone(),
            g.bg_widevine_failed,
            snap,
        )
    };

    if should_relaunch_as_interactive(mode, visible) {
        stop_running_locked().await;
        let new_port =
            start_mode_locked(&sf, WebAmLaunchMode::InteractiveWindow, false, my_gen).await?;
        resume_playback_snapshot_on_port(new_port, snapshot, my_gen).await;
        wake_ui();
        return Ok(());
    }

    match mode {
        WebAmLaunchMode::BackgroundZeroRender => {
            let st_snap = RUNTIME
                .lock_timeout(
                    RUNTIME_LOCK_TIMEOUT,
                    "web_am_player::set_window_visible_async.bg",
                )
                .ok()
                .map(|mut g| {
                    g.window_visible = false;
                    build_status_from_runtime(&g)
                });
            if let Some(st) = st_snap {
                update_cached_status(&st);
            }
            wake_ui();
            Ok(())
        }
        WebAmLaunchMode::InteractiveWindow => {
            if visible {
                if let Ok(mut g) = RUNTIME.lock_timeout(
                    RUNTIME_LOCK_TIMEOUT,
                    "web_am_player::set_window_visible_async.show",
                ) {
                    g.auto_hide_on_auth = false;
                    g.authorized_since = None;
                    CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
                }
                let _ = apply_win32_window_visibility_async(true).await;
                return Ok(());
            }
            stop_running_locked().await;
            let bg_mode = if fallback_latched {
                WebAmLaunchMode::FallbackHiddenWindow
            } else {
                WebAmLaunchMode::BackgroundZeroRender
            };
            let new_port = start_mode_locked(&sf, bg_mode, false, my_gen).await?;
            resume_playback_snapshot_on_port(new_port, snapshot, my_gen).await;
            wake_ui();
            Ok(())
        }
        WebAmLaunchMode::FallbackHiddenWindow => {
            let _ = apply_win32_window_visibility_async(false).await;
            Ok(())
        }
    }
}

async fn switch_to_background_zero_render_after_login_locked(my_gen: u64) {
    if lifecycle_cancelled(my_gen) {
        return;
    }
    let (sf, fallback_latched, should_proceed) = {
        let mut g = match RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::switch_to_background_zero_render_after_login_locked.check",
        ) {
            Ok(g) => g,
            Err(_) => return,
        };
        reap_exited_child_in_runtime(&mut g);
        let ok = g.cdp_port != 0 && g.launch_mode == WebAmLaunchMode::InteractiveWindow;
        (g.storefront.clone(), g.bg_widevine_failed, ok)
    };
    if !should_proceed {
        return;
    }

    stop_running_locked().await;
    if lifecycle_cancelled(my_gen) {
        return;
    }
    let bg_mode = if fallback_latched {
        WebAmLaunchMode::FallbackHiddenWindow
    } else {
        WebAmLaunchMode::BackgroundZeroRender
    };
    if start_mode_locked(&sf, bg_mode, false, my_gen).await.is_ok() && !lifecycle_cancelled(my_gen)
    {
        if let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::switch_to_background_zero_render_after_login_locked.notice",
        ) {
            g.auto_hidden_notice = Some(
                "已检测到 Apple ID 登录成功，已自动切换至后台无窗零渲染音频引擎".to_string(),
            );
        }
        wake_ui();
    }
}

/// Shows or hides all top-level Chromium windows in the spawned Edge process tree.
/// Uses `CreateToolhelp32Snapshot` process-tree PIDs + `Chrome_WidgetWin_1` (NOT page title,
/// which changes to song titles during playback), ignores IME overlays (`UAC_InputIndicator*`),
/// and strips `WS_EX_APPWINDOW` / adds `WS_EX_TOOLWINDOW` when hiding so the taskbar stays clean.
/// Uses strictly non-blocking cross-process Win32 calls (`SendMessageTimeoutW` with
/// `SMTO_ABORTIFHUNG`, `ShowWindowAsync`, `SWP_ASYNCWINDOWPOS`) so a hung Edge UI thread can
/// never freeze AM-Light.
fn apply_win32_window_visibility(visible: bool) -> bool {
    let (target_pid, st_snap) = {
        let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::apply_win32_window_visibility",
        ) else {
            return false;
        };
        g.window_visible = visible;
        (g.child_pid, build_status_from_runtime(&g))
    };
    update_cached_status(&st_snap);
    let Some(root_pid) = target_pid else {
        wake_ui();
        return false;
    };

    let pids = collect_process_tree_pids(root_pid);
    struct EnumCtx<'a> {
        pids: &'a HashSet<u32>,
        visible: bool,
        matched: bool,
    }
    let mut ctx = EnumCtx {
        pids: &pids,
        visible,
        matched: false,
    };

    unsafe extern "system" fn enum_proc(
        hwnd: HWND,
        lparam: LPARAM,
    ) -> windows::core::BOOL {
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

        // Skip owned helper popups and zero-title / hung windows without blocking cross-process.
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
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ctx.visible {
            let next_ex =
                (ex_style & !(WS_EX_TOOLWINDOW.0 as isize)) | (WS_EX_APPWINDOW.0 as isize);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok()
                && (rc.left < -500 || rc.top < -500 || rc.right < 80 || rc.bottom < 80)
            {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    120,
                    80,
                    980,
                    700,
                    SWP_NOZORDER | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
                );
            }
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        } else {
            let next_ex =
                (ex_style | (WS_EX_TOOLWINDOW.0 as isize)) & !(WS_EX_APPWINDOW.0 as isize);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
            }
        }
        windows::core::BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx<'_> as isize));
    }
    wake_ui();
    ctx.matched
}

async fn apply_win32_window_visibility_async(visible: bool) -> bool {
    tokio::task::spawn_blocking(move || apply_win32_window_visibility(visible))
        .await
        .unwrap_or(false)
}

/// Shows or hides the spawned Edge Apple Music window synchronously (used for Win32 fallback windows
/// and non-async callers).
pub fn set_window_visible(visible: bool) {
    let _ = apply_win32_window_visibility(visible);
}

fn reset_runtime_for_shutdown() -> (u16, Option<String>, Option<Child>, Option<u32>) {
    let (p, ws, ch, pid, st_snap) = {
        let Ok(mut g) =
            RUNTIME.recover_poisoned_and_log("web_am_player::reset_runtime_for_shutdown")
        else {
            WEB_AM_ACTIVE.store(false, Ordering::Release);
            CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
            return (0, None, None, None);
        };
        g.ready = false;
        g.starting_in_progress = false;
        g.authorized = false;
        g.window_visible = false;
        g.launch_mode = WebAmLaunchMode::BackgroundZeroRender;
        g.bg_widevine_failed = false;
        g.auto_hide_on_auth = false;
        g.authorized_since = None;
        g.auto_hidden_notice = None;
        g.last_state = SmtcState::default();
        g.last_emitted_status_fp = None;
        g.last_error = None;
        g.queue.clear();
        g.queue_index = 0;
        let p = g.cdp_port;
        let ws = g.last_ws_url.take();
        let pid = g.child_pid.take();
        g.cdp_port = 0;
        WEB_AM_ACTIVE.store(false, Ordering::Release);
        CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
        let st_snap = build_status_from_runtime(&g);
        (p, ws, g.child.take(), pid, st_snap)
    };
    update_cached_state(&SmtcState::default());
    update_cached_status(&st_snap);
    update_cached_queue(&[]);
    (p, ws, ch, pid)
}

/// Synchronous shutdown for `WM_DESTROY` exit path.
/// Bumps `LIFECYCLE_GEN` first so any in-flight startup cancels cleanly.
pub fn shutdown() {
    bump_lifecycle_gen();
    let (port, last_ws, child_opt, root_pid) = reset_runtime_for_shutdown();
    if let Ok(mut sess_guard) = CDP_SESSION.try_lock() {
        *sess_guard = None;
    }
    close_child_gracefully_blocking(port, last_ws, child_opt, root_pid);
    wake_ui();
}

/// Non-blocking async shutdown for UI actions (never blocks the Win32 UI thread).
/// Bumps `LIFECYCLE_GEN` first so any in-flight `start_mode_locked` cancels cleanly, then
/// acquires `LIFECYCLE_LOCK`, clears `CDP_SESSION` and `RUNTIME`, and shuts down Edge on a
/// blocking worker thread.
pub async fn shutdown_async() {
    bump_lifecycle_gen();
    let _lifecycle = LIFECYCLE_LOCK.lock().await;
    {
        let mut sess_guard = CDP_SESSION.lock().await;
        *sess_guard = None;
    }
    let (port, last_ws, child_opt, root_pid) = reset_runtime_for_shutdown();
    if port != 0 || child_opt.is_some() || root_pid.is_some() {
        let _ = tokio::task::spawn_blocking(move || {
            close_child_gracefully_blocking(port, last_ws, child_opt, root_pid);
        })
        .await;
    }
    wake_ui();
}

async fn find_am_tab_ws_url(port: u16) -> Result<String, String> {
    let url = format!("http://127.0.0.1:{port}/json");
    let resp = WEB_AM_HTTP
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("CDP 端口不可达: {e}"))?;
    let tabs: Vec<Value> = resp
        .json()
        .await
        .map_err(|e| format!("解析 CDP 页面列表失败: {e}"))?;
    for tab in &tabs {
        if tab.get("type").and_then(Value::as_str) == Some("page") {
            let turl = tab.get("url").and_then(Value::as_str).unwrap_or_default();
            if turl.contains("music.apple.com") {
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
    Err("未找到已打开的 Apple Music 网页标签".to_string())
}

static DESIRED_VOLUME_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0x3f40_0000); // 0.75f32

pub fn set_saved_volume(vol: f64) {
    let v = if vol.is_finite() {
        vol.clamp(0.0, 1.0) as f32
    } else {
        0.75f32
    };
    DESIRED_VOLUME_BITS.store(v.to_bits(), std::sync::atomic::Ordering::Release);
}

pub fn get_saved_volume() -> f64 {
    f32::from_bits(DESIRED_VOLUME_BITS.load(std::sync::atomic::Ordering::Acquire)) as f64
}

static DESIRED_SHUFFLE: AtomicBool = AtomicBool::new(false);
static DESIRED_REPEAT_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_desired_shuffle(enabled: bool) {
    DESIRED_SHUFFLE.store(enabled, Ordering::Release);
}

pub fn set_desired_repeat_mode(mode: RepeatMode) {
    DESIRED_REPEAT_MODE.store(mode.to_u8(), Ordering::Release);
}

pub async fn set_shuffle(enabled: bool) -> Result<SmtcState, String> {
    set_desired_shuffle(enabled);
    let port = RUNTIME
        .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::set_shuffle")
        .map(|g| g.cdp_port)
        .unwrap_or(0);
    if port == 0 {
        return Ok(read_cached_state());
    }
    control("shuffle", Some(if enabled { 1.0 } else { 0.0 })).await
}

pub async fn set_repeat_mode(mode: RepeatMode) -> Result<SmtcState, String> {
    set_desired_repeat_mode(mode);
    let port = RUNTIME
        .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::set_repeat_mode")
        .map(|g| g.cdp_port)
        .unwrap_or(0);
    if port == 0 {
        return Ok(read_cached_state());
    }
    control("repeat", Some(mode.musickit_code() as f64)).await
}

pub async fn play_tracks(
    tracks: Vec<AgentTrackInput>,
    start_index: usize,
    storefront: &str,
    hide_window: bool,
) -> Result<SmtcState, String> {
    if tracks.is_empty() {
        return Err("播放队列为空".to_string());
    }
    let target_orig_idx = start_index.min(tracks.len() - 1);
    let port = ensure_started(storefront, !hide_window).await?;

    let mut ids: Vec<String> = Vec::with_capacity(tracks.len());
    let mut idx = 0usize;
    for (orig_i, t) in tracks.iter().enumerate() {
        let aid = t.effective_adam_id();
        if !aid.is_empty() {
            if orig_i == target_orig_idx {
                idx = ids.len();
            }
            ids.push(aid);
        }
    }
    if ids.is_empty() {
        return Err("未找到有效的 Apple Music 曲目 ID".to_string());
    }
    idx = idx.min(ids.len() - 1);
    let ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
    let desired_vol = get_saved_volume().clamp(0.0, 1.0);
    let desired_shuf: u8 = if DESIRED_SHUFFLE.load(Ordering::Acquire) { 1 } else { 0 };
    let desired_rep: u8 = RepeatMode::from_u8(DESIRED_REPEAT_MODE.load(Ordering::Acquire)).musickit_code();
    let js = format!(
        r#"(async () => {{
            const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
            if (!mk) return "NO_MK";
            mk.volume = {desired_vol:.3};
            mk.shuffleMode = {desired_shuf};
            mk.repeatMode = {desired_rep};
            await mk.setQueue({{ songs: {ids_json}, startWith: {idx}, startPlaying: true }});
            mk.shuffleMode = {desired_shuf};
            mk.repeatMode = {desired_rep};
            if (mk.playbackState !== 2) {{
                try {{ await mk.play(); }} catch (e) {{}}
            }}
            return "OK";
        }})()"#
    );
    let res = cdp_eval_on_port(port, &js, true).await?;
    if res.as_str() == Some("NO_MK") {
        return Err("网页版 MusicKit 仍在加载中，请稍候 2 秒重试".to_string());
    }

    update_cached_queue(&tracks);
    if let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::play_tracks") {
        g.queue = tracks;
        g.queue_index = idx;
    }
    tokio::time::sleep(Duration::from_millis(260)).await;
    sync_queue_from_musickit(port).await;
    poll_playback_state_core(false).await.map(|(st, _)| st)
}

pub async fn play_container(
    kind: &str,
    id: &str,
    storefront: &str,
    hide_window: bool,
) -> Result<SmtcState, String> {
    let port = ensure_started(storefront, !hide_window).await?;
    let id_json = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_string());
    let desired_vol = get_saved_volume().clamp(0.0, 1.0);
    let desired_shuf: u8 = if DESIRED_SHUFFLE.load(Ordering::Acquire) { 1 } else { 0 };
    let desired_rep: u8 = RepeatMode::from_u8(DESIRED_REPEAT_MODE.load(Ordering::Acquire)).musickit_code();
    let js = if kind.contains("station") {
        format!(
            r#"(async () => {{
                const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
                if (!mk) return "NO_MK";
                mk.volume = {desired_vol:.3};
                mk.repeatMode = {desired_rep};
                if (typeof mk.setStationQueue === 'function') {{
                    await mk.setStationQueue({{ station: {id_json} }});
                }} else {{
                    await mk.setQueue({{ station: {id_json}, startPlaying: true }});
                }}
                await mk.play();
                return "OK";
            }})()"#
        )
    } else if kind.contains("playlist") {
        format!(
            r#"(async () => {{
                const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
                if (!mk) return "NO_MK";
                mk.volume = {desired_vol:.3};
                mk.shuffleMode = {desired_shuf};
                mk.repeatMode = {desired_rep};
                await mk.setQueue({{ playlist: {id_json}, startPlaying: true }});
                mk.shuffleMode = {desired_shuf};
                mk.repeatMode = {desired_rep};
                try {{ await mk.play(); }} catch (e) {{}}
                return "OK";
            }})()"#
        )
    } else {
        format!(
            r#"(async () => {{
                const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
                if (!mk) return "NO_MK";
                mk.volume = {desired_vol:.3};
                mk.shuffleMode = {desired_shuf};
                mk.repeatMode = {desired_rep};
                await mk.setQueue({{ album: {id_json}, startPlaying: true }});
                mk.shuffleMode = {desired_shuf};
                mk.repeatMode = {desired_rep};
                try {{ await mk.play(); }} catch (e) {{}}
                return "OK";
            }})()"#
        )
    };
    let res = cdp_eval_on_port(port, &js, true).await?;
    if res.as_str() == Some("NO_MK") {
        return Err("网页版 MusicKit 仍在加载中，请稍候重试".to_string());
    }
    update_cached_queue(&[]);
    if let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::play_container") {
        g.queue.clear();
        g.queue_index = 0;
    }
    tokio::time::sleep(Duration::from_millis(320)).await;
    sync_queue_from_musickit(port).await;
    poll_playback_state_core(false).await.map(|(st, _)| st)
}

pub(crate) fn parse_musickit_queue_json(parsed: &Value) -> Option<(Vec<AgentTrackInput>, usize)> {
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let items = parsed.get("items").and_then(Value::as_array)?;
    let mut tracks = Vec::with_capacity(items.len());
    for it in items {
        let id = it
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let cat_raw = it
            .get("catalogId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let catalog_id = (!cat_raw.is_empty()).then(|| cat_raw.to_string());
        let name = it
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty() && name.is_empty() {
            continue;
        }
        let artist_name = it
            .get("artistName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let album_name = it
            .get("albumName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let duration_sec = it
            .get("durationSec")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        let art_raw = it
            .get("artworkUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let artwork_url = if art_raw.starts_with("http://") || art_raw.starts_with("https://") {
            Some(format_artwork_template(art_raw, 600))
        } else {
            None
        };
        tracks.push(AgentTrackInput {
            id: if !id.is_empty() {
                id
            } else {
                catalog_id.clone().unwrap_or_default()
            },
            catalog_id,
            kind: Some("song".to_string()),
            name,
            artist_name,
            album_name,
            duration_sec,
            artwork_url,
            audio_traits: Vec::new(),
        });
    }
    let pos_raw = parsed.get("position").and_then(Value::as_i64).unwrap_or(0);
    let pos = if tracks.is_empty() || pos_raw < 0 {
        0
    } else {
        (pos_raw as usize).min(tracks.len() - 1)
    };
    Some((tracks, pos))
}

async fn sync_queue_from_musickit(port: u16) {
    if port == 0 {
        return;
    }
    let js = r#"(() => {
        const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
        if (!mk || !mk.queue) return JSON.stringify({ ok: false });
        const items = Array.isArray(mk.queue.items) ? mk.queue.items : [];
        const pos = typeof mk.queue.position === 'number' ? mk.queue.position : 0;
        const out = items.map((it) => {
            const attrs = (it && it.attributes) ? it.attributes : {};
            const pp = attrs.playParams || (it && it.playParams) || {};
            const rawId = String((it && it.id) || pp.catalogId || pp.id || "");
            const catId = String(pp.catalogId || (rawId && /^\d+$/.test(rawId) ? rawId : "") || "");
            const art = (attrs.artwork && attrs.artwork.url) ? attrs.artwork.url : ((it && it.artworkURL) ? it.artworkURL : "");
            const durMs = Number(attrs.durationInMillis || 0);
            const durSec = durMs > 0 ? (durMs / 1000) : Number((it && it.playbackDuration) ? (it.playbackDuration / 1000) : 0);
            return {
                id: rawId,
                catalogId: catId,
                name: String(attrs.name || (it && it.title) || ""),
                artistName: String(attrs.artistName || (it && it.artistName) || ""),
                albumName: String(attrs.albumName || (it && it.albumName) || ""),
                durationSec: Number.isFinite(durSec) && durSec > 0 ? durSec : 0,
                artworkUrl: String(art || "")
            };
        });
        return JSON.stringify({ ok: true, position: pos, items: out });
    })()"#;
    let Ok(val) = cdp_eval_on_port(port, js, false).await else {
        return;
    };
    let raw_str = val.as_str().unwrap_or("{}");
    let parsed: Value = serde_json::from_str(raw_str).unwrap_or(Value::Null);
    let Some((tracks, pos)) = parse_musickit_queue_json(&parsed) else {
        return;
    };
    if tracks.is_empty() {
        return;
    }
    let updated = if let Ok(mut g) =
        RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::sync_queue_from_musickit")
    {
        if g.cdp_port == port {
            g.queue = tracks.clone();
            g.queue_index = pos;
            true
        } else {
            false
        }
    } else {
        false
    };
    if updated {
        update_cached_queue(&tracks);
        wake_ui();
    }
}

/// Jumps directly to `index` inside the live MusicKit JS queue without resetting shuffle order.
pub async fn jump_to_queue_index(index: usize) -> Result<SmtcState, String> {
    let port = {
        let g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::jump_to_queue_index")
            .map_err(|e| e.to_string())?;
        g.cdp_port
    };
    if port == 0 {
        return Err("网页 Apple Music 引擎尚未启动".to_string());
    }
    let js = format!(
        r#"(async () => {{
            const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
            if (!mk || !mk.queue || mk.queue.isEmpty) return "NO_MK";
            if (typeof mk.changeToMediaAtIndex !== 'function') return "UNSUPPORTED";
            const items = Array.isArray(mk.queue.items) ? mk.queue.items : [];
            if (items.length === 0) return "EMPTY";
            const target = Math.max(0, Math.min({index}, items.length - 1));
            await mk.changeToMediaAtIndex(target);
            if (mk.playbackState !== 2) {{
                try {{ await mk.play(); }} catch (e) {{}}
            }}
            return "OK";
        }})()"#
    );
    let res = cdp_eval_on_port(port, &js, true).await?;
    match res.as_str() {
        Some("NO_MK") => return Err("网页版 MusicKit 仍在加载中，请稍候重试".to_string()),
        Some("UNSUPPORTED") => return Err("UNSUPPORTED".to_string()),
        Some("EMPTY") => return Err("网页播放队列为空".to_string()),
        _ => {}
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    sync_queue_from_musickit(port).await;
    poll_playback_state_core(false).await.map(|(st, _)| st)
}

pub(crate) fn build_control_js(act: &str, value: Option<f64>) -> Result<String, String> {
    if matches!(act, "seek" | "volume") && value.is_some_and(|v| !v.is_finite()) {
        return Err("无效的数值参数".to_string());
    }
    let js = match act {
        "play" => "(async () => { const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'; await mk.play(); return 'ok'; })()".to_string(),
        "pause" => "(async () => { const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (mk.playbackState === 1 || mk.playbackState === 2 || mk.playbackState === 8) await mk.pause(); return 'ok'; })()".to_string(),
        "toggle" => "(async () => { const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (mk.playbackState === 1 || mk.playbackState === 2 || mk.playbackState === 8) { await mk.pause(); } else { if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'; await mk.play(); } return 'ok'; })()".to_string(),
        "next" => "(async () => { const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'; await mk.skipToNextItem(); if (mk.playbackState !== 2) await mk.play(); return 'ok'; })()".to_string(),
        "prev" | "previous" => "(async () => { const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'; await mk.skipToPreviousItem(); if (mk.playbackState !== 2) await mk.play(); return 'ok'; })()".to_string(),
        "seek" => {
            let s = value.unwrap_or(0.0).max(0.0);
            format!("(async () => {{ const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'; const wasPlaying = mk.playbackState === 2 || mk.playbackState === 1 || mk.playbackState === 8; await mk.seekToTime({s:.3}); if (wasPlaying && mk.playbackState !== 2) await mk.play(); return 'ok'; }})()")
        }
        "volume" => {
            let v = value.unwrap_or_else(get_saved_volume).clamp(0.0, 1.0);
            format!("(() => {{ const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; mk.volume = {v:.3}; return 'ok'; }})()")
        }
        "shuffle" => {
            let mode: u8 = if value.unwrap_or(0.0) >= 0.5 { 1 } else { 0 };
            format!("(() => {{ const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; mk.shuffleMode = {mode}; return 'ok'; }})()")
        }
        "repeat" => {
            let raw = value.unwrap_or(0.0).round() as i64;
            let mode: u8 = match raw {
                1 => 1,
                2 => 2,
                _ => 0,
            };
            format!("(() => {{ const mk = window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance(); if (!mk) return 'NO_MK'; mk.repeatMode = {mode}; return 'ok'; }})()")
        }
        _ => "(() => 'ok')()".to_string(),
    };
    Ok(js)
}

pub async fn control(action: &str, value: Option<f64>) -> Result<SmtcState, String> {
    let act = action.trim().to_ascii_lowercase();
    if matches!(act.as_str(), "seek" | "volume") && value.is_some_and(|v| !v.is_finite()) {
        return Err("无效的数值参数".to_string());
    }
    let port = {
        let g = RUNTIME
            .lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::control")
            .map_err(|e| e.to_string())?;
        g.cdp_port
    };
    if port == 0 {
        return Err("网页 Apple Music 引擎尚未启动".to_string());
    }
    if act == "volume" {
        let v = value.unwrap_or_else(get_saved_volume).clamp(0.0, 1.0);
        set_saved_volume(v);
    }
    let js = build_control_js(&act, value)?;
    let res = cdp_eval_on_port(port, &js, !matches!(act.as_str(), "volume" | "shuffle" | "repeat")).await?;
    if res.as_str() == Some("NO_MK") {
        return Err("网页版 MusicKit 仍在加载中，请稍候重试".to_string());
    }
    if act == "shuffle" {
        tokio::time::sleep(Duration::from_millis(80)).await;
        sync_queue_from_musickit(port).await;
    }
    poll_playback_state_core(false).await.map(|(st, _)| st)
}

pub async fn poll_playback_state() -> Result<SmtcState, String> {
    let Ok(_lc) = LIFECYCLE_LOCK.try_lock() else {
        return Ok(get_playback_state());
    };
    let my_gen = current_lifecycle_gen();
    let (st, trigger_auto_switch) = poll_playback_state_core(true).await?;
    if trigger_auto_switch && !lifecycle_cancelled(my_gen) {
        let should_switch = {
            let Ok(mut g) = RUNTIME.lock_timeout(
                RUNTIME_LOCK_TIMEOUT,
                "web_am_player::poll_playback_state.auto_switch",
            ) else {
                return Ok(st);
            };
            reap_exited_child_in_runtime(&mut g);
            if g.cdp_port != 0
                && g.launch_mode == WebAmLaunchMode::InteractiveWindow
                && g.auto_hide_on_auth
                && g.authorized
                && g.last_state.status != "Playing"
            {
                g.auto_hide_on_auth = false;
                g.authorized_since = None;
                CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
                true
            } else {
                false
            }
        };
        if should_switch {
            switch_to_background_zero_render_after_login_locked(my_gen).await;
        }
    }
    Ok(st)
}

struct WebAmPollSnapshot {
    state: SmtcState,
    authorized: bool,
    storefront: String,
    user_token: String,
    state_num: i64,
}

/// Minimum reported `currentPlaybackTime` (20ms) required before a MusicKit `Playing`
/// (`state == 2`) poll snapshot is treated as audio-onset calibrated. MusicKit JS often
/// flips `playbackState` to `2` at `pos == 0.0` while Widevine/HLS is still priming;
/// keeping `position_is_calibrated = false` and `sampled_at = None` until `pos > 0.02`
/// prevents false `0:00 -> 0:01` extrapolation followed by snap-back to `0:00`.
const WEB_AM_ONSET_MIN_POS_SEC: f64 = 0.02;

fn parse_web_am_poll_snapshot(parsed: &Value, sampled_at: Instant) -> Option<WebAmPollSnapshot> {
    let ready = parsed.get("ready").and_then(Value::as_bool).unwrap_or(false);
    if !ready {
        return None;
    }

    let authorized = parsed
        .get("authorized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let storefront = parsed
        .get("storefront")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let user_token = parsed
        .get("userToken")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let state_num = parsed.get("state").and_then(Value::as_i64).unwrap_or(0);
    let status = match state_num {
        2 => "Playing",
        3 => "Paused",
        1 | 8 => "Paused",
        _ => "Stopped",
    }
    .to_string();
    let pos = parsed
        .get("pos")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let dur = parsed
        .get("dur")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let vol = parsed
        .get("vol")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let id = parsed
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let title = parsed
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let artist = parsed
        .get("artist")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let album = parsed
        .get("album")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let art_raw = parsed
        .get("artwork")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let artwork_url = if art_raw.starts_with("http://") || art_raw.starts_with("https://") {
        Some(format_artwork_template(art_raw, 600))
    } else {
        None
    };

    let playing_at_startup_zero = state_num == 2 && pos <= WEB_AM_ONSET_MIN_POS_SEC;
    let position_is_calibrated = state_num == 2 && !playing_at_startup_zero;

    let state = SmtcState {
        active: !title.is_empty() || state_num == 2 || state_num == 3,
        app_id: "AMLight.WebAppleMusic".to_string(),
        title,
        artist,
        album,
        status,
        position_sec: pos,
        duration_sec: dur,
        thumbnail_base64: None,
        artwork_url,
        backend_mode: "web-am".to_string(),
        audio_quality: Some(if authorized {
            "AAC 256kbps (网页 MusicKit)".to_string()
        } else {
            "网页试听 (未登录)".to_string()
        }),
        volume: Some(vol),
        agent_pid: None,
        adam_id: if id.is_empty() { None } else { Some(id) },
        stream_specs: None,
        sampled_at: if playing_at_startup_zero {
            None
        } else {
            Some(sampled_at)
        },
        timeline_updated_univ: 0,
        position_is_calibrated,
    };

    Some(WebAmPollSnapshot {
        state,
        authorized,
        storefront,
        user_token,
        state_num,
    })
}

async fn poll_playback_state_core(allow_auto_hide: bool) -> Result<(SmtcState, bool), String> {
    let port = {
        let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::poll_playback_state_core.port",
        ) else {
            return Ok((read_cached_state(), false));
        };
        reap_exited_child_in_runtime(&mut g);
        g.cdp_port
    };
    if port == 0 {
        return Ok((SmtcState::default(), false));
    }

    let js = r#"(() => {
        const mk = window.MusicKit && window.MusicKit.getInstance ? window.MusicKit.getInstance() : null;
        if (!mk) return JSON.stringify({ ready: false });
        const item = mk.nowPlayingItem || null;
        const attrs = item && item.attributes ? item.attributes : {};
        const art = attrs.artwork && attrs.artwork.url ? attrs.artwork.url : (item && item.artworkURL ? item.artworkURL : "");
        const dur = Number(mk.currentPlaybackDuration || 0) || (Number(attrs.durationInMillis || 0) / 1000);
        return JSON.stringify({
            ready: true,
            authorized: !!mk.isAuthorized,
            storefront: String(mk.storefrontId || ""),
            userToken: String(mk.musicUserToken || ""),
            state: Number(mk.playbackState || 0),
            pos: Number(mk.currentPlaybackTime || 0),
            dur: Number(dur || 0),
            vol: typeof mk.volume === 'number' ? mk.volume : 1.0,
            id: item ? String(item.id || (attrs.playParams && attrs.playParams.catalogId) || "") : "",
            title: String(attrs.name || (item && item.title) || ""),
            artist: String(attrs.artistName || (item && item.artistName) || ""),
            album: String(attrs.albumName || (item && item.albumName) || ""),
            artwork: String(art || "")
        });
    })()"#;

    let val = match cdp_eval_on_port(port, js, false).await {
        Ok(v) => v,
        Err(e) => {
            let st_snap = RUNTIME
                .lock_timeout(
                    RUNTIME_LOCK_TIMEOUT,
                    "web_am_player::poll_playback_state_core.err",
                )
                .ok()
                .and_then(|mut g| {
                    if g.cdp_port == port {
                        g.last_error = Some(e.clone());
                        Some(build_status_from_runtime(&g))
                    } else {
                        None
                    }
                });
            if let Some(st) = st_snap {
                update_cached_status(&st);
            }
            return Err(e);
        }
    };
    let sampled_at = Instant::now();
    let raw_str = val.as_str().unwrap_or("{}");
    let parsed: Value = serde_json::from_str(raw_str).unwrap_or(Value::Null);
    let Some(WebAmPollSnapshot {
        state: st,
        authorized,
        storefront: sf,
        user_token: utok,
        state_num,
    }) = parse_web_am_poll_snapshot(&parsed, sampled_at)
    else {
        return Ok((SmtcState::default(), false));
    };

    let mut trigger_auto_switch = false;
    let st_snap = {
        if let Ok(mut g) = RUNTIME.lock_timeout(
            RUNTIME_LOCK_TIMEOUT,
            "web_am_player::poll_playback_state_core.update",
        ) {
            if g.cdp_port != port {
                return Ok((st, false));
            }
            g.ready = true;
            g.authorized = authorized;
            if !sf.is_empty() {
                g.storefront = sf;
            }
            if !utok.is_empty() && utok.len() > 40 {
                g.captured_user_token = Some(utok);
            }
            if g.launch_mode == WebAmLaunchMode::InteractiveWindow && authorized {
                if g.authorized_since.is_none() {
                    g.authorized_since = Some(Instant::now());
                }
            } else {
                g.authorized_since = None;
            }
            if allow_auto_hide
                && should_auto_switch_after_login(
                    g.launch_mode,
                    g.auto_hide_on_auth,
                    authorized,
                    g.authorized_since.map(|t| t.elapsed()),
                    state_num == 2,
                )
            {
                trigger_auto_switch = true;
            }
            g.last_state = st.clone();
            g.last_error = None;
            g.last_poll = Instant::now();
            Some(build_status_from_runtime(&g))
        } else {
            None
        }
    };
    update_cached_state(&st);
    if let Some(status_snap) = st_snap {
        update_cached_status(&status_snap);
    }

    Ok((st, trigger_auto_switch))
}

// ============================================================================
// Persistent Reusable RFC 6455 Local WebSocket CDP Client (Zero TIME_WAIT!)
// ============================================================================

struct CdpSession {
    port: u16,
    ws_url: String,
    reader: tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

static CDP_SESSION: Lazy<tokio::sync::Mutex<Option<CdpSession>>> =
    Lazy::new(|| tokio::sync::Mutex::new(None));

impl CdpSession {
    async fn connect(port: u16, ws_url: String) -> Result<Self, String> {
        let stripped = ws_url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("不支持的 WebSocket 地址: {ws_url}"))?;
        let (host_port, path) = stripped
            .split_once('/')
            .ok_or_else(|| "无效的 CDP WebSocket 路径".to_string())?;

        let mut stream =
            tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(host_port))
                .await
                .map_err(|_| "连接 Edge CDP 超时".to_string())?
                .map_err(|e| format!("连接 Edge CDP 失败: {e}"))?;
        let _ = stream.set_nodelay(true);

        let ws_key = general_purpose::STANDARD.encode(b"amlight-cdp-key!");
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
                tokio::io::AsyncBufReadExt::read_until(&mut reader, b'\n', &mut line),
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
        let hdr_str = String::from_utf8_lossy(&hdr_buf);
        if !hdr_str.contains("101") {
            return Err(format!(
                "CDP 握手被拒绝: {}",
                hdr_str.lines().next().unwrap_or("")
            ));
        }
        Ok(Self {
            port,
            ws_url,
            reader,
            writer,
        })
    }

    async fn call_method(
        &mut self,
        method: &str,
        params: Value,
        timeout_sec: u64,
    ) -> Result<Value, String> {
        let id = CDP_CMD_ID.fetch_add(1, Ordering::Relaxed);
        let msg = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();

        tokio::time::timeout(
            CDP_WRITE_TIMEOUT,
            ws_write_frame(&mut self.writer, 0x81, msg.as_bytes()),
        )
        .await
        .map_err(|_| CDP_WRITE_TIMEOUT_ERR.to_string())??;

        let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!("CDP {method} 执行超时"));
            }
            let frame_txt = tokio::time::timeout(
                rem,
                ws_read_text_with_pong(&mut self.reader, &mut self.writer),
            )
            .await
            .map_err(|_| format!("CDP {method} 响应超时"))??;
            let Ok(resp) = serde_json::from_str::<Value>(&frame_txt) else {
                continue;
            };
            if resp.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err_obj) = resp.get("error") {
                let err_msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                return Err(format!("CDP 方法错误({method}): {err_msg}"));
            }
            return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn eval(&mut self, expression: &str, await_promise: bool) -> Result<Value, String> {
        let timeout_sec = if await_promise { 8 } else { 4 };
        let res = self
            .call_method(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": await_promise
                }),
                timeout_sec,
            )
            .await?;
        if let Some(ex) = res
            .pointer("/exceptionDetails/text")
            .and_then(Value::as_str)
        {
            return Err(format!("MusicKit 异常: {ex}"));
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }
}

async fn cdp_call_on_port(
    port: u16,
    method: &str,
    params: Value,
    timeout_sec: u64,
) -> Result<Value, String> {
    let mut guard = CDP_SESSION.lock().await;
    if let Some(ref mut sess) = *guard {
        if sess.port == port {
            match sess.call_method(method, params.clone(), timeout_sec).await {
                Ok(v) => return Ok(v),
                Err(e) if e.starts_with("CDP 方法错误(") => return Err(e),
                Err(e) => {
                    *guard = None;
                    if e == CDP_WRITE_TIMEOUT_ERR {
                        return Err(e);
                    }
                }
            }
        } else {
            *guard = None;
        }
    }

    let ws_url = find_am_tab_ws_url(port).await?;
    if let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::cdp_call_on_port")
    {
        g.last_ws_url = Some(ws_url.clone());
    }
    let mut sess = CdpSession::connect(port, ws_url).await?;
    match sess.call_method(method, params, timeout_sec).await {
        Ok(v) => {
            *guard = Some(sess);
            Ok(v)
        }
        Err(e) => {
            if e.starts_with("CDP 方法错误(") {
                *guard = Some(sess);
            } else {
                *guard = None;
            }
            Err(e)
        }
    }
}

/// Evaluates JS on the cached persistent CDP WebSocket for `port`, avoiding per-poll `/json` +
/// TCP/WebSocket handshakes (~333 TIME_WAIT sockets/min). Auto-reconnects transparently on drop.
async fn cdp_eval_on_port(
    port: u16,
    expression: &str,
    await_promise: bool,
) -> Result<Value, String> {
    let mut guard = CDP_SESSION.lock().await;
    if let Some(ref mut sess) = *guard {
        if sess.port == port {
            match sess.eval(expression, await_promise).await {
                Ok(v) => return Ok(v),
                Err(e) if e.starts_with("MusicKit 异常:") => return Err(e),
                Err(e) => {
                    *guard = None;
                    if e == CDP_WRITE_TIMEOUT_ERR {
                        return Err(e);
                    }
                }
            }
        } else {
            *guard = None;
        }
    }

    let ws_url = find_am_tab_ws_url(port).await?;
    if let Ok(mut g) = RUNTIME.lock_timeout(RUNTIME_LOCK_TIMEOUT, "web_am_player::cdp_eval_on_port")
    {
        g.last_ws_url = Some(ws_url.clone());
    }
    let mut sess = CdpSession::connect(port, ws_url).await?;
    match sess.eval(expression, await_promise).await {
        Ok(v) => {
            *guard = Some(sess);
            Ok(v)
        }
        Err(e) => {
            if e.starts_with("MusicKit 异常:") {
                *guard = Some(sess);
            } else {
                *guard = None;
            }
            Err(e)
        }
    }
}

/// Persistent reusable CDP WebSocket eval directly against a known `ws://` endpoint (auto-reconnects
/// on broken pipe/EOF). Also used by offline unit tests to verify single-socket connection reuse!
pub async fn cdp_eval_reused_url(
    ws_url: &str,
    expression: &str,
    await_promise: bool,
) -> Result<Value, String> {
    let mut guard = CDP_SESSION.lock().await;
    if let Some(ref mut sess) = *guard {
        if sess.ws_url == ws_url {
            match sess.eval(expression, await_promise).await {
                Ok(v) => return Ok(v),
                Err(e) if e.starts_with("MusicKit 异常:") => return Err(e),
                Err(e) => {
                    *guard = None;
                    if e == CDP_WRITE_TIMEOUT_ERR {
                        return Err(e);
                    }
                }
            }
        } else {
            *guard = None;
        }
    }

    let mut sess = CdpSession::connect(0, ws_url.to_string()).await?;
    match sess.eval(expression, await_promise).await {
        Ok(v) => {
            *guard = Some(sess);
            Ok(v)
        }
        Err(e) => {
            if e.starts_with("MusicKit 异常:") {
                *guard = Some(sess);
            } else {
                *guard = None;
            }
            Err(e)
        }
    }
}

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

async fn ws_read_text_with_pong<R, W>(reader: &mut R, writer: &mut W) -> Result<String, String>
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
            .map_err(|e| format!("CDP 读取帧头失败: {e}"))?;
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
        let mut buf = vec![0u8; (len as usize).min(4 * 1024 * 1024)];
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
                // RFC 6455 Ping -> reply with Pong so persistent connections stay alive
                ws_write_frame(writer, 0x8A, &buf).await?;
                continue;
            }
            0xA => continue, // Pong
            _ => {
                acc.extend_from_slice(&buf);
                if fin {
                    return Ok(String::from_utf8_lossy(&acc).to_string());
                }
            }
        }
    }
}

/// Sends a synchronous, bounded-timeout CDP `Browser.close` over raw local loopback TCP so
/// Edge flushes Apple ID SQLite cookies & Widevine state to `web_am_profile` before exiting.
/// Returns `true` ONLY when TCP connect, WebSocket `101` handshake, and `Browser.close` frame
/// write + flush all succeeded.
fn try_send_cdp_browser_close_sync(port: u16, fallback_ws_url: Option<&str>) -> bool {
    let ws_url = fetch_browser_ws_url_sync(port).or_else(|| fallback_ws_url.map(str::to_string));
    let Some(ws) = ws_url else {
        return false;
    };
    let Some(stripped) = ws.strip_prefix("ws://") else {
        return false;
    };
    let Some((host_port, path)) = stripped.split_once('/') else {
        return false;
    };
    let Ok(addr) = host_port.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = StdTcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));

    let ws_key = general_purpose::STANDARD.encode(b"amlight-am-quit!");
    let req = format!(
        "GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut hdr_buf = [0u8; 1024];
    let n = stream.read(&mut hdr_buf).unwrap_or(0);
    if n == 0 || !String::from_utf8_lossy(&hdr_buf[..n]).contains("101") {
        return false;
    }
    let close_cmd = r#"{"id":999999,"method":"Browser.close","params":{}}"#;
    let frame = build_masked_ws_frame(0x81, close_cmd.as_bytes());
    stream.write_all(&frame).is_ok() && stream.flush().is_ok()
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
    let _ = stream.read_to_end(&mut resp);
    let txt = String::from_utf8_lossy(&resp);
    let (_, body) = txt.split_once("\r\n\r\n")?;
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Wildcard matcher modeling Chromium CDP `Network.setBlockedURLs` glob patterns (`*` and `?`).
    fn cdp_url_pattern_matches(pattern: &str, url: &str) -> bool {
        let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
        let s: Vec<char> = url.to_ascii_lowercase().chars().collect();
        let (mut pi, mut si) = (0usize, 0usize);
        let (mut star_pi, mut star_si) = (None, 0usize);
        while si < s.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
                pi += 1;
                si += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star_pi = Some(pi);
                star_si = si;
                pi += 1;
            } else if let Some(sp) = star_pi {
                pi = sp + 1;
                star_si += 1;
                si = star_si;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }

    #[test]
    fn build_edge_launch_args_for_mode_covers_zero_render_interactive_and_fallback() {
        let profile = PathBuf::from(r"C:\Temp\AMLight\web_am_profile");
        let start_url = "https://music.apple.com/cn/home";

        let bg = build_edge_launch_args_for_mode(
            &profile,
            9333,
            start_url,
            WebAmLaunchMode::BackgroundZeroRender,
        );
        assert!(bg.iter().any(|a| a == "--headless=new"));
        assert!(bg.iter().any(|a| a == "--disable-gpu"));
        assert!(bg.iter().any(|a| a == "--renderer-process-limit=1"));
        assert!(bg.iter().any(|a| a == "--window-size=320,240"));
        assert!(bg.iter().any(|a| a == "about:blank"));
        assert!(!bg.iter().any(|a| a.contains("music.apple.com")));
        assert!(bg.iter().any(|a| a == "--disk-cache-size=104857600"));
        assert!(bg.iter().any(|a| a == "--media-cache-size=104857600"));
        assert!(!bg.iter().any(|a| a.contains("--disable-component-update")));
        assert!(bg.iter().any(|a| a.contains("msEdgeSidebarV2")));

        let inter = build_edge_launch_args_for_mode(
            &profile,
            9333,
            start_url,
            WebAmLaunchMode::InteractiveWindow,
        );
        assert!(!inter.iter().any(|a| a == "--headless=new"));
        assert!(!inter.iter().any(|a| a == "--disable-gpu"));
        assert!(inter.iter().any(|a| *a == format!("--app={start_url}")));
        assert!(inter.iter().any(|a| a == "--window-size=980,700"));
        assert!(!inter.iter().any(|a| a.contains("--window-position")));

        let fb = build_edge_launch_args_for_mode(
            &profile,
            9333,
            start_url,
            WebAmLaunchMode::FallbackHiddenWindow,
        );
        assert!(!fb.iter().any(|a| a == "--headless=new"));
        assert!(!fb.iter().any(|a| a == "--disable-gpu"));
        assert!(fb.iter().any(|a| a == "--app=about:blank"));
        assert!(fb.iter().any(|a| a == "--window-position=-2400,-2400"));
        assert!(fb.iter().any(|a| a == "--window-size=320,240"));
        assert!(fb.iter().any(|a| a == "--renderer-process-limit=1"));

        // Delegation helper must match BackgroundZeroRender (false) and InteractiveWindow (true)
        assert_eq!(build_edge_launch_args(&profile, 9333, start_url, false), bg);
        assert_eq!(build_edge_launch_args(&profile, 9333, start_url, true), inter);
    }

    #[test]
    fn zero_render_blocked_urls_never_block_audio_streams_or_js() {
        let must_allow = [
            "https://aod.itunes.apple.com/itunes-assets/Music211/v4/aa/bb/cc/audio_seg_001.mp4?token=abc",
            "https://aod-ssl.itunes.apple.com/itunes-assets/Music/v4/11/22/seg_002.m4s",
            "https://audio-ssl.itunes.apple.com/itunes-assets/AudioPreview/v4/demo.m4a",
            "https://aod.itunes.apple.com/itunes-assets/Music/v4/stream/playlist.m3u8",
            "https://audio.itunes.apple.com/stream/chunk.aac",
            "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/webPlayback",
            "https://js-cdn.music.apple.com/musickit/v3/musickit.js",
            "https://music.apple.com/assets/index-abcdef.js",
            "https://amp-api.music.apple.com/v1/catalog/cn/songs/1440857781",
            "https://amp-api.music.apple.com/v1/me/library/playlists",
        ];
        for url in must_allow {
            for pat in ZERO_RENDER_BLOCKED_URLS {
                assert!(
                    !cdp_url_pattern_matches(pat, url),
                    "AUDIO/JS SAFETY VIOLATION: pattern '{pat}' must NEVER block '{url}'"
                );
            }
        }

        let must_block = [
            "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/11/22/600x600bb.jpg",
            "https://music.apple.com/assets/hero.jpeg?w=1200",
            "https://music.apple.com/assets/badge.png",
            "https://is1-ssl.mzstatic.com/image/thumb/Features/600x600.webp",
            "https://music.apple.com/assets/cover.avif",
            "https://music.apple.com/assets/spinner.gif",
            "https://music.apple.com/favicon.ico",
            "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/cover/1000x1000",
            "https://mvod.itunes.apple.com/itunes-assets/HLSVideo/motion.m3u8",
            "https://video-ssl.itunes.apple.com/itunes-assets/Video/clip.m4v",
            "https://music.apple.com/media/trailer.mov",
            "https://music.apple.com/assets/SFPro.woff2",
            "https://music.apple.com/assets/SFPro.ttf",
            "https://music.apple.com/assets/SFPro.otf",
            "https://music.apple.com/assets/app-12345.css",
            "https://amp-api.music.apple.com/v1/editorial/cn/multiplex?l=zh-Hans-CN",
        ];
        for url in must_block {
            assert!(
                ZERO_RENDER_BLOCKED_URLS
                    .iter()
                    .any(|pat| cdp_url_pattern_matches(pat, url)),
                "expected visual/non-audio asset '{url}' to be blocked by ZERO_RENDER_BLOCKED_URLS"
            );
        }
    }

    #[test]
    fn should_auto_switch_after_login_respects_arm_delay_and_playback_state() {
        let d_short = Some(Duration::from_millis(1499));
        let d_exact = Some(Duration::from_millis(1500));
        let d_long = Some(Duration::from_secs(3));

        // Ready to switch ONLY when InteractiveWindow + armed + authorized + >=1500ms + not playing
        assert!(should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            true,
            d_exact,
            false
        ));
        assert!(should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            true,
            d_long,
            false
        ));

        // Must NOT switch if delay < 1500ms or None
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            true,
            d_short,
            false
        ));
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            true,
            None,
            false
        ));

        // Must NOT switch if not armed, not authorized, currently playing, or not InteractiveWindow
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            false,
            true,
            d_long,
            false
        ));
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            false,
            d_long,
            false
        ));
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::InteractiveWindow,
            true,
            true,
            d_long,
            true
        ));
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::BackgroundZeroRender,
            true,
            true,
            d_long,
            false
        ));
        assert!(!should_auto_switch_after_login(
            WebAmLaunchMode::FallbackHiddenWindow,
            true,
            true,
            d_long,
            false
        ));
    }

    #[test]
    fn status_eq_and_fingerprint_detect_zero_render_background_transition() {
        let mut a = WebAmStatus {
            running: true,
            ready: true,
            authorized: true,
            window_visible: false,
            zero_render_background: false,
            storefront: "cn".to_string(),
            status_text: "same".to_string(),
        };
        let b = WebAmStatus {
            zero_render_background: true,
            ..a.clone()
        };
        assert!(!status_eq(&a, &b));
        assert_ne!(status_fingerprint(&a), status_fingerprint(&b));

        a.zero_render_background = true;
        assert!(status_eq(&a, &b));
        assert_eq!(status_fingerprint(&a), status_fingerprint(&b));
    }

    #[test]
    fn win32_job_object_and_process_entry_abi_layouts_are_exact() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<JobObjectBasicLimitInformation>(), 64);
            assert_eq!(std::mem::size_of::<IoCounters>(), 48);
            assert_eq!(std::mem::size_of::<JobObjectExtendedLimitInformation>(), 144);
            assert_eq!(std::mem::size_of::<ProcessEntry32W>(), 568);
            assert_eq!(std::mem::size_of::<UnicodeString>(), 16);
        }
        assert_ne!(*WEB_AM_JOB_OBJECT, 0, "Win32 Job Object must initialize cleanly");
        let self_tree = collect_process_tree_pids(std::process::id());
        assert!(self_tree.contains(&std::process::id()));
        assert!(collect_process_tree_pids(0).is_empty());
    }

    fn make_test_track(id: &str, catalog_id: Option<&str>) -> AgentTrackInput {
        AgentTrackInput {
            id: id.to_string(),
            catalog_id: catalog_id.map(str::to_string),
            ..AgentTrackInput::default()
        }
    }

    #[test]
    fn build_resume_queue_plan_prefers_current_adam_id_and_handles_container_or_skip_back() {
        let queue = vec![
            make_test_track("1001", None),
            make_test_track("1002", None),
            make_test_track("i.lib3", Some("1003")),
        ];

        // Skipping backward from queue_index == 2 to track "1001" (index 0):
        // exact adam_id match at index 0 must NEVER be overwritten by orig_i == 2!
        let (ids, target_idx, clear_stale) = build_resume_queue_plan(&queue, 2, "1001");
        assert_eq!(ids, vec!["1001", "1002", "1003"]);
        assert_eq!(target_idx, 0);
        assert!(!clear_stale);

        // Matching catalog_id at index 2 works cleanly too.
        let (ids_c, target_idx_c, clear_stale_c) = build_resume_queue_plan(&queue, 0, "1003");
        assert_eq!(ids_c, vec!["1001", "1002", "1003"]);
        assert_eq!(target_idx_c, 2);
        assert!(!clear_stale_c);

        // Track from play_container or clicked directly in the web UI (not in stale queue):
        // must resume [current_adam_id] at index 0 and flag clear_stale_queue == true.
        let (ids_ext, target_idx_ext, clear_stale_ext) =
            build_resume_queue_plan(&queue, 1, "999999");
        assert_eq!(ids_ext, vec!["999999"]);
        assert_eq!(target_idx_ext, 0);
        assert!(clear_stale_ext);

        // Empty current_adam_id falls back cleanly to queue_index.
        let (ids_fb, target_idx_fb, clear_stale_fb) = build_resume_queue_plan(&queue, 2, "");
        assert_eq!(ids_fb, vec!["1001", "1002", "1003"]);
        assert_eq!(target_idx_fb, 2);
        assert!(!clear_stale_fb);

        // Empty queue + empty current_adam_id -> empty plan, no stale clear needed.
        let (ids_empty, target_idx_empty, clear_stale_empty) =
            build_resume_queue_plan(&[], 0, "");
        assert!(ids_empty.is_empty());
        assert_eq!(target_idx_empty, 0);
        assert!(!clear_stale_empty);
    }

    #[test]
    fn fallback_hidden_window_show_transitions_to_interactive_mode_decision() {
        // Both BackgroundZeroRender AND FallbackHiddenWindow must relaunch as InteractiveWindow
        // when toggled visible (never merely unhiding a blank DOM-pruned window).
        assert!(should_relaunch_as_interactive(
            WebAmLaunchMode::BackgroundZeroRender,
            true
        ));
        assert!(should_relaunch_as_interactive(
            WebAmLaunchMode::FallbackHiddenWindow,
            true
        ));
        // Already interactive -> no relaunch needed.
        assert!(!should_relaunch_as_interactive(
            WebAmLaunchMode::InteractiveWindow,
            true
        ));
        // Hiding -> never relaunches as interactive.
        assert!(!should_relaunch_as_interactive(
            WebAmLaunchMode::BackgroundZeroRender,
            false
        ));
        assert!(!should_relaunch_as_interactive(
            WebAmLaunchMode::FallbackHiddenWindow,
            false
        ));
        assert!(!should_relaunch_as_interactive(
            WebAmLaunchMode::InteractiveWindow,
            false
        ));
    }

    #[test]
    fn lifecycle_gen_cancels_inflight_start_check() {
        let gen_before = current_lifecycle_gen();
        assert!(!is_lifecycle_gen_cancelled(gen_before, gen_before));

        // Transient `!tab_ready` (widevine_probe_failed = false): may retry fallback once,
        // but MUST NOT permanently latch `bg_widevine_failed = true`.
        assert!(should_retry_fallback_window(
            WebAmLaunchMode::BackgroundZeroRender,
            false,
            gen_before,
            gen_before
        ));
        assert!(!should_latch_widevine_fallback(
            WebAmLaunchMode::BackgroundZeroRender,
            false,
            false,
            gen_before,
            gen_before
        ));

        // Explicit Widevine EME probe failure latches ONLY on BackgroundZeroRender + first try.
        assert!(should_latch_widevine_fallback(
            WebAmLaunchMode::BackgroundZeroRender,
            false,
            true,
            gen_before,
            gen_before
        ));
        assert!(!should_latch_widevine_fallback(
            WebAmLaunchMode::BackgroundZeroRender,
            true,
            true,
            gen_before,
            gen_before
        ));
        assert!(!should_latch_widevine_fallback(
            WebAmLaunchMode::FallbackHiddenWindow,
            false,
            true,
            gen_before,
            gen_before
        ));

        // Bumping LIFECYCLE_GEN (as done at the start of shutdown()/shutdown_async())
        // immediately marks in-flight start cancelled and forbids retrying/latching fallback.
        let gen_after = bump_lifecycle_gen();
        assert!(gen_after > gen_before);
        assert!(is_lifecycle_gen_cancelled(gen_before, gen_after));
        assert!(lifecycle_cancelled(gen_before));
        assert!(!should_retry_fallback_window(
            WebAmLaunchMode::BackgroundZeroRender,
            false,
            gen_before,
            gen_after
        ));
        assert!(!should_latch_widevine_fallback(
            WebAmLaunchMode::BackgroundZeroRender,
            false,
            true,
            gen_before,
            gen_after
        ));
    }

    #[test]
    fn cmdline_matches_profile_is_exact_case_insensitive_and_slash_normalized() {
        let profile = PathBuf::from(r"C:\Users\Alice\AppData\Local\AMLight\web_am_profile");
        let profile_trailing =
            PathBuf::from(r"c:/users/alice/appdata/local/amlight/web_am_profile/");
        let profile_spaces =
            PathBuf::from(r"C:\Users\John Doe\AppData\Local\AMLight\web_am_profile");

        // Unquoted, quoted value, whole-arg quoted, mixed case, forward slashes, end-of-string, trailing slash
        assert!(cmdline_matches_profile(
            r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --headless=new --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile --remote-debugging-port=63312"#,
            &profile
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --USER-DATA-DIR="c:/users/ALICE/AppData/Local/AMLight/web_am_profile" --no-first-run"#,
            &profile_trailing
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe "--user-data-dir=C:\Users\John Doe\AppData\Local\AMLight\web_am_profile" --remote-debugging-port=63312"#,
            &profile_spaces
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\John Doe\AppData\Local\AMLight\web_am_profile""#,
            &profile_spaces
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\"#,
            &profile
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\ --no-first-run"#,
            &profile
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\Alice\AppData\Local\AMLight\web_am_profile\""#,
            &profile
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe "--user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\""#,
            &profile
        ));
        assert!(cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile"#,
            &profile
        ));

        // Must reject user's personal Edge profile
        assert!(!cmdline_matches_profile(
            r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --profile-directory=Default"#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --user-data-dir="C:\Users\Alice\AppData\Local\Microsoft\Edge\User Data""#,
            &profile
        ));

        // Must reject prefix collisions, quoted space-suffixed siblings, and subdirectories
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile_2 --remote-debugging-port=63312"#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\Alice\AppData\Local\AMLight\web_am_profile_other""#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\Alice\AppData\Local\AMLight\web_am_profile 2""#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe "--user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile 2""#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\Alice\AppData\Local\AMLight\web_am_profile\other""#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe "--user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\other""#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\other"#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile\other --no-first-run"#,
            &profile
        ));

        // Must reject commands without `--user-data-dir=` or where another flag mentions the path
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --app=file:///C:/Users/Alice/AppData/Local/AMLight/web_am_profile"#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir="C:\Users\Alice\Edge" --open=C:\Users\Alice\AppData\Local\AMLight\web_am_profile"#,
            &profile
        ));
        assert!(!cmdline_matches_profile(
            r#"msedge.exe --user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile"#,
            Path::new("")
        ));
    }

    #[test]
    fn parse_remote_debugging_port_and_browser_root_cmdline() {
        let real_edge_root = concat!(
            r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" "#,
            r#"--headless=new "#,
            r#"--user-data-dir=C:\Users\Alice\AppData\Local\AMLight\web_am_profile "#,
            r#"--remote-debugging-port=63312 "#,
            r#"--edge-skip-compat-layer-relaunch "#,
            r#"about:blank"#
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(real_edge_root),
            Some(63312)
        );
        assert!(is_chromium_browser_root_cmdline(real_edge_root));

        // Quoted flag variants
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --remote-debugging-port="9222" about:blank"#
            ),
            Some(9222)
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe "--remote-debugging-port=9229""#
            ),
            Some(9229)
        );

        // Invalid / zero / missing / malformed port values
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --remote-debugging-port=0 about:blank"#
            ),
            None
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --remote-debugging-port=abc about:blank"#
            ),
            None
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --remote-debugging-port=99999 about:blank"#
            ),
            None
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --remote-debugging-port=63312x about:blank"#
            ),
            None
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --user-data-dir=C:\Temp\web_am_profile about:blank"#
            ),
            None
        );
        assert_eq!(
            parse_remote_debugging_port_from_cmdline(
                r#"msedge.exe --x-remote-debugging-port=63312 about:blank"#
            ),
            None
        );

        // Chromium child process types must NOT be treated as browser roots
        assert!(!is_chromium_browser_root_cmdline(
            r#"msedge.exe --type=renderer --user-data-dir=C:\Temp\web_am_profile"#
        ));
        assert!(!is_chromium_browser_root_cmdline(
            r#"msedge.exe --type=gpu-process --user-data-dir=C:\Temp\web_am_profile"#
        ));
        assert!(!is_chromium_browser_root_cmdline(
            r#"msedge.exe --TYPE=utility --utility-sub-type=network.mojom.NetworkService"#
        ));
    }

    #[test]
    fn query_process_command_line_reads_current_process_safely() {
        let self_pid = std::process::id();
        let cmd = query_process_command_line(self_pid)
            .expect("NtQueryInformationProcess(60) must read current process command line");
        assert!(
            !cmd.trim().is_empty(),
            "current process command line must be non-empty"
        );
        assert!(query_process_command_line_handle(std::ptr::null_mut()).is_none());
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self_pid) };
        assert!(!handle.is_null());
        let h = WinHandle(handle);
        assert_eq!(query_process_command_line_handle(h.0).as_deref(), Some(cmd.as_str()));
        assert!(query_process_command_line(0).is_none());
        assert!(is_process_alive(self_pid));
        assert!(!is_process_alive(0));
    }

    #[test]
    fn reap_exited_child_skips_while_starting_in_progress() {
        let mut child = Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived cmd.exe");
        let dead_pid = child.id();
        let mut exited = false;
        for _ in 0..100 {
            if child.try_wait().ok().flatten().is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(exited, "helper child process must exit cleanly");

        let prev_active = WEB_AM_ACTIVE.swap(true, Ordering::AcqRel);
        let mut rt = WebAmRuntime {
            child: Some(child),
            child_pid: Some(dead_pid),
            cdp_port: 61234,
            starting_in_progress: true,
            ..WebAmRuntime::default()
        };

        // While starting_in_progress == true, exited launcher Child must NOT be reaped.
        assert!(!reap_exited_child_in_runtime(&mut rt));
        assert_eq!(rt.cdp_port, 61234);
        assert!(rt.child.is_some());
        assert_eq!(rt.child_pid, Some(dead_pid));
        assert!(WEB_AM_ACTIVE.load(Ordering::Acquire));

        // Even after launcher Child is cleared, dead PID must NOT be reaped while starting.
        rt.child = None;
        assert!(!reap_exited_child_in_runtime(&mut rt));
        assert_eq!(rt.cdp_port, 61234);
        assert_eq!(rt.child_pid, Some(dead_pid));
        assert!(WEB_AM_ACTIVE.load(Ordering::Acquire));

        // Once starting_in_progress == false, dead PID is reaped cleanly.
        rt.starting_in_progress = false;
        assert!(reap_exited_child_in_runtime(&mut rt));
        assert_eq!(rt.cdp_port, 0);
        assert!(rt.child_pid.is_none());
        assert!(!WEB_AM_ACTIVE.load(Ordering::Acquire));

        // Verify StartingGuard RAII drop always resets RUNTIME.starting_in_progress.
        {
            let _guard = {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::starting_guard.set")
                    .unwrap();
                g.starting_in_progress = true;
                StartingGuard
            };
        }
        assert!(
            !RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::starting_guard.check")
                .unwrap()
                .starting_in_progress
        );

        WEB_AM_ACTIVE.store(prev_active, Ordering::Release);
    }

    #[test]
    fn try_send_cdp_browser_close_sync_reports_accurate_delivery() {
        // Missing/unreachable target must return false so close_child_gracefully_blocking sweeps.
        assert!(!try_send_cdp_browser_close_sync(0, None));
        let unbound_port = allocate_local_port().expect("ephemeral port");
        let unbound_ws = format!("ws://127.0.0.1:{unbound_port}/devtools/browser/test");
        assert!(!try_send_cdp_browser_close_sync(
            unbound_port,
            Some(&unbound_ws)
        ));

        // Mock WebSocket endpoint that completes HTTP 101 handshake and receives Browser.close.
        let listener = TcpListener::bind("127.0.0.1:0").expect("mock cdp listener");
        let port = listener.local_addr().expect("local_addr").port();
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/mock");
        let server = std::thread::spawn(move || {
            // 1st connection: /json/version probe (reject/close so fallback_ws_url is exercised)
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
            }
            // 2nd connection: WebSocket upgrade + Browser.close masked frame
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                );
                let _ = s.flush();
                let mut frame = [0u8; 256];
                let n = s.read(&mut frame).unwrap_or(0);
                n > 0
            } else {
                false
            }
        });

        assert!(try_send_cdp_browser_close_sync(port, Some(&ws_url)));
        assert!(
            server.join().expect("mock server thread"),
            "mock CDP endpoint must receive Browser.close WebSocket frame"
        );
    }

    #[test]
    fn poll_playback_state_skips_cleanly_while_lifecycle_lock_held_and_preserves_auto_hide() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let guard = LIFECYCLE_LOCK.lock().await;
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::poll_skip.setup")
                    .unwrap();
                g.cdp_port = 1; // intentionally invalid unbound port: must NOT be probed!
                g.launch_mode = WebAmLaunchMode::InteractiveWindow;
                g.auto_hide_on_auth = true;
                g.authorized = true;
                g.last_error = None;
                g.last_state = SmtcState {
                    title: "Cached Track".to_string(),
                    status: "Paused".to_string(),
                    ..SmtcState::default()
                };
            }

            let res = poll_playback_state().await.expect("must not hit unbound port");
            assert_eq!(res.title, "Cached Track");
            {
                let mut g = RUNTIME
                    .lock_timeout(Duration::from_secs(2), "test::poll_skip.verify")
                    .unwrap();
                assert!(
                    g.auto_hide_on_auth,
                    "auto_hide_on_auth must remain armed when LIFECYCLE_LOCK is busy"
                );
                assert!(
                    g.last_error.is_none(),
                    "must not flash CDP connection error while lifecycle transition holds lock"
                );
                // Clean up test state
                g.cdp_port = 0;
                g.auto_hide_on_auth = false;
                g.authorized = false;
                g.last_state = SmtcState::default();
            }
            drop(guard);
        });
    }

    #[test]
    fn control_js_guards_null_musickit_and_empty_queue() {
        for act in ["play", "pause", "toggle", "next", "prev", "seek", "volume"] {
            let js = build_control_js(act, Some(0.5)).expect("valid finite control js");
            assert!(
                js.contains("window.MusicKit && window.MusicKit.getInstance && window.MusicKit.getInstance()"),
                "action '{act}' must safely null-check MusicKit.getInstance()"
            );
            assert!(
                js.contains("return 'NO_MK'"),
                "action '{act}' must return 'NO_MK' when MusicKit is unavailable"
            );
        }
        for queue_act in ["play", "next", "prev", "toggle", "seek"] {
            let js = build_control_js(queue_act, Some(12.0)).expect("valid queue control js");
            assert!(
                js.contains("if (!mk.queue || mk.queue.isEmpty) return 'EMPTY'"),
                "action '{queue_act}' must guard empty MusicKit queue to avoid 8s promise hangs"
            );
        }
    }

    #[test]
    fn control_rejects_non_finite_seek_and_volume_without_mutating_saved_volume() {
        let prev_vol = get_saved_volume();
        set_saved_volume(0.42);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");

        for act in ["seek", "volume"] {
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let js_err = build_control_js(act, Some(bad))
                    .expect_err("build_control_js must reject non-finite values");
                assert_eq!(js_err, "无效的数值参数");

                let ctrl_err = rt
                    .block_on(control(act, Some(bad)))
                    .expect_err("control must reject non-finite values");
                assert_eq!(ctrl_err, "无效的数值参数");
            }
        }
        assert!(
            (get_saved_volume() - 0.42).abs() < 1e-5,
            "saved volume must not be mutated when non-finite value is rejected"
        );
        set_saved_volume(prev_vol);
    }

    #[test]
    fn hot_ui_reads_use_try_lock_with_cached_fallback_without_blocking() {
        let seeded_state = SmtcState {
            title: "Fallback Song".to_string(),
            status: "Playing".to_string(),
            ..SmtcState::default()
        };
        let seeded_track = make_test_track("1440857781", None);
        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::hot_reads.seed")
                .unwrap();
            g.last_state = seeded_state.clone();
            g.queue = vec![seeded_track.clone()];
            g.cdp_port = 9222;
            g.ready = true;
            g.launch_mode = WebAmLaunchMode::InteractiveWindow;
            g.auto_hide_on_auth = true;
        }
        // Populate snapshot caches via uncontended hot reads
        assert_eq!(get_playback_state().title, "Fallback Song");
        assert_eq!(get_queue_tracks().len(), 1);
        assert!(get_status().running);
        assert!(has_pending_login_auto_hide());

        // Hold RUNTIME on another thread and verify hot UI reads return immediately from cache!
        let (locked_tx, locked_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let holder = std::thread::spawn(move || {
            let _g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::hot_reads.holder")
                .unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let started = Instant::now();
        assert_eq!(get_playback_state().title, "Fallback Song");
        assert_eq!(get_queue_tracks().len(), 1);
        assert!(get_status().running);
        assert!(take_status_if_changed().is_none());
        assert!(has_pending_login_auto_hide());
        assert!(
            started.elapsed() < Duration::from_millis(80),
            "UI hot reads must never block while RUNTIME is contended"
        );

        let _ = release_tx.send(());
        holder.join().unwrap();

        // Clean up test state
        {
            let mut g = RUNTIME
                .lock_timeout(Duration::from_secs(2), "test::hot_reads.cleanup")
                .unwrap();
            *g = WebAmRuntime::default();
        }
        update_cached_state(&SmtcState::default());
        update_cached_status(&WebAmStatus::default());
        update_cached_queue(&[]);
        CACHED_PENDING_AUTO_HIDE.store(false, Ordering::Release);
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
    fn control_js_resumes_after_skip_seek_and_pauses_while_buffering() {
        let pause_js = build_control_js("pause", None).expect("pause js");
        assert!(
            pause_js.contains("mk.playbackState === 1 || mk.playbackState === 2 || mk.playbackState === 8"),
            "pause must pause during loading/playing/waiting states: {pause_js}"
        );

        let toggle_js = build_control_js("toggle", None).expect("toggle js");
        assert!(
            toggle_js.contains("mk.playbackState === 1 || mk.playbackState === 2 || mk.playbackState === 8"),
            "toggle must pause during loading/playing/waiting states: {toggle_js}"
        );

        for act in ["next", "prev", "previous"] {
            let js = build_control_js(act, None).expect("skip js");
            assert!(
                js.contains("if (mk.playbackState !== 2) await mk.play();"),
                "action '{act}' must resume playback after skip when not Playing: {js}"
            );
        }

        let seek_js = build_control_js("seek", Some(42.5)).expect("seek js");
        let capture_pos = seek_js
            .find("const wasPlaying = mk.playbackState === 2 || mk.playbackState === 1 || mk.playbackState === 8;")
            .expect("seek must capture wasPlaying before seekToTime");
        let seek_pos = seek_js
            .find("await mk.seekToTime(42.500);")
            .expect("seek must call seekToTime");
        let resume_pos = seek_js
            .find("if (wasPlaying && mk.playbackState !== 2) await mk.play();")
            .expect("seek must resume playback if wasPlaying");
        assert!(capture_pos < seek_pos && seek_pos < resume_pos);
    }

    #[test]
    fn poll_snapshot_marks_calibrated_only_when_playing_and_sets_sampled_at() {
        let ts = Instant::now();
        for (mk_state, expected_cal, expected_status) in [
            (2, true, "Playing"),
            (1, false, "Paused"),
            (8, false, "Paused"),
            (3, false, "Paused"),
            (9, false, "Stopped"),
        ] {
            let payload = serde_json::json!({
                "ready": true,
                "authorized": true,
                "storefront": "us",
                "userToken": "",
                "state": mk_state,
                "pos": 45.25,
                "dur": 210.0,
                "vol": 0.8,
                "id": "1440857781",
                "title": "Song",
                "artist": "Artist",
                "album": "Album",
                "artwork": ""
            });
            let snap = parse_web_am_poll_snapshot(&payload, ts).expect("ready snapshot");
            assert_eq!(snap.state.status, expected_status);
            assert_eq!(snap.state.sampled_at, Some(ts));
            assert_eq!(
                snap.state.position_is_calibrated, expected_cal,
                "mk_state={mk_state} must have position_is_calibrated={expected_cal}"
            );
        }
    }

    #[test]
    fn playing_at_zero_holds_uncalibrated_without_sampled_at_until_audio_advances() {
        let ts = Instant::now();
        for startup_pos in [0.0, 0.01, 0.02] {
            let payload = serde_json::json!({
                "ready": true,
                "authorized": true,
                "storefront": "us",
                "userToken": "",
                "state": 2,
                "pos": startup_pos,
                "dur": 210.0,
                "vol": 0.8,
                "id": "1440857781",
                "title": "Song",
                "artist": "Artist",
                "album": "Album",
                "artwork": ""
            });
            let snap = parse_web_am_poll_snapshot(&payload, ts).expect("ready snapshot");
            assert_eq!(snap.state.status, "Playing");
            assert!(
                !snap.state.position_is_calibrated,
                "Playing at startup pos={startup_pos} must stay uncalibrated until > 0.02s"
            );
            assert_eq!(
                snap.state.sampled_at, None,
                "Playing at startup pos={startup_pos} must emit sampled_at=None to block false 0:00->0:01 drift"
            );
        }

        // Once MusicKit advances past 20ms, snapshot becomes calibrated with sampled_at=Some(ts).
        let advancing_payload = serde_json::json!({
            "ready": true,
            "authorized": true,
            "storefront": "us",
            "userToken": "",
            "state": 2,
            "pos": 0.08,
            "dur": 210.0,
            "vol": 0.8,
            "id": "1440857781",
            "title": "Song",
            "artist": "Artist",
            "album": "Album",
            "artwork": ""
        });
        let snap_live = parse_web_am_poll_snapshot(&advancing_payload, ts).expect("advancing snap");
        assert_eq!(snap_live.state.status, "Playing");
        assert!(snap_live.state.position_is_calibrated);
        assert_eq!(snap_live.state.sampled_at, Some(ts));
        assert!((snap_live.state.position_sec - 0.08).abs() < 1e-6);
    }

    #[test]
    fn parse_musickit_queue_json_reads_live_shuffled_items_and_clamps_position() {
        assert!(parse_musickit_queue_json(&serde_json::json!({ "ok": false })).is_none());

        let payload = serde_json::json!({
            "ok": true,
            "position": 1,
            "items": [
                {
                    "id": "1001",
                    "catalogId": "1001",
                    "name": "Track One",
                    "artistName": "Artist A",
                    "albumName": "Album X",
                    "durationSec": 215.5,
                    "artworkUrl": "https://is1-ssl.mzstatic.com/image/thumb/a/{w}x{h}bb.jpg"
                },
                {
                    "id": "",
                    "catalogId": "",
                    "name": "",
                    "artistName": "",
                    "albumName": "",
                    "durationSec": 0,
                    "artworkUrl": ""
                },
                {
                    "id": "i.cloud99",
                    "catalogId": "2002",
                    "name": "Track Two",
                    "artistName": "Artist B",
                    "albumName": "Album Y",
                    "durationSec": 180.0,
                    "artworkUrl": "not-a-url"
                }
            ]
        });

        let (tracks, pos) = parse_musickit_queue_json(&payload).expect("valid queue payload");
        assert_eq!(tracks.len(), 2);
        assert_eq!(pos, 1);
        assert_eq!(tracks[0].id, "1001");
        assert_eq!(tracks[0].catalog_id.as_deref(), Some("1001"));
        assert_eq!(
            tracks[0].artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/a/600x600bb.jpg")
        );
        assert_eq!(tracks[1].id, "i.cloud99");
        assert_eq!(tracks[1].catalog_id.as_deref(), Some("2002"));
        assert_eq!(tracks[1].artwork_url, None);

        // Out-of-bounds and negative positions clamp cleanly
        let hi_payload = serde_json::json!({
            "ok": true,
            "position": 99,
            "items": [{ "id": "1001", "name": "Only Track" }]
        });
        assert_eq!(parse_musickit_queue_json(&hi_payload).map(|(_, p)| p), Some(0));

        let neg_payload = serde_json::json!({
            "ok": true,
            "position": -5,
            "items": [{ "id": "1001", "name": "Only Track" }]
        });
        assert_eq!(parse_musickit_queue_json(&neg_payload).map(|(_, p)| p), Some(0));
    }
}
