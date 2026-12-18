//! Phase 3 declarative `.amtheme.json` v2 dual-appearance theme packs and `.amlyrics.json`
//! lyrics presets (zero extra Cargo dependencies).
//!
//! - Dual-appearance `.amtheme.json` v2 palettes (`dark` + `light`) switch seamlessly when
//!   following Dark / Light / System mode, including optional extended semantic tokens,
//!   3-state surface material hints (`liquid_glass` / `frosted_glass` / `solid`), and solid/gradient
//!   background configuration.
//! - WCAG 2.1 contrast checks are strictly non-mutating hints: author colors are never silently
//!   rewritten during parsing, validation, or application.
//! - `.amlyrics.json` presets round-trip main lyrics settings (including independent `tagged` vs.
//!   `auto` emphasis effect configs and cover clarity) and desktop floating lyrics settings,
//!   resolving custom font files strictly through DirectWrite `probe_custom_font_family` with
//!   canonical directory containment checks.

use crate::lyrics::{LyricsEmphasisEffectConfig, LyricsLiftDistance, NonEmphasisLyricsEffect};
use crate::plugins::discovery::is_reparse_point;
use crate::plugins::secret_store::{atomic_write_bytes, read_bounded_utf8_file};
use crate::plugins::{PluginCapability, PluginKind, PluginRuntimeStatus, PluginSummary};
use crate::theme::{CustomThemePalette, ExtendedThemeTokens, ThemeColorRole};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// Current schema version for `.amtheme.json` theme packs.
pub const AMTHEME_SCHEMA_VERSION: u32 = 2;
/// Current schema version for `.amlyrics.json` lyrics presets.
pub const AMLYRICS_SCHEMA_VERSION: u32 = 1;
/// Maximum file size permitted when reading a `.amtheme.json` file (1 MiB).
pub const MAX_THEME_PACK_BYTES: usize = 1024 * 1024;
/// Maximum file size permitted when reading a `.amlyrics.json` file (1 MiB).
pub const MAX_LYRICS_PRESET_BYTES: usize = 1024 * 1024;
/// WCAG 2.1 AA minimum contrast ratio for normal body text (`4.5:1`).
pub const WCAG_AA_TEXT_RATIO: f32 = 4.5;
/// WCAG 2.1 AA minimum contrast ratio for non-text UI components (`3.0:1`).
pub const WCAG_AA_UI_RATIO: f32 = 3.0;

fn default_theme_schema_version() -> u32 {
    AMTHEME_SCHEMA_VERSION
}

fn default_lyrics_schema_version() -> u32 {
    AMLYRICS_SCHEMA_VERSION
}

fn default_pack_version() -> String {
    "1.0.0".to_string()
}

fn default_true() -> bool {
    true
}

fn default_font_scale() -> f32 {
    1.0
}

fn default_font_weight() -> u16 {
    700
}

fn default_tagged_emphasis() -> LyricsEmphasisEffectConfig {
    LyricsEmphasisEffectConfig::all_on()
}

fn default_auto_emphasis_effect() -> LyricsEmphasisEffectConfig {
    LyricsEmphasisEffectConfig::glow_only()
}

fn default_desktop_font_size() -> f32 {
    28.0
}

fn default_desktop_opacity() -> f32 {
    0.95
}

fn default_desktop_glow_intensity() -> f32 {
    0.65
}

// ============================================================================
// Hex Color Parsing & Formatting
// ============================================================================

/// Parses a `#RRGGBB` or `#RRGGBBAA` hex color string into `[r, g, b, a]`.
pub fn parse_hex_color(raw: &str) -> Result<[u8; 4], String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix('#')
        .ok_or_else(|| format!("颜色值 '{trimmed}' 必须以 '#' 开头（格式 #RRGGBB 或 #RRGGBBAA）"))?;
    let bytes = hex.as_bytes();
    if bytes.len() != 6 && bytes.len() != 8 {
        return Err(format!(
            "颜色值 '{trimmed}' 长度无效，应为 #RRGGBB 或 #RRGGBBAA"
        ));
    }
    let parse_pair = |offset: usize| -> Result<u8, String> {
        let s = std::str::from_utf8(&bytes[offset..offset + 2])
            .map_err(|_| format!("颜色值 '{trimmed}' 包含非法字符"))?;
        u8::from_str_radix(s, 16)
            .map_err(|_| format!("颜色值 '{trimmed}' 包含非法十六进制字符"))
    };
    let r = parse_pair(0)?;
    let g = parse_pair(2)?;
    let b = parse_pair(4)?;
    let a = if bytes.len() == 8 {
        parse_pair(6)?
    } else {
        255
    };
    Ok([r, g, b, a])
}

/// Parses a `#RRGGBB` or `#RRGGBBAA` hex color string and returns its RGB channels `[r, g, b]`.
pub fn parse_hex_rgb(raw: &str) -> Result<[u8; 3], String> {
    let [r, g, b, _] = parse_hex_color(raw)?;
    Ok([r, g, b])
}

/// Formats `[r, g, b]` as uppercase `#RRGGBB`.
#[inline]
pub fn format_hex_rgb([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Formats `[r, g, b, a]` as `#RRGGBB` when opaque (`a == 255`), or `#RRGGBBAA` otherwise.
#[inline]
pub fn format_hex_rgba([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

// ============================================================================
// WCAG 2.1 Non-Mutating Contrast Checker
// ============================================================================

#[inline]
fn srgb_u8_to_linear(c: u8) -> f64 {
    let s = (c as f64) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn relative_luminance_rgb([r, g, b]: [u8; 3]) -> f64 {
    0.2126 * srgb_u8_to_linear(r) + 0.7152 * srgb_u8_to_linear(g) + 0.0722 * srgb_u8_to_linear(b)
}

#[inline]
fn composite_over(fg: [u8; 4], bg: [u8; 3]) -> [u8; 3] {
    if fg[3] == 255 {
        return [fg[0], fg[1], fg[2]];
    }
    let a = (fg[3] as f64) / 255.0;
    let inv = 1.0 - a;
    let blend = |f: u8, b: u8| ((f as f64) * a + (b as f64) * inv).round().clamp(0.0, 255.0) as u8;
    [blend(fg[0], bg[0]), blend(fg[1], bg[1]), blend(fg[2], bg[2])]
}

/// Computes the exact WCAG 2.1 contrast ratio `(L1 + 0.05) / (L2 + 0.05)` in `[1.0, 21.0]`.
pub fn wcag_contrast_ratio(fg: [u8; 3], bg: [u8; 3]) -> f32 {
    let l1 = relative_luminance_rgb(fg);
    let l2 = relative_luminance_rgb(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    ((hi + 0.05) / (lo + 0.05)) as f32
}

/// Non-mutating accessibility contrast hint reported when a theme pack pair falls below WCAG AA.
#[derive(Clone, Debug, PartialEq)]
pub struct ContrastHint {
    pub appearance: &'static str,
    pub pair: &'static str,
    pub ratio: f32,
    pub required: f32,
    pub message: String,
}

fn push_appearance_contrast_hints(
    out: &mut Vec<ContrastHint>,
    appearance: &'static str,
    text: [u8; 4],
    canvas: [u8; 3],
    surface: [u8; 4],
    accent: [u8; 4],
) {
    let surface_eff = composite_over(surface, canvas);
    let text_on_canvas = composite_over(text, canvas);
    let text_on_surface = composite_over(text, surface_eff);
    let accent_on_surface = composite_over(accent, surface_eff);
    let app_zh = if appearance == "light" { "浅色" } else { "深色" };

    let checks = [
        ("text_on_canvas", "文字/背景", text_on_canvas, canvas, WCAG_AA_TEXT_RATIO),
        ("text_on_surface", "文字/表面", text_on_surface, surface_eff, WCAG_AA_TEXT_RATIO),
        ("accent_on_surface", "强调色/表面", accent_on_surface, surface_eff, WCAG_AA_UI_RATIO),
    ];
    for (pair, pair_zh, fg, bg, required) in checks {
        let ratio = wcag_contrast_ratio(fg, bg);
        if ratio + 1e-4 < required {
            out.push(ContrastHint {
                appearance,
                pair,
                ratio,
                required,
                message: format!(
                    "{app_zh}模式{pair_zh}对比度 {ratio:.2}:1（建议 ≥ {required:.1}:1）"
                ),
            });
        }
    }
}

/// Evaluates `text` vs `canvas` (4.5:1), `text` vs `surface` (4.5:1), and `accent` vs `surface`
/// (3.0:1) for both `dark` and `light` palettes without altering any color in `pack`.
pub fn check_theme_pack_contrast(pack: &AmThemePackV2) -> Vec<ContrastHint> {
    let mut hints = Vec::new();
    for (appearance, spec) in [("dark", &pack.dark), ("light", &pack.light)] {
        let (Ok(text), Ok(canvas_rgba), Ok(surface), Ok(accent)) = (
            parse_hex_color(&spec.text),
            parse_hex_color(&spec.canvas),
            parse_hex_color(&spec.surface),
            parse_hex_color(&spec.accent),
        ) else {
            continue;
        };
        let base_canvas = if appearance == "light" {
            [247, 249, 252]
        } else {
            [16, 16, 19]
        };
        let canvas = composite_over(canvas_rgba, base_canvas);
        push_appearance_contrast_hints(&mut hints, appearance, text, canvas, surface, accent);
    }
    hints
}

/// Evaluates WCAG 2.1 contrast hints directly from persisted Dark & Light `CustomThemePalette`
/// slots (using built-in defaults for any unset slot) without mutating either palette.
pub fn check_palettes_contrast(
    dark: &CustomThemePalette,
    light: &CustomThemePalette,
) -> Vec<ContrastHint> {
    let mut hints = Vec::new();
    for (appearance, is_light, pal) in [("dark", false, dark), ("light", true, light)] {
        let canvas = pal.effective_rgb(ThemeColorRole::Canvas, is_light);
        let s = pal.effective_rgb(ThemeColorRole::Surface, is_light);
        let t = pal.effective_rgb(ThemeColorRole::Text, is_light);
        let a = pal.effective_rgb(ThemeColorRole::Accent, is_light);
        push_appearance_contrast_hints(
            &mut hints,
            appearance,
            [t[0], t[1], t[2], 255],
            canvas,
            [s[0], s[1], s[2], 255],
            [a[0], a[1], a[2], 255],
        );
    }
    hints
}

// ============================================================================
// `.amtheme.json` v2 Dual-Appearance Theme Pack Schema
// ============================================================================

/// Author-facing metadata passed when exporting an `.amtheme.json` v2 pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePackMeta {
    pub id: String,
    pub name: String,
    #[serde(default = "default_pack_version")]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
}

impl Default for ThemePackMeta {
    fn default() -> Self {
        Self {
            id: "local.custom-theme".to_string(),
            name: "自定义主题".to_string(),
            version: default_pack_version(),
            author: String::new(),
            description: String::new(),
        }
    }
}

/// Semantic hex colors (`#RRGGBB` or `#RRGGBBAA`) for a single appearance (Dark or Light).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeAppearanceSpec {
    pub accent: String,
    pub canvas: String,
    pub surface: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_secondary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_green: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_amber: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_red: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal_surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal_card: Option<String>,
}

impl ThemeAppearanceSpec {
    /// Builds a validated `ThemeAppearanceSpec` populated with built-in Dark or Light defaults.
    pub fn builtin_default(is_light: bool) -> Self {
        Self::from_palettes(
            is_light,
            &CustomThemePalette::default(),
            &ExtendedThemeTokens::default(),
        )
    }

    /// Exports an appearance palette pair into exact `#RRGGBB` / `#RRGGBBAA` strings.
    pub fn from_palettes(
        is_light: bool,
        pal: &CustomThemePalette,
        ext: &ExtendedThemeTokens,
    ) -> Self {
        Self {
            accent: format_hex_rgb(pal.effective_rgb(ThemeColorRole::Accent, is_light)),
            canvas: format_hex_rgb(pal.effective_rgb(ThemeColorRole::Canvas, is_light)),
            surface: format_hex_rgb(pal.effective_rgb(ThemeColorRole::Surface, is_light)),
            text: format_hex_rgb(pal.effective_rgb(ThemeColorRole::Text, is_light)),
            text_secondary: ext.text_secondary.map(format_hex_rgba),
            border: ext.border.map(format_hex_rgba),
            signal_green: ext.signal_green.map(format_hex_rgba),
            signal_amber: ext.signal_amber.map(format_hex_rgba),
            signal_red: ext.signal_red.map(format_hex_rgba),
            modal_surface: ext.modal_surface.map(format_hex_rgba),
            modal_card: ext.modal_card.map(format_hex_rgba),
        }
    }

    /// Parses and validates all required and optional colors without modifying author RGB values.
    pub fn to_palettes(
        &self,
        appearance_label: &str,
    ) -> Result<(CustomThemePalette, ExtendedThemeTokens), String> {
        let req = |field: &str, raw: &str| -> Result<[u8; 3], String> {
            parse_hex_rgb(raw).map_err(|e| format!("{appearance_label}.{field}: {e}"))
        };
        let opt = |field: &str, raw: &Option<String>| -> Result<Option<[u8; 4]>, String> {
            match raw.as_deref() {
                Some(s) if !s.trim().is_empty() => parse_hex_color(s)
                    .map(Some)
                    .map_err(|e| format!("{appearance_label}.{field}: {e}")),
                _ => Ok(None),
            }
        };
        let palette = CustomThemePalette {
            accent_rgb: Some(req("accent", &self.accent)?),
            canvas_rgb: Some(req("canvas", &self.canvas)?),
            surface_rgb: Some(req("surface", &self.surface)?),
            text_rgb: Some(req("text", &self.text)?),
        };
        let extended = ExtendedThemeTokens {
            text_secondary: opt("text_secondary", &self.text_secondary)?,
            border: opt("border", &self.border)?,
            signal_green: opt("signal_green", &self.signal_green)?,
            signal_amber: opt("signal_amber", &self.signal_amber)?,
            signal_red: opt("signal_red", &self.signal_red)?,
            modal_surface: opt("modal_surface", &self.modal_surface)?,
            modal_card: opt("modal_card", &self.modal_card)?,
        };
        Ok((palette, extended))
    }
}

/// Optional Liquid Glass tuning overrides inside [`ThemeMaterialSpec`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiquidGlassSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refraction: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispersion: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint_alpha: Option<f32>,
}

/// Optional Frosted Glass tuning overrides inside [`ThemeMaterialSpec`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrostedGlassSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_mode: Option<String>,
}

/// Optional Solid surface overrides inside [`ThemeMaterialSpec`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SolidSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_rgb: Option<String>,
}

/// Optional 3-state surface material overrides (`liquid_glass` / `frosted_glass` / `solid`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeMaterialSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liquid_glass: Option<LiquidGlassSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frosted_glass: Option<FrostedGlassSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid: Option<SolidSpec>,
}

