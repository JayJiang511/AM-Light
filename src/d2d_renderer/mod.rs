#![cfg(target_os = "windows")]

#[cfg(feature = "full-app")]
use crate::custom_bg::{CustomBgConfig, CustomBgEngine, CustomBgMediaKind, CustomBgMode};
use crate::liquid_glass_gpu::{
    DitherAmbientParams, DitherSurfaceSlot, GlassBackdropSlot, GlassRenderError,
    GlassSurfaceParams, LiquidGlassGpu, LiquidGlassTuning, SidebarCompositeParams,
};
use crate::theme::{Color, RectF, Theme};
use std::cell::Cell;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR, D2D1_ALPHA_MODE_IGNORE,
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_BORDER_MODE_HARD,
    D2D1_BORDER_MODE_SOFT, D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_FILL_MODE_WINDING, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_POINT_2U, D2D_RECT_F,
    D2D_RECT_U, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionEffect, IDCompositionEffectGroup,
    IDCompositionScaleTransform, IDCompositionTarget, IDCompositionTransform,
    IDCompositionTranslateTransform, IDCompositionVisual,
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_INHERIT,
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, DCOMPOSITION_BORDER_MODE_INHERIT,
    DCOMPOSITION_BORDER_MODE_SOFT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D12DAffineTransform, CLSID_D2D1ArithmeticComposite, CLSID_D2D1Border,
    CLSID_D2D1ColorMatrix, CLSID_D2D1Crop, CLSID_D2D1DisplacementMap, CLSID_D2D1GaussianBlur,
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1BitmapBrush1, ID2D1Device, ID2D1DeviceContext,
    ID2D1Effect, ID2D1Factory, ID2D1Factory1, ID2D1Geometry, ID2D1Image, ID2D1ImageBrush,
    ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RadialGradientBrush, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE,
    D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE, D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_ARITHMETICCOMPOSITE_PROP_CLAMP_OUTPUT, D2D1_ARITHMETICCOMPOSITE_PROP_COEFFICIENTS,
    D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_BORDER_EDGE_MODE_CLAMP,
    D2D1_BORDER_EDGE_MODE_WRAP, D2D1_BORDER_PROP_EDGE_MODE_X, D2D1_BORDER_PROP_EDGE_MODE_Y,
    D2D1_BUFFER_PRECISION_16BPC_FLOAT, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_CAP_STYLE_ROUND,
    D2D1_CHANNEL_SELECTOR_G,
    D2D1_CHANNEL_SELECTOR_R, D2D1_COLORMATRIX_PROP_COLOR_MATRIX,
    D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED, D2D1_COLOR_SPACE_SRGB, D2D1_COMBINE_MODE_EXCLUDE,
    D2D1_CROP_PROP_RECT, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DISPLACEMENTMAP_PROP_SCALE,
    D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT, D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_1_0, D2D1_GAMMA_2_2,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED,
    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE, D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION,
    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION, D2D1_IMAGE_BRUSH_PROPERTIES,
    D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_LINE_JOIN_ROUND, D2D1_PRIMITIVE_BLEND_COPY, D2D1_PRIMITIVE_BLEND_SOURCE_OVER,
    D2D1_PROPERTY_PRECISION, D2D1_PROPERTY_TYPE_BLOB, D2D1_PROPERTY_TYPE_BOOL,
    D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_MATRIX_3X2,
    D2D1_PROPERTY_TYPE_UINT32, D2D1_PROPERTY_TYPE_VECTOR4, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFactory3, IDWriteFactory5,
    IDWriteFontCollection, IDWriteFontFallback, IDWriteInMemoryFontFileLoader, IDWriteInlineObject,
    IDWriteRenderingParams, IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextFormat3,
    IDWriteTextLayout, IDWriteTextLayout1, IDWriteTypography,
    DWRITE_AUTOMATIC_FONT_AXES_OPTICAL_SIZE, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_SLASHED_ZERO, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT,
    DWRITE_GRID_FIT_MODE_DISABLED, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_PIXEL_GEOMETRY_FLAT,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_ALPHA_MODE_UNSPECIFIED,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter3, IDXGIDevice, IDXGIDevice1, IDXGIDevice3, IDXGIFactory2, IDXGISurface,
    IDXGISwapChain1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_PRESENT, DXGI_PRESENT_PARAMETERS,
    DXGI_QUERY_VIDEO_MEMORY_INFO, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_DISCARD, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SWAP_EFFECT_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
use windows::Win32::Graphics::Gdi::{AddFontResourceExW, RemoveFontResourceExW, FR_PRIVATE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows_numerics::{Matrix3x2, Vector2};

/// Exact cache key for the baked frosted-sidebar right-content reflection bitmap so changes to
/// surface style, opacity, tint, or frosted resolution never serve a stale cached composite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SidebarReflectBakedKey {
    fp: u64,
    src_x_px: u32,
    src_y_px: u32,
    cap_w: u32,
    cap_h: u32,
    down_w: u32,
    down_h: u32,
    is_light: bool,
    render_tier: u8,
    surface_style: u8,
    sb_base_alpha_bits: u32,
    frosted_res_bits: u32,
    frosted_tint_bits: [u32; 4],
}

/// Official open-source Inter v4.1 Variable Font (SIL OFL 1.1 — `assets/fonts/OFL.txt`).
pub const INTER_FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");
pub const INTER_FONT_FAMILY: &str = "Inter Variable Text";

