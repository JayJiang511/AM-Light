//! Custom Background Engine for AM-Light.
//!
//! Supports:
//! - Solid custom color (`CustomBgMode::SolidColor`, rendered via GPU dithered ambient pass)
//! - Static raster images (`.png`, `.jpg`, `.jpeg`, `.bmp`, `.webp`, `.tif`, `.tiff`, `.ico`) via WIC
//! - Animated raster images (`.gif`, animated `.webp`) via WIC multi-frame decoder with per-frame
//!   disposal & delay timing
//! - Static & Animated Vector SVG (`.svg`): pure-Rust bounded XML + CSS `@keyframes` + SMIL
//!   (`<animate>`, `<animateTransform>`, `<animateMotion>`) evaluator rendered directly onto
//!   Direct2D vector geometry & gradient brushes at native HiDPI crispness
//! - Looping video files (`.mp4`, `.mov`, `.webm`, `.mkv`, `.m4v`, `.avi`) via dynamically loaded
//!   Windows Media Foundation (`mfplat.dll` / `mfreadwrite.dll`, zero hard link on Windows N)
//! - Optional GPU Gaussian blur (`0.0..=24.0` DIP, `D2D1_BORDER_MODE_HARD`) + dark dimming scrim
//!   (`0.0..=0.85`) to preserve WCAG AA foreground legibility.

use crate::theme::{Color, RectF};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;

// ============================================================================
// Public Configuration & Media Classification Types
// ============================================================================

/// User-selectable custom background mode persisted in `AppSettings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CustomBgMode {
    /// Standard AM-Light obsidian dark background.
    #[default]
    Default,
    /// User-selected custom solid color (rendered with zero-banding GPU dithering).
    SolidColor,
    /// User-selected custom media file (static/animated image, static/animated SVG, or looping video).
    CustomMedia,
}

impl CustomBgMode {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::SolidColor => 1,
            Self::CustomMedia => 2,
        }
    }

    #[inline]
    pub const fn all() -> [Self; 3] {
        [Self::Default, Self::SolidColor, Self::CustomMedia]
    }
}

/// Detected media category for the active custom background asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum CustomBgMediaKind {
    #[default]
    None,
    StaticImage,
    AnimatedImage,
    StaticSvg,
    AnimatedSvg,
    Video,
}

impl CustomBgMediaKind {
    #[inline]
    pub const fn is_animated(self) -> bool {
        matches!(self, Self::AnimatedImage | Self::AnimatedSvg | Self::Video)
    }
}

/// Default ending RGB stop paired with `color_rgb` when linear gradient mode is enabled.
pub const DEFAULT_SOLID_GRADIENT_END_RGB: [u8; 3] = [88, 34, 118];
/// Default linear gradient direction in degrees (`135°` diagonal).
pub const DEFAULT_SOLID_GRADIENT_ANGLE_DEG: f32 = 135.0;
/// Curated angle presets exposed in Settings -> Appearance -> Solid / Gradient background.
pub const SOLID_GRADIENT_ANGLE_PRESETS: [f32; 5] = [0.0, 45.0, 90.0, 135.0, 180.0];

/// Complete custom background configuration passed from `AppSettings` to `D2DRenderer`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomBgConfig {
    pub mode: CustomBgMode,
    /// Custom solid / gradient-start background color (`[R, G, B]`, `0..=255`).
    pub color_rgb: [u8; 3],
    /// Enable multi-stop angled linear gradient when `mode == CustomBgMode::SolidColor`.
    pub solid_gradient_enabled: bool,
    /// Gradient ending stop RGB (`[R, G, B]`, `0..=255`).
    pub solid_gradient_end_rgb: [u8; 3],
    /// Optional intermediate gradient stop RGB (`[R, G, B]`) placed at 50% along the gradient axis.
    pub solid_gradient_mid_rgb: Option<[u8; 3]>,
    /// Linear gradient direction angle in degrees (`0.0..360.0`; `0°`=L->R, `45°`=TL->BR, `90°`=T->B, `135°`=TR->BL, `180°`=R->L).
    pub solid_gradient_angle_deg: f32,
    /// Local file path to image, GIF/WebP, static/animated SVG, or looping video.
    pub media_path: String,
    /// Darkening veil (`0.0..=0.85`, default `0.38`) applied over media for WCAG AA legibility.
    pub dim: f32,
    /// Softness Gaussian blur radius in DIPs (`0.0..=24.0`, default `0.0`).
    pub blur_dip: f32,
}

impl Default for CustomBgConfig {
    fn default() -> Self {
        Self {
            mode: CustomBgMode::Default,
            color_rgb: [18, 22, 32],
            solid_gradient_enabled: false,
            solid_gradient_end_rgb: DEFAULT_SOLID_GRADIENT_END_RGB,
            solid_gradient_mid_rgb: None,
            solid_gradient_angle_deg: DEFAULT_SOLID_GRADIENT_ANGLE_DEG,
            media_path: String::new(),
            dim: 0.38,
            blur_dip: 0.0,
        }
    }
}

impl CustomBgConfig {
    /// Returns a clamped, NaN-free copy safe to persist or pass directly to GPU shaders.
    pub fn sanitized(&self) -> Self {
        let angle = if self.solid_gradient_angle_deg.is_finite() {
            self.solid_gradient_angle_deg.rem_euclid(360.0)
        } else {
            DEFAULT_SOLID_GRADIENT_ANGLE_DEG
        };
        Self {
            mode: self.mode,
            color_rgb: self.color_rgb,
            solid_gradient_enabled: self.solid_gradient_enabled,
            solid_gradient_end_rgb: self.solid_gradient_end_rgb,
            solid_gradient_mid_rgb: self.solid_gradient_mid_rgb,
            solid_gradient_angle_deg: angle,
            media_path: self.media_path.trim().to_string(),
            dim: if self.dim.is_finite() {
                self.dim.clamp(0.0, 0.85)
            } else {
                0.38
            },
            blur_dip: if self.blur_dip.is_finite() {
                self.blur_dip.clamp(0.0, 24.0)
            } else {
                0.0
            },
        }
    }

    /// Returns `true` when a non-default custom background is configured and active.
    #[inline]
    pub fn is_active(&self) -> bool {
        match self.mode {
            CustomBgMode::Default => false,
            CustomBgMode::SolidColor => true,
            CustomBgMode::CustomMedia => !self.media_path.trim().is_empty(),
        }
    }

    /// Converts `color_rgb` into a `theme::Color`.
    #[inline]
    pub fn solid_color(&self) -> Color {
        Color::rgb(self.color_rgb[0], self.color_rgb[1], self.color_rgb[2])
    }

    /// Converts `solid_gradient_end_rgb` into a `theme::Color`.
    #[inline]
    pub fn solid_gradient_end_color(&self) -> Color {
        Color::rgb(
            self.solid_gradient_end_rgb[0],
            self.solid_gradient_end_rgb[1],
            self.solid_gradient_end_rgb[2],
        )
    }

    /// Converts optional `solid_gradient_mid_rgb` into a `theme::Color`.
    #[inline]
    pub fn solid_gradient_mid_color(&self) -> Option<Color> {
        self.solid_gradient_mid_rgb
            .map(|[r, g, b]| Color::rgb(r, g, b))
    }

    /// Stable FNV-1a 64-bit fingerprint for backdrop dirty-mask & settled-frame checks.
    pub fn fingerprint(&self) -> u64 {
        let s = self.sanitized();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |acc: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *acc ^= b as u64;
                *acc = acc.wrapping_mul(0x0100_0000_01b3);
            }
        };
        mix(&mut h, &[s.mode.as_u8()]);
        mix(&mut h, &s.color_rgb);
        mix(&mut h, &[s.solid_gradient_enabled as u8]);
        if s.solid_gradient_enabled {
            mix(&mut h, &s.solid_gradient_end_rgb);
            if let Some(mid) = s.solid_gradient_mid_rgb {
                mix(&mut h, &[1]);
                mix(&mut h, &mid);
            } else {
                mix(&mut h, &[0]);
            }
            mix(
                &mut h,
                &((s.solid_gradient_angle_deg * 10.0).round() as u32).to_le_bytes(),
            );
        }
        mix(&mut h, s.media_path.as_bytes());
        mix(&mut h, &((s.dim * 1000.0).round() as u32).to_le_bytes());
        mix(&mut h, &((s.blur_dip * 100.0).round() as u32).to_le_bytes());
        h
    }
}

/// Classifies a media file path by extension (note: `.gif`/`.webp` may downgrade to `StaticImage`
/// if decoded frame count == 1, and `.svg` upgrades to `AnimatedSvg` when animations are detected).
pub fn detect_media_kind_from_path(path: &str) -> CustomBgMediaKind {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return CustomBgMediaKind::None;
    }
    let ext = Path::new(trimmed)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "svg" | "svgz" => CustomBgMediaKind::StaticSvg,
        "gif" => CustomBgMediaKind::AnimatedImage,
        "webp" => CustomBgMediaKind::StaticImage,
        "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "ico" | "wdp" | "hdp" => {
            CustomBgMediaKind::StaticImage
        }
        "mp4" | "mov" | "webm" | "mkv" | "m4v" | "avi" => CustomBgMediaKind::Video,
        _ => CustomBgMediaKind::None,
    }
}

/// Computes an aspect-fill (`cover`) destination rectangle mapping `(src_w, src_h)` to completely
/// fill `area` while preserving exact aspect ratio and centering the crop.
#[inline]
pub fn compute_cover_rect(src_w: f32, src_h: f32, area: RectF) -> RectF {
    if src_w <= 0.5 || src_h <= 0.5 || area.w <= 0.5 || area.h <= 0.5 {
        return area;
    }
    let scale = (area.w / src_w).max(area.h / src_h);
    let draw_w = src_w * scale;
    let draw_h = src_h * scale;
    RectF::new(
        area.x + (area.w - draw_w) * 0.5,
        area.y + (area.h - draw_h) * 0.5,
        draw_w,
        draw_h,
    )
}

// ============================================================================
// Pure-Rust SVG + SMIL + CSS @keyframes DOM & Animation Engine
// ============================================================================

const MAX_SVG_NODES: usize = 4096;
const MAX_SVG_DEPTH: usize = 32;
const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat2D {
    pub m11: f32,
    pub m12: f32,
    pub m21: f32,
    pub m22: f32,
    pub m31: f32,
    pub m32: f32,
}

impl Default for Mat2D {
    fn default() -> Self {
        Self::identity()
    }
}

impl Mat2D {
    #[inline]
    pub const fn identity() -> Self {
        Self {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            m31: 0.0,
            m32: 0.0,
        }
    }

    #[inline]
    pub fn translate(tx: f32, ty: f32) -> Self {
        Self {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            m31: tx,
            m32: ty,
        }
    }

    #[inline]
    pub fn scale(sx: f32, sy: f32) -> Self {
        Self {
            m11: sx,
            m12: 0.0,
            m21: 0.0,
            m22: sy,
            m31: 0.0,
            m32: 0.0,
        }
    }

    #[inline]
    pub fn rotate_deg(deg: f32, cx: f32, cy: f32) -> Self {
        let rad = deg * (PI / 180.0);
        let (s, c) = rad.sin_cos();
        let rot = Self {
            m11: c,
            m12: s,
            m21: -s,
            m22: c,
            m31: 0.0,
            m32: 0.0,
        };
        if cx.abs() > 1e-5 || cy.abs() > 1e-5 {
            Self::translate(-cx, -cy)
                .then(rot)
                .then(Self::translate(cx, cy))
        } else {
            rot
        }
    }

    #[inline]
    pub fn skew_x_deg(deg: f32) -> Self {
        let t = (deg * (PI / 180.0)).tan();
        Self {
            m11: 1.0,
            m12: 0.0,
            m21: if t.is_finite() { t } else { 0.0 },
            m22: 1.0,
            m31: 0.0,
            m32: 0.0,
        }
    }

    #[inline]
    pub fn skew_y_deg(deg: f32) -> Self {
        let t = (deg * (PI / 180.0)).tan();
        Self {
            m11: 1.0,
            m12: if t.is_finite() { t } else { 0.0 },
            m21: 0.0,
            m22: 1.0,
            m31: 0.0,
            m32: 0.0,
        }
    }

    /// Composes `self` applied first, then `next` (row-vector convention matching Direct2D `Matrix3x2`).
    #[inline]
    pub fn then(self, next: Self) -> Self {
        Self {
            m11: self.m11 * next.m11 + self.m12 * next.m21,
            m12: self.m11 * next.m12 + self.m12 * next.m22,
            m21: self.m21 * next.m11 + self.m22 * next.m21,
            m22: self.m21 * next.m12 + self.m22 * next.m22,
            m31: self.m31 * next.m11 + self.m32 * next.m21 + next.m31,
            m32: self.m31 * next.m12 + self.m32 * next.m22 + next.m32,
        }
    }

    #[inline]
    pub fn transform_point(self, x: f32, y: f32) -> (f32, f32) {
        (
            x * self.m11 + y * self.m21 + self.m31,
            x * self.m12 + y * self.m22 + self.m32,
        )
    }
}

#[derive(Clone, Debug)]
pub enum SvgPaint {
    None,
    Solid(Color),
    GradientRef(String),
    CurrentColor,
}

#[derive(Clone, Debug)]
pub enum PathSeg {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug)]
pub struct SvgGradStop {
    pub offset: f32,
    pub color: Color,
    pub opacity: f32,
    pub anims: Vec<SmilAnim>,
}

#[derive(Clone, Debug)]
pub enum SvgGradientKind {
    Linear {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    Radial {
        cx: f32,
        cy: f32,
        r: f32,
        fx: f32,
        fy: f32,
    },
}

#[derive(Clone, Debug)]
pub struct SvgGradient {
    pub id: String,
    pub kind: SvgGradientKind,
    pub user_space: bool,
    pub transform: Mat2D,
    pub stops: Vec<SvgGradStop>,
    pub anims: Vec<SmilAnim>,
    pub transform_anims: Vec<SmilTransformAnim>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcMode {
    Linear,
    Discrete,
    Spline,
}

#[derive(Clone, Debug)]
pub struct SmilAnim {
    pub attr: String,
    pub values: Vec<String>,
    pub key_times: Vec<f32>,
    pub key_splines: Vec<[f32; 4]>,
    pub dur_sec: f64,
    pub begin_sec: f64,
    pub repeat_count: Option<f64>, // None = indefinite
    pub calc_mode: CalcMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformAnimKind {
    Translate,
    Scale,
    Rotate,
    SkewX,
    SkewY,
}

#[derive(Clone, Debug)]
pub struct SmilTransformAnim {
    pub kind: TransformAnimKind,
    pub values: Vec<Vec<f32>>,
    pub key_times: Vec<f32>,
    pub key_splines: Vec<[f32; 4]>,
    pub dur_sec: f64,
    pub begin_sec: f64,
    pub repeat_count: Option<f64>,
    pub additive_sum: bool,
    pub calc_mode: CalcMode,
}

#[derive(Clone, Debug)]
pub struct SmilMotionAnim {
    pub points: Vec<(f32, f32)>,
    pub dur_sec: f64,
    pub begin_sec: f64,
    pub repeat_count: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct CssKeyframeStop {
    pub offset: f32,
    pub props: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssAnimDir {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Clone, Copy, Debug)]
pub enum CssTiming {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
}

#[derive(Clone, Debug)]
pub struct CssAnimBinding {
    pub name: String,
    pub dur_sec: f64,
    pub delay_sec: f64,
    pub iterations: Option<f64>, // None = infinite
    pub direction: CssAnimDir,
    pub timing: CssTiming,
}

#[derive(Clone, Debug)]
pub enum SvgShape {
    Group,
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
        ry: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    Polyline {
        points: Vec<(f32, f32)>,
        closed: bool,
    },
    Path {
        segs: Vec<PathSeg>,
        cache_id: usize,
    },
    Use {
        href: String,
        x: f32,
        y: f32,
    },
}

#[derive(Clone, Debug)]
pub struct SvgStyle {
    pub fill: Option<SvgPaint>,
    pub stroke: Option<SvgPaint>,
    pub stroke_width: Option<f32>,
    pub opacity: Option<f32>,
    pub fill_opacity: Option<f32>,
    pub stroke_opacity: Option<f32>,
    pub color: Option<Color>,
    pub display_none: bool,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            fill: None,
            stroke: None,
            stroke_width: None,
            opacity: None,
            fill_opacity: None,
            stroke_opacity: None,
            color: None,
            display_none: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SvgNode {
    pub id: String,
    pub shape: SvgShape,
    pub style: SvgStyle,
    pub transform: Mat2D,
    pub transform_origin: Option<(f32, f32)>,
    pub anims: Vec<SmilAnim>,
    pub transform_anims: Vec<SmilTransformAnim>,
    pub motion_anims: Vec<SmilMotionAnim>,
    pub css_anims: Vec<CssAnimBinding>,
    pub children: Vec<SvgNode>,
}

/// Parsed, self-contained SVG document with resolved `<defs>` gradients, CSS `@keyframes`,
/// and SMIL animation tracks.
#[derive(Clone, Debug)]
pub struct SvgDocument {
    pub view_box: RectF,
    pub gradients: HashMap<String, SvgGradient>,
    pub defs_nodes: HashMap<String, SvgNode>,
    pub keyframes: HashMap<String, Vec<CssKeyframeStop>>,
    pub root_children: Vec<SvgNode>,
    pub has_animations: bool,
    pub path_count: usize,
}

/// Evaluated concrete draw command at a given timestamp `time_sec`.
#[derive(Clone, Debug)]
pub struct EvalSvgDrawCmd {
    pub shape: SvgShape,
    pub transform: Mat2D,
    pub fill: SvgPaint,
    pub stroke: SvgPaint,
    pub stroke_width: f32,
    pub fill_opacity: f32,
    pub stroke_opacity: f32,
    pub group_opacity: f32,
    pub current_color: Color,
}

// ---------------- XML Tokenizer ----------------

#[derive(Debug)]
enum XmlToken {
    StartTag {
        name: String,
        attrs: HashMap<String, String>,
        self_closing: bool,
    },
    EndTag(String),
    Text(String),
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if ent.starts_with('#') => {
                    let num = if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        ent[1..].parse::<u32>().ok()
                    };
                    if let Some(ch) = num.and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
            break;
        }
    }
    out.push_str(rest);
    out
}

fn tokenize_xml(input: &str) -> Vec<XmlToken> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len && tokens.len() < MAX_SVG_NODES * 4 {
        if bytes[i] == b'<' {
            // Comment <!-- ... -->
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                } else {
                    break;
                }
            }
            // CDATA <![CDATA[ ... ]]>
            if input[i..].starts_with("<![CDATA[") {
                if let Some(end) = input[i + 9..].find("]]>") {
                    tokens.push(XmlToken::Text(input[i + 9..i + 9 + end].to_string()));
                    i += 9 + end + 3;
                    continue;
                } else {
                    break;
                }
            }
            // Processing instruction <? ... ?> or declaration <! ... >
            if i + 1 < len && (bytes[i + 1] == b'?' || bytes[i + 1] == b'!') {
                if let Some(end) = input[i + 2..].find('>') {
                    i += 2 + end + 1;
                    continue;
                } else {
                    break;
                }
            }
            // End tag </name>
            if i + 1 < len && bytes[i + 1] == b'/' {
                i += 2;
                let start = i;
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                let raw = input[start..i].trim();
                let local = raw.rsplit(':').next().unwrap_or(raw).to_ascii_lowercase();
                if !local.is_empty() {
                    tokens.push(XmlToken::EndTag(local));
                }
                if i < len {
                    i += 1;
                }
                continue;
            }

            // Start tag <name attr="val" ... /?>
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let name_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let raw_name = &input[name_start..i];
            let name = raw_name
                .rsplit(':')
                .next()
                .unwrap_or(raw_name)
                .to_ascii_lowercase();
            let mut attrs = HashMap::new();
            let mut self_closing = false;

            while i < len {
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= len {
                    break;
                }
                if bytes[i] == b'>' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'/' {
                    self_closing = true;
                    i += 1;
                    while i < len && bytes[i] != b'>' {
                        i += 1;
                    }
                    if i < len {
                        i += 1;
                    }
                    break;
                }
                let k_start = i;
                while i < len
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'='
                    && bytes[i] != b'>'
                    && bytes[i] != b'/'
                {
                    i += 1;
                }
                let raw_key = &input[k_start..i];
                let key = raw_key
                    .rsplit(':')
                    .next()
                    .unwrap_or(raw_key)
                    .to_ascii_lowercase();
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && bytes[i] == b'=' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                        let q = bytes[i];
                        i += 1;
                        let v_start = i;
                        while i < len && bytes[i] != q {
                            i += 1;
                        }
                        let val = unescape_xml(&input[v_start..i]);
                        if !key.is_empty() {
                            attrs.insert(key, val);
                        }
                        if i < len {
                            i += 1;
                        }
                    } else {
                        let v_start = i;
                        while i < len
                            && !bytes[i].is_ascii_whitespace()
                            && bytes[i] != b'>'
                            && bytes[i] != b'/'
                        {
                            i += 1;
                        }
                        let val = unescape_xml(&input[v_start..i]);
                        if !key.is_empty() {
                            attrs.insert(key, val);
                        }
                    }
                } else if !key.is_empty() {
                    attrs.insert(key, String::new());
                }
            }
            if !name.is_empty() {
                tokens.push(XmlToken::StartTag {
                    name,
                    attrs,
                    self_closing,
                });
            }
        } else {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let text = &input[start..i];
            if !text.trim().is_empty() {
                tokens.push(XmlToken::Text(unescape_xml(text)));
            }
        }
    }
    tokens
}

// ---------------- SVG Numeric / Color / Transform / Path Parsers ----------------

fn parse_f32_prefix(s: &str) -> Option<f32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let clean = t
        .trim_end_matches("px")
        .trim_end_matches("pt")
        .trim_end_matches("deg")
        .trim_end_matches('%')
        .trim();
    let v = clean.parse::<f32>().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn parse_len(s: &str, ref_dim: f32) -> Option<f32> {
    let t = s.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v = pct.trim().parse::<f32>().ok()?;
        return if v.is_finite() {
            Some(v * 0.01 * ref_dim)
        } else {
            None
        };
    }
    parse_f32_prefix(t)
}

fn parse_grad_coord(s: &str, user_space: bool, ref_dim: f32, default: f32) -> f32 {
    let t = s.trim();
    if t.is_empty() {
        return default;
    }
    if let Some(pct) = t.strip_suffix('%') {
        if let Ok(v) = pct.trim().parse::<f32>() {
            if v.is_finite() {
                return if user_space {
                    v * 0.01 * ref_dim
                } else {
                    v * 0.01
                };
            }
        }
    }
    parse_f32_prefix(t).unwrap_or(default)
}

fn parse_duration_sec(s: &str) -> f64 {
    let t = s.trim().to_ascii_lowercase();
    if let Some(ms) = t.strip_suffix("ms") {
        ms.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v * 0.001)
            .unwrap_or(0.0)
    } else if let Some(sec) = t.strip_suffix('s') {
        sec.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0)
    } else if let Some(min) = t.strip_suffix("min") {
        min.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v * 60.0)
            .unwrap_or(0.0)
    } else {
        t.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0)
    }
}

fn parse_signed_time_sec(s: &str) -> f64 {
    let t = s.trim().to_ascii_lowercase();
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1.0, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (1.0, r)
    } else {
        (1.0, t.as_str())
    };
    sign * parse_duration_sec(rest)
}

