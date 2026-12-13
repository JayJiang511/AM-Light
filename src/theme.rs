//! Apple Design Skill Token System (`references/hig/color.md`, `dark-mode.md`,
//! `liquid-glass.md`, `materials.md`, `typography.md`, `layout.md`, `accessibility.md`,
//! `sidebars.md`, `buttons.md`)

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// User-selectable application appearance mode persisted in `AppSettings`.
/// Defaults to [`AppThemeMode::Dark`] to preserve backward compatibility with legacy
/// `settings_v2.json` files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AppThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

impl AppThemeMode {
    pub const ALL: [Self; 3] = [Self::Dark, Self::Light, Self::System];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "深色",
            Self::Light => "浅色",
            Self::System => "跟随系统",
        }
    }

    #[inline]
    pub fn resolve_is_light(self) -> bool {
        match self {
            Self::Dark => false,
            Self::Light => true,
            Self::System => detect_system_light_theme(),
        }
    }
}

/// Reads Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
/// Returns `true` when Windows apps are configured to use Light Mode (`REG_DWORD == 1`),
/// safely falling back to `false` (Dark) on any registry error or non-Windows target.
#[cfg(target_os = "windows")]
pub fn detect_system_light_theme() -> bool {
    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_DWORD: u32 = 4;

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

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let value_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();

    unsafe {
        let mut hkey: isize = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0
            || hkey == 0
        {
            return false;
        }
        let mut val_type: u32 = 0;
        let mut dword_val: u32 = 0;
        let mut data_len: u32 = std::mem::size_of::<u32>() as u32;
        let status = RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut val_type,
            (&mut dword_val as *mut u32).cast::<u8>(),
            &mut data_len,
        );
        let _ = RegCloseKey(hkey);
        status == 0 && val_type == REG_DWORD && data_len == 4 && dword_val == 1
    }
}

#[cfg(not(target_os = "windows"))]
pub fn detect_system_light_theme() -> bool {
    false
}

static ACTIVE_LIGHT_THEME: AtomicBool = AtomicBool::new(false);

/// User accent resolved per appearance, packed as `0x01RRGGBB` (`0` = default Apple Red).
/// Each variant is pre-adjusted at `set_accent_rgb` time so it keeps >= 3:1 against its canvas.
static ACCENT_ON_DARK: AtomicU32 = AtomicU32::new(0);
static ACCENT_ON_LIGHT: AtomicU32 = AtomicU32::new(0);
const ACCENT_CUSTOM_FLAG: u32 = 1 << 24;
/// Minimum contrast a custom accent keeps against the canvas (`accessibility.md`: 3:1 for UI glyphs).
pub const ACCENT_MIN_CONTRAST: f32 = 3.0;

fn pack_rgb(c: Color) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    ACCENT_CUSTOM_FLAG | (q(c.r) << 16) | (q(c.g) << 8) | q(c.b)
}