/// Preferred clean sans-serif CJK / ideographic font fallback chain for synced lyrics.
/// Bundled Inter remains primary for Latin/numerals; DirectWrite falls back through this
/// prioritized chain for CJK / Han / Kana / Hangul at crisp Medium weight (`500`).
pub const LYRICS_CJK_PREFERRED_FONTS: &[&str] = &[
    "PingFang SC",
    "HarmonyOS Sans SC",
    "MiSans",
    "Source Han Sans SC",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Microsoft YaHei UI",
    "Yu Gothic UI",
];

/// Crisp Medium weight for CJK / ideographic lyrics (avoids heavy `700` Bold stroke bloat on
/// Microsoft YaHei UI and matches Apple Music's clean Medium/SemiBold CJK lyric typography).
pub const LYRICS_CJK_FONT_WEIGHT: u16 = 500;
/// Standard crisp Bold weight for Inter Variable Latin lyrics.
pub const LYRICS_LATIN_FONT_WEIGHT: u16 = 700;
/// +14% optical scale factor for CJK / ideographic lyrics matching reference readability & proportions.
pub const LYRICS_CJK_SIZE_SCALE: f32 = 1.14;

/// Default gentle right-to-left marquee scroll speed (DIPs/sec) for overflowing track titles.
pub const MARQUEE_DEFAULT_SPEED_DIP_S: f32 = 30.0;
/// Seamless horizontal spacing (DIPs) between end of title and start of the repeated loop copy.
pub const MARQUEE_DEFAULT_GAP_DIP: f32 = 44.0;
/// Exact rest pause duration (seconds) after completing one full revolution.
pub const MARQUEE_DEFAULT_PAUSE_SEC: f32 = 3.0;
/// Smooth horizontal alpha-gradient fade width (DIPs) at overflowing marquee edges.
pub const MARQUEE_EDGE_FADE_DIP: f32 = 18.0;

/// Pure, unit-testable marquee scroll evaluator for overflowing single-line track titles.
///
/// - When `text_w <= box_w` (fits inside box) or invalid inputs, returns `(0.0, false)`.
/// - When `text_w > box_w`, each cycle scrolls smoothly right-to-left from `0.0` to
///   `loop_span = text_w + gap_dip` at `speed_dip_s` returning `(offset, true)`, then rests
///   at `(0.0, false)` for exactly `pause_sec` seconds after completing one full revolution.
pub fn eval_marquee_scroll(
    elapsed_sec: f32,
    text_w: f32,
    box_w: f32,
    speed_dip_s: f32,
    gap_dip: f32,
    pause_sec: f32,
) -> (f32, bool) {
    if !elapsed_sec.is_finite()
        || !text_w.is_finite()
        || !box_w.is_finite()
        || !speed_dip_s.is_finite()
        || !gap_dip.is_finite()
        || !pause_sec.is_finite()
    {
        return (0.0, false);
    }
    if box_w <= 0.0 || speed_dip_s <= 0.0 || text_w <= box_w + 0.5 || elapsed_sec < 0.0 {
        return (0.0, false);
    }
    let gap = gap_dip.max(0.0);
    let pause = pause_sec.max(0.0);
    let loop_span = text_w + gap;
    let scroll_dur = loop_span / speed_dip_s;
    let cycle_dur = scroll_dur + pause;
    if cycle_dur <= 1e-6 || scroll_dur <= 1e-6 {
        return (0.0, false);
    }
    let t = elapsed_sec.rem_euclid(cycle_dur);
    if t < scroll_dur {
        ((t * speed_dip_s).clamp(0.0, loop_span), true)
    } else {
        (0.0, false)
    }
}

/// Computes horizontal edge alpha-fade widths `(left_fade_dip, right_fade_dip)` for a marquee:
/// - Fitting (`text_w <= box_w`): `(0.0, 0.0)` (no edge mask).
/// - Overflowing at rest (`offset <= 0.5`): `(0.0, fade)` (flush sharp left edge, faded right edge).
/// - Overflowing while scrolling (`offset > 0.5`): smoothly ramps left fade in/out while keeping
///   the right edge softly faded over `~16-20 DIP` (clamped to `<= 28%` of `box_w`).
pub fn eval_marquee_edge_fades(
    offset: f32,
    text_w: f32,
    box_w: f32,
    gap_dip: f32,
    max_fade_dip: f32,
) -> (f32, f32) {
    if !offset.is_finite()
        || !text_w.is_finite()
        || !box_w.is_finite()
        || !gap_dip.is_finite()
        || !max_fade_dip.is_finite()
        || box_w <= 2.0
        || text_w <= box_w + 0.5
    {
        return (0.0, 0.0);
    }
    let fade = max_fade_dip.clamp(6.0, 28.0).min(box_w * 0.28);
    let loop_span = (text_w + gap_dip.max(0.0)).max(1.0);
    let off = offset.clamp(0.0, loop_span);
    let left_fade = if off <= 0.5 {
        0.0
    } else {
        let ramp_in = ((off - 0.5) / fade.max(4.0)).clamp(0.0, 1.0);
        let ramp_out = ((loop_span - off) / fade.max(4.0)).clamp(0.0, 1.0);
        fade * ramp_in.min(ramp_out)
    };
    (left_fade, fade)
}