/// Optional solid or linear-gradient application canvas background.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeBackgroundSpec {
    pub use_gradient: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient_angle_deg: Option<f32>,
}

/// Declarative `.amtheme.json` v2 dual-appearance theme pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AmThemePackV2 {
    #[serde(default = "default_theme_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default = "default_pack_version")]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub dark: ThemeAppearanceSpec,
    pub light: ThemeAppearanceSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materials: Option<ThemeMaterialSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<ThemeBackgroundSpec>,
}

impl AmThemePackV2 {
    /// Returns non-mutating WCAG 2.1 contrast hints for both `dark` and `light` palettes.
    pub fn contrast_hints(&self) -> Vec<ContrastHint> {
        check_theme_pack_contrast(self)
    }

    /// Validates schema version, metadata, hex colors, surface material keys, and numeric finiteness.
    /// Never mutates any field in `self`.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != AMTHEME_SCHEMA_VERSION {
            return Err(format!(
                "不支持的主题包 schema_version: {}（需要 {AMTHEME_SCHEMA_VERSION}）",
                self.schema_version
            ));
        }
        if self.id.trim().is_empty() {
            return Err("主题包 id 不能为空".to_string());
        }
        if self.name.trim().is_empty() {
            return Err("主题包 name 不能为空".to_string());
        }
        let _ = self.dark.to_palettes("dark")?;
        let _ = self.light.to_palettes("light")?;

        if let Some(ref mat) = self.materials {
            if let Some(ref surf) = mat.preferred_surface {
                let norm = surf.trim().to_ascii_lowercase();
                if !matches!(norm.as_str(), "liquid_glass" | "frosted_glass" | "solid") {
                    return Err(format!(
                        "materials.preferred_surface '{surf}' 无效（仅支持 liquid_glass / frosted_glass / solid）"
                    ));
                }
            }
            if let Some(ref lg) = mat.liquid_glass {
                check_opt_finite("materials.liquid_glass.refraction", lg.refraction)?;
                check_opt_finite("materials.liquid_glass.dispersion", lg.dispersion)?;
                check_opt_finite("materials.liquid_glass.tint_alpha", lg.tint_alpha)?;
                if let Some(ref hex) = lg.tint_hex {
                    if !hex.trim().is_empty() {
                        parse_hex_rgb(hex)
                            .map_err(|e| format!("materials.liquid_glass.tint_hex: {e}"))?;
                    }
                }
            }
            if let Some(ref fg) = mat.frosted_glass {
                check_opt_finite("materials.frosted_glass.opacity", fg.opacity)?;
                if let Some(ref mode) = fg.border_mode {
                    if !mode.trim().is_empty() {
                        let _ = parse_frosted_border_mode(mode)?;
                    }
                }
            }
            if let Some(ref solid) = mat.solid {
                if let Some(ref hex) = solid.card_rgb {
                    if !hex.trim().is_empty() {
                        parse_hex_rgb(hex)
                            .map_err(|e| format!("materials.solid.card_rgb: {e}"))?;
                    }
                }
            }
        }

        if let Some(ref bg) = self.background {
            if let Some(ref hex) = bg.solid_color {
                if !hex.trim().is_empty() {
                    parse_hex_rgb(hex).map_err(|e| format!("background.solid_color: {e}"))?;
                }
            }
            if let Some(ref hex) = bg.gradient_start {
                if !hex.trim().is_empty() {
                    parse_hex_rgb(hex).map_err(|e| format!("background.gradient_start: {e}"))?;
                }
            }
            if let Some(ref hex) = bg.gradient_end {
                if !hex.trim().is_empty() {
                    parse_hex_rgb(hex).map_err(|e| format!("background.gradient_end: {e}"))?;
                }
            }
            check_opt_finite("background.gradient_angle_deg", bg.gradient_angle_deg)?;
        }

        Ok(())
    }

    /// Serializes this theme pack to pretty-printed UTF-8 JSON.
    pub fn to_json_pretty(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| format!("序列化主题包失败: {e}"))
    }
}

fn check_opt_finite(field: &str, v: Option<f32>) -> Result<(), String> {
    if let Some(val) = v {
        if !val.is_finite() {
            return Err(format!("{field} 必须是有限数值"));
        }
    }
    Ok(())
}

/// Parses `frosted_glass.border_mode` into `(border_light_in_dark, border_light_in_light)`.
pub fn parse_frosted_border_mode(raw: &str) -> Result<(bool, bool), String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dark" | "black" => Ok((false, false)),
        "light" | "white" => Ok((true, true)),
        "auto" | "adaptive" => Ok((true, false)),
        "inverted" => Ok((false, true)),
        other => Err(format!(
            "materials.frosted_glass.border_mode '{other}' 无效（支持 dark / light / auto / inverted）"
        )),
    }
}

/// Formats `(border_light_in_dark, border_light_in_light)` back into a canonical `border_mode`.
#[inline]
pub const fn format_frosted_border_mode(in_dark: bool, in_light: bool) -> &'static str {
    match (in_dark, in_light) {
        (false, false) => "dark",
        (true, true) => "light",
        (true, false) => "auto",
        (false, true) => "inverted",
    }
}

fn extract_v1_appearance(
    obj: &serde_json::Map<String, serde_json::Value>,
    is_light: bool,
) -> Option<ThemeAppearanceSpec> {
    let get_str = |k: &str| obj.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let accent = get_str("accent").or_else(|| get_str("accent_hex"));
    let canvas = get_str("canvas").or_else(|| get_str("background"));
    let surface = get_str("surface").or_else(|| get_str("card"));
    let text = get_str("text").or_else(|| get_str("text_primary"));
    if accent.is_none() && canvas.is_none() && surface.is_none() && text.is_none() {
        return None;
    }
    let mut spec = ThemeAppearanceSpec::builtin_default(is_light);
    if let Some(v) = accent {
        spec.accent = v;
    }
    if let Some(v) = canvas {
        spec.canvas = v;
    }
    if let Some(v) = surface {
        spec.surface = v;
    }
    if let Some(v) = text {
        spec.text = v;
    }
    spec.text_secondary = get_str("text_secondary");
    spec.border = get_str("border");
    spec.signal_green = get_str("signal_green");
    spec.signal_amber = get_str("signal_amber");
    spec.signal_red = get_str("signal_red");
    spec.modal_surface = get_str("modal_surface");
    spec.modal_card = get_str("modal_card");
    Some(spec)
}

fn migrate_theme_pack_v1(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Result<AmThemePackV2, String> {
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("local.migrated-v1")
        .to_string();
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_string();
    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(default_pack_version);
    let author = obj
        .get("author")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let description = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let flat_dark = extract_v1_appearance(obj, false)
        .or_else(|| {
            obj.get("palette")
                .and_then(|v| v.as_object())
                .and_then(|p| extract_v1_appearance(p, false))
        })
        .or_else(|| {
            obj.get("colors")
                .and_then(|v| v.as_object())
                .and_then(|p| extract_v1_appearance(p, false))
        });
    let nested_dark = obj
        .get("dark")
        .and_then(|v| v.as_object())
        .and_then(|p| extract_v1_appearance(p, false));
    let nested_light = obj
        .get("light")
        .and_then(|v| v.as_object())
        .and_then(|p| extract_v1_appearance(p, true));

    if flat_dark.is_none() && nested_dark.is_none() && nested_light.is_none() {
        return Err(
            "主题包为旧版 schema_version 1 且缺少可迁移的颜色字段（需要升级至 v2 格式）"
                .to_string(),
        );
    }

    let dark = nested_dark
        .or(flat_dark)
        .unwrap_or_else(|| ThemeAppearanceSpec::builtin_default(false));
    let light = nested_light.unwrap_or_else(|| ThemeAppearanceSpec::builtin_default(true));
    let materials = obj
        .get("materials")
        .cloned()
        .and_then(|v| serde_json::from_value::<ThemeMaterialSpec>(v).ok());
    let background = obj
        .get("background")
        .cloned()
        .and_then(|v| serde_json::from_value::<ThemeBackgroundSpec>(v).ok());

    let migrated = AmThemePackV2 {
        schema_version: AMTHEME_SCHEMA_VERSION,
        id,
        name,
        version,
        author,
        description,
        dark,
        light,
        materials,
        background,
    };
    migrated.validate()?;
    Ok(migrated)
}

/// Parses and validates a `.amtheme.json` document.
///
/// - `schema_version == 2`: parsed directly and validated strictly.
/// - `schema_version == 1`: gracefully migrated into v2 (filling any missing peer appearance with
///   built-in defaults) or rejected with a descriptive error if no colors can be extracted.
/// - `schema_version == 0` or `> 2`: rejected with a descriptive error.
pub fn parse_theme_pack_v2(raw: &str) -> Result<AmThemePackV2, String> {
    let val: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("解析主题包 JSON 失败: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "主题包根节点必须是 JSON 对象".to_string())?;
    let version = obj
        .get("schema_version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "主题包缺少有效的整数 schema_version（需要 2）".to_string())?;
    match version {
        1 => migrate_theme_pack_v1(obj),
        2 => {
            let pack: AmThemePackV2 = serde_json::from_value(val)
                .map_err(|e| format!("主题包 v2 字段格式无效: {e}"))?;
            pack.validate()?;
            Ok(pack)
        }
        v if v > 2 => Err(format!(
            "主题包 schema_version {v} 过高，当前版本仅支持 v{AMTHEME_SCHEMA_VERSION}"
        )),
        _ => Err(format!(
            "无效的主题包 schema_version 0（需要 v{AMTHEME_SCHEMA_VERSION}）"
        )),
    }
}

/// Loads, parses, and validates an `.amtheme.json` file with bounded UTF-8 reading.
pub fn load_theme_pack_from_file(path: &Path) -> Result<AmThemePackV2, String> {
    let raw = read_bounded_utf8_file(path, MAX_THEME_PACK_BYTES)?;
    parse_theme_pack_v2(&raw)
}

/// Atomically writes an `.amtheme.json` v2 pack to `path` (honoring test-sandbox AppData guards).
pub fn save_theme_pack_to_file(path: &Path, pack: &AmThemePackV2) -> Result<(), String> {
    let json = pack.to_json_pretty()?;
    atomic_write_bytes(path, json.as_bytes())
}

// ============================================================================
// `.amlyrics.json` Lyrics Preset Schema
// ============================================================================

/// Author-facing metadata passed when exporting an `.amlyrics.json` preset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsPresetMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
}

impl Default for LyricsPresetMeta {
    fn default() -> Self {
        Self {
            id: "local.custom-lyrics".to_string(),
            name: "自定义歌词预设".to_string(),
            author: String::new(),
            description: String::new(),
        }
    }
}

/// Serializable lyrics cover clarity policy (`auto` / `compressed` / `uncompressed`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetCoverClarity {
    #[default]
    #[serde(alias = "Auto")]
    Auto,
    #[serde(alias = "Compressed")]
    Compressed,
    #[serde(alias = "Uncompressed")]
    Uncompressed,
}

/// Serializable desktop lyrics alignment (`left` / `center` / `right`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetLyricsAlign {
    #[serde(alias = "Left")]
    Left,
    #[default]
    #[serde(alias = "Center")]
    Center,
    #[serde(alias = "Right")]
    Right,
}

