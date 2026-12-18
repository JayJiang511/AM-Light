//! Phase 4 Plan A native Direct2D 2D canvas custom lyrics engine (`lyrics_canvas`),
//! unified [`LyricsViewEngine`] switcher types, DirectWrite [`TextMeasureCache`],
//! optional `.amviz` shader backdrop bridge, and the built-in JS turntable showcase
//! plugin ([`SHOWCASE_CANVAS_PLUGIN_ID`]).
//!
//! Architecture & safety guarantees:
//! - **Double-buffered command list**: JS plugins execute through [`JsPluginHost::eval_canvas_frame`]
//!   under a strict `2 ms` wall-clock budget ([`CANVAS_FRAME_BUDGET`]) into `back`. `front` is
//!   swapped ONLY when execution finishes cleanly and deserializes into a valid command buffer;
//!   timeouts, exceptions, and malformed JSON reuse the previous `front` frame with zero blanking.
//! - **Zero unbalanced Direct2D state**: every `PushClip`, `BlurLayerBegin`, and local transform is
//!   tracked and forcibly unwound before returning from rendering, keeping
//!   `D2DRenderer::total_d2d_end_draw_errors() == 0` even for buggy plugins.
//! - **Lazy runtime**: zero QuickJS slots or GPU `AudioLinkGpu` contexts are allocated while the
//!   user stays on [`LyricsViewEngine::Builtin`].
//! - **Non-destructive Safe Mode**: [`LyricsViewEngine::effective_engine`] falls back to `Builtin`
//!   without mutating persisted `settings_v2.json`.

use crate::audio_viz::LiveVisualizerSnapshot;
use crate::d2d_renderer::{D2DRenderer, TextAlign};
use crate::lyrics::{LyricLine, ParsedLyrics};
use crate::plugins::discovery::is_reparse_point;
use crate::plugins::js_host::{JsPluginHost, MAX_PLUGIN_SCRIPT_BYTES};
use crate::plugins::secret_store::read_bounded_utf8_file;
use crate::plugins::viz_plugin::{discover_viz_plugins, VizPluginDescriptor};
use crate::plugins::{
    global_registry, safe_mode_policy, PluginCapability, PluginKind, PluginManifest,
    PluginRegistry, PluginRuntimeStatus, PluginSummary,
};
use crate::theme::{Color, RectF, Theme};
use crate::viz_audiolink_gpu::{AudioLinkBus, AudioLinkGpu, CustomVizRenderOutcome};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BORDER_MODE_SOFT, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1GaussianBlur, ID2D1CommandList, ID2D1Effect, ID2D1Image,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_UINT32,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_TEXT_METRICS,
};
use windows_numerics::{Matrix3x2, Vector2};

/// Built-in showcase native Direct2D 2D canvas lyrics plugin ID.
pub const SHOWCASE_CANVAS_PLUGIN_ID: &str = "showcase.vinyl-canvas";
/// Built-in showcase on-demand WebView2 lyrics plugin ID (shared with Plan B `lyrics_webview`).
pub const SHOWCASE_WEBVIEW_PLUGIN_ID: &str = "showcase.aurora-webview";
/// Strict per-frame JS evaluation budget for `lyrics_canvas` plugins (`2 ms`).
pub const CANVAS_FRAME_BUDGET: Duration = Duration::from_millis(2);
/// Hard cap on draw commands accepted from a single JS frame.
pub const MAX_CANVAS_COMMANDS_PER_FRAME: usize = 2048;
/// Hard cap on declarative hit regions accepted from a single JS frame.
pub const MAX_CANVAS_HIT_REGIONS: usize = 256;
/// Maximum LRU capacity of [`TextMeasureCache`].
pub const TEXT_MEASURE_CACHE_CAP: usize = 512;

const MAX_FORMAT_CACHE_CAP: usize = 32;
const WARMUP_EVAL_BUDGET: Duration = Duration::from_millis(250);
const ENGINE_LIST_CACHE_TTL: Duration = Duration::from_secs(2);
const VIZ_SCAN_TTL: Duration = Duration::from_secs(2);
const MAX_BLUR_NEST_DEPTH: usize = 4;
const MAX_CLIP_NEST_DEPTH: usize = 16;
const VISIBLE_LYRICS_BEFORE: usize = 2;
const VISIBLE_LYRICS_AFTER: usize = 6;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[inline]
fn finite_f64_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

#[inline]
fn sanitize_color(rgba: [f32; 4], alpha_mul: f32) -> Color {
    let am = finite_or(alpha_mul, 1.0).clamp(0.0, 1.0);
    Color {
        r: finite_or(rgba[0], 0.0).clamp(0.0, 1.0),
        g: finite_or(rgba[1], 0.0).clamp(0.0, 1.0),
        b: finite_or(rgba[2], 0.0).clamp(0.0, 1.0),
        a: (finite_or(rgba[3], 1.0).clamp(0.0, 1.0) * am).clamp(0.0, 1.0),
    }
}

#[inline]
fn default_one_f32() -> f32 {
    1.0
}

#[inline]
fn default_font_size() -> f32 {
    16.0
}

#[inline]
fn default_font_weight() -> u16 {
    400
}

#[inline]
fn default_align() -> String {
    "left".to_string()
}

// ============================================================================
// Unified Lyrics View Engine Selection & Discovery
// ============================================================================

/// Persisted selection for the full-screen Lyrics overlay rendering engine.
///
/// Missing fields in legacy `settings_v2.json` deserialize to [`LyricsViewEngine::Builtin`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LyricsViewEngine {
    #[default]
    Builtin,
    Canvas { plugin_id: String },
    WebView { plugin_id: String },
}

impl LyricsViewEngine {
    /// Returns the runtime engine after applying Safe Mode without mutating `self`.
    pub fn effective_engine(&self, safe_mode_bypass: bool) -> LyricsViewEngine {
        if safe_mode_bypass {
            LyricsViewEngine::Builtin
        } else {
            self.clone()
        }
    }

    #[inline]
    pub fn is_builtin(&self) -> bool {
        matches!(self, Self::Builtin)
    }

    #[inline]
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            Self::Builtin => None,
            Self::Canvas { plugin_id } | Self::WebView { plugin_id } => Some(plugin_id.as_str()),
        }
    }

    #[inline]
    pub const fn kind_label_zh(&self) -> &'static str {
        match self {
            Self::Builtin => "内置原生",
            Self::Canvas { .. } => "原生画布",
            Self::WebView { .. } => "WebView2",
        }
    }
}

/// Single selectable entry exposed by the unified "歌词视图引擎" switcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricsEngineOption {
    pub engine: LyricsViewEngine,
    pub label: String,
    pub subtitle: String,
    pub is_showcase: bool,
    pub enabled: bool,
}

impl LyricsEngineOption {
    /// Compact label tailored for the 286 DIP Lyrics `•••` context menu.
    pub fn menu_label(&self) -> String {
        if self.is_showcase {
            match &self.engine {
                LyricsViewEngine::Canvas { .. } => "黑胶动态舞台 · 画布示例".to_string(),
                LyricsViewEngine::WebView { .. } => "极光网页舞台 · 网页示例".to_string(),
                LyricsViewEngine::Builtin => self.label.clone(),
            }
        } else if self.engine.is_builtin() {
            self.label.clone()
        } else {
            format!("{} · {}", self.label, self.engine.kind_label_zh())
        }
    }
}

fn is_loadable_engine_plugin(p: &PluginSummary) -> bool {
    p.enabled
        && p.manifest.is_some()
        && !matches!(
            p.status,
            PluginRuntimeStatus::InvalidManifest { .. }
                | PluginRuntimeStatus::Tripped { .. }
                | PluginRuntimeStatus::BypassedSafeMode
        )
}

/// Builds the unified engine list from an already-fetched [`PluginSummary`] snapshot
/// (lock-free and safe to call on the Direct2D render thread).
pub fn list_available_engines_from_snapshot(
    plugins: &[PluginSummary],
    safe_mode_bypass: bool,
) -> Vec<LyricsEngineOption> {
    let mut out = Vec::with_capacity(3 + plugins.len().min(8));
    out.push(LyricsEngineOption {
        engine: LyricsViewEngine::Builtin,
        label: "内置原生".to_string(),
        subtitle: "AM-Light 原生逐字歌词".to_string(),
        is_showcase: false,
        enabled: true,
    });
    if safe_mode_bypass {
        return out;
    }

    out.push(LyricsEngineOption {
        engine: LyricsViewEngine::Canvas {
            plugin_id: SHOWCASE_CANVAS_PLUGIN_ID.to_string(),
        },
        label: "黑胶动态舞台 (原生画布)".to_string(),
        subtitle: "示例 · Direct2D 2D 画布".to_string(),
        is_showcase: true,
        enabled: true,
    });
    out.push(LyricsEngineOption {
        engine: LyricsViewEngine::WebView {
            plugin_id: SHOWCASE_WEBVIEW_PLUGIN_ID.to_string(),
        },
        label: "极光网页舞台 (WebView2)".to_string(),
        subtitle: "示例 · 按需系统 WebView2".to_string(),
        is_showcase: true,
        enabled: true,
    });

    for p in plugins {
        if !is_loadable_engine_plugin(p) {
            continue;
        }
        if p.id == SHOWCASE_CANVAS_PLUGIN_ID || p.id == SHOWCASE_WEBVIEW_PLUGIN_ID {
            continue;
        }
        let is_canvas = p.kind == PluginKind::LyricsCanvas
            || p.capabilities.contains(&PluginCapability::LyricsCanvas);
        let is_webview = p.kind == PluginKind::LyricsWebView
            || p.capabilities.contains(&PluginCapability::LyricsWebView);
        let display_name = if p.name.trim().is_empty() {
            p.id.clone()
        } else {
            p.name.trim().to_string()
        };
        if is_canvas {
            out.push(LyricsEngineOption {
                engine: LyricsViewEngine::Canvas {
                    plugin_id: p.id.clone(),
                },
                label: display_name.clone(),
                subtitle: "插件 · 原生画布".to_string(),
                is_showcase: false,
                enabled: true,
            });
        }
        if is_webview {
            out.push(LyricsEngineOption {
                engine: LyricsViewEngine::WebView {
                    plugin_id: p.id.clone(),
                },
                label: display_name,
                subtitle: "插件 · WebView2".to_string(),
                is_showcase: false,
                enabled: true,
            });
        }
    }
    out
}

/// Lists available engines against a specific [`PluginRegistry`] (used in isolated tests).
pub fn list_available_engines_for_registry(
    registry: &PluginRegistry,
    safe_mode_bypass: bool,
) -> Vec<LyricsEngineOption> {
    if safe_mode_bypass {
        return list_available_engines_from_snapshot(&[], true);
    }
    let snapshot = registry.list();
    list_available_engines_from_snapshot(&snapshot, false)
}

struct CachedEngineList {
    safe_mode: bool,
    fetched_at: Instant,
    options: Vec<LyricsEngineOption>,
}

static ENGINE_LIST_CACHE: Lazy<Mutex<Option<CachedEngineList>>> = Lazy::new(|| Mutex::new(None));

/// Clears the short-lived cached snapshot backing [`list_available_engines`].
pub fn invalidate_engine_list_cache() {
    if let Ok(mut g) = ENGINE_LIST_CACHE.lock() {
        *g = None;
    }
}

/// Returns a fast cached snapshot of available lyrics view engines (`Builtin`, the 2 showcase
/// examples when not in Safe Mode, plus discovered enabled `lyrics_canvas` / `lyrics_webview`
/// plugins from [`global_registry`]).
pub fn list_available_engines() -> Vec<LyricsEngineOption> {
    let safe_mode = safe_mode_policy().bypass_third_party_plugins;
    if let Ok(g) = ENGINE_LIST_CACHE.lock() {
        if let Some(ref cached) = *g {
            if cached.safe_mode == safe_mode && cached.fetched_at.elapsed() < ENGINE_LIST_CACHE_TTL
            {
                return cached.options.clone();
            }
        }
    }
    let options = if safe_mode || crate::paths::is_test_sandbox() {
        list_available_engines_from_snapshot(&[], safe_mode)
    } else {
        list_available_engines_for_registry(global_registry(), false)
    };
    if let Ok(mut g) = ENGINE_LIST_CACHE.lock() {
        *g = Some(CachedEngineList {
            safe_mode,
            fetched_at: Instant::now(),
            options: options.clone(),
        });
    }
    options
}

/// Resolves a user-facing label for `engine` from `options` (falling back to the plugin ID).
pub fn display_label_for_engine(
    engine: &LyricsViewEngine,
    options: &[LyricsEngineOption],
) -> String {
    if let Some(opt) = options.iter().find(|o| &o.engine == engine) {
        return opt.label.clone();
    }
    match engine {
        LyricsViewEngine::Builtin => "内置原生".to_string(),
        LyricsViewEngine::Canvas { plugin_id } => format!("{plugin_id} (原生画布)"),
        LyricsViewEngine::WebView { plugin_id } => format!("{plugin_id} (WebView2)"),
    }
}

// ============================================================================
// WebView2 Integration Seam Hook (wired to Plan B `LyricsWebViewHost` on merge)
// ============================================================================

/// Read-only context handed to [`on_render_webview_stage`] when [`LyricsViewEngine::WebView`] is active.
pub struct WebViewStageRenderContext<'a> {
    pub rect: RectF,
    pub plugin_id: &'a str,
    pub title: &'a str,
    pub artist: &'a str,
    pub is_playing: bool,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub glass_off: bool,
    /// `true` once the live `WebView2` controller is mounted (`WebViewMountState::Mounted`).
    pub is_mounted: bool,
    /// Optional status subtitle shown while the `WebView2` controller is mounting.
    pub status_message: Option<&'a str>,
}

/// Outcome returned by [`on_render_webview_stage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebViewStageOutcome {
    Rendered,
    PlaceholderShown,
    FallbackToBuiltin,
}

/// Integration seam for Phase 4 Plan B (`lyrics_webview::LyricsWebViewHost`).
///
/// Before `p4-webview` is wired into `render_loop.rs`, draws a restrained dark stage card
/// informing the user that the WebView2 lyrics stage is awaiting runtime attachment so the
/// unified switcher and bottom Liquid Glass control bar remain fully responsive.
pub fn on_render_webview_stage(
    r: &mut D2DRenderer,
    ctx: &WebViewStageRenderContext<'_>,
) -> WebViewStageOutcome {
    let rect = ctx.rect;
    r.fill_linear_gradient_rect(
        rect,
        0.0,
        rect.x,
        rect.y,
        rect.x,
        rect.bottom(),
        Color {
            r: 0.055,
            g: 0.075,
            b: 0.135,
            a: 1.0,
        },
        Color {
            r: 0.085,
            g: 0.125,
            b: 0.185,
            a: 1.0,
        },
    );
    r.fill_radial_glow(
        rect.x + rect.w * 0.34,
        rect.bottom() - 36.0,
        240.0,
        150.0,
        Color {
            r: 0.22,
            g: 0.56,
            b: 0.88,
            a: 0.34,
        },
        Color {
            r: 0.22,
            g: 0.56,
            b: 0.88,
            a: 0.0,
        },
    );
    r.fill_radial_glow(
        rect.x + rect.w * 0.68,
        rect.bottom() - 32.0,
        220.0,
        140.0,
        Color {
            r: 0.48,
            g: 0.32,
            b: 0.82,
            a: 0.30,
        },
        Color {
            r: 0.48,
            g: 0.32,
            b: 0.82,
            a: 0.0,
        },
    );

    if ctx.is_mounted {
        return WebViewStageOutcome::Rendered;
    }

    let card_w = (rect.w - 80.0).clamp(280.0, 460.0);
    let card_h = 136.0f32;
    let card = RectF::new(
        rect.center_x() - card_w * 0.5,
        rect.center_y() - card_h * 0.5 - 24.0,
        card_w,
        card_h,
    );
    r.fill_rounded_rect(card, 18.0, Color::rgba(22, 26, 36, 0.72));
    r.stroke_rounded_rect(card, 18.0, Color::rgba(255, 255, 255, 0.14), 1.0);
    let heading = ctx.status_message.unwrap_or("正在启动 WebView2 歌词舞台…");
    r.draw_text(
        heading,
        RectF::new(card.x + 20.0, card.y + 24.0, card.w - 40.0, 26.0),
        16.0,
        600,
        Theme::TEXT_PRIMARY,
        TextAlign::Center,
        true,
        false,
    );
    let sub = format!("目标插件：{}", ctx.plugin_id);
    r.draw_text(
        &sub,
        RectF::new(card.x + 20.0, card.y + 56.0, card.w - 40.0, 20.0),
        12.4,
        400,
        Color::rgba(255, 255, 255, 0.72),
        TextAlign::Center,
        true,
        false,
    );
    r.draw_text(
        "可在底部「•••」菜单或「设置 → 歌词」切换回内置原生歌词页",
        RectF::new(card.x + 20.0, card.y + 84.0, card.w - 40.0, 20.0),
        11.8,
        400,
        Color::rgba(255, 255, 255, 0.52),
        TextAlign::Center,
        true,
        false,
    );
    WebViewStageOutcome::PlaceholderShown
}

