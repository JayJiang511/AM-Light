use super::*;

/// Unified 3-way visual surface material for floating controls, pills, sidebars, and popovers.
/// - [`Self::LiquidGlass`]: optical D3D11 HLSL refraction & chromatic dispersion shader.
/// - [`Self::FrostedGlass`]: shared half-res Gaussian-blurred frosted glass backdrop (zero heavy
///   refraction/dispersion, zero shadows), user-adjustable opacity, crisp dark outer rim border,
///   and uniform non-directional hover highlight.
/// - [`Self::Solid`]: opaque solid fill with identical crisp outer rim and hover border highlight,
///   zero backdrop capture, and zero Gaussian blur.
pub const DEFAULT_FROSTED_GLASS_OPACITY: f32 = 0.62;
pub const MIN_FROSTED_GLASS_OPACITY: f32 = 0.15;
pub const MAX_FROSTED_GLASS_OPACITY: f32 = 0.95;

/// User-adjustable frosted glass backdrop resolution scale (`0.25..=1.00`, default `0.50`).
pub const DEFAULT_FROSTED_GLASS_RESOLUTION: f32 = 0.50;
pub const MIN_FROSTED_GLASS_RESOLUTION: f32 = 0.25;
pub const MAX_FROSTED_GLASS_RESOLUTION: f32 = 1.00;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QualityIconStyle {
    #[default]
    Wave,
    Badge,
    Diamond,
    Minimal,
}

impl QualityIconStyle {
    pub const ALL: [Self; 4] = [Self::Wave, Self::Badge, Self::Diamond, Self::Minimal];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wave => "波浪",
            Self::Badge => "徽章",
            Self::Diamond => "菱形",
            Self::Minimal => "极简",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioQualityTier {
    Standard,
    DolbyAtmos,
    Lossless,
    HiResLossless,
}

fn default_badge_true() -> bool {
    true
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QualityBadgeFillColor {
    #[default]
    Auto,
    White,
    Gold,
    Accent,
    Cyan,
    Dark,
}

impl QualityBadgeFillColor {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::White,
        Self::Gold,
        Self::Accent,
        Self::Cyan,
        Self::Dark,
    ];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::White => "纯白",
            Self::Gold => "金色",
            Self::Accent => "主题色",
            Self::Cyan => "冰蓝",
            Self::Dark => "暗色",
        }
    }

    #[inline]
    pub fn swatch_color(self) -> Color {
        match self {
            Self::Auto => Color::rgb(225, 228, 236),
            Self::White => Color::rgb(255, 255, 255),
            Self::Gold => Color::rgb(245, 222, 147),
            Self::Accent => Theme::accent(),
            Self::Cyan => Color::rgb(100, 210, 255),
            Self::Dark => Color::rgb(26, 28, 36),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AudioQualityBadgeConfig {
    pub enabled: bool,
    #[serde(default = "default_badge_true")]
    pub show_icon: bool,
    pub show_codec: bool,
    pub show_spec: bool,
    pub show_bitrate: bool,
    pub lossless_icon_style: QualityIconStyle,
    pub hires_icon_style: QualityIconStyle,
    #[serde(default = "default_badge_true")]
    pub hires_icon_gold: bool,
    /// Whether to draw an outer pill border around the badge (default `false`: borderless).
    #[serde(default)]
    pub show_border: bool,
    /// Translucent pill fill opacity percentage (`0..=80`, default `0`: clean borderless text/icon).
    #[serde(default)]
    pub fill_opacity_pct: u8,
    /// Tint color for the optional border and translucent fill.
    #[serde(default)]
    pub fill_color: QualityBadgeFillColor,
}

impl Default for AudioQualityBadgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            show_icon: true,
            show_codec: true,
            show_spec: true,
            show_bitrate: true,
            lossless_icon_style: QualityIconStyle::Wave,
            hires_icon_style: QualityIconStyle::Wave,
            hires_icon_gold: true,
            show_border: false,
            fill_opacity_pct: 0,
            fill_color: QualityBadgeFillColor::Auto,
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum UiSurfaceStyle {
    #[default]
    LiquidGlass,
    FrostedGlass,
    Solid,
}

impl UiSurfaceStyle {
    pub const ALL: [Self; 3] = [Self::LiquidGlass, Self::FrostedGlass, Self::Solid];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LiquidGlass => "液态玻璃",
            Self::FrostedGlass => "毛玻璃",
            Self::Solid => "Solid",
        }
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::LiquidGlass => 0,
            Self::FrostedGlass => 1,
            Self::Solid => 2,
        }
    }

    #[inline]
    pub const fn uses_live_backdrop(self) -> bool {
        !matches!(self, Self::Solid)
    }

    #[inline]
    pub const fn uses_liquid_refraction(self) -> bool {
        matches!(self, Self::LiquidGlass)
    }
}

/// Three-tier optical letter-spacing presets for English / Latin synced lyrics.
/// Applies ONLY to non-CJK Latin character runs (CJK / Han / Kana / Hangul stay at `0.0` DIP).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum LyricsLatinLetterSpacing {
    /// Standard DirectWrite metrics (`0.0 DIP`).
    Standard,
    /// Compact Apple Music optical tracking (default: `-0.032 * font_size` clamped to `-1.35..-0.95` DIP, word spaces `-0.30` DIP).
    #[default]
    Compact,
    /// Tighter editorial display tracking (`-0.052 * font_size` clamped to `-2.20..-1.65` DIP, word spaces `-0.45` DIP).
    Tighter,
}

impl LyricsLatinLetterSpacing {
    #[inline]
    pub const fn all() -> [Self; 3] {
        [Self::Standard, Self::Compact, Self::Tighter]
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Standard => 0,
            Self::Compact => 1,
            Self::Tighter => 2,
        }
    }
}

/// Minimum allowed lyrics font scale multiplier (`75%`).
pub const LYRICS_FONT_SCALE_MIN: f32 = 0.75;
/// Maximum allowed lyrics font scale multiplier (`150%`).
pub const LYRICS_FONT_SCALE_MAX: f32 = 1.50;
/// Default lyrics font scale multiplier (`100%`).
pub const LYRICS_FONT_SCALE_DEFAULT: f32 = 1.0;
/// Maximum permitted size for an imported custom lyrics font file (`40 MiB`).
pub const MAX_CUSTOM_FONT_BYTES: u64 = 40 * 1024 * 1024;

/// Selectable font weight presets for the Lyrics page.
/// Defaults to [`Self::Bold`] (`700`) which matches the built-in Inter Bold + CJK Medium look 1:1.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum LyricsFontWeightPreset {
    Light,
    Regular,
    Medium,
    SemiBold,
    #[default]
    Bold,
    ExtraBold,
}

impl LyricsFontWeightPreset {
    pub const ALL: [Self; 6] = [
        Self::Light,
        Self::Regular,
        Self::Medium,
        Self::SemiBold,
        Self::Bold,
        Self::ExtraBold,
    ];

    #[inline]
    pub const fn all() -> [Self; 6] {
        Self::ALL
    }

    #[inline]
    pub const fn as_u16(self) -> u16 {
        match self {
            Self::Light => 300,
            Self::Regular => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
            Self::Bold => 700,
            Self::ExtraBold => 800,
        }
    }

    /// Snaps any numeric OpenType weight (`100..=950`) to the nearest supported preset.
    #[inline]
    pub const fn from_u16(weight: u16) -> Self {
        match weight {
            0..=349 => Self::Light,
            350..=449 => Self::Regular,
            450..=549 => Self::Medium,
            550..=649 => Self::SemiBold,
            650..=749 => Self::Bold,
            _ => Self::ExtraBold,
        }
    }

    #[inline]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Light => "细体",
            Self::Regular => "常规",
            Self::Medium => "中等",
            Self::SemiBold => "半粗",
            Self::Bold => "粗体",
            Self::ExtraBold => "特粗",
        }
    }

    #[inline]
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Regular => "Regular",
            Self::Medium => "Medium",
            Self::SemiBold => "SemiBold",
            Self::Bold => "Bold",
            Self::ExtraBold => "ExtraBold",
        }
    }

    /// Monotonic CJK fallback weight paired with this preset.
    /// At the default [`Self::Bold`] (`700`), resolves to [`LYRICS_CJK_FONT_WEIGHT`] (`500`)
    /// so default Apple Music CJK lyric proportions remain unchanged.
    #[inline]
    pub const fn cjk_weight(self) -> u16 {
        match self {
            Self::Light => 300,
            Self::Regular => 400,
            Self::Medium => 450,
            Self::SemiBold => 500,
            Self::Bold => LYRICS_CJK_FONT_WEIGHT,
            Self::ExtraBold => 700,
        }
    }

    /// Computes a restrained, monotonic secondary/translation line weight relative to `base_weight`.
    #[inline]
    pub const fn secondary_weight(self, base_weight: u16) -> u16 {
        let delta = (self.as_u16() as i32) - (Self::Bold.as_u16() as i32);
        let shifted = (base_weight as i32) + delta / 2;
        if shifted < 300 {
            300
        } else if shifted > 700 {
            700
        } else {
            shifted as u16
        }
    }
}

