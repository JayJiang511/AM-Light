#![cfg(target_os = "windows")]

//! Native Direct3D 11 HLSL living backdrop and osu!lazer visualizer shader engine ported from
//! `nya-owo/cloudy` (Silk, Summer Pool), `chthollyphile/folia-major` (Latent), and
//! `ppy/osu` (`OsuLogo`, `LogoVisualisation`, `TrianglesV2`).
//!
//! All Direct3D 11 commands execute inside an isolated `ID3DDeviceContextState`
//! (`SwapDeviceContextState`) so Direct2D 1.1's cached pipeline state is never clobbered.

use crate::theme::Color;
use crate::viz_shader_cache::{
    check_device_removed, get_or_compile_hlsl, pick_render_surface_format,
    try_get_or_compile_hlsl_async, D3D11ContextIsolation, PrewarmShaderJob, ShaderCacheStatus,
    ShaderProfile,
};
use std::sync::OnceLock;
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BLEND_DESC, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CPU_ACCESS_WRITE,
    D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGISurface;

/// Selectable GPU-rendered Cloudy / Folia living backdrop preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudyBackdropPreset {
    /// Cloudy Silk domain-warped folds + specular sheen ("丝绸流光").
    Silk,
    /// Cloudy Summer Pool Voronoi caustics + beat ripples + drifting leaves + sun glints ("夏日波纹").
    Pool,
    /// Folia x Cloudy 6-color swirled mesh + 4x4 Bayer ordered-dithered warped light band ("隐现像素").
    Latent,
}

impl CloudyBackdropPreset {
    pub const ALL: [Self; 3] = [Self::Silk, Self::Pool, Self::Latent];

    pub fn next(self) -> Self {
        match self {
            Self::Silk => Self::Pool,
            Self::Pool => Self::Latent,
            Self::Latent => Self::Silk,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Silk => "丝绸流光",
            Self::Pool => "夏日波纹",
            Self::Latent => "隐现像素",
        }
    }
}

/// Per-frame parameters passed into [`VizShadersGpu::render`].
#[derive(Clone, Copy, Debug)]
pub struct VizBackdropParams {
    pub preset: CloudyBackdropPreset,
    pub time_sec: f32,
    pub mesh_time_sec: f32,
    pub bass: f32,
    pub mid: f32,
    pub high: f32,
    pub beat_pulse: f32,
    pub dpi_scale: f32,
    /// Pointer in centered height-normalized coords + stir strength (x, y, strength, 0).
    pub pointer: [f32; 4],
    /// Pointer drag velocity (vx, vy).
    pub pointer_pull: [f32; 2],
    /// Palette colors (linear/sRGB 0..1 RGBA): deep + 5 accent colors (from cover/theme).
    pub palette: [[f32; 4]; 6],
    /// Up to 8 active beat water drops for Pool: [norm_x, norm_y, birth_time, strength].
    pub drops: [[f32; 4]; 8],
    /// Up to 6 drifting leaves for Pool: [norm_x, norm_y, angle_rad, half_len].
    pub leaves: [[f32; 4]; 6],
}

impl Default for VizBackdropParams {
    fn default() -> Self {
        Self {
            preset: CloudyBackdropPreset::Silk,
            time_sec: 0.0,
            mesh_time_sec: 0.0,
            bass: 0.0,
            mid: 0.0,
            high: 0.0,
            beat_pulse: 0.0,
            dpi_scale: 1.0,
            pointer: [0.0; 4],
            pointer_pull: [0.0; 2],
            palette: palette_from_accent(Color::rgb(250, 45, 72), CloudyBackdropPreset::Silk),
            drops: [[0.0; 4]; 8],
            leaves: [
                [0.20, 0.26, 0.6, 0.048],
                [0.83, 0.60, 2.9, 0.057],
                [0.46, 0.86, 5.2, 0.066],
                [0.66, 0.18, 4.1, 0.050],
                [0.0; 4],
                [0.0; 4],
            ],
        }
    }
}

/// Per-frame parameters passed into [`VizShadersGpu::render_osu_lazer`].
#[derive(Clone, Copy, Debug)]
pub struct OsuLazerParams {
    pub time_sec: f32,
    pub tri_scroll_bg: f32,    // continuous rising scroll offset for full-stage TrianglesV2 (accelerates on beat/kiai!)
    pub tri_scroll_disc: f32,  // continuous rising scroll offset for in-disc TrianglesV2
    pub rot_rad: f32,          // subtle visualizer ring rotation
    pub center_uv: [f32; 2],   // normalized center of logo (0.5, 0.5 + rubber-band drag offset)
    pub disc_radius_norm: f32, // cookie radius relative to min(w, h), scaled by logoBeatContainer * logoAmplitudeContainer * logoHoverContainer
    pub vis_alpha: f32,        // visualizer alpha (0.50 base, surges up to 0.90 on kiai/beat like OsuLogo.cs:340!)
    pub kiai_blend: f32,       // 0.0..1.0 energy intensity
    pub bass: f32,
    pub beat_pulse: f32,
    pub ripple_scale: f32,     // expanding ghost ring scale (1.0 -> 1.12)
    pub ripple_alpha: f32,     // expanding ghost ring alpha (0.28 -> 0.0)
    pub impact_scale: f32,     // crisp white impactContainer ring scale (0.94 -> 1.24)
    pub impact_alpha: f32,     // crisp white impactContainer ring alpha (0.9 -> 0.0)
    pub flash_alpha: f32,      // additive white beat flash inside disc (0.0..0.35)
    pub has_artwork: bool,     // when true, shader draws subtle translucent overlay inside disc so D2D circular album art shines cleanly through; when false, shader draws osu!lazer's iconic `#ff66ab -> #cc5289` vertical gradient + hollow TrianglesV2 inside the disc!
    pub accent_rgb: [f32; 3],  // cover accent (or osu pink `#ff66ab` default)
    /// Toggle AudioLink derivative reactivity on full-stage rising hollow triangles.
    pub tri_audiolink_enabled: bool,
    /// Bass, LowMid, HighMid, Treble AudioLink derivative flux (0.0..1.0).
    pub audiolink_bands: [f32; 4],
    /// 200 radial visualizer amplitudes (`LogoVisualisation.cs`: `bars_per_visualiser = 200`, `visualiser_rounds = 5`)
    pub bars_200: [f32; 200],
}

impl Default for OsuLazerParams {
    fn default() -> Self {
        Self {
            time_sec: 0.0,
            tri_scroll_bg: 0.0,
            tri_scroll_disc: 0.0,
            rot_rad: 0.0,
            center_uv: [0.5, 0.5],
            disc_radius_norm: 0.315,
            vis_alpha: 0.50,
            kiai_blend: 0.0,
            bass: 0.0,
            beat_pulse: 0.0,
            ripple_scale: 1.0,
            ripple_alpha: 0.0,
            impact_scale: 0.94,
            impact_alpha: 0.0,
            flash_alpha: 0.0,
            has_artwork: false,
            accent_rgb: [1.0, 0.4, 171.0 / 255.0],
            tri_audiolink_enabled: true,
            audiolink_bands: [0.0; 4],
            bars_200: [0.0; 200],
        }
    }
}

// ============================================================================
// Palette Derivation (Cloudy Silk / Summer Pool / Folia Latent)
// ============================================================================