// ============================================================================
// DirectWrite `measureText` LRU Cache (512 entries)
// ============================================================================

/// Cache key for [`TextMeasureCache`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextMeasureKey {
    pub text_hash: u64,
    pub font_size_bits: u32,
    pub font_weight: u16,
    pub max_width_bits: u32,
    pub font_family: String,
}

impl TextMeasureKey {
    pub fn new(
        text: &str,
        font_size: f32,
        font_weight: u16,
        max_width: f32,
        font_family: &str,
    ) -> Self {
        let size = finite_or(font_size, 16.0).clamp(6.0, 200.0);
        let max_w = finite_or(max_width, 4096.0).clamp(1.0, 16_384.0);
        // Mix text length alongside FNV-1a to reduce collision probability further.
        let mut h = fnv1a_bytes(text.as_bytes());
        h ^= text.len() as u64;
        h = h.wrapping_mul(FNV_PRIME);
        Self {
            text_hash: h,
            font_size_bits: size.to_bits(),
            font_weight: font_weight.clamp(100, 950),
            max_width_bits: max_w.to_bits(),
            font_family: font_family.trim().to_string(),
        }
    }
}

/// Measured DirectWrite text bounds in DIPs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub line_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FormatCacheKey {
    font_family: String,
    font_size_bits: u32,
    font_weight: u16,
}

/// Bounded LRU cache of DirectWrite text layout measurements (default capacity `512`).
pub struct TextMeasureCache {
    cap: usize,
    entries: HashMap<TextMeasureKey, (TextMetrics, u64)>,
    stamp: u64,
    hits: u64,
    misses: u64,
    dwrite: Option<IDWriteFactory>,
    dwrite_failed: bool,
    formats: HashMap<FormatCacheKey, IDWriteTextFormat>,
}

impl Default for TextMeasureCache {
    fn default() -> Self {
        Self::new(TEXT_MEASURE_CACHE_CAP)
    }
}

impl TextMeasureCache {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: HashMap::with_capacity(cap.min(64)),
            stamp: 0,
            hits: 0,
            misses: 0,
            dwrite: None,
            dwrite_failed: false,
            formats: HashMap::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.cap
    }

    #[inline]
    pub fn hits(&self) -> u64 {
        self.hits
    }

    #[inline]
    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.stamp = 0;
        self.hits = 0;
        self.misses = 0;
    }

    /// Returns whether `key` is currently resident without modifying LRU recency.
    pub fn contains_key(&self, key: &TextMeasureKey) -> bool {
        self.entries.contains_key(key)
    }

    #[inline]
    fn next_stamp(&mut self) -> u64 {
        self.stamp = self.stamp.wrapping_add(1).max(1);
        self.stamp
    }

    fn insert_lru(&mut self, key: TextMeasureKey, metrics: TextMetrics) {
        if !self.entries.contains_key(&key) && self.entries.len() >= self.cap {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, s))| *s)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        let s = self.next_stamp();
        self.entries.insert(key, (metrics, s));
    }

    /// Looks up `key` or computes its metrics via `compute` on a miss, updating LRU recency.
    pub fn get_or_measure_with<F>(&mut self, key: TextMeasureKey, compute: F) -> TextMetrics
    where
        F: FnOnce() -> TextMetrics,
    {
        if self.entries.contains_key(&key) {
            let s = self.next_stamp();
            if let Some(slot) = self.entries.get_mut(&key) {
                slot.1 = s;
                self.hits = self.hits.saturating_add(1);
                return slot.0;
            }
        }
        self.misses = self.misses.saturating_add(1);
        let metrics = compute();
        self.insert_lru(key, metrics);
        metrics
    }

    fn ensure_format(&mut self, font_family: &str, size: f32, weight: u16) -> Option<IDWriteTextFormat> {
        let fam = if font_family.is_empty() {
            "Segoe UI"
        } else {
            font_family
        };
        let fkey = FormatCacheKey {
            font_family: fam.to_string(),
            font_size_bits: size.to_bits(),
            font_weight: weight,
        };
        if let Some(fmt) = self.formats.get(&fkey) {
            return Some(fmt.clone());
        }
        if self.dwrite.is_none() && !self.dwrite_failed {
            match unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) } {
                Ok(factory) => self.dwrite = Some(factory),
                Err(_) => self.dwrite_failed = true,
            }
        }
        let factory = self.dwrite.as_ref()?;
        let fam_w: Vec<u16> = fam.encode_utf16().chain(std::iter::once(0)).collect();
        let fmt = unsafe {
            factory
                .CreateTextFormat(
                    PCWSTR(fam_w.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )
                .ok()?
        };
        if self.formats.len() >= MAX_FORMAT_CACHE_CAP {
            self.formats.clear();
        }
        self.formats.insert(fkey, fmt.clone());
        Some(fmt)
    }

    fn measure_directwrite(
        &mut self,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
        font_family: &str,
    ) -> TextMetrics {
        if let Some(fmt) = self.ensure_format(font_family, size, weight) {
            if let Some(factory) = self.dwrite.as_ref() {
                let utf16: Vec<u16> = text.encode_utf16().collect();
                if let Ok(layout) =
                    unsafe { factory.CreateTextLayout(&utf16, &fmt, max_width, 16_384.0) }
                {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    if unsafe { layout.GetMetrics(&mut m) }.is_ok() {
                        return TextMetrics {
                            width: m
                                .widthIncludingTrailingWhitespace
                                .max(m.width)
                                .clamp(0.0, max_width),
                            height: m.height.max(size),
                            line_count: m.lineCount.max(1),
                        };
                    }
                }
            }
        }
        // Conservative proportional fallback if DirectWrite is unavailable.
        let mut units = 0.0f32;
        for ch in text.chars() {
            units += if ch.is_ascii() { 0.56 } else { 1.0 };
        }
        let raw_w = (units * size).max(0.0);
        let lines = (raw_w / max_width.max(1.0)).ceil().max(1.0) as u32;
        TextMetrics {
            width: raw_w.min(max_width),
            height: (lines as f32) * size * 1.28,
            line_count: lines,
        }
    }

    /// Measures `text` via DirectWrite (or proportional fallback) backed by the 512-entry LRU cache.
    pub fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        font_weight: u16,
        max_width: f32,
        font_family: &str,
    ) -> TextMetrics {
        let size = finite_or(font_size, 16.0).clamp(6.0, 200.0);
        if text.is_empty() {
            return TextMetrics {
                width: 0.0,
                height: size * 1.2,
                line_count: 1,
            };
        }
        let max_w = finite_or(max_width, 4096.0).clamp(1.0, 16_384.0);
        let weight = font_weight.clamp(100, 950);
        let key = TextMeasureKey::new(text, size, weight, max_w, font_family);
        if self.entries.contains_key(&key) {
            let s = self.next_stamp();
            if let Some(slot) = self.entries.get_mut(&key) {
                slot.1 = s;
                self.hits = self.hits.saturating_add(1);
                return slot.0;
            }
        }
        self.misses = self.misses.saturating_add(1);
        let metrics = self.measure_directwrite(text, size, weight, max_w, key.font_family.as_str());
        self.insert_lru(key, metrics);
        metrics
    }
}

// ============================================================================
// Double-Buffered 2D Draw-Command & Interaction DTOs
// ============================================================================

/// Draw command emitted by a `lyrics_canvas` JS plugin and executed on Direct2D.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum CanvasDrawCmd {
    Clear {
        color: [f32; 4],
    },
    DrawSquircle {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        radius: f32,
        #[serde(default)]
        fill: Option<[f32; 4]>,
        #[serde(default)]
        stroke: Option<[f32; 4]>,
        #[serde(default = "default_one_f32", alias = "strokeWidth")]
        stroke_width: f32,
        #[serde(default, alias = "rotationDeg")]
        rotation_deg: f32,
        #[serde(default = "default_one_f32")]
        scale: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
    },
    DrawCircle {
        cx: f32,
        cy: f32,
        r: f32,
        #[serde(default)]
        fill: Option<[f32; 4]>,
        #[serde(default)]
        stroke: Option<[f32; 4]>,
        #[serde(default = "default_one_f32", alias = "strokeWidth")]
        stroke_width: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
    },
    DrawLine {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: [f32; 4],
        #[serde(default = "default_one_f32")]
        width: f32,
    },
    DrawCover {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        radius: f32,
        #[serde(default, alias = "rotationDeg")]
        rotation_deg: f32,
        #[serde(default = "default_one_f32")]
        scale: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
        #[serde(default)]
        circle: bool,
    },
    DrawText {
        text: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default = "default_font_size")]
        size: f32,
        #[serde(default = "default_font_weight")]
        weight: u16,
        color: [f32; 4],
        #[serde(default = "default_align")]
        align: String,
        #[serde(default, alias = "rotationDeg")]
        rotation_deg: f32,
        #[serde(default = "default_one_f32")]
        scale: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
        #[serde(default, alias = "glowColor")]
        glow_color: Option<[f32; 4]>,
        #[serde(default, alias = "glowRadius")]
        glow_radius: f32,
    },
    DrawSyllableRun {
        text: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default = "default_font_size")]
        size: f32,
        #[serde(default = "default_font_weight")]
        weight: u16,
        #[serde(alias = "baseColor")]
        base_color: [f32; 4],
        #[serde(alias = "activeColor")]
        active_color: [f32; 4],
        #[serde(default)]
        progress: f32,
        #[serde(default, alias = "rotationDeg")]
        rotation_deg: f32,
        #[serde(default = "default_one_f32")]
        scale: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
        #[serde(default, alias = "glowColor")]
        glow_color: Option<[f32; 4]>,
        #[serde(default, alias = "glowRadius")]
        glow_radius: f32,
    },
    BlurLayerBegin {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        radius: f32,
        #[serde(default = "default_one_f32")]
        alpha: f32,
    },
    BlurLayerEnd,
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    PopClip,
    GradientRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        radius: f32,
        #[serde(alias = "topColor")]
        top_color: [f32; 4],
        #[serde(alias = "bottomColor")]
        bottom_color: [f32; 4],
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CanvasActionWire {
    Seek { sec: f64 },
    TogglePlay,
    Next,
    Prev,
    Custom { id: String },
}

/// Interactive action dispatched by a `lyrics_canvas` declarative hit region or `onPointer`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "CanvasActionWire", into = "CanvasActionWire")]
pub enum CanvasAction {
    SeekSec(f64),
    TogglePlay,
    Next,
    Prev,
    Custom(String),
}

impl From<CanvasActionWire> for CanvasAction {
    fn from(w: CanvasActionWire) -> Self {
        match w {
            CanvasActionWire::Seek { sec } => Self::SeekSec(finite_f64_or(sec, 0.0).max(0.0)),
            CanvasActionWire::TogglePlay => Self::TogglePlay,
            CanvasActionWire::Next => Self::Next,
            CanvasActionWire::Prev => Self::Prev,
            CanvasActionWire::Custom { id } => Self::Custom(id),
        }
    }
}

impl From<CanvasAction> for CanvasActionWire {
    fn from(a: CanvasAction) -> Self {
        match a {
            CanvasAction::SeekSec(sec) => Self::Seek {
                sec: finite_f64_or(sec, 0.0).max(0.0),
            },
            CanvasAction::TogglePlay => Self::TogglePlay,
            CanvasAction::Next => Self::Next,
            CanvasAction::Prev => Self::Prev,
            CanvasAction::Custom(id) => Self::Custom { id },
        }
    }
}

/// Declarative zero-latency hit region emitted alongside a frame's draw commands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanvasHitRegion {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: CanvasAction,
}

impl CanvasHitRegion {
    #[inline]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        let x = finite_or(self.x, f32::NAN);
        let y = finite_or(self.y, f32::NAN);
        let w = finite_or(self.w, 0.0);
        let h = finite_or(self.h, 0.0);
        w > 0.0 && h > 0.0 && px >= x && px <= x + w && py >= y && py <= y + h
    }
}

/// Pointer event forwarded from `AppUi` to [`LyricsCanvasHost`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasPointerEvent {
    Hover { x: f32, y: f32 },
    Wheel { x: f32, y: f32, delta_y: f32 },
    Click { x: f32, y: f32 },
}

/// Single double-buffered frame of 2D canvas draw commands and hit regions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasFrameBuffer {
    pub commands: Vec<CanvasDrawCmd>,
    pub background_viz_id: Option<String>,
    pub hit_regions: Vec<CanvasHitRegion>,
    pub frame_seq: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawCanvasFramePayload {
    Object {
        #[serde(default, alias = "cmds")]
        commands: Vec<CanvasDrawCmd>,
        #[serde(default, alias = "backgroundVizId")]
        background_viz_id: Option<String>,
        #[serde(default, alias = "hitRegions")]
        hit_regions: Vec<CanvasHitRegion>,
    },
    Array(Vec<CanvasDrawCmd>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawPointerResponse {
    Wrapped { action: Option<CanvasAction> },
    Direct(CanvasAction),
    Null,
}

fn parse_frame_payload_into(
    raw_json: &str,
    dst: &mut CanvasFrameBuffer,
    next_seq: u64,
) -> Result<(), String> {
    let parsed: RawCanvasFramePayload =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid canvas frame JSON: {e}"))?;
    dst.commands.clear();
    dst.hit_regions.clear();
    dst.background_viz_id = None;
    match parsed {
        RawCanvasFramePayload::Object {
            commands,
            background_viz_id,
            hit_regions,
        } => {
            dst.commands = commands;
            if dst.commands.len() > MAX_CANVAS_COMMANDS_PER_FRAME {
                dst.commands.truncate(MAX_CANVAS_COMMANDS_PER_FRAME);
            }
            dst.background_viz_id = background_viz_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s.len() <= 128);
            dst.hit_regions = hit_regions
                .into_iter()
                .filter(|hr| {
                    hr.x.is_finite()
                        && hr.y.is_finite()
                        && hr.w.is_finite()
                        && hr.h.is_finite()
                        && hr.w > 0.0
                        && hr.h > 0.0
                })
                .take(MAX_CANVAS_HIT_REGIONS)
                .collect();
        }
        RawCanvasFramePayload::Array(mut commands) => {
            if commands.len() > MAX_CANVAS_COMMANDS_PER_FRAME {
                commands.truncate(MAX_CANVAS_COMMANDS_PER_FRAME);
            }
            dst.commands = commands;
        }
    }
    dst.frame_seq = next_seq;
    Ok(())
}

/// Snapshot of live playback, audio, and lyrics state passed to `renderCanvas(state)`.
pub struct CanvasStageInput<'a> {
    pub width: f32,
    pub height: f32,
    pub dt_sec: f32,
    pub pos_sec: f64,
    pub duration_sec: f64,
    pub is_playing: bool,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub has_cover: bool,
    pub lyrics: Option<&'a ParsedLyrics>,
    pub lyrics_loading: bool,
    pub show_translation: bool,
    pub palette: &'a [Color],
    pub accent: Color,
    pub viz: &'a LiveVisualizerSnapshot,
    pub reduce_motion: bool,
}

// ============================================================================
// Direct2D Command Execution & State-Balance Guard
// ============================================================================