/// Serializable typography configuration for the Lyrics page (scale, weight, italic, custom fonts).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LyricsFontStyle {
    /// Lyrics font scale multiplier (`0.75..=1.50`, default `1.0`).
    pub lyrics_font_scale: f32,
    /// Primary lyrics font weight (`300`/`400`/`500`/`600`/`700`/`800`, default `700`).
    pub lyrics_font_weight: u16,
    /// Render lyrics in italic / oblique style (default `false`).
    pub lyrics_font_italic: bool,
    /// Imported custom font file path (`.ttf` / `.otf` / `.ttc`, empty = built-in system font).
    pub lyrics_custom_font_path: String,
    /// Resolved DirectWrite display family name of the active custom font (empty = system default).
    pub lyrics_custom_font_family: String,
    /// Imported custom font file path for Western/Latin lyrics (empty = use base font/default).
    pub lyrics_latin_custom_font_path: String,
    /// Resolved DirectWrite display family name of the active Western/Latin custom font.
    pub lyrics_latin_custom_font_family: String,
    /// Language-specific lyric font overrides keyed by normalized BCP-47 language tags.
    #[serde(default)]
    pub language_fonts: Vec<LanguageLyricsFont>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LanguageLyricsFont {
    pub language_tag: String,
    pub font_path: String,
    pub font_family: String,
}

impl Default for LyricsFontStyle {
    fn default() -> Self {
        Self {
            lyrics_font_scale: LYRICS_FONT_SCALE_DEFAULT,
            lyrics_font_weight: LYRICS_LATIN_FONT_WEIGHT,
            lyrics_font_italic: false,
            lyrics_custom_font_path: String::new(),
            lyrics_custom_font_family: String::new(),
            lyrics_latin_custom_font_path: String::new(),
            lyrics_latin_custom_font_family: String::new(),
            language_fonts: Vec::new(),
        }
    }
}

impl LyricsFontStyle {
    /// Returns a sanitized copy with scale clamped to `0.75..=1.50` and weight snapped to a preset.
    pub fn normalized(&self) -> Self {
        let scale = if self.lyrics_font_scale.is_finite() {
            self.lyrics_font_scale
                .clamp(LYRICS_FONT_SCALE_MIN, LYRICS_FONT_SCALE_MAX)
        } else {
            LYRICS_FONT_SCALE_DEFAULT
        };
        let weight = LyricsFontWeightPreset::from_u16(self.lyrics_font_weight).as_u16();
        let path = self.lyrics_custom_font_path.trim().to_string();
        let family = if path.is_empty() {
            String::new()
        } else {
            self.lyrics_custom_font_family.trim().to_string()
        };
        let latin_path = self.lyrics_latin_custom_font_path.trim().to_string();
        let latin_family = if latin_path.is_empty() {
            String::new()
        } else {
            self.lyrics_latin_custom_font_family.trim().to_string()
        };
        let mut language_fonts = Vec::with_capacity(self.language_fonts.len());
        for profile in &self.language_fonts {
            let language_tag = profile.language_tag.trim().replace('_', "-");
            let font_path = profile.font_path.trim().to_string();
            if language_tag.is_empty() || font_path.is_empty() {
                continue;
            }
            if language_fonts
                .iter()
                .any(|existing: &LanguageLyricsFont| existing.language_tag.eq_ignore_ascii_case(&language_tag))
            {
                continue;
            }
            language_fonts.push(LanguageLyricsFont {
                language_tag,
                font_family: profile.font_family.trim().to_string(),
                font_path,
            });
        }
        Self {
            lyrics_font_scale: scale,
            lyrics_font_weight: weight,
            lyrics_font_italic: self.lyrics_font_italic,
            lyrics_custom_font_path: path,
            lyrics_custom_font_family: family,
            lyrics_latin_custom_font_path: latin_path,
            lyrics_latin_custom_font_family: latin_family,
            language_fonts,
        }
    }

    #[inline]
    pub fn weight_preset(&self) -> LyricsFontWeightPreset {
        LyricsFontWeightPreset::from_u16(self.lyrics_font_weight)
    }

    #[inline]
    pub fn set_weight_preset(&mut self, preset: LyricsFontWeightPreset) {
        self.lyrics_font_weight = preset.as_u16();
    }

    #[inline]
    pub fn has_custom_font(&self) -> bool {
        !self.lyrics_custom_font_path.trim().is_empty()
    }

    #[inline]
    pub fn has_latin_custom_font(&self) -> bool {
        !self.lyrics_latin_custom_font_path.trim().is_empty()
    }

    #[inline]
    pub fn has_any_custom_font(&self) -> bool {
        self.has_custom_font() || self.has_latin_custom_font() || !self.language_fonts.is_empty()
    }

    pub fn language_font(&self, language_tag: &str) -> Option<&LanguageLyricsFont> {
        let mut tag = language_tag.trim().replace('_', "-").to_ascii_lowercase();
        while !tag.is_empty() {
            if let Some(profile) = self
                .language_fonts
                .iter()
                .find(|profile| profile.language_tag.eq_ignore_ascii_case(&tag))
            {
                return Some(profile);
            }
            let Some((parent, _)) = tag.rsplit_once('-') else {
                break;
            };
            tag = parent.to_string();
        }
        None
    }
}

/// Returns AM-Light's managed custom fonts directory (`%APPDATA%\AM-Light\fonts`).
pub fn custom_fonts_dir() -> PathBuf {
    crate::paths::custom_fonts_dir()
}

/// Validates TrueType (`.ttf`), OpenType CFF (`.otf`), or TrueType Collection (`.ttc`) magic bytes.
#[inline]
pub fn validate_custom_font_magic(header: &[u8]) -> bool {
    if header.len() < 4 {
        return false;
    }
    matches!(
        &header[..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"ttcf" | b"true" | b"typ1"
    )
}

pub(in crate::d2d_renderer) fn validate_custom_font_extension(path: &Path) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "ttf" | "otf" | "ttc" => Ok(ext),
        _ => Err("仅支持导入 .ttf、.otf 或 .ttc 字体文件".to_string()),
    }
}

pub(in crate::d2d_renderer) fn validate_custom_font_file_basics(path: &Path) -> Result<(String, u64), String> {
    let ext = validate_custom_font_extension(path)?;
    let meta = std::fs::metadata(path).map_err(|e| format!("无法读取字体文件: {e}"))?;
    if !meta.is_file() {
        return Err("所选路径不是有效的字体文件".to_string());
    }
    let size = meta.len();
    if size < 16 {
        return Err("字体文件为空或内容不完整".to_string());
    }
    if size > MAX_CUSTOM_FONT_BYTES {
        return Err(format!(
            "字体文件过大（上限 {} MB）",
            MAX_CUSTOM_FONT_BYTES / (1024 * 1024)
        ));
    }
    let mut header = [0u8; 12];
    {
        use std::io::Read;
        let mut f = std::fs::File::open(path).map_err(|e| format!("无法打开字体文件: {e}"))?;
        f.read_exact(&mut header)
            .map_err(|e| format!("读取字体文件头失败: {e}"))?;
    }
    if !validate_custom_font_magic(&header) {
        return Err("文件头校验失败，不是有效的 TTF/OTF/TTC 字体".to_string());
    }
    Ok((ext, size))
}

/// Pure-Rust OpenType/TrueType `name` table family extractor used as a zero-dependency fallback
/// when `IDWriteFactory5` is unavailable on older Windows builds.
pub(in crate::d2d_renderer) fn parse_opentype_family_name(bytes: &[u8]) -> Option<String> {
    pub(in crate::d2d_renderer) fn read_u16_be(b: &[u8], off: usize) -> Option<u16> {
        let s = b.get(off..off + 2)?;
        Some(u16::from_be_bytes([s[0], s[1]]))
    }
    pub(in crate::d2d_renderer) fn read_u32_be(b: &[u8], off: usize) -> Option<u32> {
        let s = b.get(off..off + 4)?;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    if !validate_custom_font_magic(bytes) {
        return None;
    }
    let sfnt_off = if bytes.get(..4) == Some(b"ttcf") {
        let num_fonts = read_u32_be(bytes, 8)?;
        if num_fonts == 0 {
            return None;
        }
        read_u32_be(bytes, 12)? as usize
    } else {
        0usize
    };
    let num_tables = read_u16_be(bytes, sfnt_off + 4)? as usize;
    let mut name_table_off = None;
    let mut name_table_len = 0usize;
    for i in 0..num_tables {
        let rec = sfnt_off.checked_add(12)?.checked_add(i.checked_mul(16)?)?;
        if bytes.get(rec..rec + 4)? == b"name" {
            name_table_off = Some(read_u32_be(bytes, rec + 8)? as usize);
            name_table_len = read_u32_be(bytes, rec + 12)? as usize;
            break;
        }
    }
    let nt_off = name_table_off?;
    let nt = bytes.get(nt_off..nt_off.checked_add(name_table_len)?)?;
    let count = read_u16_be(nt, 2)? as usize;
    let storage_off = read_u16_be(nt, 4)? as usize;

    let mut best: Option<(u8, String)> = None;
    for i in 0..count {
        let r = 6 + i * 12;
        if r + 12 > nt.len() {
            break;
        }
        let platform_id = read_u16_be(nt, r)?;
        let encoding_id = read_u16_be(nt, r + 2)?;
        let lang_id = read_u16_be(nt, r + 4)?;
        let name_id = read_u16_be(nt, r + 6)?;
        let length = read_u16_be(nt, r + 8)? as usize;
        let str_off = read_u16_be(nt, r + 10)? as usize;
        if name_id != 16 && name_id != 1 {
            continue;
        }
        let raw = nt.get(storage_off.checked_add(str_off)?..storage_off.checked_add(str_off)?.checked_add(length)?)?;
        let decoded = if platform_id == 3 || platform_id == 0 {
            if raw.len() % 2 != 0 {
                continue;
            }
            let u16s: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u16s)
        } else if platform_id == 1 && encoding_id == 0 {
            raw.iter().map(|&b| b as char).collect::<String>()
        } else {
            continue;
        };
        let cleaned = decoded.trim().trim_matches('\0').to_string();
        if cleaned.is_empty() {
            continue;
        }
        let mut score = if name_id == 16 { 4u8 } else { 2u8 };
        if platform_id == 3 && (lang_id == 0x0804 || lang_id == 0x0409) {
            score += if lang_id == 0x0804 { 3 } else { 2 };
        } else if platform_id == 3 || platform_id == 0 {
            score += 1;
        }
        if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
            best = Some((score, cleaned));
        }
    }
    best.map(|(_, s)| s)
}

