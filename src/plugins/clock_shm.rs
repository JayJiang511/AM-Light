//! UB-free Windows Named Shared Memory playback clock (`Local\AMLight.Clock.v1.<pid>`).
//!
//! Exposes a QPC-anchored playback clock with pause-frozen acoustic latency compensation so
//! external consumers (OBS overlays, desktop widgets, companion scripts) can extrapolate the
//! exact audible playhead at 60-240 Hz without ever observing a torn snapshot or a backward
//! jump when audio buffers drain on pause.
//!
//! Safety invariants:
//! - Writers and readers NEVER construct `&mut ClockShmLayout` or `&ClockShmLayout` over the
//!   mapped view. Only the 8-byte aligned `seq` slot is accessed as `&AtomicU64`; every payload
//!   field is accessed through raw pointers via `std::ptr::write_volatile` / `read_volatile`.
//! - On Windows, the named section is created with a protected read-only DACL so external
//!   callers opening `FILE_MAP_READ` succeed while `FILE_MAP_WRITE` / `FILE_MAP_ALL_ACCESS`
//!   fail with `ERROR_ACCESS_DENIED (5)`. The creator's own handle retains read/write access.

use std::io;
use std::mem::{align_of, offset_of, size_of};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Magic tag identifying a v1 AM-Light shared-memory playback clock mapping.
pub const CLOCK_SHM_MAGIC: [u8; 8] = *b"AMLKCLK1";
/// Binary schema version stored in [`ClockShmLayout::version`].
pub const CLOCK_SHM_VERSION: u32 = 1;
/// Minimum mapped size in bytes (one 4 KiB OS page).
pub const CLOCK_SHM_MAP_BYTES: usize = 4096;

/// Bit 0 of [`ClockShmLayout::flags`]: playback is actively advancing (`playback_rate_f64 > 0`).
pub const CLOCK_FLAG_PLAYING: u32 = 1 << 0;
/// Bit 1 of [`ClockShmLayout::flags`]: playback is paused with acoustic latency frozen.
pub const CLOCK_FLAG_PAUSED: u32 = 1 << 1;
/// Bit 2 of [`ClockShmLayout::flags`]: an active track is currently loaded.
pub const CLOCK_FLAG_ACTIVE_TRACK: u32 = 1 << 2;

/// Maximum accepted external DSP latency in seconds (guards against corrupt/NaN values).
const MAX_DSP_LATENCY_SEC: f64 = 10.0;

/// Canonical `#[repr(C)]` layout written into `Local\AMLight.Clock.v1.<pid>`.
///
/// Accessed strictly via `offset_of!` raw pointers (`AtomicU64` for `seq`, volatile reads/writes
/// for all payload fields) — never via `&ClockShmLayout` or `&mut ClockShmLayout`.
#[repr(C)]
pub struct ClockShmLayout {
    pub magic: [u8; 8],
    pub version: u32,
    pub flags: u32,
    /// Seqlock counter: even = consistent snapshot, odd = write in progress.
    pub seq: u64,
    pub qpc_freq: i64,
    pub anchor_qpc: i64,
    pub anchor_pos_us: i64,
    pub duration_us: i64,
    /// Total acoustic latency in microseconds (hardware + DSP; frozen while paused).
    pub acoustic_latency_us: i64,
    /// Latched acoustic latency in microseconds captured on pause (0 while playing/stopped).
    pub paused_frozen_latency_us: i64,
    pub playback_rate_f64: f64,
    pub track_generation: u64,
    pub pid: u32,
    pub _pad: u32,
}

const _: () = assert!(size_of::<ClockShmLayout>() == 96);
const _: () = assert!(align_of::<ClockShmLayout>() == 8);
const _: () = assert!(size_of::<ClockShmLayout>() <= CLOCK_SHM_MAP_BYTES);
const _: () = assert!(offset_of!(ClockShmLayout, seq) == 16);

/// Owned, torn-free snapshot of [`ClockShmLayout`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockSnapshot {
    pub flags: u32,
    pub qpc_freq: i64,
    pub anchor_qpc: i64,
    pub anchor_pos_us: i64,
    pub duration_us: i64,
    pub acoustic_latency_us: i64,
    pub paused_frozen_latency_us: i64,
    pub playback_rate_f64: f64,
    pub track_generation: u64,
    pub pid: u32,
}

impl Default for ClockSnapshot {
    fn default() -> Self {
        Self {
            flags: 0,
            qpc_freq: 1,
            anchor_qpc: 0,
            anchor_pos_us: 0,
            duration_us: 0,
            acoustic_latency_us: 0,
            paused_frozen_latency_us: 0,
            playback_rate_f64: 0.0,
            track_generation: 0,
            pid: std::process::id(),
        }
    }
}

impl ClockSnapshot {
    #[inline]
    pub const fn is_playing(&self) -> bool {
        (self.flags & CLOCK_FLAG_PLAYING) != 0
    }

    #[inline]
    pub const fn is_paused(&self) -> bool {
        (self.flags & CLOCK_FLAG_PAUSED) != 0
    }

    #[inline]
    pub const fn is_active_track(&self) -> bool {
        (self.flags & CLOCK_FLAG_ACTIVE_TRACK) != 0
    }

    /// Extrapolates the audible playhead position in seconds at `now_qpc`, accounting for
    /// acoustic latency (which stays frozen while paused so the playhead never snaps).
    #[inline]
    pub fn position_at_qpc(&self, now_qpc: i64) -> f64 {
        self.position_at_qpc_with_offset(now_qpc, 0.0)
    }

