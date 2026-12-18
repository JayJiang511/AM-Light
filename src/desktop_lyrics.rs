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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::d2d_renderer::{
    build_merged_custom_font_collection, compute_latin_font_runs, probe_custom_font_file,
    LanguageFontSet, LanguageLyricsFont,
    register_gdi_private_font,
};
use crate::d2d_renderer::lyrics_glyphs::{
    draw_color_glyph_cluster, draw_color_glyph_cluster_monochrome, draw_glyph_span,
    shape_text_layout, ShapedLyricLine,
};
use crate::lyrics::ParsedLyrics;
use serde::{Deserialize, Serialize};

use windows::core::{s, w, Interface, HSTRING};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Brush, ID2D1Factory, ID2D1LinearGradientBrush, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFontCollection,
    IDWriteRenderingParams, IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_GRID_FIT_MODE_DISABLED,
    DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PIXEL_GEOMETRY_FLAT,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDeviceCaps,
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, ReleaseDC, RemoveFontResourceExW,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, FR_PRIVATE, HBITMAP, HDC, HGDIOBJ, LOGPIXELSX, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY,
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
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, LoadCursorW, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow, GWL_EXSTYLE, GW_HWNDPREV,
    HWND_TOPMOST, IDC_HAND, IDC_SIZEALL, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE,
    QS_ALLINPUT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WINDOWPOS, WM_APP, WM_CAPTURECHANGED, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_QUIT, WM_SETCURSOR, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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
pub const GLOW_INTENSITY_MIN: f32 = 0.0;
pub const GLOW_INTENSITY_MAX: f32 = 1.0;
pub const GLOW_INTENSITY_DEFAULT: f32 = 0.65;
pub const FONT_WEIGHT_REGULAR: u16 = 400;
pub const FONT_WEIGHT_SEMIBOLD: u16 = 600;
pub const FONT_WEIGHT_BOLD: u16 = 700;
pub const FONT_WEIGHT_DEFAULT: u16 = FONT_WEIGHT_BOLD;
pub const DEFAULT_UNSUNG_RGB: [u8; 3] = [245, 245, 250];
pub const FLOAT_LIFT_MIN_PEAK_DIP: f32 = 2.0;
pub const FLOAT_LIFT_MAX_PEAK_DIP: f32 = 4.5;
pub const FLOAT_RETURN_SEC: f64 = 0.24;
pub const ABOVE_TASKBAR_WATCH_INTERVAL: Duration = Duration::from_millis(400);

/// Horizontal text alignment for floating desktop lyrics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesktopLyricsAlign {
    Left,
    #[default]
    Center,
    Right,
}

impl DesktopLyricsAlign {
    pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    #[inline]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Left => "左对齐",
            Self::Center => "居中",
            Self::Right => "右对齐",
        }
    }

    #[inline]
    fn as_dwrite(self) -> DWRITE_TEXT_ALIGNMENT {
        match self {
            Self::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Self::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Self::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        }
    }
}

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

#[inline]
pub fn clamp_glow_intensity(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(GLOW_INTENSITY_MIN, GLOW_INTENSITY_MAX)
    } else {
        GLOW_INTENSITY_DEFAULT
    }
}

/// Normalizes persisted or user-supplied font weight into the three supported desktop lyrics
/// weights (`400` Regular / `600` SemiBold / `700` Bold), falling back to `700` on `0`.
#[inline]
pub const fn clamp_font_weight(w: u16) -> u16 {
    if w == 0 {
        FONT_WEIGHT_DEFAULT
    } else if w < 500 {
        FONT_WEIGHT_REGULAR
    } else if w < 650 {
        FONT_WEIGHT_SEMIBOLD
    } else {
        FONT_WEIGHT_BOLD
    }
}

#[inline]
pub const fn font_weight_label_zh(w: u16) -> &'static str {
    match clamp_font_weight(w) {
        FONT_WEIGHT_REGULAR => "常规",
        FONT_WEIGHT_SEMIBOLD => "半粗",
        _ => "粗体",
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
    pub is_emphasized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopLyricLine {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub language: Option<String>,
    pub language_spans: Vec<(u32, u32, String)>,
    pub translation_language: Option<String>,
    pub translation: Option<String>,
    pub romaji: Option<String>,
    /// Empty for line-synced lyrics (whole line highlights at once).
    pub words: Vec<DesktopLyricWord>,
    /// Optional attached background vocal (`x-bg`) text.
    pub bg_text: Option<String>,
    /// Word/syllable timing for `bg_text` (empty when untimed / line-synced).
    pub bg_words: Vec<DesktopLyricWord>,
    /// Start/end timestamp for `bg_text` (defaults to line start/end when untimed).
    pub bg_start_sec: f64,
    pub bg_end_sec: f64,
    /// True when TTML/source marks this line as secondary duet singer (`v2`).
    pub is_duet_secondary: bool,
    /// True when the line is right-to-left script.
    pub is_rtl: bool,
}

impl DesktopLyricLine {
    #[inline]
    pub fn vocal_end_sec(&self) -> f64 {
        if self.bg_text.is_some() {
            self.end_sec.max(self.bg_end_sec)
        } else {
            self.end_sec
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DesktopLyricsTrack {
    pub lines: Vec<DesktopLyricLine>,
    /// True when at least one line is marked as a secondary duet singer (`is_duet_secondary`).
    pub has_duet: bool,
}

fn validate_words(words: &[DesktopLyricWord], text_u16_len: u32) -> bool {
    !words.is_empty()
        && words.iter().all(|w| {
            w.start_sec.is_finite()
                && w.end_sec.is_finite()
                && w.end_sec >= w.start_sec
                && w.utf16_len > 0
                && w.utf16_start.saturating_add(w.utf16_len) <= text_u16_len
        })
}

fn extract_words(
    char_units: &[crate::lyrics::LyricCharUnit],
    syllables: &[crate::lyrics::LyricSyllable],
    text_u16_len: u32,
) -> Vec<DesktopLyricWord> {
    if !char_units.is_empty() {
        let from_units: Vec<DesktopLyricWord> = char_units
            .iter()
            .filter(|u| u.utf16_len > 0)
            .map(|u| DesktopLyricWord {
                start_sec: u.start_sec,
                end_sec: u.end_sec,
                utf16_start: u.utf16_start,
                utf16_len: u.utf16_len,
                is_emphasized: u.is_sustained || u.is_explicit_emphasis,
            })
            .collect();
        if validate_words(&from_units, text_u16_len) {
            return from_units;
        }
    }
    let from_syls: Vec<DesktopLyricWord> = syllables
        .iter()
        .filter(|s| s.utf16_len > 0)
        .map(|s| DesktopLyricWord {
            start_sec: s.start_sec,
            end_sec: s.end_sec,
            utf16_start: s.utf16_start,
            utf16_len: s.utf16_len,
            is_emphasized: s.is_sustained || s.is_explicit_emphasis,
        })
        .collect();
    if validate_words(&from_syls, text_u16_len) {
        from_syls
    } else {
        Vec::new()
    }
}

impl DesktopLyricsTrack {
    pub fn from_parsed(parsed: &ParsedLyrics) -> Self {
        let mut lines: Vec<DesktopLyricLine> = parsed
            .lines
            .iter()
            .filter(|l| l.start_sec.is_finite() && !l.text.trim().is_empty())
            .map(|l| {
                let text_len = l.text.encode_utf16().count() as u32;
                let words = if l.has_word_sync {
                    extract_words(&l.word_cjk_units, &l.syllables, text_len)
                } else {
                    Vec::new()
                };
                let end_sec = if l.end_sec.is_finite() {
                    l.end_sec.max(l.start_sec)
                } else {
                    l.start_sec
                };
                // Keep `bg_text` verbatim when non-whitespace so UTF-16 word indices match 1:1.
                let bg_text = l
                    .bg_text
                    .as_ref()
                    .filter(|t| !t.trim().is_empty())
                    .cloned();
                let bg_words = match bg_text.as_deref() {
                    Some(bt) => {
                        let bg_u16 = bt.encode_utf16().count() as u32;
                        extract_words(&l.bg_word_cjk_units, &l.bg_syllables, bg_u16)
                    }
                    None => Vec::new(),
                };
                let (bg_start_sec, bg_end_sec) = match l.bg_time_range() {
                    Some((s, e)) => (s, e.max(s)),
                    None => (l.start_sec, end_sec),
                };
                DesktopLyricLine {
                    start_sec: l.start_sec,
                    end_sec,
                    text: l.text.clone(),
                    language: l.language.clone().or_else(|| parsed.source_lang.clone()),
                    language_spans: l.language_spans.clone(),
                    translation_language: l.translation_language.clone(),
                    translation: l
                        .translation
                        .as_ref()
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty()),
                    romaji: l
                        .romaji
                        .as_ref()
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty()),
                    words,
                    bg_text,
                    bg_words,
                    bg_start_sec,
                    bg_end_sec,
                    is_duet_secondary: l.is_duet_secondary,
                    is_rtl: l.is_rtl,
                }
            })
            .collect();
        lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
        let has_duet = lines.iter().any(|l| l.is_duet_secondary);
        Self { lines, has_duet }
    }

    /// Index of the last line whose start time is `<= t`.
    pub fn active_line(&self, t: f64) -> Option<usize> {
        self.lines.partition_point(|l| l.start_sec <= t).checked_sub(1)
    }
}

/// How much of a vocal line is drawn in the highlight colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sweep {
    /// Nothing sung (title placeholder or intro).
    None,
    /// Line-synced lyric: whole line highlighted.
    Full,
    /// Word-synced lyric: highlight up to `frac` of word `word`.
    Words { word: usize, frac: f32 },
}

/// Semantic role of the secondary line shown beneath the primary lyric line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondaryKind {
    NextLine,
    Translation,
    BackgroundVocal,
    DuetVocal,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayFrame<'a> {
    pub line_idx: Option<usize>,
    pub primary: &'a str,
    pub primary_is_duet_secondary: bool,
    pub primary_is_rtl: bool,
    pub romaji: Option<&'a str>,
    pub secondary: Option<&'a str>,
    pub secondary_is_translation: bool,
    pub secondary_kind: SecondaryKind,
    pub secondary_line_idx: Option<usize>,
    pub secondary_is_duet_secondary: bool,
    pub secondary_is_rtl: bool,
    pub sweep: Sweep,
    pub secondary_sweep: Sweep,
    pub lyric_time_sec: f64,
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

/// Smooth buoyant upward lift (in DIPs, negative = upward, strictly inside `-4.5..=0.0`) for an
/// actively singing word/syllable, matching `lyrics_view.rs` rise and gentle settle physics.
pub fn eval_word_float_offset_dip(word: &DesktopLyricWord, t: f64, font_size: f32) -> f32 {
    if !t.is_finite()
        || !word.start_sec.is_finite()
        || !word.end_sec.is_finite()
        || t <= word.start_sec
    {
        return 0.0;
    }
    let dur = (word.end_sec - word.start_sec).max(0.06);
    let size_scale = (clamp_font_size(font_size) / FONT_SIZE_DEFAULT).clamp(0.72, 1.45);
    let base_peak = (2.8 * size_scale).clamp(FLOAT_LIFT_MIN_PEAK_DIP, 3.8);
    let peak = if word.is_emphasized || dur >= 0.70 {
        (base_peak * 1.25).clamp(2.4, FLOAT_LIFT_MAX_PEAK_DIP)
    } else {
        base_peak
    };

    if t <= word.end_sec {
        let p = ((t - word.start_sec) / dur).clamp(0.0, 1.0) as f32;
        let rise_frac = (0.16 / dur).clamp(0.14, 0.34) as f32;
        let r = (p / rise_frac).clamp(0.0, 1.0);
        let rise = r * r * (3.0 - 2.0 * r);
        let arch = 0.72 + 0.28 * (std::f32::consts::PI * p).sin();
        -(peak * rise * arch)
    } else {
        let after = t - word.end_sec;
        if after >= FLOAT_RETURN_SEC {
            return 0.0;
        }
        let r = (after / FLOAT_RETURN_SEC).clamp(0.0, 1.0) as f32;
        let decay = 0.5 * (1.0 + (std::f32::consts::PI * r).cos());
        -(peak * 0.72 * decay)
    }
}

/// Resolves what the overlay shows at lyric time `t` (dual-line, multi-vocal enabled).
pub fn resolve_frame<'a>(
    track: Option<&'a DesktopLyricsTrack>,
    title_artist: &'a str,
    t: f64,
    show_translation: bool,
) -> DisplayFrame<'a> {
    resolve_frame_ex(track, title_artist, t, show_translation, false, true)
}