pub(in crate::d2d_renderer) unsafe fn extract_dwrite_family_and_cjk(col: &IDWriteFontCollection) -> Option<(String, bool)> {
    let fam_cnt = col.GetFontFamilyCount();
    if fam_cnt == 0 {
        return None;
    }
    let preferred_locales = [
        HSTRING::from("zh-cn"),
        HSTRING::from("zh-hans"),
        HSTRING::from("en-us"),
    ];
    for fi in 0..fam_cnt {
        let Ok(ff) = col.GetFontFamily(fi) else {
            continue;
        };
        let Ok(names) = ff.GetFamilyNames() else {
            continue;
        };
        let count = names.GetCount();
        if count == 0 {
            continue;
        }

        let read_idx = |idx: u32| -> Option<String> {
            let len = names.GetStringLength(idx).ok()?;
            if len == 0 {
                return None;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            names.GetString(idx, &mut buf).ok()?;
            let s = String::from_utf16_lossy(&buf[..(len as usize)]).trim().to_string();
            (!s.is_empty()).then_some(s)
        };

        let mut candidates: Vec<String> = Vec::with_capacity(4);
        for loc in &preferred_locales {
            let mut loc_idx = 0u32;
            let mut found = windows::core::BOOL(0);
            if names.FindLocaleName(loc, &mut loc_idx, &mut found).is_ok() && found.as_bool() {
                if let Some(s) = read_idx(loc_idx) {
                    if !candidates.contains(&s) {
                        candidates.push(s);
                    }
                }
            }
        }
        if let Some(s0) = read_idx(0) {
            if !candidates.contains(&s0) {
                candidates.push(s0);
            }
        }

        let mut resolved = None;
        for cand in &candidates {
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            let h = HSTRING::from(cand.as_str());
            if col.FindFamilyName(&h, &mut idx, &mut exists).is_ok() && exists.as_bool() {
                resolved = Some(cand.clone());
                break;
            }
        }
        let Some(family_name) = resolved.or_else(|| candidates.into_iter().next()) else {
            continue;
        };

        let has_cjk = ff
            .GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT(400),
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )
            .ok()
            .or_else(|| ff.GetFont(0).ok())
            .map(|font| {
                [0x4E2Du32, 0x7231, 0x611B, 0x3042, 0xD55C] // '中', '爱', '愛', 'あ', '한'
                    .iter()
                    .any(|&cp| font.HasCharacter(cp).map(|b| b.as_bool()).unwrap_or(false))
            })
            .unwrap_or(false);
        return Some((family_name, has_cjk));
    }
    None
}

#[derive(Clone, Debug)]
pub(crate) struct CustomFontProbe {
    pub(crate) family: String,
    pub(crate) has_cjk: bool,
}

/// Probes one font file in isolation to validate it and extract its real DirectWrite family name
/// plus whether the primary face contains CJK glyphs.
pub(crate) fn probe_custom_font_file(
    dwrite: &IDWriteFactory,
    path: &Path,
) -> Result<CustomFontProbe, String> {
    let _ = validate_custom_font_file_basics(path)?;
    let path_h = HSTRING::from(path.as_os_str());
    unsafe {
        if let (Ok(factory5), Ok(factory3)) = (
            dwrite.cast::<IDWriteFactory5>(),
            dwrite.cast::<IDWriteFactory3>(),
        ) {
            let font_file = dwrite
                .CreateFontFileReference(&path_h, None)
                .map_err(|e| format!("DirectWrite 无法打开字体文件: {e}"))?;
            let probe_builder = factory5
                .CreateFontSetBuilder()
                .map_err(|e| format!("创建字体集构建器失败: {e}"))?;
            probe_builder
                .AddFontFile(&font_file)
                .map_err(|e| format!("字体文件格式无效或已损坏: {e}"))?;
            let probe_set = probe_builder
                .CreateFontSet()
                .map_err(|e| format!("解析字体集失败: {e}"))?;
            if probe_set.GetFontCount() == 0 {
                return Err("字体文件中未检测到可用的字形面".to_string());
            }
            let probe_col1 = factory3
                .CreateFontCollectionFromFontSet(&probe_set)
                .map_err(|e| format!("创建字体集合失败: {e}"))?;
            let probe_col: IDWriteFontCollection = probe_col1
                .cast()
                .map_err(|e| format!("转换字体集合接口失败: {e}"))?;
            let (family, has_cjk) = extract_dwrite_family_and_cjk(&probe_col)
                .ok_or_else(|| "无法从字体文件中解析字体家族名称".to_string())?;
            return Ok(CustomFontProbe { family, has_cjk });
        }
        let bytes = std::fs::read(path).map_err(|e| format!("读取字体文件失败: {e}"))?;
        let family = parse_opentype_family_name(&bytes)
            .ok_or_else(|| "无法解析字体家族名称（文件可能损坏）".to_string())?;
        Ok(CustomFontProbe {
            family,
            has_cjk: false,
        })
    }
}

/// Builds a single DirectWrite collection containing the optional bundled Inter face, any valid
/// custom lyric font files, and the Windows System Font Set. Keeping both custom fonts in one
/// collection lets a text layout resolve per-range family overrides for mixed CJK/Latin lyrics.
///
/// Returns `Ok(None)` on older Windows builds lacking `IDWriteFactory5`/`IDWriteFactory3`, where
/// callers fall back to process-private GDI registration.
pub(crate) fn build_merged_custom_font_collection(
    dwrite: &IDWriteFactory,
    paths: &[&Path],
    in_memory_loader: Option<&IDWriteInMemoryFontFileLoader>,
) -> Result<Option<IDWriteFontCollection>, String> {
    unsafe {
        let (Ok(factory5), Ok(factory3)) = (
            dwrite.cast::<IDWriteFactory5>(),
            dwrite.cast::<IDWriteFactory3>(),
        ) else {
            return Ok(None);
        };
        let builder = factory5
            .CreateFontSetBuilder()
            .map_err(|e| format!("创建合并字体集失败: {e}"))?;
        if let Some(loader) = in_memory_loader {
            if let Ok(inter_file) = loader.CreateInMemoryFontFileReference(
                dwrite,
                INTER_FONT_BYTES.as_ptr() as *const c_void,
                INTER_FONT_BYTES.len() as u32,
                None::<&windows::core::IUnknown>,
            ) {
                let _ = builder.AddFontFile(&inter_file);
            }
        }
        for path in paths {
            let path_h = HSTRING::from(path.as_os_str());
            let font_file = dwrite
                .CreateFontFileReference(&path_h, None)
                .map_err(|e| format!("DirectWrite 无法打开字体文件: {e}"))?;
            builder
                .AddFontFile(&font_file)
                .map_err(|e| format!("注册自定义字体失败: {e}"))?;
        }
        if let Ok(sys_set) = factory3.GetSystemFontSet() {
            let _ = builder.AddFontSet(&sys_set);
        }
        let merged_set = builder
            .CreateFontSet()
            .map_err(|e| format!("构建合并字体集失败: {e}"))?;
        let merged_col1 = factory3
            .CreateFontCollectionFromFontSet(&merged_set)
            .map_err(|e| format!("创建合并字体集合失败: {e}"))?;
        let merged_col: IDWriteFontCollection = merged_col1
            .cast()
            .map_err(|e| format!("转换合并字体集合失败: {e}"))?;
        Ok(Some(merged_col))
    }
}

