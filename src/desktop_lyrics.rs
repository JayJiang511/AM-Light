//! Floating desktop lyrics overlay (`桌面悬浮歌词`).
//!
//! The main UI thread owns a [`DesktopLyricsBridge`]. Whenever lyrics, track metadata, play state,
//! playhead anchor or overlay settings change, it pushes one [`DesktopLyricsSnapshot`] to a
//! dedicated Win32 thread. That thread owns a `WS_EX_LAYERED` popup window, extrapolates the lyric
//! clock from the snapshot's `(anchor_sec, anchor_at)` pair and renders with Direct2D into a WIC
//! bitmap that is copied into a premultiplied DIB for `UpdateLayeredWindow`. The main thread does
//! no per-frame work for the overlay, and the overlay thread sleeps in the kernel whenever nothing
//! on screen can change (paused, line-synced lyrics between lines, no lyrics).
//!
//! Overlay → main communication is `PostMessageW(main_hwnd, WM_APP_DESKTOP_LYRICS_CMD, cmd, pos)`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::lyrics::ParsedLyrics;

use windows::core::{s, w, HSTRING};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDeviceCaps,
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, ReleaseDC, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, LOGPIXELSX, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
    TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, MsgWaitForMultipleObjectsEx, PeekMessageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, UpdateLayeredWindow, GWL_EXSTYLE, HWND_TOPMOST, IDC_HAND,
    IDC_SIZEALL, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_APP, WM_CAPTURECHANGED, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_QUIT, WM_SETCURSOR, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

// ============================================================================================
// Settings bounds & IPC
// ============================================================================================

pub const FONT_SIZE_MIN: f32 = 18.0;
pub const FONT_SIZE_MAX: f32 = 48.0;
pub const FONT_SIZE_DEFAULT: f32 = 28.0;
pub const FONT_SIZE_STEP: f32 = 2.0;
pub const OPACITY_MIN: f32 = 0.35;
pub const OPACITY_MAX: f32 = 1.0;
pub const OPACITY_DEFAULT: f32 = 0.95;

/// Posted by the overlay thread to the main window. `wparam` = [`DesktopLyricsCommand`],
/// `lparam` = [`pack_screen_pos`] for [`DesktopLyricsCommand::Moved`].
pub const WM_APP_DESKTOP_LYRICS_CMD: u32 = 0x8035;

/// Overlay-private messages (only ever sent to the overlay's own window class).
const WM_DL_SNAPSHOT: u32 = WM_APP + 0x31;
const WM_DL_QUIT: u32 = WM_APP + 0x32;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
const MAX_STATIC_WAIT: Duration = Duration::from_secs(2);
const HOVER_FADE_SEC: f32 = 0.16;
const DRAG_THRESHOLD_PX: i32 = 3;
/// Clock disagreement (seconds) above which a new playhead anchor is pushed to the overlay.
pub const CLOCK_RESYNC_TOLERANCE_SEC: f64 = 0.04;

#[inline]
pub fn clamp_font_size(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
    } else {
        FONT_SIZE_DEFAULT
    }
}

#[inline]
pub fn clamp_opacity(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(OPACITY_MIN, OPACITY_MAX)
    } else {
        OPACITY_DEFAULT
    }
}

#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DesktopLyricsCommand {
    Prev = 1,
    PlayPause = 2,
    Next = 3,
    FontDown = 4,
    FontUp = 5,
    Lock = 6,
    Close = 7,
    Moved = 8,
}

impl DesktopLyricsCommand {
    pub const ALL: [Self; 8] = [
        Self::Prev,
        Self::PlayPause,
        Self::Next,
        Self::FontDown,
        Self::FontUp,
        Self::Lock,
        Self::Close,
        Self::Moved,
    ];

    pub fn from_wparam(w: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|c| *c as usize == w)
    }
}

/// Packs signed screen coordinates into an `LPARAM` (16 bits each, like `MAKELPARAM`).
#[inline]
pub fn pack_screen_pos(pos: [i32; 2]) -> isize {
    let x = pos[0].clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
    let y = pos[1].clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
    ((y << 16) | x) as i32 as isize
}

#[inline]
pub fn unpack_screen_pos(lp: isize) -> [i32; 2] {
    let v = lp as u32;
    [(v & 0xFFFF) as u16 as i16 as i32, (v >> 16) as u16 as i16 as i32]
}

// ============================================================================================
// Lyrics model
// ============================================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopLyricWord {
    pub start_sec: f64,
    pub end_sec: f64,
    pub utf16_start: u32,
    pub utf16_len: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopLyricLine {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub translation: Option<String>,
    /// Empty for line-synced lyrics (whole line highlights at once).
    pub words: Vec<DesktopLyricWord>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DesktopLyricsTrack {
    pub lines: Vec<DesktopLyricLine>,
}

impl DesktopLyricsTrack {
    pub fn from_parsed(parsed: &ParsedLyrics) -> Self {
        let mut lines: Vec<DesktopLyricLine> = parsed
            .lines
            .iter()
            .filter(|l| l.start_sec.is_finite() && !l.text.trim().is_empty())
            .map(|l| {
                let text_len = l.text.encode_utf16().count() as u32;
                let words: Vec<DesktopLyricWord> = if l.has_word_sync {
                    l.syllables
                        .iter()
                        .filter(|s| s.utf16_len > 0)
                        .map(|s| DesktopLyricWord {
                            start_sec: s.start_sec,
                            end_sec: s.end_sec,
                            utf16_start: s.utf16_start,
                            utf16_len: s.utf16_len,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let words_valid = words.iter().all(|w| {
                    w.start_sec.is_finite()
                        && w.end_sec.is_finite()
                        && w.end_sec >= w.start_sec
                        && w.utf16_start.saturating_add(w.utf16_len) <= text_len
                });
                DesktopLyricLine {
                    start_sec: l.start_sec,
                    end_sec: if l.end_sec.is_finite() { l.end_sec } else { l.start_sec },
                    text: l.text.clone(),
                    translation: l
                        .translation
                        .as_ref()
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty()),
                    words: if words_valid { words } else { Vec::new() },
                }
            })
            .collect();
        lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
        Self { lines }
    }

    /// Index of the last line whose start time is `<= t`.
    pub fn active_line(&self, t: f64) -> Option<usize> {
        self.lines.partition_point(|l| l.start_sec <= t).checked_sub(1)
    }
}

/// How much of the primary line is drawn in the highlight colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sweep {
    /// Nothing sung (title placeholder or intro).
    None,
    /// Line-synced lyric: whole line highlighted.
    Full,
    /// Word-synced lyric: highlight up to `frac` of word `word`.
    Words { word: usize, frac: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayFrame<'a> {
    pub line_idx: Option<usize>,
    pub primary: &'a str,
    pub secondary: Option<&'a str>,
    pub secondary_is_translation: bool,
    pub sweep: Sweep,
}

pub fn word_sweep(words: &[DesktopLyricWord], t: f64) -> Sweep {
    let started = words.partition_point(|w| w.start_sec <= t);
    if started == 0 {
        return Sweep::Words { word: 0, frac: 0.0 };
    }
    let idx = started - 1;
    let w = words[idx];
    let dur = w.end_sec - w.start_sec;
    let frac = if dur <= 1e-6 {
        1.0
    } else {
        ((t - w.start_sec) / dur).clamp(0.0, 1.0) as f32
    };
    Sweep::Words { word: idx, frac }
}

/// Resolves what the overlay shows at lyric time `t`.
pub fn resolve_frame<'a>(
    track: Option<&'a DesktopLyricsTrack>,
    title_artist: &'a str,
    t: f64,
    show_translation: bool,
) -> DisplayFrame<'a> {
    let title_only = DisplayFrame {
        line_idx: None,
        primary: title_artist,
        secondary: None,
        secondary_is_translation: false,
        sweep: Sweep::None,
    };
    let Some(track) = track.filter(|tr| !tr.lines.is_empty()) else {
        return title_only;
    };
    let Some(idx) = track.active_line(t) else {
        return DisplayFrame {
            secondary: Some(track.lines[0].text.as_str()),
            ..title_only
        };
    };
    let line = &track.lines[idx];
    let translation = line
        .translation
        .as_deref()
        .filter(|_| show_translation);
    let (secondary, secondary_is_translation) = match translation {
        Some(tr) => (Some(tr), true),
        None => (track.lines.get(idx + 1).map(|n| n.text.as_str()), false),
    };
    let sweep = if line.words.is_empty() {
        Sweep::Full
    } else {
        word_sweep(&line.words, t)
    };
    DisplayFrame {
        line_idx: Some(idx),
        primary: line.text.as_str(),
        secondary,
        secondary_is_translation,
        sweep,
    }
}

/// How long the overlay may sleep before the visible frame can change on its own.
/// `None` means nothing changes until a new snapshot or input arrives.
pub fn next_frame_delay(
    track: Option<&DesktopLyricsTrack>,
    t: f64,
    playing: bool,
) -> Option<Duration> {
    if !playing {
        return None;
    }
    let track = track.filter(|tr| !tr.lines.is_empty())?;
    let idx = track.active_line(t);
    if let Some(i) = idx {
        let words = &track.lines[i].words;
        if let (Some(first), Some(last)) = (words.first(), words.last()) {
            if t >= first.start_sec && t < last.end_sec {
                return Some(FRAME_INTERVAL);
            }
            if t < first.start_sec {
                return Some(clamp_wait(first.start_sec - t));
            }
        }
    }
    let next_start = track.lines.get(idx.map_or(0, |i| i + 1))?.start_sec;
    Some(clamp_wait(next_start - t))
}

fn clamp_wait(sec: f64) -> Duration {
    Duration::from_secs_f64(sec.max(0.0))
        .max(FRAME_INTERVAL)
        .min(MAX_STATIC_WAIT)
}

/// `"Title - Artist"`, `"Title"`, or the localized placeholder when nothing is playing.
pub fn title_artist_line(title: &str, artist: &str) -> String {
    let (t, a) = (title.trim(), artist.trim());
    match (t.is_empty(), a.is_empty()) {
        (true, _) => crate::i18n::translate_ui_text("AM Light 桌面歌词").into_owned(),
        (false, true) => t.to_string(),
        (false, false) => format!("{t} - {a}"),
    }
}

// ============================================================================================
// Snapshot (main thread -> overlay thread)
// ============================================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopLyricsStyle {
    pub font_size: f32,
    pub opacity: f32,
    pub show_translation: bool,
    pub locked: bool,
    pub accent: [u8; 3],
}