fn unpack_rgb(v: u32) -> Color {
    Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Nudges `c` toward black (light canvas) or white (dark canvas) until it reaches `min_ratio`.
pub fn ensure_contrast(c: Color, bg: Color, min_ratio: f32) -> Color {
    let toward = if bg.relative_luminance() > 0.5 {
        Color::rgb(0, 0, 0)
    } else {
        Color::rgb(255, 255, 255)
    };
    let mut out = c.with_alpha(1.0);
    for step in 1..=20 {
        if out.contrast_ratio(bg) >= min_ratio {
            break;
        }
        out = c.with_alpha(1.0).lerp(toward, step as f32 * 0.05);
    }
    out
}

/// RAII scope guard that temporarily forces Dark Mode semantics while rendering
/// intentionally dark artwork-driven surfaces (Lyrics Overlay, Audio Visualizer,
/// and popovers/menus hosted over them) and restores the previous theme on drop.
pub struct ScopedDarkTheme {
    prev_light: bool,
}

impl ScopedDarkTheme {
    #[inline]
    pub fn enter() -> Self {
        let prev_light = Theme::is_light();
        if prev_light {
            Theme::set_light_mode(false);
        }
        Self { prev_light }
    }
}

impl Drop for ScopedDarkTheme {
    fn drop(&mut self) {
        if self.prev_light {
            Theme::set_light_mode(true);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 1.0)
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let u = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * u,
            g: self.g + (other.g - self.g) * u,
            b: self.b + (other.b - self.b) * u,
            a: self.a + (other.a - self.a) * u,
        }
    }

    /// Relative luminance per WCAG 2.1 (`accessibility.md › Vision`)
    pub fn relative_luminance(self) -> f32 {
        fn lin(c: f32) -> f32 {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// WCAG contrast ratio against `bg` (must be >= 4.5:1 for <=17pt text, >= 3.0:1 for >=18pt/bold)
    pub fn contrast_ratio(self, bg: Self) -> f32 {
        let l1 = self.relative_luminance();
        let l2 = bg.relative_luminance();
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn center_y(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }
}

/// Semantic Palette grounded in iPadOS 26 Apple Music Dark Mode & `apple-design-skill`:
/// - Strict two-layer rule (`liquid-glass.md`): Opaque semantic surfaces in Content Layer;
///   Liquid Glass ONLY on Functional Layer (Sidebar, Floating Top Nav, Floating MiniPlayer Capsule, Popovers).
/// - All text tokens verified >= 4.5:1 WCAG AA contrast on `#101013` / `#1A1A1F`.
pub struct Theme;

impl Theme {
    // --- Content Layer Semantic Surfaces (`color.md › Mobile`, `dark-mode.md`) ---
    /// Primary content canvas (`#101013` obsidian base matching iPad Apple Music screenshot)
    pub const BG_PRIMARY: Color = Color::rgb(16, 16, 19);
    /// Secondary grouped card / settings surface (`#1A1A1F`, opaque — never glass in content layer!)
    pub const BG_ELEVATED: Color = Color::rgb(26, 26, 31);
    /// Tertiary nested surface (`#24242B`)
    pub const BG_TERTIARY: Color = Color::rgb(36, 36, 43);
    /// Subtle row hover tint in content lists
    pub const ROW_HOVER: Color = Color::rgba(255, 255, 255, 0.048);
    /// Active/playing row highlight
    pub const ROW_ACTIVE: Color = Color::rgba(250, 45, 72, 0.11);

    // --- Functional Layer Liquid Glass Materials (`liquid-glass.md`) ---
    /// Sidebar warm-dark regular material (`#1B191E` @ 88% over extended backdrop; 100% when Reduce Transparency)
    pub const SIDEBAR_GLASS: Color = Color::rgba(27, 25, 30, 0.90);
    pub const SIDEBAR_OPAQUE: Color = Color::rgb(26, 24, 29);
    /// Sidebar search & top pill fill (`#2B2930`)
    pub const SIDEBAR_PILL: Color = Color::rgb(43, 41, 48);
    /// Selected sidebar item capsule (`rgba(255,255,255,0.095)`)
    pub const SIDEBAR_SELECTED: Color = Color::rgba(255, 255, 255, 0.095);

    /// Floating MiniPlayer & Floating Toolbar Liquid Glass tint (`liquid-glass.md › Regular`)
    /// Crystal-clear iPadOS 26 translucent optical glaze — lets vibrant refracted covers shine right
    /// through while optical icon/text shadows preserve crisp legibility over bright album art!
    pub const GLASS_REGULAR_FILL: Color = Color::rgba(16, 18, 24, 0.20);
    pub const GLASS_OPAQUE_FALLBACK: Color = Color::rgb(34, 34, 40);
    /// Specular 1px top/bottom vertical glass highlight rim
    pub const GLASS_RIM_LIGHT: Color = Color::rgba(255, 255, 255, 0.44);
    pub const GLASS_RIM_SUBTLE: Color = Color::rgba(255, 255, 255, 0.14);
    /// Floating button circle (`<`, `>`, `•••`, window controls)
    pub const GLASS_BTN_FILL: Color = Color::rgba(18, 20, 26, 0.24);
    pub const GLASS_BTN_HOVER: Color = Color::rgba(36, 40, 50, 0.34);

    // --- Foreground Labels & Separators (`color.md`, `accessibility.md` >= 4.5:1) ---
    /// Primary Label (`#F5F5F7` -> 17.3:1 on BG_PRIMARY)
    pub const TEXT_PRIMARY: Color = Color::rgb(245, 245, 247);
    /// Secondary Label (`#9A9AA2` -> 6.8:1 on BG_PRIMARY, passes WCAG AA 4.5:1 at 12pt+)
    pub const TEXT_SECONDARY: Color = Color::rgb(154, 154, 162);
    /// Muted / Caption Label (`#8A8A93` -> 5.5:1 on BG_PRIMARY, passes WCAG AA 4.5:1)
    pub const TEXT_MUTED: Color = Color::rgb(138, 138, 147);
    /// Hairline inset separator (`rgba(255, 255, 255, 0.075)`)
    pub const SEPARATOR: Color = Color::rgba(255, 255, 255, 0.075);

    // --- Brand & Semantic Signals (`branding.md`, `buttons.md`) ---
    /// Apple Music Signature Crimson (`#FA2D48`) — used sparingly for sidebar glyphs & active accents
    pub const ACCENT_RED: Color = Color::rgb(250, 45, 72);
    pub const ACCENT_RED_HOVER: Color = Color::rgb(255, 69, 93);
    /// Hero Primary Call-to-Action Pill (`#FFFFFF` bg + `#0A0A0D` text = 19.4:1 contrast, matching screenshot `▶ 播放`)
    pub const HERO_PLAY_BG: Color = Color::rgb(255, 255, 255);
    pub const HERO_PLAY_FG: Color = Color::rgb(10, 10, 13);

    /// Semantic audio telemetry signals (paired with text/shape labels, never color-only per `accessibility.md`)
    pub const SIGNAL_GREEN: Color = Color::rgb(48, 209, 88);
    pub const SIGNAL_CYAN: Color = Color::rgb(50, 173, 230);
    pub const SIGNAL_AMBER: Color = Color::rgb(255, 214, 10);
    pub const SIGNAL_PURPLE: Color = Color::rgb(191, 90, 242);

    // --- Layout & Sizing Constants (`layout.md`, `sidebars.md`, `accessibility.md`) ---
    pub const SIDEBAR_WIDTH: f32 = 264.0;
    /// Exact square window size (DIP) for Minimal Mode (matches sidebar width!)
    pub const MINIMAL_MODE_SIZE: f32 = Self::SIDEBAR_WIDTH;
    pub const SIDEBAR_AUTO_COLLAPSE_WIDTH: f32 = 860.0;
    pub const TRACK_ROW_HEIGHT: f32 = 56.0;
    pub const MINI_PLAYER_HEIGHT: f32 = 62.0;
    pub const MINI_PLAYER_BOTTOM_MARGIN: f32 = 14.0;
    pub const MINI_PLAYER_MAX_WIDTH: f32 = 760.0;

    /// Unified Top Bar Geometry: strict horizontal centerline at `Y = 31.0` across Sidebar, Content & Lyrics!
    pub const TOP_BAR_Y: f32 = 14.0;
    pub const TOP_BAR_H: f32 = 34.0;
    pub const TOP_BAR_RADIUS: f32 = 17.0;

    // --- Light Mode Palette Constants (`color.md`, `dark-mode.md`, `materials.md`) ---
    /// Soft porcelain canvas (`#F7F9FC`): the base layer every page sits on.
    pub const LIGHT_BG_PRIMARY: Color = Color::rgb(247, 249, 252);
    /// Elevated cards, controls and popovers stay crisp white over the porcelain canvas.
    pub const LIGHT_BG_ELEVATED: Color = Color::rgb(255, 255, 255);
    pub const LIGHT_BG_TERTIARY: Color = Color::rgb(238, 241, 245);
    /// Sidebar layer (`#F0F3F6`), one step deeper than the canvas.
    pub const LIGHT_SIDEBAR: Color = Color::rgb(240, 243, 246);
    pub const LIGHT_SETTINGS_CANVAS: Color = Color::rgb(240, 243, 247);
    pub const DARK_SETTINGS_CANVAS: Color = Color::rgb(8, 8, 10);
    pub const LIGHT_TEXT_PRIMARY: Color = Color::rgb(29, 29, 31);
    pub const LIGHT_TEXT_SECONDARY: Color = Color::rgb(86, 90, 100);
    pub const LIGHT_TEXT_MUTED: Color = Color::rgb(104, 106, 113);
    /// Cool slate hairline ink (`rgb(15, 23, 42)`) used at 6-8% for Light Mode borders.
    pub const LIGHT_HAIRLINE_INK: Color = Color::rgb(15, 23, 42);
    /// Light Mode ambient elevation (reference-video calibrated): peak alpha, downward offset and
    /// Gaussian spread in DIPs. Diffused and slate-tinted so white capsules never get gray rings.
    pub const LIGHT_SHADOW_ALPHA: f32 = 0.075;
    pub const LIGHT_SHADOW_DY: f32 = 2.2;
    pub const LIGHT_SHADOW_SPREAD: f32 = 7.0;

    // --- User Accent (`color.md`: one color means one thing) ---
    /// Sets the global accent (`None` restores Apple Red `#FA2D48`). Thread-safe; callers may
    /// invoke it every frame because it only performs two relaxed atomic stores.
    pub fn set_accent_rgb(rgb: Option<[u8; 3]>) {
        let (dark, light) = match rgb {
            None => (0, 0),
            Some([r, g, b]) => {
                let base = Color::rgb(r, g, b);
                (
                    pack_rgb(ensure_contrast(base, Self::BG_PRIMARY, ACCENT_MIN_CONTRAST)),
                    pack_rgb(ensure_contrast(base, Self::LIGHT_BG_PRIMARY, ACCENT_MIN_CONTRAST)),
                )
            }
        };
        ACCENT_ON_DARK.store(dark, Ordering::Relaxed);
        ACCENT_ON_LIGHT.store(light, Ordering::Relaxed);
    }

    #[inline]
    pub fn has_custom_accent() -> bool {
        ACCENT_ON_DARK.load(Ordering::Relaxed) & ACCENT_CUSTOM_FLAG != 0
    }

    /// Active accent for the current appearance (default Apple Red `#FA2D48`).
    #[inline]
    pub fn accent() -> Color {
        let packed = if Self::is_light() {
            ACCENT_ON_LIGHT.load(Ordering::Relaxed)
        } else {
            ACCENT_ON_DARK.load(Ordering::Relaxed)
        };
        if packed & ACCENT_CUSTOM_FLAG == 0 {
            Self::ACCENT_RED
        } else {
            unpack_rgb(packed)
        }
    }

    /// Hover shade: a 14% lift toward white, matching the default `#FF455D` step.
    #[inline]
    pub fn accent_hover() -> Color {
        if Self::has_custom_accent() {
            Self::accent().lerp(Color::rgb(255, 255, 255), 0.14)
        } else {
            Self::ACCENT_RED_HOVER
        }
    }

    /// Translucent accent wash for selected chips, active rows and soft badges.
    #[inline]
    pub fn accent_soft() -> Color {
        Self::accent().with_alpha(if Self::is_light() { 0.12 } else { 0.16 })
    }

    // --- Global Active Theme State ---
    #[inline]
    pub fn set_light_mode(light: bool) {
        ACTIVE_LIGHT_THEME.store(light, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_light() -> bool {
        ACTIVE_LIGHT_THEME.load(Ordering::Relaxed)
    }

    // --- Dynamic Semantic Theme Getters (Apple HIG Light & Dark Mode) ---
    #[inline]
    pub fn bg_primary() -> Color {
        if Self::is_light() {
            Self::LIGHT_BG_PRIMARY
        } else {
            Self::BG_PRIMARY
        }
    }

    #[inline]
    pub fn bg_elevated() -> Color {
        if Self::is_light() {
            Self::LIGHT_BG_ELEVATED
        } else {
            Self::BG_ELEVATED
        }
    }

    #[inline]
    pub fn bg_tertiary() -> Color {
        if Self::is_light() {
            Self::LIGHT_BG_TERTIARY
        } else {
            Self::BG_TERTIARY
        }
    }

    #[inline]
    pub fn settings_canvas_bg() -> Color {
        if Self::is_light() {
            Self::LIGHT_SETTINGS_CANVAS
        } else {
            Self::DARK_SETTINGS_CANVAS
        }
    }

    #[inline]
    pub fn row_hover() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.04)
        } else {
            Self::ROW_HOVER
        }
    }

    #[inline]
    pub fn row_active() -> Color {
        if Self::is_light() {
            Self::accent().with_alpha(0.10)
        } else if Self::has_custom_accent() {
            Self::accent().with_alpha(Self::ROW_ACTIVE.a)
        } else {
            Self::ROW_ACTIVE
        }
    }

    #[inline]
    pub fn sidebar_glass() -> Color {
        if Self::is_light() {
            Self::LIGHT_SIDEBAR.with_alpha(0.90)
        } else {
            Self::SIDEBAR_GLASS
        }
    }

    #[inline]
    pub fn sidebar_opaque() -> Color {
        if Self::is_light() {
            Self::LIGHT_SIDEBAR
        } else {
            Self::SIDEBAR_OPAQUE
        }
    }

    #[inline]
    pub fn sidebar_pill() -> Color {
        if Self::is_light() {
            Color::rgba(118, 118, 128, 0.12)
        } else {
            Self::SIDEBAR_PILL
        }
    }

    #[inline]
    pub fn sidebar_selected() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.07)
        } else {
            Self::SIDEBAR_SELECTED
        }
    }

    #[inline]
    pub fn glass_regular_fill() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.66)
        } else {
            Self::GLASS_REGULAR_FILL
        }
    }

    #[inline]
    pub fn glass_opaque_fallback() -> Color {
        if Self::is_light() {
            Color::rgb(251, 252, 254)
        } else {
            Self::GLASS_OPAQUE_FALLBACK
        }
    }

    #[inline]
    pub fn glass_rim_light() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.86)
        } else {
            Self::GLASS_RIM_LIGHT
        }
    }

    #[inline]
    pub fn glass_rim_subtle() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.08)
        } else {
            Self::GLASS_RIM_SUBTLE
        }
    }

    #[inline]
    pub fn glass_btn_fill() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.70)
        } else {
            Self::GLASS_BTN_FILL
        }
    }

    #[inline]
    pub fn glass_btn_hover() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.88)
        } else {
            Self::GLASS_BTN_HOVER
        }
    }

    #[inline]
    pub fn text_primary() -> Color {
        if Self::is_light() {
            Self::LIGHT_TEXT_PRIMARY
        } else {
            Self::TEXT_PRIMARY
        }
    }

    #[inline]
    pub fn text_secondary() -> Color {
        if Self::is_light() {
            Self::LIGHT_TEXT_SECONDARY
        } else {
            Self::TEXT_SECONDARY
        }
    }

    #[inline]
    pub fn text_muted() -> Color {
        if Self::is_light() {
            Self::LIGHT_TEXT_MUTED
        } else {
            Self::TEXT_MUTED
        }
    }

    #[inline]
    pub fn separator() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.08)
        } else {
            Self::SEPARATOR
        }
    }

    #[inline]
    pub fn hero_play_bg() -> Color {
        if Self::is_light() {
            Color::rgb(29, 29, 31)
        } else {
            Self::HERO_PLAY_BG
        }
    }

    #[inline]
    pub fn hero_play_fg() -> Color {
        if Self::is_light() {
            Color::rgb(255, 255, 255)
        } else {
            Self::HERO_PLAY_FG
        }
    }

    #[inline]
    pub fn card_surface() -> Color {
        if Self::is_light() {
            Self::LIGHT_BG_ELEVATED
        } else {
            Color::rgba(26, 26, 30, 0.90)
        }
    }

    #[inline]
    pub fn card_border() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.07)
        } else {
            Color::rgba(255, 255, 255, 0.09)
        }
    }

    #[inline]
    pub fn control_fill() -> Color {
        if Self::is_light() {
            Color::rgba(118, 118, 128, 0.14)
        } else {
            Color::rgba(255, 255, 255, 0.09)
        }
    }

    #[inline]
    pub fn control_fill_hover() -> Color {
        if Self::is_light() {
            Color::rgba(118, 118, 128, 0.22)
        } else {
            Color::rgba(255, 255, 255, 0.16)
        }
    }

    #[inline]
    pub fn control_border() -> Color {
        if Self::is_light() {
            Self::LIGHT_HAIRLINE_INK.with_alpha(0.08)
        } else {
            Color::rgba(255, 255, 255, 0.13)
        }
    }

    #[inline]
    pub fn popover_surface() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.97)
        } else {
            Color::rgba(26, 26, 32, 0.95)
        }
    }

    #[inline]
    pub fn modal_surface() -> Color {
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.98)
        } else {
            Color::rgba(22, 22, 27, 0.96)
        }
    }

    #[inline]
    pub fn signal_green() -> Color {
        if Self::is_light() {
            Color::rgb(36, 138, 61)
        } else {
            Self::SIGNAL_GREEN
        }
    }

    #[inline]
    pub fn signal_cyan() -> Color {
        if Self::is_light() {
            Color::rgb(0, 113, 164)
        } else {
            Self::SIGNAL_CYAN
        }
    }

    #[inline]
    pub fn signal_amber() -> Color {
        if Self::is_light() {
            Color::rgb(178, 80, 0)
        } else {
            Self::SIGNAL_AMBER
        }
    }

    #[inline]
    pub fn signal_purple() -> Color {
        if Self::is_light() {
            Color::rgb(137, 68, 171)
        } else {
            Self::SIGNAL_PURPLE
        }
    }

    /// Adaptive foreground ink (`rgba(0,0,0,a)` in Light Mode, `rgba(255,255,255,a)` in Dark Mode).
    #[inline]
    pub fn ink(alpha: f32) -> Color {
        if Self::is_light() {
            Color::rgba(0, 0, 0, alpha)
        } else {
            Color::rgba(255, 255, 255, alpha)
        }
    }

    /// Adaptive backdrop scrim (`rgba(0,0,0,a*0.48)` in Light Mode, `rgba(4,6,12,a)` in Dark Mode).
    #[inline]
    pub fn scrim(alpha: f32) -> Color {
        if Self::is_light() {
            Color::rgba(0, 0, 0, (alpha * 0.48).clamp(0.0, 1.0))
        } else {
            Color::rgba(4, 6, 12, alpha.clamp(0.0, 1.0))
        }
    }

    /// Picks the highest-contrast readable label color (white vs `#1D1D1F`) on a solid accent fill.
    #[inline]
    pub fn on_accent(accent: Color) -> Color {
        let white = Color::rgb(255, 255, 255);
        let dark = Self::LIGHT_TEXT_PRIMARY;
        if white.contrast_ratio(accent) >= dark.contrast_ratio(accent) {
            white
        } else {
            dark
        }
    }
}