pub(crate) fn register_gdi_private_font(path: &Path) -> Result<HSTRING, String> {
    let path_h = HSTRING::from(path.as_os_str());
    let added = unsafe { AddFontResourceExW(&path_h, FR_PRIVATE, None) };
    if added == 0 {
        return Err("系统无法私密加载该字体文件".to_string());
    }
    Ok(path_h)
}

/// Loads a custom `.ttf`/`.otf`/`.ttc` file into a merged DirectWrite `IDWriteFontCollection`
/// via `IDWriteFactory5` (merging with the Windows System Font Set so CJK/Latin/Emoji fallback
/// works seamlessly without admin installation), falling back to `AddFontResourceExW(..., FR_PRIVATE)`
/// on older Windows builds lacking `IDWriteFactory5`.
///
/// Returns `(collection_opt, resolved_family_name, has_cjk_glyphs, used_gdi_fallback)`.
pub(in crate::d2d_renderer) fn load_custom_font_into_dwrite(
    dwrite: &IDWriteFactory,
    path: &Path,
    allow_gdi_fallback_register: bool,
) -> Result<(Option<IDWriteFontCollection>, String, bool, bool), String> {
    let _ = validate_custom_font_file_basics(path)?;
    let path_h = HSTRING::from(path.as_os_str());

    unsafe {
        if let (Ok(factory5), Ok(factory3)) = (
            dwrite.cast::<IDWriteFactory5>(),
            dwrite.cast::<IDWriteFactory3>(),
        ) {
            let font_file = dwrite
                .CreateFontFileReference(&path_h, None)
                .map_err(|e| format!("DirectWrite 无法打开字体文件: {e}"))?;

            // 1. Probe the font file in isolation to verify validity & extract its real family name
            let probe_builder = factory5
                .CreateFontSetBuilder()
                .map_err(|e| format!("创建字体集构建器失败: {e}"))?;
            probe_builder
                .AddFontFile(&font_file)
                .map_err(|e| format!("字体文件格式无效或已损坏: {e}"))?;
            let probe_set = probe_builder
                .CreateFontSet()
                .map_err(|e| format!("解析字体集失败: {e}"))?;
            if probe_set.GetFontCount() == 0 {
                return Err("字体文件中未检测到可用的字形面".to_string());
            }
            let probe_col1 = factory3
                .CreateFontCollectionFromFontSet(&probe_set)
                .map_err(|e| format!("创建字体集合失败: {e}"))?;
            let probe_col: IDWriteFontCollection = probe_col1
                .cast()
                .map_err(|e| format!("转换字体集合接口失败: {e}"))?;
            let (family_name, has_cjk) = extract_dwrite_family_and_cjk(&probe_col)
                .ok_or_else(|| "无法从字体文件中解析字体家族名称".to_string())?;

            // 2. Merge custom font + Windows System Font Set so CJK/Latin/Emoji fallback stay intact!
            let merged_builder = factory5
                .CreateFontSetBuilder()
                .map_err(|e| format!("创建合并字体集失败: {e}"))?;
            merged_builder
                .AddFontFile(&font_file)
                .map_err(|e| format!("注册自定义字体失败: {e}"))?;
            if let Ok(sys_set) = factory3.GetSystemFontSet() {
                let _ = merged_builder.AddFontSet(&sys_set);
            }
            let merged_set = merged_builder
                .CreateFontSet()
                .map_err(|e| format!("构建合并字体集失败: {e}"))?;
            let merged_col1 = factory3
                .CreateFontCollectionFromFontSet(&merged_set)
                .map_err(|e| format!("创建合并字体集合失败: {e}"))?;
            let merged_col: IDWriteFontCollection = merged_col1
                .cast()
                .map_err(|e| format!("转换合并字体集合失败: {e}"))?;

            // Confirm the extracted family name resolves inside the merged collection
            let fam_h = HSTRING::from(family_name.as_str());
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            if merged_col
                .FindFamilyName(&fam_h, &mut idx, &mut exists)
                .is_err()
                || !exists.as_bool()
            {
                return Ok((Some(probe_col), family_name, has_cjk, false));
            }
            return Ok((Some(merged_col), family_name, has_cjk, false));
        }

        // Graceful fallback for older Windows builds without IDWriteFactory5:
        // extract family name from OpenType `name` table and register process-private via GDI.
        let bytes = std::fs::read(path).map_err(|e| format!("读取字体文件失败: {e}"))?;
        let family_name = parse_opentype_family_name(&bytes)
            .ok_or_else(|| "无法解析字体家族名称（文件可能损坏）".to_string())?;
        if allow_gdi_fallback_register {
            let added = AddFontResourceExW(&path_h, FR_PRIVATE, None);
            if added == 0 {
                return Err("系统无法私密加载该字体文件".to_string());
            }
            return Ok((None, family_name, false, true));
        }
        Ok((None, family_name, false, false))
    }
}

/// Validates a font file (`.ttf` / `.otf` / `.ttc`) and extracts its real DirectWrite family name
/// without copying or permanently installing anything on the system.
pub fn probe_custom_font_family(path: &Path) -> Result<String, String> {
    let _ = validate_custom_font_file_basics(path)?;
    let dwrite: IDWriteFactory = unsafe {
        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
            .map_err(|e| format!("初始化 DirectWrite 失败: {e}"))?
    };
    let (_, family, _, _) = load_custom_font_into_dwrite(&dwrite, path, false)?;
    Ok(family)
}

pub(in crate::d2d_renderer) fn sanitize_font_file_stem(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '_' || c == '.');
    if trimmed.is_empty() {
        "custom_font".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

pub(in crate::d2d_renderer) fn fnv1a_file_hash32(path: &Path) -> Result<u32, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("打开字体文件失败: {e}"))?;
    let mut h: u32 = 0x811c_9dc5;
    let mut buf = [0u8; 8192];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("校验字体文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    Ok(h)
}

/// Validates and copies a user-selected `.ttf`/`.otf`/`.ttc` font into `target_dir`, returning
/// `(copied_font_path, resolved_family_name)`.
pub fn import_custom_font_file_into(
    src_path: &Path,
    target_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let (ext, src_size) = validate_custom_font_file_basics(src_path)?;
    let family_name = probe_custom_font_family(src_path)?;

    std::fs::create_dir_all(target_dir).map_err(|e| format!("创建字体目录失败: {e}"))?;

    // If the file already lives inside `target_dir`, reuse it in place without copying onto itself
    if let (Ok(canon_src), Ok(canon_dir)) = (
        std::fs::canonicalize(src_path),
        std::fs::canonicalize(target_dir),
    ) {
        if canon_src.parent().is_some_and(|p| p == canon_dir) {
            return Ok((src_path.to_path_buf(), family_name));
        }
    }

    let raw_stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom_font");
    let safe_stem = sanitize_font_file_stem(raw_stem);
    let hash32 = fnv1a_file_hash32(src_path)?;
    let dst_path = target_dir.join(format!("{safe_stem}-{hash32:08x}.{ext}"));

    // Content-addressed filename avoids Windows sharing violations if a previous font is mapped
    // by DirectWrite, and reuses identical re-imported files cleanly.
    let need_copy = match std::fs::metadata(&dst_path) {
        Ok(m) if m.is_file() && m.len() == src_size => {
            fnv1a_file_hash32(&dst_path).map(|h| h != hash32).unwrap_or(true)
        }
        _ => true,
    };
    if need_copy {
        std::fs::copy(src_path, &dst_path).map_err(|e| format!("复制字体文件失败: {e}"))?;
    }

    // Verify the destination copy itself is loadable by DirectWrite
    let verified_family = probe_custom_font_family(&dst_path)?;
    Ok((dst_path, verified_family))
}

/// Validates a custom `.ttf`/`.otf`/`.ttc` font file (magic bytes, `<= 40 MiB`, DirectWrite
/// loadability), copies it into `%APPDATA%\AM-Light\fonts\`, and returns
/// `(managed_font_path, resolved_family_name)`.
pub fn import_custom_font_file(src_path: &Path) -> Result<(PathBuf, String), String> {
    import_custom_font_file_into(src_path, &custom_fonts_dir())
}

/// Opens a native Win32 file picker (`GetOpenFileNameW`) filtered to `*.ttf;*.otf;*.ttc`.
/// Pass the window's `HWND` as `usize` (`0` for unowned dialog).
///
/// Safe on both UI and worker threads: pauses the UI hang watchdog via
/// [`crate::watchdog::enter_modal_pause`] while the modal dialog is open and balances STA COM
/// initialization cleanly.
#[cfg(feature = "full-app")]
pub fn pick_custom_font_file(owner_hwnd: usize) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        struct ComInitGuard(bool);
        impl Drop for ComInitGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }

        let _modal_guard = crate::watchdog::enter_modal_pause();
        unsafe {
            use windows::core::PWSTR;
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
            use windows::Win32::UI::Controls::Dialogs::{
                GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            };

            let com_hr =
                CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let _com_guard = ComInitGuard(com_hr.is_ok());

            let mut file_buf = [0u16; 1024];
            let filter: Vec<u16> =
                "字体文件 (*.ttf;*.otf;*.ttc)\0*.ttf;*.otf;*.ttc\0所有文件 (*.*)\0*.*\0\0"
                    .encode_utf16()
                    .collect();
            let title: Vec<u16> = "导入歌词自定义字体\0".encode_utf16().collect();

            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: if owner_hwnd != 0 {
                    HWND(owner_hwnd as *mut c_void)
                } else {
                    HWND::default()
                },
                lpstrFilter: PCWSTR(filter.as_ptr()),
                lpstrFile: PWSTR(file_buf.as_mut_ptr()),
                nMaxFile: file_buf.len() as u32,
                lpstrTitle: PCWSTR(title.as_ptr()),
                Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };

            if GetOpenFileNameW(&mut ofn).as_bool() {
                let end = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
                if end > 0 {
                    return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
                }
            }
            None
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = owner_hwnd;
        None
    }
}