/// Serializable Latin letter-spacing preset (`standard` / `compact` / `tighter`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetLatinLetterSpacing {
    #[serde(alias = "Standard")]
    Standard,
    #[default]
    #[serde(alias = "Compact")]
    Compact,
    #[serde(alias = "Tighter")]
    Tighter,
}

/// Main in-app lyrics typography, layout, emphasis, and animation preset fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MainLyricsPresetSpec {
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    pub italic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_font_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latin_custom_font_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latin_custom_font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_fonts: Vec<LanguageLyricsPresetFont>,
    pub immersive: bool,
    #[serde(default = "default_true")]
    pub left_enlarged: bool,
    pub center_axis: bool,
    #[serde(default = "default_true")]
    pub show_translation: bool,
    pub auto_emphasis: bool,
    #[serde(default = "default_tagged_emphasis")]
    pub tagged_emphasis: LyricsEmphasisEffectConfig,
    #[serde(default = "default_auto_emphasis_effect")]
    pub auto_emphasis_effect: LyricsEmphasisEffectConfig,
    pub non_emphasis_effect: NonEmphasisLyricsEffect,
    pub lift_distance: LyricsLiftDistance,
    pub latin_letter_spacing: PresetLatinLetterSpacing,
    pub cover_clarity: PresetCoverClarity,
    #[serde(default = "default_true")]
    pub latin_by_word: bool,
    #[serde(default = "default_true")]
    pub latin_float: bool,
    #[serde(default = "default_true")]
    pub frontier_wave: bool,
    #[serde(default = "default_true")]
    pub cjk_shear: bool,
    #[serde(default = "default_true")]
    pub end_hold_glow: bool,
    pub free_blur: bool,
    pub blur_downsample: bool,
    #[serde(default = "default_true")]
    pub hide_trad_trans: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LanguageLyricsPresetFont {
    pub language_tag: String,
    pub font_file: Option<String>,
    pub font_family: Option<String>,
}

impl Default for MainLyricsPresetSpec {
    fn default() -> Self {
        Self {
            font_scale: default_font_scale(),
            font_weight: default_font_weight(),
            italic: false,
            custom_font_file: None,
            custom_font_family: None,
            latin_custom_font_file: None,
            latin_custom_font_family: None,
            language_fonts: Vec::new(),
            immersive: false,
            left_enlarged: true,
            center_axis: false,
            show_translation: true,
            auto_emphasis: false,
            tagged_emphasis: default_tagged_emphasis(),
            auto_emphasis_effect: default_auto_emphasis_effect(),
            non_emphasis_effect: NonEmphasisLyricsEffect::None,
            lift_distance: LyricsLiftDistance::Large,
            latin_letter_spacing: PresetLatinLetterSpacing::Compact,
            cover_clarity: PresetCoverClarity::Auto,
            latin_by_word: true,
            latin_float: true,
            frontier_wave: true,
            cjk_shear: true,
            end_hold_glow: true,
            free_blur: false,
            blur_downsample: false,
            hide_trad_trans: true,
        }
    }
}

/// Desktop floating lyrics overlay style preset fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopLyricsPresetSpec {
    #[serde(default = "default_desktop_font_size")]
    pub font_size: f32,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    #[serde(default = "default_desktop_opacity")]
    pub opacity: f32,
    #[serde(default = "default_desktop_glow_intensity")]
    pub glow_intensity: f32,
    pub above_taskbar: bool,
    #[serde(default = "default_true")]
    pub float_enabled: bool,
    #[serde(default = "default_true")]
    pub glow_enabled: bool,
    #[serde(default = "default_true")]
    pub multi_vocal: bool,
    pub single_line: bool,
    #[serde(default = "default_true")]
    pub show_translation: bool,
    #[serde(default = "default_true")]
    pub outline_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sung_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsung_color: Option<String>,
    pub align: PresetLyricsAlign,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_font_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_font_family: Option<String>,
}

impl Default for DesktopLyricsPresetSpec {
    fn default() -> Self {
        Self {
            font_size: default_desktop_font_size(),
            font_weight: default_font_weight(),
            opacity: default_desktop_opacity(),
            glow_intensity: default_desktop_glow_intensity(),
            above_taskbar: false,
            float_enabled: true,
            glow_enabled: true,
            multi_vocal: true,
            single_line: false,
            show_translation: true,
            outline_enabled: true,
            sung_color: None,
            unsung_color: None,
            align: PresetLyricsAlign::Center,
            custom_font_path: None,
            custom_font_family: None,
        }
    }
}

/// Declarative `.amlyrics.json` lyrics preset bundle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AmLyricsPreset {
    #[serde(default = "default_lyrics_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub main: MainLyricsPresetSpec,
    pub desktop: DesktopLyricsPresetSpec,
}

impl Default for AmLyricsPreset {
    fn default() -> Self {
        Self {
            schema_version: AMLYRICS_SCHEMA_VERSION,
            id: "local.custom-lyrics".to_string(),
            name: "自定义歌词预设".to_string(),
            author: String::new(),
            description: String::new(),
            main: MainLyricsPresetSpec::default(),
            desktop: DesktopLyricsPresetSpec::default(),
        }
    }
}

impl AmLyricsPreset {
    /// Validates schema version, metadata, optional hex colors, and numeric finiteness.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != AMLYRICS_SCHEMA_VERSION {
            return Err(format!(
                "不支持的歌词预设 schema_version: {}（需要 {AMLYRICS_SCHEMA_VERSION}）",
                self.schema_version
            ));
        }
        if self.id.trim().is_empty() {
            return Err("歌词预设 id 不能为空".to_string());
        }
        if self.name.trim().is_empty() {
            return Err("歌词预设 name 不能为空".to_string());
        }
        if !self.main.font_scale.is_finite() {
            return Err("main.font_scale 必须是有限数值".to_string());
        }
        if !self.desktop.font_size.is_finite() {
            return Err("desktop.font_size 必须是有限数值".to_string());
        }
        if !self.desktop.opacity.is_finite() {
            return Err("desktop.opacity 必须是有限数值".to_string());
        }
        if !self.desktop.glow_intensity.is_finite() {
            return Err("desktop.glow_intensity 必须是有限数值".to_string());
        }
        if let Some(ref hex) = self.desktop.sung_color {
            if !hex.trim().is_empty() {
                parse_hex_rgb(hex).map_err(|e| format!("desktop.sung_color: {e}"))?;
            }
        }
        if let Some(ref hex) = self.desktop.unsung_color {
            if !hex.trim().is_empty() {
                parse_hex_rgb(hex).map_err(|e| format!("desktop.unsung_color: {e}"))?;
            }
        }
        Ok(())
    }

    /// Serializes this lyrics preset to pretty-printed UTF-8 JSON.
    pub fn to_json_pretty(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| format!("序列化歌词预设失败: {e}"))
    }
}

/// Parses and validates an `.amlyrics.json` document.
pub fn parse_lyrics_preset(raw: &str) -> Result<AmLyricsPreset, String> {
    let preset: AmLyricsPreset = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("解析歌词预设 JSON 失败: {e}"))?;
    preset.validate()?;
    Ok(preset)
}

/// Loads, parses, and validates an `.amlyrics.json` file with bounded UTF-8 reading.
pub fn load_lyrics_preset_from_file(path: &Path) -> Result<AmLyricsPreset, String> {
    let raw = read_bounded_utf8_file(path, MAX_LYRICS_PRESET_BYTES)?;
    parse_lyrics_preset(&raw)
}

/// Atomically writes an `.amlyrics.json` preset to `path`.
pub fn save_lyrics_preset_to_file(path: &Path, preset: &AmLyricsPreset) -> Result<(), String> {
    let json = preset.to_json_pretty()?;
    atomic_write_bytes(path, json.as_bytes())
}

// ============================================================================
// Safe Custom Font Resolution (DirectWrite `probe_custom_font_family`)
// ============================================================================

/// Outcome of validating a custom font referenced by an `.amlyrics.json` preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontResolution {
    /// Preset requested the default built-in system font.
    Default,
    /// Font file passed containment, symlink/junction, and DirectWrite validation.
    Resolved { path: PathBuf, family: String },
    /// Font could not be validated safely; caller keeps default font and surfaces `reason`.
    Fallback { reason: String },
}

/// Outcome of applying an `.amlyrics.json` preset onto `AppSettings`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricsPresetApplyOutcome {
    pub main_font: FontResolution,
    pub latin_font: FontResolution,
    pub language_fonts: Vec<(String, FontResolution)>,
    pub desktop_font: FontResolution,
}

#[cfg(target_os = "windows")]
fn is_inside_windows_fonts_dir(canon_candidate: &Path) -> bool {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let Ok(canon_fonts) = std::fs::canonicalize(windir.join("Fonts")) else {
        return false;
    };
    let cand_lower = canon_candidate.to_string_lossy().to_ascii_lowercase();
    let mut fonts_lower = canon_fonts.to_string_lossy().to_ascii_lowercase();
    if !fonts_lower.ends_with('\\') {
        fonts_lower.push('\\');
    }
    cand_lower.starts_with(&fonts_lower)
}

/// Safely resolves a preset font reference using DirectWrite `probe_custom_font_family`.
///
/// - Relative references require `preset_dir`, reject `..` / root / prefix components and
///   symlinks/junctions, and verify containment via `std::fs::canonicalize`.
/// - Absolute references when `preset_dir` is `Some` are only accepted if they resolve inside
///   `preset_dir` or the Windows system `Fonts` directory.
/// - Never panics and never applies an invalid, missing, or escaping font.
pub fn resolve_preset_font(preset_dir: Option<&Path>, font_ref: Option<&str>) -> FontResolution {
    let Some(raw) = font_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return FontResolution::Default;
    };
    if raw.contains('\0') {
        return FontResolution::Fallback {
            reason: "字体路径包含非法 NUL 字符".to_string(),
        };
    }

    let managed_dir = crate::paths::custom_fonts_dir();
    let (preset_dir, raw) = if let Some(name) = raw.strip_prefix("managed:") {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
            return FontResolution::Fallback { reason: "无效的本地字体引用".to_string() };
        }
        (Some(managed_dir.as_path()), name)
    } else {
        (preset_dir, raw)
    };
    let ref_path = Path::new(raw);
    let candidate = if ref_path.is_absolute() {
        let Ok(canon_cand) = std::fs::canonicalize(ref_path) else {
            return FontResolution::Fallback {
                reason: format!("找不到字体文件：{raw}"),
            };
        };
        if let Some(dir) = preset_dir {
            let inside_dir = std::fs::canonicalize(dir)
                .map(|cd| canon_cand.starts_with(&cd) && canon_cand != cd)
                .unwrap_or(false);
            #[cfg(target_os = "windows")]
            let inside_sys_fonts = is_inside_windows_fonts_dir(&canon_cand);
            #[cfg(not(target_os = "windows"))]
            let inside_sys_fonts = false;
            if !inside_dir && !inside_sys_fonts {
                return FontResolution::Fallback {
                    reason: format!("字体路径超出预设目录范围：{raw}"),
                };
            }
            if inside_dir {
                match std::fs::symlink_metadata(ref_path) {
                    Ok(meta) if is_reparse_point(&meta) => {
                        return FontResolution::Fallback {
                            reason: "拒绝加载符号链接或联接字体文件".to_string(),
                        };
                    }
                    Ok(_) => {}
                    Err(_) => {
                        return FontResolution::Fallback {
                            reason: format!("找不到字体文件：{raw}"),
                        };
                    }
                }
            }
        }
        ref_path.to_path_buf()
    } else {
        let Some(dir) = preset_dir else {
            return FontResolution::Fallback {
                reason: "相对字体路径缺少预设根目录".to_string(),
            };
        };
        let mut saw_normal = false;
        for comp in ref_path.components() {
            match comp {
                Component::Normal(_) => saw_normal = true,
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return FontResolution::Fallback {
                        reason: format!("字体路径试图越界访问：{raw}"),
                    };
                }
            }
        }
        if !saw_normal {
            return FontResolution::Fallback {
                reason: format!("无效的相对字体路径：{raw}"),
            };
        }
        let Ok(canon_dir) = std::fs::canonicalize(dir) else {
            return FontResolution::Fallback {
                reason: "预设根目录不存在或无法解析".to_string(),
            };
        };
        let joined = dir.join(ref_path);
        match std::fs::symlink_metadata(&joined) {
            Ok(meta) if is_reparse_point(&meta) => {
                return FontResolution::Fallback {
                    reason: "拒绝加载符号链接或联接字体文件".to_string(),
                };
            }
            Ok(_) => {}
            Err(_) => {
                return FontResolution::Fallback {
                    reason: format!("找不到字体文件：{raw}"),
                };
            }
        }
        let Ok(canon_cand) = std::fs::canonicalize(&joined) else {
            return FontResolution::Fallback {
                reason: format!("无法解析字体路径：{raw}"),
            };
        };
        if !canon_cand.starts_with(&canon_dir) || canon_cand == canon_dir {
            return FontResolution::Fallback {
                reason: format!("字体路径解析后超出预设目录：{raw}"),
            };
        }
        joined
    };

    #[cfg(target_os = "windows")]
    {
        match crate::d2d_renderer::probe_custom_font_family(&candidate) {
            Ok(family) => FontResolution::Resolved {
                path: candidate,
                family,
            },
            Err(reason) => FontResolution::Fallback { reason },
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = candidate;
        FontResolution::Fallback {
            reason: "当前平台不支持 DirectWrite 字体探测".to_string(),
        }
    }
}

