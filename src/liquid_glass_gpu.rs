#![cfg(target_os = "windows")]

//! Native Direct3D 11 HLSL Liquid Glass optical rendering engine.
//!
//! Combines:
//! - WebGL Apple Liquid Glass V2 optical model (`Oliverrr2424/webgl-apple-liquid-glass`):
//!   exact rounded-box / capsule / circle SDF, unbiased `softMax` continuous interior ridge normals
//!   (eliminating 45-degree corner creases), 6th-order superellipse optical field, one-sided exit
//!   edge-capture profile (single optical fold without contour kink), Snell-style bezel refraction,
//!   13-tap dual-filter mip pyramid for variable pre-blur + footprint-aware mip LOD, Beer-Lambert
//!   optical absorption, real-backdrop adaptive rim reflection, internal echo, per-pixel adaptive
//!   contrast interface hairline, and interactive liquid press-squash deformation.
//! - Cocos Shader Liquid Glass optical cues (`forum.cocos.org/t/topic/171941`):
//!   Snell-Descartes displacement-aligned RGB chromatic dispersion (zero-cost skip when disabled)
//!   and strictly vertical top/bottom contour specular arcs (top key + symmetric bottom bounce,
//!   tapering cleanly to quiet sides).
//! - High-precision 32-bit float HLSL + zero-mean IGN Triangular-PDF (TPDF) spatial dither pass
//!   for zero-banding sidebars, album-click expanding color backdrops, solid custom backgrounds,
//!   and airy rounded-rect cover shadows on standard 6-bit+FRC / 8-bit monitors.
//!
//! All D3D11 commands execute inside an isolated `ID3DDeviceContextState` (`SwapDeviceContextState`)
//! so Direct2D 1.1's cached D3D11 pipeline state is never clobbered.

use crate::theme::{Color, RectF};
use serde::{Deserialize, Serialize};
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11Device1, ID3D11DeviceContext,
    ID3D11DeviceContext1, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11Resource, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, ID3DDeviceContextState, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RTV_DIMENSION_TEXTURE2D,
    D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_TEX2D_RTV, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGISurface;

/// User-selectable Liquid Glass optical preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LiquidGlassStyle {
    /// Apple HIG two-variant automatic selection: Clear optics for floating bars/buttons/lyrics
    /// over visually rich media; Regular frosted optics for text-heavy popovers, menus, and modals.
    Auto,
    /// Clear optical lens across floating surfaces (minimal frost, vivid edge capture & dispersion).
    Clear,
    /// Softer frosted scattering with elevated legibility veil across surfaces.
    Frosted,
}

impl Default for LiquidGlassStyle {
    fn default() -> Self {
        Self::Auto
    }
}

impl LiquidGlassStyle {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Clear => 1,
            Self::Frosted => 2,
        }
    }
}

/// Global user-tunable optical parameters passed from `AppSettings` into `D2DRenderer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiquidGlassTuning {
    pub style: LiquidGlassStyle,
    /// Refraction & edge-capture strength multiplier (`0.0..=1.8`, default `1.0`).
    pub refraction_strength: f32,
    /// RGB chromatic dispersion multiplier (`0.0..=2.0`, default `1.0`).
    pub dispersion_strength: f32,
    /// Optional user glass base color glazed over every component tint (`None` = Auto neutral).
    pub user_tint: Option<GlassUserTint>,
}

/// User-chosen Liquid Glass base color and its glaze opacity (`0.0..=0.55`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassUserTint {
    pub rgb: [u8; 3],
    pub alpha: f32,
}

impl GlassUserTint {
    pub const MAX_ALPHA: f32 = 0.55;
    pub const DEFAULT_ALPHA: f32 = 0.16;

    pub fn clamped_alpha(alpha: f32) -> f32 {
        if alpha.is_finite() {
            alpha.clamp(0.0, Self::MAX_ALPHA)
        } else {
            Self::DEFAULT_ALPHA
        }
    }

    /// Composites this glaze over a component tint `(rgb, opacity)` as one equivalent glaze:
    /// `t = 1 - (1 - t_b)(1 - a_u)`, `c = (c_b * t_b * (1 - a_u) + c_u * a_u) / t`.
    pub fn glaze_over(self, base_rgb: [f32; 3], base_opacity: f32) -> ([f32; 3], f32) {
        let a_u = Self::clamped_alpha(self.alpha);
        let t_b = base_opacity.clamp(0.0, 1.0);
        let t = 1.0 - (1.0 - t_b) * (1.0 - a_u);
        if t <= 1e-4 {
            return (base_rgb, t_b);
        }
        let user = [
            self.rgb[0] as f32 / 255.0,
            self.rgb[1] as f32 / 255.0,
            self.rgb[2] as f32 / 255.0,
        ];
        let out = std::array::from_fn(|i| (base_rgb[i] * t_b * (1.0 - a_u) + user[i] * a_u) / t);
        (out, t)
    }

    /// Same glaze applied to a D2D fallback `Color` fill (alpha = opacity).
    pub fn glaze_color(self, base: Color) -> Color {
        let ([r, g, b], a) = self.glaze_over([base.r, base.g, base.b], base.a);
        Color { r, g, b, a }
    }
}

impl Default for LiquidGlassTuning {
    fn default() -> Self {
        Self {
            style: LiquidGlassStyle::Auto,
            refraction_strength: 1.0,
            dispersion_strength: 1.0,
            user_tint: None,
        }
    }
}

impl LiquidGlassTuning {
    pub fn clamped(self) -> Self {
        Self {
            style: self.style,
            refraction_strength: if self.refraction_strength.is_finite() {
                self.refraction_strength.clamp(0.0, 1.8)
            } else {
                1.0
            },
            dispersion_strength: if self.dispersion_strength.is_finite() {
                self.dispersion_strength.clamp(0.0, 2.0)
            } else {
                1.0
            },
            user_tint: self.user_tint.map(|t| GlassUserTint {
                rgb: t.rgb,
                alpha: GlassUserTint::clamped_alpha(t.alpha),
            }),
        }
    }
}

/// Which cached backdrop mip pyramid backs a glass draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassBackdropSlot {
    TopStrip,
    BottomStrip,
    FullWindow,
    LocalRegion,
    SolidColor,
}

/// Per-surface parameters submitted to `LiquidGlassGpu::render_surface`.
#[derive(Clone, Copy, Debug)]
pub struct GlassSurfaceParams {
    /// Target shape bounding box in physical pixels (`96 DPI` window space).
    pub rect_px: RectF,
    /// Corner radius in physical pixels.
    pub radius_px: f32,
    /// Device pixel ratio (`>= 1.0`).
    pub dpr: f32,
    /// Caller's requested blur hint in DIPs (used to differentiate clear vs text-heavy surfaces).
    pub sigma_dip: f32,
    /// Component tint color (`a` conveys clear vs regular density, e.g. `0.20` pill vs `0.56` menu).
    pub tint: Color,
    /// Rim intensity multiplier (`~1.0` default).
    pub rim_mul: f32,
    /// Active performance/degradation refraction blend (`0.0..=1.0`).
    pub refraction_blend: f32,
    /// Interactive hover state (`0.0..=1.0`).
    pub hover_t: f32,
    /// Interactive press state (`0.0..=1.0`), drives liquid lens squash deformation.
    pub press_t: f32,
    /// Pointer caustic position in physical pixels (window space).
    pub caustic_px: (f32, f32),
    /// Caustic glow strength (`0.0..=1.0`).
    pub caustic_strength: f32,
    /// Exterior shadow intensities & vertical offset in DIPs.
    pub shadow_close_a: f32,
    pub shadow_far_a: f32,
    pub shadow_dy_dip: f32,
    /// Whether this is a floating circular/pill button (vs larger bar/popover/modal).
    pub is_button: bool,
    /// Whether the button is a solid white prominent CTA (`GlassBtnVariant::ProminentLight`).
    pub is_prominent_light: bool,
    /// Optional solid-color backdrop (skips texture fetch while preserving full specular/rim/shadow).
    pub solid_bg: Option<Color>,
    /// Optional extra blur/frost bloom during spring open/close animations (`0.0..=1.5`, default `0.0`).
    pub blur_boost: f32,
    /// User optical tuning (style preset, refraction strength, dispersion strength).
    pub tuning: LiquidGlassTuning,
    /// When `true`, renders bright Apple HIG Light Mode frosted optical glass
    /// (luminous white inner rim, crisp dark outer hairline, no dark-mode dimming blobs).
    pub light_mode: bool,
    /// When `true`, renders the rebuilt lightweight `FrostedGlass` surface: single-tap
    /// Gaussian-blurred backdrop from the shared mip pyramid, translucent frost glaze, crisp dark
    /// outer rim, and cursor-tracking hover border gradient highlight (zero refraction/dispersion).
    pub frosted_only: bool,
}

/// Which cached zero-banding GPU dithered ambient surface slot to render into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherSurfaceSlot {
    Sidebar,
    AmbientExpand,
    SolidCustomBg,
    CoverShadow,
}

/// Parameters for the 32-bit float HLSL + zero-mean IGN TPDF dithered ambient/sidebar/expand shader.
#[derive(Clone, Copy, Debug)]
pub struct DitherAmbientParams {
    pub width_px: u32,
    pub height_px: u32,
    /// `0` = sidebar/ambient gradient + Gaussian orbs, `1` = album-click expanding color wash,
    /// `2` = soft dithered rounded-rect elevation shadow.
    pub mode: u32,
    pub dpr: f32,
    pub base_top: Color,
    pub base_bot: Color,
    /// Up to 4 Gaussian radial glow orbs: `(cx_px, cy_px, rx_px, ry_px)` and `Color` (`a` = peak alpha).
    pub orb_pos_rad: [[f32; 4]; 4],
    pub orb_col: [Color; 4],
    pub top_sheen_h_px: f32,
    pub top_sheen_alpha: f32,
    /// Spatial TPDF dither amplitude in 8-bit LSB units (e.g. `1.20` -> `[-1.20/255, +1.20/255]`).
    pub dither_amp_lsb: f32,
    pub global_alpha: f32,
    /// Origin cover center & half-size in local surface pixels (for mode 1 & mode 2).
    pub origin_geom_px: [f32; 4],
    /// Mode 1: `[expand_t, radius_px, spread_px, vertical_fade]`;
    /// Mode 2: `[0.0, radius_px, spread_px, 0.0]`.
    pub expand_params: [f32; 4],
}

/// Parameters for the 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered sidebar
/// reflection and custom-background frosted-glass composite shader.
#[derive(Clone, Copy, Debug)]
pub struct SidebarCompositeParams {
    pub width_px: u32,
    pub height_px: u32,
    /// `0` = right-content reflection (`base [+ sheen] -> mirrored/masked reflect -> glaze`),
    /// `1` = custom-background frosted sidebar (`[optional blurred bg] -> vertical veil -> sheen`).
    pub mode: u32,
    /// Monotonic generation ID of the sampled reflection/blur texture (`0` when absent).
    /// Included in the surface cache hash so repeated frames with unchanged inputs do 0 D3D11 work.
    pub reflect_gen: u64,
    /// Mode 0: top base gradient color; Mode 1: top veil color (`.a` = top veil opacity).
    pub base_top: Color,
    /// Mode 0: bottom base gradient color; Mode 1: bottom veil color (`.a` = bottom veil opacity).
    pub base_bot: Color,
    pub top_sheen_h_px: f32,
    pub top_sheen_alpha: f32,
    /// Mode 0 base gradient opacity (`1.0` for `LiquidGlass`, `frosted_fill_alpha` for `FrostedGlass`).
    pub sb_base_alpha: f32,
    /// Mode 0 horizontal mask peak opacity (`0.44` dark / `0.30` light).
    pub peak_alpha: f32,
    /// Mode 0 reflection draw opacity multiplier.
    pub refl_draw_op: f32,
    /// Mode 0 top diffusion glaze color (`.a` = glaze opacity).
    pub glaze_col: Color,
    /// Spatial TPDF dither amplitude in 8-bit LSB units (e.g. `1.25` -> `[-1.25/255, +1.25/255]`).
    pub dither_amp_lsb: f32,
    /// Mode 0: when `true`, skips the base gradient and outputs premultiplied reflection + glaze
    /// so an expanding album-color underlay remains visible underneath.
    pub preserve_underlay: bool,
    /// When `true`, flips horizontal texture sampling (`crop_uv[2] -> crop_uv[0]`).
    pub is_mirror: bool,
    /// Normalized `[u0, v0, u1, v1]` crop rectangle inside the sampled reflection texture.
    pub crop_uv: [f32; 4],
}

/// Result of rendering a Liquid Glass tile into the shared DXGI/D2D atlas.
#[derive(Clone, Copy, Debug)]
pub struct RenderedGlassTile {
    /// Source rectangle inside the atlas texture in physical pixels.
    pub src_px: RectF,
    /// Destination rectangle on the window render target in physical pixels (includes shadow pad).
    pub dst_px: RectF,
}

/// Error returned when the tile atlas has no space remaining in the current unflushed D2D batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassRenderError {
    AtlasFull,
    Unavailable,
}

// ============================================================================
// HLSL Shaders (SM 4.0: compatible with D3D 10.0..11.1 HW and WARP)
// ============================================================================

const HLSL_VS_FULLSCREEN: &str = r#"
struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut main(uint vid : SV_VertexID) {
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}
"#;