#[inline]
fn clean_f32(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

#[inline]
fn turn_hue(h: f32, deg: f32) -> f32 {
    (h + deg).rem_euclid(360.0)
}

#[inline]
fn rgb_luma(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let r = clean_f32(r, 0.0).clamp(0.0, 1.0);
    let g = clean_f32(g, 0.0).clamp(0.0, 1.0);
    let b = clean_f32(b, 0.0).clamp(0.0, 1.0);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let delta = max_c - min_c;
    let s = if max_c > 1e-6 { delta / max_c } else { 0.0 };
    let h = if delta <= 1e-6 {
        0.0
    } else if (max_c - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max_c - g).abs() <= 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (h.rem_euclid(360.0), s, max_c)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = clean_f32(h, 0.0).rem_euclid(360.0);
    let s = clean_f32(s, 0.0).clamp(0.0, 1.0);
    let v = clean_f32(v, 0.0).clamp(0.0, 1.0);
    let c = v * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = v - c;
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}

fn silk_tone(rgb: [f32; 3], target_lum: f32) -> [f32; 4] {
    let (h, s_raw, _) = rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
    let s = if s_raw > 0.12 {
        (s_raw * 1.15).clamp(0.30, 0.80)
    } else {
        0.0
    };
    let col = hsv_to_rgb(h, s, 1.0);
    let k = target_lum / rgb_luma(col).max(1e-3);
    [
        (col[0] * k).clamp(0.0, 1.0),
        (col[1] * k).clamp(0.0, 1.0),
        (col[2] * k).clamp(0.0, 1.0),
        1.0,
    ]
}

fn pool_tone(h: f32, sat: f32, turn: f32, k: f32, lum: f32) -> [f32; 4] {
    let col = hsv_to_rgb(turn_hue(h, turn), sat * k, 1.0);
    let scale = lum / rgb_luma(col).max(1e-3);
    [
        (col[0] * scale).clamp(0.0, 1.0),
        (col[1] * scale).clamp(0.0, 1.0),
        (col[2] * scale).clamp(0.0, 1.0),
        1.0,
    ]
}

/// Builds a rich harmonious 6-color dark-mode palette (`[deep, c1, c2, c3, c4, c5]`)
/// calibrated to each Cloudy / Folia backdrop preset from an album or theme `accent`.
pub fn palette_from_accent(accent: Color, preset: CloudyBackdropPreset) -> [[f32; 4]; 6] {
    let ar = clean_f32(accent.r, 0.25).clamp(0.0, 1.0);
    let ag = clean_f32(accent.g, 0.30).clamp(0.0, 1.0);
    let ab = clean_f32(accent.b, 0.40).clamp(0.0, 1.0);
    let (h, s, _) = rgb_to_hsv(ar, ag, ab);

    match preset {
        CloudyBackdropPreset::Silk => {
            let ground = hsv_to_rgb(h, s.min(0.75), 1.0);
            let deep = silk_tone(ground, 0.12);
            let more = [
                [ar, ag, ab],
                hsv_to_rgb(turn_hue(h, 28.0), s, 1.0),
                hsv_to_rgb(turn_hue(h, -32.0), s, 1.0),
                hsv_to_rgb(turn_hue(h, 16.0), s, 1.0),
            ];
            let mut lightest = 0usize;
            for i in 1..4 {
                if rgb_luma(more[i]) > rgb_luma(more[lightest]) {
                    lightest = i;
                }
            }
            let whitened = [
                more[lightest][0] * 0.65 + 0.35,
                more[lightest][1] * 0.65 + 0.35,
                more[lightest][2] * 0.65 + 0.35,
            ];
            let c1 = silk_tone(more[0], 0.26);
            let c2 = silk_tone(more[1], 0.35);
            let c3 = silk_tone(more[2], 0.45);
            let c4 = silk_tone(whitened, 0.74);
            let c5 = silk_tone(more[3], 0.56);
            [deep, c1, c2, c3, c4, c5]
        }
        CloudyBackdropPreset::Pool => {
            // Honor Cloudy's sunlit turquoise summer pool (~186 deg) by default, gently steered
            // within the turquoise/aqua band toward the active cover/theme hue.
            const BASE_POOL_HUE: f32 = 186.0;
            let mut pool_h = BASE_POOL_HUE;
            if s > 0.12 {
                let dh = (h - BASE_POOL_HUE + 540.0).rem_euclid(360.0) - 180.0;
                pool_h = turn_hue(BASE_POOL_HUE, (dh * 0.08).clamp(-10.0, 10.0));
            }
            let sat = 0.80 - 0.36 * pool_h.to_radians().cos().max(0.0);
            let shifted_h = turn_hue(pool_h, 38.0 * (-((pool_h - 55.0) / 28.0).powi(2)).exp());
            let deep = pool_tone(shifted_h, sat, 0.0, 1.0, 0.41);
            let step_a = pool_tone(shifted_h, sat, -3.0, 0.92, 0.49);
            let step_b = pool_tone(shifted_h, sat, -6.0, 0.80, 0.58);
            let caustic_rgb = hsv_to_rgb(shifted_h, 0.06, 1.0);
            let caustic = [caustic_rgb[0], caustic_rgb[1], caustic_rgb[2], 1.0];
            let leaf_dark = [0.62, 0.82, 0.36, 1.0];
            let leaf_light = [0.80, 0.92, 0.46, 1.0];
            [deep, step_a, step_b, caustic, leaf_dark, leaf_light]
        }
        CloudyBackdropPreset::Latent => {
            let ground = hsv_to_rgb(h, s.min(0.75), 1.0);
            let more = [
                [ar, ag, ab],
                hsv_to_rgb(turn_hue(h, 28.0), s, 1.0),
                hsv_to_rgb(turn_hue(h, -32.0), s, 1.0),
                hsv_to_rgb(turn_hue(h, 16.0), s, 1.0),
            ];
            let c0_deep = silk_tone(ground, 0.10);
            let c1 = silk_tone(more[0], 0.30);
            let c2 = silk_tone(more[1], 0.22);
            let c3 = silk_tone(more[2], 0.34);
            let c4 = silk_tone(more[3], 0.18);
            let c5_src = [
                more[2][0] * 0.80 + 0.20,
                more[2][1] * 0.80 + 0.20,
                more[2][2] * 0.80 + 0.20,
            ];
            let c5 = silk_tone(c5_src, 0.40);
            [c0_deep, c1, c2, c3, c4, c5]
        }
    }
}

/// Derives Latent's dark ground veil (`bg`), dither dark color (`back`), and vivid highlight
/// (`front`) from a 6-color palette, matching Cloudy's `latentColors` luminance balance.
fn derive_latent_overlay_colors(palette: &[[f32; 4]; 6]) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let ground = [
        clean_f32(palette[0][0], 0.08).clamp(0.0, 1.0),
        clean_f32(palette[0][1], 0.08).clamp(0.0, 1.0),
        clean_f32(palette[0][2], 0.10).clamp(0.0, 1.0),
    ];
    let bg = silk_tone(ground, 0.05);
    let back = silk_tone(ground, 0.18);

    let mut vivid = [
        clean_f32(palette[1][0], 0.5).clamp(0.0, 1.0),
        clean_f32(palette[1][1], 0.5).clamp(0.0, 1.0),
        clean_f32(palette[1][2], 0.5).clamp(0.0, 1.0),
    ];
    let mut best_s = -1.0f32;
    for entry in &palette[1..6] {
        let rgb = [
            clean_f32(entry[0], 0.0).clamp(0.0, 1.0),
            clean_f32(entry[1], 0.0).clamp(0.0, 1.0),
            clean_f32(entry[2], 0.0).clamp(0.0, 1.0),
        ];
        let (_, s, _) = rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
        if s >= 0.30 {
            vivid = rgb;
            best_s = s;
            break;
        }
        if s > best_s {
            vivid = rgb;
            best_s = s;
        }
    }
    let front = if best_s < 0.12 {
        [180.0 / 255.0, 180.0 / 255.0, 180.0 / 255.0, 1.0]
    } else {
        let (vh, _, _) = rgb_to_hsv(vivid[0], vivid[1], vivid[2]);
        let rgb = hsv_to_rgb(vh, best_s.clamp(0.45, 0.60), 0.72);
        [rgb[0], rgb[1], rgb[2], 1.0]
    };
    (bg, back, front)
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

const HLSL_CB_DECLARATION: &str = r#"
cbuffer VizBackdropCB : register(b0) {
    float4 uViewport;     // xy = size px, z = effective dpi_scale, w = aspect
    float4 uTimeAudio;    // x = time_sec, y = mesh_time_sec, z = bass, w = mid
    float4 uAudioGrain;   // x = high, y = beat_pulse, z = grain_zoom, w = unused
    float4 uLatentMesh;   // x = mesh_zoom, y = distortion, z = swirl, w = sat
    float4 uLatentBlend;  // x = bri, y = opacity, z = over_veil, w = unused
    float4 uPointer;      // xy = centered height-norm pointer, z = stir strength, w = unused
    float4 uPointerPull;  // xy = drag velocity (vx, vy), zw = unused
    float4 uPal[6];       // 0..5 palette RGBA
    float4 uLatentBg;     // rgb = dark ground veil
    float4 uLatentBack;   // rgb = dither dark band color
    float4 uLatentFront;  // rgb = dither light band color
    float4 uDrops[8];     // [norm_x, norm_y, birth_time, strength]
    float4 uLeaves[6];    // [norm_x, norm_y, angle_rad, half_len]
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
"#;

/// Cloudy Silk: 4-octave rotated gradient-noise domain-warped folds, pointer stir vortex,
/// 4 bass-swelled color bands, analytic finite-difference surface normal, top-right specular
/// sheen amplified by treble (`high`), radial corner vignette, and subtle anti-banding dither.
const HLSL_PS_CLOUDY_SILK_BODY: &str = r#"
float hash(float2 p) {
    return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453);
}

float2 slope(float2 p) {
    float2 q = float2(dot(p, float2(127.1, 311.7)), dot(p, float2(269.5, 183.3)));
    return -1.0 + 2.0 * frac(sin(q) * 43758.5453);
}

float wave(float2 p) {
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    float a = dot(slope(i), f);
    float b = dot(slope(i + float2(1.0, 0.0)), f - float2(1.0, 0.0));
    float c = dot(slope(i + float2(0.0, 1.0)), f - float2(0.0, 1.0));
    float d = dot(slope(i + float2(1.0, 1.0)), f - float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float folds(float2 p) {
    float v = 0.0;
    float amp = 0.5;
    [unroll]
    for (int i = 0; i < 4; i++) {
        v += amp * wave(p);
        p = float2(0.8 * p.x + 0.6 * p.y, -0.6 * p.x + 0.8 * p.y) * 2.03 + 11.7;
        amp *= 0.5;
    }
    return v;
}

float2 strands(float2 p) {
    float2 d = p - uPointer.xy;
    float g = exp(-dot(d, d) * 7.0) * uPointer.z;
    p += float2(-d.y, d.x) * g * 0.9 + uPointerPull.xy * g * 0.35;
    return float2(0.878 * p.x + 0.479 * p.y, -0.479 * p.x + 0.878 * p.y) * float2(0.26, 0.9);
}

float band(float x, float sharp) {
    return pow(max(0.5 + 0.5 * sin(x), 1e-6), sharp);
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float px = 1.0 / size.y;
    float2 p = float2(pos.x - 0.5 * size.x, 0.5 * size.y - pos.y) * px;
    float t = uTimeAudio.x;
    float bass = saturate(uTimeAudio.z);
    float high = saturate(uAudioGrain.x);

    float2 s = strands(p);
    float2 q = float2(
        folds(s * 1.1 + float2(0.0, t * 0.11)),
        folds(s * 1.1 + float2(4.7, 1.9 - t * 0.09))
    );
    float2 sr = s * 1.2 + q * 1.5;
    float2 r = float2(
        folds(sr + float2(1.7, 9.2) + t * 0.06),
        folds(sr + float2(8.3, 2.8) - t * 0.05)
    );
    float f = folds(s + r * 1.7 + float2(t * 0.03, 0.0));
    float ph = f * 1.5 + r.x * 0.8 + q.y * 0.4;

    float m1 = smoothstep(-0.22, 0.14, q.x);
    float m2 = smoothstep(-0.16, 0.20, q.y);
    float m3 = smoothstep(-0.10, 0.22, r.y);
    float m4 = smoothstep(0.0, 0.26, r.x - q.x);
    float swell = 0.92 + 0.18 * bass;

    float3 c = uPal[0].rgb;
    c = lerp(c, uPal[1].rgb, saturate(band(ph * 6.0, 2.6) * m1 * 0.92 * swell));
    c = lerp(c, uPal[2].rgb, saturate(band(ph * 5.0 + 2.1, 3.4) * m2 * 0.85 * swell));
    c = lerp(c, uPal[3].rgb, saturate(band(ph * 9.0 + 4.0, 8.0) * m3 * 0.80 * swell));
    c = lerp(c, uPal[4].rgb, saturate(band(ph * 15.0 + 1.0, 18.0) * m4 * 0.90));

    // Analytic finite-difference surface normal for smooth highlight crests without 2x2 quad stairsteps.
    float2 rx = r + float2(ddx(r.x), ddx(r.y));
    float2 ry = r - float2(ddy(r.x), ddy(r.y));
    float fx = folds(strands(p + float2(px, 0.0)) + rx * 1.7 + float2(t * 0.03, 0.0));
    float fy = folds(strands(p + float2(0.0, px)) + ry * 1.7 + float2(t * 0.03, 0.0));
    float broad = r.x * 0.8 + q.y * 0.4;
    float2 gr = float2((fx - f) * 1.5 + ddx(broad), (fy - f) * 1.5 - ddy(broad)) * size.y * 0.045;
    float3 n = normalize(float3(-gr, 1.0));

    float lit = dot(n, normalize(float3(0.35, 0.55, 0.76)));
    c *= 0.7 + 0.42 * lit;
    float spec = pow(max(dot(n, normalize(float3(0.2, 0.4, 0.9))), 0.0), 40.0);
    c += spec * 0.1 * (1.0 + 0.8 * high) * (0.5 + uPal[4].rgb);

    // Subtle radial corner vignette + anti-banding dither.
    float2 vc = pos / size - 0.5;
    c *= 1.0 - 0.3 * dot(vc, vc);
    c += (hash(pos * 1.31 + float2(0.7, 3.3)) - 0.5) * 0.008;
    return float4(saturate(c), 1.0);
}
"#;

/// Cloudy Summer Pool: unified single-pass fusion of `poolSource` + `poolOverSource`
/// (two-step sunlit water bands, 8 beat drops with bend/wash/triple thinning ripples,
/// swaying refracted Voronoi caustic net, 6 drifting leaves with floor shadows & midrib,
/// and 4-pointed twinkling sun glints).
const HLSL_PS_CLOUDY_POOL_BODY: &str = r#"
static const float POOL_LIFE = 3.4;

float hash(float2 p) {
    return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453);
}

float reach(float age) {
    return 0.34 * (1.0 - exp(-0.7 * age));
}

float2 dropAt(float4 dr, float aspect) {
    return float2(dr.x * aspect, 0.08 + 0.84 * dr.y);
}

float2 leaf(float2 p, float4 lf, float aspect, float soft) {
    if (lf.w <= 0.0001) {
        return float2(0.0, 0.0);
    }
    float2 rel = p - float2(lf.x * aspect, lf.y);
    float cs = cos(lf.z);
    float sn = sin(lf.z);
    float2 l = float2(rel.x * cs + rel.y * sn, rel.y * cs - rel.x * sn) / lf.w;
    float wide = 0.34 * (1.0 - l.x * l.x);
    return float2(smoothstep(0.0, soft / lf.w, wide - abs(l.y)), l.y / 0.34);
}

float2 spot(float2 g, float t) {
    float2 h = float2(hash(g), hash(g + float2(17.3, 5.1)));
    return 0.5 + 0.36 * sin(t * 0.45 + 6.2831853 * h);
}

float net(float2 x, float t) {
    float2 n = floor(x);
    float2 f = frac(x);
    float2 mg = float2(0.0, 0.0);
    float2 mr = float2(0.0, 0.0);
    float md = 8.0;
    [unroll]
    for (int j = 0; j < 3; j++) {
        [unroll]
        for (int i = 0; i < 3; i++) {
            float2 g = float2((float)i - 1.0, (float)j - 1.0);
            float2 r = g + spot(n + g, t) - f;
            float d = dot(r, r);
            if (d < md) {
                md = d;
                mr = r;
                mg = g;
            }
        }
    }
    md = 8.0;
    [unroll]
    for (int j2 = 0; j2 < 3; j2++) {
        [unroll]
        for (int i2 = 0; i2 < 3; i2++) {
            float2 g = mg + float2((float)i2 - 1.0, (float)j2 - 1.0);
            float2 r = g + spot(n + g, t) - f;
            float2 diff = r - mr;
            if (dot(diff, diff) > 0.00001) {
                md = min(md, dot(0.5 * (mr + r), normalize(diff)));
            }
        }
    }
    return md;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float aspect = size.x / size.y;
    float2 p = float2(uv.x * aspect, uv.y);
    float t = uTimeAudio.x;
    float bass = saturate(uTimeAudio.z);
    float thick = max(1.0, size.y / 820.0);

    // 1. Beat drops: refraction bend, water wash, and 3 concentric thinning ripple rings.
    float2 bend = float2(0.0, 0.0);
    float wash = 0.0;
    float ring = 0.0;
    [unroll]
    for (int idx = 0; idx < 8; idx++) {
        float4 dr = uDrops[idx];
        float age = t - dr.z;
        if (dr.w > 0.0 && age > 0.0 && age < POOL_LIFE) {
            float2 off = p - dropAt(dr, aspect);
            float d = length(off);
            float r = reach(age);
            float u = d - r;
            float left = 1.0 - age / POOL_LIFE;
            float env = exp(-u * u / 0.0012) * dr.w * left;
            bend += (off / max(d, 0.0001)) * (sin(u * 110.0) * env * 0.012);
            wash += env * smoothstep(0.0, 0.3, age);

            float fade = min(dr.w * 1.2, 1.0) * pow(max(left, 1e-6), 1.5);
            float w = thick * (1.9 - 1.1 * age / POOL_LIFE);
            [unroll]
            for (int k = 0; k < 3; k++) {
                float fk = (float)k;
                float rr = r * (1.0 - 0.28 * fk);
                float far = abs(d - rr) * size.y;
                float wk = w * (1.0 - 0.22 * fk);
                float show = smoothstep(0.012, 0.03, rr) * (1.0 - 0.33 * fk);
                ring = max(ring, (1.0 - smoothstep(wk - 0.7, wk + 0.7, far)) * fade * show);
            }
        }
    }

    // 2. Two-step sunlit water depth bands + ripple wash.
    float v = 0.5
        + 0.25 * sin(p.x * 3.1 + t * 0.07 + 1.3 * sin(p.y * 2.3 - t * 0.05))
        + 0.25 * sin(p.y * 3.7 - t * 0.06 + 1.1 * sin(p.x * 2.9 + t * 0.04));
    v += 0.3 * (0.5 - 0.5 * (uv.x + uv.y)) + 0.05 * bass;
    float e = 2.2 / size.y;
    float3 c = uPal[0].rgb;
    c = lerp(c, uPal[1].rgb, smoothstep(-e, e, v - 0.56));
    c = lerp(c, uPal[2].rgb, smoothstep(-e, e, v - 0.80));
    c = lerp(c, uPal[2].rgb, min(0.3 * wash, 0.4));

    // 3. Soft offset shadows of the drifting leaves on the pool floor.
    [unroll]
    for (int ln = 0; ln < 6; ln++) {
        float2 lf = leaf(p + bend - float2(0.012, 0.018), uLeaves[ln], aspect, 5.0 / size.y);
        c = lerp(c, uPal[0].rgb * 0.76, 0.5 * lf.x);
    }

    c += (hash(pos * 1.31 + float2(0.7, 3.3)) - 0.5) * 0.008;

    // 4. Swaying Voronoi caustic light net refracted by expanding beat rings.
    float2 sway = float2(
        sin(p.y * 6.3 + t * 0.31) + 0.45 * sin(p.y * 15.0 + p.x * 4.0 - t * 0.42),
        cos(p.x * 5.7 - t * 0.27) + 0.45 * cos(p.x * 14.0 + p.y * 5.0 + t * 0.37)
    );
    float2 q = (p + bend + 0.04 * sway) * 3.6;
    float netFar = net(q, t) / 3.6 * size.y;
    float netW = 0.0022 * size.y * (0.75 + 0.6 * smoothstep(-0.6, 0.8, sin(q.x * 1.3 + q.y * 0.9 + t * 0.2)));
    float web = (1.0 - smoothstep(netW - 0.7, netW + 0.7, netFar)) * (0.36 + 0.3 * bass);
    float3 lightCol = uPal[3].rgb;
    c = lerp(c, lightCol, saturate(web));
    c = lerp(c, lightCol, saturate(ring));

    // 5. Subtle 4-pointed twinkling sun glints.
    float cell = size.y / 3.3;
    float2 sp = pos / cell;
    float2 id = floor(sp);
    float h = hash(id + float2(3.7, 9.1));
    if (h < 0.62) {
        float h2 = hash(id + float2(8.3, 1.9));
        float2 at = float2(hash(id + float2(1.3, 2.9)), hash(id + float2(6.1, 4.3))) * 0.6 + 0.2;
        float st = max(sin(t * (0.5 + 0.7 * h2) + h * 60.0), 0.0);
        float st2 = st * st;
        float tw = st2 * st2 * st;
        float rad = (0.015 + 0.016 * h2) * size.y * (0.4 + 0.6 * tw) * (0.9 + 0.3 * bass);
        float2 rel = abs((frac(sp) - at) * cell) / max(rad, 1e-4);
        float star = pow(max(rel.x, 1e-6), 0.55) + pow(max(rel.y, 1e-6), 0.55);
        float m = (1.0 - smoothstep(0.9, 1.0, star)) * smoothstep(0.0, 0.25, tw);
        c = lerp(c, float3(1.0, 1.0, 1.0), saturate(m));
    }

    // 6. Crisp drifting summer leaves with two-tone halves and midrib highlight.
    [unroll]
    for (int lk = 0; lk < 6; lk++) {
        float2 lf = leaf(p, uLeaves[lk], aspect, 1.4 / size.y);
        if (lf.x > 0.0) {
            float3 green = lerp(float3(0.62, 0.82, 0.36), float3(0.80, 0.92, 0.46), step(0.0, lf.y));
            green = lerp(float3(0.50, 0.72, 0.30), green, smoothstep(0.03, 0.09, abs(lf.y)));
            c = lerp(c, green, saturate(lf.x));
        }
    }

    return float4(saturate(c), 1.0);
}
"#;

/// Folia x Cloudy Latent: 6-color inverse-distance-weighted swirled mesh gradient driven by
/// `mesh_time_sec` + 5-iteration cosine-warped glowing light band sampled on integer physical
/// pixel cells, quantized through the exact 4x4 Bayer ordered-dithering matrix, blended over
/// the mesh in CSS `soft-light` mode, and veiled by a subtle dark ground for UI legibility.
const HLSL_PS_FOLIA_LATENT_BODY: &str = r#"
float modPos(float x, float y) {
    return x - y * floor(x / y);
}

float2 modPos2(float2 x, float y) {
    return x - y * floor(x / y);
}

float bayer2(float x, float y) {
    return modPos(2.0 * x + 3.0 * y, 4.0);
}

float bayer4(float2 c) {
    float2 q = modPos2(c, 4.0);
    float2 lo = modPos2(q, 2.0);
    float2 hi = floor(q * 0.5);
    return (4.0 * bayer2(lo.x, lo.y) + bayer2(hi.x, hi.y)) / 16.0;
}

float3 softLight(float3 b, float3 s) {
    float3 bc = saturate(b);
    float3 d = lerp(((16.0 * bc - 12.0) * bc + 4.0) * bc, sqrt(bc), step(0.25, bc));
    return lerp(
        bc - (1.0 - 2.0 * s) * bc * (1.0 - bc),
        bc + (2.0 * s - 1.0) * (d - bc),
        step(0.5, s)
    );
}

float3 meshAt(float2 p, float2 size) {
    float meshZoom = max(uLatentMesh.x, 0.1);
    float distortion = uLatentMesh.y;
    float swirl = uLatentMesh.z;
    float sat = uLatentMesh.w;
    float bri = uLatentBlend.x;

    float2 q = (p - 0.5 * size) / meshZoom;
    float2 uv = float2(q.x, -q.y) / max(min(size.x, size.y), 1.0) + 0.5;
    float t = 0.5 * (uTimeAudio.y + 41.5);
    float rad = smoothstep(0.0, 1.0, length(uv - 0.5));
    float ce = 1.0 - rad;
    [unroll]
    for (int i = 1; i <= 2; i++) {
        float fi = (float)i;
        float sy = smoothstep(0.0, 1.0, uv.y);
        uv.x += distortion * ce / fi * sin(t + fi * 0.4 * sy) * cos(0.2 * t + fi * 2.4 * sy);
        float sx = smoothstep(0.0, 1.0, uv.x);
        uv.y += distortion * ce / fi * cos(t + fi * 2.0 * sx);
    }
    float a = -3.0 * swirl * rad;
    float2 d = uv - 0.5;
    float ca = cos(a);
    float sa = sin(a);
    float2 ur = float2(ca * d.x - sa * d.y, sa * d.x + ca * d.y) + 0.5;

    float3 col = float3(0.0, 0.0, 0.0);
    float tw = 0.0;
    [unroll]
    for (int k = 0; k < 6; k++) {
        float fk = (float)k;
        float pa = fk * 0.37;
        float pb = 0.6 + frac(fk / 3.0) * 0.9;
        float pc = 0.8 + frac((fk + 1.0) / 4.0);
        float2 at = 0.5 + 0.5 * float2(sin(t * pb + pa), cos(t * pc + pa * 1.5));
        float w = 1.0 / (pow(max(length(ur - at), 1e-6), 3.5) + 0.001);
        col += uPal[k].rgb * w;
        tw += w;
    }
    col /= max(tw, 1e-6);
    float l = dot(col, float3(0.2126, 0.7152, 0.0722));
    return saturate(lerp(float3(l, l, l), col, sat) * bri);
}

float warpAt(float2 cell) {
    float grainZoom = max(uAudioGrain.z, 0.1);
    float2 su = (cell / grainZoom / 0.6 + 0.5) * 0.003;
    float t = 0.5 * uTimeAudio.x;
    [unroll]
    for (int i = 1; i < 6; i++) {
        float fi = (float)i;
        su.x += 0.6 / fi * cos(fi * 2.5 * su.y + t);
        su.y += 0.6 / fi * cos(fi * 1.5 * su.x + t);
    }
    float sh = 0.15 / max(0.001, abs(sin(t - su.y - su.x)));
    return smoothstep(0.02, 1.0, sh);
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float scale = max(uViewport.z, 0.25);

    float3 col = meshAt(pos, size);

    // Snap Bayer grain cell size to integer physical pixels: px = max(2.0, round(2.5 * dpi_scale)).
    float px = max(2.0, floor(2.5 * scale + 0.5));
    float2 g = (pos - 0.5 * size) / px;
    float2 gf = floor(g);
    float2 cell = (gf + 0.5) * px / scale;

    float res = step(0.5, warpAt(float2(cell.x, -cell.y)) + bayer4(gf) - 0.5);
    float3 band = lerp(uLatentBack.rgb, uLatentFront.rgb, res);
    col = lerp(col, softLight(col, band), saturate(uLatentBlend.y));
    col = lerp(col, uLatentBg.rgb, saturate(uLatentBlend.z));

    return float4(saturate(col), 1.0);
}
"#;

/// Authentic osu!lazer single-pass pixel shader (`OsuLogo` + `LogoVisualisation` 200x5 additive
/// sunburst + full-stage and in-disc rising hollow `TrianglesV2` + `MenuGlow` + Kiai
/// `MenuSideFlashes` + `ripple` + `impactContainer` + `flashLayer`).
const HLSL_PS_OSU_LAZER: &str = r#"
cbuffer OsuLazerCB : register(b0) {
    float4 uViewport;      // xy = size px, z = min(w, h) px, w = aspect
    float4 uTiming;        // x = time_sec, y = tri_scroll_bg, z = tri_scroll_disc, w = rot_rad
    float4 uDiscGeom;      // xy = center_uv, z = disc_radius_norm, w = has_artwork (1.0 / 0.0)
    float4 uAudio;         // x = vis_alpha, y = kiai_blend, z = bass, w = beat_pulse
    float4 uRings;         // x = ripple_scale, y = ripple_alpha, z = impact_scale, w = impact_alpha
    float4 uAccentFlash;   // xyz = accent_rgb, w = flash_alpha
    float4 uTriAudioLink;  // xyzw = Bass, LowMid, HighMid, Treble AudioLink derivative flux (0..1)
    float4 uTriAlCtrl;     // x = tri_audiolink_enabled (1.0 / 0.0), y = max_band_pulse, zw = unused
    float4 uBars[50];      // 200 radial visualizer amplitudes packed 4 per float4
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

static const float OSU_TAU = 6.28318530718;
static const float OSU_DTHETA = 6.28318530718 / 200.0;
static const float OSU_HALF_CHORD = 0.01570731731; // sin(pi / 200): exact LogoVisualisation.cs:220 half-width

float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float3 hash32(float2 p) {
    float3 p3 = frac(float3(p.xyx) * float3(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, p3.yxz + 33.33);
    return frac((p3.xxy + p3.yzz) * p3.zyx);
}

// Exact signed distance to an upward-pointing equilateral triangle with half-base `r`
// (side = 2*r, height = sqrt(3)*r), in math coordinates where +y points UP.
float sdEquilateralTriangle(float2 p, float r) {
    const float k = 1.73205081;
    p.x = abs(p.x) - r;
    p.y = p.y + r / k;
    if (p.x + k * p.y > 0.0) {
        p = float2(p.x - k * p.y, -k * p.x - p.y) * 0.5;
    }
    p.x -= clamp(p.x, -2.0 * r, 0.0);
    return -length(p) * sign(p.y);
}

float sampleBar(int idx) {
    int m = idx;
    if (m >= 200) {
        m -= 200;
    } else if (m < 0) {
        m += 200;
    }
    uint u = (uint)m;
    float4 v = uBars[u >> 2];
    uint c = u & 3u;
    return (c == 0u) ? v.x : ((c == 1u) ? v.y : ((c == 2u) ? v.z : v.w));
}

// Evaluates a parallax layer of rising equilateral TrianglesV2 inside the circular cookie across a
// 3x3 cell neighborhood so triangles never clip at cell boundaries.
// Returns float4(fillDarkSum, fillLightSum, borderDarkSum, borderLightSum).
float4 evalTriangleLayer(
    float2 worldPx,
    float cellPx,
    float minRFrac,
    float maxRFrac,
    float borderFrac,
    float minBorderPx,
    float density,
    float2 seed
) {
    float2 grid = worldPx / cellPx;
    float2 baseCell = floor(grid);
    float fillSum = 0.0;
    float borderDarkSum = 0.0;
    float borderLightSum = 0.0;
    float fillLightSum = 0.0;

    [loop]
    for (int oy = -1; oy <= 1; oy++) {
        [loop]
        for (int ox = -1; ox <= 1; ox++) {
            float2 cell = baseCell + float2((float)ox, (float)oy);
            float3 rnd = hash32(cell + seed);
            if (rnd.x > density) {
                continue;
            }
            float rSize = hash12(cell + seed + float2(19.7, 43.1));
            float rPol = hash12(cell + seed + float2(71.3, 11.9));
            float2 triCenter = (cell + 0.18 + 0.64 * rnd.yz) * cellPx;
            float halfBase = lerp(minRFrac, maxRFrac, rSize) * cellPx;
            float2 local = worldPx - triCenter;

            // Convert screen +y-down to math +y-up for upward-pointing TrianglesV2.
            float d = sdEquilateralTriangle(float2(local.x, -local.y), halfBase);
            float outer = 1.0 - smoothstep(-0.7, 0.7, d);
            if (outer <= 0.001) {
                continue;
            }

            float borderW = max(halfBase * borderFrac, minBorderPx);
            float inner = 1.0 - smoothstep(-borderW - 0.7, -borderW + 0.7, d);
            float border = saturate(outer - inner);

            float triTop = saturate(0.55 - local.y / max(halfBase * 2.2, 1.0));
            float weight = 0.68 + 0.32 * triTop;

            if (rPol > 0.48) {
                fillLightSum += outer * weight;
                borderLightSum += border * weight;
            } else {
                fillSum += outer * weight;
                borderDarkSum += border * weight;
            }
        }
    }

    return float4(fillSum, fillLightSum, borderDarkSum, borderLightSum);
}

struct StageTriSample {
    float fillSum;
    float borderWarmSum;
    float borderCoolSum;
    float rimGlowSum;
    float3 alEdgeRgb;
    float3 alHaloRgb;
};

float sampleTriBand(int bIdx) {
    return (bIdx == 0) ? uTriAudioLink.x
        : ((bIdx == 1) ? uTriAudioLink.y
            : ((bIdx == 2) ? uTriAudioLink.z : uTriAudioLink.w));
}

float3 triBandHue(int bIdx) {
    // Band 0: rose-crimson, Band 1: electric cyan, Band 2: soft violet, Band 3: warm champagne-white.
    return (bIdx == 0) ? float3(1.0, 0.34, 0.58)
        : ((bIdx == 1) ? float3(0.22, 0.88, 1.0)
            : ((bIdx == 2) ? float3(0.70, 0.46, 1.0) : float3(1.0, 0.88, 0.66)));
}

// Evaluates a full-stage parallax layer of rising hollow TrianglesV2 with optional AudioLink
// per-band edge flare, luminous edge bloom, micro-scale pulse, and hue shift.
StageTriSample evalStageTriangleLayer(
    float2 worldPx,
    float cellPx,
    float minRFrac,
    float maxRFrac,
    float borderFrac,
    float minBorderPx,
    float density,
    float2 seed,
    float3 baseWarmCol,
    float3 baseCoolCol
) {
    float2 grid = worldPx / cellPx;
    float2 baseCell = floor(grid);
    StageTriSample res;
    res.fillSum = 0.0;
    res.borderWarmSum = 0.0;
    res.borderCoolSum = 0.0;
    res.rimGlowSum = 0.0;
    res.alEdgeRgb = float3(0.0, 0.0, 0.0);
    res.alHaloRgb = float3(0.0, 0.0, 0.0);

    bool alEnabled = uTriAlCtrl.x > 0.5;

    [loop]
    for (int oy = -1; oy <= 1; oy++) {
        [loop]
        for (int ox = -1; ox <= 1; ox++) {
            float2 cell = baseCell + float2((float)ox, (float)oy);
            float3 rnd = hash32(cell + seed);
            if (rnd.x > density) {
                continue;
            }
            float rSize = hash12(cell + seed + float2(19.7, 43.1));
            float rPol = hash12(cell + seed + float2(71.3, 11.9));
            float2 triCenter = (cell + 0.18 + 0.64 * rnd.yz) * cellPx;
            float halfBase = lerp(minRFrac, maxRFrac, rSize) * cellPx;

            float bandFlux = 0.0;
            float3 bandCol = float3(1.0, 1.0, 1.0);
            if (alEnabled) {
                float3 h = hash32(cell + seed + float2(37.1, 91.7));
                int bIdx = (int)floor(h.z * 3.999);
                bandFlux = saturate(sampleTriBand(bIdx));
                bandCol = triBandHue(bIdx);
                halfBase *= (1.0 + 0.08 * bandFlux);
            }

            float2 local = worldPx - triCenter;

            float d = sdEquilateralTriangle(float2(local.x, -local.y), halfBase);
            float borderW = max(halfBase * borderFrac, minBorderPx);
            float glowReach = borderW * (alEnabled ? (3.0 + 2.2 * bandFlux) : 3.0) + 4.0;
            if (d > glowReach) {
                continue;
            }

            float outer = 1.0 - smoothstep(-0.7, 0.7, d);
            float inner = 1.0 - smoothstep(-borderW - 0.7, -borderW + 0.7, d);
            float border = saturate(outer - inner);

            float triTop = saturate(0.55 - local.y / max(halfBase * 2.2, 1.0));
            float weight = 0.68 + 0.32 * triTop;

            float edgeDist = abs(d + borderW * 0.5);
            float rimGlow = exp(-edgeDist / max(borderW * 1.9, 3.0))
                * (1.0 - smoothstep(borderW * 0.5, glowReach, d))
                * weight;

            res.fillSum += outer * weight;
            res.rimGlowSum += rimGlow;

            if (alEnabled && bandFlux > 0.001) {
                float edgeBoost = 1.0 + 2.4 * bandFlux;
                float haloBoost = bandFlux * 0.42;
                float hueShift = smoothstep(0.05, 0.85, bandFlux) * 0.88;
                float3 baseEdgeCol = (rPol > 0.48) ? baseCoolCol : baseWarmCol;
                float3 triCol = lerp(baseEdgeCol, bandCol, hueShift);
                float alHalo = exp(-edgeDist / max(borderW * 2.1, 3.2))
                    * (1.0 - smoothstep(borderW * 0.5, glowReach, d))
                    * weight;
                res.alEdgeRgb += triCol * (border * weight * edgeBoost);
                res.alHaloRgb += bandCol * (alHalo * haloBoost);
            } else if (rPol > 0.48) {
                res.borderCoolSum += border * weight;
            } else {
                res.borderWarmSum += border * weight;
            }
        }
    }

    return res;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float minDim = max(uViewport.z, 1.0);
    float2 pos = i.pos.xy;
    float2 uv = pos / size;

    float scrollBg = uTiming.y;
    float scrollDisc = uTiming.z;
    float rotRad = uTiming.w;

    float2 centerPx = uDiscGeom.xy * size;
    float discR = max(uDiscGeom.z * minDim, 16.0);
    float hasArtwork = uDiscGeom.w;

    float visAlpha = saturate(uAudio.x);
    float kiai = saturate(uAudio.y);
    float bass = saturate(uAudio.z);
    float beat = saturate(uAudio.w);

    float rippleScale = max(uRings.x, 0.5);
    float rippleAlpha = saturate(uRings.y);
    float impactScale = max(uRings.z, 0.5);
    float impactAlpha = saturate(uRings.w);

    float3 accent = saturate(uAccentFlash.rgb);
    float flashAlpha = saturate(uAccentFlash.w);

    float2 dPx = pos - centerPx;
    float rPx = length(dPx);
    float rNorm = rPx / discR;

    // ------------------------------------------------------------------------
    // 1. Deep osu!lazer Menu Backdrop + Radiant MenuGlow + Kiai MenuSideFlashes
    // ------------------------------------------------------------------------
    // Verse (kiai = 0): calm deep obsidian-indigo (#0A0B14 -> #06070C).
    // Chorus / Kiai (kiai -> 1): deeper plum-indigo ground so MenuGlow and MenuSideFlashes pop.
    float3 verseCenterBg = float3(0.0392, 0.0431, 0.0784);
    float3 verseCornerBg = float3(0.0235, 0.0275, 0.0471);
    float3 kiaiCenterBg = float3(0.0540, 0.0300, 0.0820) + accent * 0.032;
    float3 kiaiCornerBg = float3(0.0240, 0.0180, 0.0480) + accent * 0.008;
    float3 centerBg = lerp(verseCenterBg, kiaiCenterBg, kiai);
    float3 cornerBg = lerp(verseCornerBg, kiaiCornerBg, kiai);
    float vig = length((pos - centerPx) / max(size * 0.62, float2(1.0, 1.0)));
    float3 col = lerp(centerBg, cornerBg, smoothstep(0.0, 1.18, vig));

    // Subtle cool ambient center halo in Verse; warm MenuGlow rose-magenta / accent aura
    // blossoming behind the disc out to ~discR * 1.9 during Chorus / Kiai Time.
    float3 coolAura = lerp(float3(0.30, 0.38, 0.86), accent.brg * 0.55 + 0.14, 0.22);
    float verseCool = exp(-rNorm * rNorm * 0.36) * (0.068 + 0.024 * bass) * (1.0 - 0.35 * kiai);
    float3 warmMenuGlow = lerp(accent, float3(1.0, 0.26, 0.62), 0.46);
    float kiaiMenuGlow = exp(-rNorm * rNorm * 0.44)
        * (0.028 + 0.032 * bass + kiai * (0.240 + 0.095 * beat + 0.065 * bass));
    float midDist = max(rNorm - 0.94, 0.0) / 0.78;
    float midBlossom = exp(-(midDist * midDist)) * kiai * (0.115 + 0.080 * beat);
    float coreBloom = exp(-max(rNorm - 0.98, 0.0) * 4.6) * (0.065 + 0.085 * kiai + 0.065 * beat);
    col += coolAura * verseCool;
    col += warmMenuGlow * (kiaiMenuGlow + midBlossom);
    col += lerp(accent, float3(1.0, 0.86, 0.94), 0.44) * coreBloom;

    // Authentic osu!lazer MenuSideFlashes: silky luminous pink/rose/accent light curtains
    // blooming along the left and right screen edges during Kiai Time, pulsing with beat_pulse.
    if (kiai > 0.001) {
        float edgeDist = min(uv.x, 1.0 - uv.x);
        float sideWide = 1.0 - smoothstep(0.0, 0.30, edgeDist);
        float sideCore = 1.0 - smoothstep(0.0, 0.16, edgeDist);
        float sideRim = 1.0 - smoothstep(0.0, 0.085, edgeDist);
        float vertCurtain = 0.62 + 0.38 * (1.0 - smoothstep(0.0, 0.56, abs(uv.y - 0.5)));
        float sidePulse = kiai * (0.46 + 0.54 * beat);

        float3 sideRose = lerp(accent, float3(1.0, 0.30, 0.65), 0.48);
        float3 sideBright = lerp(accent, float3(1.0, 0.78, 0.90), 0.45);
        float3 sideWash = sideRose * (sideWide * sideWide * 0.22 + sideCore * sideCore * 0.34)
            + sideBright * (sideRim * sideRim * 0.16);
        col += sideWash * vertCurtain * sidePulse;
    }

    // ------------------------------------------------------------------------
    // 2. Full-Stage Rising TrianglesV2 Parallax Layer (Hollow + Subtle Depth)
    // ------------------------------------------------------------------------
    float stageV = uv.y;
    float3 verseTriTop = lerp(float3(0.42, 0.46, 0.78), accent, 0.28);
    float3 verseTriBot = float3(0.20, 0.22, 0.44);
    float3 kiaiTriTop = lerp(accent, float3(1.0, 0.72, 0.88), 0.38);
    float3 kiaiTriBot = lerp(accent * 0.62, float3(0.42, 0.30, 0.76), 0.42);
    float3 stageTriCol = lerp(
        lerp(verseTriTop, verseTriBot, stageV),
        lerp(kiaiTriTop, kiaiTriBot, stageV),
        kiai
    );

    float3 verseHollow = lerp(float3(0.56, 0.62, 0.92), lerp(accent, float3(0.92, 0.86, 0.98), 0.45), 0.32);
    float3 kiaiWarmBorder = lerp(accent, float3(1.0, 0.78, 0.90), 0.46);
    float3 kiaiCoolBorder = lerp(float3(0.74, 0.88, 1.0), float3(1.0, 0.88, 0.96), 0.42);
    float3 borderWarmCol = lerp(verseHollow, kiaiWarmBorder, kiai);
    float3 borderCoolCol = lerp(verseHollow * 0.92, kiaiCoolBorder, kiai);
    float3 kiaiRimTint = lerp(accent, float3(0.82, 0.76, 1.0), 0.38);

    float stageDepth = 0.56 + 0.46 * exp(-rNorm * 0.52);
    float borderLift = lerp(0.86, 1.88, kiai) * (1.0 + 0.20 * kiai * beat);
    float rimLift = kiai * (0.14 + 0.10 * beat);

    // Stage Layer 0 (Far / Large geometric depth + crisp hollow borders).
    float2 stageP0 = float2(pos.x, pos.y + scrollBg * minDim * 0.24);
    StageTriSample st0 = evalStageTriangleLayer(
        stageP0,
        minDim * 0.275,
        0.24,
        0.56,
        0.048,
        1.65,
        0.58,
        float2(11.3, 27.9),
        borderWarmCol,
        borderCoolCol
    );
    col += stageTriCol * (saturate(st0.fillSum) * lerp(0.024, 0.046, kiai) * stageDepth);
    col += borderWarmCol * (saturate(st0.borderWarmSum) * 0.088 * stageDepth * borderLift);
    col += borderCoolCol * (saturate(st0.borderCoolSum) * 0.095 * stageDepth * borderLift);
    col += min(st0.alEdgeRgb, float3(3.8, 3.8, 3.8)) * (0.092 * stageDepth * borderLift);
    col += min(st0.alHaloRgb, float3(1.5, 1.5, 1.5)) * (0.34 * stageDepth);
    col += kiaiRimTint * (saturate(st0.rimGlowSum) * 0.55 * stageDepth * rimLift);

    // Stage Layer 1 (Near / Medium-small razor-sharp hollow TriangleBorder).
    float2 stageP1 = float2(pos.x, pos.y + scrollBg * minDim * 0.44);
    float3 st1WarmCol = lerp(borderWarmCol, float3(1.0, 0.90, 0.96), 0.24 * kiai);
    float3 st1CoolCol = lerp(borderCoolCol, float3(0.92, 0.96, 1.0), 0.24 * kiai);
    StageTriSample st1 = evalStageTriangleLayer(
        stageP1,
        minDim * 0.155,
        0.22,
        0.50,
        0.062,
        1.45,
        0.56,
        float2(63.1, 41.7),
        st1WarmCol,
        st1CoolCol
    );
    col += stageTriCol * (saturate(st1.fillSum) * lerp(0.015, 0.030, kiai) * stageDepth);
    col += st1WarmCol * (saturate(st1.borderWarmSum) * 0.125 * stageDepth * borderLift);
    col += st1CoolCol * (saturate(st1.borderCoolSum) * 0.132 * stageDepth * borderLift);
    col += min(st1.alEdgeRgb, float3(3.8, 3.8, 3.8)) * (0.128 * stageDepth * borderLift);
    col += min(st1.alHaloRgb, float3(1.5, 1.5, 1.5)) * (0.42 * stageDepth);
    col += lerp(kiaiRimTint, float3(1.0, 0.72, 0.92), 0.45) * (saturate(st1.rimGlowSum) * 0.68 * stageDepth * rimLift);

    // ------------------------------------------------------------------------
    // 3. Expanding Additive `ripple` Ghost Ring (OsuLogo.cs:140, 326)
    // ------------------------------------------------------------------------
    if (rippleAlpha > 0.001) {
        float rippleR = discR * rippleScale;
        float rd = abs(rPx - rippleR);
        float rc = rd / max(discR * 0.017, 2.2);
        float rh = rd / max(discR * 0.050, 5.5);
        float ripCore = exp(-(rc * rc)) * 0.62;
        float ripHalo = exp(-(rh * rh)) * 0.22;
        float3 ripCol = lerp(
            lerp(float3(0.75, 0.82, 1.0), accent, 0.35 + 0.45 * kiai),
            float3(1.0, 1.0, 1.0),
            0.64
        );
        col += ripCol * (ripCore + ripHalo) * rippleAlpha;
    }

    // ------------------------------------------------------------------------
    // 4. True GPU Additive LogoVisualisation (200 bars x 5 overlapping rounds)
    // ------------------------------------------------------------------------
    if (rPx >= discR * 0.95) {
        float theta = atan2(dPx.y, dPx.x) - rotRad;
        float ang01 = frac(theta / OSU_TAU);
        int centerSlot = (int)floor(ang01 * 200.0 + 0.5);
        if (centerSlot >= 200) {
            centerSlot -= 200;
        }

        // Exact LogoVisualisation.cs:220 constant-width bars touching edge-to-edge right at discR:
        // halfW = discR * sin(pi / 200). Adjacent widthMasks sum to 1.0 at rPx == discR (zero
        // picket-fence gaps), then naturally fan out into crisp radial beams further outward.
        float halfW = max(discR * OSU_HALF_CHORD, 0.75);
        float barStartR = discR * 0.96;
        float barMaxLenPx = minDim * 0.169;
        float visCore = 0.0;

        [unroll]
        for (int sOff = -1; sOff <= 1; sOff++) {
            int slot = centerSlot + sOff;
            if (slot < 0) {
                slot += 200;
            } else if (slot >= 200) {
                slot -= 200;
            }

            float rayAng = (float)slot * OSU_DTHETA + rotRad;
            float2 rayDir = float2(cos(rayAng), sin(rayAng));
            float2 rayTan = float2(-rayDir.y, rayDir.x);

            float projR = dot(dPx, rayDir);
            float perp = abs(dot(dPx, rayTan));
            float widthMask = 1.0 - smoothstep(halfW - 0.50, halfW + 0.50, perp);

            if (projR > barStartR - 1.0 && widthMask > 0.001) {
                float innerEdge = smoothstep(barStartR - 0.50, barStartR + 0.50, projR);
                float along = projR - discR;

                [unroll]
                for (int roundIdx = 0; roundIdx < 5; roundIdx++) {
                    // Round j places bar i at (i + j * 40) % 200; summing j = 0..4 visits
                    // {slot, slot + 40, slot + 80, slot + 120, slot + 160} mod 200.
                    int binIdx = slot + roundIdx * 40;
                    if (binIdx >= 200) {
                        binIdx -= 200;
                    }
                    float amp = sampleBar(binIdx);
                    if (amp > 0.002) {
                        float barLen = amp * barMaxLenPx;
                        float tipMask = 1.0 - smoothstep(barLen - 0.65, barLen + 0.65, along);
                        // LogoVisualisation.cs:77,172: Color4.White.Opacity(0.2f) with additive
                        // blending, modulated by OsuLogo's visAlpha (0.50 Verse, 0.85..0.90 Kiai).
                        visCore += (widthMask * innerEdge * tipMask) * (0.20 * visAlpha);
                    }
                }
            }
        }

        col += float3(1.0, 1.0, 1.0) * visCore;
    }

    // ------------------------------------------------------------------------
    // 5. Center Circular Cookie (OsuLogo.cs:172-213) + Crisp Pure-White Rim
    // ------------------------------------------------------------------------
    // Tiny pure-white rim corona right outside discR so the white ring separates cleanly.
    float outerRimDist = max(rPx - discR, 0.0);
    float outerDropBloom = exp(-outerRimDist / max(discR * 0.036, 4.0)) * (0.12 + 0.06 * beat);
    col += float3(1.0, 1.0, 1.0) * outerDropBloom;

    float ringThick = max(discR * 0.064, 4.0);
    float innerR = discR - ringThick;
    float cookieMask = 1.0 - smoothstep(discR - 0.75, discR + 0.75, rPx);
    float innerMask = 1.0 - smoothstep(innerR - 0.75, innerR + 0.75, rPx);
    float ringMask = saturate(cookieMask - innerMask);

    if (innerMask > 0.001) {
        float discV = saturate((dPx.y / max(innerR, 1.0)) * 0.5 + 0.5);

        // Multi-scale rising TrianglesV2 inside the circular cookie.
        float2 dTriP0 = float2(dPx.x, dPx.y + scrollDisc * discR * 0.52);
        float4 dt0 = evalTriangleLayer(
            dTriP0,
            discR * 0.64,
            0.26,
            0.54,
            0.082,
            2.2,
            0.68,
            float2(31.7, 17.3)
        );

        float2 dTriP1 = float2(dPx.x, dPx.y + scrollDisc * discR * 0.86);
        float4 dt1 = evalTriangleLayer(
            dTriP1,
            discR * 0.43,
            0.24,
            0.50,
            0.092,
            1.9,
            0.66,
            float2(83.9, 59.1)
        );

        float2 dTriP2 = float2(dPx.x, dPx.y + scrollDisc * discR * 1.28);
        float4 dt2 = evalTriangleLayer(
            dTriP2,
            discR * 0.27,
            0.22,
            0.46,
            0.100,
            1.5,
            0.56,
            float2(127.4, 91.2)
        );

        float3 discCol;
        if (hasArtwork < 0.5) {
            // Iconic osu!lazer pink vertical gradient: #ff66ab (top) -> #cc5289 (bottom).
            float3 pinkTop = float3(1.0, 0.4000, 0.6706);
            float3 pinkBot = float3(0.8000, 0.3216, 0.5373);
            discCol = lerp(pinkTop, pinkBot, discV);

            // Soft magenta geometric triangles behind hollow borders (authentic osu! depth).
            float3 triDeep = lerp(float3(0.92, 0.29, 0.58), float3(0.7137, 0.2039, 0.4353), discV);
            float3 triBright = lerp(float3(1.0, 0.56, 0.78), float3(0.95, 0.40, 0.67), discV);
            discCol = lerp(discCol, triDeep, saturate(dt0.x * 0.28 + dt1.x * 0.10));
            discCol = lerp(discCol, triBright, saturate(dt0.y * 0.22 + dt1.y * 0.08));

            // Razor-crisp hollow TrianglesV2 (`#ff78b8 -> #b6346f` vertical gradient across 3 scales).
            float3 hollowDeep = lerp(float3(0.90, 0.28, 0.57), float3(0.7137, 0.2039, 0.4353), discV);
            float3 hollowLight = lerp(float3(1.0, 0.68, 0.85), float3(1.0, 0.4706, 0.7216), discV);
            float3 hollowSpark = lerp(float3(1.0, 0.80, 0.91), float3(1.0, 0.54, 0.76), discV);

            discCol = lerp(discCol, hollowDeep, saturate(dt0.z * 0.52 + dt1.z * 0.56));
            discCol = lerp(discCol, hollowLight, saturate(dt0.w * 0.54 + dt1.w * 0.58));
            discCol = lerp(discCol, hollowSpark, saturate((dt2.z + dt2.w) * (0.42 + 0.16 * kiai)));

            // Subtle upper-left specular rim sheen + gentle inner edge grounding under white rim.
            float2 nDisc = dPx / max(innerR, 1.0);
            float topLit = saturate(dot(-nDisc, normalize(float2(0.45, 0.89))));
            float edgeCurve = smoothstep(0.62, 0.98, length(nDisc));
            discCol += float3(1.0, 0.93, 0.97) * (pow(max(topLit, 1e-6), 2.2) * 0.055 + topLit * edgeCurve * 0.085);
            float innerShadow = smoothstep(innerR - discR * 0.045, innerR, rPx);
            discCol *= (1.0 - innerShadow * 0.06);
        } else {
            // Prepared dark accent-tinted disc interior with subtle hollow triangle shimmer for
            // seamless circular album artwork compositing in D2D.
            float3 artTop = float3(0.065, 0.072, 0.115) + accent * 0.10;
            float3 artBot = float3(0.035, 0.040, 0.070) + accent * 0.05;
            discCol = lerp(artTop, artBot, discV);
            float hollowArt = saturate(dt1.z + dt1.w + (dt2.z + dt2.w) * 0.75);
            discCol += lerp(accent, float3(1.0, 1.0, 1.0), 0.55) * (hollowArt * (0.14 + 0.06 * kiai));
        }

        // Pure-white additive beat flash inside disc (OsuLogo.cs:205).
        discCol += float3(1.0, 1.0, 1.0) * flashAlpha;
        col = lerp(col, discCol, innerMask);
    }

    // Crisp pure-white osu! outer ring (`thickness = disc_r * 0.064`).
    col = lerp(col, float3(1.0, 1.0, 1.0), ringMask);

    // ------------------------------------------------------------------------
    // 6. Crisp Pure-White `impactContainer` Shock Ring (OsuLogo.cs:221, 429)
    // ------------------------------------------------------------------------
    if (impactAlpha > 0.001) {
        float impactR = discR * impactScale;
        float impactHalfW = clamp(discR * lerp(0.011, 0.014, kiai), 2.0, 3.8);
        float impactD = abs(rPx - impactR) - impactHalfW;
        float impactCore = 1.0 - smoothstep(-0.75, 0.75, impactD);
        float impactHalo = exp(-max(impactD, 0.0) / lerp(4.0, 6.0, kiai)) * lerp(0.22, 0.36, kiai);
        float3 impactHaloCol = lerp(
            float3(1.0, 1.0, 1.0),
            lerp(accent, float3(1.0, 0.80, 0.92), 0.52),
            0.46 * kiai
        );
        col += float3(1.0, 1.0, 1.0) * (impactCore * lerp(0.94, 1.12, kiai)) * impactAlpha;
        col += impactHaloCol * impactHalo * impactAlpha;
    }

    // Subtle anti-banding dither (skipped on pure-white rim).
    col += (hash12(pos * 1.31 + float2(0.7, 3.3)) - 0.5) * (1.0 / 255.0) * (1.0 - ringMask);
    return float4(saturate(col), 1.0);
}
"#;

// ============================================================================
// Constant Buffer (strictly 16-byte aligned, 30 x float4 = 480 bytes)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
struct VizBackdropCB {
    viewport: [f32; 4],
    time_audio: [f32; 4],
    audio_grain: [f32; 4],
    latent_mesh: [f32; 4],
    latent_blend: [f32; 4],
    pointer: [f32; 4],
    pointer_pull: [f32; 4],
    palette: [[f32; 4]; 6],
    latent_bg: [f32; 4],
    latent_back: [f32; 4],
    latent_front: [f32; 4],
    drops: [[f32; 4]; 8],
    leaves: [[f32; 4]; 6],
}

/// Strictly 16-byte aligned constant buffer for `HLSL_PS_OSU_LAZER` (58 x float4 = 928 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct OsuLazerCB {
    viewport: [f32; 4],
    timing: [f32; 4],
    disc_geom: [f32; 4],
    audio: [f32; 4],
    rings: [f32; 4],
    accent_flash: [f32; 4],
    u_tri_audiolink: [f32; 4],
    u_tri_al_ctrl: [f32; 4],
    bars: [[f32; 4]; 50],
}

// ============================================================================
// Shader Prewarm Descriptors (Backed by crate::viz_shader_cache)
// ============================================================================

const VS_CACHE_KEY: &str = "viz_backdrop_vs";
const PS_SILK_CACHE_KEY: &str = "viz_silk";
const PS_POOL_CACHE_KEY: &str = "viz_pool";
const PS_LATENT_CACHE_KEY: &str = "viz_latent";
const PS_OSU_LAZER_CACHE_KEY: &str = "viz_osu_lazer";

static PS_SILK_SRC: OnceLock<String> = OnceLock::new();
static PS_POOL_SRC: OnceLock<String> = OnceLock::new();
static PS_LATENT_SRC: OnceLock<String> = OnceLock::new();

fn silk_ps_source() -> &'static str {
    PS_SILK_SRC
        .get_or_init(|| format!("{HLSL_CB_DECLARATION}\n{HLSL_PS_CLOUDY_SILK_BODY}"))
        .as_str()
}

fn pool_ps_source() -> &'static str {
    PS_POOL_SRC
        .get_or_init(|| format!("{HLSL_CB_DECLARATION}\n{HLSL_PS_CLOUDY_POOL_BODY}"))
        .as_str()
}

fn latent_ps_source() -> &'static str {
    PS_LATENT_SRC
        .get_or_init(|| format!("{HLSL_CB_DECLARATION}\n{HLSL_PS_FOLIA_LATENT_BODY}"))
        .as_str()
}

