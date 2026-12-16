//! Windows 7 / 8 / 8.1 / 10 / 11 compatibility layer for system tray icons,
//! global media hotkeys, and dynamic Win32 API resolution.
//!
//! Pure state machines, protocol decoders, and fallback ladders live at the top
//! of this module so every recovery path can be unit-tested deterministically
//! without mutating live desktop Explorer state or global input hooks.

use std::time::{Duration, Instant};

/// `<supportedOS>` GUID for Windows 7 (`app.manifest`).
pub const WIN7_SUPPORTED_OS_GUID: &str = "{35138b9a-5d96-4fbd-8e2d-a2440225f93a}";
/// `<supportedOS>` GUID for Windows 8 (`app.manifest`).
pub const WIN8_SUPPORTED_OS_GUID: &str = "{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}";
/// `<supportedOS>` GUID for Windows 8.1 (`app.manifest`).
pub const WIN81_SUPPORTED_OS_GUID: &str = "{1f676c76-80e1-4239-95bb-83d0f6d0da78}";
/// `<supportedOS>` GUID for Windows 10 and Windows 11 (`app.manifest`).
pub const WIN10_11_SUPPORTED_OS_GUID: &str = "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}";

/// Modifier bitflags matching Win32 `RegisterHotKey` (`MOD_ALT`, `MOD_CONTROL`, `MOD_SHIFT`, `MOD_WIN`).
pub const HOTKEY_MOD_ALT: u32 = 0x0001;
pub const HOTKEY_MOD_CONTROL: u32 = 0x0002;
pub const HOTKEY_MOD_SHIFT: u32 = 0x0004;
pub const HOTKEY_MOD_WIN: u32 = 0x0008;
pub const HOTKEY_MOD_MASK: u32 =
    HOTKEY_MOD_ALT | HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT | HOTKEY_MOD_WIN;
/// Win32 `MOD_NOREPEAT` flag (`0x4000`), unsupported or rejected on some Win7 / legacy IME / RDP setups.
pub const HOTKEY_MOD_NOREPEAT: u32 = 0x4000;

/// Minimum software repeat-debounce window (ms) when `MOD_NOREPEAT` is unavailable or `WH_KEYBOARD_LL` runs.
pub const HOTKEY_REPEAT_DEBOUNCE_MS: u64 = 220;

/// Bounded non-blocking startup / `TaskbarCreated` tray registration retry delays (ms).
/// Spans ~65.5s to cover slow-boot Explorer startup and third-party shell replacements.
pub const TRAY_RETRY_BACKOFF_MS: [u32; 7] = [500, 1500, 3000, 5000, 10000, 15000, 30000];

/// Win32 tray callback message constants shared by pure decoders and `WndProc`.
pub const TRAY_MSG_LBUTTONUP: u32 = 0x0202;
pub const TRAY_MSG_LBUTTONDBLCLK: u32 = 0x0203;
pub const TRAY_MSG_RBUTTONUP: u32 = 0x0205;
pub const TRAY_MSG_CONTEXTMENU: u32 = 0x007B;
pub const TRAY_MSG_NIN_SELECT: u32 = 0x0400;
pub const TRAY_MSG_NIN_KEYSELECT: u32 = 0x0401;
pub const TRAY_MSG_NIN_BALLOONUSERCLICK: u32 = 0x0405;
/// `NIF_GUID` (`0x0000_0020`) — intentionally never set so moving/updating the binary never triggers
/// Win7/Win10 GUID-to-path registry cache rejection on `NIM_ADD`.
pub const TRAY_NIF_GUID_BIT: u32 = 0x0000_0020;
/// `NIF_SHOWTIP` (`0x0000_0080`), required under `NOTIFYICON_VERSION_4` to show standard tooltips.
pub const TRAY_NIF_SHOWTIP_BIT: u32 = 0x0000_0080;

/// Returns `NIF_SHOWTIP` for `StandardNoGuid` (V4-capable) structs and `0` for `LegacyV3`.
#[inline]
pub const fn tray_tip_flags_for_mode(mode: TrayStructMode) -> u32 {
    match mode {
        TrayStructMode::StandardNoGuid => TRAY_NIF_SHOWTIP_BIT,
        TrayStructMode::LegacyV3 => 0,
    }
}

/// Minimum suppression window to prevent a paired `WM_RBUTTONUP` + `WM_CONTEXTMENU` sequence from
/// opening the tray context menu twice under `NOTIFYICON_VERSION` / `NOTIFYICON_VERSION_4`.
pub const TRAY_CONTEXT_MENU_PAIR_SUPPRESS_MS: u64 = 250;

// ============================================================================
// Pure Tray Compatibility State Machines & Protocol Decoders
// ============================================================================

/// Struct size variant used with `Shell_NotifyIconW`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStructMode {
    /// Full `NOTIFYICONDATAW` (`size_of::<NOTIFYICONDATAW>()`, 976 bytes on x64) WITHOUT `NIF_GUID`.
    StandardNoGuid,
    /// Legacy V3 `NOTIFYICONDATAW` (`NOTIFYICONDATAW_V3_SIZE`, 952 bytes on x64), compatible down to Win7/Vista.
    LegacyV3,
}

/// Callback `lParam` packing convention negotiated with Explorer via `NIM_SETVERSION`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayProtocolMode {
    /// `NOTIFYICON_VERSION_4`: `LOWORD(lParam)` = event message, `HIWORD(lParam)` = icon `uID`.
    Version4,
    /// Legacy V0 / `NOTIFYICON_VERSION` (3): `lParam` directly holds the `WM_*` / `NIN_*` message.
    LegacyV3,
}

/// Active tray registration profile recorded after a successful `NIM_ADD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayActiveProfile {
    pub struct_mode: TrayStructMode,
    pub protocol: TrayProtocolMode,
}

/// Error detail captured when both full-struct and V3 `NIM_ADD` fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayAddError {
    pub standard_gle: u32,
    pub legacy_v3_gle: u32,
}

/// Pure deterministic fallback ladder for `Shell_NotifyIconW(NIM_ADD)`:
/// 1. Standard full-size `NOTIFYICONDATAW` without `NIF_GUID` -> negotiate `NOTIFYICON_VERSION_4`
///    (falling back to `NOTIFYICON_VERSION` if `NIM_SETVERSION(4)` fails).
/// 2. Legacy V3 `cbSize = NOTIFYICONDATAW_V3_SIZE` without `NIF_GUID` -> negotiate `NOTIFYICON_VERSION`.
pub fn register_tray_with_fallback(
    mut try_add_standard: impl FnMut() -> Result<(), u32>,
    mut try_set_version_4: impl FnMut() -> bool,
    mut try_set_version_3: impl FnMut(TrayStructMode) -> bool,
    mut delete_stale: impl FnMut(TrayStructMode),
    mut try_add_v3: impl FnMut() -> Result<(), u32>,
) -> Result<TrayActiveProfile, TrayAddError> {
    match try_add_standard() {
        Ok(()) => {
            if try_set_version_4() {
                Ok(TrayActiveProfile {
                    struct_mode: TrayStructMode::StandardNoGuid,
                    protocol: TrayProtocolMode::Version4,
                })
            } else {
                let _ = try_set_version_3(TrayStructMode::StandardNoGuid);
                Ok(TrayActiveProfile {
                    struct_mode: TrayStructMode::StandardNoGuid,
                    protocol: TrayProtocolMode::LegacyV3,
                })
            }
        }
        Err(standard_gle) => {
            delete_stale(TrayStructMode::StandardNoGuid);
            match try_add_v3() {
                Ok(()) => {
                    let _ = try_set_version_3(TrayStructMode::LegacyV3);
                    Ok(TrayActiveProfile {
                        struct_mode: TrayStructMode::LegacyV3,
                        protocol: TrayProtocolMode::LegacyV3,
                    })
                }
                Err(legacy_v3_gle) => Err(TrayAddError {
                    standard_gle,
                    legacy_v3_gle,
                }),
            }
        }
    }
}

/// Decoded high-level action for a `WM_TRAYICON` callback message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCallbackEvent {
    Ignore,
    RestoreWindow,
    OpenContextMenu { from_rbutton_up: bool },
}

/// Decodes `WM_TRAYICON`'s `lParam` under BOTH `NOTIFYICON_VERSION_4` (packed `LOWORD(lParam)` +
/// `HIWORD(lParam) == uID`) AND legacy V3 (`lParam` directly holds `WM_*` / `NIN_*`).
pub fn decode_tray_callback(
    lparam: isize,
    protocol: TrayProtocolMode,
    expected_uid: u32,
) -> TrayCallbackEvent {
    let raw = lparam as u32;
    let low = raw & 0xFFFF;
    let high = (raw >> 16) & 0xFFFF;
    let uid16 = expected_uid & 0xFFFF;

    let event_msg = match protocol {
        TrayProtocolMode::Version4 => {
            if high != 0 && high != uid16 {
                return TrayCallbackEvent::Ignore;
            }
            low
        }
        TrayProtocolMode::LegacyV3 => {
            if high == 0 {
                raw
            } else if uid16 != 0 && high == uid16 {
                // Graceful handling if a newer Explorer/shell still packs uID into HIWORD.
                low
            } else {
                return TrayCallbackEvent::Ignore;
            }
        }
    };

    match event_msg {
        TRAY_MSG_LBUTTONUP
        | TRAY_MSG_LBUTTONDBLCLK
        | TRAY_MSG_NIN_SELECT
        | TRAY_MSG_NIN_KEYSELECT
        | TRAY_MSG_NIN_BALLOONUSERCLICK => TrayCallbackEvent::RestoreWindow,
        TRAY_MSG_RBUTTONUP => TrayCallbackEvent::OpenContextMenu {
            from_rbutton_up: true,
        },
        TRAY_MSG_CONTEXTMENU => TrayCallbackEvent::OpenContextMenu {
            from_rbutton_up: false,
        },
        _ => TrayCallbackEvent::Ignore,
    }
}