/// Shared downsample header: source texture, sampler, `DownCB` (backing-space UV mapping so
/// bucketed high-watermark pyramids can render into a sub-rectangle of a larger backing
/// texture), and the fullscreen-triangle pixel input.
macro_rules! hlsl_down_header {
    () => {
        r#"
Texture2D<float4> gSrc : register(t0);
SamplerState gLin : register(s0);

cbuffer DownCB : register(b0) {
    float2 uTexel;    // 1 / source backing size (one source texel in backing UV)
    float2 uUvScale;  // output viewport UV -> source backing UV scale
    float2 uUvMin;    // first valid source texel center (backing UV)
    float2 uUvMax;    // last valid source texel center (backing UV)
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
"#
    };
}

/// Hardware-sRGB sample: the pyramid SRV is `B8G8R8A8_UNORM_SRGB`, so texels arrive already
/// linearized by the texture unit (zero software `srgbToLinear`/`linearToSrgb` `pow()` calls).
/// Rare premultiplied translucent pixels in Mip 0 un-premultiply cleanly in linear space.
macro_rules! hlsl_down_sample_hw {
    () => {
        r#"
float3 sampleLin(float2 uv) {
    float4 s = gSrc.SampleLevel(gLin, clamp(uv, uUvMin, uUvMax), 0.0);
    return (s.a > 0.002 && s.a < 0.998) ? saturate(s.rgb / (s.a * s.a)) : s.rgb;
}
"#
    };
}

/// 13-tap Dual-Filter Downsample body (`FS_DOWN` from webgl-apple-liquid-glass).
macro_rules! hlsl_down_13tap_body {
    ($ret:expr) => {
        concat!(
            r#"
float4 main(PSIn i) : SV_Target {
    float2 t = uTexel;
    float2 uv = i.uv * uUvScale;
    float3 a = sampleLin(uv) * 0.125;
    float3 b = (sampleLin(uv + float2(-t.x, -t.y)) +
                sampleLin(uv + float2( t.x, -t.y)) +
                sampleLin(uv + float2(-t.x,  t.y)) +
                sampleLin(uv + float2( t.x,  t.y))) * 0.125;
    float3 c = (sampleLin(uv + float2(-2.0 * t.x, 0.0)) +
                sampleLin(uv + float2( 2.0 * t.x, 0.0)) +
                sampleLin(uv + float2(0.0, -2.0 * t.y)) +
                sampleLin(uv + float2(0.0,  2.0 * t.y))) * 0.0625;
    float3 d = (sampleLin(uv + float2(-2.0 * t.x, -2.0 * t.y)) +
                sampleLin(uv + float2( 2.0 * t.x, -2.0 * t.y)) +
                sampleLin(uv + float2(-2.0 * t.x,  2.0 * t.y)) +
                sampleLin(uv + float2( 2.0 * t.x,  2.0 * t.y))) * 0.03125;
    return "#,
            $ret,
            r#";
}
"#
        )
    };
}

/// 13-tap Dual-Filter Downsample with hardware sRGB linearization (SRGB SRV in, SRGB RTV out).
/// Used for `Lossless` and `Balanced` visual tiers.
const HLSL_PS_DOWN: &str = concat!(
    hlsl_down_header!(),
    hlsl_down_sample_hw!(),
    hlsl_down_13tap_body!("float4(saturate(a + b + c + d), 1.0)")
);

/// 5-tap Dual-Kawase downsample (hardware sRGB) bound only for the `Eco` visual tier.
const HLSL_PS_DOWN_FAST: &str = concat!(
    hlsl_down_header!(),
    hlsl_down_sample_hw!(),
    r#"
float4 main(PSIn i) : SV_Target {
    float2 t = uTexel;
    float2 uv = i.uv * uUvScale;
    float3 a = sampleLin(uv) * 0.5;
    float3 b = (sampleLin(uv + float2(-t.x, -t.y)) +
                sampleLin(uv + float2( t.x, -t.y)) +
                sampleLin(uv + float2(-t.x,  t.y)) +
                sampleLin(uv + float2( t.x,  t.y))) * 0.125;
    return float4(saturate(a + b), 1.0);
}
"#
);

/// Reference 13-tap downsample with software sRGB<->linear conversion. Used only as a clean
/// fallback when the driver rejects `B8G8R8A8_TYPELESS` pyramids or their `_SRGB` views.
const HLSL_PS_DOWN_SW: &str = concat!(
    hlsl_down_header!(),
    r#"
float3 srgbToLinear(float3 c) {
    c = max(c, 0.0);
    float3 low = c / 12.92;
    float3 high = pow((c + 0.055) / 1.055, 2.4);
    return lerp(high, low, step(c, 0.04045));
}

float3 linearToSrgb(float3 c) {
    c = max(c, 0.0);
    float3 low = 12.92 * c;
    float3 high = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return lerp(high, low, step(c, 0.0031308));
}

float3 sampleLin(float2 uv) {
    float4 s = gSrc.SampleLevel(gLin, clamp(uv, uUvMin, uUvMax), 0.0);
    float3 rgb = (s.a > 0.002 && s.a < 0.998) ? saturate(s.rgb / s.a) : s.rgb;
    return srgbToLinear(rgb);
}
"#,
    hlsl_down_13tap_body!("float4(saturate(linearToSrgb(a + b + c + d)), 1.0)")
);

/// True 1D separable analytical Gaussian blur pass (Pass H & Pass V) for `UiSurfaceStyle::FrostedGlass`.
/// Keeps perceptual world-space blur sigma invariant across `frosted_glass_resolution` (`0.25..=1.00`)
/// while scaling internal render-target resolution (`fw x fh`), eliminating coarse mip blockiness.
const HLSL_PS_FROST_BLUR: &str = r#"
Texture2D<float4> gSrc : register(t0);
SamplerState gLin : register(s0);

cbuffer FrostBlurCB : register(b0) {
    float4 uBlurAxisSigma;    // xy = 1D step UV in source backing, z = sigma in step units, w = srcMip
    float4 uOutAndSrcExtent;  // xy = validOutSizePx, zw = srcValidUvExtent
    float4 uUvClamp;          // xy = uvMin, zw = uvMax
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float3 sampleSrc(float2 uv, float mip) {
    float2 cuv = clamp(uv, uUvClamp.xy, uUvClamp.zw);
    float4 s = gSrc.SampleLevel(gLin, cuv, mip);
    return (s.a > 0.002 && s.a < 0.998) ? saturate(s.rgb / s.a) : s.rgb;
}

float4 main(PSIn i) : SV_Target {
    float2 validOut = max(uOutAndSrcExtent.xy, float2(1.0, 1.0));
    float2 clampedPos = min(i.pos.xy, max(validOut - 0.5, float2(0.5, 0.5)));
    float2 normUv = clampedPos / validOut;
    float2 centerUv = normUv * uOutAndSrcExtent.zw;
    float2 stepUv = uBlurAxisSigma.xy;
    float sigma = max(uBlurAxisSigma.z, 0.35);
    float mip = uBlurAxisSigma.w;
    float inv2Sig2 = 0.5 / (sigma * sigma);

    float3 acc = sampleSrc(centerUv, mip);
    float wSum = 1.0;
    int maxPairs = clamp((int)ceil(3.15 * sigma * 0.5), 1, 28);

    [loop]
    for (int k = 1; k <= maxPairs; ++k) {
        float o0 = (float)(2 * k - 1);
        float o1 = (float)(2 * k);
        float w0 = exp(-(o0 * o0) * inv2Sig2);
        float w1 = exp(-(o1 * o1) * inv2Sig2);
        float wPair = w0 + w1;
        float off = o0 + (w1 / max(wPair, 1e-6));
        float2 dUv = stepUv * off;
        acc += (sampleSrc(centerUv + dUv, mip) + sampleSrc(centerUv - dUv, mip)) * wPair;
        wSum += 2.0 * wPair;
    }

    return float4(saturate(acc / max(wSum, 1e-5)), 1.0);
}
"#;

/// Unified Liquid Glass Fragment Shader fusing:
/// - Oliverrr V2 clear/regular optical equations (exact SDF, `softMax` continuous ridge normals,
///   6th-order superellipse optical field, one-sided exit capture profile, Snell bezel bending,
///   press-squash lens, footprint-aware mip pyramid blur + caustic softening, Beer-Lambert
///   absorption, adaptive real-backdrop rim reflection, internal echo, adaptive contrast hairline)
/// - Cocos Shader optical cues (displacement-aligned RGB chromatic dispersion & strictly vertical
///   top / bottom luminous specular rim arcs tapering smoothly to quiet sides)
/// - Interactive cursor caustic glow + smooth Gaussian exterior drop shadow + sub-LSB dither.
const HLSL_PS_LIQUID_GLASS: &str = r#"
Texture2D<float4> gBackdrop : register(t0);
SamplerState gLin : register(s0);

cbuffer GlassCB : register(b0) {
    float4 uTileRect;      // xy = tile origin in backdrop px, zw = tile size px
    float4 uBackdropInfo;  // xy = backdrop size px, z = mip count, w = dpr
    float4 uShapeGeom;     // xy = shape center in backdrop px, zw = halfSize px
    float4 uShapeParams;   // x = radius px, y = shapeKind (0 rect, 1 pill, 2 circle), z = hoverT, w = pressT
    float4 uOptics0;       // x = refraction, y = edgeReach, z = edgeWidth, w = dispersion
    float4 uOptics1;       // x = frost, y = backdropBlurPx, z = body, w = absorption
    float4 uOptics2;       // x = rim, y = reflection, z = highlight, w = echo
    float4 uOptics3;       // x = hairline, y = hairWidth, z = vibrancySat, w = refractionBlend
    float4 uTint;          // rgb = coherent tint color, a = tintOpacity
    float4 uLightCaustic;  // xy = lightDir (strictly vertical (0, -1)), zw = causticCenter in backdrop px
    float4 uShadow;        // x = closeA, y = farA, z = offsetY px, w = spread px
    float4 uSolidBg;       // rgb = solid fallback bg, a = solidMode (>0.5 skips backdrop fetch)
    float4 uExtra;         // x = causticStrength, y = prominentLight (>0.5), z = dualRimArc, w = padLimitPx
    float4 uBackdropBounds; // xy = valid backdrop UV max (used / backing), z = qualityTier (0 Lossless, 1 Balanced, 2 Eco), w = lightMode (>0.5)
};

static const float FROST_PREBLUR_SCALE = 0.05;
static const float PRESS_SQUASH = 0.85;
static const float CAPTURE_REACH_SCALE = 1.24;
static const float SQUIRCLE_SHOULDER_MULT = 1.528665;
static const float SQUIRCLE_SMOOTHING = 0.60;
static const float SQUIRCLE_ARC_FULLNESS = 0.11333333;
static const float SQUIRCLE_ONE_MINUS_INV_SQRT2 = 0.29289322;
static const float SQUIRCLE_LN2 = 0.69314718;

float luminance(float3 c) {
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

// Gradient-normalized L_n continuous-curvature corner SDF (|grad| = 1.0 on boundary & exterior,
// C1-smooth at corner center o=(0,0) and C2-smooth across shoulder edges o.x=0 / o.y=0).
float sdSquircleCorner(float2 o, float kSh, float n) {
    float m = max(o.x, o.y);
    if (m <= 1e-6) return -kSh;
    float2 t = max(o / m, float2(1e-6, 1e-6));
    float rn = m * pow(pow(t.x, n) + pow(t.y, n), 1.0 / n);
    float invRn = 1.0 / max(rn, 1e-6);
    float gx = pow(max(o.x * invRn, 1e-6), n - 1.0);
    float gy = pow(max(o.y * invRn, 1e-6), n - 1.0);
    float gnorm = sqrt(gx * gx + gy * gy);
    float w = saturate(rn / max(kSh, 1e-5));
    float sw = w * w * (3.0 - 2.0 * w);
    float gEff = lerp(1.0, gnorm, sw);
    return (rn - kSh) / max(gEff, 0.5);
}

float sdRoundBox(float2 p, float2 b, float r) {
    float minH = min(b.x, b.y);
    float rc = clamp(r, 0.0, minH);
    if (rc <= 0.25) {
        float2 q0 = abs(p) - b;
        return min(max(q0.x, q0.y), 0.0) + length(max(q0, 0.0));
    }
    float pRaw = SQUIRCLE_SHOULDER_MULT * rc;
    float kSh = min(pRaw, minH);
    float taper = (pRaw > minH) ? saturate((minH - rc) / max(pRaw - rc, 1e-5)) : 1.0;
    float sEff = SQUIRCLE_SMOOTHING * taper;
    if (sEff <= 0.002) {
        float2 q = abs(p) - b + rc;
        return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rc;
    }
    float rArc = rc * (1.0 - SQUIRCLE_ARC_FULLNESS * sEff);
    float d45 = rArc * SQUIRCLE_ONE_MINUS_INV_SQRT2;
    float n = SQUIRCLE_LN2 / (-log(max(1.0 - d45 / max(kSh, 1e-5), 1e-4)));
    float2 q = abs(p) - b + kSh;
    if (q.x > 0.0 && q.y > 0.0) {
        return sdSquircleCorner(q, kSh, n);
    }
    return max(q.x, q.y) - kSh;
}

float softMax(float a, float b, float k) {
    return 0.5 * (a + b + sqrt((a - b) * (a - b) + k * k)) - k * 0.5;
}

float shapeSdf(float2 pt) {
    float2 p = pt - uShapeGeom.xy;
    float2 hs = uShapeGeom.zw;
    float minH = min(hs.x, hs.y);
    int kind = (int)(uShapeParams.y + 0.5);
    if (kind == 2) return length(p) - minH;
    if (kind == 1) return sdRoundBox(p, hs, minH);
    return sdRoundBox(p, hs, min(uShapeParams.x, minH));
}

// Analytical gradient of the soft-ridge continuous-curvature SDF (replaces 4 finite-difference
// `shapeField` evaluations per pixel -> zero `pow`/`log` on flat body & edges, 1 `pow` in corners).
float2 shapeFieldNormal(float2 pt, float dpr) {
    float2 p = pt - uShapeGeom.xy;
    float2 hs = uShapeGeom.zw;
    float minH = min(hs.x, hs.y);
    int kind = (int)(uShapeParams.y + 0.5);
    if (kind == 2) {
        return normalize(p + float2(0.0, -1e-5));
    }
    float k = clamp(minH * 0.08, 1.5, 12.0);
    float r = (kind == 1) ? minH : min(uShapeParams.x, minH);
    float rc = clamp(r, 0.0, minH);
    float eSmooth = max(1.35 * dpr, 1e-3);
    float2 s = clamp(p / eSmooth, float2(-1.0, -1.0), float2(1.0, 1.0));
    if (rc <= 0.25) {
        float2 q0 = abs(p) - hs;
        float2 o0 = max(q0, 0.0);
        float sm0 = softMax(q0.x, q0.y, k);
        float diff = q0.x - q0.y;
        float invD = rsqrt(diff * diff + k * k);
        float wInt = 1.0 - smoothstep(-eSmooth, eSmooth, sm0);
        float2 gInt = float2(0.5 + 0.5 * diff * invD, 0.5 - 0.5 * diff * invD) * wInt;
        float oLen = length(o0);
        float2 gExt = (oLen > 1e-6) ? (o0 / oLen) : float2(0.0, 0.0);
        return normalize((gInt + gExt) * s + float2(0.0, -1e-5));
    }
    float pRaw = SQUIRCLE_SHOULDER_MULT * rc;
    float kSh = min(pRaw, minH);
    float taper = (pRaw > minH) ? saturate((minH - rc) / max(pRaw - rc, 1e-5)) : 1.0;
    float sEff = SQUIRCLE_SMOOTHING * taper;
    if (sEff <= 0.002) {
        float2 q = abs(p) - hs + rc;
        float2 o = max(q, 0.0);
        float sm = softMax(q.x, q.y, k);
        float diff = q.x - q.y;
        float invD = rsqrt(diff * diff + k * k);
        float wInt = 1.0 - smoothstep(-eSmooth, eSmooth, sm);
        float2 gInt = float2(0.5 + 0.5 * diff * invD, 0.5 - 0.5 * diff * invD) * wInt;
        float oLen = length(o);
        float2 gExt = (oLen > 1e-6) ? (o / oLen) : float2(0.0, 0.0);
        return normalize((gInt + gExt) * s + float2(0.0, -1e-5));
    }
    float2 q = abs(p) - hs + kSh;
    float2 o = max(q, 0.0);
    float sm = softMax(q.x, q.y, k);
    float2 gExt = float2(0.0, 0.0);
    if (o.x > 0.0 && o.y > 0.0) {
        float rArc = rc * (1.0 - SQUIRCLE_ARC_FULLNESS * sEff);
        float d45 = rArc * SQUIRCLE_ONE_MINUS_INV_SQRT2;
        float n = SQUIRCLE_LN2 / (-log(max(1.0 - d45 / max(kSh, 1e-5), 1e-4)));
        float m = max(o.x, o.y);
        float invM = 1.0 / max(m, 1e-6);
        float2 t = max(o * invM, float2(1e-6, 1e-6));
        gExt = float2(
            (o.x >= o.y) ? 1.0 : pow(t.x, n - 1.0),
            (o.y >= o.x) ? 1.0 : pow(t.y, n - 1.0)
        );
        gExt *= rsqrt(max(dot(gExt, gExt), 1e-12));
    } else if (o.x > 0.0) {
        gExt = float2(1.0, 0.0);
    } else if (o.y > 0.0) {
        gExt = float2(0.0, 1.0);
    }
    float wInt = 1.0 - smoothstep(-eSmooth, eSmooth, sm);
    float2 gInt = float2(0.0, 0.0);
    if (wInt > 1e-4) {
        float diff = q.x - q.y;
        float invD = rsqrt(diff * diff + k * k);
        gInt = float2(0.5 + 0.5 * diff * invD, 0.5 - 0.5 * diff * invD) * wInt;
    }
    return normalize((gInt + gExt) * s + float2(0.0, -1e-5));
}

float2 opticalNormal(float2 pt, float2 sdfNormal) {
    float2 p = pt - uShapeGeom.xy;
    float2 hs = max(uShapeGeom.zw, float2(1.0, 1.0));
    int kind = (int)(uShapeParams.y + 0.5);
    if (kind == 0) {
        // 6th-order superellipse optical field (Oliverrr V2)
        float2 q = p / hs;
        float2 g = float2(
            sign(q.x) * pow(abs(q.x), 5.0) / hs.x,
            sign(q.y) * pow(abs(q.y), 5.0) / hs.y
        );
        return normalize(g + sdfNormal * 0.0001);
    }
    if (kind == 1) {
        float2 closest;
        if (hs.x >= hs.y) {
            float seg = max(hs.x - hs.y, 0.0);
            closest = float2(clamp(p.x, -seg, seg), 0.0);
        } else {
            float seg = max(hs.y - hs.x, 0.0);
            closest = float2(0.0, clamp(p.y, -seg, seg));
        }
        return normalize(p - closest + sdfNormal * 0.0001);
    }
    return normalize(p + sdfNormal * 0.0001);
}

// Clamp backdrop UVs to the valid (logical) region of a possibly larger high-watermark backing
// texture, accounting for the active mip's half-texel margin so coarser mips never bleed stale
// backing texels outside `[0, uBackdropBounds.xy]`.
float2 clampBackdropUv(float2 uv, float lod) {
    float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
    float maxMip = max(uBackdropInfo.z - 1.0, 0.0);
    float mipScale = exp2(clamp(lod, 0.0, maxMip));
    float2 margin = (0.5 * mipScale) / res;
    return clamp(uv, margin, max(uBackdropBounds.xy - margin, margin));
}

float3 backdropLod(float2 uv, float lod) {
    float3 outCol = uSolidBg.rgb;
    if (uSolidBg.a <= 0.5) {
        float maxMip = max(uBackdropInfo.z - 1.0, 0.0);
        float clod = clamp(lod, 0.0, maxMip);
        float2 cuv = clampBackdropUv(uv, clod);
        float4 s = gBackdrop.SampleLevel(gLin, cuv, clod);
        outCol = (s.a > 0.002 && s.a < 0.998) ? saturate(s.rgb / s.a) : s.rgb;
    }
    return outCol;
}

// 4-tap hardware-bilinear C2-continuous cubic B-spline reconstruction (Sigg & Hadwiger, GPU Gems 2)
// for upsampling resolution-scaled FrostedGlass surfaces with zero bilinear grid / diamond Mach bands.
float3 sampleFrostedBicubic(float2 normUv, float2 validSize, float2 capSize) {
    float2 invCap = 1.0 / max(capSize, float2(1.0, 1.0));
    float2 uvMin = float2(0.5, 0.5) * invCap;
    float2 uvMax = max(validSize - 0.5, float2(0.5, 0.5)) * invCap;
    float4 outS = float4(0.0, 0.0, 0.0, 1.0);
    [branch]
    if (validSize.x >= uBackdropInfo.x - 0.5 && validSize.y >= uBackdropInfo.y - 0.5) {
        outS = gBackdrop.SampleLevel(gLin, clamp(normUv * validSize * invCap, uvMin, uvMax), 0.0);
    } else {
        float2 tc = clamp(normUv * validSize, float2(0.5, 0.5), max(validSize - 0.5, float2(0.5, 0.5))) - 0.5;
        float2 base = floor(tc);
        float2 f = tc - base;
        float2 f2 = f * f;
        float2 f3 = f2 * f;
        float2 omf = 1.0 - f;
        float2 w0 = (omf * omf * omf) * (1.0 / 6.0);
        float2 w1 = (3.0 * f3 - 6.0 * f2 + 4.0) * (1.0 / 6.0);
        float2 w2 = (-3.0 * f3 + 3.0 * f2 + 3.0 * f + 1.0) * (1.0 / 6.0);
        float2 w3 = f3 * (1.0 / 6.0);
        float2 g0 = w0 + w1;
        float2 g1 = w2 + w3;
        float2 h0 = (base - 0.5 + w1 / max(g0, 1e-5)) * invCap;
        float2 h1 = (base + 1.5 + w3 / max(g1, 1e-5)) * invCap;
        float2 c00 = clamp(float2(h0.x, h0.y), uvMin, uvMax);
        float2 c10 = clamp(float2(h1.x, h0.y), uvMin, uvMax);
        float2 c01 = clamp(float2(h0.x, h1.y), uvMin, uvMax);
        float2 c11 = clamp(float2(h1.x, h1.y), uvMin, uvMax);
        float4 row0 = g0.x * gBackdrop.SampleLevel(gLin, c00, 0.0)
                    + g1.x * gBackdrop.SampleLevel(gLin, c10, 0.0);
        float4 row1 = g0.x * gBackdrop.SampleLevel(gLin, c01, 0.0)
                    + g1.x * gBackdrop.SampleLevel(gLin, c11, 0.0);
        outS = g0.y * row0 + g1.y * row1;
    }
    return (outS.a > 0.002 && outS.a < 0.998) ? saturate(outS.rgb / outS.a) : outS.rgb;
}

float footprintLod(float2 uv) {
    float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
    float2 dx = ddx(uv) * res;
    float2 dy = ddy(uv) * res;
    return 0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-8));
}

// Single hardware-trilinear tap approximating the 5-tap cross (the cross adds ~0.22 r of spread,
// i.e. roughly +0.15 LOD on top of the base footprint).
static const float LITE_LOD_BIAS = 0.15;

float3 softBackdropLite(float2 uv, float radius) {
    float lod = log2(max(radius * 0.9, 1.0));
    return backdropLod(uv, lod + LITE_LOD_BIAS);
}

float3 preBlurredBackdropLite(float2 uv, float radius, float footprint) {
    float lod = (radius <= 0.15) ? footprint : (max(log2(max(radius * 0.9, 1e-3)), footprint) + LITE_LOD_BIAS);
    return backdropLod(uv, lod);
}

float3 softBackdrop(float2 uv, float radius) {
    float3 col = uSolidBg.rgb;
    if (uSolidBg.a <= 0.5) {
        [branch]
        if (uBackdropBounds.z >= 1.5) {
            col = softBackdropLite(uv, radius);
        } else {
            float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
            float lod = log2(max(radius * 0.9, 1.0));
            float2 r = float2(max(radius * 0.42, 0.35), max(radius * 0.42, 0.35)) / res;
            float2 c = clampBackdropUv(uv, lod);
            col = backdropLod(c, lod) * 0.44;
            col += backdropLod(c + float2(r.x, 0.0), lod) * 0.14;
            col += backdropLod(c - float2(r.x, 0.0), lod) * 0.14;
            col += backdropLod(c + float2(0.0, r.y), lod) * 0.14;
            col += backdropLod(c - float2(0.0, r.y), lod) * 0.14;
        }
    }
    return col;
}

float3 preBlurredBackdrop(float2 uv, float radius, float footprint) {
    float3 col = uSolidBg.rgb;
    if (uSolidBg.a <= 0.5) {
        if (radius <= 0.15) {
            col = backdropLod(uv, footprint);
        } else {
            [branch]
            if (uBackdropBounds.z >= 1.5) {
                col = preBlurredBackdropLite(uv, radius, footprint);
            } else {
                float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
                float lod = max(log2(max(radius * 0.9, 1e-3)), footprint);
                float2 r = float2(radius * 0.42, radius * 0.42) / res;
                float2 c = clampBackdropUv(uv, lod);
                col = backdropLod(c, lod) * 0.44;
                col += backdropLod(c + float2(r.x, 0.0), lod) * 0.14;
                col += backdropLod(c - float2(r.x, 0.0), lod) * 0.14;
                col += backdropLod(c + float2(0.0, r.y), lod) * 0.14;
                col += backdropLod(c - float2(0.0, r.y), lod) * 0.14;
            }
        }
    }
    return col;
}

float3 interfaceColor(float2 pt, float2 nrm, float preBlur) {
    float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
    float radius = max(2.0, preBlur);
    float probeStep = 1.8 * max(uBackdropInfo.w, 1.0);
    float3 outCol;
    float3 inCol;
    [branch]
    if (uBackdropBounds.z >= 0.5) {
        outCol = softBackdropLite((pt + nrm * probeStep) / res, radius);
        inCol  = softBackdropLite((pt - nrm * probeStep) / res, radius);
    } else {
        outCol = softBackdrop((pt + nrm * probeStep) / res, radius);
        inCol  = softBackdrop((pt - nrm * probeStep) / res, radius);
    }
    float outVal = max(outCol.r, max(outCol.g, outCol.b));
    float inVal  = max(inCol.r,  max(inCol.g,  inCol.b));
    float outL = max(luminance(outCol), outVal * 0.72);
    float inL  = max(luminance(inCol),  inVal  * 0.72);
    float ifaceL = outL * 0.68 + inL * 0.32;
    float darkLine = smoothstep(0.42, 0.64, ifaceL);
    return lerp(float3(0.92, 0.94, 0.98), float3(0.014, 0.013, 0.018), darkLine);
}

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 main(PSIn i) : SV_Target {
    float2 pt = uTileRect.xy + i.uv * uTileRect.zw;
    float2 res = max(uBackdropInfo.xy, float2(1.0, 1.0));
    float dpr = max(uBackdropInfo.w, 1.0);

    float d = shapeSdf(pt);
    float edgeAA = max(fwidth(d), 0.72);
    // Compute screen-space derivative in uniform control flow BEFORE exterior early-out!
    float baseLod = footprintLod(pt / res);

    // Exterior-only smooth Gaussian two-tier drop shadow windowed cleanly to 0 before tile edge
    // (skip both extra `shapeSdf` + `exp()` evaluations on 100% of interior & shadowless pixels!)
    float shadowA = 0.0;
    [branch]
    if (d > -0.25 && (uShadow.x > 0.001 || uShadow.y > 0.001)) {
        float shOffY = uShadow.z;
        float shSpread = max(uShadow.w, 1.5);
        float dsFar = max(shapeSdf(pt - float2(0.0, shOffY * 1.20)), 0.0);
        float dsClose = max(shapeSdf(pt - float2(0.0, shOffY * 0.42)), 0.0);
        float sigFar = shSpread * 0.92;
        float sigClose = shSpread * 0.36;
        float shFar = exp(-0.5 * (dsFar * dsFar) / (sigFar * sigFar)) * uShadow.y;
        float shClose = exp(-0.5 * (dsClose * dsClose) / (sigClose * sigClose)) * uShadow.x;
        float padLim = max(uExtra.w, shSpread * 2.4);
        float tileWin = 1.0 - smoothstep(padLim * 0.58, padLim, max(d, 0.0));
        shadowA = clamp((shFar + shClose) * tileWin * smoothstep(-0.25, 0.95, d), 0.0, 0.62);
    }

    float n0 = hash12(i.pos.xy + float2(17.0, 59.0));
    float n1 = hash12(i.pos.yx + float2(83.0, 11.0));
    float dither = (n0 - n1) * (0.85 / 255.0);

    float frostedBorderLight = step(3.5, uBackdropBounds.w);
    float remFlags = uBackdropBounds.w - 4.0 * frostedBorderLight;
    float frostedFlag = step(1.5, remFlags);
    float lightMode = step(0.5, remFlags - 2.0 * frostedFlag);
    float3 shadowCol = lerp(float3(0.0, 0.0, 0.0), float3(0.059, 0.090, 0.165), lightMode);

    // FrostedGlass suppresses ALL drop/exterior shadows strictly (zero darkening outside shape).
    if (frostedFlag > 0.5) {
        shadowA = 0.0;
    }

    // Exterior shadow early-out BEFORE analytical normals, pow(), opticalNormal, lensShift & chroma!
    if (d > 2.2 * edgeAA) {
        float sa = (shadowA > 0.002) ? saturate(shadowA + dither * 0.65) : 0.0;
        return float4(shadowCol * sa, sa);
    }

    // Rebuilt FrostedGlass fast path: constant-radius separable Gaussian frosted texture sampled via
    // C2-continuous bicubic B-spline (fineness scales cleanly with `frosted_glass_resolution` without
    // changing blur radius or producing mip Mach-band jaggies!), analytical per-pixel SDF AA,
    // single-layer border, zero drop shadows, and strictly uniform non-directional hover highlight.
    [branch]
    if (frostedFlag > 0.5) {
        float cov = smoothstep(0.56, -0.56, d);
        if (cov <= 0.001) {
            return float4(0.0, 0.0, 0.0, 0.0);
        }
        float2 normUv = clamp(pt / res, 0.0, 1.0);
        float3 frostedBg;
        if (uSolidBg.a > 0.5) {
            frostedBg = uSolidBg.rgb;
        } else if (uOptics1.z > 1.5 && uOptics1.w > 1.5) {
            frostedBg = sampleFrostedBicubic(normUv, uOptics1.xy, uOptics1.zw);
        } else {
            frostedBg = softBackdrop(normUv, 16.0 * dpr);
        }
        // Translucent frosted glaze tint
        float3 col = lerp(frostedBg, uTint.rgb, saturate(uTint.a));

        float hoverT = saturate(uShapeParams.z);
        float pressT = saturate(uShapeParams.w);
        float hStrength = hoverT * (1.0 - 0.25 * pressT);

        // Strictly uniform, cursor-independent interior lift on hover / gentle darken on press
        if (hStrength > 0.005) {
            float liftA = lerp(0.055, 0.12, lightMode) * hStrength;
            col = lerp(col, float3(1.0, 1.0, 1.0), liftA);
        }
        if (pressT > 0.005) {
            float pressA = lerp(0.08, 0.05, lightMode) * pressT;
            col = lerp(col, float3(0.0, 0.0, 0.0), pressA);
        }

        // Single-layer inset perimeter border sharing `cov` outer silhouette (zero double-ring Moiré!)
        // Supports all 4 combinations: Dark/Light theme × Dark(black/slate)/Light(white) border stroke.
        float strokeW = 1.0 * dpr;
        float borderEdge = smoothstep(-strokeW - 0.55, -strokeW + 0.55, d);
        float3 darkStrokeCol = lerp(float3(0.0, 0.0, 0.0), float3(0.059, 0.090, 0.165), lightMode);
        float darkStrokeA = lerp(0.42, 0.22, lightMode);
        float3 lightStrokeCol = float3(1.0, 1.0, 1.0);
        float lightStrokeA = lerp(0.22, 0.68, lightMode);
        float3 baseBorderCol = lerp(darkStrokeCol, lightStrokeCol, frostedBorderLight);
        float baseBorderA = lerp(darkStrokeA, lightStrokeA, frostedBorderLight);
        float3 hovDarkCol = lerp(float3(1.0, 1.0, 1.0), float3(0.118, 0.161, 0.231), lightMode);
        float hovDarkA = lerp(0.48, 0.34, lightMode);
        float3 hovLightCol = float3(1.0, 1.0, 1.0);
        float hovLightA = lerp(0.44, 0.90, lightMode);
        float3 hovBorderCol = lerp(hovDarkCol, hovLightCol, frostedBorderLight);
        float hovBorderA = lerp(hovDarkA, hovLightA, frostedBorderLight);
        float3 borderCol = lerp(baseBorderCol, hovBorderCol, saturate(hStrength * 0.85));
        float borderA = saturate(lerp(baseBorderA, hovBorderA, hStrength));
        col = lerp(col, borderCol, borderEdge * borderA);

        col = saturate(col + dither);
        return float4(col * cov, cov);
    }

    float2 center = uShapeGeom.xy;
    float2 hs = max(uShapeGeom.zw, float2(1.0, 1.0));
    float minH = min(hs.x, hs.y);
    // Cap effective optical rim radius on tall popovers/modals so large sheets keep a consistent,
    // Apple-authentic ~16-20 DIP curved glass bezel instead of stretching refraction across text.
    float effMinH = min(minH, 40.0 * dpr);
    float2 nrm = shapeFieldNormal(pt, dpr);

    float depth = clamp(-d / max(12.0 * dpr, effMinH * 0.62), 0.0, 1.0);
    float refractionSupport = max(12.0 * dpr, effMinH * 0.52);
    float edgeCurve = pow(saturate(1.0 - smoothstep(0.0, refractionSupport, -d)), 2.2);
    float2 local = (pt - center) / hs;

    float edgeDepth = max(-d, 0.0);
    float causticSupport = max(7.0 * dpr, effMinH * uOptics0.z);
    float captureX = clamp(edgeDepth / causticSupport, 0.0, 1.0);
    float causticT = 1.0 - smoothstep(0.0, causticSupport, edgeDepth);
    float causticShade = causticT * causticT * (3.0 - 2.0 * causticT);

    // One-sided exit capture profile (Oliverrr V2): single optical fold, zero contour reversal
    float captureProfile = pow(saturate(1.0 - captureX), 1.64);
    float refractionX = clamp(edgeDepth / refractionSupport, 0.0, 1.0);
    float refractionProfile = pow(saturate(1.0 - refractionX), 2.2);
    float opticalNormalMix = smoothstep(0.12, 0.55, captureX);
    float2 bendNormal = normalize(lerp(nrm, opticalNormal(pt, nrm), opticalNormalMix));
    float2 inward = -bendNormal;

    float blend = clamp(uOptics3.w, 0.0, 1.0);
    float refr = uOptics0.x * blend;
    float reach = uOptics0.y * blend;
    float disp = uOptics0.w * blend;

    float captureDistance = reach * effMinH * 2.0 * CAPTURE_REACH_SCALE * captureProfile;
    float shallowRefraction = refr * refractionProfile * 0.32;
    float2 lensShift = inward * (shallowRefraction + captureDistance);
    lensShift += -local * (refr * 0.028) * smoothstep(0.16, 0.92, depth);

    // Interactive pressed-in diverging liquid lens squash (Oliverrr V2)
    float pressure = clamp(uShapeParams.w, 0.0, 1.0) * blend;
    float pressDepth = clamp(edgeDepth / max(effMinH, 1.0), 0.0, 1.0);
    lensShift *= (1.0 - pressure * 0.35);
    lensShift += nrm * (PRESS_SQUASH * effMinH * pressure * pressDepth * (1.0 - pressDepth));

    // Snell + displacement-aligned RGB chromatic dispersion (Oliverrr V2 + Cocos 3.2)
    // Clamped relative to effMinH so compact 34px buttons get jewel-like dispersion without neon bleed.
    float maxChromaPx = effMinH * 0.11;
    float2 rawChroma = bendNormal * disp * dpr * (0.28 + edgeCurve * 0.85);
    float rawChromaLen = length(rawChroma);
    float2 chromaShift = (rawChromaLen > maxChromaPx && rawChromaLen > 1e-4)
        ? rawChroma * (maxChromaPx / rawChromaLen)
        : rawChroma;
    float dispGain = min(disp * 0.009, 0.032);
    float2 uvG = (pt + lensShift) / res;
    float2 uvR = (pt + lensShift * (1.0 + dispGain) + chromaShift) / res;
    float2 uvB = (pt + lensShift * (1.0 - dispGain * 1.15) - chromaShift) / res;

    float causticBlur = min(0.7 + 1.13 * dpr, 0.7 + captureDistance * 0.026);
    float frostRadius = clamp(uOptics1.x, 0.0, 1.0) * effMinH * 2.0 * FROST_PREBLUR_SCALE;
    float preBlur = sqrt(frostRadius * frostRadius + uOptics1.y * uOptics1.y);

    float lodG = baseLod;
    float lodR = baseLod;
    float lodB = baseLod;
    float2 echoUv = (pt - nrm * (11.0 * dpr)) / res;
    float echoLod = baseLod;

    float qTier = uBackdropBounds.z;
    bool liteTaps = qTier >= 0.5;

    // 1. Transmitted refracted backdrop + conditional RGB dispersion (Balanced/Eco skip separate
    //    R/B fetches only in the flat interior where the prism split is sub-pixel; curved rims keep it)
    bool doDisp = disp > 0.02 && uSolidBg.a <= 0.5
        && (qTier < 0.5 || rawChromaLen >= 0.35 || edgeCurve >= 0.04);
    float3 sg = preBlurredBackdrop(uvG, preBlur, lodG);
    float3 sr = sg;
    float3 sb = sg;
    [branch]
    if (doDisp) {
        sr = preBlurredBackdrop(uvR, preBlur, lodR);
        sb = preBlurredBackdrop(uvB, preBlur, lodB);
    }

    float causticMix = causticShade * 0.18;
    if (causticMix > 0.001 && causticBlur > preBlur && uSolidBg.a <= 0.5) {
        sg = lerp(sg, softBackdrop(uvG, causticBlur), causticMix);
        if (doDisp) {
            sr = lerp(sr, softBackdrop(uvR, causticBlur), causticMix);
            sb = lerp(sb, softBackdrop(uvB, causticBlur), causticMix);
        } else {
            sr = sg;
            sb = sg;
        }
    }
    float3 transmitted = float3(sr.r, sg.g, sb.b);

    // 2. Transmitted vibrancy saturation boost (before reflections so highlights stay neutral)
    float tLum = luminance(transmitted);
    transmitted = saturate(lerp(float3(tLum, tLum, tLum), transmitted, uOptics3.z));

    // Subtle body luminance balance + Beer-Lambert optical thickness absorption
    float3 darkBodyTarget = lerp(float3(0.030, 0.032, 0.040), float3(0.94, 0.95, 0.97),
                                 smoothstep(0.58, 0.82, tLum));
    float3 bodyTarget = lerp(darkBodyTarget, float3(0.97, 0.975, 0.985), lightMode);
    transmitted = lerp(transmitted, bodyTarget,
                       clamp(uOptics1.z * (0.034 + edgeCurve * 0.012), 0.0, 0.11));
    transmitted = lerp(float3(luminance(transmitted), luminance(transmitted), luminance(transmitted)),
                       transmitted, 1.0 - uOptics1.z * 0.045);

    float opticalPath = 0.26 + sqrt(depth) * 0.74;
    float absScale = lerp(1.0, 0.30, lightMode);
    transmitted *= exp(-float3(0.018, 0.011, 0.004) * opticalPath * 2.4 * uOptics1.w * absScale);

    // Adaptive contrast balance:
    // - Dark Mode: dim bright scrolling media behind glass (Apple HIG 35% dimming rule)
    // - Light Mode: gently lift very dark scrolling covers so dark ink stays razor-sharp legible
    float brightDim = smoothstep(0.55, 0.88, luminance(transmitted)) * 0.24 * (1.0 - uExtra.y) * (1.0 - lightMode);
    float darkLift = smoothstep(0.45, 0.08, luminance(transmitted)) * 0.26 * (1.0 - uExtra.y) * lightMode;

    // 3. Coherent component-level tint glaze (honors Regular/Clear/Tinted/ProminentLight variants)
    float tintAmt = clamp(uTint.a + (brightDim + darkLift) * (1.0 - uTint.a), 0.0, 0.96);
    float3 color = lerp(transmitted, uTint.rgb, tintAmt * (0.90 + depth * 0.10));

    // Subtle vertical optical depth sheen inside the glass volume
    float vFrac = saturate((pt.y - (center.y - hs.y)) / max(hs.y * 2.0, 1.0));
    color += float3(1.0, 1.0, 1.0) * (1.0 - vFrac) * lerp(0.022, 0.048, lightMode) * (1.0 - uExtra.y);

    // 4. Real-backdrop environment rim reflection + Strictly VERTICAL Top & Bottom Specular Arcs + Echo
    float mask = 1.0 - smoothstep(-0.35 * edgeAA, 1.05 * edgeAA, d);
    float thinRim = exp(-pow((d + 0.65 * dpr) / (1.45 * dpr), 2.0));
    float innerRim = exp(-pow((d + 6.2 * dpr) / (3.8 * dpr), 2.0));
    float fresnel = pow(clamp(edgeCurve, 0.0, 1.0), 0.72);
    float2 lightDir = normalize(uLightCaustic.xy + float2(0.0, -1e-6));
    float hoverBoost = 1.0 + uShapeParams.z * 0.38;

    // Strictly vertical top (`-nrm.y`) & bottom (`+nrm.y`) alignment tapering smoothly to quiet sides (`nrm.y == 0`)
    // Calibrated to iPadOS 26 reference (~46:1 top/bottom vs left/right specular contrast, zero diagonal bias!)
    float topAlign = max(dot(nrm, lightDir), 0.0);
    float botAlign = max(dot(nrm, -lightDir), 0.0);
    float keyArc = pow(topAlign, 4.0) * (thinRim * 0.62 + fresnel * 0.56);
    float oppArc = pow(botAlign, 4.0) * (innerRim * 0.52 + thinRim * 0.54 + fresnel * 0.26);

    // Modulate rim reflection strongly by |nrm.y| so vertical sides remain quiet while top & bottom gleam
    float vertWeight = 0.14 + 0.86 * pow(max(topAlign, botAlign), 1.6);
    float rimMix = clamp((thinRim * 0.40 + innerRim * 0.16 + fresnel * 0.10)
                         * uOptics2.x * uOptics2.y * hoverBoost * vertWeight, 0.0, 0.72);
    if (rimMix > 0.0005 && uSolidBg.a <= 0.5) {
        float2 reflUv = (pt + nrm * (8.0 * dpr + refr * 0.17)) / res;
        float reflRadius = max(5.2 * dpr, preBlur);
        float3 refl;
        [branch]
        if (liteTaps) {
            refl = softBackdropLite(reflUv, reflRadius);
        } else {
            refl = softBackdrop(reflUv, reflRadius);
        }
        float3 darkRim = refl * 1.45 + float3(0.06, 0.04, 0.08);
        darkRim = lerp(darkRim, float3(0.96, 0.97, 1.0), 0.26);
        darkRim = lerp(darkRim, float3(0.035, 0.028, 0.045),
                       smoothstep(0.78, 0.98, luminance(refl)) * 0.48);
        float3 lightRim = lerp(refl * 1.08 + float3(0.05, 0.055, 0.06), float3(1.0, 1.0, 1.0), 0.74);
        float3 adaptiveRim = lerp(darkRim, lightRim, lightMode);
        color = lerp(color, adaptiveRim, rimMix);
    } else if (rimMix > 0.0005) {
        color = lerp(color, lerp(float3(0.84, 0.87, 0.94), float3(1.0, 1.0, 1.0), lightMode), rimMix * 0.36);
    }

    // Strictly vertical TOP primary specular arc + symmetric BOTTOM reflection bounce arc
    color += float3(1.0, 0.99, 1.0) * keyArc * 0.48 * uOptics2.x * uOptics2.z * hoverBoost;
    color += float3(0.95, 0.98, 1.0) * oppArc * 0.36 * uOptics2.x * uOptics2.z * uExtra.z * hoverBoost;

    // Light Mode bright crisp 1px inner specular rim just inside the cool slate hairline
    if (lightMode > 0.5 && uExtra.y < 0.5) {
        float innerBevel = exp(-pow((d + 1.40 * dpr) / (0.95 * dpr), 2.0));
        float bevelBoost = 0.45 + 0.50 * max(pow(topAlign, 2.2), pow(botAlign, 2.6));
        color = lerp(color, float3(1.0, 1.0, 1.0), saturate(innerBevel * bevelBoost * 0.85));
    }

    // Internal reflection echo
    float echoMix = exp(-pow((d + 11.0 * dpr) / (5.5 * dpr), 2.0)) * 0.075 * uOptics2.x * uOptics2.w;
    if (echoMix > 0.0005 && uSolidBg.a <= 0.5) {
        float3 echoCol;
        [branch]
        if (liteTaps) {
            echoCol = preBlurredBackdropLite(echoUv, preBlur, echoLod);
        } else {
            echoCol = preBlurredBackdrop(echoUv, preBlur, echoLod);
        }
        color = lerp(color, echoCol * 1.14, echoMix);
    }

    // Interactive pointer-tracking optical caustic glow on hover / press
    if (uExtra.x > 0.005) {
        float cRad = max(hs.x, hs.y) * 2.1 + 12.0 * dpr;
        float distC = length(pt - uLightCaustic.zw) / max(cRad, 1.0);
        float cGlow = pow(saturate(1.0 - distC), 2.2) * uExtra.x;
        color += float3(1.0, 0.98, 1.0) * cGlow * (0.72 + 0.28 * fresnel);
    }

    // 5. Per-pixel Adaptive Contrast Interface Hairline + Strictly VERTICAL Top & Bottom Specular Rim
    float lineWidth = lerp(0.45, 1.18, clamp(uOptics3.y, 0.0, 1.0)) * dpr;
    float strokeDist = abs(d + 0.15 * dpr) - lineWidth * 0.5;
    float hairline = 1.0 - smoothstep(-edgeAA * 0.72, edgeAA * 0.72, strokeDist);
    // Whisper-quiet vertical sides (`~0.08..0.11`), gleaming top & bottom specular arcs (`~0.68..0.88`)
    float baseHairAlpha = clamp(hairline * uOptics3.x * (0.06 + uOptics2.x * 0.06) * hoverBoost, 0.0, 1.0);
    float hairAlpha = baseHairAlpha;
    float3 hairColor = float3(0.0, 0.0, 0.0);
    if (hairline > 0.001) {
        if (lightMode > 0.5 && uExtra.y < 0.5) {
            // Light Mode cool slate hairline (`rgba(15, 23, 42, 0.075)`) — crisp without gray ring
            hairColor = float3(0.059, 0.090, 0.165);
            hairAlpha = clamp(hairline * uOptics3.x * (0.075 + uShapeParams.z * 0.045), 0.0, 0.16);
        } else {
            hairColor = interfaceColor(pt, nrm, preBlur);
            // Top & bottom rims transition hairline smoothly to crisp specular white; left/right stay quiet
            float arcKey = clamp(pow(topAlign, 3.4) * uOptics2.z * 2.15 * (0.65 + uOptics2.x * 0.65), 0.0, 0.98);
            float arcOpp = clamp(pow(botAlign, 3.6) * uOptics2.z * 1.72 * uExtra.z * (0.65 + uOptics2.x * 0.60), 0.0, 0.90);
            float rimLit = max(arcKey, arcOpp);
            hairColor = lerp(hairColor, float3(0.99, 0.995, 1.0), rimLit);
            hairAlpha = clamp(baseHairAlpha + hairline * rimLit * 0.64 * hoverBoost, 0.0, 0.98);
        }
    }

    // 6. Premultiplied composition with sub-LSB triangular dither & exterior drop shadow
    color = saturate(color + dither);
    hairColor = saturate(hairColor);

    float glassA = hairAlpha + mask * (1.0 - hairAlpha);
    float3 glassPremul = hairColor * hairAlpha + color * mask * (1.0 - hairAlpha);

    // Shadow sits strictly outside/behind glass silhouette
    float totalA = glassA + shadowA * (1.0 - glassA);
    float3 outPremul = glassPremul + shadowCol * shadowA * (1.0 - glassA);
    return float4(outPremul, totalA);
}
"#;

/// Shared zero-mean Interleaved Gradient Noise (IGN) Triangular-PDF (TPDF) spatial dither helper
/// reused across ambient backdrop and frosted sidebar composite pixel shaders.
macro_rules! hlsl_ign_tpdf_dither {
    () => {
        r#"float ign(float2 p) {
    return frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715))));
}