fn parse_numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n && out.len() < 4096 {
        while i < n
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b',' || bytes[i] == b';')
        {
            i += 1;
        }
        if i >= n {
            break;
        }
        let start = i;
        if bytes[i] == b'+' || bytes[i] == b'-' {
            i += 1;
        }
        let mut saw_dot = false;
        while i < n {
            let b = bytes[i];
            if b.is_ascii_digit() {
                i += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                i += 1;
            } else if (b == b'e' || b == b'E')
                && i > start
                && i + 1 < n
                && (bytes[i + 1].is_ascii_digit()
                    || bytes[i + 1] == b'+'
                    || bytes[i + 1] == b'-')
            {
                i += 1;
                if bytes[i] == b'+' || bytes[i] == b'-' {
                    i += 1;
                }
            } else {
                break;
            }
        }
        if i > start {
            if let Ok(v) = s[start..i].parse::<f32>() {
                if v.is_finite() {
                    out.push(v);
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

fn hsl_to_rgb(h_deg: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-5 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue2rgb(h + 1.0 / 3.0), hue2rgb(h), hue2rgb(h - 1.0 / 3.0))
}

pub fn parse_svg_color(raw: &str) -> Option<Color> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "none" {
        return None;
    }
    if s == "transparent" {
        return Some(Color::rgba(0, 0, 0, 0.0));
    }
    if let Some(hex) = s.strip_prefix('#') {
        let bytes = hex.as_bytes();
        let hex_digit = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        };
        let pair = |a: u8, b: u8| -> Option<u8> { Some((hex_digit(a)? << 4) | hex_digit(b)?) };
        return match bytes.len() {
            3 => {
                let r = hex_digit(bytes[0])? * 17;
                let g = hex_digit(bytes[1])? * 17;
                let b = hex_digit(bytes[2])? * 17;
                Some(Color::rgb(r, g, b))
            }
            4 => {
                let r = hex_digit(bytes[0])? * 17;
                let g = hex_digit(bytes[1])? * 17;
                let b = hex_digit(bytes[2])? * 17;
                let a = (hex_digit(bytes[3])? * 17) as f32 / 255.0;
                Some(Color::rgba(r, g, b, a))
            }
            6 => Some(Color::rgb(
                pair(bytes[0], bytes[1])?,
                pair(bytes[2], bytes[3])?,
                pair(bytes[4], bytes[5])?,
            )),
            8 => {
                let r = pair(bytes[0], bytes[1])?;
                let g = pair(bytes[2], bytes[3])?;
                let b = pair(bytes[4], bytes[5])?;
                let a = pair(bytes[6], bytes[7])? as f32 / 255.0;
                Some(Color::rgba(r, g, b, a))
            }
            _ => None,
        };
    }
    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|x| x.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let parse_ch = |p: &str| -> Option<f32> {
                if let Some(pct) = p.strip_suffix('%') {
                    Some((pct.parse::<f32>().ok()? * 0.01).clamp(0.0, 1.0))
                } else {
                    Some((p.parse::<f32>().ok()? / 255.0).clamp(0.0, 1.0))
                }
            };
            let r = parse_ch(parts[0])?;
            let g = parse_ch(parts[1])?;
            let b = parse_ch(parts[2])?;
            let a = if let Some(ap) = parts.get(3) {
                if let Some(pct) = ap.strip_suffix('%') {
                    (pct.parse::<f32>().ok()? * 0.01).clamp(0.0, 1.0)
                } else {
                    ap.parse::<f32>().ok()?.clamp(0.0, 1.0)
                }
            } else {
                1.0
            };
            return Some(Color { r, g, b, a });
        }
    }
    if let Some(inner) = s
        .strip_prefix("hsla(")
        .or_else(|| s.strip_prefix("hsl("))
        .and_then(|x| x.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let h = parse_f32_prefix(parts[0])?;
            let sat = parse_f32_prefix(parts[1])? * 0.01;
            let lit = parse_f32_prefix(parts[2])? * 0.01;
            let (r, g, b) = hsl_to_rgb(h, sat, lit);
            let a = parts
                .get(3)
                .and_then(|ap| parse_f32_prefix(ap))
                .map(|v| v.clamp(0.0, 1.0))
                .unwrap_or(1.0);
            return Some(Color { r, g, b, a });
        }
    }
    match s.as_str() {
        "black" => Some(Color::rgb(0, 0, 0)),
        "white" => Some(Color::rgb(255, 255, 255)),
        "red" => Some(Color::rgb(255, 0, 0)),
        "green" => Some(Color::rgb(0, 128, 0)),
        "lime" => Some(Color::rgb(0, 255, 0)),
        "blue" => Some(Color::rgb(0, 0, 255)),
        "yellow" => Some(Color::rgb(255, 255, 0)),
        "cyan" | "aqua" => Some(Color::rgb(0, 255, 255)),
        "magenta" | "fuchsia" => Some(Color::rgb(255, 0, 255)),
        "orange" => Some(Color::rgb(255, 165, 0)),
        "purple" => Some(Color::rgb(128, 0, 128)),
        "violet" => Some(Color::rgb(238, 130, 238)),
        "indigo" => Some(Color::rgb(75, 0, 130)),
        "pink" => Some(Color::rgb(255, 192, 203)),
        "hotpink" => Some(Color::rgb(255, 105, 180)),
        "deeppink" => Some(Color::rgb(255, 20, 147)),
        "crimson" => Some(Color::rgb(220, 20, 60)),
        "coral" => Some(Color::rgb(255, 127, 80)),
        "tomato" => Some(Color::rgb(255, 99, 71)),
        "gold" => Some(Color::rgb(255, 215, 0)),
        "teal" => Some(Color::rgb(0, 128, 128)),
        "turquoise" => Some(Color::rgb(64, 224, 208)),
        "navy" => Some(Color::rgb(0, 0, 128)),
        "royalblue" => Some(Color::rgb(65, 105, 225)),
        "dodgerblue" => Some(Color::rgb(30, 144, 255)),
        "deepskyblue" => Some(Color::rgb(0, 191, 255)),
        "skyblue" => Some(Color::rgb(135, 206, 235)),
        "slateblue" => Some(Color::rgb(106, 90, 205)),
        "mediumpurple" => Some(Color::rgb(147, 112, 219)),
        "springgreen" => Some(Color::rgb(0, 255, 127)),
        "silver" => Some(Color::rgb(192, 192, 192)),
        "gray" | "grey" => Some(Color::rgb(128, 128, 128)),
        "darkgray" | "darkgrey" => Some(Color::rgb(169, 169, 169)),
        "lightgray" | "lightgrey" => Some(Color::rgb(211, 211, 211)),
        _ => None,
    }
}

fn parse_svg_paint(raw: &str) -> Option<SvgPaint> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let low = s.to_ascii_lowercase();
    if low == "none" {
        return Some(SvgPaint::None);
    }
    if low == "currentcolor" {
        return Some(SvgPaint::CurrentColor);
    }
    if let Some(start) = s.find("url(") {
        if let Some(end) = s[start + 4..].find(')') {
            let inner = s[start + 4..start + 4 + end]
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if let Some(id) = inner.strip_prefix('#') {
                return Some(SvgPaint::GradientRef(id.trim().to_string()));
            }
        }
    }
    parse_svg_color(s).map(SvgPaint::Solid)
}

fn parse_svg_transform(raw: &str) -> Mat2D {
    let mut mat = Mat2D::identity();
    let mut rest = raw.trim();
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open + 1..].find(')') else {
            break;
        };
        let fn_name = rest[..open]
            .trim()
            .trim_start_matches(',')
            .trim()
            .to_ascii_lowercase();
        let args_str = &rest[open + 1..open + 1 + close];
        let args = parse_numbers(args_str);
        let op = match fn_name.as_str() {
            "translate" => {
                let tx = args.first().copied().unwrap_or(0.0);
                let ty = args.get(1).copied().unwrap_or(0.0);
                Mat2D::translate(tx, ty)
            }
            "translatex" => Mat2D::translate(args.first().copied().unwrap_or(0.0), 0.0),
            "translatey" => Mat2D::translate(0.0, args.first().copied().unwrap_or(0.0)),
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                Mat2D::scale(sx, sy)
            }
            "scalex" => Mat2D::scale(args.first().copied().unwrap_or(1.0), 1.0),
            "scaley" => Mat2D::scale(1.0, args.first().copied().unwrap_or(1.0)),
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0);
                let cx = args.get(1).copied().unwrap_or(0.0);
                let cy = args.get(2).copied().unwrap_or(0.0);
                Mat2D::rotate_deg(deg, cx, cy)
            }
            "skewx" => Mat2D::skew_x_deg(args.first().copied().unwrap_or(0.0)),
            "skewy" => Mat2D::skew_y_deg(args.first().copied().unwrap_or(0.0)),
            "matrix" if args.len() >= 6 => Mat2D {
                m11: args[0],
                m12: args[1],
                m21: args[2],
                m22: args[3],
                m31: args[4],
                m32: args[5],
            },
            _ => Mat2D::identity(),
        };
        // SVG applies transforms right-to-left on column vectors, equivalent to left-to-right
        // row-vector composition (`op.then(mat)`).
        mat = op.then(mat);
        rest = &rest[open + 1 + close + 1..];
    }
    mat
}

/// Converts an SVG elliptical arc `(x1,y1) -> (x2,y2)` into 1..=4 cubic Bezier segments per W3C F.6.5.
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    x1: f32,
    y1: f32,
    mut rx: f32,
    mut ry: f32,
    phi_deg: f32,
    large_arc: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
    out: &mut Vec<PathSeg>,
) {
    if (x1 - x2).abs() < 1e-5 && (y1 - y2).abs() < 1e-5 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-5 || ry < 1e-5 {
        out.push(PathSeg::LineTo(x2, y2));
        return;
    }
    let phi = phi_deg * (PI / 180.0);
    let (sin_p, cos_p) = phi.sin_cos();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;

    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-8);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;

    let vec_ang = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut ang = (dot / len.max(1e-8)).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            ang = -ang;
        }
        ang
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = vec_ang(1.0, 0.0, ux, uy);
    let mut dtheta = vec_ang(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }

    let segs = ((dtheta.abs() / (PI * 0.5)).ceil() as usize).clamp(1, 4);
    let delta = dtheta / (segs as f32);
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_pt = |px: f32, py: f32| -> (f32, f32) {
        (
            cx + cos_p * (rx * px) - sin_p * (ry * py),
            cy + sin_p * (rx * px) + cos_p * (ry * py),
        )
    };

    let mut t = theta1;
    for _ in 0..segs {
        let t2 = t + delta;
        let (st1, ct1) = t.sin_cos();
        let (st2, ct2) = t2.sin_cos();
        let (c1x, c1y) = map_pt(ct1 - alpha * st1, st1 + alpha * ct1);
        let (c2x, c2y) = map_pt(ct2 + alpha * st2, st2 - alpha * ct2);
        let (ex, ey) = map_pt(ct2, st2);
        out.push(PathSeg::CubicTo(c1x, c1y, c2x, c2y, ex, ey));
        t = t2;
    }
}