/// Prevents duplicate tray context menus when Explorer delivers `WM_RBUTTONUP` immediately
/// followed by `WM_CONTEXTMENU` for the same right-click under V3/V4.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrayContextMenuGuard {
    last_rbutton_menu_closed_at: Option<Instant>,
}

impl TrayContextMenuGuard {
    pub const fn new() -> Self {
        Self {
            last_rbutton_menu_closed_at: None,
        }
    }

    pub fn should_open(&self, from_rbutton_up: bool, now: Instant) -> bool {
        if from_rbutton_up {
            return true;
        }
        match self.last_rbutton_menu_closed_at {
            Some(closed_at) => {
                now.saturating_duration_since(closed_at)
                    >= Duration::from_millis(TRAY_CONTEXT_MENU_PAIR_SUPPRESS_MS)
            }
            None => true,
        }
    }

    pub fn record_menu_closed(&mut self, from_rbutton_up: bool, now: Instant) {
        if from_rbutton_up {
            self.last_rbutton_menu_closed_at = Some(now);
        }
    }
}

/// Bounded non-blocking retry schedule (`500ms -> 1500ms -> 3000ms -> 6000ms`) for slow-boot
/// Explorer initialization or post-crash `TaskbarCreated` recovery.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrayRetryScheduler {
    next_index: usize,
    timer_armed: bool,
}

impl TrayRetryScheduler {
    pub const fn new() -> Self {
        Self {
            next_index: 0,
            timer_armed: false,
        }
    }

    #[inline]
    pub const fn attempts_scheduled(&self) -> usize {
        self.next_index
    }

    #[inline]
    pub const fn is_timer_armed(&self) -> bool {
        self.timer_armed
    }

    #[inline]
    pub const fn is_exhausted(&self) -> bool {
        self.next_index >= TRAY_RETRY_BACKOFF_MS.len()
    }

    /// Consumes the next backoff delay in milliseconds, returning `None` once all 4 retries are spent.
    pub fn schedule_next(&mut self) -> Option<u32> {
        let delay = *TRAY_RETRY_BACKOFF_MS.get(self.next_index)?;
        self.next_index += 1;
        self.timer_armed = true;
        Some(delay)
    }

    pub fn mark_timer_fired(&mut self) {
        self.timer_armed = false;
    }

    /// Resets retry progress on successful registration or a fresh `TaskbarCreated` broadcast.
    pub fn reset(&mut self) {
        self.next_index = 0;
        self.timer_armed = false;
    }
}

/// Strips `NIF_GUID` from a `NOTIFYICONDATAW.uFlags` mask so stale GUID-path caches never block `NIM_ADD`.
#[inline]
pub const fn sanitize_tray_flags_no_guid(u_flags: u32) -> u32 {
    u_flags & !TRAY_NIF_GUID_BIT
}

// ============================================================================
// Pure Global Hotkey Compatibility State Machines & Matchers
// ============================================================================

/// Transport-agnostic global hotkey slot specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HotkeySlotSpec {
    pub win32_id: i32,
    pub modifiers: u32,
    pub vk: u16,
}

impl HotkeySlotSpec {
    #[inline]
    pub const fn new(win32_id: i32, modifiers: u32, vk: u16) -> Self {
        Self {
            win32_id,
            modifiers: modifiers & HOTKEY_MOD_MASK,
            vk,
        }
    }

    #[inline]
    pub const fn is_bound(self) -> bool {
        self.vk != 0
    }
}

/// Effective registration mode for one global media hotkey slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum HotkeySlotStatus {
    /// Disabled globally, currently recording a new binding, or slot unbound.
    #[default]
    Inactive,
    /// Native Win32 `RegisterHotKey` succeeded with `MOD_NOREPEAT`.
    NativeNoRepeat,
    /// Native Win32 `RegisterHotKey` succeeded WITHOUT `MOD_NOREPEAT` (software repeat debounce active).
    NativeLegacyDebounced,
    /// Native `RegisterHotKey` failed, and `WH_KEYBOARD_LL` compatibility hook took over seamlessly.
    LowLevelHookFallback,
    /// Both native `RegisterHotKey` and `WH_KEYBOARD_LL` fallback failed.
    Conflict,
}

impl HotkeySlotStatus {
    #[inline]
    pub const fn is_conflict(self) -> bool {
        matches!(self, Self::Conflict)
    }

    #[inline]
    pub const fn is_ll_fallback(self) -> bool {
        matches!(self, Self::LowLevelHookFallback)
    }

    #[inline]
    pub const fn needs_software_repeat_debounce(self) -> bool {
        matches!(self, Self::NativeLegacyDebounced | Self::LowLevelHookFallback)
    }
}

/// Outcome of the native Win32 `RegisterHotKey` two-step attempt (with then without `MOD_NOREPEAT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeHotkeyAttempt {
    RegisteredNoRepeat,
    RegisteredLegacyDebounced { norepeat_err: u32 },
    Failed { norepeat_err: u32, legacy_err: u32 },
}

/// Tries `RegisterHotKey` with `modifiers | MOD_NOREPEAT`, then automatically retries without
/// `MOD_NOREPEAT` for Win7 / legacy keyboard driver / RDP / IME compatibility.
pub fn register_native_hotkey_with_fallback(
    spec: HotkeySlotSpec,
    mut try_register: impl FnMut(u32, u16) -> Result<(), u32>,
) -> NativeHotkeyAttempt {
    let base_mods = spec.modifiers & HOTKEY_MOD_MASK;
    match try_register(base_mods | HOTKEY_MOD_NOREPEAT, spec.vk) {
        Ok(()) => NativeHotkeyAttempt::RegisteredNoRepeat,
        Err(norepeat_err) => match try_register(base_mods, spec.vk) {
            Ok(()) => NativeHotkeyAttempt::RegisteredLegacyDebounced { norepeat_err },
            Err(legacy_err) => NativeHotkeyAttempt::Failed {
                norepeat_err,
                legacy_err,
            },
        },
    }
}

/// Result of synchronizing all 3 global hotkey slots across native `RegisterHotKey` and
/// opt-in-on-fallback `WH_KEYBOARD_LL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HotkeySyncOutcome {
    pub statuses: [HotkeySlotStatus; 3],
    pub ll_hook_active: bool,
}

impl HotkeySyncOutcome {
    #[inline]
    pub const fn conflicts(&self) -> [bool; 3] {
        [
            self.statuses[0].is_conflict(),
            self.statuses[1].is_conflict(),
            self.statuses[2].is_conflict(),
        ]
    }

    #[inline]
    pub const fn fallback_active(&self) -> [bool; 3] {
        [
            self.statuses[0].is_ll_fallback(),
            self.statuses[1].is_ll_fallback(),
            self.statuses[2].is_ll_fallback(),
        ]
    }
}

/// Synchronizes all 3 global hotkey slots using the full compatibility ladder:
/// - Unregisters prior native bindings first.
/// - When `!enabled || recording_active`: tears down LL fallback and returns all `Inactive`.
/// - For each bound slot: tries `RegisterHotKey` with `MOD_NOREPEAT`, then without `MOD_NOREPEAT`.
/// - Only installs `WH_KEYBOARD_LL` when at least one bound slot failed native `RegisterHotKey`.
/// - Marks a slot `Conflict` ONLY when BOTH `RegisterHotKey` AND `WH_KEYBOARD_LL` fail!
pub fn sync_hotkeys_with_fallback(
    enabled: bool,
    recording_active: bool,
    specs: [HotkeySlotSpec; 3],
    mut unregister_all_native: impl FnMut(),
    mut try_register_native: impl FnMut(HotkeySlotSpec, u32, u16) -> Result<(), u32>,
    mut sync_ll_fallback: impl FnMut([Option<HotkeySlotSpec>; 3]) -> Result<(), u32>,
) -> HotkeySyncOutcome {
    unregister_all_native();
    if !enabled || recording_active {
        let _ = sync_ll_fallback([None, None, None]);
        return HotkeySyncOutcome {
            statuses: [HotkeySlotStatus::Inactive; 3],
            ll_hook_active: false,
        };
    }

    let mut statuses = [HotkeySlotStatus::Inactive; 3];
    let mut ll_targets: [Option<HotkeySlotSpec>; 3] = [None, None, None];
    let mut need_ll = false;

    for (idx, spec) in specs.iter().copied().enumerate() {
        if !spec.is_bound() {
            continue;
        }
        match register_native_hotkey_with_fallback(spec, |mods, vk| {
            try_register_native(spec, mods, vk)
        }) {
            NativeHotkeyAttempt::RegisteredNoRepeat => {
                statuses[idx] = HotkeySlotStatus::NativeNoRepeat;
            }
            NativeHotkeyAttempt::RegisteredLegacyDebounced { .. } => {
                statuses[idx] = HotkeySlotStatus::NativeLegacyDebounced;
            }
            NativeHotkeyAttempt::Failed { .. } => {
                ll_targets[idx] = Some(spec);
                need_ll = true;
            }
        }
    }

    if !need_ll {
        let _ = sync_ll_fallback([None, None, None]);
        return HotkeySyncOutcome {
            statuses,
            ll_hook_active: false,
        };
    }

    match sync_ll_fallback(ll_targets) {
        Ok(()) => {
            for (idx, target) in ll_targets.iter().enumerate() {
                if target.is_some() {
                    statuses[idx] = HotkeySlotStatus::LowLevelHookFallback;
                }
            }
            HotkeySyncOutcome {
                statuses,
                ll_hook_active: true,
            }
        }
        Err(_) => {
            for (idx, target) in ll_targets.iter().enumerate() {
                if target.is_some() {
                    statuses[idx] = HotkeySlotStatus::Conflict;
                }
            }
            HotkeySyncOutcome {
                statuses,
                ll_hook_active: false,
            }
        }
    }
}