/// Returns the time in seconds until the marquee next needs animation frames:
/// - `None` if text fits statically inside `box_w` (never scrolls),
/// - `Some(0.0)` while actively scrolling right-to-left,
/// - `Some(rem_sec)` while resting in the 3-second pause after completing a cycle.
pub fn eval_marquee_next_wake_sec(
    elapsed_sec: f32,
    text_w: f32,
    box_w: f32,
    speed_dip_s: f32,
    gap_dip: f32,
    pause_sec: f32,
) -> Option<f32> {
    if !elapsed_sec.is_finite()
        || !text_w.is_finite()
        || !box_w.is_finite()
        || !speed_dip_s.is_finite()
        || !gap_dip.is_finite()
        || !pause_sec.is_finite()
        || box_w <= 0.0
        || speed_dip_s <= 0.0
        || text_w <= box_w + 0.5
    {
        return None;
    }
    if elapsed_sec < 0.0 {
        return Some(-elapsed_sec);
    }
    let loop_span = text_w + gap_dip.max(0.0);
    let scroll_dur = loop_span / speed_dip_s;
    let cycle_dur = scroll_dur + pause_sec.max(0.0);
    if cycle_dur <= 1e-6 || scroll_dur <= 1e-6 {
        return None;
    }
    let t = elapsed_sec.rem_euclid(cycle_dur);
    if t < scroll_dur {
        Some(0.0)
    } else {
        Some((cycle_dur - t).max(0.0))
    }
}

#[inline]
fn is_cjk_lyrics_glyph(c: char) -> bool {
    crate::viz_support::is_cjk_char(c)
        || matches!(
            c as u32,
            0x3000..=0x303F // CJK Symbols & Punctuation (`、`, `。`, `「`, `」`, `《`, `》`)
                | 0xFE30..=0xFE4F // CJK Compatibility Forms
                | 0xFF00..=0xFF60 // Fullwidth ASCII / Punctuation
        )
}


mod arc_ring;
mod aurora_and_media;
mod core;
mod glass;
pub mod lyrics_glyphs;
mod squircle;
mod text_and_lyrics;
mod types;
mod language_fonts;
pub(crate) use language_fonts::LanguageFontSet;

pub use arc_ring::{
    eval_indeterminate_arc_geometry, eval_progress_arc_geometry, ProgressArcGeometry,
    ProgressArcKind,
};

pub use crate::window_transition::{
    MinimizeCommandDecision, WindowRectDip, WindowTransitionKind, WindowTransitionSample,
    WindowTransitionState,
};
pub use squircle::{
    build_asymmetric_continuous_rounded_rect_path, build_continuous_rounded_rect_path,
    clamp_asymmetric_radii, clamp_continuous_radius, continuous_corner_diagonal_inset,
    is_exact_circle_rect, quantize_squircle_key, ContinuousRectPath, CubicSeg2D, PathCmd2D,
    APPLE_CONTINUOUS_ARC_FULLNESS, APPLE_CONTINUOUS_SHOULDER_MULT, APPLE_CONTINUOUS_SMOOTHING,
};
pub use types::*;
pub(crate) use types::{
    build_merged_custom_font_collection, probe_custom_font_file, register_gdi_private_font,
};