/// Parses an SVG `d="..."` path string into normalized absolute `MoveTo/LineTo/CubicTo/Close` segments.
pub fn parse_svg_path_data(d: &str) -> Vec<PathSeg> {
    let mut segs = Vec::new();
    let bytes = d.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    let skip_sep = |idx: &mut usize| {
        while *idx < len && (bytes[*idx].is_ascii_whitespace() || bytes[*idx] == b',') {
            *idx += 1;
        }
    };
    let next_num = |idx: &mut usize| -> Option<f32> {
        skip_sep(idx);
        if *idx >= len {
            return None;
        }
        let start = *idx;
        if bytes[*idx] == b'+' || bytes[*idx] == b'-' {
            *idx += 1;
        }
        let mut saw_dot = false;
        let mut saw_digit = false;
        while *idx < len {
            let b = bytes[*idx];
            if b.is_ascii_digit() {
                saw_digit = true;
                *idx += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                *idx += 1;
            } else if (b == b'e' || b == b'E') && saw_digit {
                *idx += 1;
                if *idx < len && (bytes[*idx] == b'+' || bytes[*idx] == b'-') {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
        if !saw_digit {
            *idx = start;
            return None;
        }
        d[start..*idx].parse::<f32>().ok().filter(|v| v.is_finite())
    };
    let next_flag = |idx: &mut usize| -> Option<bool> {
        skip_sep(idx);
        if *idx >= len {
            return None;
        }
        match bytes[*idx] {
            b'0' => {
                *idx += 1;
                Some(false)
            }
            b'1' => {
                *idx += 1;
                Some(true)
            }
            _ => None,
        }
    };

    let mut cmd = b'\0';
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut sx = 0.0f32;
    let mut sy = 0.0f32;
    let mut last_c2: Option<(f32, f32)> = None;
    let mut last_q1: Option<(f32, f32)> = None;

    while i < len && segs.len() < 8192 {
        skip_sep(&mut i);
        if i >= len {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        } else if cmd == b'\0' {
            i += 1;
            continue;
        }
        match cmd {
            b'M' | b'm' => {
                let rel = cmd == b'm';
                let (Some(x), Some(y)) = (next_num(&mut i), next_num(&mut i)) else {
                    break;
                };
                if rel {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                sx = cx;
                sy = cy;
                segs.push(PathSeg::MoveTo(cx, cy));
                last_c2 = None;
                last_q1 = None;
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' | b'l' => {
                let rel = cmd == b'l';
                let (Some(x), Some(y)) = (next_num(&mut i), next_num(&mut i)) else {
                    break;
                };
                if rel {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                segs.push(PathSeg::LineTo(cx, cy));
                last_c2 = None;
                last_q1 = None;
            }
            b'H' | b'h' => {
                let Some(x) = next_num(&mut i) else { break };
                cx = if cmd == b'h' { cx + x } else { x };
                segs.push(PathSeg::LineTo(cx, cy));
                last_c2 = None;
                last_q1 = None;
            }
            b'V' | b'v' => {
                let Some(y) = next_num(&mut i) else { break };
                cy = if cmd == b'v' { cy + y } else { y };
                segs.push(PathSeg::LineTo(cx, cy));
                last_c2 = None;
                last_q1 = None;
            }
            b'C' | b'c' => {
                let rel = cmd == b'c';
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1, ax2, ay2, ax, ay) = if rel {
                    (cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                segs.push(PathSeg::CubicTo(ax1, ay1, ax2, ay2, ax, ay));
                last_c2 = Some((ax2, ay2));
                last_q1 = None;
                cx = ax;
                cy = ay;
            }
            b'S' | b's' => {
                let rel = cmd == b's';
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1) = match last_c2 {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax2, ay2, ax, ay) = if rel {
                    (cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x2, y2, x, y)
                };
                segs.push(PathSeg::CubicTo(ax1, ay1, ax2, ay2, ax, ay));
                last_c2 = Some((ax2, ay2));
                last_q1 = None;
                cx = ax;
                cy = ay;
            }
            b'Q' | b'q' => {
                let rel = cmd == b'q';
                let (Some(qx), Some(qy), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (aqx, aqy, ax, ay) = if rel {
                    (cx + qx, cy + qy, cx + x, cy + y)
                } else {
                    (qx, qy, x, y)
                };
                let c1x = cx + (2.0 / 3.0) * (aqx - cx);
                let c1y = cy + (2.0 / 3.0) * (aqy - cy);
                let c2x = ax + (2.0 / 3.0) * (aqx - ax);
                let c2y = ay + (2.0 / 3.0) * (aqy - ay);
                segs.push(PathSeg::CubicTo(c1x, c1y, c2x, c2y, ax, ay));
                last_q1 = Some((aqx, aqy));
                last_c2 = None;
                cx = ax;
                cy = ay;
            }
            b'T' | b't' => {
                let rel = cmd == b't';
                let (Some(x), Some(y)) = (next_num(&mut i), next_num(&mut i)) else {
                    break;
                };
                let (aqx, aqy) = match last_q1 {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax, ay) = if rel { (cx + x, cy + y) } else { (x, y) };
                let c1x = cx + (2.0 / 3.0) * (aqx - cx);
                let c1y = cy + (2.0 / 3.0) * (aqy - cy);
                let c2x = ax + (2.0 / 3.0) * (aqx - ax);
                let c2y = ay + (2.0 / 3.0) * (aqy - ay);
                segs.push(PathSeg::CubicTo(c1x, c1y, c2x, c2y, ax, ay));
                last_q1 = Some((aqx, aqy));
                last_c2 = None;
                cx = ax;
                cy = ay;
            }
            b'A' | b'a' => {
                let rel = cmd == b'a';
                let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(x), Some(y)) = (
                    next_num(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                    next_flag(&mut i),
                    next_flag(&mut i),
                    next_num(&mut i),
                    next_num(&mut i),
                ) else {
                    break;
                };
                let (ax, ay) = if rel { (cx + x, cy + y) } else { (x, y) };
                arc_to_cubics(cx, cy, rx, ry, rot, la, sw, ax, ay, &mut segs);
                last_c2 = None;
                last_q1 = None;
                cx = ax;
                cy = ay;
            }
            b'Z' | b'z' => {
                segs.push(PathSeg::Close);
                cx = sx;
                cy = sy;
                last_c2 = None;
                last_q1 = None;
                cmd = b'\0';
            }
            _ => {
                cmd = b'\0';
            }
        }
    }
    segs
}

fn sample_path_polyline(segs: &[PathSeg]) -> Vec<(f32, f32)> {
    let mut pts = Vec::new();
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    for seg in segs {
        match *seg {
            PathSeg::MoveTo(x, y) | PathSeg::LineTo(x, y) => {
                pts.push((x, y));
                cx = x;
                cy = y;
            }
            PathSeg::CubicTo(x1, y1, x2, y2, x, y) => {
                for step in 1..=8 {
                    let t = (step as f32) / 8.0;
                    let it = 1.0 - t;
                    let px = it * it * it * cx
                        + 3.0 * it * it * t * x1
                        + 3.0 * it * t * t * x2
                        + t * t * t * x;
                    let py = it * it * it * cy
                        + 3.0 * it * it * t * y1
                        + 3.0 * it * t * t * y2
                        + t * t * t * y;
                    pts.push((px, py));
                }
                cx = x;
                cy = y;
            }
            PathSeg::Close => {
                if let Some(&first) = pts.first() {
                    pts.push(first);
                    cx = first.0;
                    cy = first.1;
                }
            }
        }
    }
    pts
}

// ---------------- CSS <style> & @keyframes Parser ----------------

#[derive(Default)]
struct ParsedCss {
    rules: Vec<(String, HashMap<String, String>)>,
    keyframes: HashMap<String, Vec<CssKeyframeStop>>,
}

fn parse_inline_decls(block: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for item in block.split(';') {
        if let Some((k, v)) = item.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_end_matches("!important").trim().to_string();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = rest.find("/*") {
        out.push_str(&rest[..pos]);
        if let Some(end) = rest[pos + 2..].find("*/") {
            rest = &rest[pos + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn parse_css_stylesheet(raw: &str, out: &mut ParsedCss) {
    let clean = strip_css_comments(raw);
    let bytes = clean.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let header_start = i;
        while i < len && bytes[i] != b'{' {
            i += 1;
        }
        if i >= len {
            break;
        }
        let header = clean[header_start..i].trim();
        i += 1; // skip '{'
        let body_start = i;
        let mut depth = 1i32;
        while i < len && depth > 0 {
            if bytes[i] == b'{' {
                depth += 1;
            } else if bytes[i] == b'}' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            i += 1;
        }
        let body = &clean[body_start..i.min(len)];
        if i < len {
            i += 1; // skip '}'
        }

        let header_low = header.to_ascii_lowercase();
        if let Some(kf_name) = header_low
            .strip_prefix("@keyframes")
            .or_else(|| header_low.strip_prefix("@-webkit-keyframes"))
        {
            let name = kf_name.trim().trim_matches('"').trim_matches('\'').to_string();
            if !name.is_empty() {
                let mut stops = Vec::new();
                let mut bi = 0usize;
                let bb = body.as_bytes();
                while bi < bb.len() {
                    while bi < bb.len() && bb[bi].is_ascii_whitespace() {
                        bi += 1;
                    }
                    let sel_s = bi;
                    while bi < bb.len() && bb[bi] != b'{' {
                        bi += 1;
                    }
                    if bi >= bb.len() {
                        break;
                    }
                    let sel = body[sel_s..bi].trim();
                    bi += 1;
                    let dec_s = bi;
                    while bi < bb.len() && bb[bi] != b'}' {
                        bi += 1;
                    }
                    let decls = parse_inline_decls(&body[dec_s..bi.min(bb.len())]);
                    if bi < bb.len() {
                        bi += 1;
                    }
                    for part in sel.split(',') {
                        let pt = part.trim().to_ascii_lowercase();
                        let off = if pt == "from" {
                            Some(0.0f32)
                        } else if pt == "to" {
                            Some(1.0f32)
                        } else if let Some(p) = pt.strip_suffix('%') {
                            p.trim()
                                .parse::<f32>()
                                .ok()
                                .filter(|v| v.is_finite())
                                .map(|v| (v * 0.01).clamp(0.0, 1.0))
                        } else {
                            None
                        };
                        if let Some(offset) = off {
                            stops.push(CssKeyframeStop {
                                offset,
                                props: decls.clone(),
                            });
                        }
                    }
                }
                stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
                if !stops.is_empty() {
                    out.keyframes.insert(name, stops);
                }
            }
        } else if !header.starts_with('@') {
            let decls = parse_inline_decls(body);
            if !decls.is_empty() {
                for sel in header.split(',') {
                    let s = sel.trim().to_string();
                    if !s.is_empty() {
                        out.rules.push((s, decls.clone()));
                    }
                }
            }
        }
    }
}

fn parse_css_timing(tok: &str) -> Option<CssTiming> {
    let t = tok.trim().to_ascii_lowercase();
    match t.as_str() {
        "linear" => Some(CssTiming::Linear),
        "ease" => Some(CssTiming::Ease),
        "ease-in" => Some(CssTiming::EaseIn),
        "ease-out" => Some(CssTiming::EaseOut),
        "ease-in-out" => Some(CssTiming::EaseInOut),
        _ => {
            let inner = t.strip_prefix("cubic-bezier(")?.strip_suffix(')')?;
            let nums = parse_numbers(inner);
            if nums.len() >= 4 {
                Some(CssTiming::CubicBezier(nums[0], nums[1], nums[2], nums[3]))
            } else {
                None
            }
        }
    }
}

fn parse_css_animations(props: &HashMap<String, String>) -> Vec<CssAnimBinding> {
    let mut out = Vec::new();
    if let Some(shorthand) = props.get("animation") {
        for entry in shorthand.split(',') {
            let mut name = String::new();
            let mut dur_sec = 0.0f64;
            let mut delay_sec = 0.0f64;
            let mut saw_dur = false;
            let mut iterations: Option<f64> = Some(1.0);
            let mut direction = CssAnimDir::Normal;
            let mut timing = CssTiming::Ease;
            for tok in entry.split_whitespace() {
                let low = tok.to_ascii_lowercase();
                if let Some(tm) = parse_css_timing(&low) {
                    timing = tm;
                } else if low == "infinite" {
                    iterations = None;
                } else if low == "normal" {
                    direction = CssAnimDir::Normal;
                } else if low == "reverse" {
                    direction = CssAnimDir::Reverse;
                } else if low == "alternate" {
                    direction = CssAnimDir::Alternate;
                } else if low == "alternate-reverse" {
                    direction = CssAnimDir::AlternateReverse;
                } else if low == "forwards"
                    || low == "backwards"
                    || low == "both"
                    || low == "none"
                    || low == "running"
                    || low == "paused"
                {
                    // fill-mode / play-state
                } else if low.ends_with("ms") || (low.ends_with('s') && low.len() >= 2 && low.as_bytes()[0].is_ascii_digit() || low.starts_with('-') || low.starts_with('.')) {
                    if !saw_dur {
                        dur_sec = parse_duration_sec(&low);
                        saw_dur = true;
                    } else {
                        delay_sec = parse_signed_time_sec(&low);
                    }
                } else if let Ok(n) = low.parse::<f64>() {
                    if n.is_finite() && n > 0.0 {
                        iterations = Some(n);
                    }
                } else if name.is_empty() {
                    name = low;
                }
            }
            if !name.is_empty() && dur_sec > 0.0 {
                out.push(CssAnimBinding {
                    name,
                    dur_sec,
                    delay_sec,
                    iterations,
                    direction,
                    timing,
                });
            }
        }
    }
    if out.is_empty() {
        if let Some(name) = props.get("animation-name") {
            let n = name.trim().to_ascii_lowercase();
            let dur_sec = props
                .get("animation-duration")
                .map(|s| parse_duration_sec(s))
                .unwrap_or(0.0);
            if !n.is_empty() && n != "none" && dur_sec > 0.0 {
                let delay_sec = props
                    .get("animation-delay")
                    .map(|s| parse_signed_time_sec(s))
                    .unwrap_or(0.0);
                let iterations = match props
                    .get("animation-iteration-count")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .as_deref()
                {
                    Some("infinite") => None,
                    Some(v) => v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0),
                    None => Some(1.0),
                };
                let direction = match props
                    .get("animation-direction")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .as_deref()
                {
                    Some("reverse") => CssAnimDir::Reverse,
                    Some("alternate") => CssAnimDir::Alternate,
                    Some("alternate-reverse") => CssAnimDir::AlternateReverse,
                    _ => CssAnimDir::Normal,
                };
                let timing = props
                    .get("animation-timing-function")
                    .and_then(|s| parse_css_timing(s))
                    .unwrap_or(CssTiming::Ease);
                out.push(CssAnimBinding {
                    name: n,
                    dur_sec,
                    delay_sec,
                    iterations,
                    direction,
                    timing,
                });
            }
        }
    }
    out
}

fn css_selector_matches(sel: &str, tag: &str, id: &str, classes: &[&str]) -> bool {
    let s = sel.trim();
    if s.is_empty() || s.contains(' ') || s.contains('>') {
        // Match leaf simple selector if descendant chain
        if let Some(last) = s.split(|c: char| c.is_ascii_whitespace() || c == '>').last() {
            if !last.is_empty() && last != s {
                return css_selector_matches(last, tag, id, classes);
            }
        }
        return false;
    }
    if let Some(target_id) = s.strip_prefix('#') {
        return !id.is_empty() && id == target_id;
    }
    if let Some(target_cls) = s.strip_prefix('.') {
        return classes.iter().any(|&c| c == target_cls);
    }
    if let Some((t_part, cls_part)) = s.split_once('.') {
        return t_part.eq_ignore_ascii_case(tag) && classes.iter().any(|&c| c == cls_part);
    }
    s.eq_ignore_ascii_case(tag)
}

// ---------------- Cubic Bezier Easing & Animation Evaluation ----------------

fn eval_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let mut t = x;
    for _ in 0..6 {
        let it = 1.0 - t;
        let bx = 3.0 * it * it * t * x1 + 3.0 * it * t * t * x2 + t * t * t;
        let dx = 3.0 * it * it * x1 + 6.0 * it * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if dx.abs() < 1e-5 {
            break;
        }
        t = (t - (bx - x) / dx).clamp(0.0, 1.0);
    }
    let it = 1.0 - t;
    (3.0 * it * it * t * y1 + 3.0 * it * t * t * y2 + t * t * t).clamp(0.0, 1.0)
}

fn eval_css_timing(timing: CssTiming, t: f32) -> f32 {
    match timing {
        CssTiming::Linear => t.clamp(0.0, 1.0),
        CssTiming::Ease => eval_cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
        CssTiming::EaseIn => eval_cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
        CssTiming::EaseOut => eval_cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
        CssTiming::EaseInOut => eval_cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
        CssTiming::CubicBezier(x1, y1, x2, y2) => eval_cubic_bezier(x1, y1, x2, y2, t),
    }
}

fn eval_smil_phase(
    time_sec: f64,
    begin_sec: f64,
    dur_sec: f64,
    repeat_count: Option<f64>,
) -> Option<f32> {
    if dur_sec <= 1e-6 || !time_sec.is_finite() {
        return None;
    }
    let elapsed = time_sec - begin_sec;
    if elapsed < 0.0 {
        return None;
    }
    let cycles = elapsed / dur_sec;
    match repeat_count {
        None => Some((cycles.fract() as f32).clamp(0.0, 1.0)),
        Some(max_rep) if cycles >= max_rep => Some(1.0),
        Some(_) => Some((cycles.fract() as f32).clamp(0.0, 1.0)),
    }
}

fn locate_key_segment(
    u: f32,
    count: usize,
    key_times: &[f32],
    key_splines: &[[f32; 4]],
    calc_mode: CalcMode,
) -> (usize, usize, f32) {
    if count <= 1 {
        return (0, 0, 0.0);
    }
    let seg_count = count - 1;
    let use_kt = key_times.len() == count;
    let mut seg = seg_count - 1;
    let mut local_t = 1.0f32;
    for k in 0..seg_count {
        let t0 = if use_kt {
            key_times[k]
        } else {
            (k as f32) / (seg_count as f32)
        };
        let t1 = if use_kt {
            key_times[k + 1]
        } else {
            ((k + 1) as f32) / (seg_count as f32)
        };
        if u <= t1 || k == seg_count - 1 {
            seg = k;
            let span = (t1 - t0).max(1e-5);
            local_t = ((u - t0) / span).clamp(0.0, 1.0);
            break;
        }
    }
    let eased = match calc_mode {
        CalcMode::Discrete => 0.0,
        CalcMode::Linear => local_t,
        CalcMode::Spline => {
            if let Some(&[x1, y1, x2, y2]) = key_splines.get(seg) {
                eval_cubic_bezier(x1, y1, x2, y2, local_t)
            } else {
                local_t
            }
        }
    };
    (seg, (seg + 1).min(count - 1), eased)
}

fn eval_smil_f32(anim: &SmilAnim, time_sec: f64, ref_dim: f32) -> Option<f32> {
    let u = eval_smil_phase(time_sec, anim.begin_sec, anim.dur_sec, anim.repeat_count)?;
    let (i0, i1, t) = locate_key_segment(
        u,
        anim.values.len(),
        &anim.key_times,
        &anim.key_splines,
        anim.calc_mode,
    );
    let v0 = parse_len(&anim.values[i0], ref_dim)?;
    let v1 = parse_len(&anim.values[i1], ref_dim).unwrap_or(v0);
    Some(v0 + (v1 - v0) * t)
}

fn eval_smil_color(anim: &SmilAnim, time_sec: f64) -> Option<Color> {
    let u = eval_smil_phase(time_sec, anim.begin_sec, anim.dur_sec, anim.repeat_count)?;
    let (i0, i1, t) = locate_key_segment(
        u,
        anim.values.len(),
        &anim.key_times,
        &anim.key_splines,
        anim.calc_mode,
    );
    let c0 = parse_svg_color(&anim.values[i0])?;
    let c1 = parse_svg_color(&anim.values[i1]).unwrap_or(c0);
    Some(c0.lerp(c1, t))
}

fn eval_smil_transform(anim: &SmilTransformAnim, time_sec: f64) -> Option<Mat2D> {
    let u = eval_smil_phase(time_sec, anim.begin_sec, anim.dur_sec, anim.repeat_count)?;
    let (i0, i1, t) = locate_key_segment(
        u,
        anim.values.len(),
        &anim.key_times,
        &anim.key_splines,
        anim.calc_mode,
    );
    let a = &anim.values[i0];
    let b = &anim.values[i1];
    let lerp_arg = |idx: usize, def: f32| -> f32 {
        let v0 = a.get(idx).copied().unwrap_or(def);
        let v1 = b.get(idx).copied().unwrap_or(v0);
        v0 + (v1 - v0) * t
    };
    Some(match anim.kind {
        TransformAnimKind::Translate => Mat2D::translate(lerp_arg(0, 0.0), lerp_arg(1, 0.0)),
        TransformAnimKind::Scale => {
            let sx = lerp_arg(0, 1.0);
            let sy = if a.len() >= 2 || b.len() >= 2 {
                lerp_arg(1, sx)
            } else {
                sx
            };
            Mat2D::scale(sx, sy)
        }
        TransformAnimKind::Rotate => {
            Mat2D::rotate_deg(lerp_arg(0, 0.0), lerp_arg(1, 0.0), lerp_arg(2, 0.0))
        }
        TransformAnimKind::SkewX => Mat2D::skew_x_deg(lerp_arg(0, 0.0)),
        TransformAnimKind::SkewY => Mat2D::skew_y_deg(lerp_arg(0, 0.0)),
    })
}

fn eval_smil_motion(anim: &SmilMotionAnim, time_sec: f64) -> Option<Mat2D> {
    if anim.points.len() < 2 {
        return None;
    }
    let u = eval_smil_phase(time_sec, anim.begin_sec, anim.dur_sec, anim.repeat_count)?;
    let n = anim.points.len() - 1;
    let f = u * (n as f32);
    let idx = (f.floor() as usize).min(n - 1);
    let frac = (f - (idx as f32)).clamp(0.0, 1.0);
    let (x0, y0) = anim.points[idx];
    let (x1, y1) = anim.points[idx + 1];
    Some(Mat2D::translate(x0 + (x1 - x0) * frac, y0 + (y1 - y0) * frac))
}

fn parse_smil_anim(attrs: &HashMap<String, String>) -> Option<SmilAnim> {
    let attr = attrs
        .get("attributename")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())?;
    let dur_sec = attrs
        .get("dur")
        .map(|s| parse_duration_sec(s))
        .unwrap_or(0.0);
    if dur_sec <= 1e-6 {
        return None;
    }
    let values: Vec<String> = if let Some(vs) = attrs.get("values") {
        vs.split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else if let Some(to) = attrs.get("to") {
        let from = attrs.get("from").cloned().unwrap_or_else(|| to.clone());
        vec![from.trim().to_string(), to.trim().to_string()]
    } else {
        return None;
    };
    if values.len() < 2 {
        return None;
    }
    let begin_sec = attrs
        .get("begin")
        .map(|s| parse_signed_time_sec(s))
        .unwrap_or(0.0);
    let repeat_count = match attrs
        .get("repeatcount")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("indefinite") => None,
        Some(v) => v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0),
        None => Some(1.0),
    };
    let key_times = attrs
        .get("keytimes")
        .map(|s| parse_numbers(s))
        .unwrap_or_default();
    let key_splines = attrs
        .get("keysplines")
        .map(|s| {
            s.split(';')
                .filter_map(|seg| {
                    let nums = parse_numbers(seg);
                    if nums.len() >= 4 {
                        Some([nums[0], nums[1], nums[2], nums[3]])
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let calc_mode = match attrs
        .get("calcmode")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("discrete") => CalcMode::Discrete,
        Some("spline") => CalcMode::Spline,
        _ => CalcMode::Linear,
    };
    Some(SmilAnim {
        attr,
        values,
        key_times,
        key_splines,
        dur_sec,
        begin_sec,
        repeat_count,
        calc_mode,
    })
}

fn parse_smil_transform_anim(attrs: &HashMap<String, String>) -> Option<SmilTransformAnim> {
    let dur_sec = attrs
        .get("dur")
        .map(|s| parse_duration_sec(s))
        .unwrap_or(0.0);
    if dur_sec <= 1e-6 {
        return None;
    }
    let kind = match attrs
        .get("type")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("scale") => TransformAnimKind::Scale,
        Some("rotate") => TransformAnimKind::Rotate,
        Some("skewx") => TransformAnimKind::SkewX,
        Some("skewy") => TransformAnimKind::SkewY,
        _ => TransformAnimKind::Translate,
    };
    let raw_vals: Vec<String> = if let Some(vs) = attrs.get("values") {
        vs.split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else if let Some(to) = attrs.get("to") {
        let from = attrs
            .get("from")
            .cloned()
            .unwrap_or_else(|| "0".to_string());
        vec![from, to.clone()]
    } else {
        return None;
    };
    let values: Vec<Vec<f32>> = raw_vals
        .iter()
        .map(|s| parse_numbers(s))
        .filter(|v| !v.is_empty())
        .collect();
    if values.len() < 2 {
        return None;
    }
    let begin_sec = attrs
        .get("begin")
        .map(|s| parse_signed_time_sec(s))
        .unwrap_or(0.0);
    let repeat_count = match attrs
        .get("repeatcount")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("indefinite") => None,
        Some(v) => v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0),
        None => Some(1.0),
    };
    let additive_sum = attrs
        .get("additive")
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("sum"));
    let key_times = attrs
        .get("keytimes")
        .map(|s| parse_numbers(s))
        .unwrap_or_default();
    let key_splines = attrs
        .get("keysplines")
        .map(|s| {
            s.split(';')
                .filter_map(|seg| {
                    let nums = parse_numbers(seg);
                    if nums.len() >= 4 {
                        Some([nums[0], nums[1], nums[2], nums[3]])
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let calc_mode = match attrs
        .get("calcmode")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("discrete") => CalcMode::Discrete,
        Some("spline") => CalcMode::Spline,
        _ => CalcMode::Linear,
    };
    Some(SmilTransformAnim {
        kind,
        values,
        key_times,
        key_splines,
        dur_sec,
        begin_sec,
        repeat_count,
        additive_sum,
        calc_mode,
    })
}

fn parse_smil_motion_anim(attrs: &HashMap<String, String>) -> Option<SmilMotionAnim> {
    let dur_sec = attrs
        .get("dur")
        .map(|s| parse_duration_sec(s))
        .unwrap_or(0.0);
    if dur_sec <= 1e-6 {
        return None;
    }
    let path_str = attrs.get("path")?;
    let segs = parse_svg_path_data(path_str);
    let points = sample_path_polyline(&segs);
    if points.len() < 2 {
        return None;
    }
    let begin_sec = attrs
        .get("begin")
        .map(|s| parse_signed_time_sec(s))
        .unwrap_or(0.0);
    let repeat_count = match attrs
        .get("repeatcount")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("indefinite") => None,
        Some(v) => v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0),
        None => Some(1.0),
    };
    Some(SmilMotionAnim {
        points,
        dur_sec,
        begin_sec,
        repeat_count,
    })
}

// ---------------- SVG Document Parser & Evaluator ----------------

#[derive(Clone, Debug)]
struct RawXmlElem {
    name: String,
    attrs: HashMap<String, String>,
    text: String,
    children: Vec<RawXmlElem>,
}

fn build_xml_tree(tokens: Vec<XmlToken>) -> Option<RawXmlElem> {
    let mut stack: Vec<RawXmlElem> = Vec::new();
    let mut root: Option<RawXmlElem> = None;
    let mut total = 0usize;

    for tok in tokens {
        match tok {
            XmlToken::StartTag {
                name,
                attrs,
                self_closing,
            } => {
                if total >= MAX_SVG_NODES || stack.len() >= MAX_SVG_DEPTH {
                    continue;
                }
                total += 1;
                let elem = RawXmlElem {
                    name,
                    attrs,
                    text: String::new(),
                    children: Vec::new(),
                };
                if self_closing {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(elem);
                    } else if root.is_none() {
                        root = Some(elem);
                    }
                } else {
                    stack.push(elem);
                }
            }
            XmlToken::Text(txt) => {
                if let Some(cur) = stack.last_mut() {
                    cur.text.push_str(&txt);
                }
            }
            XmlToken::EndTag(end_name) => {
                if let Some(pos) = stack.iter().rposition(|e| e.name == end_name) {
                    while stack.len() > pos {
                        let done = stack.pop().unwrap();
                        if let Some(parent) = stack.last_mut() {
                            parent.children.push(done);
                        } else {
                            root = Some(done);
                        }
                    }
                }
            }
        }
    }
    while let Some(done) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(done);
        } else if root.is_none() {
            root = Some(done);
        }
    }
    root
}

fn collect_styles(elem: &RawXmlElem, css: &mut ParsedCss) {
    if elem.name == "style" && !elem.text.is_empty() {
        parse_css_stylesheet(&elem.text, css);
    }
    for ch in &elem.children {
        collect_styles(ch, css);
    }
}

fn resolve_elem_props(elem: &RawXmlElem, css: &ParsedCss) -> HashMap<String, String> {
    let mut props: HashMap<String, String> = HashMap::new();
    let id = elem.attrs.get("id").map(|s| s.as_str()).unwrap_or("");
    let class_str = elem.attrs.get("class").map(|s| s.as_str()).unwrap_or("");
    let classes: Vec<&str> = class_str.split_whitespace().collect();

    // 1. Presentation attributes (lowest specificity)
    for (k, v) in &elem.attrs {
        if k != "style" && k != "class" && k != "id" {
            props.insert(k.clone(), v.clone());
        }
    }
    // 2. Stylesheet rules
    for (sel, decls) in &css.rules {
        if css_selector_matches(sel, &elem.name, id, &classes) {
            for (k, v) in decls {
                props.insert(k.clone(), v.clone());
            }
        }
    }
    // 3. Inline style="..." (highest specificity)
    if let Some(st) = elem.attrs.get("style") {
        for (k, v) in parse_inline_decls(st) {
            props.insert(k, v);
        }
    }
    props
}

fn parse_style_from_props(props: &HashMap<String, String>) -> SvgStyle {
    SvgStyle {
        fill: props.get("fill").and_then(|v| parse_svg_paint(v)),
        stroke: props.get("stroke").and_then(|v| parse_svg_paint(v)),
        stroke_width: props.get("stroke-width").and_then(|v| parse_f32_prefix(v)),
        opacity: props
            .get("opacity")
            .and_then(|v| parse_f32_prefix(v))
            .map(|v| v.clamp(0.0, 1.0)),
        fill_opacity: props
            .get("fill-opacity")
            .and_then(|v| parse_f32_prefix(v))
            .map(|v| v.clamp(0.0, 1.0)),
        stroke_opacity: props
            .get("stroke-opacity")
            .and_then(|v| parse_f32_prefix(v))
            .map(|v| v.clamp(0.0, 1.0)),
        color: props.get("color").and_then(|v| parse_svg_color(v)),
        display_none: props
            .get("display")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
            || props
                .get("visibility")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("hidden")),
    }
}

fn parse_gradient(elem: &RawXmlElem, css: &ParsedCss, vb: RectF, has_anims: &mut bool) -> Option<SvgGradient> {
    let id = elem.attrs.get("id")?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let user_space = elem
        .attrs
        .get("gradientunits")
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("userspaceonuse"));
    let kind = if elem.name == "lineargradient" {
        SvgGradientKind::Linear {
            x1: elem
                .attrs
                .get("x1")
                .map(|s| parse_grad_coord(s, user_space, vb.w, 0.0))
                .unwrap_or(0.0),
            y1: elem
                .attrs
                .get("y1")
                .map(|s| parse_grad_coord(s, user_space, vb.h, 0.0))
                .unwrap_or(0.0),
            x2: elem
                .attrs
                .get("x2")
                .map(|s| parse_grad_coord(s, user_space, vb.w, if user_space { vb.w } else { 1.0 }))
                .unwrap_or(if user_space { vb.w } else { 1.0 }),
            y2: elem
                .attrs
                .get("y2")
                .map(|s| parse_grad_coord(s, user_space, vb.h, 0.0))
                .unwrap_or(0.0),
        }
    } else {
        let def_c = if user_space { vb.w * 0.5 } else { 0.5 };
        let def_cy = if user_space { vb.h * 0.5 } else { 0.5 };
        let def_r = if user_space { vb.w.min(vb.h) * 0.5 } else { 0.5 };
        let cx = elem
            .attrs
            .get("cx")
            .map(|s| parse_grad_coord(s, user_space, vb.w, def_c))
            .unwrap_or(def_c);
        let cy = elem
            .attrs
            .get("cy")
            .map(|s| parse_grad_coord(s, user_space, vb.h, def_cy))
            .unwrap_or(def_cy);
        let r = elem
            .attrs
            .get("r")
            .map(|s| parse_grad_coord(s, user_space, vb.w.min(vb.h), def_r))
            .unwrap_or(def_r);
        let fx = elem
            .attrs
            .get("fx")
            .map(|s| parse_grad_coord(s, user_space, vb.w, cx))
            .unwrap_or(cx);
        let fy = elem
            .attrs
            .get("fy")
            .map(|s| parse_grad_coord(s, user_space, vb.h, cy))
            .unwrap_or(cy);
        SvgGradientKind::Radial { cx, cy, r, fx, fy }
    };
    let transform = elem
        .attrs
        .get("gradienttransform")
        .map(|s| parse_svg_transform(s))
        .unwrap_or_else(Mat2D::identity);

    let mut stops = Vec::new();
    let mut anims = Vec::new();
    let mut transform_anims = Vec::new();
    for ch in &elem.children {
        match ch.name.as_str() {
            "stop" => {
                let sp = resolve_elem_props(ch, css);
                let offset = sp
                    .get("offset")
                    .map(|s| parse_grad_coord(s, false, 1.0, 0.0).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let color = sp
                    .get("stop-color")
                    .and_then(|s| parse_svg_color(s))
                    .unwrap_or(Color::rgb(0, 0, 0));
                let opacity = sp
                    .get("stop-opacity")
                    .and_then(|s| parse_f32_prefix(s))
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                let mut stop_anims = Vec::new();
                for gch in &ch.children {
                    if gch.name == "animate" {
                        if let Some(a) = parse_smil_anim(&gch.attrs) {
                            *has_anims = true;
                            stop_anims.push(a);
                        }
                    }
                }
                stops.push(SvgGradStop {
                    offset,
                    color,
                    opacity,
                    anims: stop_anims,
                });
            }
            "animate" => {
                if let Some(a) = parse_smil_anim(&ch.attrs) {
                    *has_anims = true;
                    anims.push(a);
                }
            }
            "animatetransform" => {
                if let Some(ta) = parse_smil_transform_anim(&ch.attrs) {
                    *has_anims = true;
                    transform_anims.push(ta);
                }
            }
            _ => {}
        }
    }
    Some(SvgGradient {
        id,
        kind,
        user_space,
        transform,
        stops,
        anims,
        transform_anims,
    })
}

fn parse_svg_node(
    elem: &RawXmlElem,
    css: &ParsedCss,
    vb: RectF,
    gradients: &mut HashMap<String, SvgGradient>,
    defs_nodes: &mut HashMap<String, SvgNode>,
    has_anims: &mut bool,
    path_counter: &mut usize,
    in_defs: bool,
) -> Option<SvgNode> {
    match elem.name.as_str() {
        "style" | "title" | "desc" | "metadata" | "filter" | "clippath" | "mask" => return None,
        "lineargradient" | "radialgradient" => {
            if let Some(g) = parse_gradient(elem, css, vb, has_anims) {
                gradients.insert(g.id.clone(), g);
            }
            return None;
        }
        "defs" => {
            for ch in &elem.children {
                if let Some(n) = parse_svg_node(
                    ch,
                    css,
                    vb,
                    gradients,
                    defs_nodes,
                    has_anims,
                    path_counter,
                    true,
                ) {
                    if !n.id.is_empty() {
                        defs_nodes.insert(n.id.clone(), n);
                    }
                }
            }
            return None;
        }
        "animate" | "animatetransform" | "animatemotion" | "set" => return None,
        _ => {}
    }

    let props = resolve_elem_props(elem, css);
    let style = parse_style_from_props(&props);
    let id = elem.attrs.get("id").cloned().unwrap_or_default();
    let transform = props
        .get("transform")
        .map(|s| parse_svg_transform(s))
        .unwrap_or_else(Mat2D::identity);
    let transform_origin = props.get("transform-origin").and_then(|s| {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() >= 2 {
            let ox = parse_len(parts[0], vb.w)?;
            let oy = parse_len(parts[1], vb.h)?;
            Some((ox, oy))
        } else {
            None
        }
    });

    let shape = match elem.name.as_str() {
        "g" | "svg" | "symbol" | "a" => SvgShape::Group,
        "rect" => {
            let x = elem.attrs.get("x").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let y = elem.attrs.get("y").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            let w = elem.attrs.get("width").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let h = elem.attrs.get("height").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            let rx_opt = elem.attrs.get("rx").and_then(|s| parse_len(s, vb.w));
            let ry_opt = elem.attrs.get("ry").and_then(|s| parse_len(s, vb.h));
            let rx = rx_opt.or(ry_opt).unwrap_or(0.0).max(0.0);
            let ry = ry_opt.or(rx_opt).unwrap_or(0.0).max(0.0);
            SvgShape::Rect { x, y, w, h, rx, ry }
        }
        "circle" => {
            let cx = elem.attrs.get("cx").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let cy = elem.attrs.get("cy").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            let r = elem
                .attrs
                .get("r")
                .and_then(|s| parse_len(s, vb.w.min(vb.h)))
                .unwrap_or(0.0)
                .max(0.0);
            SvgShape::Circle { cx, cy, r }
        }
        "ellipse" => {
            let cx = elem.attrs.get("cx").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let cy = elem.attrs.get("cy").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            let rx = elem.attrs.get("rx").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0).max(0.0);
            let ry = elem.attrs.get("ry").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0).max(0.0);
            SvgShape::Ellipse { cx, cy, rx, ry }
        }
        "line" => {
            let x1 = elem.attrs.get("x1").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let y1 = elem.attrs.get("y1").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            let x2 = elem.attrs.get("x2").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let y2 = elem.attrs.get("y2").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            SvgShape::Line { x1, y1, x2, y2 }
        }
        "polyline" | "polygon" => {
            let nums = elem
                .attrs
                .get("points")
                .map(|s| parse_numbers(s))
                .unwrap_or_default();
            let points: Vec<(f32, f32)> = nums.chunks_exact(2).map(|c| (c[0], c[1])).collect();
            SvgShape::Polyline {
                points,
                closed: elem.name == "polygon",
            }
        }
        "path" => {
            let segs = elem
                .attrs
                .get("d")
                .map(|s| parse_svg_path_data(s))
                .unwrap_or_default();
            let cache_id = *path_counter;
            *path_counter += 1;
            SvgShape::Path { segs, cache_id }
        }
        "use" => {
            let href = elem
                .attrs
                .get("href")
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .unwrap_or_default();
            let x = elem.attrs.get("x").and_then(|s| parse_len(s, vb.w)).unwrap_or(0.0);
            let y = elem.attrs.get("y").and_then(|s| parse_len(s, vb.h)).unwrap_or(0.0);
            SvgShape::Use { href, x, y }
        }
        _ => return None,
    };

    let mut anims = Vec::new();
    let mut transform_anims = Vec::new();
    let mut motion_anims = Vec::new();
    let mut children = Vec::new();

    for ch in &elem.children {
        match ch.name.as_str() {
            "animate" => {
                if let Some(a) = parse_smil_anim(&ch.attrs) {
                    *has_anims = true;
                    anims.push(a);
                }
            }
            "animatetransform" => {
                if let Some(ta) = parse_smil_transform_anim(&ch.attrs) {
                    *has_anims = true;
                    transform_anims.push(ta);
                }
            }
            "animatemotion" => {
                if let Some(ma) = parse_smil_motion_anim(&ch.attrs) {
                    *has_anims = true;
                    motion_anims.push(ma);
                }
            }
            _ => {
                if let Some(child_node) = parse_svg_node(
                    ch,
                    css,
                    vb,
                    gradients,
                    defs_nodes,
                    has_anims,
                    path_counter,
                    in_defs,
                ) {
                    children.push(child_node);
                }
            }
        }
    }

    let css_anims: Vec<CssAnimBinding> = parse_css_animations(&props)
        .into_iter()
        .filter(|b| css.keyframes.contains_key(&b.name))
        .collect();
    if !css_anims.is_empty() {
        *has_anims = true;
    }

    let node = SvgNode {
        id: id.clone(),
        shape,
        style,
        transform,
        transform_origin,
        anims,
        transform_anims,
        motion_anims,
        css_anims,
        children,
    };

    if !in_defs && !id.is_empty() {
        defs_nodes.insert(id, node.clone());
    }
    Some(node)
}

impl SvgDocument {
    /// Parses an SVG string safely without ever panicking on malformed, truncated, or huge input.
    pub fn parse(svg_text: &str) -> Option<Self> {
        if svg_text.is_empty() || svg_text.len() > MAX_SVG_BYTES {
            return None;
        }
        let tokens = tokenize_xml(svg_text);
        let root = build_xml_tree(tokens)?;
        let svg_elem = if root.name == "svg" {
            &root
        } else {
            root.children.iter().find(|c| c.name == "svg")?
        };

        let mut vb = RectF::new(0.0, 0.0, 1280.0, 720.0);
        if let Some(vb_str) = svg_elem.attrs.get("viewbox") {
            let nums = parse_numbers(vb_str);
            if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                vb = RectF::new(nums[0], nums[1], nums[2], nums[3]);
            }
        } else {
            let w = svg_elem
                .attrs
                .get("width")
                .and_then(|s| parse_f32_prefix(s))
                .filter(|&v| v > 0.0)
                .unwrap_or(1280.0);
            let h = svg_elem
                .attrs
                .get("height")
                .and_then(|s| parse_f32_prefix(s))
                .filter(|&v| v > 0.0)
                .unwrap_or(720.0);
            vb = RectF::new(0.0, 0.0, w, h);
        }

        let mut css = ParsedCss::default();
        collect_styles(svg_elem, &mut css);

        let mut gradients = HashMap::new();
        let mut defs_nodes = HashMap::new();
        let mut root_children = Vec::new();
        let mut has_animations = false;
        let mut path_counter = 0usize;

        for ch in &svg_elem.children {
            if let Some(node) = parse_svg_node(
                ch,
                &css,
                vb,
                &mut gradients,
                &mut defs_nodes,
                &mut has_animations,
                &mut path_counter,
                false,
            ) {
                root_children.push(node);
            }
        }

        Some(Self {
            view_box: vb,
            gradients,
            defs_nodes,
            keyframes: css.keyframes,
            root_children,
            has_animations,
            path_count: path_counter,
        })
    }

    /// Evaluates the entire SVG scene graph at `time_sec`, resolving inherited styles,
    /// SMIL `<animate>`/`<animateTransform>`/`<animateMotion>`, and CSS `@keyframes` into
    /// flat draw commands.
    pub fn evaluate_at(&self, time_sec: f64) -> Vec<EvalSvgDrawCmd> {
        let mut out = Vec::with_capacity(64);
        let init_fill = SvgPaint::Solid(Color::rgb(0, 0, 0));
        let init_stroke = SvgPaint::None;
        let init_color = Color::rgb(255, 255, 255);
        for child in &self.root_children {
            self.eval_node(
                child,
                time_sec,
                Mat2D::identity(),
                &init_fill,
                &init_stroke,
                1.0,
                1.0,
                1.0,
                1.0,
                init_color,
                0,
                &mut out,
            );
        }
        out
    }

    /// Evaluates a gradient's animated coordinates and stops at `time_sec`.
    pub fn eval_gradient(&self, id: &str, time_sec: f64) -> Option<(SvgGradientKind, bool, Mat2D, Vec<(f32, Color)>)> {
        let g = self.gradients.get(id)?;
        let mut kind = g.kind.clone();
        let vb = self.view_box;
        let ref_x = if g.user_space { vb.w } else { 1.0 };
        let ref_y = if g.user_space { vb.h } else { 1.0 };
        let ref_r = if g.user_space { vb.w.min(vb.h) } else { 1.0 };

        for a in &g.anims {
            match (&mut kind, a.attr.as_str()) {
                (SvgGradientKind::Linear { x1, .. }, "x1") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_x) {
                        *x1 = v;
                    }
                }
                (SvgGradientKind::Linear { y1, .. }, "y1") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_y) {
                        *y1 = v;
                    }
                }
                (SvgGradientKind::Linear { x2, .. }, "x2") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_x) {
                        *x2 = v;
                    }
                }
                (SvgGradientKind::Linear { y2, .. }, "y2") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_y) {
                        *y2 = v;
                    }
                }
                (SvgGradientKind::Radial { cx, .. }, "cx") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_x) {
                        *cx = v;
                    }
                }
                (SvgGradientKind::Radial { cy, .. }, "cy") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_y) {
                        *cy = v;
                    }
                }
                (SvgGradientKind::Radial { r, .. }, "r") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_r) {
                        *r = v.max(0.001);
                    }
                }
                (SvgGradientKind::Radial { fx, .. }, "fx") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_x) {
                        *fx = v;
                    }
                }
                (SvgGradientKind::Radial { fy, .. }, "fy") => {
                    if let Some(v) = eval_smil_f32(a, time_sec, ref_y) {
                        *fy = v;
                    }
                }
                _ => {}
            }
        }

        let mut xf = g.transform;
        for ta in &g.transform_anims {
            if let Some(m) = eval_smil_transform(ta, time_sec) {
                xf = if ta.additive_sum { m.then(xf) } else { m };
            }
        }

        let mut stops = Vec::with_capacity(g.stops.len());
        for st in &g.stops {
            let mut off = st.offset;
            let mut col = st.color;
            let mut op = st.opacity;
            for a in &st.anims {
                match a.attr.as_str() {
                    "offset" => {
                        if let Some(v) = eval_smil_f32(a, time_sec, 1.0) {
                            off = v.clamp(0.0, 1.0);
                        }
                    }
                    "stop-color" => {
                        if let Some(c) = eval_smil_color(a, time_sec) {
                            col = c;
                        }
                    }
                    "stop-opacity" => {
                        if let Some(v) = eval_smil_f32(a, time_sec, 1.0) {
                            op = v.clamp(0.0, 1.0);
                        }
                    }
                    _ => {}
                }
            }
            stops.push((off, col.with_alpha((col.a * op).clamp(0.0, 1.0))));
        }
        Some((kind, g.user_space, xf, stops))
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_node(
        &self,
        node: &SvgNode,
        time_sec: f64,
        parent_xf: Mat2D,
        parent_fill: &SvgPaint,
        parent_stroke: &SvgPaint,
        parent_stroke_w: f32,
        parent_opacity: f32,
        parent_fill_op: f32,
        parent_stroke_op: f32,
        parent_color: Color,
        depth: usize,
        out: &mut Vec<EvalSvgDrawCmd>,
    ) {
        if depth >= MAX_SVG_DEPTH || out.len() >= MAX_SVG_NODES || node.style.display_none {
            return;
        }

        let mut fill = node.style.fill.clone().unwrap_or_else(|| parent_fill.clone());
        let mut stroke = node
            .style
            .stroke
            .clone()
            .unwrap_or_else(|| parent_stroke.clone());
        let mut stroke_w = node.style.stroke_width.unwrap_or(parent_stroke_w);
        let mut node_op = node.style.opacity.unwrap_or(1.0);
        let mut fill_op = node.style.fill_opacity.unwrap_or(parent_fill_op);
        let mut stroke_op = node.style.stroke_opacity.unwrap_or(parent_stroke_op);
        let cur_color = node.style.color.unwrap_or(parent_color);
        let mut shape = node.shape.clone();
        let mut local_xf = node.transform;

        // 1. Evaluate SMIL <animate> on geometry & style attributes
        let vb = self.view_box;
        for a in &node.anims {
            match a.attr.as_str() {
                "opacity" => {
                    if let Some(v) = eval_smil_f32(a, time_sec, 1.0) {
                        node_op = v.clamp(0.0, 1.0);
                    }
                }
                "fill-opacity" => {
                    if let Some(v) = eval_smil_f32(a, time_sec, 1.0) {
                        fill_op = v.clamp(0.0, 1.0);
                    }
                }
                "stroke-opacity" => {
                    if let Some(v) = eval_smil_f32(a, time_sec, 1.0) {
                        stroke_op = v.clamp(0.0, 1.0);
                    }
                }
                "stroke-width" => {
                    if let Some(v) = eval_smil_f32(a, time_sec, vb.w.min(vb.h)) {
                        stroke_w = v.max(0.0);
                    }
                }
                "fill" => {
                    if let Some(c) = eval_smil_color(a, time_sec) {
                        fill = SvgPaint::Solid(c);
                    }
                }
                "stroke" => {
                    if let Some(c) = eval_smil_color(a, time_sec) {
                        stroke = SvgPaint::Solid(c);
                    }
                }
                _ => match (&mut shape, a.attr.as_str()) {
                    (SvgShape::Circle { cx, .. }, "cx")
                    | (SvgShape::Ellipse { cx, .. }, "cx") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *cx = v;
                        }
                    }
                    (SvgShape::Circle { cy, .. }, "cy")
                    | (SvgShape::Ellipse { cy, .. }, "cy") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *cy = v;
                        }
                    }
                    (SvgShape::Circle { r, .. }, "r") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w.min(vb.h)) {
                            *r = v.max(0.0);
                        }
                    }
                    (SvgShape::Ellipse { rx, .. }, "rx") | (SvgShape::Rect { rx, .. }, "rx") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *rx = v.max(0.0);
                        }
                    }
                    (SvgShape::Ellipse { ry, .. }, "ry") | (SvgShape::Rect { ry, .. }, "ry") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *ry = v.max(0.0);
                        }
                    }
                    (SvgShape::Rect { x, .. }, "x") | (SvgShape::Use { x, .. }, "x") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *x = v;
                        }
                    }
                    (SvgShape::Rect { y, .. }, "y") | (SvgShape::Use { y, .. }, "y") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *y = v;
                        }
                    }
                    (SvgShape::Rect { w, .. }, "width") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *w = v.max(0.0);
                        }
                    }
                    (SvgShape::Rect { h, .. }, "height") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *h = v.max(0.0);
                        }
                    }
                    (SvgShape::Line { x1, .. }, "x1") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *x1 = v;
                        }
                    }
                    (SvgShape::Line { y1, .. }, "y1") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *y1 = v;
                        }
                    }
                    (SvgShape::Line { x2, .. }, "x2") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.w) {
                            *x2 = v;
                        }
                    }
                    (SvgShape::Line { y2, .. }, "y2") => {
                        if let Some(v) = eval_smil_f32(a, time_sec, vb.h) {
                            *y2 = v;
                        }
                    }
                    _ => {}
                },
            }
        }

        // 2. Evaluate SMIL <animateTransform> & <animateMotion>
        for ta in &node.transform_anims {
            if let Some(m) = eval_smil_transform(ta, time_sec) {
                local_xf = if ta.additive_sum {
                    m.then(local_xf)
                } else {
                    m
                };
            }
        }
        for ma in &node.motion_anims {
            if let Some(m) = eval_smil_motion(ma, time_sec) {
                local_xf = m.then(local_xf);
            }
        }

        // 3. Evaluate CSS @keyframes bindings
        for bind in &node.css_anims {
            if let Some(stops) = self.keyframes.get(&bind.name) {
                self.apply_css_keyframes(
                    bind,
                    stops,
                    time_sec,
                    node.transform_origin,
                    &mut local_xf,
                    &mut node_op,
                    &mut fill,
                    &mut stroke,
                );
            }
        }

        let eff_opacity = (parent_opacity * node_op).clamp(0.0, 1.0);
        if eff_opacity <= 0.002 {
            return;
        }
        let world_xf = local_xf.then(parent_xf);

        match &shape {
            SvgShape::Group => {
                for ch in &node.children {
                    self.eval_node(
                        ch,
                        time_sec,
                        world_xf,
                        &fill,
                        &stroke,
                        stroke_w,
                        eff_opacity,
                        fill_op,
                        stroke_op,
                        cur_color,
                        depth + 1,
                        out,
                    );
                }
            }
            SvgShape::Use { href, x, y } => {
                if let Some(target) = self.defs_nodes.get(href) {
                    let use_xf = Mat2D::translate(*x, *y).then(world_xf);
                    self.eval_node(
                        target,
                        time_sec,
                        use_xf,
                        &fill,
                        &stroke,
                        stroke_w,
                        eff_opacity,
                        fill_op,
                        stroke_op,
                        cur_color,
                        depth + 1,
                        out,
                    );
                }
            }
            _ => {
                out.push(EvalSvgDrawCmd {
                    shape,
                    transform: world_xf,
                    fill,
                    stroke,
                    stroke_width: stroke_w,
                    fill_opacity: fill_op,
                    stroke_opacity: stroke_op,
                    group_opacity: eff_opacity,
                    current_color: cur_color,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_css_keyframes(
        &self,
        bind: &CssAnimBinding,
        stops: &[CssKeyframeStop],
        time_sec: f64,
        origin: Option<(f32, f32)>,
        local_xf: &mut Mat2D,
        node_op: &mut f32,
        fill: &mut SvgPaint,
        stroke: &mut SvgPaint,
    ) {
        if stops.is_empty() || bind.dur_sec <= 1e-6 || !time_sec.is_finite() {
            return;
        }
        let elapsed = time_sec - bind.delay_sec;
        if elapsed < 0.0 {
            return;
        }
        let raw_cycles = elapsed / bind.dur_sec;
        let (iter_idx, mut frac) = match bind.iterations {
            None => (raw_cycles.floor() as u64, raw_cycles.fract() as f32),
            Some(max_it) if raw_cycles >= max_it => ((max_it.ceil() as u64).saturating_sub(1), 1.0),
            Some(_) => (raw_cycles.floor() as u64, raw_cycles.fract() as f32),
        };
        frac = match bind.direction {
            CssAnimDir::Normal => frac,
            CssAnimDir::Reverse => 1.0 - frac,
            CssAnimDir::Alternate => {
                if (iter_idx & 1) == 1 {
                    1.0 - frac
                } else {
                    frac
                }
            }
            CssAnimDir::AlternateReverse => {
                if (iter_idx & 1) == 0 {
                    1.0 - frac
                } else {
                    frac
                }
            }
        }
        .clamp(0.0, 1.0);

        let mut i0 = 0usize;
        let mut i1 = stops.len() - 1;
        for k in 0..stops.len().saturating_sub(1) {
            if frac >= stops[k].offset && frac <= stops[k + 1].offset {
                i0 = k;
                i1 = k + 1;
                break;
            }
        }
        let s0 = &stops[i0];
        let s1 = &stops[i1];
        let span = (s1.offset - s0.offset).max(1e-5);
        let seg_t = eval_css_timing(bind.timing, ((frac - s0.offset) / span).clamp(0.0, 1.0));

        // Interpolate opacity
        if let (Some(o0), Some(o1)) = (
            s0.props.get("opacity").and_then(|v| parse_f32_prefix(v)),
            s1.props.get("opacity").and_then(|v| parse_f32_prefix(v)),
        ) {
            *node_op = (o0 + (o1 - o0) * seg_t).clamp(0.0, 1.0);
        }
        // Interpolate fill color
        if let (Some(c0), Some(c1)) = (
            s0.props.get("fill").and_then(|v| parse_svg_color(v)),
            s1.props.get("fill").and_then(|v| parse_svg_color(v)),
        ) {
            *fill = SvgPaint::Solid(c0.lerp(c1, seg_t));
        }
        // Interpolate stroke color
        if let (Some(c0), Some(c1)) = (
            s0.props.get("stroke").and_then(|v| parse_svg_color(v)),
            s1.props.get("stroke").and_then(|v| parse_svg_color(v)),
        ) {
            *stroke = SvgPaint::Solid(c0.lerp(c1, seg_t));
        }
        // Interpolate transform (component-wise translate / scale / rotate interpolation!)
        if let (Some(t0), Some(t1)) = (s0.props.get("transform"), s1.props.get("transform")) {
            let m0 = parse_svg_transform(t0);
            let m1 = parse_svg_transform(t1);
            let mut interp = Mat2D {
                m11: m0.m11 + (m1.m11 - m0.m11) * seg_t,
                m12: m0.m12 + (m1.m12 - m0.m12) * seg_t,
                m21: m0.m21 + (m1.m21 - m0.m21) * seg_t,
                m22: m0.m22 + (m1.m22 - m0.m22) * seg_t,
                m31: m0.m31 + (m1.m31 - m0.m31) * seg_t,
                m32: m0.m32 + (m1.m32 - m0.m32) * seg_t,
            };
            if let Some((ox, oy)) = origin {
                interp = Mat2D::translate(-ox, -oy)
                    .then(interp)
                    .then(Mat2D::translate(ox, oy));
            }
            *local_xf = interp.then(*local_xf);
        }
    }
}

// ============================================================================
// Windows GPU / WIC / Direct2D / MediaFoundation Custom Background Engine
// ============================================================================

#[cfg(target_os = "windows")]
pub mod win_engine {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, UNIX_EPOCH};
    use windows::core::{s, w, Interface, GUID, HRESULT, PCSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_BORDER_MODE_HARD, D2D1_COLOR_F,
        D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
        D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_RECT_F, D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        CLSID_D2D1GaussianBlur, ID2D1Bitmap1, ID2D1Brush, ID2D1DeviceContext, ID2D1Effect,
        ID2D1Factory1, ID2D1Image, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush,
        ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE,
        D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
        D2D1_ELLIPSE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_GAUSSIANBLUR_OPTIMIZATION_QUALITY,
        D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
        D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_UINT32,
        D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Imaging::{
        GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
        WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows_numerics::{Matrix3x2, Vector2};

    const MAX_STATIC_IMG_DIM: u32 = 2560;
    const MAX_ANIM_IMG_DIM: u32 = 1280;
    const MAX_ANIM_IMG_FRAMES: usize = 180;
    const MAX_VIDEO_DIM: u32 = 1280;
    /// Total decoded premultiplied-BGRA budget across ALL animated GIF/WebP frames.
    pub(crate) const ANIM_DECODE_BUDGET_BYTES: u64 = 64 * 1024 * 1024;
    /// Lower bound for the adaptive animated decode long edge.
    const MIN_ANIM_IMG_DIM: u32 = 256;
    /// Minimum interval between on-disk `fs::metadata` re-checks of an already-loaded media path.
    pub(crate) const STAT_RECHECK_INTERVAL: Duration = Duration::from_secs(2);

    /// Adaptive long-edge cap for animated GIF/WebP decode so that `frame_count` frames of
    /// `max_dim x max_dim` RGBA stay within `ANIM_DECODE_BUDGET_BYTES`
    /// (`sqrt(budget / (4 * frames))`, clamped to `MIN_ANIM_IMG_DIM..=MAX_ANIM_IMG_DIM`).
    pub(crate) fn anim_decode_max_dim(frame_count: usize) -> u32 {
        let frames = frame_count.clamp(1, MAX_ANIM_IMG_FRAMES) as f64;
        let dim = (ANIM_DECODE_BUDGET_BYTES as f64 / (4.0 * frames)).sqrt().floor();
        (dim as u32).clamp(MIN_ANIM_IMG_DIM, MAX_ANIM_IMG_DIM)
    }

    /// Scales logical `(w, h)` so the long edge fits `max_dim` (never upscales).
    pub(crate) fn fit_long_edge(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
        let scale = (max_dim as f32 / w.max(h).max(1) as f32).min(1.0);
        (
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
        )
    }

    /// Max frames that fit the decode budget at `out_w x out_h` (hard guarantee even when the
    /// adaptive dimension hits its lower clamp).
    pub(crate) fn anim_frame_cap_for_budget(out_w: u32, out_h: u32) -> usize {
        let per_frame = (out_w as u64).max(1) * (out_h as u64).max(1) * 4;
        ((ANIM_DECODE_BUDGET_BYTES / per_frame) as usize).clamp(1, MAX_ANIM_IMG_FRAMES)
    }

    /// Frame index active at `eval_t` seconds for a looping animation with per-frame delays.
    pub(crate) fn animated_frame_index<I: IntoIterator<Item = u32>>(
        delays_ms: I,
        total_ms: u64,
        eval_t: f64,
    ) -> usize {
        let t_ms = ((eval_t.max(0.0) * 1000.0) as u64) % total_ms.max(1);
        let mut acc = 0u64;
        for (idx, d) in delays_ms.into_iter().enumerate() {
            acc += d as u64;
            if t_ms < acc {
                return idx;
            }
        }
        0
    }

    /// Offscreen blur downsample divisor: full-res below 0.5 DIP, 0.5x from 0.5 DIP, 0.25x from 6 DIP.
    #[inline]
    pub(crate) fn blur_downsample_div(blur_dip: f32) -> f32 {
        if blur_dip >= 6.0 {
            4.0
        } else if blur_dip >= 0.5 {
            2.0
        } else {
            1.0
        }
    }

    /// Result of the throttled on-disk freshness probe in `CustomBgEngine::ensure_loaded`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum DiskPoll {
        /// Loaded media is current (or the re-stat throttle window has not elapsed).
        Unchanged,
        /// Path changed or the file was modified on disk -> reload with these stats.
        Changed { len: u64, mtime_ns: u128 },
        /// `fs::metadata` failed (file missing / inaccessible).
        Missing,
    }

    #[inline]
    fn to_mat3x2(m: Mat2D) -> Matrix3x2 {
        Matrix3x2 {
            M11: m.m11,
            M12: m.m12,
            M21: m.m21,
            M22: m.m22,
            M31: m.m31,
            M32: m.m32,
        }
    }

    #[inline]
    fn to_d2d_color(c: Color) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: c.r,
            g: c.g,
            b: c.b,
            a: c.a,
        }
    }

    #[inline]
    fn pt2(x: f32, y: f32) -> Vector2 {
        Vector2 { X: x, Y: y }
    }

    #[inline]
    fn premultiply_bgra_in_place(buf: &mut [u8]) {
        for px in buf.chunks_exact_mut(4) {
            let a = px[3] as u16;
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
                px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
                px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
            }
        }
    }

    struct AnimatedCpuFrame {
        bgra_premul: Vec<u8>,
        delay_ms: u32,
    }

    struct AnimatedImageAsset {
        width: u32,
        height: u32,
        frames: Vec<AnimatedCpuFrame>,
        total_ms: u64,
        gpu_bmp: ID2D1Bitmap1,
        uploaded_idx: usize,
    }

    struct SvgAsset {
        doc: SvgDocument,
        path_cache: HashMap<usize, ID2D1PathGeometry>,
    }

    // ---------------- Dynamic MediaFoundation Looping Video Reader ----------------

    struct VideoFrameShared {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
        seq: u64,
    }

    struct CustomBgVideoPlayer {
        stop_flag: Arc<AtomicBool>,
        worker_done: Arc<AtomicBool>,
        shared: Arc<Mutex<VideoFrameShared>>,
        worker: Option<std::thread::JoinHandle<()>>,
        gpu_bmp: Option<(ID2D1Bitmap1, u32, u32)>,
        uploaded_seq: u64,
    }

    impl Drop for CustomBgVideoPlayer {
        fn drop(&mut self) {
            self.stop_flag.store(true, Ordering::Release);
            if let Some(h) = self.worker.take() {
                let _ = h.join();
            }
        }
    }

    // Minimal COM/MediaFoundation FFI matching motion_art.rs (zero hard link on Windows N!)
    const MF_VERSION: u32 = 0x0002_0070;
    const MFSTARTUP_NOSOCKET: u32 = 0x1;
    const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
    const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x0000_0002;
    const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x0000_0010;
    const IID_IMF2DBUFFER: GUID = GUID::from_u128(0x7dc9d5f9_9ed9_44ec_9bbf_0600bb589fbb);
    // GUIDs come from the SDK bindings (data only, no link-time dependency on mfplat.dll).
    use windows::Win32::Media::MediaFoundation::{
        MFMediaType_Video as MF_MEDIA_TYPE_VIDEO, MFVideoFormat_NV12 as MF_VIDEO_FORMAT_NV12,
        MFVideoFormat_RGB32 as MF_VIDEO_FORMAT_RGB32, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    };

    #[repr(C)]
    struct PropVariantI8 {
        vt: u16,
        _res: [u16; 3],
        val: i64,
        _pad: i64,
    }

    #[repr(C)]
    struct UnknownVtbl {
        qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    struct RawCom(*mut c_void);
    impl RawCom {
        fn new(p: *mut c_void) -> Option<Self> {
            if p.is_null() {
                None
            } else {
                Some(Self(p))
            }
        }
        unsafe fn vtbl<T>(&self) -> &T {
            &*(*(self.0 as *const *const T))
        }
    }
    impl Drop for RawCom {
        fn drop(&mut self) {
            unsafe {
                (self.vtbl::<UnknownVtbl>().release)(self.0);
            }
        }
    }

    #[repr(C)]
    struct AttrVtbl {
        _unk: [usize; 3],
        _get_item: usize,
        _get_item_type: usize,
        _compare_item: usize,
        _compare: usize,
        get_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> HRESULT,
        get_uint64: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u64) -> HRESULT,
        _get_double: usize,
        _get_guid: usize,
        _get_string_len: usize,
        _get_string: usize,
        _get_alloc_string: usize,
        _get_blob_size: usize,
        _get_blob: usize,
        _get_alloc_blob: usize,
        _get_unknown: usize,
        _set_item: usize,
        _delete_item: usize,
        _delete_all: usize,
        set_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> HRESULT,
        _set_uint64: usize,
        _set_double: usize,
        set_guid: unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> HRESULT,
    }

    #[repr(C)]
    struct ReaderVtbl {
        _unk: [usize; 3],
        _get_stream_sel: usize,
        _set_stream_sel: usize,
        _get_native_mt: usize,
        get_current_mt: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        set_current_mt:
            unsafe extern "system" fn(*mut c_void, u32, *const u32, *mut c_void) -> HRESULT,
        set_current_pos:
            unsafe extern "system" fn(*mut c_void, *const GUID, *const PropVariantI8) -> HRESULT,
        read_sample: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut u32,
            *mut u32,
            *mut i64,
            *mut *mut c_void,
        ) -> HRESULT,
        flush: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    }

    #[repr(C)]
    struct Buf2dVtbl {
        _unk: [usize; 3],
        lock2d: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT,
        unlock2d: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct SampleVtbl {
        _attr: [usize; 33],
        _get_flags: usize,
        _set_flags: usize,
        _get_time: usize,
        _set_time: usize,
        _get_dur: usize,
        _set_dur: usize,
        _get_buf_count: usize,
        _get_buf_idx: usize,
        convert_to_contiguous:
            unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct MediaBufVtbl {
        _unk: [usize; 3],
        lock: unsafe extern "system" fn(
            *mut c_void,
            *mut *mut u8,
            *mut u32,
            *mut u32,
        ) -> HRESULT,
        unlock: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    }

    type FnMfStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
    type FnMfShutdown = unsafe extern "system" fn() -> HRESULT;
    type FnMfCreateAttrs = unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT;
    type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    type FnMfCreateReader = unsafe extern "system" fn(
        *const u16,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT;

    /// Copies strided top-down (`pitch > 0`) or bottom-up (`pitch < 0`) `MFVideoFormat_RGB32`
    /// (`X8R8G8B8`) into tightly-packed opaque BGRA (`alpha = 255`) scaled to `(dw, dh)`.
    /// Forcing `alpha = 255` is mandatory because `D2D1_ALPHA_MODE_PREMULTIPLIED` treats the
    /// undefined/zero X byte of RGB32 as 100% transparent.
    pub(crate) unsafe fn copy_rgb32_scan0_to_bgra_opaque(
        scan0: *const u8,
        pitch: isize,
        vw: u32,
        vh: u32,
        dst: &mut [u8],
        dw: u32,
        dh: u32,
    ) {
        if scan0.is_null() || vw < 2 || vh < 2 || dw < 2 || dh < 2 {
            return;
        }
        let need = (dw as usize) * (dh as usize) * 4;
        if dst.len() < need {
            return;
        }
        for dy in 0..dh {
            let sy = ((dy as u64 * vh as u64) / dh as u64).min(vh as u64 - 1) as isize;
            let row_ptr = scan0.offset(sy * pitch);
            for dx in 0..dw {
                let sx = ((dx as u64 * vw as u64) / dw as u64).min(vw as u64 - 1) as usize;
                let si = sx * 4;
                let di = ((dy * dw + dx) * 4) as usize;
                dst[di] = *row_ptr.add(si);
                dst[di + 1] = *row_ptr.add(si + 1);
                dst[di + 2] = *row_ptr.add(si + 2);
                dst[di + 3] = 255;
            }
        }
    }

    /// Converts an NV12 frame (`Y` plane + interleaved `UV` plane at half resolution, BT.709
    /// studio range) into tightly-packed opaque BGRA (`alpha = 255`) scaled to `(dw, dh)`.
    pub(crate) fn convert_nv12_to_bgra_opaque(
        src: &[u8],
        y_stride: usize,
        vw: u32,
        vh: u32,
        dst: &mut [u8],
        dw: u32,
        dh: u32,
    ) -> bool {
        if vw < 2 || vh < 2 || dw < 2 || dh < 2 || y_stride < vw as usize {
            return false;
        }
        let uv_off = y_stride.saturating_mul(vh as usize);
        let uv_rows = (vh as usize + 1) / 2;
        if src.len() < uv_off.saturating_add(y_stride.saturating_mul(uv_rows)) {
            return false;
        }
        if dst.len() < (dw as usize) * (dh as usize) * 4 {
            return false;
        }
        for dy in 0..dh {
            let sy = ((dy as u64 * vh as u64) / dh as u64).min(vh as u64 - 1) as usize;
            let y_row = sy * y_stride;
            let uv_row = uv_off + (sy / 2) * y_stride;
            for dx in 0..dw {
                let sx = ((dx as u64 * vw as u64) / dw as u64).min(vw as u64 - 1) as usize;
                let yv = src[y_row + sx] as i32;
                let uv_i = uv_row + (sx & !1);
                let u = src[uv_i] as i32 - 128;
                let v = src[uv_i + 1] as i32 - 128;
                let c = (yv - 16).max(0);
                // BT.709 integer fixed-point (scaled by 256)
                let r = ((298 * c + 459 * v + 128) >> 8).clamp(0, 255) as u8;
                let g = ((298 * c - 55 * u - 136 * v + 128) >> 8).clamp(0, 255) as u8;
                let b = ((298 * c + 541 * u + 128) >> 8).clamp(0, 255) as u8;
                let di = ((dy * dw + dx) * 4) as usize;
                dst[di] = b;
                dst[di + 1] = g;
                dst[di + 2] = r;
                dst[di + 3] = 255;
            }
        }
        true
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VideoOutputFormat {
        Rgb32,
        Nv12,
    }

    unsafe fn query_reader_video_geom(
        reader: &RawCom,
        fmt: VideoOutputFormat,
    ) -> (u32, u32, i32, Duration) {
        let mut cur_mt_raw: *mut c_void = std::ptr::null_mut();
        let _ = (reader.vtbl::<ReaderVtbl>().get_current_mt)(
            reader.0,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            &mut cur_mt_raw,
        );
        let (mut vw, mut vh, mut raw_stride) = (0u32, 0u32, 0i32);
        let mut frame_interval = Duration::from_millis(33);
        if let Some(cmt) = RawCom::new(cur_mt_raw) {
            let mut fsz = 0u64;
            if (cmt.vtbl::<AttrVtbl>().get_uint64)(cmt.0, &MF_MT_FRAME_SIZE, &mut fsz).is_ok() {
                vw = (fsz >> 32) as u32;
                vh = (fsz & 0xFFFF_FFFF) as u32;
            }
            let mut st = 0u32;
            if (cmt.vtbl::<AttrVtbl>().get_uint32)(cmt.0, &MF_MT_DEFAULT_STRIDE, &mut st).is_ok() {
                raw_stride = st as i32;
            }
            let mut fr = 0u64;
            if (cmt.vtbl::<AttrVtbl>().get_uint64)(cmt.0, &MF_MT_FRAME_RATE, &mut fr).is_ok() {
                let num = (fr >> 32) as u32;
                let den = (fr & 0xFFFF_FFFF) as u32;
                if num > 0 && den > 0 {
                    let fps = (num as f64 / den as f64).clamp(15.0, 60.0);
                    frame_interval = Duration::from_secs_f64(1.0 / fps);
                }
            }
        }
        if raw_stride == 0 && vw >= 2 {
            raw_stride = match fmt {
                VideoOutputFormat::Rgb32 => (vw * 4) as i32,
                VideoOutputFormat::Nv12 => vw as i32,
            };
        }
        (vw, vh, raw_stride, frame_interval)
    }

    fn spawn_video_worker(path: String) -> CustomBgVideoPlayer {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_done = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(VideoFrameShared {
            width: 0,
            height: 0,
            bgra: Vec::new(),
            seq: 0,
        }));
        let stop_c = stop_flag.clone();
        let done_c = worker_done.clone();
        let shared_c = shared.clone();

        let worker = std::thread::Builder::new()
            .name("am-custom-bg-video".to_string())
            .spawn(move || {
                struct DoneGuard(Arc<AtomicBool>);
                impl Drop for DoneGuard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _done_guard = DoneGuard(done_c);

                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let Ok(mfplat) = LoadLibraryW(w!("mfplat.dll")) else {
                        CoUninitialize();
                        return;
                    };
                    let Ok(mfread) = LoadLibraryW(w!("mfreadwrite.dll")) else {
                        let _ = FreeLibrary(mfplat);
                        CoUninitialize();
                        return;
                    };
                    let load = |m: HMODULE, sym: PCSTR| GetProcAddress(m, sym);
                    let (Some(p_start), Some(p_shut), Some(p_attr), Some(p_mt), Some(p_rdr)) = (
                        load(mfplat, s!("MFStartup")),
                        load(mfplat, s!("MFShutdown")),
                        load(mfplat, s!("MFCreateAttributes")),
                        load(mfplat, s!("MFCreateMediaType")),
                        load(mfread, s!("MFCreateSourceReaderFromURL")),
                    ) else {
                        let _ = FreeLibrary(mfread);
                        let _ = FreeLibrary(mfplat);
                        CoUninitialize();
                        return;
                    };
                    let mf_startup: FnMfStartup = std::mem::transmute(p_start);
                    let mf_shutdown: FnMfShutdown = std::mem::transmute(p_shut);
                    let mf_create_attrs: FnMfCreateAttrs = std::mem::transmute(p_attr);
                    let mf_create_mt: FnMfCreateMediaType = std::mem::transmute(p_mt);
                    let mf_create_rdr: FnMfCreateReader = std::mem::transmute(p_rdr);

                    if mf_startup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
                        let _ = FreeLibrary(mfread);
                        let _ = FreeLibrary(mfplat);
                        CoUninitialize();
                        return;
                    }

                    let mut attrs_raw: *mut c_void = std::ptr::null_mut();
                    let _ = mf_create_attrs(&mut attrs_raw, 1);
                    if let Some(attrs) = RawCom::new(attrs_raw) {
                        let _ = (attrs.vtbl::<AttrVtbl>().set_uint32)(
                            attrs.0,
                            &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
                            1,
                        );
                        let wide: Vec<u16> =
                            path.encode_utf16().chain(std::iter::once(0)).collect();
                        let mut rdr_raw: *mut c_void = std::ptr::null_mut();
                        let hr = mf_create_rdr(wide.as_ptr(), attrs.0, &mut rdr_raw);
                        if hr.is_ok() {
                            if let Some(reader) = RawCom::new(rdr_raw) {
                                let try_set_fmt = |subtype: &GUID| -> bool {
                                    let mut mt_raw: *mut c_void = std::ptr::null_mut();
                                    let _ = mf_create_mt(&mut mt_raw);
                                    let Some(mt) = RawCom::new(mt_raw) else {
                                        return false;
                                    };
                                    let _ = (mt.vtbl::<AttrVtbl>().set_guid)(
                                        mt.0,
                                        &MF_MT_MAJOR_TYPE,
                                        &MF_MEDIA_TYPE_VIDEO,
                                    );
                                    let _ = (mt.vtbl::<AttrVtbl>().set_guid)(
                                        mt.0,
                                        &MF_MT_SUBTYPE,
                                        subtype,
                                    );
                                    (reader.vtbl::<ReaderVtbl>().set_current_mt)(
                                        reader.0,
                                        MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                                        std::ptr::null(),
                                        mt.0,
                                    )
                                    .is_ok()
                                };

                                let out_fmt = if try_set_fmt(&MF_VIDEO_FORMAT_RGB32) {
                                    Some(VideoOutputFormat::Rgb32)
                                } else if try_set_fmt(&MF_VIDEO_FORMAT_NV12) {
                                    Some(VideoOutputFormat::Nv12)
                                } else {
                                    None
                                };

                                if let Some(fmt) = out_fmt {
                                    let (mut vw, mut vh, mut raw_stride, mut frame_interval) =
                                        query_reader_video_geom(&reader, fmt);
                                    let compute_out = |w: u32, h: u32| -> (u32, u32) {
                                        let scale =
                                            (MAX_VIDEO_DIM as f32 / w.max(h).max(1) as f32).min(1.0);
                                        (
                                            ((w as f32 * scale).round() as u32).max(2),
                                            ((h as f32 * scale).round() as u32).max(2),
                                        )
                                    };
                                    let (mut dw, mut dh) = if vw >= 2 && vh >= 2 {
                                        compute_out(vw, vh)
                                    } else {
                                        (0, 0)
                                    };
                                    let mut scratch = vec![0u8; (dw * dh * 4) as usize];
                                    let mut seq = 0u64;
                                    let mut eofs_since_frame = 0u32;

                                    while !stop_c.load(Ordering::Acquire) {
                                        let t0 = Instant::now();
                                        let mut stream_idx = 0u32;
                                        let mut flags = 0u32;
                                        let mut ts = 0i64;
                                        let mut smp_raw: *mut c_void = std::ptr::null_mut();
                                        let hr = (reader.vtbl::<ReaderVtbl>().read_sample)(
                                            reader.0,
                                            MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                                            0,
                                            &mut stream_idx,
                                            &mut flags,
                                            &mut ts,
                                            &mut smp_raw,
                                        );
                                        if hr.is_err() {
                                            break;
                                        }
                                        if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0
                                        {
                                            let (nw, nh, nstride, nint) =
                                                query_reader_video_geom(&reader, fmt);
                                            if nw >= 2 && nh >= 2 {
                                                vw = nw;
                                                vh = nh;
                                                raw_stride = nstride;
                                                frame_interval = nint;
                                                let (ndw, ndh) = compute_out(vw, vh);
                                                if ndw != dw || ndh != dh {
                                                    dw = ndw;
                                                    dh = ndh;
                                                    scratch.resize((dw * dh * 4) as usize, 0);
                                                }
                                            }
                                        }
                                        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                                            eofs_since_frame += 1;
                                            if eofs_since_frame >= 2 {
                                                // Unseekable or empty stream -> exit instead of spinning 100% CPU
                                                break;
                                            }
                                            let pv = PropVariantI8 {
                                                vt: 20, // VT_I8
                                                _res: [0; 3],
                                                val: 0,
                                                _pad: 0,
                                            };
                                            let zero_guid = GUID::zeroed();
                                            let hr_pos =
                                                (reader.vtbl::<ReaderVtbl>().set_current_pos)(
                                                    reader.0,
                                                    &zero_guid,
                                                    &pv,
                                                );
                                            let _ = (reader.vtbl::<ReaderVtbl>().flush)(
                                                reader.0,
                                                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                                            );
                                            if hr_pos.is_err() {
                                                break;
                                            }
                                            continue;
                                        }

                                        let mut produced_frame = false;
                                        if vw >= 2 && vh >= 2 && dw >= 2 && dh >= 2 {
                                            if let Some(smp) = RawCom::new(smp_raw) {
                                                let mut buf_raw: *mut c_void = std::ptr::null_mut();
                                                if (smp
                                                    .vtbl::<SampleVtbl>()
                                                    .convert_to_contiguous)(
                                                    smp.0,
                                                    &mut buf_raw,
                                                )
                                                .is_ok()
                                                {
                                                    if let Some(mbuf) = RawCom::new(buf_raw) {
                                                        // Prefer IMF2DBuffer::Lock2D for exact scanline0 & signed pitch on RGB32
                                                        if fmt == VideoOutputFormat::Rgb32 {
                                                            let mut b2d_raw: *mut c_void =
                                                                std::ptr::null_mut();
                                                            if (mbuf.vtbl::<UnknownVtbl>().qi)(
                                                                mbuf.0,
                                                                &IID_IMF2DBUFFER,
                                                                &mut b2d_raw,
                                                            )
                                                            .is_ok()
                                                            {
                                                                if let Some(b2d) =
                                                                    RawCom::new(b2d_raw)
                                                                {
                                                                    let mut scan0: *mut u8 =
                                                                        std::ptr::null_mut();
                                                                    let mut pitch: i32 = 0;
                                                                    if (b2d
                                                                        .vtbl::<Buf2dVtbl>()
                                                                        .lock2d)(
                                                                        b2d.0,
                                                                        &mut scan0,
                                                                        &mut pitch,
                                                                    )
                                                                    .is_ok()
                                                                    {
                                                                        if !scan0.is_null()
                                                                            && pitch.unsigned_abs()
                                                                                >= vw * 4
                                                                        {
                                                                            copy_rgb32_scan0_to_bgra_opaque(
                                                                                scan0,
                                                                                pitch as isize,
                                                                                vw,
                                                                                vh,
                                                                                &mut scratch,
                                                                                dw,
                                                                                dh,
                                                                            );
                                                                            produced_frame = true;
                                                                        }
                                                                        let _ = (b2d
                                                                            .vtbl::<Buf2dVtbl>()
                                                                            .unlock2d)(
                                                                            b2d.0
                                                                        );
                                                                    }
                                                                }
                                                            }
                                                        }

                                                        if !produced_frame {
                                                            let mut ptr: *mut u8 =
                                                                std::ptr::null_mut();
                                                            let mut cur_len = 0u32;
                                                            if (mbuf.vtbl::<MediaBufVtbl>().lock)(
                                                                mbuf.0,
                                                                &mut ptr,
                                                                std::ptr::null_mut(),
                                                                &mut cur_len,
                                                            )
                                                            .is_ok()
                                                                && !ptr.is_null()
                                                            {
                                                                let src_slice =
                                                                    std::slice::from_raw_parts(
                                                                        ptr,
                                                                        cur_len as usize,
                                                                    );
                                                                match fmt {
                                                                    VideoOutputFormat::Rgb32 => {
                                                                        let abs_stride =
                                                                            if raw_stride == 0 {
                                                                                (vw * 4) as usize
                                                                            } else {
                                                                                (raw_stride
                                                                                    .unsigned_abs()
                                                                                    as usize)
                                                                                    .max(
                                                                                        (vw * 4)
                                                                                            as usize,
                                                                                    )
                                                                            };
                                                                        let need = (vh as usize)
                                                                            .saturating_mul(
                                                                                abs_stride,
                                                                            );
                                                                        if need <= src_slice.len() {
                                                                            let (scan0, pitch) =
                                                                                if raw_stride < 0 {
                                                                                    (
                                                                                        ptr.add(
                                                                                            (vh as usize
                                                                                                - 1)
                                                                                                * abs_stride,
                                                                                        )
                                                                                            as *const u8,
                                                                                        -(abs_stride
                                                                                            as isize),
                                                                                    )
                                                                                } else {
                                                                                    (
                                                                                        ptr
                                                                                            as *const u8,
                                                                                        abs_stride
                                                                                            as isize,
                                                                                    )
                                                                                };
                                                                            copy_rgb32_scan0_to_bgra_opaque(
                                                                                scan0,
                                                                                pitch,
                                                                                vw,
                                                                                vh,
                                                                                &mut scratch,
                                                                                dw,
                                                                                dh,
                                                                            );
                                                                            produced_frame = true;
                                                                        }
                                                                    }
                                                                    VideoOutputFormat::Nv12 => {
                                                                        let y_stride =
                                                                            if raw_stride == 0 {
                                                                                vw as usize
                                                                            } else {
                                                                                (raw_stride
                                                                                    .unsigned_abs()
                                                                                    as usize)
                                                                                    .max(
                                                                                        vw as usize,
                                                                                    )
                                                                            };
                                                                        produced_frame =
                                                                            convert_nv12_to_bgra_opaque(
                                                                                src_slice,
                                                                                y_stride,
                                                                                vw,
                                                                                vh,
                                                                                &mut scratch,
                                                                                dw,
                                                                                dh,
                                                                            );
                                                                    }
                                                                }
                                                                let _ = (mbuf
                                                                    .vtbl::<MediaBufVtbl>()
                                                                    .unlock)(
                                                                    mbuf.0
                                                                );
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        } else {
                                            // Drop unused raw COM sample if geometry wasn't ready yet
                                            let _ = RawCom::new(smp_raw);
                                        }

                                        if produced_frame {
                                            eofs_since_frame = 0;
                                            seq = seq.wrapping_add(1);
                                            if let Ok(mut guard) = shared_c.lock() {
                                                guard.width = dw;
                                                guard.height = dh;
                                                if guard.bgra.len() != scratch.len() {
                                                    guard.bgra.resize(scratch.len(), 0);
                                                }
                                                guard.bgra.copy_from_slice(&scratch);
                                                guard.seq = seq;
                                            }
                                            let spent = t0.elapsed();
                                            if spent < frame_interval {
                                                std::thread::sleep(frame_interval - spent);
                                            }
                                        } else if (flags
                                            & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED)
                                            == 0
                                        {
                                            std::thread::sleep(Duration::from_millis(8));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let _ = mf_shutdown();
                    let _ = FreeLibrary(mfread);
                    let _ = FreeLibrary(mfplat);
                    CoUninitialize();
                }
            })
            .ok();

        CustomBgVideoPlayer {
            stop_flag,
            worker_done,
            shared,
            worker,
            gpu_bmp: None,
            uploaded_seq: 0,
        }
    }

    // ---------------- Loaded Media Variant & Engine ----------------

    enum LoadedMedia {
        Empty,
        StaticBitmap {
            bmp: ID2D1Bitmap1,
            width: u32,
            height: u32,
        },
        AnimatedImage(AnimatedImageAsset),
        Svg(SvgAsset),
        Video(CustomBgVideoPlayer),
    }

    /// Stateful GPU + WIC + SVG + Video engine owned by `D2DRenderer`.
    pub struct CustomBgEngine {
        loaded_path: String,
        loaded_mtime_ns: u128,
        loaded_len: u64,
        media_gen: u64,
        media_kind: CustomBgMediaKind,
        media: LoadedMedia,
        epoch: Instant,

        // Cached GPU Gaussian blur offscreen surfaces & effect
        blur_effect: Option<ID2D1Effect>,
        blur_src_bmp: Option<ID2D1Bitmap1>,
        blur_out_bmp: Option<ID2D1Bitmap1>,
        blur_w: u32,
        blur_h: u32,
        /// `(media_gen, source_frame_key, blur_q, dim_q, dst_w, dst_h)` of the blurred bitmap
        /// currently held in `blur_out_bmp` (`None` = not reusable, e.g. continuous SVG animation).
        blur_cache_key: Option<(u64, u64, u16, u16, u32, u32)>,

        /// Offscreen raster (`ID2D1Bitmap1`) of a static SVG keyed by `(media_gen, w_px, h_px, dpr_q)`.
        svg_raster_bmp: Option<ID2D1Bitmap1>,
        /// Lazily-created secondary DC on the same `ID2D1Device` so static SVG baking never
        /// disturbs the main DC's target, DPI, transform, or pushed dirty clips.
        svg_raster_dc: Option<ID2D1DeviceContext>,
        svg_raster_brush: Option<ID2D1SolidColorBrush>,
        svg_raster_key: Option<(u64, u32, u32, u16)>,
        /// Diagnostics/tests: number of offscreen static SVG bakes and blur bakes executed.
        svg_raster_bakes: u64,
        blur_bakes: u64,

        /// Last on-disk `fs::metadata` probe of `loaded_path` (throttled to `STAT_RECHECK_INTERVAL`).
        last_stat_check: Option<Instant>,
        /// Number of `fs::metadata` syscalls issued by `poll_disk_change` (diagnostics/tests).
        stat_calls: u64,
    }

    impl Default for CustomBgEngine {
        fn default() -> Self {
            Self {
                loaded_path: String::new(),
                loaded_mtime_ns: 0,
                loaded_len: 0,
                media_gen: 0,
                media_kind: CustomBgMediaKind::None,
                media: LoadedMedia::Empty,
                epoch: Instant::now(),
                blur_effect: None,
                blur_src_bmp: None,
                blur_out_bmp: None,
                blur_w: 0,
                blur_h: 0,
                blur_cache_key: None,
                svg_raster_bmp: None,
                svg_raster_dc: None,
                svg_raster_brush: None,
                svg_raster_key: None,
                svg_raster_bakes: 0,
                blur_bakes: 0,
                last_stat_check: None,
                stat_calls: 0,
            }
        }
    }

    impl CustomBgEngine {
        #[inline]
        pub fn media_kind(&self) -> CustomBgMediaKind {
            self.media_kind
        }

        #[inline]
        pub fn elapsed_sec(&self) -> f64 {
            self.epoch.elapsed().as_secs_f64()
        }

        pub fn release_all(&mut self) {
            self.loaded_path.clear();
            self.loaded_mtime_ns = 0;
            self.loaded_len = 0;
            self.media_kind = CustomBgMediaKind::None;
            self.media = LoadedMedia::Empty;
            if let Some(ref fx) = self.blur_effect {
                unsafe {
                    fx.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            self.blur_src_bmp = None;
            self.blur_out_bmp = None;
            self.blur_w = 0;
            self.blur_h = 0;
            self.blur_cache_key = None;
            self.svg_raster_bmp = None;
            self.svg_raster_dc = None;
            self.svg_raster_brush = None;
            self.svg_raster_key = None;
            self.last_stat_check = None;
        }

        /// Throttled freshness probe: when `trimmed` is already the loaded path, `fs::metadata`
        /// runs at most once per `STAT_RECHECK_INTERVAL` (zero UI-thread stat syscalls per frame
        /// in steady state). A path change always probes immediately.
        pub(crate) fn poll_disk_change(&mut self, trimmed: &str, now: Instant) -> DiskPoll {
            if self.loaded_path == trimmed {
                if let Some(t) = self.last_stat_check {
                    if now.saturating_duration_since(t) < STAT_RECHECK_INTERVAL {
                        return DiskPoll::Unchanged;
                    }
                }
            }
            self.stat_calls = self.stat_calls.wrapping_add(1);
            self.last_stat_check = Some(now);
            match std::fs::metadata(trimmed) {
                Ok(m) => {
                    let mtime_ns = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let len = m.len();
                    if self.loaded_path == trimmed
                        && self.loaded_len == len
                        && self.loaded_mtime_ns == mtime_ns
                    {
                        DiskPoll::Unchanged
                    } else {
                        DiskPoll::Changed { len, mtime_ns }
                    }
                }
                Err(_) => DiskPoll::Missing,
            }
        }

        pub fn has_active_animation(&self, cfg: &CustomBgConfig, reduce_motion: bool) -> bool {
            if cfg.mode != CustomBgMode::CustomMedia {
                return false;
            }
            let path = cfg.media_path.trim();
            if path.is_empty() {
                return false;
            }
            if self.loaded_path == path {
                match &self.media {
                    LoadedMedia::Video(vp) => {
                        let done = vp.worker_done.load(Ordering::Acquire);
                        if reduce_motion {
                            // Keep waking only until the initial poster frame is uploaded.
                            vp.gpu_bmp.is_none() && !done
                        } else {
                            !done
                        }
                    }
                    _ => !reduce_motion && self.media_kind.is_animated(),
                }
            } else {
                // Before first draw/load: wake for videos even under reduce_motion so the
                // background decoder's first poster frame is uploaded once ready.
                let ext_kind = detect_media_kind_from_path(path);
                if reduce_motion {
                    ext_kind == CustomBgMediaKind::Video
                } else {
                    matches!(
                        ext_kind,
                        CustomBgMediaKind::AnimatedImage
                            | CustomBgMediaKind::Video
                            | CustomBgMediaKind::StaticSvg
                            | CustomBgMediaKind::AnimatedSvg
                    )
                }
            }
        }

        fn ensure_loaded(
            &mut self,
            path: &str,
            wic: &IWICImagingFactory,
            dc: &ID2D1DeviceContext,
        ) {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                if !self.loaded_path.is_empty() {
                    self.release_all();
                }
                return;
            }
            let now = Instant::now();
            let (file_len, mtime_ns) = match self.poll_disk_change(trimmed, now) {
                DiskPoll::Unchanged => return,
                DiskPoll::Changed { len, mtime_ns } => (len, mtime_ns),
                DiskPoll::Missing => {
                    if self.loaded_path != trimmed {
                        self.release_all();
                        self.loaded_path = trimmed.to_string();
                        self.last_stat_check = Some(now);
                    }
                    return;
                }
            };

            self.release_all();
            self.loaded_path = trimmed.to_string();
            self.loaded_len = file_len;
            self.loaded_mtime_ns = mtime_ns;
            self.last_stat_check = Some(now);
            self.media_gen = self.media_gen.wrapping_add(1);
            self.epoch = Instant::now();

            let ext_kind = detect_media_kind_from_path(trimmed);
            match ext_kind {
                CustomBgMediaKind::StaticSvg | CustomBgMediaKind::AnimatedSvg => {
                    if let Ok(svg_text) = std::fs::read_to_string(trimmed) {
                        if let Some(doc) = SvgDocument::parse(&svg_text) {
                            self.media_kind = if doc.has_animations {
                                CustomBgMediaKind::AnimatedSvg
                            } else {
                                CustomBgMediaKind::StaticSvg
                            };
                            self.media = LoadedMedia::Svg(SvgAsset {
                                doc,
                                path_cache: HashMap::new(),
                            });
                        }
                    }
                }
                CustomBgMediaKind::Video => {
                    self.media_kind = CustomBgMediaKind::Video;
                    self.media = LoadedMedia::Video(spawn_video_worker(trimmed.to_string()));
                }
                CustomBgMediaKind::StaticImage | CustomBgMediaKind::AnimatedImage => {
                    if let Ok(bytes) = std::fs::read(trimmed) {
                        self.load_wic_image(&bytes, wic, dc);
                    }
                }
                CustomBgMediaKind::None => {
                    // Fallback: attempt SVG parse if text starts with `<svg`, else WIC decode
                    if let Ok(bytes) = std::fs::read(trimmed) {
                        if let Ok(txt) = std::str::from_utf8(&bytes) {
                            if txt.contains("<svg") {
                                if let Some(doc) = SvgDocument::parse(txt) {
                                    self.media_kind = if doc.has_animations {
                                        CustomBgMediaKind::AnimatedSvg
                                    } else {
                                        CustomBgMediaKind::StaticSvg
                                    };
                                    self.media = LoadedMedia::Svg(SvgAsset {
                                        doc,
                                        path_cache: HashMap::new(),
                                    });
                                    return;
                                }
                            }
                        }
                        self.load_wic_image(&bytes, wic, dc);
                    }
                }
            }
        }

        fn load_wic_image(
            &mut self,
            bytes: &[u8],
            wic: &IWICImagingFactory,
            dc: &ID2D1DeviceContext,
        ) {
            if bytes.is_empty() {
                return;
            }
            unsafe {
                let Some(stream) = SHCreateMemStream(Some(bytes)) else {
                    return;
                };
                let Ok(decoder) = wic.CreateDecoderFromStream(
                    &stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                ) else {
                    return;
                };
                let frame_count = decoder.GetFrameCount().unwrap_or(1);

                if frame_count <= 1 {
                    let Ok(frame) = decoder.GetFrame(0) else {
                        return;
                    };
                    let (mut sw, mut sh) = (0u32, 0u32);
                    if frame.GetSize(&mut sw, &mut sh).is_err() || sw == 0 || sh == 0 {
                        return;
                    }
                    let scale = (MAX_STATIC_IMG_DIM as f32 / sw.max(sh) as f32).min(1.0);
                    let dw = ((sw as f32 * scale).round() as u32).max(1);
                    let dh = ((sh as f32 * scale).round() as u32).max(1);
                    let Ok(conv) = wic.CreateFormatConverter() else {
                        return;
                    };
                    if conv
                        .Initialize(
                            &frame,
                            &GUID_WICPixelFormat32bppBGRA,
                            WICBitmapDitherTypeNone,
                            None,
                            0.0,
                            WICBitmapPaletteTypeCustom,
                        )
                        .is_err()
                    {
                        return;
                    }
                    let stride = dw * 4;
                    let mut pixels = vec![0u8; (stride as usize) * (dh as usize)];
                    let copy_ok = if dw == sw && dh == sh {
                        conv.CopyPixels(std::ptr::null(), stride, &mut pixels).is_ok()
                    } else if let Ok(scaler) = wic.CreateBitmapScaler() {
                        scaler
                            .Initialize(&conv, dw, dh, WICBitmapInterpolationModeFant)
                            .is_ok()
                            && scaler
                                .CopyPixels(std::ptr::null(), stride, &mut pixels)
                                .is_ok()
                    } else {
                        false
                    };
                    if !copy_ok {
                        return;
                    }
                    premultiply_bgra_in_place(&mut pixels);
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    if let Ok(bmp) = dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: dw,
                            height: dh,
                        },
                        Some(pixels.as_ptr() as *const c_void),
                        stride,
                        &props,
                    ) {
                        self.media_kind = CustomBgMediaKind::StaticImage;
                        self.media = LoadedMedia::StaticBitmap {
                            bmp,
                            width: dw,
                            height: dh,
                        };
                    }
                    return;
                }

                // Multi-frame animated GIF / animated WebP decode with GIF disposal compositing
                let Ok(frame0) = decoder.GetFrame(0) else {
                    return;
                };
                let (mut log_w, mut log_h) = (0u32, 0u32);
                if frame0.GetSize(&mut log_w, &mut log_h).is_err() || log_w == 0 || log_h == 0 {
                    return;
                }
                if let Ok(global_meta) = decoder.GetMetadataQueryReader() {
                    if let Some(gw) = read_wic_meta_u32(&global_meta, w!("/logscrdesc/Width")) {
                        if gw > 0 {
                            log_w = gw;
                        }
                    }
                    if let Some(gh) = read_wic_meta_u32(&global_meta, w!("/logscrdesc/Height")) {
                        if gh > 0 {
                            log_h = gh;
                        }
                    }
                }

                // Adaptive decode size bounded by the 64 MiB all-frames budget (instead of up to
                // 180 x 1280 x 1280 x 4 = 1.18 GB for long high-res animations).
                let frames_req = (frame_count as usize).min(MAX_ANIM_IMG_FRAMES);
                let (out_w, out_h) =
                    fit_long_edge(log_w, log_h, anim_decode_max_dim(frames_req));

                let mut canvas = vec![0u8; (log_w as usize) * (log_h as usize) * 4];
                let mut prev_canvas = vec![0u8; canvas.len()];
                let mut frames = Vec::new();
                let mut total_ms = 0u64;
                let max_f = frames_req.min(anim_frame_cap_for_budget(out_w, out_h));

                for fi in 0..max_f {
                    let Ok(frame) = decoder.GetFrame(fi as u32) else {
                        continue;
                    };
                    let (mut fw, mut fh) = (0u32, 0u32);
                    if frame.GetSize(&mut fw, &mut fh).is_err() || fw == 0 || fh == 0 {
                        continue;
                    }
                    let mut left = 0u32;
                    let mut top = 0u32;
                    let mut delay_ms = 66u32;
                    let mut disposal = 0u32;
                    if let Ok(meta) = frame.GetMetadataQueryReader() {
                        if let Some(l) = read_wic_meta_u32(&meta, w!("/imgdesc/Left")) {
                            left = l;
                        }
                        if let Some(t) = read_wic_meta_u32(&meta, w!("/imgdesc/Top")) {
                            top = t;
                        }
                        if let Some(d_cs) = read_wic_meta_u32(&meta, w!("/grctlext/Delay")) {
                            delay_ms = if d_cs <= 1 { 100 } else { d_cs * 10 };
                        }
                        if let Some(disp) = read_wic_meta_u32(&meta, w!("/grctlext/Disposal")) {
                            disposal = disp;
                        }
                    }
                    let Ok(conv) = wic.CreateFormatConverter() else {
                        continue;
                    };
                    if conv
                        .Initialize(
                            &frame,
                            &GUID_WICPixelFormat32bppBGRA,
                            WICBitmapDitherTypeNone,
                            None,
                            0.0,
                            WICBitmapPaletteTypeCustom,
                        )
                        .is_err()
                    {
                        continue;
                    }
                    let f_stride = fw * 4;
                    let mut f_px = vec![0u8; (f_stride as usize) * (fh as usize)];
                    if conv.CopyPixels(std::ptr::null(), f_stride, &mut f_px).is_err() {
                        continue;
                    }
                    if disposal == 3 {
                        prev_canvas.copy_from_slice(&canvas);
                    }
                    // Alpha-blend sub-frame over canvas
                    for y in 0..fh {
                        let cy = top.saturating_add(y);
                        if cy >= log_h {
                            break;
                        }
                        for x in 0..fw {
                            let cx = left.saturating_add(x);
                            if cx >= log_w {
                                break;
                            }
                            let si = ((y * fw + x) * 4) as usize;
                            let di = ((cy * log_w + cx) * 4) as usize;
                            let sa = f_px[si + 3] as u16;
                            if sa == 255 {
                                canvas[di..di + 4].copy_from_slice(&f_px[si..si + 4]);
                            } else if sa > 0 {
                                let inv = 255 - sa;
                                canvas[di] =
                                    ((f_px[si] as u16 * sa + canvas[di] as u16 * inv) / 255) as u8;
                                canvas[di + 1] = ((f_px[si + 1] as u16 * sa
                                    + canvas[di + 1] as u16 * inv)
                                    / 255) as u8;
                                canvas[di + 2] = ((f_px[si + 2] as u16 * sa
                                    + canvas[di + 2] as u16 * inv)
                                    / 255) as u8;
                                canvas[di + 3] =
                                    (sa + (canvas[di + 3] as u16 * inv) / 255).min(255) as u8;
                            }
                        }
                    }

                    // Resample canvas -> out_w x out_h & premultiply
                    let mut out_px = if out_w == log_w && out_h == log_h {
                        canvas.clone()
                    } else {
                        let mut scaled = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
                        for dy in 0..out_h {
                            let sy = ((dy as u64 * log_h as u64) / out_h as u64)
                                .min(log_h as u64 - 1) as u32;
                            for dx in 0..out_w {
                                let sx = ((dx as u64 * log_w as u64) / out_w as u64)
                                    .min(log_w as u64 - 1) as u32;
                                let si = ((sy * log_w + sx) * 4) as usize;
                                let di = ((dy * out_w + dx) * 4) as usize;
                                scaled[di..di + 4].copy_from_slice(&canvas[si..si + 4]);
                            }
                        }
                        scaled
                    };
                    premultiply_bgra_in_place(&mut out_px);

                    let d_clamped = delay_ms.clamp(20, 5000);
                    total_ms += d_clamped as u64;
                    frames.push(AnimatedCpuFrame {
                        bgra_premul: out_px,
                        delay_ms: d_clamped,
                    });

                    // Apply GIF frame disposal after snapshotting
                    if disposal == 2 {
                        for y in 0..fh {
                            let cy = top.saturating_add(y);
                            if cy >= log_h {
                                break;
                            }
                            for x in 0..fw {
                                let cx = left.saturating_add(x);
                                if cx >= log_w {
                                    break;
                                }
                                let di = ((cy * log_w + cx) * 4) as usize;
                                canvas[di..di + 4].fill(0);
                            }
                        }
                    } else if disposal == 3 {
                        canvas.copy_from_slice(&prev_canvas);
                    }
                }

                if frames.is_empty() {
                    return;
                }
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                if let Ok(gpu_bmp) = dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: out_w,
                        height: out_h,
                    },
                    Some(frames[0].bgra_premul.as_ptr() as *const c_void),
                    out_w * 4,
                    &props,
                ) {
                    if frames.len() == 1 {
                        self.media_kind = CustomBgMediaKind::StaticImage;
                        self.media = LoadedMedia::StaticBitmap {
                            bmp: gpu_bmp,
                            width: out_w,
                            height: out_h,
                        };
                    } else {
                        self.media_kind = CustomBgMediaKind::AnimatedImage;
                        self.media = LoadedMedia::AnimatedImage(AnimatedImageAsset {
                            width: out_w,
                            height: out_h,
                            frames,
                            total_ms: total_ms.max(40),
                            gpu_bmp,
                            uploaded_idx: 0,
                        });
                    }
                }
            }
        }

        /// Pre-bakes the downsampled blurred offscreen target when `cfg.blur_dip > 0.25` and the
        /// blur cache misses. Callers with an active dirty clip should suspend the clip around this
        /// call and resume it before `draw_media`, ensuring `DrawBitmap` respects partial dirty clips.
        #[allow(clippy::too_many_arguments)]
        pub fn prepare_blur_if_needed(
            &mut self,
            area: RectF,
            cfg: &CustomBgConfig,
            time_sec: f64,
            reduce_motion: bool,
            dpi_scale: f32,
            active_target: &ID2D1Bitmap1,
            wic: &IWICImagingFactory,
            d2d_factory: &ID2D1Factory1,
            dc: &ID2D1DeviceContext,
            solid_brush: &ID2D1SolidColorBrush,
            round_stroke: &ID2D1StrokeStyle,
        ) {
            if cfg.mode != CustomBgMode::CustomMedia || area.w <= 1.0 || area.h <= 1.0 {
                return;
            }
            let clean = cfg.sanitized();
            if clean.blur_dip <= 0.25 {
                return;
            }
            self.ensure_loaded(&clean.media_path, wic, dc);
            if matches!(self.media, LoadedMedia::Empty) {
                return;
            }
            let eval_t = if reduce_motion { 0.0 } else { time_sec.max(0.0) };
            let is_static = !self.media_kind.is_animated() || reduce_motion;
            let s = dpi_scale.max(1.0);
            let div = blur_downsample_div(clean.blur_dip);
            let bw = (((area.w * s) / div).ceil() as u32).clamp(16, 2048);
            let bh = (((area.h * s) / div).ceil() as u32).clamp(16, 2048);
            let blur_q = (clean.blur_dip * 10.0).round() as u16;
            let dim_q = (clean.dim * 1000.0).round() as u16;
            let cache_key = self
                .blur_source_frame_key(eval_t, reduce_motion)
                .map(|fk| (self.media_gen, fk, blur_q, dim_q, bw, bh));
            let cache_hit = cache_key.is_some()
                && self.blur_cache_key == cache_key
                && self.blur_out_bmp.is_some();
            if !cache_hit {
                let baked = self.bake_blurred_media(
                    bw,
                    bh,
                    clean.blur_dip * s / div,
                    eval_t,
                    reduce_motion,
                    is_static,
                    dpi_scale,
                    active_target,
                    d2d_factory,
                    dc,
                    solid_brush,
                    round_stroke,
                );
                self.blur_cache_key = if baked { cache_key } else { None };
            }
        }

        /// Renders `CustomBgMode::CustomMedia` (images, animated GIF/WebP, static/animated SVG,
        /// looping video) into `area`, applying optional GPU Gaussian blur (`blur_dip`) and dark
        /// dimming scrim (`dim`). Caller handles `SolidColor` via the GPU dithered ambient pass.
        /// Returns `true` when media was rendered.
        #[allow(clippy::too_many_arguments)]
        pub fn draw_media(
            &mut self,
            area: RectF,
            cfg: &CustomBgConfig,
            time_sec: f64,
            reduce_motion: bool,
            dpi_scale: f32,
            active_target: &ID2D1Bitmap1,
            wic: &IWICImagingFactory,
            d2d_factory: &ID2D1Factory1,
            dc: &ID2D1DeviceContext,
            solid_brush: &ID2D1SolidColorBrush,
            round_stroke: &ID2D1StrokeStyle,
        ) -> bool {
            if cfg.mode != CustomBgMode::CustomMedia || area.w <= 1.0 || area.h <= 1.0 {
                return false;
            }
            let clean = cfg.sanitized();
            self.ensure_loaded(&clean.media_path, wic, dc);
            if matches!(self.media, LoadedMedia::Empty) {
                return false;
            }

            let eval_t = if reduce_motion { 0.0 } else { time_sec.max(0.0) };
            let use_blur = clean.blur_dip > 0.25;

            if use_blur {
                let is_static = !self.media_kind.is_animated() || reduce_motion;
                let s = dpi_scale.max(1.0);
                // 0.5x offscreen target from 0.5 DIP blur, 0.25x from 6 DIP (the Gaussian hides
                // the resolution loss); full-res only for very light blur.
                let div = blur_downsample_div(clean.blur_dip);
                let bw = (((area.w * s) / div).ceil() as u32).clamp(16, 2048);
                let bh = (((area.h * s) / div).ceil() as u32).clamp(16, 2048);
                let blur_q = (clean.blur_dip * 10.0).round() as u16;
                let dim_q = (clean.dim * 1000.0).round() as u16;
                // Reuse the blurred bitmap across identical source frames (e.g. a 10 fps GIF
                // drawn at 144 Hz re-blurs only on frame changes).
                let cache_key = self
                    .blur_source_frame_key(eval_t, reduce_motion)
                    .map(|fk| (self.media_gen, fk, blur_q, dim_q, bw, bh));

                let cache_hit = cache_key.is_some()
                    && self.blur_cache_key == cache_key
                    && self.blur_out_bmp.is_some();

                let mut blur_ready = cache_hit;
                if !cache_hit {
                    let baked = self.bake_blurred_media(
                        bw,
                        bh,
                        clean.blur_dip * s / div,
                        eval_t,
                        reduce_motion,
                        is_static,
                        dpi_scale,
                        active_target,
                        d2d_factory,
                        dc,
                        solid_brush,
                        round_stroke,
                    );
                    self.blur_cache_key = if baked { cache_key } else { None };
                    blur_ready = baked;
                }

                if blur_ready {
                    if let Some(ref out_bmp) = self.blur_out_bmp {
                        unsafe {
                            let dst = D2D_RECT_F {
                                left: area.x,
                                top: area.y,
                                right: area.right(),
                                bottom: area.bottom(),
                            };
                            dc.DrawBitmap(
                                out_bmp,
                                Some(&dst),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                None,
                                None,
                            );
                        }
                        self.draw_dim_scrim(area, clean.dim, dc, solid_brush);
                        return true;
                    }
                } else if matches!(self.media, LoadedMedia::Video(_)) {
                    // Video decoder hasn't published its first frame yet; keep default backdrop
                    // visible instead of falling through or painting a blank blurred rectangle.
                    return false;
                }
            }

            // Static SVG: replay a cached offscreen raster instead of re-issuing every DOM shape,
            // gradient brush and path geometry each frame.
            let svg_static = matches!(self.media, LoadedMedia::Svg(_))
                && (self.media_kind == CustomBgMediaKind::StaticSvg || reduce_motion);
            if svg_static
                && self.draw_svg_raster_cached(
                    area,
                    eval_t,
                    dpi_scale,
                    d2d_factory,
                    dc,
                    round_stroke,
                )
            {
                self.draw_dim_scrim(area, clean.dim, dc, solid_brush);
                return true;
            }

            // Direct crisp unblurred draw clipped strictly to `area`
            let drew = self.draw_media_raw(
                area,
                eval_t,
                reduce_motion,
                d2d_factory,
                dc,
                solid_brush,
                round_stroke,
            );
            if drew {
                self.draw_dim_scrim(area, clean.dim, dc, solid_brush);
            }
            drew
        }

        /// Identity of the source frame that `bake_blurred_media` would render at `eval_t`.
        /// `None` = not cacheable (continuously animating SVG / missing video frame).
        fn blur_source_frame_key(&self, eval_t: f64, reduce_motion: bool) -> Option<u64> {
            match &self.media {
                LoadedMedia::Empty => None,
                LoadedMedia::StaticBitmap { .. } => Some(0),
                LoadedMedia::AnimatedImage(asset) => {
                    if reduce_motion {
                        return Some(0);
                    }
                    Some(animated_frame_index(
                        asset.frames.iter().map(|f| f.delay_ms),
                        asset.total_ms,
                        eval_t,
                    ) as u64)
                }
                LoadedMedia::Video(vp) => {
                    if reduce_motion {
                        // Freeze on the first uploaded frame; keep re-baking until one exists.
                        return vp.gpu_bmp.as_ref().map(|_| 0);
                    }
                    vp.shared
                        .lock()
                        .ok()
                        .and_then(|g| (g.seq > 0).then_some(g.seq))
                }
                LoadedMedia::Svg(_) => {
                    if reduce_motion || self.media_kind == CustomBgMediaKind::StaticSvg {
                        Some(0)
                    } else {
                        None
                    }
                }
            }
        }

        /// Draws a static SVG through an offscreen `ID2D1Bitmap1` raster cached by
        /// `(media_gen, w_px, h_px, dpr_q)`. Renders via a secondary `ID2D1DeviceContext` on the
        /// same `ID2D1Device` so the main DC's target, DPI, transform, and pushed dirty clips stay
        /// completely untouched. Returns `false` on failure so caller falls back to vector drawing.
        #[allow(clippy::too_many_arguments)]
        fn draw_svg_raster_cached(
            &mut self,
            area: RectF,
            eval_t: f64,
            dpi_scale: f32,
            d2d_factory: &ID2D1Factory1,
            dc: &ID2D1DeviceContext,
            round_stroke: &ID2D1StrokeStyle,
        ) -> bool {
            let s = dpi_scale.max(1.0);
            let w_px = ((area.w * s).ceil() as u32).clamp(1, 4096);
            let h_px = ((area.h * s).ceil() as u32).clamp(1, 4096);
            let dpr_q = (s * 100.0).round() as u16;
            let key = (self.media_gen, w_px, h_px, dpr_q);
            unsafe {
                if self.svg_raster_key != Some(key) || self.svg_raster_bmp.is_none() {
                    self.svg_raster_key = None;
                    if self.svg_raster_dc.is_none() {
                        let Ok(dev) = dc.GetDevice() else {
                            return false;
                        };
                        let Ok(off_dc) =
                            dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                        else {
                            return false;
                        };
                        self.svg_raster_dc = Some(off_dc);
                        self.svg_raster_brush = None;
                    }
                    let Some(off_dc) = self.svg_raster_dc.clone() else {
                        return false;
                    };
                    if self.svg_raster_brush.is_none() {
                        let Ok(br) = off_dc.CreateSolidColorBrush(
                            &D2D1_COLOR_F {
                                r: 1.0,
                                g: 1.0,
                                b: 1.0,
                                a: 1.0,
                            },
                            None,
                        ) else {
                            return false;
                        };
                        self.svg_raster_brush = Some(br);
                    }
                    let Some(off_brush) = self.svg_raster_brush.clone() else {
                        return false;
                    };
                    let reuse = self.svg_raster_bmp.as_ref().is_some_and(|bmp| {
                        let sz = bmp.GetPixelSize();
                        sz.width == w_px && sz.height == h_px
                    });
                    if !reuse {
                        self.svg_raster_bmp = None;
                        let props = D2D1_BITMAP_PROPERTIES1 {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                            colorContext: std::mem::ManuallyDrop::new(None),
                        };
                        let Ok(bmp) = off_dc.CreateBitmap(
                            D2D_SIZE_U {
                                width: w_px,
                                height: h_px,
                            },
                            None,
                            0,
                            &props,
                        ) else {
                            return false;
                        };
                        self.svg_raster_bmp = Some(bmp);
                    }
                    let Some(bmp) = self.svg_raster_bmp.clone() else {
                        return false;
                    };
                    off_dc.SetTarget(&bmp);
                    off_dc.BeginDraw();
                    off_dc.SetDpi(96.0, 96.0);
                    off_dc.SetTransform(&Matrix3x2::identity());
                    off_dc.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }));
                    let local = RectF::new(0.0, 0.0, w_px as f32, h_px as f32);
                    self.draw_media_raw(local, eval_t, true, d2d_factory, &off_dc, &off_brush, round_stroke);
                    let end_ok = off_dc.EndDraw(None, None).is_ok();
                    off_dc.SetTarget(None::<&ID2D1Image>);
                    if !end_ok {
                        self.svg_raster_bmp = None;
                        return false;
                    }
                    self.svg_raster_key = Some(key);
                    self.svg_raster_bakes = self.svg_raster_bakes.wrapping_add(1);
                }
                let Some(ref bmp) = self.svg_raster_bmp else {
                    return false;
                };
                let dst = D2D_RECT_F {
                    left: area.x,
                    top: area.y,
                    right: area.x + w_px as f32 / s,
                    bottom: area.y + h_px as f32 / s,
                };
                let clip_rc = D2D_RECT_F {
                    left: area.x,
                    top: area.y,
                    right: area.right(),
                    bottom: area.bottom(),
                };
                dc.PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                dc.DrawBitmap(
                    bmp,
                    Some(&dst),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
                dc.PopAxisAlignedClip();
            }
            true
        }

        fn draw_dim_scrim(
            &self,
            area: RectF,
            dim: f32,
            dc: &ID2D1DeviceContext,
            solid_brush: &ID2D1SolidColorBrush,
        ) {
            let d = dim.clamp(0.0, 0.85);
            if d <= 0.002 {
                return;
            }
            unsafe {
                solid_brush.SetColor(&to_d2d_color(Color::rgba(10, 10, 14, d)));
                let r = D2D_RECT_F {
                    left: area.x,
                    top: area.y,
                    right: area.right(),
                    bottom: area.bottom(),
                };
                dc.FillRectangle(&r, solid_brush);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn bake_blurred_media(
            &mut self,
            bw: u32,
            bh: u32,
            sigma_px: f32,
            eval_t: f64,
            reduce_motion: bool,
            high_quality: bool,
            dpi_scale: f32,
            active_target: &ID2D1Bitmap1,
            d2d_factory: &ID2D1Factory1,
            dc: &ID2D1DeviceContext,
            solid_brush: &ID2D1SolidColorBrush,
            round_stroke: &ID2D1StrokeStyle,
        ) -> bool {
            unsafe {
                if self.blur_effect.is_none() {
                    self.blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
                }
                if self.blur_src_bmp.is_none()
                    || self.blur_out_bmp.is_none()
                    || self.blur_w != bw
                    || self.blur_h != bh
                {
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    let sz = D2D_SIZE_U {
                        width: bw,
                        height: bh,
                    };
                    if let (Ok(sb), Ok(ob)) = (
                        dc.CreateBitmap(sz, None, 0, &props),
                        dc.CreateBitmap(sz, None, 0, &props),
                    ) {
                        self.blur_src_bmp = Some(sb);
                        self.blur_out_bmp = Some(ob);
                        self.blur_w = bw;
                        self.blur_h = bh;
                    } else {
                        self.blur_src_bmp = None;
                        self.blur_out_bmp = None;
                        return false;
                    }
                }

                let (Some(src_bmp), Some(out_bmp), Some(blur_fx)) = (
                    self.blur_src_bmp.clone(),
                    self.blur_out_bmp.clone(),
                    self.blur_effect.clone(),
                ) else {
                    return false;
                };

                let mut saved_xf = Matrix3x2::identity();
                dc.GetTransform(&mut saved_xf);

                // Detach any prior input binding BEFORE binding `src_bmp` as render target
                // (never detach right after `DrawImage` without a `Flush`, because D2D evaluates
                // the effect graph when the batch flushes at `EndDraw`).
                blur_fx.SetInput(0, None::<&ID2D1Image>, true);

                // Step 1: Render raw media into `src_bmp` at 96 DPI
                dc.SetTarget(&src_bmp);
                dc.SetDpi(96.0, 96.0);
                dc.SetTransform(&Matrix3x2::identity());
                dc.Clear(Some(&to_d2d_color(Color::rgb(12, 12, 16))));
                let local_area = RectF::new(0.0, 0.0, bw as f32, bh as f32);
                let drew_raw = self.draw_media_raw(
                    local_area,
                    eval_t,
                    reduce_motion,
                    d2d_factory,
                    dc,
                    solid_brush,
                    round_stroke,
                );
                if !drew_raw {
                    dc.SetTarget(active_target);
                    let main_dpi = 96.0 * dpi_scale.max(1.0);
                    dc.SetDpi(main_dpi, main_dpi);
                    dc.SetTransform(&saved_xf);
                    return false;
                }
                // No explicit `Flush`: switching targets via `SetTarget` lets D2D order the
                // src -> blur -> out dependency inside the same batch.

                // Step 2: Apply Gaussian blur (`BORDER_MODE_HARD`) -> `out_bmp`
                dc.SetTarget(&out_bmp);
                dc.SetDpi(96.0, 96.0);
                dc.SetTransform(&Matrix3x2::identity());
                dc.Clear(Some(&to_d2d_color(Color::rgb(12, 12, 16))));
                blur_fx.SetInput(0, &src_bmp, true);
                let sig = sigma_px.clamp(0.1, 48.0);
                let _ = blur_fx.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &sig.to_le_bytes(),
                );
                let opt = if high_quality {
                    D2D1_GAUSSIANBLUR_OPTIMIZATION_QUALITY.0 as u32
                } else {
                    D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32
                };
                let _ = blur_fx.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &opt.to_le_bytes(),
                );
                let border = D2D1_BORDER_MODE_HARD.0 as u32;
                let _ = blur_fx.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &border.to_le_bytes(),
                );
                let src_rc = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: bw as f32,
                    bottom: bh as f32,
                };
                if let Ok(out_img) = blur_fx.GetOutput() {
                    dc.DrawImage(
                        &out_img,
                        Some(&pt2(0.0, 0.0)),
                        Some(&src_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                }

                // Restore main render target, DPI & transform
                dc.SetTarget(active_target);
                let main_dpi = 96.0 * dpi_scale.max(1.0);
                dc.SetDpi(main_dpi, main_dpi);
                dc.SetTransform(&saved_xf);
            }
            self.blur_bakes = self.blur_bakes.wrapping_add(1);
            true
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_media_raw(
            &mut self,
            area: RectF,
            eval_t: f64,
            reduce_motion: bool,
            d2d_factory: &ID2D1Factory1,
            dc: &ID2D1DeviceContext,
            solid_brush: &ID2D1SolidColorBrush,
            round_stroke: &ID2D1StrokeStyle,
        ) -> bool {
            unsafe {
                let clip_rc = D2D_RECT_F {
                    left: area.x,
                    top: area.y,
                    right: area.right(),
                    bottom: area.bottom(),
                };
                dc.PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let drew = match &mut self.media {
                    LoadedMedia::Empty => false,
                    LoadedMedia::StaticBitmap { bmp, width, height } => {
                        let dst = compute_cover_rect(*width as f32, *height as f32, area);
                        let d2d_dst = D2D_RECT_F {
                            left: dst.x,
                            top: dst.y,
                            right: dst.right(),
                            bottom: dst.bottom(),
                        };
                        dc.DrawBitmap(
                            &*bmp,
                            Some(&d2d_dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                        true
                    }
                    LoadedMedia::AnimatedImage(asset) => {
                        let target_idx = animated_frame_index(
                            asset.frames.iter().map(|f| f.delay_ms),
                            asset.total_ms,
                            eval_t,
                        );
                        if target_idx != asset.uploaded_idx {
                            if let Some(frame) = asset.frames.get(target_idx) {
                                let _ = asset.gpu_bmp.CopyFromMemory(
                                    None,
                                    frame.bgra_premul.as_ptr() as *const c_void,
                                    asset.width * 4,
                                );
                                asset.uploaded_idx = target_idx;
                            }
                        }
                        let dst = compute_cover_rect(asset.width as f32, asset.height as f32, area);
                        let d2d_dst = D2D_RECT_F {
                            left: dst.x,
                            top: dst.y,
                            right: dst.right(),
                            bottom: dst.bottom(),
                        };
                        dc.DrawBitmap(
                            &asset.gpu_bmp,
                            Some(&d2d_dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                        true
                    }
                    LoadedMedia::Video(vp) => {
                        let should_upload = !reduce_motion || vp.gpu_bmp.is_none();
                        if should_upload {
                            if let Ok(guard) = vp.shared.lock() {
                                if guard.width >= 2
                                    && guard.height >= 2
                                    && guard.seq > 0
                                    && guard.seq != vp.uploaded_seq
                                {
                                    let need_new = match &vp.gpu_bmp {
                                        Some((_, bw, bh)) => {
                                            *bw != guard.width || *bh != guard.height
                                        }
                                        None => true,
                                    };
                                    if need_new {
                                        let props = D2D1_BITMAP_PROPERTIES1 {
                                            pixelFormat: D2D1_PIXEL_FORMAT {
                                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                            },
                                            dpiX: 96.0,
                                            dpiY: 96.0,
                                            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                                            colorContext: std::mem::ManuallyDrop::new(None),
                                        };
                                        if let Ok(bmp) = dc.CreateBitmap(
                                            D2D_SIZE_U {
                                                width: guard.width,
                                                height: guard.height,
                                            },
                                            Some(guard.bgra.as_ptr() as *const c_void),
                                            guard.width * 4,
                                            &props,
                                        ) {
                                            vp.gpu_bmp = Some((bmp, guard.width, guard.height));
                                            vp.uploaded_seq = guard.seq;
                                        }
                                    } else if let Some((ref bmp, w, _)) = vp.gpu_bmp {
                                        let _ = bmp.CopyFromMemory(
                                            None,
                                            guard.bgra.as_ptr() as *const c_void,
                                            w * 4,
                                        );
                                        vp.uploaded_seq = guard.seq;
                                    }
                                }
                            }
                        }
                        if let Some((ref bmp, w, h)) = vp.gpu_bmp {
                            let dst = compute_cover_rect(w as f32, h as f32, area);
                            let d2d_dst = D2D_RECT_F {
                                left: dst.x,
                                top: dst.y,
                                right: dst.right(),
                                bottom: dst.bottom(),
                            };
                            dc.DrawBitmap(
                                bmp,
                                Some(&d2d_dst),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                None,
                                None,
                            );
                            true
                        } else {
                            false
                        }
                    }
                    LoadedMedia::Svg(svg_asset) => {
                        draw_svg_to_d2d(
                            svg_asset,
                            area,
                            eval_t,
                            d2d_factory,
                            dc,
                            solid_brush,
                            round_stroke,
                        );
                        true
                    }
                };

                dc.PopAxisAlignedClip();
                drew
            }
        }
    }

    unsafe fn read_wic_meta_u32(
        reader: &windows::Win32::Graphics::Imaging::IWICMetadataQueryReader,
        query: windows::core::PCWSTR,
    ) -> Option<u32> {
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        let mut pv = PROPVARIANT::default();
        reader.GetMetadataByName(query, &mut pv).ok()?;
        u32::try_from(&pv)
            .ok()
            .or_else(|| u16::try_from(&pv).ok().map(|v| v as u32))
            .or_else(|| {
                // Handle VT_UI1 (17, used by GIF `/grctlext/Disposal`) cleanly via standard PROPVARIANT layout
                let raw = std::slice::from_raw_parts(
                    &pv as *const PROPVARIANT as *const u8,
                    std::mem::size_of::<PROPVARIANT>(),
                );
                if raw.len() >= 12 {
                    let vt = u16::from_le_bytes([raw[0], raw[1]]);
                    match vt {
                        17 => Some(raw[8] as u32),                                         // VT_UI1
                        18 => Some(u16::from_le_bytes([raw[8], raw[9]]) as u32),          // VT_UI2
                        19 => Some(u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]])), // VT_UI4
                        _ => None,
                    }
                } else {
                    None
                }
            })
    }

    fn build_d2d_path(
        factory: &ID2D1Factory1,
        segs: &[PathSeg],
        filled: bool,
    ) -> Option<ID2D1PathGeometry> {
        if segs.is_empty() {
            return None;
        }
        unsafe {
            let geom = factory.CreatePathGeometry().ok()?;
            let sink = geom.Open().ok()?;
            let mut in_figure = false;
            for seg in segs {
                match *seg {
                    PathSeg::MoveTo(x, y) => {
                        if in_figure {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(
                            pt2(x, y),
                            if filled {
                                D2D1_FIGURE_BEGIN_FILLED
                            } else {
                                D2D1_FIGURE_BEGIN_HOLLOW
                            },
                        );
                        in_figure = true;
                    }
                    PathSeg::LineTo(x, y) => {
                        if !in_figure {
                            sink.BeginFigure(
                                pt2(x, y),
                                if filled {
                                    D2D1_FIGURE_BEGIN_FILLED
                                } else {
                                    D2D1_FIGURE_BEGIN_HOLLOW
                                },
                            );
                            in_figure = true;
                        } else {
                            sink.AddLine(pt2(x, y));
                        }
                    }
                    PathSeg::CubicTo(x1, y1, x2, y2, x, y) => {
                        if !in_figure {
                            sink.BeginFigure(
                                pt2(x1, y1),
                                if filled {
                                    D2D1_FIGURE_BEGIN_FILLED
                                } else {
                                    D2D1_FIGURE_BEGIN_HOLLOW
                                },
                            );
                            in_figure = true;
                        }
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: pt2(x1, y1),
                            point2: pt2(x2, y2),
                            point3: pt2(x, y),
                        });
                    }
                    PathSeg::Close => {
                        if in_figure {
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            in_figure = false;
                        }
                    }
                }
            }
            if in_figure {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            let _ = sink.Close();
            Some(geom.into())
        }
    }

    fn build_polyline_path(
        factory: &ID2D1Factory1,
        points: &[(f32, f32)],
        closed: bool,
    ) -> Option<ID2D1PathGeometry> {
        if points.len() < 2 {
            return None;
        }
        unsafe {
            let geom = factory.CreatePathGeometry().ok()?;
            let sink = geom.Open().ok()?;
            sink.BeginFigure(pt2(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in &points[1..] {
                sink.AddLine(pt2(x, y));
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            let _ = sink.Close();
            Some(geom.into())
        }
    }

    fn shape_local_bounds(shape: &SvgShape, fallback: RectF) -> RectF {
        match shape {
            SvgShape::Rect { x, y, w, h, .. } => RectF::new(*x, *y, w.max(1.0), h.max(1.0)),
            SvgShape::Circle { cx, cy, r } => {
                RectF::new(cx - r, cy - r, (r * 2.0).max(1.0), (r * 2.0).max(1.0))
            }
            SvgShape::Ellipse { cx, cy, rx, ry } => {
                RectF::new(cx - rx, cy - ry, (rx * 2.0).max(1.0), (ry * 2.0).max(1.0))
            }
            SvgShape::Line { x1, y1, x2, y2 } => RectF::new(
                x1.min(*x2),
                y1.min(*y2),
                (x1 - x2).abs().max(1.0),
                (y1 - y2).abs().max(1.0),
            ),
            SvgShape::Polyline { points, .. } if !points.is_empty() => {
                let (mut x0, mut y0, mut x1, mut y1) =
                    (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
                for &(px, py) in points {
                    x0 = x0.min(px);
                    y0 = y0.min(py);
                    x1 = x1.max(px);
                    y1 = y1.max(py);
                }
                RectF::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
            }
            SvgShape::Path { segs, .. } if !segs.is_empty() => {
                let (mut x0, mut y0, mut x1, mut y1) =
                    (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
                for s in segs {
                    match *s {
                        PathSeg::MoveTo(x, y) | PathSeg::LineTo(x, y) => {
                            x0 = x0.min(x);
                            y0 = y0.min(y);
                            x1 = x1.max(x);
                            y1 = y1.max(y);
                        }
                        PathSeg::CubicTo(x1c, y1c, x2c, y2c, x, y) => {
                            for (px, py) in [(x1c, y1c), (x2c, y2c), (x, y)] {
                                x0 = x0.min(px);
                                y0 = y0.min(py);
                                x1 = x1.max(px);
                                y1 = y1.max(py);
                            }
                        }
                        PathSeg::Close => {}
                    }
                }
                if x0.is_finite() {
                    RectF::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
                } else {
                    fallback
                }
            }
            _ => fallback,
        }
    }

    unsafe fn make_svg_brush(
        doc: &SvgDocument,
        paint: &SvgPaint,
        opacity: f32,
        current_color: Color,
        bbox: RectF,
        time_sec: f64,
        dc: &ID2D1DeviceContext,
        solid_brush: &ID2D1SolidColorBrush,
    ) -> Option<ID2D1Brush> {
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.002 {
            return None;
        }
        match paint {
            SvgPaint::None => None,
            SvgPaint::CurrentColor => {
                solid_brush.SetColor(&to_d2d_color(
                    current_color.with_alpha((current_color.a * op).clamp(0.0, 1.0)),
                ));
                solid_brush.cast().ok()
            }
            SvgPaint::Solid(c) => {
                let a = (c.a * op).clamp(0.0, 1.0);
                if a <= 0.002 {
                    return None;
                }
                solid_brush.SetColor(&to_d2d_color(c.with_alpha(a)));
                solid_brush.cast().ok()
            }
            SvgPaint::GradientRef(id) => {
                let (kind, user_space, xf, stops_raw) = doc.eval_gradient(id, time_sec)?;
                if stops_raw.is_empty() {
                    return None;
                }
                let stops: Vec<D2D1_GRADIENT_STOP> = stops_raw
                    .iter()
                    .map(|&(pos, c)| D2D1_GRADIENT_STOP {
                        position: pos.clamp(0.0, 1.0),
                        color: to_d2d_color(c.with_alpha((c.a * op).clamp(0.0, 1.0))),
                    })
                    .collect();
                let coll = ID2D1RenderTarget::CreateGradientStopCollection(
                    dc,
                    &stops,
                    D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP,
                )
                .ok()?;
                match kind {
                    SvgGradientKind::Linear { x1, y1, x2, y2 } => {
                        let (sx, sy, ex, ey) = if user_space {
                            (x1, y1, x2, y2)
                        } else {
                            (
                                bbox.x + x1 * bbox.w,
                                bbox.y + y1 * bbox.h,
                                bbox.x + x2 * bbox.w,
                                bbox.y + y2 * bbox.h,
                            )
                        };
                        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: pt2(sx, sy),
                            endPoint: pt2(ex, ey),
                        };
                        let b = dc.CreateLinearGradientBrush(&props, None, &coll).ok()?;
                        if xf != Mat2D::identity() {
                            b.SetTransform(&to_mat3x2(xf));
                        }
                        b.cast().ok()
                    }
                    SvgGradientKind::Radial { cx, cy, r, fx, fy } => {
                        let (rcx, rcy, rx, ry, ox, oy) = if user_space {
                            (cx, cy, r.max(0.5), r.max(0.5), fx - cx, fy - cy)
                        } else {
                            (
                                bbox.x + cx * bbox.w,
                                bbox.y + cy * bbox.h,
                                (r * bbox.w).max(0.5),
                                (r * bbox.h).max(0.5),
                                (fx - cx) * bbox.w,
                                (fy - cy) * bbox.h,
                            )
                        };
                        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                            center: pt2(rcx, rcy),
                            gradientOriginOffset: pt2(ox, oy),
                            radiusX: rx,
                            radiusY: ry,
                        };
                        let b = dc.CreateRadialGradientBrush(&props, None, &coll).ok()?;
                        if xf != Mat2D::identity() {
                            b.SetTransform(&to_mat3x2(xf));
                        }
                        b.cast().ok()
                    }
                }
            }
        }
    }

    unsafe fn draw_svg_to_d2d(
        asset: &mut SvgAsset,
        area: RectF,
        time_sec: f64,
        d2d_factory: &ID2D1Factory1,
        dc: &ID2D1DeviceContext,
        solid_brush: &ID2D1SolidColorBrush,
        round_stroke: &ID2D1StrokeStyle,
    ) {
        let vb = asset.doc.view_box;
        if vb.w <= 0.5 || vb.h <= 0.5 {
            return;
        }
        let cover = compute_cover_rect(vb.w, vb.h, area);
        let sx = cover.w / vb.w;
        let sy = cover.h / vb.h;
        let vb_xf = Mat2D {
            m11: sx,
            m12: 0.0,
            m21: 0.0,
            m22: sy,
            m31: cover.x - vb.x * sx,
            m32: cover.y - vb.y * sy,
        };

        let mut saved_xf = Matrix3x2::identity();
        dc.GetTransform(&mut saved_xf);
        let base_mat = Mat2D {
            m11: saved_xf.M11,
            m12: saved_xf.M12,
            m21: saved_xf.M21,
            m22: saved_xf.M22,
            m31: saved_xf.M31,
            m32: saved_xf.M32,
        };
        let root_mat = vb_xf.then(base_mat);

        let cmds = asset.doc.evaluate_at(time_sec);
        for cmd in &cmds {
            let full_xf = cmd.transform.then(root_mat);
            dc.SetTransform(&to_mat3x2(full_xf));
            let bbox = shape_local_bounds(&cmd.shape, vb);

            let fill_brush = make_svg_brush(
                &asset.doc,
                &cmd.fill,
                cmd.fill_opacity * cmd.group_opacity,
                cmd.current_color,
                bbox,
                time_sec,
                dc,
                solid_brush,
            );
            let stroke_brush = if cmd.stroke_width > 0.01 {
                make_svg_brush(
                    &asset.doc,
                    &cmd.stroke,
                    cmd.stroke_opacity * cmd.group_opacity,
                    cmd.current_color,
                    bbox,
                    time_sec,
                    dc,
                    solid_brush,
                )
            } else {
                None
            };

            match &cmd.shape {
                SvgShape::Rect { x, y, w, h, rx, ry } => {
                    if *w <= 0.0 || *h <= 0.0 {
                        continue;
                    }
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: *x,
                            top: *y,
                            right: x + w,
                            bottom: y + h,
                        },
                        radiusX: rx.min(*w * 0.5),
                        radiusY: ry.min(*h * 0.5),
                    };
                    if let Some(ref b) = fill_brush {
                        dc.FillRoundedRectangle(&rr, b);
                    }
                    if let Some(ref b) = stroke_brush {
                        dc.DrawRoundedRectangle(&rr, b, cmd.stroke_width, round_stroke);
                    }
                }
                SvgShape::Circle { cx, cy, r } => {
                    if *r <= 0.0 {
                        continue;
                    }
                    let el = D2D1_ELLIPSE {
                        point: pt2(*cx, *cy),
                        radiusX: *r,
                        radiusY: *r,
                    };
                    if let Some(ref b) = fill_brush {
                        dc.FillEllipse(&el, b);
                    }
                    if let Some(ref b) = stroke_brush {
                        dc.DrawEllipse(&el, b, cmd.stroke_width, round_stroke);
                    }
                }
                SvgShape::Ellipse { cx, cy, rx, ry } => {
                    if *rx <= 0.0 || *ry <= 0.0 {
                        continue;
                    }
                    let el = D2D1_ELLIPSE {
                        point: pt2(*cx, *cy),
                        radiusX: *rx,
                        radiusY: *ry,
                    };
                    if let Some(ref b) = fill_brush {
                        dc.FillEllipse(&el, b);
                    }
                    if let Some(ref b) = stroke_brush {
                        dc.DrawEllipse(&el, b, cmd.stroke_width, round_stroke);
                    }
                }
                SvgShape::Line { x1, y1, x2, y2 } => {
                    if let Some(ref b) = stroke_brush {
                        dc.DrawLine(pt2(*x1, *y1), pt2(*x2, *y2), b, cmd.stroke_width, round_stroke);
                    }
                }
                SvgShape::Polyline { points, closed } => {
                    if let Some(geom) = build_polyline_path(d2d_factory, points, *closed) {
                        if let Some(ref b) = fill_brush {
                            dc.FillGeometry(&geom, b, None);
                        }
                        if let Some(ref b) = stroke_brush {
                            dc.DrawGeometry(&geom, b, cmd.stroke_width, round_stroke);
                        }
                    }
                }
                SvgShape::Path { segs, cache_id } => {
                    let geom_opt = if let Some(cached) = asset.path_cache.get(cache_id) {
                        Some(cached.clone())
                    } else if let Some(built) = build_d2d_path(d2d_factory, segs, true) {
                        asset.path_cache.insert(*cache_id, built.clone());
                        Some(built)
                    } else {
                        None
                    };
                    if let Some(geom) = geom_opt {
                        if let Some(ref b) = fill_brush {
                            dc.FillGeometry(&geom, b, None);
                        }
                        if let Some(ref b) = stroke_brush {
                            dc.DrawGeometry(&geom, b, cmd.stroke_width, round_stroke);
                        }
                    }
                }
                SvgShape::Group | SvgShape::Use { .. } => {}
            }
        }
        dc.SetTransform(&saved_xf);
    }

    /// Test fixture: encodes `frames` H.264 frames (top half red, bottom half blue) into an MP4
    /// through the system MediaFoundation sink writer. Returns `false` when no H.264 encoder is
    /// installed (e.g. Windows N without the Media Feature Pack).
    #[cfg(test)]
    pub(crate) fn write_test_h264_mp4(path: &std::path::Path, w: u32, h: u32, frames: u32) -> bool {
        use windows::core::HSTRING;
        use windows::Win32::Media::MediaFoundation::{
            MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
            MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32,
            MFVideoInterlace_Progressive, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
                return false;
            }
            let encode = || -> windows::core::Result<()> {
                let url = HSTRING::from(path.as_os_str());
                let writer = MFCreateSinkWriterFromURL(&url, None, None)?;
                let size = ((w as u64) << 32) | h as u64;
                let out = MFCreateMediaType()?;
                out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                out.SetUINT32(&MF_MT_AVG_BITRATE, 1_000_000)?;
                out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
                out.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)?;
                out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
                let stream = writer.AddStream(&out)?;
                let inp = MFCreateMediaType()?;
                inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                inp.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?;
                inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
                inp.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)?;
                inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
                writer.SetInputMediaType(stream, &inp, None)?;
                writer.BeginWriting()?;
                let len = w * h * 4;
                for i in 0..frames {
                    let buf = MFCreateMemoryBuffer(len)?;
                    let mut p: *mut u8 = std::ptr::null_mut();
                    buf.Lock(&mut p, None, None)?;
                    let px = std::slice::from_raw_parts_mut(p, len as usize);
                    for (idx, c) in px.chunks_exact_mut(4).enumerate() {
                        let top = (idx as u32 / w) < h / 2;
                        // RGB32 is X8R8G8B8: the X byte is undefined and typically 0.
                        c.copy_from_slice(if top { &[0, 0, 255, 0] } else { &[255, 0, 0, 0] });
                    }
                    buf.Unlock()?;
                    buf.SetCurrentLength(len)?;
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&buf)?;
                    sample.SetSampleTime(i as i64 * 333_333)?;
                    sample.SetSampleDuration(333_333)?;
                    writer.WriteSample(stream, &sample)?;
                }
                writer.Finalize()
            };
            let ok = encode().is_ok();
            let _ = MFShutdown();
            ok
        }
    }

    #[cfg(test)]
    mod engine_tests {
        use super::*;

        #[test]
        fn video_worker_publishes_opaque_upright_frames_from_h264() {
            let path = std::env::temp_dir().join(format!(
                "amlight_custom_bg_video_{}.mp4",
                std::process::id()
            ));
            if !write_test_h264_mp4(&path, 320, 240, 30) {
                eprintln!("SKIP: no MediaFoundation H.264 encoder on this host");
                return;
            }
            let player = spawn_video_worker(path.to_string_lossy().into_owned());
            let deadline = Instant::now() + Duration::from_secs(10);
            let frame = loop {
                if let Ok(g) = player.shared.lock() {
                    if g.seq > 0 {
                        break Some((g.width, g.height, g.bgra.clone()));
                    }
                }
                if Instant::now() > deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            drop(player);
            let _ = std::fs::remove_file(&path);
            let (w, h, px) = frame.expect("video worker never published a decoded frame");
            assert_eq!((w, h), (320, 240));
            assert!(px.chunks_exact(4).all(|c| c[3] == 255), "frames must be opaque");
            let at = |x: u32, y: u32| {
                let i = ((y * w + x) * 4) as usize;
                (px[i], px[i + 1], px[i + 2])
            };
            let (b, g, r) = at(w / 2, h / 4);
            assert!(r > 180 && b < 80 && g < 80, "top must be red, got bgr=({b},{g},{r})");
            let (b, g, r) = at(w / 2, h * 3 / 4);
            assert!(b > 180 && r < 80 && g < 80, "bottom must be blue, got bgr=({b},{g},{r})");
        }

        #[test]
        fn rgb32_and_nv12_converters_force_opaque_alpha_and_preserve_orientation() {
            // 1. RGB32 top-down & bottom-up with X byte = 0 (Direct2D premultiplied alpha trap!)
            let mut src = vec![0u8; 4 * 4 * 4]; // 4x4
            for y in 0..4usize {
                for x in 0..4usize {
                    let i = (y * 4 + x) * 4;
                    if y < 2 {
                        src[i..i + 4].copy_from_slice(&[10, 20, 240, 0]); // red, alpha=0
                    } else {
                        src[i..i + 4].copy_from_slice(&[240, 20, 10, 0]); // blue, alpha=0
                    }
                }
            }
            let mut out = vec![0u8; 4 * 4 * 4];
            unsafe {
                copy_rgb32_scan0_to_bgra_opaque(src.as_ptr(), 16, 4, 4, &mut out, 4, 4);
            }
            assert!(out.chunks_exact(4).all(|px| px[3] == 255));
            assert_eq!(&out[0..4], &[10, 20, 240, 255]);
            assert_eq!(&out[(3 * 4 * 4)..(3 * 4 * 4 + 4)], &[240, 20, 10, 255]);

            // Bottom-up (negative pitch starting at last row): top & bottom swap cleanly
            let mut out_bu = vec![0u8; 4 * 4 * 4];
            unsafe {
                let last_row = src.as_ptr().add(3 * 16);
                copy_rgb32_scan0_to_bgra_opaque(last_row, -16, 4, 4, &mut out_bu, 4, 4);
            }
            assert!(out_bu.chunks_exact(4).all(|px| px[3] == 255));
            assert_eq!(&out_bu[0..4], &[240, 20, 10, 255]);
            assert_eq!(&out_bu[(3 * 4 * 4)..(3 * 4 * 4 + 4)], &[10, 20, 240, 255]);

            // 2. NV12 fallback converter produces opaque vivid red/neutral pixels
            let (vw, vh) = (4u32, 4u32);
            let mut nv12 = vec![0u8; (vw * vh + vw * (vh / 2)) as usize];
            // Y = 81, U = 90, V = 240 (~saturated BT.709 red)
            for p in &mut nv12[..(vw * vh) as usize] {
                *p = 81;
            }
            for uv in nv12[(vw * vh) as usize..].chunks_exact_mut(2) {
                uv[0] = 90;
                uv[1] = 240;
            }
            let mut nv_out = vec![0u8; (vw * vh * 4) as usize];
            assert!(convert_nv12_to_bgra_opaque(&nv12, vw as usize, vw, vh, &mut nv_out, vw, vh));
            assert!(nv_out.chunks_exact(4).all(|px| px[3] == 255 && px[2] > 200 && px[0] < 60));
        }

        #[test]
        fn ensure_loaded_stat_probe_is_throttled_for_unchanged_path() {
            let dir = std::env::temp_dir().join(format!(
                "amlight_custom_bg_stat_{}_{}",
                std::process::id(),
                Instant::now().elapsed().as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("bg.png");
            std::fs::write(&file, b"not-really-a-png").unwrap();
            let path = file.to_string_lossy().to_string();

            let mut eng = CustomBgEngine::default();
            let t0 = Instant::now();
            // New path: probes immediately and reports a change.
            let DiskPoll::Changed { len, mtime_ns } = eng.poll_disk_change(&path, t0) else {
                panic!("first probe of a new path must report Changed");
            };
            assert_eq!(eng.stat_calls, 1);
            // Simulate `ensure_loaded` committing the load.
            eng.loaded_path = path.clone();
            eng.loaded_len = len;
            eng.loaded_mtime_ns = mtime_ns;
            eng.last_stat_check = Some(t0);

            // Within the 2 s window: zero additional `fs::metadata` calls across many frames.
            for i in 1..=600u64 {
                let now = t0 + Duration::from_micros(i * 3_000);
                assert_eq!(eng.poll_disk_change(&path, now), DiskPoll::Unchanged);
            }
            assert_eq!(eng.stat_calls, 1, "per-frame stat storm must be throttled");

            // After the window: exactly one re-probe, still unchanged.
            let later = t0 + STAT_RECHECK_INTERVAL + Duration::from_millis(1);
            assert_eq!(eng.poll_disk_change(&path, later), DiskPoll::Unchanged);
            assert_eq!(eng.stat_calls, 2);

            // File modified on disk -> detected at the next allowed probe.
            std::fs::write(&file, b"changed-contents-with-a-different-length").unwrap();
            let later2 = later + STAT_RECHECK_INTERVAL;
            assert!(matches!(
                eng.poll_disk_change(&path, later2),
                DiskPoll::Changed { .. }
            ));
            assert_eq!(eng.stat_calls, 3);

            // A different path always probes immediately (no throttle).
            let missing = dir.join("missing.gif").to_string_lossy().to_string();
            assert_eq!(eng.poll_disk_change(&missing, later2), DiskPoll::Missing);
            assert_eq!(eng.stat_calls, 4);

            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn animated_decode_memory_stays_within_64_mib_budget() {
            for frames in [2usize, 8, 24, 60, 120, 180, 500, 10_000] {
                let max_dim = anim_decode_max_dim(frames);
                assert!((MIN_ANIM_IMG_DIM..=MAX_ANIM_IMG_DIM).contains(&max_dim));
                for (lw, lh) in [(4096u32, 4096u32), (3840, 2160), (1080, 1920), (640, 480)] {
                    let (ow, oh) = fit_long_edge(lw, lh, max_dim);
                    assert!(ow.max(oh) <= max_dim);
                    let kept = frames
                        .min(MAX_ANIM_IMG_FRAMES)
                        .min(anim_frame_cap_for_budget(ow, oh));
                    let total = kept as u64 * ow as u64 * oh as u64 * 4;
                    assert!(
                        total <= ANIM_DECODE_BUDGET_BYTES,
                        "{frames} frames @ {ow}x{oh} = {total} B exceeds budget"
                    );
                }
            }
            // Short animations keep full 1280px fidelity; the old worst case (1.18 GB) is gone.
            assert_eq!(anim_decode_max_dim(2), MAX_ANIM_IMG_DIM);
            assert!(anim_decode_max_dim(180) < 320);
        }

        #[test]
        fn animated_frame_index_and_blur_downsample_policy() {
            let delays = [100u32, 100, 100];
            assert_eq!(animated_frame_index(delays, 300, 0.0), 0);
            assert_eq!(animated_frame_index(delays, 300, 0.099), 0);
            assert_eq!(animated_frame_index(delays, 300, 0.15), 1);
            assert_eq!(animated_frame_index(delays, 300, 0.25), 2);
            assert_eq!(animated_frame_index(delays, 300, 0.35), 0);
            // 144 Hz frames within one 100 ms GIF frame map to the same index (blur cache reuse).
            let idxs: std::collections::HashSet<usize> = (0..14)
                .map(|i| animated_frame_index(delays, 300, 1.0 + i as f64 / 144.0 * 0.99))
                .collect();
            assert_eq!(idxs.len(), 1);

            assert_eq!(blur_downsample_div(0.3), 1.0);
            assert_eq!(blur_downsample_div(0.5), 2.0);
            assert_eq!(blur_downsample_div(5.9), 2.0);
            assert_eq!(blur_downsample_div(6.0), 4.0);
            assert_eq!(blur_downsample_div(24.0), 4.0);
        }

        #[test]
        fn static_svg_raster_cache_and_zero_flush_blur_enddraw_ok() {
            use windows::Win32::Graphics::Direct2D::{
                D2D1CreateFactory, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_MAP_OPTIONS_READ,
                D2D1_STROKE_STYLE_PROPERTIES1,
            };
            use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
            use windows::Win32::Graphics::Direct3D11::{
                D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_SDK_VERSION,
            };
            use windows::Win32::Graphics::Dxgi::IDXGIDevice;
            use windows::Win32::Graphics::Imaging::CLSID_WICImagingFactory;
            use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

            let dir = std::env::temp_dir().join(format!(
                "amlight_custom_bg_d2d_{}_{}",
                std::process::id(),
                Instant::now().elapsed().as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let svg_file = dir.join("solid_red.svg");
            std::fs::write(
                &svg_file,
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 120"><rect width="160" height="120" fill="#ff2020"/></svg>"##,
            )
            .unwrap();
            let path = svg_file.to_string_lossy().to_string();

            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let d2d_factory: ID2D1Factory1 =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                        .expect("D2D1CreateFactory");
                let mut d3d_dev: Option<ID3D11Device> = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_dev),
                    None,
                    None,
                )
                .expect("D3D11CreateDevice WARP");
                let dxgi_dev: IDXGIDevice = d3d_dev.unwrap().cast().expect("IDXGIDevice");
                let d2d_dev = d2d_factory.CreateDevice(&dxgi_dev).expect("CreateDevice");
                let dc = d2d_dev
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .expect("CreateDeviceContext");
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .expect("WIC factory");
                let solid_brush = dc
                    .CreateSolidColorBrush(
                        &D2D1_COLOR_F {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: 1.0,
                        },
                        None,
                    )
                    .expect("solid brush");
                let round_stroke: ID2D1StrokeStyle = d2d_factory
                    .CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES1::default(), None)
                    .expect("stroke style")
                    .into();
                let target_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let target = dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: 160,
                            height: 120,
                        },
                        None,
                        0,
                        &target_props,
                    )
                    .expect("target bmp");
                let readback_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let readback = dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: 160,
                            height: 120,
                        },
                        None,
                        0,
                        &readback_props,
                    )
                    .expect("readback bmp");

                let mut eng = CustomBgEngine::default();
                let area = RectF::new(0.0, 0.0, 160.0, 120.0);

                // 1. StaticSvg offscreen ID2D1Bitmap1 raster cache with an active clip pushed on `dc`
                let cfg_crisp = CustomBgConfig {
                    mode: CustomBgMode::CustomMedia,
                    color_rgb: [0, 0, 0],
                    media_path: path.clone(),
                    dim: 0.0,
                    blur_dip: 0.0,
                    ..Default::default()
                };
                for frame in 0..2 {
                    dc.SetTarget(&target);
                    dc.BeginDraw();
                    dc.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }));
                    let dirty_clip = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: 160.0,
                        bottom: 120.0,
                    };
                    dc.PushAxisAlignedClip(&dirty_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let drew = eng.draw_media(
                        area,
                        &cfg_crisp,
                        frame as f64 * 0.016,
                        false,
                        1.0,
                        &target,
                        &wic,
                        &d2d_factory,
                        &dc,
                        &solid_brush,
                        &round_stroke,
                    );
                    dc.PopAxisAlignedClip();
                    dc.EndDraw(None, None)
                        .expect("EndDraw must succeed with StaticSvg raster cache + active clip");
                    assert!(drew);
                }
                assert_eq!(eng.svg_raster_bakes, 1, "StaticSvg must hit raster cache on frame 2");
                assert!(eng.svg_raster_bmp.is_some());
                assert_eq!(eng.stat_calls, 1, "ensure_loaded must not re-stat on frame 2");

                // Verify center pixel is bright red (BGRA: R at byte 2)
                readback.CopyFromBitmap(None, &target, None).expect("CopyFromBitmap crisp");
                let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("Map crisp");
                let center = std::slice::from_raw_parts(
                    mapped.bits.add(60 * mapped.pitch as usize + 80 * 4),
                    4,
                );
                assert!(center[2] > 200 && center[0] < 60, "expected red pixel, got BGRA={center:?}");
                readback.Unmap().expect("Unmap crisp");

                // 2. Blurred media with zero dc.Flush() calls + 0.25x downsample at blur_dip=8.0
                let cfg_blur = CustomBgConfig {
                    mode: CustomBgMode::CustomMedia,
                    color_rgb: [0, 0, 0],
                    media_path: path.clone(),
                    dim: 0.0,
                    blur_dip: 8.0,
                    ..Default::default()
                };
                for frame in 0..2 {
                    dc.SetTarget(&target);
                    dc.BeginDraw();
                    dc.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }));
                    let drew = eng.draw_media(
                        area,
                        &cfg_blur,
                        frame as f64 * 0.016,
                        false,
                        1.0,
                        &target,
                        &wic,
                        &d2d_factory,
                        &dc,
                        &solid_brush,
                        &round_stroke,
                    );
                    dc.EndDraw(None, None)
                        .expect("EndDraw must succeed for zero-flush blurred CustomBg");
                    assert!(drew);
                }
                assert_eq!(eng.blur_bakes, 1, "blurred static media must hit blur cache on frame 2");
                assert_eq!((eng.blur_w, eng.blur_h), (40, 30), "blur_dip >= 6 must use 0.25x");

                // Verify blurred center pixel is still bright red (not blanked by deferred SetInput)
                readback.CopyFromBitmap(None, &target, None).expect("CopyFromBitmap blur");
                let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("Map blur");
                let center = std::slice::from_raw_parts(
                    mapped.bits.add(60 * mapped.pitch as usize + 80 * 4),
                    4,
                );
                assert!(center[2] > 180 && center[0] < 80, "expected blurred red pixel, got BGRA={center:?}");
                readback.Unmap().expect("Unmap blur");

                // 3. Changing blur_dip to 2.0 switches downsample to 0.5x and re-bakes cleanly
                let cfg_blur2 = CustomBgConfig {
                    blur_dip: 2.0,
                    ..cfg_blur
                };
                dc.SetTarget(&target);
                dc.BeginDraw();
                let drew = eng.draw_media(
                    area,
                    &cfg_blur2,
                    0.05,
                    false,
                    1.0,
                    &target,
                    &wic,
                    &d2d_factory,
                    &dc,
                    &solid_brush,
                    &round_stroke,
                );
                dc.EndDraw(None, None).expect("EndDraw after blur_dip change");
                assert!(drew);
                assert_eq!(eng.blur_bakes, 2);
                assert_eq!((eng.blur_w, eng.blur_h), (80, 60), "blur_dip in [0.5, 6) must use 0.5x");

                eng.release_all();
                dc.SetTarget(None::<&ID2D1Image>);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(target_os = "windows")]
