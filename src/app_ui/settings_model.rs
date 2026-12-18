use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FpsCap {
    Hz60,
    Hz72,
    Adaptive60_72,
    VSync,
    Custom,
}

impl<'de> Deserialize<'de> for FpsCap {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(match s.as_str() {
            "Hz60" => Self::Hz60,
            "Hz72" => Self::Hz72,
            "Adaptive60_72" => Self::Adaptive60_72,
            "VSync" => Self::VSync,
            "Custom" | "Hz90" | "Hz120" | "Hz144" | "Hz240" => Self::Custom,
            _ => Self::VSync,
        })
    }
}

/// Resolves adaptive `[60/72]` target frame rate from the active monitor's refresh rate:
/// exact multiples/near-multiples of 72 Hz (`72, 143, 144, 288, 360`) pick `72 Hz`;
/// exact multiples/near-multiples of 60 Hz (`60, 120, 180, 239, 240`) pick `60 Hz`.
#[inline]
pub fn resolve_adaptive_60_72_hz(monitor_hz: u32) -> u32 {
    if monitor_hz < 70 {
        return 60;
    }
    let div60 = monitor_hz % 60 == 0;
    let div72 = monitor_hz % 72 == 0;
    if div72 && !div60 {
        return 72;
    }
    if div60 && !div72 {
        return 60;
    }
    if div72 && div60 {
        return 72;
    }
    for k in 1..=8u32 {
        let d72 = monitor_hz.abs_diff(72 * k);
        let d60 = monitor_hz.abs_diff(60 * k);
        if d72 <= 2 && d72 < d60 {
            return 72;
        }
        if d60 <= 2 && d60 <= d72 {
            return 60;
        }
    }
    let f = monitor_hz as f32;
    let err60 = (f / 60.0 - (f / 60.0).round()).abs();
    let err72 = (f / 72.0 - (f / 72.0).round()).abs();
    if err72 < err60 { 72 } else { 60 }
}

/// Computes `(dxgi_sync_interval, resolved_hz, software_interval_ns)` for a given `FpsCap`,
/// monitor refresh rate, and custom FPS value.
#[inline]
pub fn resolve_cap_sync_and_hz(
    cap: FpsCap,
    monitor_hz: u32,
    custom_fps: u32,
) -> (u32, u32, Option<u64>) {
    let mon = monitor_hz.clamp(30, 500);
    let cust = custom_fps.clamp(30, 360);
    if cap == FpsCap::VSync {
        return (1, mon, None);
    }
    let hz = match cap {
        FpsCap::Hz60 => 60,
        FpsCap::Hz72 => 72,
        FpsCap::Adaptive60_72 => resolve_adaptive_60_72_hz(mon),
        FpsCap::Custom => cust,
        FpsCap::VSync => mon,
    };
    if let Some(k) = (1..=4u32).find(|&k| mon.abs_diff(hz * k) <= 2) {
        (k, hz, Some(1_000_000_000u64 / (hz as u64)))
    } else {
        (
            0,
            hz,
            Some((1_000_000_000u64 / (hz as u64)).saturating_sub(150_000)),
        )
    }
}

impl FpsCap {
    pub const ALL: [FpsCap; 5] = [
        FpsCap::Hz60,
        FpsCap::Hz72,
        FpsCap::Adaptive60_72,
        FpsCap::VSync,
        FpsCap::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FpsCap::Hz60 => "60",
            FpsCap::Hz72 => "72",
            FpsCap::Adaptive60_72 => "自适应 [60/72]",
            FpsCap::VSync => "垂直同步",
            FpsCap::Custom => "自定义",
        }
    }

    pub fn resolved_label(self, monitor_hz: u32, custom_fps: u32) -> String {
        let mon = monitor_hz.clamp(30, 500);
        match self {
            FpsCap::Hz60 => "60 Hz".to_string(),
            FpsCap::Hz72 => "72 Hz".to_string(),
            FpsCap::Adaptive60_72 => format!("自适应 {}Hz", resolve_adaptive_60_72_hz(mon)),
            FpsCap::VSync => format!("垂直同步 {}Hz", mon),
            FpsCap::Custom => format!("自定义 {}Hz", custom_fps.clamp(30, 360)),
        }
    }

    pub fn target_interval_ns(self) -> Option<u64> {
        match self {
            FpsCap::Hz60 => Some(16_400_000), // slightly under 16.66ms to guarantee >=60Hz!
            FpsCap::Hz72 => Some(13_750_000),
            FpsCap::Adaptive60_72 => Some(16_400_000),
            FpsCap::VSync => None,
            FpsCap::Custom => Some(8_280_000),
        }
    }
}

pub(in crate::app_ui) fn default_true() -> bool {
    true
}

pub(in crate::app_ui) fn default_custom_fps() -> u32 {
    120
}

pub(in crate::app_ui) fn default_companion_port() -> u16 {
    crate::plugins::companion_gateway::DEFAULT_COMPANION_PORT
}

pub(in crate::app_ui) fn default_vsync_cap() -> FpsCap {
    FpsCap::VSync
}

pub(in crate::app_ui) fn default_playback_volume() -> f64 {
    0.75
}

pub(in crate::app_ui) fn default_liquid_glass_refraction() -> f32 {
    1.0
}

pub(in crate::app_ui) fn default_liquid_glass_dispersion() -> f32 {
    1.0
}

pub(in crate::app_ui) fn default_liquid_glass_tint_alpha() -> f32 {
    GlassUserTint::DEFAULT_ALPHA
}

pub(in crate::app_ui) fn default_frosted_glass_opacity() -> f32 {
    d2d_renderer::DEFAULT_FROSTED_GLASS_OPACITY
}

pub(in crate::app_ui) fn clamp_frosted_glass_opacity(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(
            d2d_renderer::MIN_FROSTED_GLASS_OPACITY,
            d2d_renderer::MAX_FROSTED_GLASS_OPACITY,
        )
    } else {
        default_frosted_glass_opacity()
    }
}

pub(in crate::app_ui) fn default_frosted_glass_resolution() -> f32 {
    d2d_renderer::DEFAULT_FROSTED_GLASS_RESOLUTION
}

pub(in crate::app_ui) fn clamp_frosted_glass_resolution(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(
            d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION,
            d2d_renderer::MAX_FROSTED_GLASS_RESOLUTION,
        )
    } else {
        default_frosted_glass_resolution()
    }
}

/// Curated accent presets (`全局主题色`): Apple system hues tuned to read on both canvases.
pub(in crate::app_ui) const ACCENT_SWATCHES: [([u8; 3], &str); 8] = [
    ([250, 45, 72], "Apple Red"),
    ([255, 149, 0], "Orange"),
    ([255, 204, 0], "Yellow"),
    ([52, 199, 89], "Green"),
    ([48, 176, 199], "Teal"),
    ([10, 132, 255], "Blue"),
    ([94, 92, 230], "Indigo"),
    ([191, 90, 242], "Purple"),
];

/// Curated Liquid Glass base tints (`液态玻璃底色`): soft hues that glaze without muddying covers.
pub(in crate::app_ui) const GLASS_TINT_SWATCHES: [([u8; 3], &str); 8] = [
    ([255, 255, 255], "Frost"),
    ([120, 170, 255], "Sky"),
    ([110, 220, 200], "Mint"),
    ([255, 196, 120], "Amber"),
    ([255, 150, 170], "Rose"),
    ([190, 150, 255], "Lavender"),
    ([150, 160, 175], "Slate"),
    ([24, 26, 32], "Smoke"),
];

pub(in crate::app_ui) const CANVAS_SWATCHES_DARK: [([u8; 3], &str); 8] = [
    ([16, 16, 19], "Obsidian"),
    ([4, 4, 6], "OLED"),
    ([10, 18, 32], "Ocean"),
    ([10, 22, 18], "Forest"),
    ([26, 21, 17], "Espresso"),
    ([18, 13, 30], "Twilight"),
    ([24, 15, 22], "Plum"),
    ([20, 24, 28], "Graphite"),
];

pub(in crate::app_ui) const CANVAS_SWATCHES_LIGHT: [([u8; 3], &str); 8] = [
    ([247, 249, 252], "Porcelain"),
    ([238, 245, 254], "Sky Mist"),
    ([239, 247, 243], "Sage"),
    ([250, 244, 236], "Apricot"),
    ([245, 241, 254], "Lilac"),
    ([252, 242, 245], "Blush"),
    ([242, 244, 248], "Cool Gray"),
    ([255, 255, 255], "Pure White"),
];

pub(in crate::app_ui) const SURFACE_SWATCHES_DARK: [([u8; 3], &str); 8] = [
    ([26, 26, 31], "Default"),
    ([16, 16, 20], "Pitch"),
    ([18, 30, 50], "Navy"),
    ([18, 34, 28], "Pine"),
    ([39, 32, 26], "Walnut"),
    ([30, 22, 48], "Indigo"),
    ([36, 24, 34], "Mauve"),
    ([32, 36, 44], "Slate"),
];

pub(in crate::app_ui) const SURFACE_SWATCHES_LIGHT: [([u8; 3], &str); 8] = [
    ([255, 255, 255], "Pure White"),
    ([252, 254, 255], "Ice"),
    ([252, 255, 253], "Mint White"),
    ([255, 252, 247], "Cream"),
    ([254, 252, 255], "Pearl"),
    ([250, 251, 253], "Cloud"),
    ([244, 246, 250], "Soft Slate"),
    ([247, 243, 238], "Sand"),
];

pub(in crate::app_ui) const TEXT_SWATCHES_DARK: [([u8; 3], &str); 8] = [
    ([245, 245, 247], "Apple White"),
    ([255, 255, 255], "Pure White"),
    ([236, 244, 255], "Ice Blue"),
    ([234, 248, 242], "Mint"),
    ([250, 243, 234], "Warm Cream"),
    ([244, 238, 255], "Soft Lilac"),
    ([252, 236, 242], "Rose Mist"),
    ([226, 232, 240], "Silver"),
];