/// Cached `CLSID_D2D1GaussianBlur` effect bound to a specific `ID2D1DeviceContext` instance.
#[derive(Default)]
pub struct CachedBlurEffect {
    dc_ptr: usize,
    effect: Option<ID2D1Effect>,
}

impl CachedBlurEffect {
    pub fn release(&mut self) {
        self.effect = None;
        self.dc_ptr = 0;
    }

    fn get_or_create(&mut self, dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext) -> Option<ID2D1Effect> {
        let ptr = dc.as_raw() as usize;
        if self.dc_ptr != ptr {
            self.effect = None;
            self.dc_ptr = ptr;
        }
        if self.effect.is_none() {
            self.effect = unsafe { dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok() };
        }
        self.effect.clone()
    }
}

enum BlurLayerEntry {
    CommandList {
        prev_target: ID2D1Image,
        cmd_list: ID2D1CommandList,
        saved_xf: Matrix3x2,
        bounds: RectF,
        radius: f32,
        alpha: f32,
        clip_depth_at_begin: usize,
    },
    OpacityLayer {
        pushed: bool,
        clip_depth_at_begin: usize,
        fallback_radius: f32,
    },
}

impl BlurLayerEntry {
    fn clip_depth_at_begin(&self) -> usize {
        match self {
            Self::CommandList {
                clip_depth_at_begin,
                ..
            }
            | Self::OpacityLayer {
                clip_depth_at_begin,
                ..
            } => *clip_depth_at_begin,
        }
    }
}

#[inline]
fn mul_mat3x2(a: &Matrix3x2, b: &Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: a.M11 * b.M11 + a.M12 * b.M21,
        M12: a.M11 * b.M12 + a.M12 * b.M22,
        M21: a.M21 * b.M11 + a.M22 * b.M21,
        M22: a.M21 * b.M12 + a.M22 * b.M22,
        M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
        M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
    }
}

fn with_local_transform<F>(
    r: &mut D2DRenderer,
    cx: f32,
    cy: f32,
    rotation_deg: f32,
    scale: f32,
    f: F,
) where
    F: FnOnce(&mut D2DRenderer),
{
    let rot = finite_or(rotation_deg, 0.0);
    let sc = finite_or(scale, 1.0).clamp(0.01, 16.0);
    if rot.abs() <= 1e-3 && (sc - 1.0).abs() <= 1e-4 {
        f(r);
        return;
    }
    let rad = rot.to_radians();
    let ca = sc * rad.cos();
    let sa = sc * rad.sin();
    let local = Matrix3x2 {
        M11: ca,
        M12: sa,
        M21: -sa,
        M22: ca,
        M31: cx - (cx * ca - cy * sa),
        M32: cy - (cx * sa + cy * ca),
    };
    let mut saved = Matrix3x2::identity();
    unsafe {
        let dc = r.d2d_dc();
        dc.GetTransform(&mut saved);
        let composed = mul_mat3x2(&local, &saved);
        dc.SetTransform(&composed);
    }
    f(r);
    unsafe {
        r.d2d_dc().SetTransform(&saved);
    }
}

#[inline]
fn parse_align(align: &str) -> TextAlign {
    match align.trim().to_ascii_lowercase().as_str() {
        "center" | "middle" => TextAlign::Center,
        "right" | "end" => TextAlign::Right,
        _ => TextAlign::Left,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_with_optional_glow(
    r: &mut D2DRenderer,
    text: &str,
    rect: RectF,
    size: f32,
    weight: u16,
    color: Color,
    align: TextAlign,
    glow_color: Option<[f32; 4]>,
    glow_radius: f32,
    alpha_mul: f32,
) {
    if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || color.a <= 0.001 {
        return;
    }
    if let Some(gc_raw) = glow_color {
        let gr = finite_or(glow_radius, 0.0).clamp(0.0, 28.0);
        if gr > 0.35 {
            let gc = sanitize_color(gc_raw, alpha_mul);
            if gc.a > 0.005 {
                let d1 = (gr * 0.28).max(0.8);
                let d2 = (gr * 0.58).max(1.8);
                let outer_a = (gc.a * 0.14).clamp(0.0, 0.35);
                let inner_a = (gc.a * 0.24).clamp(0.0, 0.50);
                let outer = Color { a: outer_a, ..gc };
                let inner = Color { a: inner_a, ..gc };
                for &(dx, dy) in &[
                    (-d2, 0.0),
                    (d2, 0.0),
                    (0.0, -d2),
                    (0.0, d2),
                    (-d1, -d1),
                    (d1, d1),
                    (-d1, d1),
                    (d1, -d1),
                ] {
                    let c = if dx != 0.0 && dy != 0.0 { inner } else { outer };
                    r.draw_lyrics_text(
                        text,
                        RectF::new(rect.x + dx, rect.y + dy, rect.w, rect.h),
                        size,
                        weight,
                        c,
                        align,
                        false,
                        false,
                    );
                }
            }
        }
    }
    r.draw_lyrics_text(text, rect, size, weight, color, align, false, false);
}

fn end_blur_layer(
    r: &mut D2DRenderer,
    entry: BlurLayerEntry,
    clip_depth: &mut usize,
    blur_cache: &mut CachedBlurEffect,
) {
    let target_clip = entry.clip_depth_at_begin();
    while *clip_depth > target_clip {
        r.pop_clip();
        *clip_depth -= 1;
    }
    match entry {
        BlurLayerEntry::OpacityLayer { pushed, .. } => {
            if pushed {
                r.pop_layer();
            }
        }
        BlurLayerEntry::CommandList {
            prev_target,
            cmd_list,
            saved_xf,
            bounds,
            radius,
            alpha,
            ..
        } => {
            let dc = r.d2d_dc().clone();
            unsafe {
                dc.SetTransform(&saved_xf);
                dc.SetTarget(&prev_target);
                let _ = cmd_list.Close();
            }
            if alpha <= 0.002 || bounds.w <= 0.5 || bounds.h <= 0.5 {
                return;
            }
            let sigma = radius.clamp(0.0, 48.0);
            let pushed_op = if alpha < 0.995 {
                r.push_opacity_layer(bounds, alpha)
            } else {
                false
            };
            r.push_clip(bounds);
            let mut drew_blurred = false;
            if sigma > 0.25 {
                if let Some(effect) = blur_cache.get_or_create(&dc) {
                    unsafe {
                        effect.SetInput(0, &cmd_list, true);
                        let _ = effect.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                            D2D1_PROPERTY_TYPE_FLOAT,
                            &sigma.to_le_bytes(),
                        );
                        let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
                        let _ = effect.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                            D2D1_PROPERTY_TYPE_UINT32,
                            &opt.to_le_bytes(),
                        );
                        let border = D2D1_BORDER_MODE_SOFT.0 as u32;
                        let _ = effect.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                            D2D1_PROPERTY_TYPE_UINT32,
                            &border.to_le_bytes(),
                        );
                        if let Ok(out_img) = effect.GetOutput() {
                            dc.DrawImage(
                                &out_img,
                                Some(&Vector2 { X: 0.0, Y: 0.0 }),
                                None,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                D2D1_COMPOSITE_MODE_SOURCE_OVER,
                            );
                            drew_blurred = true;
                        }
                        // Detach the transient command list so the cached effect never retains it.
                        effect.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            }
            if !drew_blurred {
                let src_rc = D2D_RECT_F {
                    left: bounds.x,
                    top: bounds.y,
                    right: bounds.right(),
                    bottom: bounds.bottom(),
                };
                unsafe {
                    dc.DrawImage(
                        &cmd_list,
                        Some(&Vector2 {
                            X: bounds.x,
                            Y: bounds.y,
                        }),
                        Some(&src_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                }
            }
            r.pop_clip();
            if pushed_op {
                r.pop_layer();
            }
        }
    }
}

fn is_full_frame_without_dirty_clip(r: &D2DRenderer) -> bool {
    let rects = r.last_redraw_rects_px();
    if rects.is_empty() {
        return true;
    }
    if rects.len() == 1 {
        let s = r.dpi_scale.max(1.0);
        let w_px = (r.logical_width() * s).round() as i32;
        let h_px = (r.logical_height() * s).round() as i32;
        let rc = rects[0];
        return rc.left <= 0 && rc.top <= 0 && rc.right >= w_px && rc.bottom >= h_px;
    }
    false
}

/// Executes a single [`CanvasFrameBuffer`] directly onto `r`'s active Direct2D target,
/// translating plugin coordinates by `(stage.x, stage.y)` and guaranteeing that every clip,
/// blur layer, and transform is balanced before returning.
pub fn render_canvas_buffer(
    r: &mut D2DRenderer,
    buf: &CanvasFrameBuffer,
    stage: RectF,
    artwork_key: Option<&str>,
    blur_cache: &mut CachedBlurEffect,
) {
    if stage.w <= 1.0 || stage.h <= 1.0 {
        return;
    }
    let ox = stage.x;
    let oy = stage.y;
    let can_use_cmd_list =
        !r.is_in_lyrics_transition_sheet() && is_full_frame_without_dirty_clip(r);

    let mut root_xf = Matrix3x2::identity();
    unsafe {
        r.d2d_dc().GetTransform(&mut root_xf);
    }

    let mut clip_depth: usize = 0;
    let mut blur_stack: Vec<BlurLayerEntry> = Vec::new();

    for cmd in buf.commands.iter().take(MAX_CANVAS_COMMANDS_PER_FRAME) {
        match cmd {
            CanvasDrawCmd::Clear { color } => {
                let c = sanitize_color(*color, 1.0);
                r.fill_rect(stage, c);
            }
            CanvasDrawCmd::GradientRect {
                x,
                y,
                w,
                h,
                radius,
                top_color,
                bottom_color,
            } => {
                let rect = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0),
                    finite_or(*h, 0.0),
                );
                if rect.w > 0.0 && rect.h > 0.0 {
                    let rad = finite_or(*radius, 0.0).max(0.0);
                    r.fill_linear_gradient_rect(
                        rect,
                        rad,
                        rect.x,
                        rect.y,
                        rect.x,
                        rect.bottom(),
                        sanitize_color(*top_color, 1.0),
                        sanitize_color(*bottom_color, 1.0),
                    );
                }
            }
            CanvasDrawCmd::DrawSquircle {
                x,
                y,
                w,
                h,
                radius,
                fill,
                stroke,
                stroke_width,
                rotation_deg,
                scale,
                alpha,
            } => {
                let rect = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0),
                    finite_or(*h, 0.0),
                );
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                if rect.w <= 0.0 || rect.h <= 0.0 || a <= 0.001 {
                    continue;
                }
                let rad = finite_or(*radius, 0.0).max(0.0);
                let sw = finite_or(*stroke_width, 1.0).clamp(0.0, 64.0);
                with_local_transform(r, rect.center_x(), rect.center_y(), *rotation_deg, *scale, |r| {
                    if let Some(fc) = fill {
                        r.fill_rounded_rect(rect, rad, sanitize_color(*fc, a));
                    }
                    if let Some(sc) = stroke {
                        if sw > 0.05 {
                            r.stroke_rounded_rect(rect, rad, sanitize_color(*sc, a), sw);
                        }
                    }
                });
            }
            CanvasDrawCmd::DrawCircle {
                cx,
                cy,
                r: rad_raw,
                fill,
                stroke,
                stroke_width,
                alpha,
            } => {
                let rad = finite_or(*rad_raw, 0.0);
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                if rad <= 0.05 || a <= 0.001 {
                    continue;
                }
                let pcx = ox + finite_or(*cx, 0.0);
                let pcy = oy + finite_or(*cy, 0.0);
                let fallback_blur = blur_stack
                    .last()
                    .and_then(|e| match e {
                        BlurLayerEntry::OpacityLayer {
                            fallback_radius, ..
                        } if *fallback_radius > 0.5 => Some(*fallback_radius),
                        _ => None,
                    })
                    .unwrap_or(0.0);
                if let Some(fc) = fill {
                    let col = sanitize_color(*fc, a);
                    if fallback_blur > 0.5 {
                        let spread = rad + fallback_blur * 1.45;
                        r.fill_radial_glow(pcx, pcy, spread, spread, col, Color { a: 0.0, ..col });
                    } else {
                        r.fill_circle(pcx, pcy, rad, col);
                    }
                }
                if let Some(sc) = stroke {
                    let sw = finite_or(*stroke_width, 1.0).clamp(0.0, 64.0);
                    if sw > 0.05 {
                        r.stroke_circle(pcx, pcy, rad, sanitize_color(*sc, a), sw);
                    }
                }
            }
            CanvasDrawCmd::DrawLine {
                x1,
                y1,
                x2,
                y2,
                color,
                width,
            } => {
                let lw = finite_or(*width, 1.0).clamp(0.0, 64.0);
                let c = sanitize_color(*color, 1.0);
                if lw > 0.05 && c.a > 0.001 {
                    r.draw_line(
                        ox + finite_or(*x1, 0.0),
                        oy + finite_or(*y1, 0.0),
                        ox + finite_or(*x2, 0.0),
                        oy + finite_or(*y2, 0.0),
                        c,
                        lw,
                    );
                }
            }
            CanvasDrawCmd::DrawCover {
                x,
                y,
                w,
                h,
                radius,
                rotation_deg,
                scale,
                alpha,
                circle,
            } => {
                let rect = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0),
                    finite_or(*h, 0.0),
                );
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                if rect.w <= 1.0 || rect.h <= 1.0 || a <= 0.001 {
                    continue;
                }
                let rad = if *circle {
                    rect.w.min(rect.h) * 0.5
                } else {
                    finite_or(*radius, 0.0).clamp(0.0, rect.w.min(rect.h) * 0.5)
                };
                with_local_transform(r, rect.center_x(), rect.center_y(), *rotation_deg, *scale, |r| {
                    let drew = artwork_key
                        .map(|k| {
                            r.draw_rounded_artwork(k, true, rect, rad, a)
                                || r.draw_rounded_artwork(k, false, rect, rad, a)
                        })
                        .unwrap_or(false);
                    if !drew {
                        // Restrained stylized placeholder vinyl/label disc when no cover is cached.
                        r.fill_linear_gradient_rect(
                            rect,
                            rad,
                            rect.x,
                            rect.y,
                            rect.right(),
                            rect.bottom(),
                            Color::rgba(52, 56, 74, 0.92 * a),
                            Color::rgba(28, 30, 42, 0.96 * a),
                        );
                        r.stroke_rounded_rect(
                            rect,
                            rad,
                            Color::rgba(255, 255, 255, 0.18 * a),
                            1.0,
                        );
                    }
                });
            }
            CanvasDrawCmd::DrawText {
                text,
                x,
                y,
                w,
                h,
                size,
                weight,
                color,
                align,
                rotation_deg,
                scale,
                alpha,
                glow_color,
                glow_radius,
            } => {
                let rect = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0),
                    finite_or(*h, 0.0),
                );
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || a <= 0.001 {
                    continue;
                }
                let sz = finite_or(*size, 16.0).clamp(10.0, 120.0);
                let wt = (*weight).clamp(100, 950);
                let col = sanitize_color(*color, a);
                let al = parse_align(align);
                with_local_transform(r, rect.center_x(), rect.center_y(), *rotation_deg, *scale, |r| {
                    draw_text_with_optional_glow(
                        r,
                        text,
                        rect,
                        sz,
                        wt,
                        col,
                        al,
                        *glow_color,
                        *glow_radius,
                        a,
                    );
                });
            }
            CanvasDrawCmd::DrawSyllableRun {
                text,
                x,
                y,
                w,
                h,
                size,
                weight,
                base_color,
                active_color,
                progress,
                rotation_deg,
                scale,
                alpha,
                glow_color,
                glow_radius,
            } => {
                let rect = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0),
                    finite_or(*h, 0.0),
                );
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || a <= 0.001 {
                    continue;
                }
                let sz = finite_or(*size, 24.0).clamp(10.0, 120.0);
                let wt = (*weight).clamp(100, 950);
                let prog = finite_or(*progress, 0.0).clamp(0.0, 1.0);
                let base_col = sanitize_color(*base_color, a);
                let act_col = sanitize_color(*active_color, a);
                // Prevent premature DirectWrite ellipsis when font metrics vary slightly from estimate.
                let layout_w = rect
                    .w
                    .max((stage.right() - rect.x).max(rect.w).min(rect.w + 220.0));
                let layout_rect = RectF::new(rect.x, rect.y, layout_w, rect.h);
                with_local_transform(r, rect.center_x(), rect.center_y(), *rotation_deg, *scale, |r| {
                    r.draw_lyrics_text(
                        text,
                        layout_rect,
                        sz,
                        wt,
                        base_col,
                        TextAlign::Left,
                        false,
                        false,
                    );
                    if prog > 0.001 && act_col.a > 0.001 {
                        let pad = finite_or(*glow_radius, 0.0).clamp(0.0, 24.0);
                        let clip_w = (rect.w * prog).clamp(0.0, rect.w);
                        let clip_r = RectF::new(
                            rect.x - pad,
                            rect.y - pad,
                            clip_w + pad + if prog >= 0.999 { pad + (layout_w - rect.w) } else { 0.0 },
                            rect.h + pad * 2.0,
                        );
                        r.push_clip(clip_r);
                        draw_text_with_optional_glow(
                            r,
                            text,
                            layout_rect,
                            sz,
                            wt,
                            act_col,
                            TextAlign::Left,
                            *glow_color,
                            *glow_radius,
                            a,
                        );
                        r.pop_clip();
                    }
                });
            }
            CanvasDrawCmd::PushClip { x, y, w, h } => {
                if clip_depth < MAX_CLIP_NEST_DEPTH {
                    let rect = RectF::new(
                        ox + finite_or(*x, 0.0),
                        oy + finite_or(*y, 0.0),
                        finite_or(*w, 0.0).max(0.0),
                        finite_or(*h, 0.0).max(0.0),
                    );
                    r.push_clip(rect);
                    clip_depth += 1;
                }
            }
            CanvasDrawCmd::PopClip => {
                let floor = blur_stack.last().map_or(0, BlurLayerEntry::clip_depth_at_begin);
                if clip_depth > floor {
                    r.pop_clip();
                    clip_depth -= 1;
                }
            }
            CanvasDrawCmd::BlurLayerBegin {
                x,
                y,
                w,
                h,
                radius,
                alpha,
            } => {
                if blur_stack.len() >= MAX_BLUR_NEST_DEPTH {
                    blur_stack.push(BlurLayerEntry::OpacityLayer {
                        pushed: false,
                        clip_depth_at_begin: clip_depth,
                        fallback_radius: 0.0,
                    });
                    continue;
                }
                let bounds = RectF::new(
                    ox + finite_or(*x, 0.0),
                    oy + finite_or(*y, 0.0),
                    finite_or(*w, 0.0).max(0.0),
                    finite_or(*h, 0.0).max(0.0),
                );
                let rad = finite_or(*radius, 0.0).clamp(0.0, 48.0);
                let a = finite_or(*alpha, 1.0).clamp(0.0, 1.0);
                let mut used_cmd_list = false;
                if can_use_cmd_list
                    && blur_stack.is_empty()
                    && clip_depth == 0
                    && rad > 0.25
                    && bounds.w > 1.0
                    && bounds.h > 1.0
                {
                    let dc = r.d2d_dc().clone();
                    let prev_opt = unsafe { dc.GetTarget().ok() };
                    if let Some(prev_target) = prev_opt {
                        if let Ok(cmd_list) = unsafe { dc.CreateCommandList() } {
                            let mut saved_xf = Matrix3x2::identity();
                            unsafe {
                                dc.GetTransform(&mut saved_xf);
                                dc.SetTarget(&cmd_list);
                            }
                            blur_stack.push(BlurLayerEntry::CommandList {
                                prev_target,
                                cmd_list,
                                saved_xf,
                                bounds,
                                radius: rad,
                                alpha: a,
                                clip_depth_at_begin: clip_depth,
                            });
                            used_cmd_list = true;
                        }
                    }
                }
                if !used_cmd_list {
                    let pushed = if bounds.w > 0.5 && bounds.h > 0.5 {
                        r.push_opacity_layer(bounds, a)
                    } else {
                        false
                    };
                    blur_stack.push(BlurLayerEntry::OpacityLayer {
                        pushed,
                        clip_depth_at_begin: clip_depth,
                        fallback_radius: rad,
                    });
                }
            }
            CanvasDrawCmd::BlurLayerEnd => {
                if let Some(entry) = blur_stack.pop() {
                    end_blur_layer(r, entry, &mut clip_depth, blur_cache);
                }
            }
        }
    }

    // Force-unwind any unclosed blur layers, clips, and transforms so EndDraw stays error-free.
    while let Some(entry) = blur_stack.pop() {
        end_blur_layer(r, entry, &mut clip_depth, blur_cache);
    }
    while clip_depth > 0 {
        r.pop_clip();
        clip_depth -= 1;
    }
    unsafe {
        r.d2d_dc().SetTransform(&root_xf);
    }
}

