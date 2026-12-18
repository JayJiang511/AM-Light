//! Apple Design Skill Token System (`references/hig/color.md`, `dark-mode.md`,
//! `liquid-glass.md`, `materials.md`, `typography.md`, `layout.md`, `accessibility.md`,
//! `sidebars.md`, `buttons.md`)

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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

/// Semantic color role customizable per Dark / Light theme palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ThemeColorRole {
    /// Primary brand/control accent (`accent()`, active pills, sliders, scrubbers).
    #[default]
    Accent,
    /// Primary page canvas background (`bg_primary()`, `settings_canvas_bg()`).
    Canvas,
    /// Sidebar & grouped card surface (`bg_elevated()`, `bg_tertiary()`, `sidebar_opaque()`, `card_surface()`).
    Surface,
    /// Primary & derived secondary/muted text ink (`text_primary()`, `text_secondary()`, `text_muted()`, hairlines).
    Text,
}

impl ThemeColorRole {
    pub const ALL: [Self; 4] = [Self::Accent, Self::Canvas, Self::Surface, Self::Text];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Accent => "强调色",
            Self::Canvas => "背景",
            Self::Surface => "表面",
            Self::Text => "文字",
        }
    }
}

/// 4-slot customizable theme palette stored per appearance (Dark & Light) in `AppSettings`.
/// Any `None` slot gracefully inherits the built-in Apple HIG default token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomThemePalette {
    pub accent_rgb: Option<[u8; 3]>,
    pub canvas_rgb: Option<[u8; 3]>,
    pub surface_rgb: Option<[u8; 3]>,
    pub text_rgb: Option<[u8; 3]>,
}

impl CustomThemePalette {
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.accent_rgb.is_none()
            && self.canvas_rgb.is_none()
            && self.surface_rgb.is_none()
            && self.text_rgb.is_none()
    }

    #[inline]
    pub const fn slot(&self, role: ThemeColorRole) -> Option<[u8; 3]> {
        match role {
            ThemeColorRole::Accent => self.accent_rgb,
            ThemeColorRole::Canvas => self.canvas_rgb,
            ThemeColorRole::Surface => self.surface_rgb,
            ThemeColorRole::Text => self.text_rgb,
        }
    }

    #[inline]
    pub fn set_slot(&mut self, role: ThemeColorRole, rgb: Option<[u8; 3]>) {
        match role {
            ThemeColorRole::Accent => self.accent_rgb = rgb,
            ThemeColorRole::Canvas => self.canvas_rgb = rgb,
            ThemeColorRole::Surface => self.surface_rgb = rgb,
            ThemeColorRole::Text => self.text_rgb = rgb,
        }
    }

    /// Returns the effective display RGB for a slot (falling back to built-in Dark/Light default).
    #[inline]
    pub const fn effective_rgb(&self, role: ThemeColorRole, is_light: bool) -> [u8; 3] {
        if let Some(rgb) = self.slot(role) {
            return rgb;
        }
        match (role, is_light) {
            (ThemeColorRole::Accent, _) => [250, 45, 72],
            (ThemeColorRole::Canvas, false) => [16, 16, 19],
            (ThemeColorRole::Canvas, true) => [247, 249, 252],
            (ThemeColorRole::Surface, false) => [26, 26, 31],
            (ThemeColorRole::Surface, true) => [255, 255, 255],
            (ThemeColorRole::Text, false) => [245, 245, 247],
            (ThemeColorRole::Text, true) => [29, 29, 31],
        }
    }
}

/// Optional extended semantic color overrides supplied by a `.amtheme.json` v2 theme pack
/// for a single appearance (Dark or Light). Each slot stores `[r, g, b, a]` and falls back
/// to the built-in or 4-slot derived `Theme::*` token when `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtendedThemeTokens {
    pub text_secondary: Option<[u8; 4]>,
    pub border: Option<[u8; 4]>,
    pub signal_green: Option<[u8; 4]>,
    pub signal_amber: Option<[u8; 4]>,
    pub signal_red: Option<[u8; 4]>,
    pub modal_surface: Option<[u8; 4]>,
    pub modal_card: Option<[u8; 4]>,
}

impl ExtendedThemeTokens {
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.text_secondary.is_none()
            && self.border.is_none()
            && self.signal_green.is_none()
            && self.signal_amber.is_none()
            && self.signal_red.is_none()
            && self.modal_surface.is_none()
            && self.modal_card.is_none()
    }
}

/// Unified semantic color tokens for modal dialogs (such as the Song Comments modal),
/// resolved from the active Dark/Light appearance, 4-slot `CustomThemePalette`, and any
/// optional `ExtendedThemeTokens` supplied by a `.amtheme.json` v2 theme pack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModalColorTokens {
    pub panel_tint: Color,
    pub panel_rim: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub card_fill: Color,
    pub card_border: Color,
    pub control_fill: Color,
    pub control_hover: Color,
    pub control_border: Color,
    pub control_border_strong: Color,
    pub disabled_fill: Color,
    pub menu_fill: Color,
    pub menu_border: Color,
    pub menu_hover: Color,
    pub avatar_fallback: Color,
    pub scrollbar: Color,
}

/// Curated 1-click theme preset with paired WCAG-verified Dark & Light 4-slot palettes.
#[derive(Clone, Copy, Debug)]
pub struct ThemePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: CustomThemePalette,
    pub light: CustomThemePalette,
}