// ============================================================================
// Plugin Discovery Integration Helpers
// ============================================================================

/// Returns `true` if a discovered plugin summary is a loadable theme pack plugin.
pub fn is_loadable_theme_plugin(summary: &PluginSummary) -> bool {
    let matches_kind = summary.kind == PluginKind::Theme
        || summary.capabilities.contains(&PluginCapability::Theme);
    matches_kind
        && summary.manifest.is_some()
        && !matches!(
            summary.status,
            PluginRuntimeStatus::InvalidManifest { .. } | PluginRuntimeStatus::BypassedSafeMode
        )
}

/// Returns `true` if a discovered plugin summary is a loadable lyrics preset plugin.
pub fn is_loadable_lyrics_preset_plugin(summary: &PluginSummary) -> bool {
    let matches_kind = summary.kind == PluginKind::LyricsPreset
        || summary
            .capabilities
            .contains(&PluginCapability::LyricsPreset);
    matches_kind
        && summary.manifest.is_some()
        && !matches!(
            summary.status,
            PluginRuntimeStatus::InvalidManifest { .. } | PluginRuntimeStatus::BypassedSafeMode
        )
}

/// Resolves and verifies that a plugin's `manifest.entry` stays strictly inside `summary.dir`.
pub fn resolve_plugin_entry_file(summary: &PluginSummary) -> Result<PathBuf, String> {
    let manifest = summary
        .manifest
        .as_ref()
        .ok_or_else(|| format!("插件 '{}' 缺少有效清单", summary.id))?;
    let rel = manifest
        .entry
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("插件 '{}' 未声明 entry 文件", summary.id))?;
    if rel.contains('\0') {
        return Err("插件 entry 包含非法 NUL 字符".to_string());
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("插件 '{}' 的 entry 路径越界: {rel}", summary.id));
    }
    let canon_dir = std::fs::canonicalize(&summary.dir)
        .map_err(|e| format!("无法解析插件目录 '{}': {e}", summary.id))?;
    let entry = summary.dir.join(rel_path);
    let sym = std::fs::symlink_metadata(&entry)
        .map_err(|e| format!("无法访问插件入口文件 '{rel}': {e}"))?;
    if is_reparse_point(&sym) {
        return Err(format!("插件 '{}' 的 entry 不能为符号链接或联接", summary.id));
    }
    let canon_entry = std::fs::canonicalize(&entry)
        .map_err(|e| format!("无法解析插件入口文件 '{rel}': {e}"))?;
    if !canon_entry.starts_with(&canon_dir) || canon_entry == canon_dir {
        return Err(format!("插件 '{}' 的 entry 解析后越界: {rel}", summary.id));
    }
    if !canon_entry.is_file() {
        return Err(format!("插件 '{}' 的 entry 不是常规文件: {rel}", summary.id));
    }
    Ok(entry)
}

/// Loads and validates an `.amtheme.json` v2 pack from a discovered [`PluginSummary`].
pub fn load_theme_pack_from_plugin(summary: &PluginSummary) -> Result<AmThemePackV2, String> {
    if !is_loadable_theme_plugin(summary) {
        return Err(format!("插件 '{}' 不是可用的主题包插件", summary.id));
    }
    let entry = resolve_plugin_entry_file(summary)?;
    let mut pack = load_theme_pack_from_file(&entry)?;
    if pack.id.trim().is_empty() {
        pack.id = summary.id.clone();
    }
    Ok(pack)
}

/// Loads and validates an `.amlyrics.json` preset from a discovered [`PluginSummary`],
/// returning `(preset, preset_dir)` for safe relative font resolution.
pub fn load_lyrics_preset_from_plugin(
    summary: &PluginSummary,
) -> Result<(AmLyricsPreset, PathBuf), String> {
    if !is_loadable_lyrics_preset_plugin(summary) {
        return Err(format!("插件 '{}' 不是可用的歌词预设插件", summary.id));
    }
    let entry = resolve_plugin_entry_file(summary)?;
    let preset = load_lyrics_preset_from_file(&entry)?;
    let preset_dir = entry
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| summary.dir.clone());
    Ok((preset, preset_dir))
}

// ============================================================================
// Bidirectional `AppSettings` Conversion (Windows full-app)
// ============================================================================

#[cfg(target_os = "windows")]
mod app_settings_bridge {
    use super::*;
    use crate::app_ui::{AppSettings, LyricsCoverClarityMode};
    use crate::custom_bg::CustomBgMode;
    use crate::d2d_renderer::{
        LyricsFontStyle, LyricsLatinLetterSpacing, UiSurfaceStyle, MAX_FROSTED_GLASS_OPACITY,
        MIN_FROSTED_GLASS_OPACITY,
    };
    use crate::desktop_lyrics::{
        clamp_font_size, clamp_font_weight, clamp_glow_intensity, clamp_opacity, DesktopLyricsAlign,
    };
    use crate::liquid_glass_gpu::GlassUserTint;

    impl From<LyricsCoverClarityMode> for PresetCoverClarity {
        fn from(m: LyricsCoverClarityMode) -> Self {
            match m {
                LyricsCoverClarityMode::Auto => Self::Auto,
                LyricsCoverClarityMode::Compressed => Self::Compressed,
                LyricsCoverClarityMode::Uncompressed => Self::Uncompressed,
            }
        }
    }

    impl From<PresetCoverClarity> for LyricsCoverClarityMode {
        fn from(m: PresetCoverClarity) -> Self {
            match m {
                PresetCoverClarity::Auto => Self::Auto,
                PresetCoverClarity::Compressed => Self::Compressed,
                PresetCoverClarity::Uncompressed => Self::Uncompressed,
            }
        }
    }

    impl From<DesktopLyricsAlign> for PresetLyricsAlign {
        fn from(a: DesktopLyricsAlign) -> Self {
            match a {
                DesktopLyricsAlign::Left => Self::Left,
                DesktopLyricsAlign::Center => Self::Center,
                DesktopLyricsAlign::Right => Self::Right,
            }
        }
    }

    impl From<PresetLyricsAlign> for DesktopLyricsAlign {
        fn from(a: PresetLyricsAlign) -> Self {
            match a {
                PresetLyricsAlign::Left => Self::Left,
                PresetLyricsAlign::Center => Self::Center,
                PresetLyricsAlign::Right => Self::Right,
            }
        }
    }

    impl From<LyricsLatinLetterSpacing> for PresetLatinLetterSpacing {
        fn from(s: LyricsLatinLetterSpacing) -> Self {
            match s {
                LyricsLatinLetterSpacing::Standard => Self::Standard,
                LyricsLatinLetterSpacing::Compact => Self::Compact,
                LyricsLatinLetterSpacing::Tighter => Self::Tighter,
            }
        }
    }

    impl From<PresetLatinLetterSpacing> for LyricsLatinLetterSpacing {
        fn from(s: PresetLatinLetterSpacing) -> Self {
            match s {
                PresetLatinLetterSpacing::Standard => Self::Standard,
                PresetLatinLetterSpacing::Compact => Self::Compact,
                PresetLatinLetterSpacing::Tighter => Self::Tighter,
            }
        }
    }

    /// Exports current appearance settings into a validated `.amtheme.json` v2 theme pack.
    pub fn export_theme_pack_v2(settings: &AppSettings, meta: ThemePackMeta) -> AmThemePackV2 {
        let surface_str = match settings.effective_surface_style() {
            UiSurfaceStyle::LiquidGlass => "liquid_glass",
            UiSurfaceStyle::FrostedGlass => "frosted_glass",
            UiSurfaceStyle::Solid => "solid",
        };
        let border_mode = format_frosted_border_mode(
            settings.frosted_glass_border_light_in_dark,
            settings.frosted_glass_border_light_in_light,
        );
        let materials = Some(ThemeMaterialSpec {
            preferred_surface: Some(surface_str.to_string()),
            liquid_glass: Some(LiquidGlassSpec {
                refraction: Some(settings.liquid_glass_refraction),
                dispersion: Some(settings.liquid_glass_dispersion),
                tint_hex: settings.liquid_glass_tint_rgb.map(format_hex_rgb),
                tint_alpha: Some(settings.liquid_glass_tint_alpha),
            }),
            frosted_glass: Some(FrostedGlassSpec {
                opacity: Some(settings.frosted_glass_opacity),
                border_mode: Some(border_mode.to_string()),
            }),
            solid: settings.custom_solid_card_rgb.map(|rgb| SolidSpec {
                card_rgb: Some(format_hex_rgb(rgb)),
            }),
        });
        let background = match settings.custom_bg_mode {
            CustomBgMode::SolidColor => Some(if settings.custom_bg_gradient_enabled {
                ThemeBackgroundSpec {
                    use_gradient: true,
                    solid_color: None,
                    gradient_start: Some(format_hex_rgb(settings.custom_bg_color)),
                    gradient_end: Some(format_hex_rgb(settings.custom_bg_gradient_end_color)),
                    gradient_angle_deg: Some(settings.custom_bg_gradient_angle_deg),
                }
            } else {
                ThemeBackgroundSpec {
                    use_gradient: false,
                    solid_color: Some(format_hex_rgb(settings.custom_bg_color)),
                    gradient_start: None,
                    gradient_end: None,
                    gradient_angle_deg: None,
                }
            }),
            CustomBgMode::Default | CustomBgMode::CustomMedia => None,
        };
        AmThemePackV2 {
            schema_version: AMTHEME_SCHEMA_VERSION,
            id: if meta.id.trim().is_empty() {
                "local.custom-theme".to_string()
            } else {
                meta.id.trim().to_string()
            },
            name: if meta.name.trim().is_empty() {
                "自定义主题".to_string()
            } else {
                meta.name.trim().to_string()
            },
            version: if meta.version.trim().is_empty() {
                default_pack_version()
            } else {
                meta.version.trim().to_string()
            },
            author: meta.author,
            description: meta.description,
            dark: ThemeAppearanceSpec::from_palettes(
                false,
                &settings.custom_theme_dark,
                &settings.custom_theme_extended_dark,
            ),
            light: ThemeAppearanceSpec::from_palettes(
                true,
                &settings.custom_theme_light,
                &settings.custom_theme_extended_light,
            ),
            materials,
            background,
        }
    }