// ============================================================================
// Lyrics Canvas Host (Double Buffer + QuickJS + Optional `.amviz` Backdrop)
// ============================================================================

/// Trailing shim that lets plugins export `onPointer(evt)` alongside `renderCanvas(state)`
/// without altering `js_host.rs`'s `canvas.render` dispatch contract.
const CANVAS_POINTER_SHIM_JS: &str = r#"
;(function(){
  try {
    var m = globalThis.module && globalThis.module.exports;
    if (!m || typeof m !== 'object') return;
    var lc = (m.lyrics_canvas && typeof m.lyrics_canvas === 'object') ? m.lyrics_canvas
           : (m.lyricsCanvas && typeof m.lyricsCanvas === 'object') ? m.lyricsCanvas : null;
    var ptrFn = typeof m.onPointer === 'function' ? m.onPointer
              : (lc && typeof lc.onPointer === 'function' ? lc.onPointer : null);
    if (!ptrFn) return;
    var ptrOwner = typeof m.onPointer === 'function' ? m : lc;
    var origRender = typeof m.renderCanvas === 'function' ? m.renderCanvas
                   : (typeof m.render_canvas === 'function' ? m.render_canvas
                   : (lc && typeof lc.render === 'function' ? lc.render : null));
    if (!origRender) return;
    var renderOwner = (typeof m.renderCanvas === 'function' || typeof m.render_canvas === 'function') ? m : lc;
    m.renderCanvas = function(state) {
      if (state && state.__pointer_only === true) {
        var r = ptrFn.call(ptrOwner, state.event);
        return r == null ? null : r;
      }
      return origRender.call(renderOwner, state);
    };
  } catch (_) {}
})();
"#;

fn wrap_plugin_code(raw: &str) -> (String, bool) {
    let has_pointer = raw.contains("onPointer");
    if has_pointer {
        let mut out = String::with_capacity(raw.len() + CANVAS_POINTER_SHIM_JS.len() + 2);
        out.push_str(raw);
        out.push('\n');
        out.push_str(CANVAS_POINTER_SHIM_JS);
        (out, true)
    } else {
        (raw.to_string(), false)
    }
}

fn read_contained_canvas_entry(dir: &Path, rel_entry: &str) -> Result<String, String> {
    let trimmed = rel_entry.trim();
    if trimmed.is_empty() {
        return Err("lyrics_canvas plugin manifest is missing 'entry'".to_string());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("lyrics_canvas entry escapes plugin dir: {trimmed}"));
    }
    let full = dir.join(rel);
    let sym_meta = std::fs::symlink_metadata(&full)
        .map_err(|e| format!("failed to stat lyrics_canvas entry '{trimmed}': {e}"))?;
    if is_reparse_point(&sym_meta) {
        return Err(format!(
            "lyrics_canvas entry cannot be a symlink or junction: {trimmed}"
        ));
    }
    let canon_dir = std::fs::canonicalize(dir)
        .map_err(|e| format!("failed to canonicalize plugin dir: {e}"))?;
    let canon_full = std::fs::canonicalize(&full)
        .map_err(|e| format!("failed to canonicalize lyrics_canvas entry: {e}"))?;
    if !canon_full.starts_with(&canon_dir) || canon_full == canon_dir {
        return Err(format!(
            "lyrics_canvas entry resolves outside plugin dir: {trimmed}"
        ));
    }
    read_bounded_utf8_file(&full, MAX_PLUGIN_SCRIPT_BYTES)
}

fn is_timeout_error_msg(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    low.contains("timeout")
        || low.contains("timed out")
        || low.contains("interrupted")
        || msg.contains("超时")
        || msg.contains("被中断")
}

/// Computes syllable-accurate `[0.0 .. 1.0]` line highlight progress at `pos_sec`.
fn compute_line_progress(line: &LyricLine, pos_sec: f64) -> f32 {
    if pos_sec <= line.start_sec {
        return 0.0;
    }
    let end = line.main_end_sec().max(line.start_sec + 0.05);
    if pos_sec >= end {
        return 1.0;
    }
    if !line.syllables.is_empty() {
        let total_units: usize = line
            .syllables
            .iter()
            .map(|s| s.utf16_len.max(s.text.encode_utf16().count() as u32) as usize)
            .sum();
        if total_units > 0 {
            let mut acc = 0.0f64;
            for syl in &line.syllables {
                let u = syl
                    .utf16_len
                    .max(syl.text.encode_utf16().count() as u32) as f64;
                if pos_sec >= syl.end_sec {
                    acc += u;
                } else if pos_sec > syl.start_sec {
                    let span = (syl.end_sec - syl.start_sec).max(0.02);
                    acc += u * ((pos_sec - syl.start_sec) / span).clamp(0.0, 1.0);
                    break;
                } else {
                    break;
                }
            }
            return (acc / (total_units as f64)).clamp(0.0, 1.0) as f32;
        }
    }
    ((pos_sec - line.start_sec) / (end - line.start_sec)).clamp(0.0, 1.0) as f32
}

fn find_active_line_index(lines: &[LyricLine], pos_sec: f64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let mut best: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if pos_sec + 0.04 >= line.vocal_start_sec() {
            best = Some(i);
        } else {
            break;
        }
    }
    best.or(Some(0))
}

#[inline]
fn round1(v: f32) -> f32 {
    (finite_or(v, 0.0) * 10.0).round() * 0.1
}

/// Host coordinating double-buffered `lyrics_canvas` JS evaluation, DirectWrite text measurement,
/// optional `.amviz` HLSL backdrop rendering, and pointer hit-testing.
pub struct LyricsCanvasHost {
    js_host: Option<Arc<JsPluginHost>>,
    custom_js_host: bool,
    explicit_plugins_dir: Option<PathBuf>,
    loaded_plugin_id: Option<String>,
    loaded_code_hash: Option<u64>,
    has_pointer_handler: bool,
    front: CanvasFrameBuffer,
    back: CanvasFrameBuffer,
    next_frame_seq: u64,
    overrun_count: u64,
    consecutive_overruns: u32,
    cooldown_until: Option<Instant>,
    error_count: u64,
    last_error: Option<String>,
    last_eval_us: u64,
    elapsed_sec: f32,
    pointer_pos: (f32, f32),
    pending_pointer_event: Option<CanvasPointerEvent>,
    scroll_offset_y: f32,
    measure_cache: TextMeasureCache,
    blur_cache: CachedBlurEffect,
    viz_gpu: Option<AudioLinkGpu>,
    viz_gpu_failed: bool,
    viz_bus: Option<AudioLinkBus>,
    viz_loaded: Option<(String, VizPluginDescriptor, String)>,
    viz_last_scan: Option<(String, Instant)>,
}

impl Default for LyricsCanvasHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LyricsCanvasHost {
    /// Creates a lazy host (allocates neither QuickJS runtimes nor GPU resources until used).
    pub fn new() -> Self {
        Self {
            js_host: None,
            custom_js_host: false,
            explicit_plugins_dir: None,
            loaded_plugin_id: None,
            loaded_code_hash: None,
            has_pointer_handler: false,
            front: CanvasFrameBuffer::default(),
            back: CanvasFrameBuffer::default(),
            next_frame_seq: 0,
            overrun_count: 0,
            consecutive_overruns: 0,
            cooldown_until: None,
            error_count: 0,
            last_error: None,
            last_eval_us: 0,
            elapsed_sec: 0.0,
            pointer_pos: (-1.0, -1.0),
            pending_pointer_event: None,
            scroll_offset_y: 0.0,
            measure_cache: TextMeasureCache::default(),
            blur_cache: CachedBlurEffect::default(),
            viz_gpu: None,
            viz_gpu_failed: false,
            viz_bus: None,
            viz_loaded: None,
            viz_last_scan: None,
        }
    }