pub use win_engine::CustomBgEngine;

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_bg_config_serde_defaults_and_sanitization() {
        let cfg: CustomBgConfig = serde_json::from_str("{}").expect("empty json must deserialize");
        assert_eq!(cfg.mode, CustomBgMode::Default);
        assert!(!cfg.is_active());
        assert!((cfg.dim - 0.38).abs() < 1e-4);
        assert_eq!(cfg.blur_dip, 0.0);

        let wild = CustomBgConfig {
            mode: CustomBgMode::CustomMedia,
            color_rgb: [12, 34, 56],
            media_path: "  C:\\wall\\bg.svg  ".to_string(),
            dim: f32::NAN,
            blur_dip: 999.0,
            ..Default::default()
        };
        let clean = wild.sanitized();
        assert_eq!(clean.media_path, "C:\\wall\\bg.svg");
        assert!((clean.dim - 0.38).abs() < 1e-4);
        assert_eq!(clean.blur_dip, 24.0);
        assert!(clean.is_active());
        assert_ne!(clean.fingerprint(), cfg.fingerprint());
    }

    #[test]
    fn media_kind_detection_covers_images_svgs_gifs_and_videos() {
        assert_eq!(detect_media_kind_from_path(""), CustomBgMediaKind::None);
        assert_eq!(
            detect_media_kind_from_path("wall.PNG"),
            CustomBgMediaKind::StaticImage
        );
        assert_eq!(
            detect_media_kind_from_path("loop.gif"),
            CustomBgMediaKind::AnimatedImage
        );
        assert_eq!(
            detect_media_kind_from_path("aurora.svg"),
            CustomBgMediaKind::StaticSvg
        );
        assert_eq!(
            detect_media_kind_from_path("bg.mp4"),
            CustomBgMediaKind::Video
        );
        assert_eq!(
            detect_media_kind_from_path("bg.webm"),
            CustomBgMediaKind::Video
        );
    }

    #[test]
    fn animated_svg_smil_and_css_keyframes_evaluate_distinct_frames() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 600">
          <defs>
            <linearGradient id="g1" x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stop-color="#ff2d55">
                <animate attributeName="stop-color" values="#ff2d55;#00d4ff;#ff2d55" dur="2s" repeatCount="indefinite"/>
              </stop>
              <stop offset="100%" stop-color="#1c1c28"/>
            </linearGradient>
          </defs>
          <style>
            @keyframes drift {
              0% { transform: translate(0, 0); opacity: 0.4; }
              50% { transform: translate(120, 60); opacity: 1.0; }
              100% { transform: translate(0, 0); opacity: 0.4; }
            }
            .orb { animation: drift 2s linear infinite; }
          </style>
          <rect width="800" height="600" fill="url(#g1)"/>
          <circle cx="100" cy="100" r="80" fill="#ff375f">
            <animate attributeName="cx" values="100;500;100" dur="2s" repeatCount="indefinite"/>
            <animateTransform attributeName="transform" type="scale" values="1;1.5;1" dur="2s" repeatCount="indefinite" additive="sum"/>
          </circle>
          <ellipse class="orb" cx="300" cy="300" rx="90" ry="60" fill="#5e5ce6"/>
          <path d="M 10 80 A 45 45 0 0 0 125 125 L 125 80 Z" fill="rgba(255,255,255,0.2)"/>
        </svg>
        "##;
        let doc = SvgDocument::parse(svg).expect("valid animated svg must parse");
        assert!(doc.has_animations, "SMIL + CSS animations must be detected");
        assert!(doc.gradients.contains_key("g1"));

        let f0 = doc.evaluate_at(0.0);
        let f1 = doc.evaluate_at(0.5);
        assert_eq!(f0.len(), 4);
        assert_eq!(f1.len(), 4);

        // Circle cx moved from 100 -> 300 at t=0.5s of 2s cycle (values="100;500;100")
        match (&f0[1].shape, &f1[1].shape) {
            (SvgShape::Circle { cx: cx0, .. }, SvgShape::Circle { cx: cx1, .. }) => {
                assert!((cx0 - 100.0).abs() < 1.0);
                assert!((cx1 - 300.0).abs() < 2.0, "expected cx~300, got {cx1}");
            }
            _ => panic!("expected circle command"),
        }
        // CSS @keyframes orb moved & brightened between t=0.0 and t=0.5
        assert!(
            (f1[2].transform.m31 - f0[2].transform.m31).abs() > 20.0,
            "CSS keyframes transform must animate"
        );
        assert!(
            f1[2].group_opacity > f0[2].group_opacity + 0.15,
            "CSS keyframes opacity must animate"
        );

        // Animated gradient stop color changed between t=0.0 and t=0.5
        let (_, _, _, s0) = doc.eval_gradient("g1", 0.0).unwrap();
        let (_, _, _, s1) = doc.eval_gradient("g1", 0.5).unwrap();
        assert!(
            (s0[0].1.r - s1[0].1.r).abs() > 0.2 || (s0[0].1.b - s1[0].1.b).abs() > 0.2,
            "gradient stop color must animate"
        );
    }

    #[test]
    fn malformed_svg_degrades_safely_without_panicking() {
        assert!(SvgDocument::parse("").is_none());
        assert!(SvgDocument::parse("<<<not xml at all>>>").is_none());
        let broken = "<svg viewBox='bad'><g><path d='M 10 10 A 0 0 0 01NaN Inf Z'/><rect width='-5' height='NaN'/>";
        if let Some(doc) = SvgDocument::parse(broken) {
            let cmds = doc.evaluate_at(0.25);
            assert!(cmds.len() <= 4);
        }
    }
}