/// Selectable Lyrics aurora background rendering pipeline.
/// - `HighPrecision`: Optimized `384x384` FP16 offscreen + `BALANCED` blur + `LINEAR` FP16 upscale + 1:1 TPDF dithering (eliminates dark gradient banding).
/// - `Legacy`: Low-overhead `320x320` 8-bit BGRA8 + 8BPC `BALANCED` blur + single `DrawBitmap(LINEAR)` (zero per-frame effect chain, recommended for older/integrated GPUs).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum LyricsAuroraPipeline {
    #[default]
    HighPrecision,
    Legacy,
}

impl LyricsAuroraPipeline {
    #[inline]
    pub const fn all() -> [Self; 2] {
        [Self::HighPrecision, Self::Legacy]
    }

    #[inline]
    pub const fn toggle(self) -> Self {
        match self {
            Self::HighPrecision => Self::Legacy,
            Self::Legacy => Self::HighPrecision,
        }
    }
}

/// Three-tier visual rendering optimization profile controlling optical approximations in
/// Liquid Glass shaders (lyrics aurora and active lyrics glow are decoupled from this tier and
/// always render at full v0.3.0 optical fidelity).
///
/// All Tier 1 (100% pixel-equivalent) optimizations (hardware sRGB views, X-ROI backdrop strips,
/// exterior shadow early-out, dedicated dither slots, lossless 30 Hz aurora output cache)
/// remain unconditionally active in every tier.
/// - `Lossless` (`高`): Tier 1 only — 100% original Liquid Glass optical fidelity (13-tap pyramid,
///   5-tap glass pre-blur, full RGB dispersion).
/// - `Balanced` (`中`): Tier 1 + Tier 2 — near-lossless Liquid Glass shortcuts (1-tap rim/interface
///   probes, interior dispersion gate keeping full rim chroma, 13-tap anti-shimmer pyramid preserved).
/// - `Eco` (`低`, default): Tier 1 + Tier 2 + Tier 3 — maximum Liquid Glass GPU savings for laptops /
///   iGPUs (5-tap Dual-Kawase pyramid, 1-tap glass transmission).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum VisualRenderTier {
    Lossless,
    Balanced,
    #[default]
    Eco,
}

impl VisualRenderTier {
    #[inline]
    pub const fn all() -> [Self; 3] {
        [Self::Lossless, Self::Balanced, Self::Eco]
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Lossless => 0,
            Self::Balanced => 1,
            Self::Eco => 2,
        }
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Lossless,
            1 => Self::Balanced,
            _ => Self::Eco,
        }
    }

    #[inline]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Lossless => "高",
            Self::Balanced => "中",
            Self::Eco => "低",
        }
    }
}

#[inline]
pub(in crate::d2d_renderer) fn is_latin_spacing_glyph(c: char) -> bool {
    if c.is_whitespace() || c.is_control() || is_cjk_lyrics_glyph(c) {
        return false;
    }
    let u = c as u32;
    if u >= 0x1F000 {
        return false; // Emoji / pictorial glyphs
    }
    if matches!(
        u,
        0x0590..=0x08FF // Hebrew / Arabic / Syriac / Thaana RTL shaping scripts
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x0300..=0x036F // Combining diacritical marks
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
    ) {
        return false;
    }
    true
}

/// Computes coalesced UTF-16 `(start_u16, len_u16, trailing_spacing_dip)` runs for
/// `IDWriteTextLayout1::SetCharacterSpacing` on non-CJK Latin text runs & English word spaces.
/// CJK / Han / Kana / Hangul / fullwidth characters (and spaces adjacent to CJK) ALWAYS stay `0.0`
/// and are omitted from the returned vector.
pub fn compute_latin_spacing_runs(
    text: &str,
    font_size: f32,
    mode: LyricsLatinLetterSpacing,
) -> Vec<(u32, u32, f32)> {
    if text.is_empty() || !font_size.is_finite() || font_size <= 0.0 {
        return Vec::new();
    }
    let (char_trailing, space_trailing) = match mode {
        LyricsLatinLetterSpacing::Standard => return Vec::new(),
        LyricsLatinLetterSpacing::Compact => ((-0.032 * font_size).clamp(-1.35, -0.95), -0.30f32),
        LyricsLatinLetterSpacing::Tighter => ((-0.052 * font_size).clamp(-2.20, -1.65), -0.45f32),
    };

    let chars: Vec<(char, u32, u32)> = {
        let mut v = Vec::with_capacity(text.len());
        let mut u16_pos = 0u32;
        for ch in text.chars() {
            let u16_len = ch.len_utf16() as u32;
            v.push((ch, u16_pos, u16_len));
            u16_pos += u16_len;
        }
        v
    };

    let n = chars.len();
    let mut runs: Vec<(u32, u32, f32)> = Vec::new();
    let mut cur_run: Option<(u32, u32, f32)> = None;

    for i in 0..n {
        let (ch, u16_pos, u16_len) = chars[i];
        let spacing_opt = if is_latin_spacing_glyph(ch) {
            Some(char_trailing)
        } else if ch == ' ' {
            let left_latin = chars[..i]
                .iter()
                .rev()
                .find(|(c, _, _)| !c.is_whitespace())
                .is_some_and(|(c, _, _)| is_latin_spacing_glyph(*c));
            let right_latin = chars[i + 1..]
                .iter()
                .find(|(c, _, _)| !c.is_whitespace())
                .is_some_and(|(c, _, _)| is_latin_spacing_glyph(*c));
            if left_latin && right_latin {
                Some(space_trailing)
            } else {
                None
            }
        } else {
            None
        };

        if let Some(sp) = spacing_opt {
            if let Some((rs, rl, rsp)) = cur_run.as_mut() {
                if (*rsp - sp).abs() < 1e-5 && *rs + *rl == u16_pos {
                    *rl += u16_len;
                    continue;
                }
                runs.push((*rs, *rl, *rsp));
            }
            cur_run = Some((u16_pos, u16_len, sp));
        } else if let Some(prev) = cur_run.take() {
            runs.push(prev);
        }
    }
    if let Some(last) = cur_run {
        runs.push(last);
    }
    runs
}