pub(in crate::app_ui) const TEXT_SWATCHES_LIGHT: [([u8; 3], &str); 8] = [
    ([29, 29, 31], "Apple Ink"),
    ([15, 23, 42], "Slate Ink"),
    ([15, 28, 48], "Navy Ink"),
    ([18, 36, 28], "Forest Ink"),
    ([46, 34, 24], "Cocoa Ink"),
    ([32, 22, 52], "Violet Ink"),
    ([56, 24, 36], "Burgundy"),
    ([10, 10, 12], "Carbon"),
];

/// Curated sung highlight presets (`已唱歌词颜色`) for floating desktop lyrics.
pub(in crate::app_ui) const DESKTOP_LYRICS_SUNG_SWATCHES: [([u8; 3], &str); 8] = [
    ([250, 45, 72], "Apple Red"),
    ([255, 159, 10], "Amber"),
    ([48, 209, 88], "Mint"),
    ([50, 215, 255], "Cyan"),
    ([10, 132, 255], "Blue"),
    ([191, 90, 242], "Orchid"),
    ([255, 105, 145], "Sakura"),
    ([255, 255, 255], "White"),
];

/// Curated unsung base presets (`未唱歌词颜色`) tuned for legibility on dark and light desktops.
pub(in crate::app_ui) const DESKTOP_LYRICS_UNSUNG_SWATCHES: [([u8; 3], &str); 8] = [
    ([245, 245, 250], "Crisp White"),
    ([210, 214, 224], "Silver"),
    ([255, 244, 224], "Warm Cream"),
    ([214, 236, 255], "Ice Blue"),
    ([255, 222, 232], "Blush"),
    ([216, 248, 232], "Mint Mist"),
    ([232, 222, 255], "Lavender"),
    ([255, 232, 184], "Champagne"),
];

pub(in crate::app_ui) fn default_custom_bg_color() -> [u8; 3] {
    [28, 74, 142]
}

pub(in crate::app_ui) fn default_custom_bg_gradient_end_color() -> [u8; 3] {
    crate::custom_bg::DEFAULT_SOLID_GRADIENT_END_RGB
}

pub(in crate::app_ui) fn default_custom_bg_gradient_angle_deg() -> f32 {
    crate::custom_bg::DEFAULT_SOLID_GRADIENT_ANGLE_DEG
}

pub(in crate::app_ui) fn default_custom_bg_dim() -> f32 {
    0.36
}

pub(in crate::app_ui) fn default_custom_bg_blur() -> f32 {
    0.0
}

pub(in crate::app_ui) fn default_tagged_emphasis_fx() -> LyricsEmphasisEffectConfig {
    LyricsEmphasisEffectConfig::all_on()
}

pub(in crate::app_ui) fn default_auto_emphasis_fx() -> LyricsEmphasisEffectConfig {
    LyricsEmphasisEffectConfig::glow_only()
}

pub(in crate::app_ui) fn default_am_exclusive_hardware_buffer_ms() -> u32 {
    crate::am_exclusive::DEFAULT_HARDWARE_BUFFER_MS
}

pub(in crate::app_ui) fn default_desktop_lyrics_font_size() -> f32 {
    crate::desktop_lyrics::FONT_SIZE_DEFAULT
}

pub(in crate::app_ui) fn default_desktop_lyrics_opacity() -> f32 {
    crate::desktop_lyrics::OPACITY_DEFAULT
}

pub(in crate::app_ui) fn default_desktop_lyrics_glow_intensity() -> f32 {
    crate::desktop_lyrics::GLOW_INTENSITY_DEFAULT
}

pub(in crate::app_ui) fn default_desktop_lyrics_font_weight() -> u16 {
    crate::desktop_lyrics::FONT_WEIGHT_DEFAULT
}

/// Modifier bitflags matching Win32 `RegisterHotKey` (`MOD_ALT`, `MOD_CONTROL`, `MOD_SHIFT`, `MOD_WIN`).
pub const HOTKEY_MOD_ALT: u32 = 0x0001;
pub const HOTKEY_MOD_CONTROL: u32 = 0x0002;
pub const HOTKEY_MOD_SHIFT: u32 = 0x0004;
pub const HOTKEY_MOD_WIN: u32 = 0x0008;

/// Target transport action slot for system-wide Win32 global media hotkeys (`WM_HOTKEY`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GlobalHotkeySlot {
    PlayPause,
    NextTrack,
    PrevTrack,
}

impl GlobalHotkeySlot {
    pub const ALL: [Self; 3] = [Self::PlayPause, Self::NextTrack, Self::PrevTrack];

    #[inline]
    pub const fn win32_id(self) -> i32 {
        match self {
            Self::PlayPause => 1001,
            Self::NextTrack => 1002,
            Self::PrevTrack => 1003,
        }
    }

    #[inline]
    pub const fn from_win32_id(id: i32) -> Option<Self> {
        match id {
            1001 => Some(Self::PlayPause),
            1002 => Some(Self::NextTrack),
            1003 => Some(Self::PrevTrack),
            _ => None,
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::PlayPause => 0,
            Self::NextTrack => 1,
            Self::PrevTrack => 2,
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "播放 / 暂停",
            Self::NextTrack => "下一首",
            Self::PrevTrack => "上一首",
        }
    }
}

/// Customizable Win32 system-wide hotkey binding (`vk == 0` disables that single slot).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct GlobalHotkeyBinding {
    /// Bitmask of `HOTKEY_MOD_ALT | HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT | HOTKEY_MOD_WIN`.
    pub modifiers: u32,
    /// Win32 Virtual-Key code (`VK_*`), or `0` when unbound.
    pub vk: u16,
}

impl GlobalHotkeyBinding {
    #[inline]
    pub const fn new(modifiers: u32, vk: u16) -> Self {
        Self {
            modifiers: modifiers
                & (HOTKEY_MOD_ALT | HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT | HOTKEY_MOD_WIN),
            vk,
        }
    }

    #[inline]
    pub const fn unbound() -> Self {
        Self {
            modifiers: 0,
            vk: 0,
        }
    }

    #[inline]
    pub const fn default_play_pause() -> Self {
        Self::new(HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, b'P' as u16)
    }

    #[inline]
    pub const fn default_next_track() -> Self {
        // VK_RIGHT = 0x27
        Self::new(HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, 0x27)
    }

    #[inline]
    pub const fn default_prev_track() -> Self {
        // VK_LEFT = 0x25
        Self::new(HOTKEY_MOD_CONTROL | HOTKEY_MOD_ALT, 0x25)
    }

    #[inline]
    pub const fn is_bound(self) -> bool {
        self.vk != 0
    }

    #[inline]
    pub const fn is_modifier_vk(vk: u16) -> bool {
        matches!(
            vk,
            0x10..=0x12 // VK_SHIFT, VK_CONTROL, VK_MENU
                | 0x14 // VK_CAPITAL
                | 0x5B..=0x5C // VK_LWIN, VK_RWIN
                | 0xA0..=0xA5 // VK_LSHIFT..VK_RMENU
        )
    }

    /// Returns `true` if `(modifiers, vk)` is a safe global hotkey combination (requires at least
    /// one modifier key unless `vk` is a function key `F1..=F24` or dedicated media key).
    pub const fn is_valid_capture(modifiers: u32, vk: u16) -> bool {
        let m = modifiers
            & (HOTKEY_MOD_ALT | HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT | HOTKEY_MOD_WIN);
        if vk == 0 || Self::is_modifier_vk(vk) || vk == 0x1B {
            return false;
        }
        let allow_bare = (vk >= 0x70 && vk <= 0x87) || (vk >= 0xAD && vk <= 0xB3);
        m != 0 || allow_bare
    }