pub struct D2DRenderer {
    pub d2d_factory: ID2D1Factory1,
    d3d_device: ID3D11Device,
    d3d_video_support: bool,
    mf_dxgi_device_manager: Option<IMFDXGIDeviceManager>,
    mf_dxgi_reset_token: u32,
    pub dxgi_device: IDXGIDevice,
    dxgi_adapter3: Option<IDXGIAdapter3>,
    pub d2d_device: ID2D1Device,
    pub gpu_staging_dirty: bool,
    pub dc: ID2D1DeviceContext,
    pub swap_chain: IDXGISwapChain1,
    pub dcomp_device: Option<IDCompositionDevice>,
    pub dcomp_target: Option<IDCompositionTarget>,
    pub dcomp_visual: Option<IDCompositionVisual>,
    dcomp_scale_xform: Option<IDCompositionScaleTransform>,
    dcomp_translate_xform: Option<IDCompositionTranslateTransform>,
    dcomp_transform_group: Option<IDCompositionTransform>,
    dcomp_effect_group: Option<IDCompositionEffectGroup>,
    dcomp_window_fx_attached: bool,
    dcomp_window_opacity_attached: bool,
    pub premultiplied_swapchain: bool,
    pub needs_dcomp_commit: bool,
    pub swap_buffer_count: u32,
    pub target_bitmap: Option<ID2D1Bitmap1>,
    pub dwrite: IDWriteFactory,
    custom_font_collection: Option<IDWriteFontCollection>,
    system_font_fallback: Option<IDWriteFontFallback>,
    lyrics_font_fallback: Option<IDWriteFontFallback>,
    lyrics_cjk_fallback_chain: Vec<String>,
    mono_typography: Option<IDWriteTypography>,
    bundled_inter_family: String,
    bundled_inter_loaded: bool,
    in_memory_font_loader: Option<IDWriteInMemoryFontFileLoader>,
    lyrics_text_params: Option<IDWriteRenderingParams>,
    lyrics_subpixel_mode: bool,
    pub wic: IWICImagingFactory,
    pub solid_brush: ID2D1SolidColorBrush,
    pub round_stroke: windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle,
    pub blur_effect: Option<ID2D1Effect>,
    pub glass_crop_effect: Option<ID2D1Effect>,
    pub glass_vibrancy_effect: Option<ID2D1Effect>,
    glass_top_downscale_effect: Option<ID2D1Effect>,
    glass_bot_downscale_effect: Option<ID2D1Effect>,
    glass_local_downscale_effect: Option<ID2D1Effect>,
    glass_bot_blur_effect: Option<ID2D1Effect>,
    glass_bot_vibrancy_effect: Option<ID2D1Effect>,
    glass_border_effect: Option<ID2D1Effect>,
    glass_bot_bg_scale_effect: Option<ID2D1Effect>,
    glass_bot_border_effect: Option<ID2D1Effect>,
    glass_local_scale_effect: Option<ID2D1Effect>,
    glass_local_border_effect: Option<ID2D1Effect>,
    glass_bg_scale_effect: Option<ID2D1Effect>,
    glass_disp_xform_effect: Option<ID2D1Effect>,
    glass_disp_border_effect: Option<ID2D1Effect>,
    glass_disp_g_effect: Option<ID2D1Effect>,
    pub line_blur_effect: Option<ID2D1Effect>,
    line_blur_effect_2: Option<ID2D1Effect>,
    line_blur_slot_cursor: Cell<u8>,
    dc_flush_seq: Cell<u64>,
    pub trans_bg_blur_effect: Option<ID2D1Effect>,
    pub trans_fg_blur_effect: Option<ID2D1Effect>,
    pub glow_blur_effect: Option<ID2D1Effect>,
    pub glow_inner_blur_effect: Option<ID2D1Effect>,
    pub glow_outer_alpha_effect: Option<ID2D1Effect>,
    pub glow_inner_alpha_effect: Option<ID2D1Effect>,
    pub mesh_blur_effect: Option<ID2D1Effect>,
    mesh_vibrancy_effect: Option<ID2D1Effect>,
    mesh_upscale_effect: Option<ID2D1Effect>,
    mesh_dither_border_effect: Option<ID2D1Effect>,
    mesh_dither_composite_effect: Option<ID2D1Effect>,
    mesh_dither_bmp: Option<ID2D1Bitmap1>,
    mesh_dither_bound: Cell<bool>,
    supports_fp16_effects: bool,
    lyrics_aurora_pipeline: LyricsAuroraPipeline,
    visual_render_tier: VisualRenderTier,
    aurora_opt: aurora_and_media::AuroraOptState,
    mesh_feather_brush: Option<ID2D1RadialGradientBrush>,
    mesh_feather_brush_legacy: Option<ID2D1RadialGradientBrush>,
    cherenkov_brush: Option<ID2D1RadialGradientBrush>,
    glass_caustic_brush: Option<ID2D1RadialGradientBrush>,
    glass_image_brush: Option<ID2D1ImageBrush>,
    window_rim_brush: Option<ID2D1LinearGradientBrush>,
    glass_vrim_brush: Option<ID2D1LinearGradientBrush>,
    glass_vrim_hover_brush: Option<ID2D1LinearGradientBrush>,
    glass_inner_gleam_brush: Option<ID2D1LinearGradientBrush>,
    /// Pre-cached directional hover border gradient highlight brushes for FrostedGlass & Solid (0 allocs/frame).
    hover_border_grad_dark: Option<ID2D1LinearGradientBrush>,
    hover_border_grad_light: Option<ID2D1LinearGradientBrush>,
    linear_grad_cache: std::cell::RefCell<IndexLru<(u8, u64), ID2D1LinearGradientBrush>>,
    radial_glow_cache: std::cell::RefCell<IndexLru<u64, ID2D1RadialGradientBrush>>,
    squircle_geom_cache: std::cell::RefCell<IndexLru<(u16, u16, u16), ID2D1PathGeometry>>,
    asymmetric_squircle_geom_cache:
        std::cell::RefCell<IndexLru<(u16, u16, u16, u16, u16, u16), ID2D1PathGeometry>>,
    squircle_geom_builds: std::cell::Cell<u64>,
    icon_geom_cache: std::cell::RefCell<HashMap<IconGeomKind, ID2D1PathGeometry>>,

    // Cached exterior corner mask geometry for custom rounded window silhouette
    corner_cutout_key: (u32, u32, u16),
    corner_cutout_geom: Option<ID2D1PathGeometry>,