/// Builds a `HOTKEY_MOD_*` bitmask from live Ctrl/Alt/Shift/Win key states.
#[inline]
pub const fn build_modifier_mask(ctrl: bool, alt: bool, shift: bool, win: bool) -> u32 {
    (if alt { HOTKEY_MOD_ALT } else { 0 })
        | (if ctrl { HOTKEY_MOD_CONTROL } else { 0 })
        | (if shift { HOTKEY_MOD_SHIFT } else { 0 })
        | (if win { HOTKEY_MOD_WIN } else { 0 })
}

/// Strict key + modifier mask matcher used by `WH_KEYBOARD_LL` fallback.
#[inline]
pub const fn matches_hotkey_event(vk: u16, live_modifiers: u32, spec: HotkeySlotSpec) -> bool {
    spec.is_bound()
        && vk == spec.vk
        && (live_modifiers & HOTKEY_MOD_MASK) == (spec.modifiers & HOTKEY_MOD_MASK)
}

/// Software repeat debouncer (`>= 220ms`) used for legacy `RegisterHotKey` without `MOD_NOREPEAT`
/// and for `WH_KEYBOARD_LL` key repeat suppression.
#[derive(Clone, Copy, Debug)]
pub struct HotkeyRepeatDebouncer {
    min_interval_ms: u64,
    last_fired_ms: [Option<u64>; 3],
}

impl Default for HotkeyRepeatDebouncer {
    fn default() -> Self {
        Self::new(HOTKEY_REPEAT_DEBOUNCE_MS)
    }
}

impl HotkeyRepeatDebouncer {
    pub const fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_fired_ms: [None; 3],
        }
    }

    pub fn allow_fire(&mut self, slot_idx: usize, now_ms: u64) -> bool {
        let Some(entry) = self.last_fired_ms.get_mut(slot_idx) else {
            return false;
        };
        if let Some(prev) = *entry {
            if now_ms.saturating_sub(prev) < self.min_interval_ms {
                return false;
            }
        }
        *entry = Some(now_ms);
        true
    }

    pub fn reset(&mut self) {
        self.last_fired_ms = [None; 3];
    }
}

// ============================================================================
// Windows Runtime Compatibility Shims, Tray Helpers, and WH_KEYBOARD_LL Engine
// ============================================================================