    pub const fn from_capture(
        vk: u16,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> Option<Self> {
        let mut mods = 0u32;
        if ctrl {
            mods |= HOTKEY_MOD_CONTROL;
        }
        if alt {
            mods |= HOTKEY_MOD_ALT;
        }
        if shift {
            mods |= HOTKEY_MOD_SHIFT;
        }
        if win {
            mods |= HOTKEY_MOD_WIN;
        }
        if Self::is_valid_capture(mods, vk) {
            Some(Self::new(mods, vk))
        } else {
            None
        }
    }

    pub fn vk_label(vk: u16) -> String {
        match vk {
            0 => String::new(),
            0x30..=0x39 | 0x41..=0x5A => ((vk as u8) as char).to_string(),
            0x60..=0x69 => format!("Num{}", vk - 0x60),
            0x70..=0x87 => format!("F{}", vk - 0x6F),
            0x20 => "Space".to_string(),
            0x21 => "PgUp".to_string(),
            0x22 => "PgDn".to_string(),
            0x23 => "End".to_string(),
            0x24 => "Home".to_string(),
            0x25 => "←".to_string(),
            0x26 => "↑".to_string(),
            0x27 => "→".to_string(),
            0x28 => "↓".to_string(),
            0x2D => "Ins".to_string(),
            0x2E => "Del".to_string(),
            0x0D => "Enter".to_string(),
            0x09 => "Tab".to_string(),
            0xAD => "Vol Mute".to_string(),
            0xAE => "Vol Down".to_string(),
            0xAF => "Vol Up".to_string(),
            0xB0 => "Media Next".to_string(),
            0xB1 => "Media Prev".to_string(),
            0xB2 => "Media Stop".to_string(),
            0xB3 => "Media Play".to_string(),
            0xBA => ";".to_string(),
            0xBB => "=".to_string(),
            0xBC => ",".to_string(),
            0xBD => "-".to_string(),
            0xBE => ".".to_string(),
            0xBF => "/".to_string(),
            0xC0 => "`".to_string(),
            0xDB => "[".to_string(),
            0xDC => "\\".to_string(),
            0xDD => "]".to_string(),
            0xDE => "'".to_string(),
            _ => format!("VK_{vk:02X}"),
        }
    }

    pub fn display_label(self) -> String {
        if self.vk == 0 {
            return "未设置".to_string();
        }
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if (self.modifiers & HOTKEY_MOD_CONTROL) != 0 {
            parts.push("Ctrl".to_string());
        }
        if (self.modifiers & HOTKEY_MOD_ALT) != 0 {
            parts.push("Alt".to_string());
        }
        if (self.modifiers & HOTKEY_MOD_SHIFT) != 0 {
            parts.push("Shift".to_string());
        }
        if (self.modifiers & HOTKEY_MOD_WIN) != 0 {
            parts.push("Win".to_string());
        }
        parts.push(Self::vk_label(self.vk));
        parts.join(" + ")
    }
}

pub(in crate::app_ui) fn default_global_hotkey_play_pause() -> GlobalHotkeyBinding {
    GlobalHotkeyBinding::default_play_pause()
}

pub(in crate::app_ui) fn default_global_hotkey_next() -> GlobalHotkeyBinding {
    GlobalHotkeyBinding::default_next_track()
}

pub(in crate::app_ui) fn default_global_hotkey_prev() -> GlobalHotkeyBinding {
    GlobalHotkeyBinding::default_prev_track()
}

pub(in crate::app_ui) const CUSTOM_BG_SWATCHES: [([u8; 3], &str); 8] = [
    ([28, 74, 142], "深海蓝宝"),
    ([76, 48, 136], "星云靛紫"),
    ([128, 30, 62], "深红酒韵"),
    ([22, 102, 86], "松林苍翠"),
    ([22, 92, 122], "深海青岚"),
    ([126, 72, 34], "暖木焦糖"),
    ([104, 42, 92], "玫瑰梅紫"),
    ([54, 58, 68], "深空石墨"),
];

pub const TOP_BAR_GUARD_H: f32 = 58.0;
pub const MAIN_CONTENT_TOP_Y: f32 = 62.0;
pub const AM_LIBRARY_ARTISTS_PATH: &str =
    "v1/me/library/artists?limit=100&include=catalog&l=zh-Hans-CN";

pub(crate) fn is_artist_media_kind(kind: &str) -> bool {
    matches!(
        kind,
        "artists"
            | "artist"
            | "library-artists"
            | "ne-artist"
            | "qq-artist"
            | "kg-artist"
            | "local-artist"
            | "subsonic-artist"
            | "bili-up"
            | "sp-artist"
    )
}

pub(crate) fn is_exportable_playlist_kind(kind: &str) -> bool {
    kind.contains("playlist")
        || matches!(
            kind,
            "ne-daily"
                | "qq-liked"
                | "kg-rank"
                | "kg-daily"
                | "sp-liked"
                | "bili-fav"
                | "bili-season"
                | "bili-series"
                | "bili-channel"
                | "bili-toview"
                | "bili-hires"
                | "local-folder"
                | "webdav-folder"
        )
}

pub(crate) fn compute_cover_launch_radius(
    from_radius: f32,
    target_size: f32,
    is_artist: bool,
    ease: f32,
) -> f32 {
    let target_rad = if is_artist {
        target_size.max(0.0) * 0.5
    } else {
        14.0
    };
    from_radius + (target_rad - from_radius) * ease.clamp(0.0, 1.0)
}

/// Action taken when the user clicks the main window close (`×`) button or presses Alt+F4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CloseWindowAction {
    #[default]
    Ask,
    MinimizeToTray,
    Exit,
}

/// Clarity / compression policy for the Lyrics page static cover & `lyrics_cover` motion art slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LyricsCoverClarityMode {
    #[default]
    Auto,
    Compressed,
    Uncompressed,
}

/// Returns `true` when the Lyrics page cover & `lyrics_cover` motion art should bypass standard
/// compression (1400px static hero decode / 1080p AVC motion tier).
pub fn should_disable_lyrics_cover_compression(
    mode: LyricsCoverClarityMode,
    phys_size: (u32, u32),
) -> bool {
    match mode {
        LyricsCoverClarityMode::Uncompressed => true,
        LyricsCoverClarityMode::Compressed => false,
        LyricsCoverClarityMode::Auto => phys_size.0 >= 2560 || phys_size.1 >= 1440,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, remote = "Self")]