impl Default for DesktopLyricsStyle {
    fn default() -> Self {
        Self {
            font_size: FONT_SIZE_DEFAULT,
            opacity: OPACITY_DEFAULT,
            show_translation: true,
            locked: false,
            accent: [250, 45, 72],
        }
    }
}

#[derive(Clone, Debug)]
pub struct DesktopLyricsSnapshot {
    pub track: Option<Arc<DesktopLyricsTrack>>,
    pub title_artist: String,
    pub playing: bool,
    pub anchor_sec: f64,
    pub anchor_at: Instant,
    pub style: DesktopLyricsStyle,
    /// Persisted top-left screen position (`None` = default placement).
    pub pos: Option<[i32; 2]>,
    /// Bumped by the main thread when `pos` must be re-applied (reset). Overlay-originated moves
    /// update `pos` without bumping, so the overlay never fights its own drag.
    pub pos_epoch: u64,
}

impl DesktopLyricsSnapshot {
    pub fn position_at(&self, now: Instant) -> f64 {
        if self.playing {
            self.anchor_sec + now.saturating_duration_since(self.anchor_at).as_secs_f64()
        } else {
            self.anchor_sec
        }
    }
}

/// Returns `true` only when the overlay would render something different from `prev`.
/// Re-anchoring the same clock (periodic SMTC resyncs) is skipped.
pub fn snapshot_needs_push(prev: Option<&DesktopLyricsSnapshot>, next: &DesktopLyricsSnapshot) -> bool {
    let Some(p) = prev else {
        return true;
    };
    let same_track = match (&p.track, &next.track) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    };
    if !same_track
        || p.title_artist != next.title_artist
        || p.playing != next.playing
        || p.style != next.style
        || p.pos != next.pos
        || p.pos_epoch != next.pos_epoch
    {
        return true;
    }
    let at = p.anchor_at.max(next.anchor_at);
    (p.position_at(at) - next.position_at(at)).abs() > CLOCK_RESYNC_TOLERANCE_SEC
}

/// Inputs the main UI hands to [`DesktopLyricsBridge::sync`] once per loop iteration.
pub struct DesktopLyricsInputs<'a> {
    pub enabled: bool,
    /// `0` in unit tests: snapshots are tracked but no window thread is spawned.
    pub main_hwnd: usize,
    pub lyrics: Option<&'a ParsedLyrics>,
    /// Cheap identity of `lyrics` (revision counter + allocation identity).
    pub lyrics_key: (u64, usize, usize),
    pub title: &'a str,
    pub artist: &'a str,
    pub playing: bool,
    pub anchor_sec: f64,
    pub anchor_at: Instant,
    pub style: DesktopLyricsStyle,
    pub pos: Option<[i32; 2]>,
}

/// Main-thread owner of the overlay: converts lyrics once per change, dedupes snapshots and
/// spawns/tears down the overlay thread with the enabled setting.
#[derive(Default)]
pub struct DesktopLyricsBridge {
    handle: Option<DesktopLyricsHandle>,
    track_cache: Option<((u64, usize, usize), Option<Arc<DesktopLyricsTrack>>)>,
    last_pushed: Option<DesktopLyricsSnapshot>,
    push_count: u64,
    pos_epoch: u64,
}

impl DesktopLyricsBridge {
    pub fn sync(&mut self, inp: DesktopLyricsInputs<'_>) -> bool {
        if !inp.enabled {
            self.handle = None;
            self.last_pushed = None;
            self.track_cache = None;
            return false;
        }
        let track = match &self.track_cache {
            Some((key, track)) if *key == inp.lyrics_key => track.clone(),
            _ => {
                let track = inp
                    .lyrics
                    .map(DesktopLyricsTrack::from_parsed)
                    .filter(|t| !t.lines.is_empty())
                    .map(Arc::new);
                self.track_cache = Some((inp.lyrics_key, track.clone()));
                track
            }
        };
        let title_artist = match &self.last_pushed {
            Some(p) if p.title_artist == title_artist_line(inp.title, inp.artist) => {
                p.title_artist.clone()
            }
            _ => title_artist_line(inp.title, inp.artist),
        };
        let snap = DesktopLyricsSnapshot {
            track,
            title_artist,
            playing: inp.playing,
            anchor_sec: inp.anchor_sec,
            anchor_at: inp.anchor_at,
            style: DesktopLyricsStyle {
                font_size: clamp_font_size(inp.style.font_size),
                opacity: clamp_opacity(inp.style.opacity),
                ..inp.style
            },
            pos: inp.pos,
            pos_epoch: self.pos_epoch,
        };
        if !snapshot_needs_push(self.last_pushed.as_ref(), &snap) {
            return false;
        }
        match &self.handle {
            Some(h) => h.push(snap.clone()),
            None if inp.main_hwnd != 0 => {
                self.handle = DesktopLyricsHandle::spawn(inp.main_hwnd, snap.clone());
            }
            None => {}
        }
        self.last_pushed = Some(snap);
        self.push_count += 1;
        true
    }

    /// Forces the overlay to re-apply the persisted position (used by "reset position").
    pub fn bump_pos_epoch(&mut self) {
        self.pos_epoch = self.pos_epoch.wrapping_add(1);
    }

    /// Records a drag-committed position from the overlay without echoing a snapshot back.
    pub fn record_overlay_pos(&mut self, pos: [i32; 2]) {
        if let Some(last) = self.last_pushed.as_mut() {
            last.pos = Some(pos);
        }
    }

    pub fn push_count(&self) -> u64 {
        self.push_count
    }

    pub fn last_pushed(&self) -> Option<&DesktopLyricsSnapshot> {
        self.last_pushed.as_ref()
    }

    pub fn is_window_running(&self) -> bool {
        self.handle.is_some()
    }
}

// ============================================================================================
// Geometry
// ============================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    fn from_rect(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DipRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl DipRect {
    #[inline]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    #[inline]
    fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }
    #[inline]
    fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }
}

const PAD_X: f32 = 22.0;
const CONTROL_STRIP_H: f32 = 40.0;
const BUTTON_SIZE: f32 = 30.0;
const BUTTON_GAP: f32 = 6.0;
const BUTTON_GROUP_GAP: f32 = 16.0;
const BOTTOM_PAD: f32 = 12.0;

#[inline]
fn secondary_font_size(font_size: f32) -> f32 {
    (font_size * 0.62).max(13.0)
}

#[inline]
fn primary_line_h(font_size: f32) -> f32 {
    font_size * 1.45
}

/// Overlay window size in DIPs for a given lyric font size.
pub fn overlay_size_dip(font_size: f32) -> (f32, f32) {
    let f = clamp_font_size(font_size);
    let w = (f * 30.0).clamp(560.0, 1400.0);
    let h = CONTROL_STRIP_H + primary_line_h(f) + 2.0 + secondary_font_size(f) * 1.5 + BOTTOM_PAD;
    (w, h.ceil())
}

pub fn overlay_size_px(font_size: f32, scale: f32) -> (i32, i32) {
    let (w, h) = overlay_size_dip(font_size);
    let s = scale.max(0.5);
    ((w * s).round() as i32, (h * s).round() as i32)
}

/// Clamps a window's top-left so the whole window lies inside `bounds` (left/top win when the
/// window is larger than `bounds`).
pub fn clamp_to_rect(pos: [i32; 2], size: (i32, i32), bounds: ScreenRect) -> [i32; 2] {
    let x = pos[0].min(bounds.right - size.0).max(bounds.left);
    let y = pos[1].min(bounds.bottom - size.1).max(bounds.top);
    [x, y]
}

/// Default placement: horizontally centred, 48 px above the bottom of the primary work area.
pub fn default_overlay_pos(work: ScreenRect, size: (i32, i32)) -> [i32; 2] {
    let x = work.left + (work.right - work.left - size.0) / 2;
    let y = work.bottom - size.1 - 48;
    clamp_to_rect([x, y], size, work)
}

/// Window top-left while dragging: origin moved by the cursor delta since mouse-down.
#[inline]
pub fn drag_window_pos(origin: [i32; 2], press_cursor: [i32; 2], cursor: [i32; 2]) -> [i32; 2] {
    [
        origin[0] + (cursor[0] - press_cursor[0]),
        origin[1] + (cursor[1] - press_cursor[1]),
    ]
}