/// Computes coalesced UTF-16 `(start_u16, len_u16)` runs for applying the optional Western/Latin
/// custom font family on mixed-script lyrics. Latin letters/numbers/punctuation and adjacent
/// whitespace or combining marks are included. CJK, emoji, RTL, and other fallback scripts remain
/// on the base font so they keep their configured CJK/fallback typography.
pub fn compute_latin_font_runs(text: &str) -> Vec<(u32, u32)> {
    if text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(char, u32, u32)> = {
        let mut v = Vec::with_capacity(text.len());
        let mut u16_pos = 0u32;
        for ch in text.chars() {
            let u16_len = ch.len_utf16() as u32;
            v.push((ch, u16_pos, u16_len));
            u16_pos += u16_len;
        }
        v
    };
    let is_combining = |c: char| {
        matches!(
            c as u32,
            0x0300..=0x036F
                | 0x1AB0..=0x1AFF
                | 0x1DC0..=0x1DFF
                | 0x20D0..=0x20FF
        )
    };
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut cur_run: Option<(u32, u32)> = None;
    let mut prev_in_run = false;
    for (i, &(ch, u16_pos, u16_len)) in chars.iter().enumerate() {
        let include = if is_latin_spacing_glyph(ch) {
            true
        } else if ch.is_whitespace() && ch != '\n' && ch != '\r' {
            let left_latin = chars[..i]
                .iter()
                .rev()
                .find(|(c, _, _)| !c.is_whitespace())
                .is_some_and(|(c, _, _)| is_latin_spacing_glyph(*c));
            let right_latin = chars[i + 1..]
                .iter()
                .find(|(c, _, _)| !c.is_whitespace())
                .is_some_and(|(c, _, _)| is_latin_spacing_glyph(*c));
            left_latin || right_latin
        } else {
            is_combining(ch) && prev_in_run
        };
        if include {
            if let Some((rs, rl)) = cur_run.as_mut() {
                if *rs + *rl == u16_pos {
                    *rl += u16_len;
                    prev_in_run = true;
                    continue;
                }
                runs.push((*rs, *rl));
            }
            cur_run = Some((u16_pos, u16_len));
        } else if let Some(prev) = cur_run.take() {
            runs.push(prev);
        }
        prev_in_run = include;
    }
    if let Some(last) = cur_run {
        runs.push(last);
    }
    runs
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SfIcon {
    House,
    Grid,
    Radio,
    Visualizer,
    Clock,
    Mic,
    Albums,
    MusicNote,
    PersonSquare,
    DownloadCircle,
    PlaylistGrid,
    Star,
    Search,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    SidebarLeft,
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Translate,
    LyricsBubble,
    QueueList,
    MoreDots,
    Plus,
    Check,
    Gear,
    Speaker,
    Folder,
    Trash,
    Refresh,
    Sparkles,
    WinMinimize,
    WinMaximize,
    WinRestore,
    WinClose,
    FullscreenEnter,
    FullscreenExit,
    MinimalMode,
    ExpandWindow,
    NetEaseCloud,
    UploadCloud,
    ListenTogetherPeople,
    Heartbeat,
    /// Speech bubble with tail and two text lines (song comments).
    Comment,
    /// Outlined thumbs-up (comment like count).
    ThumbUp,
    /// Outlined sun with 8 radial rays (Light mode / Classic).
    Sun,
    /// Outlined crescent moon (Dark mode).
    Moon,
    /// Outlined 4-point sparkle with glint & dot (Liquid Glass).
    SparklesOutline,
    /// Outlined desktop monitor (Follow System).
    Monitor,
    /// Stacked frosted layers (Frosted Glass).
    Layers,
    /// Clean rounded solid surface square (Solid mode).
    SquareBox,
    /// Horizontal text alignment icons (Lyrics alignment).
    AlignLeft,
    AlignCenter,
    AlignRight,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GlassBtnVariant {
    Regular,
    Subtle,
    Tinted(Color),
    ProminentLight,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::d2d_renderer) struct FontKey {
    pub(in crate::d2d_renderer) size_tenths: u16,
    pub(in crate::d2d_renderer) weight: u16,
    pub(in crate::d2d_renderer) italic: bool,
    pub(in crate::d2d_renderer) align: TextAlign,
    pub(in crate::d2d_renderer) vcenter: bool,
    pub(in crate::d2d_renderer) wrap: bool,
    pub(in crate::d2d_renderer) mono: bool,
    pub(in crate::d2d_renderer) lyrics_cjk: bool,
    pub(in crate::d2d_renderer) custom_font_rev: u64,
}

/// Maximum WIC decode pixel ceiling for uncompressed Lyrics page hero artwork (`1400×1400`).
/// Regular hero slots (`ArtworkSizeTier::Hero`) stay at `720×720` (`512` in aggressive mode).
pub const MAX_UNCOMPRESSED_HERO_DECODE_DIM: u32 = 1400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtworkSizeTier {
    /// Small list rows (42–48 DIP), sidebar (24 DIP), and queue rows (42 DIP) -> 128×128
    SmallThumb,
    /// Editorial shelves and album/playlist grid cards -> 384×384 (256 in aggressive mode)
    Card,
    /// Detail header hero, standard Lyrics cover, and Cover Flow center -> 720×720 (512 in aggressive mode)
    Hero,
    /// Uncompressed Lyrics page hero cover -> up to 1400×1400
    LyricsUncompressed,
}

/// Non-blocking outcome for GPU visualizer shader draws (`AudioLinkGpu` / `VizShadersGpu`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuShaderDrawOutcome {
    /// Shader was cached/ready and the rendered frame was composited onto the backbuffer.
    Ready,
    /// Shader bytecode is compiling asynchronously on the background thread (UI never blocked).
    Compiling,
    /// Shader/GPU initialization or render failed; caller should render its calm gradient fallback.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::d2d_renderer) enum IconGeomKind {
    RadioArcs,
    MicArc,
    PersonShoulders,
    DownloadArrow,
    StarFill,
    MusicNoteFill,
    PlayFill,
    PrevFill,
    NextFill,
    ShuffleStrokes,
    RepeatArrow,
    RepeatOneDigit,
    TranslateStrokes,
    CheckStroke,
    SpeakerBodyFill,
    SpeakerWaveStroke,
    FolderStroke,
    RefreshArc,
    SparklesFill,
    WinRestoreBack,
    FullscreenEnter,
    FullscreenExit,
    NetEaseSwirl,
    UploadArrow,
    ListenTogetherPeople,
    HeartOutline,
    HeartbeatPulse,
    HiResWaveMark,
    MoonCrescent,
    SparklesOutlineStar,
    LayersStrokes,
}

pub(in crate::d2d_renderer) struct LruNode<K, V> {
    pub(in crate::d2d_renderer) key: K,
    pub(in crate::d2d_renderer) val: V,
    pub(in crate::d2d_renderer) prev: Option<usize>,
    pub(in crate::d2d_renderer) next: Option<usize>,
}

/// O(1) indexed doubly-linked LRU cache (zero `unsafe`, zero duplicate deque keys, O(1) hit/insert/evict).
pub(in crate::d2d_renderer) struct IndexLru<K, V> {
    pub(in crate::d2d_renderer) map: HashMap<K, usize>,
    pub(in crate::d2d_renderer) nodes: Vec<Option<LruNode<K, V>>>,
    pub(in crate::d2d_renderer) free: Vec<usize>,
    pub(in crate::d2d_renderer) head: Option<usize>, // Most recently used
    pub(in crate::d2d_renderer) tail: Option<usize>, // Least recently used
}

impl<K: Eq + std::hash::Hash + Clone, V> IndexLru<K, V> {
    pub(in crate::d2d_renderer) fn with_capacity(cap: usize) -> Self {
        Self {
            map: HashMap::with_capacity(cap),
            nodes: Vec::with_capacity(cap),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }

    #[inline]
    pub(in crate::d2d_renderer) fn len(&self) -> usize {
        self.map.len()
    }

    #[inline]
    pub(in crate::d2d_renderer) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub(in crate::d2d_renderer) fn unlink(&mut self, idx: usize) {
        let (prev, next) = {
            let n = self.nodes[idx].as_mut().unwrap();
            (n.prev.take(), n.next.take())
        };
        if let Some(p) = prev {
            self.nodes[p].as_mut().unwrap().next = next;
        } else {
            self.head = next;
        }
        if let Some(nx) = next {
            self.nodes[nx].as_mut().unwrap().prev = prev;
        } else {
            self.tail = prev;
        }
    }

    pub(in crate::d2d_renderer) fn push_front(&mut self, idx: usize) {
        let old_head = self.head;
        {
            let n = self.nodes[idx].as_mut().unwrap();
            n.prev = None;
            n.next = old_head;
        }
        if let Some(oh) = old_head {
            self.nodes[oh].as_mut().unwrap().prev = Some(idx);
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
    }

    #[inline]
    pub(in crate::d2d_renderer) fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        self.unlink(idx);
        self.push_front(idx);
    }

    #[inline]
    pub(in crate::d2d_renderer) fn get_touch(&mut self, key: &K) -> Option<&V> {
        let idx = *self.map.get(key)?;
        self.move_to_front(idx);
        self.nodes[idx].as_ref().map(|n| &n.val)
    }

    #[inline]
    pub(in crate::d2d_renderer) fn get_peek(&self, key: &K) -> Option<&V> {
        let idx = *self.map.get(key)?;
        self.nodes[idx].as_ref().map(|n| &n.val)
    }

    #[inline]
    pub(in crate::d2d_renderer) fn get_mut_peek(&mut self, key: &K) -> Option<&mut V> {
        let idx = *self.map.get(key)?;
        self.nodes[idx].as_mut().map(|n| &mut n.val)
    }

    pub(in crate::d2d_renderer) fn pop_lru(&mut self) -> Option<(K, V)> {
        let tail_idx = self.tail?;
        self.unlink(tail_idx);
        let node = self.nodes[tail_idx].take()?;
        self.free.push(tail_idx);
        self.map.remove(&node.key);
        Some((node.key, node.val))
    }

    pub(in crate::d2d_renderer) fn remove(&mut self, key: &K) -> Option<V> {
        let idx = self.map.remove(key)?;
        self.unlink(idx);
        let node = self.nodes[idx].take()?;
        self.free.push(idx);
        Some(node.val)
    }

    pub(in crate::d2d_renderer) fn insert(&mut self, key: K, val: V, max_cap: usize) {
        if let Some(&idx) = self.map.get(&key) {
            if let Some(n) = self.nodes[idx].as_mut() {
                n.val = val;
            }
            self.move_to_front(idx);
            return;
        }
        let cap = max_cap.max(1);
        while self.map.len() >= cap {
            if self.pop_lru().is_none() {
                break;
            }
        }
        let idx = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = Some(LruNode {
                key: key.clone(),
                val,
                prev: None,
                next: None,
            });
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(LruNode {
                key: key.clone(),
                val,
                prev: None,
                next: None,
            }));
            slot
        };
        self.map.insert(key, idx);
        self.push_front(idx);
    }

    pub(in crate::d2d_renderer) fn trim_to(&mut self, max_cap: usize) {
        while self.map.len() > max_cap {
            if self.pop_lru().is_none() {
                break;
            }
        }
    }

    pub(in crate::d2d_renderer) fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = None;
        self.tail = None;
    }

    pub(in crate::d2d_renderer) fn keys_oldest_to_newest(&self) -> Vec<K> {
        let mut out = Vec::with_capacity(self.map.len());
        let mut cur = self.tail;
        while let Some(idx) = cur {
            if let Some(ref node) = self.nodes[idx] {
                out.push(node.key.clone());
                cur = node.prev;
            } else {
                break;
            }
        }
        out
    }
}