pub struct AppSettings {
    pub storefront: String,
    pub storefront_customized: bool,
    pub user_token: String,
    pub token_cleared_by_user: bool,
    pub use_builtin_service: bool,
    #[serde(default = "default_true")]
    pub smtc_publish_enabled: bool,
    #[serde(default)]
    pub playback_backend: PlaybackBackend,
    #[serde(default = "default_true")]
    pub web_am_hide_window: bool,
    #[serde(default)]
    pub netease_cookie: String,
    #[serde(default)]
    pub netease_uid: u64,
    #[serde(default)]
    pub netease_nickname: String,
    #[serde(default)]
    pub netease_vip_label: String,
    #[serde(default)]
    pub netease_vip_level: i64,
    #[serde(default)]
    pub netease_is_vip: bool,
    #[serde(default)]
    pub netease_quality: NetEaseQuality,
    #[serde(default = "default_true")]
    pub netease_scrobble: bool,
    #[serde(default)]
    pub qq_cookie: String,
    #[serde(default)]
    pub qq_uin: String,
    #[serde(default)]
    pub qq_nickname: String,
    #[serde(default)]
    pub qq_quality: QQQuality,
    #[serde(default)]
    pub kugou_cookie: String,
    #[serde(default)]
    pub kugou_uid: u64,
    #[serde(default)]
    pub kugou_nickname: String,
    #[serde(default)]
    pub kugou_quality: KuGouQuality,
    #[serde(default)]
    pub kugou_dfid: String,
    #[serde(default)]
    pub kugou_mid: String,
    #[serde(default)]
    pub local_sources: Vec<LocalNasSource>,
    #[serde(default)]
    pub lyrics_library_dirs: Vec<String>,
    #[serde(default)]
    pub bili_cookie: String,
    #[serde(default)]
    pub bili_nickname: String,
    #[serde(default)]
    pub bili_uid: u64,
    #[serde(default)]
    pub bili_quality: BilibiliQuality,
    #[serde(default)]
    pub bili_cdn_pref: BilibiliCdnPref,
    #[serde(default)]
    pub bili_prefer_dolby: bool,
    #[serde(default = "default_true")]
    pub bili_report_history: bool,
    #[serde(default)]
    pub spotify_token: String,
    #[serde(default)]
    pub spotify_user_id: String,
    #[serde(default)]
    pub spotify_display_name: String,
    #[serde(default)]
    pub spotify_is_premium: bool,
    #[serde(default)]
    pub spotify_quality: SpotifyQuality,
    pub viz_fps_cap: FpsCap,
    #[serde(default = "default_custom_fps")]
    pub viz_custom_fps: u32,
    #[serde(default = "default_vsync_cap")]
    pub lyrics_fps_cap: FpsCap,
    #[serde(default = "default_custom_fps")]
    pub lyrics_custom_fps: u32,
    #[serde(default)]
    pub lyrics_limit_unfocused_fps: bool,
    pub viz_default_style: VizStyle,
    pub sidebar_collapsed: bool,
    pub window_corner_radius: f32,
    #[serde(default = "default_true")]
    pub liquid_glass_enabled: bool,
    /// Unified 3-way visual surface material (`LiquidGlass` / `FrostedGlass` / `Solid`).
    /// Synchronized cleanly with legacy `liquid_glass_enabled` & `reduce_transparency`.
    #[serde(default)]
    pub ui_surface_style: UiSurfaceStyle,
    /// User-configurable frosted glass fill opacity (`0.15..=0.95`, default `0.62`).
    #[serde(default = "default_frosted_glass_opacity")]
    pub frosted_glass_opacity: f32,
    /// User-configurable frosted glass backdrop resolution scale (`0.25..=1.00`, default `0.50`).
    #[serde(default = "default_frosted_glass_resolution")]
    pub frosted_glass_resolution: f32,
    /// Single-layer frosted glass border tone in Dark Mode (`false` = black, `true` = light/white).
    #[serde(default)]
    pub frosted_glass_border_light_in_dark: bool,
    /// Single-layer frosted glass border tone in Light Mode (`false` = dark slate, `true` = light/white).
    #[serde(default)]
    pub frosted_glass_border_light_in_light: bool,
    #[serde(default)]
    pub liquid_glass_v2_migrated: bool,
    /// One-time migration ensuring existing upgrades do not auto-enable the lyrics audio quality badge
    /// unless the user explicitly turns it on afterwards.
    #[serde(default)]
    pub lyrics_quality_badge_default_off_migrated: bool,
    #[serde(default)]
    pub liquid_glass_style: LiquidGlassStyle,
    #[serde(default = "default_liquid_glass_refraction")]
    pub liquid_glass_refraction: f32,
    #[serde(default = "default_liquid_glass_dispersion")]
    pub liquid_glass_dispersion: f32,
    #[serde(default = "default_true")]
    pub page_cache_enabled: bool,
    #[serde(default = "default_true")]
    pub lyrics_left_enlarged: bool,
    #[serde(default)]
    pub lyrics_center_axis: bool,
    #[serde(default = "default_true")]
    pub lyrics_latin_by_word: bool,
    #[serde(default)]
    pub lyrics_non_emphasis_effect: NonEmphasisLyricsEffect,
    #[serde(default)]
    pub lyrics_auto_emphasis: bool,
    /// Independent visual effects for explicitly tagged lyrics emphasis (default: glow + scale + float).
    #[serde(default = "default_tagged_emphasis_fx")]
    pub lyrics_tagged_emphasis_fx: LyricsEmphasisEffectConfig,
    /// Independent visual effects for auto-detected sustained emphasis.
    /// Defaults to glow-only for fresh configs / `lyrics_auto_emphasis == false`; legacy
    /// `settings_v2.json` files with `lyrics_auto_emphasis == true` and no `lyrics_auto_emphasis_fx`
    /// key migrate to `all_on()` to preserve pre-split behavior.
    #[serde(default = "default_auto_emphasis_fx")]
    pub lyrics_auto_emphasis_fx: LyricsEmphasisEffectConfig,
    #[serde(default = "default_true")]
    pub lyrics_latin_long_word_float: bool,
    #[serde(default)]
    pub lyrics_latin_letter_spacing: LyricsLatinLetterSpacing,
    #[serde(default)]
    pub lyrics_lift_distance: LyricsLiftDistance,
    #[serde(default = "default_true")]
    pub lyrics_frontier_wave: bool,
    #[serde(default = "default_true")]
    pub lyrics_cjk_wave_shear: bool,
    #[serde(default = "default_true")]
    pub lyrics_end_hold_glow: bool,
    #[serde(default)]
    pub lyrics_blur_downsample: bool,
    #[serde(default)]
    pub perf_policy: PerfPolicyConfig,
    #[serde(default = "default_true")]
    pub motion_artwork_enabled: bool,
    #[serde(default)]
    pub lyrics_cover_clarity: LyricsCoverClarityMode,
    #[serde(default = "default_true")]
    pub live_eq_icon_spectrum: bool,
    #[serde(default)]
    pub aggressive_memory_release: bool,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub lyrics_free_blur: bool,
    #[serde(default)]
    pub lyrics_aurora_pipeline: LyricsAuroraPipeline,
    /// 3-tier visual rendering optimization profile (`Lossless` / `Balanced` / `Eco`).
    /// Missing in legacy `settings_v2.json` files -> `VisualRenderTier::Eco`.
    #[serde(default)]
    pub visual_render_tier: d2d_renderer::VisualRenderTier,
    #[serde(default)]
    pub lyrics_immersive_mode: bool,
    /// Unified lyrics-page audio quality badge display & icon style configuration.
    #[serde(default)]
    pub lyrics_audio_quality_badge: d2d_renderer::AudioQualityBadgeConfig,
    #[serde(default = "default_true")]
    pub lyrics_auto_hide_trad_zh_translation: bool,
    #[serde(default = "default_true")]
    pub lyrics_show_translation: bool,
    #[serde(default = "default_true")]
    pub lyrics_show_romaji: bool,
    #[serde(default)]
    pub lyrics_font_style: d2d_renderer::LyricsFontStyle,
    #[serde(default)]
    pub lyrics_view_engine: crate::plugins::lyrics_canvas::LyricsViewEngine,
    #[serde(default)]
    pub language: AppLanguage,
    /// Application appearance mode (`Dark` / `Light` / `System`). Defaults to `Dark` for legacy compatibility.
    #[serde(default)]
    pub theme_mode: AppThemeMode,
    /// Custom global theme accent (`None` = Apple Red `#FA2D48`), kept synced with active palette.
    #[serde(default)]
    pub custom_accent_rgb: Option<[u8; 3]>,
    /// 4-slot customizable theme palette for Dark Mode (`accent`, `canvas`, `surface`, `text`).
    #[serde(default)]
    pub custom_theme_dark: CustomThemePalette,
    /// 4-slot customizable theme palette for Light Mode (`accent`, `canvas`, `surface`, `text`).
    #[serde(default)]
    pub custom_theme_light: CustomThemePalette,
    /// Custom Liquid Glass base tint (`None` = Auto neutral glass).
    #[serde(default)]
    pub liquid_glass_tint_rgb: Option<[u8; 3]>,
    /// Glaze opacity of `liquid_glass_tint_rgb` (`0.0..=0.55`, default `0.16`).
    #[serde(default = "default_liquid_glass_tint_alpha")]
    pub liquid_glass_tint_alpha: f32,
    #[serde(default = "default_playback_volume")]
    pub playback_volume: f64,
    pub hidden_sidebar_keys: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub playback_proxy_enabled: bool,
    #[serde(default)]
    pub playback_proxy_url: String,
    #[serde(default)]
    pub update_proxy_enabled: bool,
    #[serde(default)]
    pub update_proxy_url: String,
    #[serde(default)]
    pub auto_download_silent_install: bool,
    #[serde(default)]
    pub skipped_update_version: String,
    #[serde(default)]
    pub last_seen_version: String,
    /// When batch-importing a playlist into Apple Music, automatically download unmatched tracks
    /// from NetEase / QQ streams, decrypt `.ncm`, convert FLAC -> ALAC, and stage into AM Library.
    #[serde(default)]
    pub transfer_fallback_am_upload: bool,
    /// Action on clicking window `×` / `WM_CLOSE` (`Ask` opens first-run prompt modal).
    #[serde(default)]
    pub close_window_action: CloseWindowAction,
    /// Whether audio output dynamically follows Windows OS default render device.
    #[serde(default = "default_true")]
    pub follow_system_default_output: bool,
    /// Pinned WASAPI output device ID when `follow_system_default_output == false`.
    #[serde(default)]
    pub preferred_output_device_id: String,
    /// Last surfaced crash or hang diagnostic log mtime (Unix seconds) so startup banners fire once per incident.
    #[serde(default)]
    pub last_seen_diag_log_mtime: u64,
    /// Custom application canvas background mode (`Default` / `SolidColor` / `CustomMedia`).
    #[serde(default)]
    pub custom_bg_mode: CustomBgMode,
    /// Custom solid / gradient-start background RGB (`[r, g, b]`) used when `custom_bg_mode == SolidColor`.
    #[serde(default = "default_custom_bg_color")]
    pub custom_bg_color: [u8; 3],
    /// Enable angled linear gradient when `custom_bg_mode == SolidColor`.
    #[serde(default)]
    pub custom_bg_gradient_enabled: bool,
    /// Ending stop RGB (`[r, g, b]`) for linear gradient custom background.
    #[serde(default = "default_custom_bg_gradient_end_color")]
    pub custom_bg_gradient_end_color: [u8; 3],
    /// Optional middle stop RGB (`[r, g, b]`) at 50% along the linear gradient axis.
    #[serde(default)]
    pub custom_bg_gradient_mid_color: Option<[u8; 3]>,
    /// Linear gradient direction in degrees (`0.0..360.0`, default `135.0`).
    #[serde(default = "default_custom_bg_gradient_angle_deg")]
    pub custom_bg_gradient_angle_deg: f32,
    /// Local path to custom background image, vector SVG, animated GIF/WebP/SVG, or looping video.
    #[serde(default)]
    pub custom_bg_path: String,
    /// Custom background dimming scrim strength (`0.0..=0.85`) preserving foreground text readability.
    #[serde(default = "default_custom_bg_dim")]
    pub custom_bg_dim: f32,
    /// Custom background Gaussian softness blur radius (`0.0..=24.0` DIP).
    #[serde(default = "default_custom_bg_blur")]
    pub custom_bg_blur: f32,
    /// Active Kiai / chorus detector scheme (`Neural` embedded model vs `Heuristic` baseline).
    #[serde(default)]
    pub kiai_detector_mode: crate::audio_viz::KiaiDetectorMode,
    /// Neural chorus detector sensitivity preset (`Aggressive` vs `Conservative`).
    #[serde(default)]
    pub kiai_sensitivity: crate::audio_viz::ChorusSensitivity,
    /// Enable AudioLink derivative reactivity on OsuCircle full-stage rising triangles.
    #[serde(default = "default_true")]
    pub osu_tri_audiolink: bool,
    /// Enable embedded WASAPI Exclusive (SRC bypass) output for the Apple Music Native backend.
    #[serde(default)]
    pub am_exclusive_enabled: bool,
    /// Hardware buffer period in milliseconds (`1..=100`, default `20`) for Apple Music Exclusive output.
    #[serde(default = "default_am_exclusive_hardware_buffer_ms")]
    pub am_exclusive_hardware_buffer_ms: u32,
    /// Allow compatible resampling/format fallback when the hardware device rejects the exact stream format.
    #[serde(default)]
    pub am_exclusive_allow_resampling: bool,
    /// Bit-perfect lossless output for every backend played by the native player (local, NAS and
    /// online lossless tracks): integer PCM straight to a WASAPI exclusive stream (default OFF).
    #[serde(default)]
    pub local_bitperfect_enabled: bool,
    /// Enable system-wide global media hotkeys independent of Windows SMTC focus (default OFF).
    #[serde(default)]
    pub global_hotkeys_enabled: bool,
    /// System-wide global Play/Pause hotkey binding (default `Ctrl + Alt + P`).
    #[serde(default = "default_global_hotkey_play_pause")]
    pub global_hotkey_play_pause: GlobalHotkeyBinding,
    /// System-wide global Next Track hotkey binding (default `Ctrl + Alt + →`).
    #[serde(default = "default_global_hotkey_next")]
    pub global_hotkey_next: GlobalHotkeyBinding,
    /// System-wide global Previous Track hotkey binding (default `Ctrl + Alt + ←`).
    #[serde(default = "default_global_hotkey_prev")]
    pub global_hotkey_prev: GlobalHotkeyBinding,
    /// Enable independent always-on-top floating desktop lyrics overlay window.
    #[serde(default)]
    pub desktop_lyrics_enabled: bool,
    /// Lock desktop lyrics overlay in click-through (`WS_EX_TRANSPARENT`) mode.
    #[serde(default)]
    pub desktop_lyrics_locked: bool,
    /// Last persisted screen position `[x, y]` of the desktop lyrics overlay (`None` = default bottom-center).
    #[serde(default)]
    pub desktop_lyrics_pos: Option<[i32; 2]>,
    /// Desktop lyrics primary font size in DIPs (`18.0..=48.0`, default `28.0`).
    #[serde(default = "default_desktop_lyrics_font_size")]
    pub desktop_lyrics_font_size: f32,
    /// Desktop lyrics text opacity (`0.35..=1.0`, default `0.95`).
    #[serde(default = "default_desktop_lyrics_opacity")]
    pub desktop_lyrics_opacity: f32,
    /// Show translation line (when available) on desktop lyrics overlay (default `true`).
    #[serde(default = "default_true")]
    pub desktop_lyrics_show_translation: bool,
    /// Enable per-word/syllable vertical float lift animation on desktop lyrics (default `true`).
    #[serde(default = "default_true")]
    pub desktop_lyrics_float_enabled: bool,
    /// Enable soft radiant optical glow behind sung desktop lyrics (default `true`).
    #[serde(default = "default_true")]
    pub desktop_lyrics_glow_enabled: bool,
    /// Optical glow intensity (`0.0..=1.0`, default `0.65`).
    #[serde(default = "default_desktop_lyrics_glow_intensity")]
    pub desktop_lyrics_glow_intensity: f32,
    /// Enable multi-vocal / duet / background vocal rendering on desktop lyrics (default `true`).
    #[serde(default = "default_true")]
    pub desktop_lyrics_multi_vocal_enabled: bool,
    /// Compact single-line desktop lyrics mode (default `false` = dual-line).
    #[serde(default)]
    pub desktop_lyrics_single_line: bool,
    /// Horizontal alignment of desktop lyrics (`Left` / `Center` [default] / `Right`).
    #[serde(default)]
    pub desktop_lyrics_align: crate::desktop_lyrics::DesktopLyricsAlign,
    /// Font weight for primary desktop lyrics (`400` / `600` / `700`, default `700`).
    #[serde(default = "default_desktop_lyrics_font_weight")]
    pub desktop_lyrics_font_weight: u16,
    /// Optional custom RGB for sung desktop lyrics (`None` = follow global theme/backend accent).
    #[serde(default)]
    pub desktop_lyrics_sung_color: Option<[u8; 3]>,
    /// Optional custom RGB for unsung desktop lyrics (`None` = crisp white `[245, 245, 250]`).
    #[serde(default)]
    pub desktop_lyrics_unsung_color: Option<[u8; 3]>,
    /// Render crisp dark text outline & shadow for legibility on light/dark wallpapers (default `true`).
    #[serde(default = "default_true")]
    pub desktop_lyrics_outline_enabled: bool,
    /// Allow dragging onto the Windows taskbar and keep desktop lyrics layered above it (default `false`).
    #[serde(default)]
    pub desktop_lyrics_above_taskbar: bool,
    /// User-configured track download directory (empty = default `%USERPROFILE%\Music\AM-Light Downloads`).
    #[serde(default)]
    pub download_dir: String,
    /// Preferred audio quality for Custom Audio Sources (`128k` / `320k` / `flac` / `flac24bit`).
    #[serde(default)]
    pub custom_source_quality: crate::custom_sources::CustomSourceQuality,
    /// Active `.amtheme.json` v2 theme pack ID (`None` when using built-in/manual 4-slot colors).
    #[serde(default)]
    pub active_theme_pack_id: Option<String>,
    /// Display name of the active `.amtheme.json` v2 theme pack.
    #[serde(default)]
    pub active_theme_pack_name: Option<String>,
    /// Optional extended semantic color tokens supplied by a `.amtheme.json` v2 pack for Dark Mode.
    #[serde(default)]
    pub custom_theme_extended_dark: crate::theme::ExtendedThemeTokens,
    /// Optional extended semantic color tokens supplied by a `.amtheme.json` v2 pack for Light Mode.
    #[serde(default)]
    pub custom_theme_extended_light: crate::theme::ExtendedThemeTokens,
    /// Optional Solid-surface card RGB override supplied by a `.amtheme.json` v2 pack.
    #[serde(default)]
    pub custom_solid_card_rgb: Option<[u8; 3]>,
    /// Enable the local-only `127.0.0.1` companion HTTP/WebSocket gateway for OBS / widgets (default OFF).
    #[serde(default)]
    pub companion_gateway_enabled: bool,
    /// TCP port on `127.0.0.1` for the companion gateway (default `17890`).
    #[serde(default = "default_companion_port")]
    pub companion_gateway_port: u16,
    /// DPAPI-encrypted (base64) 256-bit Bearer token for the companion gateway.
    #[serde(default)]
    pub companion_gateway_token_enc: Option<String>,
}