impl ThemePreset {
    #[inline]
    pub const fn palette_for(&self, is_light: bool) -> CustomThemePalette {
        if is_light {
            self.light
        } else {
            self.dark
        }
    }
}

/// 6 curated 1-click theme presets (`默认`, `深海蓝`, `墨森绿`, `暖杏米`, `暮光紫`, `极夜黑`).
pub const THEME_PRESETS: [ThemePreset; 6] = [
    ThemePreset {
        id: "default",
        name: "默认",
        dark: CustomThemePalette {
            accent_rgb: None,
            canvas_rgb: None,
            surface_rgb: None,
            text_rgb: None,
        },
        light: CustomThemePalette {
            accent_rgb: None,
            canvas_rgb: None,
            surface_rgb: None,
            text_rgb: None,
        },
    },
    ThemePreset {
        id: "deep_ocean",
        name: "深海蓝",
        dark: CustomThemePalette {
            accent_rgb: Some([56, 152, 255]),
            canvas_rgb: Some([10, 18, 32]),
            surface_rgb: Some([18, 30, 50]),
            text_rgb: Some([236, 244, 255]),
        },
        light: CustomThemePalette {
            accent_rgb: Some([14, 108, 224]),
            canvas_rgb: Some([238, 245, 254]),
            surface_rgb: Some([252, 254, 255]),
            text_rgb: Some([15, 28, 48]),
        },
    },
    ThemePreset {
        id: "forest_ink",
        name: "墨森绿",
        dark: CustomThemePalette {
            accent_rgb: Some([52, 211, 153]),
            canvas_rgb: Some([10, 22, 18]),
            surface_rgb: Some([18, 34, 28]),
            text_rgb: Some([234, 248, 242]),
        },
        light: CustomThemePalette {
            accent_rgb: Some([16, 138, 98]),
            canvas_rgb: Some([239, 247, 243]),
            surface_rgb: Some([252, 255, 253]),
            text_rgb: Some([18, 36, 28]),
        },
    },
    ThemePreset {
        id: "warm_apricot",
        name: "暖杏米",
        dark: CustomThemePalette {
            accent_rgb: Some([245, 166, 91]),
            canvas_rgb: Some([26, 21, 17]),
            surface_rgb: Some([39, 32, 26]),
            text_rgb: Some([250, 243, 234]),
        },
        light: CustomThemePalette {
            accent_rgb: Some([198, 104, 34]),
            canvas_rgb: Some([250, 244, 236]),
            surface_rgb: Some([255, 252, 247]),
            text_rgb: Some([46, 34, 24]),
        },
    },
    ThemePreset {
        id: "twilight_violet",
        name: "暮光紫",
        dark: CustomThemePalette {
            accent_rgb: Some([186, 118, 255]),
            canvas_rgb: Some([18, 13, 30]),
            surface_rgb: Some([30, 22, 48]),
            text_rgb: Some([244, 238, 255]),
        },
        light: CustomThemePalette {
            accent_rgb: Some([124, 58, 237]),
            canvas_rgb: Some([245, 241, 254]),
            surface_rgb: Some([254, 252, 255]),
            text_rgb: Some([32, 22, 52]),
        },
    },
    ThemePreset {
        id: "pitch_night",
        name: "极夜黑",
        dark: CustomThemePalette {
            accent_rgb: Some([250, 45, 72]),
            canvas_rgb: Some([4, 4, 6]),
            surface_rgb: Some([16, 16, 20]),
            text_rgb: Some([248, 248, 252]),
        },
        light: CustomThemePalette {
            accent_rgb: Some([24, 24, 28]),
            canvas_rgb: Some([236, 238, 242]),
            surface_rgb: Some([250, 251, 253]),
            text_rgb: Some([18, 18, 22]),
        },
    },
];

static ACTIVE_LIGHT_THEME: AtomicBool = AtomicBool::new(false);
static SCOPED_DARK_DEPTH: AtomicU32 = AtomicU32::new(0);

/// User 4-slot custom palette resolved per appearance, packed as `0x01RRGGBB` (`0` = built-in default).
/// Each variant is pre-adjusted with WCAG contrast guards at apply time so UI/text remain readable.
static ACCENT_ON_DARK: AtomicU32 = AtomicU32::new(0);
static ACCENT_ON_LIGHT: AtomicU32 = AtomicU32::new(0);
static CANVAS_ON_DARK: AtomicU32 = AtomicU32::new(0);
static CANVAS_ON_LIGHT: AtomicU32 = AtomicU32::new(0);
static SURFACE_ON_DARK: AtomicU32 = AtomicU32::new(0);
static SURFACE_ON_LIGHT: AtomicU32 = AtomicU32::new(0);
static TEXT_ON_DARK: AtomicU32 = AtomicU32::new(0);
static TEXT_ON_LIGHT: AtomicU32 = AtomicU32::new(0);
/// Optional extended `.amtheme.json` v2 token overrides, packed as `(1 << 32) | 0xRRGGBBAA` (`0` = unset).
static EXT_TEXT_SECONDARY_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_TEXT_SECONDARY_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_BORDER_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_BORDER_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_GREEN_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_GREEN_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_AMBER_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_AMBER_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_RED_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_SIGNAL_RED_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_MODAL_SURFACE_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_MODAL_SURFACE_LIGHT: AtomicU64 = AtomicU64::new(0);
static EXT_MODAL_CARD_DARK: AtomicU64 = AtomicU64::new(0);
static EXT_MODAL_CARD_LIGHT: AtomicU64 = AtomicU64::new(0);
/// Optional solid-surface card override from `.amtheme.json` v2 (`0x01RRGGBB`, `0` = unset).
static SOLID_CARD_RGB: AtomicU32 = AtomicU32::new(0);
const ACCENT_CUSTOM_FLAG: u32 = 1 << 24;
const EXT_RGBA_CUSTOM_FLAG: u64 = 1u64 << 32;
/// Minimum contrast a custom accent keeps against the canvas (`accessibility.md`: 3:1 for UI glyphs).
pub const ACCENT_MIN_CONTRAST: f32 = 3.0;
/// Minimum contrast custom primary/derived text keeps against canvas & surfaces (`accessibility.md`: 4.5:1 WCAG AA).
pub const TEXT_MIN_CONTRAST: f32 = 4.5;