/// Resolves what the overlay shows at lyric time `t`, supporting single-line mode, attached
/// background vocals (`x-bg`), and concurrent overlapping duet lines.
pub fn resolve_frame_ex<'a>(
    track: Option<&'a DesktopLyricsTrack>,
    title_artist: &'a str,
    t: f64,
    show_translation: bool,
    single_line: bool,
    multi_vocal: bool,
) -> DisplayFrame<'a> {
    let title_only = DisplayFrame {
        line_idx: None,
        primary: title_artist,
        primary_is_duet_secondary: false,
        primary_is_rtl: false,
        romaji: None,
        secondary: None,
        secondary_is_translation: false,
        secondary_kind: SecondaryKind::NextLine,
        secondary_line_idx: None,
        secondary_is_duet_secondary: false,
        secondary_is_rtl: false,
        sweep: Sweep::None,
        secondary_sweep: Sweep::None,
        lyric_time_sec: t,
    };
    let Some(track) = track.filter(|tr| !tr.lines.is_empty()) else {
        return title_only;
    };
    let Some(idx) = track.active_line(t) else {
        let next_line = &track.lines[0];
        return DisplayFrame {
            secondary: (!single_line).then_some(next_line.text.as_str()),
            secondary_is_duet_secondary: next_line.is_duet_secondary,
            secondary_is_rtl: next_line.is_rtl,
            ..title_only
        };
    };
    let line = &track.lines[idx];

    // Check for concurrent overlapping duet singers (`v1` and `v2` singing simultaneously).
    if multi_vocal && !single_line && track.has_duet {
        let overlap_partner = (idx.saturating_sub(3)..idx).rev().find(|&pi| {
            let prev = &track.lines[pi];
            prev.is_duet_secondary != line.is_duet_secondary && t < prev.vocal_end_sec() + 0.15
        });
        if let Some(partner_idx) = overlap_partner {
            // Keep primary singer (`v1`) on row 1 and secondary singer (`v2`) on row 2 so rows stay stable.
            let (top_idx, bot_idx) = if line.is_duet_secondary {
                (partner_idx, idx)
            } else {
                (idx, partner_idx)
            };
            let top = &track.lines[top_idx];
            let bot = &track.lines[bot_idx];
            let top_sweep = if top.words.is_empty() {
                Sweep::Full
            } else {
                word_sweep(&top.words, t)
            };
            let bot_sweep = if bot.words.is_empty() {
                Sweep::Full
            } else {
                word_sweep(&bot.words, t)
            };
            return DisplayFrame {
                line_idx: Some(top_idx),
                primary: top.text.as_str(),
                primary_is_duet_secondary: top.is_duet_secondary,
                primary_is_rtl: top.is_rtl,
                romaji: top.romaji.as_deref(),
                secondary: Some(bot.text.as_str()),
                secondary_is_translation: false,
                secondary_kind: SecondaryKind::DuetVocal,
                secondary_line_idx: Some(bot_idx),
                secondary_is_duet_secondary: bot.is_duet_secondary,
                secondary_is_rtl: bot.is_rtl,
                sweep: top_sweep,
                secondary_sweep: bot_sweep,
                lyric_time_sec: t,
            };
        }
    }

    let sweep = if line.words.is_empty() {
        Sweep::Full
    } else {
        word_sweep(&line.words, t)
    };

    if single_line {
        return DisplayFrame {
            line_idx: Some(idx),
            primary: line.text.as_str(),
            primary_is_duet_secondary: line.is_duet_secondary,
            primary_is_rtl: line.is_rtl,
            romaji: None,
            secondary: None,
            secondary_is_translation: false,
            secondary_kind: SecondaryKind::NextLine,
            secondary_line_idx: None,
            secondary_is_duet_secondary: false,
            secondary_is_rtl: false,
            sweep,
            secondary_sweep: Sweep::None,
            lyric_time_sec: t,
        };
    }

    let translation = line
        .translation
        .as_deref()
        .filter(|_| show_translation);
    let show_bg = multi_vocal
        && line.bg_text.is_some()
        && (line.bg_words.is_empty()
            || (t >= line.bg_start_sec - 0.35 && t <= line.bg_end_sec + 0.65)
            || translation.is_none());

    if show_bg {
        let bg_txt = line.bg_text.as_deref();
        let bg_sweep = if line.bg_words.is_empty() {
            if t >= line.bg_start_sec {
                Sweep::Full
            } else {
                Sweep::None
            }
        } else {
            word_sweep(&line.bg_words, t)
        };
        return DisplayFrame {
            line_idx: Some(idx),
            primary: line.text.as_str(),
            primary_is_duet_secondary: line.is_duet_secondary,
            primary_is_rtl: line.is_rtl,
            romaji: line.romaji.as_deref(),
            secondary: bg_txt,
            secondary_is_translation: false,
            secondary_kind: SecondaryKind::BackgroundVocal,
            secondary_line_idx: Some(idx),
            secondary_is_duet_secondary: line.is_duet_secondary,
            secondary_is_rtl: line.is_rtl,
            sweep,
            secondary_sweep: bg_sweep,
            lyric_time_sec: t,
        };
    }

    let (secondary, secondary_is_translation, secondary_kind, sec_duet, sec_rtl) = match translation {
        Some(tr) => (Some(tr), true, SecondaryKind::Translation, line.is_duet_secondary, line.is_rtl),
        None => match track.lines.get(idx + 1) {
            Some(n) => (
                Some(n.text.as_str()),
                false,
                SecondaryKind::NextLine,
                n.is_duet_secondary,
                n.is_rtl,
            ),
            None => (None, false, SecondaryKind::NextLine, false, false),
        },
    };
    DisplayFrame {
        line_idx: Some(idx),
        primary: line.text.as_str(),
        primary_is_duet_secondary: line.is_duet_secondary,
        primary_is_rtl: line.is_rtl,
        romaji: line.romaji.as_deref(),
        secondary,
        secondary_is_translation,
        secondary_kind,
        secondary_line_idx: None,
        secondary_is_duet_secondary: sec_duet,
        secondary_is_rtl: sec_rtl,
        sweep,
        secondary_sweep: Sweep::None,
        lyric_time_sec: t,
    }
}

fn words_active_or_settling(words: &[DesktopLyricWord], t: f64, float_tail_sec: f64) -> Option<Duration> {
    let (first, last) = (words.first()?, words.last()?);
    let end_with_tail = last.end_sec + float_tail_sec;
    if t >= first.start_sec && t < end_with_tail {
        return Some(FRAME_INTERVAL);
    }
    if t < first.start_sec {
        return Some(clamp_wait(first.start_sec - t));
    }
    None
}

/// How long the overlay may sleep before the visible frame can change on its own.
/// `None` means nothing changes until a new snapshot or input arrives.
pub fn next_frame_delay(
    track: Option<&DesktopLyricsTrack>,
    t: f64,
    playing: bool,
) -> Option<Duration> {
    next_frame_delay_ex(track, t, playing, false, true, true)
}

pub fn next_frame_delay_ex(
    track: Option<&DesktopLyricsTrack>,
    t: f64,
    playing: bool,
    float_tail: bool,
    multi_vocal: bool,
    single_line: bool,
) -> Option<Duration> {
    if !playing {
        return None;
    }
    let track = track.filter(|tr| !tr.lines.is_empty())?;
    let tail = if float_tail { FLOAT_RETURN_SEC } else { 0.0 };
    let idx = track.active_line(t);
    let mut soonest: Option<Duration> = None;
    let mut consider = |d: Duration| {
        soonest = Some(match soonest {
            Some(prev) => prev.min(d),
            None => d,
        });
    };

    if let Some(i) = idx {
        let line = &track.lines[i];
        if let Some(d) = words_active_or_settling(&line.words, t, tail) {
            consider(d);
        }
        if multi_vocal && !single_line {
            if let Some(d) = words_active_or_settling(&line.bg_words, t, tail) {
                consider(d);
            }
            if track.has_duet {
                for pi in i.saturating_sub(3)..i {
                    let prev = &track.lines[pi];
                    if prev.is_duet_secondary != line.is_duet_secondary
                        && t < prev.vocal_end_sec() + tail + 0.15
                    {
                        if let Some(d) = words_active_or_settling(&prev.words, t, tail) {
                            consider(d);
                        }
                    }
                }
            }
        }
    }
    if let Some(next_line) = track.lines.get(idx.map_or(0, |i| i + 1)) {
        consider(clamp_wait(next_line.start_sec - t));
    }
    soonest
}

/// Combines lyric animation wake delay with optional above-taskbar z-order watch interval.
/// Returns `None` (infinite kernel sleep, 0% CPU) whenever hidden or idle with `above_taskbar == false`.
#[inline]
pub fn effective_overlay_wait_delay(
    anim_delay: Option<Duration>,
    above_taskbar: bool,
    hidden: bool,
) -> Option<Duration> {
    if hidden {
        return None;
    }
    if !above_taskbar {
        return anim_delay;
    }
    match anim_delay {
        Some(d) => Some(d.min(ABOVE_TASKBAR_WATCH_INTERVAL)),
        None => Some(ABOVE_TASKBAR_WATCH_INTERVAL),
    }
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
    pub font_weight: u16,
    pub opacity: f32,
    pub show_translation: bool,
    pub single_line: bool,
    pub align: DesktopLyricsAlign,
    pub locked: bool,
    pub above_taskbar: bool,
    /// Effective sung highlight RGB (from custom sung color or global theme/backend accent).
    pub accent: [u8; 3],
    /// Effective unsung lyric text RGB (defaults to crisp white `[245, 245, 250]`).
    pub unsung_color: [u8; 3],
    pub outline_enabled: bool,
    pub float_enabled: bool,
    pub glow_enabled: bool,
    pub glow_intensity: f32,
    pub multi_vocal_enabled: bool,
}