impl serde::Serialize for AppSettings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AppSettings::serialize(self, serializer)
    }
}

impl<'de> serde::Deserialize<'de> for AppSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        let obj = val.as_object();
        let has_explicit_auto_fx =
            obj.is_some_and(|o| o.get("lyrics_auto_emphasis_fx").is_some_and(|v| !v.is_null()));
        let has_explicit_surface_style =
            obj.is_some_and(|o| o.get("ui_surface_style").is_some_and(|v| !v.is_null()));
        let mut s = AppSettings::deserialize(val).map_err(serde::de::Error::custom)?;
        if !has_explicit_auto_fx && s.lyrics_auto_emphasis {
            // Preserve legacy v0.3.0 behavior for existing users who already enabled
            // `lyrics_auto_emphasis: true` before the effect chips were split.
            s.lyrics_auto_emphasis_fx = LyricsEmphasisEffectConfig::all_on();
        }
        // Seamless migration between legacy (`liquid_glass_enabled`, `reduce_transparency`) and
        // unified 3-way `ui_surface_style` (`LiquidGlass` / `FrostedGlass` / `Solid`).
        if has_explicit_surface_style {
            s.set_surface_style(s.ui_surface_style);
        } else {
            let inferred = if s.reduce_transparency {
                UiSurfaceStyle::Solid
            } else if !s.liquid_glass_enabled {
                UiSurfaceStyle::FrostedGlass
            } else {
                UiSurfaceStyle::LiquidGlass
            };
            s.set_surface_style(inferred);
        }
        // Migrate legacy single-slot `custom_accent_rgb` into 4-slot palettes when palettes are empty.
        if let Some(acc) = s.custom_accent_rgb {
            if s.custom_theme_dark.accent_rgb.is_none() && s.custom_theme_light.accent_rgb.is_none()
            {
                s.custom_theme_dark.accent_rgb = Some(acc);
                s.custom_theme_light.accent_rgb = Some(acc);
            }
        }
        s.custom_bg_gradient_angle_deg = if s.custom_bg_gradient_angle_deg.is_finite() {
            s.custom_bg_gradient_angle_deg.rem_euclid(360.0)
        } else {
            default_custom_bg_gradient_angle_deg()
        };
        s.frosted_glass_opacity = clamp_frosted_glass_opacity(s.frosted_glass_opacity);
        s.frosted_glass_resolution = clamp_frosted_glass_resolution(s.frosted_glass_resolution);
        s.desktop_lyrics_font_size =
            crate::desktop_lyrics::clamp_font_size(s.desktop_lyrics_font_size);
        s.desktop_lyrics_opacity = crate::desktop_lyrics::clamp_opacity(s.desktop_lyrics_opacity);
        s.desktop_lyrics_glow_intensity =
            crate::desktop_lyrics::clamp_glow_intensity(s.desktop_lyrics_glow_intensity);
        s.desktop_lyrics_font_weight =
            crate::desktop_lyrics::clamp_font_weight(s.desktop_lyrics_font_weight);
        s.lyrics_font_style = s.lyrics_font_style.normalized();
        Ok(s)
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            storefront: "cn".to_string(),
            storefront_customized: false,
            user_token: String::new(),
            token_cleared_by_user: false,
            use_builtin_service: true,
            smtc_publish_enabled: true,
            playback_backend: PlaybackBackend::AppleMusicNative,
            web_am_hide_window: true,
            netease_cookie: String::new(),
            netease_uid: 0,
            netease_nickname: String::new(),
            netease_vip_label: String::new(),
            netease_vip_level: 0,
            netease_is_vip: false,
            netease_quality: NetEaseQuality::ExHigh,
            netease_scrobble: true,
            qq_cookie: String::new(),
            qq_uin: String::new(),
            qq_nickname: String::new(),
            qq_quality: QQQuality::Mp3_320,
            kugou_cookie: String::new(),
            kugou_uid: 0,
            kugou_nickname: String::new(),
            kugou_quality: KuGouQuality::Mp3_320,
            kugou_dfid: String::new(),
            kugou_mid: String::new(),
            local_sources: Vec::new(),
            lyrics_library_dirs: Vec::new(),
            bili_cookie: String::new(),
            bili_nickname: String::new(),
            bili_uid: 0,
            bili_quality: BilibiliQuality::High192k,
            bili_cdn_pref: BilibiliCdnPref::Auto,
            bili_prefer_dolby: false,
            bili_report_history: true,
            spotify_token: String::new(),
            spotify_user_id: String::new(),
            spotify_display_name: String::new(),
            spotify_is_premium: false,
            spotify_quality: SpotifyQuality::High256,
            viz_fps_cap: FpsCap::VSync,
            viz_custom_fps: 120,
            lyrics_fps_cap: FpsCap::VSync,
            lyrics_custom_fps: 120,
            lyrics_limit_unfocused_fps: false,
            viz_default_style: VizStyle::AudioInspector,
            sidebar_collapsed: false,
            window_corner_radius: 12.0,
            liquid_glass_enabled: true,
            ui_surface_style: UiSurfaceStyle::LiquidGlass,
            frosted_glass_opacity: default_frosted_glass_opacity(),
            frosted_glass_resolution: default_frosted_glass_resolution(),
            frosted_glass_border_light_in_dark: false,
            frosted_glass_border_light_in_light: false,
            liquid_glass_v2_migrated: true,
            lyrics_quality_badge_default_off_migrated: true,
            liquid_glass_style: LiquidGlassStyle::Auto,
            liquid_glass_refraction: default_liquid_glass_refraction(),
            liquid_glass_dispersion: default_liquid_glass_dispersion(),
            page_cache_enabled: true,
            lyrics_left_enlarged: true,
            lyrics_center_axis: false,
            lyrics_latin_by_word: true,
            lyrics_non_emphasis_effect: NonEmphasisLyricsEffect::None,
            lyrics_auto_emphasis: false,
            lyrics_tagged_emphasis_fx: default_tagged_emphasis_fx(),
            lyrics_auto_emphasis_fx: default_auto_emphasis_fx(),
            lyrics_latin_long_word_float: true,
            lyrics_latin_letter_spacing: LyricsLatinLetterSpacing::Compact,
            lyrics_lift_distance: LyricsLiftDistance::Large,
            lyrics_frontier_wave: true,
            lyrics_cjk_wave_shear: true,
            lyrics_end_hold_glow: true,
            lyrics_blur_downsample: false,
            perf_policy: PerfPolicyConfig::default(),
            motion_artwork_enabled: true,
            lyrics_cover_clarity: LyricsCoverClarityMode::Auto,
            live_eq_icon_spectrum: true,
            aggressive_memory_release: false,
            reduce_motion: false,
            reduce_transparency: false,
            lyrics_free_blur: false,
            lyrics_aurora_pipeline: LyricsAuroraPipeline::HighPrecision,
            visual_render_tier: d2d_renderer::VisualRenderTier::Eco,
            lyrics_immersive_mode: false,
            lyrics_audio_quality_badge: d2d_renderer::AudioQualityBadgeConfig::default(),
            lyrics_auto_hide_trad_zh_translation: true,
            lyrics_show_translation: true,
            lyrics_show_romaji: true,
            lyrics_font_style: d2d_renderer::LyricsFontStyle::default(),
            lyrics_view_engine: crate::plugins::lyrics_canvas::LyricsViewEngine::Builtin,
            language: AppLanguage::Auto,
            theme_mode: AppThemeMode::Dark,
            custom_accent_rgb: None,
            custom_theme_dark: CustomThemePalette::default(),
            custom_theme_light: CustomThemePalette::default(),
            liquid_glass_tint_rgb: None,
            liquid_glass_tint_alpha: default_liquid_glass_tint_alpha(),
            playback_volume: default_playback_volume(),
            hidden_sidebar_keys: Vec::new(),
            auto_check_updates: true,
            playback_proxy_enabled: false,
            playback_proxy_url: String::new(),
            update_proxy_enabled: false,
            update_proxy_url: String::new(),
            auto_download_silent_install: false,
            skipped_update_version: String::new(),
            last_seen_version: String::new(),
            transfer_fallback_am_upload: false,
            close_window_action: CloseWindowAction::Ask,
            follow_system_default_output: true,
            preferred_output_device_id: String::new(),
            last_seen_diag_log_mtime: 0,
            custom_bg_mode: CustomBgMode::Default,
            custom_bg_color: default_custom_bg_color(),
            custom_bg_gradient_enabled: false,
            custom_bg_gradient_end_color: default_custom_bg_gradient_end_color(),
            custom_bg_gradient_mid_color: None,
            custom_bg_gradient_angle_deg: default_custom_bg_gradient_angle_deg(),
            custom_bg_path: String::new(),
            custom_bg_dim: default_custom_bg_dim(),
            custom_bg_blur: default_custom_bg_blur(),
            kiai_detector_mode: crate::audio_viz::KiaiDetectorMode::Neural,
            kiai_sensitivity: crate::audio_viz::ChorusSensitivity::Aggressive,
            osu_tri_audiolink: true,
            am_exclusive_enabled: false,
            am_exclusive_hardware_buffer_ms: default_am_exclusive_hardware_buffer_ms(),
            am_exclusive_allow_resampling: false,
            local_bitperfect_enabled: false,
            global_hotkeys_enabled: false,
            global_hotkey_play_pause: default_global_hotkey_play_pause(),
            global_hotkey_next: default_global_hotkey_next(),
            global_hotkey_prev: default_global_hotkey_prev(),
            desktop_lyrics_enabled: false,
            desktop_lyrics_locked: false,
            desktop_lyrics_pos: None,
            desktop_lyrics_font_size: default_desktop_lyrics_font_size(),
            desktop_lyrics_opacity: default_desktop_lyrics_opacity(),
            desktop_lyrics_show_translation: true,
            desktop_lyrics_float_enabled: true,
            desktop_lyrics_glow_enabled: true,
            desktop_lyrics_glow_intensity: default_desktop_lyrics_glow_intensity(),
            desktop_lyrics_multi_vocal_enabled: true,
            desktop_lyrics_single_line: false,
            desktop_lyrics_align: crate::desktop_lyrics::DesktopLyricsAlign::Center,
            desktop_lyrics_font_weight: default_desktop_lyrics_font_weight(),
            desktop_lyrics_sung_color: None,
            desktop_lyrics_unsung_color: None,
            desktop_lyrics_outline_enabled: true,
            desktop_lyrics_above_taskbar: false,
            download_dir: String::new(),
            custom_source_quality: crate::custom_sources::CustomSourceQuality::K320,
            active_theme_pack_id: None,
            active_theme_pack_name: None,
            custom_theme_extended_dark: crate::theme::ExtendedThemeTokens::default(),
            custom_theme_extended_light: crate::theme::ExtendedThemeTokens::default(),
            custom_solid_card_rgb: None,
            companion_gateway_enabled: false,
            companion_gateway_port: default_companion_port(),
            companion_gateway_token_enc: None,
        }
    }
}