/// Keeps the window horizontally centred and top-anchored when its size changes.
#[inline]
pub fn resize_anchor_pos(pos: [i32; 2], old: (i32, i32), new: (i32, i32)) -> [i32; 2] {
    [pos[0] + (old.0 - new.0) / 2, pos[1]]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverlayButton {
    Prev,
    PlayPause,
    Next,
    FontDown,
    FontUp,
    Lock,
    Close,
}

impl OverlayButton {
    pub const ALL: [Self; 7] = [
        Self::Prev,
        Self::PlayPause,
        Self::Next,
        Self::FontDown,
        Self::FontUp,
        Self::Lock,
        Self::Close,
    ];

    pub fn command(self) -> DesktopLyricsCommand {
        match self {
            Self::Prev => DesktopLyricsCommand::Prev,
            Self::PlayPause => DesktopLyricsCommand::PlayPause,
            Self::Next => DesktopLyricsCommand::Next,
            Self::FontDown => DesktopLyricsCommand::FontDown,
            Self::FontUp => DesktopLyricsCommand::FontUp,
            Self::Lock => DesktopLyricsCommand::Lock,
            Self::Close => DesktopLyricsCommand::Close,
        }
    }

    fn group(self) -> u8 {
        match self {
            Self::Prev | Self::PlayPause | Self::Next => 0,
            Self::FontDown | Self::FontUp => 1,
            Self::Lock | Self::Close => 2,
        }
    }
}

/// Hover mini-control strip, centred at the top of the overlay.
pub fn button_rects(width_dip: f32) -> [(OverlayButton, DipRect); 7] {
    let total = BUTTON_SIZE * 7.0 + BUTTON_GAP * 4.0 + BUTTON_GROUP_GAP * 2.0;
    let mut x = (width_dip - total) * 0.5;
    let y = (CONTROL_STRIP_H - BUTTON_SIZE) * 0.5 + 1.0;
    let mut prev_group = 0u8;
    OverlayButton::ALL.map(|b| {
        if b != OverlayButton::Prev {
            x += if b.group() != prev_group {
                BUTTON_GROUP_GAP
            } else {
                BUTTON_GAP
            };
        }
        prev_group = b.group();
        let r = DipRect {
            x,
            y,
            w: BUTTON_SIZE,
            h: BUTTON_SIZE,
        };
        x += BUTTON_SIZE;
        (b, r)
    })
}

pub fn hit_test_button(width_dip: f32, x: f32, y: f32) -> Option<OverlayButton> {
    button_rects(width_dip)
        .into_iter()
        .find(|(_, r)| r.contains(x, y))
        .map(|(b, _)| b)
}

// ============================================================================================
// Renderer (Direct2D -> WIC premultiplied BGRA)
// ============================================================================================

pub struct OverlayRenderInput<'a> {
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f32,
    pub style: DesktopLyricsStyle,
    pub frame: DisplayFrame<'a>,
    pub track: Option<&'a DesktopLyricsTrack>,
    /// 0..1 hover reveal (backing pill + mini controls).
    pub hover_t: f32,
    pub hovered_button: Option<OverlayButton>,
    pub pressed_button: Option<OverlayButton>,
    pub playing: bool,
}

struct RenderSurface {
    w: u32,
    h: u32,
    scale: f32,
    bitmap: IWICBitmap,
    rt: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
}

struct CachedLayout {
    text: String,
    font_size: f32,
    max_w: f32,
    layout: IDWriteTextLayout,
}

pub struct OverlayRenderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    wic: IWICImagingFactory,
    surface: Option<RenderSurface>,
    formats: Option<(f32, IDWriteTextFormat, IDWriteTextFormat, IDWriteTextFormat)>,
    primary_layout: Option<CachedLayout>,
    secondary_layout: Option<CachedLayout>,
    end_draw_errors: u64,
}

#[inline]
fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