    /// Validates and applies an `.amtheme.json` v2 pack onto `settings`, returning non-mutating
    /// WCAG 2.1 contrast hints. The author's exact RGB values are stored verbatim without alteration.
    pub fn apply_theme_pack_v2(
        settings: &mut AppSettings,
        pack: &AmThemePackV2,
    ) -> Result<Vec<ContrastHint>, String> {
        pack.validate()?;
        let (dark_pal, dark_ext) = pack.dark.to_palettes("dark")?;
        let (light_pal, light_ext) = pack.light.to_palettes("light")?;
        let hints = check_theme_pack_contrast(pack);

        settings.active_theme_pack_id = Some(pack.id.trim().to_string());
        settings.active_theme_pack_name = Some(pack.name.trim().to_string());
        settings.custom_theme_dark = dark_pal;
        settings.custom_theme_light = light_pal;
        settings.custom_theme_extended_dark = dark_ext;
        settings.custom_theme_extended_light = light_ext;
        let is_light = settings.theme_mode.resolve_is_light();
        settings.custom_accent_rgb = if is_light {
            light_pal.accent_rgb
        } else {
            dark_pal.accent_rgb
        };
        settings.custom_solid_card_rgb = None;

        if let Some(ref mat) = pack.materials {
            if let Some(ref surf) = mat.preferred_surface {
                match surf.trim().to_ascii_lowercase().as_str() {
                    "liquid_glass" => settings.set_surface_style(UiSurfaceStyle::LiquidGlass),
                    "frosted_glass" => settings.set_surface_style(UiSurfaceStyle::FrostedGlass),
                    "solid" => settings.set_surface_style(UiSurfaceStyle::Solid),
                    _ => {}
                }
            }
            if let Some(ref lg) = mat.liquid_glass {
                if let Some(refr) = lg.refraction {
                    settings.liquid_glass_refraction = refr.clamp(0.0, 1.8);
                }
                if let Some(disp) = lg.dispersion {
                    settings.liquid_glass_dispersion = disp.clamp(0.0, 2.0);
                }
                if let Some(ref hex) = lg.tint_hex {
                    if hex.trim().is_empty() {
                        settings.liquid_glass_tint_rgb = None;
                    } else {
                        settings.liquid_glass_tint_rgb = Some(parse_hex_rgb(hex)?);
                    }
                }
                if let Some(alpha) = lg.tint_alpha {
                    settings.liquid_glass_tint_alpha = GlassUserTint::clamped_alpha(alpha);
                }
            }
            if let Some(ref fg) = mat.frosted_glass {
                if let Some(op) = fg.opacity {
                    settings.frosted_glass_opacity =
                        op.clamp(MIN_FROSTED_GLASS_OPACITY, MAX_FROSTED_GLASS_OPACITY);
                }
                if let Some(ref mode) = fg.border_mode {
                    if !mode.trim().is_empty() {
                        let (in_dark, in_light) = parse_frosted_border_mode(mode)?;
                        settings.frosted_glass_border_light_in_dark = in_dark;
                        settings.frosted_glass_border_light_in_light = in_light;
                    }
                }
            }
            if let Some(ref solid) = mat.solid {
                if let Some(ref hex) = solid.card_rgb {
                    if !hex.trim().is_empty() {
                        settings.custom_solid_card_rgb = Some(parse_hex_rgb(hex)?);
                    }
                }
            }
        }

        if let Some(ref bg) = pack.background {
            if bg.use_gradient {
                let start = bg
                    .gradient_start
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(bg.solid_color.as_deref().filter(|s| !s.trim().is_empty()));
                if let Some(s_hex) = start {
                    settings.custom_bg_color = parse_hex_rgb(s_hex)?;
                }
                if let Some(e_hex) = bg.gradient_end.as_deref().filter(|s| !s.trim().is_empty()) {
                    settings.custom_bg_gradient_end_color = parse_hex_rgb(e_hex)?;
                }
                if let Some(angle) = bg.gradient_angle_deg {
                    settings.custom_bg_gradient_angle_deg = angle.rem_euclid(360.0);
                }
                settings.custom_bg_gradient_mid_color = None;
                settings.custom_bg_gradient_enabled = true;
                settings.custom_bg_mode = CustomBgMode::SolidColor;
            } else if let Some(s_hex) = bg.solid_color.as_deref().filter(|s| !s.trim().is_empty()) {
                settings.custom_bg_color = parse_hex_rgb(s_hex)?;
                settings.custom_bg_gradient_enabled = false;
                settings.custom_bg_gradient_mid_color = None;
                settings.custom_bg_mode = CustomBgMode::SolidColor;
            } else {
                settings.custom_bg_gradient_enabled = false;
                settings.custom_bg_mode = CustomBgMode::Default;
            }
        }

        settings.sync_theme_globals();
        Ok(hints)
    }

    /// Preserve a local selection when the preset is saved outside the managed font folder.
    fn export_font_ref(path: String) -> Option<String> {
        if path.is_empty() {
            return None;
        }
        let file = Path::new(&path);
        if file.parent() == Some(crate::paths::custom_fonts_dir().as_path()) {
            if let Some(name) = file.file_name().and_then(|name| name.to_str()) {
                return Some(format!("managed:{name}"));
            }
        }
        Some(path)
    }

    /// Exports current main & desktop lyrics settings into an `.amlyrics.json` preset.
    pub fn export_lyrics_preset(settings: &AppSettings, meta: LyricsPresetMeta) -> AmLyricsPreset {
        let font = settings.lyrics_font_style.normalized();
        AmLyricsPreset {
            schema_version: AMLYRICS_SCHEMA_VERSION,
            id: if meta.id.trim().is_empty() {
                "local.custom-lyrics".to_string()
            } else {
                meta.id.trim().to_string()
            },
            name: if meta.name.trim().is_empty() {
                "自定义歌词预设".to_string()
            } else {
                meta.name.trim().to_string()
            },
            author: meta.author,
            description: meta.description,
            main: MainLyricsPresetSpec {
                font_scale: font.lyrics_font_scale,
                font_weight: font.lyrics_font_weight,
                italic: font.lyrics_font_italic,
                custom_font_file: export_font_ref(font.lyrics_custom_font_path),
                custom_font_family: (!font.lyrics_custom_font_family.is_empty())
                    .then_some(font.lyrics_custom_font_family),
                latin_custom_font_file: export_font_ref(font.lyrics_latin_custom_font_path),
                latin_custom_font_family: (!font
                    .lyrics_latin_custom_font_family
                    .is_empty())
                .then_some(font.lyrics_latin_custom_font_family),
                language_fonts: font
                    .language_fonts
                    .into_iter()
                    .map(|font| LanguageLyricsPresetFont {
                        language_tag: font.language_tag,
                        font_file: export_font_ref(font.font_path),
                        font_family: Some(font.font_family),
                    })
                    .collect(),
                immersive: settings.lyrics_immersive_mode,
                left_enlarged: settings.lyrics_left_enlarged,
                center_axis: settings.lyrics_center_axis,
                show_translation: settings.lyrics_show_translation,
                auto_emphasis: settings.lyrics_auto_emphasis,
                tagged_emphasis: settings.lyrics_tagged_emphasis_fx,
                auto_emphasis_effect: settings.lyrics_auto_emphasis_fx,
                non_emphasis_effect: settings.lyrics_non_emphasis_effect,
                lift_distance: settings.lyrics_lift_distance,
                latin_letter_spacing: settings.lyrics_latin_letter_spacing.into(),
                cover_clarity: settings.lyrics_cover_clarity.into(),
                latin_by_word: settings.lyrics_latin_by_word,
                latin_float: settings.lyrics_latin_long_word_float,
                frontier_wave: settings.lyrics_frontier_wave,
                cjk_shear: settings.lyrics_cjk_wave_shear,
                end_hold_glow: settings.lyrics_end_hold_glow,
                free_blur: settings.lyrics_free_blur,
                blur_downsample: settings.lyrics_blur_downsample,
                hide_trad_trans: settings.lyrics_auto_hide_trad_zh_translation,
            },
            desktop: DesktopLyricsPresetSpec {
                font_size: clamp_font_size(settings.desktop_lyrics_font_size),
                font_weight: clamp_font_weight(settings.desktop_lyrics_font_weight),
                opacity: clamp_opacity(settings.desktop_lyrics_opacity),
                glow_intensity: clamp_glow_intensity(settings.desktop_lyrics_glow_intensity),
                above_taskbar: settings.desktop_lyrics_above_taskbar,
                float_enabled: settings.desktop_lyrics_float_enabled,
                glow_enabled: settings.desktop_lyrics_glow_enabled,
                multi_vocal: settings.desktop_lyrics_multi_vocal_enabled,
                single_line: settings.desktop_lyrics_single_line,
                show_translation: settings.desktop_lyrics_show_translation,
                outline_enabled: settings.desktop_lyrics_outline_enabled,
                sung_color: settings.desktop_lyrics_sung_color.map(format_hex_rgb),
                unsung_color: settings.desktop_lyrics_unsung_color.map(format_hex_rgb),
                align: settings.desktop_lyrics_align.into(),
                custom_font_path: None,
                custom_font_family: None,
            },
        }
    }

    /// Validates and applies an `.amlyrics.json` preset onto `settings`, resolving any custom font
    /// safely via DirectWrite `probe_custom_font_family` (falling back cleanly on invalid fonts).
    pub fn apply_lyrics_preset(
        settings: &mut AppSettings,
        preset: &AmLyricsPreset,
        preset_dir: Option<&Path>,
    ) -> Result<LyricsPresetApplyOutcome, String> {
        preset.validate()?;

        let main_font = resolve_preset_font(preset_dir, preset.main.custom_font_file.as_deref());
        let latin_font = resolve_preset_font(
            preset_dir,
            preset.main.latin_custom_font_file.as_deref(),
        );
        let language_font_results: Vec<(String, FontResolution)> = preset
            .main
            .language_fonts
            .iter()
            .map(|profile| (
                profile.language_tag.clone(),
                resolve_preset_font(preset_dir, profile.font_file.as_deref()),
            ))
            .collect();
        let desktop_font =
            resolve_preset_font(preset_dir, preset.desktop.custom_font_path.as_deref());

        let (font_path, font_family) = match &main_font {
            FontResolution::Resolved { path, family } => {
                (path.to_string_lossy().into_owned(), family.clone())
            }
            FontResolution::Default | FontResolution::Fallback { .. } => {
                (String::new(), String::new())
            }
        };
        let (latin_font_path, latin_font_family) = match &latin_font {
            FontResolution::Resolved { path, family } => {
                (path.to_string_lossy().into_owned(), family.clone())
            }
            FontResolution::Default | FontResolution::Fallback { .. } => {
                (String::new(), String::new())
            }
        };

        let language_fonts = language_font_results.iter()
            .filter_map(|(tag, result)| match result {
                FontResolution::Resolved { path, family } => Some(crate::d2d_renderer::LanguageLyricsFont {
                    language_tag: tag.clone(),
                    font_path: path.to_string_lossy().into_owned(),
                    font_family: family.clone(),
                }),
                FontResolution::Default | FontResolution::Fallback { .. } => None,
            })
            .collect();
        settings.lyrics_font_style = LyricsFontStyle {
            lyrics_font_scale: preset.main.font_scale,
            lyrics_font_weight: preset.main.font_weight,
            lyrics_font_italic: preset.main.italic,
            lyrics_custom_font_path: font_path,
            lyrics_custom_font_family: font_family,
            lyrics_latin_custom_font_path: latin_font_path,
            lyrics_latin_custom_font_family: latin_font_family,
            language_fonts,
        }
        .normalized();

        settings.lyrics_immersive_mode = preset.main.immersive;
        settings.lyrics_left_enlarged = preset.main.left_enlarged;
        settings.lyrics_center_axis = preset.main.center_axis;
        settings.lyrics_show_translation = preset.main.show_translation;
        settings.lyrics_auto_emphasis = preset.main.auto_emphasis;
        settings.lyrics_tagged_emphasis_fx = preset.main.tagged_emphasis;
        settings.lyrics_auto_emphasis_fx = preset.main.auto_emphasis_effect;
        settings.lyrics_non_emphasis_effect = preset.main.non_emphasis_effect;
        settings.lyrics_lift_distance = preset.main.lift_distance;
        settings.lyrics_latin_letter_spacing = preset.main.latin_letter_spacing.into();
        settings.lyrics_cover_clarity = preset.main.cover_clarity.into();
        settings.lyrics_latin_by_word = preset.main.latin_by_word;
        settings.lyrics_latin_long_word_float = preset.main.latin_float;
        settings.lyrics_frontier_wave = preset.main.frontier_wave;
        settings.lyrics_cjk_wave_shear = preset.main.cjk_shear;
        settings.lyrics_end_hold_glow = preset.main.end_hold_glow;
        settings.lyrics_free_blur = preset.main.free_blur;
        settings.lyrics_blur_downsample = preset.main.blur_downsample;
        settings.lyrics_auto_hide_trad_zh_translation = preset.main.hide_trad_trans;

        settings.desktop_lyrics_font_size = clamp_font_size(preset.desktop.font_size);
        settings.desktop_lyrics_font_weight = clamp_font_weight(preset.desktop.font_weight);
        settings.desktop_lyrics_opacity = clamp_opacity(preset.desktop.opacity);
        settings.desktop_lyrics_glow_intensity =
            clamp_glow_intensity(preset.desktop.glow_intensity);
        settings.desktop_lyrics_above_taskbar = preset.desktop.above_taskbar;
        settings.desktop_lyrics_float_enabled = preset.desktop.float_enabled;
        settings.desktop_lyrics_glow_enabled = preset.desktop.glow_enabled;
        settings.desktop_lyrics_multi_vocal_enabled = preset.desktop.multi_vocal;
        settings.desktop_lyrics_single_line = preset.desktop.single_line;
        settings.desktop_lyrics_show_translation = preset.desktop.show_translation;
        settings.desktop_lyrics_outline_enabled = preset.desktop.outline_enabled;
        settings.desktop_lyrics_sung_color = match preset
            .desktop
            .sung_color
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(hex) => Some(parse_hex_rgb(hex)?),
            None => None,
        };
        settings.desktop_lyrics_unsung_color = match preset
            .desktop
            .unsung_color
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(hex) => Some(parse_hex_rgb(hex)?),
            None => None,
        };
        settings.desktop_lyrics_align = preset.desktop.align.into();

        Ok(LyricsPresetApplyOutcome {
            main_font,
            latin_font,
            language_fonts: language_font_results,
            desktop_font,
        })
    }
}