#[cfg(test)]
mod light_theme_token_tests {
    use super::*;

    #[test]
    fn light_theme_wcag_aa_text_contrast_passes_all_surfaces() {
        let surfaces = [
            ("bg_primary (#F7F9FC)", Theme::LIGHT_BG_PRIMARY),
            ("bg_elevated (#FFFFFF)", Theme::LIGHT_BG_ELEVATED),
            ("bg_tertiary (#EEF1F5)", Theme::LIGHT_BG_TERTIARY),
            ("sidebar (#F0F3F6)", Theme::LIGHT_SIDEBAR),
            ("settings_canvas (#F0F3F7)", Theme::LIGHT_SETTINGS_CANVAS),
        ];
        let labels = [
            ("text_primary (#1D1D1F)", Theme::LIGHT_TEXT_PRIMARY),
            ("text_secondary (#565A64)", Theme::LIGHT_TEXT_SECONDARY),
            ("text_muted (#686A71)", Theme::LIGHT_TEXT_MUTED),
        ];

        for (s_name, bg) in surfaces {
            for (l_name, fg) in labels {
                let ratio = fg.contrast_ratio(bg);
                assert!(
                    ratio >= 4.5,
                    "Light Mode {l_name} on {s_name} contrast ratio {ratio:.2}:1 must be >= 4.5:1 (WCAG AA)"
                );
            }
        }

        // Verify Hero CTA pill contrast in both themes
        let prev = Theme::is_light();
        Theme::set_light_mode(true);
        assert!(
            Theme::hero_play_fg().contrast_ratio(Theme::hero_play_bg()) >= 12.0,
            "Light Mode hero play button must have crisp high contrast"
        );
        Theme::set_light_mode(false);
        assert!(
            Theme::hero_play_fg().contrast_ratio(Theme::hero_play_bg()) >= 12.0,
            "Dark Mode hero play button must have crisp high contrast"
        );
        Theme::set_light_mode(prev);
    }