impl AppSettings {
    /// Atomically updates `ui_surface_style` and synchronizes legacy `liquid_glass_enabled` &
    /// `reduce_transparency` fields so old readers and `settings_v2.json` stay consistent.
    #[inline]
    pub fn set_surface_style(&mut self, style: UiSurfaceStyle) {
        self.ui_surface_style = style;
        match style {
            UiSurfaceStyle::LiquidGlass => {
                self.liquid_glass_enabled = true;
                self.reduce_transparency = false;
            }
            UiSurfaceStyle::FrostedGlass => {
                self.liquid_glass_enabled = false;
                self.reduce_transparency = false;
            }
            UiSurfaceStyle::Solid => {
                self.liquid_glass_enabled = false;
                self.reduce_transparency = true;
            }
        }
    }

    /// Resolves the active 3-way [`UiSurfaceStyle`], gracefully honoring direct legacy mutations
    /// of `reduce_transparency` or `liquid_glass_enabled` in existing tests.
    #[inline]
    pub fn effective_surface_style(&self) -> UiSurfaceStyle {
        if self.reduce_transparency {
            UiSurfaceStyle::Solid
        } else if self.ui_surface_style == UiSurfaceStyle::Solid {
            if self.liquid_glass_enabled {
                UiSurfaceStyle::LiquidGlass
            } else {
                UiSurfaceStyle::FrostedGlass
            }
        } else if !self.liquid_glass_enabled {
            UiSurfaceStyle::FrostedGlass
        } else {
            self.ui_surface_style
        }
    }

    #[inline]
    pub fn theme_palette(&self, is_light: bool) -> &CustomThemePalette {
        if is_light {
            &self.custom_theme_light
        } else {
            &self.custom_theme_dark
        }
    }

    #[inline]
    pub fn theme_palette_mut(&mut self, is_light: bool) -> &mut CustomThemePalette {
        if is_light {
            &mut self.custom_theme_light
        } else {
            &mut self.custom_theme_dark
        }
    }

    /// Synchronizes all 4 custom theme slots (Dark & Light) and any active `.amtheme.json` v2
    /// extended overrides into global atomic `Theme` tokens.
    #[inline]
    pub fn sync_theme_globals(&self) {
        let mut dark = self.custom_theme_dark;
        let mut light = self.custom_theme_light;
        if dark.accent_rgb.is_none() && light.accent_rgb.is_none() {
            if let Some(acc) = self.custom_accent_rgb {
                dark.accent_rgb = Some(acc);
                light.accent_rgb = Some(acc);
            }
        }
        if self.active_theme_pack_id.is_some() {
            Theme::apply_custom_palettes_exact(&dark, &light);
        } else {
            Theme::apply_custom_palettes(&dark, &light);
        }
        let solid_card = if self.effective_surface_style() == UiSurfaceStyle::Solid {
            self.custom_solid_card_rgb
        } else {
            None
        };
        Theme::apply_extended_theme_tokens(
            &self.custom_theme_extended_dark,
            &self.custom_theme_extended_light,
            solid_card,
        );
    }

    /// Clears active `.amtheme.json` v2 pack metadata and extended semantic overrides without
    /// altering the user's 4-slot palettes.
    pub fn clear_active_theme_pack_overrides(&mut self) {
        self.active_theme_pack_id = None;
        self.active_theme_pack_name = None;
        self.custom_theme_extended_dark = crate::theme::ExtendedThemeTokens::default();
        self.custom_theme_extended_light = crate::theme::ExtendedThemeTokens::default();
        self.custom_solid_card_rgb = None;
    }

    /// Validates and applies an `.amtheme.json` v2 dual-appearance theme pack, returning
    /// non-mutating WCAG 2.1 contrast hints while preserving exact author RGB values.
    pub fn apply_theme_pack_v2(
        &mut self,
        pack: &crate::plugins::theme_and_presets::AmThemePackV2,
    ) -> Result<Vec<crate::plugins::theme_and_presets::ContrastHint>, String> {
        crate::plugins::theme_and_presets::apply_theme_pack_v2(self, pack)
    }

    /// Exports current appearance settings into a validated `.amtheme.json` v2 pack.
    pub fn export_theme_pack_v2(
        &self,
        meta: crate::plugins::theme_and_presets::ThemePackMeta,
    ) -> crate::plugins::theme_and_presets::AmThemePackV2 {
        crate::plugins::theme_and_presets::export_theme_pack_v2(self, meta)
    }