#[cfg(target_os = "windows")]
pub use app_settings_bridge::{
    apply_lyrics_preset, apply_theme_pack_v2, export_lyrics_preset, export_theme_pack_v2,
};

// ============================================================================
// Native Win32 Open / Save File Dialog Helpers
// ============================================================================

/// Ensures an exported file path ends with the expected double extension (e.g. `.amtheme.json`).
pub fn ensure_suffix(path: PathBuf, suffix: &str) -> PathBuf {
    let lower_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if lower_name.ends_with(&suffix.to_ascii_lowercase()) {
        return path;
    }
    let mut os = path.into_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(target_os = "windows")]
mod win_dialogs {
    use std::path::PathBuf;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn pick_open(owner_hwnd: usize, filter_str: &str) -> Option<PathBuf> {
        let _modal = crate::watchdog::enter_modal_pause();
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let _com = ComGuard(hr.is_ok());
            let mut buf = [0u16; 4096];
            let filter: Vec<u16> = filter_str.encode_utf16().collect();
            let hwnd = if owner_hwnd != 0 {
                HWND(owner_hwnd as *mut std::ffi::c_void)
            } else {
                HWND::default()
            };
            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: hwnd,
                lpstrFilter: PCWSTR(filter.as_ptr()),
                lpstrFile: PWSTR(buf.as_mut_ptr()),
                nMaxFile: buf.len() as u32,
                Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            if GetOpenFileNameW(&mut ofn).as_bool() {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
                if end > 0 {
                    return Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])));
                }
            }
            None
        }
    }

    fn pick_save(owner_hwnd: usize, filter_str: &str, default_name: &str) -> Option<PathBuf> {
        let _modal = crate::watchdog::enter_modal_pause();
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let _com = ComGuard(hr.is_ok());
            let mut buf = vec![0u16; 4096];
            for (i, u) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
                buf[i] = u;
            }
            let filter: Vec<u16> = filter_str.encode_utf16().collect();
            let def_ext: Vec<u16> = "json\0".encode_utf16().collect();
            let hwnd = if owner_hwnd != 0 {
                HWND(owner_hwnd as *mut std::ffi::c_void)
            } else {
                HWND::default()
            };
            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: hwnd,
                lpstrFilter: PCWSTR(filter.as_ptr()),
                lpstrFile: PWSTR(buf.as_mut_ptr()),
                nMaxFile: buf.len() as u32,
                lpstrDefExt: PCWSTR(def_ext.as_ptr()),
                Flags: OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            if GetSaveFileNameW(&mut ofn).as_bool() {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
                if end > 0 {
                    return Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])));
                }
            }
            None
        }
    }

    /// Opens a native file dialog to pick an `.amtheme.json` file.
    pub fn pick_open_theme_pack_dialog(owner_hwnd: usize) -> Option<PathBuf> {
        pick_open(
            owner_hwnd,
            "AM-Light 主题包 (*.amtheme.json)\0*.amtheme.json\0JSON 文件 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0",
        )
    }

    /// Opens a native save dialog for exporting an `.amtheme.json` file.
    pub fn pick_save_theme_pack_dialog(owner_hwnd: usize, default_name: &str) -> Option<PathBuf> {
        pick_save(
            owner_hwnd,
            "AM-Light 主题包 (*.amtheme.json)\0*.amtheme.json\0JSON 文件 (*.json)\0*.json\0\0",
            default_name,
        )
    }

    /// Opens a native file dialog to pick an `.amlyrics.json` file.
    pub fn pick_open_lyrics_preset_dialog(owner_hwnd: usize) -> Option<PathBuf> {
        pick_open(
            owner_hwnd,
            "AM-Light 歌词预设 (*.amlyrics.json)\0*.amlyrics.json\0JSON 文件 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0",
        )
    }

    /// Opens a native save dialog for exporting an `.amlyrics.json` file.
    pub fn pick_save_lyrics_preset_dialog(
        owner_hwnd: usize,
        default_name: &str,
    ) -> Option<PathBuf> {
        pick_save(
            owner_hwnd,
            "AM-Light 歌词预设 (*.amlyrics.json)\0*.amlyrics.json\0JSON 文件 (*.json)\0*.json\0\0",
            default_name,
        )
    }
}

#[cfg(target_os = "windows")]
pub use win_dialogs::{
    pick_open_lyrics_preset_dialog, pick_open_theme_pack_dialog, pick_save_lyrics_preset_dialog,
    pick_save_theme_pack_dialog,
};