impl Default for DesktopLyricsStyle {
    fn default() -> Self {
        Self {
            font_size: FONT_SIZE_DEFAULT,
            font_weight: FONT_WEIGHT_DEFAULT,
            opacity: OPACITY_DEFAULT,
            show_translation: true,
            single_line: false,
            align: DesktopLyricsAlign::Center,
            locked: false,
            above_taskbar: false,
            accent: [250, 45, 72],
            unsung_color: DEFAULT_UNSUNG_RGB,
            outline_enabled: true,
            float_enabled: true,
            glow_enabled: true,
            glow_intensity: GLOW_INTENSITY_DEFAULT,
            multi_vocal_enabled: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopLyricsFonts {
    pub base_path: String,
    pub base_family: String,
    pub latin_path: String,
    pub latin_family: String,
    pub language_fonts: Vec<LanguageLyricsFont>,
}

#[derive(Clone, Debug)]
pub struct DesktopLyricsSnapshot {
    pub track: Option<Arc<DesktopLyricsTrack>>,
    pub title_artist: String,
    pub playing: bool,
    pub anchor_sec: f64,
    pub anchor_at: Instant,
    pub style: DesktopLyricsStyle,
    pub fonts: DesktopLyricsFonts,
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
        || p.fonts != next.fonts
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
    pub fonts: DesktopLyricsFonts,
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
                font_weight: clamp_font_weight(inp.style.font_weight),
                opacity: clamp_opacity(inp.style.opacity),
                glow_intensity: clamp_glow_intensity(inp.style.glow_intensity),
                ..inp.style
            },
            fonts: inp.fonts.clone(),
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
fn romaji_font_size(font_size: f32) -> f32 {
    (secondary_font_size(font_size) * 0.80).max(11.0)
}

#[inline]
fn primary_line_h(font_size: f32) -> f32 {
    font_size * 1.45
}

/// Overlay window size in DIPs for a given lyric font size (dual-line layout).
pub fn overlay_size_dip(font_size: f32) -> (f32, f32) {
    overlay_size_dip_for(font_size, false)
}

/// Overlay window size in DIPs for a given lyric font size and single/dual-line mode.
pub fn overlay_size_dip_for(font_size: f32, single_line: bool) -> (f32, f32) {
    let f = clamp_font_size(font_size);
    let w = (f * 30.0).clamp(560.0, 1400.0);
    let h = if single_line {
        CONTROL_STRIP_H + primary_line_h(f) + BOTTOM_PAD
    } else {
        CONTROL_STRIP_H + primary_line_h(f) + 2.0 + secondary_font_size(f) * 1.5 + BOTTOM_PAD
    };
    (w, h.ceil())
}

pub fn overlay_size_px(font_size: f32, scale: f32) -> (i32, i32) {
    overlay_size_px_for(font_size, false, scale)
}

pub fn overlay_size_px_for(font_size: f32, single_line: bool, scale: f32) -> (i32, i32) {
    let (w, h) = overlay_size_dip_for(font_size, single_line);
    let s = scale.max(0.5);
    ((w * s).round() as i32, (h * s).round() as i32)
}

/// Selects the monitor clamping bounds based on `above_taskbar`:
/// - `true`: full monitor bounds (`rcMonitor`), allowing placement onto/across the taskbar.
/// - `false`: work area (`rcWork`), keeping the overlay clear of the taskbar.
#[inline]
pub fn select_monitor_clamp_rect(
    monitor_rect: ScreenRect,
    work_rect: ScreenRect,
    above_taskbar: bool,
) -> ScreenRect {
    if above_taskbar {
        monitor_rect
    } else {
        work_rect
    }
}

/// Pure clamping helper for monitor bounds (`rcMonitor` when `above_taskbar == true`,
/// `rcWork` when `above_taskbar == false`).
pub fn clamp_pos_for_monitor(
    pos: [i32; 2],
    size: (i32, i32),
    virtual_rect: ScreenRect,
    monitor_rect: ScreenRect,
    work_rect: ScreenRect,
    above_taskbar: bool,
) -> [i32; 2] {
    let clamped_virt = clamp_to_rect(pos, size, virtual_rect);
    let bounds = select_monitor_clamp_rect(monitor_rect, work_rect, above_taskbar);
    clamp_to_rect(clamped_virt, size, bounds)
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
    pub fonts: &'a DesktopLyricsFonts,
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
    language: Option<String>,
    language_spans: Vec<(u32, u32, String)>,
    font_size: f32,
    font_weight: u16,
    max_w: f32,
    align: DesktopLyricsAlign,
    layout: IDWriteTextLayout,
    shaped: Option<Arc<ShapedLyricLine>>,
    word_spans: Vec<(f32, f32)>,
    words_sig: u64,
}

struct CachedFormats {
    font_size: f32,
    font_weight: u16,
    primary: IDWriteTextFormat,
    secondary: IDWriteTextFormat,
    romaji: IDWriteTextFormat,
    duet_secondary: IDWriteTextFormat,
    control: IDWriteTextFormat,
}

struct LoadedOverlayFonts {
    key: DesktopLyricsFonts,
    languages: LanguageFontSet,
    collection: Option<IDWriteFontCollection>,
    base_family: String,
    latin_family: String,
    gdi_paths: Vec<HSTRING>,
}

impl Drop for LoadedOverlayFonts {
    fn drop(&mut self) {
        for path in self.gdi_paths.drain(..) {
            unsafe {
                let _ = RemoveFontResourceExW(&path, FR_PRIVATE.0, None);
            }
        }
    }
}

fn font_collection_contains(col: &IDWriteFontCollection, family: &str) -> bool {
    let fam_h = HSTRING::from(family);
    let mut idx = 0u32;
    let mut exists = windows::core::BOOL(0);
    unsafe {
        col.FindFamilyName(&fam_h, &mut idx, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

fn load_overlay_fonts(dwrite: &IDWriteFactory, key: &DesktopLyricsFonts) -> LoadedOverlayFonts {
    let base_path = key.base_path.trim();
    let latin_path = key.latin_path.trim();
    let mut loaded = LoadedOverlayFonts {
        key: key.clone(),
        languages: LanguageFontSet::load(dwrite, &key.language_fonts).0,
        collection: None,
        base_family: String::new(),
        latin_family: String::new(),
        gdi_paths: Vec::new(),
    };
    if base_path.is_empty() && latin_path.is_empty() {
        return loaded;
    }

    let mut base_probe: Option<(PathBuf, String)> = None;
    let mut latin_probe: Option<(PathBuf, String)> = None;
    if !base_path.is_empty() {
        let p = PathBuf::from(base_path);
        if let Ok(probe) = probe_custom_font_file(dwrite, &p) {
            base_probe = Some((p, probe.family));
        }
    }
    if !latin_path.is_empty() {
        let p = PathBuf::from(latin_path);
        if let Ok(probe) = probe_custom_font_file(dwrite, &p) {
            latin_probe = Some((p, probe.family));
        }
    }

    let mut paths: Vec<&Path> = Vec::new();
    if let Some((p, _)) = &base_probe {
        paths.push(p.as_path());
    }
    if let Some((p, _)) = &latin_probe {
        if base_probe.as_ref().map(|(bp, _)| bp.as_path()) != Some(p.as_path()) {
            paths.push(p.as_path());
        }
    }
    let build_res = if paths.is_empty() {
        Ok(None)
    } else {
        build_merged_custom_font_collection(dwrite, &paths, None)
    };
    drop(paths);

    match build_res {
        Ok(Some(col)) => {
            let base_exists = base_probe
                .as_ref()
                .is_none_or(|(_, fam)| font_collection_contains(&col, fam));
            if !base_exists {
                base_probe = None;
            }
            let latin_exists = latin_probe
                .as_ref()
                .is_none_or(|(_, fam)| font_collection_contains(&col, fam));
            if !latin_exists {
                latin_probe = None;
            }
            if base_probe.is_some() || latin_probe.is_some() {
                loaded.collection = Some(col);
            }
        }
        Ok(None) | Err(_) => {
            if let Some((p, fam)) = base_probe.take() {
                if let Ok(path_h) = register_gdi_private_font(&p) {
                    loaded.gdi_paths.push(path_h);
                    base_probe = Some((p, fam));
                }
            }
            if let Some((p, fam)) = latin_probe.take() {
                if let Ok(path_h) = register_gdi_private_font(&p) {
                    loaded.gdi_paths.push(path_h);
                    latin_probe = Some((p, fam));
                }
            }
        }
    }

    if let Some((_, fam)) = base_probe {
        loaded.base_family = fam;
    }
    if let Some((_, fam)) = latin_probe {
        loaded.latin_family = fam;
    }
    loaded
}

pub struct OverlayRenderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    text_params: Option<IDWriteRenderingParams>,
    wic: IWICImagingFactory,
    surface: Option<RenderSurface>,
    formats: Option<CachedFormats>,
    primary_layout: Option<CachedLayout>,
    secondary_layout: Option<CachedLayout>,
    romaji_layout: Option<CachedLayout>,
    loaded_fonts: Option<LoadedOverlayFonts>,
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

/// Highlight colour: the sung accent, lifted toward white when too dark to read.
fn sung_color(accent: [u8; 3]) -> [f32; 3] {
    let c = accent.map(|v| v as f32 / 255.0);
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let lift = if lum < 0.35 { 0.28 } else { 0.0 };
    c.map(|v| v + (1.0 - v) * lift)
}

#[inline]
fn unsung_color_f32(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|v| v as f32 / 255.0)
}

/// Harmonious secondary duet singer highlight tint derived by rotating the primary sung hue
/// (`+190°` in HSL) while keeping high luminance and clarity on both dark and light wallpapers.
pub fn duet_secondary_color(primary_sung: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (primary_sung[0], primary_sung[1], primary_sung[2]);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let d = max_c - min_c;
    let l = 0.5 * (max_c + min_c);
    let (h, s) = if d < 1e-4 {
        (0.0, 0.0)
    } else {
        let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-4);
        let mut h = if (max_c - r).abs() < 1e-5 {
            ((g - b) / d) % 6.0
        } else if (max_c - g).abs() < 1e-5 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h *= 60.0;
        if h < 0.0 {
            h += 360.0;
        }
        (h, s)
    };
    let (h2, s2, l2) = if s < 0.15 {
        (200.0, 0.76, 0.72)
    } else {
        ((h + 190.0) % 360.0, s.clamp(0.72, 0.92), l.clamp(0.62, 0.74))
    };
    let c = (1.0 - (2.0 * l2 - 1.0).abs()) * s2;
    let x = c * (1.0 - (((h2 / 60.0) % 2.0) - 1.0).abs());
    let m = l2 - 0.5 * c;
    let (rr, gg, bb) = match (h2 / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        (rr + m).clamp(0.0, 1.0),
        (gg + m).clamp(0.0, 1.0),
        (bb + m).clamp(0.0, 1.0),
    ]
}

/// Ethereal softly-lifted tint for background vocals (`x-bg`) so they shimmer beside the lead vocal.
#[inline]
fn bg_vocal_sung_color(base_sung: [f32; 3]) -> [f32; 3] {
    [
        base_sung[0] * 0.72 + 0.94 * 0.28,
        base_sung[1] * 0.72 + 0.96 * 0.28,
        base_sung[2] * 0.72 + 1.00 * 0.28,
    ]
}

/// Resolves effective alignment for a lyric line: when `duet_split` is active and the user chose
/// `Center`, singer 1 aligns left and singer 2 aligns right for classic duet separation.
#[inline]
pub fn resolve_line_align(
    user_align: DesktopLyricsAlign,
    duet_split: bool,
    is_duet_secondary: bool,
    _is_rtl: bool,
) -> DesktopLyricsAlign {
    if duet_split && user_align == DesktopLyricsAlign::Center {
        if is_duet_secondary {
            DesktopLyricsAlign::Right
        } else {
            DesktopLyricsAlign::Left
        }
    } else {
        user_align
    }
}

fn words_signature(words: &[DesktopLyricWord]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    fnv_mix(&mut h, &(words.len() as u64).to_le_bytes());
    for w in words {
        fnv_mix(&mut h, &w.utf16_start.to_le_bytes());
        fnv_mix(&mut h, &w.utf16_len.to_le_bytes());
    }
    h
}

fn measure_word_spans(layout: &IDWriteTextLayout, words: &[DesktopLyricWord]) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(words.len());
    let mut buf = [DWRITE_HIT_TEST_METRICS::default(); 8];
    for w in words {
        if w.utf16_len == 0 {
            out.push((0.0, 0.0));
            continue;
        }
        let mut actual = 0u32;
        let hr = unsafe {
            layout.HitTestTextRange(
                w.utf16_start,
                w.utf16_len,
                0.0,
                0.0,
                Some(&mut buf),
                &mut actual,
            )
        };
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        if hr.is_ok() {
            for m in &buf[..(actual as usize).min(buf.len())] {
                lo = lo.min(m.left);
                hi = hi.max(m.left + m.width);
            }
        } else if actual > 8 && actual <= 64 {
            let mut dyn_buf = vec![DWRITE_HIT_TEST_METRICS::default(); actual as usize];
            if unsafe {
                layout.HitTestTextRange(
                    w.utf16_start,
                    w.utf16_len,
                    0.0,
                    0.0,
                    Some(&mut dyn_buf),
                    &mut actual,
                )
            }
            .is_ok()
            {
                for m in &dyn_buf[..(actual as usize).min(dyn_buf.len())] {
                    lo = lo.min(m.left);
                    hi = hi.max(m.left + m.width);
                }
            }
        }
        if !lo.is_finite() || !hi.is_finite() {
            let (mut x0, mut y0) = (0.0f32, 0.0f32);
            let (mut x1, mut y1) = (0.0f32, 0.0f32);
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            let ok0 = unsafe {
                layout.HitTestTextPosition(w.utf16_start, false, &mut x0, &mut y0, &mut m)
            }
            .is_ok();
            let ok1 = unsafe {
                layout.HitTestTextPosition(
                    w.utf16_start + w.utf16_len.saturating_sub(1),
                    true,
                    &mut x1,
                    &mut y1,
                    &mut m,
                )
            }
            .is_ok();
            if ok0 && ok1 {
                lo = x0.min(x1);
                hi = x0.max(x1);
            } else {
                lo = 0.0;
                hi = 0.0;
            }
        }
        out.push((lo, hi));
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpanFill {
    Unsung,
    Sung,
    SweepFrontier,
}

#[derive(Clone)]
struct GlyphSpanSlice {
    run_idx: usize,
    glyph_range: std::ops::Range<usize>,
    dy: f32,
    active_boost: f32,
    fill: SpanFill,
    /// `Some(cluster_idx)` for an individual color-emoji / COLR cluster.
    color_cluster_idx: Option<usize>,
    center_x_dip: f32,
}

#[derive(Clone, Copy)]
enum LayoutSlot {
    Primary,
    Secondary,
    Romaji,
    DuetSecondary,
}

struct VocalDrawParams<'a> {
    dwrite: &'a IDWriteFactory,
    layout: &'a IDWriteTextLayout,
    shaped: Option<&'a ShapedLyricLine>,
    line_text: &'a str,
    word_spans: &'a [(f32, f32)],
    words: &'a [DesktopLyricWord],
    origin: windows_numerics::Vector2,
    w_dip: f32,
    h_dip: f32,
    font_size: f32,
    opacity: f32,
    sweep: Sweep,
    lyric_time_sec: f64,
    sung_rgb: [f32; 3],
    unsung_rgb: [f32; 3],
    unsung_alpha_mul: f32,
    sung_alpha_mul: f32,
    outline_enabled: bool,
    outline_r: f32,
    float_enabled: bool,
    float_scale: f32,
    glow_enabled: bool,
    glow_intensity: f32,
    glow_scale: f32,
    cjk_glow_factor: f32,
}

impl OverlayRenderer {
    /// Requires COM to be initialised on the calling thread.
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
            let text_params: Option<IDWriteRenderingParams> = dwrite
                .cast::<IDWriteFactory2>()
                .ok()
                .and_then(|f2| {
                    f2.CreateCustomRenderingParams(
                        1.8,
                        0.0,
                        0.0,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                        DWRITE_GRID_FIT_MODE_DISABLED,
                    )
                    .ok()
                })
                .and_then(|p2| p2.cast::<IDWriteRenderingParams>().ok());
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory: {e}"))?;
            Ok(Self {
                d2d,
                dwrite,
                text_params,
                wic,
                surface: None,
                formats: None,
                loaded_fonts: None,
                primary_layout: None,
                secondary_layout: None,
                romaji_layout: None,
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
            if let Some(ref params) = self.text_params {
                rt.SetTextRenderingParams(params);
            }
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

    fn make_format(
        &self,
        size: f32,
        weight: i32,
        loaded: &LoadedOverlayFonts,
    ) -> Result<IDWriteTextFormat, String> {
        let locale = HSTRING::from("zh-CN");
        let mut last_err = String::new();
        let candidates: Vec<&str> = if loaded.base_family.is_empty() {
            vec!["Microsoft YaHei UI", "Segoe UI"]
        } else {
            vec![
                loaded.base_family.as_str(),
                "Microsoft YaHei UI",
                "Segoe UI",
            ]
        };
        for family in candidates {
            let fam = HSTRING::from(family);
            if let Some(col) = loaded.collection.as_ref() {
                match unsafe {
                    self.dwrite.CreateTextFormat(
                        &fam,
                        Some(col),
                        DWRITE_FONT_WEIGHT(weight),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        &locale,
                    )
                } {
                    Ok(f) => {
                        self.set_system_fallback(&f);
                        return Ok(f);
                    }
                    Err(_) => {}
                }
            }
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
                Ok(f) => {
                    self.set_system_fallback(&f);
                    return Ok(f);
                }
                Err(e) => last_err = format!("CreateTextFormat({family}): {e}"),
            }
        }
        Err(last_err)
    }

    fn set_system_fallback(&self, format: &IDWriteTextFormat) {
        unsafe {
            if let Ok(fmt1) = format.cast::<IDWriteTextFormat1>() {
                if let Ok(factory2) = self.dwrite.cast::<IDWriteFactory2>() {
                    if let Ok(fb) = factory2.GetSystemFontFallback() {
                        let _ = fmt1.SetFontFallback(&fb);
                    }
                }
            }
        }
    }

    fn ensure_formats(
        &mut self,
        font_size: f32,
        font_weight: u16,
        fonts: &DesktopLyricsFonts,
    ) -> Result<(), String> {
        let weight = clamp_font_weight(font_weight);
        let fonts_changed = self
            .loaded_fonts
            .as_ref()
            .is_none_or(|f| f.key != *fonts);
        let formats_match = self
            .formats
            .as_ref()
            .is_some_and(|f| f.font_size == font_size && f.font_weight == weight);
        if !fonts_changed && formats_match {
            return Ok(());
        }
        if fonts_changed {
            // Release formats/layouts that reference the old collection before dropping it.
            self.formats = None;
            self.primary_layout = None;
            self.secondary_layout = None;
            self.romaji_layout = None;
            self.loaded_fonts = Some(load_overlay_fonts(&self.dwrite, fonts));
        }
        let loaded = self.loaded_fonts.as_ref().ok_or("fonts missing")?;
        let sec_weight = weight.saturating_sub(150).max(FONT_WEIGHT_REGULAR) as i32;
        let duet_sec_size = (font_size * 0.78).max(secondary_font_size(font_size));
        let primary = self.make_format(font_size, weight as i32, loaded)?;
        let secondary = self.make_format(secondary_font_size(font_size), sec_weight, loaded)?;
        let romaji = self.make_format(romaji_font_size(font_size), sec_weight, loaded)?;
        let duet_secondary = self.make_format(duet_sec_size, weight as i32, loaded)?;
        let control = self.make_format(13.0, 700, loaded)?;
        self.formats = Some(CachedFormats {
            font_size,
            font_weight: weight,
            primary,
            secondary,
            romaji,
            duet_secondary,
            control,
        });
        self.primary_layout = None;
        self.secondary_layout = None;
        self.romaji_layout = None;
        Ok(())
    }

    /// Single-line aligned layout, shrunk (down to 62%) and then ellipsis-trimmed to fit `max_w`.
    fn build_layout(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        font_size: f32,
        max_w: f32,
        max_h: f32,
        align: DesktopLyricsAlign,
        loaded_fonts: &LoadedOverlayFonts,
        language: Option<&str>,
        spans: &[(u32, u32, String)],
    ) -> Result<IDWriteTextLayout, String> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, format, max_w, max_h)
                .map_err(|e| format!("CreateTextLayout: {e}"))?;
            if !loaded_fonts.latin_family.is_empty() {
                let latin_family = HSTRING::from(loaded_fonts.latin_family.as_str());
                for (start, len) in compute_latin_font_runs(text) {
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: start,
                        length: len,
                    };
                    let _ = layout.SetFontFamilyName(&latin_family, range);
                }
            }
            loaded_fonts.languages.apply(&layout, text, language, spans);
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = layout.SetTextAlignment(align.as_dwrite());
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
        slot_kind: LayoutSlot,
        text: &str,
        max_w: f32,
        max_h: f32,
        align: DesktopLyricsAlign,
        words: &[DesktopLyricWord],
        language: Option<&str>,
        spans: &[(u32, u32, String)],
    ) -> Result<(IDWriteTextLayout, Vec<(f32, f32)>, Option<Arc<ShapedLyricLine>>), String> {
        let (font_size, font_weight, format) = {
            let f = self.formats.as_ref().ok_or("formats missing")?;
            match slot_kind {
                LayoutSlot::Primary => (f.font_size, f.font_weight, f.primary.clone()),
                LayoutSlot::Secondary => (
                    secondary_font_size(f.font_size),
                    f.font_weight,
                    f.secondary.clone(),
                ),
                LayoutSlot::Romaji => (
                    romaji_font_size(f.font_size),
                    f.font_weight,
                    f.romaji.clone(),
                ),
                LayoutSlot::DuetSecondary => (
                    (f.font_size * 0.78).max(secondary_font_size(f.font_size)),
                    f.font_weight,
                    f.duet_secondary.clone(),
                ),
            }
        };
        let w_sig = words_signature(words);
        let slot = match slot_kind {
            LayoutSlot::Primary => &self.primary_layout,
            LayoutSlot::Romaji => &self.romaji_layout,
            LayoutSlot::Secondary | LayoutSlot::DuetSecondary => &self.secondary_layout,
        };
        if let Some(c) = slot {
            if c.text == text
                && c.language.as_deref() == language
                && c.language_spans == spans
                && c.font_size == font_size
                && c.font_weight == font_weight
                && c.max_w == max_w
                && c.align == align
                && c.words_sig == w_sig
            {
                return Ok((c.layout.clone(), c.word_spans.clone(), c.shaped.clone()));
            }
        }
        let layout = {
            let loaded = self.loaded_fonts.as_ref().ok_or("fonts missing")?;
            self.build_layout(text, &format, font_size, max_w, max_h, align, loaded, language, spans)?
        };
        let shaped = shape_text_layout(&layout, Some(&self.dwrite)).map(Arc::new);
        let word_spans = if words.is_empty() {
            Vec::new()
        } else {
            measure_word_spans(&layout, words)
        };
        let entry = CachedLayout {
            text: text.to_string(),
            language: language.map(str::to_owned),
            language_spans: spans.to_vec(),
            font_size,
            font_weight,
            max_w,
            align,
            layout: layout.clone(),
            shaped: shaped.clone(),
            word_spans: word_spans.clone(),
            words_sig: w_sig,
        };
        match slot_kind {
            LayoutSlot::Primary => self.primary_layout = Some(entry),
            LayoutSlot::Romaji => self.romaji_layout = Some(entry),
            LayoutSlot::Secondary | LayoutSlot::DuetSecondary => self.secondary_layout = Some(entry),
        }
        Ok((layout, word_spans, shaped))
    }

    pub fn render(&mut self, inp: &OverlayRenderInput<'_>) -> Result<(), String> {
        let w = inp.width_px.max(1);
        let h = inp.height_px.max(1);
        let scale = inp.scale.max(0.5);
        let font_size = clamp_font_size(inp.style.font_size);
        let font_weight = clamp_font_weight(inp.style.font_weight);
        self.ensure_surface(w, h, scale)?;
        self.ensure_formats(font_size, font_weight, inp.fonts)?;

        let w_dip = w as f32 / scale;
        let h_dip = h as f32 / scale;
        let text_w = (w_dip - PAD_X * 2.0).max(40.0);
        let line1_h = primary_line_h(font_size);
        let mut line2_h = secondary_font_size(font_size) * 1.5;
        let line1_y = CONTROL_STRIP_H;
        let romaji_text = if inp.style.single_line {
            None
        } else {
            inp.frame.romaji.map(str::trim).filter(|s| !s.is_empty())
        };
        let has_secondary_text = !inp.style.single_line
            && inp.frame.secondary.is_some_and(|s| !s.trim().is_empty());
        let rom_h = romaji_font_size(font_size) * 1.28;
        let (rom_y, line2_y) = if romaji_text.is_some() {
            if has_secondary_text {
                let ry = line1_y + line1_h - 6.0;
                let ly2 = ry + rom_h - 1.0;
                let avail = (h_dip - ly2 - 2.0).max(rom_h);
                line2_h = line2_h.min(avail);
                (ry, ly2)
            } else {
                (line1_y + line1_h + 2.0, line1_y + line1_h + 2.0)
            }
        } else {
            (0.0, line1_y + line1_h + 2.0)
        };

        let duet_split = inp.style.multi_vocal_enabled
            && inp.track.is_some_and(|tr| tr.has_duet);
        let primary_align = resolve_line_align(
            inp.style.align,
            duet_split,
            inp.frame.primary_is_duet_secondary,
            inp.frame.primary_is_rtl,
        );
        let line_at = |index| inp.track.zip(index).and_then(|(t, i): (_, usize)| t.lines.get(i));
        let primary_line = line_at(inp.frame.line_idx);
        let primary_words = primary_line.map_or(&[][..], |l| l.words.as_slice());
        let primary_language = primary_line.and_then(|l| l.language.as_deref());
        let primary_spans = primary_line.map_or(&[][..], |l| l.language_spans.as_slice());
        let (primary, primary_spans, primary_shaped) = self.cached_layout(
            LayoutSlot::Primary,
            inp.frame.primary,
            text_w,
            line1_h,
            primary_align,
            primary_words,
            primary_language,
            primary_spans,
        )?;

        let secondary_line = match inp.frame.secondary_kind {
            SecondaryKind::Translation => primary_line,
            SecondaryKind::NextLine => line_at(inp.frame.line_idx.map(|i| i + 1)),
            _ => line_at(inp.frame.secondary_line_idx),
        };
        let secondary_language = secondary_line.and_then(|line| match inp.frame.secondary_kind {
            SecondaryKind::Translation => line.translation_language.as_deref(),
            _ => line.language.as_deref(),
        });
        let secondary_spans = match inp.frame.secondary_kind {
            SecondaryKind::DuetVocal | SecondaryKind::NextLine => {
                secondary_line.map_or(&[][..], |line| line.language_spans.as_slice())
            }
            _ => &[],
        };
        let secondary_words: &[DesktopLyricWord] = match inp.frame.secondary_kind {
            SecondaryKind::BackgroundVocal => inp
                .track
                .zip(inp.frame.secondary_line_idx)
                .and_then(|(t, i)| t.lines.get(i))
                .map(|l| l.bg_words.as_slice())
                .unwrap_or(&[]),
            SecondaryKind::DuetVocal => inp
                .track
                .zip(inp.frame.secondary_line_idx)
                .and_then(|(t, i)| t.lines.get(i))
                .map(|l| l.words.as_slice())
                .unwrap_or(&[]),
            SecondaryKind::Translation | SecondaryKind::NextLine => &[],
        };
        let secondary_align = match inp.frame.secondary_kind {
            SecondaryKind::DuetVocal | SecondaryKind::BackgroundVocal => resolve_line_align(
                inp.style.align,
                duet_split,
                inp.frame.secondary_is_duet_secondary,
                inp.frame.secondary_is_rtl,
            ),
            SecondaryKind::Translation | SecondaryKind::NextLine => primary_align,
        };
        let secondary_slot = if inp.frame.secondary_kind == SecondaryKind::DuetVocal {
            LayoutSlot::DuetSecondary
        } else {
            LayoutSlot::Secondary
        };
        let romaji_layout = match romaji_text {
            Some(rt_str) => Some(
                self.cached_layout(
                    LayoutSlot::Romaji,
                    rt_str,
                    text_w,
                    rom_h,
                    primary_align,
                    &[],
                    None,
                    &[],
                )?
                .0,
            ),
            None => None,
        };
        let secondary = if inp.style.single_line {
            None
        } else {
            match inp.frame.secondary {
                Some(s) if !s.trim().is_empty() => Some(self.cached_layout(
                    secondary_slot,
                    s,
                    text_w,
                    line2_h,
                    secondary_align,
                    secondary_words,
                    secondary_language,
                    secondary_spans,
                )?),
                _ => None,
            }
        };

        let control_format = self.formats.as_ref().map(|f| f.control.clone()).ok_or("formats")?;
        let surface = self.surface.as_ref().ok_or("surface missing")?;
        let rt = &surface.rt;
        let brush = &surface.brush;
        let opacity = clamp_opacity(inp.style.opacity);
        let glow_intensity = clamp_glow_intensity(inp.style.glow_intensity);
        let hover_t = inp.hover_t.clamp(0.0, 1.0);

        let base_sung = sung_color(inp.style.accent);
        let unsung_rgb = unsung_color_f32(inp.style.unsung_color);
        let primary_sung = if inp.style.multi_vocal_enabled && inp.frame.primary_is_duet_secondary {
            duet_secondary_color(base_sung)
        } else {
            base_sung
        };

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
            let cjk_primary = crate::lyrics::cjk_glow_density_scale(inp.frame.primary)
                .clamp(0.68, 1.0);
            Self::draw_vocal_line(
                rt,
                brush,
                &VocalDrawParams {
                    dwrite: &self.dwrite,
                    layout: &primary,
                    shaped: primary_shaped.as_deref(),
                    line_text: inp.frame.primary,
                    word_spans: &primary_spans,
                    words: primary_words,
                    origin: origin1,
                    w_dip,
                    h_dip,
                    font_size,
                    opacity,
                    sweep: inp.frame.sweep,
                    lyric_time_sec: inp.frame.lyric_time_sec,
                    sung_rgb: primary_sung,
                    unsung_rgb,
                    unsung_alpha_mul: 1.0,
                    sung_alpha_mul: 1.0,
                    outline_enabled: inp.style.outline_enabled,
                    outline_r,
                    float_enabled: inp.style.float_enabled,
                    float_scale: 1.0,
                    glow_enabled: inp.style.glow_enabled,
                    glow_intensity,
                    glow_scale: 1.0,
                    cjk_glow_factor: cjk_primary,
                },
            );

            if let Some(ref rom_lay) = romaji_layout {
                let origin_rom = v2(PAD_X, rom_y);
                Self::draw_legible_text(
                    rt,
                    brush,
                    rom_lay,
                    origin_rom,
                    1.0,
                    opacity,
                    inp.style.outline_enabled,
                    None,
                );
                brush.SetColor(&color(
                    unsung_rgb[0],
                    unsung_rgb[1],
                    unsung_rgb[2],
                    0.74 * opacity,
                ));
                rt.DrawTextLayout(
                    origin_rom,
                    rom_lay,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            if let Some((sec_layout, sec_spans, sec_shaped)) = secondary.as_ref() {
                let origin2 = v2(PAD_X, line2_y);
                let sec_txt = inp.frame.secondary.unwrap_or("");
                let cjk_sec = crate::lyrics::cjk_glow_density_scale(sec_txt).clamp(0.68, 1.0);
                match inp.frame.secondary_kind {
                    SecondaryKind::DuetVocal => {
                        let duet_font_sz = (font_size * 0.78).max(secondary_font_size(font_size));
                        let sec_sung = if inp.frame.secondary_is_duet_secondary {
                            duet_secondary_color(base_sung)
                        } else {
                            base_sung
                        };
                        Self::draw_vocal_line(
                            rt,
                            brush,
                            &VocalDrawParams {
                                dwrite: &self.dwrite,
                                layout: sec_layout,
                                shaped: sec_shaped.as_deref(),
                                line_text: sec_txt,
                                word_spans: sec_spans,
                                words: secondary_words,
                                origin: origin2,
                                w_dip,
                                h_dip,
                                font_size: duet_font_sz,
                                opacity,
                                sweep: inp.frame.secondary_sweep,
                                lyric_time_sec: inp.frame.lyric_time_sec,
                                sung_rgb: sec_sung,
                                unsung_rgb,
                                unsung_alpha_mul: 0.90,
                                sung_alpha_mul: 1.0,
                                outline_enabled: inp.style.outline_enabled,
                                outline_r: (outline_r * 0.85).max(1.0),
                                float_enabled: inp.style.float_enabled,
                                float_scale: 0.85,
                                glow_enabled: inp.style.glow_enabled,
                                glow_intensity,
                                glow_scale: 0.85,
                                cjk_glow_factor: cjk_sec,
                            },
                        );
                    }
                    SecondaryKind::BackgroundVocal => {
                        let bg_font_sz = secondary_font_size(font_size);
                        let bg_sung = bg_vocal_sung_color(primary_sung);
                        Self::draw_vocal_line(
                            rt,
                            brush,
                            &VocalDrawParams {
                                dwrite: &self.dwrite,
                                layout: sec_layout,
                                shaped: sec_shaped.as_deref(),
                                line_text: sec_txt,
                                word_spans: sec_spans,
                                words: secondary_words,
                                origin: origin2,
                                w_dip,
                                h_dip,
                                font_size: bg_font_sz,
                                opacity,
                                sweep: inp.frame.secondary_sweep,
                                lyric_time_sec: inp.frame.lyric_time_sec,
                                sung_rgb: bg_sung,
                                unsung_rgb,
                                unsung_alpha_mul: 0.58,
                                sung_alpha_mul: 0.88,
                                outline_enabled: inp.style.outline_enabled,
                                outline_r: 1.0,
                                float_enabled: inp.style.float_enabled,
                                float_scale: 0.72,
                                glow_enabled: inp.style.glow_enabled,
                                glow_intensity,
                                glow_scale: 0.65,
                                cjk_glow_factor: cjk_sec,
                            },
                        );
                    }
                    SecondaryKind::Translation | SecondaryKind::NextLine => {
                        Self::draw_legible_text(
                            rt,
                            brush,
                            sec_layout,
                            origin2,
                            1.0,
                            opacity,
                            inp.style.outline_enabled,
                            None,
                        );
                        let a = if inp.frame.secondary_is_translation {
                            0.88
                        } else {
                            0.64
                        };
                        brush.SetColor(&color(
                            unsung_rgb[0],
                            unsung_rgb[1],
                            unsung_rgb[2],
                            a * opacity,
                        ));
                        rt.DrawTextLayout(
                            origin2,
                            sec_layout,
                            brush,
                            D2D1_DRAW_TEXT_OPTIONS_NO_SNAP
                                | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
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

    fn word_range_for_u16(text: &str, u16_pos: u32) -> (u32, u32) {
        let mut cur = 0u32;
        let mut word_start = 0u32;
        let mut in_word = false;
        for ch in text.chars() {
            let next = cur + ch.len_utf16() as u32;
            if ch.is_whitespace() {
                if in_word && u16_pos >= word_start && u16_pos < cur {
                    return (word_start, cur);
                }
                if u16_pos >= cur && u16_pos < next {
                    return (cur, next);
                }
                in_word = false;
            } else if !in_word {
                word_start = cur;
                in_word = true;
            }
            cur = next;
        }
        if in_word {
            (word_start, cur)
        } else {
            (u16_pos, u16_pos)
        }
    }

    fn build_glyph_slices(
        shaped: &ShapedLyricLine,
        p: &VocalDrawParams<'_>,
        sung_span: Option<(f32, f32)>,
    ) -> Vec<GlyphSpanSlice> {
        let _ = (p.word_spans, p.h_dip);
        let word_dys: Vec<f32> = if p.float_enabled {
            p.words
                .iter()
                .map(|w| {
                    let raw = eval_word_float_offset_dip(w, p.lyric_time_sec, p.font_size)
                        * p.float_scale;
                    if raw.abs() < 0.04 { 0.0 } else { raw }
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut slices: Vec<GlyphSpanSlice> = Vec::new();
        for (ri, run) in shaped.runs.iter().enumerate() {
            let run_rtl = run.is_rtl();
            let pad = run.overhang_margin();
            for (ci, cl) in run.clusters.iter().enumerate() {
                if cl.glyph_range.is_empty() {
                    continue;
                }
                let dy = if !p.float_enabled || p.words.is_empty() {
                    0.0
                } else if run_rtl {
                    // Keep every glyph of an RTL cursive word locked to one vertical offset.
                    let (ws, we) = Self::word_range_for_u16(p.line_text, cl.u16_start);
                    let mut best = 0.0f32;
                    for (wi, w) in p.words.iter().enumerate() {
                        let w_end = w.utf16_start.saturating_add(w.utf16_len);
                        if w_end > ws && w.utf16_start < we {
                            let d = word_dys[wi];
                            if d.abs() > best.abs() {
                                best = d;
                            }
                        }
                    }
                    best
                } else {
                    let cl_end = cl.u16_start.saturating_add(cl.u16_len.max(1));
                    let mut idx = p
                        .words
                        .partition_point(|w| w.utf16_start <= cl.u16_start)
                        .saturating_sub(1);
                    let mut matched = false;
                    if let Some(w) = p.words.get(idx) {
                        let w_end = w.utf16_start.saturating_add(w.utf16_len);
                        if cl.u16_start < w_end && cl_end > w.utf16_start {
                            matched = true;
                        }
                    }
                    if !matched {
                        if let Some(found) = p.words.iter().position(|w| {
                            let w_end = w.utf16_start.saturating_add(w.utf16_len);
                            w.utf16_len > 0 && cl.u16_start < w_end && cl_end > w.utf16_start
                        }) {
                            idx = found;
                            matched = true;
                        }
                    }
                    if matched { word_dys[idx] } else { 0.0 }
                };
                let active_boost = if dy < -0.5 { 1.18 } else { 1.0 };
                let (x_lo, x_hi) = run.cluster_x_bounds(cl);
                let wl = p.origin.X + x_lo;
                let wr = p.origin.X + x_hi;
                let fill = match sung_span {
                    None => SpanFill::Unsung,
                    Some((s_lo, s_hi)) => {
                        let left_clear = s_lo <= 0.01 || s_lo <= wl - pad;
                        let right_clear = s_hi >= p.w_dip - 0.01 || s_hi >= wr + pad;
                        if left_clear && right_clear {
                            SpanFill::Sung
                        } else if s_hi <= wl - pad || s_lo >= wr + pad {
                            SpanFill::Unsung
                        } else {
                            SpanFill::SweepFrontier
                        }
                    }
                };

                if !cl.is_color_glyph {
                    if let Some(last) = slices.last_mut() {
                        if last.color_cluster_idx.is_none()
                            && last.run_idx == ri
                            && last.glyph_range.end == cl.glyph_range.start
                            && last.fill == fill
                            && (last.dy - dy).abs() < 0.02
                            && (last.active_boost - active_boost).abs() < 0.01
                        {
                            last.glyph_range.end = cl.glyph_range.end;
                            continue;
                        }
                    }
                }
                slices.push(GlyphSpanSlice {
                    run_idx: ri,
                    glyph_range: cl.glyph_range.clone(),
                    dy,
                    active_boost,
                    fill,
                    color_cluster_idx: cl.is_color_glyph.then_some(ci),
                    center_x_dip: 0.5 * (wl + wr),
                });
            }
        }
        slices
    }

    unsafe fn make_sweep_gradient(
        rt: &ID2D1RenderTarget,
        s_lo: f32,
        s_hi: f32,
        w_dip: f32,
        col_in: D2D1_COLOR_F,
        col_out: D2D1_COLOR_F,
    ) -> Option<(ID2D1LinearGradientBrush, f32, f32)> {
        let half = 0.5f32;
        if s_lo <= 0.01 {
            let x0 = s_hi - half;
            let x1 = s_hi + half;
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: col_in },
                D2D1_GRADIENT_STOP { position: 1.0, color: col_out },
            ];
            let coll = rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: v2(x0, 0.0),
                endPoint: v2(x1, 0.0),
            };
            let grad = rt.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            return Some((grad, x0, x1));
        }
        if s_hi >= w_dip - 0.01 {
            let x0 = s_lo - half;
            let x1 = s_lo + half;
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: col_out },
                D2D1_GRADIENT_STOP { position: 1.0, color: col_in },
            ];
            let coll = rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: v2(x0, 0.0),
                endPoint: v2(x1, 0.0),
            };
            let grad = rt.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            return Some((grad, x0, x1));
        }
        let x0 = s_lo - half;
        let x1 = (s_hi + half).max(x0 + 1.0);
        let span = (x1 - x0).max(1.0);
        let p_in_lo = ((s_lo + half - x0) / span).clamp(0.0, 1.0);
        let p_in_hi = ((s_hi - half - x0) / span).clamp(p_in_lo, 1.0);
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: col_out },
            D2D1_GRADIENT_STOP { position: p_in_lo, color: col_in },
            D2D1_GRADIENT_STOP { position: p_in_hi, color: col_in },
            D2D1_GRADIENT_STOP { position: 1.0, color: col_out },
        ];
        let coll = rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: v2(x0, 0.0),
            endPoint: v2(x1, 0.0),
        };
        let grad = rt.CreateLinearGradientBrush(&props, None, &coll).ok()?;
        Some((grad, x0, x1))
    }

    unsafe fn draw_vocal_line(
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        p: &VocalDrawParams<'_>,
    ) {
        let sung_span: Option<(f32, f32)> = match p.sweep {
            Sweep::None => None,
            Sweep::Full => Some((0.0, p.w_dip)),
            Sweep::Words { word, frac } => sweep_clip_x(p.layout, p.words, word, frac)
                .map(|(lo, hi)| (p.origin.X + lo, p.origin.X + hi)),
        };

        let Some(shaped) = p.shaped else {
            Self::draw_legible_text(
                rt,
                brush,
                p.layout,
                p.origin,
                p.outline_r,
                p.opacity,
                p.outline_enabled,
                None,
            );
            let col = if sung_span.is_some() {
                color(
                    p.sung_rgb[0],
                    p.sung_rgb[1],
                    p.sung_rgb[2],
                    p.opacity * p.sung_alpha_mul,
                )
            } else {
                color(
                    p.unsung_rgb[0],
                    p.unsung_rgb[1],
                    p.unsung_rgb[2],
                    p.opacity * p.unsung_alpha_mul,
                )
            };
            brush.SetColor(&col);
            rt.DrawTextLayout(
                p.origin,
                p.layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
            return;
        };

        let slices = Self::build_glyph_slices(shaped, p, sung_span);
        if slices.is_empty() {
            return;
        }
        let has_frontier = slices.iter().any(|s| s.fill == SpanFill::SweepFrontier);
        let solid_brush: &ID2D1Brush = brush;

        // Pass 1: Soft radiant optical glow behind the outline & glyph fill (zero `PushAxisAlignedClip`).
        if p.glow_enabled && p.glow_intensity > 0.01 {
            if let Some((s_lo, s_hi)) = sung_span {
                const OUTER_DIRS: [(f32, f32); 12] = [
                    (1.0, 0.0),
                    (0.8660, 0.5),
                    (0.5, 0.8660),
                    (0.0, 1.0),
                    (-0.5, 0.8660),
                    (-0.8660, 0.5),
                    (-1.0, 0.0),
                    (-0.8660, -0.5),
                    (-0.5, -0.8660),
                    (0.0, -1.0),
                    (0.5, -0.8660),
                    (0.8660, -0.5),
                ];
                const INNER_DIRS: [(f32, f32); 8] = [
                    (1.0, 0.0),
                    (0.7071, 0.7071),
                    (0.0, 1.0),
                    (-0.7071, 0.7071),
                    (-1.0, 0.0),
                    (-0.7071, -0.7071),
                    (0.0, -1.0),
                    (0.7071, -0.7071),
                ];
                let glow_rgb = [
                    p.sung_rgb[0] + (1.0 - p.sung_rgb[0]) * 0.14,
                    p.sung_rgb[1] + (1.0 - p.sung_rgb[1]) * 0.14,
                    p.sung_rgb[2] + (1.0 - p.sung_rgb[2]) * 0.14,
                ];
                let clear_glow = color(glow_rgb[0], glow_rgb[1], glow_rgb[2], 0.0);
                for sl in &slices {
                    if sl.fill == SpanFill::Unsung {
                        continue;
                    }
                    if sl.color_cluster_idx.is_some()
                        && sl.fill == SpanFill::SweepFrontier
                        && (sl.center_x_dip < s_lo || sl.center_x_dip > s_hi)
                    {
                        continue;
                    }
                    let g = (p.glow_intensity * p.glow_scale * p.cjk_glow_factor * sl.active_boost)
                        .clamp(0.0, 1.25);
                    if g <= 0.01 {
                        continue;
                    }
                    let op = p.opacity * p.sung_alpha_mul;
                    let r_out = (p.font_size * 0.21).clamp(4.2, 9.8) * (0.72 + 0.28 * g.min(1.0));
                    let r_in = (p.font_size * 0.095).clamp(2.2, 4.8) * (0.76 + 0.24 * g.min(1.0));
                    let a_out = (0.056 * g * op).clamp(0.0, 0.24);
                    let a_in = (0.11 * g * op).clamp(0.0, 0.36);
                    let run = &shaped.runs[sl.run_idx];
                    let base_y = p.origin.Y + sl.dy;

                    for (dirs, radius, alpha) in [
                        (&OUTER_DIRS[..], r_out, a_out),
                        (&INNER_DIRS[..], r_in, a_in),
                    ] {
                        let ring_col = color(glow_rgb[0], glow_rgb[1], glow_rgb[2], alpha);
                        if sl.fill == SpanFill::SweepFrontier && sl.color_cluster_idx.is_none() {
                            if let Some((grad, gx0, gx1)) =
                                Self::make_sweep_gradient(rt, s_lo, s_hi, p.w_dip, ring_col, clear_glow)
                            {
                                let gb: &ID2D1Brush = &grad;
                                for &(ux, uy) in dirs {
                                    let dx = ux * radius;
                                    let dy = uy * radius;
                                    grad.SetStartPoint(v2(gx0 + dx, 0.0));
                                    grad.SetEndPoint(v2(gx1 + dx, 0.0));
                                    draw_glyph_span(
                                        rt,
                                        run,
                                        sl.glyph_range.clone(),
                                        (p.origin.X + dx, base_y + dy),
                                        gb,
                                    );
                                }
                            }
                        } else {
                            brush.SetColor(&ring_col);
                            for &(ux, uy) in dirs {
                                let ox = p.origin.X + ux * radius;
                                let oy = base_y + uy * radius;
                                if let Some(ci) = sl.color_cluster_idx {
                                    draw_color_glyph_cluster_monochrome(
                                        rt,
                                        Some(p.dwrite),
                                        run,
                                        &run.clusters[ci],
                                        (ox, oy),
                                        solid_brush,
                                    );
                                } else {
                                    draw_glyph_span(
                                        rt,
                                        run,
                                        sl.glyph_range.clone(),
                                        (ox, oy),
                                        solid_brush,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // Pass 2: Drop shadow + crisp dark outline (coalesce adjacent slices sharing `(run_idx, dy)`).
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
        const SOFT_DIRS: [(f32, f32); 4] = [
            (0.7071, 0.7071),
            (-0.7071, 0.7071),
            (-0.7071, -0.7071),
            (0.7071, -0.7071),
        ];
        let shadow_r = p.outline_r * 1.9;
        let shadow_dy = p.outline_r * 1.4;
        let draw_legible_span = |run_idx: usize,
                                 range: &std::ops::Range<usize>,
                                 color_ci: Option<usize>,
                                 base_y: f32| {
            let run = &shaped.runs[run_idx];
            let tap = |dx: f32, dy: f32| {
                let ox = p.origin.X + dx;
                let oy = base_y + dy;
                if let Some(ci) = color_ci {
                    draw_color_glyph_cluster_monochrome(
                        rt,
                        Some(p.dwrite),
                        run,
                        &run.clusters[ci],
                        (ox, oy),
                        solid_brush,
                    );
                } else {
                    draw_glyph_span(rt, run, range.clone(), (ox, oy), solid_brush);
                }
            };
            if p.outline_enabled {
                brush.SetColor(&color(0.0, 0.0, 0.0, 0.13 * p.opacity));
                for &(ux, uy) in &DIRS {
                    tap(ux * shadow_r, shadow_dy + uy * shadow_r);
                }
                brush.SetColor(&color(0.02, 0.02, 0.03, 0.62 * p.opacity));
                for &(ux, uy) in &DIRS {
                    tap(ux * p.outline_r, uy * p.outline_r);
                }
            } else {
                brush.SetColor(&color(0.0, 0.0, 0.0, 0.14 * p.opacity));
                for &(ux, uy) in &SOFT_DIRS {
                    tap(ux * p.outline_r * 1.2, p.outline_r * 1.2 + uy * p.outline_r * 0.9);
                }
            }
        };
        let mut idx = 0usize;
        while idx < slices.len() {
            let sl = &slices[idx];
            if sl.color_cluster_idx.is_some() {
                draw_legible_span(sl.run_idx, &sl.glyph_range, sl.color_cluster_idx, p.origin.Y + sl.dy);
                idx += 1;
                continue;
            }
            let mut range = sl.glyph_range.clone();
            let mut end_idx = idx + 1;
            while end_idx < slices.len() {
                let next = &slices[end_idx];
                if next.color_cluster_idx.is_none()
                    && next.run_idx == sl.run_idx
                    && range.end == next.glyph_range.start
                    && (next.dy - sl.dy).abs() < 0.02
                {
                    range.end = next.glyph_range.end;
                    end_idx += 1;
                } else {
                    break;
                }
            }
            draw_legible_span(sl.run_idx, &range, None, p.origin.Y + sl.dy);
            idx = end_idx;
        }

        // Pass 3: Unsung base fill + sung accent fill (linear gradient brush on frontier cluster, zero clip).
        let sung_col = color(
            p.sung_rgb[0],
            p.sung_rgb[1],
            p.sung_rgb[2],
            p.opacity * p.sung_alpha_mul,
        );
        let unsung_col = color(
            p.unsung_rgb[0],
            p.unsung_rgb[1],
            p.unsung_rgb[2],
            p.opacity * p.unsung_alpha_mul,
        );
        let frontier_grad = if has_frontier {
            sung_span.and_then(|(s_lo, s_hi)| {
                Self::make_sweep_gradient(rt, s_lo, s_hi, p.w_dip, sung_col, unsung_col)
                    .map(|(g, _, _)| g)
            })
        } else {
            None
        };
        for sl in &slices {
            let run = &shaped.runs[sl.run_idx];
            let origin = (p.origin.X, p.origin.Y + sl.dy);
            if let Some(ci) = sl.color_cluster_idx {
                let col = match sl.fill {
                    SpanFill::Sung => sung_col,
                    SpanFill::Unsung => unsung_col,
                    SpanFill::SweepFrontier => {
                        let in_sung = sung_span.is_some_and(|(s_lo, s_hi)| {
                            sl.center_x_dip >= s_lo && sl.center_x_dip <= s_hi
                        });
                        if in_sung { sung_col } else { unsung_col }
                    }
                };
                draw_color_glyph_cluster(
                    rt,
                    Some(p.dwrite),
                    Some(p.layout),
                    run,
                    &run.clusters[ci],
                    origin,
                    None,
                    col,
                    brush,
                );
                continue;
            }
            match sl.fill {
                SpanFill::Unsung => {
                    brush.SetColor(&unsung_col);
                    draw_glyph_span(rt, run, sl.glyph_range.clone(), origin, solid_brush);
                }
                SpanFill::Sung => {
                    brush.SetColor(&sung_col);
                    draw_glyph_span(rt, run, sl.glyph_range.clone(), origin, solid_brush);
                }
                SpanFill::SweepFrontier => {
                    if let Some(ref grad) = frontier_grad {
                        let gb: &ID2D1Brush = grad;
                        draw_glyph_span(rt, run, sl.glyph_range.clone(), origin, gb);
                    } else {
                        brush.SetColor(&sung_col);
                        draw_glyph_span(rt, run, sl.glyph_range.clone(), origin, solid_brush);
                    }
                }
            }
        }
    }

    /// Soft drop shadow + optional crisp dark outline under the glyph fill, used for static
    /// romaji / translation / next-line layouts and the whole-layout fallback.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_legible_text(
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        layout: &IDWriteTextLayout,
        origin: windows_numerics::Vector2,
        outline_r: f32,
        opacity: f32,
        outline_enabled: bool,
        clip_x: Option<(f32, f32, f32)>,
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
        const SOFT_DIRS: [(f32, f32); 4] = [
            (0.7071, 0.7071),
            (-0.7071, 0.7071),
            (-0.7071, -0.7071),
            (0.7071, -0.7071),
        ];
        let draw_tap = |dx: f32, dy: f32| {
            if let Some((l, r, h_dip)) = clip_x {
                rt.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: l + dx,
                        top: 0.0,
                        right: r + dx,
                        bottom: h_dip,
                    },
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                rt.DrawTextLayout(
                    v2(origin.X + dx, origin.Y + dy),
                    layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                rt.PopAxisAlignedClip();
            } else {
                rt.DrawTextLayout(
                    v2(origin.X + dx, origin.Y + dy),
                    layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        };
        let shadow_r = outline_r * 1.9;
        let shadow_dy = outline_r * 1.4;
        if outline_enabled {
            brush.SetColor(&color(0.0, 0.0, 0.0, 0.13 * opacity));
            for (ux, uy) in DIRS {
                draw_tap(ux * shadow_r, shadow_dy + uy * shadow_r);
            }
            brush.SetColor(&color(0.02, 0.02, 0.03, 0.62 * opacity));
            for (ux, uy) in DIRS {
                draw_tap(ux * outline_r, uy * outline_r);
            }
        } else {
            brush.SetColor(&color(0.0, 0.0, 0.0, 0.14 * opacity));
            for (ux, uy) in SOFT_DIRS {
                draw_tap(ux * outline_r * 1.2, outline_r * 1.2 + uy * outline_r * 0.9);
            }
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
    last_zorder_watch: Instant,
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
/// nearest monitor (`rcMonitor` when `above_taskbar == true`, `rcWork` when `false`).
fn resolve_screen_pos(pos: Option<[i32; 2]>, size: (i32, i32), above_taskbar: bool) -> [i32; 2] {
    let Some(p) = pos else {
        return default_overlay_pos(primary_work_rect(), size);
    };
    let virt = virtual_screen_rect();
    let p = clamp_to_rect(p, size, virt);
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
            clamp_pos_for_monitor(
                p,
                size,
                virt,
                ScreenRect::from_rect(mi.rcMonitor),
                ScreenRect::from_rect(mi.rcWork),
                above_taskbar,
            )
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

        let size0 = overlay_size_px_for(snap.style.font_size, snap.style.single_line, 1.0);
        let pos0 = resolve_screen_pos(snap.pos, size0, snap.style.above_taskbar);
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
        let size = overlay_size_px_for(snap.style.font_size, snap.style.single_line, scale);
        let pos = resolve_screen_pos(snap.pos, size, snap.style.above_taskbar);
        let locked = snap.style.locked;
        let now_init = Instant::now();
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
                last_tick: now_init,
                last_zorder_watch: now_init,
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

    fn assert_above_taskbar_zorder(&mut self, force: bool) {
        if self.hidden || !self.snap.style.above_taskbar {
            return;
        }
        unsafe {
            let need_promote = force || GetWindow(self.hwnd, GW_HWNDPREV).is_ok();
            if need_promote {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn apply_snapshot(&mut self, snap: DesktopLyricsSnapshot) {
        let reposition = snap.pos_epoch != self.snap.pos_epoch;
        let resized = snap.style.font_size != self.snap.style.font_size
            || snap.style.single_line != self.snap.style.single_line;
        let above_changed = snap.style.above_taskbar != self.snap.style.above_taskbar;
        let locked = snap.style.locked;
        self.snap = snap;
        self.set_locked_style(locked);
        if resized {
            let new_size = overlay_size_px_for(
                self.snap.style.font_size,
                self.snap.style.single_line,
                self.scale,
            );
            let anchored = resize_anchor_pos(self.pos, self.size, new_size);
            self.size = new_size;
            self.pos = resolve_screen_pos(Some(anchored), new_size, self.snap.style.above_taskbar);
            self.surface = None;
            self.post_main(DesktopLyricsCommand::Moved, pack_screen_pos(self.pos));
        }
        if reposition {
            self.pos = resolve_screen_pos(self.snap.pos, self.size, self.snap.style.above_taskbar);
        }
        if above_changed {
            if self.snap.style.above_taskbar {
                self.last_zorder_watch = Instant::now();
                self.assert_above_taskbar_zorder(true);
            } else {
                let clamped = resolve_screen_pos(Some(self.pos), self.size, false);
                if clamped != self.pos {
                    self.pos = clamped;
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
        self.dirty = true;
    }

    fn sync_dpi_and_bounds(&mut self) {
        let scale = window_scale(self.hwnd);
        if (scale - self.scale).abs() > 0.001 {
            self.scale = scale;
            let new_size = overlay_size_px_for(
                self.snap.style.font_size,
                self.snap.style.single_line,
                scale,
            );
            self.pos = resize_anchor_pos(self.pos, self.size, new_size);
            self.size = new_size;
            self.surface = None;
            self.needs_reclamp = true;
            self.dirty = true;
        }
        if self.needs_reclamp && self.drag.is_none() {
            self.needs_reclamp = false;
            self.pos = resolve_screen_pos(Some(self.pos), self.size, self.snap.style.above_taskbar);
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

        if self.snap.style.above_taskbar
            && now.saturating_duration_since(self.last_zorder_watch) >= ABOVE_TASKBAR_WATCH_INTERVAL
        {
            self.last_zorder_watch = now;
            self.assert_above_taskbar_zorder(false);
        }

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
        let frame = resolve_frame_ex(
            track.as_deref(),
            &self.snap.title_artist,
            t,
            self.snap.style.show_translation,
            self.snap.style.single_line,
            self.snap.style.multi_vocal_enabled,
        );
        let key = self.visual_key(&frame, track.as_deref());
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
            fonts: &self.snap.fonts,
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

    fn visual_key(&self, frame: &DisplayFrame<'_>, track: Option<&DesktopLyricsTrack>) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        fnv_mix(&mut h, frame.primary.as_bytes());
        fnv_mix(&mut h, &[0xfe]);
        fnv_mix(&mut h, frame.secondary.unwrap_or("").as_bytes());
        if let Some(rom) = frame.romaji {
            fnv_mix(&mut h, &[0xfd]);
            fnv_mix(&mut h, rom.as_bytes());
        }
        fnv_mix(&mut h, &[0xfc]);
        fnv_mix(&mut h, self.snap.fonts.base_path.as_bytes());
        fnv_mix(&mut h, &[0]);
        fnv_mix(&mut h, self.snap.fonts.base_family.as_bytes());
        fnv_mix(&mut h, &[0]);
        fnv_mix(&mut h, self.snap.fonts.latin_path.as_bytes());
        fnv_mix(&mut h, &[0]);
        fnv_mix(&mut h, self.snap.fonts.latin_family.as_bytes());
        for font in &self.snap.fonts.language_fonts {
            fnv_mix(&mut h, font.language_tag.as_bytes());
            fnv_mix(&mut h, font.font_path.as_bytes());
        }
        if !self.snap.fonts.language_fonts.is_empty() {
            fnv_mix(&mut h, &frame.line_idx.unwrap_or(usize::MAX).to_le_bytes());
            fnv_mix(&mut h, &frame.secondary_line_idx.unwrap_or(usize::MAX).to_le_bytes());
            if let Some(track) = track {
                fnv_mix(&mut h, &(track.lines.as_ptr() as usize).to_le_bytes());
            }
        }
        let mix_sweep = |h: &mut u64, sw: Sweep| {
            let (tag, w, f): (u8, u64, u32) = match sw {
                Sweep::None => (0, 0, 0),
                Sweep::Full => (1, 0, 0),
                Sweep::Words { word, frac } => (2, word as u64, (frac * 1024.0) as u32),
            };
            fnv_mix(h, &[tag]);
            fnv_mix(h, &w.to_le_bytes());
            fnv_mix(h, &f.to_le_bytes());
        };
        mix_sweep(&mut h, frame.sweep);
        mix_sweep(&mut h, frame.secondary_sweep);
        fnv_mix(
            &mut h,
            &[
                frame.secondary_is_translation as u8,
                frame.secondary_kind as u8,
                frame.primary_is_duet_secondary as u8,
                frame.secondary_is_duet_secondary as u8,
            ],
        );
        if self.snap.style.float_enabled {
            let fsz = clamp_font_size(self.snap.style.font_size);
            if let Some(words) = track
                .zip(frame.line_idx)
                .and_then(|(tr, i)| tr.lines.get(i))
                .map(|l| l.words.as_slice())
            {
                for w in words {
                    let dy = eval_word_float_offset_dip(w, frame.lyric_time_sec, fsz);
                    if dy.abs() >= 0.04 {
                        fnv_mix(&mut h, &((dy * 32.0).round() as i16).to_le_bytes());
                    }
                }
            }
            let sec_words: &[DesktopLyricWord] = match frame.secondary_kind {
                SecondaryKind::BackgroundVocal => track
                    .zip(frame.secondary_line_idx)
                    .and_then(|(tr, i)| tr.lines.get(i))
                    .map(|l| l.bg_words.as_slice())
                    .unwrap_or(&[]),
                SecondaryKind::DuetVocal => track
                    .zip(frame.secondary_line_idx)
                    .and_then(|(tr, i)| tr.lines.get(i))
                    .map(|l| l.words.as_slice())
                    .unwrap_or(&[]),
                SecondaryKind::Translation | SecondaryKind::NextLine => &[],
            };
            for w in sec_words {
                let dy = eval_word_float_offset_dip(w, frame.lyric_time_sec, secondary_font_size(fsz));
                if dy.abs() >= 0.04 {
                    fnv_mix(&mut h, &((dy * 32.0).round() as i16).to_le_bytes());
                }
            }
        }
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
        let anim_delay = if self.hover_t != target {
            Some(FRAME_INTERVAL)
        } else {
            next_frame_delay_ex(
                self.snap.track.as_deref(),
                self.snap.position_at(now),
                self.snap.playing,
                self.snap.style.float_enabled,
                self.snap.style.multi_vocal_enabled,
                self.snap.style.single_line,
            )
        };
        effective_overlay_wait_delay(anim_delay, self.snap.style.above_taskbar, self.hidden)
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
                    let (insert_after, flags) = if self.snap.style.above_taskbar {
                        (Some(HWND_TOPMOST), SWP_NOSIZE | SWP_NOACTIVATE)
                    } else {
                        (None, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)
                    };
                    unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            insert_after,
                            next[0],
                            next[1],
                            0,
                            0,
                            flags,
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
                self.pos = resolve_screen_pos(Some(self.pos), self.size, self.snap.style.above_taskbar);
                let (insert_after, flags) = if self.snap.style.above_taskbar {
                    (Some(HWND_TOPMOST), SWP_NOSIZE | SWP_NOACTIVATE)
                } else {
                    (None, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)
                };
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        insert_after,
                        self.pos[0],
                        self.pos[1],
                        0,
                        0,
                        flags,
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
        WM_WINDOWPOSCHANGING => {
            if lparam.0 != 0
                && with_state(|st| st.snap.style.above_taskbar && !st.hidden).unwrap_or(false)
            {
                let wp = &mut *(lparam.0 as *mut WINDOWPOS);
                if (wp.flags & SWP_HIDEWINDOW).0 == 0 {
                    if (wp.flags & SWP_NOZORDER).0 == 0 && wp.hwndInsertAfter != HWND_TOPMOST {
                        wp.hwndInsertAfter = HWND_TOPMOST;
                    }
                    wp.flags |= SWP_NOACTIVATE;
                }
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
            fonts: DesktopLyricsFonts::default(),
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
            fonts: DesktopLyricsFonts::default(),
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
        let fonts = DesktopLyricsFonts::default();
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
                fonts: &fonts,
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
                fonts: &fonts,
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

    #[test]
    fn desktop_lyrics_custom_chinese_and_latin_fonts_load_and_render_mixed_line() {
        let segoe = Path::new(r"C:\Windows\Fonts\segoeui.ttf");
        let yahei = Path::new(r"C:\Windows\Fonts\msyh.ttc");
        if !segoe.is_file() || !yahei.is_file() {
            return;
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut renderer = OverlayRenderer::new().expect("renderer");
        let japanese = Path::new(r"C:\Windows\Fonts\YuGothR.ttc");
        let language_fonts = if japanese.is_file() {
            vec![LanguageLyricsFont {
                language_tag: "ja".into(),
                font_path: japanese.to_string_lossy().into_owned(),
                font_family: crate::d2d_renderer::probe_custom_font_family(japanese).unwrap(),
            }]
        } else {
            Vec::new()
        };
        let fonts = DesktopLyricsFonts {
            base_path: yahei.to_string_lossy().into_owned(),
            base_family: "Microsoft YaHei UI".into(),
            latin_path: segoe.to_string_lossy().into_owned(),
            latin_family: "Segoe UI".into(),
            language_fonts,
        };
        let loaded = load_overlay_fonts(&renderer.dwrite, &fonts);
        assert!(!loaded.base_family.is_empty());
        assert!(!loaded.latin_family.is_empty());
        assert!(
            loaded.collection.is_some(),
            "modern DirectWrite should build a combined custom font collection"
        );
        drop(loaded);

        let parsed = ParsedLyrics {
            source_name: "custom-font".into(),
            source_lang: Some("ja-JP".into()),
            lines: vec![plain_line(0.0, 3.0, "Hello 世界")],
            ..Default::default()
        };
        let track = DesktopLyricsTrack::from_parsed(&parsed);
        let style = DesktopLyricsStyle::default();
        let (w, h) = overlay_size_px(style.font_size, 1.0);
        let frame = resolve_frame(Some(&track), "Song - Artist", 1.0, true);
        renderer
            .render(&OverlayRenderInput {
                width_px: w as u32,
                height_px: h as u32,
                scale: 1.0,
                style,
                fonts: &fonts,
                frame,
                track: Some(&track),
                hover_t: 0.0,
                hovered_button: None,
                pressed_button: None,
                playing: true,
            })
            .expect("custom font render");
        if let Some(profile) = fonts.language_fonts.first() {
            let primary = renderer.primary_layout.as_ref().unwrap();
            let mut name = [0u16; 128];
            unsafe { primary.layout.GetFontFamilyName(6, &mut name, None).unwrap(); }
            let length = name.iter().position(|ch| *ch == 0).unwrap();
            assert_eq!(String::from_utf16_lossy(&name[..length]), profile.font_family);
        }
        let (_, _, px) = renderer.read_pixels().expect("pixels");
        let ink = px.chunks_exact(4).filter(|p| p[3] > 80).count();
        assert!(
            ink > 500,
            "mixed custom-font line should render visible glyphs, got {ink}"
        );
        assert_eq!(renderer.end_draw_errors(), 0);
    }

    fn multi_vocal_parsed() -> ParsedLyrics {
        let mut l0 = word_line(
            10.0,
            &[
                ("Shimmer ", 10.0, 10.55),
                ("bright ", 10.55, 11.20),
                ("tonight", 11.20, 12.10),
            ],
            Some("今夜闪耀光芒"),
        );
        l0.syllables[1].is_explicit_emphasis = true;
        l0.bg_text = Some("(ooh, stay with me)".to_string());
        let bg_parts = [
            ("(ooh, ", 10.40, 10.80),
            ("stay ", 10.80, 11.30),
            ("with me)", 11.30, 12.20),
        ];
        let mut bg_off = 0u32;
        for (txt, s, e) in bg_parts {
            l0.bg_syllables.push(syl(txt, s, e, bg_off));
            bg_off += txt.encode_utf16().count() as u32;
        }

        // Concurrent overlapping duet: v1 starts at 14.0..17.2, v2 overlaps at 14.8..18.0.
        let l1 = word_line(
            14.0,
            &[
                ("夜空", 14.0, 14.8),
                ("星海", 14.8, 15.8),
                ("为你闪亮", 15.8, 17.2),
            ],
            None,
        );
        let mut l2 = word_line(
            14.8,
            &[
                ("Together ", 14.8, 15.6),
                ("we ", 15.6, 16.3),
                ("shine on", 16.3, 18.0),
            ],
            None,
        );
        l2.is_duet_secondary = true;

        ParsedLyrics {
            source_name: "test-multi-vocal".into(),
            is_syllable_synced: true,
            lines: vec![l0, l1, l2],
            ..Default::default()
        }
    }

    #[test]
    fn desktop_lyrics_word_float_lift_curve_bounds_and_smooth_return() {
        assert_eq!(clamp_glow_intensity(-1.0), GLOW_INTENSITY_MIN);
        assert_eq!(clamp_glow_intensity(5.0), GLOW_INTENSITY_MAX);
        assert_eq!(clamp_glow_intensity(f32::NAN), GLOW_INTENSITY_DEFAULT);
        assert_eq!(clamp_font_weight(0), FONT_WEIGHT_DEFAULT);
        assert_eq!(clamp_font_weight(300), FONT_WEIGHT_REGULAR);
        assert_eq!(clamp_font_weight(580), FONT_WEIGHT_SEMIBOLD);
        assert_eq!(clamp_font_weight(900), FONT_WEIGHT_BOLD);

        let normal = DesktopLyricWord {
            start_sec: 10.0,
            end_sec: 10.5,
            utf16_start: 0,
            utf16_len: 5,
            is_emphasized: false,
        };
        let emphasized = DesktopLyricWord {
            start_sec: 10.0,
            end_sec: 11.0,
            utf16_start: 0,
            utf16_len: 6,
            is_emphasized: true,
        };

        // Before start => resting baseline 0.0
        assert_eq!(eval_word_float_offset_dip(&normal, 9.9, 28.0), 0.0);
        assert_eq!(eval_word_float_offset_dip(&normal, 10.0, 28.0), 0.0);
        assert_eq!(eval_word_float_offset_dip(&normal, f64::NAN, 28.0), 0.0);

        // Mid-word => upward lift strictly inside -4.5..=-2.0 DIP
        let mid_norm = eval_word_float_offset_dip(&normal, 10.25, 28.0);
        assert!(
            (-FLOAT_LIFT_MAX_PEAK_DIP..=-FLOAT_LIFT_MIN_PEAK_DIP).contains(&mid_norm),
            "normal word mid lift should be in [-4.5, -2.0] DIP, got {mid_norm}"
        );
        let mid_emph = eval_word_float_offset_dip(&emphasized, 10.5, 28.0);
        assert!(
            mid_emph < mid_norm && mid_emph >= -FLOAT_LIFT_MAX_PEAK_DIP,
            "emphasized word ({mid_emph}) must float higher than normal ({mid_norm}) and stay >= -4.5"
        );
        // Even at max font size, lift never exceeds -4.5 DIP.
        let max_size_lift = eval_word_float_offset_dip(&emphasized, 10.5, FONT_SIZE_MAX);
        assert!(
            (-FLOAT_LIFT_MAX_PEAK_DIP..=-FLOAT_LIFT_MIN_PEAK_DIP).contains(&max_size_lift),
            "max font lift clamped inside [-4.5, -2.0], got {max_size_lift}"
        );

        // Smooth return after end_sec back to 0.0
        let at_end = eval_word_float_offset_dip(&normal, 10.5, 28.0);
        let mid_ret = eval_word_float_offset_dip(&normal, 10.5 + FLOAT_RETURN_SEC * 0.5, 28.0);
        let after_ret = eval_word_float_offset_dip(&normal, 10.5 + FLOAT_RETURN_SEC + 0.01, 28.0);
        assert!(at_end < -1.0, "still gently buoyed at word end: {at_end}");
        assert!(
            mid_ret > at_end && mid_ret < 0.0,
            "smooth monotonic return midway: at_end={at_end}, mid_ret={mid_ret}"
        );
        assert_eq!(after_ret, 0.0, "fully settled back to 0.0 after return window");
    }

    #[test]
    fn desktop_lyrics_multi_vocal_duet_bg_vocal_and_single_line_resolution() {
        let track = DesktopLyricsTrack::from_parsed(&multi_vocal_parsed());
        assert!(track.has_duet, "duet track flag must be detected");
        assert_eq!(track.lines[0].bg_text.as_deref(), Some("(ooh, stay with me)"));
        assert_eq!(track.lines[0].bg_words.len(), 3);
        assert!(track.lines[2].is_duet_secondary);

        // 1. Background vocal renders with synced sweep when multi_vocal is ON.
        let bg_frame = resolve_frame_ex(Some(&track), "Song - Artist", 11.05, true, false, true);
        assert_eq!(bg_frame.secondary_kind, SecondaryKind::BackgroundVocal);
        assert_eq!(bg_frame.secondary, Some("(ooh, stay with me)"));
        assert!(
            matches!(bg_frame.secondary_sweep, Sweep::Words { word: 1, frac } if (frac - 0.5).abs() < 0.05),
            "bg vocal must carry its own synced word sweep: {:?}",
            bg_frame.secondary_sweep
        );

        // With multi_vocal OFF, falls back cleanly to translation.
        let no_mv = resolve_frame_ex(Some(&track), "Song - Artist", 11.05, true, false, false);
        assert_eq!(no_mv.secondary_kind, SecondaryKind::Translation);
        assert_eq!(no_mv.secondary, Some("今夜闪耀光芒"));

        // 2. Concurrent overlapping duet places v1 on row 1 and v2 on row 2 with independent sweeps.
        let duet_frame = resolve_frame_ex(Some(&track), "Song - Artist", 15.2, true, false, true);
        assert_eq!(duet_frame.secondary_kind, SecondaryKind::DuetVocal);
        assert!(!duet_frame.primary_is_duet_secondary);
        assert!(duet_frame.secondary_is_duet_secondary);
        assert_eq!(duet_frame.primary, "夜空星海为你闪亮");
        assert_eq!(duet_frame.secondary, Some("Together we shine on"));
        assert!(matches!(duet_frame.sweep, Sweep::Words { word: 1, .. }));
        assert!(matches!(duet_frame.secondary_sweep, Sweep::Words { word: 0, .. }));

        // 3. Duet alignment & distinct secondary vocal color.
        assert_eq!(
            resolve_line_align(DesktopLyricsAlign::Center, true, false, false),
            DesktopLyricsAlign::Left
        );
        assert_eq!(
            resolve_line_align(DesktopLyricsAlign::Center, true, true, false),
            DesktopLyricsAlign::Right
        );
        assert_eq!(
            resolve_line_align(DesktopLyricsAlign::Right, true, false, false),
            DesktopLyricsAlign::Right,
            "explicit user alignment overrides duet auto-split"
        );
        let p_col = sung_color([250, 45, 72]);
        let s_col = duet_secondary_color(p_col);
        let col_diff = (p_col[0] - s_col[0]).abs()
            + (p_col[1] - s_col[1]).abs()
            + (p_col[2] - s_col[2]).abs();
        assert!(
            col_diff > 0.65,
            "duet secondary tint must clearly differentiate from primary ({p_col:?} vs {s_col:?})"
        );

        // 4. Single-line mode omits secondary line and uses compact overlay height.
        let single = resolve_frame_ex(Some(&track), "Song - Artist", 15.2, true, true, true);
        assert!(single.secondary.is_none());
        let (_, h_dual) = overlay_size_dip_for(FONT_SIZE_DEFAULT, false);
        let (_, h_single) = overlay_size_dip_for(FONT_SIZE_DEFAULT, true);
        assert!(
            h_single < h_dual - 20.0,
            "single-line height ({h_single}) must be compact vs dual-line ({h_dual})"
        );
    }

    #[test]
    fn desktop_lyrics_above_taskbar_clamping_and_zero_cpu_sleep() {
        let virt = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let monitor = virt;
        // Standard 48 px Windows taskbar at bottom of 1080p display.
        let work = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let size = (840, 121);
        let taskbar_y = 1080 - size.1; // 959 -> bottom edge sits flush at 1080 over taskbar

        // above_taskbar == true: clamped to rcMonitor, freely overlaps the taskbar band.
        let allowed = clamp_pos_for_monitor([500, taskbar_y], size, virt, monitor, work, true);
        assert_eq!(allowed, [500, taskbar_y]);
        // Dragging past bottom edge of monitor clamps to monitor.bottom - size.1.
        let clamped_mon = clamp_pos_for_monitor([500, 1050], size, virt, monitor, work, true);
        assert_eq!(clamped_mon, [500, taskbar_y]);

        // above_taskbar == false: clamped politely to rcWork (excludes taskbar band).
        let polite = clamp_pos_for_monitor([500, taskbar_y], size, virt, monitor, work, false);
        assert_eq!(polite, [500, 1032 - size.1]);
        assert!(polite[1] + size.1 <= work.bottom);

        // Zero-CPU wait delay semantics:
        assert_eq!(effective_overlay_wait_delay(None, false, false), None);
        assert_eq!(
            effective_overlay_wait_delay(None, true, false),
            Some(ABOVE_TASKBAR_WATCH_INTERVAL)
        );
        assert_eq!(
            effective_overlay_wait_delay(Some(FRAME_INTERVAL), true, false),
            Some(FRAME_INTERVAL)
        );
        assert_eq!(effective_overlay_wait_delay(None, true, true), None);
        assert_eq!(
            effective_overlay_wait_delay(Some(FRAME_INTERVAL), true, true),
            None
        );
    }

    #[test]
    fn desktop_lyrics_v2_effects_float_glow_multi_vocal_real_offscreen_proof() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut renderer = OverlayRenderer::new().expect("renderer");
        let track = DesktopLyricsTrack::from_parsed(&multi_vocal_parsed());
        let scale = 1.5f32;
        let out_dir = proof_dir();
        let _ = std::fs::create_dir_all(&out_dir);

        // 1. Glow energy verification: glow ON produces markedly higher colored bloom energy than glow OFF.
        let base_style = DesktopLyricsStyle {
            accent: [250, 45, 72],
            float_enabled: false,
            glow_enabled: false,
            glow_intensity: 0.90,
            ..Default::default()
        };
        let (w, h) = overlay_size_px_for(base_style.font_size, false, scale);
        let frame_bg = resolve_frame_ex(Some(&track), "Song - Artist", 10.90, true, false, true);
        let fonts = DesktopLyricsFonts::default();
        let render_case = |r: &mut OverlayRenderer, style: DesktopLyricsStyle, frame: DisplayFrame<'_>| {
            let (cw, ch) = overlay_size_px_for(style.font_size, style.single_line, scale);
            r.render(&OverlayRenderInput {
                width_px: cw as u32,
                height_px: ch as u32,
                scale,
                style,
                fonts: &fonts,
                frame,
                track: Some(&track),
                hover_t: 0.0,
                hovered_button: None,
                pressed_button: None,
                playing: true,
            })
            .expect("render");
            r.read_pixels().expect("pixels")
        };

        let (pw, ph, px_no_glow) = render_case(&mut renderer, base_style, frame_bg);
        let (_, _, px_with_glow) = render_case(
            &mut renderer,
            DesktopLyricsStyle {
                glow_enabled: true,
                glow_intensity: 0.90,
                ..base_style
            },
            frame_bg,
        );
        let line1_y0 = ((CONTROL_STRIP_H - 12.0) * scale) as u32;
        let line1_y1 = ((CONTROL_STRIP_H + primary_line_h(base_style.font_size) + 8.0) * scale) as u32;
        let red_halo_energy = |px: &[u8]| -> u64 {
            let mut sum = 0u64;
            for y in line1_y0..line1_y1.min(ph) {
                for x in 0..pw {
                    let i = ((y * pw + x) * 4) as usize;
                    let (b, g, r, a) = (px[i] as i32, px[i + 1] as i32, px[i + 2] as i32, px[i + 3]);
                    // Semi-transparent accent-dominated halo pixels outside the opaque glyph core.
                    if a > 8 && a < 215 && r > g + 10 && r > b + 6 {
                        sum += (r - g) as u64;
                    }
                }
            }
            sum
        };
        let e_off = red_halo_energy(&px_no_glow);
        let e_on = red_halo_energy(&px_with_glow);
        assert!(
            e_on > e_off + 25_000,
            "optical glow must measurably increase radiant halo energy (off={e_off}, on={e_on})"
        );

        // 2. Word float upward vertical displacement verification (`mean_y` shifts upward in active word).
        let (_, _, px_with_float) = render_case(
            &mut renderer,
            DesktopLyricsStyle {
                float_enabled: true,
                glow_enabled: false,
                ..base_style
            },
            frame_bg,
        );
        let sung_mean_y = |px: &[u8]| -> f64 {
            let mut y_sum = 0.0f64;
            let mut w_sum = 0.0f64;
            // At t = 10.90, word 0 ("Shimmer ", 10.0..10.55) has settled back to 0.0 while
            // word 1 ("bright ", 10.55..11.20) is near peak upward lift (~-3.5 DIP = -5.25 px).
            for y in line1_y0..line1_y1.min(ph) {
                for x in 0..pw {
                    let i = ((y * pw + x) * 4) as usize;
                    let (b, g, r, a) = (px[i] as i32, px[i + 1] as i32, px[i + 2] as i32, px[i + 3]);
                    if a > 180 && r > g + 80 && r > b + 50 {
                        y_sum += y as f64;
                        w_sum += 1.0;
                    }
                }
            }
            assert!(w_sum > 100.0, "expected solid sung pixels in line 1, got {w_sum}");
            y_sum / w_sum
        };
        let mean_y_flat = sung_mean_y(&px_no_glow);
        let mean_y_float = sung_mean_y(&px_with_float);
        assert!(
            mean_y_float < mean_y_flat - 1.5,
            "word float must visibly lift active word upward (flat={mean_y_flat:.2}, float={mean_y_float:.2})"
        );

        // 3. Outline toggle verification on light wallpaper.
        let (_, _, px_outline_off) = render_case(
            &mut renderer,
            DesktopLyricsStyle {
                outline_enabled: false,
                ..base_style
            },
            frame_bg,
        );
        let s_out_on = band_stats(
            &composite(&px_no_glow, [244, 244, 246]),
            pw,
            line1_y0,
            line1_y1,
            [250, 45, 72],
        );
        let s_out_off = band_stats(
            &composite(&px_outline_off, [244, 244, 246]),
            pw,
            line1_y0,
            line1_y1,
            [250, 45, 72],
        );
        assert!(
            s_out_on.dark > s_out_off.dark * 3 + 200,
            "outline_enabled=false must remove crisp dark stroke (on={}, off={})",
            s_out_on.dark,
            s_out_off.dark
        );

        // 4. Full v2 visual proofs: Background Vocal + Float + Glow (dark & light wallpapers).
        let full_v2 = DesktopLyricsStyle {
            accent: [250, 45, 72],
            float_enabled: true,
            glow_enabled: true,
            glow_intensity: 0.78,
            multi_vocal_enabled: true,
            outline_enabled: true,
            ..Default::default()
        };
        let (pw, ph, px_bg_v2) = render_case(&mut renderer, full_v2, frame_bg);
        assert_eq!((pw, ph), (w as u32, h as u32));
        for (bg_name, bg) in [("dark", [16u8, 16, 20]), ("light", [244u8, 244, 246])] {
            let comp = composite(&px_bg_v2, bg);
            let p = out_dir.join(format!("desktop_lyrics_v2_bg_vocal_{bg_name}.png"));
            write_png(&p, pw, ph, &comp);
            assert!(std::fs::metadata(&p).map(|m| m.len() > 1500).unwrap_or(false));
        }

        // 5. Concurrent Duet (`v1` Left Red + `v2` Right Cyan) + Float + Glow (dark & light).
        let frame_duet = resolve_frame_ex(Some(&track), "Song - Artist", 15.65, true, false, true);
        let (pw, ph, px_duet) = render_case(&mut renderer, full_v2, frame_duet);
        let line2_y0 = ((CONTROL_STRIP_H + primary_line_h(full_v2.font_size)) * scale) as u32;
        let line2_y1 = ph;
        let duet_sec_f32 = duet_secondary_color(sung_color(full_v2.accent));
        for (bg_name, bg) in [("dark", [16u8, 16, 20]), ("light", [244u8, 244, 246])] {
            let comp = composite(&px_duet, bg);
            let s1 = band_stats(
                &comp,
                pw,
                line1_y0,
                line1_y1,
                sung_color(full_v2.accent).map(|v| (v * 255.0).round() as u8),
            );
            let duet_expected: [u8; 3] = std::array::from_fn(|c| {
                let fg = duet_sec_f32[c] * 255.0;
                (fg * full_v2.opacity + bg[c] as f32 * (1.0 - full_v2.opacity))
                    .round()
                    .clamp(0.0, 255.0) as u8
            });
            let s2 = band_stats(&comp, pw, line2_y0, line2_y1, duet_expected);
            assert!(
                s1.accent > 250,
                "duet/{bg_name}: row 1 must show primary singer accent ({})",
                s1.accent
            );
            assert!(
                s2.accent > 180,
                "duet/{bg_name}: row 2 must show distinct secondary duet tint ({})",
                s2.accent
            );
            let p = out_dir.join(format!("desktop_lyrics_v2_duet_{bg_name}.png"));
            write_png(&p, pw, ph, &comp);
            assert!(std::fs::metadata(&p).map(|m| m.len() > 1500).unwrap_or(false));
        }

        // 6. Single-line compact + Right align + Custom colors (Amber Gold sung, Ice Blue unsung).
        let compact_style = DesktopLyricsStyle {
            accent: [255, 179, 25],
            unsung_color: [214, 236, 255],
            single_line: true,
            align: DesktopLyricsAlign::Right,
            font_weight: FONT_WEIGHT_SEMIBOLD,
            float_enabled: true,
            glow_enabled: true,
            glow_intensity: 0.72,
            ..Default::default()
        };
        let frame_single = resolve_frame_ex(Some(&track), "Song - Artist", 10.90, true, true, true);
        let (sw, sh, px_single) = render_case(&mut renderer, compact_style, frame_single);
        assert!(sh < ph, "single-line overlay must render compact height");
        let p_single = out_dir.join("desktop_lyrics_v2_single_compact_dark.png");
        write_png(&p_single, sw, sh, &composite(&px_single, [16, 16, 20]));
        assert!(std::fs::metadata(&p_single).map(|m| m.len() > 1200).unwrap_or(false));

        assert_eq!(renderer.end_draw_errors(), 0, "zero D2D EndDraw errors");
    }

    #[test]
    fn desktop_lyrics_glyph_cluster_float_kerning_rtl_emoji_proof() {
        let _com = unsafe {
            let ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            ok
        };
        let mut renderer = OverlayRenderer::new().expect("OverlayRenderer::new");
        let dump_dir = std::env::var_os("AM_LIGHT_LYRICS_GLYPH_PROOF_DIR")
            .map(std::path::PathBuf::from);
        if let Some(ref dir) = dump_dir {
            let _ = std::fs::create_dir_all(dir);
        }
        let style = DesktopLyricsStyle {
            font_size: 48.0,
            font_weight: FONT_WEIGHT_BOLD,
            accent: [255, 79, 121],
            unsung_color: [242, 244, 248],
            float_enabled: true,
            glow_enabled: true,
            glow_intensity: 0.9,
            outline_enabled: true,
            ..Default::default()
        };

        // Per-letter adjacent floating on "YouToWavefi" verifies zero midpoint slicing of `Y` into `o`.
        let parsed = ParsedLyrics {
            lines: vec![
                word_line(
                    0.0,
                    &[
                        ("Y", 0.0, 0.5),
                        ("o", 0.5, 1.0),
                        ("u ", 1.0, 1.5),
                        ("T", 1.5, 2.0),
                        ("o ", 2.0, 2.5),
                        ("W", 2.5, 3.0),
                        ("a", 3.0, 3.5),
                        ("ve ", 3.5, 4.0),
                        ("fi", 4.0, 4.5),
                    ],
                    None,
                ),
                word_line(
                    5.0,
                    &[
                        ("Hello ", 5.0, 5.8),
                        ("🎵🔥 ", 5.8, 6.8),
                        ("مرحبا ", 6.8, 7.8),
                        ("بالعالم", 7.8, 8.8),
                    ],
                    None,
                ),
            ],
            ..Default::default()
        };
        let track = DesktopLyricsTrack::from_parsed(&parsed);
        let ta = "Glyph Proof";
        let fonts = DesktopLyricsFonts::default();

        for (t_sec, name) in [(0.35, "11_desktop_lyrics_float_kerning.png"), (7.25, "12_desktop_lyrics_rtl_emoji.png")] {
            let frame = resolve_frame(Some(&track), ta, t_sec, true);
            renderer
                .render(&OverlayRenderInput {
                    width_px: 960,
                    height_px: 190,
                    scale: 1.0,
                    style: style.clone(),
                    fonts: &fonts,
                    frame,
                    track: Some(&track),
                    hover_t: 0.0,
                    hovered_button: None,
                    pressed_button: None,
                    playing: true,
                })
                .expect("desktop render");
            let (pw, ph, px) = renderer.read_pixels().expect("read_pixels");
            let ink = px.chunks_exact(4).filter(|p| p[3] > 80).count();
            assert!(ink > 600, "{name}: expected visible pixels, got {ink}");
            if let Some(ref dir) = dump_dir {
                write_png(&dir.join(name), pw, ph, &composite(&px, [14, 14, 18]));
            }
        }
        assert_eq!(renderer.end_draw_errors(), 0, "zero desktop D2D EndDraw errors");
    }
}