fn pack_rgb(c: Color) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    ACCENT_CUSTOM_FLAG | (q(c.r) << 16) | (q(c.g) << 8) | q(c.b)
}

fn unpack_rgb(v: u32) -> Color {
    Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[inline]
const fn pack_opt_rgba(rgba: Option<[u8; 4]>) -> u64 {
    match rgba {
        Some([r, g, b, a]) => {
            EXT_RGBA_CUSTOM_FLAG
                | ((r as u64) << 24)
                | ((g as u64) << 16)
                | ((b as u64) << 8)
                | (a as u64)
        }
        None => 0,
    }
}

#[inline]
fn unpack_rgba(v: u64) -> Color {
    let a_u8 = (v & 0xFF) as u8;
    let a = if a_u8 == 255 {
        1.0
    } else {
        (a_u8 as f32) / 255.0
    };
    Color::rgba(((v >> 24) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, a)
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

/// Ensures `c` achieves `min_ratio` against BOTH `bg_a` (canvas) and `bg_b` (elevated surface).
pub fn ensure_dual_contrast(c: Color, bg_a: Color, bg_b: Color, min_ratio: f32) -> Color {
    let lum_avg = (bg_a.relative_luminance() + bg_b.relative_luminance()) * 0.5;
    let toward = if lum_avg > 0.42 {
        Color::rgb(0, 0, 0)
    } else {
        Color::rgb(255, 255, 255)
    };
    let mut out = c.with_alpha(1.0);
    for step in 1..=24 {
        if out.contrast_ratio(bg_a) >= min_ratio && out.contrast_ratio(bg_b) >= min_ratio {
            break;
        }
        out = c.with_alpha(1.0).lerp(toward, (step as f32 / 24.0).min(1.0));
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
        SCOPED_DARK_DEPTH.fetch_add(1, Ordering::Relaxed);
        if prev_light {
            Theme::set_light_mode(false);
        }
        Self { prev_light }
    }
}

impl Drop for ScopedDarkTheme {
    fn drop(&mut self) {
        let _ = SCOPED_DARK_DEPTH.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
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
    pub const WINDOW_MIN_WIDTH: f32 = 420.0;
    pub const WINDOW_MIN_HEIGHT: f32 = 600.0;
    pub const COMPACT_WIDTH: f32 = 620.0;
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

    // --- User 4-Slot Custom Theme Palettes & Accent (`color.md`: one color means one thing) ---
    /// Applies both Dark and Light 4-slot custom palettes atomically with WCAG contrast guards
    /// (`>= 3.0:1` for accent on canvas, `>= 4.5:1` for text on both canvas and elevated surface).
    pub fn apply_custom_palettes(dark: &CustomThemePalette, light: &CustomThemePalette) {
        let dark_canvas = dark
            .canvas_rgb
            .map(|[r, g, b]| Color::rgb(r, g, b))
            .unwrap_or(Self::BG_PRIMARY);
        let dark_surface = dark
            .surface_rgb
            .map(|[r, g, b]| Color::rgb(r, g, b))
            .unwrap_or(Self::BG_ELEVATED);
        let light_canvas = light
            .canvas_rgb
            .map(|[r, g, b]| Color::rgb(r, g, b))
            .unwrap_or(Self::LIGHT_BG_PRIMARY);
        let light_surface = light
            .surface_rgb
            .map(|[r, g, b]| Color::rgb(r, g, b))
            .unwrap_or(Self::LIGHT_BG_ELEVATED);

        CANVAS_ON_DARK.store(
            dark.canvas_rgb.map(|_| pack_rgb(dark_canvas)).unwrap_or(0),
            Ordering::Relaxed,
        );
        CANVAS_ON_LIGHT.store(
            light.canvas_rgb.map(|_| pack_rgb(light_canvas)).unwrap_or(0),
            Ordering::Relaxed,
        );
        SURFACE_ON_DARK.store(
            dark.surface_rgb.map(|_| pack_rgb(dark_surface)).unwrap_or(0),
            Ordering::Relaxed,
        );
        SURFACE_ON_LIGHT.store(
            light.surface_rgb.map(|_| pack_rgb(light_surface)).unwrap_or(0),
            Ordering::Relaxed,
        );

        let dark_acc = dark
            .accent_rgb
            .map(|[r, g, b]| {
                pack_rgb(ensure_contrast(
                    Color::rgb(r, g, b),
                    dark_canvas,
                    ACCENT_MIN_CONTRAST,
                ))
            })
            .unwrap_or(0);
        let light_acc = light
            .accent_rgb
            .map(|[r, g, b]| {
                pack_rgb(ensure_contrast(
                    Color::rgb(r, g, b),
                    light_canvas,
                    ACCENT_MIN_CONTRAST,
                ))
            })
            .unwrap_or(0);
        ACCENT_ON_DARK.store(dark_acc, Ordering::Relaxed);
        ACCENT_ON_LIGHT.store(light_acc, Ordering::Relaxed);

        let dark_txt = if dark.text_rgb.is_some()
            || dark.canvas_rgb.is_some()
            || dark.surface_rgb.is_some()
        {
            let base = dark
                .text_rgb
                .map(|[r, g, b]| Color::rgb(r, g, b))
                .unwrap_or(Self::TEXT_PRIMARY);
            let guarded = ensure_dual_contrast(base, dark_canvas, dark_surface, TEXT_MIN_CONTRAST);
            if dark.text_rgb.is_some() || guarded != Self::TEXT_PRIMARY {
                pack_rgb(guarded)
            } else {
                0
            }
        } else {
            0
        };
        let light_txt = if light.text_rgb.is_some()
            || light.canvas_rgb.is_some()
            || light.surface_rgb.is_some()
        {
            let base = light
                .text_rgb
                .map(|[r, g, b]| Color::rgb(r, g, b))
                .unwrap_or(Self::LIGHT_TEXT_PRIMARY);
            let guarded =
                ensure_dual_contrast(base, light_canvas, light_surface, TEXT_MIN_CONTRAST);
            if light.text_rgb.is_some() || guarded != Self::LIGHT_TEXT_PRIMARY {
                pack_rgb(guarded)
            } else {
                0
            }
        } else {
            0
        };
        TEXT_ON_DARK.store(dark_txt, Ordering::Relaxed);
        TEXT_ON_LIGHT.store(light_txt, Ordering::Relaxed);
    }

    /// Applies both Dark and Light 4-slot palettes verbatim without contrast-mutating the author's
    /// RGB values. Used when an explicit `.amtheme.json` v2 theme pack is active (contrast issues
    /// are surfaced strictly as non-mutating hints).
    pub fn apply_custom_palettes_exact(dark: &CustomThemePalette, light: &CustomThemePalette) {
        let pack_opt = |rgb: Option<[u8; 3]>| {
            rgb.map(|[r, g, b]| pack_rgb(Color::rgb(r, g, b))).unwrap_or(0)
        };
        CANVAS_ON_DARK.store(pack_opt(dark.canvas_rgb), Ordering::Relaxed);
        CANVAS_ON_LIGHT.store(pack_opt(light.canvas_rgb), Ordering::Relaxed);
        SURFACE_ON_DARK.store(pack_opt(dark.surface_rgb), Ordering::Relaxed);
        SURFACE_ON_LIGHT.store(pack_opt(light.surface_rgb), Ordering::Relaxed);
        ACCENT_ON_DARK.store(pack_opt(dark.accent_rgb), Ordering::Relaxed);
        ACCENT_ON_LIGHT.store(pack_opt(light.accent_rgb), Ordering::Relaxed);
        TEXT_ON_DARK.store(pack_opt(dark.text_rgb), Ordering::Relaxed);
        TEXT_ON_LIGHT.store(pack_opt(light.text_rgb), Ordering::Relaxed);
    }

    /// Applies optional extended `.amtheme.json` v2 semantic token overrides for Dark & Light
    /// appearances, plus an optional solid-surface card override (`None` when not in Solid mode).
    pub fn apply_extended_theme_tokens(
        dark: &ExtendedThemeTokens,
        light: &ExtendedThemeTokens,
        solid_card_rgb: Option<[u8; 3]>,
    ) {
        EXT_TEXT_SECONDARY_DARK.store(pack_opt_rgba(dark.text_secondary), Ordering::Relaxed);
        EXT_TEXT_SECONDARY_LIGHT.store(pack_opt_rgba(light.text_secondary), Ordering::Relaxed);
        EXT_BORDER_DARK.store(pack_opt_rgba(dark.border), Ordering::Relaxed);
        EXT_BORDER_LIGHT.store(pack_opt_rgba(light.border), Ordering::Relaxed);
        EXT_SIGNAL_GREEN_DARK.store(pack_opt_rgba(dark.signal_green), Ordering::Relaxed);
        EXT_SIGNAL_GREEN_LIGHT.store(pack_opt_rgba(light.signal_green), Ordering::Relaxed);
        EXT_SIGNAL_AMBER_DARK.store(pack_opt_rgba(dark.signal_amber), Ordering::Relaxed);
        EXT_SIGNAL_AMBER_LIGHT.store(pack_opt_rgba(light.signal_amber), Ordering::Relaxed);
        EXT_SIGNAL_RED_DARK.store(pack_opt_rgba(dark.signal_red), Ordering::Relaxed);
        EXT_SIGNAL_RED_LIGHT.store(pack_opt_rgba(light.signal_red), Ordering::Relaxed);
        EXT_MODAL_SURFACE_DARK.store(pack_opt_rgba(dark.modal_surface), Ordering::Relaxed);
        EXT_MODAL_SURFACE_LIGHT.store(pack_opt_rgba(light.modal_surface), Ordering::Relaxed);
        EXT_MODAL_CARD_DARK.store(pack_opt_rgba(dark.modal_card), Ordering::Relaxed);
        EXT_MODAL_CARD_LIGHT.store(pack_opt_rgba(light.modal_card), Ordering::Relaxed);
        SOLID_CARD_RGB.store(
            solid_card_rgb
                .map(|[r, g, b]| pack_rgb(Color::rgb(r, g, b)))
                .unwrap_or(0),
            Ordering::Relaxed,
        );
    }

    /// Clears all optional extended `.amtheme.json` v2 semantic token overrides.
    pub fn reset_extended_theme_tokens() {
        Self::apply_extended_theme_tokens(
            &ExtendedThemeTokens::default(),
            &ExtendedThemeTokens::default(),
            None,
        );
    }

    /// Resets all 4 custom palette slots and extended theme-pack overrides back to built-in
    /// Apple HIG defaults for both appearances.
    pub fn reset_custom_palettes() {
        Self::apply_custom_palettes(&CustomThemePalette::default(), &CustomThemePalette::default());
        Self::reset_extended_theme_tokens();
    }

    /// Sets the global accent (`None` restores Apple Red `#FA2D48`). Thread-safe; callers may
    /// invoke it every frame because it only performs two relaxed atomic stores.
    pub fn set_accent_rgb(rgb: Option<[u8; 3]>) {
        let dark_bg = {
            let p = CANVAS_ON_DARK.load(Ordering::Relaxed);
            if p & ACCENT_CUSTOM_FLAG != 0 {
                unpack_rgb(p)
            } else {
                Self::BG_PRIMARY
            }
        };
        let light_bg = {
            let p = CANVAS_ON_LIGHT.load(Ordering::Relaxed);
            if p & ACCENT_CUSTOM_FLAG != 0 {
                unpack_rgb(p)
            } else {
                Self::LIGHT_BG_PRIMARY
            }
        };
        let (dark, light) = match rgb {
            None => (0, 0),
            Some([r, g, b]) => {
                let base = Color::rgb(r, g, b);
                (
                    pack_rgb(ensure_contrast(base, dark_bg, ACCENT_MIN_CONTRAST)),
                    pack_rgb(ensure_contrast(base, light_bg, ACCENT_MIN_CONTRAST)),
                )
            }
        };
        ACCENT_ON_DARK.store(dark, Ordering::Relaxed);
        ACCENT_ON_LIGHT.store(light, Ordering::Relaxed);
    }

    #[inline]
    pub fn has_custom_accent() -> bool {
        let packed = if Self::is_light() {
            ACCENT_ON_LIGHT.load(Ordering::Relaxed)
        } else {
            ACCENT_ON_DARK.load(Ordering::Relaxed)
        };
        packed & ACCENT_CUSTOM_FLAG != 0
    }

    #[inline]
    fn custom_slots_suppressed() -> bool {
        SCOPED_DARK_DEPTH.load(Ordering::Relaxed) > 0
    }

    #[inline]
    fn load_custom_canvas() -> Option<Color> {
        if Self::custom_slots_suppressed() {
            return None;
        }
        let p = if Self::is_light() {
            CANVAS_ON_LIGHT.load(Ordering::Relaxed)
        } else {
            CANVAS_ON_DARK.load(Ordering::Relaxed)
        };
        (p & ACCENT_CUSTOM_FLAG != 0).then(|| unpack_rgb(p))
    }

    #[inline]
    fn load_custom_surface() -> Option<Color> {
        if Self::custom_slots_suppressed() {
            return None;
        }
        let p = if Self::is_light() {
            SURFACE_ON_LIGHT.load(Ordering::Relaxed)
        } else {
            SURFACE_ON_DARK.load(Ordering::Relaxed)
        };
        (p & ACCENT_CUSTOM_FLAG != 0).then(|| unpack_rgb(p))
    }

    #[inline]
    fn load_custom_text() -> Option<Color> {
        if Self::custom_slots_suppressed() {
            return None;
        }
        let p = if Self::is_light() {
            TEXT_ON_LIGHT.load(Ordering::Relaxed)
        } else {
            TEXT_ON_DARK.load(Ordering::Relaxed)
        };
        (p & ACCENT_CUSTOM_FLAG != 0).then(|| unpack_rgb(p))
    }

    #[inline]
    fn load_slot_for(dark: &AtomicU32, light: &AtomicU32, is_light: bool) -> Option<Color> {
        let p = if is_light {
            light.load(Ordering::Relaxed)
        } else {
            dark.load(Ordering::Relaxed)
        };
        (p & ACCENT_CUSTOM_FLAG != 0).then(|| unpack_rgb(p))
    }

    #[inline]
    fn load_ext_for(dark: &AtomicU64, light: &AtomicU64, is_light: bool) -> Option<Color> {
        let v = if is_light {
            light.load(Ordering::Relaxed)
        } else {
            dark.load(Ordering::Relaxed)
        };
        (v & EXT_RGBA_CUSTOM_FLAG != 0).then(|| unpack_rgba(v))
    }

    #[inline]
    fn load_ext(dark: &AtomicU64, light: &AtomicU64) -> Option<Color> {
        if Self::custom_slots_suppressed() {
            return None;
        }
        Self::load_ext_for(dark, light, Self::is_light())
    }

    #[inline]
    fn load_solid_card_rgb_raw() -> Option<Color> {
        let p = SOLID_CARD_RGB.load(Ordering::Relaxed);
        (p & ACCENT_CUSTOM_FLAG != 0).then(|| unpack_rgb(p))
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

    // --- Dynamic Semantic Theme Getters (Apple HIG Light & Dark Mode + 4-Slot Custom Palette) ---
    #[inline]
    pub fn bg_primary() -> Color {
        if let Some(c) = Self::load_custom_canvas() {
            return c;
        }
        if Self::is_light() {
            Self::LIGHT_BG_PRIMARY
        } else {
            Self::BG_PRIMARY
        }
    }

    #[inline]
    pub fn bg_elevated() -> Color {
        if let Some(c) = Self::load_custom_surface() {
            return c;
        }
        if Self::is_light() {
            Self::LIGHT_BG_ELEVATED
        } else {
            Self::BG_ELEVATED
        }
    }

    #[inline]
    pub fn bg_tertiary() -> Color {
        if let Some(surf) = Self::load_custom_surface() {
            return if Self::is_light() {
                surf.lerp(Self::LIGHT_HAIRLINE_INK, 0.055).with_alpha(1.0)
            } else {
                surf.lerp(Color::rgb(255, 255, 255), 0.065).with_alpha(1.0)
            };
        }
        if Self::is_light() {
            Self::LIGHT_BG_TERTIARY
        } else {
            Self::BG_TERTIARY
        }
    }

    #[inline]
    pub fn settings_canvas_bg() -> Color {
        if let Some(c) = Self::load_custom_canvas() {
            return if Self::is_light() {
                c.lerp(Self::LIGHT_HAIRLINE_INK, 0.032).with_alpha(1.0)
            } else {
                c.lerp(Color::rgb(0, 0, 0), 0.28).with_alpha(1.0)
            };
        }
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
        if Self::load_custom_surface().is_some() || Self::load_custom_canvas().is_some() {
            return Self::sidebar_opaque().with_alpha(0.90);
        }
        if Self::is_light() {
            Self::LIGHT_SIDEBAR.with_alpha(0.90)
        } else {
            Self::SIDEBAR_GLASS
        }
    }

    #[inline]
    pub fn sidebar_opaque() -> Color {
        if let Some(surf) = Self::load_custom_surface() {
            let canvas = Self::bg_primary();
            return if Self::is_light() {
                canvas.lerp(Self::LIGHT_HAIRLINE_INK, 0.025).with_alpha(1.0)
            } else {
                surf.lerp(canvas, 0.24).with_alpha(1.0)
            };
        }
        if let Some(canvas) = Self::load_custom_canvas() {
            return if Self::is_light() {
                canvas.lerp(Self::LIGHT_HAIRLINE_INK, 0.03).with_alpha(1.0)
            } else {
                canvas.lerp(Color::rgb(255, 255, 255), 0.045).with_alpha(1.0)
            };
        }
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
        if let Some(surf) = Self::load_custom_surface() {
            return if Self::is_light() {
                surf
            } else {
                surf.lerp(Color::rgb(255, 255, 255), 0.04).with_alpha(1.0)
            };
        }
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
        if let Some(c) = Self::load_custom_text() {
            return c;
        }
        if Self::is_light() {
            Self::LIGHT_TEXT_PRIMARY
        } else {
            Self::TEXT_PRIMARY
        }
    }

    #[inline]
    pub fn text_secondary() -> Color {
        if let Some(c) = Self::load_ext(&EXT_TEXT_SECONDARY_DARK, &EXT_TEXT_SECONDARY_LIGHT) {
            return c;
        }
        if Self::load_custom_text().is_some()
            || Self::load_custom_canvas().is_some()
            || Self::load_custom_surface().is_some()
        {
            let tp = Self::text_primary();
            let bg = Self::bg_primary();
            let surf = Self::bg_elevated();
            return ensure_dual_contrast(tp.lerp(bg, 0.34), bg, surf, TEXT_MIN_CONTRAST);
        }
        if Self::is_light() {
            Self::LIGHT_TEXT_SECONDARY
        } else {
            Self::TEXT_SECONDARY
        }
    }

    #[inline]
    pub fn text_muted() -> Color {
        if Self::load_custom_text().is_some()
            || Self::load_custom_canvas().is_some()
            || Self::load_custom_surface().is_some()
        {
            let tp = Self::text_primary();
            let bg = Self::bg_primary();
            let surf = Self::bg_elevated();
            return ensure_dual_contrast(tp.lerp(bg, 0.44), bg, surf, TEXT_MIN_CONTRAST);
        }
        if Self::is_light() {
            Self::LIGHT_TEXT_MUTED
        } else {
            Self::TEXT_MUTED
        }
    }

    #[inline]
    pub fn separator() -> Color {
        if let Some(c) = Self::load_ext(&EXT_BORDER_DARK, &EXT_BORDER_LIGHT) {
            return c;
        }
        if let Some(tp) = Self::load_custom_text() {
            return tp.with_alpha(if Self::is_light() { 0.09 } else { 0.095 });
        }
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
        if !Self::custom_slots_suppressed() {
            if let Some(solid) = Self::load_solid_card_rgb_raw() {
                return solid;
            }
        }
        if let Some(surf) = Self::load_custom_surface() {
            return if Self::is_light() {
                surf.with_alpha(1.0)
            } else {
                surf.with_alpha(0.92)
            };
        }
        if Self::is_light() {
            Self::LIGHT_BG_ELEVATED
        } else {
            Color::rgba(26, 26, 30, 0.90)
        }
    }

    #[inline]
    pub fn card_border() -> Color {
        if let Some(c) = Self::load_ext(&EXT_BORDER_DARK, &EXT_BORDER_LIGHT) {
            return c;
        }
        if let Some(tp) = Self::load_custom_text() {
            return tp.with_alpha(if Self::is_light() { 0.085 } else { 0.10 });
        }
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
        if let Some(surf) = Self::load_custom_surface() {
            return surf.with_alpha(if Self::is_light() { 0.97 } else { 0.95 });
        }
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.97)
        } else {
            Color::rgba(26, 26, 32, 0.95)
        }
    }

    #[inline]
    pub fn modal_surface() -> Color {
        if let Some(c) = Self::load_ext(&EXT_MODAL_SURFACE_DARK, &EXT_MODAL_SURFACE_LIGHT) {
            return c;
        }
        if let Some(surf) = Self::load_custom_surface() {
            return surf.with_alpha(if Self::is_light() { 0.98 } else { 0.96 });
        }
        if Self::is_light() {
            Color::rgba(255, 255, 255, 0.98)
        } else {
            Color::rgba(22, 22, 27, 0.96)
        }
    }

    /// Resolves unified modal color tokens for the requested Dark/Light appearance (`is_light`).
    ///
    /// Reads the active per-appearance 4-slot palette and optional `.amtheme.json` v2 extended
    /// overrides directly (without being suppressed by `ScopedDarkTheme`) so floating modals
    /// rendered over the intentionally dark Lyrics Overlay still match the active theme pack.
    /// When no custom palette or extended override is active, returns the exact built-in defaults.
    pub fn modal_tokens_for(is_light: bool) -> ModalColorTokens {
        let custom_canvas = Self::load_slot_for(&CANVAS_ON_DARK, &CANVAS_ON_LIGHT, is_light);
        let custom_surface = Self::load_slot_for(&SURFACE_ON_DARK, &SURFACE_ON_LIGHT, is_light);
        let custom_text = Self::load_slot_for(&TEXT_ON_DARK, &TEXT_ON_LIGHT, is_light);
        let custom_accent = Self::load_slot_for(&ACCENT_ON_DARK, &ACCENT_ON_LIGHT, is_light);
        let ext_text_sec =
            Self::load_ext_for(&EXT_TEXT_SECONDARY_DARK, &EXT_TEXT_SECONDARY_LIGHT, is_light);
        let ext_border = Self::load_ext_for(&EXT_BORDER_DARK, &EXT_BORDER_LIGHT, is_light);
        let ext_modal_surf =
            Self::load_ext_for(&EXT_MODAL_SURFACE_DARK, &EXT_MODAL_SURFACE_LIGHT, is_light);
        let ext_modal_card =
            Self::load_ext_for(&EXT_MODAL_CARD_DARK, &EXT_MODAL_CARD_LIGHT, is_light);
        let solid_card = Self::load_solid_card_rgb_raw();

        let has_custom = custom_canvas.is_some()
            || custom_surface.is_some()
            || custom_text.is_some()
            || custom_accent.is_some()
            || ext_text_sec.is_some()
            || ext_border.is_some()
            || ext_modal_surf.is_some()
            || ext_modal_card.is_some()
            || solid_card.is_some();

        if !has_custom {
            return if is_light {
                ModalColorTokens {
                    panel_tint: Color::rgba(249, 249, 251, 0.95),
                    panel_rim: Color::rgba(255, 255, 255, 0.85),
                    text_primary: Color::rgb(28, 28, 30),
                    text_secondary: Color::rgba(60, 60, 67, 0.72),
                    text_tertiary: Color::rgba(60, 60, 67, 0.40),
                    card_fill: Color::rgb(255, 255, 255),
                    card_border: Color::rgba(15, 23, 42, 0.13),
                    control_fill: Color::rgba(0, 0, 0, 0.06),
                    control_hover: Color::rgba(0, 0, 0, 0.10),
                    control_border: Color::rgba(15, 23, 42, 0.16),
                    control_border_strong: Color::rgba(28, 28, 30, 0.86),
                    disabled_fill: Color::rgba(0, 0, 0, 0.035),
                    menu_fill: Color::rgb(255, 255, 255),
                    menu_border: Color::rgba(15, 23, 42, 0.08),
                    menu_hover: Color::rgba(0, 0, 0, 0.05),
                    avatar_fallback: Color::rgb(229, 229, 234),
                    scrollbar: Color::rgba(0, 0, 0, 0.22),
                }
            } else {
                ModalColorTokens {
                    panel_tint: Color::rgba(30, 30, 34, 0.90),
                    panel_rim: Color::rgba(255, 255, 255, 0.16),
                    text_primary: Color::rgb(245, 245, 247),
                    text_secondary: Color::rgba(235, 235, 245, 0.64),
                    text_tertiary: Color::rgba(235, 235, 245, 0.32),
                    card_fill: Color::rgba(255, 255, 255, 0.05),
                    card_border: Color::rgba(255, 255, 255, 0.10),
                    control_fill: Color::rgba(255, 255, 255, 0.10),
                    control_hover: Color::rgba(255, 255, 255, 0.16),
                    control_border: Color::rgba(255, 255, 255, 0.16),
                    control_border_strong: Color::rgba(255, 255, 255, 0.70),
                    disabled_fill: Color::rgba(255, 255, 255, 0.05),
                    menu_fill: Color::rgb(44, 44, 48),
                    menu_border: Color::rgba(255, 255, 255, 0.12),
                    menu_hover: Color::rgba(255, 255, 255, 0.08),
                    avatar_fallback: Color::rgb(72, 72, 78),
                    scrollbar: Color::rgba(255, 255, 255, 0.26),
                }
            };
        }

        let canvas = custom_canvas.unwrap_or(if is_light {
            Self::LIGHT_BG_PRIMARY
        } else {
            Self::BG_PRIMARY
        });
        let surface = custom_surface.unwrap_or(if is_light {
            Self::LIGHT_BG_ELEVATED
        } else {
            Self::BG_ELEVATED
        });
        let text_primary = custom_text.unwrap_or(if is_light {
            Self::LIGHT_TEXT_PRIMARY
        } else {
            Self::TEXT_PRIMARY
        });
        let accent = custom_accent.unwrap_or(Self::ACCENT_RED);
        let tertiary = if is_light {
            surface.lerp(Self::LIGHT_HAIRLINE_INK, 0.055).with_alpha(1.0)
        } else {
            surface.lerp(Color::rgb(255, 255, 255), 0.065).with_alpha(1.0)
        };
        let panel_base = ext_modal_surf.unwrap_or(surface);
        let panel_tint = if ext_modal_surf.is_some_and(|c| c.a < 0.999) {
            panel_base
        } else {
            panel_base.with_alpha(if is_light { 0.95 } else { 0.92 })
        };
        let panel_rim = match ext_border {
            Some(b) => b.with_alpha((b.a.max(0.22)).min(if is_light { 0.85 } else { 0.45 })),
            None if is_light => Color::rgb(255, 255, 255)
                .lerp(accent, 0.12)
                .with_alpha(0.85),
            None => text_primary.lerp(accent, 0.22).with_alpha(0.24),
        };
        let text_secondary = ext_text_sec.unwrap_or_else(|| {
            if is_light {
                text_primary.lerp(canvas, 0.34).with_alpha(1.0)
            } else {
                text_primary.lerp(canvas, 0.32).with_alpha(1.0)
            }
        });
        let text_tertiary = text_secondary.with_alpha(if is_light { 0.62 } else { 0.56 });
        let card_fill = if let Some(mc) = ext_modal_card {
            mc
        } else if let Some(sc) = solid_card {
            sc
        } else if is_light {
            surface.with_alpha(1.0)
        } else {
            tertiary.with_alpha(0.76)
        };
        let card_border = ext_border.unwrap_or_else(|| {
            text_primary.with_alpha(if is_light { 0.13 } else { 0.14 })
        });
        let control_border = ext_border.unwrap_or_else(|| {
            text_primary.with_alpha(if is_light { 0.18 } else { 0.18 })
        });
        let control_border_strong = if custom_accent.is_some() {
            accent.with_alpha(0.88)
        } else {
            text_primary.with_alpha(if is_light { 0.86 } else { 0.72 })
        };
        let menu_fill = if let Some(sc) = solid_card {
            sc
        } else {
            surface.with_alpha(1.0)
        };
        let menu_border = ext_border.unwrap_or_else(|| {
            text_primary.with_alpha(if is_light { 0.12 } else { 0.14 })
        });
        ModalColorTokens {
            panel_tint,
            panel_rim,
            text_primary,
            text_secondary,
            text_tertiary,
            card_fill,
            card_border,
            control_fill: text_primary.with_alpha(if is_light { 0.065 } else { 0.10 }),
            control_hover: text_primary.with_alpha(if is_light { 0.11 } else { 0.16 }),
            control_border,
            control_border_strong,
            disabled_fill: text_primary.with_alpha(if is_light { 0.035 } else { 0.05 }),
            menu_fill,
            menu_border,
            menu_hover: accent.with_alpha(if is_light { 0.10 } else { 0.14 }),
            avatar_fallback: tertiary,
            scrollbar: text_primary.with_alpha(if is_light { 0.24 } else { 0.28 }),
        }
    }

    #[inline]
    pub fn modal_rim() -> Color {
        if Self::custom_slots_suppressed() {
            return if Self::is_light() {
                Color::rgba(255, 255, 255, 0.85)
            } else {
                Color::rgba(255, 255, 255, 0.16)
            };
        }
        Self::modal_tokens_for(Self::is_light()).panel_rim
    }

    #[inline]
    pub fn modal_card_surface() -> Color {
        if Self::custom_slots_suppressed() {
            return if Self::is_light() {
                Color::rgb(255, 255, 255)
            } else {
                Color::rgba(255, 255, 255, 0.05)
            };
        }
        Self::modal_tokens_for(Self::is_light()).card_fill
    }

    #[inline]
    pub fn modal_control_fill() -> Color {
        if Self::custom_slots_suppressed() {
            return Self::control_fill();
        }
        Self::modal_tokens_for(Self::is_light()).control_fill
    }

    #[inline]
    pub fn signal_green() -> Color {
        if let Some(c) = Self::load_ext(&EXT_SIGNAL_GREEN_DARK, &EXT_SIGNAL_GREEN_LIGHT) {
            return c;
        }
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
        if let Some(c) = Self::load_ext(&EXT_SIGNAL_AMBER_DARK, &EXT_SIGNAL_AMBER_LIGHT) {
            return c;
        }
        if Self::is_light() {
            Color::rgb(178, 80, 0)
        } else {
            Self::SIGNAL_AMBER
        }
    }

    #[inline]
    pub fn signal_red() -> Color {
        if let Some(c) = Self::load_ext(&EXT_SIGNAL_RED_DARK, &EXT_SIGNAL_RED_LIGHT) {
            return c;
        }
        if Self::is_light() {
            Color::rgb(215, 0, 21)
        } else {
            Color::rgb(255, 69, 58)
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