    // Reusable tight local 0.5x popup/overlay scratch bitmaps + strip-sized offscreen glass targets (7x VRAM cut!)
    glass_capture_bmp: Option<ID2D1Bitmap1>,
    glass_cap_w: u32,
    glass_cap_h: u32,
    glass_local_half_blurred: Option<ID2D1Bitmap1>,
    glass_local_half_w: u32,
    glass_local_half_h: u32,
    glass_local_fallback_pending_flush: Cell<bool>,
    // Full-window fallback snapshot (allocated ONLY when `!use_strips`)
    glass_frame_snapshot: Option<ID2D1Bitmap1>,
    glass_snap_w: u32,
    glass_snap_h: u32,
    glass_blurred_snapshot: Option<ID2D1Bitmap1>,
    glass_half_w: u32,
    glass_half_h: u32,
    // Strip-sized top & bottom glass targets (`W × copy_top_px` and `W × bot_copy_h` -> 20.4 MB -> ~2.7 MB!)
    glass_top_snap: Option<ID2D1Bitmap1>,
    glass_top_snap_w: u32,
    glass_top_snap_h: u32,
    glass_top_blurred: Option<ID2D1Bitmap1>,
    glass_top_half_w: u32,
    glass_top_half_h: u32,
    glass_bot_snap: Option<ID2D1Bitmap1>,
    glass_bot_snap_w: u32,
    glass_bot_snap_h: u32,
    glass_bot_blurred: Option<ID2D1Bitmap1>,
    glass_bot_half_w: u32,
    glass_bot_half_h: u32,
    glass_strip_top_px: u32,
    glass_strip_bot_px: u32,
    glass_copy_top_px: u32,
    glass_copy_bot_px: u32,
    glass_snapshot_active: bool,
    glass_snapshot_strip_mode: bool,
    glass_snapshot_write_gen: u64,
    glass_batch_bounded_bg: Option<ID2D1Image>,
    glass_batch_bg_key: Option<(usize, u32, u32, u32, u32)>,
    glass_batch_bounded_top: Option<ID2D1Image>,
    glass_batch_top_key: Option<(usize, u32, u32, u32, u32)>,
    glass_batch_bounded_bot: Option<ID2D1Image>,
    glass_batch_bot_key: Option<(usize, u32, u32, u32, u32, u32)>,
    glass_effect_pool: Vec<GlassEffectSlot>,
    glass_effect_cursor: usize,
    glass_effect_overflow_used: bool,
    glass_top_solid_bg: Option<Color>,
    glass_top_x_spans_px: [(u32, u32); 2],
    glass_top_x_span_count: u8,
    glass_bot_x_span_px: Option<(u32, u32)>,
    glass_cache_valid_top: bool,
    glass_cache_valid_bot: bool,
    glass_cache_w_px: u32,
    glass_cache_h_px: u32,
    glass_cache_dpi_q: u32,
    glass_cache_lyrics_sheet: bool,
    glass_cache_surface_style: UiSurfaceStyle,
    glass_cache_frosted_res_q: u32,
    glass_cache_top_px: u32,
    glass_cache_bot_px: u32,
    glass_cache_top_x_spans_px: [(u32, u32); 2],
    glass_cache_top_x_span_count: u8,
    glass_cache_bot_x_span_px: Option<(u32, u32)>,
    frame_stats: std::cell::Cell<RenderFrameStats>,
    total_d2d_end_draw_errors: std::cell::Cell<u64>,
    glass_refraction_blend: f32,
    lyrics_latin_letter_spacing: LyricsLatinLetterSpacing,
    lyrics_font_style: LyricsFontStyle,
    lyrics_custom_font_attempted_path: String,
    lyrics_latin_custom_font_attempted_path: String,
    language_fonts: LanguageFontSet,
    lyrics_font_rev: u64,
    lyrics_custom_font_rev: u64,
    lyrics_custom_font_collection: Option<IDWriteFontCollection>,
    lyrics_custom_font_has_cjk: bool,
    lyrics_gdi_private_font_path: Option<HSTRING>,
    lyrics_latin_gdi_private_font_path: Option<HSTRING>,
    glass_disp_maps: IndexLru<(u16, u16, u16), (ID2D1Bitmap1, u32, u32)>,
    liquid_glass_gpu: Option<LiquidGlassGpu>,
    glass_gpu_snapshot_ready: bool,
    glass_gpu_top_w: u32,
    glass_gpu_top_h: u32,
    glass_gpu_bot_w: u32,
    glass_gpu_bot_h: u32,
    glass_tuning: LiquidGlassTuning,
    glass_shadow_scale: f32,
    surface_style: UiSurfaceStyle,
    frosted_glass_opacity: f32,
    frosted_glass_resolution: f32,
    frosted_glass_border_light: bool,
    light_mode: bool,
    #[cfg(feature = "full-app")]
    custom_bg_engine: CustomBgEngine,
    glass_anim_states: std::cell::RefCell<HashMap<u64, GlassAnimState>>,
    last_glass_surface_rects: std::cell::RefCell<Vec<RectF>>,
    frame_counter: u64,

    // Bounded O(1) LRU offscreen premultiplied bitmaps for true GPU Gaussian depth-of-field lyrics blur
    lyrics_bmp_track: String,
    lyrics_bmp_cache: IndexLru<LyricsLineBmpKey, CachedLyricsLineBmp>,

    // Reusable 2-slot active-line glyph bloom bitmaps + 320x320 rotating album-art mesh bitmaps + playlist diff row pool
    pub active_glow_slots: [ActiveGlowSlot; 2],
    pub row_fx_slots: Vec<RowFxSlot>,
    lyrics_mesh_bmp: Option<ID2D1Bitmap1>,
    lyrics_mesh_out_bmp: Option<ID2D1Bitmap1>,
    mesh_last_bake_at: Option<std::time::Instant>,
    mesh_last_fallback_bake_at: Option<std::time::Instant>,
    mesh_last_art_stem: String,
    mesh_last_free_blur: bool,
    mesh_last_pipeline: LyricsAuroraPipeline,
    mesh_aurora_bake_seq: u64,
    fade_mask_key: Option<(i32, i32, i32, i32, i32, i32)>,
    fade_mask_brush: Option<ID2D1LinearGradientBrush>,
    marquee_mask_key: Option<(i32, i32, i32, i32, i32, u32, bool)>,
    marquee_mask_brush: Option<ID2D1LinearGradientBrush>,
    marquee_shadow_brush: Option<ID2D1LinearGradientBrush>,
    // Cached GPU resources for frosted sidebar ambient right-content reflection (zero per-frame allocs!)
    sidebar_reflect_crop_effect: Option<ID2D1Effect>,
    sidebar_reflect_down_effect: Option<ID2D1Effect>,
    sidebar_reflect_blur_effect: Option<ID2D1Effect>,
    sidebar_reflect_vibrancy_effect: Option<ID2D1Effect>,
    sidebar_reflect_mask_brush: Option<ID2D1LinearGradientBrush>,
    sidebar_reflect_cap_bmp: Option<ID2D1Bitmap1>,
    sidebar_reflect_cap_w: u32,
    sidebar_reflect_cap_h: u32,
    sidebar_reflect_cap_premul: bool,
    sidebar_reflect_down_bmp: Option<ID2D1Bitmap1>,
    sidebar_reflect_down_w: u32,
    sidebar_reflect_down_h: u32,
    sidebar_reflect_baked_bmp: Option<ID2D1Bitmap1>,
    sidebar_reflect_baked_w: u32,
    sidebar_reflect_baked_h: u32,
    sidebar_reflect_baked_alloc_gen: u64,
    sidebar_reflect_baked_gen: u64,
    sidebar_reflect_baked_key: Option<SidebarReflectBakedKey>,
    motion_textures: HashMap<String, MotionTextureEntry>,
    motion_lru_clock: u64,