    /// Validates and applies an `.amlyrics.json` preset (resolving custom fonts via DirectWrite).
    pub fn apply_lyrics_preset(
        &mut self,
        preset: &crate::plugins::theme_and_presets::AmLyricsPreset,
        preset_dir: Option<&std::path::Path>,
    ) -> Result<crate::plugins::theme_and_presets::LyricsPresetApplyOutcome, String> {
        crate::plugins::theme_and_presets::apply_lyrics_preset(self, preset, preset_dir)
    }

    /// Exports current main and desktop lyrics settings into an `.amlyrics.json` preset.
    pub fn export_lyrics_preset(
        &self,
        meta: crate::plugins::theme_and_presets::LyricsPresetMeta,
    ) -> crate::plugins::theme_and_presets::AmLyricsPreset {
        crate::plugins::theme_and_presets::export_lyrics_preset(self, meta)
    }

    #[inline]
    pub fn global_hotkey_for(&self, slot: GlobalHotkeySlot) -> GlobalHotkeyBinding {
        match slot {
            GlobalHotkeySlot::PlayPause => self.global_hotkey_play_pause,
            GlobalHotkeySlot::NextTrack => self.global_hotkey_next,
            GlobalHotkeySlot::PrevTrack => self.global_hotkey_prev,
        }
    }

    #[inline]
    pub fn set_global_hotkey_for(
        &mut self,
        slot: GlobalHotkeySlot,
        binding: GlobalHotkeyBinding,
    ) {
        match slot {
            GlobalHotkeySlot::PlayPause => self.global_hotkey_play_pause = binding,
            GlobalHotkeySlot::NextTrack => self.global_hotkey_next = binding,
            GlobalHotkeySlot::PrevTrack => self.global_hotkey_prev = binding,
        }
    }

    #[inline]
    pub fn all_global_hotkeys(&self) -> [GlobalHotkeyBinding; 3] {
        [
            self.global_hotkey_play_pause,
            self.global_hotkey_next,
            self.global_hotkey_prev,
        ]
    }
}

impl AppSettings {
    pub fn config_paths() -> Vec<PathBuf> {
        crate::paths::settings_v2_paths(true)
    }

    pub(in crate::app_ui) fn write_file_atomically_ex(
        path: &PathBuf,
        content: &str,
        durable_sync: bool,
    ) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_name = format!("settings_v2.{}.{seq}.tmp", std::process::id());
        let tmp_path = path.with_file_name(tmp_name);
        let wrote_tmp = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(content.as_bytes())?;
            if durable_sync {
                f.sync_all()?;
            }
            Ok(())
        })();
        if wrote_tmp.is_ok() {
            if fs::rename(&tmp_path, path).is_ok() {
                return;
            }
            // Retry once briefly if antivirus/indexer briefly holds the target handle on Windows
            std::thread::sleep(std::time::Duration::from_millis(18));
            if fs::rename(&tmp_path, path).is_ok() {
                return;
            }
        }
        let _ = fs::remove_file(&tmp_path);
        if fs::write(path, content).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(24));
            let _ = fs::write(path, content);
        }
    }

    pub(in crate::app_ui) fn load_from_paths_raw(paths: &[PathBuf]) -> Option<Self> {
        let mut parsed_list: Vec<(std::time::SystemTime, Self)> = Vec::new();
        for p in paths {
            if let Ok(txt) = fs::read_to_string(p) {
                if let Ok(mut s) = serde_json::from_str::<Self>(&txt) {
                    s.user_token = am_api::normalize_user_token(&s.user_token);
                    s.perf_policy.sanitize();
                    if !s.netease_cookie.trim().is_empty() {
                        let norm_ne = netease_api::normalize_netease_cookie(&s.netease_cookie);
                        if netease_api::has_music_u_cookie(&norm_ne) {
                            s.netease_cookie = norm_ne;
                        }
                    }
                    let mtime = fs::metadata(p)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    parsed_list.push((mtime, s));
                }
            }
        }
        if parsed_list.is_empty() {
            return None;
        }
        // Prefer the most recently modified valid settings file, while recovering missing
        // credentials from any mirror copy (APPDATA <-> LOCALAPPDATA) if one write was interrupted!
        parsed_list.sort_by(|a, b| b.0.cmp(&a.0));
        let mut primary = parsed_list.remove(0).1;
        for (_, other) in parsed_list {
            if primary.user_token.is_empty()
                && !primary.token_cleared_by_user
                && !other.user_token.is_empty()
            {
                primary.user_token = other.user_token;
            }
            if !netease_api::has_music_u_cookie(&primary.netease_cookie)
                && netease_api::has_music_u_cookie(&other.netease_cookie)
            {
                primary.netease_cookie = other.netease_cookie;
                if primary.netease_uid == 0 {
                    primary.netease_uid = other.netease_uid;
                }
                if primary.netease_nickname.is_empty() {
                    primary.netease_nickname = other.netease_nickname;
                }
                if primary.netease_vip_label.is_empty() {
                    primary.netease_vip_label = other.netease_vip_label;
                    primary.netease_vip_level = other.netease_vip_level;
                    primary.netease_is_vip = other.netease_is_vip;
                }
            }
            if primary.qq_cookie.is_empty() && !other.qq_cookie.is_empty() {
                primary.qq_cookie = other.qq_cookie;
                if primary.qq_uin.is_empty() {
                    primary.qq_uin = other.qq_uin;
                }
                if primary.qq_nickname.is_empty() {
                    primary.qq_nickname = other.qq_nickname;
                }
            }
        }
        Some(primary)
    }

    pub fn load_from_paths(paths: &[PathBuf]) -> Option<Self> {
        let mut s = Self::load_from_paths_raw(paths)?;
        s.liquid_glass_refraction = if s.liquid_glass_refraction.is_finite() {
            s.liquid_glass_refraction.clamp(0.0, 1.8)
        } else {
            default_liquid_glass_refraction()
        };
        s.liquid_glass_dispersion = if s.liquid_glass_dispersion.is_finite() {
            s.liquid_glass_dispersion.clamp(0.0, 2.0)
        } else {
            default_liquid_glass_dispersion()
        };
        s.custom_bg_dim = if s.custom_bg_dim.is_finite() {
            s.custom_bg_dim.clamp(0.0, 0.85)
        } else {
            default_custom_bg_dim()
        };
        s.custom_bg_blur = if s.custom_bg_blur.is_finite() {
            s.custom_bg_blur.clamp(0.0, 24.0)
        } else {
            default_custom_bg_blur()
        };
        s.liquid_glass_tint_alpha = GlassUserTint::clamped_alpha(s.liquid_glass_tint_alpha);
        s.frosted_glass_opacity = clamp_frosted_glass_opacity(s.frosted_glass_opacity);
        s.frosted_glass_resolution = clamp_frosted_glass_resolution(s.frosted_glass_resolution);
        if !s.liquid_glass_v2_migrated {
            if s.ui_surface_style != UiSurfaceStyle::Solid {
                s.set_surface_style(UiSurfaceStyle::LiquidGlass);
            }
            s.liquid_glass_v2_migrated = true;
        }
        if !s.lyrics_quality_badge_default_off_migrated {
            s.lyrics_audio_quality_badge.enabled = false;
            s.lyrics_quality_badge_default_off_migrated = true;
        }
        Some(s)
    }

    pub fn save_to_paths(&self, paths: &[PathBuf]) {
        if let Ok(txt) = serde_json::to_string_pretty(self) {
            for (idx, p) in paths.iter().enumerate() {
                // Only `sync_all()` the primary settings file; secondary mirror stays atomic
                // (tmp + rename) without stalling the save path on a second NTFS flush.
                Self::write_file_atomically_ex(p, &txt, idx == 0);
            }
        }
    }

    /// Fast non-blocking startup loader: reads `settings_v2.json` immediately without scanning
    /// `%LOCALAPPDATA%\...\INetCache` on the UI thread (official client detection runs asynchronously).
    pub fn load_fast() -> Self {
        let mut s = Self::load_from_paths_raw(&Self::config_paths()).unwrap_or_default();
        s.window_corner_radius = s.window_corner_radius.clamp(0.0, 28.0);
        s.liquid_glass_refraction = if s.liquid_glass_refraction.is_finite() {
            s.liquid_glass_refraction.clamp(0.0, 1.8)
        } else {
            default_liquid_glass_refraction()
        };
        s.liquid_glass_dispersion = if s.liquid_glass_dispersion.is_finite() {
            s.liquid_glass_dispersion.clamp(0.0, 2.0)
        } else {
            default_liquid_glass_dispersion()
        };
        s.custom_bg_dim = if s.custom_bg_dim.is_finite() {
            s.custom_bg_dim.clamp(0.0, 0.85)
        } else {
            default_custom_bg_dim()
        };
        s.custom_bg_blur = if s.custom_bg_blur.is_finite() {
            s.custom_bg_blur.clamp(0.0, 24.0)
        } else {
            default_custom_bg_blur()
        };
        s.liquid_glass_tint_alpha = GlassUserTint::clamped_alpha(s.liquid_glass_tint_alpha);
        s.frosted_glass_opacity = clamp_frosted_glass_opacity(s.frosted_glass_opacity);
        s.frosted_glass_resolution = clamp_frosted_glass_resolution(s.frosted_glass_resolution);
        s.viz_custom_fps = s.viz_custom_fps.clamp(30, 360);
        s.lyrics_custom_fps = s.lyrics_custom_fps.clamp(30, 360);
        s.playback_volume = if s.playback_volume.is_finite() {
            s.playback_volume.clamp(0.0, 1.0)
        } else {
            default_playback_volume()
        };
        let mut dirty = false;
        if !s.liquid_glass_v2_migrated {
            if s.ui_surface_style != UiSurfaceStyle::Solid {
                s.set_surface_style(UiSurfaceStyle::LiquidGlass);
            }
            s.liquid_glass_v2_migrated = true;
            dirty = true;
        }
        if !s.lyrics_quality_badge_default_off_migrated {
            s.lyrics_audio_quality_badge.enabled = false;
            s.lyrics_quality_badge_default_off_migrated = true;
            dirty = true;
        }
        am_agent::set_active_storefront(&s.storefront);
        i18n::set_active_language(s.language);
        Theme::set_light_mode(s.theme_mode.resolve_is_light());
        s.sync_theme_globals();
        sync_backend_runtime_globals(&s);
        if dirty {
            s.save();
        }
        s
    }

    pub fn load_with_official() -> (Self, am_api::OfficialClientAccountInfo) {
        let mut s = Self::load_from_paths_raw(&Self::config_paths()).unwrap_or_default();
        s.window_corner_radius = s.window_corner_radius.clamp(0.0, 28.0);
        s.liquid_glass_refraction = if s.liquid_glass_refraction.is_finite() {
            s.liquid_glass_refraction.clamp(0.0, 1.8)
        } else {
            default_liquid_glass_refraction()
        };
        s.liquid_glass_dispersion = if s.liquid_glass_dispersion.is_finite() {
            s.liquid_glass_dispersion.clamp(0.0, 2.0)
        } else {
            default_liquid_glass_dispersion()
        };
        s.custom_bg_dim = if s.custom_bg_dim.is_finite() {
            s.custom_bg_dim.clamp(0.0, 0.85)
        } else {
            default_custom_bg_dim()
        };
        s.custom_bg_blur = if s.custom_bg_blur.is_finite() {
            s.custom_bg_blur.clamp(0.0, 24.0)
        } else {
            default_custom_bg_blur()
        };
        s.liquid_glass_tint_alpha = GlassUserTint::clamped_alpha(s.liquid_glass_tint_alpha);
        s.frosted_glass_opacity = clamp_frosted_glass_opacity(s.frosted_glass_opacity);
        s.frosted_glass_resolution = clamp_frosted_glass_resolution(s.frosted_glass_resolution);
        s.viz_custom_fps = s.viz_custom_fps.clamp(30, 360);
        s.lyrics_custom_fps = s.lyrics_custom_fps.clamp(30, 360);
        s.playback_volume = if s.playback_volume.is_finite() {
            s.playback_volume.clamp(0.0, 1.0)
        } else {
            default_playback_volume()
        };
        let official = am_api::detect_official_am_account();
        let mut dirty = false;

        // One-time migration for rebuilt iOS 26 optical Liquid Glass: enable by default on upgrade
        // while allowing users to toggle it off permanently afterwards.
        if !s.liquid_glass_v2_migrated {
            if s.ui_surface_style != UiSurfaceStyle::Solid {
                s.set_surface_style(UiSurfaceStyle::LiquidGlass);
            }
            s.liquid_glass_v2_migrated = true;
            dirty = true;
        }
        if !s.lyrics_quality_badge_default_off_migrated {
            s.lyrics_audio_quality_badge.enabled = false;
            s.lyrics_quality_badge_default_off_migrated = true;
            dirty = true;
        }

        // Auto-adopt official Apple Music desktop client's signed-in storefront when not manually overridden
        if !s.storefront_customized {
            if let Some(ref off_sf) = official.storefront {
                if !off_sf.is_empty() && s.storefront != *off_sf {
                    s.storefront = off_sf.clone();
                    dirty = true;
                }
            }
        }

        // Auto-import Media-User-Token & storefront from previous am-light installation if available
        if s.user_token.is_empty() && !s.token_cleared_by_user {
            let legacy = am_api::import_legacy_amlight_credentials();
            if let Some(tok) = legacy.user_token {
                if !tok.is_empty() {
                    s.user_token = tok;
                    dirty = true;
                }
            }
            if !s.storefront_customized && official.storefront.is_none() {
                if let Some(leg_sf) = legacy.storefront {
                    if !leg_sf.is_empty() && s.storefront != leg_sf {
                        s.storefront = leg_sf;
                        dirty = true;
                    }
                }
            }
        }

        am_agent::set_active_storefront(&s.storefront);
        i18n::set_active_language(s.language);
        Theme::set_light_mode(s.theme_mode.resolve_is_light());
        s.sync_theme_globals();
        sync_backend_runtime_globals(&s);
        if dirty {
            s.save();
        }
        (s, official)
    }

    pub fn load() -> Self {
        Self::load_with_official().0
    }

    pub fn save(&self) {
        am_agent::set_active_storefront(&self.storefront);
        i18n::set_active_language(self.language);
        sync_backend_runtime_globals(self);
        self.save_to_paths(&Self::config_paths());
    }
}