float tpdfDither(float2 px) {
    float u1 = ign(px);
    float u2 = ign(px.yx + float2(37.0, 17.0));
    return u1 + u2 - 1.0; // zero-mean triangular PDF in [-1.0, +1.0]
}"#
    };
}

/// 32-bit float HLSL + zero-mean Interleaved Gradient Noise (IGN) Triangular-PDF (TPDF) spatial
/// dither shader eliminating 8-bit & 6-bit+FRC staircase banding on:
/// - Mode 0: Left Sidebar & Solid Custom Background gradients + smooth Gaussian artwork ambient orbs
/// - Mode 1: Album-click expanding multi-lobe album-color backdrop wash
/// - Mode 2: Airy rounded-rectangle SDF elevation shadow for Lyrics / Hero album covers
const HLSL_PS_AMBIENT_BACKDROP: &str = concat!(
    r#"
cbuffer AmbientCB : register(b0) {
    float4 uRectInfo;     // xy = surface size px, z = mode (0=ambient/sidebar, 1=album_expand, 2=cover_shadow), w = dpr
    float4 uBaseTop;      // rgb = top base color, a = base opacity / tint weight
    float4 uBaseBot;      // rgb = bottom base color, a = unused
    float4 uOrbPos[4];    // xy = center px, zw = radius xy px
    float4 uOrbCol[4];    // rgb = orb color, a = peak alpha
    float4 uSheen;        // x = top sheen height px (or maxPad px in mode 2), y = top sheen alpha, z = dither amp LSB, w = global alpha
    float4 uExpandGeom;   // xy = origin center px, zw = origin halfSize px
    float4 uExpandParams; // x = expand_t, y = radius_px, z = spread_px, w = vertical_fade_strength
};

"#,
    hlsl_ign_tpdf_dither!(),
    r#"

static const float AMB_SQUIRCLE_SHOULDER_MULT = 1.528665;
static const float AMB_SQUIRCLE_SMOOTHING = 0.60;
static const float AMB_SQUIRCLE_ARC_FULLNESS = 0.11333333;
static const float AMB_SQUIRCLE_ONE_MINUS_INV_SQRT2 = 0.29289322;
static const float AMB_SQUIRCLE_LN2 = 0.69314718;

float sdSquircleCornerAmb(float2 o, float kSh, float n) {
    float m = max(o.x, o.y);
    if (m <= 1e-6) return -kSh;
    float2 t = max(o / m, float2(1e-6, 1e-6));
    float rn = m * pow(pow(t.x, n) + pow(t.y, n), 1.0 / n);
    float invRn = 1.0 / max(rn, 1e-6);
    float gx = pow(max(o.x * invRn, 1e-6), n - 1.0);
    float gy = pow(max(o.y * invRn, 1e-6), n - 1.0);
    float gnorm = sqrt(gx * gx + gy * gy);
    float w = saturate(rn / max(kSh, 1e-5));
    float sw = w * w * (3.0 - 2.0 * w);
    float gEff = lerp(1.0, gnorm, sw);
    return (rn - kSh) / max(gEff, 0.5);
}

float sdRoundBoxAmb(float2 p, float2 b, float r) {
    float minH = min(b.x, b.y);
    float rc = clamp(r, 0.0, minH);
    if (rc <= 0.25) {
        float2 q0 = abs(p) - b;
        return min(max(q0.x, q0.y), 0.0) + length(max(q0, 0.0));
    }
    float pRaw = AMB_SQUIRCLE_SHOULDER_MULT * rc;
    float kSh = min(pRaw, minH);
    float taper = (pRaw > minH) ? saturate((minH - rc) / max(pRaw - rc, 1e-5)) : 1.0;
    float sEff = AMB_SQUIRCLE_SMOOTHING * taper;
    if (sEff <= 0.002) {
        float2 q = abs(p) - b + rc;
        return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rc;
    }
    float rArc = rc * (1.0 - AMB_SQUIRCLE_ARC_FULLNESS * sEff);
    float d45 = rArc * AMB_SQUIRCLE_ONE_MINUS_INV_SQRT2;
    float n = AMB_SQUIRCLE_LN2 / (-log(max(1.0 - d45 / max(kSh, 1e-5), 1e-4)));
    float2 q = abs(p) - b + kSh;
    if (q.x > 0.0 && q.y > 0.0) {
        return sdSquircleCornerAmb(q, kSh, n);
    }
    return max(q.x, q.y) - kSh;
}

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 main(PSIn i) : SV_Target {
    float2 sz = max(uRectInfo.xy, float2(1.0, 1.0));
    float2 px = i.uv * sz;
    int mode = (int)(uRectInfo.z + 0.5);
    float dither = tpdfDither(floor(px)) * (max(uSheen.z, 0.0) / 255.0);

    // Mode 2: Soft dithered rounded-rect elevation shadow (used beneath Lyrics album cover;
    // directional vertical bias guarantees 0.0% halo above top edge while softly lifting bottom!)
    if (mode == 2) {
        float2 hs = max(uExpandGeom.zw, float2(4.0, 4.0));
        float rad = min(uExpandParams.y, min(hs.x, hs.y));
        float sd = sdRoundBoxAmb(px - uExpandGeom.xy, hs, rad);
        float spread = max(uExpandParams.z, 2.0);
        float maxPad = max(uSheen.x, spread * 2.6);
        float dPos = max(sd, 0.0);
        float gFar = exp(-0.5 * (dPos * dPos) / (spread * spread));
        float sigClose = max(spread * 0.34, 1.5);
        float gClose = exp(-0.5 * (dPos * dPos) / (sigClose * sigClose)) * 0.42;
        float win = 1.0 - smoothstep(maxPad * 0.52, maxPad, dPos);
        // Smoothly suppress upward bleed above the cover's top rim (matches iPadOS 26 0.0% top halo!)
        float topY = uExpandGeom.y - hs.y;
        float dirBias = smoothstep(topY - spread * 0.15, topY + hs.y * 0.45, px.y);
        float shA = clamp((gFar + gClose) * win * dirBias * saturate(uSheen.w), 0.0, 0.55);
        if (shA > 0.002) {
            shA = saturate(shA + dither * 0.85);
        }
        return float4(0.0, 0.0, 0.0, shA);
    }

    // Mode 1: Album-click expanding rounded-rectangle velvet album-color sheet
    // Matches iPadOS 26 Zoom Transition: rounded sheet expands cleanly from clicked cover rect
    // to full bleed (`r: 14 -> 26 -> 0 DIP`), with zero-banding FP32 velvet gradient + radial glow!
    if (mode == 1) {
        float t01 = saturate(uExpandParams.x);
        float alpha = saturate(uSheen.w);
        if (alpha <= 0.001 || t01 <= 0.001) {
            return float4(0.0, 0.0, 0.0, 0.0);
        }
        float dpr = max(uRectInfo.w, 1.0);
        float2 sheetC = uExpandGeom.xy;
        float2 sheetH = max(uExpandGeom.zw, float2(4.0, 4.0));
        float rad = min(max(uExpandParams.y, 0.0), min(sheetH.x, sheetH.y));
        float sd = sdRoundBoxAmb(px - sheetC, sheetH, rad);
        float aa = max(fwidth(sd), 0.75);
        float sheetMask = 1.0 - smoothstep(-0.45 * aa, 0.85 * aa, sd);

        // Soft floating elevation halo ONLY while sheet is mid-transition (vanishes at full bleed,
        // and strictly suppressed when `uExpandParams.z >= 0.5` for shadow-free FrostedGlass!).
        float roundFrac = saturate(rad / max(18.0 * dpr, 1.0));
        float shadowAllow = 1.0 - step(0.5, uExpandParams.z);
        float shSpread = max(11.0 * dpr, 6.0);
        float dPos = max(sd, 0.0);
        float extShadow = exp(-0.5 * (dPos * dPos) / (shSpread * shSpread))
            * 0.24 * roundFrac * alpha * smoothstep(-0.2, 1.0, sd) * shadowAllow;
        if (sd > 2.0 * aa) {
            float sa = (extShadow > 0.002) ? saturate(extShadow + dither * 0.65) : 0.0;
            return float4(0.0, 0.0, 0.0, sa);
        }

        // Local vertical fraction inside the expanding sheet
        float vLocal = saturate((px.y - (sheetC.y - sheetH.y)) / max(sheetH.y * 2.0, 1.0));
        float3 col = lerp(uBaseTop.rgb, uBaseBot.rgb, smoothstep(0.0, 0.96, vLocal));

        // 4 smooth Gaussian album-derived luminous lobes (32-bit float, zero Mach bands!)
        [unroll]
        for (int k = 0; k < 4; ++k) {
            float oa = uOrbCol[k].a;
            float2 orad = uOrbPos[k].zw;
            if (oa > 0.0005 && orad.x > 0.5 && orad.y > 0.5) {
                float2 d = (px - uOrbPos[k].xy) / orad;
                float r2 = dot(d, d);
                float g = exp(-2.40 * r2) * (1.0 - smoothstep(0.76, 1.06, sqrt(r2)));
                col = lerp(col, uOrbCol[k].rgb, saturate(oa * g));
            }
        }

        // Subtle luminous rim on rounded sheet while morphing (fades cleanly to 0 at full bleed)
        if (roundFrac > 0.02) {
            float rimStroke = 1.0 - smoothstep(0.0, 1.35 * dpr, abs(sd + 0.5 * dpr));
            col += float3(1.0, 1.0, 1.0) * rimStroke * 0.09 * roundFrac;
        }

        // Subtle atmospheric top sheen
        if (uSheen.x > 0.5 && uSheen.y > 0.0005) {
            float s = saturate(1.0 - (px.y - (sheetC.y - sheetH.y)) / uSheen.x);
            col += float3(1.0, 1.0, 1.0) * (s * s) * uSheen.y;
        }

        col = saturate(col + dither);
        float bodyA = saturate(sheetMask * alpha);
        float totalA = bodyA + extShadow * (1.0 - bodyA);
        return float4(col * bodyA, totalA);
    }

    // Mode 3: Smooth anti-banded 2-stop or 3-stop angled linear gradient for Custom Background.
    // `uBaseTop.rgb` = start color, `uBaseBot.rgb` = end color, `uOrbCol[0].rgb` = optional mid stop
    // (`uOrbCol[0].a > 0.5` enables 3-stop interpolation), `uExpandParams.xy` = `(cos(angle), sin(angle))`.
    if (mode == 3) {
        float2 dir = uExpandParams.xy;
        float2 centered = i.uv - float2(0.5, 0.5);
        float span = max(abs(dir.x) + abs(dir.y), 1e-4);
        float t = saturate(dot(centered, dir) / span + 0.5);
        float3 col;
        if (uOrbCol[0].a > 0.5) {
            col = (t < 0.5)
                ? lerp(uBaseTop.rgb, uOrbCol[0].rgb, t * 2.0)
                : lerp(uOrbCol[0].rgb, uBaseBot.rgb, (t - 0.5) * 2.0);
        } else {
            col = lerp(uBaseTop.rgb, uBaseBot.rgb, t);
        }
        col = saturate(col + dither);
        float outA = saturate(uSheen.w);
        return float4(col * outA, outA);
    }

    // Mode 0: Left Sidebar / Solid Custom Background / Zero-banding ambient wash
    float vFrac = saturate(i.uv.y);
    float3 col = lerp(uBaseTop.rgb, uBaseBot.rgb, vFrac);

    [unroll]
    for (int k = 0; k < 4; ++k) {
        float oa = uOrbCol[k].a;
        float2 orad = uOrbPos[k].zw;
        if (oa > 0.0005 && orad.x > 0.5 && orad.y > 0.5) {
            float2 d = (px - uOrbPos[k].xy) / orad;
            float r2 = dot(d, d);
            // Smooth C-infinity Gaussian falloff (zero piecewise Mach-band slope kinks!)
            float g = exp(-2.55 * r2) * (1.0 - smoothstep(0.78, 1.06, sqrt(r2)));
            col = lerp(col, uOrbCol[k].rgb, saturate(oa * g));
        }
    }

    if (uSheen.x > 0.5 && uSheen.y > 0.0005) {
        float s = saturate(1.0 - px.y / uSheen.x);
        col += float3(1.0, 1.0, 1.0) * (s * s) * uSheen.y;
    }

    col = saturate(col + dither);
    float outA = saturate(uSheen.w);
    return float4(col * outA, outA);
}
"#
);