// ============================================================================
// Tests & Offscreen Direct2D Visual Proof
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;
    use crate::theme::{AppThemeMode, Color, ScopedDarkTheme, Theme};

    struct ThemeResetGuard {
        prev_light: bool,
    }

    impl ThemeResetGuard {
        fn new() -> Self {
            let prev_light = Theme::is_light();
            Theme::reset_custom_palettes();
            Self { prev_light }
        }
    }

    impl Drop for ThemeResetGuard {
        fn drop(&mut self) {
            Theme::reset_custom_palettes();
            Theme::set_light_mode(self.prev_light);
        }
    }

    fn sample_midnight_cobalt_pack() -> AmThemePackV2 {
        AmThemePackV2 {
            schema_version: 2,
            id: "com.example.midnight-cobalt".to_string(),
            name: "Midnight Cobalt".to_string(),
            version: "2.1.0".to_string(),
            author: "AM-Light QA".to_string(),
            description: "Dual-appearance deep cobalt & crisp porcelain ice pack.".to_string(),
            dark: ThemeAppearanceSpec {
                accent: "#4DA3FF".to_string(),
                canvas: "#091224".to_string(),
                surface: "#12213D".to_string(),
                text: "#EDF4FF".to_string(),
                text_secondary: Some("#A9C2E8".to_string()),
                border: Some("#4DA3FF38".to_string()),
                signal_green: Some("#36D399".to_string()),
                signal_amber: Some("#FBBF24".to_string()),
                signal_red: Some("#F87171".to_string()),
                modal_surface: Some("#0F1E38EB".to_string()),
                modal_card: Some("#172C50CC".to_string()),
            },
            light: ThemeAppearanceSpec {
                accent: "#0B5ED7".to_string(),
                canvas: "#EBF2FC".to_string(),
                surface: "#F8FBFF".to_string(),
                text: "#10203A".to_string(),
                text_secondary: Some("#3B5278".to_string()),
                border: Some("#10203A24".to_string()),
                signal_green: Some("#15803D".to_string()),
                signal_amber: Some("#B45309".to_string()),
                signal_red: Some("#B91C1C".to_string()),
                modal_surface: Some("#F4F8FFF2".to_string()),
                modal_card: Some("#FFFFFF".to_string()),
            },
            materials: Some(ThemeMaterialSpec {
                preferred_surface: Some("frosted_glass".to_string()),
                liquid_glass: Some(LiquidGlassSpec {
                    refraction: Some(1.25),
                    dispersion: Some(0.85),
                    tint_hex: Some("#4DA3FF".to_string()),
                    tint_alpha: Some(0.22),
                }),
                frosted_glass: Some(FrostedGlassSpec {
                    opacity: Some(0.72),
                    border_mode: Some("auto".to_string()),
                }),
                solid: Some(SolidSpec {
                    card_rgb: Some("#152542".to_string()),
                }),
            }),
            background: Some(ThemeBackgroundSpec {
                use_gradient: true,
                solid_color: None,
                gradient_start: Some("#0B1933".to_string()),
                gradient_end: Some("#1E123B".to_string()),
                gradient_angle_deg: Some(142.0),
            }),
        }
    }

    #[test]
    fn theme_pack_v2_round_trip_and_version_migration() {
        let _guard = ThemeResetGuard::new();
        let tmp = ScopedTestDataDir::temp_unique("p3_theme_rt");
        let pack = sample_midnight_cobalt_pack();

        let path = tmp.root().join("midnight-cobalt.amtheme.json");
        save_theme_pack_to_file(&path, &pack).expect("save v2 pack");
        let loaded = load_theme_pack_from_file(&path).expect("load v2 pack");
        assert_eq!(loaded, pack);

        // Apply to AppSettings and export back across all 3 surface styles.
        #[cfg(target_os = "windows")]
        {
            let mut settings = crate::app_ui::AppSettings::default();
            let hints = settings.apply_theme_pack_v2(&loaded).expect("apply v2");
            assert!(hints.is_empty(), "expected 0 hints, got {hints:?}");
            assert_eq!(
                settings.active_theme_pack_id.as_deref(),
                Some("com.example.midnight-cobalt")
            );
            assert_eq!(
                settings.effective_surface_style(),
                crate::d2d_renderer::UiSurfaceStyle::FrostedGlass
            );
            assert!(settings.frosted_glass_border_light_in_dark);
            assert!(!settings.frosted_glass_border_light_in_light);
            assert_eq!(settings.custom_solid_card_rgb, Some([0x15, 0x25, 0x42]));
            assert_eq!(settings.custom_bg_mode, crate::custom_bg::CustomBgMode::SolidColor);
            assert!(settings.custom_bg_gradient_enabled);
            assert_eq!(settings.custom_bg_color, [0x0B, 0x19, 0x33]);
            assert_eq!(settings.custom_bg_gradient_end_color, [0x1E, 0x12, 0x3B]);
            assert!((settings.custom_bg_gradient_angle_deg - 142.0).abs() < 1e-4);

            let exported = settings.export_theme_pack_v2(ThemePackMeta {
                id: pack.id.clone(),
                name: pack.name.clone(),
                version: pack.version.clone(),
                author: pack.author.clone(),
                description: pack.description.clone(),
            });
            assert_eq!(exported.dark, pack.dark);
            assert_eq!(exported.light, pack.light);
            assert_eq!(exported.materials, pack.materials);
            assert_eq!(exported.background, pack.background);

            // Cycle preferred_surface across liquid_glass and solid and verify round-trip.
            for (name, expected_style) in [
                ("liquid_glass", crate::d2d_renderer::UiSurfaceStyle::LiquidGlass),
                ("solid", crate::d2d_renderer::UiSurfaceStyle::Solid),
            ] {
                let mut variant = pack.clone();
                variant.materials.as_mut().unwrap().preferred_surface = Some(name.to_string());
                settings.apply_theme_pack_v2(&variant).expect("apply surface variant");
                assert_eq!(settings.effective_surface_style(), expected_style);
                if expected_style == crate::d2d_renderer::UiSurfaceStyle::Solid {
                    assert_eq!(Theme::card_surface(), Color::rgb(0x15, 0x25, 0x42));
                }
            }
        }

        // Schema v1 migrates gracefully into v2.
        let v1_json = r##"{
            "schema_version": 1,
            "id": "com.legacy.ocean",
            "name": "Legacy Ocean",
            "accent": "#3898FF",
            "canvas": "#0A1220",
            "surface": "#121E32",
            "text": "#ECF4FF"
        }"##;
        let migrated = parse_theme_pack_v2(v1_json).expect("v1 migration");
        assert_eq!(migrated.schema_version, 2);
        assert_eq!(migrated.dark.accent, "#3898FF");
        assert_eq!(migrated.light, ThemeAppearanceSpec::builtin_default(true));

        // Invalid schema v1 (no colors), v0, and v3 fail with clear errors.
        assert!(parse_theme_pack_v2(r#"{"schema_version":1,"id":"empty"}"#).is_err());
        assert!(parse_theme_pack_v2(r#"{"schema_version":0}"#).is_err());
        assert!(parse_theme_pack_v2(r#"{"schema_version":3}"#).is_err());
        assert!(parse_hex_color("123456").is_err());
        assert!(parse_hex_color("#FFF").is_err());
        assert!(parse_hex_color("#GGGGGG").is_err());
    }

    #[test]
    fn wcag_contrast_checker_is_exact_and_never_mutates_author_colors() {
        let _guard = ThemeResetGuard::new();
        let max_ratio = wcag_contrast_ratio([255, 255, 255], [0, 0, 0]);
        assert!((max_ratio - 21.0).abs() < 1e-4, "expected 21.0, got {max_ratio}");
        let min_ratio = wcag_contrast_ratio([120, 120, 120], [120, 120, 120]);
        assert!((min_ratio - 1.0).abs() < 1e-4);

        let high_contrast = AmThemePackV2 {
            schema_version: 2,
            id: "com.example.hc".to_string(),
            name: "High Contrast".to_string(),
            version: "1.0.0".to_string(),
            author: String::new(),
            description: String::new(),
            dark: ThemeAppearanceSpec {
                accent: "#00E5FF".to_string(),
                canvas: "#000000".to_string(),
                surface: "#111111".to_string(),
                text: "#FFFFFF".to_string(),
                ..Default::default()
            },
            light: ThemeAppearanceSpec {
                accent: "#0044CC".to_string(),
                canvas: "#FFFFFF".to_string(),
                surface: "#F5F5F5".to_string(),
                text: "#000000".to_string(),
                ..Default::default()
            },
            materials: None,
            background: None,
        };
        assert!(check_theme_pack_contrast(&high_contrast).is_empty());

        let low_contrast = AmThemePackV2 {
            schema_version: 2,
            id: "com.example.low".to_string(),
            name: "Foggy Pastel".to_string(),
            version: "1.0.0".to_string(),
            author: "Artist".to_string(),
            description: String::new(),
            dark: ThemeAppearanceSpec {
                accent: "#3A3E48".to_string(),
                canvas: "#202226".to_string(),
                surface: "#282B30".to_string(),
                text: "#4E525C".to_string(),
                ..Default::default()
            },
            light: ThemeAppearanceSpec {
                accent: "#F5B8C8".to_string(),
                canvas: "#F6F6F8".to_string(),
                surface: "#FFFFFF".to_string(),
                text: "#C4C6CC".to_string(),
                ..Default::default()
            },
            materials: None,
            background: None,
        };
        let snapshot = low_contrast.clone();
        let hints = check_theme_pack_contrast(&low_contrast);
        assert_eq!(hints.len(), 6, "all 6 dark+light pairs should warn: {hints:?}");
        assert_eq!(low_contrast, snapshot, "checker must never mutate pack");

        #[cfg(target_os = "windows")]
        {
            let mut settings = crate::app_ui::AppSettings::default();
            settings.theme_mode = AppThemeMode::Dark;
            Theme::set_light_mode(false);
            let applied_hints = settings.apply_theme_pack_v2(&low_contrast).expect("apply low");
            assert_eq!(applied_hints.len(), 6);
            // Author's exact unmodified RGB values preserved in AppSettings AND Theme globals!
            assert_eq!(settings.custom_theme_dark.text_rgb, Some([0x4E, 0x52, 0x5C]));
            assert_eq!(settings.custom_theme_dark.accent_rgb, Some([0x3A, 0x3E, 0x48]));
            assert_eq!(settings.custom_theme_light.text_rgb, Some([0xC4, 0xC6, 0xCC]));
            assert_eq!(settings.custom_theme_light.accent_rgb, Some([0xF5, 0xB8, 0xC8]));
            assert_eq!(Theme::text_primary(), Color::rgb(0x4E, 0x52, 0x5C));
            assert_eq!(Theme::accent(), Color::rgb(0x3A, 0x3E, 0x48));

            Theme::set_light_mode(true);
            assert_eq!(Theme::text_primary(), Color::rgb(0xC4, 0xC6, 0xCC));
            assert_eq!(Theme::accent(), Color::rgb(0xF5, 0xB8, 0xC8));
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn lyrics_preset_round_trip_and_safe_font_resolution() {
        let tmp = ScopedTestDataDir::temp_unique("p3_lyrics_rt");
        let preset_dir = tmp.root().join("preset_bundle");
        let outside_dir = tmp.root().join("outside");
        std::fs::create_dir_all(preset_dir.join("fonts")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("evil.ttf"), b"not-a-real-font-outside").unwrap();
        std::fs::write(preset_dir.join("fonts").join("corrupt.ttf"), b"corrupt-garbage-bytes")
            .unwrap();

        // Reject escaping path, missing font, corrupt font, and absolute path outside preset_dir.
        assert!(matches!(
            resolve_preset_font(Some(&preset_dir), Some("../outside/evil.ttf")),
            FontResolution::Fallback { .. }
        ));
        assert!(matches!(
            resolve_preset_font(
                Some(&preset_dir),
                Some(outside_dir.join("evil.ttf").to_str().unwrap())
            ),
            FontResolution::Fallback { .. }
        ));
        assert!(matches!(
            resolve_preset_font(Some(&preset_dir), Some("fonts/missing.ttf")),
            FontResolution::Fallback { .. }
        ));
        assert!(matches!(
            resolve_preset_font(Some(&preset_dir), Some("fonts/corrupt.ttf")),
            FontResolution::Fallback { .. }
        ));
        assert_eq!(resolve_preset_font(Some(&preset_dir), None), FontResolution::Default);

        // Real Windows system font resolves cleanly when present.
        let segoe = Path::new(r"C:\Windows\Fonts\segoeui.ttf");
        if segoe.is_file() {
            match resolve_preset_font(Some(&preset_dir), Some(r"C:\Windows\Fonts\segoeui.ttf")) {
                FontResolution::Resolved { family, .. } => {
                    assert!(!family.is_empty(), "expected non-empty DirectWrite family name");
                }
                other => panic!("expected Segoe UI to resolve, got {other:?}"),
            }
            // Copy into preset_dir/fonts and verify contained relative path resolves too.
            let bundled = preset_dir.join("fonts").join("segoeui.ttf");
            std::fs::copy(segoe, &bundled).unwrap();
            match resolve_preset_font(Some(&preset_dir), Some("fonts/segoeui.ttf")) {
                FontResolution::Resolved { path, family } => {
                    assert_eq!(path, bundled);
                    assert!(!family.is_empty());
                }
                other => panic!("expected bundled relative font to resolve, got {other:?}"),
            }
        }

        // Bidirectional AppSettings round-trip preserving independent tagged vs auto emphasis,
        // cover clarity, and desktop lyrics fields.
        let mut src = crate::app_ui::AppSettings::default();
        src.lyrics_font_style.lyrics_font_scale = 1.25;
        src.lyrics_font_style.lyrics_font_weight = 600;
        src.lyrics_font_style.lyrics_font_italic = true;
        src.lyrics_immersive_mode = true;
        src.lyrics_auto_emphasis = true;
        src.lyrics_tagged_emphasis_fx = LyricsEmphasisEffectConfig {
            glow: true,
            scale: false,
            float_lift: true,
        };
        src.lyrics_auto_emphasis_fx = LyricsEmphasisEffectConfig {
            glow: false,
            scale: true,
            float_lift: false,
        };
        src.lyrics_non_emphasis_effect = NonEmphasisLyricsEffect::GlowOnly;
        src.lyrics_lift_distance = LyricsLiftDistance::Medium;
        src.lyrics_cover_clarity = crate::app_ui::LyricsCoverClarityMode::Uncompressed;
        src.lyrics_latin_by_word = false;
        src.lyrics_latin_long_word_float = false;
        src.lyrics_frontier_wave = false;
        src.lyrics_cjk_wave_shear = false;
        src.lyrics_end_hold_glow = false;
        src.lyrics_free_blur = true;
        src.lyrics_auto_hide_trad_zh_translation = false;
        src.desktop_lyrics_font_size = 34.0;
        src.desktop_lyrics_font_weight = 400;
        src.desktop_lyrics_opacity = 0.82;
        src.desktop_lyrics_glow_intensity = 0.45;
        src.desktop_lyrics_above_taskbar = true;
        src.desktop_lyrics_float_enabled = false;
        src.desktop_lyrics_glow_enabled = false;
        src.desktop_lyrics_multi_vocal_enabled = false;
        src.desktop_lyrics_single_line = true;
        src.desktop_lyrics_show_translation = false;
        src.desktop_lyrics_outline_enabled = false;
        src.desktop_lyrics_sung_color = Some([56, 152, 255]);
        src.desktop_lyrics_unsung_color = Some([220, 232, 248]);
        src.desktop_lyrics_align = crate::desktop_lyrics::DesktopLyricsAlign::Left;

        if segoe.is_file() {
            let (managed, family) = crate::d2d_renderer::import_custom_font_file(segoe).unwrap();
            src.lyrics_font_style.language_fonts.push(crate::d2d_renderer::LanguageLyricsFont {
                language_tag: "el".into(),
                font_path: managed.to_string_lossy().into_owned(),
                font_family: family,
            });
        }
        let exported = src.export_lyrics_preset(LyricsPresetMeta {
            id: "com.example.cinema".to_string(),
            name: "Cinema Lyrics".to_string(),
            author: "QA".to_string(),
            description: "Round-trip test".to_string(),
        });
        let file = preset_dir.join("cinema.amlyrics.json");
        save_lyrics_preset_to_file(&file, &exported).expect("save preset");
        let parsed = load_lyrics_preset_from_file(&file).expect("load preset");
        assert_eq!(parsed, exported);

        let mut dst = crate::app_ui::AppSettings::default();
        let outcome = dst
            .apply_lyrics_preset(&parsed, Some(&preset_dir))
            .expect("apply preset");
        assert_eq!(dst.lyrics_font_style.language_fonts, src.lyrics_font_style.language_fonts);
        assert_eq!(outcome.main_font, FontResolution::Default);
        assert!((dst.lyrics_font_style.lyrics_font_scale - 1.25).abs() < 1e-4);
        assert_eq!(dst.lyrics_font_style.lyrics_font_weight, 600);
        assert!(dst.lyrics_font_style.lyrics_font_italic);
        assert!(dst.lyrics_immersive_mode);
        assert!(dst.lyrics_auto_emphasis);
        assert_eq!(dst.lyrics_tagged_emphasis_fx, src.lyrics_tagged_emphasis_fx);
        assert_eq!(dst.lyrics_auto_emphasis_fx, src.lyrics_auto_emphasis_fx);
        assert_eq!(dst.lyrics_non_emphasis_effect, NonEmphasisLyricsEffect::GlowOnly);
        assert_eq!(dst.lyrics_lift_distance, LyricsLiftDistance::Medium);
        assert_eq!(
            dst.lyrics_cover_clarity,
            crate::app_ui::LyricsCoverClarityMode::Uncompressed
        );
        assert!(!dst.lyrics_latin_by_word);
        assert!(!dst.lyrics_latin_long_word_float);
        assert!(!dst.lyrics_frontier_wave);
        assert!(!dst.lyrics_cjk_wave_shear);
        assert!(!dst.lyrics_end_hold_glow);
        assert!(dst.lyrics_free_blur);
        assert!(!dst.lyrics_auto_hide_trad_zh_translation);
        assert!((dst.desktop_lyrics_font_size - 34.0).abs() < 1e-4);
        assert_eq!(dst.desktop_lyrics_font_weight, 400);
        assert!((dst.desktop_lyrics_opacity - 0.82).abs() < 1e-4);
        assert!((dst.desktop_lyrics_glow_intensity - 0.45).abs() < 1e-4);
        assert!(dst.desktop_lyrics_above_taskbar);
        assert!(!dst.desktop_lyrics_float_enabled);
        assert!(!dst.desktop_lyrics_glow_enabled);
        assert!(!dst.desktop_lyrics_multi_vocal_enabled);
        assert!(dst.desktop_lyrics_single_line);
        assert!(!dst.desktop_lyrics_show_translation);
        assert!(!dst.desktop_lyrics_outline_enabled);
        assert_eq!(dst.desktop_lyrics_sung_color, Some([56, 152, 255]));
        assert_eq!(dst.desktop_lyrics_unsung_color, Some([220, 232, 248]));
        assert_eq!(
            dst.desktop_lyrics_align,
            crate::desktop_lyrics::DesktopLyricsAlign::Left
        );

        assert!(matches!(
            resolve_preset_font(Some(&preset_dir), Some("managed:../outside/evil.ttf")),
            FontResolution::Fallback { .. }
        ));
        // Corrupt font in preset never gets written to AppSettings.
        let mut bad_font = parsed;
        bad_font.main.custom_font_file = Some("../outside/evil.ttf".to_string());
        let bad_outcome = dst
            .apply_lyrics_preset(&bad_font, Some(&preset_dir))
            .expect("apply with fallback");
        assert!(matches!(bad_outcome.main_font, FontResolution::Fallback { .. }));
        assert!(dst.lyrics_font_style.lyrics_custom_font_path.is_empty());
        assert!(dst.lyrics_font_style.lyrics_custom_font_family.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dark_light_switch_activates_matching_pack_and_modal_tokens() {
        let _guard = ThemeResetGuard::new();
        let default_dark_modal = Theme::modal_tokens_for(false);
        let default_light_modal = Theme::modal_tokens_for(true);

        let pack = sample_midnight_cobalt_pack();
        let mut settings = crate::app_ui::AppSettings::default();
        settings.theme_mode = AppThemeMode::Dark;
        Theme::set_light_mode(false);
        settings.apply_theme_pack_v2(&pack).expect("apply pack");

        assert_eq!(Theme::bg_primary(), Color::rgb(0x09, 0x12, 0x24));
        assert_eq!(Theme::accent(), Color::rgb(0x4D, 0xA3, 0xFF));
        assert_eq!(Theme::signal_green(), Color::rgb(0x36, 0xD3, 0x99));
        assert_eq!(Theme::signal_amber(), Color::rgb(0xFB, 0xBF, 0x24));
        assert_eq!(Theme::signal_red(), Color::rgb(0xF8, 0x71, 0x71));
        assert_eq!(
            Theme::modal_surface(),
            Color::rgba(0x0F, 0x1E, 0x38, 0xEB as f32 / 255.0)
        );
        let dark_modal = Theme::modal_tokens_for(false);
        assert_ne!(dark_modal, default_dark_modal);
        assert_eq!(dark_modal.text_primary, Color::rgb(0xED, 0xF4, 0xFF));
        assert_eq!(
            dark_modal.card_fill,
            Color::rgba(0x17, 0x2C, 0x50, 0xCC as f32 / 255.0)
        );

        // Switching to Light activates the paired Light palette & Light modal tokens.
        settings.theme_mode = AppThemeMode::Light;
        Theme::set_light_mode(true);
        settings.sync_theme_globals();
        assert_eq!(Theme::bg_primary(), Color::rgb(0xEB, 0xF2, 0xFC));
        assert_eq!(Theme::accent(), Color::rgb(0x0B, 0x5E, 0xD7));
        assert_eq!(Theme::signal_red(), Color::rgb(0xB9, 0x1C, 0x1C));
        let light_modal = Theme::modal_tokens_for(true);
        assert_ne!(light_modal, default_light_modal);
        assert_ne!(light_modal, dark_modal);
        assert_eq!(light_modal.text_primary, Color::rgb(0x10, 0x20, 0x3A));
        assert_eq!(light_modal.card_fill, Color::rgb(0xFF, 0xFF, 0xFF));

        // Even inside ScopedDarkTheme (e.g. Lyrics Overlay), modal_tokens_for still honors the pack.
        {
            let _lyrics_dark = ScopedDarkTheme::enter();
            assert_eq!(Theme::modal_tokens_for(false), dark_modal);
            assert_eq!(Theme::modal_tokens_for(true), light_modal);
        }

        // Clearing pack restores exact byte-for-byte default modal tokens.
        Theme::reset_custom_palettes();
        assert_eq!(Theme::modal_tokens_for(false), default_dark_modal);
        assert_eq!(Theme::modal_tokens_for(true), default_light_modal);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn offscreen_d2d_proof_theme_v2_dual_appearance_and_comments_modal() {
        use crate::app_ui::settings_nav::SettingsSectionId;
        use crate::app_ui::{AppUi, PageRoute, UiAction};
        use crate::comments::{
            CommentPlatform, CommentSortTab, CommentTrackQuery, CommentsPageResult, SongCommentItem,
        };
        use crate::d2d_renderer::{D2DRenderer, UiSurfaceStyle};
        use crate::i18n::{self, AppLanguage};
        use crate::plugins::PluginManifest;

        let _theme_guard = ThemeResetGuard::new();
        let tmp = ScopedTestDataDir::temp_unique("p3_d2d_proof");

        // Install a discovered theme plugin inside the isolated temp dir (never %APPDATA%).
        let plugin_dir = tmp.root().join("plugins").join("com.example.sakura-ink");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let sakura_pack = AmThemePackV2 {
            schema_version: 2,
            id: "com.example.sakura-ink".to_string(),
            name: "Sakura Ink".to_string(),
            version: "2.0.0".to_string(),
            author: "AM-Light".to_string(),
            description: "Indigo night sakura paired with warm blush paper.".to_string(),
            dark: ThemeAppearanceSpec {
                accent: "#FF7AA8".to_string(),
                canvas: "#141022".to_string(),
                surface: "#211A36".to_string(),
                text: "#FBF4F8".to_string(),
                text_secondary: Some("#D4C2DA".to_string()),
                border: Some("#FF7AA83D".to_string()),
                signal_green: Some("#4ADE80".to_string()),
                signal_amber: Some("#FBBF24".to_string()),
                signal_red: Some("#FB7185".to_string()),
                modal_surface: Some("#1D1631EE".to_string()),
                modal_card: Some("#2A2044D8".to_string()),
            },
            light: ThemeAppearanceSpec {
                // Intentionally soft sakura pink accent on porcelain paper (~2.2:1) so the
                // non-mutating WCAG contrast hint pill renders while keeping text crisp (~14:1).
                accent: "#F28FB0".to_string(),
                canvas: "#F9EFF3".to_string(),
                surface: "#FFF9FB".to_string(),
                text: "#351624".to_string(),
                text_secondary: Some("#6F4357".to_string()),
                border: Some("#6F435729".to_string()),
                signal_green: Some("#15803D".to_string()),
                signal_amber: Some("#B45309".to_string()),
                signal_red: Some("#BE123C".to_string()),
                modal_surface: Some("#FFF7FAF4".to_string()),
                modal_card: Some("#FFFFFF".to_string()),
            },
            materials: Some(ThemeMaterialSpec {
                preferred_surface: Some("liquid_glass".to_string()),
                liquid_glass: Some(LiquidGlassSpec {
                    refraction: Some(1.15),
                    dispersion: Some(0.95),
                    tint_hex: Some("#FF7AA8".to_string()),
                    tint_alpha: Some(0.18),
                }),
                frosted_glass: Some(FrostedGlassSpec {
                    opacity: Some(0.74),
                    border_mode: Some("auto".to_string()),
                }),
                solid: Some(SolidSpec {
                    card_rgb: Some("#251D3D".to_string()),
                }),
            }),
            background: Some(ThemeBackgroundSpec {
                use_gradient: true,
                solid_color: None,
                gradient_start: Some("#1B1230".to_string()),
                gradient_end: Some("#361534".to_string()),
                gradient_angle_deg: Some(135.0),
            }),
        };
        save_theme_pack_to_file(&plugin_dir.join("sakura-ink.amtheme.json"), &sakura_pack)
            .expect("write sakura pack");

        let (hwnd, com_init) = unsafe {
            use windows::core::w;
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightP3ThemeProof"),
                WS_POPUP,
                -32000,
                -32000,
                1280,
                820,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
        renderer.resize(1280, 820, 1.0);

        let proof_dir = std::env::var_os("AM_LIGHT_P3_PROOF_DIR").map(PathBuf::from);
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
        }

        let mut ui = AppUi::new(0);
        ui.settings.language = AppLanguage::ZhCn;
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.sidebar_open_spring.snap(1.0);
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;
        ui.plugins_ui.test_only = true;
        ui.plugins_ui.loaded_once = true;
        ui.plugins_ui.plugins = vec![PluginSummary {
            id: "com.example.sakura-ink".to_string(),
            name: "Sakura Ink".to_string(),
            version: "2.0.0".to_string(),
            author: "AM-Light".to_string(),
            description: "Indigo night sakura".to_string(),
            kind: PluginKind::Theme,
            capabilities: vec![PluginCapability::Theme],
            dir: plugin_dir.clone(),
            manifest: Some(PluginManifest {
                id: "com.example.sakura-ink".to_string(),
                name: "Sakura Ink".to_string(),
                version: "2.0.0".to_string(),
                kind: PluginKind::Theme,
                capabilities: vec![PluginCapability::Theme],
                entry: Some("sakura-ink.amtheme.json".to_string()),
                ..PluginManifest::default()
            }),
            enabled: true,
            trusted: true,
            status: PluginRuntimeStatus::Ready,
            requires_trust: false,
        }];
        ui.plugins_ui.bump_rev();

        // Apply discovered theme pack plugin via UiAction.
        ui.execute_action(UiAction::ApplyDiscoveredThemePlugin(
            "com.example.sakura-ink".to_string(),
        ));
        assert_eq!(
            ui.settings.active_theme_pack_id.as_deref(),
            Some("com.example.sakura-ink")
        );
        assert_eq!(
            ui.settings.custom_theme_light.accent_rgb,
            Some([0xF2, 0x8F, 0xB0]),
            "low-contrast light accent must remain verbatim"
        );

        // Open Settings -> Appearance and verify Lyrics subpage layout/debug_assert too.
        ui.settings_nav
            .open_subpage_instant(SettingsSectionId::Lyrics);
        ui.banner_text = None;
        ui.banner_toast_spring.snap(0.0);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ImportLyricsPresetFile)));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ExportLyricsPresetFile)));

        ui.settings_nav
            .open_subpage_instant(SettingsSectionId::Appearance);
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;

        // Populate Comments modal with sample entries (including initial avatar fallback).
        let _ = ui.comments_modal.open_for(
            CommentTrackQuery {
                title: "夜樱与星海".to_string(),
                artist: "Sakura Quartet".to_string(),
                duration_sec: 214.0,
                ..Default::default()
            },
            CommentPlatform::Ncm,
        );
        let ep = ui.comments_modal.epoch;
        let tk = ui.comments_modal.track_key.clone();
        assert!(ui.comments_modal.ingest(
            ep,
            &tk,
            CommentsPageResult {
                platform: CommentPlatform::Ncm,
                tab: CommentSortTab::Hot,
                resolved_song_id: "sakura-demo-1".to_string(),
                hot_total: Some(1284),
                latest_total: Some(4620),
                page: 1,
                page_size: 20,
                total_pages: 65,
                items: vec![
                    SongCommentItem {
                        id: "1".into(),
                        user_name: "星野千夏".into(),
                        avatar_url: String::new(),
                        content: "深靛夜色配上柔和樱粉的语义配色，在液态玻璃评论弹窗里层次非常清晰。".into(),
                        time_text: "2026/04/12".into(),
                        ip_location: "来自京都".into(),
                        liked_count: 1842,
                    },
                    SongCommentItem {
                        id: "2".into(),
                        user_name: "Kurogane".into(),
                        avatar_url: String::new(),
                        content: "前奏钢琴响起那一刻整张专辑的氛围就立住了，循环了一整个晚上。".into(),
                        time_text: "2026/04/15".into(),
                        ip_location: "来自上海".into(),
                        liked_count: 936,
                    },
                    SongCommentItem {
                        id: "3".into(),
                        user_name: "林间薄雾".into(),
                        avatar_url: String::new(),
                        content: "副歌尾音和弦转换太温柔了，建议配着桌面悬浮歌词一起听。".into(),
                        time_text: "2026/04/18".into(),
                        ip_location: "来自杭州".into(),
                        liked_count: 412,
                    },
                ],
                error: None,
            }
        ));
        ui.comments_modal.open_t = 1.0;

        // 1. Dark + LiquidGlass + open Comments modal over themed gradient & Appearance page.
        ui.settings.theme_mode = AppThemeMode::Dark;
        ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);
        ui.banner_text = None;
        ui.banner_toast_spring.snap(0.0);
        for _ in 0..2 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p3_theme_v2_dark_liquid_1280x820.png"))
                .expect("save p3_theme_v2_dark_liquid_1280x820.png");
        }

        // 2. Light + FrostedGlass + Settings Appearance (import/export, discovered chip, WCAG hint pill).
        ui.comments_modal.close();
        ui.comments_modal.open_t = 0.0;
        ui.settings.theme_mode = AppThemeMode::Light;
        ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
        // Use a light porcelain gradient so Light + FrostedGlass stays bright & harmonious.
        ui.settings.custom_bg_color = [0xF9, 0xEF, 0xF3];
        ui.settings.custom_bg_gradient_end_color = [0xEE, 0xF0, 0xFC];
        ui.settings.custom_bg_dim = 0.0;
        Theme::set_light_mode(true);
        renderer.set_light_mode(true);
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        for _ in 0..2 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ImportThemePackFile)));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ExportThemePackFile)));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            &h.action,
            UiAction::ApplyDiscoveredThemePlugin(id) if id == "com.example.sakura-ink"
        )));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p3_theme_v2_light_frosted_1280x820.png"))
                .expect("save p3_theme_v2_light_frosted_1280x820.png");
        }

        // 3. Dark + Solid surface style (with solid.card_rgb applied on Settings Appearance).
        ui.settings.theme_mode = AppThemeMode::Dark;
        ui.settings.set_surface_style(UiSurfaceStyle::Solid);
        ui.settings.custom_bg_color = [0x1B, 0x12, 0x30];
        ui.settings.custom_bg_gradient_end_color = [0x36, 0x15, 0x34];
        ui.settings.custom_bg_dim = 0.32;
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);
        for _ in 0..2 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p3_theme_v2_dark_solid_1280x820.png"))
                .expect("save p3_theme_v2_dark_solid_1280x820.png");
        }

        drop(renderer);
        unsafe {
            use windows::Win32::System::Com::CoUninitialize;
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }
}