#[cfg(test)]
mod visual_render_tier_settings_tests {
    use super::*;

    #[test]
    fn legacy_settings_v2_json_defaults_visual_render_tier_to_eco() {
        // Legacy settings payload without `visual_render_tier` or emphasis-fx keys
        let legacy_json = r#"{
            "storefront": "cn",
            "liquid_glass_enabled": true,
            "lyrics_aurora_pipeline": "HighPrecision"
        }"#;
        let parsed: AppSettings =
            serde_json::from_str(legacy_json).expect("legacy settings_v2.json must deserialize");
        assert_eq!(parsed.visual_render_tier, crate::VisualRenderTier::Eco);
        assert_eq!(
            AppSettings::default().visual_render_tier,
            VisualRenderTier::Eco
        );
        assert_eq!(VisualRenderTier::default(), VisualRenderTier::Eco);
        assert_eq!(VisualRenderTier::Lossless.label_zh(), "高");
        assert_eq!(VisualRenderTier::Balanced.label_zh(), "中");
        assert_eq!(VisualRenderTier::Eco.label_zh(), "低");
        assert_eq!(
            parsed.lyrics_tagged_emphasis_fx,
            LyricsEmphasisEffectConfig::all_on()
        );
        assert_eq!(
            parsed.lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::glow_only()
        );
        assert!(!parsed.lyrics_auto_emphasis);
        assert_eq!(
            AppSettings::default().lyrics_tagged_emphasis_fx,
            LyricsEmphasisEffectConfig::all_on()
        );
        assert_eq!(
            AppSettings::default().lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::glow_only()
        );
    }

    #[test]
    fn legacy_settings_with_auto_emphasis_enabled_preserves_full_effects() {
        // Legacy v0.3.0 config had `lyrics_auto_emphasis: true` without `lyrics_auto_emphasis_fx`:
        // must migrate to `all_on()` (glow + scale + float_lift) so existing users keep prior motion.
        let legacy_enabled = r#"{
            "storefront": "cn",
            "lyrics_auto_emphasis": true
        }"#;
        let parsed: AppSettings =
            serde_json::from_str(legacy_enabled).expect("legacy enabled auto_emphasis must parse");
        assert!(parsed.lyrics_auto_emphasis);
        assert_eq!(
            parsed.lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::all_on()
        );
        assert_eq!(
            parsed.lyrics_tagged_emphasis_fx,
            LyricsEmphasisEffectConfig::all_on()
        );

        // Explicit user choice in new schema (`glow_only()` even with `lyrics_auto_emphasis: true`)
        // must NEVER be overwritten by legacy migration.
        let explicit_glow_only = r#"{
            "storefront": "cn",
            "lyrics_auto_emphasis": true,
            "lyrics_auto_emphasis_fx": { "glow": true, "scale": false, "float_lift": false }
        }"#;
        let parsed_explicit: AppSettings = serde_json::from_str(explicit_glow_only)
            .expect("explicit auto_emphasis_fx must parse");
        assert!(parsed_explicit.lyrics_auto_emphasis);
        assert_eq!(
            parsed_explicit.lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::glow_only()
        );

        // Legacy config with `lyrics_auto_emphasis: false` keeps default `glow_only()` for new opt-in.
        let legacy_disabled = r#"{
            "storefront": "cn",
            "lyrics_auto_emphasis": false
        }"#;
        let parsed_off: AppSettings =
            serde_json::from_str(legacy_disabled).expect("legacy disabled must parse");
        assert!(!parsed_off.lyrics_auto_emphasis);
        assert_eq!(
            parsed_off.lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::glow_only()
        );
    }

    #[test]
    fn app_settings_round_trips_all_three_visual_render_tiers() {
        let dir = std::env::temp_dir().join(format!(
            "amlight_tier_settings_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings_v2.json");

        for tier in crate::VisualRenderTier::all() {
            let mut s = AppSettings::default();
            s.visual_render_tier = tier;
            s.lyrics_tagged_emphasis_fx = LyricsEmphasisEffectConfig {
                glow: tier != VisualRenderTier::Eco,
                scale: true,
                float_lift: false,
            };
            s.lyrics_auto_emphasis_fx = LyricsEmphasisEffectConfig {
                glow: true,
                scale: tier == VisualRenderTier::Lossless,
                float_lift: tier == VisualRenderTier::Balanced,
            };

            let json = serde_json::to_string(&s).expect("serialize AppSettings");
            let from_str: AppSettings =
                serde_json::from_str(&json).expect("deserialize AppSettings");
            assert_eq!(from_str.visual_render_tier, tier);
            assert_eq!(
                from_str.lyrics_tagged_emphasis_fx,
                s.lyrics_tagged_emphasis_fx
            );
            assert_eq!(from_str.lyrics_auto_emphasis_fx, s.lyrics_auto_emphasis_fx);

            s.save_to_paths(&[file.clone()]);
            let from_disk = AppSettings::load_from_paths(&[file.clone()])
                .expect("load_from_paths must succeed");
            assert_eq!(from_disk.visual_render_tier, tier);
            assert_eq!(
                from_disk.lyrics_tagged_emphasis_fx,
                s.lyrics_tagged_emphasis_fx
            );
            assert_eq!(from_disk.lyrics_auto_emphasis_fx, s.lyrics_auto_emphasis_fx);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