pub struct DecodedArtworkCpu {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub palette: [Color; 4],
}

pub struct CachedArtwork {
    pub bitmap: ID2D1Bitmap1,
    pub brush: ID2D1BitmapBrush1,
    pub width: u32,
    pub height: u32,
    /// Cached `width.max(height)` decoded dimension used for resolution-upgrade checks and no-downgrade guards.
    pub decoded_max_dim: u32,
    pub palette: [Color; 4],
    /// `Some(Instant)` ONLY when this artwork stem was seen for the very first time (smooth 180ms fade-in);
    /// `None` when upgraded or already cached so re-renders NEVER flash black!
    pub fade_in_start: Option<std::time::Instant>,
    /// True LRU recency stamp touched on every `&self` render hit via interior mutability (`Cell<u64>`).
    pub last_used: Cell<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LyricsLineBmpKey {
    pub line_idx: usize,
    pub max_w_q: u16,
    pub show_trans: bool,
}

pub struct CachedLyricsLineBmp {
    pub bitmap: ID2D1Bitmap1,
    pub blurred_bmp: Option<ID2D1Bitmap1>,
    pub blurred_sigma_q: u16,
    pub dip_w: f32,
    pub dip_h: f32,
    pub pad_dip: f32,
    pub scale: f32,
    pub written_at_flush_seq: u64,
}

#[derive(Default)]
pub struct RowFxSlot {
    pub bitmap: Option<ID2D1Bitmap1>,
    pub alloc_w: u32,
    pub alloc_h: u32,
    pub used_dip_w: f32,
    pub used_dip_h: f32,
    pub pad_dip: f32,
}

pub struct ActiveGlowSlot {
    pub bitmap: Option<ID2D1Bitmap1>,
    pub baked_bitmap: Option<ID2D1Bitmap1>,
    pub alloc_w: u32,
    pub alloc_h: u32,
    pub used_dip_w: f32,
    pub used_dip_h: f32,
    pub pad_dip: f32,
    pub(in crate::d2d_renderer) outer_blur_effect: Option<ID2D1Effect>,
    pub(in crate::d2d_renderer) inner_blur_effect: Option<ID2D1Effect>,
    pub(in crate::d2d_renderer) outer_alpha_effect: Option<ID2D1Effect>,
    pub(in crate::d2d_renderer) inner_alpha_effect: Option<ID2D1Effect>,
}

impl Default for ActiveGlowSlot {
    fn default() -> Self {
        Self {
            bitmap: None,
            baked_bitmap: None,
            alloc_w: 0,
            alloc_h: 0,
            used_dip_w: 0.0,
            used_dip_h: 0.0,
            pad_dip: 56.0,
            outer_blur_effect: None,
            inner_blur_effect: None,
            outer_alpha_effect: None,
            inner_alpha_effect: None,
        }
    }
}

pub const BACKDROP_DIRTY_TOP: u32 = 1 << 0;
pub const BACKDROP_DIRTY_BOTTOM: u32 = 1 << 1;
pub const BACKDROP_DIRTY_ALL: u32 = BACKDROP_DIRTY_TOP | BACKDROP_DIRTY_BOTTOM;

pub(in crate::d2d_renderer) const GLASS_EFFECT_POOL_SIZE: usize = 12;
pub(in crate::d2d_renderer) const LINEAR_GRAD_CACHE_CAP: usize = 128;
pub(in crate::d2d_renderer) const RADIAL_GLOW_CACHE_CAP: usize = 64;
pub const MOTION_TEXTURE_LRU_CAP: usize = 28;
pub const DIRTY_RECT_FULL_FALLBACK_RATIO: f32 = 0.55;
pub const DIRTY_RECT_RING_DEPTH: usize = 3;
pub(in crate::d2d_renderer) const MAX_PRESENT1_DIRTY_RECTS: usize = 32;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirtyFramePlan {
    pub dirty_rects_dip: Vec<RectF>,
    pub force_full: bool,
}

impl DirtyFramePlan {
    pub fn full() -> Self {
        Self {
            dirty_rects_dip: Vec::new(),
            force_full: true,
        }
    }

    pub fn idle() -> Self {
        Self {
            dirty_rects_dip: Vec::new(),
            force_full: false,
        }
    }