/// Returns the fullscreen vertex shader and all four pixel shaders so background prewarm threads
/// can populate the RAM and disk DXBC cache before the user opens a visualizer mode.
pub fn prewarm_jobs() -> Vec<PrewarmShaderJob> {
    prewarm_jobs_for_profile(ShaderProfile::Sm40)
}

/// Returns all `VizShadersGpu` prewarm descriptors compiled for `profile`.
pub fn prewarm_jobs_for_profile(profile: ShaderProfile) -> Vec<PrewarmShaderJob> {
    vec![
        (
            VS_CACHE_KEY,
            HLSL_VS_FULLSCREEN.to_string(),
            b"viz_vs.hlsl\0",
            profile.vs_target_nul(),
        ),
        (
            PS_SILK_CACHE_KEY,
            silk_ps_source().to_string(),
            b"cloudy_silk.hlsl\0",
            profile.ps_target_nul(),
        ),
        (
            PS_POOL_CACHE_KEY,
            pool_ps_source().to_string(),
            b"cloudy_pool.hlsl\0",
            profile.ps_target_nul(),
        ),
        (
            PS_LATENT_CACHE_KEY,
            latent_ps_source().to_string(),
            b"folia_latent.hlsl\0",
            profile.ps_target_nul(),
        ),
        (
            PS_OSU_LAZER_CACHE_KEY,
            HLSL_PS_OSU_LAZER.to_string(),
            b"osu_lazer.hlsl\0",
            profile.ps_target_nul(),
        ),
    ]
}