    #[test]
    fn light_theme_atomic_switch_and_scoped_dark_guard() {
        let prev = Theme::is_light();
        Theme::set_light_mode(false);
        assert!(!Theme::is_light());
        assert_eq!(Theme::bg_primary(), Theme::BG_PRIMARY);
        assert_eq!(Theme::text_primary(), Theme::TEXT_PRIMARY);

        Theme::set_light_mode(true);
        assert!(Theme::is_light());
        assert_eq!(Theme::bg_primary(), Theme::LIGHT_BG_PRIMARY);
        assert_eq!(Theme::text_primary(), Theme::LIGHT_TEXT_PRIMARY);
        assert_eq!(Theme::text_secondary(), Theme::LIGHT_TEXT_SECONDARY);
        assert_eq!(Theme::text_muted(), Theme::LIGHT_TEXT_MUTED);
        {
            let _guard = ScopedDarkTheme::enter();
            assert!(!Theme::is_light());
            assert_eq!(Theme::text_primary(), Theme::TEXT_PRIMARY);
        }
        assert!(Theme::is_light());
        Theme::set_light_mode(prev);
    }

    #[test]
    fn light_theme_porcelain_layers_and_cool_hairlines() {
        let prev = Theme::is_light();
        Theme::set_light_mode(true);
        assert_eq!(Theme::bg_primary(), Color::rgb(247, 249, 252));
        assert_eq!(Theme::sidebar_opaque(), Color::rgb(240, 243, 246));
        assert_eq!(Theme::card_surface(), Color::rgb(255, 255, 255));
        for border in [Theme::card_border(), Theme::control_border(), Theme::separator()] {
            assert_eq!((border.r, border.g, border.b), (15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0));
            assert!((0.06..=0.08).contains(&border.a), "hairline alpha {}", border.a);
        }
        Theme::set_light_mode(prev);
    }