    pub fn with_rects(dirty_rects_dip: Vec<RectF>) -> Self {
        Self {
            dirty_rects_dip,
            force_full: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtyRectPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl DirtyRectPx {
    #[inline]
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    #[inline]
    pub fn area(&self) -> u64 {
        if self.is_empty() {
            0
        } else {
            ((self.right - self.left) as u64) * ((self.bottom - self.top) as u64)
        }
    }

    #[inline]
    pub fn clamp_to_bounds(self, width_px: u32, height_px: u32) -> Option<Self> {
        let max_w = width_px.min(i32::MAX as u32) as i32;
        let max_h = height_px.min(i32::MAX as u32) as i32;
        let left = self.left.clamp(0, max_w);
        let top = self.top.clamp(0, max_h);
        let right = self.right.clamp(0, max_w);
        let bottom = self.bottom.clamp(0, max_h);
        if right > left && bottom > top {
            Some(Self {
                left,
                top,
                right,
                bottom,
            })
        } else {
            None
        }
    }

    #[inline]
    pub fn union_bbox(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    #[inline]
    pub fn overlaps_or_touches(self, other: Self) -> bool {
        self.left <= other.right
            && other.left <= self.right
            && self.top <= other.bottom
            && other.top <= self.bottom
    }
}

/// Quantizes DIP dirty rects outward (`floor`/`ceil`) to physical pixels, clamps strictly to
/// `[0..width_px, 0..height_px]`, drops empty/out-of-bounds rects, and coalesces overlapping rects.
pub fn quantize_and_clamp_dirty_rects(
    rects_dip: &[RectF],
    dpi_scale: f32,
    width_px: u32,
    height_px: u32,
) -> Vec<DirtyRectPx> {
    if width_px == 0 || height_px == 0 || rects_dip.is_empty() {
        return Vec::new();
    }
    let s = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    };
    let mut raw = Vec::with_capacity(rects_dip.len());
    for r in rects_dip {
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.w.is_finite()
            || !r.h.is_finite()
            || r.w <= 0.0
            || r.h <= 0.0
        {
            continue;
        }
        let l = (r.x * s).floor() as i32;
        let t = (r.y * s).floor() as i32;
        let ri = ((r.x + r.w) * s).ceil() as i32;
        let b = ((r.y + r.h) * s).ceil() as i32;
        if let Some(clamped) = DirtyRectPx::new(l, t, ri, b).clamp_to_bounds(width_px, height_px) {
            raw.push(clamped);
        }
    }
    coalesce_dirty_rects_px(&raw)
}

/// Coalesces overlapping/edge-adjacent physical-pixel dirty rects into a clean bounded list
/// (preserving 100% coverage of the input union).
pub fn coalesce_dirty_rects_px(rects: &[DirtyRectPx]) -> Vec<DirtyRectPx> {
    let mut out: Vec<DirtyRectPx> = rects.iter().copied().filter(|r| !r.is_empty()).collect();
    let mut changed = true;
    while changed && out.len() > 1 {
        changed = false;
        'outer: for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                if out[i].overlaps_or_touches(out[j]) {
                    let merged = out[i].union_bbox(out[j]);
                    out[i] = merged;
                    out.swap_remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
    while out.len() > MAX_PRESENT1_DIRTY_RECTS {
        let mut best_pair = (0usize, 1usize);
        let mut best_waste = u64::MAX;
        for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                let merged = out[i].union_bbox(out[j]);
                let waste = merged
                    .area()
                    .saturating_sub(out[i].area().saturating_add(out[j].area()));
                if waste < best_waste {
                    best_waste = waste;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        out[i] = out[i].union_bbox(out[j]);
        out.swap_remove(j);
    }
    out.sort_unstable_by_key(|r| (r.top, r.left, r.bottom, r.right));
    out
}

/// Computes the exact 2D union area (in physical pixels) of an arbitrary set of rectangles
/// via an X-coordinate sweep line (zero double-counting on overlapping rects).
pub fn compute_dirty_rects_union_area_px(rects: &[DirtyRectPx]) -> u64 {
    let valid: Vec<DirtyRectPx> = rects.iter().copied().filter(|r| !r.is_empty()).collect();
    if valid.is_empty() {
        return 0;
    }
    if valid.len() == 1 {
        return valid[0].area();
    }
    let mut xs = Vec::with_capacity(valid.len() * 2);
    for r in &valid {
        xs.push(r.left);
        xs.push(r.right);
    }
    xs.sort_unstable();
    xs.dedup();
    let mut total_area = 0u64;
    let mut y_spans: Vec<(i32, i32)> = Vec::with_capacity(valid.len());
    for pair in xs.windows(2) {
        let x0 = pair[0];
        let x1 = pair[1];
        if x1 <= x0 {
            continue;
        }
        y_spans.clear();
        for r in &valid {
            if r.left <= x0 && r.right >= x1 {
                y_spans.push((r.top, r.bottom));
            }
        }
        if y_spans.is_empty() {
            continue;
        }
        y_spans.sort_unstable_by_key(|&(t, b)| (t, b));
        let mut covered_y = 0u64;
        let mut cur_t = y_spans[0].0;
        let mut cur_b = y_spans[0].1;
        for &(t, b) in &y_spans[1..] {
            if t <= cur_b {
                cur_b = cur_b.max(b);
            } else {
                covered_y += (cur_b - cur_t) as u64;
                cur_t = t;
                cur_b = b;
            }
        }
        covered_y += (cur_b - cur_t) as u64;
        total_area = total_area.saturating_add(((x1 - x0) as u64).saturating_mul(covered_y));
    }
    total_area
}

/// Computes the Flip-Model (`BufferCount = 3`) 3-frame union `D_T ∪ D_{T-1} ∪ D_{T-2}`,
/// strictly clamped to `[0..width_px, 0..height_px]` and coalesced.
pub fn merge_dirty_rect_ring_union(
    current: &[DirtyRectPx],
    prev1: &[DirtyRectPx],
    prev2: &[DirtyRectPx],
    width_px: u32,
    height_px: u32,
) -> Vec<DirtyRectPx> {
    if width_px == 0 || height_px == 0 {
        return Vec::new();
    }
    let mut combined = Vec::with_capacity(current.len() + prev1.len() + prev2.len());
    for r in current.iter().chain(prev1.iter()).chain(prev2.iter()) {
        if let Some(clamped) = r.clamp_to_bounds(width_px, height_px) {
            combined.push(clamped);
        }
    }
    coalesce_dirty_rects_px(&combined)
}

/// Computes the tight axis-aligned bounding box covering all non-empty dirty rects.
pub fn dirty_rects_bounding_box(rects: &[DirtyRectPx]) -> Option<DirtyRectPx> {
    let mut iter = rects.iter().copied().filter(|r| !r.is_empty());
    let first = iter.next()?;
    Some(iter.fold(first, |acc, r| acc.union_bbox(r)))
}

/// Returns `true` when the exact union area of `rects` exceeds `55%` (`DIRTY_RECT_FULL_FALLBACK_RATIO`)
/// of the swapchain area, triggering a full-frame fallback.
pub fn dirty_area_exceeds_full_threshold(
    rects: &[DirtyRectPx],
    width_px: u32,
    height_px: u32,
) -> bool {
    if width_px == 0 || height_px == 0 {
        return true;
    }
    let total_px = (width_px as u64).saturating_mul(height_px as u64);
    if total_px == 0 {
        return true;
    }
    let dirty_px = compute_dirty_rects_union_area_px(rects);
    (dirty_px as f64) > (total_px as f64) * (DIRTY_RECT_FULL_FALLBACK_RATIO as f64)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderFrameStats {
    pub glass_push_layers: u32,
    pub glass_effect_rebinds: u32,
    pub glass_shadow_geom_allocs: u32,
    pub glass_snapshot_flushes: u32,
    pub glass_snapshot_blurs: u32,
    pub glass_solid_fastpath_draws: u32,
    pub glass_snapshot_cache_hits: u32,
    pub sidebar_reflect_captures: u32,
    pub sidebar_reflect_cache_hits: u32,
    pub motion_copy_from_memory_bytes: u64,
    pub motion_dxva_frames: u64,
    pub motion_cpu_fallback_frames: u64,
    pub present1_dirty_frames: u64,
    pub present_full_frames: u64,
    pub skipped_idle_frames: u64,
    /// Cumulative count of `ID2D1DeviceContext::EndDraw` failures (e.g. `D2DERR_PUSH_POP_UNBALANCED`).
    /// Preserved across per-frame glass stat resets; cleared only by `reset_frame_stats()`.
    pub d2d_end_draw_errors: u64,
}

#[cfg_attr(not(feature = "full-app"), allow(dead_code))]
pub(in crate::d2d_renderer) struct MotionDxgiSlot {
    pub(in crate::d2d_renderer) dxgi_tex_ptr: usize,
    pub(in crate::d2d_renderer) width: u32,
    pub(in crate::d2d_renderer) height: u32,
    pub(in crate::d2d_renderer) _bitmap: ID2D1Bitmap1,
    pub(in crate::d2d_renderer) brush: ID2D1BitmapBrush1,
    pub(in crate::d2d_renderer) _dxgi_tex_keepalive: ID3D11Texture2D,
}

#[cfg_attr(not(feature = "full-app"), allow(dead_code))]
pub(in crate::d2d_renderer) struct MotionTextureEntry {
    /// 2-slot ping-pong cache matching double-buffered DXVA `out_tex` (zero COM re-wrap on alternating frames!).
    pub(in crate::d2d_renderer) dxgi_slots: [Option<MotionDxgiSlot>; 2],
    pub(in crate::d2d_renderer) dxgi_next_replace: usize,
    pub(in crate::d2d_renderer) active_dxgi_slot: Option<usize>,
    /// CPU fallback bitmap/brush when DXVA is unavailable.
    pub(in crate::d2d_renderer) cpu_surface: Option<(ID2D1Bitmap1, ID2D1BitmapBrush1, u32, u32)>,
    pub(in crate::d2d_renderer) cached_seq: u64,
    pub(in crate::d2d_renderer) last_used_frame: u64,
    pub(in crate::d2d_renderer) last_bgra_arc: Option<std::sync::Arc<Vec<u8>>>,
}

pub(in crate::d2d_renderer) struct DirtyPresentationState {
    pub(in crate::d2d_renderer) full_invalidation_frames: u8,
    pub(in crate::d2d_renderer) history_prev1: Vec<DirtyRectPx>,
    pub(in crate::d2d_renderer) history_prev2: Vec<DirtyRectPx>,
    pub(in crate::d2d_renderer) pending_present_rects_px: Vec<DirtyRectPx>,
    pub(in crate::d2d_renderer) last_redraw_rects_px: Vec<DirtyRectPx>,
    pub(in crate::d2d_renderer) active_dirty_clip_px: Option<DirtyRectPx>,
    pub(in crate::d2d_renderer) active_dirty_clip_pushed: bool,
    pub(in crate::d2d_renderer) last_corner_key: Option<(u16, bool)>,
}

impl DirtyPresentationState {
    pub(in crate::d2d_renderer) fn new() -> Self {
        Self {
            full_invalidation_frames: DIRTY_RECT_RING_DEPTH as u8,
            history_prev1: Vec::new(),
            history_prev2: Vec::new(),
            pending_present_rects_px: Vec::new(),
            last_redraw_rects_px: Vec::new(),
            active_dirty_clip_px: None,
            active_dirty_clip_pushed: false,
            last_corner_key: None,
        }
    }

    pub(in crate::d2d_renderer) fn invalidate_full(&mut self) {
        self.full_invalidation_frames = DIRTY_RECT_RING_DEPTH as u8;
        self.history_prev1.clear();
        self.history_prev2.clear();
        self.pending_present_rects_px.clear();
        self.last_redraw_rects_px.clear();
        self.active_dirty_clip_px = None;
        self.active_dirty_clip_pushed = false;
    }
}

pub(in crate::d2d_renderer) struct GlassEffectSlot {
    pub(in crate::d2d_renderer) disp_xform: ID2D1Effect,
    pub(in crate::d2d_renderer) disp_border: ID2D1Effect,
    pub(in crate::d2d_renderer) disp_g: ID2D1Effect,
    pub(in crate::d2d_renderer) output: ID2D1Image,
    pub(in crate::d2d_renderer) bound_bg_ptr: usize,
    pub(in crate::d2d_renderer) bound_disp_ptr: usize,
    pub(in crate::d2d_renderer) last_xf_bytes: [u8; 24],
    pub(in crate::d2d_renderer) last_scale_bytes: [u8; 4],
    pub(in crate::d2d_renderer) state_valid: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GlassAnimState {
    pub(crate) hover_t: f32,
    pub(crate) hover_target: f32,
    pub(crate) press_t: f32,
    pub(crate) press_target: f32,
    pub(crate) scale: f32,
    pub(crate) scale_vel: f32,
    pub(crate) scale_target: f32,
    pub(crate) caustic_x: f32,
    pub(crate) caustic_y: f32,
    pub(crate) caustic_target_x: f32,
    pub(crate) caustic_target_y: f32,
    pub(crate) last_frame: u64,
}