#[inline]
fn v2(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

/// Highlight colour: the backend accent, lifted toward white when too dark to read.
fn sung_color(accent: [u8; 3]) -> [f32; 3] {
    let c = accent.map(|v| v as f32 / 255.0);
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let lift = if lum < 0.35 { 0.28 } else { 0.0 };
    c.map(|v| v + (1.0 - v) * lift)
}

impl OverlayRenderer {
    /// Requires COM to be initialised on the calling thread.
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory: {e}"))?;
            Ok(Self {
                d2d,
                dwrite,
                wic,
                surface: None,
                formats: None,
                primary_layout: None,
                secondary_layout: None,
                end_draw_errors: 0,
            })
        }
    }

    pub fn end_draw_errors(&self) -> u64 {
        self.end_draw_errors
    }

    fn ensure_surface(&mut self, w: u32, h: u32, scale: f32) -> Result<(), String> {
        if self
            .surface
            .as_ref()
            .is_some_and(|s| s.w == w && s.h == h && s.scale == scale)
        {
            return Ok(());
        }
        self.surface = None;
        unsafe {
            let bitmap = self
                .wic
                .CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                .map_err(|e| format!("WIC CreateBitmap: {e}"))?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = self
                .d2d
                .CreateWicBitmapRenderTarget(&bitmap, &props)
                .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt
                .CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)
                .map_err(|e| format!("CreateSolidColorBrush: {e}"))?;
            self.surface = Some(RenderSurface {
                w,
                h,
                scale,
                bitmap,
                rt,
                brush,
            });
        }
        Ok(())
    }

    fn make_format(&self, size: f32, weight: i32) -> Result<IDWriteTextFormat, String> {
        let locale = HSTRING::from("zh-CN");
        let mut last_err = String::new();
        for family in ["Microsoft YaHei UI", "Segoe UI"] {
            let fam = HSTRING::from(family);
            match unsafe {
                self.dwrite.CreateTextFormat(
                    &fam,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &locale,
                )
            } {
                Ok(f) => return Ok(f),
                Err(e) => last_err = format!("CreateTextFormat({family}): {e}"),
            }
        }
        Err(last_err)
    }

    fn ensure_formats(&mut self, font_size: f32) -> Result<(), String> {
        if self.formats.as_ref().is_some_and(|f| f.0 == font_size) {
            return Ok(());
        }
        let primary = self.make_format(font_size, 700)?;
        let secondary = self.make_format(secondary_font_size(font_size), 500)?;
        let control = self.make_format(13.0, 700)?;
        self.formats = Some((font_size, primary, secondary, control));
        self.primary_layout = None;
        self.secondary_layout = None;
        Ok(())
    }

    /// Single-line centred layout, shrunk (down to 62%) and then ellipsis-trimmed to fit `max_w`.
    fn build_layout(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        font_size: f32,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout, String> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, format, max_w, max_h)
                .map_err(|e| format!("CreateTextLayout: {e}"))?;
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            if m.widthIncludingTrailingWhitespace > max_w && m.widthIncludingTrailingWhitespace > 0.0
            {
                let shrunk = (font_size * max_w / m.widthIncludingTrailingWhitespace)
                    .max(font_size * 0.62);
                let range = DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: wide.len() as u32,
                };
                let _ = layout.SetFontSize(shrunk, range);
                let _ = layout.GetMetrics(&mut m);
                if m.widthIncludingTrailingWhitespace > max_w {
                    if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&layout) {
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = layout.SetTrimming(&trimming, &sign);
                    }
                }
            }
            Ok(layout)
        }
    }

    fn cached_layout(
        &mut self,
        secondary: bool,
        text: &str,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout, String> {
        let (font_size, format) = {
            let f = self.formats.as_ref().ok_or("formats missing")?;
            if secondary {
                (secondary_font_size(f.0), f.2.clone())
            } else {
                (f.0, f.1.clone())
            }
        };
        let slot = if secondary {
            &self.secondary_layout
        } else {
            &self.primary_layout
        };
        if let Some(c) = slot {
            if c.text == text && c.font_size == font_size && c.max_w == max_w {
                return Ok(c.layout.clone());
            }
        }
        let layout = self.build_layout(text, &format, font_size, max_w, max_h)?;
        let entry = CachedLayout {
            text: text.to_string(),
            font_size,
            max_w,
            layout: layout.clone(),
        };
        if secondary {
            self.secondary_layout = Some(entry);
        } else {
            self.primary_layout = Some(entry);
        }
        Ok(layout)
    }

    pub fn render(&mut self, inp: &OverlayRenderInput<'_>) -> Result<(), String> {
        let w = inp.width_px.max(1);
        let h = inp.height_px.max(1);
        let scale = inp.scale.max(0.5);
        let font_size = clamp_font_size(inp.style.font_size);
        self.ensure_surface(w, h, scale)?;
        self.ensure_formats(font_size)?;

        let w_dip = w as f32 / scale;
        let h_dip = h as f32 / scale;
        let text_w = (w_dip - PAD_X * 2.0).max(40.0);
        let line1_h = primary_line_h(font_size);
        let line2_h = secondary_font_size(font_size) * 1.5;
        let line1_y = CONTROL_STRIP_H;
        let line2_y = line1_y + line1_h + 2.0;

        let primary = self.cached_layout(false, inp.frame.primary, text_w, line1_h)?;
        let secondary = match inp.frame.secondary {
            Some(s) if !s.trim().is_empty() => Some(self.cached_layout(true, s, text_w, line2_h)?),
            _ => None,
        };
        let control_format = self.formats.as_ref().map(|f| f.3.clone()).ok_or("formats")?;
        let surface = self.surface.as_ref().ok_or("surface missing")?;
        let rt = &surface.rt;
        let brush = &surface.brush;
        let opacity = clamp_opacity(inp.style.opacity);
        let hover_t = inp.hover_t.clamp(0.0, 1.0);

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));

            // Unlocked overlays keep every pixel hit-testable (layered windows let alpha-0 pixels
            // click through), so hovering between glyphs still reveals the controls.
            if !inp.style.locked {
                brush.SetColor(&color(0.0, 0.0, 0.0, 3.0 / 255.0));
                rt.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: w_dip,
                        bottom: h_dip,
                    },
                    brush,
                );
            }

            if hover_t > 0.004 {
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: w_dip - 1.0,
                        bottom: h_dip - 1.0,
                    },
                    radiusX: 18.0,
                    radiusY: 18.0,
                };
                brush.SetColor(&color(0.07, 0.07, 0.09, 0.58 * hover_t));
                rt.FillRoundedRectangle(&pill, brush);
                brush.SetColor(&color(1.0, 1.0, 1.0, 0.14 * hover_t));
                rt.DrawRoundedRectangle(&pill, brush, 1.0, None);
            }

            let outline_r = (font_size * 0.05).max(1.2);
            let origin1 = v2(PAD_X, line1_y);
            Self::draw_legible_text(rt, brush, &primary, origin1, outline_r, opacity);
            let sung = sung_color(inp.style.accent);
            let sung_col = color(sung[0], sung[1], sung[2], opacity);
            let base_col = color(1.0, 1.0, 1.0, 0.96 * opacity);
            match inp.frame.sweep {
                Sweep::None => {
                    brush.SetColor(&base_col);
                    rt.DrawTextLayout(origin1, &primary, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                Sweep::Full => {
                    brush.SetColor(&sung_col);
                    rt.DrawTextLayout(origin1, &primary, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                Sweep::Words { word, frac } => {
                    brush.SetColor(&base_col);
                    rt.DrawTextLayout(origin1, &primary, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    let words = inp
                        .track
                        .zip(inp.frame.line_idx)
                        .and_then(|(t, i)| t.lines.get(i))
                        .map(|l| l.words.as_slice())
                        .unwrap_or(&[]);
                    if let Some((lo, hi)) = sweep_clip_x(&primary, words, word, frac) {
                        rt.PushAxisAlignedClip(
                            &D2D_RECT_F {
                                left: origin1.X + lo,
                                top: 0.0,
                                right: origin1.X + hi,
                                bottom: h_dip,
                            },
                            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        );
                        brush.SetColor(&sung_col);
                        rt.DrawTextLayout(origin1, &primary, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        rt.PopAxisAlignedClip();
                    }
                }
            }

            if let Some(sec) = secondary.as_ref() {
                let origin2 = v2(PAD_X, line2_y);
                Self::draw_legible_text(rt, brush, sec, origin2, 1.0, opacity);
                let a = if inp.frame.secondary_is_translation {
                    0.88
                } else {
                    0.64
                };
                brush.SetColor(&color(1.0, 1.0, 1.0, a * opacity));
                rt.DrawTextLayout(origin2, sec, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }

            if hover_t > 0.004 {
                self.draw_controls(rt, brush, &control_format, inp, w_dip, hover_t);
            }

            if let Err(e) = rt.EndDraw(None, None) {
                self.end_draw_errors += 1;
                // Force a full surface rebuild next frame (D2DERR_RECREATE_TARGET and friends).
                self.surface = None;
                return Err(format!("EndDraw: {e}"));
            }
        }
        Ok(())
    }

    /// Soft drop shadow + crisp dark outline under the glyph fill, so lyrics stay readable on
    /// both white and black wallpapers without any GPU effect (works on software targets).
    unsafe fn draw_legible_text(
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        layout: &IDWriteTextLayout,
        origin: windows_numerics::Vector2,
        outline_r: f32,
        opacity: f32,
    ) {
        const DIRS: [(f32, f32); 8] = [
            (1.0, 0.0),
            (0.7071, 0.7071),
            (0.0, 1.0),
            (-0.7071, 0.7071),
            (-1.0, 0.0),
            (-0.7071, -0.7071),
            (0.0, -1.0),
            (0.7071, -0.7071),
        ];
        let shadow_r = outline_r * 1.9;
        let shadow_dy = outline_r * 1.4;
        brush.SetColor(&color(0.0, 0.0, 0.0, 0.13 * opacity));
        for (dx, dy) in DIRS {
            rt.DrawTextLayout(
                v2(origin.X + dx * shadow_r, origin.Y + shadow_dy + dy * shadow_r),
                layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
        brush.SetColor(&color(0.02, 0.02, 0.03, 0.62 * opacity));
        for (dx, dy) in DIRS {
            rt.DrawTextLayout(
                v2(origin.X + dx * outline_r, origin.Y + dy * outline_r),
                layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }

    unsafe fn draw_controls(
        &self,
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        control_format: &IDWriteTextFormat,
        inp: &OverlayRenderInput<'_>,
        w_dip: f32,
        hover_t: f32,
    ) {
        for (btn, r) in button_rects(w_dip) {
            let hovered = inp.hovered_button == Some(btn);
            let pressed = inp.pressed_button == Some(btn);
            if hovered || pressed {
                brush.SetColor(&color(1.0, 1.0, 1.0, if pressed { 0.30 } else { 0.18 } * hover_t));
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: v2(r.cx(), r.cy()),
                        radiusX: r.w * 0.5,
                        radiusY: r.h * 0.5,
                    },
                    brush,
                );
            }
            brush.SetColor(&color(1.0, 1.0, 1.0, 0.95 * hover_t));
            let (cx, cy) = (r.cx(), r.cy());
            match btn {
                OverlayButton::Prev | OverlayButton::Next => {
                    let s = if btn == OverlayButton::Next { 1.0 } else { -1.0 };
                    self.fill_polygon(
                        rt,
                        brush,
                        &[(cx - 4.0 * s, cy - 6.0), (cx + 4.5 * s, cy), (cx - 4.0 * s, cy + 6.0)],
                    );
                    let bar_x = cx + 5.0 * s;
                    rt.FillRectangle(
                        &D2D_RECT_F {
                            left: bar_x.min(bar_x + 2.0 * s),
                            top: cy - 6.0,
                            right: bar_x.max(bar_x + 2.0 * s),
                            bottom: cy + 6.0,
                        },
                        brush,
                    );
                }
                OverlayButton::PlayPause => {
                    if inp.playing {
                        for dx in [-4.5f32, 1.5] {
                            rt.FillRectangle(
                                &D2D_RECT_F {
                                    left: cx + dx,
                                    top: cy - 6.5,
                                    right: cx + dx + 3.0,
                                    bottom: cy + 6.5,
                                },
                                brush,
                            );
                        }
                    } else {
                        self.fill_polygon(
                            rt,
                            brush,
                            &[(cx - 4.0, cy - 7.0), (cx + 6.5, cy), (cx - 4.0, cy + 7.0)],
                        );
                    }
                }
                OverlayButton::FontDown | OverlayButton::FontUp => {
                    let label = if btn == OverlayButton::FontUp { "A+" } else { "A-" };
                    let wide: Vec<u16> = label.encode_utf16().collect();
                    if let Ok(layout) =
                        self.dwrite.CreateTextLayout(&wide, control_format, r.w, r.h)
                    {
                        let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                        let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        rt.DrawTextLayout(v2(r.x, r.y), &layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                OverlayButton::Lock => {
                    rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx - 5.5,
                                top: cy - 1.0,
                                right: cx + 5.5,
                                bottom: cy + 7.0,
                            },
                            radiusX: 1.5,
                            radiusY: 1.5,
                        },
                        brush,
                    );
                    if let Ok(geo) = self.d2d.CreatePathGeometry() {
                        if let Ok(sink) = geo.Open() {
                            sink.BeginFigure(v2(cx - 3.5, cy - 1.0), D2D1_FIGURE_BEGIN_HOLLOW);
                            sink.AddLine(v2(cx - 3.5, cy - 3.5));
                            sink.AddArc(&D2D1_ARC_SEGMENT {
                                point: v2(cx + 3.5, cy - 3.5),
                                size: D2D_SIZE_F {
                                    width: 3.5,
                                    height: 3.5,
                                },
                                rotationAngle: 0.0,
                                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                arcSize: D2D1_ARC_SIZE_SMALL,
                            });
                            sink.AddLine(v2(cx + 3.5, cy - 1.0));
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            if sink.Close().is_ok() {
                                rt.DrawGeometry(&geo, brush, 1.8, None);
                            }
                        }
                    }
                }
                OverlayButton::Close => {
                    for (a, b) in [((-5.0, -5.0), (5.0, 5.0)), ((5.0, -5.0), (-5.0, 5.0))] {
                        rt.DrawLine(v2(cx + a.0, cy + a.1), v2(cx + b.0, cy + b.1), brush, 1.8, None);
                    }
                }
            }
        }
    }

    unsafe fn fill_polygon(
        &self,
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        pts: &[(f32, f32)],
    ) {
        let Some(&(x0, y0)) = pts.first() else {
            return;
        };
        let Ok(geo) = self.d2d.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };
        sink.BeginFigure(v2(x0, y0), D2D1_FIGURE_BEGIN_FILLED);
        for &(x, y) in &pts[1..] {
            sink.AddLine(v2(x, y));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            rt.FillGeometry(&geo, brush, None);
        }
    }

    /// Copies the last rendered frame as premultiplied top-down BGRA (`w * 4` stride).
    pub fn copy_pixels(&self, dst: &mut [u8]) -> Result<(), String> {
        let s = self.surface.as_ref().ok_or("no surface")?;
        unsafe {
            s.bitmap
                .CopyPixels(std::ptr::null(), s.w * 4, dst)
                .map_err(|e| format!("WIC CopyPixels: {e}"))
        }
    }

    pub fn read_pixels(&self) -> Result<(u32, u32, Vec<u8>), String> {
        let s = self.surface.as_ref().ok_or("no surface")?;
        let mut buf = vec![0u8; (s.w * s.h * 4) as usize];
        self.copy_pixels(&mut buf)?;
        Ok((s.w, s.h, buf))
    }
}

/// Horizontal clip span (layout-relative DIPs) covering the sung part of a word-synced line.
/// Handles RTL lines, where the sung region grows leftwards from the line's start edge.
fn sweep_clip_x(
    layout: &IDWriteTextLayout,
    words: &[DesktopLyricWord],
    word: usize,
    frac: f32,
) -> Option<(f32, f32)> {
    let w = words.get(word)?;
    let hit = |pos: u32, trailing: bool| -> Option<f32> {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe { layout.HitTestTextPosition(pos, trailing, &mut x, &mut y, &mut m) }.ok()?;
        Some(x)
    };
    let line_start = hit(0, false)?;
    let x0 = hit(w.utf16_start, false)?;
    let x1 = hit(w.utf16_start + w.utf16_len.saturating_sub(1), true)?;
    let frontier = x0 + (x1 - x0) * frac.clamp(0.0, 1.0);
    let (lo, hi) = (line_start.min(frontier), line_start.max(frontier));
    (hi - lo > 0.01).then_some((lo, hi))
}

// ============================================================================================
// Overlay window thread
// ============================================================================================

struct Shared {
    latest: Mutex<Option<DesktopLyricsSnapshot>>,
    hwnd: AtomicIsize,
    quit: AtomicBool,
}

/// Owns the overlay thread. Dropping it closes the window and joins the thread.
pub struct DesktopLyricsHandle {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopLyricsHandle {
    pub fn spawn(main_hwnd: usize, initial: DesktopLyricsSnapshot) -> Option<Self> {
        let shared = Arc::new(Shared {
            latest: Mutex::new(Some(initial)),
            hwnd: AtomicIsize::new(0),
            quit: AtomicBool::new(false),
        });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("am-desktop-lyrics".to_string())
            .spawn(move || overlay_thread_main(thread_shared, main_hwnd))
            .map_err(|e| crate::logger::warn("desktop_lyrics", &format!("spawn failed: {e}")))
            .ok()?;
        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn push(&self, snap: DesktopLyricsSnapshot) {
        if let Ok(mut slot) = self.shared.latest.lock() {
            *slot = Some(snap);
        }
        post_to_overlay(&self.shared, WM_DL_SNAPSHOT);
    }
}

impl Drop for DesktopLyricsHandle {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        post_to_overlay(&self.shared, WM_DL_QUIT);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn post_to_overlay(shared: &Shared, msg: u32) {
    let h = shared.hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Premultiplied DIB section selected into a memory DC, fed to `UpdateLayeredWindow`.
struct LayeredSurface {
    w: i32,
    h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl LayeredSurface {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp.into());
            Some(Self {
                w,
                h,
                dc,
                bmp,
                old,
                bits: bits as *mut u8,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct DragState {
    press_cursor: [i32; 2],
    origin: [i32; 2],
    moved: bool,
}

struct OverlayState {
    hwnd: HWND,
    main_hwnd: HWND,
    shared: Arc<Shared>,
    snap: DesktopLyricsSnapshot,
    renderer: OverlayRenderer,
    surface: Option<LayeredSurface>,
    scale: f32,
    size: (i32, i32),
    pos: [i32; 2],
    applied_locked: bool,
    hover: bool,
    hover_t: f32,
    last_tick: Instant,
    hovered_button: Option<OverlayButton>,
    pressed_button: Option<OverlayButton>,
    drag: Option<DragState>,
    hidden: bool,
    needs_reclamp: bool,
    dirty: bool,
    last_visual_key: Option<u64>,
}

thread_local! {
    static OVERLAY: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
}

fn virtual_screen_rect() -> ScreenRect {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        ScreenRect {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        }
    }
}

fn primary_work_rect() -> ScreenRect {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            ScreenRect::from_rect(mi.rcWork)
        } else {
            virtual_screen_rect()
        }
    }
}

/// Places the window fully on a connected monitor: clamp into the virtual desktop, then into the
/// nearest monitor (covers gaps between differently sized monitors and unplugged displays).
fn resolve_screen_pos(pos: Option<[i32; 2]>, size: (i32, i32)) -> [i32; 2] {
    let Some(p) = pos else {
        return default_overlay_pos(primary_work_rect(), size);
    };
    let p = clamp_to_rect(p, size, virtual_screen_rect());
    unsafe {
        let rc = RECT {
            left: p[0],
            top: p[1],
            right: p[0] + size.0,
            bottom: p[1] + size.1,
        };
        if MonitorFromRect(&rc, MONITOR_DEFAULTTONULL).is_invalid() {
            return default_overlay_pos(primary_work_rect(), size);
        }
        let mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            clamp_to_rect(p, size, ScreenRect::from_rect(mi.rcMonitor))
        } else {
            p
        }
    }
}

fn overlay_ex_style(locked: bool) -> windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE {
    let base = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
    if locked {
        base | WS_EX_TRANSPARENT
    } else {
        base
    }
}

fn overlay_thread_main(shared: Arc<Shared>, main_hwnd: usize) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    run_overlay(&shared, main_hwnd);
    shared.hwnd.store(0, Ordering::SeqCst);
    OVERLAY.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            *b = None;
        }
    });
    unsafe { CoUninitialize() };
}

fn run_overlay(shared: &Arc<Shared>, main_hwnd: usize) {
    let Some(snap) = shared.latest.lock().ok().and_then(|mut s| s.take()) else {
        return;
    };
    let renderer = match OverlayRenderer::new() {
        Ok(r) => r,
        Err(e) => {
            crate::logger::warn("desktop_lyrics", &format!("renderer init failed: {e}"));
            return;
        }
    };
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("AMLightDesktopLyricsClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // Re-registration after a previous overlay session fails harmlessly.
        let _ = RegisterClassExW(&wc);

        let size0 = overlay_size_px(snap.style.font_size, 1.0);
        let pos0 = resolve_screen_pos(snap.pos, size0);
        let hwnd = match CreateWindowExW(
            overlay_ex_style(snap.style.locked),
            class_name,
            w!("AM Light Desktop Lyrics"),
            WS_POPUP,
            pos0[0],
            pos0[1],
            size0.0,
            size0.1,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                crate::logger::warn("desktop_lyrics", &format!("CreateWindowExW failed: {e}"));
                return;
            }
        };
        shared.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
        if shared.quit.load(Ordering::SeqCst) {
            let _ = DestroyWindow(hwnd);
            return;
        }

        let scale = window_scale(hwnd);
        let size = overlay_size_px(snap.style.font_size, scale);
        let pos = resolve_screen_pos(snap.pos, size);
        let locked = snap.style.locked;
        OVERLAY.with(|cell| {
            *cell.borrow_mut() = Some(OverlayState {
                hwnd,
                main_hwnd: HWND(main_hwnd as *mut _),
                shared: shared.clone(),
                snap,
                renderer,
                surface: None,
                scale,
                size,
                pos,
                applied_locked: locked,
                hover: false,
                hover_t: 0.0,
                last_tick: Instant::now(),
                hovered_button: None,
                pressed_button: None,
                drag: None,
                hidden: false,
                needs_reclamp: false,
                dirty: true,
                last_visual_key: None,
            });
        });
        with_state(|st| st.tick(Instant::now()));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        let timer: Option<HANDLE> = CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .ok();
        let mut msg = MSG::default();
        'outer: loop {
            let delay = with_state(|st| st.next_delay(Instant::now())).flatten();
            match (delay, timer) {
                (Some(d), Some(th)) => {
                    let due = -((d.as_nanos() / 100).max(1) as i64);
                    if SetWaitableTimer(th, &due, 0, None, None, false).is_ok() {
                        let ms = (d.as_millis() as u32).saturating_add(50);
                        let _ = MsgWaitForMultipleObjectsEx(
                            Some(&[th]),
                            ms,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        );
                    } else {
                        let _ = MsgWaitForMultipleObjectsEx(
                            None,
                            d.as_millis().max(1) as u32,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        );
                    }
                }
                (Some(d), None) => {
                    let _ = MsgWaitForMultipleObjectsEx(
                        None,
                        d.as_millis().max(1) as u32,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                }
                (None, _) => {
                    let _ = MsgWaitForMultipleObjectsEx(
                        None,
                        INFINITE,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                }
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            with_state(|st| st.tick(Instant::now()));
        }
        if let Some(th) = timer {
            let _ = CloseHandle(th);
        }
    }
}

fn with_state<R>(f: impl FnOnce(&mut OverlayState) -> R) -> Option<R> {
    OVERLAY.with(|cell| {
        let mut b = cell.try_borrow_mut().ok()?;
        b.as_mut().map(f)
    })
}

fn window_scale(hwnd: HWND) -> f32 {
    unsafe {
        if let Ok(user32) = GetModuleHandleW(w!("user32.dll")) {
            if let Some(proc) = GetProcAddress(user32, s!("GetDpiForWindow")) {
                let f: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(proc);
                let dpi = f(hwnd);
                if dpi > 0 {
                    return dpi as f32 / 96.0;
                }
            }
        }
        let hdc = GetDC(Some(hwnd));
        if !hdc.is_invalid() {
            let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSX);
            ReleaseDC(Some(hwnd), hdc);
            if dpi > 0 {
                return dpi as f32 / 96.0;
            }
        }
        1.0
    }
}

fn cursor_screen_pos() -> [i32; 2] {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    [pt.x, pt.y]
}

fn fnv_mix(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    }
}

impl OverlayState {
    fn post_main(&self, cmd: DesktopLyricsCommand, lparam: isize) {
        unsafe {
            let _ = PostMessageW(
                Some(self.main_hwnd),
                WM_APP_DESKTOP_LYRICS_CMD,
                WPARAM(cmd as usize),
                LPARAM(lparam),
            );
        }
    }

    fn set_locked_style(&mut self, locked: bool) {
        if self.applied_locked == locked {
            return;
        }
        self.applied_locked = locked;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            let next = if locked { ex | t } else { ex & !t };
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        if locked {
            self.hover = false;
            self.hover_t = 0.0;
            self.hovered_button = None;
            self.pressed_button = None;
            if self.drag.take().is_some() {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
        }
        self.dirty = true;
    }

    fn apply_snapshot(&mut self, snap: DesktopLyricsSnapshot) {
        let reposition = snap.pos_epoch != self.snap.pos_epoch;
        let resized = snap.style.font_size != self.snap.style.font_size;
        let locked = snap.style.locked;
        self.snap = snap;
        self.set_locked_style(locked);
        if resized {
            let new_size = overlay_size_px(self.snap.style.font_size, self.scale);
            let anchored = resize_anchor_pos(self.pos, self.size, new_size);
            self.size = new_size;
            self.pos = resolve_screen_pos(Some(anchored), new_size);
            self.surface = None;
            self.post_main(DesktopLyricsCommand::Moved, pack_screen_pos(self.pos));
        }
        if reposition {
            self.pos = resolve_screen_pos(self.snap.pos, self.size);
        }
        self.dirty = true;
    }

    fn sync_dpi_and_bounds(&mut self) {
        let scale = window_scale(self.hwnd);
        if (scale - self.scale).abs() > 0.001 {
            self.scale = scale;
            let new_size = overlay_size_px(self.snap.style.font_size, scale);
            self.pos = resize_anchor_pos(self.pos, self.size, new_size);
            self.size = new_size;
            self.surface = None;
            self.needs_reclamp = true;
            self.dirty = true;
        }
        if self.needs_reclamp && self.drag.is_none() {
            self.needs_reclamp = false;
            self.pos = resolve_screen_pos(Some(self.pos), self.size);
            self.dirty = true;
        }
    }

    fn tick(&mut self, now: Instant) {
        let pending = self.shared.latest.lock().ok().and_then(|mut s| s.take());
        if let Some(snap) = pending {
            self.apply_snapshot(snap);
        }
        if self.hidden {
            return;
        }
        self.sync_dpi_and_bounds();

        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let target = if self.hover && !self.snap.style.locked {
            1.0
        } else {
            0.0
        };
        if self.hover_t != target {
            let step = dt / HOVER_FADE_SEC;
            self.hover_t = if target > self.hover_t {
                (self.hover_t + step).min(target)
            } else {
                (self.hover_t - step).max(target)
            };
        }

        let t = self.snap.position_at(now);
        let track = self.snap.track.clone();
        let frame = resolve_frame(
            track.as_deref(),
            &self.snap.title_artist,
            t,
            self.snap.style.show_translation,
        );
        let key = self.visual_key(&frame);
        if !self.dirty && self.last_visual_key == Some(key) {
            return;
        }
        self.dirty = false;
        self.last_visual_key = Some(key);
        let inp = OverlayRenderInput {
            width_px: self.size.0.max(1) as u32,
            height_px: self.size.1.max(1) as u32,
            scale: self.scale,
            style: self.snap.style,
            frame,
            track: track.as_deref(),
            hover_t: self.hover_t,
            hovered_button: self.hovered_button,
            pressed_button: self.pressed_button,
            playing: self.snap.playing,
        };
        if let Err(e) = self.renderer.render(&inp) {
            crate::logger::warn("desktop_lyrics", &format!("render failed: {e}"));
            self.dirty = true;
            return;
        }
        self.present();
    }

    fn visual_key(&self, frame: &DisplayFrame<'_>) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        fnv_mix(&mut h, frame.primary.as_bytes());
        fnv_mix(&mut h, &[0xfe]);
        fnv_mix(&mut h, frame.secondary.unwrap_or("").as_bytes());
        let sweep_q: (u8, u64, u32) = match frame.sweep {
            Sweep::None => (0, 0, 0),
            Sweep::Full => (1, 0, 0),
            Sweep::Words { word, frac } => (2, word as u64, (frac * 1024.0) as u32),
        };
        fnv_mix(&mut h, &[sweep_q.0, frame.secondary_is_translation as u8]);
        fnv_mix(&mut h, &sweep_q.1.to_le_bytes());
        fnv_mix(&mut h, &sweep_q.2.to_le_bytes());
        fnv_mix(&mut h, &((self.hover_t * 64.0) as u32).to_le_bytes());
        let btn = |b: Option<OverlayButton>| b.map_or(0xff, |b| b as u8);
        fnv_mix(
            &mut h,
            &[
                btn(self.hovered_button),
                btn(self.pressed_button),
                self.snap.playing as u8,
            ],
        );
        h
    }

    fn present(&mut self) {
        let (w, h) = self.size;
        if self.surface.as_ref().is_none_or(|s| s.w != w || s.h != h) {
            self.surface = LayeredSurface::new(w, h);
        }
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        if self.renderer.copy_pixels(surface.pixels_mut()).is_err() {
            return;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let pt_dst = POINT {
            x: self.pos[0],
            y: self.pos[1],
        };
        let sz = SIZE { cx: w, cy: h };
        let pt_src = POINT { x: 0, y: 0 };
        unsafe {
            let screen = GetDC(None);
            let _ = UpdateLayeredWindow(
                self.hwnd,
                Some(screen),
                Some(&pt_dst),
                Some(&sz),
                Some(surface.dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen);
        }
    }

    fn next_delay(&self, now: Instant) -> Option<Duration> {
        if self.hidden {
            return None;
        }
        let target = if self.hover && !self.snap.style.locked {
            1.0
        } else {
            0.0
        };
        if self.hover_t != target {
            return Some(FRAME_INTERVAL);
        }
        next_frame_delay(
            self.snap.track.as_deref(),
            self.snap.position_at(now),
            self.snap.playing,
        )
    }

    fn local_dip(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
        (x / self.scale, y / self.scale)
    }

    fn width_dip(&self) -> f32 {
        self.size.0 as f32 / self.scale
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        if self.snap.style.locked {
            return;
        }
        if !self.hover {
            self.hover = true;
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
        }
        if let Some(drag) = self.drag.as_mut() {
            let cur = cursor_screen_pos();
            let dx = cur[0] - drag.press_cursor[0];
            let dy = cur[1] - drag.press_cursor[1];
            if !drag.moved && (dx.abs() > DRAG_THRESHOLD_PX || dy.abs() > DRAG_THRESHOLD_PX) {
                drag.moved = true;
            }
            if drag.moved {
                let next = drag_window_pos(drag.origin, drag.press_cursor, cur);
                if next != self.pos {
                    self.pos = next;
                    unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            next[0],
                            next[1],
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            return;
        }
        let (x, y) = self.local_dip(lparam);
        let hb = hit_test_button(self.width_dip(), x, y);
        if hb != self.hovered_button {
            self.hovered_button = hb;
        }
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        if self.snap.style.locked {
            return;
        }
        let (x, y) = self.local_dip(lparam);
        if let Some(b) = hit_test_button(self.width_dip(), x, y) {
            self.pressed_button = Some(b);
            return;
        }
        self.drag = Some(DragState {
            press_cursor: cursor_screen_pos(),
            origin: self.pos,
            moved: false,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    fn finish_drag(&mut self) {
        if let Some(drag) = self.drag.take() {
            if drag.moved {
                self.pos = resolve_screen_pos(Some(self.pos), self.size);
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        self.pos[0],
                        self.pos[1],
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.post_main(DesktopLyricsCommand::Moved, pack_screen_pos(self.pos));
            }
        }
    }

    fn on_lbutton_up(&mut self, lparam: LPARAM) {
        if let Some(pressed) = self.pressed_button.take() {
            let (x, y) = self.local_dip(lparam);
            if hit_test_button(self.width_dip(), x, y) == Some(pressed) {
                self.activate(pressed);
            }
            return;
        }
        if self.drag.is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.finish_drag();
        }
    }

    fn activate(&mut self, b: OverlayButton) {
        match b {
            OverlayButton::Lock => self.set_locked_style(true),
            OverlayButton::Close => {
                self.hidden = true;
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            _ => {}
        }
        self.post_main(b.command(), 0);
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DL_QUIT => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DL_SNAPSHOT => LRESULT(0), // handled by the loop's tick right after dispatch
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with_state(|st| st.on_mouse_move(lparam));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with_state(|st| st.on_lbutton_down(lparam));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_state(|st| st.on_lbutton_up(lparam));
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state(|st| st.finish_drag());
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            with_state(|st| {
                if st.drag.is_none() {
                    st.hover = false;
                    st.hovered_button = None;
                    st.pressed_button = None;
                }
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over_button = with_state(|st| st.hovered_button.is_some()).unwrap_or(false);
            let cursor = LoadCursorW(None, if over_button { IDC_HAND } else { IDC_SIZEALL });
            if let Ok(c) = cursor {
                SetCursor(Some(c));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            // Sent synchronously (e.g. from SetWindowPos while dragging across monitors), so only
            // flag here; `tick` re-reads the DPI and re-clamps outside any state borrow.
            with_state(|st| st.needs_reclamp = true);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================================
// Tests
// ============================================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{LyricLine, LyricSyllable};

    fn syl(text: &str, start: f64, end: f64, u16_start: u32) -> LyricSyllable {
        LyricSyllable {
            text: text.to_string(),
            start_sec: start,
            end_sec: end,
            utf16_start: u16_start,
            utf16_len: text.encode_utf16().count() as u32,
            ..Default::default()
        }
    }

    fn word_line(start: f64, words: &[(&str, f64, f64)], translation: Option<&str>) -> LyricLine {
        let mut text = String::new();
        let mut syllables = Vec::new();
        for (wtxt, s, e) in words {
            let off = text.encode_utf16().count() as u32;
            syllables.push(syl(wtxt, *s, *e, off));
            text.push_str(wtxt);
        }
        LyricLine {
            start_sec: start,
            end_sec: words.last().map_or(start, |w| w.2),
            text,
            syllables,
            has_word_sync: true,
            translation: translation.map(str::to_string),
            ..Default::default()
        }
    }

    fn plain_line(start: f64, end: f64, text: &str) -> LyricLine {
        LyricLine {
            start_sec: start,
            end_sec: end,
            text: text.to_string(),
            ..Default::default()
        }
    }

    fn sample_parsed() -> ParsedLyrics {
        ParsedLyrics {
            source_name: "test".into(),
            is_syllable_synced: true,
            lines: vec![
                word_line(
                    10.0,
                    &[("Hello ", 10.0, 10.5), ("bright ", 10.5, 11.0), ("world", 11.0, 12.0)],
                    Some("你好，明亮的世界"),
                ),
                word_line(13.0, &[("夜空", 13.0, 14.0), ("中最亮的星", 14.0, 16.0)], None),
                plain_line(17.0, 19.0, "Line synced only"),
            ],
            ..Default::default()
        }
    }

    fn snap_at(track: Option<Arc<DesktopLyricsTrack>>, anchor_sec: f64, at: Instant) -> DesktopLyricsSnapshot {
        DesktopLyricsSnapshot {
            track,
            title_artist: "Song - Artist".into(),
            playing: true,
            anchor_sec,
            anchor_at: at,
            style: DesktopLyricsStyle::default(),
            pos: None,
            pos_epoch: 0,
        }
    }

    #[test]
    fn desktop_lyrics_clamps_font_size_and_opacity() {
        assert_eq!(clamp_font_size(10.0), FONT_SIZE_MIN);
        assert_eq!(clamp_font_size(99.0), FONT_SIZE_MAX);
        assert_eq!(clamp_font_size(f32::NAN), FONT_SIZE_DEFAULT);
        assert_eq!(clamp_font_size(30.0), 30.0);
        assert_eq!(clamp_opacity(0.0), OPACITY_MIN);
        assert_eq!(clamp_opacity(3.0), OPACITY_MAX);
        assert_eq!(clamp_opacity(f32::INFINITY), OPACITY_DEFAULT);
    }

    #[test]
    fn desktop_lyrics_track_conversion_keeps_word_ranges_and_rejects_bad_ones() {
        let track = DesktopLyricsTrack::from_parsed(&sample_parsed());
        assert_eq!(track.lines.len(), 3);
        assert_eq!(track.lines[0].words.len(), 3);
        assert_eq!(track.lines[0].words[2].utf16_start, 13);
        assert_eq!(track.lines[0].translation.as_deref(), Some("你好，明亮的世界"));
        assert!(track.lines[2].words.is_empty(), "line-synced lines carry no words");

        let mut broken = sample_parsed();
        broken.lines[0].syllables[1].utf16_start = 500;
        let t = DesktopLyricsTrack::from_parsed(&broken);
        assert!(t.lines[0].words.is_empty(), "out-of-range syllables fall back to full-line highlight");
    }

    #[test]
    fn desktop_lyrics_resolves_title_intro_words_translation_and_preview() {
        let track = DesktopLyricsTrack::from_parsed(&sample_parsed());
        let ta = "Song - Artist";

        let none = resolve_frame(None, ta, 5.0, true);
        assert_eq!(none.primary, ta);
        assert_eq!(none.sweep, Sweep::None);
        assert!(none.secondary.is_none());

        let intro = resolve_frame(Some(&track), ta, 2.0, true);
        assert_eq!(intro.primary, ta);
        assert_eq!(intro.secondary, Some("Hello bright world"));

        let mid = resolve_frame(Some(&track), ta, 10.75, true);
        assert_eq!(mid.line_idx, Some(0));
        assert_eq!(mid.secondary, Some("你好，明亮的世界"));
        assert!(mid.secondary_is_translation);
        match mid.sweep {
            Sweep::Words { word, frac } => {
                assert_eq!(word, 1);
                assert!((frac - 0.5).abs() < 1e-4);
            }
            other => panic!("expected word sweep, got {other:?}"),
        }

        let no_tr = resolve_frame(Some(&track), ta, 10.75, false);
        assert_eq!(no_tr.secondary, Some("夜空中最亮的星"), "next-line preview without translation");
        assert!(!no_tr.secondary_is_translation);

        let gap = resolve_frame(Some(&track), ta, 12.5, true);
        assert_eq!(gap.sweep, Sweep::Words { word: 2, frac: 1.0 });

        let plain = resolve_frame(Some(&track), ta, 18.0, true);
        assert_eq!(plain.primary, "Line synced only");
        assert_eq!(plain.sweep, Sweep::Full);
        assert!(plain.secondary.is_none());
    }

    #[test]
    fn desktop_lyrics_sleeps_when_static_and_frames_only_while_sweeping() {
        let track = DesktopLyricsTrack::from_parsed(&sample_parsed());
        assert_eq!(next_frame_delay(Some(&track), 10.7, false), None, "paused => no wakeups");
        assert_eq!(next_frame_delay(None, 10.7, true), None, "no lyrics => no wakeups");
        assert_eq!(next_frame_delay(Some(&track), 10.7, true), Some(FRAME_INTERVAL));
        let d = next_frame_delay(Some(&track), 12.2, true).unwrap();
        assert!((d.as_secs_f64() - 0.8).abs() < 1e-3, "wait until next line: {d:?}");
        let intro = next_frame_delay(Some(&track), 0.0, true).unwrap();
        assert_eq!(intro, MAX_STATIC_WAIT, "long intros are capped");
        assert_eq!(next_frame_delay(Some(&track), 25.0, true), None, "after the last line");
    }

    #[test]
    fn desktop_lyrics_snapshot_diff_skips_same_clock_and_pushes_real_changes() {
        let t0 = Instant::now();
        let track = Some(Arc::new(DesktopLyricsTrack::from_parsed(&sample_parsed())));
        let a = snap_at(track.clone(), 30.0, t0);
        assert!(snapshot_needs_push(None, &a));
        assert!(!snapshot_needs_push(Some(&a), &a.clone()));

        // Same clock re-anchored 1.5 s later (periodic SMTC resync) => no push.
        let reanchored = snap_at(track.clone(), 31.5 + 0.01, t0 + Duration::from_millis(1500));
        assert!(!snapshot_needs_push(Some(&a), &reanchored));

        let seek = snap_at(track.clone(), 80.0, t0 + Duration::from_millis(1500));
        assert!(snapshot_needs_push(Some(&a), &seek));

        let mut paused = a.clone();
        paused.playing = false;
        assert!(snapshot_needs_push(Some(&a), &paused));

        let other_track = snap_at(
            Some(Arc::new(DesktopLyricsTrack::from_parsed(&sample_parsed()))),
            30.0,
            t0,
        );
        assert!(snapshot_needs_push(Some(&a), &other_track), "new lyrics Arc => push");

        let mut bigger = a.clone();
        bigger.style.font_size = 32.0;
        assert!(snapshot_needs_push(Some(&a), &bigger));

        let mut reset = a.clone();
        reset.pos_epoch = 1;
        assert!(snapshot_needs_push(Some(&a), &reset));
    }

    #[test]
    fn desktop_lyrics_bridge_tracks_pushes_without_spawning_in_tests() {
        let parsed = sample_parsed();
        let t0 = Instant::now();
        let mk = |playing: bool, anchor: f64, at: Instant, enabled: bool| DesktopLyricsInputs {
            enabled,
            main_hwnd: 0,
            lyrics: Some(&parsed),
            lyrics_key: (1, 0xabc, 3),
            title: "Song",
            artist: "Artist",
            playing,
            anchor_sec: anchor,
            anchor_at: at,
            style: DesktopLyricsStyle::default(),
            pos: None,
        };
        let mut bridge = DesktopLyricsBridge::default();
        assert!(!bridge.sync(mk(true, 0.0, t0, false)), "disabled => no work");
        assert_eq!(bridge.push_count(), 0);

        assert!(bridge.sync(mk(true, 10.0, t0, true)));
        assert!(!bridge.is_window_running(), "main_hwnd == 0 never spawns a window");
        let track_ptr = bridge.last_pushed().unwrap().track.clone().unwrap();
        for i in 1..50u64 {
            let at = t0 + Duration::from_millis(16 * i);
            let pos = 10.0 + (16 * i) as f64 / 1000.0;
            assert!(!bridge.sync(mk(true, pos, at, true)), "idle frames must not push");
        }
        assert_eq!(bridge.push_count(), 1);
        assert!(Arc::ptr_eq(
            &track_ptr,
            bridge.last_pushed().unwrap().track.as_ref().unwrap()
        ));

        assert!(bridge.sync(mk(false, 10.8, t0 + Duration::from_secs(1), true)));
        bridge.bump_pos_epoch();
        assert!(bridge.sync(mk(false, 10.8, t0 + Duration::from_secs(1), true)));
        assert_eq!(bridge.push_count(), 3);

        assert!(!bridge.sync(mk(false, 10.8, t0, false)));
        assert!(bridge.last_pushed().is_none(), "disable drops state");
    }

    #[test]
    fn desktop_lyrics_clamp_math_handles_multi_monitor_and_unplugged_displays() {
        let size = (840, 121);
        // Primary 1920x1080 at origin + secondary 1280x1024 on the left (negative coordinates).
        let virt = ScreenRect {
            left: -1280,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(clamp_to_rect([-1200, 500], size, virt), [-1200, 500]);
        // Saved on a now-unplugged third monitor far to the right.
        assert_eq!(clamp_to_rect([4000, 300], size, virt), [1920 - 840, 300]);
        // Above/below the desktop.
        assert_eq!(clamp_to_rect([100, -400], size, virt), [100, 0]);
        assert_eq!(clamp_to_rect([100, 5000], size, virt), [100, 1080 - 121]);
        // Window wider than a tiny bounds rect keeps its left/top edge visible.
        let tiny = ScreenRect {
            left: 0,
            top: 0,
            right: 400,
            bottom: 100,
        };
        assert_eq!(clamp_to_rect([50, 50], size, tiny), [0, 0]);

        let work = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(default_overlay_pos(work, size), [540, 1040 - 121 - 48]);
    }

    #[test]
    fn desktop_lyrics_drag_delta_resize_anchor_and_lparam_packing() {
        assert_eq!(drag_window_pos([100, 200], [500, 500], [530, 480]), [130, 180]);
        assert_eq!(drag_window_pos([-1500, 20], [10, 10], [-90, 10]), [-1600, 20]);
        assert_eq!(resize_anchor_pos([100, 50], (800, 120), (900, 130)), [50, 50]);
        for p in [[0, 0], [-1280, 0], [1919, 1079], [-32768, 32767], [3840, -200]] {
            assert_eq!(unpack_screen_pos(pack_screen_pos(p)), p);
        }
        assert_eq!(unpack_screen_pos(pack_screen_pos([90_000, -90_000])), [32767, -32768]);
        for c in DesktopLyricsCommand::ALL {
            assert_eq!(DesktopLyricsCommand::from_wparam(c as usize), Some(c));
        }
        assert_eq!(DesktopLyricsCommand::from_wparam(0), None);
    }

    #[test]
    fn desktop_lyrics_buttons_hit_test_by_center_and_miss_gaps() {
        let (w, _) = overlay_size_dip(FONT_SIZE_DEFAULT);
        let rects = button_rects(w);
        for (b, r) in rects {
            assert_eq!(hit_test_button(w, r.cx(), r.cy()), Some(b));
        }
        let gap_x = rects[2].1.x + rects[2].1.w + BUTTON_GROUP_GAP * 0.5;
        assert_eq!(hit_test_button(w, gap_x, rects[2].1.cy()), None);
        assert_eq!(hit_test_button(w, w * 0.5, CONTROL_STRIP_H + 20.0), None, "lyric area drags");
        let uniq: std::collections::HashSet<_> = OverlayButton::ALL.iter().map(|b| b.command()).collect();
        assert_eq!(uniq.len(), OverlayButton::ALL.len());
    }

    // ---------------------------------------------------------------------------------------
    // Real offscreen rendering proof
    // ---------------------------------------------------------------------------------------

    fn proof_dir() -> std::path::PathBuf {
        std::env::var_os("AM_LIGHT_DESKTOP_LYRICS_PROOF_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("amlight_desktop_lyrics_proof"))
    }

    /// Composites premultiplied BGRA over an opaque background colour.
    fn composite(px: &[u8], bg: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(px.len());
        for p in px.chunks_exact(4) {
            let a = p[3] as f32 / 255.0;
            for c in 0..3 {
                let bgc = bg[2 - c] as f32; // px is BGRA, bg is RGB
                out.push((p[c] as f32 + bgc * (1.0 - a)).round().min(255.0) as u8);
            }
            out.push(255);
        }
        out
    }

    fn write_png(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::GENERIC_WRITE;
        use windows::Win32::Graphics::Imaging::{
            GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, WICBitmapEncoderNoCache,
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        unsafe {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let stream = wic.CreateStream().unwrap();
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            stream
                .InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)
                .unwrap();
            let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).unwrap();
            enc.Initialize(&stream, WICBitmapEncoderNoCache).unwrap();
            let mut frame = None;
            let mut props = None;
            enc.CreateNewFrame(&mut frame, &mut props).unwrap();
            let frame = frame.unwrap();
            frame.Initialize(props.as_ref()).unwrap();
            frame.SetSize(w, h).unwrap();
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt).unwrap();
            frame.WritePixels(h, w * 4, bgra).unwrap();
            frame.Commit().unwrap();
            enc.Commit().unwrap();
        }
    }

    struct BandStats {
        bright: usize,
        dark: usize,
        accent: usize,
    }

    fn band_stats(rgba_bgra: &[u8], w: u32, y0: u32, y1: u32, accent: [u8; 3]) -> BandStats {
        let mut s = BandStats {
            bright: 0,
            dark: 0,
            accent: 0,
        };
        for y in y0..y1 {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let (b, g, r) = (rgba_bgra[i], rgba_bgra[i + 1], rgba_bgra[i + 2]);
                let lum = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
                if lum > 225.0 {
                    s.bright += 1;
                }
                if lum < 50.0 {
                    s.dark += 1;
                }
                let d = (r as i32 - accent[0] as i32).abs()
                    + (g as i32 - accent[1] as i32).abs()
                    + (b as i32 - accent[2] as i32).abs();
                if d < 40 {
                    s.accent += 1;
                }
            }
        }
        s
    }

    #[test]
    fn desktop_lyrics_real_offscreen_render_resting_and_hover_on_dark_and_light() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut renderer = OverlayRenderer::new().expect("renderer");
        let track = DesktopLyricsTrack::from_parsed(&sample_parsed());
        let style = DesktopLyricsStyle {
            accent: [250, 45, 72],
            ..Default::default()
        };
        let scale = 1.5f32;
        let (w, h) = overlay_size_px(style.font_size, scale);
        let ta = "Song - Artist";
        let out_dir = proof_dir();
        let _ = std::fs::create_dir_all(&out_dir);

        let cases: [(&str, f64, f32, Option<OverlayButton>, bool); 2] = [
            ("resting", 10.75, 0.0, None, false),
            ("hover", 10.75, 1.0, Some(OverlayButton::PlayPause), false),
        ];
        let mut timings = Vec::new();
        for (name, t, hover_t, hovered, locked) in cases {
            let frame = resolve_frame(Some(&track), ta, t, true);
            let inp = OverlayRenderInput {
                width_px: w as u32,
                height_px: h as u32,
                scale,
                style: DesktopLyricsStyle { locked, ..style },
                frame,
                track: Some(&track),
                hover_t,
                hovered_button: hovered,
                pressed_button: None,
                playing: true,
            };
            renderer.render(&inp).expect("first render");
            let started = Instant::now();
            for _ in 0..20 {
                renderer.render(&inp).expect("render");
            }
            timings.push(started.elapsed() / 20);
            let (pw, ph, px) = renderer.read_pixels().expect("pixels");
            assert_eq!((pw, ph), (w as u32, h as u32));

            // Unlocked overlays keep every pixel hit-testable.
            assert!(px.chunks_exact(4).all(|p| p[3] >= 2), "{name}: zero-alpha hole in unlocked overlay");

            let line1_y0 = (CONTROL_STRIP_H * scale) as u32;
            let line1_y1 = ((CONTROL_STRIP_H + primary_line_h(style.font_size)) * scale) as u32;
            let opaque = px[(line1_y0 * pw * 4) as usize..(line1_y1 * pw * 4) as usize]
                .chunks_exact(4)
                .filter(|p| p[3] > 200)
                .count();
            assert!(opaque > 2500, "{name}: primary glyphs must be solid ({opaque})");

            for (bg_name, bg) in [("dark", [16u8, 16, 20]), ("light", [244u8, 244, 246])] {
                let comp = composite(&px, bg);
                let s = band_stats(&comp, pw, line1_y0, line1_y1, sung_color(style.accent).map(|v| (v * 255.0).round() as u8));
                assert!(s.bright > 800, "{name}/{bg_name}: unsung white glyph pixels ({})", s.bright);
                assert!(s.accent > 300, "{name}/{bg_name}: sung highlight pixels ({})", s.accent);
                if bg_name == "light" {
                    assert!(s.dark > 800, "{name}/light: dark outline keeps text legible ({})", s.dark);
                }
                let path = out_dir.join(format!("desktop_lyrics_{name}_{bg_name}.png"));
                write_png(&path, pw, ph, &comp);
                assert!(std::fs::metadata(&path).map(|m| m.len() > 1000).unwrap_or(false));
            }

            if hover_t > 0.5 {
                // Backing pill is present across the overlay, controls are drawn in the strip.
                let mid = ((h as u32 - 6) * pw + pw / 2) as usize * 4;
                assert!(px[mid + 3] > 100, "hover pill alpha ({})", px[mid + 3]);
                let (_, r) = button_rects(pw as f32 / scale)[1];
                let (cx, cy) = (((r.x + r.w * 0.5) * scale) as u32, ((r.y + r.h * 0.5) * scale) as u32);
                let mut white = 0;
                for y in cy.saturating_sub(8)..cy + 8 {
                    for x in cx.saturating_sub(8)..cx + 8 {
                        let i = ((y * pw + x) * 4) as usize;
                        if px[i + 1] > 200 && px[i + 3] > 200 {
                            white += 1;
                        }
                    }
                }
                assert!(white > 20, "play/pause icon pixels ({white})");
            }
        }

        // Locked overlays are click-through: corners stay fully transparent.
        let frame = resolve_frame(Some(&track), ta, 18.0, true);
        renderer
            .render(&OverlayRenderInput {
                width_px: w as u32,
                height_px: h as u32,
                scale,
                style: DesktopLyricsStyle { locked: true, ..style },
                frame,
                track: Some(&track),
                hover_t: 0.0,
                hovered_button: None,
                pressed_button: None,
                playing: true,
            })
            .expect("locked render");
        let (pw, _, px) = renderer.read_pixels().unwrap();
        assert_eq!(px[3], 0, "locked top-left corner must be transparent");
        assert_eq!(px[((pw - 1) * 4 + 3) as usize], 0);

        assert_eq!(renderer.end_draw_errors(), 0, "zero D2D EndDraw errors");
        eprintln!("desktop lyrics render cost per frame: {timings:?}; PNGs in {}", out_dir.display());
    }
}