/// 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered frosted sidebar composite shader.
/// Eliminates vertical staircase banding on 8-bit swapchains by evaluating the smooth C1 monotone
/// cubic horizontal reflection fade mask, blending base/reflection/glaze (or custom-bg blur/veil)
/// in full FP32, and dithering once immediately before `BGRA8_UNORM` quantization.
const HLSL_PS_SIDEBAR_COMPOSITE: &str = concat!(
    r#"
Texture2D<float4> gReflect : register(t0);
SamplerState gLin : register(s0);

cbuffer SidebarCompositeCB : register(b0) {
    float4 uRectInfo;     // xy = output size px, z = mode (0=reflection, 1=custom_bg), w = has_reflect (0/1)
    float4 uFlags;        // x = preserve_underlay (0/1), y = is_mirror (0/1), z = sb_base_alpha, w = peak_alpha * refl_draw_op
    float4 uBaseTop;      // rgba
    float4 uBaseBot;      // rgba
    float4 uGlazeCol;     // rgba
    float4 uSheenDither;  // x = top_sheen_h_px, y = top_sheen_alpha, z = dither_amp_lsb, w = unused
    float4 uCropUv;       // [u0, v0, u1, v1]
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

"#,
    hlsl_ign_tpdf_dither!(),
    r#"

float hermiteSeg(float t, float h, float y0, float y1, float m0, float m1) {
    float t2 = t * t;
    float t3 = t2 * t;
    return (2.0 * t3 - 3.0 * t2 + 1.0) * y0
         + (t3 - 2.0 * t2 + t) * (h * m0)
         + (-2.0 * t3 + 3.0 * t2) * y1
         + (t3 - t2) * (h * m1);
}

// Strictly monotonic C1 Fritsch-Carlson cubic Hermite through the 6 sidebar reflection stops:
// (0.00, 0.00), (0.28, 0.03), (0.54, 0.18), (0.78, 0.56), (0.92, 0.88), (1.00, 1.00).
// Eliminates piecewise-linear slope-kink Mach bands while matching the exact visual falloff.
float evalSidebarMask(float u) {
    float x = saturate(u);
    if (x <= 0.28) {
        return saturate(hermiteSeg(x / 0.28, 0.28, 0.00, 0.03, 0.0, 0.18227));
    }
    if (x <= 0.54) {
        return saturate(hermiteSeg((x - 0.28) / 0.26, 0.26, 0.03, 0.18, 0.18227, 0.85100));
    }
    if (x <= 0.78) {
        return saturate(hermiteSeg((x - 0.54) / 0.24, 0.24, 0.18, 0.56, 0.85100, 1.90105));
    }
    if (x <= 0.92) {
        return saturate(hermiteSeg((x - 0.78) / 0.14, 0.14, 0.56, 0.88, 1.90105, 1.77778));
    }
    return saturate(hermiteSeg((x - 0.92) / 0.08, 0.08, 0.88, 1.00, 1.77778, 1.20000));
}

float4 sampleRefl(float2 uv) {
    float sx = (uFlags.y > 0.5)
        ? lerp(uCropUv.z, uCropUv.x, uv.x)
        : lerp(uCropUv.x, uCropUv.z, uv.x);
    float sy = lerp(uCropUv.y, uCropUv.w, uv.y);
    float4 s = gReflect.SampleLevel(gLin, float2(sx, sy), 0.0);
    // Clamp FP16 ColorMatrix overshoot so vibrancy contrast matches standard [0, 1] premultiplied range.
    float sa = saturate(s.a);
    return float4(clamp(s.rgb, 0.0, sa), sa);
}

float4 main(PSIn i) : SV_Target {
    float2 sz = max(uRectInfo.xy, float2(1.0, 1.0));
    float2 px = i.pos.xy;
    float2 uv = saturate(px / sz);
    float4 acc = float4(0.0, 0.0, 0.0, 0.0);

    if (uRectInfo.z > 0.5) {
        // Mode 1: Custom-background frosted sidebar (optional blurred FP16 bg + vertical veil + linear sheen)
        if (uRectInfo.w > 0.5) {
            acc = sampleRefl(uv);
        }
        float4 veil = lerp(uBaseTop, uBaseBot, uv.y);
        float va = saturate(veil.a);
        float4 veilPm = float4(saturate(veil.rgb) * va, va);
        acc = veilPm + acc * (1.0 - va);
        if (uSheenDither.x > 0.5 && uSheenDither.y > 0.0005) {
            float st = saturate(1.0 - px.y / uSheenDither.x);
            float sa = saturate(st * uSheenDither.y);
            acc = float4(sa, sa, sa, sa) + acc * (1.0 - sa);
        }
    } else {
        // Mode 0: Docked/floating right-content reflection sidebar (base -> mirrored/masked reflect -> glaze)
        if (uFlags.x < 0.5) {
            float3 baseRgb = lerp(uBaseTop.rgb, uBaseBot.rgb, uv.y);
            if (uSheenDither.x > 0.5 && uSheenDither.y > 0.0005) {
                float st = saturate(1.0 - px.y / uSheenDither.x);
                baseRgb += float3(1.0, 1.0, 1.0) * (st * st) * uSheenDither.y;
            }
            baseRgb = saturate(baseRgb);
            float ba = saturate(uFlags.z);
            acc = float4(baseRgb * ba, ba);
        }
        if (uRectInfo.w > 0.5) {
            float maskW = evalSidebarMask(uv.x) * saturate(uFlags.w);
            if (maskW > 0.00001) {
                float4 reflPm = sampleRefl(uv) * maskW;
                acc = reflPm + acc * (1.0 - reflPm.a);
            }
        }
        float ga = saturate(uGlazeCol.a);
        if (ga > 0.00001) {
            float4 glazePm = float4(saturate(uGlazeCol.rgb) * ga, ga);
            acc = glazePm + acc * (1.0 - ga);
        }
    }

    float amp = max(uSheenDither.z, 0.0) / 255.0;
    float2 ipx = floor(px);
    float dither = tpdfDither(ipx) * amp;
    float outA = saturate(acc.a);
    if (outA >= 0.999) {
        float3 rgbMask = step(0.001, acc.rgb);
        return float4(saturate(acc.rgb + dither * rgbMask), 1.0);
    }
    if (outA <= 0.001) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    // Independent alpha TPDF dither preserves sub-LSB variation over bright Light Mode underlays
    // while keeping the valid premultiplied invariant `rgb <= a` intact.
    float ditherA = tpdfDither(ipx + float2(17.0, 41.0)) * amp;
    float finalA = saturate(outA + ditherA);
    float3 rgbMask = step(0.001, acc.rgb);
    float3 outRgb = clamp(acc.rgb + dither * rgbMask, 0.0, finalA);
    return float4(outRgb, finalA);
}
"#
);

// ============================================================================
// Constant Buffers (strictly 16-byte aligned)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
struct DownCB {
    /// One source texel in source backing UV.
    texel: [f32; 2],
    /// Output viewport UV -> source backing UV scale.
    uv_scale: [f32; 2],
    /// First valid source texel center (backing UV).
    uv_min: [f32; 2],
    /// Last valid source texel center (backing UV).
    uv_max: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrostBlurCB {
    /// xy = 1D step UV in source backing, z = sigma in step units, w = source mip level.
    blur_axis_sigma: [f32; 4],
    /// xy = logical valid output size `(valid_w, valid_h)` in px, zw = source valid UV extent.
    out_and_src_extent: [f32; 4],
    /// xy = first valid source texel center, zw = last valid source texel center.
    uv_clamp: [f32; 4],
}

/// Strictly vertical unit light direction in D3D11 screen space (`+Y` down):
/// `[0.0, -1.0]` places the primary specular arc along the TOP rim and the symmetric reflection
/// arc along the BOTTOM rim, tapering smoothly to quiet sides (`|nrm.y|` driven, zero diagonal bias).
pub const LIGHT_DIR_VERTICAL: [f32; 2] = [0.0, -1.0];

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassCB {
    tile_rect: [f32; 4],
    backdrop_info: [f32; 4],
    shape_geom: [f32; 4],
    shape_params: [f32; 4],
    optics0: [f32; 4],
    optics1: [f32; 4],
    optics2: [f32; 4],
    optics3: [f32; 4],
    tint: [f32; 4],
    light_caustic: [f32; 4],
    shadow: [f32; 4],
    solid_bg: [f32; 4],
    extra: [f32; 4],
    /// xy = valid backdrop UV max (`used / backing`), z = quality tier (`0/1/2`), w = unused.
    backdrop_bounds: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AmbientCB {
    rect_info: [f32; 4],
    base_top: [f32; 4],
    base_bot: [f32; 4],
    orb_pos: [[f32; 4]; 4],
    orb_col: [[f32; 4]; 4],
    sheen: [f32; 4],
    expand_geom: [f32; 4],
    expand_params: [f32; 4],
}

fn hash_ambient_cb(w: u32, h: u32, cb: &AmbientCB) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, b: &[u8]| {
        for &byte in b {
            *h ^= byte as u64;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&mut hash, &w.to_le_bytes());
    mix(&mut hash, &h.to_le_bytes());
    let raw_bytes = unsafe {
        std::slice::from_raw_parts(
            cb as *const AmbientCB as *const u8,
            std::mem::size_of::<AmbientCB>(),
        )
    };
    mix(&mut hash, raw_bytes);
    hash
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SidebarCompositeCB {
    rect_info: [f32; 4],
    flags: [f32; 4],
    base_top: [f32; 4],
    base_bot: [f32; 4],
    glaze_col: [f32; 4],
    sheen_dither: [f32; 4],
    crop_uv: [f32; 4],
}

fn hash_sidebar_composite_cb(w: u32, h: u32, reflect_gen: u64, cb: &SidebarCompositeCB) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, b: &[u8]| {
        for &byte in b {
            *h ^= byte as u64;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&mut hash, &w.to_le_bytes());
    mix(&mut hash, &h.to_le_bytes());
    mix(&mut hash, &reflect_gen.to_le_bytes());
    let raw_bytes = unsafe {
        std::slice::from_raw_parts(
            cb as *const SidebarCompositeCB as *const u8,
            std::mem::size_of::<SidebarCompositeCB>(),
        )
    };
    mix(&mut hash, raw_bytes);
    hash
}

/// Pure-Rust CPU mirror of the HLSL continuous-curvature squircle SDF (`sdRoundBox` /
/// `sdRoundBoxAmb`) matching Apple `kCACornerCurveContinuous` (`cornerSmoothing = 0.60`),
/// smoothly blending to exact L2 circles and full capsule endcaps as `r -> min(bx, by)`.
#[inline]
pub fn eval_continuous_squircle_sdf(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    const SHOULDER_MULT: f32 = 1.528665;
    const SMOOTHING: f32 = 0.60;
    const ARC_FULLNESS: f32 = 0.11333333;
    const ONE_MINUS_INV_SQRT2: f32 = 0.29289322;
    const LN2: f32 = std::f32::consts::LN_2;

    let min_h = bx.min(by).max(0.0);
    let rc = r.clamp(0.0, min_h);
    if rc <= 0.25 {
        let qx = px.abs() - bx;
        let qy = py.abs() - by;
        return qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0));
    }
    let p_raw = SHOULDER_MULT * rc;
    let k_sh = p_raw.min(min_h);
    let taper = if p_raw > min_h {
        ((min_h - rc) / (p_raw - rc).max(1e-5)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s_eff = SMOOTHING * taper;
    if s_eff <= 0.002 {
        let qx = px.abs() - bx + rc;
        let qy = py.abs() - by + rc;
        return qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - rc;
    }
    let r_arc = rc * (1.0 - ARC_FULLNESS * s_eff);
    let d45 = r_arc * ONE_MINUS_INV_SQRT2;
    let n = LN2 / (-(1.0 - d45 / k_sh.max(1e-5)).max(1e-4).ln());
    let qx = px.abs() - bx + k_sh;
    let qy = py.abs() - by + k_sh;
    if qx > 0.0 && qy > 0.0 {
        eval_squircle_corner_sdf(qx, qy, k_sh, n)
    } else {
        qx.max(qy) - k_sh
    }
}

/// Pure-Rust CPU mirror of HLSL `sdRoundBoxSoft` for smooth interior ridge normals.
#[inline]
pub fn eval_continuous_squircle_sdf_soft(
    px: f32,
    py: f32,
    bx: f32,
    by: f32,
    r: f32,
    k: f32,
) -> f32 {
    const SHOULDER_MULT: f32 = 1.528665;
    const SMOOTHING: f32 = 0.60;
    const ARC_FULLNESS: f32 = 0.11333333;
    const ONE_MINUS_INV_SQRT2: f32 = 0.29289322;
    const LN2: f32 = std::f32::consts::LN_2;

    #[inline]
    fn soft_max(a: f32, b: f32, k: f32) -> f32 {
        0.5 * (a + b + ((a - b) * (a - b) + k * k).sqrt()) - 0.5 * k
    }

    let min_h = bx.min(by).max(0.0);
    let rc = r.clamp(0.0, min_h);
    if rc <= 0.25 {
        let qx = px.abs() - bx;
        let qy = py.abs() - by;
        return soft_max(qx, qy, k).min(0.0) + qx.max(0.0).hypot(qy.max(0.0));
    }
    let p_raw = SHOULDER_MULT * rc;
    let k_sh = p_raw.min(min_h);
    let taper = if p_raw > min_h {
        ((min_h - rc) / (p_raw - rc).max(1e-5)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s_eff = SMOOTHING * taper;
    if s_eff <= 0.002 {
        let qx = px.abs() - bx + rc;
        let qy = py.abs() - by + rc;
        return soft_max(qx, qy, k).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - rc;
    }
    let r_arc = rc * (1.0 - ARC_FULLNESS * s_eff);
    let d45 = r_arc * ONE_MINUS_INV_SQRT2;
    let n = LN2 / (-(1.0 - d45 / k_sh.max(1e-5)).max(1e-4).ln());
    let qx = px.abs() - bx + k_sh;
    let qy = py.abs() - by + k_sh;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let corner_dist = if ox > 0.0 && oy > 0.0 {
        eval_squircle_corner_sdf(ox, oy, k_sh, n) + k_sh
    } else {
        ox.max(oy)
    };
    soft_max(qx, qy, k).min(0.0) + corner_dist - k_sh
}

#[inline]
fn eval_squircle_corner_sdf(ox: f32, oy: f32, k_sh: f32, n: f32) -> f32 {
    let m = ox.max(oy);
    if m <= 1e-6 {
        return -k_sh;
    }
    let tx = (ox / m).max(1e-6);
    let ty = (oy / m).max(1e-6);
    let rn = m * (tx.powf(n) + ty.powf(n)).powf(1.0 / n);
    let inv_rn = 1.0 / rn.max(1e-6);
    let gx = (ox * inv_rn).max(1e-6).powf(n - 1.0);
    let gy = (oy * inv_rn).max(1e-6).powf(n - 1.0);
    let gnorm = gx.hypot(gy);
    let w = (rn / k_sh.max(1e-5)).clamp(0.0, 1.0);
    let sw = w * w * (3.0 - 2.0 * w);
    let g_eff = 1.0 + (gnorm - 1.0) * sw;
    (rn - k_sh) / g_eff.max(0.5)
}

/// Resolved per-surface optical parameters (pure Rust, unit-testable without GPU).
#[derive(Clone, Copy, Debug)]
pub struct ResolvedGlassOptics {
    pub shape_kind: u32,
    pub refraction_px: f32,
    pub edge_reach: f32,
    pub edge_width: f32,
    pub dispersion: f32,
    pub frost: f32,
    pub backdrop_blur_px: f32,
    pub body: f32,
    pub absorption: f32,
    pub rim: f32,
    pub reflection: f32,
    pub highlight: f32,
    pub echo: f32,
    pub hairline: f32,
    pub hair_width: f32,
    pub vibrancy_sat: f32,
    pub tint_rgb: [f32; 3],
    pub tint_opacity: f32,
    pub dual_rim_arc: f32,
}

/// Resolves Apple HIG Clear vs Regular optical parameters calibrated to surface size, DPI,
/// component role, and user `LiquidGlassTuning`.
pub fn resolve_glass_optics(p: &GlassSurfaceParams) -> ResolvedGlassOptics {
    let dpr = p.dpr.max(1.0);
    let tuning = p.tuning.clamped();
    let w = p.rect_px.w.max(2.0);
    let h = p.rect_px.h.max(2.0);
    let min_side = w.min(h);
    let min_half = min_side * 0.5;
    let rad = p.radius_px.clamp(0.0, min_half);

    // 2 = circle, 1 = capsule/pill, 0 = rounded rect / sheet / popover
    let shape_kind = if rad >= min_half * 0.90 && (w - h).abs() <= 2.5 * dpr {
        2
    } else if rad >= min_half * 0.90 {
        1
    } else {
        0
    };

    // Determine Regular (text-heavy menu/modal/sidebar) vs Clear (floating bars/buttons/lyrics)
    let is_regular_surface = match tuning.style {
        LiquidGlassStyle::Clear => false,
        LiquidGlassStyle::Frosted => true,
        LiquidGlassStyle::Auto => !p.is_button && p.tint.a >= 0.36,
    };

    // Size-adaptive optical scale (matches Oliverrr V1 sizeAdaptation so 34px buttons, 62px pills,
    // and 360px popovers all exhibit natural, distortion-free lens curvature)
    let min_side_dip = min_side / dpr;
    let size_scale = (min_side_dip / 62.0).clamp(0.46, 1.15);
    let disp_size_scale = (min_side_dip / 56.0).clamp(0.42, 1.08);

    let (base_refr_dip, base_reach, base_edge_w, base_disp, base_frost, base_blur_dip) =
        if p.is_prominent_light {
            (0.0, 0.0, 0.21, 0.0, 0.0, 0.0)
        } else if is_regular_surface {
            match tuning.style {
                LiquidGlassStyle::Frosted => {
                    if p.is_button || p.tint.a < 0.36 {
                        (44.0, 0.135, 0.23, 1.55, 0.22, 5.2)
                    } else {
                        (46.0, 0.125, 0.22, 1.25, 0.28, 8.8)
                    }
                }
                _ => (48.0, 0.13, 0.22, 1.35, 0.20, 6.8),
            }
        } else {
            // Clear Liquid Glass (WebGL V2 calibrated for crisp live-media refraction)
            match tuning.style {
                LiquidGlassStyle::Clear => (70.0, 0.155, 0.22, 2.20, 0.025, 0.8),
                _ => {
                    if p.is_button {
                        (56.0, 0.145, 0.24, 1.75, 0.045, 1.2)
                    } else {
                        // Floating MiniPlayer & Lyrics pills
                        (66.0, 0.15, 0.22, 2.15, 0.055, 1.6)
                    }
                }
            }
        };

    let refr_mul = tuning.refraction_strength;
    let disp_mul = tuning.dispersion_strength;

    let refraction_px = base_refr_dip * size_scale * dpr * refr_mul;
    let edge_reach = (base_reach * (0.45 + 0.55 * refr_mul)).clamp(0.0, 0.30);
    let edge_width = base_edge_w;
    let dispersion =
        (base_disp * disp_size_scale * disp_mul * (0.25 + 0.75 * refr_mul.min(1.2))).clamp(0.0, 4.5);

    // Frosted preset & optional animation `blur_boost` (in DIPs, e.g. `0.0..=8.0` from iPadOS droplet
    // morph!) soften backdrop; reduced `refraction_blend` gracefully transitions into matte frost.
    let deg_t = (1.0 - p.refraction_blend.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let boost_dip = if p.blur_boost.is_finite() {
        p.blur_boost.clamp(0.0, 12.0)
    } else {
        0.0
    };
    let boost_norm = (boost_dip / 8.0).clamp(0.0, 1.0);
    let mut frost = (base_frost + deg_t * 0.25 + boost_norm * 0.22).clamp(0.0, 0.85);
    let mut backdrop_blur_px = (base_blur_dip + deg_t * 4.0 + boost_dip) * dpr;
    if p.light_mode && !p.is_prominent_light {
        frost = frost.max(if p.is_button { 0.14 } else { 0.18 });
        if tuning.style != LiquidGlassStyle::Clear {
            backdrop_blur_px = backdrop_blur_px.max((if p.is_button { 3.2 } else { 4.8 }) * dpr);
        }
    }

    // Coherent tint opacity honors caller intent (`0.16..0.24` clear pills, `0.42..0.88` menus/modals)
    let mut tint_opacity = if p.is_prominent_light {
        (0.92 + p.hover_t * 0.05).min(0.98)
    } else if is_regular_surface && tuning.style == LiquidGlassStyle::Frosted && p.tint.a < 0.36 {
        (p.tint.a + 0.16).clamp(0.28, 0.56)
    } else if tuning.style == LiquidGlassStyle::Clear && p.tint.a > 0.34 {
        (p.tint.a * 0.78).clamp(0.26, 0.76)
    } else {
        p.tint.a.clamp(0.14, 0.90)
    };
    tint_opacity = (tint_opacity + deg_t * (0.76 - tint_opacity).max(0.0)).clamp(0.0, 0.96);

    let mut tint_rgb = [p.tint.r, p.tint.g, p.tint.b];
    if let (Some(user), false) = (tuning.user_tint, p.is_prominent_light) {
        let (rgb, op) = user.glaze_over(tint_rgb, tint_opacity);
        tint_rgb = rgb;
        tint_opacity = op.clamp(0.0, 0.96);
    }

    let rim_base = if p.is_prominent_light { 0.42 } else { 0.46 };
    let rim = (rim_base * p.rim_mul.clamp(0.55, 1.45)).clamp(0.20, 0.85);

    ResolvedGlassOptics {
        shape_kind,
        refraction_px,
        edge_reach,
        edge_width,
        dispersion,
        frost,
        backdrop_blur_px,
        body: if p.is_prominent_light { 0.0 } else { 0.68 },
        absorption: if p.is_prominent_light { 0.0 } else { 0.52 },
        rim,
        reflection: if is_regular_surface { 0.38 } else { 0.48 },
        highlight: if p.is_button { 0.56 } else { 0.48 },
        echo: if is_regular_surface { 0.22 } else { 0.34 },
        hairline: 0.95,
        hair_width: if p.is_button { 0.56 } else { 0.52 },
        vibrancy_sat: if is_regular_surface { 1.18 } else { 1.26 },
        tint_rgb,
        tint_opacity,
        dual_rim_arc: 1.0,
    }
}

// ============================================================================
// D3D11 Runtime Shader Compilation (shared RAM + disk DXBC cache)
// ============================================================================

/// `D3DCOMPILE_OPTIMIZATION_LEVEL3`: Liquid Glass pixel shaders execute on every UI frame and are
/// cached on disk under `%LOCALAPPDATA%\AM-Light\shader_cache` via `viz_shader_cache`, amortizing
/// compilation cost to 0 ms on warm launches (without even loading `d3dcompiler_47.dll`!).
const LIQUID_GLASS_SHADER_OPT_FLAGS: u32 = 1 << 15;

fn compile_cached_glass_hlsl(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
) -> Result<Vec<u8>, String> {
    crate::viz_shader_cache::get_or_compile_hlsl_with_flags(
        cache_key,
        source,
        name_nul,
        target_nul,
        LIQUID_GLASS_SHADER_OPT_FLAGS,
    )
}

// ============================================================================
// Mip Pyramid & Tile Atlas Resources
// ============================================================================

/// Rounds a texture dimension up to the next 64 px bucket (minimum 64).
#[inline]
fn bucket_dim_64(v: u32) -> u32 {
    v.max(1).div_ceil(64).saturating_mul(64).max(64)
}

/// High-watermark reallocation policy shared by bucketed pyramids and dithered surfaces:
/// grow when the logical size no longer fits, shrink only when the backing is more than 2x
/// oversized on an axis (and larger than 256 px) so spring-morphing popovers and gradual
/// cover-shadow animations reuse one texture across every intermediate frame.
#[inline]
fn high_watermark_needs_realloc(cap_w: u32, cap_h: u32, w: u32, h: u32) -> bool {
    cap_w < w
        || cap_h < h
        || (cap_w > w.saturating_mul(2) && cap_w > 256)
        || (cap_h > h.saturating_mul(2) && cap_h > 256)
}

#[inline]
fn mip_count_for(w: u32, h: u32) -> u32 {
    let max_dim = w.max(h).max(1);
    (32 - max_dim.leading_zeros()).clamp(1, 5)
}

/// Tight horizontal capture ROI `(x0, width)` for a top/bottom glass strip, given the glass
/// x-spans (physical px) that will sample it. The union is padded by `48 DIP` (covers rim
/// reflection reach, interface probes and blur footprint) and snapped outward to 16 px so every
/// mip level (`<= 5` levels) keeps the same texel phase as a full-width capture. Returns the full
/// window width when `spans` is empty.
pub(crate) fn strip_capture_roi_x(spans: &[(u32, u32)], width_px: u32, dpi_scale: f32) -> (u32, u32) {
    let full = (0, width_px);
    let mut union: Option<(u32, u32)> = None;
    for &(l, r) in spans.iter().filter(|&&(l, r)| r > l) {
        union = Some(match union {
            Some((ul, ur)) => (ul.min(l), ur.max(r)),
            None => (l, r),
        });
    }
    let Some((l, r)) = union else {
        return full;
    };
    if width_px < 2 {
        return full;
    }
    let s = if dpi_scale.is_finite() { dpi_scale.max(1.0) } else { 1.0 };
    let pad = (48.0 * s).ceil() as u32;
    let x0 = (l.saturating_sub(pad) / 16) * 16;
    let x1 = r.saturating_add(pad).div_ceil(16).saturating_mul(16).min(width_px);
    if x1 <= x0 + 1 {
        return full;
    }
    (x0, x1 - x0)
}

struct FrostedBlurPair {
    _temp_tex: ID3D11Texture2D,
    temp_rtv: ID3D11RenderTargetView,
    temp_srv: ID3D11ShaderResourceView,
    _out_tex: ID3D11Texture2D,
    out_rtv: ID3D11RenderTargetView,
    out_srv: ID3D11ShaderResourceView,
    cap_w: u32,
    cap_h: u32,
    valid_w: u32,
    valid_h: u32,
    ready: bool,
}

impl FrostedBlurPair {
    fn create(device: &ID3D11Device, cap_w: u32, cap_h: u32) -> Result<Self, String> {
        let w = cap_w.clamp(2, 4096);
        let h = cap_h.clamp(2, 4096);
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let make_one = || -> Result<
                (
                    ID3D11Texture2D,
                    ID3D11RenderTargetView,
                    ID3D11ShaderResourceView,
                ),
                String,
            > {
                let mut tex_opt: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                    .map_err(|e| format!("CreateTexture2D frost blur: {e}"))?;
                let tex = tex_opt.ok_or_else(|| "frost blur tex null".to_string())?;
                let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
                device
                    .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                    .map_err(|e| format!("CreateRTV frost blur: {e}"))?;
                let rtv = rtv_opt.ok_or_else(|| "frost blur rtv null".to_string())?;
                let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
                device
                    .CreateShaderResourceView(&tex, None, Some(&mut srv_opt))
                    .map_err(|e| format!("CreateSRV frost blur: {e}"))?;
                let srv = srv_opt.ok_or_else(|| "frost blur srv null".to_string())?;
                Ok((tex, rtv, srv))
            };
            let (temp_tex, temp_rtv, temp_srv) = make_one()?;
            let (out_tex, out_rtv, out_srv) = make_one()?;
            Ok(Self {
                _temp_tex: temp_tex,
                temp_rtv,
                temp_srv,
                _out_tex: out_tex,
                out_rtv,
                out_srv,
                cap_w: w,
                cap_h: h,
                valid_w: 0,
                valid_h: 0,
                ready: false,
            })
        }
    }
}

struct BackdropPyramid {
    tex: ID3D11Texture2D,
    /// Non-sRGB (`UNORM`) view sampled by the glass shader: returns sRGB-encoded values with
    /// trilinear filtering in encoded space, exactly like the reference `UNORM` pyramid.
    full_srv: ID3D11ShaderResourceView,
    /// Per-mip views read by the downsample pass (`UNORM_SRGB` when `hw_srgb`).
    mip_srvs: Vec<ID3D11ShaderResourceView>,
    /// Per-mip render targets written by the downsample pass (`UNORM_SRGB` when `hw_srgb`).
    mip_rtvs: Vec<ID3D11RenderTargetView>,
    /// Backing texture size (`cap`).
    width: u32,
    height: u32,
    /// Allocated mip levels of the backing texture.
    mip_levels: u32,
    /// Logical (valid) captured size inside the backing texture.
    used_w: u32,
    used_h: u32,
    /// Mip levels valid for the current logical capture.
    used_mips: u32,
    /// Hardware sRGB views available (`B8G8R8A8_TYPELESS` texture).
    hw_srgb: bool,
    origin_x_px: f32,
    origin_y_px: f32,
    /// Lazy resolution-scaled separable Gaussian frosted blur surfaces (allocated only in `FrostedGlass`).
    frost: Option<FrostedBlurPair>,
}

impl BackdropPyramid {
    /// Creates a pyramid backing of `width x height`. Prefers a `B8G8R8A8_TYPELESS` texture
    /// with `_UNORM_SRGB` mip views (hardware sRGB linearize/encode in the downsample pass),
    /// falling back cleanly to the reference `B8G8R8A8_UNORM` texture if any view is rejected.
    fn create(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, String> {
        match Self::create_with(device, width, height, true) {
            Ok(p) => Ok(p),
            Err(_) => Self::create_with(device, width, height, false),
        }
    }

    fn create_with(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        hw_srgb: bool,
    ) -> Result<Self, String> {
        let w = width.max(2);
        let h = height.max(2);
        let mip_levels = mip_count_for(w, h);
        let (tex_fmt, plain_fmt, mip_fmt): (DXGI_FORMAT, DXGI_FORMAT, DXGI_FORMAT) = if hw_srgb {
            (
                DXGI_FORMAT_B8G8R8A8_TYPELESS,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            )
        } else {
            (
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            )
        };

        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: mip_levels,
                ArraySize: 1,
                Format: tex_fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                .map_err(|e| format!("CreateTexture2D backdrop pyramid: {e}"))?;
            let tex = tex_opt.ok_or_else(|| "backdrop pyramid texture null".to_string())?;

            let full_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: plain_fmt,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: mip_levels,
                    },
                },
            };
            let mut full_srv_opt: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&tex, Some(&full_srv_desc), Some(&mut full_srv_opt))
                .map_err(|e| format!("CreateShaderResourceView full: {e}"))?;
            let full_srv = full_srv_opt.ok_or_else(|| "full_srv null".to_string())?;

            let mut mip_srvs = Vec::with_capacity((mip_levels.saturating_sub(1)) as usize);
            let mut mip_rtvs = Vec::with_capacity((mip_levels.saturating_sub(1)) as usize);
            for m in 0..(mip_levels.saturating_sub(1)) {
                let s_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: mip_fmt,
                    ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: m,
                            MipLevels: 1,
                        },
                    },
                };
                let mut s_opt: Option<ID3D11ShaderResourceView> = None;
                device
                    .CreateShaderResourceView(&tex, Some(&s_desc), Some(&mut s_opt))
                    .map_err(|e| format!("CreateShaderResourceView mip {m}: {e}"))?;
                mip_srvs.push(s_opt.ok_or_else(|| "mip_srv null".to_string())?);

                let r_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: mip_fmt,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: windows::Win32::Graphics::Direct3D11::D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: m + 1 },
                    },
                };
                let mut r_opt: Option<ID3D11RenderTargetView> = None;
                device
                    .CreateRenderTargetView(&tex, Some(&r_desc), Some(&mut r_opt))
                    .map_err(|e| format!("CreateRenderTargetView mip {}: {e}", m + 1))?;
                mip_rtvs.push(r_opt.ok_or_else(|| "mip_rtv null".to_string())?);
            }

            Ok(Self {
                tex,
                full_srv,
                mip_srvs,
                mip_rtvs,
                width: w,
                height: h,
                mip_levels,
                used_w: w,
                used_h: h,
                used_mips: mip_levels,
                hw_srgb,
                origin_x_px: 0.0,
                origin_y_px: 0.0,
                frost: None,
            })
        }
    }
}