    // Reusable bitmap + ring-buffer cursor for Spek waterfall (O(1) single-column GPU uploads!)
    pub waterfall_bmp: Option<ID2D1Bitmap1>,
    pub waterfall_pixels: Vec<u8>,
    pub waterfall_col_buf: Vec<u8>,
    pub waterfall_w: u32,
    pub waterfall_h: u32,
    pub waterfall_head_col: u32,
    pub waterfall_scroll_acc: f32,
    pub waterfall_display_max_hz: f32,
    viz_surfaces: Vec<Option<(u32, u32, ID2D1Bitmap1)>>,
    d3d_feature_level: D3D_FEATURE_LEVEL,
    d3d_is_warp: bool,
    viz_shaders_gpu: Option<crate::viz_shaders_gpu::VizShadersGpu>,
    viz_shaders_gpu_failed: bool,
    viz_shaders_profile: crate::viz_shader_cache::ShaderProfile,
    audiolink_gpu: Option<crate::viz_audiolink_gpu::AudioLinkGpu>,
    audiolink_gpu_failed: bool,
    audiolink_shader_profile: crate::viz_shader_cache::ShaderProfile,
    audiolink_curved_stage_unavailable: bool,

    font_cache: HashMap<FontKey, IDWriteTextFormat>,
    ellipsis_cache: HashMap<FontKey, IDWriteInlineObject>,
    text_layout_cache: IndexLru<u64, IDWriteTextLayout>,
    marquee_layout_cache: IndexLru<u64, (IDWriteTextLayout, f32)>,
    /// Lightweight numeric-only single-line width cache (zero COM objects retained!).
    text_width_cache: IndexLru<u64, f32>,

    thumb_cache: HashMap<String, CachedArtwork>,
    hero_cache: HashMap<String, CachedArtwork>,
    art_lru_clock: Cell<u64>,
    art_upload_gen: u64,
    seen_art_stems: std::collections::HashSet<String>,
    last_art_fade_at: Option<std::time::Instant>,

    pub width_px: u32,
    pub height_px: u32,
    pub dpi_scale: f32,
    offscreen_base_scale: f32,
    pub lyrics_blur_downsample: bool,
    lyrics_blur_downsample_explicit_off: bool,
    pub aggressive_memory_release: bool,
    lyrics_trans_bg_96: Option<ID2D1Bitmap1>,
    lyrics_trans_fg_bmp: Option<ID2D1Bitmap1>,
    lyrics_trans_half_bg: Option<ID2D1Bitmap1>,
    lyrics_trans_half_fg: Option<ID2D1Bitmap1>,
    lyrics_trans_w: u32,
    lyrics_trans_h: u32,
    lyrics_trans_half_w: u32,
    lyrics_trans_half_h: u32,
    in_lyrics_transition_sheet: bool,
    pub pending_capture_path: Option<std::path::PathBuf>,
    backbuffer_rotated_after_present: std::cell::Cell<bool>,
    dirty_state: std::cell::RefCell<DirtyPresentationState>,
}

#[inline]
fn pt2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn to_d2d_color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

pub fn to_d2d_rect(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}