#[cfg(target_os = "windows")]
mod win32_impl {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{mpsc, OnceLock};
    use std::thread::JoinHandle;
    use windows::core::{s, w, BOOL, GUID, HRESULT, Interface, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, WPARAM,
    };
    #[cfg(feature = "full-app")]
    use windows::Win32::Foundation::{SetLastError, WIN32_ERROR};
    use windows::Win32::Graphics::DirectComposition::IDCompositionDevice;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::{
        GetDC, GetDeviceCaps, MonitorFromWindow, ReleaseDC, HMONITOR, LOGPIXELSX,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThreadId, OpenProcessToken,
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE,
        TIMER_ALL_ACCESS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
        VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::Shell::{ExtractIconExW, NOTIFYICONDATAW};
    #[cfg(feature = "full-app")]
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO,
        NIIF_NOSOUND, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION,
        NOTIFYICON_VERSION_4,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DestroyIcon, FindWindowW, GetMessageW, GetSystemMetrics, LoadIconW,
        LoadImageW, PeekMessageW, PostMessageW, PostThreadMessageW, SetWindowsHookExW,
        UnhookWindowsHookEx, HICON, IDI_APPLICATION, IMAGE_ICON, KBDLLHOOKSTRUCT, LR_DEFAULTCOLOR,
        LR_SHARED, MSG, PM_NOREMOVE, SM_CXSMICON, SM_CYSMICON, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    /// Exact byte size of Vista/Win7-compatible V3 `NOTIFYICONDATAW` (`952` bytes on x64, `936` on x86),
    /// stopping immediately before `guidItem` and `hBalloonIcon`.
    pub const NOTIFYICONDATAW_V3_SIZE: u32 =
        std::mem::offset_of!(NOTIFYICONDATAW, guidItem) as u32;

    #[inline]
    pub const fn notify_icon_cb_size(mode: TrayStructMode) -> u32 {
        match mode {
            TrayStructMode::StandardNoGuid => std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            TrayStructMode::LegacyV3 => NOTIFYICONDATAW_V3_SIZE,
        }
    }

    unsafe fn load_proc<T>(module: HMODULE, sym: PCSTR) -> Option<T> {
        let proc = GetProcAddress(module, sym)?;
        Some(std::mem::transmute_copy(&proc))
    }

    unsafe fn loaded_or_load_module(name: PCWSTR) -> Option<HMODULE> {
        if let Ok(m) = GetModuleHandleW(name) {
            if !m.is_invalid() {
                return Some(m);
            }
        }
        LoadLibraryW(name).ok().filter(|m| !m.is_invalid())
    }

    // ---- Dynamic DPI APIs (Win10 1607+ -> Win8.1 shcore -> Win7 GDI fallback) ----

    type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;
    type GetDpiForSystemFn = unsafe extern "system" fn() -> u32;
    type GetDpiForMonitorFn = unsafe extern "system" fn(HMONITOR, u32, *mut u32, *mut u32) -> HRESULT;
    type SetProcessDpiAwarenessContextFn = unsafe extern "system" fn(isize) -> BOOL;
    type SetProcessDpiAwarenessFn = unsafe extern "system" fn(i32) -> HRESULT;
    type SetProcessDpiAwareFn = unsafe extern "system" fn() -> BOOL;

    fn fn_get_dpi_for_window() -> Option<GetDpiForWindowFn> {
        static CACHE: OnceLock<Option<GetDpiForWindowFn>> = OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let m = loaded_or_load_module(w!("user32.dll"))?;
            load_proc(m, s!("GetDpiForWindow"))
        })
    }

    fn fn_get_dpi_for_system() -> Option<GetDpiForSystemFn> {
        static CACHE: OnceLock<Option<GetDpiForSystemFn>> = OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let m = loaded_or_load_module(w!("user32.dll"))?;
            load_proc(m, s!("GetDpiForSystem"))
        })
    }

    fn fn_get_dpi_for_monitor() -> Option<GetDpiForMonitorFn> {
        static CACHE: OnceLock<Option<GetDpiForMonitorFn>> = OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let m = loaded_or_load_module(w!("shcore.dll"))?;
            load_proc(m, s!("GetDpiForMonitor"))
        })
    }

    /// Queries per-window DPI without a static Win10 `GetDpiForWindow` import:
    /// `user32!GetDpiForWindow` -> `shcore!GetDpiForMonitor` -> GDI `LOGPIXELSX` -> `96`.
    pub unsafe fn get_dpi_for_window(hwnd: HWND) -> u32 {
        if let Some(f) = fn_get_dpi_for_window() {
            let dpi = f(hwnd);
            if dpi > 0 {
                return dpi;
            }
        }
        if let Some(f) = fn_get_dpi_for_monitor() {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_invalid() {
                let mut dx = 0u32;
                let mut dy = 0u32;
                // MDT_EFFECTIVE_DPI = 0
                if f(hmon, 0, &mut dx, &mut dy).is_ok() && dx > 0 {
                    return dx;
                }
            }
        }
        let hdc = GetDC(Some(hwnd));
        if !hdc.is_invalid() {
            let px = GetDeviceCaps(Some(hdc), LOGPIXELSX);
            let _ = ReleaseDC(Some(hwnd), hdc);
            if px > 0 {
                return px as u32;
            }
        }
        96
    }

    /// Queries system DPI without a static Win10 `GetDpiForSystem` import:
    /// `user32!GetDpiForSystem` -> GDI `LOGPIXELSX` -> `96`.
    pub unsafe fn get_dpi_for_system() -> u32 {
        if let Some(f) = fn_get_dpi_for_system() {
            let dpi = f();
            if dpi > 0 {
                return dpi;
            }
        }
        let hdc = GetDC(None);
        if !hdc.is_invalid() {
            let px = GetDeviceCaps(Some(hdc), LOGPIXELSX);
            let _ = ReleaseDC(None, hdc);
            if px > 0 {
                return px as u32;
            }
        }
        96
    }

    /// Enables best available DPI awareness dynamically without hard Win10/Win8.1 static imports:
    /// `SetProcessDpiAwarenessContext(PMv2)` -> `SetProcessDpiAwareness(PM)` -> `SetProcessDPIAware()`.
    pub unsafe fn set_process_dpi_awareness_compat() {
        if let Some(user32) = loaded_or_load_module(w!("user32.dll")) {
            if let Some(f) = load_proc::<SetProcessDpiAwarenessContextFn>(
                user32,
                s!("SetProcessDpiAwarenessContext"),
            ) {
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4, PER_MONITOR_AWARE = -3
                if f(-4).as_bool() || f(-3).as_bool() {
                    return;
                }
            }
        }
        if let Some(shcore) = loaded_or_load_module(w!("shcore.dll")) {
            if let Some(f) =
                load_proc::<SetProcessDpiAwarenessFn>(shcore, s!("SetProcessDpiAwareness"))
            {
                // PROCESS_PER_MONITOR_DPI_AWARE = 2
                if f(2).is_ok() {
                    return;
                }
            }
        }
        if let Some(user32) = loaded_or_load_module(w!("user32.dll")) {
            if let Some(f) = load_proc::<SetProcessDpiAwareFn>(user32, s!("SetProcessDPIAware")) {
                let _ = f();
            }
        }
    }

    // ---- Dynamic UIPI Message Filter (Win7 ChangeWindowMessageFilterEx -> Vista fallback) ----

    type ChangeWindowMessageFilterExFn =
        unsafe extern "system" fn(HWND, u32, u32, *mut c_void) -> BOOL;
    type ChangeWindowMessageFilterFn = unsafe extern "system" fn(u32, u32) -> BOOL;

    /// Allows `msg` across UIPI / UAC boundaries using dynamic `GetProcAddress` on `user32.dll`
    /// (`ChangeWindowMessageFilterEx`, falling back to `ChangeWindowMessageFilter`).
    pub unsafe fn allow_window_message_uipi(hwnd: HWND, msg: u32) -> bool {
        if msg == 0 {
            return false;
        }
        static FILTER_EX: OnceLock<Option<ChangeWindowMessageFilterExFn>> = OnceLock::new();
        static FILTER_LEGACY: OnceLock<Option<ChangeWindowMessageFilterFn>> = OnceLock::new();

        let f_ex = *FILTER_EX.get_or_init(|| {
            let m = loaded_or_load_module(w!("user32.dll"))?;
            load_proc(m, s!("ChangeWindowMessageFilterEx"))
        });
        if let Some(f) = f_ex {
            // MSGFLT_ALLOW = 1
            return f(hwnd, msg, 1, std::ptr::null_mut()).as_bool();
        }
        let f_leg = *FILTER_LEGACY.get_or_init(|| {
            let m = loaded_or_load_module(w!("user32.dll"))?;
            load_proc(m, s!("ChangeWindowMessageFilter"))
        });
        if let Some(f) = f_leg {
            // MSGFLT_ADD = 1
            return f(msg, 1).as_bool();
        }
        false
    }

    // ---- Dynamic Process Power Throttling (Win8+ SetProcessInformation) ----

    type SetProcessInformationFn =
        unsafe extern "system" fn(HANDLE, i32, *const c_void, u32) -> BOOL;

    /// Applies Windows 10/11 EcoQoS process power throttling dynamically so Windows 7 never fails
    /// with a missing `kernel32.dll!SetProcessInformation` static import.
    pub unsafe fn set_process_power_throttling_compat(high_responsiveness: bool) -> bool {
        static CACHE: OnceLock<Option<SetProcessInformationFn>> = OnceLock::new();
        let Some(f) = *CACHE.get_or_init(|| {
            let m = loaded_or_load_module(w!("kernel32.dll"))?;
            load_proc(m, s!("SetProcessInformation"))
        }) else {
            return false;
        };
        let mask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
        let info = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if high_responsiveness { mask } else { 0 },
            StateMask: 0,
        };
        // ProcessPowerThrottling = 4
        f(
            GetCurrentProcess(),
            4,
            &info as *const PROCESS_POWER_THROTTLING_STATE as *const c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .as_bool()
    }

    // ---- Dynamic High-Resolution Waitable Timer (Win10 1803+ -> Win7 standard timer fallback) ----

    /// Creates a high-resolution waitable timer on Win10 1803+, transparently falling back to a
    /// standard waitable timer on Win7 / Win8 / older Win10 builds.
    pub unsafe fn create_waitable_timer_compat() -> Option<HANDLE> {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))
        .ok()
    }

    // ---- Dynamic DWM Window Attributes (Vista+ dwmapi, graceful Win10/11 attribute probes) ----

    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;

    fn fn_dwm_set_window_attribute() -> Option<DwmSetWindowAttributeFn> {
        static CACHE: OnceLock<Option<DwmSetWindowAttributeFn>> = OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let m = loaded_or_load_module(w!("dwmapi.dll"))?;
            load_proc(m, s!("DwmSetWindowAttribute"))
        })
    }

    /// Best-effort applies DWM immersive dark mode (attribute 20, falling back to Win10 1809-1909
    /// attribute 19) and optional Win11 corner/border suppression without failing on Win7/8/10.
    pub unsafe fn apply_dwm_window_attributes_compat(
        hwnd: HWND,
        is_light: bool,
        suppress_win11_chrome: bool,
    ) {
        let Some(f) = fn_dwm_set_window_attribute() else {
            return;
        };
        let dark_on: i32 = if is_light { 0 } else { 1 };
        // DWMWA_USE_IMMERSIVE_DARK_MODE = 20 (Win10 2004+ / Win11), legacy = 19 (Win10 1809..1909)
        let hr20 = f(
            hwnd,
            20,
            &dark_on as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        if hr20.is_err() {
            let _ = f(
                hwnd,
                19,
                &dark_on as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
        if suppress_win11_chrome {
            // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_DONOTROUND = 1
            let corner_pref: u32 = 1;
            let _ = f(
                hwnd,
                33,
                &corner_pref as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            // DWMWA_BORDER_COLOR = 34, DWMWA_COLOR_NONE = 0xFFFFFFFE
            let border_none: u32 = 0xFFFF_FFFE;
            let _ = f(
                hwnd,
                34,
                &border_none as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    // ---- Dynamic DirectComposition & Media Foundation DXGI Device Manager (Win8+ only!) ----

    type DCompositionCreateDeviceFn =
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
    type MfCreateDxgiDeviceManagerFn =
        unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT;

    fn fn_dcomp_create_device() -> Option<DCompositionCreateDeviceFn> {
        static CACHE: OnceLock<Option<DCompositionCreateDeviceFn>> = OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let m = loaded_or_load_module(w!("dcomp.dll"))?;
            load_proc(m, s!("DCompositionCreateDevice"))
        })
    }

    /// Returns `true` if `dcomp.dll!DCompositionCreateDevice` is available on this OS (Win8+).
    /// Used to avoid passing Win8+ `WS_EX_NOREDIRECTIONBITMAP` to `CreateWindowExW` on Win7.
    pub fn supports_direct_composition() -> bool {
        fn_dcomp_create_device().is_some()
    }

    /// Dynamically invokes `dcomp.dll!DCompositionCreateDevice` without statically importing `dcomp.dll`.
    pub unsafe fn try_create_dcomp_device(
        dxgi_device: &IDXGIDevice,
    ) -> Option<IDCompositionDevice> {
        let f = fn_dcomp_create_device()?;
        let mut raw_out: *mut c_void = std::ptr::null_mut();
        let hr = f(
            dxgi_device.as_raw(),
            &IDCompositionDevice::IID as *const GUID,
            &mut raw_out,
        );
        if hr.is_ok() && !raw_out.is_null() {
            Some(IDCompositionDevice::from_raw(raw_out))
        } else {
            None
        }
    }

    /// Dynamically invokes `mfplat.dll!MFCreateDXGIDeviceManager` (Win8+ only) so Win7 never
    /// fails with an `Entry Point Not Found` loader error on `mfplat.dll`.
    pub unsafe fn try_create_mf_dxgi_device_manager(
        reset_token: &mut u32,
    ) -> Option<IMFDXGIDeviceManager> {
        static CACHE: OnceLock<Option<MfCreateDxgiDeviceManagerFn>> = OnceLock::new();
        let f = (*CACHE.get_or_init(|| {
            let m = loaded_or_load_module(w!("mfplat.dll"))?;
            load_proc(m, s!("MFCreateDXGIDeviceManager"))
        }))?;
        let mut token = 0u32;
        let mut raw_out: *mut c_void = std::ptr::null_mut();
        let hr = f(&mut token, &mut raw_out);
        if hr.is_ok() && !raw_out.is_null() {
            *reset_token = token;
            Some(IMFDXGIDeviceManager::from_raw(raw_out))
        } else {
            None
        }
    }

    // ---- Reliable Tray Icon Loader & Shell_NotifyIconW Compatibility Wrappers ----

    /// Tray icon handle paired with ownership tracking and diagnostic source label.
    #[derive(Clone, Copy, Debug)]
    pub struct LoadedTrayIcon {
        pub handle: HICON,
        pub owned: bool,
        pub source: &'static str,
    }

    impl LoadedTrayIcon {
        pub const fn invalid() -> Self {
            Self {
                handle: HICON(std::ptr::null_mut()),
                owned: false,
                source: "none",
            }
        }

        #[inline]
        pub fn is_valid(&self) -> bool {
            !self.handle.is_invalid()
        }

        pub unsafe fn destroy_if_owned(&mut self) {
            if self.owned && !self.handle.is_invalid() {
                let _ = DestroyIcon(self.handle);
            }
            self.handle = HICON(std::ptr::null_mut());
            self.owned = false;
            self.source = "none";
        }
    }

    /// Returns `true` when Explorer's taskbar window (`Shell_TrayWnd`) is currently present.
    pub unsafe fn is_shell_tray_window_present() -> bool {
        FindWindowW(w!("Shell_TrayWnd"), None).is_ok_and(|h| !h.is_invalid())
    }

    /// Returns whether the current process token is elevated (Administrator), for tray diagnostics.
    pub unsafe fn is_current_process_elevated() -> Option<bool> {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return None;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok.then_some(elev.TokenIsElevated != 0)
    }

    /// Loads the system fallback icon (`IDI_APPLICATION`) preferring small-icon dimensions.
    pub unsafe fn load_system_fallback_icon() -> LoadedTrayIcon {
        let sm_cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let sm_cy = GetSystemMetrics(SM_CYSMICON).max(16);
        if let Ok(h) = LoadImageW(None, IDI_APPLICATION, IMAGE_ICON, sm_cx, sm_cy, LR_SHARED) {
            let icon = HICON(h.0);
            if !icon.is_invalid() {
                return LoadedTrayIcon {
                    handle: icon,
                    owned: false,
                    source: "sys_loadimage",
                };
            }
        }
        let handle = LoadIconW(None, IDI_APPLICATION)
            .ok()
            .filter(|h| !h.is_invalid())
            .unwrap_or_default();
        LoadedTrayIcon {
            handle,
            owned: false,
            source: if handle.is_invalid() { "none" } else { "sys_idi_app" },
        }
    }

    /// Loads the best available tray icon across legacy DPI/themes:
    /// `LoadImageW(#1, SM_CXSMICON)` -> `LoadIconW(#1)` -> `ExtractIconExW(exe)` -> `IDI_APPLICATION`.
    pub unsafe fn load_reliable_tray_icon(hinstance: HINSTANCE) -> LoadedTrayIcon {
        let sm_cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let sm_cy = GetSystemMetrics(SM_CYSMICON).max(16);

        if let Ok(h) = LoadImageW(
            Some(hinstance),
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            sm_cx,
            sm_cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            let icon = HICON(h.0);
            if !icon.is_invalid() {
                return LoadedTrayIcon {
                    handle: icon,
                    owned: false,
                    source: "res_loadimage",
                };
            }
        }

        if let Ok(icon) = LoadIconW(Some(hinstance), PCWSTR(1 as *const u16)) {
            if !icon.is_invalid() {
                return LoadedTrayIcon {
                    handle: icon,
                    owned: false,
                    source: "res_loadicon",
                };
            }
        }

        // Fallback 3: ExtractIconExW from the executable image itself (resilient on legacy themes/DPI).
        let mut path_buf = [0u16; 1024];
        let path_len = GetModuleFileNameW(Some(HMODULE(hinstance.0)), &mut path_buf) as usize;
        if path_len > 0 && path_len < path_buf.len() {
            path_buf[path_len] = 0;
            let mut large = HICON::default();
            let mut small = HICON::default();
            let extracted = ExtractIconExW(
                PCWSTR(path_buf.as_ptr()),
                0,
                Some(&mut large),
                Some(&mut small),
                1,
            );
            if extracted > 0 {
                if !small.is_invalid() {
                    if !large.is_invalid() && large.0 != small.0 {
                        let _ = DestroyIcon(large);
                    }
                    return LoadedTrayIcon {
                        handle: small,
                        owned: true,
                        source: "exe_extract_small",
                    };
                }
                if !large.is_invalid() {
                    return LoadedTrayIcon {
                        handle: large,
                        owned: true,
                        source: "exe_extract_large",
                    };
                }
            }
        }

        load_system_fallback_icon()
    }

    #[cfg(feature = "full-app")]
    fn build_nid_base(
        mode: TrayStructMode,
        hwnd: HWND,
        uid: u32,
        u_flags: u32,
    ) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: notify_icon_cb_size(mode),
            hWnd: hwnd,
            uID: uid,
            uFlags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS(
                sanitize_tray_flags_no_guid(u_flags),
            ),
            ..Default::default()
        }
    }

    #[cfg(feature = "full-app")]
    unsafe fn set_tray_version(hwnd: HWND, uid: u32, mode: TrayStructMode, version: u32) -> bool {
        let mut nid = build_nid_base(mode, hwnd, uid, 0);
        nid.Anonymous.uVersion = version;
        Shell_NotifyIconW(NIM_SETVERSION, &nid).as_bool()
    }

    /// Registers the tray icon with deterministic fallback (`StandardNoGuid` -> `LegacyV3`) and
    /// guarantees a non-null `HICON`.
    #[cfg(feature = "full-app")]
    pub unsafe fn add_tray_icon_compat(
        hwnd: HWND,
        uid: u32,
        callback_msg: u32,
        hicon: HICON,
        tooltip: &str,
    ) -> Result<TrayActiveProfile, TrayAddError> {
        let safe_icon = if hicon.is_invalid() {
            load_system_fallback_icon().handle
        } else {
            hicon
        };
        let encoded_tip = crate::encode_tray_tip_utf16(tooltip);
        let base_flags = (NIF_MESSAGE | NIF_ICON | NIF_TIP).0;
        let std_flags = base_flags | (NIF_SHOWTIP.0 & tray_tip_flags_for_mode(TrayStructMode::StandardNoGuid));
        let v3_flags = base_flags | (NIF_SHOWTIP.0 & tray_tip_flags_for_mode(TrayStructMode::LegacyV3));

        register_tray_with_fallback(
            || {
                let mut nid = build_nid_base(TrayStructMode::StandardNoGuid, hwnd, uid, std_flags);
                nid.uCallbackMessage = callback_msg;
                nid.hIcon = safe_icon;
                nid.szTip = encoded_tip;
                SetLastError(WIN32_ERROR(0));
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    Ok(())
                } else {
                    Err(GetLastError().0)
                }
            },
            || set_tray_version(hwnd, uid, TrayStructMode::StandardNoGuid, NOTIFYICON_VERSION_4),
            |mode| set_tray_version(hwnd, uid, mode, NOTIFYICON_VERSION),
            |mode| {
                let nid = build_nid_base(mode, hwnd, uid, 0);
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            },
            || {
                let mut nid = build_nid_base(TrayStructMode::LegacyV3, hwnd, uid, v3_flags);
                nid.uCallbackMessage = callback_msg;
                nid.hIcon = safe_icon;
                nid.szTip = encoded_tip;
                SetLastError(WIN32_ERROR(0));
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    Ok(())
                } else {
                    Err(GetLastError().0)
                }
            },
        )
    }

    #[cfg(feature = "full-app")]
    pub unsafe fn refresh_tray_icon_compat(
        hwnd: HWND,
        uid: u32,
        callback_msg: u32,
        hicon: HICON,
        tooltip: &str,
        mode: TrayStructMode,
    ) -> Result<(), u32> {
        let safe_icon = if hicon.is_invalid() {
            load_system_fallback_icon().handle
        } else {
            hicon
        };
        let flags = (NIF_MESSAGE | NIF_ICON | NIF_TIP).0 | tray_tip_flags_for_mode(mode);
        let mut nid = build_nid_base(mode, hwnd, uid, flags);
        nid.uCallbackMessage = callback_msg;
        nid.hIcon = safe_icon;
        nid.szTip = crate::encode_tray_tip_utf16(tooltip);
        SetLastError(WIN32_ERROR(0));
        if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            Ok(())
        } else {
            Err(GetLastError().0)
        }
    }

    #[cfg(feature = "full-app")]
    pub unsafe fn update_tray_tooltip_compat(
        hwnd: HWND,
        uid: u32,
        tooltip: &str,
        mode: TrayStructMode,
    ) -> Result<(), u32> {
        let flags = NIF_TIP.0 | tray_tip_flags_for_mode(mode);
        let mut nid = build_nid_base(mode, hwnd, uid, flags);
        nid.szTip = crate::encode_tray_tip_utf16(tooltip);
        SetLastError(WIN32_ERROR(0));
        if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            Ok(())
        } else {
            Err(GetLastError().0)
        }
    }

    #[cfg(feature = "full-app")]
    pub unsafe fn show_tray_balloon_compat(
        hwnd: HWND,
        uid: u32,
        title: &str,
        body: &str,
        mode: TrayStructMode,
    ) -> bool {
        let mut nid = build_nid_base(mode, hwnd, uid, NIF_INFO.0);
        nid.szInfo = crate::encode_tray_info_body_utf16(body);
        nid.szInfoTitle = crate::encode_tray_info_title_utf16(title);
        nid.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
    }

    #[cfg(feature = "full-app")]
    pub unsafe fn remove_tray_icon_compat(hwnd: HWND, uid: u32, mode: TrayStructMode) {
        let nid = build_nid_base(mode, hwnd, uid, 0);
        if !Shell_NotifyIconW(NIM_DELETE, &nid).as_bool() {
            // Best-effort secondary cleanup with the alternate struct size in case Explorer
            // registered under a different cbSize prior to recovery.
            let alt = match mode {
                TrayStructMode::StandardNoGuid => TrayStructMode::LegacyV3,
                TrayStructMode::LegacyV3 => TrayStructMode::StandardNoGuid,
            };
            let alt_nid = build_nid_base(alt, hwnd, uid, 0);
            let _ = Shell_NotifyIconW(NIM_DELETE, &alt_nid);
        }
    }

    // ---- Lightweight Opt-In-On-Fallback WH_KEYBOARD_LL Engine ----

    static LL_TARGET_HWND: AtomicUsize = AtomicUsize::new(0);
    static LL_TARGET_MSG: AtomicU32 = AtomicU32::new(0);
    static LL_SLOTS: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    static LL_HELD: [AtomicBool; 3] = [
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    ];
    static LL_LAST_FIRE_MS: [AtomicU64; 3] =
        [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

    #[inline]
    pub(crate) fn pack_ll_slot(spec: Option<HotkeySlotSpec>) -> u64 {
        match spec {
            Some(s) if s.is_bound() => {
                (1u64 << 63)
                    | (((s.win32_id as u16) as u64) << 32)
                    | (((s.modifiers & HOTKEY_MOD_MASK) as u64) << 16)
                    | (s.vk as u64)
            }
            _ => 0,
        }
    }

    #[inline]
    pub(crate) fn unpack_ll_slot(packed: u64) -> Option<HotkeySlotSpec> {
        if (packed >> 63) == 0 {
            return None;
        }
        let vk = (packed & 0xFFFF) as u16;
        if vk == 0 {
            return None;
        }
        let modifiers = ((packed >> 16) & 0xFFFF) as u32;
        let win32_id = ((packed >> 32) & 0xFFFF) as i32;
        Some(HotkeySlotSpec::new(win32_id, modifiers, vk))
    }

    #[inline]
    unsafe fn async_key_down(vk: u16) -> bool {
        (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0
    }

    unsafe fn current_async_modifier_mask() -> u32 {
        let ctrl = async_key_down(VK_CONTROL.0)
            || async_key_down(VK_LCONTROL.0)
            || async_key_down(VK_RCONTROL.0);
        let alt = async_key_down(VK_MENU.0)
            || async_key_down(VK_LMENU.0)
            || async_key_down(VK_RMENU.0);
        let shift = async_key_down(VK_SHIFT.0)
            || async_key_down(VK_LSHIFT.0)
            || async_key_down(VK_RSHIFT.0);
        let win = async_key_down(VK_LWIN.0) || async_key_down(VK_RWIN.0);
        build_modifier_mask(ctrl, alt, shift, win)
    }

    unsafe extern "system" fn ll_keyboard_proc(
        n_code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if n_code >= 0 && lparam.0 != 0 {
            let msg = wparam.0 as u32;
            let kbd = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kbd.vkCode as u16;

            if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                for idx in 0..3 {
                    if let Some(spec) = unpack_ll_slot(LL_SLOTS[idx].load(Ordering::Relaxed)) {
                        if spec.vk == vk {
                            LL_HELD[idx].store(false, Ordering::Relaxed);
                        }
                    }
                }
            } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                let mut any_vk_match = false;
                let mut unpacked: [Option<HotkeySlotSpec>; 3] = [None; 3];
                for idx in 0..3 {
                    if let Some(spec) = unpack_ll_slot(LL_SLOTS[idx].load(Ordering::Relaxed)) {
                        if spec.vk == vk {
                            any_vk_match = true;
                            unpacked[idx] = Some(spec);
                        }
                    }
                }

                // Fast path: 99.99% of keystrokes do not match any bound hotkey -> zero extra syscalls.
                if any_vk_match {
                    let live_mods = current_async_modifier_mask();
                    let now_ms = GetTickCount64();
                    let target_hwnd_raw = LL_TARGET_HWND.load(Ordering::Acquire);
                    let target_msg = LL_TARGET_MSG.load(Ordering::Acquire);

                    if target_hwnd_raw != 0 && target_msg != 0 {
                        for idx in 0..3 {
                            if let Some(spec) = unpacked[idx] {
                                if matches_hotkey_event(vk, live_mods, spec) {
                                    let was_held = LL_HELD[idx].swap(true, Ordering::AcqRel);
                                    if !was_held {
                                        let prev = LL_LAST_FIRE_MS[idx].load(Ordering::Relaxed);
                                        if prev == 0
                                            || now_ms.saturating_sub(prev)
                                                >= HOTKEY_REPEAT_DEBOUNCE_MS
                                        {
                                            LL_LAST_FIRE_MS[idx].store(now_ms, Ordering::Relaxed);
                                            let _ = PostMessageW(
                                                Some(HWND(target_hwnd_raw as *mut c_void)),
                                                target_msg,
                                                WPARAM(spec.win32_id as usize),
                                                LPARAM(0),
                                            );
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Always pass through cleanly so unrelated keys and foreground modifier states stay intact.
        CallNextHookEx(None, n_code, wparam, lparam)
    }

    /// Lightweight `WH_KEYBOARD_LL` fallback engine running on its own minimal message-pump thread.
    /// Installed strictly on demand when at least one enabled hotkey slot fails `RegisterHotKey`,
    /// and torn down cleanly via `PostThreadMessageW(WM_QUIT)` on disable or `Drop`.
    pub struct LowLevelHotkeyFallback {
        thread_id: Option<u32>,
        join_handle: Option<JoinHandle<()>>,
    }

    impl Default for LowLevelHotkeyFallback {
        fn default() -> Self {
            Self::new()
        }
    }

    impl LowLevelHotkeyFallback {
        pub const fn new() -> Self {
            Self {
                thread_id: None,
                join_handle: None,
            }
        }

        #[inline]
        pub fn is_running(&self) -> bool {
            self.thread_id.is_some()
        }

        /// Publishes the active fallback slot set; starts the hook thread iff any slot is `Some`,
        /// and stops it immediately when all slots are `None`.
        pub fn sync(
            &mut self,
            target_hwnd: HWND,
            fallback_msg: u32,
            slots: [Option<HotkeySlotSpec>; 3],
        ) -> Result<(), u32> {
            let any_active = slots.iter().any(|s| s.is_some_and(|b| b.is_bound()));
            if !any_active || target_hwnd.0.is_null() {
                self.stop();
                return Ok(());
            }

            LL_TARGET_HWND.store(target_hwnd.0 as usize, Ordering::Release);
            LL_TARGET_MSG.store(fallback_msg, Ordering::Release);
            for (idx, spec) in slots.iter().copied().enumerate() {
                LL_SLOTS[idx].store(pack_ll_slot(spec), Ordering::Release);
                LL_HELD[idx].store(false, Ordering::Release);
                LL_LAST_FIRE_MS[idx].store(0, Ordering::Release);
            }

            if self.thread_id.is_some() {
                return Ok(());
            }

            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, u32>>(1);
            let handle = std::thread::Builder::new()
                .name("am-hotkey-ll-fallback".to_string())
                .spawn(move || unsafe {
                    let tid = GetCurrentThreadId();
                    // Force Win32 thread message queue creation before signaling ready so
                    // PostThreadMessageW(WM_QUIT) from stop() can never race with startup.
                    let mut dummy = MSG::default();
                    let _ = PeekMessageW(&mut dummy, None, 0, 0, PM_NOREMOVE);

                    let hmod = GetModuleHandleW(None).ok().map(HINSTANCE::from);
                    let hook = match SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(ll_keyboard_proc),
                        hmod,
                        0,
                    ) {
                        Ok(h) => h,
                        Err(_) => {
                            let gle = GetLastError().0;
                            let _ = ready_tx.send(Err(if gle != 0 { gle } else { 1 }));
                            return;
                        }
                    };

                    let _ = ready_tx.send(Ok(tid));

                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == WM_QUIT {
                            break;
                        }
                    }
                    let _ = UnhookWindowsHookEx(hook);
                })
                .map_err(|_| 1u32)?;

            match ready_rx.recv_timeout(Duration::from_millis(800)) {
                Ok(Ok(tid)) => {
                    self.thread_id = Some(tid);
                    self.join_handle = Some(handle);
                    Ok(())
                }
                Ok(Err(gle)) => {
                    let _ = handle.join();
                    self.clear_globals();
                    Err(gle)
                }
                Err(_) => {
                    self.clear_globals();
                    Err(0x0000_05B4) // ERROR_TIMEOUT
                }
            }
        }

        pub fn stop(&mut self) {
            self.clear_globals();
            if let Some(tid) = self.thread_id.take() {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }

        fn clear_globals(&self) {
            LL_TARGET_HWND.store(0, Ordering::Release);
            LL_TARGET_MSG.store(0, Ordering::Release);
            for idx in 0..3 {
                LL_SLOTS[idx].store(0, Ordering::Release);
                LL_HELD[idx].store(false, Ordering::Release);
                LL_LAST_FIRE_MS[idx].store(0, Ordering::Release);
            }
        }
    }

    impl Drop for LowLevelHotkeyFallback {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Monotonic millisecond timestamp matching `GetTickCount64` (available since Vista/Win7).
    #[inline]
    pub fn monotonic_ms() -> u64 {
        unsafe { GetTickCount64() }
    }
}

#[cfg(target_os = "windows")]
pub use win32_impl::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_v3_and_v4_message_decoding_handles_both_protocols_cleanly() {
        const UID: u32 = 1;

        // 1. Legacy V3 protocol: lParam directly holds WM_* / NIN_* messages (HIWORD == 0)
        assert_eq!(
            decode_tray_callback(TRAY_MSG_LBUTTONUP as isize, TrayProtocolMode::LegacyV3, UID),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(
                TRAY_MSG_LBUTTONDBLCLK as isize,
                TrayProtocolMode::LegacyV3,
                UID
            ),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(TRAY_MSG_NIN_SELECT as isize, TrayProtocolMode::LegacyV3, UID),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(
                TRAY_MSG_NIN_BALLOONUSERCLICK as isize,
                TrayProtocolMode::LegacyV3,
                UID
            ),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(TRAY_MSG_RBUTTONUP as isize, TrayProtocolMode::LegacyV3, UID),
            TrayCallbackEvent::OpenContextMenu {
                from_rbutton_up: true
            }
        );
        assert_eq!(
            decode_tray_callback(
                TRAY_MSG_CONTEXTMENU as isize,
                TrayProtocolMode::LegacyV3,
                UID
            ),
            TrayCallbackEvent::OpenContextMenu {
                from_rbutton_up: false
            }
        );

        // 2. NOTIFYICON_VERSION_4 protocol: LOWORD(lParam) = event, HIWORD(lParam) = uID
        let pack_v4 = |uid: u32, ev: u32| -> isize { (((uid & 0xFFFF) << 16) | (ev & 0xFFFF)) as isize };
        assert_eq!(
            decode_tray_callback(pack_v4(UID, TRAY_MSG_NIN_SELECT), TrayProtocolMode::Version4, UID),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(
                pack_v4(UID, TRAY_MSG_NIN_KEYSELECT),
                TrayProtocolMode::Version4,
                UID
            ),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(pack_v4(UID, TRAY_MSG_LBUTTONUP), TrayProtocolMode::Version4, UID),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(
                pack_v4(UID, TRAY_MSG_LBUTTONDBLCLK),
                TrayProtocolMode::Version4,
                UID
            ),
            TrayCallbackEvent::RestoreWindow
        );
        assert_eq!(
            decode_tray_callback(
                pack_v4(UID, TRAY_MSG_CONTEXTMENU),
                TrayProtocolMode::Version4,
                UID
            ),
            TrayCallbackEvent::OpenContextMenu {
                from_rbutton_up: false
            }
        );
        assert_eq!(
            decode_tray_callback(pack_v4(UID, TRAY_MSG_RBUTTONUP), TrayProtocolMode::Version4, UID),
            TrayCallbackEvent::OpenContextMenu {
                from_rbutton_up: true
            }
        );
        // Mismatched icon ID under V4 must be ignored
        assert_eq!(
            decode_tray_callback(pack_v4(99, TRAY_MSG_NIN_SELECT), TrayProtocolMode::Version4, UID),
            TrayCallbackEvent::Ignore
        );
        // Unrelated mouse move event must be ignored in both protocols
        assert_eq!(
            decode_tray_callback(pack_v4(UID, 0x0200), TrayProtocolMode::Version4, UID),
            TrayCallbackEvent::Ignore
        );
        assert_eq!(
            decode_tray_callback(0x0200, TrayProtocolMode::LegacyV3, UID),
            TrayCallbackEvent::Ignore
        );
    }

    #[test]
    fn tray_registration_fallback_ladder_covers_v4_v3_and_error() {
        // Case 1: StandardNoGuid + V4 succeeds on first try
        let profile = register_tray_with_fallback(
            || Ok(()),
            || true,
            |_| panic!("should not downgrade to V3"),
            |_| panic!("should not delete when standard succeeded"),
            || panic!("should not run V3 add"),
        )
        .expect("standard V4");
        assert_eq!(
            profile,
            TrayActiveProfile {
                struct_mode: TrayStructMode::StandardNoGuid,
                protocol: TrayProtocolMode::Version4,
            }
        );

        // Case 2: StandardNoGuid succeeds, NIM_SETVERSION(4) rejected -> falls back to V3 protocol
        let mut set_v3_called = false;
        let profile = register_tray_with_fallback(
            || Ok(()),
            || false,
            |mode| {
                set_v3_called = mode == TrayStructMode::StandardNoGuid;
                true
            },
            |_| {},
            || panic!("should not re-add V3 struct when standard add succeeded"),
        )
        .expect("standard add + V3 version");
        assert!(set_v3_called);
        assert_eq!(
            profile,
            TrayActiveProfile {
                struct_mode: TrayStructMode::StandardNoGuid,
                protocol: TrayProtocolMode::LegacyV3,
            }
        );

        // Case 3: StandardNoGuid rejected (e.g. legacy Win7 shell) -> deletes stale + adds LegacyV3 struct
        let mut deleted_std = false;
        let mut set_v3_legacy = false;
        let profile = register_tray_with_fallback(
            || Err(0x57),
            || false,
            |mode| {
                set_v3_legacy = mode == TrayStructMode::LegacyV3;
                true
            },
            |mode| deleted_std = mode == TrayStructMode::StandardNoGuid,
            || Ok(()),
        )
        .expect("legacy V3 fallback");
        assert!(deleted_std);
        assert!(set_v3_legacy);
        assert_eq!(
            profile,
            TrayActiveProfile {
                struct_mode: TrayStructMode::LegacyV3,
                protocol: TrayProtocolMode::LegacyV3,
            }
        );

        // Case 4: Both fail -> preserves both Win32 GLE codes for diagnostics
        let err = register_tray_with_fallback(
            || Err(0x0000_05B4),
            || false,
            |_| false,
            |_| {},
            || Err(0x0000_05B4),
        )
        .expect_err("both failed");
        assert_eq!(
            err,
            TrayAddError {
                standard_gle: 0x05B4,
                legacy_v3_gle: 0x05B4,
            }
        );

        // NIF_GUID must always be stripped by sanitize_tray_flags_no_guid
        assert_eq!(sanitize_tray_flags_no_guid(0x0007 | TRAY_NIF_GUID_BIT), 0x0007);
    }

    #[test]
    fn tray_context_menu_guard_suppresses_paired_wm_contextmenu_only_within_window() {
        let mut guard = TrayContextMenuGuard::new();
        let t0 = Instant::now();
        assert!(guard.should_open(true, t0));
        assert!(guard.should_open(false, t0));

        guard.record_menu_closed(true, t0);
        // Immediate paired WM_CONTEXTMENU from same right-click is suppressed
        assert!(!guard.should_open(false, t0 + Duration::from_millis(50)));
        // Fresh right-click always opens immediately
        assert!(guard.should_open(true, t0 + Duration::from_millis(50)));
        // Standalone keyboard WM_CONTEXTMENU after window opens cleanly
        assert!(guard.should_open(false, t0 + Duration::from_millis(300)));
    }

    #[test]
    fn tray_retry_scheduler_follows_bounded_backoff_and_resets_cleanly() {
        let mut sched = TrayRetryScheduler::new();
        assert!(!sched.is_exhausted());
        assert_eq!(sched.schedule_next(), Some(500));
        assert!(sched.is_timer_armed());
        sched.mark_timer_fired();
        assert!(!sched.is_timer_armed());
        assert_eq!(sched.schedule_next(), Some(1500));
        assert_eq!(sched.schedule_next(), Some(3000));
        assert_eq!(sched.schedule_next(), Some(5000));
        assert_eq!(sched.schedule_next(), Some(10000));
        assert_eq!(sched.schedule_next(), Some(15000));
        assert_eq!(sched.schedule_next(), Some(30000));
        assert!(sched.is_exhausted());
        assert_eq!(sched.schedule_next(), None);
        assert_eq!(sched.attempts_scheduled(), 7);
        assert!(TRAY_RETRY_BACKOFF_MS.iter().copied().sum::<u32>() >= 60_000);
        assert_eq!(tray_tip_flags_for_mode(TrayStructMode::StandardNoGuid), TRAY_NIF_SHOWTIP_BIT);
        assert_eq!(tray_tip_flags_for_mode(TrayStructMode::LegacyV3), 0);

        sched.reset();
        assert!(!sched.is_exhausted());
        assert!(!sched.is_timer_armed());
        assert_eq!(sched.schedule_next(), Some(500));
    }

    #[test]
    fn bundled_app_icon_ico_has_uncompressed_dib_small_entries_and_loads_via_win32() {
        let ico_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("icons")
            .join("icon.ico");
        let data = std::fs::read(&ico_path).expect("read icons/icon.ico");
        assert!(data.len() >= 22, "icon.ico too small");
        let reserved = u16::from_le_bytes([data[0], data[1]]);
        let kind = u16::from_le_bytes([data[2], data[3]]);
        let count = u16::from_le_bytes([data[4], data[5]]) as usize;
        assert_eq!(reserved, 0);
        assert_eq!(kind, 1);
        assert!(count >= 6, "expected multi-size ICO, got {count}");

        let mut dib_sizes = Vec::new();
        let mut has_256 = false;
        for i in 0..count {
            let e = &data[6 + i * 16..6 + (i + 1) * 16];
            let w = if e[0] == 0 { 256u32 } else { e[0] as u32 };
            let h = if e[1] == 0 { 256u32 } else { e[1] as u32 };
            let bpp = u16::from_le_bytes([e[6], e[7]]);
            let sz = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
            let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
            assert!(off + sz <= data.len(), "entry {i} out of bounds");
            let payload = &data[off..off + sz];
            if w <= 64 {
                assert_eq!(w, h);
                assert_eq!(bpp, 32);
                assert_ne!(
                    &payload[..4],
                    b"\x89PNG",
                    "small ICO entry {w}x{h} must be uncompressed BMP/DIB for Win7/Win10 shells"
                );
                let bi_size = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let bi_height = i32::from_le_bytes(payload[8..12].try_into().unwrap());
                let bi_bpp = u16::from_le_bytes(payload[14..16].try_into().unwrap());
                let bi_comp = u32::from_le_bytes(payload[16..20].try_into().unwrap());
                assert_eq!(bi_size, 40);
                assert_eq!(bi_height, (h * 2) as i32);
                assert_eq!(bi_bpp, 32);
                assert_eq!(bi_comp, 0);
                dib_sizes.push(w);
            } else if w == 256 && h == 256 {
                has_256 = true;
            }
        }
        for req in [16u32, 24, 32, 48, 64] {
            assert!(dib_sizes.contains(&req), "missing uncompressed DIB {req}x{req}");
        }
        assert!(has_256, "missing 256x256 entry");

        #[cfg(windows)]
        unsafe {
            use windows::core::PCWSTR;
            use windows::Win32::UI::WindowsAndMessaging::{
                DestroyIcon, LoadImageW, HICON, IMAGE_ICON, LR_LOADFROMFILE,
            };
            let mut wide: Vec<u16> = ico_path.as_os_str().to_string_lossy().encode_utf16().collect();
            wide.push(0);
            for dim in [16i32, 32] {
                let h = LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, dim, dim, LR_LOADFROMFILE)
                    .expect("LoadImageW must decode rebuilt icon.ico");
                let icon = HICON(h.0);
                assert!(!icon.is_invalid(), "decoded {dim}x{dim} icon handle invalid");
                let _ = DestroyIcon(icon);
            }
        }
    }

    #[test]
    fn hotkey_fallback_ladder_covers_norepeat_legacy_ll_hook_and_zero_false_positives() {
        let specs = [
            HotkeySlotSpec::new(1001, HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, b'P' as u16),
            HotkeySlotSpec::new(1002, HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, 0x27),
            HotkeySlotSpec::new(1003, HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, 0x25),
        ];

        // 1. Slot 0 succeeds with MOD_NOREPEAT; Slot 1 rejects MOD_NOREPEAT (Win7/RDP) and succeeds
        //    without it; Slot 2 is occupied natively -> LL hook fallback activates ONLY for Slot 2 -> ZERO conflicts!
        let mut seen_ll_targets = None;
        let out = sync_hotkeys_with_fallback(
            true,
            false,
            specs,
            || {},
            |spec, mods, _vk| match spec.win32_id {
                1001 => Ok(()),
                1002 => {
                    if (mods & HOTKEY_MOD_NOREPEAT) != 0 {
                        Err(1004) // ERROR_INVALID_FLAGS
                    } else {
                        Ok(())
                    }
                }
                1003 => Err(1409), // ERROR_HOTKEY_ALREADY_REGISTERED
                _ => Err(1),
            },
            |targets| {
                seen_ll_targets = Some(targets);
                Ok(())
            },
        );
        assert_eq!(
            out.statuses,
            [
                HotkeySlotStatus::NativeNoRepeat,
                HotkeySlotStatus::NativeLegacyDebounced,
                HotkeySlotStatus::LowLevelHookFallback,
            ]
        );
        assert!(out.ll_hook_active);
        assert_eq!(out.conflicts(), [false, false, false]);
        assert_eq!(out.fallback_active(), [false, false, true]);
        assert_eq!(seen_ll_targets, Some([None, None, Some(specs[2])]));

        // 2. When ALL slots succeed natively, LL hook must be explicitly torn down (opt-in-on-fallback only!)
        let mut cleared_ll = false;
        let out_native = sync_hotkeys_with_fallback(
            true,
            false,
            specs,
            || {},
            |_spec, _mods, _vk| Ok(()),
            |targets| {
                cleared_ll = targets == [None, None, None];
                Ok(())
            },
        );
        assert!(cleared_ll);
        assert!(!out_native.ll_hook_active);
        assert_eq!(out_native.conflicts(), [false, false, false]);
        assert_eq!(out_native.fallback_active(), [false, false, false]);

        // 3. Only when BOTH RegisterHotKey AND LL fallback fail is conflict=true reported!
        let out_conflict = sync_hotkeys_with_fallback(
            true,
            false,
            specs,
            || {},
            |spec, _mods, _vk| if spec.win32_id == 1002 { Err(1409) } else { Ok(()) },
            |_targets| Err(5), // ERROR_ACCESS_DENIED
        );
        assert!(!out_conflict.ll_hook_active);
        assert_eq!(out_conflict.conflicts(), [false, true, false]);
        assert_eq!(out_conflict.fallback_active(), [false, false, false]);

        // 4. Disabled or recording tears down LL hook and reports all Inactive with zero conflicts
        let mut disabled_cleared_ll = false;
        let out_disabled = sync_hotkeys_with_fallback(
            false,
            false,
            specs,
            || {},
            |_, _, _| panic!("must not register when disabled"),
            |targets| {
                disabled_cleared_ll = targets == [None, None, None];
                Ok(())
            },
        );
        assert!(disabled_cleared_ll);
        assert_eq!(out_disabled.statuses, [HotkeySlotStatus::Inactive; 3]);
    }

    #[test]
    fn hotkey_repeat_debouncer_and_strict_modifier_matcher() {
        let mut deb = HotkeyRepeatDebouncer::default();
        assert!(deb.allow_fire(0, 1000));
        assert!(!deb.allow_fire(0, 1050));
        assert!(!deb.allow_fire(0, 1219));
        assert!(deb.allow_fire(0, 1220));
        // Independent per-slot tracking
        assert!(deb.allow_fire(1, 1050));
        deb.reset();
        assert!(deb.allow_fire(0, 1250));

        let spec = HotkeySlotSpec::new(1001, HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, b'P' as u16);
        let ctrl_alt = build_modifier_mask(true, true, false, false);
        let ctrl_alt_shift = build_modifier_mask(true, true, true, false);
        let ctrl_only = build_modifier_mask(true, false, false, false);
        assert!(matches_hotkey_event(b'P' as u16, ctrl_alt, spec));
        assert!(!matches_hotkey_event(b'P' as u16, ctrl_alt_shift, spec));
        assert!(!matches_hotkey_event(b'P' as u16, ctrl_only, spec));
        assert!(!matches_hotkey_event(b'Q' as u16, ctrl_alt, spec));

        // Bare media key (0 modifiers) must NOT fire if Ctrl/Alt is held
        let media_spec = HotkeySlotSpec::new(1001, 0, 0xB3);
        assert!(matches_hotkey_event(0xB3, 0, media_spec));
        assert!(!matches_hotkey_event(0xB3, ctrl_only, media_spec));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn notify_icon_v3_struct_size_and_ll_slot_packing_are_exact() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(NOTIFYICONDATAW_V3_SIZE, 952);

        assert!(notify_icon_cb_size(TrayStructMode::StandardNoGuid) > NOTIFYICONDATAW_V3_SIZE);

        let spec = HotkeySlotSpec::new(1002, HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT, 0x27);
        let packed = pack_ll_slot(Some(spec));
        assert_eq!(unpack_ll_slot(packed), Some(spec));
        assert_eq!(unpack_ll_slot(pack_ll_slot(None)), None);
        assert_eq!(
            unpack_ll_slot(pack_ll_slot(Some(HotkeySlotSpec::new(1001, 0, 0)))),
            None
        );

        // Runtime DPI and fallback icon helpers must return valid non-zero values on Windows
        unsafe {
            assert!(get_dpi_for_system() >= 96);
            assert!(load_system_fallback_icon().is_valid());
        }
    }

    #[test]
    fn app_manifest_declares_win7_win8_win81_and_win10_11_supported_os_guids() {
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("app.manifest");
        let manifest = std::fs::read_to_string(&manifest_path).expect("read app.manifest");
        for (label, guid) in [
            ("Windows 7", WIN7_SUPPORTED_OS_GUID),
            ("Windows 8", WIN8_SUPPORTED_OS_GUID),
            ("Windows 8.1", WIN81_SUPPORTED_OS_GUID),
            ("Windows 10/11", WIN10_11_SUPPORTED_OS_GUID),
        ] {
            assert!(
                manifest.contains(guid),
                "app.manifest must declare {label} <supportedOS Id=\"{guid}\" />"
            );
        }
    }
}