    /// Extrapolates the audible playhead position in seconds at `now_qpc` with a user offset.
    #[inline]
    pub fn position_at_qpc_with_offset(&self, now_qpc: i64, user_offset_sec: f64) -> f64 {
        let elapsed_sec = if self.qpc_freq > 0
            && self.is_playing()
            && self.playback_rate_f64.is_finite()
            && self.playback_rate_f64 > 0.0
        {
            let delta = now_qpc.saturating_sub(self.anchor_qpc);
            (delta as f64) / (self.qpc_freq as f64) * self.playback_rate_f64
        } else {
            0.0
        };
        let anchor_sec = (self.anchor_pos_us.max(0) as f64) / 1_000_000.0;
        let lat_sec = (self.acoustic_latency_us.max(0) as f64) / 1_000_000.0;
        let offset = if user_offset_sec.is_finite() {
            user_offset_sec
        } else {
            0.0
        };
        let raw = (anchor_sec + elapsed_sec).max(0.0);
        let calibrated = if raw > 0.0 {
            (raw - lat_sec + offset).max(0.0)
        } else {
            0.0
        };
        if self.duration_us > 0 {
            let dur_sec = (self.duration_us as f64) / 1_000_000.0;
            calibrated.min(dur_sec)
        } else {
            calibrated
        }
    }

    #[inline]
    pub fn position_ms_at_qpc(&self, now_qpc: i64) -> f64 {
        self.position_at_qpc(now_qpc) * 1000.0
    }
}

/// Canonical Windows Named Shared Memory identifier for the playback clock of `pid`.
pub fn clock_shm_name_for_pid(pid: u32) -> String {
    format!("Local\\AMLight.Clock.v1.{pid}")
}

/// Canonical Windows Named Shared Memory identifier for the current AM-Light process.
pub fn current_process_shm_name() -> String {
    clock_shm_name_for_pid(std::process::id())
}

#[inline]
fn sanitize_latency_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec.min(MAX_DSP_LATENCY_SEC)
    } else {
        0.0
    }
}

#[inline]
fn sec_to_us(sec: f64) -> i64 {
    if !sec.is_finite() || sec <= 0.0 {
        0
    } else {
        let us = (sec * 1_000_000.0).round();
        if us >= i64::MAX as f64 {
            i64::MAX
        } else {
            us as i64
        }
    }
}

static EXTRA_DSP_LATENCY_BITS: AtomicU64 = AtomicU64::new(0);
static CACHED_QPC_FREQ: AtomicI64 = AtomicI64::new(0);
static LIVE_SHM_ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE_CLOCK: OnceLock<Mutex<PlaybackClock>> = OnceLock::new();

/// Sets the extra DSP chain latency (in seconds) added automatically into `acoustic_latency_us`
/// on subsequent anchors (and immediately while actively playing; never while paused).
pub fn set_extra_dsp_latency_sec(latency_sec: f64) {
    let clean = sanitize_latency_sec(latency_sec);
    EXTRA_DSP_LATENCY_BITS.store(clean.to_bits(), Ordering::Release);
    if let Some(cell) = LIVE_CLOCK.get() {
        if let Ok(mut clock) = cell.try_lock() {
            clock.refresh_extra_dsp_latency();
        }
    }
}

/// Returns the currently configured extra DSP chain latency in seconds (`>= 0.0`).
#[inline]
pub fn extra_dsp_latency_sec() -> f64 {
    let v = f64::from_bits(EXTRA_DSP_LATENCY_BITS.load(Ordering::Acquire));
    sanitize_latency_sec(v)
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(lp_performance_count: *mut i64) -> i32;
    fn QueryPerformanceFrequency(lp_frequency: *mut i64) -> i32;
}

/// Queries the OS monotonic QPC counter tick value.
#[inline]
pub fn query_qpc() -> i64 {
    #[cfg(windows)]
    {
        let mut count: i64 = 0;
        // SAFETY: `count` is a valid aligned `i64` out-parameter.
        let _ = unsafe { QueryPerformanceCounter(&mut count) };
        count
    }
    #[cfg(not(windows))]
    {
        static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
        let origin = *EPOCH.get_or_init(std::time::Instant::now);
        origin.elapsed().as_nanos().min(i64::MAX as u128) as i64
    }
}