    #[test]
    fn theme_custom_accent_tracks_both_appearances_and_keeps_contrast() {
        let prev = Theme::is_light();
        Theme::set_accent_rgb(None);
        Theme::set_light_mode(false);
        assert_eq!(Theme::accent(), Theme::ACCENT_RED);
        assert_eq!(Theme::accent_hover(), Theme::ACCENT_RED_HOVER);
        assert_eq!(Theme::row_active(), Theme::ROW_ACTIVE);

        // A saturated blue survives unchanged in both appearances.
        Theme::set_accent_rgb(Some([10, 132, 255]));
        assert!(Theme::has_custom_accent());
        assert_eq!(Theme::accent(), Color::rgb(10, 132, 255));
        assert!(Theme::accent_hover().relative_luminance() > Theme::accent().relative_luminance());
        assert_eq!(Theme::accent_soft().a, 0.16);
        Theme::set_light_mode(true);
        assert_eq!(Theme::accent(), Color::rgb(10, 132, 255));
        assert_eq!(Theme::accent_soft().a, 0.12);

        // A pale yellow is darkened on the porcelain canvas and kept bright on obsidian.
        Theme::set_accent_rgb(Some([255, 236, 140]));
        let light_acc = Theme::accent();
        assert!(light_acc.contrast_ratio(Theme::LIGHT_BG_PRIMARY) >= ACCENT_MIN_CONTRAST);
        assert_ne!(light_acc, Color::rgb(255, 236, 140));
        Theme::set_light_mode(false);
        assert_eq!(Theme::accent(), Color::rgb(255, 236, 140));

        // A near-black accent is lifted on the dark canvas.
        Theme::set_accent_rgb(Some([20, 20, 24]));
        assert!(Theme::accent().contrast_ratio(Theme::BG_PRIMARY) >= ACCENT_MIN_CONTRAST);

        Theme::set_accent_rgb(None);
        assert!(!Theme::has_custom_accent());
        assert_eq!(Theme::accent(), Theme::ACCENT_RED);
        Theme::set_light_mode(prev);
    }

    #[test]
    fn light_theme_app_theme_mode_serde_and_labels() {
        assert_eq!(AppThemeMode::default(), AppThemeMode::Dark);
        assert_eq!(AppThemeMode::Dark.label(), "深色");
        assert_eq!(AppThemeMode::Light.label(), "浅色");
        assert_eq!(AppThemeMode::System.label(), "跟随系统");
        assert!(!AppThemeMode::Dark.resolve_is_light());
        assert!(AppThemeMode::Light.resolve_is_light());
        // Must never panic on any host
        let _ = detect_system_light_theme();
        for mode in AppThemeMode::ALL {
            let s = serde_json::to_string(&mode).expect("serialize AppThemeMode");
            let back: AppThemeMode = serde_json::from_str(&s).expect("deserialize AppThemeMode");
            assert_eq!(back, mode);
        }
    }
}