    /// Creates a host backed by an isolated [`JsPluginHost`] (for tests and sandboxed tooling).
    pub fn new_with_js_host(
        js_host: Arc<JsPluginHost>,
        explicit_plugins_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            js_host: Some(js_host),
            custom_js_host: true,
            explicit_plugins_dir,
            ..Self::new()
        }
    }

    fn ensure_js_host(&mut self) -> Arc<JsPluginHost> {
        if let Some(ref h) = self.js_host {
            return Arc::clone(h);
        }
        let h = Arc::clone(JsPluginHost::global());
        self.js_host = Some(Arc::clone(&h));
        h
    }

    #[inline]
    pub fn front(&self) -> &CanvasFrameBuffer {
        &self.front
    }

    #[inline]
    pub fn overrun_count(&self) -> u64 {
        self.overrun_count
    }

    #[inline]
    pub fn error_count(&self) -> u64 {
        self.error_count
    }

    #[inline]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    #[inline]
    pub fn last_eval_us(&self) -> u64 {
        self.last_eval_us
    }

    #[inline]
    pub fn active_plugin_id(&self) -> Option<&str> {
        self.loaded_plugin_id.as_deref()
    }

    #[inline]
    pub fn scroll_offset_y(&self) -> f32 {
        self.scroll_offset_y
    }

    pub fn reset_scroll(&mut self) {
        self.scroll_offset_y = 0.0;
    }

    #[inline]
    pub fn measure_cache_mut(&mut self) -> &mut TextMeasureCache {
        &mut self.measure_cache
    }

    /// Measures text using the host's DirectWrite 512-entry LRU cache.
    pub fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        font_weight: u16,
        max_width: f32,
        font_family: &str,
    ) -> TextMetrics {
        self.measure_cache
            .measure_text(text, font_size, font_weight, max_width, font_family)
    }

    /// Loads an inline JS `lyrics_canvas` script directly (without invoking `renderCanvas` during
    /// load so deterministic call-count tests observe call 1 on their first `eval_frame`).
    pub fn load_inline_plugin(&mut self, plugin_id: &str, code: &str) -> Result<(), String> {
        let host = self.ensure_js_host();
        if let Some(prev) = self.loaded_plugin_id.take() {
            if prev != plugin_id {
                let _ = host.unload_plugin(&prev);
            }
        }
        let manifest = PluginManifest {
            id: plugin_id.to_string(),
            name: plugin_id.to_string(),
            version: "1.0.0".to_string(),
            kind: PluginKind::LyricsCanvas,
            capabilities: vec![PluginCapability::LyricsCanvas],
            entry: Some("index.js".to_string()),
            ..PluginManifest::default()
        };
        let (wrapped, has_ptr) = wrap_plugin_code(code);
        host.load_plugin_from_manifest(Path::new("."), manifest, wrapped)?;
        self.loaded_plugin_id = Some(plugin_id.to_string());
        self.loaded_code_hash = Some(fnv1a_bytes(code.as_bytes()));
        self.has_pointer_handler = has_ptr;
        self.front = CanvasFrameBuffer::default();
        self.back = CanvasFrameBuffer::default();
        self.next_frame_seq = 0;
        self.consecutive_overruns = 0;
        self.cooldown_until = None;
        self.last_error = None;
        Ok(())
    }

    /// Ensures `plugin_id` (either [`SHOWCASE_CANVAS_PLUGIN_ID`] or an enabled discovered
    /// `lyrics_canvas` plugin from `plugins`) is loaded and warmed up in QuickJS.
    pub fn ensure_plugin_loaded(
        &mut self,
        plugin_id: &str,
        plugins: &[PluginSummary],
        safe_mode_bypass: bool,
    ) -> Result<(), String> {
        if safe_mode_bypass {
            return Err("安全模式已禁用自定义画布插件".to_string());
        }
        let (code, dir, manifest) = if plugin_id == SHOWCASE_CANVAS_PLUGIN_ID {
            (
                SHOWCASE_VINYL_CANVAS_JS.to_string(),
                PathBuf::from("."),
                PluginManifest {
                    id: SHOWCASE_CANVAS_PLUGIN_ID.to_string(),
                    name: "黑胶动态舞台".to_string(),
                    version: "1.0.0".to_string(),
                    author: "AM-Light".to_string(),
                    description: "内置原生 Direct2D 黑胶动态歌词舞台示例".to_string(),
                    kind: PluginKind::LyricsCanvas,
                    capabilities: vec![PluginCapability::LyricsCanvas],
                    entry: Some("vinyl-canvas.js".to_string()),
                    ..PluginManifest::default()
                },
            )
        } else {
            let summary = plugins
                .iter()
                .find(|p| {
                    p.id == plugin_id
                        && is_loadable_engine_plugin(p)
                        && (p.kind == PluginKind::LyricsCanvas
                            || p.capabilities.contains(&PluginCapability::LyricsCanvas))
                })
                .ok_or_else(|| format!("未找到已启用的画布歌词插件：{plugin_id}"))?;
            let manifest = summary
                .manifest
                .clone()
                .ok_or_else(|| format!("插件 '{plugin_id}' 缺少有效 manifest"))?;
            let entry = manifest
                .entry
                .as_deref()
                .ok_or_else(|| format!("插件 '{plugin_id}' 缺少 entry 字段"))?;
            let code = read_contained_canvas_entry(&summary.dir, entry)?;
            (code, summary.dir.clone(), manifest)
        };

        let hash = fnv1a_bytes(code.as_bytes());
        let host = self.ensure_js_host();
        if self.loaded_plugin_id.as_deref() == Some(plugin_id)
            && self.loaded_code_hash == Some(hash)
            && host.is_plugin_loaded(plugin_id)
        {
            return Ok(());
        }

        if let Some(prev) = self.loaded_plugin_id.take() {
            if prev != plugin_id && (self.custom_js_host || prev == SHOWCASE_CANVAS_PLUGIN_ID) {
                let _ = host.unload_plugin(&prev);
            }
        }
        let (wrapped, has_ptr) = wrap_plugin_code(&code);
        host.load_plugin_from_manifest(&dir, manifest, wrapped)?;
        // Warm up the QuickJS slot & JSON serializer immediately after context creation so frame 1 fits inside 2 ms.
        let warmup_payload = if plugin_id == SHOWCASE_CANVAS_PLUGIN_ID {
            r#"{"w":1280,"h":820,"pos_sec":0,"is_playing":false,"lines":[{"idx":0,"start":0,"end":1,"text":"a","progress":0.5,"active_w":20}],"active_line_idx":0}"#
        } else {
            r#"{"warmup":true}"#
        };
        let _ = host.eval_canvas_frame(plugin_id, warmup_payload, WARMUP_EVAL_BUDGET);

        self.loaded_plugin_id = Some(plugin_id.to_string());
        self.loaded_code_hash = Some(hash);
        self.has_pointer_handler = has_ptr;
        self.front = CanvasFrameBuffer::default();
        self.back = CanvasFrameBuffer::default();
        self.next_frame_seq = 0;
        self.consecutive_overruns = 0;
        self.cooldown_until = None;
        self.last_error = None;
        self.scroll_offset_y = 0.0;
        Ok(())
    }

    /// Unloads the active plugin and resets double-buffered frame state.
    pub fn unload_active(&mut self) {
        if let Some(prev) = self.loaded_plugin_id.take() {
            if let Some(ref host) = self.js_host {
                if self.custom_js_host || prev == SHOWCASE_CANVAS_PLUGIN_ID {
                    let _ = host.unload_plugin(&prev);
                }
            }
        }
        self.loaded_code_hash = None;
        self.has_pointer_handler = false;
        self.front = CanvasFrameBuffer::default();
        self.back = CanvasFrameBuffer::default();
        self.next_frame_seq = 0;
        self.consecutive_overruns = 0;
        self.cooldown_until = None;
        self.last_error = None;
        self.scroll_offset_y = 0.0;
        self.pending_pointer_event = None;
    }

    /// Releases cached Direct2D/D3D11 resources (called on leaving Lyrics or switching engines).
    pub fn release_gpu_resources(&mut self) {
        self.blur_cache.release();
        self.viz_gpu = None;
        self.viz_gpu_failed = false;
        self.viz_bus = None;
        self.viz_loaded = None;
        self.viz_last_scan = None;
    }

    /// Evaluates the currently loaded plugin with `frame_state_json` under `budget`.
    ///
    /// Returns `true` when a new frame was cleanly swapped into `front`, and `false` when the
    /// previous `front` buffer was retained (timeout, cooldown, JS exception, or invalid JSON).
    pub fn eval_frame_with_budget(&mut self, frame_state_json: &str, budget: Duration) -> bool {
        let Some(plugin_id) = self.loaded_plugin_id.clone() else {
            return false;
        };
        if let Some(until) = self.cooldown_until {
            if Instant::now() < until {
                return false;
            }
            self.cooldown_until = None;
            // After repeated overruns the QuickJS slot may have been evicted; warm cleanly once.
            let host = self.ensure_js_host();
            let _ = host.eval_canvas_frame(&plugin_id, r#"{"warmup":true}"#, WARMUP_EVAL_BUDGET);
        }
        let host = self.ensure_js_host();
        let t0 = Instant::now();
        let res = host.eval_canvas_frame(&plugin_id, frame_state_json, budget);
        let elapsed = t0.elapsed();
        self.last_eval_us = elapsed.as_micros().min(u64::MAX as u128) as u64;

        match res {
            Ok(raw_json) => {
                // `JsPluginHost::eval_canvas_frame` enforces `budget` directly inside QuickJS via
                // `CallGuardState::arm(budget)` so a completed frame is never discarded solely due
                // to cross-thread `mpsc` wakeup jitter on the UI thread.
                let seq = self.next_frame_seq.saturating_add(1);
                match parse_frame_payload_into(&raw_json, &mut self.back, seq) {
                    Ok(()) => {
                        std::mem::swap(&mut self.front, &mut self.back);
                        self.next_frame_seq = seq;
                        self.consecutive_overruns = 0;
                        self.last_error = None;
                        true
                    }
                    Err(err) => {
                        self.error_count = self.error_count.saturating_add(1);
                        self.last_error = Some(err);
                        false
                    }
                }
            }
            Err(err) => {
                if is_timeout_error_msg(&err) || elapsed >= budget {
                    self.record_overrun(err);
                } else {
                    self.error_count = self.error_count.saturating_add(1);
                    self.last_error = Some(err);
                }
                false
            }
        }
    }

    fn record_overrun(&mut self, msg: String) {
        self.overrun_count = self.overrun_count.saturating_add(1);
        self.consecutive_overruns = self.consecutive_overruns.saturating_add(1);
        self.last_error = Some(msg);
        if self.consecutive_overruns >= 3 {
            self.cooldown_until = Some(Instant::now() + Duration::from_millis(250));
        }
    }

    /// Evaluates the active plugin under the default [`CANVAS_FRAME_BUDGET`] (`2 ms`).
    pub fn eval_frame(&mut self, frame_state_json: &str) -> bool {
        self.eval_frame_with_budget(frame_state_json, CANVAS_FRAME_BUDGET)
    }

    /// Serializes a compact [`CanvasStageInput`] snapshot (including pre-measured DirectWrite
    /// line metrics from [`TextMeasureCache`]) for `renderCanvas(state)`.
    pub fn build_frame_state_json(&mut self, input: &CanvasStageInput<'_>) -> String {
        let dt = finite_or(input.dt_sec, 0.016).clamp(0.0, 0.1);
        if !input.reduce_motion {
            self.elapsed_sec += dt;
        }
        let pos = finite_f64_or(input.pos_sec, 0.0).max(0.0);
        let dur = finite_f64_or(input.duration_sec, 0.0).max(0.0);
        let w = finite_or(input.width, 1280.0).max(1.0);
        let h = finite_or(input.height, 820.0).max(1.0);
        let lyrics_col_w = (w * 0.445).clamp(200.0, 760.0);

        let (active_idx, lines_json) = if let Some(lyr) = input.lyrics {
            let active = find_active_line_index(&lyr.lines, pos);
            let center = active.unwrap_or(0);
            let start = center.saturating_sub(VISIBLE_LYRICS_BEFORE);
            let end = (center + VISIBLE_LYRICS_AFTER + 1).min(lyr.lines.len());
            let mut arr = Vec::with_capacity(end.saturating_sub(start));
            for i in start..end {
                let line = &lyr.lines[i];
                let is_active = active == Some(i);
                let prog = if is_active {
                    compute_line_progress(line, pos)
                } else if Some(i) < active {
                    1.0
                } else {
                    0.0
                };
                let act_m = self.measure_cache.measure_text(
                    &line.text,
                    31.0,
                    700,
                    lyrics_col_w,
                    "Microsoft YaHei UI",
                );
                let body_m = self.measure_cache.measure_text(
                    &line.text,
                    22.0,
                    600,
                    lyrics_col_w,
                    "Microsoft YaHei UI",
                );
                arr.push(json!({
                    "idx": i,
                    "start": (line.start_sec * 1000.0).round() / 1000.0,
                    "end": (line.end_sec * 1000.0).round() / 1000.0,
                    "text": line.text,
                    "romaji": line.romaji.as_deref(),
                    "translation": if input.show_translation { line.translation.as_deref() } else { None },
                    "bg_text": line.bg_text.as_deref(),
                    "is_duet_secondary": line.is_duet_secondary,
                    "progress": (prog * 1000.0).round() * 0.001,
                    "active_w": round1(act_m.width),
                    "active_h": round1(act_m.height),
                    "body_w": round1(body_m.width),
                    "body_h": round1(body_m.height),
                }));
            }
            (active, arr)
        } else {
            (None, Vec::new())
        };

        let pal: Vec<[f32; 3]> = input
            .palette
            .iter()
            .take(3)
            .map(|c| [round1(c.r), round1(c.g), round1(c.b)])
            .collect();
        let ptr_evt = self.pending_pointer_event.take();
        let payload = json!({
            "w": round1(w),
            "h": round1(h),
            "t": (self.elapsed_sec * 1000.0).round() * 0.001,
            "dt": (dt * 1000.0).round() * 0.001,
            "pos_sec": (pos * 1000.0).round() / 1000.0,
            "duration_sec": (dur * 1000.0).round() / 1000.0,
            "is_playing": input.is_playing,
            "reduce_motion": input.reduce_motion,
            "bass": (finite_or(input.viz.bass_energy, 0.0).clamp(0.0, 2.0) * 100.0).round() * 0.01,
            "mid": (finite_or(input.viz.mid_energy, 0.0).clamp(0.0, 2.0) * 100.0).round() * 0.01,
            "high": (finite_or(input.viz.high_energy, 0.0).clamp(0.0, 2.0) * 100.0).round() * 0.01,
            "bpm": round1(input.viz.estimated_bpm),
            "beat_phase": (finite_or(input.viz.beat_phase, 0.0).clamp(0.0, 1.0) * 100.0).round() * 0.01,
            "title": input.title,
            "artist": input.artist,
            "album": input.album,
            "has_cover": input.has_cover,
            "accent": [round1(input.accent.r), round1(input.accent.g), round1(input.accent.b)],
            "palette": pal,
            "show_translation": input.show_translation,
            "lyrics_loading": input.lyrics_loading,
            "active_line_idx": active_idx,
            "lines": lines_json,
            "pointer": { "x": round1(self.pointer_pos.0), "y": round1(self.pointer_pos.1) },
            "pointer_event": ptr_evt,
            "scroll_offset_y": round1(self.scroll_offset_y),
        });
        payload.to_string()
    }

    /// Ensures `plugin_id` is loaded, builds a compact frame state snapshot, and evaluates one
    /// frame under [`CANVAS_FRAME_BUDGET`].
    pub fn step_plugin(
        &mut self,
        plugin_id: &str,
        plugins: &[PluginSummary],
        safe_mode_bypass: bool,
        input: &CanvasStageInput<'_>,
    ) -> Result<bool, String> {
        self.ensure_plugin_loaded(plugin_id, plugins, safe_mode_bypass)?;
        let json_str = self.build_frame_state_json(input);
        Ok(self.eval_frame(&json_str))
    }

    /// Handles a pointer event inside the lyrics canvas stage.
    ///
    /// Declarative `hit_regions` are checked first for instant `0 ms` response. Only when no
    /// declarative region matches and the plugin defines `onPointer` is JS called (under `2 ms`).
    pub fn handle_pointer_event(&mut self, evt: CanvasPointerEvent) -> Option<CanvasAction> {
        match evt {
            CanvasPointerEvent::Hover { x, y } => {
                self.pointer_pos = (finite_or(x, -1.0), finite_or(y, -1.0));
                self.pending_pointer_event = Some(evt);
                None
            }
            CanvasPointerEvent::Wheel { x, y, delta_y } => {
                self.pointer_pos = (finite_or(x, -1.0), finite_or(y, -1.0));
                let dy = finite_or(delta_y, 0.0).clamp(-360.0, 360.0);
                self.scroll_offset_y = (self.scroll_offset_y + dy).clamp(-1200.0, 1200.0);
                self.pending_pointer_event = Some(evt);
                None
            }
            CanvasPointerEvent::Click { x, y } => {
                let px = finite_or(x, -1.0);
                let py = finite_or(y, -1.0);
                self.pointer_pos = (px, py);
                if let Some(hit) = self.front.hit_regions.iter().rev().find(|hr| hr.contains(px, py))
                {
                    return Some(hit.action.clone());
                }
                if self.has_pointer_handler {
                    if let Some(plugin_id) = self.loaded_plugin_id.clone() {
                        let payload = json!({
                            "__pointer_only": true,
                            "event": evt,
                        })
                        .to_string();
                        let host = self.ensure_js_host();
                        if let Ok(raw) =
                            host.eval_canvas_frame(&plugin_id, &payload, CANVAS_FRAME_BUDGET)
                        {
                            if let Ok(resp) = serde_json::from_str::<RawPointerResponse>(&raw) {
                                return match resp {
                                    RawPointerResponse::Wrapped { action } => action,
                                    RawPointerResponse::Direct(action) => Some(action),
                                    RawPointerResponse::Null => None,
                                };
                            }
                        }
                    }
                }
                None
            }
        }
    }

    /// Returns `true` if `(x, y)` lies inside any declarative hit region of the active frame.
    pub fn is_interactive_at(&self, x: f32, y: f32) -> bool {
        self.front.hit_regions.iter().any(|hr| hr.contains(x, y))
    }

    fn resolve_viz_shader(&mut self, viz_id: &str) -> Option<(VizPluginDescriptor, String)> {
        if let Some((ref cached_id, ref desc, ref src)) = self.viz_loaded {
            if cached_id == viz_id {
                return Some((desc.clone(), src.clone()));
            }
        }
        if let Some((ref last_id, at)) = self.viz_last_scan {
            if last_id == viz_id && at.elapsed() < VIZ_SCAN_TTL {
                return None;
            }
        }
        self.viz_last_scan = Some((viz_id.to_string(), Instant::now()));
        let dir = if let Some(ref explicit) = self.explicit_plugins_dir {
            explicit.clone()
        } else if crate::paths::is_test_sandbox() {
            return None;
        } else {
            crate::paths::plugins_dir()
        };
        let found = discover_viz_plugins(&dir)
            .into_iter()
            .find(|d| d.id == viz_id)?;
        let (src, _hash) = found.read_shader_source().ok()?;
        self.viz_loaded = Some((viz_id.to_string(), found.clone(), src.clone()));
        Some((found, src))
    }

    fn render_optional_viz_backdrop(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        viz_id: &str,
        viz: &LiveVisualizerSnapshot,
        dt_sec: f32,
        reduce_motion: bool,
    ) {
        if self.viz_gpu_failed {
            return;
        }
        let Some((desc, hlsl_source)) = self.resolve_viz_shader(viz_id) else {
            return;
        };
        if self.viz_gpu.is_none() {
            let Some(dev) = r.d3d_device() else {
                self.viz_gpu_failed = true;
                return;
            };
            let dc = r.d2d_dc().clone();
            match AudioLinkGpu::new(&dev, &dc) {
                Ok(gpu) => self.viz_gpu = Some(gpu),
                Err(_) => {
                    self.viz_gpu_failed = true;
                    return;
                }
            }
        }
        let dpi = if r.dpi_scale.is_finite() {
            r.dpi_scale.max(1.0)
        } else {
            1.0
        };
        let w_px = (stage.w * dpi).round().clamp(64.0, 1280.0) as u32;
        let h_px = (stage.h * dpi).round().clamp(64.0, 720.0) as u32;
        let params = desc.default_param_values();
        let guard_dir = if let Some(ref explicit) = self.explicit_plugins_dir {
            Some(explicit.join("_viz_guard"))
        } else if crate::paths::is_test_sandbox() {
            None
        } else {
            Some(crate::paths::plugin_configs_dir().join("_viz_guard"))
        };
        let bus = self.viz_bus.get_or_insert_with(AudioLinkBus::new);
        let t_sec = if reduce_motion { 0.0 } else { self.elapsed_sec };
        let dt = finite_or(dt_sec, 0.016).clamp(0.001, 0.1);
        let kiai = viz.chorus_intensity.clamp(0.0, 1.0);
        let dc = r.d2d_dc().clone();
        let bmp_opt = if let Some(ref mut gpu) = self.viz_gpu {
            match gpu.render_custom_shader(
                &dc,
                w_px,
                h_px,
                &desc,
                &hlsl_source,
                bus,
                t_sec,
                dt,
                viz.estimated_bpm,
                viz.beat_phase,
                kiai,
                &params,
                None,
                guard_dir.as_deref(),
                false,
            ) {
                CustomVizRenderOutcome::Ready(bmp) => Some(bmp.clone()),
                CustomVizRenderOutcome::Compiling | CustomVizRenderOutcome::Error(_) => {
                    gpu.last_custom_bitmap().cloned()
                }
                CustomVizRenderOutcome::Quarantined(_) | CustomVizRenderOutcome::Unavailable => {
                    None
                }
            }
        } else {
            None
        };
        if let Some(bmp) = bmp_opt {
            r.draw_d2d_bitmap(&bmp, stage, 0.0, 1.0);
        }
    }

    /// Renders the active `front` double buffer (plus any optional `.amviz` shader backdrop when
    /// `!safe_mode_bypass`) onto `r`'s current Direct2D target.
    #[allow(clippy::too_many_arguments)]
    pub fn render_front(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        artwork_key: Option<&str>,
        viz: &LiveVisualizerSnapshot,
        dt_sec: f32,
        reduce_motion: bool,
        safe_mode_bypass: bool,
    ) {
        if !safe_mode_bypass {
            if let Some(viz_id) = self.front.background_viz_id.clone() {
                self.render_optional_viz_backdrop(r, stage, &viz_id, viz, dt_sec, reduce_motion);
            }
        }
        render_canvas_buffer(r, &self.front, stage, artwork_key, &mut self.blur_cache);
    }

    /// Injects a pre-built [`CanvasFrameBuffer`] directly into `front` (unit-test helper).
    #[cfg(test)]
    pub fn set_front_for_test(&mut self, buf: CanvasFrameBuffer) {
        self.front = buf;
    }

    /// Replaces the underlying [`JsPluginHost`] with an isolated instance (unit-test helper).
    #[cfg(test)]
    pub fn set_js_host_for_test(
        &mut self,
        js_host: Arc<JsPluginHost>,
        explicit_plugins_dir: Option<PathBuf>,
    ) {
        self.unload_active();
        self.js_host = Some(js_host);
        self.custom_js_host = true;
        self.explicit_plugins_dir = explicit_plugins_dir;
    }
}