/// Queries the OS monotonic QPC frequency in ticks per second (cached after first read).
#[inline]
pub fn query_qpc_freq() -> i64 {
    let cached = CACHED_QPC_FREQ.load(Ordering::Acquire);
    if cached > 0 {
        return cached;
    }
    #[cfg(windows)]
    let freq = {
        let mut f: i64 = 0;
        // SAFETY: `f` is a valid aligned `i64` out-parameter.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    };
    #[cfg(not(windows))]
    let freq = 1_000_000_000i64;
    CACHED_QPC_FREQ.store(freq, Ordering::Release);
    freq
}

/// Single-owner authoritative playback clock with pause-frozen acoustic latency and optional
/// named shared-memory mirroring.
pub struct PlaybackClock {
    named_shm: Option<ClockShmWriter>,
    snapshot: ClockSnapshot,
    paused_frozen_acoustic_lat: Option<f64>,
    last_hardware_latency_sec: f64,
}

impl PlaybackClock {
    pub fn new(qpc_freq: i64) -> Self {
        let mut snapshot = ClockSnapshot::default();
        snapshot.qpc_freq = qpc_freq.max(1);
        snapshot.pid = std::process::id();
        Self {
            named_shm: None,
            snapshot,
            paused_frozen_acoustic_lat: None,
            last_hardware_latency_sec: 0.0,
        }
    }

    /// Attaches a named shared-memory writer and immediately publishes the current snapshot.
    pub fn attach_named_shm(&mut self, mut writer: ClockShmWriter) {
        writer.write_snapshot(&self.snapshot);
        self.named_shm = Some(writer);
    }

    pub fn named_shm_name(&self) -> Option<&str> {
        self.named_shm.as_ref().map(ClockShmWriter::name)
    }

    #[inline]
    pub fn snapshot(&self) -> ClockSnapshot {
        self.snapshot
    }

    #[inline]
    pub fn paused_frozen_acoustic_latency_sec(&self) -> Option<f64> {
        self.paused_frozen_acoustic_lat
    }

    /// Anchors an actively playing track at `qpc_ticks`. Automatically adds
    /// [`extra_dsp_latency_sec()`] to `hardware_latency_sec` and unfreezes pause latency.
    pub fn anchor_playing(
        &mut self,
        qpc_ticks: i64,
        pos_sec: f64,
        duration_sec: f64,
        hardware_latency_sec: f64,
        track_generation: u64,
    ) {
        self.paused_frozen_acoustic_lat = None;
        let hw = sanitize_latency_sec(hardware_latency_sec);
        self.last_hardware_latency_sec = hw;
        let total_lat = hw + extra_dsp_latency_sec();
        let pos = if pos_sec.is_finite() {
            pos_sec.max(0.0)
        } else {
            0.0
        };
        let dur = if duration_sec.is_finite() {
            duration_sec.max(0.0)
        } else {
            0.0
        };
        self.snapshot.flags = CLOCK_FLAG_ACTIVE_TRACK | CLOCK_FLAG_PLAYING;
        self.snapshot.anchor_qpc = qpc_ticks;
        self.snapshot.anchor_pos_us = sec_to_us(pos);
        self.snapshot.duration_us = sec_to_us(dur);
        self.snapshot.playback_rate_f64 = 1.0;
        self.snapshot.acoustic_latency_us = if pos > 0.0 { sec_to_us(total_lat) } else { 0 };
        self.snapshot.paused_frozen_latency_us = 0;
        self.snapshot.track_generation = track_generation;
        self.snapshot.pid = std::process::id();
        self.publish();
    }

    /// Transitions to paused while freezing `acoustic_latency_us` at the pause moment so
    /// [`Self::position_at_qpc`] never jumps when hardware buffers drain or DSP reports 0 ms.
    pub fn anchor_paused(
        &mut self,
        qpc_ticks: i64,
        pos_sec: f64,
        duration_sec: f64,
        hardware_latency_sec: f64,
        track_generation: u64,
    ) {
        let hw = sanitize_latency_sec(hardware_latency_sec);
        self.last_hardware_latency_sec = hw;
        let total_lat = hw + extra_dsp_latency_sec();
        let pos = if pos_sec.is_finite() {
            pos_sec.max(0.0)
        } else {
            0.0
        };
        let dur = if duration_sec.is_finite() {
            duration_sec.max(0.0)
        } else {
            0.0
        };
        let frozen_lat = *self.paused_frozen_acoustic_lat.get_or_insert_with(|| {
            if self.snapshot.acoustic_latency_us > 0 {
                (self.snapshot.acoustic_latency_us as f64) / 1_000_000.0
            } else if pos > 0.0 {
                total_lat
            } else {
                0.0
            }
        });
        let frozen_us = sec_to_us(frozen_lat);
        self.snapshot.flags = CLOCK_FLAG_ACTIVE_TRACK | CLOCK_FLAG_PAUSED;
        self.snapshot.anchor_qpc = qpc_ticks;
        self.snapshot.anchor_pos_us = sec_to_us(pos);
        self.snapshot.duration_us = sec_to_us(dur);
        self.snapshot.playback_rate_f64 = 0.0;
        self.snapshot.acoustic_latency_us = if pos > 0.0 { frozen_us } else { 0 };
        self.snapshot.paused_frozen_latency_us = frozen_us;
        self.snapshot.track_generation = track_generation;
        self.snapshot.pid = std::process::id();
        self.publish();
    }

    /// Holds an active track stationary (e.g. buffering or awaiting initial DAC drain) without
    /// advancing extrapolation, preserving any already-frozen latency.
    pub fn anchor_holding(
        &mut self,
        qpc_ticks: i64,
        pos_sec: f64,
        duration_sec: f64,
        hardware_latency_sec: f64,
        track_generation: u64,
    ) {
        let hw = sanitize_latency_sec(hardware_latency_sec);
        self.last_hardware_latency_sec = hw;
        let total_lat = hw + extra_dsp_latency_sec();
        let pos = if pos_sec.is_finite() {
            pos_sec.max(0.0)
        } else {
            0.0
        };
        let dur = if duration_sec.is_finite() {
            duration_sec.max(0.0)
        } else {
            0.0
        };
        let lat_sec = self.paused_frozen_acoustic_lat.unwrap_or(total_lat);
        self.snapshot.flags = CLOCK_FLAG_ACTIVE_TRACK;
        self.snapshot.anchor_qpc = qpc_ticks;
        self.snapshot.anchor_pos_us = sec_to_us(pos);
        self.snapshot.duration_us = sec_to_us(dur);
        self.snapshot.playback_rate_f64 = 0.0;
        self.snapshot.acoustic_latency_us = if pos > 0.0 { sec_to_us(lat_sec) } else { 0 };
        self.snapshot.paused_frozen_latency_us =
            self.paused_frozen_acoustic_lat.map_or(0, sec_to_us);
        self.snapshot.track_generation = track_generation;
        self.snapshot.pid = std::process::id();
        self.publish();
    }

    /// Clears playback state and unfreezes latency when playback stops completely.
    pub fn anchor_stopped(&mut self, track_generation: u64) {
        self.paused_frozen_acoustic_lat = None;
        self.last_hardware_latency_sec = 0.0;
        self.snapshot.flags = 0;
        self.snapshot.anchor_pos_us = 0;
        self.snapshot.duration_us = 0;
        self.snapshot.acoustic_latency_us = 0;
        self.snapshot.paused_frozen_latency_us = 0;
        self.snapshot.playback_rate_f64 = 0.0;
        self.snapshot.track_generation = track_generation;
        self.snapshot.pid = std::process::id();
        self.publish();
    }

    /// Updates live acoustic latency ONLY while actively playing (ignored while paused).
    pub fn update_live_acoustic_latency(&mut self, hardware_latency_sec: f64) {
        let hw = sanitize_latency_sec(hardware_latency_sec);
        self.last_hardware_latency_sec = hw;
        self.refresh_extra_dsp_latency();
    }

    fn refresh_extra_dsp_latency(&mut self) {
        if self.snapshot.is_playing() && self.paused_frozen_acoustic_lat.is_none() {
            let total = self.last_hardware_latency_sec + extra_dsp_latency_sec();
            self.snapshot.acoustic_latency_us = if self.snapshot.anchor_pos_us > 0 {
                sec_to_us(total)
            } else {
                0
            };
            self.publish();
        }
    }

    /// Extrapolates the current audible playhead in seconds at `now_qpc`.
    #[inline]
    pub fn position_at_qpc(&self, now_qpc: i64) -> f64 {
        self.snapshot.position_at_qpc(now_qpc)
    }

    fn publish(&mut self) {
        if let Some(writer) = self.named_shm.as_mut() {
            writer.write_snapshot(&self.snapshot);
        }
    }
}

/// Publishes a live playback anchor into the process-wide shared-memory clock
/// (`Local\AMLight.Clock.v1.<pid>`), creating the named mapping lazily on the first call.
///
/// No-op inside test sandboxes (`crate::paths::is_test_sandbox()`).
pub fn publish_live_anchor(
    active_track: bool,
    playing: bool,
    paused: bool,
    pos_sec: f64,
    duration_sec: f64,
    hardware_latency_sec: f64,
    track_generation: u64,
) {
    if crate::paths::is_test_sandbox() {
        return;
    }
    let cell = LIVE_CLOCK.get_or_init(|| {
        let mut clock = PlaybackClock::new(query_qpc_freq());
        let name = current_process_shm_name();
        match ClockShmWriter::create_named(&name) {
            Ok(writer) => {
                clock.attach_named_shm(writer);
                LIVE_SHM_ACTIVE.store(true, Ordering::Release);
            }
            Err(err) => {
                crate::logger::warn(
                    "clock_shm",
                    &format!("failed to create named shared-memory clock '{name}': {err}"),
                );
            }
        }
        Mutex::new(clock)
    });
    let Ok(mut clock) = cell.try_lock() else {
        return;
    };
    let qpc = query_qpc();
    if !active_track {
        clock.anchor_stopped(track_generation);
    } else if playing {
        clock.anchor_playing(qpc, pos_sec, duration_sec, hardware_latency_sec, track_generation);
    } else if paused {
        clock.anchor_paused(qpc, pos_sec, duration_sec, hardware_latency_sec, track_generation);
    } else {
        clock.anchor_holding(qpc, pos_sec, duration_sec, hardware_latency_sec, track_generation);
    }
}

/// Returns the latest published in-process clock snapshot, or `None` if no anchor has been
/// published yet (or when contended).
pub fn latest_snapshot() -> Option<ClockSnapshot> {
    let cell = LIVE_CLOCK.get()?;
    cell.try_lock().ok().map(|c| c.snapshot())
}

/// Returns `true` when the process's named shared-memory mapping has been created and attached.
#[inline]
pub fn is_shm_active() -> bool {
    LIVE_SHM_ACTIVE.load(Ordering::Acquire)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::fence;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const PAGE_READWRITE: u32 = 0x04;
    pub(super) const FILE_MAP_WRITE: u32 = 0x0002;
    pub(super) const FILE_MAP_READ: u32 = 0x0004;
    const ERROR_ALREADY_EXISTS: i32 = 183;
    const SDDL_REVISION_1: u32 = 1;

    /// Protected DACL for `Local\AMLight.Clock.v1.<pid>`:
    /// - Explicitly denies `SECTION_MAP_WRITE | SECTION_MAP_EXECUTE | SECTION_EXTEND_SIZE` (`0x1A`)
    ///   to Everyone (`WD`) on subsequent `OpenFileMappingW` calls.
    /// - Grants `READ_CONTROL | SECTION_QUERY | SECTION_MAP_READ` (`0x00020005`) to SYSTEM (`SY`),
    ///   Built-in Administrators (`BA`), and Authenticated Users (`AU`).
    ///
    /// Note: Windows ignores this DACL when returning the creator's own handle from
    /// `CreateFileMappingW(PAGE_READWRITE, ...)`, so the creator can still map read/write while
    /// every subsequent `OpenFileMappingW(FILE_MAP_WRITE)` is rejected with `ERROR_ACCESS_DENIED`.
    const CLOCK_SHM_READONLY_SDDL: &str =
        "D:P(D;;0x0000001A;;;WD)(A;;0x00020005;;;SY)(A;;0x00020005;;;BA)(A;;0x00020005;;;AU)";

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingW(
            h_file: Handle,
            lp_file_mapping_attributes: *const SecurityAttributes,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> Handle;
        pub(super) fn OpenFileMappingW(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            lp_name: *const u16,
        ) -> Handle;
        fn MapViewOfFile(
            h_file_mapping_object: Handle,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *const c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        pub(super) fn CloseHandle(h_object: Handle) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    pub(super) fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ReadOnlySectionSecurity {
        sd: *mut c_void,
        attrs: SecurityAttributes,
    }

    impl ReadOnlySectionSecurity {
        fn new() -> io::Result<Self> {
            let sddl_w = to_wide_null(CLOCK_SHM_READONLY_SDDL);
            let mut sd: *mut c_void = ptr::null_mut();
            // SAFETY: `sddl_w` is NUL-terminated UTF-16; `sd` receives a `LocalAlloc` descriptor
            // freed unconditionally in `Drop`.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let attrs = SecurityAttributes {
                n_length: size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: sd,
                b_inherit_handle: 0,
            };
            Ok(Self { sd, attrs })
        }

        #[inline]
        fn as_ptr(&self) -> *const SecurityAttributes {
            &self.attrs
        }
    }

    impl Drop for ReadOnlySectionSecurity {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                // SAFETY: `self.sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
                unsafe {
                    let _ = LocalFree(self.sd);
                }
                self.sd = ptr::null_mut();
            }
        }
    }

    const SEQ_OFFSET: usize = offset_of!(ClockShmLayout, seq);

    /// Writes every payload field of [`ClockShmLayout`] via volatile raw-pointer stores.
    ///
    /// # Safety
    /// `base` must point to a writable, page-aligned allocation of at least `CLOCK_SHM_MAP_BYTES`,
    /// and the caller must hold the exclusive writer slot (seqlock counter currently odd).
    #[inline]
    unsafe fn write_payload_fields(base: *mut u8, snap: &ClockSnapshot) {
        unsafe {
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, magic)).cast::<[u8; 8]>(),
                CLOCK_SHM_MAGIC,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, version)).cast::<u32>(),
                CLOCK_SHM_VERSION,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, flags)).cast::<u32>(),
                snap.flags,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, qpc_freq)).cast::<i64>(),
                snap.qpc_freq,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, anchor_qpc)).cast::<i64>(),
                snap.anchor_qpc,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, anchor_pos_us)).cast::<i64>(),
                snap.anchor_pos_us,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, duration_us)).cast::<i64>(),
                snap.duration_us,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, acoustic_latency_us))
                    .cast::<i64>(),
                snap.acoustic_latency_us,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, paused_frozen_latency_us))
                    .cast::<i64>(),
                snap.paused_frozen_latency_us,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, playback_rate_f64))
                    .cast::<f64>(),
                snap.playback_rate_f64,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, track_generation))
                    .cast::<u64>(),
                snap.track_generation,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, pid)).cast::<u32>(),
                snap.pid,
            );
            ptr::write_volatile(
                base.add(offset_of!(ClockShmLayout, _pad)).cast::<u32>(),
                0u32,
            );
        }
    }

    /// Reads every payload field of [`ClockShmLayout`] via volatile raw-pointer loads.
    ///
    /// # Safety
    /// `base` must point to a readable, page-aligned allocation of at least `CLOCK_SHM_MAP_BYTES`.
    #[inline]
    unsafe fn read_payload_fields(base: *const u8) -> ([u8; 8], u32, ClockSnapshot) {
        unsafe {
            let magic = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, magic)).cast::<[u8; 8]>(),
            );
            let version = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, version)).cast::<u32>(),
            );
            let flags =
                ptr::read_volatile(base.add(offset_of!(ClockShmLayout, flags)).cast::<u32>());
            let qpc_freq = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, qpc_freq)).cast::<i64>(),
            );
            let anchor_qpc = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, anchor_qpc)).cast::<i64>(),
            );
            let anchor_pos_us = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, anchor_pos_us))
                    .cast::<i64>(),
            );
            let duration_us = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, duration_us)).cast::<i64>(),
            );
            let acoustic_latency_us = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, acoustic_latency_us))
                    .cast::<i64>(),
            );
            let paused_frozen_latency_us = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, paused_frozen_latency_us))
                    .cast::<i64>(),
            );
            let playback_rate_f64 = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, playback_rate_f64))
                    .cast::<f64>(),
            );
            let track_generation = ptr::read_volatile(
                base.add(offset_of!(ClockShmLayout, track_generation))
                    .cast::<u64>(),
            );
            let pid = ptr::read_volatile(base.add(offset_of!(ClockShmLayout, pid)).cast::<u32>());
            (
                magic,
                version,
                ClockSnapshot {
                    flags,
                    qpc_freq,
                    anchor_qpc,
                    anchor_pos_us,
                    duration_us,
                    acoustic_latency_us,
                    paused_frozen_latency_us,
                    playback_rate_f64,
                    track_generation,
                    pid,
                },
            )
        }
    }

    /// Single-writer Windows Named Shared Memory publisher for [`ClockShmLayout`].
    pub struct ClockShmWriter {
        handle: Handle,
        base: *mut u8,
        name: String,
    }

    // SAFETY: `ClockShmWriter` uniquely owns its mapping handle and writable view pointer.
    // All mutations take `&mut self` (or synchronized via external `Mutex`).
    unsafe impl Send for ClockShmWriter {}

    impl ClockShmWriter {
        /// Creates a brand-new named shared-memory mapping with a read-only external DACL.
        /// Fails with `AlreadyExists` if a section with `name` already exists.
        pub fn create_named(name: &str) -> io::Result<Self> {
            let sec = ReadOnlySectionSecurity::new()?;
            let wide = to_wide_null(name);
            let size_low = (CLOCK_SHM_MAP_BYTES & 0xFFFF_FFFF) as u32;
            let size_high = ((CLOCK_SHM_MAP_BYTES as u64) >> 32) as u32;
            // SAFETY: `sec` and `wide` remain alive for the duration of `CreateFileMappingW`.
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    sec.as_ptr(),
                    PAGE_READWRITE,
                    size_high,
                    size_low,
                    wide.as_ptr(),
                )
            };
            let last_err = io::Error::last_os_error();
            drop(sec);
            if handle.is_null() {
                return Err(last_err);
            }
            if last_err.raw_os_error() == Some(ERROR_ALREADY_EXISTS) {
                // SAFETY: `handle` is a valid section handle we must close before returning.
                unsafe {
                    CloseHandle(handle);
                }
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("shared-memory section '{name}' already exists"),
                ));
            }
            // SAFETY: `handle` is a valid creator-owned `PAGE_READWRITE` section handle.
            let view =
                unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, CLOCK_SHM_MAP_BYTES) };
            if view.is_null() {
                let err = io::Error::last_os_error();
                unsafe {
                    CloseHandle(handle);
                }
                return Err(err);
            }
            let base = view.cast_mut().cast::<u8>();
            let init = ClockSnapshot {
                qpc_freq: query_qpc_freq(),
                pid: std::process::id(),
                ..ClockSnapshot::default()
            };
            // SAFETY: `base` is page-aligned and freshly created (no concurrent reader can pass
            // the seqlock until `seq` is stored even after `write_payload_fields`).
            unsafe {
                let seq_ptr = base.add(SEQ_OFFSET).cast::<AtomicU64>().cast_const();
                (*seq_ptr).store(1, Ordering::Release);
                fence(Ordering::Release);
                write_payload_fields(base, &init);
                fence(Ordering::Release);
                (*seq_ptr).store(2, Ordering::Release);
            }
            Ok(Self {
                handle,
                base,
                name: name.to_string(),
            })
        }

        #[inline]
        pub fn name(&self) -> &str {
            &self.name
        }

        /// Publishes `snap` using strict seqlock odd/even bracketing and volatile stores
        /// (never creating `&mut ClockShmLayout`).
        pub fn write_snapshot(&mut self, snap: &ClockSnapshot) {
            // SAFETY: `self.base` is valid, writable, and page-aligned; `SEQ_OFFSET == 16` is
            // 8-byte aligned; `&mut self` guarantees single-writer exclusivity.
            unsafe {
                let seq = &*self.base.add(SEQ_OFFSET).cast::<AtomicU64>().cast_const();
                let prev = seq.fetch_add(1, Ordering::AcqRel);
                debug_assert_eq!(prev & 1, 0, "clock_shm seqlock must be even before write");
                fence(Ordering::Release);
                write_payload_fields(self.base, snap);
                fence(Ordering::Release);
                seq.fetch_add(1, Ordering::Release);
            }
        }
    }

    impl Drop for ClockShmWriter {
        fn drop(&mut self) {
            if !self.base.is_null() {
                // SAFETY: `self.base` was returned by `MapViewOfFile`.
                unsafe {
                    UnmapViewOfFile(self.base.cast::<c_void>().cast_const());
                }
                self.base = ptr::null_mut();
            }
            if !self.handle.is_null() {
                // SAFETY: `self.handle` was returned by `CreateFileMappingW`.
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = ptr::null_mut();
            }
        }
    }

    /// Lock-free read-only Windows Named Shared Memory reader for [`ClockShmLayout`].
    pub struct ClockShmReader {
        handle: Handle,
        base: *const u8,
        name: String,
    }

    // SAFETY: `ClockShmReader` owns a read-only view and only performs atomic loads and volatile
    // reads through `self.base`.
    unsafe impl Send for ClockShmReader {}
    unsafe impl Sync for ClockShmReader {}

    impl ClockShmReader {
        /// Opens an existing named shared-memory section with `FILE_MAP_READ` access only.
        pub fn open_named(name: &str) -> io::Result<Self> {
            let wide = to_wide_null(name);
            // SAFETY: `wide` is NUL-terminated UTF-16.
            let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `handle` is a valid `FILE_MAP_READ` section handle.
            let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, CLOCK_SHM_MAP_BYTES) };
            if view.is_null() {
                let err = io::Error::last_os_error();
                unsafe {
                    CloseHandle(handle);
                }
                return Err(err);
            }
            Ok(Self {
                handle,
                base: view.cast::<u8>(),
                name: name.to_string(),
            })
        }

        #[inline]
        pub fn name(&self) -> &str {
            &self.name
        }

        /// Reads a consistent, torn-free snapshot using bounded seqlock retries.
        pub fn read_consistent(&self, max_attempts: u32) -> Option<ClockSnapshot> {
            let attempts = max_attempts.max(1);
            // SAFETY: `self.base` is valid, readable, and page-aligned; `SEQ_OFFSET == 16` is
            // 8-byte aligned; we only execute atomic loads and volatile reads.
            unsafe {
                let seq = &*self.base.add(SEQ_OFFSET).cast::<AtomicU64>();
                for _ in 0..attempts {
                    let seq1 = seq.load(Ordering::Acquire);
                    if (seq1 & 1) != 0 {
                        std::hint::spin_loop();
                        continue;
                    }
                    let (magic, version, snap) = read_payload_fields(self.base);
                    fence(Ordering::Acquire);
                    let seq2 = seq.load(Ordering::Acquire);
                    if seq1 == seq2 && magic == CLOCK_SHM_MAGIC && version == CLOCK_SHM_VERSION {
                        return Some(snap);
                    }
                    std::hint::spin_loop();
                }
            }
            None
        }
    }

    impl Drop for ClockShmReader {
        fn drop(&mut self) {
            if !self.base.is_null() {
                // SAFETY: `self.base` was returned by `MapViewOfFile`.
                unsafe {
                    UnmapViewOfFile(self.base.cast::<c_void>());
                }
                self.base = ptr::null();
            }
            if !self.handle.is_null() {
                // SAFETY: `self.handle` was returned by `OpenFileMappingW`.
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = ptr::null_mut();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct ClockShmWriter {
        name: String,
    }

    impl ClockShmWriter {
        pub fn create_named(_name: &str) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "named clock shared memory requires Windows",
            ))
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        pub fn write_snapshot(&mut self, _snap: &ClockSnapshot) {}
    }

    pub struct ClockShmReader {
        name: String,
    }

    impl ClockShmReader {
        pub fn open_named(_name: &str) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "named clock shared memory requires Windows",
            ))
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        pub fn read_consistent(&self, _max_attempts: u32) -> Option<ClockSnapshot> {
            None
        }
    }
}