struct TileAtlas {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    d2d_bmp: ID2D1Bitmap1,
    width: u32,
    height: u32,
    cursor_x: u32,
    cursor_y: u32,
    row_h: u32,
    last_flush_seq: u64,
}

impl TileAtlas {
    fn create(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = width.clamp(512, 4096);
        let h = height.clamp(512, 2048);
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                .map_err(|e| format!("CreateTexture2D tile atlas: {e}"))?;
            let tex = tex_opt.ok_or_else(|| "tile atlas tex null".to_string())?;

            let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                .map_err(|e| format!("CreateRenderTargetView tile atlas: {e}"))?;
            let rtv = rtv_opt.ok_or_else(|| "tile atlas rtv null".to_string())?;

            let surface: IDXGISurface = tex
                .cast()
                .map_err(|e| format!("tile atlas IDXGISurface cast: {e}"))?;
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
            let d2d_bmp = dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface tile atlas: {e}"))?;

            Ok(Self {
                _tex: tex,
                rtv,
                d2d_bmp,
                width: w,
                height: h,
                cursor_x: 0,
                cursor_y: 0,
                row_h: 0,
                last_flush_seq: u64::MAX,
            })
        }
    }

    fn reset_if_flushed(&mut self, flush_seq: u64) {
        if self.last_flush_seq != flush_seq {
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.row_h = 0;
            self.last_flush_seq = flush_seq;
        }
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        const GUTTER: u32 = 2;
        if w + GUTTER > self.width || h + GUTTER > self.height {
            return None;
        }
        if self.cursor_x + w + GUTTER > self.width {
            self.cursor_x = 0;
            self.cursor_y = self.cursor_y.saturating_add(self.row_h + GUTTER);
            self.row_h = 0;
        }
        if self.cursor_y + h + GUTTER > self.height {
            return None;
        }
        let pos = (self.cursor_x, self.cursor_y);
        self.cursor_x += w + GUTTER;
        if h > self.row_h {
            self.row_h = h;
        }
        Some(pos)
    }
}

struct ContextStateGuard<'a> {
    ctx: &'a ID3D11DeviceContext,
    ctx1: &'a ID3D11DeviceContext1,
    prev: Option<ID3DDeviceContextState>,
}

impl<'a> ContextStateGuard<'a> {
    unsafe fn enter(
        ctx: &'a ID3D11DeviceContext,
        ctx1: &'a ID3D11DeviceContext1,
        glass_state: &ID3DDeviceContextState,
    ) -> Self {
        let mut prev: Option<ID3DDeviceContextState> = None;
        ctx1.SwapDeviceContextState(glass_state, Some(&mut prev));
        Self { ctx, ctx1, prev }
    }
}

impl<'a> Drop for ContextStateGuard<'a> {
    fn drop(&mut self) {
        unsafe {
            let empty_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
            let empty_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
            self.ctx.OMSetRenderTargets(Some(&empty_rtvs), None);
            self.ctx.PSSetShaderResources(0, Some(&empty_srvs));
            if let Some(ref prev) = self.prev {
                self.ctx1.SwapDeviceContextState(prev, None);
            }
        }
    }
}

struct CachedDitherSurface {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    d2d_bmp: ID2D1Bitmap1,
    /// Backing texture size (64 px bucketed high-watermark).
    cap_w: u32,
    cap_h: u32,
    /// Logical rendered size inside the backing texture (`(0, 0, used_w, used_h)`).
    used_w: u32,
    used_h: u32,
    last_hash: u64,
    valid: bool,
    written_at_flush_seq: u64,
}

impl CachedDitherSurface {
    fn create(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        cap_w: u32,
        cap_h: u32,
    ) -> Result<Self, String> {
        let w = cap_w.clamp(2, 4096);
        let h = cap_h.clamp(2, 4096);
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                .map_err(|e| format!("CreateTexture2D dither surface: {e}"))?;
            let tex = tex_opt.ok_or_else(|| "dither surface tex null".to_string())?;

            let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                .map_err(|e| format!("CreateRenderTargetView dither surface: {e}"))?;
            let rtv = rtv_opt.ok_or_else(|| "dither surface rtv null".to_string())?;

            let surface: IDXGISurface = tex
                .cast()
                .map_err(|e| format!("dither surface IDXGISurface cast: {e}"))?;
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
            let d2d_bmp = dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface dither surface: {e}"))?;

            Ok(Self {
                _tex: tex,
                rtv,
                d2d_bmp,
                cap_w: w,
                cap_h: h,
                used_w: 0,
                used_h: 0,
                last_hash: 0,
                valid: false,
                written_at_flush_seq: u64::MAX,
            })
        }
    }
}

// ============================================================================
// LiquidGlassGpu Engine
// ============================================================================

pub struct LiquidGlassGpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    ctx1: ID3D11DeviceContext1,
    ctx_state: ID3DDeviceContextState,

    vs_quad: ID3D11VertexShader,
    /// 13-tap hardware-sRGB downsample (`Lossless` / `Balanced`).
    ps_down: ID3D11PixelShader,
    /// 5-tap hardware-sRGB Dual-Kawase downsample (`Eco` only).
    ps_down_fast: ID3D11PixelShader,
    /// Reference 13-tap software-sRGB downsample (fallback for non-TYPELESS pyramids).
    ps_down_sw: ID3D11PixelShader,
    /// 1D separable analytical Gaussian blur shader for `FrostedGlass` fineness scaling.
    ps_frost_blur: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    ps_ambient: ID3D11PixelShader,
    ps_sidebar_composite: ID3D11PixelShader,
    cb_down: ID3D11Buffer,
    cb_frost_blur: ID3D11Buffer,
    cb_glass: ID3D11Buffer,
    cb_ambient: ID3D11Buffer,
    cb_sidebar_composite: ID3D11Buffer,
    sampler_lin: ID3D11SamplerState,
    blend_replace: ID3D11BlendState,
    raster_scissor: ID3D11RasterizerState,

    top_strip: Option<BackdropPyramid>,
    bot_strip: Option<BackdropPyramid>,
    full_window: Option<BackdropPyramid>,
    local_region: Option<BackdropPyramid>,

    atlas: Option<TileAtlas>,
    sidebar_surface: Option<CachedDitherSurface>,
    sidebar_composite_surface: Option<CachedDitherSurface>,
    sidebar_reflect_srv_cache: Option<(u64, ID3D11ShaderResourceView)>,
    ambient_surface: Option<CachedDitherSurface>,
    solid_bg_surface: Option<CachedDitherSurface>,
    cover_shadow_surface: Option<CachedDitherSurface>,
    visual_tier: u8,
    frosted_resolution: f32,
    frosted_border_light: bool,
    dpi_scale: f32,
}

impl LiquidGlassGpu {
    /// Initializes the D3D11 HLSL Liquid Glass engine on an existing `ID3D11Device`.
    /// Returns `Err(...)` cleanly if `ID3D11Device1` or `d3dcompiler_47.dll` is unavailable,
    /// allowing `D2DRenderer` to fall back seamlessly to its built-in Direct2D path.
    pub fn new(device: &ID3D11Device, _dc: &ID2D1DeviceContext) -> Result<Self, String> {
        let vs_bc = compile_cached_glass_hlsl(
            "lg_vs_fullscreen",
            HLSL_VS_FULLSCREEN,
            b"glass_vs.hlsl\0",
            b"vs_4_0\0",
        )?;
        let ps_down_bc = compile_cached_glass_hlsl(
            "lg_ps_down",
            HLSL_PS_DOWN,
            b"glass_down.hlsl\0",
            b"ps_4_0\0",
        )?;
        let ps_down_fast_bc = compile_cached_glass_hlsl(
            "lg_ps_down_fast",
            HLSL_PS_DOWN_FAST,
            b"glass_down_fast.hlsl\0",
            b"ps_4_0\0",
        )?;
        let ps_down_sw_bc = compile_cached_glass_hlsl(
            "lg_ps_down_sw",
            HLSL_PS_DOWN_SW,
            b"glass_down_sw.hlsl\0",
            b"ps_4_0\0",
        )?;
        let ps_frost_blur_bc = compile_cached_glass_hlsl(
            "lg_ps_frost_blur",
            HLSL_PS_FROST_BLUR,
            b"glass_frost_blur.hlsl\0",
            b"ps_4_0\0",
        )?;
        let ps_glass_bc = compile_cached_glass_hlsl(
            "lg_ps_liquid_glass",
            HLSL_PS_LIQUID_GLASS,
            b"glass_v2.hlsl\0",
            b"ps_4_0\0",
        )?;
        let ps_ambient_bc = compile_cached_glass_hlsl(
            "lg_ps_ambient_backdrop",
            HLSL_PS_AMBIENT_BACKDROP,
            b"ambient_dither.hlsl\0",
            b"ps_4_0\0",
        )?;

        unsafe {
            let device1: ID3D11Device1 = device
                .cast()
                .map_err(|e| format!("ID3D11Device1 cast failed: {e}"))?;
            let ctx = device
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext failed: {e}"))?;
            let ctx1: ID3D11DeviceContext1 = ctx
                .cast()
                .map_err(|e| format!("ID3D11DeviceContext1 cast failed: {e}"))?;

            let fl = device.GetFeatureLevel();
            let fls = [fl];
            let mut chosen_fl = D3D_FEATURE_LEVEL_11_0;
            let mut ctx_state_opt: Option<ID3DDeviceContextState> = None;
            device1
                .CreateDeviceContextState(
                    0,
                    &fls,
                    D3D11_SDK_VERSION,
                    &ID3D11Device::IID,
                    Some(&mut chosen_fl),
                    Some(&mut ctx_state_opt),
                )
                .map_err(|e| format!("CreateDeviceContextState failed: {e}"))?;
            let ctx_state = ctx_state_opt.ok_or_else(|| "ctx_state null".to_string())?;

            let mut vs_opt: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(&vs_bc, None, Some(&mut vs_opt))
                .map_err(|e| format!("CreateVertexShader failed: {e}"))?;
            let vs_quad = vs_opt.ok_or_else(|| "vs_quad null".to_string())?;

            let mut ps_down_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_down_bc, None, Some(&mut ps_down_opt))
                .map_err(|e| format!("CreatePixelShader ps_down failed: {e}"))?;
            let ps_down = ps_down_opt.ok_or_else(|| "ps_down null".to_string())?;

            let mut ps_down_fast_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_down_fast_bc, None, Some(&mut ps_down_fast_opt))
                .map_err(|e| format!("CreatePixelShader ps_down_fast failed: {e}"))?;
            let ps_down_fast = ps_down_fast_opt.ok_or_else(|| "ps_down_fast null".to_string())?;