// ============================================================================
// Built-In Showcase JS Plugin: Editorial Vinyl Turntable (`showcase.vinyl-canvas`)
// ============================================================================

/// Built-in editorial turntable `lyrics_canvas` JS plugin executing through the exact same
/// `JsPluginHost::eval_canvas_frame` + `2 ms` budget pipeline as third-party plugins.
pub const SHOWCASE_VINYL_CANVAS_JS: &str = r#"
function clamp(v, lo, hi) { return v < lo ? lo : (v > hi ? hi : v); }
function r1(v) { return Math.round(v * 10) * 0.1; }
function mix(a, b, t) { return a + (b - a) * t; }

module.exports = {
  renderCanvas(s) {
    if (!s || s.warmup) return { commands: [] };
    var w = s.w || 1280;
    var h = s.h || 820;
    var pos = s.pos_sec || 0;
    var playing = !!s.is_playing;
    var bass = clamp(s.bass || 0, 0, 1.5);
    var acc = (s.accent && s.accent.length === 3) ? s.accent : [0.92, 0.36, 0.42];
    var pal = s.palette || [];
    var p0 = (pal[0] && pal[0].length === 3) ? pal[0] : [0.18, 0.14, 0.30];
    var p1 = (pal[1] && pal[1].length === 3) ? pal[1] : acc;
    var p2 = (pal[2] && pal[2].length === 3) ? pal[2] : [0.22, 0.56, 0.86];

    var aR = clamp(mix(acc[0], 0.96, 0.18), 0.18, 1.0);
    var aG = clamp(mix(acc[1], 0.52, 0.14), 0.14, 0.94);
    var aB = clamp(mix(acc[2], 0.56, 0.16), 0.18, 1.0);

    var cmds = [];
    var hits = [];

    // 1. Deep artwork-tinted editorial backdrop gradient
    cmds.push({
      op: "gradientRect",
      x: 0, y: 0, w: w, h: h, radius: 0,
      top_color: [r1(0.045 + p0[0] * 0.11), r1(0.048 + p0[1] * 0.10), r1(0.088 + p0[2] * 0.16), 1.0],
      bottom_color: [r1(0.075 + p1[0] * 0.16), r1(0.055 + p1[1] * 0.11), r1(0.110 + p2[2] * 0.19), 1.0]
    });

    // Turntable center & radius (balanced editorial left stage)
    var rDisc = clamp(Math.min(w * 0.185, h * 0.285), 130, 232);
    var cx = r1(w * 0.255);
    var cy = r1(h * 0.485);
    var pulse = bass * 8;

    // 2. Soft Gaussian-blurred ambient glow halos (extending across the bottom Liquid Glass band)
    var barTop = h - 78;
    cmds.push({ op: "blurLayerBegin", x: 0, y: 0, w: w, h: h, radius: 48, alpha: 0.90 });
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy + 8, r: r1(rDisc * 1.10 + pulse),
      fill: [aR, aG, aB, 0.42]
    });
    cmds.push({
      op: "drawCircle",
      cx: r1(w * 0.30), cy: r1(h - 26), r: r1(185 + pulse),
      fill: [clamp(p1[0] * 0.96 + 0.10, 0.25, 1.0), clamp(p1[1] * 0.72 + 0.08, 0.14, 0.92), clamp(p1[2] * 0.80 + 0.12, 0.22, 1.0), 0.62]
    });
    cmds.push({
      op: "drawCircle",
      cx: r1(w * 0.50), cy: r1(h - 14), r: r1(165 + pulse * 0.6),
      fill: [aR, aG, aB, 0.52]
    });
    cmds.push({
      op: "drawCircle",
      cx: r1(w * 0.70), cy: r1(h - 28), r: r1(200 + pulse * 0.8),
      fill: [clamp(p2[0] * 0.70 + 0.08, 0.16, 0.92), clamp(p2[1] * 0.92 + 0.16, 0.28, 1.0), clamp(p2[2] + 0.18, 0.38, 1.0), 0.60]
    });
    cmds.push({
      op: "drawSquircle",
      x: r1(w * 0.20), y: r1(barTop + 14), w: r1(w * 0.60), h: 36, radius: 18,
      fill: [1.0, 0.94, 0.90, 0.14]
    });
    cmds.push({ op: "blurLayerEnd" });

    // 3. Spinning vinyl record
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: r1(cy + 16), r: r1(rDisc + 10),
      fill: [0.0, 0.0, 0.0, 0.44]
    });
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: r1(rDisc + 2.5),
      fill: [0.13, 0.14, 0.17, 1.0],
      stroke: [1.0, 1.0, 1.0, 0.20],
      stroke_width: 1.4
    });
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: r1(rDisc),
      fill: [0.042, 0.045, 0.056, 1.0]
    });

    // Concentric micro-groove rings
    var rLabel = r1(rDisc * 0.42);
    var grooveStart = rLabel + 14;
    var grooveEnd = rDisc - 8;
    var grooveCount = 10;
    for (var g = 0; g < grooveCount; g++) {
      var gt = g / (grooveCount - 1);
      var gr = r1(mix(grooveStart, grooveEnd, gt));
      var ga = (g === 3 || g === 7) ? 0.095 : ((g & 1) === 0 ? 0.052 : 0.028);
      cmds.push({
        op: "drawCircle",
        cx: cx, cy: cy, r: gr,
        stroke: [1, 0.98, 0.96, ga],
        stroke_width: (g === 3 || g === 7) ? 1.2 : 0.8
      });
    }

    // Subtle specular sheen streaks rotating gently with the platter
    var angle = s.reduce_motion ? 12.0 : (pos * 18.0) % 360.0;
    var radA = (angle - 38) * Math.PI / 180.0;
    var cosA = Math.cos(radA), sinA = Math.sin(radA);
    cmds.push({
      op: "drawLine",
      x1: r1(cx + cosA * (rLabel + 10)), y1: r1(cy + sinA * (rLabel + 10)),
      x2: r1(cx + cosA * (rDisc - 10)), y2: r1(cy + sinA * (rDisc - 10)),
      color: [1.0, 1.0, 1.0, 0.085], width: 2.0
    });
    cmds.push({
      op: "drawLine",
      x1: r1(cx - cosA * (rLabel + 10)), y1: r1(cy - sinA * (rLabel + 10)),
      x2: r1(cx - cosA * (rDisc - 10)), y2: r1(cy - sinA * (rDisc - 10)),
      color: [1.0, 1.0, 1.0, 0.065], width: 1.6
    });

    // Rotating album cover center label
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: r1(rLabel + 3.5),
      fill: [0.10, 0.10, 0.12, 1.0],
      stroke: [aR, aG, aB, 0.62],
      stroke_width: 1.8
    });
    cmds.push({
      op: "drawCover",
      x: r1(cx - rLabel), y: r1(cy - rLabel),
      w: r1(rLabel * 2), h: r1(rLabel * 2),
      radius: rLabel,
      rotation_deg: r1(angle),
      scale: 1.0, alpha: 1.0, circle: true
    });
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: rLabel,
      stroke: [1.0, 1.0, 1.0, 0.30],
      stroke_width: 1.0
    });
    // Center spindle
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: 10.5,
      fill: [0.90, 0.90, 0.93, 0.92],
      stroke: [0.0, 0.0, 0.0, 0.42],
      stroke_width: 1.0
    });
    cmds.push({
      op: "drawCircle",
      cx: cx, cy: cy, r: 4.0,
      fill: [0.06, 0.06, 0.08, 1.0]
    });
    // Clicking the vinyl cover label toggles playback
    hits.push({
      x: r1(cx - rLabel), y: r1(cy - rLabel),
      w: r1(rLabel * 2), h: r1(rLabel * 2),
      action: { kind: "toggle_play" }
    });

    // Tonearm assembly
    var px = r1(cx + rDisc * 0.80);
    var py = r1(cy - rDisc * 0.76);
    var armDeg = playing ? 26.0 : 9.0;
    var armRad = (90.0 + armDeg) * Math.PI / 180.0;
    var armLen = rDisc * 1.18;
    var ex = r1(px + Math.cos(armRad) * armLen);
    var ey = r1(py + Math.sin(armRad) * armLen);
    cmds.push({ op: "drawLine", x1: px + 4, y1: py + 6, x2: ex + 4, y2: ey + 6, color: [0, 0, 0, 0.36], width: 5.5 });
    cmds.push({ op: "drawCircle", cx: px, cy: py + 3, r: 24, fill: [0, 0, 0, 0.38] });
    cmds.push({ op: "drawCircle", cx: px, cy: py, r: 22, fill: [0.16, 0.17, 0.21, 1.0], stroke: [1, 1, 1, 0.24], stroke_width: 1.2 });
    cmds.push({ op: "drawLine", x1: px, y1: py, x2: ex, y2: ey, color: [0.86, 0.87, 0.91, 0.94], width: 4.0 });
    cmds.push({ op: "drawCircle", cx: px, cy: py, r: 10, fill: [0.78, 0.79, 0.84, 0.95], stroke: [0, 0, 0, 0.35], stroke_width: 1.0 });
    cmds.push({ op: "drawCircle", cx: px, cy: py, r: 3.5, fill: [0.12, 0.13, 0.16, 1.0] });
    cmds.push({
      op: "drawSquircle",
      x: r1(ex - 9), y: r1(ey - 13), w: 18, h: 28, radius: 4,
      fill: [0.18, 0.19, 0.24, 1.0],
      stroke: [1.0, 1.0, 1.0, 0.34],
      stroke_width: 1.0,
      rotation_deg: r1(armDeg + 14),
      scale: 1.0, alpha: 1.0
    });
    cmds.push({
      op: "drawCircle",
      cx: r1(ex - 3), cy: r1(ey + 6), r: 2.6,
      fill: [aR, aG, aB, 0.96]
    });

    // Track title & artist cleanly below the turntable (above the bottom glass bar)
    var metaW = r1(Math.min(rDisc * 2.05, w * 0.42));
    var metaX = r1(cx - metaW * 0.5);
    var titleY = r1(Math.min(cy + rDisc + 26, barTop - 68));
    var titleTxt = s.title || "未在播放";
    var artistTxt = s.artist || "选择曲目开始聆听";
    cmds.push({
      op: "drawText",
      text: titleTxt,
      x: metaX, y: titleY, w: metaW, h: 30,
      size: 20, weight: 700,
      color: [1.0, 1.0, 1.0, 0.96],
      align: "center", alpha: 1.0
    });
    cmds.push({
      op: "drawText",
      text: artistTxt,
      x: metaX, y: r1(titleY + 30), w: metaW, h: 22,
      size: 13.8, weight: 500,
      color: [1.0, 1.0, 1.0, 0.62],
      align: "center", alpha: 1.0
    });

    // 4. Right stage: kinetic word-by-word lyrics (flowing down behind the bottom Liquid Glass bar)
    var lx = r1(w * 0.495);
    var lw = r1(clamp(w * 0.445, 220, 740));
    var ptr = s.pointer || { x: -1, y: -1 };
    var lines = s.lines || [];
    var activeIdx = s.active_line_idx;

    if (s.album) {
      cmds.push({
        op: "drawText",
        text: s.album,
        x: lx, y: 66, w: lw, h: 20,
        size: 12.2, weight: 500,
        color: [1.0, 1.0, 1.0, 0.44],
        align: "left", alpha: 1.0
      });
    }

    if (lines.length === 0) {
      cmds.push({
        op: "drawText",
        text: s.lyrics_loading ? "正在加载歌词…" : "暂无同步歌词",
        x: lx, y: r1(h * 0.44), w: lw, h: 36,
        size: 22, weight: 600,
        color: [1.0, 1.0, 1.0, 0.48],
        align: "left", alpha: 1.0
      });
      return { commands: cmds, hit_regions: hits };
    }

    var activePosInArr = 0;
    for (var i = 0; i < lines.length; i++) {
      if (lines[i].idx === activeIdx) { activePosInArr = i; break; }
    }

    function lineBlockH(ln, isAct) {
      var bh = isAct ? 48 : 32;
      if (ln.romaji) bh += isAct ? 22 : 16;
      if (ln.translation) bh += isAct ? 26 : 20;
      if (ln.bg_text && isAct) bh += 20;
      return bh + (isAct ? 22 : 16);
    }

    var focalY = h * 0.34 + (s.scroll_offset_y || 0);
    var ys = new Array(lines.length);
    ys[activePosInArr] = focalY;
    for (var u = activePosInArr - 1; u >= 0; u--) {
      ys[u] = ys[u + 1] - lineBlockH(lines[u], false);
    }
    for (var d = activePosInArr + 1; d < lines.length; d++) {
      ys[d] = ys[d - 1] + lineBlockH(lines[d - 1], d - 1 === activePosInArr);
    }

    for (var k = 0; k < lines.length; k++) {
      var ln = lines[k];
      var dist = k - activePosInArr;
      var isAct = dist === 0;
      var bh = lineBlockH(ln, isAct);
      var ly = r1(ys[k]);
      if (ly + bh < 84 || ly > h + 24) continue;

      var align = ln.is_duet_secondary ? "right" : "left";
      var rowH = bh - (isAct ? 14 : 10);
      var hitBottom = Math.min(ly + rowH, barTop - 8);
      var isHov = ptr.x >= lx - 14 && ptr.x <= lx + lw + 14 && ptr.y >= ly - 6 && ptr.y <= hitBottom && ly < barTop - 16;
      if (isHov) {
        cmds.push({
          op: "drawSquircle",
          x: r1(lx - 14), y: r1(ly - 6), w: r1(lw + 28), h: r1(rowH + 10),
          radius: 12,
          fill: [1.0, 1.0, 1.0, 0.065]
        });
      }

      var curY = ly;
      var baseAlpha = isAct ? 1.0 : (dist === -1 ? 0.36 : (dist < -1 ? 0.20 : (dist === 1 ? 0.72 : (dist === 2 ? 0.58 : (dist === 3 ? 0.48 : 0.40)))));
      if (isHov && !isAct) baseAlpha = Math.min(0.92, baseAlpha + 0.18);

      if (ln.romaji) {
        var romSz = isAct ? 13.8 : 11.5;
        var romH = isAct ? 20 : 15;
        cmds.push({
          op: "drawText",
          text: ln.romaji,
          x: lx, y: r1(curY), w: lw, h: romH,
          size: romSz, weight: 500,
          color: [1.0, 0.96, 0.94, isAct ? 0.66 : baseAlpha * 0.58],
          align: align, alpha: 1.0
        });
        curY += romH + 2;
      }

      if (isAct) {
        var runW = clamp((ln.active_w || lw) + 10, 24, lw);
        var runX = ln.is_duet_secondary ? r1(lx + lw - runW) : lx;
        cmds.push({
          op: "drawSyllableRun",
          text: ln.text,
          x: runX, y: r1(curY), w: r1(runW), h: 44,
          size: 31, weight: 700,
          base_color: [1.0, 1.0, 1.0, 0.34],
          active_color: [1.0, 1.0, 1.0, 0.99],
          progress: clamp(ln.progress || 0, 0, 1),
          glow_color: [aR, aG, aB, 0.48],
          glow_radius: 9.0,
          alpha: 1.0
        });
        curY += 48;
      } else {
        cmds.push({
          op: "drawText",
          text: ln.text,
          x: lx, y: r1(curY), w: lw, h: 32,
          size: 22, weight: 600,
          color: [1.0, 1.0, 1.0, baseAlpha],
          align: align, alpha: 1.0
        });
        curY += 32;
      }

      if (ln.bg_text && isAct) {
        cmds.push({
          op: "drawText",
          text: ln.bg_text,
          x: lx, y: r1(curY), w: lw, h: 19,
          size: 13.0, weight: 500,
          color: [1.0, 1.0, 1.0, 0.50],
          align: align, alpha: 1.0
        });
        curY += 19;
      }

      if (ln.translation) {
        var trSz = isAct ? 16.5 : 13.5;
        var trH = isAct ? 24 : 19;
        cmds.push({
          op: "drawText",
          text: ln.translation,
          x: lx, y: r1(curY), w: lw, h: trH,
          size: trSz, weight: isAct ? 500 : 400,
          color: [0.96, 0.97, 1.0, isAct ? 0.78 : baseAlpha * 0.66],
          align: align, alpha: 1.0
        });
      }

      if (hitBottom > ly + 10) {
        hits.push({
          x: r1(lx - 10), y: r1(ly - 2),
          w: r1(lw + 20), h: r1(hitBottom - ly),
          action: { kind: "seek", sec: ln.start }
        });
      }
    }

    return { commands: cmds, hit_regions: hits };
  }
};
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_ui::settings_nav::SettingsSectionId;
    use crate::app_ui::{AppUi, ContextMenuState, ContextMenuTarget, PageRoute};
    use crate::d2d_renderer::UiSurfaceStyle;
    use crate::i18n::{self, AppLanguage};
    use crate::lyrics::{LyricLine, LyricSyllable, ParsedLyrics};
    use crate::paths::ScopedTestDataDir;
    use crate::plugins::SafeModePolicy;
    use crate::theme::Theme;

    fn make_offscreen_renderer(w: u32, h: u32) -> (windows::Win32::Foundation::HWND, bool, D2DRenderer) {
        unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightP4CanvasTest"),
                WS_POPUP,
                -32000,
                -32000,
                w as i32,
                h as i32,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            let mut r = D2DRenderer::new(hwnd, w, h, 1.0).expect("D2DRenderer::new");
            r.resize(w, h, 1.0);
            (hwnd, com_init, r)
        }
    }

    fn destroy_offscreen_window(hwnd: windows::Win32::Foundation::HWND, com_init: bool) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
            if com_init {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }

    /// Encodes a vibrant uncompressed 24-bit BMP gradient cover art image (zero extra Cargo deps).
    fn synthesize_gradient_cover_bmp(w: u32, h: u32) -> Vec<u8> {
        let row_stride = ((w * 3) + 3) & !3;
        let pixel_bytes = row_stride * h;
        let file_size = 54 + pixel_bytes;
        let mut out = Vec::with_capacity(file_size as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&pixel_bytes.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let pad = (row_stride - w * 3) as usize;
        for row in (0..h).rev() {
            let v = row as f32 / (h.max(1) - 1).max(1) as f32;
            for col in 0..w {
                let u = col as f32 / (w.max(1) - 1).max(1) as f32;
                let dx = u - 0.35;
                let dy = v - 0.30;
                let sun = (1.0 - (dx * dx + dy * dy).sqrt() * 1.9).clamp(0.0, 1.0);
                let r = ((1.0 - u) * 242.0 + u * 64.0 + sun * 45.0).clamp(0.0, 255.0) as u8;
                let g = ((1.0 - v) * 92.0 + v * 176.0 + sun * 120.0).clamp(0.0, 255.0) as u8;
                let b = (u * 238.0 + (1.0 - v) * 96.0 + sun * 20.0).clamp(0.0, 255.0) as u8;
                out.push(b);
                out.push(g);
                out.push(r);
            }
            for _ in 0..pad {
                out.push(0);
            }
        }
        out
    }

    fn sample_synced_lyrics() -> ParsedLyrics {
        let make_line = |start: f64,
                         end: f64,
                         text: &str,
                         romaji: Option<&str>,
                         trans: Option<&str>,
                         duet: bool,
                         bg: Option<&str>,
                         words: &[(&str, f64, f64)]|
         -> LyricLine {
            let mut utf16 = 0u32;
            let syllables = words
                .iter()
                .map(|(wt, s, e)| {
                    let len = wt.encode_utf16().count() as u32;
                    let syl = LyricSyllable {
                        text: (*wt).to_string(),
                        start_sec: *s,
                        end_sec: *e,
                        utf16_start: utf16,
                        utf16_len: len,
                        is_sustained: false,
                        is_explicit_emphasis: false,
                    };
                    utf16 += len;
                    syl
                })
                .collect();
            LyricLine {
                start_sec: start,
                end_sec: end,
                text: text.to_string(),
                has_word_sync: !words.is_empty(),
                syllables,
                romaji: romaji.map(str::to_string),
                translation: trans.map(str::to_string),
                is_duet_secondary: duet,
                bg_text: bg.map(str::to_string),
                ..LyricLine::default()
            }
        };
        ParsedLyrics {
            source_name: "TTML".to_string(),
            is_syllable_synced: true,
            lines: vec![
                make_line(
                    0.0,
                    6.0,
                    "静かな夜の針が落ちる",
                    Some("shizuka na yoru no hari ga ochiru"),
                    Some("寂静夜色里唱针轻轻落下"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    6.0,
                    12.0,
                    "回わるレコードに星が映る",
                    Some("mawaru rekōdo ni hoshi ga utsuru"),
                    Some("旋转的黑胶映出满天星光"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    12.0,
                    19.0,
                    "光の海を越えて君へ届く",
                    Some("hikari no umi o koete kimi e todoku"),
                    Some("跨越光之海将旋律送抵你身旁"),
                    false,
                    Some("(echoing softly in the dark)"),
                    &[
                        ("光の海を", 12.0, 14.0),
                        ("越えて", 14.0, 16.0),
                        ("君へ", 16.0, 17.5),
                        ("届く", 17.5, 19.0),
                    ],
                ),
                make_line(
                    19.0,
                    25.0,
                    "ささやく風が鼓動を揺らす",
                    Some("sasayaku kaze ga kodō o yurasu"),
                    Some("低语的微风轻拂跃动的心跳"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    25.0,
                    31.0,
                    "ガラスの向こうで色づく夢",
                    Some("garasu no mukō de irozuku yume"),
                    Some("玻璃彼端悄然染上色彩的梦"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    31.0,
                    37.0,
                    "終わらない歌を今夜も聴こう",
                    Some("owaranai uta o konya mo kikō"),
                    Some("今晚也继续聆听未完的歌吧"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    37.0,
                    43.0,
                    "朝焼けの空が溶け出すまで",
                    Some("asayake no sora ga tokedasu made"),
                    Some("直到朝霞漫过天际缓缓融化"),
                    false,
                    None,
                    &[],
                ),
                make_line(
                    43.0,
                    49.0,
                    "ずっとこのままでいられたなら",
                    Some("zutto kono mama de irareta nara"),
                    Some("若能一直停留在这一刻"),
                    false,
                    None,
                    &[],
                ),
            ],
            songwriters: Vec::new(),
            source_lang: Some("ja".to_string()),
        }
    }

    #[test]
    fn measure_text_lru_cache_hits_and_evicts() {
        let mut cache = TextMeasureCache::new(3);
        let k1 = TextMeasureKey::new("alpha", 16.0, 400, 400.0, "Segoe UI");
        let k2 = TextMeasureKey::new("beta", 16.0, 400, 400.0, "Segoe UI");
        let k3 = TextMeasureKey::new("gamma", 16.0, 400, 400.0, "Segoe UI");
        let k4 = TextMeasureKey::new("delta", 16.0, 400, 400.0, "Segoe UI");

        let mut compute_calls = 0usize;
        let m1 = cache.get_or_measure_with(k1.clone(), || {
            compute_calls += 1;
            TextMetrics {
                width: 42.0,
                height: 20.0,
                line_count: 1,
            }
        });
        let m1_hit = cache.get_or_measure_with(k1.clone(), || {
            compute_calls += 1;
            TextMetrics {
                width: 999.0,
                height: 999.0,
                line_count: 9,
            }
        });
        assert_eq!(m1, m1_hit);
        assert_eq!(compute_calls, 1, "cache hit must not re-measure");
        assert_eq!(cache.hits(), 1);
        assert_eq!(cache.misses(), 1);

        let _ = cache.get_or_measure_with(k2.clone(), || TextMetrics {
            width: 30.0,
            height: 20.0,
            line_count: 1,
        });
        let _ = cache.get_or_measure_with(k3.clone(), || TextMetrics {
            width: 50.0,
            height: 20.0,
            line_count: 1,
        });
        // Touch k1 so k2 becomes the least-recently-used entry.
        let _ = cache.get_or_measure_with(k1.clone(), || panic!("k1 must remain cached"));
        let _ = cache.get_or_measure_with(k4.clone(), || TextMetrics {
            width: 60.0,
            height: 20.0,
            line_count: 1,
        });
        assert_eq!(cache.len(), 3);
        assert!(cache.contains_key(&k1));
        assert!(!cache.contains_key(&k2), "LRU entry k2 must be evicted");
        assert!(cache.contains_key(&k3));
        assert!(cache.contains_key(&k4));

        // Verify default DirectWrite cache cap and real hit behavior.
        let mut dw = TextMeasureCache::default();
        assert_eq!(dw.capacity(), TEXT_MEASURE_CACHE_CAP);
        let a = dw.measure_text("Hello 世界", 24.0, 700, 500.0, "Segoe UI");
        let b = dw.measure_text("Hello 世界", 24.0, 700, 500.0, "Segoe UI");
        assert_eq!(a, b);
        assert!(a.width > 10.0 && a.height >= 20.0);
        assert_eq!(dw.misses(), 1);
        assert_eq!(dw.hits(), 1);
    }

    #[test]
    fn overrun_budget_interrupts_and_reuses_front_frame() {
        let tmp = ScopedTestDataDir::temp_unique("p4_canvas_overrun");
        let js_host = Arc::new(JsPluginHost::new_for_test(tmp.root()));
        let mut host =
            LyricsCanvasHost::new_with_js_host(js_host, Some(tmp.root().join("plugins")));

        let script = r#"
            var n = 0;
            module.exports = {
                renderCanvas(s) {
                    n += 1;
                    if (n === 1) {
                        return {
                            commands: [{ op: "clear", color: [0.1, 0.2, 0.3, 1.0] }],
                            hit_regions: [{ x: 10, y: 20, w: 100, h: 40, action: { kind: "seek", sec: 12.5 } }]
                        };
                    }
                    while (true) {}
                }
            };
        "#;
        host.load_inline_plugin("com.test.overrun", script)
            .expect("load inline plugin");

        // Call 1 succeeds (use 50 ms budget only on first cold call in unoptimized debug builds).
        let ok1 = host.eval_frame_with_budget("{}", Duration::from_millis(50));
        assert!(ok1, "frame 1 should succeed; err={:?}", host.last_error());
        assert_eq!(host.front().frame_seq, 1);
        assert_eq!(host.front().commands.len(), 1);

        // Call 2 hangs in `while(true){}` and must be interrupted promptly under the 2 ms budget.
        let t0 = Instant::now();
        let ok2 = host.eval_frame_with_budget("{}", CANVAS_FRAME_BUDGET);
        let elapsed = t0.elapsed();
        assert!(!ok2, "infinite-loop frame must not replace front buffer");
        assert!(
            elapsed < Duration::from_millis(250),
            "interrupt handler must abort infinite loop promptly (took {elapsed:?})"
        );
        assert_eq!(host.overrun_count(), 1);
        assert_eq!(
            host.front().frame_seq,
            1,
            "last valid front frame must be reused with zero blanking"
        );
        assert_eq!(host.front().commands.len(), 1);
    }

    #[test]
    fn unbalanced_clips_and_blur_layers_keep_d2d_end_draw_errors_zero() {
        let (hwnd, com_init, mut r) = make_offscreen_renderer(320, 240);
        let stage = RectF::new(0.0, 0.0, 320.0, 240.0);
        let mut blur_cache = CachedBlurEffect::default();

        let buggy = CanvasFrameBuffer {
            frame_seq: 1,
            background_viz_id: None,
            hit_regions: Vec::new(),
            commands: vec![
                // Extra PopClip / BlurLayerEnd before any Begin
                CanvasDrawCmd::PopClip,
                CanvasDrawCmd::BlurLayerEnd,
                // Open blur layer with a clip inside, then forget BOTH ends!
                CanvasDrawCmd::BlurLayerBegin {
                    x: 10.0,
                    y: 10.0,
                    w: 200.0,
                    h: 150.0,
                    radius: 8.0,
                    alpha: 0.85,
                },
                CanvasDrawCmd::PushClip {
                    x: 20.0,
                    y: 20.0,
                    w: 120.0,
                    h: 80.0,
                },
                CanvasDrawCmd::DrawCircle {
                    cx: 60.0,
                    cy: 60.0,
                    r: 30.0,
                    fill: Some([1.0, 0.3, 0.4, 1.0]),
                    stroke: None,
                    stroke_width: 0.0,
                    alpha: 1.0,
                },
                CanvasDrawCmd::PushClip {
                    x: 30.0,
                    y: 30.0,
                    w: 60.0,
                    h: 40.0,
                },
                // Nested blur layer left unclosed
                CanvasDrawCmd::BlurLayerBegin {
                    x: 35.0,
                    y: 35.0,
                    w: 50.0,
                    h: 30.0,
                    radius: 4.0,
                    alpha: 0.6,
                },
                CanvasDrawCmd::DrawSquircle {
                    x: 40.0,
                    y: 40.0,
                    w: 30.0,
                    h: 20.0,
                    radius: 6.0,
                    fill: Some([0.2, 0.8, 1.0, 1.0]),
                    stroke: None,
                    stroke_width: 0.0,
                    rotation_deg: 33.0,
                    scale: 1.2,
                    alpha: 0.9,
                },
            ],
        };

        for _ in 0..2 {
            assert!(r.begin_draw_dirty(Theme::BG_PRIMARY, &crate::d2d_renderer::DirtyFramePlan::full()));
            render_canvas_buffer(&mut r, &buggy, stage, None, &mut blur_cache);
            r.end_window_draw_and_present(0.0, true, 0);
        }
        assert_eq!(
            r.total_d2d_end_draw_errors(),
            0,
            "unbalanced PushClip / BlurLayerBegin must be unwound cleanly"
        );
        blur_cache.release();
        drop(r);
        destroy_offscreen_window(hwnd, com_init);
    }

    #[test]
    fn safe_mode_falls_back_to_builtin_without_mutating_setting() {
        let configured = LyricsViewEngine::Canvas {
            plugin_id: SHOWCASE_CANVAS_PLUGIN_ID.to_string(),
        };
        assert_eq!(configured.effective_engine(true), LyricsViewEngine::Builtin);
        assert_eq!(configured.effective_engine(false), configured);
        assert_eq!(
            configured,
            LyricsViewEngine::Canvas {
                plugin_id: SHOWCASE_CANVAS_PLUGIN_ID.to_string()
            },
            "original setting must remain intact"
        );

        let web = LyricsViewEngine::WebView {
            plugin_id: SHOWCASE_WEBVIEW_PLUGIN_ID.to_string(),
        };
        assert_eq!(web.effective_engine(true), LyricsViewEngine::Builtin);
        assert_eq!(
            list_available_engines_from_snapshot(&[], true).len(),
            1,
            "Safe Mode must hide showcase and third-party engines"
        );
        assert_eq!(
            list_available_engines_from_snapshot(&[], false).len(),
            3,
            "Normal mode must expose Builtin + 2 showcase engines"
        );

        // Legacy settings JSON without `lyrics_view_engine` defaults to `Builtin`.
        let legacy: crate::app_ui::AppSettings =
            serde_json::from_str("{}").expect("legacy empty settings JSON");
        assert_eq!(legacy.lyrics_view_engine, LyricsViewEngine::Builtin);
    }

    #[test]
    fn clicking_lyric_hit_region_dispatches_seek_sec() {
        let mut host = LyricsCanvasHost::new();
        host.set_front_for_test(CanvasFrameBuffer {
            frame_seq: 1,
            background_viz_id: None,
            commands: Vec::new(),
            hit_regions: vec![
                CanvasHitRegion {
                    x: 620.0,
                    y: 260.0,
                    w: 520.0,
                    h: 48.0,
                    action: CanvasAction::SeekSec(18.75),
                },
                CanvasHitRegion {
                    x: 200.0,
                    y: 300.0,
                    w: 120.0,
                    h: 120.0,
                    action: CanvasAction::TogglePlay,
                },
            ],
        });
        assert_eq!(
            host.handle_pointer_event(CanvasPointerEvent::Click { x: 700.0, y: 280.0 }),
            Some(CanvasAction::SeekSec(18.75))
        );
        assert_eq!(
            host.handle_pointer_event(CanvasPointerEvent::Click { x: 250.0, y: 350.0 }),
            Some(CanvasAction::TogglePlay)
        );
        assert_eq!(
            host.handle_pointer_event(CanvasPointerEvent::Click { x: 10.0, y: 10.0 }),
            None
        );

        // Verify JSON wire format round-trip matches `{ kind: "seek", sec }`.
        let parsed: CanvasAction =
            serde_json::from_str(r#"{"kind":"seek","sec":42.25}"#).expect("parse seek");
        assert_eq!(parsed, CanvasAction::SeekSec(42.25));
        assert_eq!(
            serde_json::from_str::<CanvasAction>(r#"{"kind":"toggle_play"}"#).unwrap(),
            CanvasAction::TogglePlay
        );
        assert_eq!(
            serde_json::from_str::<CanvasAction>(r#"{"kind":"next"}"#).unwrap(),
            CanvasAction::Next
        );
        assert_eq!(
            serde_json::from_str::<CanvasAction>(r#"{"kind":"prev"}"#).unwrap(),
            CanvasAction::Prev
        );
        assert_eq!(
            serde_json::from_str::<CanvasAction>(r#"{"kind":"custom","id":"pin"}"#).unwrap(),
            CanvasAction::Custom("pin".to_string())
        );
    }

    #[test]
    fn offscreen_d2d_proof_vinyl_canvas_liquid_glass_and_switcher() {
        let tmp = ScopedTestDataDir::temp_unique("p4_canvas_proof");
        let (hwnd, com_init, mut r) = make_offscreen_renderer(1280, 820);

        let art_key = "test://p4-vinyl-cover".to_string();
        let bmp = synthesize_gradient_cover_bmp(384, 384);
        // Decode on a short-lived MTA worker thread so `WORKER_WIC` releases cleanly before our
        // STA test thread calls `CoUninitialize()`.
        let (dec_hero, dec_card) = std::thread::spawn(move || {
            let h = D2DRenderer::decode_artwork_pixels_cpu(&bmp, 512).expect("decode hero bmp");
            let c = D2DRenderer::decode_artwork_pixels_cpu(&bmp, 160).expect("decode card bmp");
            (h, c)
        })
        .join()
        .expect("decode thread");
        assert!(r.upload_decoded_artwork(art_key.clone(), dec_hero, true));
        assert!(r.upload_decoded_artwork(art_key.clone(), dec_card, false));
        // Let the 180 ms brand-new artwork fade-in finish so the rotating cover is at full opacity.
        std::thread::sleep(Duration::from_millis(210));

        let mut ui = AppUi::new(0);
        ui.settings.language = AppLanguage::ZhCn;
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = false;
        ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
        ui.settings.lyrics_view_engine = LyricsViewEngine::Canvas {
            plugin_id: SHOWCASE_CANVAS_PLUGIN_ID.to_string(),
        };
        ui.plugins_ui.test_only = true;
        ui.plugins_ui.loaded_once = true;
        ui.plugins_ui.safe_mode_override = Some(SafeModePolicy::inactive());

        let js_host = Arc::new(JsPluginHost::new_for_test(tmp.root()));
        ui.lyrics_canvas_host
            .set_js_host_for_test(js_host, Some(tmp.root().join("plugins")));

        ui.smtc.title = "星海ターンテーブル".to_string();
        ui.smtc.artist = "AM-Light Studio".to_string();
        ui.smtc.album = "Midnight Vinyl Sessions".to_string();
        ui.smtc.status = "Playing".to_string();
        ui.smtc.duration_sec = 214.0;
        ui.set_test_playhead_sec(15.6);
        ui.smtc.artwork_url = Some(art_key.clone());
        ui.lyrics_view.smooth_palette = [
            Color { r: 0.24, g: 0.14, b: 0.42, a: 1.0 },
            Color { r: 0.94, g: 0.36, b: 0.34, a: 1.0 },
            Color { r: 0.20, g: 0.68, b: 0.94, a: 1.0 },
            Color { r: 0.10, g: 0.08, b: 0.16, a: 1.0 },
        ];
        ui.current_lyrics = Some(sample_synced_lyrics());
        ui.current_lyrics_key = "p4-proof".to_string();
        ui.show_lyrics_overlay = true;
        ui.lyrics_open_spring.snap(1.0);
        ui.banner_text = None;
        ui.banner_toast_spring.snap(0.0);

        // Render several frames through the real AppUi loop so the showcase JS runs end-to-end.
        for i in 0..8 {
            ui.set_test_playhead_sec(15.6 + (i as f64) * 0.016);
            ui.step_and_render_ex(&mut r, 0.016, false);
        }
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.lyrics_canvas_host.front().frame_seq >= 1,
            "showcase vinyl JS plugin must produce at least one valid frame (err={:?}, eval_us={})",
            ui.lyrics_canvas_host.last_error(),
            ui.lyrics_canvas_host.last_eval_us()
        );
        assert!(
            ui.lyrics_canvas_host.front().commands.len() >= 20,
            "expected rich vinyl showcase command list, got {}",
            ui.lyrics_canvas_host.front().commands.len()
        );

        let (bw, bh, bgra) = r.readback_backbuffer_bgra().expect("readback backbuffer");
        assert_eq!((bw, bh), (1280, 820));

        // Verify full frame is non-black.
        let mut non_black = 0usize;
        for px in bgra.chunks_exact(4).step_by(17) {
            if px[0] > 12 || px[1] > 12 || px[2] > 12 {
                non_black += 1;
            }
        }
        assert!(non_black > 5000, "rendered vinyl stage appears blank/black");

        // Verify the bottom Liquid Glass control bar samples non-uniform refracted color from
        // the vinyl/glow/lyrics rendered directly behind it.
        let bar = crate::lyrics_view::custom_bottom_bar_rect(RectF::new(0.0, 0.0, 1280.0, 820.0));
        let mut min_r = 255u8;
        let mut max_r = 0u8;
        let mut min_b = 255u8;
        let mut max_b = 0u8;
        let mut sum_rb_diff_left = 0i64;
        let mut sum_rb_diff_right = 0i64;
        let mut cnt_l = 0i64;
        let mut cnt_r = 0i64;
        let y0 = (bar.y as u32 + 10).min(bh - 1);
        let y1 = (bar.bottom() as u32).saturating_sub(10).min(bh - 1);
        let x0 = (bar.x as u32 + 24).min(bw - 1);
        let x1 = (bar.right() as u32).saturating_sub(24).min(bw - 1);
        let mid_x = (x0 + x1) / 2;
        for y in (y0..y1).step_by(2) {
            for x in (x0..x1).step_by(2) {
                let off = ((y * bw + x) * 4) as usize;
                let b = bgra[off];
                let r_ch = bgra[off + 2];
                min_r = min_r.min(r_ch);
                max_r = max_r.max(r_ch);
                min_b = min_b.min(b);
                max_b = max_b.max(b);
                if x < mid_x {
                    sum_rb_diff_left += (r_ch as i64) - (b as i64);
                    cnt_l += 1;
                } else {
                    sum_rb_diff_right += (r_ch as i64) - (b as i64);
                    cnt_r += 1;
                }
            }
        }
        assert!(
            max_r.saturating_sub(min_r) >= 24 && max_b.saturating_sub(min_b) >= 24,
            "bottom Liquid Glass bar should show non-uniform refracted color (R {min_r}..{max_r}, B {min_b}..{max_b})"
        );
        let left_bias = sum_rb_diff_left / cnt_l.max(1);
        let right_bias = sum_rb_diff_right / cnt_r.max(1);
        assert_ne!(
            left_bias, right_bias,
            "bottom Liquid Glass bar should vary across the warm-left / cool-right backdrop"
        );

        let proof_dir = std::env::var_os("AM_LIGHT_P4_PROOF_DIR").map(PathBuf::from);
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
            r.save_backbuffer_to_png(&dir.join("p4_lyrics_canvas_vinyl_liquid_1280x820.png"))
                .expect("save vinyl proof png");
        }

        // Open the Lyrics `•••` menu anchored to the custom bottom bar's dots button.
        let anchor = ui.lyrics_view.last_draw_dots_btn_rect;
        assert!(anchor.w > 8.0 && anchor.h > 8.0, "custom bottom bar must expose dots button");
        ui.context_menu = Some(ContextMenuState::new(
            anchor,
            ContextMenuTarget::NowPlaying,
            true,
        ));
        ui.context_menu_open_spring.snap(1.0);
        ui.settings.reduce_motion = true;
        for _ in 0..3 {
            ui.step_and_render_ex(&mut r, 0.016, false);
        }
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        // Hover the cascading "显示与外观选项" row to open its floating appearance submenu.
        let display_row = ui
            .context_menu
            .as_ref()
            .map(|c| c.display_row_rect)
            .unwrap_or_default();
        assert!(
            display_row.w > 10.0 && display_row.h > 10.0,
            "Lyrics ••• menu must expose Display & Appearance submenu row"
        );
        ui.on_mouse_move(
            display_row.x + display_row.w * 0.5,
            display_row.y + display_row.h * 0.5,
        );
        for _ in 0..2 {
            ui.step_and_render_ex(&mut r, 0.016, false);
        }
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions.iter().any(|h| matches!(
                h.action,
                crate::app_ui::UiAction::SetLyricsViewEngine(LyricsViewEngine::Builtin)
            )),
            "Lyrics ••• Display & Appearance submenu must expose Builtin engine option"
        );
        if let Some(ref dir) = proof_dir {
            r.save_backbuffer_to_png(&dir.join("p4_lyrics_canvas_menu_1280x820.png"))
                .expect("save menu proof png");
        }

        // Also render Settings -> Lyrics (with Safe Mode on to confirm amber override note).
        ui.context_menu = None;
        ui.show_lyrics_overlay = false;
        ui.lyrics_open_spring.snap(0.0);
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;
        ui.sidebar_open_spring.snap(1.0);
        ui.settings_nav.open_subpage_instant(SettingsSectionId::Lyrics);
        ui.step_and_render_ex(&mut r, 0.016, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions.iter().any(|h| matches!(
                h.action,
                crate::app_ui::UiAction::SetLyricsViewEngine(LyricsViewEngine::WebView { .. })
            )),
            "Settings -> Lyrics must expose WebView engine option"
        );
        if let Some(ref dir) = proof_dir {
            r.save_backbuffer_to_png(&dir.join("p4_lyrics_canvas_settings_1280x820.png"))
                .expect("save settings proof png");
        }

        // Verify Safe Mode renders the amber override note without mutating persisted settings.
        ui.plugins_ui.safe_mode_override = Some(SafeModePolicy::active_with(
            crate::plugins::SafeModeReason::CliFlag,
        ));
        ui.step_and_render_ex(&mut r, 0.016, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert_eq!(
            ui.settings.lyrics_view_engine,
            LyricsViewEngine::Canvas {
                plugin_id: SHOWCASE_CANVAS_PLUGIN_ID.to_string()
            },
            "Safe Mode render must never overwrite persisted lyrics_view_engine"
        );

        ui.lyrics_canvas_host.unload_active();
        ui.lyrics_canvas_host.release_gpu_resources();
        drop(ui);
        drop(r);
        destroy_offscreen_window(hwnd, com_init);
    }

    #[test]
    fn webview_stage_mounted_skips_placeholder_card() {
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
                w!("AMLightWebViewStageTest"),
                WS_POPUP,
                -32000,
                -32000,
                640,
                360,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut r = D2DRenderer::new(hwnd, 640, 360, 1.0).expect("D2DRenderer::new");
        let rect = RectF::new(0.0, 0.0, 640.0, 360.0);
        let mounting = WebViewStageRenderContext {
            rect,
            plugin_id: "com.example.stage",
            title: "Song",
            artist: "Artist",
            is_playing: true,
            position_sec: 12.0,
            duration_sec: 180.0,
            glass_off: false,
            is_mounted: false,
            status_message: Some("正在启动 WebView2 歌词舞台…"),
        };
        let mounted = WebViewStageRenderContext {
            is_mounted: true,
            status_message: None,
            ..mounting
        };
        r.begin_draw(Color::rgba(0, 0, 0, 1.0));
        assert_eq!(
            on_render_webview_stage(&mut r, &mounting),
            WebViewStageOutcome::PlaceholderShown
        );
        assert_eq!(
            on_render_webview_stage(&mut r, &mounted),
            WebViewStageOutcome::Rendered
        );
        r.end_draw_and_present(false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        drop(r);
        destroy_offscreen_window(hwnd, com_init);
    }
}