// ============================================================================
// Reusable DXGI/D2D Render Surface
// ============================================================================

struct RenderSurface {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    d2d_bmp: ID2D1Bitmap1,
    width: u32,
    height: u32,
}

impl RenderSurface {
    fn create(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = width.clamp(64, 1920);
        let h = height.clamp(64, 1080);
        let format = pick_render_surface_format(device)?;
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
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
                .map_err(|e| {
                    format!(
                        "CreateTexture2D viz backdrop ({w}x{h}, {format:?}) hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let tex = tex_opt.ok_or_else(|| "viz backdrop texture null".to_string())?;

            let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                .map_err(|e| {
                    format!(
                        "CreateRenderTargetView viz backdrop hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let rtv = rtv_opt.ok_or_else(|| "viz backdrop rtv null".to_string())?;

            let surface: IDXGISurface = tex.cast().map_err(|e| {
                format!(
                    "viz backdrop IDXGISurface cast hr=0x{:08X}: {e}",
                    e.code().0 as u32
                )
            })?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let d2d_bmp = dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| {
                    format!(
                        "CreateBitmapFromDxgiSurface viz backdrop hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;

            Ok(Self {
                _tex: tex,
                rtv,
                d2d_bmp,
                width: w,
                height: h,
            })
        }
    }
}

fn resolve_target_size(width_px: u32, height_px: u32, preset: CloudyBackdropPreset) -> (u32, u32) {
    let w = width_px.max(1) as f32;
    let h = height_px.max(1) as f32;
    let (max_w, max_h) = match preset {
        CloudyBackdropPreset::Silk | CloudyBackdropPreset::Pool => (1280.0_f32, 720.0_f32),
        CloudyBackdropPreset::Latent => (1920.0_f32, 1080.0_f32),
    };
    let scale = (max_w / w).min(max_h / h).min(1.0);
    let tw = ((w * scale).round() as u32).clamp(64, 1920);
    let th = ((h * scale).round() as u32).clamp(64, 1080);
    (tw, th)
}

fn resolve_osu_lazer_target_size(width_px: u32, height_px: u32) -> (u32, u32) {
    let w = width_px.max(1) as f32;
    let h = height_px.max(1) as f32;
    let scale = (1440.0_f32 / w).min(900.0_f32 / h).min(1.0);
    let tw = ((w * scale).round() as u32).clamp(64, 1440);
    let th = ((h * scale).round() as u32).clamp(64, 900);
    (tw, th)
}

// ============================================================================
// VizShadersGpu Engine
// ============================================================================

/// Native Direct3D 11 HLSL renderer for Cloudy Silk, Cloudy Summer Pool, Folia Latent, and
/// osu!lazer visualizers with feature-level profile selection (`4_0` / `5_0` + fallback),
/// lazy per-shader DXBC compilation, and isolated D3D11/Direct2D state protection.
pub struct VizShadersGpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    isolation: D3D11ContextIsolation,
    profile: ShaderProfile,

    vs_quad: ID3D11VertexShader,
    ps_silk: Option<ID3D11PixelShader>,
    ps_pool: Option<ID3D11PixelShader>,
    ps_latent: Option<ID3D11PixelShader>,
    ps_osu_lazer: Option<ID3D11PixelShader>,
    ps_silk_failed: bool,
    ps_pool_failed: bool,
    ps_latent_failed: bool,
    ps_osu_lazer_failed: bool,
    device_lost: bool,

    cb_viz: ID3D11Buffer,
    cb_osu_lazer: ID3D11Buffer,
    blend_replace: ID3D11BlendState,
    raster_scissor: ID3D11RasterizerState,

    surface: Option<RenderSurface>,
}

/// Non-blocking draw outcome returned by [`VizShadersGpu::render_nonblocking`] and
/// [`VizShadersGpu::render_osu_lazer_nonblocking`].
#[derive(Clone, Debug)]
pub enum VizShaderRenderStatus {
    Ready(ID2D1Bitmap1),
    Compiling,
    Failed,
}

impl VizShadersGpu {
    /// Non-blocking lookup/enqueue for the tiny visualizer fullscreen vertex shader (`Sm40`).
    pub fn try_get_vs_bytecode_nonblocking() -> ShaderCacheStatus {
        Self::try_get_vs_bytecode_nonblocking_for_profile(ShaderProfile::Sm40)
    }

    /// Non-blocking lookup/enqueue for the visualizer fullscreen vertex shader for `profile`.
    pub fn try_get_vs_bytecode_nonblocking_for_profile(
        profile: ShaderProfile,
    ) -> ShaderCacheStatus {
        let key = profile.scoped_cache_key(VS_CACHE_KEY);
        try_get_or_compile_hlsl_async(
            &key,
            HLSL_VS_FULLSCREEN,
            b"viz_vs.hlsl\0",
            profile.vs_target_nul(),
        )
    }

    /// Pre-enqueues background compilation of a Cloudy/Folia backdrop pixel shader (`Sm40`).
    pub fn enqueue_backdrop_ps_nonblocking(preset: CloudyBackdropPreset) {
        Self::enqueue_backdrop_ps_nonblocking_for_profile(preset, ShaderProfile::Sm40);
    }

    /// Pre-enqueues background compilation of a Cloudy/Folia backdrop pixel shader for `profile`.
    pub fn enqueue_backdrop_ps_nonblocking_for_profile(
        preset: CloudyBackdropPreset,
        profile: ShaderProfile,
    ) {
        let (cache_key, source, name_nul): (&str, &str, &[u8]) = match preset {
            CloudyBackdropPreset::Silk => {
                (PS_SILK_CACHE_KEY, silk_ps_source(), b"cloudy_silk.hlsl\0")
            }
            CloudyBackdropPreset::Pool => {
                (PS_POOL_CACHE_KEY, pool_ps_source(), b"cloudy_pool.hlsl\0")
            }
            CloudyBackdropPreset::Latent => (
                PS_LATENT_CACHE_KEY,
                latent_ps_source(),
                b"folia_latent.hlsl\0",
            ),
        };
        let key = profile.scoped_cache_key(cache_key);
        let _ = try_get_or_compile_hlsl_async(&key, source, name_nul, profile.ps_target_nul());
    }

    /// Pre-enqueues background compilation of the osu!lazer pixel shader (`Sm40`).
    pub fn enqueue_osu_lazer_ps_nonblocking() {
        Self::enqueue_osu_lazer_ps_nonblocking_for_profile(ShaderProfile::Sm40);
    }

    /// Pre-enqueues background compilation of the osu!lazer pixel shader for `profile`.
    pub fn enqueue_osu_lazer_ps_nonblocking_for_profile(profile: ShaderProfile) {
        let key = profile.scoped_cache_key(PS_OSU_LAZER_CACHE_KEY);
        let _ = try_get_or_compile_hlsl_async(
            &key,
            HLSL_PS_OSU_LAZER,
            b"osu_lazer.hlsl\0",
            profile.ps_target_nul(),
        );
    }

    /// Initializes lightweight D3D11 pipeline state with feature-level shader profile selection
    /// (`Sm40` on FL `< 11_0`, `Sm50` on `11_0+` with `Sm40` fallback). Pixel shaders compile lazily.
    pub fn new(device: &ID3D11Device, dc: &ID2D1DeviceContext) -> Result<Self, String> {
        let fl = unsafe { device.GetFeatureLevel() };
        if !ShaderProfile::supports_sm4(fl) {
            return Err(format!(
                "D3D11 feature level 0x{:X} is below 10_0; VizShadersGpu requires SM 4.0+",
                fl.0
            ));
        }
        let primary = ShaderProfile::for_feature_level(fl);
        let key = primary.scoped_cache_key(VS_CACHE_KEY);
        match get_or_compile_hlsl(&key, HLSL_VS_FULLSCREEN, b"viz_vs.hlsl\0", primary.vs_target_nul())
        {
            Ok(vs_bc) => match Self::new_with_vs_bytecode_and_profile(device, dc, &vs_bc, primary) {
                Ok(gpu) => Ok(gpu),
                Err(primary_err) => {
                    if let Some(fb) = primary.fallback_profile() {
                        crate::logger::warn(
                            "viz_gpu",
                            &format!(
                                "VizShadersGpu init with {primary:?} failed ({primary_err}); retrying with {fb:?}"
                            ),
                        );
                        let fb_key = fb.scoped_cache_key(VS_CACHE_KEY);
                        let fb_bc = get_or_compile_hlsl(
                            &fb_key,
                            HLSL_VS_FULLSCREEN,
                            b"viz_vs.hlsl\0",
                            fb.vs_target_nul(),
                        )?;
                        Self::new_with_vs_bytecode_and_profile(device, dc, &fb_bc, fb)
                    } else {
                        Err(primary_err)
                    }
                }
            },
            Err(primary_err) => {
                if let Some(fb) = primary.fallback_profile() {
                    let fb_key = fb.scoped_cache_key(VS_CACHE_KEY);
                    let fb_bc = get_or_compile_hlsl(
                        &fb_key,
                        HLSL_VS_FULLSCREEN,
                        b"viz_vs.hlsl\0",
                        fb.vs_target_nul(),
                    )?;
                    Self::new_with_vs_bytecode_and_profile(device, dc, &fb_bc, fb)
                } else {
                    Err(primary_err)
                }
            }
        }
    }

    /// Creates [`VizShadersGpu`] from pre-resolved VS DXBC bytecode (`Sm40` profile).
    pub fn new_with_vs_bytecode(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        vs_bc: &[u8],
    ) -> Result<Self, String> {
        Self::new_with_vs_bytecode_and_profile(device, dc, vs_bc, ShaderProfile::Sm40)
    }

    /// Creates [`VizShadersGpu`] from pre-resolved VS DXBC bytecode for `profile`.
    pub fn new_with_vs_bytecode_and_profile(
        device: &ID3D11Device,
        _dc: &ID2D1DeviceContext,
        vs_bc: &[u8],
        profile: ShaderProfile,
    ) -> Result<Self, String> {
        check_device_removed(device, "viz_gpu")?;
        let fl = unsafe { device.GetFeatureLevel() };
        if !ShaderProfile::supports_sm4(fl) {
            return Err(format!(
                "D3D11 feature level 0x{:X} is below 10_0; VizShadersGpu requires SM 4.0+",
                fl.0
            ));
        }

        unsafe {
            let ctx = device
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext hr=0x{:08X}: {e}", e.code().0 as u32))?;
            let isolation = D3D11ContextIsolation::new(device, &ctx, "viz_gpu");

            let mut vs_opt: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(vs_bc, None, Some(&mut vs_opt))
                .map_err(|e| {
                    format!(
                        "CreateVertexShader ({profile:?}) hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let vs_quad = vs_opt.ok_or_else(|| "vs_quad null".to_string())?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: ((std::mem::size_of::<VizBackdropCB>() as u32) + 15) & !15,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb_opt: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cb_opt))
                .map_err(|e| format!("CreateBuffer cb_viz hr=0x{:08X}: {e}", e.code().0 as u32))?;
            let cb_viz = cb_opt.ok_or_else(|| "cb_viz null".to_string())?;

            let cb_osu_desc = D3D11_BUFFER_DESC {
                ByteWidth: ((std::mem::size_of::<OsuLazerCB>() as u32) + 15) & !15,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb_osu_opt: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_osu_desc, None, Some(&mut cb_osu_opt))
                .map_err(|e| {
                    format!(
                        "CreateBuffer cb_osu_lazer hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let cb_osu_lazer = cb_osu_opt.ok_or_else(|| "cb_osu_lazer null".to_string())?;

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: false.into(),
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            let mut blend_opt: Option<ID3D11BlendState> = None;
            device
                .CreateBlendState(&blend_desc, Some(&mut blend_opt))
                .map_err(|e| format!("CreateBlendState hr=0x{:08X}: {e}", e.code().0 as u32))?;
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
                .map_err(|e| {
                    format!(
                        "CreateRasterizerState hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let raster_scissor = rast_opt.ok_or_else(|| "raster_scissor null".to_string())?;

            {
                let _guard = isolation.enter(&ctx);
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.IASetInputLayout(None);
                ctx.VSSetShader(&vs_quad, None);
                ctx.RSSetState(&raster_scissor);
                ctx.OMSetBlendState(&blend_replace, None, 0xFFFF_FFFF);
            }

            Ok(Self {
                device: device.clone(),
                ctx,
                isolation,
                profile,
                vs_quad,
                ps_silk: None,
                ps_pool: None,
                ps_latent: None,
                ps_osu_lazer: None,
                ps_silk_failed: false,
                ps_pool_failed: false,
                ps_latent_failed: false,
                ps_osu_lazer_failed: false,
                device_lost: false,
                cb_viz,
                cb_osu_lazer,
                blend_replace,
                raster_scissor,
                surface: None,
            })
        }
    }

    #[inline]
    pub fn is_device_lost(&self) -> bool {
        self.device_lost
    }

    fn record_device_lost_if_removed(&mut self) -> bool {
        if check_device_removed(&self.device, "viz_gpu").is_err() {
            self.device_lost = true;
            self.surface = None;
            return true;
        }
        false
    }

    fn create_pixel_shader_from_bc(
        device: &ID3D11Device,
        cache_key: &str,
        bc: &[u8],
    ) -> Result<ID3D11PixelShader, String> {
        unsafe {
            let mut ps_opt: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(bc, None, Some(&mut ps_opt))
                .map_err(|e| {
                    format!(
                        "CreatePixelShader {cache_key} failed (hr=0x{:08X}: {e})",
                        e.code().0 as u32
                    )
                })?;
            ps_opt.ok_or_else(|| format!("{cache_key} null"))
        }
    }

    fn compile_pixel_shader_with_fallback(
        &mut self,
        cache_key: &str,
        source: &str,
        name_nul: &[u8],
    ) -> Result<ID3D11PixelShader, String> {
        let mut active = self.profile;
        loop {
            let scoped = active.scoped_cache_key(cache_key);
            match get_or_compile_hlsl(&scoped, source, name_nul, active.ps_target_nul())
                .and_then(|bc| Self::create_pixel_shader_from_bc(&self.device, &scoped, &bc))
            {
                Ok(ps) => {
                    self.profile = active;
                    return Ok(ps);
                }
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("compile/create '{scoped}' failed: {err}"));
                    if self.record_device_lost_if_removed() {
                        return Err(err);
                    }
                    if let Some(fb) = active.fallback_profile() {
                        active = fb;
                    } else {
                        return Err(err);
                    }
                }
            }
        }
    }

    fn resolve_ps_nonblocking(
        &mut self,
        cache_key: &str,
        source: &str,
        name_nul: &[u8],
    ) -> Result<Option<ID3D11PixelShader>, ()> {
        let profile = self.profile;
        let scoped = profile.scoped_cache_key(cache_key);
        match try_get_or_compile_hlsl_async(&scoped, source, name_nul, profile.ps_target_nul()) {
            ShaderCacheStatus::Ready(bc) => {
                match Self::create_pixel_shader_from_bc(&self.device, &scoped, &bc) {
                    Ok(ps) => Ok(Some(ps)),
                    Err(err) => {
                        crate::logger::warn("viz_gpu", &err);
                        if self.record_device_lost_if_removed() {
                            return Err(());
                        }
                        if let Some(fb) = profile.fallback_profile() {
                            self.profile = fb;
                            let fb_key = fb.scoped_cache_key(cache_key);
                            match try_get_or_compile_hlsl_async(
                                &fb_key,
                                source,
                                name_nul,
                                fb.ps_target_nul(),
                            ) {
                                ShaderCacheStatus::Ready(fb_bc) => {
                                    match Self::create_pixel_shader_from_bc(
                                        &self.device,
                                        &fb_key,
                                        &fb_bc,
                                    ) {
                                        Ok(ps) => Ok(Some(ps)),
                                        Err(fb_err) => {
                                            crate::logger::warn("viz_gpu", &fb_err);
                                            Err(())
                                        }
                                    }
                                }
                                ShaderCacheStatus::Compiling => Ok(None),
                                ShaderCacheStatus::Failed(fb_err) => {
                                    crate::logger::warn(
                                        "viz_gpu",
                                        &format!("fallback async compile '{fb_key}' failed: {fb_err}"),
                                    );
                                    Err(())
                                }
                            }
                        } else {
                            Err(())
                        }
                    }
                }
            }
            ShaderCacheStatus::Compiling => Ok(None),
            ShaderCacheStatus::Failed(err) => {
                crate::logger::warn(
                    "viz_gpu",
                    &format!("async compile '{scoped}' failed: {err}"),
                );
                if let Some(fb) = profile.fallback_profile() {
                    self.profile = fb;
                    let fb_key = fb.scoped_cache_key(cache_key);
                    match try_get_or_compile_hlsl_async(
                        &fb_key,
                        source,
                        name_nul,
                        fb.ps_target_nul(),
                    ) {
                        ShaderCacheStatus::Ready(fb_bc) => {
                            match Self::create_pixel_shader_from_bc(&self.device, &fb_key, &fb_bc) {
                                Ok(ps) => Ok(Some(ps)),
                                Err(fb_err) => {
                                    crate::logger::warn("viz_gpu", &fb_err);
                                    Err(())
                                }
                            }
                        }
                        ShaderCacheStatus::Compiling => Ok(None),
                        ShaderCacheStatus::Failed(fb_err) => {
                            crate::logger::warn(
                                "viz_gpu",
                                &format!("fallback async compile '{fb_key}' failed: {fb_err}"),
                            );
                            Err(())
                        }
                    }
                } else {
                    Err(())
                }
            }
        }
    }

    fn ensure_backdrop_ps_nonblocking(
        &mut self,
        preset: CloudyBackdropPreset,
    ) -> Result<Option<ID3D11PixelShader>, ()> {
        if self.device_lost {
            return Err(());
        }
        let failed = match preset {
            CloudyBackdropPreset::Silk => self.ps_silk_failed,
            CloudyBackdropPreset::Pool => self.ps_pool_failed,
            CloudyBackdropPreset::Latent => self.ps_latent_failed,
        };
        if failed {
            return Err(());
        }
        let existing = match preset {
            CloudyBackdropPreset::Silk => self.ps_silk.as_ref(),
            CloudyBackdropPreset::Pool => self.ps_pool.as_ref(),
            CloudyBackdropPreset::Latent => self.ps_latent.as_ref(),
        };
        if let Some(ps) = existing {
            return Ok(Some(ps.clone()));
        }
        let (cache_key, source, name_nul): (&str, &str, &[u8]) = match preset {
            CloudyBackdropPreset::Silk => {
                (PS_SILK_CACHE_KEY, silk_ps_source(), b"cloudy_silk.hlsl\0")
            }
            CloudyBackdropPreset::Pool => {
                (PS_POOL_CACHE_KEY, pool_ps_source(), b"cloudy_pool.hlsl\0")
            }
            CloudyBackdropPreset::Latent => (
                PS_LATENT_CACHE_KEY,
                latent_ps_source(),
                b"folia_latent.hlsl\0",
            ),
        };
        match self.resolve_ps_nonblocking(cache_key, source, name_nul) {
            Ok(Some(ps)) => {
                match preset {
                    CloudyBackdropPreset::Silk => self.ps_silk = Some(ps.clone()),
                    CloudyBackdropPreset::Pool => self.ps_pool = Some(ps.clone()),
                    CloudyBackdropPreset::Latent => self.ps_latent = Some(ps.clone()),
                }
                Ok(Some(ps))
            }
            Ok(None) => Ok(None),
            Err(()) => {
                match preset {
                    CloudyBackdropPreset::Silk => self.ps_silk_failed = true,
                    CloudyBackdropPreset::Pool => self.ps_pool_failed = true,
                    CloudyBackdropPreset::Latent => self.ps_latent_failed = true,
                }
                Err(())
            }
        }
    }

    fn ensure_osu_lazer_ps_nonblocking(&mut self) -> Result<Option<ID3D11PixelShader>, ()> {
        if self.device_lost || self.ps_osu_lazer_failed {
            return Err(());
        }
        if let Some(ref ps) = self.ps_osu_lazer {
            return Ok(Some(ps.clone()));
        }
        match self.resolve_ps_nonblocking(
            PS_OSU_LAZER_CACHE_KEY,
            HLSL_PS_OSU_LAZER,
            b"osu_lazer.hlsl\0",
        ) {
            Ok(Some(ps)) => {
                self.ps_osu_lazer = Some(ps.clone());
                Ok(Some(ps))
            }
            Ok(None) => Ok(None),
            Err(()) => {
                self.ps_osu_lazer_failed = true;
                Err(())
            }
        }
    }

    fn ensure_backdrop_ps(&mut self, preset: CloudyBackdropPreset) -> Option<ID3D11PixelShader> {
        if self.device_lost {
            return None;
        }
        let failed = match preset {
            CloudyBackdropPreset::Silk => self.ps_silk_failed,
            CloudyBackdropPreset::Pool => self.ps_pool_failed,
            CloudyBackdropPreset::Latent => self.ps_latent_failed,
        };
        if failed {
            return None;
        }
        let existing = match preset {
            CloudyBackdropPreset::Silk => self.ps_silk.as_ref(),
            CloudyBackdropPreset::Pool => self.ps_pool.as_ref(),
            CloudyBackdropPreset::Latent => self.ps_latent.as_ref(),
        };
        if let Some(ps) = existing {
            return Some(ps.clone());
        }
        let (cache_key, source, name_nul): (&str, &str, &[u8]) = match preset {
            CloudyBackdropPreset::Silk => {
                (PS_SILK_CACHE_KEY, silk_ps_source(), b"cloudy_silk.hlsl\0")
            }
            CloudyBackdropPreset::Pool => {
                (PS_POOL_CACHE_KEY, pool_ps_source(), b"cloudy_pool.hlsl\0")
            }
            CloudyBackdropPreset::Latent => (
                PS_LATENT_CACHE_KEY,
                latent_ps_source(),
                b"folia_latent.hlsl\0",
            ),
        };
        match self.compile_pixel_shader_with_fallback(cache_key, source, name_nul) {
            Ok(ps) => {
                match preset {
                    CloudyBackdropPreset::Silk => self.ps_silk = Some(ps.clone()),
                    CloudyBackdropPreset::Pool => self.ps_pool = Some(ps.clone()),
                    CloudyBackdropPreset::Latent => self.ps_latent = Some(ps.clone()),
                }
                Some(ps)
            }
            Err(_) => {
                match preset {
                    CloudyBackdropPreset::Silk => self.ps_silk_failed = true,
                    CloudyBackdropPreset::Pool => self.ps_pool_failed = true,
                    CloudyBackdropPreset::Latent => self.ps_latent_failed = true,
                }
                None
            }
        }
    }

    fn ensure_osu_lazer_ps(&mut self) -> Option<ID3D11PixelShader> {
        if self.device_lost || self.ps_osu_lazer_failed {
            return None;
        }
        if let Some(ref ps) = self.ps_osu_lazer {
            return Some(ps.clone());
        }
        match self.compile_pixel_shader_with_fallback(
            PS_OSU_LAZER_CACHE_KEY,
            HLSL_PS_OSU_LAZER,
            b"osu_lazer.hlsl\0",
        ) {
            Ok(ps) => {
                self.ps_osu_lazer = Some(ps.clone());
                Some(ps)
            }
            Err(_) => {
                self.ps_osu_lazer_failed = true;
                None
            }
        }
    }

    /// Releases the cached DXGI/D2D render target surface on resize or memory trim.
    pub fn release_surfaces(&mut self) {
        self.surface = None;
    }

    unsafe fn write_cb(&self, data: &VizBackdropCB) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(err) = self
            .ctx
            .Map(&self.cb_viz, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
        {
            crate::logger::warn(
                "viz_gpu",
                &format!("Map cb_viz failed (hr=0x{:08X}: {err})", err.code().0 as u32),
            );
            return false;
        }
        if mapped.pData.is_null() {
            self.ctx.Unmap(&self.cb_viz, 0);
            return false;
        }
        std::ptr::copy_nonoverlapping(
            data as *const VizBackdropCB,
            mapped.pData as *mut VizBackdropCB,
            1,
        );
        self.ctx.Unmap(&self.cb_viz, 0);
        true
    }

    unsafe fn write_osu_lazer_cb(&self, data: &OsuLazerCB) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(err) = self.ctx.Map(
            &self.cb_osu_lazer,
            0,
            D3D11_MAP_WRITE_DISCARD,
            0,
            Some(&mut mapped),
        ) {
            crate::logger::warn(
                "viz_gpu",
                &format!(
                    "Map cb_osu_lazer failed (hr=0x{:08X}: {err})",
                    err.code().0 as u32
                ),
            );
            return false;
        }
        if mapped.pData.is_null() {
            self.ctx.Unmap(&self.cb_osu_lazer, 0);
            return false;
        }
        std::ptr::copy_nonoverlapping(
            data as *const OsuLazerCB,
            mapped.pData as *mut OsuLazerCB,
            1,
        );
        self.ctx.Unmap(&self.cb_osu_lazer, 0);
        true
    }

    /// Non-blocking backdrop render: returns [`VizShaderRenderStatus::Compiling`] while cold HLSL
    /// compiles on the background shader thread.
    pub fn render_nonblocking(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &VizBackdropParams,
    ) -> VizShaderRenderStatus {
        if width_px == 0 || height_px == 0 {
            return VizShaderRenderStatus::Failed;
        }
        let ps = match self.ensure_backdrop_ps_nonblocking(params.preset) {
            Ok(Some(ps)) => ps,
            Ok(None) => return VizShaderRenderStatus::Compiling,
            Err(()) => return VizShaderRenderStatus::Failed,
        };
        match self.render_backdrop_with_ps(dc, width_px, height_px, params, &ps) {
            Some(bmp) => VizShaderRenderStatus::Ready(bmp.clone()),
            None => VizShaderRenderStatus::Failed,
        }
    }

    /// Renders one frame of `params.preset` into the reusable DXGI/D2D bitmap and returns it for
    /// immediate composition via `ID2D1DeviceContext::DrawBitmap`.
    pub fn render(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &VizBackdropParams,
    ) -> Option<&ID2D1Bitmap1> {
        if width_px == 0 || height_px == 0 {
            return None;
        }

        let ps = self.ensure_backdrop_ps(params.preset)?;
        self.render_backdrop_with_ps(dc, width_px, height_px, params, &ps)
    }

    fn render_backdrop_with_ps(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &VizBackdropParams,
        ps: &ID3D11PixelShader,
    ) -> Option<&ID2D1Bitmap1> {
        if self.device_lost || self.record_device_lost_if_removed() {
            return None;
        }

        let (tw, th) = resolve_target_size(width_px, height_px, params.preset);
        let need_alloc = match &self.surface {
            Some(s) => s.width != tw || s.height != th,
            None => true,
        };
        if need_alloc {
            match RenderSurface::create(&self.device, dc, tw, th) {
                Ok(created) => self.surface = Some(created),
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("RenderSurface::create failed: {err}"));
                    self.record_device_lost_if_removed();
                    return None;
                }
            }
        }
        let rtv = self.surface.as_ref()?.rtv.clone();

        let bass = clean_f32(params.bass, 0.0).clamp(0.0, 1.0);
        let mid = clean_f32(params.mid, 0.0).clamp(0.0, 1.0);
        let high = clean_f32(params.high, 0.0).clamp(0.0, 1.0);
        let beat_pulse = clean_f32(params.beat_pulse, 0.0).clamp(0.0, 1.0);
        let dpi_scale = clean_f32(params.dpi_scale, 1.0).clamp(0.5, 4.0);
        let res_ratio = (tw as f32) / (width_px.max(1) as f32);
        let eff_dpi = (dpi_scale * res_ratio).clamp(0.5, 4.0);

        let power = (bass * 0.38 + mid * 0.42 + high * 0.20 + beat_pulse * 0.18).clamp(0.0, 1.0);
        let (latent_bg, latent_back, latent_front) = derive_latent_overlay_colors(&params.palette);

        let cb = VizBackdropCB {
            viewport: [tw as f32, th as f32, eff_dpi, (tw as f32) / (th as f32)],
            time_audio: [
                clean_f32(params.time_sec, 0.0),
                clean_f32(params.mesh_time_sec, 0.0),
                bass,
                mid,
            ],
            audio_grain: [high, beat_pulse, 1.015 + 0.025 * bass, 0.0],
            latent_mesh: [
                1.025 + 0.018 * power,
                0.80 + 0.62 * power,
                0.10 + 0.38 * mid,
                1.04 + 0.34 * mid,
            ],
            latent_blend: [
                0.94 + 0.16 * power,
                (0.55 * (1.0 + 0.45 * bass + 0.15 * beat_pulse)).min(0.95),
                0.35,
                0.0,
            ],
            pointer: [
                clean_f32(params.pointer[0], 0.0),
                clean_f32(params.pointer[1], 0.0),
                clean_f32(params.pointer[2], 0.0).clamp(0.0, 2.0),
                0.0,
            ],
            pointer_pull: [
                clean_f32(params.pointer_pull[0], 0.0),
                clean_f32(params.pointer_pull[1], 0.0),
                0.0,
                0.0,
            ],
            palette: params.palette,
            latent_bg,
            latent_back,
            latent_front,
            drops: params.drops,
            leaves: params.leaves,
        };

        let draw_ok = unsafe {
            let _guard = self.isolation.enter(&self.ctx);
            if !self.write_cb(&cb) {
                false
            } else {
                self.ctx
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.IASetInputLayout(None);
                self.ctx.VSSetShader(&self.vs_quad, None);
                self.ctx.PSSetShader(ps, None);
                self.ctx.RSSetState(&self.raster_scissor);
                self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
                let cbs = [Some(self.cb_viz.clone())];
                self.ctx.PSSetConstantBuffers(0, Some(&cbs));

                let rtvs = [Some(rtv)];
                self.ctx.OMSetRenderTargets(Some(&rtvs), None);
                let vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: tw as f32,
                    Height: th as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                let sc = RECT {
                    left: 0,
                    top: 0,
                    right: tw as i32,
                    bottom: th as i32,
                };
                self.ctx.RSSetViewports(Some(&[vp]));
                self.ctx.RSSetScissorRects(Some(&[sc]));
                self.ctx.Draw(3, 0);
                true
            }
        };

        if !draw_ok {
            self.record_device_lost_if_removed();
            return None;
        }

        self.surface.as_ref().map(|s| &s.d2d_bmp)
    }

    /// Non-blocking osu!lazer render: returns [`VizShaderRenderStatus::Compiling`] while cold HLSL
    /// compiles on the background shader thread.
    pub fn render_osu_lazer_nonblocking(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &OsuLazerParams,
    ) -> VizShaderRenderStatus {
        if width_px == 0 || height_px == 0 {
            return VizShaderRenderStatus::Failed;
        }
        let ps = match self.ensure_osu_lazer_ps_nonblocking() {
            Ok(Some(ps)) => ps,
            Ok(None) => return VizShaderRenderStatus::Compiling,
            Err(()) => return VizShaderRenderStatus::Failed,
        };
        match self.render_osu_lazer_with_ps(dc, width_px, height_px, params, &ps) {
            Some(bmp) => VizShaderRenderStatus::Ready(bmp.clone()),
            None => VizShaderRenderStatus::Failed,
        }
    }

    /// Renders one crisp single-pass osu!lazer frame (deep menu backdrop + full-stage rising hollow
    /// `TrianglesV2` + true additive 200x5 `LogoVisualisation` + `ripple` + `impactContainer` +
    /// center circular cookie & thick pure-white rim) capped at `1440 x 900`.
    pub fn render_osu_lazer(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &OsuLazerParams,
    ) -> Option<&ID2D1Bitmap1> {
        if width_px == 0 || height_px == 0 {
            return None;
        }

        let ps_osu = self.ensure_osu_lazer_ps()?;
        self.render_osu_lazer_with_ps(dc, width_px, height_px, params, &ps_osu)
    }

    fn render_osu_lazer_with_ps(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        params: &OsuLazerParams,
        ps_osu: &ID3D11PixelShader,
    ) -> Option<&ID2D1Bitmap1> {
        if self.device_lost || self.record_device_lost_if_removed() {
            return None;
        }

        let (tw, th) = resolve_osu_lazer_target_size(width_px, height_px);
        let need_alloc = match &self.surface {
            Some(s) => s.width != tw || s.height != th,
            None => true,
        };
        if need_alloc {
            match RenderSurface::create(&self.device, dc, tw, th) {
                Ok(created) => self.surface = Some(created),
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("RenderSurface::create osu failed: {err}"));
                    self.record_device_lost_if_removed();
                    return None;
                }
            }
        }
        let rtv = self.surface.as_ref()?.rtv.clone();

        let mut packed_bars = [[0.0f32; 4]; 50];
        for (i, slot) in packed_bars.iter_mut().enumerate() {
            let base = i * 4;
            slot[0] = clean_f32(params.bars_200[base], 0.0).clamp(0.0, 1.5);
            slot[1] = clean_f32(params.bars_200[base + 1], 0.0).clamp(0.0, 1.5);
            slot[2] = clean_f32(params.bars_200[base + 2], 0.0).clamp(0.0, 1.5);
            slot[3] = clean_f32(params.bars_200[base + 3], 0.0).clamp(0.0, 1.5);
        }

        let tri_audiolink = if params.tri_audiolink_enabled {
            [
                clean_f32(params.audiolink_bands[0], 0.0).clamp(0.0, 1.0),
                clean_f32(params.audiolink_bands[1], 0.0).clamp(0.0, 1.0),
                clean_f32(params.audiolink_bands[2], 0.0).clamp(0.0, 1.0),
                clean_f32(params.audiolink_bands[3], 0.0).clamp(0.0, 1.0),
            ]
        } else {
            [0.0; 4]
        };
        let max_band_pulse = tri_audiolink[0]
            .max(tri_audiolink[1])
            .max(tri_audiolink[2])
            .max(tri_audiolink[3]);
        let tri_al_ctrl = [
            if params.tri_audiolink_enabled {
                1.0
            } else {
                0.0
            },
            max_band_pulse,
            0.0,
            0.0,
        ];

        let tw_f = tw as f32;
        let th_f = th as f32;
        let cb = OsuLazerCB {
            viewport: [tw_f, th_f, tw_f.min(th_f), tw_f / th_f],
            timing: [
                clean_f32(params.time_sec, 0.0),
                clean_f32(params.tri_scroll_bg, 0.0),
                clean_f32(params.tri_scroll_disc, 0.0),
                clean_f32(params.rot_rad, 0.0),
            ],
            disc_geom: [
                clean_f32(params.center_uv[0], 0.5).clamp(0.05, 0.95),
                clean_f32(params.center_uv[1], 0.5).clamp(0.05, 0.95),
                clean_f32(params.disc_radius_norm, 0.315).clamp(0.05, 0.48),
                if params.has_artwork { 1.0 } else { 0.0 },
            ],
            audio: [
                clean_f32(params.vis_alpha, 0.5).clamp(0.0, 1.5),
                clean_f32(params.kiai_blend, 0.0).clamp(0.0, 1.0),
                clean_f32(params.bass, 0.0).clamp(0.0, 1.0),
                clean_f32(params.beat_pulse, 0.0).clamp(0.0, 1.0),
            ],
            rings: [
                clean_f32(params.ripple_scale, 1.0).clamp(0.5, 2.5),
                clean_f32(params.ripple_alpha, 0.0).clamp(0.0, 1.0),
                clean_f32(params.impact_scale, 0.94).clamp(0.5, 2.5),
                clean_f32(params.impact_alpha, 0.0).clamp(0.0, 1.0),
            ],
            accent_flash: [
                clean_f32(params.accent_rgb[0], 1.0).clamp(0.0, 1.0),
                clean_f32(params.accent_rgb[1], 0.4).clamp(0.0, 1.0),
                clean_f32(params.accent_rgb[2], 171.0 / 255.0).clamp(0.0, 1.0),
                clean_f32(params.flash_alpha, 0.0).clamp(0.0, 1.0),
            ],
            u_tri_audiolink: tri_audiolink,
            u_tri_al_ctrl: tri_al_ctrl,
            bars: packed_bars,
        };

        let draw_ok = unsafe {
            let _guard = self.isolation.enter(&self.ctx);
            if !self.write_osu_lazer_cb(&cb) {
                false
            } else {
                self.ctx
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.IASetInputLayout(None);
                self.ctx.VSSetShader(&self.vs_quad, None);
                self.ctx.PSSetShader(ps_osu, None);
                self.ctx.RSSetState(&self.raster_scissor);
                self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
                let cbs = [Some(self.cb_osu_lazer.clone())];
                self.ctx.PSSetConstantBuffers(0, Some(&cbs));

                let rtvs = [Some(rtv)];
                self.ctx.OMSetRenderTargets(Some(&rtvs), None);
                let vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: tw_f,
                    Height: th_f,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                let sc = RECT {
                    left: 0,
                    top: 0,
                    right: tw as i32,
                    bottom: th as i32,
                };
                self.ctx.RSSetViewports(Some(&[vp]));
                self.ctx.RSSetScissorRects(Some(&[sc]));
                self.ctx.Draw(3, 0);
                true
            }
        };

        if !draw_ok {
            self.record_device_lost_if_removed();
            return None;
        }

        self.surface.as_ref().map(|s| &s.d2d_bmp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d2d_renderer::D2DRenderer;
    use crate::theme::RectF;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    fn create_hidden_test_window(w_px: i32, h_px: i32) -> HWND {
        unsafe extern "system" fn test_wnd_proc(
            h: HWND,
            m: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightVizShadersGpuTestHost");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(test_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls,
                PCWSTR(w!("AM Light VizShadersGpu Test").as_ptr()),
                WS_POPUP,
                0,
                0,
                w_px,
                h_px,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW for VizShadersGpu test")
        }
    }

    #[test]
    fn presets_cycle_labels_and_palettes_are_valid() {
        assert_eq!(CloudyBackdropPreset::ALL.len(), 3);
        assert_eq!(CloudyBackdropPreset::Silk.next(), CloudyBackdropPreset::Pool);
        assert_eq!(CloudyBackdropPreset::Pool.next(), CloudyBackdropPreset::Latent);
        assert_eq!(CloudyBackdropPreset::Latent.next(), CloudyBackdropPreset::Silk);
        assert_eq!(CloudyBackdropPreset::Silk.label(), "丝绸流光");
        assert_eq!(CloudyBackdropPreset::Pool.label(), "夏日波纹");
        assert_eq!(CloudyBackdropPreset::Latent.label(), "隐现像素");

        let accent = Color::rgb(250, 45, 72);
        for preset in CloudyBackdropPreset::ALL {
            let pal = palette_from_accent(accent, preset);
            for c in pal {
                for ch in c {
                    assert!(ch.is_finite() && (0.0..=1.0).contains(&ch));
                }
            }
        }
        // Pool must default to Cloudy's cool sunlit turquoise summer water (blue/green > red).
        let pool_pal = palette_from_accent(accent, CloudyBackdropPreset::Pool);
        assert!(
            pool_pal[0][2] > pool_pal[0][0] && pool_pal[0][1] > pool_pal[0][0],
            "Pool deep water must retain sunlit turquoise hue, got {:?}",
            pool_pal[0]
        );
        // Silk must preserve accent hue warmth (red > blue for crimson accent) and monotonic tones.
        let silk_pal = palette_from_accent(accent, CloudyBackdropPreset::Silk);
        assert!(
            silk_pal[1][0] > silk_pal[1][2],
            "Silk C1 must preserve crimson accent hue, got {:?}",
            silk_pal[1]
        );
        assert!(
            rgb_luma([silk_pal[4][0], silk_pal[4][1], silk_pal[4][2]])
                > rgb_luma([silk_pal[0][0], silk_pal[0][1], silk_pal[0][2]]) + 0.35
        );
        // Latent must keep deep ground in slot 0 and richer bright stops in slots 1..6.
        let latent_pal = palette_from_accent(accent, CloudyBackdropPreset::Latent);
        assert!(
            rgb_luma([latent_pal[0][0], latent_pal[0][1], latent_pal[0][2]])
                < rgb_luma([latent_pal[5][0], latent_pal[5][1], latent_pal[5][2]])
        );
        // Constant buffer size must be a strict multiple of 16 bytes for D3D11.
        assert_eq!(std::mem::size_of::<VizBackdropCB>() % 16, 0);

        // Resolution caps: Silk/Pool cap at 1280x720 for 144 FPS; Latent stays full 1080p for crisp Bayer cells.
        assert_eq!(resolve_target_size(1920, 1080, CloudyBackdropPreset::Silk), (1280, 720));
        assert_eq!(resolve_target_size(1920, 1080, CloudyBackdropPreset::Pool), (1280, 720));
        assert_eq!(resolve_target_size(1920, 1080, CloudyBackdropPreset::Latent), (1920, 1080));
        assert_eq!(resolve_target_size(16, 16, CloudyBackdropPreset::Silk), (64, 64));
    }

    #[test]
    fn all_hlsl_shaders_compile_with_zero_warnings() {
        let jobs = prewarm_jobs();
        assert_eq!(
            jobs.len(),
            5,
            "prewarm_jobs must return 1 VS + 4 PS descriptors"
        );
        let keys: Vec<&str> = jobs.iter().map(|(k, _, _, _)| *k).collect();
        assert_eq!(
            keys,
            vec![
                "viz_backdrop_vs",
                "viz_silk",
                "viz_pool",
                "viz_latent",
                "viz_osu_lazer",
            ]
        );
        for (cache_key, src, name, target) in jobs {
            let (bc, warnings) =
                crate::viz_shader_cache::compile_hlsl_with_warnings(&src, name, target)
                    .unwrap_or_else(|e| panic!("{cache_key} compile failed: {e}"));
            assert!(
                bc.len() > 64,
                "{cache_key} produced unexpectedly small bytecode"
            );
            assert!(
                warnings.trim().is_empty(),
                "{cache_key} emitted HLSL compiler warnings:\n{warnings}"
            );
        }
    }

    #[test]
    fn lazy_init_prewarm_and_cached_osu_lazer_timings() {
        use std::time::Instant;

        let jobs = prewarm_jobs();
        assert_eq!(jobs.len(), 5);

        let width: u32 = 320;
        let height: u32 = 180;
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new offscreen host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");

        let t_new_cold = Instant::now();
        let mut gpu = VizShadersGpu::new(&d3d, renderer.d2d_dc())
            .expect("VizShadersGpu::new must succeed lazily with only VS");
        let new_cold_ms = t_new_cold.elapsed().as_secs_f64() * 1000.0;

        assert!(
            gpu.ps_silk.is_none()
                && gpu.ps_pool.is_none()
                && gpu.ps_latent.is_none()
                && gpu.ps_osu_lazer.is_none(),
            "VizShadersGpu::new must compile zero pixel shaders upfront"
        );

        let params = OsuLazerParams {
            time_sec: 1.25,
            tri_scroll_bg: 0.40,
            tri_scroll_disc: 0.55,
            tri_audiolink_enabled: true,
            audiolink_bands: [0.85, 0.75, 0.65, 0.55],
            ..OsuLazerParams::default()
        };

        // First render_osu_lazer lazily compiles/loads only ps_osu_lazer.
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let t_first_render = Instant::now();
        let bmp = gpu
            .render_osu_lazer(renderer.d2d_dc(), width, height, &params)
            .expect("first lazy render_osu_lazer must succeed")
            .clone();
        let first_render_ms = t_first_render.elapsed().as_secs_f64() * 1000.0;
        renderer.draw_d2d_bitmap(
            &bmp,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(gpu.ps_osu_lazer.is_some());
        assert!(
            gpu.ps_silk.is_none() && gpu.ps_pool.is_none() && gpu.ps_latent.is_none(),
            "rendering osu_lazer must not eagerly compile Cloudy/Folia pixel shaders"
        );

        // Measure 5 warm VizShadersGpu::new() + 5 warm cached first-render cycles + 5 steady frames.
        const RUNS: usize = 5;
        let mut new_warm_ms = [0.0f64; RUNS];
        let mut cached_first_render_ms = [0.0f64; RUNS];
        let mut steady_frame_ms = [0.0f64; RUNS];
        for i in 0..RUNS {
            let t0 = Instant::now();
            let mut warm_gpu = VizShadersGpu::new(&d3d, renderer.d2d_dc())
                .expect("warm VizShadersGpu::new must succeed");
            new_warm_ms[i] = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(warm_gpu.ps_osu_lazer.is_none());

            renderer.begin_draw(Color::rgb(0, 0, 0));
            let t1 = Instant::now();
            let warm_bmp = warm_gpu
                .render_osu_lazer(renderer.d2d_dc(), width, height, &params)
                .expect("warm cached render_osu_lazer must succeed")
                .clone();
            cached_first_render_ms[i] = t1.elapsed().as_secs_f64() * 1000.0;
            renderer.draw_d2d_bitmap(
                &warm_bmp,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

            renderer.begin_draw(Color::rgb(0, 0, 0));
            let t2 = Instant::now();
            let steady_bmp = warm_gpu
                .render_osu_lazer(renderer.d2d_dc(), width, height, &params)
                .expect("steady render_osu_lazer must succeed")
                .clone();
            steady_frame_ms[i] = t2.elapsed().as_secs_f64() * 1000.0;
            renderer.draw_d2d_bitmap(
                &steady_bmp,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        }
        new_warm_ms.sort_by(|a, b| a.total_cmp(b));
        cached_first_render_ms.sort_by(|a, b| a.total_cmp(b));
        steady_frame_ms.sort_by(|a, b| a.total_cmp(b));

        println!(
            "[viz_shaders_gpu] init_first={:.3} ms, render_osu_first={:.3} ms | 5-run median (min..max): new_warm={:.3} ms ({:.3}..{:.3} ms), render_osu_ram_cached={:.3} ms ({:.3}..{:.3} ms), render_osu_steady={:.3} ms ({:.3}..{:.3} ms)",
            new_cold_ms,
            first_render_ms,
            new_warm_ms[RUNS / 2],
            new_warm_ms[0],
            new_warm_ms[RUNS - 1],
            cached_first_render_ms[RUNS / 2],
            cached_first_render_ms[0],
            cached_first_render_ms[RUNS - 1],
            steady_frame_ms[RUNS / 2],
            steady_frame_ms[0],
            steady_frame_ms[RUNS - 1],
        );

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn renders_all_three_cloudy_and_folia_hlsl_presets_via_d3d11_d2d() {
        let dump_dir = std::env::var("AM_LIGHT_TEST_VIZ_DIR").ok();
        let (width, height): (u32, u32) = if dump_dir.is_some() { (640, 360) } else { (320, 180) };
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new offscreen host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");
        let mut gpu =
            VizShadersGpu::new(&d3d, renderer.d2d_dc()).expect("VizShadersGpu::new must compile all 3 HLSL shaders");

        let accent = Color::rgb(250, 45, 72);
        let mut frames: Vec<(CloudyBackdropPreset, Vec<u8>)> = Vec::with_capacity(3);

        for preset in CloudyBackdropPreset::ALL {
            let params = VizBackdropParams {
                preset,
                time_sec: 2.35,
                mesh_time_sec: 3.10,
                bass: 0.62,
                mid: 0.48,
                high: 0.55,
                beat_pulse: 0.70,
                dpi_scale: 1.0,
                pointer: [0.15, -0.10, 0.55, 0.0],
                pointer_pull: [0.12, -0.06],
                palette: palette_from_accent(accent, preset),
                drops: [
                    [0.35, 0.45, 1.65, 0.95],
                    [0.68, 0.52, 1.95, 0.85],
                    [0.50, 0.30, 0.80, 0.70],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                ],
                leaves: [
                    [0.20, 0.26, 0.6, 0.048],
                    [0.83, 0.60, 2.9, 0.057],
                    [0.46, 0.86, 5.2, 0.066],
                    [0.66, 0.18, 4.1, 0.050],
                    [0.0; 4],
                    [0.0; 4],
                ],
            };

            renderer.begin_draw(Color::rgb(0, 0, 0));
            let bmp = gpu
                .render(renderer.d2d_dc(), width, height, &params)
                .expect("VizShadersGpu::render must return a valid D2D bitmap")
                .clone();
            renderer.draw_d2d_bitmap(&bmp, RectF::new(0.0, 0.0, width as f32, height as f32), 0.0, 1.0);
            renderer.end_draw_and_present(false);
            assert_eq!(
                renderer.total_d2d_end_draw_errors(),
                0,
                "D2D EndDraw must have zero errors after rendering {preset:?}"
            );

            if let Some(ref dir) = dump_dir {
                let fname = match preset {
                    CloudyBackdropPreset::Silk => "preview_silk.png",
                    CloudyBackdropPreset::Pool => "preview_pool.png",
                    CloudyBackdropPreset::Latent => "preview_latent.png",
                };
                let _ = renderer.save_backbuffer_to_png(&std::path::Path::new(dir).join(fname));
            }

            let (rw, rh, bgra) = renderer
                .readback_backbuffer_bgra()
                .expect("readback_backbuffer_bgra must succeed");
            assert_eq!((rw, rh), (width, height));

            // Verify non-black frame with real spatial variation (not a flat clear color).
            let mut sum_luma = 0.0f64;
            let mut min_luma = 255u8;
            let mut max_luma = 0u8;
            let mut non_black = 0usize;
            for px in bgra.chunks_exact(4) {
                let b = px[0] as u32;
                let g = px[1] as u32;
                let r = px[2] as u32;
                let luma = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
                sum_luma += luma as f64;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                if r > 8 || g > 8 || b > 8 {
                    non_black += 1;
                }
            }
            let total_px = (width * height) as usize;
            let mean_luma = sum_luma / (total_px as f64);
            assert!(
                non_black > total_px * 9 / 10 && mean_luma > 10.0,
                "{preset:?} rendered mostly black (non_black={non_black}/{total_px}, mean_luma={mean_luma:.1})"
            );
            assert!(
                max_luma.saturating_sub(min_luma) >= 18,
                "{preset:?} rendered flat frame without shader structure (min={min_luma}, max={max_luma})"
            );

            frames.push((preset, bgra));
        }

        // Verify all 3 presets produced visually distinct frames from each other.
        for i in 0..frames.len() {
            for j in (i + 1)..frames.len() {
                let (pa, ref fa) = frames[i];
                let (pb, ref fb) = frames[j];
                let diff_px = fa
                    .chunks_exact(4)
                    .zip(fb.chunks_exact(4))
                    .filter(|(a, b)| {
                        (a[0] as i32 - b[0] as i32).abs()
                            + (a[1] as i32 - b[1] as i32).abs()
                            + (a[2] as i32 - b[2] as i32).abs()
                            > 24
                    })
                    .count();
                assert!(
                    diff_px > ((width * height) as usize) / 2,
                    "{pa:?} and {pb:?} must render distinct frames, got only {diff_px} differing pixels"
                );
            }
        }

        // Verify Pool leaf & turquoise water pixels actually appear in the rendered frame.
        let pool_bgra = &frames[1].1;
        let green_leaf_px = pool_bgra
            .chunks_exact(4)
            .filter(|px| px[1] > px[0].saturating_add(30) && px[1] > px[2].saturating_add(10))
            .count();
        assert!(
            green_leaf_px > 20,
            "Pool preset must render drifting green leaf pixels, got {green_leaf_px}"
        );

        // Verify Silk pointer stir physically alters pixels when stir strength changes.
        let mut silk_still = VizBackdropParams {
            preset: CloudyBackdropPreset::Silk,
            time_sec: 2.35,
            bass: 0.62,
            high: 0.55,
            pointer: [0.0, 0.0, 0.0, 0.0],
            palette: palette_from_accent(accent, CloudyBackdropPreset::Silk),
            ..Default::default()
        };
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp_still = gpu.render(renderer.d2d_dc(), width, height, &silk_still).unwrap().clone();
        renderer.draw_d2d_bitmap(&bmp_still, RectF::new(0.0, 0.0, width as f32, height as f32), 0.0, 1.0);
        renderer.end_draw_and_present(false);
        let (_, _, f_still) = renderer.readback_backbuffer_bgra().unwrap();

        silk_still.pointer = [0.0, 0.0, 1.0, 0.0];
        silk_still.pointer_pull = [0.35, -0.25];
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp_stir = gpu.render(renderer.d2d_dc(), width, height, &silk_still).unwrap().clone();
        renderer.draw_d2d_bitmap(&bmp_stir, RectF::new(0.0, 0.0, width as f32, height as f32), 0.0, 1.0);
        renderer.end_draw_and_present(false);
        let (_, _, f_stir) = renderer.readback_backbuffer_bgra().unwrap();
        let stir_diff = f_still
            .chunks_exact(4)
            .zip(f_stir.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 12
            })
            .count();
        assert!(
            stir_diff > 150,
            "Silk pointer stir must visibly warp folds, got {stir_diff} changed pixels"
        );

        // Exercise release_surfaces + re-allocation seamlessly.
        gpu.release_surfaces();
        let params = VizBackdropParams::default();
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp = gpu
            .render(renderer.d2d_dc(), width, height, &params)
            .expect("render after release_surfaces must lazily recreate surface")
            .clone();
        renderer.draw_d2d_bitmap(&bmp, RectF::new(0.0, 0.0, width as f32, height as f32), 0.0, 1.0);
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn renders_osu_lazer_shader_and_saves_preview() {
        assert_eq!(std::mem::size_of::<OsuLazerCB>() % 16, 0);
        assert_eq!(resolve_osu_lazer_target_size(2560, 1440), (1440, 810));
        assert_eq!(resolve_osu_lazer_target_size(1920, 1200), (1440, 900));
        assert_eq!(resolve_osu_lazer_target_size(1280, 800), (1280, 800));
        assert_eq!(resolve_osu_lazer_target_size(16, 16), (64, 64));
        assert!(
            (OsuLazerParams::default().disc_radius_norm - 0.315).abs() < 1e-6,
            "default disc_radius_norm must be 0.315"
        );
        assert!(
            OsuLazerParams::default().tri_audiolink_enabled,
            "default tri_audiolink_enabled must be true"
        );
        assert_eq!(OsuLazerParams::default().audiolink_bands, [0.0; 4]);

        let width: u32 = 1280;
        let height: u32 = 800;
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new offscreen host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");
        let mut gpu = VizShadersGpu::new(&d3d, renderer.d2d_dc())
            .expect("VizShadersGpu::new must compile all HLSL shaders including osu_lazer");

        // Realistic linear-FFT osu!lazer spectrum driven through LogoVisualisation.cs's exact
        // updateAmplitudes (index_change = 5 every 50 ms, decay = 0.0024/ms, kiaiMultiplier =
        // 0.5x Verse / 1.0x Kiai) with rot_rad = 0.0 so the previews demonstrate authentic
        // multi-round stepped translucent white cascades.
        let sample_linear_fft = |step: usize, bin: usize| -> f32 {
            let fi = bin as f32;
            // Land step 17 right on a punchy beat peak (cos(0) = 1.0) so Kiai peaks hit ~0.94
            // and Verse peaks hit ~0.47 while earlier beats form authentic multi-round trails.
            let steps_ago = (17 - step) as f32;
            let beat_env = 0.56 + 0.44 * (steps_ago * 0.68).cos().abs();
            // Dramatic low-frequency kick/bass peak (bins 0..24) tapering steeply like a real linear FFT.
            let bass = (-((fi - 4.0) / 8.0).powi(2)).exp()
                * (0.96 * beat_env)
                * (0.72 + 0.28 * (fi * 1.25 - steps_ago * 0.35).cos());
            // Low-mid & vocal formant ridges (bins 18..72) with natural valleys.
            let low_mid = (-((fi - 22.0) / 10.5).powi(2)).exp()
                * (0.64 * beat_env)
                * (0.45 + 0.55 * (fi * 1.45 + (step as f32) * 0.6).sin().powi(2));
            let mid_formant = (-((fi - 54.0) / 11.0).powi(2)).exp()
                * 0.42
                * (0.25 + 0.75 * (fi * 1.90 + (step as f32) * 0.9).cos().powi(4));
            // Sparse upper-mid / brilliance spikes (bins 85..185) separated by near-zero gaps.
            let high_ridge = (-((fi - 102.0) / 14.0).powi(2)).exp()
                * 0.24
                * (fi * 2.30 + (step as f32) * 1.1).sin().powi(4);
            let air_glint = (-((fi - 152.0) / 16.0).powi(2)).exp()
                * 0.14
                * (fi * 2.75 + (step as f32) * 0.7).cos().powi(6);
            let raw = bass + low_mid + mid_formant + high_ridge + air_glint;
            if raw < 0.025 {
                0.0
            } else {
                raw.clamp(0.0, 0.95)
            }
        };
        let simulate_logo_vis = |kiai_mult: f32| -> [f32; 200] {
            let mut state = [0.0f32; 200];
            let mut index_offset = 0usize;
            for step in 0..18 {
                let decay = 50.0 * 0.0024;
                for v in &mut state {
                    *v = (*v - decay * (*v + 0.03)).max(0.0);
                }
                for i in 0..200 {
                    let src_bin = (i + index_offset) % 200;
                    let target = sample_linear_fft(step, src_bin) * kiai_mult;
                    if target > state[i] {
                        state[i] = target;
                    }
                }
                index_offset = (index_offset + 5) % 200;
            }
            state
        };
        let verse_bars = simulate_logo_vis(0.5);
        let kiai_bars = simulate_logo_vis(1.0);

        let verse_params = OsuLazerParams {
            time_sec: 4.25,
            tri_scroll_bg: 1.40,
            tri_scroll_disc: 1.95,
            rot_rad: 0.0,
            center_uv: [0.5, 0.5],
            disc_radius_norm: 0.315,
            vis_alpha: 0.50,
            kiai_blend: 0.0,
            bass: 0.42,
            beat_pulse: 0.16,
            ripple_scale: 1.08,
            ripple_alpha: 0.22,
            impact_scale: 0.94,
            impact_alpha: 0.0,
            flash_alpha: 0.0,
            has_artwork: false,
            accent_rgb: [1.0, 0.4, 171.0 / 255.0],
            bars_200: verse_bars,
            ..OsuLazerParams::default()
        };

        let kiai_params = OsuLazerParams {
            time_sec: 4.25,
            tri_scroll_bg: 1.40,
            tri_scroll_disc: 1.95,
            rot_rad: 0.0,
            center_uv: [0.5, 0.5],
            disc_radius_norm: 0.328,
            vis_alpha: 0.85,
            kiai_blend: 1.0,
            bass: 0.78,
            beat_pulse: 0.85,
            ripple_scale: 1.10,
            ripple_alpha: 0.20,
            impact_scale: 1.12,
            impact_alpha: 0.88,
            flash_alpha: 0.08,
            has_artwork: false,
            accent_rgb: [1.0, 0.4, 171.0 / 255.0],
            bars_200: kiai_bars,
            ..OsuLazerParams::default()
        };

        let render_frame = |renderer: &mut D2DRenderer,
                            gpu: &mut VizShadersGpu,
                            params: &OsuLazerParams,
                            png_name: Option<&str>|
         -> Vec<u8> {
            renderer.begin_draw(Color::rgb(0, 0, 0));
            let bmp = gpu
                .render_osu_lazer(renderer.d2d_dc(), width, height, params)
                .expect("VizShadersGpu::render_osu_lazer must return a valid D2D bitmap")
                .clone();
            renderer.draw_d2d_bitmap(&bmp, RectF::new(0.0, 0.0, width as f32, height as f32), 0.0, 1.0);
            renderer.end_draw_and_present(false);
            assert_eq!(
                renderer.total_d2d_end_draw_errors(),
                0,
                "D2D EndDraw must have zero errors after rendering osu_lazer"
            );
            if let Some(fname) = png_name {
                if let Ok(dir) = std::env::var("AM_LIGHT_TEST_VIZ_DIR") {
                    let out_dir = std::path::Path::new(&dir);
                    let _ = std::fs::create_dir_all(out_dir);
                    renderer
                        .save_backbuffer_to_png(&out_dir.join(fname))
                        .expect("save_backbuffer_to_png for osu_lazer preview must succeed");
                } else if fname == "preview_osu_kiai.png" {
                    if let Ok(preview_path) = std::env::var("AM_LIGHT_OSU_PREVIEW_PATH") {
                        let p = std::path::Path::new(&preview_path);
                        if let Some(parent) = p.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        renderer
                            .save_backbuffer_to_png(p)
                            .expect("save_backbuffer_to_png for osu_lazer preview must succeed");
                    }
                }
            }
            let (rw, rh, bgra) = renderer
                .readback_backbuffer_bgra()
                .expect("readback_backbuffer_bgra must succeed");
            assert_eq!((rw, rh), (width, height));
            bgra
        };

        let verse_bgra = render_frame(&mut renderer, &mut gpu, &verse_params, Some("preview_osu_verse.png"));
        let kiai_bgra = render_frame(&mut renderer, &mut gpu, &kiai_params, Some("preview_osu_kiai.png"));

        let luma_at = |buf: &[u8], x: u32, y: u32| -> u8 {
            let idx = ((y * width + x) * 4) as usize;
            let b = buf[idx] as u32;
            let g = buf[idx + 1] as u32;
            let r = buf[idx + 2] as u32;
            ((r * 299 + g * 587 + b * 114) / 1000) as u8
        };

        let cx = width as f32 * 0.5;
        let cy = height as f32 * 0.5;
        let min_dim = width.min(height) as f32;
        let verse_disc_r = min_dim * verse_params.disc_radius_norm;
        let kiai_disc_r = min_dim * kiai_params.disc_radius_norm;
        let verse_ring_mid_r = verse_disc_r * (1.0 - 0.032);
        let kiai_ring_mid_r = kiai_disc_r * (1.0 - 0.032);

        let mut verse_pink_px = 0usize;
        let mut expanded_annulus_pink_px = 0usize;
        let mut expanded_annulus_total_px = 0usize;
        let mut verse_disc_min_luma = 255u8;
        let mut verse_disc_max_luma = 0u8;
        let mut verse_rim_white_px = 0usize;
        let mut verse_rim_total_px = 0usize;
        let mut kiai_rim_white_px = 0usize;
        let mut kiai_rim_total_px = 0usize;
        let mut verse_ray_bright_px = 0usize;
        let mut verse_ray_dark_px = 0usize;
        let mut verse_ray_clipped_px = 0usize;
        let mut verse_rim_seam_dark_px = 0usize;
        let mut verse_rim_seam_total_px = 0usize;
        let mut verse_ray_luma_sum = 0.0f64;
        let mut verse_ray_px = 0usize;
        let mut kiai_ray_luma_sum = 0.0f64;
        let mut kiai_ray_px = 0usize;
        let mut kiai_outer_crest_px = 0usize;
        let mut kiai_impact_white_px = 0usize;
        let mut kiai_impact_total_px = 0usize;
        let mut verse_stage_luma_sum = 0.0f64;
        let mut verse_stage_px = 0usize;
        let mut verse_stage_min_luma = 255u8;
        let mut verse_stage_max_luma = 0u8;
        let mut verse_stray_bright_dots = 0usize;
        let mut verse_left_luma_sum = 0.0f64;
        let mut verse_right_luma_sum = 0.0f64;
        let mut kiai_left_luma_sum = 0.0f64;
        let mut kiai_right_luma_sum = 0.0f64;
        let mut side_px_each = 0usize;
        let mut top_bottom_clipped_bars = 0usize;

        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let vb = verse_bgra[idx] as u32;
                let vg = verse_bgra[idx + 1] as u32;
                let vr = verse_bgra[idx + 2] as u32;
                let vluma = ((vr * 299 + vg * 587 + vb * 114) / 1000) as u8;

                let kb = kiai_bgra[idx] as u32;
                let kg = kiai_bgra[idx + 1] as u32;
                let kr = kiai_bgra[idx + 2] as u32;
                let kluma = ((kr * 299 + kg * 587 + kb * 114) / 1000) as u8;

                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let dist = dx.hypot(dy);

                if dist < verse_disc_r * 0.88 {
                    if vr > vg + 70 && vb > vg + 25 {
                        verse_pink_px += 1;
                    }
                    verse_disc_min_luma = verse_disc_min_luma.min(vluma);
                    verse_disc_max_luma = verse_disc_max_luma.max(vluma);
                }
                if dist > min_dim * 0.245 && dist < min_dim * 0.288 {
                    expanded_annulus_total_px += 1;
                    if vr > vg + 70 && vb > vg + 25 {
                        expanded_annulus_pink_px += 1;
                    }
                }
                if (dist - verse_ring_mid_r).abs() < verse_disc_r * 0.015 {
                    verse_rim_total_px += 1;
                    if vr >= 245 && vg >= 245 && vb >= 245 {
                        verse_rim_white_px += 1;
                    }
                }
                if (dist - kiai_ring_mid_r).abs() < kiai_disc_r * 0.015 {
                    kiai_rim_total_px += 1;
                    if kr >= 245 && kg >= 245 && kb >= 245 {
                        kiai_rim_white_px += 1;
                    }
                }
                // Immediately outside the white ring (+2..+5 px), touching constant-width bars
                // must form a continuous silky translucent white skirt with zero dark picket-fence gaps.
                if dist > verse_disc_r + 2.0 && dist < verse_disc_r + 5.0 {
                    verse_rim_seam_total_px += 1;
                    if vluma < 65 {
                        verse_rim_seam_dark_px += 1;
                    }
                }
                if dist > verse_disc_r * 1.04 && dist < verse_disc_r + min_dim * 0.14 {
                    verse_ray_luma_sum += vluma as f64;
                    verse_ray_px += 1;
                    // Verse (0.5x amplitude, visAlpha=0.50 -> 0.10 per round) renders crisp
                    // translucent white stepped layers rather than clipped solid white.
                    if vr >= 72 && vg >= 70 && vb >= 78 && vr.abs_diff(vg) <= 32 {
                        verse_ray_bright_px += 1;
                    } else if vluma < 52 {
                        verse_ray_dark_px += 1;
                    }
                    if vr >= 245 && vg >= 245 && vb >= 245 {
                        verse_ray_clipped_px += 1;
                    }
                }
                if dist > kiai_disc_r * 1.04 && dist < kiai_disc_r + min_dim * 0.16 {
                    kiai_ray_luma_sum += kluma as f64;
                    kiai_ray_px += 1;
                }
                if dist > kiai_disc_r + min_dim * 0.095 && dist < kiai_disc_r + min_dim * 0.16 {
                    if kluma >= 115 {
                        kiai_outer_crest_px += 1;
                    }
                }
                if (dist - kiai_disc_r * kiai_params.impact_scale).abs() < 2.2 {
                    kiai_impact_total_px += 1;
                    if kr >= 235 && kg >= 225 && kb >= 235 {
                        kiai_impact_white_px += 1;
                    }
                }
                if dist > verse_disc_r + min_dim * 0.185 {
                    verse_stage_luma_sum += vluma as f64;
                    verse_stage_px += 1;
                    verse_stage_min_luma = verse_stage_min_luma.min(vluma);
                    verse_stage_max_luma = verse_stage_max_luma.max(vluma);
                    if vluma > 85 {
                        verse_stray_bright_dots += 1;
                    }
                }
                if y >= height / 5 && y < height * 4 / 5 {
                    if x < width / 10 {
                        verse_left_luma_sum += vluma as f64;
                        kiai_left_luma_sum += kluma as f64;
                        side_px_each += 1;
                    } else if x >= width * 9 / 10 {
                        verse_right_luma_sum += vluma as f64;
                        kiai_right_luma_sum += kluma as f64;
                    }
                }
                if (y == 0 || y == height - 1)
                    && dx.abs() < 180.0
                    && ((vr >= 235 && vg >= 235 && vb >= 235)
                        || (kr >= 235 && kg >= 235 && kb >= 235))
                {
                    top_bottom_clipped_bars += 1;
                }
            }
        }

        // 1. Larger center circle (0.315 * minDim in Verse, 0.328 * minDim in Kiai) + crisp white rim.
        assert!(
            verse_pink_px > 120_000,
            "larger osu! cookie interior must render vibrant pink pixels, got {verse_pink_px}"
        );
        assert!(
            expanded_annulus_total_px > 10_000
                && expanded_annulus_pink_px > expanded_annulus_total_px * 95 / 100,
            "expanded disc annulus (0.245..0.288 * minDim) must be solid pink interior ({expanded_annulus_pink_px}/{expanded_annulus_total_px})"
        );
        assert!(
            verse_disc_max_luma.saturating_sub(verse_disc_min_luma) >= 18,
            "in-disc gradient + hollow TrianglesV2 must create real interior luminance variation (min={verse_disc_min_luma}, max={verse_disc_max_luma})"
        );
        assert!(
            verse_rim_total_px > 100 && verse_rim_white_px > verse_rim_total_px * 9 / 10,
            "verse pure-white osu! outer ring at r=0.315*minDim must stay crisp white ({verse_rim_white_px}/{verse_rim_total_px})"
        );
        assert!(
            kiai_rim_total_px > 100 && kiai_rim_white_px > kiai_rim_total_px * 9 / 10,
            "kiai pure-white osu! outer ring at r=0.328*minDim must stay crisp white ({kiai_rim_white_px}/{kiai_rim_total_px})"
        );
        assert_eq!(
            top_bottom_clipped_bars, 0,
            "verse and kiai 200x5 sunburst rays must stay framed without top/bottom viewport clipping"
        );

        // 2. Authentic edge-to-edge translucent white 200x5 LogoVisualisation + Kiai lift.
        assert!(
            verse_rim_seam_total_px > 1000 && verse_rim_seam_dark_px == 0,
            "adjacent bars must touch seamlessly right outside the white ring with zero picket-fence dark gaps ({verse_rim_seam_dark_px}/{verse_rim_seam_total_px})"
        );
        assert!(
            verse_ray_bright_px > 2000 && verse_ray_dark_px > 5000,
            "verse 200x5 translucent white fan must show crisp neutral-white layers against dark stage (bright={verse_ray_bright_px}, dark={verse_ray_dark_px})"
        );
        assert_eq!(
            verse_ray_clipped_px, 0,
            "verse translucent white bars (0.20 * 0.50 per round) must not clip to harsh solid white, got {verse_ray_clipped_px} clipped pixels"
        );
        let verse_ray_mean = verse_ray_luma_sum / (verse_ray_px.max(1) as f64);
        let kiai_ray_mean = kiai_ray_luma_sum / (kiai_ray_px.max(1) as f64);
        assert!(
            kiai_ray_mean > verse_ray_mean + 25.0 && kiai_outer_crest_px > 1500,
            "kiai 1.0x sunburst + MenuGlow must be strongly brighter and extend further outward than 0.5x verse (verse={verse_ray_mean:.1}, kiai={kiai_ray_mean:.1}, kiai_outer_crest_px={kiai_outer_crest_px})"
        );
        assert!(
            kiai_impact_total_px > 100 && kiai_impact_white_px > kiai_impact_total_px * 85 / 100,
            "kiai impactContainer shock ring must render crisp pure-white ring ({kiai_impact_white_px}/{kiai_impact_total_px})"
        );

        let verse_left_luma = verse_left_luma_sum / (side_px_each.max(1) as f64);
        let verse_right_luma = verse_right_luma_sum / (side_px_each.max(1) as f64);
        let kiai_left_luma = kiai_left_luma_sum / (side_px_each.max(1) as f64);
        let kiai_right_luma = kiai_right_luma_sum / (side_px_each.max(1) as f64);
        assert!(
            verse_left_luma < 24.0 && verse_right_luma < 24.0,
            "verse outer left/right edges must stay deep obsidian-indigo (left={verse_left_luma:.1}, right={verse_right_luma:.1})"
        );
        assert!(
            kiai_left_luma > verse_left_luma + 18.0 && kiai_right_luma > verse_right_luma + 18.0,
            "kiai MenuSideFlashes must brighten both left and right edges (verse L/R={verse_left_luma:.1}/{verse_right_luma:.1}, kiai L/R={kiai_left_luma:.1}/{kiai_right_luma:.1})"
        );

        let verse_stage_mean_luma = verse_stage_luma_sum / (verse_stage_px.max(1) as f64);
        assert!(
            verse_stage_mean_luma > 5.0 && verse_stage_mean_luma < 28.0,
            "verse outer osu!lazer stage must remain calm deep obsidian-indigo, got mean_luma={verse_stage_mean_luma:.1}"
        );
        assert!(
            verse_stage_max_luma.saturating_sub(verse_stage_min_luma) >= 10,
            "full-stage TrianglesV2 must remain cleanly visible in verse stage (min={verse_stage_min_luma}, max={verse_stage_max_luma})"
        );

        // 3. Zero center-emanating particles / isolated bright sparkle dots in dark mid-outer stage
        // where triangles are absent. A stray ~2px circular mote spikes brightly inside an 11x11
        // box whose entire perimeter is uniform dark background (max_perim - min_perim <= 20),
        // whereas triangle edges and crossings always extend brightly across the box perimeter.
        assert_eq!(
            verse_stray_bright_dots, 0,
            "verse mid-outer stage beyond sunburst must have zero stray bright sparkle dots (luma > 85), got {verse_stray_bright_dots}"
        );
        let count_isolated_sparkles = |buf: &[u8], min_r: f32| -> usize {
            let mut count = 0usize;
            for y in 6..(height - 6) {
                for x in (width * 14 / 100)..(width * 86 / 100) {
                    let dx = x as f32 + 0.5 - cx;
                    let dy = y as f32 + 0.5 - cy;
                    if dx.hypot(dy) <= min_r {
                        continue;
                    }
                    let c = luma_at(buf, x, y);
                    if c < 75 {
                        continue;
                    }
                    let mut max_perim = 0u8;
                    let mut min_perim = 255u8;
                    for d in -5..=5i32 {
                        for p in [
                            luma_at(buf, (x as i32 + d) as u32, y - 5),
                            luma_at(buf, (x as i32 + d) as u32, y + 5),
                            luma_at(buf, x - 5, (y as i32 + d) as u32),
                            luma_at(buf, x + 5, (y as i32 + d) as u32),
                        ] {
                            max_perim = max_perim.max(p);
                            min_perim = min_perim.min(p);
                        }
                    }
                    if max_perim.saturating_sub(min_perim) <= 20
                        && c.saturating_sub(max_perim) >= 35
                    {
                        count += 1;
                    }
                }
            }
            count
        };
        let verse_sparkles = count_isolated_sparkles(&verse_bgra, verse_disc_r + min_dim * 0.185);
        let kiai_sparkles = count_isolated_sparkles(&kiai_bgra, kiai_disc_r + min_dim * 0.205);
        assert_eq!(
            verse_sparkles, 0,
            "verse dark mid-outer stage must have zero isolated sparkle dots, got {verse_sparkles}"
        );
        assert_eq!(
            kiai_sparkles, 0,
            "kiai dark mid-outer stage must have zero isolated sparkle dots, got {kiai_sparkles}"
        );

        // Behavioral check 4: `has_artwork = true` prepares dark interior instead of pink cookie.
        let mut art_params = verse_params;
        art_params.has_artwork = true;
        art_params.flash_alpha = 0.0;
        let art_bgra = render_frame(&mut renderer, &mut gpu, &art_params, None);
        let center_idx = (((height / 2) * width + (width / 2)) * 4) as usize;
        assert!(
            art_bgra[center_idx + 2] < 120 && verse_bgra[center_idx + 2] > 180,
            "has_artwork=true must drop bright osu pink interior (center red: pink={}, artwork={})",
            verse_bgra[center_idx + 2],
            art_bgra[center_idx + 2]
        );

        // Behavioral check 5: scrolling tri_scroll_bg & tri_scroll_disc visibly animates triangles.
        let mut scrolled_params = kiai_params;
        scrolled_params.tri_scroll_bg += 0.65;
        scrolled_params.tri_scroll_disc += 0.75;
        let scroll_bgra = render_frame(&mut renderer, &mut gpu, &scrolled_params, None);
        let tri_diff = kiai_bgra
            .chunks_exact(4)
            .zip(scroll_bgra.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 14
            })
            .count();
        assert!(
            tri_diff > 4000,
            "advancing tri_scroll_bg and tri_scroll_disc must visibly animate triangles, got {tri_diff} changed pixels"
        );

        // Behavioral check 6: toggleable AudioLink reactivity on background rising hollow triangles.
        let tri_al_off_params = OsuLazerParams {
            tri_audiolink_enabled: false,
            audiolink_bands: [0.95, 0.90, 0.85, 0.80],
            ..verse_params
        };
        let tri_al_on_params = OsuLazerParams {
            tri_audiolink_enabled: true,
            audiolink_bands: [0.95, 0.90, 0.85, 0.80],
            ..verse_params
        };
        let tri_al_quiet_params = OsuLazerParams {
            tri_audiolink_enabled: true,
            audiolink_bands: [0.0; 4],
            ..verse_params
        };

        let tri_al_off_bgra = render_frame(
            &mut renderer,
            &mut gpu,
            &tri_al_off_params,
            Some("preview_osu_tri_al_off.png"),
        );
        let tri_al_on_bgra = render_frame(
            &mut renderer,
            &mut gpu,
            &tri_al_on_params,
            Some("preview_osu_tri_al_on.png"),
        );
        let tri_al_quiet_bgra =
            render_frame(&mut renderer, &mut gpu, &tri_al_quiet_params, None);

        assert_eq!(
            tri_al_quiet_bgra, tri_al_off_bgra,
            "AudioLink triangles ON with zero flux must remain pixel-identical to OFF"
        );

        let mut al_off_stage_luma_sum = 0.0f64;
        let mut al_on_stage_luma_sum = 0.0f64;
        let mut al_off_stage_max_luma = 0u8;
        let mut al_on_stage_max_luma = 0u8;
        let mut al_stage_px = 0usize;
        let mut al_brightened_px = 0usize;
        let mut al_on_hue_rose = 0usize;
        let mut al_on_hue_cyan = 0usize;
        let mut al_on_hue_violet = 0usize;
        let mut al_on_hue_champagne = 0usize;
        let mut al_off_chroma_px = 0usize;
        let mut al_on_chroma_px = 0usize;
        let mut center_cookie_diff_px = 0usize;
        let mut white_rim_diff_px = 0usize;

        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let ob = tri_al_off_bgra[idx] as i32;
                let og = tri_al_off_bgra[idx + 1] as i32;
                let or = tri_al_off_bgra[idx + 2] as i32;
                let oluma = ((or * 299 + og * 587 + ob * 114) / 1000) as u8;

                let nb = tri_al_on_bgra[idx] as i32;
                let ng = tri_al_on_bgra[idx + 1] as i32;
                let nr = tri_al_on_bgra[idx + 2] as i32;
                let nluma = ((nr * 299 + ng * 587 + nb * 114) / 1000) as u8;

                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let dist = dx.hypot(dy);

                if dist < verse_disc_r * 0.88 && (ob != nb || og != ng || or != nr) {
                    center_cookie_diff_px += 1;
                }
                if (dist - verse_ring_mid_r).abs() < verse_disc_r * 0.015
                    && (ob != nb || og != ng || or != nr)
                {
                    white_rim_diff_px += 1;
                }
                if dist > verse_disc_r + min_dim * 0.185 {
                    al_stage_px += 1;
                    al_off_stage_luma_sum += oluma as f64;
                    al_on_stage_luma_sum += nluma as f64;
                    al_off_stage_max_luma = al_off_stage_max_luma.max(oluma);
                    al_on_stage_max_luma = al_on_stage_max_luma.max(nluma);

                    let o_chroma = or.max(og).max(ob) - or.min(og).min(ob);
                    let n_chroma = nr.max(ng).max(nb) - nr.min(ng).min(nb);
                    if o_chroma >= 24 {
                        al_off_chroma_px += 1;
                    }
                    if n_chroma >= 24 {
                        al_on_chroma_px += 1;
                    }

                    let dr = nr - or;
                    let dg = ng - og;
                    let db = nb - ob;
                    if nluma >= oluma.saturating_add(16) {
                        al_brightened_px += 1;
                        if dr > dg + 12 && dr > db + 4 {
                            al_on_hue_rose += 1;
                        } else if db > dr + 12 && dg > dr + 10 {
                            al_on_hue_cyan += 1;
                        } else if db > dg + 10 && dr > dg + 4 {
                            al_on_hue_violet += 1;
                        } else if dr >= dg && dg > db + 4 {
                            al_on_hue_champagne += 1;
                        }
                    }
                }
            }
        }

        let al_off_mean = al_off_stage_luma_sum / (al_stage_px.max(1) as f64);
        let al_on_mean = al_on_stage_luma_sum / (al_stage_px.max(1) as f64);
        let active_hue_buckets = [
            al_on_hue_rose,
            al_on_hue_cyan,
            al_on_hue_violet,
            al_on_hue_champagne,
        ]
        .into_iter()
        .filter(|&n| n >= 200)
        .count();

        println!(
            "[viz_shaders_gpu] tri_audiolink off vs on: mean_luma={al_off_mean:.2}->{al_on_mean:.2}, max_luma={al_off_stage_max_luma}->{al_on_stage_max_luma}, brightened_px={al_brightened_px}, chroma_px={al_off_chroma_px}->{al_on_chroma_px}, hue_px=(rose={al_on_hue_rose}, cyan={al_on_hue_cyan}, violet={al_on_hue_violet}, champagne={al_on_hue_champagne}), cookie_diff={center_cookie_diff_px}, rim_diff={white_rim_diff_px}"
        );

        assert_eq!(
            center_cookie_diff_px, 0,
            "center pink cookie must remain pixel-identical when toggling AudioLink triangles"
        );
        assert_eq!(
            white_rim_diff_px, 0,
            "white osu! rim must remain pixel-identical when toggling AudioLink triangles"
        );
        assert!(
            al_on_mean > al_off_mean + 2.5
                && al_on_stage_max_luma >= al_off_stage_max_luma.saturating_add(30)
                && al_brightened_px > 5_000,
            "AudioLink triangles ON must strictly brighten outer stage triangles (mean {al_off_mean:.2}->{al_on_mean:.2}, max {al_off_stage_max_luma}->{al_on_stage_max_luma}, brightened_px={al_brightened_px})"
        );
        assert!(
            al_on_chroma_px > al_off_chroma_px + 5_000 && active_hue_buckets >= 3,
            "AudioLink triangles ON must produce multi-hue chromatic spread (chroma {al_off_chroma_px}->{al_on_chroma_px}, active_hue_buckets={active_hue_buckets}: rose={al_on_hue_rose}, cyan={al_on_hue_cyan}, violet={al_on_hue_violet}, champagne={al_on_hue_champagne})"
        );

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn all_viz_shaders_compile_zero_warnings_under_sm40_and_sm50() {
        use crate::viz_shader_cache::{compile_hlsl_with_warnings, shader_cache_file_name};

        for profile in [ShaderProfile::Sm40, ShaderProfile::Sm50] {
            let jobs = prewarm_jobs_for_profile(profile);
            assert_eq!(jobs.len(), 5, "expected 1 VS + 4 PS shaders for {profile:?}");
            for (idx, (label, src, name, target)) in jobs.iter().enumerate() {
                if idx == 0 {
                    assert_eq!(*target, profile.vs_target_nul());
                } else {
                    assert_eq!(*target, profile.ps_target_nul());
                }
                let (bc, warnings) = compile_hlsl_with_warnings(src, name, target)
                    .unwrap_or_else(|e| panic!("{label} ({profile:?}) compile failed: {e}"));
                assert!(bc.len() > 64);
                assert!(
                    warnings.trim().is_empty(),
                    "{label} ({profile:?}) emitted HLSL warnings:\n{warnings}"
                );
            }
        }

        let j40 = prewarm_jobs_for_profile(ShaderProfile::Sm40);
        let j50 = prewarm_jobs_for_profile(ShaderProfile::Sm50);
        for ((k40, s40, _, t40), (k50, s50, _, t50)) in j40.iter().zip(j50.iter()) {
            let sk40 = ShaderProfile::Sm40.scoped_cache_key(k40);
            let sk50 = ShaderProfile::Sm50.scoped_cache_key(k50);
            assert_ne!(sk40, sk50);
            assert_ne!(
                shader_cache_file_name(&sk40, t40, s40),
                shader_cache_file_name(&sk50, t50, s50)
            );
        }
    }
}