#[inline]
fn mat5x4_bytes(m: [f32; 20]) -> [u8; 80] {
    let mut b = [0u8; 80];
    for (i, f) in m.iter().enumerate() {
        b[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
    }
    b
}

#[inline]
fn mat3x2_bytes(m: Matrix3x2) -> [u8; 24] {
    let vals = [m.M11, m.M12, m.M21, m.M22, m.M31, m.M32];
    let mut b = [0u8; 24];
    for (i, f) in vals.iter().enumerate() {
        b[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
    }
    b
}

/// Composes two Direct2D row-vector affine matrices (`local * parent`), applying `local` first
/// and then `parent`.
#[inline]
fn mat3x2_mul(local: &Matrix3x2, parent: &Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: local.M11 * parent.M11 + local.M12 * parent.M21,
        M12: local.M11 * parent.M12 + local.M12 * parent.M22,
        M21: local.M21 * parent.M11 + local.M22 * parent.M21,
        M22: local.M21 * parent.M12 + local.M22 * parent.M22,
        M31: local.M31 * parent.M11 + local.M32 * parent.M21 + parent.M31,
        M32: local.M31 * parent.M12 + local.M32 * parent.M22 + parent.M32,
    }
}

#[inline]
fn vec4_bytes(v: [f32; 4]) -> [u8; 16] {
    let mut b = [0u8; 16];
    for (i, f) in v.iter().enumerate() {
        b[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
    }
    b
}

/// Converts a signed finite `f32` to an IEEE-754 binary16 half-float (`u16`)
/// for `DXGI_FORMAT_R16G16B16A16_FLOAT` displacement maps and signed spatial dither tiles
/// (exact `0.0 -> 0x0000`, `0.5 -> 0x3800`, `1.0 -> 0x3C00`, `-0.5 -> 0xB800`, `-1.0 -> 0xBC00`).
#[inline]
fn f32_to_f16_bits(x: f32) -> u16 {
    let raw_bits = x.to_bits();
    let sign = ((raw_bits >> 16) & 0x8000) as u16;
    let ax = x.abs();
    if ax.is_nan() {
        return 0x7E00;
    }
    if ax.is_infinite() {
        return sign | 0x7C00;
    }
    if ax == 0.0 {
        return sign;
    }
    let bits = ax.to_bits();
    let exp32 = ((bits >> 23) & 0xFF) as i32;
    let mant32 = bits & 0x007F_FFFF;
    if exp32 <= 112 {
        if exp32 < 102 {
            return sign;
        }
        let full_mant = 0x0080_0000u32 | mant32;
        let shift = (126 - exp32) as u32;
        let rounded = full_mant + (1u32 << (shift - 1));
        return sign | ((rounded >> shift) as u16);
    }
    let mut exp16 = exp32 - 127 + 15;
    let mant_round = mant32 + 0x1000;
    let mant16 = if mant_round >= 0x0080_0000 {
        exp16 += 1;
        0u32
    } else {
        (mant_round >> 13) & 0x03FF
    };
    if exp16 >= 31 {
        // Saturate finite overflow to max finite binary16 (65504.0) to avoid Inf in GPU shaders
        return sign | 0x7BFF;
    }
    sign | (((exp16 as u16) & 0x1F) << 10) | (mant16 as u16)
}

/// Generates a tileable `dim x dim` zero-mean signed triangular-PDF spatial dither tile
/// (`[r, g, b, 0.0]`) scaled to `[-amp / 255.0, +amp / 255.0]` using two orthogonal
/// Interleaved Gradient Noise (IGN) sequences (`t = u1 + u2 - 1.0`).
///
/// The returned samples are strictly zero-mean (no DC brightness shift) and bounded within
/// `[-amp / 255.0, +amp / 255.0]` with `A = 0.0` so adding them to an FP16 color surface before
/// 8-bit backbuffer quantization eliminates smooth-gradient color banding without altering alpha.
pub fn generate_triangular_dither_f32_tile(dim: usize, amp: f32) -> Vec<[f32; 4]> {
    if dim == 0 {
        return Vec::new();
    }
    let n = dim * dim;
    let scale = if amp.is_finite() {
        amp.max(0.0) / 255.0
    } else {
        0.0
    };
    #[inline]
    fn ign(x: f32, y: f32) -> f32 {
        let f = (0.067_110_56_f32 * x + 0.005_837_15_f32 * y).fract();
        (52.982_918_9_f32 * f).fract()
    }
    let mut raw = Vec::with_capacity(n);
    let mut sum = 0.0f64;
    for iy in 0..dim {
        let fy = iy as f32;
        for ix in 0..dim {
            let fx = ix as f32;
            let u1 = ign(fx, fy);
            let u2 = ign(fy + 37.0, fx + 17.0);
            let t = u1 + u2 - 1.0;
            raw.push(t);
            sum += t as f64;
        }
    }
    let mean = (sum / (n as f64)) as f32;
    let mut peak = 0.0f32;
    for t in &mut raw {
        *t -= mean;
        peak = peak.max(t.abs());
    }
    // Preserve exact zero-mean while guaranteeing every sample stays strictly within [-1.0, +1.0]
    let norm = if peak > 1.0 { 1.0 / peak } else { 1.0 };
    raw.into_iter()
        .map(|t| {
            let d = (t * norm * scale).clamp(-scale, scale);
            [d, d, d, 0.0]
        })
        .collect()
}

/// Quantized stable animation key for a glass button/pill rectangle (8-DIP buckets so slight hover
/// scale inflation maps to the exact same elastic spring slot!).
#[inline]
fn glass_anim_key(r: RectF) -> u64 {
    let bx = (r.center_x() / 8.0).round() as i32 as u64 & 0xFFFF;
    let by = (r.center_y() / 8.0).round() as i32 as u64 & 0xFFFF;
    let bw = (r.w / 8.0).round() as i32 as u64 & 0xFFFF;
    let bh = (r.h / 8.0).round() as i32 as u64 & 0xFFFF;
    (bx << 48) | (by << 32) | (bw << 16) | bh
}

/// Steps one Liquid Glass hover/press/caustic spring state across `dt` seconds.
///
/// - When `!dt.is_finite() || dt >= 0.5` (e.g. `reduce_motion = true` passing `1.0`), snaps all
///   fields directly to their targets with `scale_vel = 0.0`.
/// - Otherwise clamps `dt_total` to `[0.001, 0.05]` and sub-steps the stiff underdamped elastic
///   `scale` spring (`omega = 24 rad/s`, `k = 576.0`, `zeta = 0.72`, `c = 34.56`) at `<= 4ms`
///   per substep so 24 Hz playback or frame-time spikes never cross Euler's stability boundary.
pub(crate) fn step_glass_spring_state(st: &mut GlassAnimState, dt: f32) {
    if !dt.is_finite() || dt >= 0.5 {
        st.hover_t = st.hover_target;
        st.press_t = st.press_target;
        st.scale = st.scale_target;
        st.scale_vel = 0.0;
        st.caustic_x = st.caustic_target_x;
        st.caustic_y = st.caustic_target_y;
        return;
    }

    let dt_total = dt.clamp(0.001, 0.05);
    let a_h = if st.hover_target > st.hover_t {
        1.0 - (-dt_total / 0.045).exp()
    } else {
        1.0 - (-dt_total / 0.115).exp()
    };
    let a_p = 1.0 - (-26.0 * dt_total).exp();
    let a_c = 1.0 - (-22.0 * dt_total).exp();

    st.hover_t += (st.hover_target - st.hover_t) * a_h;
    if (st.hover_target - st.hover_t).abs() < 0.004 {
        st.hover_t = st.hover_target;
    }
    st.press_t += (st.press_target - st.press_t) * a_p;
    if (st.press_target - st.press_t).abs() < 0.001 {
        st.press_t = st.press_target;
    }

    // Crisp underdamped elastic spring (omega = 24 rad/s, zeta = 0.72) for tactile Apple bounce,
    // sub-stepped at <= 4ms (matching Spring1D::step) to remain unconditionally stable at 20..240 Hz.
    let steps = ((dt_total / 0.004).ceil() as usize).clamp(1, 16);
    let h = dt_total / (steps as f32);
    for _ in 0..steps {
        let acc = (st.scale_target - st.scale) * 576.0 - st.scale_vel * 34.56;
        st.scale_vel += acc * h;
        st.scale += st.scale_vel * h;
    }
    if !st.scale.is_finite() || !st.scale_vel.is_finite() {
        st.scale = st.scale_target;
        st.scale_vel = 0.0;
    } else {
        st.scale = st.scale.clamp(0.85, 1.15);
    }
    if (st.scale - st.scale_target).abs() < 0.0005 && st.scale_vel.abs() < 0.005 {
        st.scale = st.scale_target;
        st.scale_vel = 0.0;
    }

    st.caustic_x += (st.caustic_target_x - st.caustic_x) * a_c;
    st.caustic_y += (st.caustic_target_y - st.caustic_y) * a_c;
    if (st.caustic_target_x - st.caustic_x).hypot(st.caustic_target_y - st.caustic_y) < 0.25 {
        st.caustic_x = st.caustic_target_x;
        st.caustic_y = st.caustic_target_y;
    }
}

impl Drop for D2DRenderer {
    fn drop(&mut self) {
        self.unbind_glass_effect_inputs();
        self.clear_window_transition_dcomp();
        self.dcomp_transform_group = None;
        self.dcomp_scale_xform = None;
        self.dcomp_translate_xform = None;
        self.dcomp_effect_group = None;
        self.release_lyrics_transition_surfaces();
        self.motion_textures.clear();
        self.viz_surfaces.clear();
        self.viz_shaders_gpu = None;
        self.audiolink_gpu = None;
        self.mf_dxgi_device_manager = None;
        unsafe {
            for slot in &mut self.glass_effect_pool {
                slot.disp_border.SetInput(0, None::<&ID2D1Image>, true);
                slot.disp_g.SetInput(1, None::<&ID2D1Image>, true);
            }
        }
        self.glass_effect_pool.clear();
        self.linear_grad_cache.borrow_mut().clear();
        self.radial_glow_cache.borrow_mut().clear();
        self.squircle_geom_cache.borrow_mut().clear();
        self.asymmetric_squircle_geom_cache.borrow_mut().clear();
        self.icon_geom_cache.borrow_mut().clear();
        #[cfg(feature = "full-app")]
        self.custom_bg_engine.release_all();
        self.glass_image_brush = None;
        self.glass_caustic_brush = None;
        self.hover_border_grad_dark = None;
        self.hover_border_grad_light = None;
        for slot in &mut self.active_glow_slots {
            unsafe {
                for eff in [
                    &slot.outer_blur_effect,
                    &slot.inner_blur_effect,
                    &slot.outer_alpha_effect,
                    &slot.inner_alpha_effect,
                ] {
                    if let Some(ref e) = eff {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            }
            slot.outer_blur_effect = None;
            slot.inner_blur_effect = None;
            slot.outer_alpha_effect = None;
            slot.inner_alpha_effect = None;
        }
        // Release all DirectWrite formats/layouts/collections referencing our in-memory font loader
        // before unregistering it from the shared DirectWrite factory!
        self.text_layout_cache.clear();
        self.marquee_layout_cache.clear();
        self.text_width_cache.clear();
        self.marquee_mask_brush = None;
        self.marquee_shadow_brush = None;
        self.sidebar_reflect_mask_brush = None;
        self.sidebar_reflect_cap_bmp = None;
        self.sidebar_reflect_down_bmp = None;
        self.sidebar_reflect_baked_bmp = None;
        self.sidebar_reflect_baked_key = None;
        if let Some(ref mut gpu) = self.liquid_glass_gpu {
            gpu.release_sidebar_composite_surfaces();
        }
        self.sidebar_reflect_crop_effect = None;
        self.sidebar_reflect_down_effect = None;
        self.sidebar_reflect_blur_effect = None;
        self.sidebar_reflect_vibrancy_effect = None;
        self.ellipsis_cache.clear();
        self.font_cache.clear();
        self.lyrics_font_fallback = None;
        self.lyrics_custom_font_collection = None;
        if let Some(gdi_path) = self.lyrics_gdi_private_font_path.take() {
            unsafe {
                let _ = RemoveFontResourceExW(&gdi_path, FR_PRIVATE.0, None);
            }
        }
        if let Some(gdi_path) = self.lyrics_latin_gdi_private_font_path.take() {
            unsafe {
                let _ = RemoveFontResourceExW(&gdi_path, FR_PRIVATE.0, None);
            }
        }
        self.language_fonts = LanguageFontSet::default();
        self.custom_font_collection = None;
        if let Some(loader) = self.in_memory_font_loader.take() {
            unsafe {
                let _ = self.dwrite.UnregisterFontFileLoader(&loader);
            }
        }
    }
}

#[cfg(test)]
mod tests;