            let mut ps_down_sw_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_down_sw_bc, None, Some(&mut ps_down_sw_opt))
                .map_err(|e| format!("CreatePixelShader ps_down_sw failed: {e}"))?;
            let ps_down_sw = ps_down_sw_opt.ok_or_else(|| "ps_down_sw null".to_string())?;

            let mut ps_frost_blur_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_frost_blur_bc, None, Some(&mut ps_frost_blur_opt))
                .map_err(|e| format!("CreatePixelShader ps_frost_blur failed: {e}"))?;
            let ps_frost_blur =
                ps_frost_blur_opt.ok_or_else(|| "ps_frost_blur null".to_string())?;

            let mut ps_glass_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_glass_bc, None, Some(&mut ps_glass_opt))
                .map_err(|e| format!("CreatePixelShader ps_glass failed: {e}"))?;
            let ps_glass = ps_glass_opt.ok_or_else(|| "ps_glass null".to_string())?;

            let mut ps_amb_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_ambient_bc, None, Some(&mut ps_amb_opt))
                .map_err(|e| format!("CreatePixelShader ps_ambient failed: {e}"))?;
            let ps_ambient = ps_amb_opt.ok_or_else(|| "ps_ambient null".to_string())?;

            let try_create_sidebar_ps =
                |profile: crate::viz_shader_cache::ShaderProfile| -> Result<ID3D11PixelShader, String> {
                    let key = profile.scoped_cache_key("lg_ps_sidebar_composite");
                    let bc = compile_cached_glass_hlsl(
                        &key,
                        HLSL_PS_SIDEBAR_COMPOSITE,
                        b"sidebar_composite_dither.hlsl\0",
                        profile.ps_target_nul(),
                    )?;
                    let mut ps_opt: Option<ID3D11PixelShader> = None;
                    device
                        .CreatePixelShader(&bc, None, Some(&mut ps_opt))
                        .map_err(|e| format!("CreatePixelShader ps_sidebar_composite ({key}): {e}"))?;
                    ps_opt.ok_or_else(|| format!("ps_sidebar_composite null ({key})"))
                };
            let sb_profile = crate::viz_shader_cache::ShaderProfile::for_feature_level(fl);
            let ps_sidebar_composite = match try_create_sidebar_ps(sb_profile) {
                Ok(ps) => ps,
                Err(first_err) => match sb_profile.fallback_profile() {
                    Some(fb) => try_create_sidebar_ps(fb)
                        .map_err(|fb_err| format!("{first_err}; fallback: {fb_err}"))?,
                    None => return Err(first_err),
                },
            };

            let make_cb = |byte_w: u32| -> Result<ID3D11Buffer, String> {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: (byte_w + 15) & !15,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                    StructureByteStride: 0,
                };
                let mut buf_opt: Option<ID3D11Buffer> = None;
                device
                    .CreateBuffer(&desc, None, Some(&mut buf_opt))
                    .map_err(|e| format!("CreateBuffer cb: {e}"))?;
                buf_opt.ok_or_else(|| "cb null".to_string())
            };
            let cb_down = make_cb(std::mem::size_of::<DownCB>() as u32)?;
            let cb_frost_blur = make_cb(std::mem::size_of::<FrostBlurCB>() as u32)?;
            let cb_glass = make_cb(std::mem::size_of::<GlassCB>() as u32)?;
            let cb_ambient = make_cb(std::mem::size_of::<AmbientCB>() as u32)?;
            let cb_sidebar_composite = make_cb(std::mem::size_of::<SidebarCompositeCB>() as u32)?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut samp_opt: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut samp_opt))
                .map_err(|e| format!("CreateSamplerState: {e}"))?;
            let sampler_lin = samp_opt.ok_or_else(|| "sampler null".to_string())?;

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: false.into(),
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            let mut blend_opt: Option<ID3D11BlendState> = None;
            device
                .CreateBlendState(&blend_desc, Some(&mut blend_opt))
                .map_err(|e| format!("CreateBlendState: {e}"))?;
            let blend_replace = blend_opt.ok_or_else(|| "blend_replace null".to_string())?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: false.into(),
                ScissorEnable: true.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
            };
            let mut rast_opt: Option<ID3D11RasterizerState> = None;
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rast_opt))
                .map_err(|e| format!("CreateRasterizerState: {e}"))?;
            let raster_scissor = rast_opt.ok_or_else(|| "raster_scissor null".to_string())?;

            // Initialize isolated context state once with our invariant pipeline bindings
            {
                let _guard = ContextStateGuard::enter(&ctx, &ctx1, &ctx_state);
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.IASetInputLayout(None);
                ctx.VSSetShader(&vs_quad, None);
                ctx.RSSetState(&raster_scissor);
                ctx.OMSetBlendState(&blend_replace, None, 0xFFFF_FFFF);
                let samps = [Some(sampler_lin.clone())];
                ctx.PSSetSamplers(0, Some(&samps));
            }

            // Lazy-allocate `TileAtlas` on the first `render_surface` call (saves 8 MB VRAM when
            // Liquid Glass is disabled or before glass is drawn).
            let atlas = None;

            Ok(Self {
                device: device.clone(),
                ctx,
                ctx1,
                ctx_state,
                vs_quad,
                ps_down,
                ps_down_fast,
                ps_down_sw,
                ps_frost_blur,
                ps_glass,
                ps_ambient,
                ps_sidebar_composite,
                cb_down,
                cb_frost_blur,
                cb_glass,
                cb_ambient,
                cb_sidebar_composite,
                sampler_lin,
                blend_replace,
                raster_scissor,
                top_strip: None,
                bot_strip: None,
                full_window: None,
                local_region: None,
                atlas,
                sidebar_surface: None,
                sidebar_composite_surface: None,
                sidebar_reflect_srv_cache: None,
                ambient_surface: None,
                solid_bg_surface: None,
                cover_shadow_surface: None,
                visual_tier: 2,
                frosted_resolution: 0.50,
                frosted_border_light: false,
                dpi_scale: 1.0,
            })
        }
    }

    #[inline]
    pub fn visual_tier(&self) -> u8 {
        self.visual_tier
    }

    #[inline]
    pub fn set_visual_tier(&mut self, tier: u8) {
        self.visual_tier = tier.min(2);
    }

    #[inline]
    pub fn frosted_glass_resolution(&self) -> f32 {
        self.frosted_resolution
    }

    #[inline]
    pub fn set_frosted_glass_resolution(&mut self, resolution: f32) {
        self.frosted_resolution = if resolution.is_finite() {
            resolution.clamp(0.25, 1.00)
        } else {
            0.50
        };
    }

    #[inline]
    pub fn set_frosted_glass_border_light(&mut self, light: bool) {
        self.frosted_border_light = light;
    }

    #[inline]
    pub fn set_dpi_scale(&mut self, dpi_scale: f32) {
        self.dpi_scale = if dpi_scale.is_finite() {
            dpi_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
    }

    pub fn atlas_bitmap(&self) -> Option<&ID2D1Bitmap1> {
        self.atlas.as_ref().map(|a| &a.d2d_bmp)
    }

    /// Releases cached backdrop pyramids (and optionally tile atlas & dithered ambient surfaces)
    /// on aggressive memory trim or resize.
    pub fn release_surfaces(&mut self, include_atlas: bool) {
        self.top_strip = None;
        self.bot_strip = None;
        self.full_window = None;
        self.local_region = None;
        self.ambient_surface = None;
        self.solid_bg_surface = None;
        self.cover_shadow_surface = None;
        self.sidebar_composite_surface = None;
        self.sidebar_reflect_srv_cache = None;
        if include_atlas {
            self.atlas = None;
            self.sidebar_surface = None;
        }
    }

    pub fn release_sidebar_composite_surfaces(&mut self) {
        self.sidebar_composite_surface = None;
        self.sidebar_reflect_srv_cache = None;
    }

    pub fn release_ambient_expand_surface(&mut self) {
        self.ambient_surface = None;
    }

    /// Releases cached dithered ambient, solid-bg, and cover-shadow surfaces (up to ~40 MB VRAM).
    pub fn release_dither_surfaces(&mut self) {
        self.ambient_surface = None;
        self.solid_bg_surface = None;
        self.cover_shadow_surface = None;
        self.sidebar_composite_surface = None;
        self.sidebar_reflect_srv_cache = None;
    }

    pub fn release_cover_shadow_surface(&mut self) {
        self.cover_shadow_surface = None;
    }

    pub fn release_full_window_surface(&mut self) {
        self.full_window = None;
    }

    pub fn snapshot_allocated_bytes(&self) -> u64 {
        fn pyr_bytes(p: &Option<BackdropPyramid>) -> u64 {
            let Some(pyr) = p.as_ref() else {
                return 0;
            };
            let mut sum = 0u64;
            let mut w = pyr.width.max(1);
            let mut h = pyr.height.max(1);
            for _ in 0..pyr.mip_levels.max(1) {
                sum += (w as u64) * (h as u64) * 4;
                w = (w / 2).max(1);
                h = (h / 2).max(1);
            }
            if let Some(ref f) = pyr.frost {
                sum += (f.cap_w as u64) * (f.cap_h as u64) * 8;
            }
            sum
        }
        pyr_bytes(&self.top_strip)
            + pyr_bytes(&self.bot_strip)
            + pyr_bytes(&self.full_window)
            + pyr_bytes(&self.local_region)
    }

    pub fn strip_dims(&self) -> (u32, u32, u32, u32) {
        let (tw, th) = self
            .top_strip
            .as_ref()
            .map(|p| (p.width, p.height))
            .unwrap_or((0, 0));
        let (bw, bh) = self
            .bot_strip
            .as_ref()
            .map(|p| (p.width, p.height))
            .unwrap_or((0, 0));
        (tw, th, bw, bh)
    }

    pub fn has_slot(&self, slot: GlassBackdropSlot) -> bool {
        match slot {
            GlassBackdropSlot::TopStrip => self.top_strip.is_some(),
            GlassBackdropSlot::BottomStrip => self.bot_strip.is_some(),
            GlassBackdropSlot::FullWindow => self.full_window.is_some(),
            GlassBackdropSlot::LocalRegion => self.local_region.is_some(),
            GlassBackdropSlot::SolidColor => true,
        }
    }

    fn slot_mut(&mut self, slot: GlassBackdropSlot) -> Option<&mut Option<BackdropPyramid>> {
        match slot {
            GlassBackdropSlot::TopStrip => Some(&mut self.top_strip),
            GlassBackdropSlot::BottomStrip => Some(&mut self.bot_strip),
            GlassBackdropSlot::FullWindow => Some(&mut self.full_window),
            GlassBackdropSlot::LocalRegion => Some(&mut self.local_region),
            GlassBackdropSlot::SolidColor => None,
        }
    }

    fn slot_ref(&self, slot: GlassBackdropSlot) -> Option<&BackdropPyramid> {
        match slot {
            GlassBackdropSlot::TopStrip => self.top_strip.as_ref(),
            GlassBackdropSlot::BottomStrip => self.bot_strip.as_ref(),
            GlassBackdropSlot::FullWindow => self.full_window.as_ref(),
            GlassBackdropSlot::LocalRegion => self.local_region.as_ref(),
            GlassBackdropSlot::SolidColor => None,
        }
    }

    unsafe fn write_cb<T: Copy>(&self, buf: &ID3D11Buffer, data: &T) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if self
            .ctx
            .Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .is_err()
            || mapped.pData.is_null()
        {
            return false;
        }
        std::ptr::copy_nonoverlapping(data as *const T, mapped.pData as *mut T, 1);
        self.ctx.Unmap(buf, 0);
        true
    }

    /// Captures `[src_x..src_x+w, src_y..src_y+h]` from a DXGI-backed D2D render target directly
    /// into Mip 0 of `slot`'s `BackdropPyramid` on GPU, then builds its 13-tap dual-filter mip
    /// pyramid (`mip 1..mip_levels`). Caller must have flushed `dc` beforehand!
    pub fn capture_and_build_pyramid(
        &mut self,
        slot: GlassBackdropSlot,
        active_tgt: &ID2D1Bitmap1,
        src_x: u32,
        src_y: u32,
        w: u32,
        h: u32,
    ) -> bool {
        self.capture_and_build_pyramid_ex(slot, active_tgt, src_x, src_y, w, h, false)
    }

    pub fn capture_and_build_pyramid_ex(
        &mut self,
        slot: GlassBackdropSlot,
        active_tgt: &ID2D1Bitmap1,
        src_x: u32,
        src_y: u32,
        w: u32,
        h: u32,
        fast_frosted: bool,
    ) -> bool {
        if w < 2 || h < 2 || matches!(slot, GlassBackdropSlot::SolidColor) {
            return false;
        }
        unsafe {
            let Ok(surface) = active_tgt.GetSurface() else {
                return false;
            };
            let Ok(src_tex) = surface.cast::<ID3D11Texture2D>() else {
                return false;
            };
            let Ok(src_res) = src_tex.cast::<ID3D11Resource>() else {
                return false;
            };

            let device = self.device.clone();
            let visual_tier = self.visual_tier;
            let frosted_res = self.frosted_resolution.clamp(0.25, 1.00);
            let dpr = self.dpi_scale.clamp(1.0, 4.0);
            let Some(slot_opt) = self.slot_mut(slot) else {
                return false;
            };
            // `LocalRegion` (spring-morphing popovers / menus / modals) uses a 64 px bucketed
            // high-watermark backing; strips and full-window captures keep exact-size backings.
            let bucketed = matches!(slot, GlassBackdropSlot::LocalRegion);
            let need_realloc = match slot_opt {
                Some(pyr) if bucketed => {
                    high_watermark_needs_realloc(pyr.width, pyr.height, w, h)
                }
                Some(pyr) => pyr.width != w || pyr.height != h,
                None => true,
            };
            if need_realloc {
                let (cw, ch) = if bucketed {
                    // 25% growth headroom so a spring-opening popover crosses only a couple of
                    // buckets (the >2x shrink rule still bounds the waste).
                    (
                        bucket_dim_64(w.saturating_add(w / 4)),
                        bucket_dim_64(h.saturating_add(h / 4)),
                    )
                } else {
                    (w, h)
                };
                match BackdropPyramid::create(&device, cw, ch) {
                    Ok(pyr) => *slot_opt = Some(pyr),
                    Err(_) => return false,
                }
            }
            let Some(pyr) = slot_opt.as_mut() else {
                return false;
            };
            pyr.origin_x_px = src_x as f32;
            pyr.origin_y_px = src_y as f32;
            pyr.used_w = w;
            pyr.used_h = h;
            pyr.used_mips = mip_count_for(w, h).min(pyr.mip_levels);
            let dst_tex = pyr.tex.clone();
            let mip_levels = pyr.used_mips;
            let cap_w = pyr.width;
            let cap_h = pyr.height;
            let hw_srgb = pyr.hw_srgb;
            let mip_srvs = pyr.mip_srvs.clone();
            let mip_rtvs = pyr.mip_rtvs.clone();

            if !fast_frosted {
                pyr.frost = None;
            }
            let frost_src_mip: u32 = if !fast_frosted || frosted_res >= 0.70 {
                0
            } else if frosted_res >= 0.36 {
                1.min(mip_levels.saturating_sub(1))
            } else {
                2.min(mip_levels.saturating_sub(1))
            };
            let build_mips_to = if fast_frosted {
                frost_src_mip + 1
            } else {
                mip_levels
            };
            if fast_frosted {
                let fw = ((w as f32) * frosted_res).round().clamp(2.0, w as f32) as u32;
                let fh = ((h as f32) * frosted_res).round().clamp(2.0, h as f32) as u32;
                let need_frost_alloc = match &pyr.frost {
                    Some(f) if bucketed => high_watermark_needs_realloc(f.cap_w, f.cap_h, fw, fh),
                    Some(f) => f.cap_w != fw || f.cap_h != fh,
                    None => true,
                };
                if need_frost_alloc {
                    let (cfw, cfh) = if bucketed {
                        (
                            bucket_dim_64(fw.saturating_add(fw / 4)),
                            bucket_dim_64(fh.saturating_add(fh / 4)),
                        )
                    } else {
                        (fw, fh)
                    };
                    pyr.frost = FrostedBlurPair::create(&device, cfw, cfh).ok();
                }
                if let Some(ref mut f) = pyr.frost {
                    f.valid_w = fw;
                    f.valid_h = fh;
                    f.ready = false;
                }
            }
            let full_srv_for_frost = pyr.full_srv.clone();
            let frost_views = pyr.frost.as_ref().map(|f| {
                (
                    f.temp_rtv.clone(),
                    f.temp_srv.clone(),
                    f.out_rtv.clone(),
                    f.cap_w,
                    f.cap_h,
                    f.valid_w,
                    f.valid_h,
                )
            });

            let Ok(dst_res) = dst_tex.cast::<ID3D11Resource>() else {
                return false;
            };
            let down_ps = if !hw_srgb {
                self.ps_down_sw.clone()
            } else if fast_frosted {
                // Always use 13-tap anti-aliased prefilter for FrostedGlass Mip 1..2 (zero diagonal Kawase ringing)
                self.ps_down.clone()
            } else if visual_tier >= 2 {
                self.ps_down_fast.clone()
            } else {
                self.ps_down.clone()
            };

            let _guard = ContextStateGuard::enter(&self.ctx, &self.ctx1, &self.ctx_state);
            let src_box = D3D11_BOX {
                left: src_x,
                top: src_y,
                front: 0,
                right: src_x + w,
                bottom: src_y + h,
                back: 1,
            };
            self.ctx
                .CopySubresourceRegion(&dst_res, 0, 0, 0, 0, &src_res, 0, Some(&src_box));

            // Re-assert invariant state (defensive against driver quirks)
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_quad, None);
            self.ctx.PSSetShader(&down_ps, None);
            self.ctx.RSSetState(&self.raster_scissor);
            self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            let samps = [Some(self.sampler_lin.clone())];
            self.ctx.PSSetSamplers(0, Some(&samps));
            let cbs = [Some(self.cb_down.clone())];
            self.ctx.PSSetConstantBuffers(0, Some(&cbs));

            // Backing (`cap`) and valid (`used`) extents of the previous mip level. Exact-size
            // pyramids have `valid == cap`, which reduces to the reference full-viewport mapping.
            let mut prev_cap_w = cap_w;
            let mut prev_cap_h = cap_h;
            let mut prev_valid_w = w;
            let mut prev_valid_h = h;
            let mut src_mip_cap_w = cap_w;
            let mut src_mip_cap_h = cap_h;
            let mut src_mip_valid_w = w;
            let mut src_mip_valid_h = h;
            for m in 1..build_mips_to {
                let cur_cap_w = (prev_cap_w / 2).max(1);
                let cur_cap_h = (prev_cap_h / 2).max(1);
                let mw = prev_valid_w.div_ceil(2).min(cur_cap_w).max(1);
                let mh = prev_valid_h.div_ceil(2).min(cur_cap_h).max(1);
                // When logical size is smaller than the high-watermark backing, write 1 clamped
                // gutter texel along the right/bottom edge so fractional trilinear LODs never
                // blend stale backing VRAM into the boundary.
                let draw_w = if mw < cur_cap_w { (mw + 1).min(cur_cap_w) } else { mw };
                let draw_h = if mh < cur_cap_h { (mh + 1).min(cur_cap_h) } else { mh };
                let cb = DownCB {
                    texel: [1.0 / (prev_cap_w as f32), 1.0 / (prev_cap_h as f32)],
                    uv_scale: [
                        draw_w as f32 / cur_cap_w as f32,
                        draw_h as f32 / cur_cap_h as f32,
                    ],
                    uv_min: [0.5 / (prev_cap_w as f32), 0.5 / (prev_cap_h as f32)],
                    uv_max: [
                        (prev_valid_w as f32 - 0.5) / (prev_cap_w as f32),
                        (prev_valid_h as f32 - 0.5) / (prev_cap_h as f32),
                    ],
                };
                if !self.write_cb(&self.cb_down, &cb) {
                    return false;
                }
                let rtv = [Some(mip_rtvs[(m - 1) as usize].clone())];
                let srv = [Some(mip_srvs[(m - 1) as usize].clone())];
                let vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: draw_w as f32,
                    Height: draw_h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                let sc = RECT {
                    left: 0,
                    top: 0,
                    right: draw_w as i32,
                    bottom: draw_h as i32,
                };
                self.ctx.OMSetRenderTargets(Some(&rtv), None);
                self.ctx.RSSetViewports(Some(&[vp]));
                self.ctx.RSSetScissorRects(Some(&[sc]));
                self.ctx.PSSetShaderResources(0, Some(&srv));
                self.ctx.Draw(3, 0);

                // Unbind SRV & RTV before next level reads `m` as SRV
                let empty_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
                let empty_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
                self.ctx.PSSetShaderResources(0, Some(&empty_srvs));
                self.ctx.OMSetRenderTargets(Some(&empty_rtvs), None);

                prev_cap_w = cur_cap_w;
                prev_cap_h = cur_cap_h;
                prev_valid_w = mw;
                prev_valid_h = mh;
                if m == frost_src_mip {
                    src_mip_cap_w = cur_cap_w;
                    src_mip_cap_h = cur_cap_h;
                    src_mip_valid_w = mw;
                    src_mip_valid_h = mh;
                }
            }

            // 2-pass separable analytical Gaussian blur at scaled resolution `(fw, fh)` with
            // variance-matched constant world sigma (`16.0 DIP * dpr`).
            let mut frost_done = false;
            if fast_frosted {
                if let Some((temp_rtv, temp_srv, out_rtv, f_cap_w, f_cap_h, fw, fh)) = frost_views {
                    let world_sigma_px = 16.0 * dpr;
                    let pre_sigma_px = match frost_src_mip {
                        0 => 0.0,
                        1 => 1.15,
                        _ => 2.60,
                    };
                    let rem_sigma_px =
                        (world_sigma_px * world_sigma_px - pre_sigma_px * pre_sigma_px)
                            .max(4.0)
                            .sqrt();
                    let mip_pitch_px = (1u32 << frost_src_mip) as f32;
                    let sigma_h_src = (rem_sigma_px / mip_pitch_px).max(0.5);
                    let step_h_scale = (sigma_h_src / 17.5).max(1.0);
                    let sigma_v_temp = (rem_sigma_px * (fh as f32 / h.max(1) as f32)).max(0.5);
                    let step_v_scale = (sigma_v_temp / 17.5).max(1.0);

                    let draw_fw = if fw < f_cap_w { (fw + 1).min(f_cap_w) } else { fw };
                    let draw_fh = if fh < f_cap_h { (fh + 1).min(f_cap_h) } else { fh };
                    let vp = D3D11_VIEWPORT {
                        TopLeftX: 0.0,
                        TopLeftY: 0.0,
                        Width: draw_fw as f32,
                        Height: draw_fh as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    let sc = RECT {
                        left: 0,
                        top: 0,
                        right: draw_fw as i32,
                        bottom: draw_fh as i32,
                    };

                    self.ctx.PSSetShader(&self.ps_frost_blur, None);
                    let frost_cbs = [Some(self.cb_frost_blur.clone())];
                    self.ctx.PSSetConstantBuffers(0, Some(&frost_cbs));
                    self.ctx.RSSetViewports(Some(&[vp]));
                    self.ctx.RSSetScissorRects(Some(&[sc]));

                    // Pass H: `pyr.full_srv` (at `frost_src_mip`) -> `temp_rtv`
                    let cb_h = FrostBlurCB {
                        blur_axis_sigma: [
                            step_h_scale / (src_mip_cap_w.max(1) as f32),
                            0.0,
                            sigma_h_src / step_h_scale,
                            frost_src_mip as f32,
                        ],
                        out_and_src_extent: [
                            fw as f32,
                            fh as f32,
                            src_mip_valid_w as f32 / (src_mip_cap_w.max(1) as f32),
                            src_mip_valid_h as f32 / (src_mip_cap_h.max(1) as f32),
                        ],
                        uv_clamp: [
                            0.5 / (src_mip_cap_w.max(1) as f32),
                            0.5 / (src_mip_cap_h.max(1) as f32),
                            (src_mip_valid_w as f32 - 0.5).max(0.5) / (src_mip_cap_w.max(1) as f32),
                            (src_mip_valid_h as f32 - 0.5).max(0.5) / (src_mip_cap_h.max(1) as f32),
                        ],
                    };
                    if !self.write_cb(&self.cb_frost_blur, &cb_h) {
                        return false;
                    }
                    let rtv_h = [Some(temp_rtv)];
                    let srv_h = [Some(full_srv_for_frost)];
                    self.ctx.OMSetRenderTargets(Some(&rtv_h), None);
                    self.ctx.PSSetShaderResources(0, Some(&srv_h));
                    self.ctx.Draw(3, 0);

                    let empty_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
                    let empty_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
                    self.ctx.PSSetShaderResources(0, Some(&empty_srvs));
                    self.ctx.OMSetRenderTargets(Some(&empty_rtvs), None);

                    // Pass V: `temp_srv` (at mip 0) -> `out_rtv`
                    let cb_v = FrostBlurCB {
                        blur_axis_sigma: [
                            0.0,
                            step_v_scale / (f_cap_h.max(1) as f32),
                            sigma_v_temp / step_v_scale,
                            0.0,
                        ],
                        out_and_src_extent: [
                            fw as f32,
                            fh as f32,
                            fw as f32 / (f_cap_w.max(1) as f32),
                            fh as f32 / (f_cap_h.max(1) as f32),
                        ],
                        uv_clamp: [
                            0.5 / (f_cap_w.max(1) as f32),
                            0.5 / (f_cap_h.max(1) as f32),
                            (fw as f32 - 0.5).max(0.5) / (f_cap_w.max(1) as f32),
                            (fh as f32 - 0.5).max(0.5) / (f_cap_h.max(1) as f32),
                        ],
                    };
                    if !self.write_cb(&self.cb_frost_blur, &cb_v) {
                        return false;
                    }
                    let rtv_v = [Some(out_rtv)];
                    let srv_v = [Some(temp_srv)];
                    self.ctx.OMSetRenderTargets(Some(&rtv_v), None);
                    self.ctx.PSSetShaderResources(0, Some(&srv_v));
                    self.ctx.Draw(3, 0);

                    self.ctx.PSSetShaderResources(0, Some(&empty_srvs));
                    self.ctx.OMSetRenderTargets(Some(&empty_rtvs), None);
                    frost_done = true;
                }
            }
            drop(_guard);
            if frost_done {
                if let Some(Some(ref mut p_mut)) = self.slot_mut(slot) {
                    if let Some(ref mut f_mut) = p_mut.frost {
                        f_mut.ready = true;
                    }
                }
            }
            true
        }
    }

    /// Renders a single Liquid Glass surface (refraction, RGB dispersion, variable pre-blur,
    /// vibrancy, Beer-Lambert absorption, real-backdrop rim reflection, dual-arc specular
    /// highlight, internal echo, adaptive contrast hairline, hover caustic, and exterior drop
    /// shadow) into a disjoint tile of the shared DXGI/D2D atlas.
    pub fn render_surface(
        &mut self,
        dc: &ID2D1DeviceContext,
        slot: GlassBackdropSlot,
        params: &GlassSurfaceParams,
        dc_flush_seq: u64,
    ) -> Result<RenderedGlassTile, GlassRenderError> {
        let dpr = params.dpr.max(1.0);
        let rw = params.rect_px.w.max(2.0);
        let rh = params.rect_px.h.max(2.0);
        let has_shadow = !params.frosted_only
            && (params.shadow_close_a > 0.005 || params.shadow_far_a > 0.005);
        let pad_xy = if has_shadow {
            // Light Mode uses a wider ambient spread (`9 DIP`), so its tile pad grows to keep the
            // Gaussian tail fully inside the window (`padLim = spread * 2.4`).
            let pad_dip = if params.light_mode { 22.0 } else { 18.0 };
            ((pad_dip * dpr).ceil() as u32).clamp(10, 54)
        } else {
            ((3.0 * dpr).ceil() as u32).clamp(3, 8)
        };
        let extra_bot = if has_shadow {
            ((params.shadow_dy_dip.max(0.0) * 1.45 * dpr).ceil() as u32).clamp(2, 24)
        } else {
            0
        };
        let tile_w = (rw.ceil() as u32).saturating_add(pad_xy * 2).max(4);
        let tile_h = (rh.ceil() as u32)
            .saturating_add(pad_xy * 2)
            .saturating_add(extra_bot)
            .max(4);
        if tile_w > 4092 || tile_h > 2044 {
            return Err(GlassRenderError::Unavailable);
        }

        // Ensure atlas exists and is large enough for this single tile
        let need_new_atlas = match &self.atlas {
            Some(a) => tile_w + 2 > a.width || tile_h + 2 > a.height,
            None => true,
        };
        if need_new_atlas {
            let new_w = (tile_w + 64).next_power_of_two().clamp(2048, 4096);
            let new_h = (tile_h + 64).next_power_of_two().clamp(1024, 2048);
            match TileAtlas::create(&self.device, dc, new_w, new_h) {
                Ok(a) => self.atlas = Some(a),
                Err(_) => return Err(GlassRenderError::Unavailable),
            }
        }

        let (solid_mode, backdrop_srv, bg_ox, bg_oy, bg_w, bg_h, bg_mips, bg_bounds, frost_dims) =
            if let Some(sb) = params.solid_bg {
                (
                    Some(sb),
                    None,
                    0.0f32,
                    0.0f32,
                    128.0f32,
                    128.0f32,
                    1.0f32,
                    [1.0f32, 1.0f32],
                    [0.0f32; 4],
                )
            } else {
                let Some(pyr) = self.slot_ref(slot) else {
                    return Err(GlassRenderError::Unavailable);
                };
                if params.frosted_only {
                    if let Some(ref f) = pyr.frost {
                        if f.ready && f.valid_w >= 2 && f.valid_h >= 2 {
                            (
                                None,
                                Some(f.out_srv.clone()),
                                pyr.origin_x_px,
                                pyr.origin_y_px,
                                pyr.used_w.max(1) as f32,
                                pyr.used_h.max(1) as f32,
                                1.0f32,
                                [
                                    (f.valid_w as f32 / f.cap_w.max(1) as f32).min(1.0),
                                    (f.valid_h as f32 / f.cap_h.max(1) as f32).min(1.0),
                                ],
                                [
                                    f.valid_w as f32,
                                    f.valid_h as f32,
                                    f.cap_w as f32,
                                    f.cap_h as f32,
                                ],
                            )
                        } else {
                            (
                                None,
                                Some(pyr.full_srv.clone()),
                                pyr.origin_x_px,
                                pyr.origin_y_px,
                                pyr.width as f32,
                                pyr.height as f32,
                                pyr.used_mips.max(1) as f32,
                                [
                                    (pyr.used_w as f32 / pyr.width.max(1) as f32).min(1.0),
                                    (pyr.used_h as f32 / pyr.height.max(1) as f32).min(1.0),
                                ],
                                [0.0f32; 4],
                            )
                        }
                    } else {
                        (
                            None,
                            Some(pyr.full_srv.clone()),
                            pyr.origin_x_px,
                            pyr.origin_y_px,
                            pyr.width as f32,
                            pyr.height as f32,
                            pyr.used_mips.max(1) as f32,
                            [
                                (pyr.used_w as f32 / pyr.width.max(1) as f32).min(1.0),
                                (pyr.used_h as f32 / pyr.height.max(1) as f32).min(1.0),
                            ],
                            [0.0f32; 4],
                        )
                    }
                } else {
                    (
                        None,
                        Some(pyr.full_srv.clone()),
                        pyr.origin_x_px,
                        pyr.origin_y_px,
                        pyr.width as f32,
                        pyr.height as f32,
                        pyr.used_mips.max(1) as f32,
                        [
                            (pyr.used_w as f32 / pyr.width.max(1) as f32).min(1.0),
                            (pyr.used_h as f32 / pyr.height.max(1) as f32).min(1.0),
                        ],
                        [0.0f32; 4],
                    )
                }
            };
        let quality_tier = self.visual_tier.min(2) as f32;

        let Some(atlas) = self.atlas.as_mut() else {
            return Err(GlassRenderError::Unavailable);
        };
        atlas.reset_if_flushed(dc_flush_seq);
        let Some((tx, ty)) = atlas.alloc(tile_w, tile_h) else {
            return Err(GlassRenderError::AtlasFull);
        };
        let atlas_rtv = atlas.rtv.clone();

        let dst_x = params.rect_px.x.floor() - (pad_xy as f32);
        let dst_y = params.rect_px.y.floor() - (pad_xy as f32);
        let tile_origin_local_x = dst_x - bg_ox;
        let tile_origin_local_y = dst_y - bg_oy;
        let shape_cx_local = params.rect_px.x + rw * 0.5 - bg_ox;
        let shape_cy_local = params.rect_px.y + rh * 0.5 - bg_oy;

        let opt = resolve_glass_optics(params);
        // Strictly VERTICAL top & bottom specular highlight light direction (`[0.0, -1.0]` in +Y down)
        let light_dir = LIGHT_DIR_VERTICAL;
        let solid_vec = match solid_mode {
            Some(c) => [c.r, c.g, c.b, 1.0],
            None => [0.0, 0.0, 0.0, 0.0],
        };

        let cb = GlassCB {
            tile_rect: [
                tile_origin_local_x,
                tile_origin_local_y,
                tile_w as f32,
                tile_h as f32,
            ],
            backdrop_info: [bg_w, bg_h, bg_mips, dpr],
            shape_geom: [shape_cx_local, shape_cy_local, rw * 0.5, rh * 0.5],
            shape_params: [
                params.radius_px.clamp(0.0, rw.min(rh) * 0.5),
                opt.shape_kind as f32,
                params.hover_t.clamp(0.0, 1.0),
                params.press_t.clamp(0.0, 1.0),
            ],
            optics0: [
                opt.refraction_px,
                opt.edge_reach,
                opt.edge_width,
                opt.dispersion,
            ],
            optics1: if params.frosted_only {
                frost_dims
            } else {
                [opt.frost, opt.backdrop_blur_px, opt.body, opt.absorption]
            },
            optics2: [opt.rim, opt.reflection, opt.highlight, opt.echo],
            optics3: [
                opt.hairline,
                opt.hair_width,
                opt.vibrancy_sat,
                params.refraction_blend.clamp(0.0, 1.0),
            ],
            tint: if params.frosted_only {
                let glazed = match params.tuning.user_tint {
                    Some(ut) => ut.glaze_color(params.tint),
                    None => params.tint,
                };
                [glazed.r, glazed.g, glazed.b, glazed.a.clamp(0.0, 1.0)]
            } else {
                [
                    opt.tint_rgb[0],
                    opt.tint_rgb[1],
                    opt.tint_rgb[2],
                    opt.tint_opacity,
                ]
            },
            light_caustic: if params.frosted_only {
                [light_dir[0], light_dir[1], shape_cx_local, shape_cy_local]
            } else {
                [
                    light_dir[0],
                    light_dir[1],
                    params.caustic_px.0 - bg_ox,
                    params.caustic_px.1 - bg_oy,
                ]
            },
            shadow: if params.frosted_only {
                [0.0, 0.0, 0.0, 2.0]
            } else {
                [
                    params.shadow_close_a.clamp(0.0, 0.8),
                    params.shadow_far_a.clamp(0.0, 0.6),
                    params.shadow_dy_dip.max(0.0) * dpr,
                    (if params.light_mode { 9.0 } else { 5.5 } * dpr).max(2.0),
                ]
            },
            solid_bg: solid_vec,
            extra: [
                params.caustic_strength.clamp(0.0, 0.45),
                if params.is_prominent_light { 1.0 } else { 0.0 },
                opt.dual_rim_arc,
                pad_xy as f32,
            ],
            backdrop_bounds: [
                bg_bounds[0],
                bg_bounds[1],
                quality_tier,
                (if params.light_mode { 1.0 } else { 0.0 })
                    + (if params.frosted_only { 2.0 } else { 0.0 })
                    + (if params.frosted_only && self.frosted_border_light {
                        4.0
                    } else {
                        0.0
                    }),
            ],
        };

        unsafe {
            let _guard = ContextStateGuard::enter(&self.ctx, &self.ctx1, &self.ctx_state);
            if !self.write_cb(&self.cb_glass, &cb) {
                return Err(GlassRenderError::Unavailable);
            }

            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_quad, None);
            self.ctx.PSSetShader(&self.ps_glass, None);
            self.ctx.RSSetState(&self.raster_scissor);
            self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            let samps = [Some(self.sampler_lin.clone())];
            self.ctx.PSSetSamplers(0, Some(&samps));
            let cbs = [Some(self.cb_glass.clone())];
            self.ctx.PSSetConstantBuffers(0, Some(&cbs));

            let rtvs = [Some(atlas_rtv)];
            self.ctx.OMSetRenderTargets(Some(&rtvs), None);
            let vp = D3D11_VIEWPORT {
                TopLeftX: tx as f32,
                TopLeftY: ty as f32,
                Width: tile_w as f32,
                Height: tile_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let sc = RECT {
                left: tx as i32,
                top: ty as i32,
                right: (tx + tile_w) as i32,
                bottom: (ty + tile_h) as i32,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.RSSetScissorRects(Some(&[sc]));

            let srvs = [backdrop_srv];
            self.ctx.PSSetShaderResources(0, Some(&srvs));
            self.ctx.Draw(3, 0);
        }

        Ok(RenderedGlassTile {
            src_px: RectF::new(tx as f32, ty as f32, tile_w as f32, tile_h as f32),
            dst_px: RectF::new(dst_x, dst_y, tile_w as f32, tile_h as f32),
        })
    }

    /// Renders a 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered surface (left sidebar,
    /// album-click expanding color backdrop, solid custom background, or airy cover shadow) into
    /// a dedicated cached DXGI/D2D bitmap at exact 1:1 physical pixels.
    ///
    /// Returns the cached `ID2D1Bitmap1` immediately with **0 D3D11 work** when the content hash
    /// and dimensions are unchanged! Returns `Err(GlassRenderError::AtlasFull)` if the same slot
    /// would be overwritten within the same unflushed D2D batch so the caller can flush once first.
    ///
    /// The backing texture is a 64 px bucketed high-watermark allocation; the returned `(w, h)`
    /// is the logical rendered size, which callers must pass as the `DrawBitmap` source rectangle
    /// `(0, 0, w, h)`.
    pub fn render_dithered_ambient(
        &mut self,
        dc: &ID2D1DeviceContext,
        slot: DitherSurfaceSlot,
        params: &DitherAmbientParams,
        dc_flush_seq: u64,
    ) -> Result<(ID2D1Bitmap1, u32, u32), GlassRenderError> {
        let w = params.width_px.clamp(2, 4096);
        let h = params.height_px.clamp(2, 4096);
        let cb = AmbientCB {
            rect_info: [w as f32, h as f32, params.mode as f32, params.dpr.max(1.0)],
            base_top: [
                params.base_top.r,
                params.base_top.g,
                params.base_top.b,
                params.base_top.a,
            ],
            base_bot: [
                params.base_bot.r,
                params.base_bot.g,
                params.base_bot.b,
                params.base_bot.a,
            ],
            orb_pos: params.orb_pos_rad,
            orb_col: [
                [params.orb_col[0].r, params.orb_col[0].g, params.orb_col[0].b, params.orb_col[0].a],
                [params.orb_col[1].r, params.orb_col[1].g, params.orb_col[1].b, params.orb_col[1].a],
                [params.orb_col[2].r, params.orb_col[2].g, params.orb_col[2].b, params.orb_col[2].a],
                [params.orb_col[3].r, params.orb_col[3].g, params.orb_col[3].b, params.orb_col[3].a],
            ],
            sheen: [
                params.top_sheen_h_px.max(0.0),
                params.top_sheen_alpha.clamp(0.0, 1.0),
                params.dither_amp_lsb.clamp(0.0, 3.0),
                params.global_alpha.clamp(0.0, 1.0),
            ],
            expand_geom: params.origin_geom_px,
            expand_params: params.expand_params,
        };
        let content_hash = hash_ambient_cb(w, h, &cb);

        let slot_ref = match slot {
            DitherSurfaceSlot::Sidebar => &mut self.sidebar_surface,
            DitherSurfaceSlot::AmbientExpand => &mut self.ambient_surface,
            DitherSurfaceSlot::SolidCustomBg => &mut self.solid_bg_surface,
            DitherSurfaceSlot::CoverShadow => &mut self.cover_shadow_surface,
        };
        if let Some(ref s) = slot_ref {
            if s.valid && s.used_w == w && s.used_h == h && s.last_hash == content_hash {
                return Ok((s.d2d_bmp.clone(), w, h));
            }
            if s.valid && s.written_at_flush_seq == dc_flush_seq {
                // Signal caller to flush pending D2D commands referencing the previous texture
                return Err(GlassRenderError::AtlasFull);
            }
        }

        let need_alloc = match slot_ref {
            Some(s) => high_watermark_needs_realloc(s.cap_w, s.cap_h, w, h),
            None => true,
        };
        if need_alloc {
            let created = CachedDitherSurface::create(
                &self.device,
                dc,
                bucket_dim_64(w).clamp(64, 4096),
                bucket_dim_64(h).clamp(64, 4096),
            )
            .map_err(|_| GlassRenderError::Unavailable)?;
            *slot_ref = Some(created);
        }
        let Some(surf) = slot_ref.as_mut() else {
            return Err(GlassRenderError::Unavailable);
        };
        let rtv = surf.rtv.clone();
        let out_bmp = surf.d2d_bmp.clone();
        surf.used_w = w;
        surf.used_h = h;
        surf.last_hash = content_hash;
        surf.valid = true;
        surf.written_at_flush_seq = dc_flush_seq;

        unsafe {
            let _guard = ContextStateGuard::enter(&self.ctx, &self.ctx1, &self.ctx_state);
            if !self.write_cb(&self.cb_ambient, &cb) {
                return Err(GlassRenderError::Unavailable);
            }
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_quad, None);
            self.ctx.PSSetShader(&self.ps_ambient, None);
            self.ctx.RSSetState(&self.raster_scissor);
            self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            let cbs = [Some(self.cb_ambient.clone())];
            self.ctx.PSSetConstantBuffers(0, Some(&cbs));

            let rtvs = [Some(rtv)];
            self.ctx.OMSetRenderTargets(Some(&rtvs), None);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let sc = RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.RSSetScissorRects(Some(&[sc]));
            self.ctx.Draw(3, 0);
        }

        Ok((out_bmp, w, h))
    }

    fn build_sidebar_composite_cb(
        params: &SidebarCompositeParams,
        has_reflect: bool,
    ) -> (u32, u32, SidebarCompositeCB, u64) {
        let w = params.width_px.clamp(2, 4096);
        let h = params.height_px.clamp(2, 4096);
        let refl_weight = (params.peak_alpha * params.refl_draw_op).clamp(0.0, 1.0);
        let cb = SidebarCompositeCB {
            rect_info: [
                w as f32,
                h as f32,
                params.mode as f32,
                if has_reflect { 1.0 } else { 0.0 },
            ],
            flags: [
                if params.preserve_underlay { 1.0 } else { 0.0 },
                if params.is_mirror { 1.0 } else { 0.0 },
                params.sb_base_alpha.clamp(0.0, 1.0),
                refl_weight,
            ],
            base_top: [
                params.base_top.r,
                params.base_top.g,
                params.base_top.b,
                params.base_top.a,
            ],
            base_bot: [
                params.base_bot.r,
                params.base_bot.g,
                params.base_bot.b,
                params.base_bot.a,
            ],
            glaze_col: [
                params.glaze_col.r,
                params.glaze_col.g,
                params.glaze_col.b,
                params.glaze_col.a,
            ],
            sheen_dither: [
                params.top_sheen_h_px.max(0.0),
                params.top_sheen_alpha.clamp(0.0, 1.0),
                params.dither_amp_lsb.clamp(0.0, 3.0),
                0.0,
            ],
            crop_uv: params.crop_uv,
        };
        let reflect_gen = if has_reflect { params.reflect_gen } else { 0 };
        let content_hash = hash_sidebar_composite_cb(w, h, reflect_gen, &cb);
        (w, h, cb, content_hash)
    }

    /// Renders a 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered sidebar composite
    /// (base + mirrored/masked reflection + glaze, or custom-bg blur + vertical veil + sheen)
    /// into a dedicated cached `BGRA8_UNORM` DXGI/D2D bitmap at exact 1:1 physical pixels.
    ///
    /// Returns the cached `ID2D1Bitmap1` immediately with **0 D3D11 work** when `params` and
    /// `reflect_gen` are unchanged. Returns `Err(GlassRenderError::AtlasFull)` if the surface
    /// was already written in the same unflushed D2D batch so the caller can flush once first.
    pub fn render_dithered_sidebar_composite(
        &mut self,
        dc: &ID2D1DeviceContext,
        params: &SidebarCompositeParams,
        reflect_srv: Option<&ID3D11ShaderResourceView>,
        dc_flush_seq: u64,
    ) -> Result<(ID2D1Bitmap1, u32, u32), GlassRenderError> {
        let (w, h, cb, content_hash) = Self::build_sidebar_composite_cb(params, reflect_srv.is_some());
        if let Some(ref s) = self.sidebar_composite_surface {
            if s.valid && s.used_w == w && s.used_h == h && s.last_hash == content_hash {
                return Ok((s.d2d_bmp.clone(), w, h));
            }
            if s.valid && s.written_at_flush_seq == dc_flush_seq {
                return Err(GlassRenderError::AtlasFull);
            }
        }

        let need_alloc = match self.sidebar_composite_surface {
            Some(ref s) => high_watermark_needs_realloc(s.cap_w, s.cap_h, w, h),
            None => true,
        };
        if need_alloc {
            let created = CachedDitherSurface::create(
                &self.device,
                dc,
                bucket_dim_64(w).clamp(64, 4096),
                bucket_dim_64(h).clamp(64, 4096),
            )
            .map_err(|_| GlassRenderError::Unavailable)?;
            self.sidebar_composite_surface = Some(created);
        }
        let Some(surf) = self.sidebar_composite_surface.as_mut() else {
            return Err(GlassRenderError::Unavailable);
        };
        let rtv = surf.rtv.clone();
        let out_bmp = surf.d2d_bmp.clone();

        unsafe {
            let _guard = ContextStateGuard::enter(&self.ctx, &self.ctx1, &self.ctx_state);
            if !self.write_cb(&self.cb_sidebar_composite, &cb) {
                return Err(GlassRenderError::Unavailable);
            }
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_quad, None);
            self.ctx.PSSetShader(&self.ps_sidebar_composite, None);
            self.ctx.RSSetState(&self.raster_scissor);
            self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            let cbs = [Some(self.cb_sidebar_composite.clone())];
            self.ctx.PSSetConstantBuffers(0, Some(&cbs));
            let samps = [Some(self.sampler_lin.clone())];
            self.ctx.PSSetSamplers(0, Some(&samps));
            let srvs = [reflect_srv.cloned()];
            self.ctx.PSSetShaderResources(0, Some(&srvs));

            let rtvs = [Some(rtv)];
            self.ctx.OMSetRenderTargets(Some(&rtvs), None);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let sc = RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.RSSetScissorRects(Some(&[sc]));
            self.ctx.Draw(3, 0);
        }

        if let Some(surf) = self.sidebar_composite_surface.as_mut() {
            surf.used_w = w;
            surf.used_h = h;
            surf.last_hash = content_hash;
            surf.valid = true;
            surf.written_at_flush_seq = dc_flush_seq;
        }
        Ok((out_bmp, w, h))
    }

    /// Zero-copy wrapper around [`Self::render_dithered_sidebar_composite`] that checks the cached
    /// composite before resolving/caching the `ID3D11ShaderResourceView` of a DXGI-backed D2D bitmap.
    pub fn render_dithered_sidebar_composite_from_bmp(
        &mut self,
        dc: &ID2D1DeviceContext,
        params: &SidebarCompositeParams,
        reflect_bmp: Option<&ID2D1Bitmap1>,
        alloc_gen: u64,
        dc_flush_seq: u64,
    ) -> Result<(ID2D1Bitmap1, u32, u32), GlassRenderError> {
        let has_reflect = reflect_bmp.is_some();
        let (w, h, _, content_hash) = Self::build_sidebar_composite_cb(params, has_reflect);
        if let Some(ref s) = self.sidebar_composite_surface {
            if s.valid && s.used_w == w && s.used_h == h && s.last_hash == content_hash {
                return Ok((s.d2d_bmp.clone(), w, h));
            }
        }
        let srv_opt = if let Some(bmp) = reflect_bmp {
            if let Some((cached_gen, ref srv)) = self.sidebar_reflect_srv_cache {
                if cached_gen == alloc_gen {
                    Some(srv.clone())
                } else {
                    None
                }
            } else {
                None
            }
            .or_else(|| unsafe {
                let surface = bmp.GetSurface().ok()?;
                let tex: ID3D11Texture2D = surface.cast().ok()?;
                let mut created: Option<ID3D11ShaderResourceView> = None;
                self.device
                    .CreateShaderResourceView(&tex, None, Some(&mut created))
                    .ok()?;
                let srv = created?;
                self.sidebar_reflect_srv_cache = Some((alloc_gen, srv.clone()));
                Some(srv)
            })
        } else {
            None
        };
        if has_reflect && srv_opt.is_none() {
            return Err(GlassRenderError::Unavailable);
        }
        self.render_dithered_sidebar_composite(dc, params, srv_opt.as_ref(), dc_flush_seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_optics_distinguishes_shapes_variants_and_user_tuning() {
        let base = GlassSurfaceParams {
            rect_px: RectF::new(100.0, 20.0, 34.0, 34.0),
            radius_px: 17.0,
            dpr: 1.0,
            sigma_dip: 14.0,
            tint: Color::rgba(18, 20, 26, 0.22),
            rim_mul: 1.0,
            refraction_blend: 1.0,
            hover_t: 0.0,
            press_t: 0.0,
            caustic_px: (117.0, 37.0),
            caustic_strength: 0.0,
            shadow_close_a: 0.18,
            shadow_far_a: 0.09,
            shadow_dy_dip: 1.8,
            is_button: true,
            is_prominent_light: false,
            solid_bg: None,
            blur_boost: 0.0,
            tuning: LiquidGlassTuning::default(),
            light_mode: false,
            frosted_only: false,
        };
        let btn_opt = resolve_glass_optics(&base);
        assert_eq!(btn_opt.shape_kind, 2, "34x34 r=17 must resolve to Circle");
        assert!(btn_opt.refraction_px > 18.0 && btn_opt.dispersion > 0.5);

        let pill = GlassSurfaceParams {
            rect_px: RectF::new(300.0, 790.0, 760.0, 62.0),
            radius_px: 31.0,
            is_button: false,
            ..base
        };
        let pill_opt = resolve_glass_optics(&pill);
        assert_eq!(pill_opt.shape_kind, 1, "760x62 r=31 must resolve to Capsule");
        assert!(
            pill_opt.frost < 0.10,
            "Auto style MiniPlayer pill must use Clear low frost, got {}",
            pill_opt.frost
        );

        let popover = GlassSurfaceParams {
            rect_px: RectF::new(400.0, 120.0, 340.0, 420.0),
            radius_px: 18.0,
            tint: Color::rgba(22, 24, 30, 0.56),
            is_button: false,
            ..base
        };
        let pop_auto = resolve_glass_optics(&popover);
        assert_eq!(pop_auto.shape_kind, 0, "340x420 r=18 must resolve to RoundedRect");
        assert!(
            pop_auto.backdrop_blur_px > pill_opt.backdrop_blur_px * 2.5,
            "Auto style text-heavy popover must use Regular higher pre-blur than Clear pill"
        );

        let mut frosted = pill;
        frosted.tuning.style = LiquidGlassStyle::Frosted;
        let frost_opt = resolve_glass_optics(&frosted);
        assert!(
            frost_opt.backdrop_blur_px > pill_opt.backdrop_blur_px * 2.0,
            "Frosted preset must raise MiniPlayer pre-blur"
        );

        let mut zero_disp = pill;
        zero_disp.tuning.dispersion_strength = 0.0;
        zero_disp.tuning.refraction_strength = 0.0;
        let zero_opt = resolve_glass_optics(&zero_disp);
        assert_eq!(zero_opt.refraction_px, 0.0);
        assert_eq!(zero_opt.dispersion, 0.0);

        let mut boosted = pill;
        boosted.blur_boost = 8.0;
        let boost_opt = resolve_glass_optics(&boosted);
        assert!(boost_opt.backdrop_blur_px > pill_opt.backdrop_blur_px + 7.5);
        assert!(boost_opt.frost > pill_opt.frost + 0.18);
        assert_eq!(
            LIGHT_DIR_VERTICAL,
            [0.0, -1.0],
            "Specular highlight light direction must stay strictly vertical"
        );
    }

    #[test]
    fn hlsl_shaders_compile_cleanly_on_d3dcompiler() {
        let shaders: [(&str, &str, &[u8], &[u8], usize); 9] = [
            ("VS_FULLSCREEN", HLSL_VS_FULLSCREEN, b"glass_vs.hlsl\0", b"vs_4_0\0", 64),
            ("PS_DOWN", HLSL_PS_DOWN, b"glass_down.hlsl\0", b"ps_4_0\0", 64),
            ("PS_DOWN_FAST", HLSL_PS_DOWN_FAST, b"glass_down_fast.hlsl\0", b"ps_4_0\0", 64),
            ("PS_DOWN_SW", HLSL_PS_DOWN_SW, b"glass_down_sw.hlsl\0", b"ps_4_0\0", 64),
            ("PS_FROST_BLUR", HLSL_PS_FROST_BLUR, b"glass_frost_blur.hlsl\0", b"ps_4_0\0", 64),
            ("PS_LIQUID_GLASS", HLSL_PS_LIQUID_GLASS, b"glass_v2.hlsl\0", b"ps_4_0\0", 256),
            ("PS_AMBIENT", HLSL_PS_AMBIENT_BACKDROP, b"ambient_dither.hlsl\0", b"ps_4_0\0", 128),
            (
                "PS_SIDEBAR_COMPOSITE_SM40",
                HLSL_PS_SIDEBAR_COMPOSITE,
                b"sidebar_composite_dither.hlsl\0",
                b"ps_4_0\0",
                128,
            ),
            (
                "PS_SIDEBAR_COMPOSITE_SM50",
                HLSL_PS_SIDEBAR_COMPOSITE,
                b"sidebar_composite_dither.hlsl\0",
                b"ps_5_0\0",
                128,
            ),
        ];
        for (name, src, file, target, min_len) in shaders {
            let (code, warnings) = crate::viz_shader_cache::compile_hlsl_with_warnings_flags(
                src,
                file,
                target,
                LIQUID_GLASS_SHADER_OPT_FLAGS,
            )
            .unwrap_or_else(|e| panic!("{name} must compile: {e}"));
            assert!(code.len() > min_len, "{name} bytecode too small");
            assert!(
                warnings.trim().is_empty(),
                "{name} must compile with zero warnings, got: {warnings}"
            );
        }
    }

    #[test]
    fn high_watermark_bucketing_policy() {
        assert_eq!(bucket_dim_64(1), 64);
        assert_eq!(bucket_dim_64(64), 64);
        assert_eq!(bucket_dim_64(65), 128);
        assert_eq!(bucket_dim_64(1919), 1920);
        // Fits -> no realloc; growth -> realloc; >2x oversize beyond 256 -> shrink.
        assert!(!high_watermark_needs_realloc(384, 448, 360, 420));
        assert!(!high_watermark_needs_realloc(384, 448, 200, 230));
        assert!(high_watermark_needs_realloc(384, 448, 385, 420));
        assert!(high_watermark_needs_realloc(384, 448, 360, 449));
        assert!(high_watermark_needs_realloc(1024, 448, 300, 420));
        // Small backings never shrink-thrash.
        assert!(!high_watermark_needs_realloc(192, 128, 40, 20));
    }

    #[test]
    fn strip_capture_roi_is_padded_snapped_and_clamped() {
        // No spans -> full width.
        assert_eq!(strip_capture_roi_x(&[], 1600, 1.5), (0, 1600));
        // Single span: padded by 48 DIP (72 px @ 1.5x) and snapped outward to 16 px.
        let (x0, w) = strip_capture_roi_x(&[(600, 1000)], 1600, 1.5);
        assert_eq!(x0 % 16, 0);
        assert!(x0 <= 600 - 72 && x0 + 16 > 600 - 72, "x0={x0}");
        assert!(x0 + w >= 1000 + 72 && x0 + w <= 1000 + 72 + 16, "x1={}", x0 + w);
        // Two spans -> tight union.
        let (ux0, uw) = strip_capture_roi_x(&[(1200, 1300), (100, 300)], 1600, 1.0);
        assert_eq!(ux0, 48);
        assert_eq!(ux0 + uw, 1360);
        // Clamped at window edges.
        assert_eq!(strip_capture_roi_x(&[(10, 1590)], 1600, 2.0), (0, 1600));
    }

    // ------------------------------------------------------------------------
    // WARP-backed GPU tests (D3D11 WARP + D2D 1.1 offscreen, no window).
    // ------------------------------------------------------------------------

    use std::ffi::c_void;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Factory1, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    };
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_MAP_READ, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;

    struct TestEnv {
        device: ID3D11Device,
        dc: ID2D1DeviceContext,
        target: ID2D1Bitmap1,
        width: u32,
        height: u32,
    }

    fn make_env(width: u32, height: u32) -> TestEnv {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("WARP D3D11 device");
            let device = device.expect("device");
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("d2d factory");
            let dxgi: IDXGIDevice = device.cast().expect("IDXGIDevice");
            let d2d_device = factory.CreateDevice(&dxgi).expect("d2d device");
            let dc = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("d2d dc");

            // Colorful opaque backdrop: horizontal hue ramp + vertical luminance stripes.
            let mut pixels = vec![0u8; (width * height * 4) as usize];
            for y in 0..height {
                for x in 0..width {
                    let i = ((y * width + x) * 4) as usize;
                    let stripe = if (x / 24 + y / 24) % 2 == 0 { 40 } else { 0 };
                    pixels[i] = (((x * 255) / width.max(1)) as u8).saturating_add(stripe);
                    pixels[i + 1] = ((y * 255) / height.max(1)) as u8;
                    pixels[i + 2] = (255 - (x * 255) / width.max(1)) as u8;
                    pixels[i + 3] = 255;
                }
            }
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
            let target = dc
                .CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(pixels.as_ptr() as *const c_void),
                    width * 4,
                    &props,
                )
                .expect("target bitmap");
            TestEnv {
                device,
                dc,
                target,
                width,
                height,
            }
        }
    }

    fn read_region(device: &ID3D11Device, tex: &ID3D11Texture2D, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .expect("staging");
            let staging = staging.expect("staging tex");
            let ctx = device.GetImmediateContext().expect("ctx");
            let src_box = D3D11_BOX {
                left: x,
                top: y,
                front: 0,
                right: x + w,
                bottom: y + h,
                back: 1,
            };
            let dst_res: ID3D11Resource = staging.cast().expect("res");
            let src_res: ID3D11Resource = tex.cast().expect("res");
            ctx.CopySubresourceRegion(&dst_res, 0, 0, 0, 0, &src_res, 0, Some(&src_box));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&dst_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map");
            let mut out = vec![0u8; (w * h * 4) as usize];
            for row in 0..h {
                let src = (mapped.pData as *const u8).add((row * mapped.RowPitch) as usize);
                std::ptr::copy_nonoverlapping(
                    src,
                    out.as_mut_ptr().add((row * w * 4) as usize),
                    (w * 4) as usize,
                );
            }
            ctx.Unmap(&dst_res, 0);
            out
        }
    }

    fn atlas_tile_pixels(env: &TestEnv, gpu: &LiquidGlassGpu, tile: &RenderedGlassTile) -> Vec<u8> {
        let atlas = gpu.atlas.as_ref().expect("atlas");
        read_region(
            &env.device,
            &atlas._tex,
            tile.src_px.x as u32,
            tile.src_px.y as u32,
            tile.src_px.w as u32,
            tile.src_px.h as u32,
        )
    }

    fn pill_params(x: f32, y: f32, w: f32, h: f32) -> GlassSurfaceParams {
        GlassSurfaceParams {
            rect_px: RectF::new(x, y, w, h),
            radius_px: h * 0.5,
            dpr: 1.0,
            sigma_dip: 14.0,
            tint: Color::rgba(18, 20, 26, 0.22),
            rim_mul: 1.0,
            refraction_blend: 1.0,
            hover_t: 0.3,
            press_t: 0.0,
            caustic_px: (x + w * 0.5, y + h * 0.5),
            caustic_strength: 0.1,
            shadow_close_a: 0.18,
            shadow_far_a: 0.09,
            shadow_dy_dip: 1.8,
            is_button: false,
            is_prominent_light: false,
            solid_bg: None,
            blur_boost: 0.0,
            tuning: LiquidGlassTuning::default(),
            light_mode: false,
            frosted_only: false,
        }
    }

    fn dither_params(w: u32, h: u32, mode: u32) -> DitherAmbientParams {
        DitherAmbientParams {
            width_px: w,
            height_px: h,
            mode,
            dpr: 1.0,
            base_top: Color::rgba(40, 60, 120, 1.0),
            base_bot: Color::rgba(10, 20, 40, 1.0),
            orb_pos_rad: [[w as f32 * 0.3, h as f32 * 0.3, 80.0, 60.0]; 4],
            orb_col: [Color::rgba(200, 80, 120, 0.6); 4],
            top_sheen_h_px: 20.0,
            top_sheen_alpha: 0.05,
            dither_amp_lsb: 1.2,
            global_alpha: if mode == 2 { 0.8 } else { 1.0 },
            origin_geom_px: [w as f32 * 0.5, h as f32 * 0.5, w as f32 * 0.3, h as f32 * 0.3],
            expand_params: [0.6, 18.0, 14.0, 0.0],
        }
    }

    /// Counts pixels with non-zero alpha and the mean RGB of interior (alpha ~ 1) pixels.
    fn coverage(px: &[u8]) -> (usize, usize) {
        let mut nonzero = 0;
        let mut opaque = 0;
        for p in px.chunks_exact(4) {
            if p[3] > 0 {
                nonzero += 1;
            }
            if p[3] >= 250 && (p[0] as u32 + p[1] as u32 + p[2] as u32) > 0 {
                opaque += 1;
            }
        }
        (nonzero, opaque)
    }

    #[test]
    fn gpu_all_visual_tiers_render_glass_and_dither_cleanly() {
        let env = make_env(960, 540);
        for tier in 0u8..=2 {
            let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("LiquidGlassGpu::new");
            assert_eq!(gpu.visual_tier(), 2, "LiquidGlassGpu::new must default to Eco (2)");
            gpu.set_visual_tier(tier);
            assert_eq!(gpu.visual_tier(), tier);

            // Top strip (full width) + bottom strip (X-ROI) + local region captures.
            assert!(gpu.capture_and_build_pyramid(
                GlassBackdropSlot::TopStrip,
                &env.target,
                0,
                0,
                env.width,
                120
            ));
            assert!(
                gpu.top_strip.as_ref().map(|p| p.hw_srgb).unwrap_or(false),
                "B8G8R8A8_TYPELESS pyramid with _SRGB views must be available on WARP"
            );
            assert!(gpu.capture_and_build_pyramid(
                GlassBackdropSlot::BottomStrip,
                &env.target,
                160,
                400,
                640,
                140
            ));
            assert!(gpu.capture_and_build_pyramid(
                GlassBackdropSlot::LocalRegion,
                &env.target,
                300,
                150,
                330,
                250
            ));

            let mut seq = 1u64;
            let cases = [
                (GlassBackdropSlot::TopStrip, pill_params(200.0, 30.0, 420.0, 56.0)),
                (GlassBackdropSlot::BottomStrip, pill_params(260.0, 450.0, 440.0, 62.0)),
                (GlassBackdropSlot::LocalRegion, {
                    let mut p = pill_params(330.0, 180.0, 270.0, 190.0);
                    p.radius_px = 18.0;
                    p.tint = Color::rgba(22, 24, 30, 0.56);
                    p
                }),
                (GlassBackdropSlot::SolidColor, {
                    let mut p = pill_params(40.0, 20.0, 34.0, 34.0);
                    p.is_button = true;
                    p.solid_bg = Some(Color::rgba(30, 30, 36, 1.0));
                    p
                }),
            ];
            for (slot, params) in cases {
                let tile = gpu
                    .render_surface(&env.dc, slot, &params, seq)
                    .unwrap_or_else(|e| panic!("tier {tier} {slot:?} render_surface: {e:?}"));
                let px = atlas_tile_pixels(&env, &gpu, &tile);
                let (nonzero, opaque) = coverage(&px);
                assert!(
                    nonzero > 0 && opaque > (params.rect_px.w * params.rect_px.h * 0.5) as usize,
                    "tier {tier} {slot:?}: glass tile must cover its shape (nonzero={nonzero}, opaque={opaque})"
                );
                seq += 1;
            }

            for (slot, mode) in [
                (DitherSurfaceSlot::Sidebar, 0u32),
                (DitherSurfaceSlot::AmbientExpand, 1),
                (DitherSurfaceSlot::SolidCustomBg, 0),
                (DitherSurfaceSlot::CoverShadow, 2),
            ] {
                let (_bmp, w, h) = gpu
                    .render_dithered_ambient(&env.dc, slot, &dither_params(300, 200, mode), seq)
                    .unwrap_or_else(|e| panic!("tier {tier} {slot:?} dither: {e:?}"));
                assert_eq!((w, h), (300, 200));
                let surf = match slot {
                    DitherSurfaceSlot::Sidebar => gpu.sidebar_surface.as_ref(),
                    DitherSurfaceSlot::AmbientExpand => gpu.ambient_surface.as_ref(),
                    DitherSurfaceSlot::SolidCustomBg => gpu.solid_bg_surface.as_ref(),
                    DitherSurfaceSlot::CoverShadow => gpu.cover_shadow_surface.as_ref(),
                }
                .expect("surface");
                assert_eq!((surf.cap_w, surf.cap_h), (320, 256));
                let px = read_region(&env.device, &surf._tex, 0, 0, w, h);
                let (nonzero, _) = coverage(&px);
                assert!(nonzero > 1000, "tier {tier} {slot:?} dither must render (nonzero={nonzero})");
            }
        }
    }

    #[test]
    fn solid_custom_bg_and_ambient_expand_do_not_thrash_same_flush_seq() {
        let env = make_env(640, 480);
        let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("gpu");
        let seq = 7u64;
        let solid = dither_params(640, 480, 0);
        let expand = dither_params(600, 420, 1);
        let (solid_bmp, ..) = gpu
            .render_dithered_ambient(&env.dc, DitherSurfaceSlot::SolidCustomBg, &solid, seq)
            .expect("solid");
        let (expand_bmp, ..) = gpu
            .render_dithered_ambient(&env.dc, DitherSurfaceSlot::AmbientExpand, &expand, seq)
            .expect("expand");
        for _ in 0..4 {
            let (s2, ..) = gpu
                .render_dithered_ambient(&env.dc, DitherSurfaceSlot::SolidCustomBg, &solid, seq)
                .expect("solid cache hit on same flush seq");
            let (e2, ..) = gpu
                .render_dithered_ambient(&env.dc, DitherSurfaceSlot::AmbientExpand, &expand, seq)
                .expect("expand cache hit on same flush seq");
            assert_eq!(s2.as_raw(), solid_bmp.as_raw());
            assert_eq!(e2.as_raw(), expand_bmp.as_raw());
        }
        assert_ne!(solid_bmp.as_raw(), expand_bmp.as_raw());
    }

    #[test]
    fn cover_shadow_high_watermark_avoids_realloc_across_animation_steps() {
        let env = make_env(640, 480);
        let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("gpu");
        let mut seq = 1u64;
        let mut allocations = 0usize;
        let mut last_raw: Option<*mut c_void> = None;
        let mut steps = 0usize;
        // Spring grow 300 -> 380 px then settle back to 340 px, 2 px per frame.
        let sizes: Vec<u32> = (300..=380).step_by(2).chain((340..380).rev().step_by(2)).collect();
        for &sz in &sizes {
            let params = dither_params(sz, sz, 2);
            let (bmp, w, h) = gpu
                .render_dithered_ambient(&env.dc, DitherSurfaceSlot::CoverShadow, &params, seq)
                .expect("cover shadow");
            assert_eq!((w, h), (sz, sz));
            let surf = gpu.cover_shadow_surface.as_ref().expect("surface");
            assert!(surf.cap_w >= sz && surf.cap_h >= sz);
            assert_eq!(surf.cap_w % 64, 0);
            assert_eq!((surf.used_w, surf.used_h), (sz, sz));
            if last_raw != Some(bmp.as_raw()) {
                allocations += 1;
                last_raw = Some(bmp.as_raw());
            }
            seq += 1;
            steps += 1;
        }
        assert!(steps > 50);
        assert!(
            allocations <= 2,
            "high-watermark must avoid per-frame realloc (allocations={allocations} over {steps} steps)"
        );
    }

    #[test]
    fn local_region_high_watermark_avoids_realloc_across_popover_morph() {
        let env = make_env(960, 720);
        let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("gpu");
        let mut allocations = 0usize;
        let mut last_raw: Option<*mut c_void> = None;
        let mut seq = 1u64;
        let mut steps = 0usize;
        // Spring-morphing popover: 220x160 -> 400x460 with overshoot, then settle to 380x440.
        for i in 0..=40u32 {
            let t = i as f32 / 40.0;
            let spring = 1.0 - (-6.0 * t).exp() * (9.0 * t).cos();
            let w = (220.0 + 180.0 * spring).round() as u32 + 56;
            let h = (160.0 + 300.0 * spring).round() as u32 + 56;
            let w = w.min(env.width - 120);
            let h = h.min(env.height - 100);
            assert!(gpu.capture_and_build_pyramid(
                GlassBackdropSlot::LocalRegion,
                &env.target,
                100,
                80,
                w,
                h
            ));
            let pyr = gpu.local_region.as_ref().expect("local pyramid");
            assert!(pyr.width >= w && pyr.height >= h);
            assert_eq!((pyr.used_w, pyr.used_h), (w, h));
            if last_raw != Some(pyr.tex.as_raw()) {
                allocations += 1;
                last_raw = Some(pyr.tex.as_raw());
            }
            let mut p = pill_params(128.0, 108.0, (w - 56) as f32, (h - 56) as f32);
            p.radius_px = 18.0;
            p.tint = Color::rgba(22, 24, 30, 0.56);
            let tile = gpu
                .render_surface(&env.dc, GlassBackdropSlot::LocalRegion, &p, seq)
                .expect("local render");
            let (nonzero, opaque) = coverage(&atlas_tile_pixels(&env, &gpu, &tile));
            assert!(nonzero > 0 && opaque > 0);
            seq += 1;
            steps += 1;
        }
        assert!(
            allocations <= 5,
            "LocalRegion must not reallocate per morph frame (allocations={allocations} over {steps} steps)"
        );
    }

    #[test]
    fn x_roi_offset_pyramid_capture_matches_full_width_capture() {
        let env = make_env(1280, 400);
        let spans = [(480u32, 860u32)];
        let (roi_x, roi_w) = strip_capture_roi_x(&spans, env.width, 1.0);
        assert!(roi_x > 0 && roi_w < env.width);
        let params = pill_params(500.0, 24.0, 340.0, 62.0);

        let render = |x: u32, w: u32| -> Vec<u8> {
            let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("gpu");
            gpu.set_visual_tier(0);
            assert!(gpu.capture_and_build_pyramid(
                GlassBackdropSlot::TopStrip,
                &env.target,
                x,
                0,
                w,
                140
            ));
            let tile = gpu
                .render_surface(&env.dc, GlassBackdropSlot::TopStrip, &params, 1)
                .expect("render");
            atlas_tile_pixels(&env, &gpu, &tile)
        };
        let roi_px = render(roi_x, roi_w);
        let full_px = render(0, env.width);
        assert_eq!(roi_px.len(), full_px.len());
        let (nonzero, opaque) = coverage(&roi_px);
        assert!(nonzero > 0 && opaque > (340.0 * 62.0 * 0.5) as usize);
        let mut max_diff = 0u8;
        let mut sum_diff = 0u64;
        for (a, b) in roi_px.iter().zip(full_px.iter()) {
            let d = a.abs_diff(*b);
            max_diff = max_diff.max(d);
            sum_diff += d as u64;
        }
        let mean = sum_diff as f64 / roi_px.len() as f64;
        assert!(
            max_diff <= 2 && mean < 0.05,
            "X-ROI capture must match full-width capture (max_diff={max_diff}, mean={mean:.4})"
        );
    }

    #[test]
    fn continuous_squircle_sdf_math_and_bezier_parity() {
        use crate::d2d_renderer::{
            build_continuous_rounded_rect_path, continuous_corner_diagonal_inset,
            ContinuousRectPath, PathCmd2D, APPLE_CONTINUOUS_SHOULDER_MULT,
        };

        let (w, h, r) = (180.0_f32, 180.0_f32, 18.0_f32);
        let (bx, by) = (w * 0.5, h * 0.5);

        // 1. Boundary == 0, interior < 0, exterior > 0
        assert!(eval_continuous_squircle_sdf(0.0, by, bx, by, r).abs() < 1e-4);
        assert!(eval_continuous_squircle_sdf(bx, 0.0, bx, by, r).abs() < 1e-4);
        let p_sh = APPLE_CONTINUOUS_SHOULDER_MULT * r;
        assert!(eval_continuous_squircle_sdf(bx - p_sh, by, bx, by, r).abs() < 1e-4);
        assert!((eval_continuous_squircle_sdf(0.0, 0.0, bx, by, r) + 90.0).abs() < 1e-3);
        assert!(eval_continuous_squircle_sdf(bx - 12.0, by - 12.0, bx, by, r) < -2.0);
        assert!(eval_continuous_squircle_sdf(bx, by, bx, by, r) > 4.0);
        assert!((eval_continuous_squircle_sdf(bx + 10.0, 0.0, bx, by, r) - 10.0).abs() < 1e-4);

        // 2. Diagonal fullness matches Apple Bezier within < 0.6 px (actually < 0.01 px at 45°
        //    and < 0.4 px across the entire shoulder + core arc!)
        let d45_coord = continuous_corner_diagonal_inset(w, h, r) / std::f32::consts::SQRT_2;
        let sd_at_45 = eval_continuous_squircle_sdf(bx - d45_coord, by - d45_coord, bx, by, r);
        assert!(
            sd_at_45.abs() < 0.02,
            "SDF at 45° Bezier diagonal must be ~0 (got {sd_at_45:.4})"
        );
        // Distinct from circular corner at 45°
        let circ_coord = r * (1.0 - std::f32::consts::FRAC_1_SQRT_2);
        let sd_at_circ_45 =
            eval_continuous_squircle_sdf(bx - circ_coord, by - circ_coord, bx, by, r);
        assert!(
            sd_at_circ_45 < -0.35,
            "circular 45° point must lie strictly inside fuller squircle SDF (got {sd_at_circ_45:.4})"
        );

        let path = build_continuous_rounded_rect_path(RectF::new(0.0, 0.0, w, h), r);
        let ContinuousRectPath::Path {
            start, commands, ..
        } = path
        else {
            panic!("expected ContinuousRectPath::Path");
        };
        let mut cur = start;
        let mut max_err = 0.0_f32;
        for cmd in commands {
            match cmd {
                PathCmd2D::Line(end) => {
                    for i in 0..=8 {
                        let t = i as f32 / 8.0;
                        let px = cur.0 + (end.0 - cur.0) * t - bx;
                        let py = cur.1 + (end.1 - cur.1) * t - by;
                        max_err = max_err.max(eval_continuous_squircle_sdf(px, py, bx, by, r).abs());
                    }
                    cur = end;
                }
                PathCmd2D::Cubic(seg) => {
                    for i in 0..=24 {
                        let t = i as f32 / 24.0;
                        let u = 1.0 - t;
                        let x = u * u * u * cur.0
                            + 3.0 * u * u * t * seg.c1.0
                            + 3.0 * u * t * t * seg.c2.0
                            + t * t * t * seg.end.0;
                        let y = u * u * u * cur.1
                            + 3.0 * u * u * t * seg.c1.1
                            + 3.0 * u * t * t * seg.c2.1
                            + t * t * t * seg.end.1;
                        let err = eval_continuous_squircle_sdf(x - bx, y - by, bx, by, r).abs();
                        max_err = max_err.max(err);
                    }
                    cur = seg.end;
                }
            }
        }
        assert!(
            max_err < 0.6,
            "Continuous SDF must match Apple Bezier contour within < 0.6 px on 180x180 r=18 (got max_err={max_err:.4} px)"
        );

        // 3. Near-unit Euclidean gradient |∇sd| ≈ 1 around boundary and exterior shadow
        let eps = 0.05_f32;
        for &(px, py, label) in &[
            (bx - d45_coord, by - d45_coord, "45deg_boundary"),
            (bx - d45_coord + 6.0, by - d45_coord + 6.0, "45deg_exterior"),
            (bx - 15.0, by - 0.5, "shoulder_mid"),
            (bx - p_sh, by, "shoulder_start"),
            (0.0, by, "flat_edge"),
        ] {
            let gx = (eval_continuous_squircle_sdf(px + eps, py, bx, by, r)
                - eval_continuous_squircle_sdf(px - eps, py, bx, by, r))
                / (2.0 * eps);
            let gy = (eval_continuous_squircle_sdf(px, py + eps, bx, by, r)
                - eval_continuous_squircle_sdf(px, py - eps, bx, by, r))
                / (2.0 * eps);
            let gmag = gx.hypot(gy);
            assert!(
                (0.95..=1.05).contains(&gmag),
                "SDF gradient norm must stay ~1.0 at {label} (got {gmag:.4})"
            );
        }

        // 4. Continuity across corner-quadrant origin (qx=0, qy=0) in both exact & soft SDFs
        let k_sh = APPLE_CONTINUOUS_SHOULDER_MULT * r;
        let q0x = bx - k_sh;
        let q0y = by - k_sh;
        let sd_in = eval_continuous_squircle_sdf(q0x - 0.01, q0y - 0.01, bx, by, r);
        let sd_out = eval_continuous_squircle_sdf(q0x + 0.01, q0y + 0.01, bx, by, r);
        assert!(
            (sd_out - sd_in).abs() < 0.05,
            "no discontinuity across corner origin: in={sd_in:.4}, out={sd_out:.4}"
        );
        let soft_in = eval_continuous_squircle_sdf_soft(q0x - 0.01, q0y - 0.01, bx, by, r, 6.0);
        let soft_out = eval_continuous_squircle_sdf_soft(q0x + 0.01, q0y + 0.01, bx, by, r, 6.0);
        assert!(
            (soft_out - soft_in).abs() < 0.05,
            "no discontinuity in soft SDF across corner origin: in={soft_in:.4}, out={soft_out:.4}"
        );

        // 5. Full capsule (400x60, r=30) and exact circle (34x34, r=17) match exact L2 SDF
        for &(px, py) in &[(185.0, 21.0), (191.213, 21.213), (0.0, 30.0), (200.0, 0.0)] {
            let sd_sq = eval_continuous_squircle_sdf(px, py, 200.0, 30.0, 30.0);
            let qx = px.abs() - 170.0;
            let qy = py.abs();
            let sd_l2 = qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - 30.0;
            assert!(
                (sd_sq - sd_l2).abs() < 1e-3,
                "full capsule SDF must match exact L2 at ({px},{py}): sq={sd_sq:.4}, l2={sd_l2:.4}"
            );
        }
    }

    #[test]
    fn tile_atlas_allocates_lazily_on_first_glass_render() {
        let env = make_env(640, 480);
        let mut gpu = LiquidGlassGpu::new(&env.device, &env.dc).expect("LiquidGlassGpu::new");
        assert!(
            gpu.atlas.is_none(),
            "TileAtlas must stay unallocated (0 VRAM) until first glass surface draw"
        );
        let mut p = pill_params(40.0, 20.0, 120.0, 44.0);
        p.solid_bg = Some(Color::rgba(28, 30, 36, 1.0));
        let tile = gpu
            .render_surface(&env.dc, GlassBackdropSlot::SolidColor, &p, 1)
            .expect("first glass render lazily allocates TileAtlas");
        assert!(gpu.atlas.is_some());
        let (nonzero, opaque) = coverage(&atlas_tile_pixels(&env, &gpu, &tile));
        assert!(nonzero > 0 && opaque > 2000);
        gpu.release_surfaces(true);
        assert!(gpu.atlas.is_none(), "release_surfaces(true) must drop TileAtlas VRAM");
    }

    #[test]
    fn user_tint_glaze_composes_into_optics_and_clamps_alpha() {
        assert!((GlassUserTint::clamped_alpha(f32::NAN) - 0.16).abs() < 1e-5);
        assert_eq!(GlassUserTint::clamped_alpha(-0.4), 0.0);
        assert_eq!(GlassUserTint::clamped_alpha(0.95), GlassUserTint::MAX_ALPHA);

        let base_p = pill_params(40.0, 20.0, 240.0, 56.0);
        let neutral = resolve_glass_optics(&base_p);

        let mut tinted_p = base_p;
        tinted_p.tuning.user_tint = Some(GlassUserTint {
            rgb: [80, 160, 255],
            alpha: 0.35,
        });
        let tinted = resolve_glass_optics(&tinted_p);
        assert!(
            tinted.tint_rgb[2] > neutral.tint_rgb[2] + 0.35,
            "sky user tint must shift glass blue channel strongly: neutral={:?}, tinted={:?}",
            neutral.tint_rgb,
            tinted.tint_rgb
        );
        assert!(tinted.tint_opacity > neutral.tint_opacity);

        // Prominent light CTA buttons ignore user glass tint to preserve contrast
        let mut prom_p = tinted_p;
        prom_p.is_prominent_light = true;
        let prom_tinted = resolve_glass_optics(&prom_p);
        let mut prom_neutral_p = base_p;
        prom_neutral_p.is_prominent_light = true;
        let prom_neutral = resolve_glass_optics(&prom_neutral_p);
        assert_eq!(prom_tinted.tint_rgb, prom_neutral.tint_rgb);
    }
}