pub use imp::{ClockShmReader, ClockShmWriter};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct DspLatencyResetGuard;

    impl Drop for DspLatencyResetGuard {
        fn drop(&mut self) {
            set_extra_dsp_latency_sec(0.0);
        }
    }

    fn unique_test_shm_name(tag: &str) -> String {
        static COUNTER: AtomicUsize = AtomicUsize::new(1);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("Local\\AMLight.Clock.Test.{tag}.{}.{nanos}.{n}", std::process::id())
    }

    #[test]
    fn playback_clock_advances_and_freezes_acoustic_latency_on_pause() {
        let _guard = DspLatencyResetGuard;
        set_extra_dsp_latency_sec(0.0);

        let freq = 10_000_000i64;
        let mut clock = PlaybackClock::new(freq);
        clock.anchor_playing(1_000_000_000, 12.0, 200.0, 0.060, 7);
        let at_start = clock.position_at_qpc(1_000_000_000);
        assert!((at_start - 11.940).abs() < 1e-6, "got {at_start}");

        // Advances by 0.500s -> 12.500 - 0.060 = 12.440s.
        let at_half = clock.position_at_qpc(1_005_000_000);
        assert!((at_half - 12.440).abs() < 1e-6, "got {at_half}");

        // Pause freezes the 60ms latency even when live hardware drops to 10ms or DSP changes.
        clock.anchor_paused(1_005_000_000, 12.5, 200.0, 0.010, 7);
        clock.update_live_acoustic_latency(0.0);
        set_extra_dsp_latency_sec(0.150);
        let at_pause_later = clock.position_at_qpc(1_050_000_000);
        assert!((at_pause_later - 12.440).abs() < 1e-6, "got {at_pause_later}");
        assert!(at_pause_later >= at_half - 1e-9);
        assert_eq!(clock.snapshot().acoustic_latency_us, 60_000);
        assert_eq!(clock.snapshot().paused_frozen_latency_us, 60_000);

        // Resuming unfreezes latency and picks up the updated extra DSP latency (10ms + 150ms).
        clock.anchor_playing(1_050_000_000, 12.5, 200.0, 0.010, 8);
        assert_eq!(clock.snapshot().acoustic_latency_us, 160_000);
        assert_eq!(clock.snapshot().paused_frozen_latency_us, 0);
    }

    #[test]
    fn extra_dsp_latency_increases_acoustic_latency_us_accurately() {
        let _guard = DspLatencyResetGuard;
        set_extra_dsp_latency_sec(0.0);
        assert_eq!(extra_dsp_latency_sec(), 0.0);

        let mut clock = PlaybackClock::new(10_000_000);
        clock.anchor_playing(100, 5.0, 180.0, 0.025, 1);
        assert_eq!(clock.snapshot().acoustic_latency_us, 25_000);

        set_extra_dsp_latency_sec(0.0425);
        assert!((extra_dsp_latency_sec() - 0.0425).abs() < 1e-9);
        clock.anchor_playing(200, 6.0, 180.0, 0.025, 1);
        assert_eq!(clock.snapshot().acoustic_latency_us, 67_500);

        // NaN / negative sanitize cleanly to 0.0.
        set_extra_dsp_latency_sec(f64::NAN);
        assert_eq!(extra_dsp_latency_sec(), 0.0);
        set_extra_dsp_latency_sec(-1.5);
        assert_eq!(extra_dsp_latency_sec(), 0.0);
    }

    #[cfg(windows)]
    #[test]
    fn seqlock_concurrent_writer_and_reader_never_observe_torn_snapshot() {
        let name = unique_test_shm_name("seqlock");
        let mut writer = ClockShmWriter::create_named(&name).expect("create shm writer");
        let reader = Arc::new(ClockShmReader::open_named(&name).expect("open shm reader"));

        let done = Arc::new(AtomicBool::new(false));
        let done_r = Arc::clone(&done);
        let ready = Arc::new(std::sync::Barrier::new(2));
        let ready_r = Arc::clone(&ready);
        let reader_r = Arc::clone(&reader);
        let reads = Arc::new(AtomicU64::new(0));
        let reads_r = Arc::clone(&reads);

        let initial = ClockSnapshot {
            flags: CLOCK_FLAG_ACTIVE_TRACK | CLOCK_FLAG_PLAYING,
            qpc_freq: 10_000_000,
            anchor_qpc: 0,
            anchor_pos_us: 10_000,
            duration_us: 10_000 * 3 + 77,
            acoustic_latency_us: 10_000,
            paused_frozen_latency_us: 0,
            playback_rate_f64: 1.0,
            track_generation: 0,
            pid: 4242,
        };
        writer.write_snapshot(&initial);

        let handle = std::thread::spawn(move || {
            ready_r.wait();
            while !done_r.load(Ordering::Acquire) {
                if let Some(snap) = reader_r.read_consistent(64) {
                    assert_eq!(
                        snap.duration_us,
                        snap.anchor_pos_us * 3 + 77,
                        "torn snapshot: pos={} dur={}",
                        snap.anchor_pos_us,
                        snap.duration_us
                    );
                    assert_eq!(snap.acoustic_latency_us, snap.anchor_pos_us);
                    assert_eq!(snap.pid, 4242);
                    reads_r.fetch_add(1, Ordering::Relaxed);
                }
            }
        });

        ready.wait();

        for i in 1..=10_000i64 {
            let snap = ClockSnapshot {
                flags: CLOCK_FLAG_ACTIVE_TRACK | CLOCK_FLAG_PLAYING,
                qpc_freq: 10_000_000,
                anchor_qpc: i * 1_000,
                anchor_pos_us: i,
                duration_us: i * 3 + 77,
                acoustic_latency_us: i,
                paused_frozen_latency_us: 0,
                playback_rate_f64: 1.0,
                track_generation: i as u64,
                pid: 4242,
            };
            writer.write_snapshot(&snap);
        }

        done.store(true, Ordering::Release);
        handle.join().expect("reader thread joined");

        let final_snap = reader.read_consistent(64).expect("final consistent read");
        assert_eq!(final_snap.anchor_pos_us, 10_000);
        assert_eq!(final_snap.duration_us, 10_000 * 3 + 77);
        assert!(reads.load(Ordering::Relaxed) >= 1, "reader should observe snapshots");
    }

    #[cfg(windows)]
    #[test]
    fn named_shm_dacl_allows_read_and_denies_write() {
        const ERROR_ACCESS_DENIED: i32 = 5;
        const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;

        let name = unique_test_shm_name("dacl");
        let mut writer = ClockShmWriter::create_named(&name).expect("create writer with DACL");
        let expected = ClockSnapshot {
            flags: CLOCK_FLAG_ACTIVE_TRACK | CLOCK_FLAG_PLAYING,
            qpc_freq: query_qpc_freq(),
            anchor_qpc: query_qpc(),
            anchor_pos_us: 48_250_000,
            duration_us: 240_000_000,
            acoustic_latency_us: 35_000,
            paused_frozen_latency_us: 0,
            playback_rate_f64: 1.0,
            track_generation: 99,
            pid: std::process::id(),
        };
        writer.write_snapshot(&expected);

        // External read-only open MUST succeed and match the exact snapshot.
        let reader = ClockShmReader::open_named(&name).expect("FILE_MAP_READ open must succeed");
        let got = reader.read_consistent(16).expect("consistent read");
        assert_eq!(got, expected);

        // External write open MUST fail with ERROR_ACCESS_DENIED (5).
        let wide = imp::to_wide_null(&name);
        let write_handle = unsafe { imp::OpenFileMappingW(imp::FILE_MAP_WRITE, 0, wide.as_ptr()) };
        if !write_handle.is_null() {
            unsafe { imp::CloseHandle(write_handle) };
            panic!("OpenFileMappingW(FILE_MAP_WRITE) unexpectedly succeeded");
        }
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(ERROR_ACCESS_DENIED),
            "FILE_MAP_WRITE must be rejected with ERROR_ACCESS_DENIED (5)"
        );

        let all_handle = unsafe { imp::OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, wide.as_ptr()) };
        if !all_handle.is_null() {
            unsafe { imp::CloseHandle(all_handle) };
            panic!("OpenFileMappingW(FILE_MAP_ALL_ACCESS) unexpectedly succeeded");
        }
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(ERROR_ACCESS_DENIED),
            "FILE_MAP_ALL_ACCESS must be rejected with ERROR_ACCESS_DENIED (5)"
        );
    }
}
