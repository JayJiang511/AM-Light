#![cfg(target_os = "windows")]

//! Native Direct3D 11 HLSL AudioLink GPU bus and visualizer engine inspired by
//! `llealloo/audiolink`.
//!
//! Streams a live `128 x 16` `RGBA32F` dynamic texture (`_AudioTexture`) containing
//! 4-band derivative/fluctuation 128-frame delay histories, 128-bin logarithmic DFT, triggered
//! stereo waveform, Chronotensity phase clocks, Theme Colors, and a ColorChord harmonic strip
//! into eight distinct HLSL pixel shaders executing inside an isolated `ID3DDeviceContextState`.

use crate::plugins::viz_plugin::{
    compute_viz_source_hash, is_valid_hlsl_identifier, VizGuardLock, VizPluginDescriptor,
    MAX_VIZ_FEEDBACK_H, MAX_VIZ_FEEDBACK_W, MAX_VIZ_USER_PARAMS,
};
use crate::theme::Color;
use crate::viz_shader_cache::{
    check_device_removed, get_or_compile_hlsl, get_or_compile_hlsl_with_entry,
    pick_render_surface_format, try_get_or_compile_hlsl_async,
    try_get_or_compile_hlsl_async_with_err, D3D11ContextIsolation, PrewarmShaderJob,
    ShaderCacheStatus, ShaderProfile,
};
use std::path::{Path, PathBuf};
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
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE,
    D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_FORMAT_SUPPORT_RENDER_TARGET, D3D11_FORMAT_SUPPORT_SHADER_LOAD,
    D3D11_FORMAT_SUPPORT_SHADER_SAMPLE, D3D11_FORMAT_SUPPORT_TEXTURE2D, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_WRITE_DISCARD, D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGISurface;

// ============================================================================
// Public Demo & Curved Stage Screen Background Enums
// ============================================================================

/// Selectable AudioLink visualizer demo driven by `_AudioTexture` / `AudioLinkBus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioLinkDemo {
    /// 3D concert arena stage with curved fine-square-pixel LED wall, ambient LED strips, glossy floor, and moving spotlights.
    CurvedStage,
    /// 3D octagonal portal tunnel where depth indexes 128-frame AudioLink delay rows + ChronoTime twist.
    PulseTunnel,
    /// 3D perspective horizon ridge terrain sampling delayed 4-band & DFT history + radiant ColorChord sun.
    ChronoTerrain,
    /// Geometric hexagonal AudioLink LED wall driven by radial delay rings + ColorChord strip + live Bus HUD.
    ColorChordMatrix,
    /// Minimalist 30px-tall rigid horizontal light-conduit bars with traveling luminous derivative segments.
    MinimalLines,
    /// Architectural topographic contour elevation print sculpted by delayed derivative pulses.
    ContourLines,
    /// Pure geometric concentric ripple circles launched outward by per-band transient fluctuations.
    ConcentricRings,
    /// Soft restrained architectural indirect cove/wall-wash ambient lighting breathing with flux.
    AmbientLights,
    /// Stage lighting rig rendered in `visualizers.rs` driven by `AudioLinkBus` derivative pulses.
    StageLights,
    /// Clockwork orbital timepiece rendered in `visualizers.rs` driven by `AudioLinkBus` Chronotensity.
    ClockworkOrbit,
    /// Reactor core visualizer rendered in `visualizers.rs` ("反应堆芯").
    ReactorCore,
    /// Silk wave backdrop rendered in `visualizers.rs` ("丝绸波纹").
    SilkBackdrop,
    /// Classic WMP Alchemy plasma ribbons rendered in `visualizers.rs` ("XP 炼金").
    WmpAlchemy,
}

impl AudioLinkDemo {
    pub const ALL: [AudioLinkDemo; 13] = [
        Self::CurvedStage,
        Self::PulseTunnel,
        Self::ChronoTerrain,
        Self::ColorChordMatrix,
        Self::MinimalLines,
        Self::ContourLines,
        Self::ConcentricRings,
        Self::AmbientLights,
        Self::StageLights,
        Self::ClockworkOrbit,
        Self::ReactorCore,
        Self::SilkBackdrop,
        Self::WmpAlchemy,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::CurvedStage => Self::PulseTunnel,
            Self::PulseTunnel => Self::ChronoTerrain,
            Self::ChronoTerrain => Self::ColorChordMatrix,
            Self::ColorChordMatrix => Self::MinimalLines,
            Self::MinimalLines => Self::ContourLines,
            Self::ContourLines => Self::ConcentricRings,
            Self::ConcentricRings => Self::AmbientLights,
            Self::AmbientLights => Self::StageLights,
            Self::StageLights => Self::ClockworkOrbit,
            Self::ClockworkOrbit => Self::ReactorCore,
            Self::ReactorCore => Self::SilkBackdrop,
            Self::SilkBackdrop => Self::WmpAlchemy,
            Self::WmpAlchemy => Self::CurvedStage,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::CurvedStage => Self::WmpAlchemy,
            Self::PulseTunnel => Self::CurvedStage,
            Self::ChronoTerrain => Self::PulseTunnel,
            Self::ColorChordMatrix => Self::ChronoTerrain,
            Self::MinimalLines => Self::ColorChordMatrix,
            Self::ContourLines => Self::MinimalLines,
            Self::ConcentricRings => Self::ContourLines,
            Self::AmbientLights => Self::ConcentricRings,
            Self::StageLights => Self::AmbientLights,
            Self::ClockworkOrbit => Self::StageLights,
            Self::ReactorCore => Self::ClockworkOrbit,
            Self::SilkBackdrop => Self::ReactorCore,
            Self::WmpAlchemy => Self::SilkBackdrop,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CurvedStage => "曲面舞台",
            Self::PulseTunnel => "脉冲隧道",
            Self::ChronoTerrain => "声链地形",
            Self::ColorChordMatrix => "色弦矩阵",
            Self::MinimalLines => "纯线波纹",
            Self::ContourLines => "等高线谱",
            Self::ConcentricRings => "同心圆脉冲",
            Self::AmbientLights => "氛围灯影",
            Self::StageLights => "绘光舞台",
            Self::ClockworkOrbit => "时计星轨",
            Self::ReactorCore => "反应堆芯",
            Self::SilkBackdrop => "丝绸波纹",
            Self::WmpAlchemy => "XP 炼金",
        }
    }

    pub const fn is_gpu_shader(self) -> bool {
        self.gpu_slot().is_some()
    }

    pub(crate) const fn gpu_slot(self) -> Option<usize> {
        match self {
            Self::CurvedStage => Some(0),
            Self::PulseTunnel => Some(1),
            Self::ChronoTerrain => Some(2),
            Self::ColorChordMatrix => Some(3),
            Self::MinimalLines => Some(4),
            Self::ContourLines => Some(5),
            Self::ConcentricRings => Some(6),
            Self::AmbientLights => Some(7),
            Self::StageLights
            | Self::ClockworkOrbit
            | Self::ReactorCore
            | Self::SilkBackdrop
            | Self::WmpAlchemy => None,
        }
    }
}

/// Switchable LED video-wall visual program for [`AudioLinkDemo::CurvedStage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum CurvedStageBg {
    #[default]
    ColorChordWave = 0,
    SpectrumGrid = 1,
    PulseMatrix = 2,
    ContourNebula = 3,
}

impl CurvedStageBg {
    pub const ALL: [CurvedStageBg; 4] = [
        Self::ColorChordWave,
        Self::SpectrumGrid,
        Self::PulseMatrix,
        Self::ContourNebula,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::ColorChordWave => Self::SpectrumGrid,
            Self::SpectrumGrid => Self::PulseMatrix,
            Self::PulseMatrix => Self::ContourNebula,
            Self::ContourNebula => Self::ColorChordWave,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ColorChordWave => "大屏 · 色弦波浪",
            Self::SpectrumGrid => "大屏 · 频谱柱阵",
            Self::PulseMatrix => "大屏 · 脉冲矩阵",
            Self::ContourNebula => "大屏 · 星云等高",
        }
    }
}

// ============================================================================
// AudioLink Texture Bus Constants & Color Helpers
// ============================================================================

pub const AUDIOLINK_WIDTH: usize = 128;
pub const AUDIOLINK_HEIGHT: usize = 16;
pub const AUDIOLINK_TEXEL_COUNT: usize = AUDIOLINK_WIDTH * AUDIOLINK_HEIGHT;

const ROW_BASS: usize = 0;
const ROW_LOWMIDS: usize = 1;
const ROW_HIGHMIDS: usize = 2;
const ROW_TREBLE: usize = 3;
const ROW_DFT: usize = 4;
const ROW_WAVEFORM: usize = 5;
const ROW_CHRONOTENSITY: usize = 6;
const ROW_THEME_COLORS: usize = 7;
const ROW_CCSTRIP: usize = 8;
/// CPU pre-convolved 5-tap Gaussian smoothed copies of Rows 0..3 stored in unused Rows 9..12.
/// Cuts GPU pixel-shader `_AudioTexture.Load()` pressure by 5x with identical filter output.
const ROW_BASS_SMOOTH: usize = 9;

/// Fixed 60 Hz delay-line shift period so wave travel speed matches across 60 / 120 / 144 Hz monitors.
const DELAY_SHIFT_PERIOD_SEC: f32 = 1.0 / 60.0;
const DELAY_SHIFT_EPS: f32 = 1e-6;
const SILENCE_SNAP: f32 = 1e-4;

/// 64-bin log-spectrum (28 Hz .. 18.5 kHz) splits matching AudioLink 4-band boundaries:
/// Bass (20-160 Hz), Low-Mids (160-700 Hz), High-Mids (700-3500 Hz), Treble (3.5-18 kHz).
const BAND_BIN_RANGES: [(usize, usize); 4] = [(0, 17), (17, 32), (32, 48), (48, 64)];

#[inline]
fn clean_f32(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

#[inline]
fn snap_zero(v: f32) -> f32 {
    if v.abs() < SILENCE_SNAP {
        0.0
    } else {
        v
    }
}

#[inline]
fn turn_hue(h: f32, deg: f32) -> f32 {
    (h + deg).rem_euclid(360.0)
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

fn hsv_to_rgb_deg(h_deg: f32, s: f32, v: f32) -> [f32; 3] {
    let h = clean_f32(h_deg, 0.0).rem_euclid(360.0);
    let s = clean_f32(s, 0.0).clamp(0.0, 1.0);
    let v = clean_f32(v, 0.0).clamp(0.0, 1.0);
    let c = v * s;
    let hp = h / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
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

/// Direct port of `AudioLinkCCtoRGB` from `AudioLink.cginc` (perceptual ColorChord note wheel:
/// YELLOW -> RED -> BLUE -> YELLOW across 12 semitones / 24 quarter-tone bins).
fn audiolink_cc_to_rgb(bin: f32, intensity: f32, root_note: i32) -> [f32; 3] {
    const AUDIOLINK_EXPBINS: f32 = 24.0;
    let mut note = (bin / AUDIOLINK_EXPBINS) * 12.0;
    note = (4.0 - note + (root_note as f32)).rem_euclid(12.0);
    let hue = if note < 4.0 {
        note / 24.0
    } else if note < 8.0 {
        (note - 2.0) / 12.0
    } else {
        (note - 4.0) / 8.0
    };
    let val = (intensity - 0.1).clamp(0.0, 1.0);
    hsv_to_rgb_deg(hue.rem_euclid(1.0) * 360.0, 0.96, val)
}

/// Derives AudioLink's 4 Theme Colors (`ThemeColor0..3`) from a cover/UI accent with guaranteed
/// dark-studio luminous separation across Bass, Low-Mid, High-Mid, and Treble accents.
fn derive_theme_colors(accent: Color) -> [[f32; 4]; 4] {
    let (raw_h, raw_s, _) = rgb_to_hsv(accent.r, accent.g, accent.b);
    let base_h = if raw_s < 0.14 { 196.0 } else { raw_h };
    let base_s = if raw_s < 0.14 {
        0.84
    } else {
        raw_s.clamp(0.72, 0.94)
    };

    let c0 = hsv_to_rgb_deg(base_h, base_s, 0.98);
    let c1 = hsv_to_rgb_deg(turn_hue(base_h, 194.0), 0.86, 0.96);
    let c2 = hsv_to_rgb_deg(turn_hue(base_h, -74.0), 0.84, 0.95);
    let c3 = hsv_to_rgb_deg(turn_hue(base_h, 42.0), 0.70, 1.00);
    [
        [c0[0], c0[1], c0[2], 1.0],
        [c1[0], c1[1], c1[2], 1.0],
        [c2[0], c2[1], c2[2], 1.0],
        [c3[0], c3[1], c3[2], 1.0],
    ]
}

fn find_waveform_trigger(wave_l: &[f32], wave_r: &[f32]) -> usize {
    let n = wave_l.len().min(wave_r.len());
    if n <= AUDIOLINK_WIDTH {
        return 0;
    }
    let search_limit = (n - AUDIOLINK_WIDTH).min(n / 2).max(1);
    let mut best_idx = 0usize;
    let mut best_slope = 0.0f32;
    for i in 1..search_limit {
        let prev = 0.5 * (clean_f32(wave_l[i - 1], 0.0) + clean_f32(wave_r[i - 1], 0.0));
        let curr = 0.5 * (clean_f32(wave_l[i], 0.0) + clean_f32(wave_r[i], 0.0));
        if prev <= 0.0 && curr > 0.004 {
            let slope = curr - prev;
            if slope > best_slope {
                best_slope = slope;
                best_idx = i;
            }
        }
    }
    best_idx
}

// ============================================================================
// AudioLinkBus (CPU-maintained 128 x 16 RGBA32F GPU Data Bus)
// ============================================================================

const FLUX_DEADZONE: f32 = 0.014;
const FLUX_PEAK_FLOOR: f32 = 0.035;
const FLUX_PEAK_INIT: f32 = 0.12;

/// Live `128 x 16` `RGBA32F` AudioLink GPU bus texture state.
pub struct AudioLinkBus {
    texels: Vec<[f32; 4]>,
    shift_acc: f32,
    time_sec: f64,
    active_blend: f32,
    fast_env: [f32; 4],
    slow_base: [f32; 4],
    prev_fast: [f32; 4],
    flux_peak: [f32; 4],
    pulse_out: [f32; 4],
    pulse_soft: [f32; 4],
    deriv_edge: [f32; 4],
    chrono_phase: [f64; 4],
    chrono_smooth_phase: [f64; 4],
    dft_smooth: [f32; AUDIOLINK_WIDTH],
    dft_peak: [f32; AUDIOLINK_WIDTH],
    cc_strip_smooth: [[f32; 4]; AUDIOLINK_WIDTH],
    theme_colors: [[f32; 4]; 4],
    theme_initialized: bool,
    pending_head: [[f32; 4]; 4],
    pending_has_sample: bool,
    curved_stage_bg: CurvedStageBg,
}

impl Default for AudioLinkBus {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioLinkBus {
    pub fn new() -> Self {
        let mut bus = Self {
            texels: vec![[0.0; 4]; AUDIOLINK_TEXEL_COUNT],
            shift_acc: 0.0,
            time_sec: 0.0,
            active_blend: 0.0,
            fast_env: [0.0; 4],
            slow_base: [0.0; 4],
            prev_fast: [0.0; 4],
            flux_peak: [FLUX_PEAK_INIT; 4],
            pulse_out: [0.0; 4],
            pulse_soft: [0.0; 4],
            deriv_edge: [0.0; 4],
            chrono_phase: [0.0; 4],
            chrono_smooth_phase: [0.0; 4],
            dft_smooth: [0.0; AUDIOLINK_WIDTH],
            dft_peak: [0.0; AUDIOLINK_WIDTH],
            cc_strip_smooth: [[0.0; 4]; AUDIOLINK_WIDTH],
            theme_colors: derive_theme_colors(Color::rgb(250, 45, 72)),
            theme_initialized: false,
            pending_head: [[0.0; 4]; 4],
            pending_has_sample: false,
            curved_stage_bg: CurvedStageBg::ColorChordWave,
        };
        bus.write_theme_row();
        bus
    }

    pub fn reset(&mut self) {
        self.texels.fill([0.0; 4]);
        self.shift_acc = 0.0;
        self.time_sec = 0.0;
        self.active_blend = 0.0;
        self.fast_env = [0.0; 4];
        self.slow_base = [0.0; 4];
        self.prev_fast = [0.0; 4];
        self.flux_peak = [FLUX_PEAK_INIT; 4];
        self.pulse_out = [0.0; 4];
        self.pulse_soft = [0.0; 4];
        self.deriv_edge = [0.0; 4];
        self.chrono_phase = [0.0; 4];
        self.chrono_smooth_phase = [0.0; 4];
        self.dft_smooth = [0.0; AUDIOLINK_WIDTH];
        self.dft_peak = [0.0; AUDIOLINK_WIDTH];
        self.cc_strip_smooth = [[0.0; 4]; AUDIOLINK_WIDTH];
        self.theme_colors = derive_theme_colors(Color::rgb(250, 45, 72));
        self.theme_initialized = false;
        self.pending_head = [[0.0; 4]; 4];
        self.pending_has_sample = false;
        self.write_theme_row();
    }

    #[inline]
    fn write_texel(&mut self, x: usize, y: usize, val: [f32; 4]) {
        self.texels[y * AUDIOLINK_WIDTH + x] = val;
    }

    fn write_theme_row(&mut self) {
        for x in 0..4 {
            self.write_texel(x, ROW_THEME_COLORS, self.theme_colors[x]);
        }
    }

    /// Advances the AudioLink texture bus by `dt` seconds, extracting per-band positive
    /// derivative / fluctuation flux into the 4-band 128-frame 60 Hz delay history, and updating
    /// the 128-bin DFT, triggered stereo waveform, Chronotensity clocks, Theme Colors, and
    /// ColorChord harmonic strip.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f32,
        active: bool,
        spec_l_64: &[f32; 64],
        spec_r_64: &[f32; 64],
        wave_l: &[f32],
        wave_r: &[f32],
        _beat_pulse: f32,
        beat_phase: f32,
        bpm: f32,
        accent: Color,
    ) {
        let dt = clean_f32(dt, DELAY_SHIFT_PERIOD_SEC).clamp(0.0, 0.1);
        let beat_phase = clean_f32(beat_phase, 0.0).rem_euclid(1.0);
        let bpm_norm = (clean_f32(bpm, 120.0).clamp(0.0, 300.0)) / 240.0;

        // 1. Update Theme Colors (Row 7)
        let target_theme = derive_theme_colors(accent);
        if !self.theme_initialized {
            self.theme_colors = target_theme;
            self.theme_initialized = true;
        } else {
            let k = 1.0 - (-dt * 4.5).exp();
            for i in 0..4 {
                for ch in 0..3 {
                    self.theme_colors[i][ch] +=
                        (target_theme[i][ch] - self.theme_colors[i][ch]) * k;
                }
                self.theme_colors[i][3] = 1.0;
            }
        }
        self.write_theme_row();

        // 2. Extract 4-band positive derivative / fluctuation flux (steady DC cancels to 0.0)
        let mut raw_bands = [0.0f32; 4];
        if active {
            for (b, &(lo, hi)) in BAND_BIN_RANGES.iter().enumerate() {
                let mut sum = 0.0f32;
                let count = (hi - lo).max(1) as f32;
                for i in lo..hi {
                    let l = clean_f32(spec_l_64[i], 0.0).clamp(0.0, 1.0);
                    let r = clean_f32(spec_r_64[i], 0.0).clamp(0.0, 1.0);
                    sum += 0.5 * (l + r);
                }
                raw_bands[b] = (sum / count).clamp(0.0, 1.0);
            }
        }

        let fast_k = 1.0 - (-dt / 0.014).exp();
        let slow_up_k = 1.0 - (-dt / 0.240).exp();
        let slow_down_k = 1.0 - (-dt / 0.180).exp();
        let slow_idle_k = 1.0 - (-dt / 0.110).exp();
        let peak_decay = (-dt / 2.4).exp();
        let peak_rise_k = 1.0 - (-dt / 0.060).exp();
        let pulse_atk_k = 1.0 - (-dt / 0.010).exp();
        let pulse_rel_k = 1.0 - (-dt / 0.068).exp();
        let soft_atk_k = 1.0 - (-dt / 0.022).exp();
        let soft_rel_k = 1.0 - (-dt / 0.130).exp();

        let mut head_texels = [[0.0f32; 4]; 4];
        for b in 0..4 {
            let raw = raw_bands[b];
            let prev_fast = self.prev_fast[b];
            let next_fast = snap_zero(self.fast_env[b] + (raw - self.fast_env[b]) * fast_k);
            self.fast_env[b] = next_fast;

            let slow_k = if !active {
                slow_idle_k
            } else if next_fast > self.slow_base[b] {
                slow_up_k
            } else {
                slow_down_k
            };
            self.slow_base[b] =
                snap_zero(self.slow_base[b] + (next_fast - self.slow_base[b]) * slow_k);

            self.flux_peak[b] = (self.flux_peak[b] * peak_decay).max(FLUX_PEAK_FLOOR);

            let (instant_flux, deriv_norm) = if active {
                let deriv = ((next_fast - prev_fast) / dt.max(0.004)).max(0.0) * 0.055;
                let excursion = (next_fast - self.slow_base[b]).max(0.0);
                let change = deriv * 0.65 + excursion * 0.95;

                let change_eff = (change - FLUX_DEADZONE).max(0.0);
                if change_eff > self.flux_peak[b] {
                    self.flux_peak[b] += (change_eff - self.flux_peak[b]) * peak_rise_k;
                }

                let denom = self.flux_peak[b].max(FLUX_PEAK_FLOOR);
                let flux = if change <= FLUX_DEADZONE {
                    0.0
                } else {
                    ((change - FLUX_DEADZONE) / denom).clamp(0.0, 1.0).powf(0.85)
                };
                let edge_deadzone = FLUX_DEADZONE * 0.75;
                let d_norm = if deriv <= edge_deadzone {
                    0.0
                } else {
                    ((deriv - edge_deadzone) / (denom * 0.85))
                        .clamp(0.0, 1.0)
                        .powf(0.85)
                };
                (flux, d_norm)
            } else {
                (0.0, 0.0)
            };

            self.prev_fast[b] = next_fast;
            self.deriv_edge[b] = snap_zero(deriv_norm);

            let pk = if instant_flux > self.pulse_out[b] {
                pulse_atk_k
            } else {
                pulse_rel_k
            };
            self.pulse_out[b] = snap_zero(
                (self.pulse_out[b] + (instant_flux - self.pulse_out[b]) * pk).clamp(0.0, 1.0),
            );

            let sk = if self.pulse_out[b] > self.pulse_soft[b] {
                soft_atk_k
            } else {
                soft_rel_k
            };
            self.pulse_soft[b] = snap_zero(
                (self.pulse_soft[b] + (self.pulse_out[b] - self.pulse_soft[b]) * sk)
                    .clamp(0.0, 1.0),
            );

            // Row 0..3 texel layout:
            //   .r = derivative/fluctuation pulse (0..1, steady audio -> 0.0)
            //   .g = sharpest leading-edge slope df/dt (0..1)
            //   .b = softened flux tail for ambient/glow shaders (0..1)
            //   .a = optional raw band magnitude metadata (never main .r driver)
            head_texels[b] = [
                self.pulse_out[b],
                self.deriv_edge[b],
                self.pulse_soft[b],
                snap_zero(raw),
            ];
        }

        // 3. Latch sub-60Hz peaks and shift Rows 0..3 strictly on the fixed 60 Hz cadence
        if !self.pending_has_sample {
            self.pending_head = head_texels;
            self.pending_has_sample = true;
        } else {
            for b in 0..4 {
                self.pending_head[b][0] = self.pending_head[b][0].max(head_texels[b][0]);
                self.pending_head[b][1] = self.pending_head[b][1].max(head_texels[b][1]);
                self.pending_head[b][2] = head_texels[b][2];
                self.pending_head[b][3] = self.pending_head[b][3].max(head_texels[b][3]);
            }
        }

        self.shift_acc += dt;
        let mut shifts = 0usize;
        while self.shift_acc + DELAY_SHIFT_EPS >= DELAY_SHIFT_PERIOD_SEC && shifts < 4 {
            self.shift_acc = (self.shift_acc - DELAY_SHIFT_PERIOD_SEC).max(0.0);
            shifts += 1;
        }
        if shifts == 4 && self.shift_acc > DELAY_SHIFT_PERIOD_SEC {
            self.shift_acc = self.shift_acc.rem_euclid(DELAY_SHIFT_PERIOD_SEC);
        }

        const BAND_ROWS: [usize; 4] = [ROW_BASS, ROW_LOWMIDS, ROW_HIGHMIDS, ROW_TREBLE];
        if shifts > 0 {
            for (b, &row) in BAND_ROWS.iter().enumerate() {
                let base = row * AUDIOLINK_WIDTH;
                let row_slice = &mut self.texels[base..base + AUDIOLINK_WIDTH];
                row_slice.copy_within(0..AUDIOLINK_WIDTH - shifts, shifts);
                for slot in 0..shifts {
                    row_slice[slot] = self.pending_head[b];
                }
            }
            self.pending_head = [[0.0; 4]; 4];
            self.pending_has_sample = false;
            self.update_smoothed_band_rows();
        }

        // 4. 128-bin Logarithmic Spectrum DFT (Row 4)
        let dft_atk = 1.0 - (-dt * 30.0).exp();
        let dft_rel = 1.0 - (-dt * 11.0).exp();
        let dft_peak_fall = dt * 1.15;
        let mut dft_inst = [0.0f32; AUDIOLINK_WIDTH];
        for x in 0..AUDIOLINK_WIDTH {
            let (inst, diff) = if active {
                let pos = (x as f32) * 63.0 / ((AUDIOLINK_WIDTH - 1) as f32);
                let i0 = (pos.floor() as usize).min(63);
                let i1 = (i0 + 1).min(63);
                let frac = pos - (i0 as f32);
                let l = clean_f32(spec_l_64[i0], 0.0).clamp(0.0, 1.0) * (1.0 - frac)
                    + clean_f32(spec_l_64[i1], 0.0).clamp(0.0, 1.0) * frac;
                let r = clean_f32(spec_r_64[i0], 0.0).clamp(0.0, 1.0) * (1.0 - frac)
                    + clean_f32(spec_r_64[i1], 0.0).clamp(0.0, 1.0) * frac;
                (snap_zero(0.5 * (l + r)), snap_zero((l - r).clamp(-1.0, 1.0)))
            } else {
                (0.0, 0.0)
            };
            dft_inst[x] = inst;
            let k = if inst > self.dft_smooth[x] {
                dft_atk
            } else {
                dft_rel
            };
            self.dft_smooth[x] = snap_zero(self.dft_smooth[x] + (inst - self.dft_smooth[x]) * k);
            if inst >= self.dft_peak[x] {
                self.dft_peak[x] = inst;
            } else {
                self.dft_peak[x] = snap_zero((self.dft_peak[x] - dft_peak_fall).max(0.0));
            }
            self.write_texel(x, ROW_DFT, [inst, self.dft_smooth[x], self.dft_peak[x], diff]);
        }

        // 5. 128-sample Triggered Stereo Waveform (Row 5)
        let n_wave = wave_l.len().min(wave_r.len());
        if active && n_wave > 0 {
            let trig = find_waveform_trigger(wave_l, wave_r);
            let avail = n_wave - trig;
            for x in 0..AUDIOLINK_WIDTH {
                let (l, r) = if avail >= AUDIOLINK_WIDTH {
                    (
                        clean_f32(wave_l[trig + x], 0.0).clamp(-1.0, 1.0),
                        clean_f32(wave_r[trig + x], 0.0).clamp(-1.0, 1.0),
                    )
                } else if avail == 1 {
                    (
                        clean_f32(wave_l[trig], 0.0).clamp(-1.0, 1.0),
                        clean_f32(wave_r[trig], 0.0).clamp(-1.0, 1.0),
                    )
                } else {
                    let pos =
                        (x as f32) * ((avail - 1) as f32) / ((AUDIOLINK_WIDTH - 1) as f32);
                    let i0 = (pos.floor() as usize).min(avail - 1);
                    let i1 = (i0 + 1).min(avail - 1);
                    let f = pos - (i0 as f32);
                    let wl = clean_f32(wave_l[trig + i0], 0.0) * (1.0 - f)
                        + clean_f32(wave_l[trig + i1], 0.0) * f;
                    let wr = clean_f32(wave_r[trig + i0], 0.0) * (1.0 - f)
                        + clean_f32(wave_r[trig + i1], 0.0) * f;
                    (wl.clamp(-1.0, 1.0), wr.clamp(-1.0, 1.0))
                };
                let mono = 0.5 * (l + r);
                let side = 0.5 * (l - r);
                self.write_texel(x, ROW_WAVEFORM, [l, r, mono, side]);
            }
        } else {
            let decay = (-dt * 18.0).exp();
            let base = ROW_WAVEFORM * AUDIOLINK_WIDTH;
            for x in 0..AUDIOLINK_WIDTH {
                let cur = self.texels[base + x];
                self.texels[base + x] = [
                    snap_zero(cur[0] * decay),
                    snap_zero(cur[1] * decay),
                    snap_zero(cur[2] * decay),
                    snap_zero(cur[3] * decay),
                ];
            }
        }

        // 6. Chronotensity Clocks (Row 6, x = 0..3) & Bus Metadata (x = 4)
        self.time_sec += dt as f64;
        let active_target = if active { 1.0 } else { 0.0 };
        self.active_blend = snap_zero(
            self.active_blend + (active_target - self.active_blend) * (1.0 - (-dt * 8.0).exp()),
        );
        for b in 0..4 {
            let flux = self.pulse_out[b] as f64;
            let soft = self.pulse_soft[b] as f64;
            let edge = self.deriv_edge[b] as f64;
            self.chrono_phase[b] += (dt as f64) * (0.08 + 3.2 * flux + 0.9 * edge);
            self.chrono_smooth_phase[b] += (dt as f64) * (0.08 + 2.4 * soft + 1.2 * flux);
            self.write_texel(
                b,
                ROW_CHRONOTENSITY,
                [
                    self.chrono_phase[b] as f32,
                    self.chrono_smooth_phase[b] as f32,
                    self.pulse_out[b],
                    self.deriv_edge[b],
                ],
            );
        }
        self.write_texel(
            4,
            ROW_CHRONOTENSITY,
            [self.time_sec as f32, bpm_norm, beat_phase, self.active_blend],
        );

        // 7. 128-column ColorChord Harmonic Strip (Row 8, ALPASS_CCSTRIP)
        self.update_colorchord_strip(dt, active, &dft_inst);
    }

    fn update_colorchord_strip(&mut self, dt: f32, active: bool, dft_inst: &[f32; AUDIOLINK_WIDTH]) {
        // Fold 128 log bins (~9.37 octaves from 28 Hz to 18.5 kHz) into 12 chromatic pitch classes.
        const TOTAL_OCTAVES: f32 = 9.367;
        let mut note_energy = [0.0f32; 12];
        let mut total_energy = 0.0f32;

        if active {
            for x in 0..AUDIOLINK_WIDTH {
                let mag = (0.45 * dft_inst[x] + 0.55 * self.dft_smooth[x]).clamp(0.0, 1.0);
                if mag <= 0.015 {
                    continue;
                }
                let oct = (x as f32) * (TOTAL_OCTAVES / (AUDIOLINK_WIDTH as f32));
                let semitone_f = (oct * 12.0).rem_euclid(12.0);
                let n0 = (semitone_f.floor() as usize) % 12;
                let n1 = (n0 + 1) % 12;
                let frac = semitone_f - semitone_f.floor();
                // Weight pitched mid/bass-harmonic bins cleanly so ColorChord tracks harmony
                let harmonic_w = 0.65 + 0.35 * (1.0 - ((x as f32) / 127.0 - 0.38).abs().min(1.0));
                let sharp = mag * mag * harmonic_w;
                note_energy[n0] += sharp * (1.0 - frac);
                note_energy[n1] += sharp * frac;
                total_energy += sharp;
            }
        }

        // Build proportional ColorChord segments across the 128-texel strip.
        let mut raw_strip = [[0.0f32; 4]; AUDIOLINK_WIDTH];
        if total_energy > 0.01 {
            // Sort top 6 strongest notes for clean non-muddy harmonic blocks
            let mut order: [usize; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
            order.sort_by(|&a, &b| {
                note_energy[b]
                    .partial_cmp(&note_energy[a])
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let mut top_sum = 0.0f32;
            let mut top_max = 0.0f32;
            for &n in &order[..6] {
                top_sum += note_energy[n];
                top_max = top_max.max(note_energy[n]);
            }
            if top_sum > 1e-5 {
                let mut cursor = 0.0f32;
                for &n in &order[..6] {
                    let e = note_energy[n];
                    if e <= 1e-5 {
                        continue;
                    }
                    let span = (e / top_sum) * (AUDIOLINK_WIDTH as f32);
                    let start = (cursor.round() as usize).min(AUDIOLINK_WIDTH);
                    cursor += span;
                    let end = (cursor.round() as usize).min(AUDIOLINK_WIDTH);
                    let rel_strength = (e / top_max.max(1e-5)).clamp(0.25, 1.0);
                    let col = audiolink_cc_to_rgb((n as f32) * 2.0, 0.30 + 0.80 * rel_strength, 0);
                    let alpha = (0.35 + 0.65 * (e / (top_max + 0.15)).sqrt()).clamp(0.0, 1.0);
                    for px in &mut raw_strip[start..end] {
                        *px = [col[0], col[1], col[2], alpha];
                    }
                }
            }
        } else {
            // Quiet fallback: dark ambient blend across ThemeColor0..2 with zero energy alpha
            for (x, px) in raw_strip.iter_mut().enumerate() {
                let u = (x as f32) / ((AUDIOLINK_WIDTH - 1) as f32);
                let (ca, cb, f) = if u < 0.5 {
                    (self.theme_colors[0], self.theme_colors[1], u * 2.0)
                } else {
                    (self.theme_colors[1], self.theme_colors[2], (u - 0.5) * 2.0)
                };
                *px = [
                    (ca[0] + (cb[0] - ca[0]) * f) * 0.18,
                    (ca[1] + (cb[1] - ca[1]) * f) * 0.18,
                    (ca[2] + (cb[2] - ca[2]) * f) * 0.18,
                    0.0,
                ];
            }
        }

        // Spatial smoothing across adjacent strip texels + temporal smoothing into ROW_CCSTRIP
        let smooth_k = 1.0 - (-dt * 11.0).exp();
        for x in 0..AUDIOLINK_WIDTH {
            let xm2 = x.saturating_sub(2);
            let xm1 = x.saturating_sub(1);
            let xp1 = (x + 1).min(AUDIOLINK_WIDTH - 1);
            let xp2 = (x + 2).min(AUDIOLINK_WIDTH - 1);
            let mut blended = [0.0f32; 4];
            for ch in 0..4 {
                blended[ch] = raw_strip[xm2][ch] * 0.12
                    + raw_strip[xm1][ch] * 0.22
                    + raw_strip[x][ch] * 0.32
                    + raw_strip[xp1][ch] * 0.22
                    + raw_strip[xp2][ch] * 0.12;
                let next = self.cc_strip_smooth[x][ch]
                    + (blended[ch] - self.cc_strip_smooth[x][ch]) * smooth_k;
                self.cc_strip_smooth[x][ch] = snap_zero(next.clamp(0.0, 1.0));
            }
            self.write_texel(x, ROW_CCSTRIP, self.cc_strip_smooth[x]);
        }
    }

    /// Pre-convolves Rows 0..3 into unused Rows 9..12 using the 5-tap Gaussian kernel
    /// `[0.14, 0.22, 0.28, 0.22, 0.14]` so GPU shaders fetch smoothed bands in 2 loads instead of 10.
    fn update_smoothed_band_rows(&mut self) {
        for band in 0..4usize {
            let src_base = band * AUDIOLINK_WIDTH;
            let dst_base = (ROW_BASS_SMOOTH + band) * AUDIOLINK_WIDTH;
            for x in 0..AUDIOLINK_WIDTH {
                let xm2 = x.saturating_sub(2);
                let xm1 = x.saturating_sub(1);
                let xp1 = (x + 1).min(AUDIOLINK_WIDTH - 1);
                let xp2 = (x + 2).min(AUDIOLINK_WIDTH - 1);
                let a = self.texels[src_base + xm2];
                let b = self.texels[src_base + xm1];
                let c = self.texels[src_base + x];
                let d = self.texels[src_base + xp1];
                let e = self.texels[src_base + xp2];
                self.texels[dst_base + x] = [
                    c[0] * 0.28 + (b[0] + d[0]) * 0.22 + (a[0] + e[0]) * 0.14,
                    c[1] * 0.28 + (b[1] + d[1]) * 0.22 + (a[1] + e[1]) * 0.14,
                    c[2] * 0.28 + (b[2] + d[2]) * 0.22 + (a[2] + e[2]) * 0.14,
                    c[3] * 0.28 + (b[3] + d[3]) * 0.22 + (a[3] + e[3]) * 0.14,
                ];
            }
        }
    }

    /// Samples the CPU pre-smoothed delay row for `band` (`0..=3`) at normalized delay `delay01`.
    fn sample_smoothed_band(&self, band: usize, delay01: f32) -> [f32; 4] {
        let row_base = (ROW_BASS_SMOOTH + band.min(3)) * AUDIOLINK_WIDTH;
        let x = clean_f32(delay01, 0.0).clamp(0.0, 1.0) * ((AUDIOLINK_WIDTH - 1) as f32);
        let x0 = (x.floor() as usize).min(AUDIOLINK_WIDTH - 1);
        let x1 = (x0 + 1).min(AUDIOLINK_WIDTH - 1);
        let f = x - (x0 as f32);
        let a = self.texels[row_base + x0];
        let b = self.texels[row_base + x1];
        [
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
            a[3] + (b[3] - a[3]) * f,
        ]
    }

    /// Precomputes the 6 frame-uniform overhead moving-head spotlight rigs for `CurvedStage` once
    /// per frame on the CPU (hoisted out of the pixel shader, eliminating 60 texture loads + 18
    /// trig ops + 24 temp registers per pixel).
    fn compute_curved_stage_spotlights(&self) -> ([[f32; 4]; 6], [[f32; 4]; 6], [[f32; 4]; 6]) {
        const STG_Y_FLOOR: f32 = -0.78;
        let chrono_base = ROW_CHRONOTENSITY * AUDIOLINK_WIDTH;
        let ch = [
            self.texels[chrono_base],
            self.texels[chrono_base + 1],
            self.texels[chrono_base + 2],
            self.texels[chrono_base + 3],
        ];
        let mut spot_orig = [[0.0f32; 4]; 6];
        let mut spot_target = [[0.0f32; 4]; 6];
        let mut spot_col_pow = [[0.0f32; 4]; 6];

        for k in 0..6usize {
            let fk = k as f32;
            let norm_k = (fk - 2.5) / 2.5;
            let x0 = norm_k * 2.20;
            let z0 = 1.62 + 0.48 * (norm_k * 1.10).cos();
            spot_orig[k] = [x0, 1.72, z0, 0.0];

            let pair_idx = (fk - 2.5).abs();
            let side_sign = if fk < 2.5 { -1.0 } else { 1.0 };
            let sweep_phase = ch[1][1] * 0.48 + pair_idx * 1.15;
            let target_x = x0 * 0.48 + sweep_phase.sin() * 1.18 * side_sign;
            let target_z = 0.55 + 0.85 * (ch[0][1] * 0.36 + pair_idx * 0.85).cos();
            spot_target[k] = [target_x, STG_Y_FLOOR, target_z, 0.0];

            let band = k & 3;
            let b_spot = self.sample_smoothed_band(band, 0.015 + fk * 0.014);
            let ch_spot = ch[band];
            let base_col = self.theme_colors[band];
            let r = base_col[0] + (0.95 - base_col[0]) * 0.24;
            let g = base_col[1] + (0.97 - base_col[1]) * 0.24;
            let b = base_col[2] + (1.00 - base_col[2]) * 0.24;
            let pwr = 0.36
                + 0.82 * (b_spot[0] * 1.05 + b_spot[2] * 0.38 + ch_spot[3] * 0.45).clamp(0.0, 1.0);
            spot_col_pow[k] = [r, g, b, pwr];
        }
        (spot_orig, spot_target, spot_col_pow)
    }

    /// Returns the active [`CurvedStageBg`] LED wall visual program for [`AudioLinkDemo::CurvedStage`].
    #[inline]
    pub fn curved_stage_bg(&self) -> CurvedStageBg {
        self.curved_stage_bg
    }

    /// Selects the [`CurvedStageBg`] LED wall visual program forwarded by [`AudioLinkGpu::render`].
    #[inline]
    pub fn set_curved_stage_bg(&mut self, bg: CurvedStageBg) {
        self.curved_stage_bg = bg;
    }

    /// Returns the full `128 x 16` (`2048` float4 texels) backing slice for `_AudioTexture`.
    pub fn texels_rgba32f(&self) -> &[[f32; 4]] {
        &self.texels
    }

    /// Returns the current 4-band AudioLink derivative flux pulses `[bass, low_mids, high_mids, treble]`.
    pub fn current_bands(&self) -> [f32; 4] {
        self.pulse_out
    }

    /// Returns the `.r` derivative/fluctuation pulse for `band` (`0..=3`) at `delay` (`0..=127`).
    pub fn band_delay(&self, band: usize, delay: usize) -> f32 {
        let row = band.min(3);
        let col = delay.min(AUDIOLINK_WIDTH - 1);
        self.texels[row * AUDIOLINK_WIDTH + col][0]
    }

    /// Returns the `.g` sharpest leading-edge slope (`df/dt`) for `band` (`0..=3`) at `delay = 0`.
    pub fn band_edge(&self, band: usize) -> f32 {
        let row = band.min(3);
        self.texels[row * AUDIOLINK_WIDTH][1]
    }

    /// Returns the 4 Chronotensity phase clocks `[bass, low_mids, high_mids, treble]`.
    pub fn chrono_phases(&self) -> [f32; 4] {
        [
            self.chrono_phase[0] as f32,
            self.chrono_phase[1] as f32,
            self.chrono_phase[2] as f32,
            self.chrono_phase[3] as f32,
        ]
    }

    /// Returns the 4 current AudioLink Theme RGB colors (`ThemeColor0..3`).
    pub fn theme_colors(&self) -> [[f32; 3]; 4] {
        [
            [
                self.theme_colors[0][0],
                self.theme_colors[0][1],
                self.theme_colors[0][2],
            ],
            [
                self.theme_colors[1][0],
                self.theme_colors[1][1],
                self.theme_colors[1][2],
            ],
            [
                self.theme_colors[2][0],
                self.theme_colors[2][1],
                self.theme_colors[2][2],
            ],
            [
                self.theme_colors[3][0],
                self.theme_colors[3][1],
                self.theme_colors[3][2],
            ],
        ]
    }
}

// ============================================================================
// HLSL Shaders (SM 4.0: Fullscreen VS + Shared AudioLink Bus + 8 GPU Demos)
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

const HLSL_AUDIOLINK_COMMON: &str = r#"
cbuffer AudioLinkFrameCB : register(b0) {
    float4 uViewport;      // x = width, y = height, z = aspect, w = 1.0 / height
    float4 uFrame;         // x = time_sec, y = demo_id, z = stage_bg (0..3), w = low_power (0/1)
    float4 uSpotOrig[6];   // CurvedStage precomputed spotlight fixture origins
    float4 uSpotTarget[6]; // CurvedStage precomputed spotlight floor targets
    float4 uSpotColPow[6]; // CurvedStage precomputed spotlight rgb + power in .w
};

Texture2D<float4> _AudioTexture : register(t0);

static const uint AUDIOLINK_WIDTH  = 128u;
static const uint AUDIOLINK_HEIGHT = 16u;

static const uint2 ALPASS_AUDIOBASS     = uint2(0u, 0u);
static const uint2 ALPASS_AUDIOLOWMIDS  = uint2(0u, 1u);
static const uint2 ALPASS_AUDIOHIGHMIDS = uint2(0u, 2u);
static const uint2 ALPASS_AUDIOTREBLE   = uint2(0u, 3u);
static const uint2 ALPASS_DFT           = uint2(0u, 4u);
static const uint2 ALPASS_WAVEFORM      = uint2(0u, 5u);
static const uint2 ALPASS_CHRONOTENSITY = uint2(0u, 6u);
static const uint2 ALPASS_THEME_COLORS  = uint2(0u, 7u);
static const uint2 ALPASS_CCSTRIP       = uint2(0u, 8u);
static const uint  ALROW_SMOOTH_BASE    = 9u;

static const float AL_PI  = 3.14159265;
static const float AL_TAU = 6.28318530;

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 AudioLinkData(uint2 xy) {
    uint2 c = uint2(min(xy.x, AUDIOLINK_WIDTH - 1u), min(xy.y, AUDIOLINK_HEIGHT - 1u));
    return _AudioTexture.Load(int3(c, 0));
}

float4 AudioLinkLerp(float2 xy) {
    float x = clamp(xy.x, 0.0, 127.0);
    uint y = (uint)clamp(floor(xy.y + 0.5), 0.0, 15.0);
    uint x0 = (uint)floor(x);
    uint x1 = min(x0 + 1u, 127u);
    return lerp(AudioLinkData(uint2(x0, y)), AudioLinkData(uint2(x1, y)), frac(x));
}

float4 AudioLinkBand(uint band, float delay01) {
    return AudioLinkLerp(float2(saturate(delay01) * 127.0, (float)min(band, 3u)));
}

float4 AudioLinkBandSmoothFast(uint band, float delay01) {
    return AudioLinkLerp(float2(saturate(delay01) * 127.0, (float)(ALROW_SMOOTH_BASE + min(band, 3u))));
}

float4 AudioLinkBandSmooth(uint band, float delay01, float spreadTexels) {
    float x = saturate(delay01) * 127.0;
    float y = (float)(ALROW_SMOOTH_BASE + min(band, 3u));
    if (spreadTexels <= 1.6) {
        return AudioLinkLerp(float2(x, y));
    }
    float4 s = AudioLinkLerp(float2(x, y)) * 0.44;
    s += (AudioLinkLerp(float2(x - spreadTexels, y)) + AudioLinkLerp(float2(x + spreadTexels, y))) * 0.28;
    return s;
}

float4 AudioLinkChrono(uint band) {
    return AudioLinkData(uint2(min(band, 3u), ALPASS_CHRONOTENSITY.y));
}

float3 AudioLinkTheme(uint idx) {
    return AudioLinkData(uint2(min(idx, 3u), ALPASS_THEME_COLORS.y)).rgb;
}

float4 AudioLinkBusMeta() {
    return AudioLinkData(uint2(4u, ALPASS_CHRONOTENSITY.y));
}

float4 AudioLinkDFT(float norm01) {
    return AudioLinkLerp(float2(saturate(norm01) * 127.0, (float)ALPASS_DFT.y));
}

float4 AudioLinkWave(float norm01) {
    return AudioLinkLerp(float2(saturate(norm01) * 127.0, (float)ALPASS_WAVEFORM.y));
}

float4 AudioLinkCCStrip(float norm01) {
    return AudioLinkLerp(float2(saturate(norm01) * 127.0, (float)ALPASS_CCSTRIP.y));
}

float alHash(float2 p) {
    return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453);
}

float3 alTonemap(float3 x) {
    x = max(x, 0.0);
    float luma = dot(x, float3(0.2126, 0.7152, 0.0722));
    float mapped = luma / (1.0 + luma * 0.52);
    float scale = (luma > 1e-5) ? (mapped / luma) : 1.0;
    float3 c = x * scale;
    return saturate(c / (1.0 + max(c - 0.88, 0.0) * 0.65));
}
"#;

/// Demo 0: CurvedStage ("曲面舞台")
/// Real 3D concert arena stage featuring a giant concave cylindrical LED video wall
/// (`96 x 42` fine square pixel tiles with 4 switchable AudioLink visual programs in `uFrame.z`),
/// curved top/bottom & vertical architectural ambient LED light strips with derivative chases,
/// a glossy ray-reflected stage deck with curved front neon lip, and 6 overhead volumetric
/// moving-head stage spotlights anchored on an arena lighting truss.
const HLSL_PS_AUDIOLINK_CURVED_STAGE: &str = r#"
static const float2 STG_CYL_C    = float2(0.0, -0.35);
static const float  STG_CYL_R    = 3.25;
static const float  STG_PHI_MAX  = 0.94;
static const float  STG_Y_MIN    = -0.62;
static const float  STG_Y_MAX    = 1.36;
static const float  STG_Y_FLOOR  = -0.78;
static const float2 STG_LED_GRID = float2(96.0, 42.0);
static const float  STG_FOCAL    = 2.38;

// Analytical concave inner-wall ray-cylinder intersection (always selects the far inner wall t > 0).
float intersectConcaveCyl(float3 ro, float3 rd, out bool hitOk) {
    float2 oc = ro.xz - STG_CYL_C;
    float2 d = rd.xz;
    float a = dot(d, d);
    float b = dot(oc, d);
    float c = dot(oc, oc) - STG_CYL_R * STG_CYL_R;
    float disc = b * b - a * c;
    if (a > 1e-6 && disc >= 0.0) {
        float t = (-b + sqrt(max(disc, 0.0))) / a;
        if (t > 0.001) {
            hitOk = true;
            return t;
        }
    }
    hitOk = false;
    return 1e5;
}

float3 stageVividCC(float4 cc, float3 fallbackCol, float ccWeight) {
    float mx = max(cc.r, max(cc.g, cc.b));
    if (mx > 0.05) {
        float3 normC = pow(max(saturate(cc.rgb / mx), 1e-4), 1.20);
        return lerp(fallbackCol, normC, saturate(cc.a * ccWeight));
    }
    return fallbackCol;
}

// Evaluates one of the 4 switchable AudioLink LED screen programs at cell/reflection UV in [0..1]^2.
// `softAmt` = 0.0 on the crisp primary LED wall, 1.0 on the brushed glossy stage floor reflection.
// Returns float4(saturated_rgb, tile_energy).
float4 evalCurvedScreenProgram(
    float2 cellUv,
    int bgMode,
    float softAmt,
    float4 ch0, float4 ch1, float4 ch2, float4 ch3,
    float3 t0, float3 t1, float3 t2, float3 t3
) {
    float u = saturate(cellUv.x);
    float v = saturate(cellUv.y);
    float cx = (u - 0.5) * 2.0;
    float cy = (v - 0.5) * 2.0;
    float4 outVal = float4(0.0, 0.0, 0.0, 0.0);

    [branch]
    if (bgMode == 1) {
        // Mode 1: SpectrumGrid ("大屏 · 频谱柱阵")
        // Mirrored panoramic AudioLink DFT equalizer + crisp 1-row white peak-hold + horizon flash strip.
        float symX = abs(cx);
        float dftU = saturate(pow(max(symX, 1e-4), 0.86) * 0.96);
        float4 dft = AudioLinkDFT(dftU);

        uint bandIdx = (symX < 0.26) ? 0u : ((symX < 0.52) ? 1u : ((symX < 0.78) ? 2u : 3u));
        float4 bBand = AudioLinkBandSmoothFast(bandIdx, saturate(symX * 0.14));
        float4 bBass = AudioLinkBandSmoothFast(0u, saturate(symX * 0.85));
        float4 bHigh = AudioLinkBandSmoothFast(2u, saturate(symX * 0.72));

        float barH = saturate(0.06 + dft.g * 0.78 + dft.r * 0.10 + bBand.r * 0.16);
        float peakH = saturate(max(barH + 0.032, 0.08 + dft.b * 0.85));

        float cellStepY = 1.0 / STG_LED_GRID.y;
        float barEdgeW = lerp(cellStepY * 0.45, cellStepY * 2.4, softAmt);
        float inBar = 1.0 - smoothstep(barH - barEdgeW, barH + barEdgeW, v);
        float peakHalf = lerp(cellStepY * 0.48, cellStepY * 1.85, softAmt);
        float isPeak = (1.0 - smoothstep(peakHalf * 0.35, peakHalf, abs(v - peakH))) * lerp(1.0, 0.55, softAmt);

        // Vertical concert EQ ramp: Theme0 crimson/coral base -> Theme1 cyan mid -> Theme3 gold crest
        float4 cc = AudioLinkCCStrip(frac(symX * 0.72 + ch2.x * 0.02));
        float3 eqCol = lerp(t0, t1, smoothstep(0.06, 0.52, v));
        eqCol = lerp(eqCol, t3, smoothstep(0.48, 0.90, v));
        eqCol = stageVividCC(cc, eqCol, 0.34);

        float colIdx = floor(u * STG_LED_GRID.x);
        float colDim = lerp((fmod(colIdx, 2.0) < 0.5) ? 1.0 : 0.86, 1.0, softAmt);
        float barEnergy = inBar * (0.30 + 0.76 * saturate(v / max(barH, 0.08)) + 0.34 * bBand.r) * colDim;

        // Bass/HighMid derivative horizon flash strip along bottom LED rows
        float horizonRow = 1.0 - smoothstep(0.035, 0.11 + softAmt * 0.04, v);
        float horizonPulse = saturate(bBass.r * 0.90 + bHigh.r * 0.65 + bBass.g * 0.45);
        float3 horizonCol = lerp(t0, float3(1.0, 0.95, 0.88), 0.48);

        // Faint resting spectrum scale ticks in upper unlit zone (hidden in blurred reflection)
        float gridTick = (1.0 - inBar) * (1.0 - softAmt)
            * (1.0 - smoothstep(0.0, cellStepY * 0.85, abs(frac(v * 4.0) - 0.5))) * 0.055;

        float3 rgb = eqCol * barEnergy
            + float3(1.0, 0.98, 0.96) * isPeak * (0.95 + 0.45 * dft.r)
            + horizonCol * horizonRow * (0.14 + 1.05 * horizonPulse)
            + t1 * gridTick;
        float energy = saturate(barEnergy * 0.92 + isPeak * 1.15 + horizonRow * horizonPulse * 0.95 + gridTick);
        outVal = float4(rgb, energy);
    } else if (bgMode == 2) {
        // Mode 2: PulseMatrix ("大屏 · 脉冲矩阵")
        // Architectural stage pixel blocks, horizontal 4-band derivative tracks, and racing strobe packets.
        float symX = abs(cx);
        float trackF = v * 6.0;
        float trackIdx = floor(trackF);
        float trackLocal = frac(trackF);
        // Clean dark gutter between the 6 architectural tracks (softened on glossy floor reflection)
        float gutterEdge = lerp(0.01, 0.16, softAmt);
        float trackMask = smoothstep(0.14 - gutterEdge, 0.14 + gutterEdge, trackLocal)
            * (1.0 - smoothstep(0.86 - gutterEdge, 0.86 + gutterEdge, trackLocal));

        uint band = (uint)trackIdx & 3u;
        float laneShift = fmod(trackIdx, 2.0) * 0.06;
        float hDelay = saturate(symX * 0.86 + laneShift) * (114.0 / 127.0);
        float4 bd = AudioLinkBandSmoothFast(band, hDelay);
        float4 bCenter = AudioLinkBandSmoothFast(0u, saturate(symX * 0.55));

        // Quantized architectural macro-packets racing outward along each lane
        float packetFrac = frac(symX * 14.0 - ch0.x * (1.15 + 0.18 * (float)band) + trackIdx * 1.37);
        float packetCell = smoothstep(0.36 - softAmt * 0.18, 0.36 + softAmt * 0.18, packetFrac);
        float strobeFrac = frac(symX * 7.0 + ch2.x * 0.85 + trackIdx * 0.41);
        float strobeBlock = smoothstep(0.55 - softAmt * 0.18, 0.55 + softAmt * 0.18, strobeFrac);

        float3 bandCol = (band == 0u) ? t0 : ((band == 1u) ? t1 : ((band == 2u) ? t2 : t3));
        float pulse = saturate(bd.r * 1.18 + bd.b * 0.35);
        float edge = saturate(bd.g * 1.35);

        float packetLit = trackMask * (pulse * (0.30 + 0.70 * packetCell) + edge * 0.55);
        float colStrobe = strobeBlock * saturate(bd.g * 0.95 + bCenter.r * 0.45) * trackMask;

        // Central vertical architectural symmetry spine flashing white-hot on Bass transients
        float centerSpine = (1.0 - smoothstep(0.015, 0.055 + softAmt * 0.03, symX))
            * (0.18 + 1.15 * bCenter.r + 0.55 * bCenter.g);

        float3 packetCol = lerp(bandCol, float3(1.0, 0.98, 0.96), saturate(edge * 0.75 + colStrobe * 0.65));
        float3 rgb = packetCol * (packetLit * 1.15 + colStrobe * 0.85)
            + lerp(t3, float3(1.0, 0.99, 0.97), 0.72) * centerSpine
            + bandCol * trackMask * 0.028;

        float energy = saturate(packetLit * 1.05 + colStrobe * 0.80 + centerSpine);
        outVal = float4(rgb, energy);
    } else if (bgMode == 3) {
        // Mode 3: ContourNebula ("大屏 · 星云等高")
        // Flowing topographic contour isolines + cosmic violet/teal/rose aurora nebula on fine square LED tiles.
        float2 sp = float2(cx * 1.35, cy * 0.78);
        float2 c0 = float2(-0.62, -0.14) + float2(cos(ch0.y * 0.24) * 0.18, sin(ch0.y * 0.19) * 0.12);
        float2 c1 = float2( 0.02,  0.22) + float2(sin(ch1.y * 0.21) * 0.20, cos(ch1.y * 0.23) * 0.12);
        float2 c2 = float2( 0.64, -0.10) + float2(cos(ch2.y * 0.22 + 1.4) * 0.18, sin(ch2.y * 0.20) * 0.14);
        float2 c3 = float2(-0.18, -0.32) + float2(sin(ch3.y * 0.25 + 2.3) * 0.22, cos(ch3.y * 0.18) * 0.10);

        float r0 = length(sp - c0);
        float r1 = length(sp - c1);
        float r2 = length(sp - c2);
        float r3 = length(sp - c3);

        float4 b0 = AudioLinkBandSmooth(0u, saturate(r0 * 0.38) * (96.0 / 127.0), 3.0);
        float4 b1 = AudioLinkBandSmooth(1u, saturate(r1 * 0.38) * (96.0 / 127.0), 3.0);
        float4 b2 = AudioLinkBandSmooth(2u, saturate(r2 * 0.38) * (96.0 / 127.0), 3.0);
        float4 b3 = AudioLinkBandSmooth(3u, saturate(r3 * 0.38) * (96.0 / 127.0), 3.0);

        float g0 = exp(-r0 * r0 * 2.1);
        float g1 = exp(-r1 * r1 * 2.5);
        float g2 = exp(-r2 * r2 * 2.2);
        float g3 = exp(-r3 * r3 * 2.8);

        float fold = 0.22 * sin(sp.x * 2.1 + sp.y * 1.7 + ch0.y * 0.18) * cos(sp.y * 2.4 - sp.x * 1.2 + ch1.y * 0.14);
        float lift = g0 * (0.55 * b0.r + 0.45 * b0.b)
            + g1 * (0.52 * b1.r + 0.42 * b1.b)
            + g2 * (0.50 * b2.r + 0.40 * b2.b)
            + g3 * (0.48 * b3.r + 0.38 * b3.b);
        float h = (g0 * 0.62 + g1 * 0.56 + g2 * 0.58 + g3 * 0.48 + fold) + lift * 1.15;

        // Topographic elevation isolines (crisp on wall, naturally widened & silky in floor reflection)
        float isoExp = lerp(4.6, 1.9, softAmt);
        float majExp = lerp(6.0, 2.4, softAmt);
        float isoPhase = abs(frac(h * 4.4) - 0.5) * 2.0;
        float isoLine = pow(max(1.0 - isoPhase, 1e-4), isoExp) * lerp(1.0, 0.58, softAmt);
        float majorPhase = abs(frac(h * 1.4667) - 0.5) * 2.0;
        float majorLine = pow(max(1.0 - majorPhase, 1e-4), majExp) * lerp(1.0, 0.65, softAmt);

        // Cosmic indigo / violet / cyan / warm rose aurora nebula wash
        float4 cc = AudioLinkCCStrip(frac(h * 0.38 + u * 0.45 + ch2.y * 0.03));
        float3 coolAurora = lerp(float3(0.18, 0.10, 0.48), t1, saturate(0.35 + 0.55 * g1));
        float3 warmAurora = lerp(t2, t0, saturate(0.35 + 0.55 * g0));
        float3 auroraBase = lerp(coolAurora, warmAurora, saturate(0.5 + 0.5 * sin(sp.x * 1.5 - sp.y * 0.9 + ch1.y * 0.22)));
        auroraBase = stageVividCC(cc, auroraBase, 0.24);

        float nebulaDensity = saturate((g0 + g1 + g2 + g3) * 0.45 + lift * 0.78);
        float3 isoCol = lerp(lerp(t1, t3, 0.58), float3(1.0, 0.95, 0.88), saturate(majorLine * 0.72 + lift * 0.35));

        float3 rgb = auroraBase * (0.16 + 0.56 * nebulaDensity)
            + isoCol * (isoLine * (0.44 + 0.82 * saturate(lift * 1.4)) + majorLine * 0.74);
        float energy = saturate(nebulaDensity * 0.52 + isoLine * 0.85 + majorLine * 0.95);
        outVal = float4(rgb, energy);
    } else {
        // Default Mode 0: ColorChordWave ("大屏 · 色弦波浪")
        // Panoramic ColorChord Matrix radial + sweeping AudioLink derivative waves on fine square LED tiles.
        float rRad = length(float2(cx * 1.05, cy * 0.92));
        float delayRad = saturate(rRad * 0.58) * (114.0 / 127.0);
        float delayLat = saturate(abs(cx) * 0.84) * (114.0 / 127.0);

        float4 b0 = AudioLinkBandSmoothFast(0u, delayRad);
        float4 b1 = AudioLinkBandSmoothFast(1u, delayLat);
        float4 b2 = AudioLinkBandSmoothFast(2u, saturate(delayRad * 0.85 + 0.05));
        float4 b3 = AudioLinkBandSmoothFast(3u, saturate(delayLat * 0.75));

        float waveRibbon = 0.28 * sin(cx * 3.4 - ch1.x * 0.95) * cos(cx * 1.3 + ch0.y * 0.35);
        float ribbonDist = abs(cy - waveRibbon);
        float ribbonEnv = exp(-ribbonDist * ribbonDist * 4.8);
        float radialWave = pow(max(0.5 + 0.5 * cos(rRad * 13.5 - ch0.x * 1.85), 1e-4), 2.0);
        float wingWave = pow(max(0.5 + 0.5 * cos(abs(cx) * 9.5 - ch1.x * 1.40 + cy * 2.2), 1e-4), 1.8);

        float bassWave = (0.72 * b0.r + 0.28 * b0.b) * (0.28 + 0.72 * radialWave) + b0.g * 0.50;
        float lowMidWave = (0.68 * b1.r + 0.32 * b1.b) * (0.25 + 0.75 * ribbonEnv);
        float highMidWave = (0.68 * b2.r + 0.32 * b2.b) * (0.22 + 0.78 * wingWave);
        float trebleSpark = (0.72 * b3.r + 0.28 * b3.g) * pow(max(0.5 + 0.5 * sin(u * 42.0 + v * 28.0 + ch3.x * 2.4), 1e-4), 3.0);

        float rawE = bassWave * 0.72 + lowMidWave * 0.58 + highMidWave * 0.44 + trebleSpark * 0.42;
        float energy = pow(max(saturate(rawE * 1.20), 1e-4), 1.24);

        // Rich multi-hue stadium ColorChord + Theme harmony (crimson center -> cyan wave ribbon -> violet wings)
        float4 cc = AudioLinkCCStrip(frac(rRad * 0.52 + abs(cx) * 0.34 + ch2.x * 0.03));
        float3 themeMix = lerp(t0, t1, saturate(ribbonEnv * 0.82 + lowMidWave * 0.32));
        themeMix = lerp(themeMix, t2, smoothstep(0.28, 1.05, rRad) * 0.64);
        themeMix = lerp(themeMix, t3, saturate(trebleSpark * 0.88 + b0.g * 0.42));
        float3 vividCol = stageVividCC(cc, themeMix, 0.38);

        float3 rgb = vividCol * (0.04 + 1.34 * energy)
            + lerp(vividCol, float3(1.0, 0.97, 0.94), 0.44) * pow(max(energy, 1e-4), 2.15) * 0.56;
        outVal = float4(rgb, energy);
    }

    return outVal;
}

// Shades one pixel of the fine square-pixel LED wall (96 cols x 42 rows) from pre-evaluated program output.
float3 shadeFineSquareLedTile(float2 cellF, float2 dSuv, float phi, float4 prog) {
    float3 ledCol = prog.rgb;
    float ledE = prog.a;

    // Rounded fine-square LED tile SDF inside each 96x42 cell with crisp matte bezel gap
    // Half-size (0.34, 0.39) compensates the 3.09:1 physical cylinder aspect vs 2.29:1 grid so tiles read square.
    float2 tileHalf = float2(0.34, 0.39);
    float cornerR = 0.055;
    float2 q = abs(cellF) - (tileHalf - float2(cornerR, cornerR));
    float sdTile = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - cornerR;

    // fwidth-aware anti-aliasing + analytical moire suppression at grazing curved wing angles
    float cellPx = max(max(dSuv.x * STG_LED_GRID.x, dSuv.y * STG_LED_GRID.y), 0.02);
    float aa = clamp(cellPx * 0.72, 0.025, 0.32);
    float tileMask = 1.0 - smoothstep(-aa, aa, sdTile);
    float moireBlend = smoothstep(0.32, 0.88, cellPx);
    tileMask = lerp(tileMask, 0.58, moireBlend);

    // Subtle diode dome highlight & micro-bevel on each small square LED module
    float2 normF = cellF / tileHalf;
    float r2 = dot(normF, normF);
    float diodeBody = exp(-r2 * 0.85);
    float diodeHot = exp(-r2 * 4.8);
    float topBevel = smoothstep(0.45, -0.45, normF.y) * (1.0 - smoothstep(0.0, 0.22, abs(sdTile + 0.05)));

    // Dark matte LED cabinet bezel substrate + smoked resting square glass diode face
    float3 groutCol = float3(0.008, 0.010, 0.018);
    float3 unlitTile = float3(0.022, 0.028, 0.044) + float3(0.020, 0.026, 0.040) * topBevel * 0.55;

    float3 litTile = unlitTile
        + ledCol * (0.48 + 0.78 * diodeBody)
        + lerp(ledCol, float3(1.0, 0.98, 0.96), 0.42) * diodeHot * (0.12 + 0.58 * ledE);

    // Subtle luminous bleed from bright diodes into adjacent dark grout gaps
    float groutBleed = exp(-max(sdTile, 0.0) * 9.5) * (1.0 - tileMask) * ledE * 0.24;
    float3 surface = lerp(groutCol, litTile, tileMask) + ledCol * groutBleed;

    // Realistic gentle cylindrical perspective wrap shading across the 108-degree concave arc
    float cylShade = 0.84 + 0.16 * cos(phi * 0.85);
    return surface * cylShade;
}

// Evaluates architectural curved cornice strips (top/bottom) and left/right vertical LED pillar tubes on the cylinder.
float3 evalCylinderAmbientStrips(
    float phi,
    float y,
    float blurScale,
    float3 t0, float3 t1, float3 t2, float3 t3
) {
    float3 acc = float3(0.0, 0.0, 0.0);
    float absPhi = abs(phi);
    float dyTop = abs(y - 1.41);
    float dyBot = abs(y - (-0.68));
    float dPillar = abs(absPhi - 0.965);
    float horizBound = STG_PHI_MAX + 0.06;

    // Spatial early-out skips 90% of strip texture fetches on interior LED wall & floor pixels.
    [branch]
    if (absPhi < horizBound && dyTop < 0.45 * blurScale) {
        float horizSpan = 1.0 - smoothstep(STG_PHI_MAX + 0.015, STG_PHI_MAX + 0.045, absPhi);
        float hDelay = saturate(absPhi / (STG_PHI_MAX + 0.02) * 0.86) * (114.0 / 127.0);
        float4 bTop0 = AudioLinkBandSmoothFast(0u, hDelay);
        float4 bTop2 = AudioLinkBandSmoothFast(2u, saturate(hDelay * 0.82));
        float topPulse = saturate(bTop0.r * 0.95 + bTop2.r * 0.65 + bTop0.b * 0.35);
        float topEdge = saturate(bTop0.g * 0.85 + bTop2.g * 0.55);
        float topW = 0.0275 * blurScale;
        float topCore = (1.0 - smoothstep(topW * 0.55, topW * 1.45, dyTop)) * horizSpan;
        float topHalo = exp(-dyTop / (0.095 * blurScale)) * horizSpan;
        float3 topCol = lerp(t0, t3, saturate(0.25 + 0.55 * bTop2.r));
        acc += (lerp(topCol, float3(1.0, 0.98, 0.96), 0.68) * topCore * (0.62 + 1.45 * topPulse + 0.55 * topEdge)
            + topCol * topHalo * (0.16 + 0.62 * topPulse));
    }

    [branch]
    if (absPhi < horizBound && dyBot < 0.40 * blurScale) {
        float horizSpan = 1.0 - smoothstep(STG_PHI_MAX + 0.015, STG_PHI_MAX + 0.045, absPhi);
        float hDelay = saturate(absPhi / (STG_PHI_MAX + 0.02) * 0.86) * (114.0 / 127.0);
        float4 bBot0 = AudioLinkBandSmoothFast(0u, hDelay);
        float4 bBot1 = AudioLinkBandSmoothFast(1u, hDelay);
        float botPulse = saturate(bBot1.r * 0.92 + bBot0.r * 0.62 + bBot1.b * 0.35);
        float botW = 0.0225 * blurScale;
        float botCore = (1.0 - smoothstep(botW * 0.55, botW * 1.45, dyBot)) * horizSpan;
        float botHalo = exp(-dyBot / (0.085 * blurScale)) * horizSpan;
        float3 botCol = lerp(t1, t0, saturate(0.25 + 0.50 * bBot0.r));
        acc += (lerp(botCol, float3(1.0, 0.98, 0.96), 0.66) * botCore * (0.58 + 1.38 * botPulse)
            + botCol * botHalo * (0.15 + 0.56 * botPulse));
    }

    [branch]
    if (dPillar < 0.22 * blurScale && y > STG_Y_FLOOR - 0.05 && y < 1.50) {
        float vSpan = smoothstep(STG_Y_FLOOR - 0.02, STG_Y_FLOOR + 0.04, y) * smoothstep(1.48, 1.42, y);
        float vDelay = saturate((y - STG_Y_FLOOR) / (1.44 - STG_Y_FLOOR) * 0.86) * (114.0 / 127.0);
        float4 bPil2 = AudioLinkBandSmoothFast(2u, vDelay);
        float4 bPil3 = AudioLinkBandSmoothFast(3u, saturate(vDelay * 0.85));
        float pilPulse = saturate(bPil2.r * 0.95 + bPil3.r * 0.72 + bPil2.b * 0.35);
        float pilW = 0.0125 * blurScale;
        float pilCore = (1.0 - smoothstep(pilW * 0.55, pilW * 1.55, dPillar)) * vSpan;
        float pilHalo = exp(-dPillar / (0.042 * blurScale)) * vSpan;
        float3 pilCol = (phi < 0.0) ? lerp(t1, t3, 0.28 * bPil3.r) : lerp(t2, t0, 0.28 * bPil3.r);
        acc += (lerp(pilCol, float3(1.0, 0.98, 0.97), 0.70) * pilCore * (0.65 + 1.50 * pilPulse)
            + pilCol * pilHalo * (0.18 + 0.64 * pilPulse));
    }

    return acc;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float aspect = uViewport.z;

    int bgMode = clamp((int)floor(uFrame.z + 0.5), 0, 3);

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch2 = AudioLinkChrono(2u);
    float4 ch3 = AudioLinkChrono(3u);
    float4 meta = AudioLinkBusMeta();
    float active = saturate(meta.w);

    float3 t0 = AudioLinkTheme(0u);
    float3 t1 = AudioLinkTheme(1u);
    float3 t2 = AudioLinkTheme(2u);
    float3 t3 = AudioLinkTheme(3u);

    // ------------------------------------------------------------------------
    // 1. 3D Perspective Camera with Subtle Chronotensity Lateral Breath
    // ------------------------------------------------------------------------
    float swayX = sin(ch1.y * 0.22) * 0.048 * (0.25 + 0.75 * active);
    float swayY = cos(ch2.y * 0.17) * 0.012 * (0.25 + 0.75 * active);
    float3 ro = float3(swayX, 0.22 + swayY, -3.55);
    float3 lookAt = float3(0.0, 0.16, 1.0);
    float3 camFwd = normalize(lookAt - ro);
    float3 camRight = normalize(cross(float3(0.0, 1.0, 0.0), camFwd));
    float3 camUp = cross(camFwd, camRight);

    float2 ndc = float2((uv.x * 2.0 - 1.0) * aspect, 1.0 - uv.y * 2.0);
    float3 rd = normalize(camRight * ndc.x + camUp * ndc.y + camFwd * STG_FOCAL);

    // ------------------------------------------------------------------------
    // 2. Uniform-Flow Ray-Cylinder Intersection & Screen-Space Derivatives
    //    (Computed before dynamic branches so fwidth emits zero HLSL warnings.)
    // ------------------------------------------------------------------------
    bool hitCyl = false;
    float tCyl = intersectConcaveCyl(ro, rd, hitCyl);
    float3 hpCyl = ro + rd * tCyl;
    float2 relCyl = hpCyl.xz - STG_CYL_C;
    float phiCyl = atan2(relCyl.x, relCyl.y);
    float su = (phiCyl + STG_PHI_MAX) / (2.0 * STG_PHI_MAX);
    float sv = (hpCyl.y - STG_Y_MIN) / (STG_Y_MAX - STG_Y_MIN);

    float2 dSuv = float2(max(fwidth(su), 1e-4), max(fwidth(sv), 1e-4));
    float fwPhi = max(fwidth(phiCyl), 1e-4);
    float fwY = max(fwidth(hpCyl.y), 1e-4);

    // Floor ray-plane intersection (y = STG_Y_FLOOR = -0.78)
    bool hitFloor = (rd.y < -1e-4);
    float tFloor = hitFloor ? ((STG_Y_FLOOR - ro.y) / rd.y) : 1e5;
    if (tFloor <= 0.001 || tFloor > 24.0) {
        hitFloor = false;
    }

    // ------------------------------------------------------------------------
    // 3. Deep Concert Arena Backdrop, Far Truss Silhouette & Side Cyclorama Wash
    // ------------------------------------------------------------------------
    float3 col = float3(0.020, 0.024, 0.043); // #05060B deep arena obsidian
    // Soft upper arena haze & backstage atmospheric depth
    float hazeY = (uv.y - 0.16) * 4.2;
    float hazeX = (uv.x - 0.5) * 1.45;
    float upperHaze = exp(-(hazeY * hazeY)) * exp(-(hazeX * hazeX));
    col += lerp(t2, t1, 0.45) * upperHaze * (0.045 + 0.055 * saturate(ch0.z + ch2.z));

    // Subtle warm left & cool right side cyclorama arena wing washes
    float wy = (uv.y - 0.46) * 3.0;
    float wingY = exp(-(wy * wy));
    float lx = uv.x * 2.4;
    float rx = (1.0 - uv.x) * 2.4;
    float leftWash = exp(-(lx * lx)) * wingY;
    float rightWash = exp(-(rx * rx)) * wingY;
    col += t0 * leftWash * (0.050 + 0.075 * ch0.z) + t1 * rightWash * (0.050 + 0.075 * ch1.z);

    // Subtle overhead steel stage lighting truss silhouette spanning the upper arena
    float trussCurveY = 0.155 + 0.018 * cos((uv.x - 0.5) * 3.8);
    float dTruss = abs(uv.y - trussCurveY);
    float trussSpan = smoothstep(0.10, 0.17, uv.x) * smoothstep(0.90, 0.83, uv.x);
    float trussBar = (1.0 - smoothstep(0.010, 0.018, dTruss)) * trussSpan;
    float trussLattice = (1.0 - smoothstep(0.002, 0.006, abs(abs(frac(uv.x * 38.0) - 0.5) * 0.032 - dTruss)))
        * (1.0 - smoothstep(0.014, 0.020, dTruss)) * trussSpan;
    float trussRim = (1.0 - smoothstep(0.002, 0.006, abs(dTruss - 0.013))) * trussSpan;
    col = lerp(col, float3(0.012, 0.015, 0.025), saturate(trussBar * 0.85));
    col += float3(0.055, 0.068, 0.095) * (trussLattice * 0.45 + trussRim * 0.65);

    // ------------------------------------------------------------------------
    // 4. Unified Surface Resolution (Primary Curved Wall vs. Glossy Reflected Deck)
    //    6 overhead moving-head spotlight rigs are precomputed once per frame on CPU in cb0
    //    (uSpotOrig / uSpotTarget / uSpotColPow), eliminating 60 texture loads per pixel.
    //    Primary wall and floor reflection are mutually exclusive per pixel, so
    //    evalCurvedScreenProgram & evalCylinderAmbientStrips execute at ONE call site.
    // ------------------------------------------------------------------------
    bool cylInFront = hitCyl && (!hitFloor || tCyl < tFloor);
    bool floorVisible = hitFloor && !cylInFront;

    bool needProg = false;
    float2 progUv = float2(0.5, 0.5);
    float progSoft = 0.0;
    float2 primaryCellF = float2(0.0, 0.0);
    float primaryScreenMask = 0.0;

    bool needStrips = false;
    float stripPhi = 0.0;
    float stripY = 0.0;
    float stripBlur = 1.0;

    // Floor reflection state carried into the single post-evaluation composite
    float3 floorCol = float3(0.027, 0.031, 0.055);
    float floorDeckFade = 1.0;
    float floorRefWallWeight = 0.0;
    float floorRefStripWeight = 0.0;
    float floorRefPhi = 0.0;

    if (cylInFront) {
        // Metallic cabinet bezel just outside the active 96x42 square-pixel LED panel
        float cabMaskX = smoothstep(-0.012 - dSuv.x, -0.012 + dSuv.x, su)
            * (1.0 - smoothstep(1.012 - dSuv.x, 1.012 + dSuv.x, su));
        float cabMaskY = smoothstep(-0.026 - dSuv.y, -0.026 + dSuv.y, sv)
            * (1.0 - smoothstep(1.026 - dSuv.y, 1.026 + dSuv.y, sv));
        float cabMask = cabMaskX * cabMaskY;

        float screenMaskX = smoothstep(-dSuv.x, dSuv.x, su) * (1.0 - smoothstep(1.0 - dSuv.x, 1.0 + dSuv.x, su));
        float screenMaskY = smoothstep(-dSuv.y, dSuv.y, sv) * (1.0 - smoothstep(1.0 - dSuv.y, 1.0 + dSuv.y, sv));
        primaryScreenMask = screenMaskX * screenMaskY;

        if (cabMask > 0.001) {
            float3 cabCol = float3(0.018, 0.022, 0.034) * (0.75 + 0.25 * cos(phiCyl * 1.1));
            float bezelHighlight = (1.0 - smoothstep(0.0, 0.006 + dSuv.y, abs(sv - 1.012))) * cabMaskX;
            cabCol += float3(0.08, 0.10, 0.14) * bezelHighlight;
            col = lerp(col, cabCol, cabMask);
        }

        if (primaryScreenMask > 0.001) {
            float2 gPos = saturate(float2(su, sv)) * STG_LED_GRID;
            float2 cellId = floor(gPos);
            progUv = (cellId + 0.5) / STG_LED_GRID;
            primaryCellF = frac(gPos) - 0.5;
            progSoft = 0.0;
            needProg = true;
        }

        needStrips = true;
        stripPhi = phiCyl;
        stripY = hpCyl.y;
        stripBlur = min(max(1.0, (fwPhi + fwY) * 12.0), 1.6);
    } else if (floorVisible) {
        float3 fp = ro + rd * tFloor;
        float2 fRel = fp.xz - STG_CYL_C;
        float fR = length(fRel);
        float fPhi = atan2(fRel.x, fRel.y);
        floorDeckFade = exp(-max(tFloor - 2.8, 0.0) * 0.14);

        // Dark brushed concert stage deck (#07080E) with subtle radial & concentric panel seams
        float seamFade = smoothstep(10.5, 3.2, tFloor);
        float seamR = 1.0 - smoothstep(0.012, 0.032, abs(frac(fR * 1.15) - 0.5));
        float seamA = 1.0 - smoothstep(0.008, 0.022, abs(frac(fPhi * 3.82) - 0.5));
        floorCol += float3(0.018, 0.022, 0.036) * max(seamR, seamA * 0.75) * seamFade * 0.65;

        // Subtle brushed horizontal floor sheen modulation
        float grain = 0.95 + 0.05 * sin(fp.x * 46.0 + fp.z * 9.0);
        floorCol *= grain;

        // Real 3D reflected ray intersecting the curved LED wall + ambient LED strips
        float3 refRo = fp + float3(0.0, 0.002, 0.0);
        float3 refRd = float3(rd.x, -rd.y, rd.z);
        bool hitRef = false;
        float tRef = intersectConcaveCyl(refRo, refRd, hitRef);

        float ndv = saturate(-rd.y);
        float fresnel = lerp(0.52, 0.18, pow(max(ndv, 1e-4), 0.72));

        if (hitRef) {
            float3 rhp = refRo + refRd * tRef;
            float2 rRel = rhp.xz - STG_CYL_C;
            float rPhi = atan2(rRel.x, rRel.y);
            float rSu = (rPhi + STG_PHI_MAX) / (2.0 * STG_PHI_MAX);
            float rSv = (rhp.y - STG_Y_MIN) / (STG_Y_MAX - STG_Y_MIN);

            float refAtten = exp(-tRef * 0.13) * floorDeckFade;
            float rInX = smoothstep(-0.02, 0.02, rSu) * smoothstep(1.02, 0.98, rSu);
            float rInY = smoothstep(-0.03, 0.03, rSv) * smoothstep(1.03, 0.97, rSv);
            float rMask = rInX * rInY;

            if (rMask > 0.001) {
                progUv = saturate(float2(rSu, rSv));
                progSoft = 1.0;
                needProg = true;
                floorRefPhi = rPhi;
                floorRefWallWeight = rMask * fresnel * refAtten * 0.88;
            }

            needStrips = true;
            stripPhi = rPhi;
            stripY = rhp.y;
            stripBlur = 1.65;
            floorRefStripWeight = fresnel * refAtten * 0.72;
        }

        // Curved front stage-edge neon ribbon on the floor at r = 2.65
        float dRibbon = abs(fR - 2.65);
        [branch]
        if (dRibbon < 0.55 && abs(fPhi) < 1.15) {
            float frontSpan = 1.0 - smoothstep(0.98, 1.12, abs(fPhi));
            float ribDelay = saturate(abs(fPhi) / 1.08 * 0.86) * (114.0 / 127.0);
            float4 bRib1 = AudioLinkBandSmoothFast(1u, ribDelay);
            float4 bRib0 = AudioLinkBandSmoothFast(0u, saturate(ribDelay * 0.85));
            float ribPulse = saturate(bRib1.r * 0.95 + bRib0.r * 0.65 + bRib1.b * 0.35);
            float ribCore = (1.0 - smoothstep(0.014, 0.036, dRibbon)) * frontSpan;
            float ribHalo = exp(-dRibbon * 9.5) * frontSpan;
            float3 ribCol = lerp(t1, t0, saturate(0.28 + 0.55 * bRib0.r));
            floorCol += (lerp(ribCol, float3(1.0, 0.99, 0.98), 0.72) * ribCore * (0.65 + 1.45 * ribPulse)
                + ribCol * ribHalo * (0.16 + 0.55 * ribPulse)) * floorDeckFade;
        }

        // Subtle stepped riser accent right behind the curved screen base (r = 3.22)
        float backCove = exp(-abs(fR - 3.22) * 7.5) * (1.0 - smoothstep(STG_PHI_MAX, STG_PHI_MAX + 0.12, abs(fPhi)));
        floorCol += lerp(t0, t1, 0.5) * backCove * (0.12 + 0.34 * saturate(ch0.z + ch1.z)) * floorDeckFade;

        // Glowing spotlight impact pools where the 6 overhead volumetric beams strike the stage floor
        [loop]
        for (int s = 0; s < 6; s++) {
            float2 dp = (fp.xz - uSpotTarget[s].xz) / float2(0.56, 0.38);
            float d2 = dot(dp, dp);
            float poolCore = exp(-d2 * 3.4);
            float poolSoft = exp(-d2 * 0.95);
            floorCol += uSpotColPow[s].rgb * (poolSoft * 0.26 + poolCore * 0.44) * uSpotColPow[s].w * floorDeckFade;
        }
    }

    // Single-site evaluation of the curved LED program and architectural cylinder LED strips
    float4 evalProg = float4(0.0, 0.0, 0.0, 0.0);
    [branch]
    if (needProg) {
        evalProg = evalCurvedScreenProgram(progUv, bgMode, progSoft, ch0, ch1, ch2, ch3, t0, t1, t2, t3);
    }
    float3 evalStrips = float3(0.0, 0.0, 0.0);
    [branch]
    if (needStrips) {
        evalStrips = evalCylinderAmbientStrips(stripPhi, stripY, stripBlur, t0, t1, t2, t3);
    }

    if (cylInFront) {
        if (primaryScreenMask > 0.001) {
            float3 wallCol = shadeFineSquareLedTile(primaryCellF, dSuv, phiCyl, evalProg);
            col = lerp(col, wallCol, primaryScreenMask);
        }
        col += evalStrips;
    } else if (floorVisible) {
        if (floorRefWallWeight > 0.0005) {
            float3 refWall = evalProg.rgb * (0.82 + 0.18 * cos(floorRefPhi * 0.85));
            floorCol += refWall * floorRefWallWeight;
        }
        floorCol += evalStrips * floorRefStripWeight;
        col = lerp(float3(0.016, 0.019, 0.034), floorCol, saturate(floorDeckFade + 0.22));
    }

    // ------------------------------------------------------------------------
    // 5. 6 Overhead Volumetric Moving-Head Stage Beams & Fixture Lens Flares
    // ------------------------------------------------------------------------
    float3 beamsAdd = float3(0.0, 0.0, 0.0);
    [loop]
    for (int bIdx = 0; bIdx < 6; bIdx++) {
        // Project 3D fixture origin L0 and 3D floor impact L1 into camera NDC space
        float3 v0 = uSpotOrig[bIdx].xyz - ro;
        float3 v1 = uSpotTarget[bIdx].xyz - ro;
        float z0 = max(dot(v0, camFwd), 0.2);
        float z1 = max(dot(v1, camFwd), 0.2);
        float2 s0 = float2(dot(v0, camRight), dot(v0, camUp)) * (STG_FOCAL / z0);
        float2 s1 = float2(dot(v1, camRight), dot(v1, camUp)) * (STG_FOCAL / z1);

        float2 beamVec = s1 - s0;
        float beamLen = max(length(beamVec), 0.05);
        float2 beamDir = beamVec / beamLen;
        float2 beamNrm = float2(-beamDir.y, beamDir.x);

        float2 relP = ndc - s0;
        float along = dot(relP, beamDir) / beamLen;
        float perp = abs(dot(relP, beamNrm));

        // Expanding translucent volumetric cone + crisp narrow inner shaft
        float coneW = lerp(0.014, 0.195, saturate(along));
        float lenMask = smoothstep(-0.025, 0.045, along) * smoothstep(1.16, 0.78, along) * exp(-max(along, 0.0) * 0.52);
        float pCone = perp / max(coneW, 1e-4);
        float pShaft = perp / max(coneW * 0.23, 1e-4);
        float outerCone = exp(-(pCone * pCone) * 2.0);
        float innerShaft = exp(-(pShaft * pShaft) * 2.5);
        float hazeNoise = 0.90 + 0.10 * sin(along * 18.0 - ch0.y * 1.4 + (float)bIdx * 1.7);

        // Bright white moving-head fixture lens + horizontal anamorphic glint at overhead truss
        float dLens = length(relP);
        float lensCore = exp(-dLens * 54.0);
        float lensHalo = exp(-dLens * 13.5);
        float anamorphic = exp(-abs(relP.y) * 90.0) * exp(-abs(relP.x) * 13.5);

        float4 colPow = uSpotColPow[bIdx];
        float pwr = colPow.w;
        float3 bCol = colPow.rgb;
        beamsAdd += bCol * (outerCone * 0.28 + innerShaft * 0.34) * lenMask * hazeNoise * pwr
            + float3(1.0, 0.99, 0.97) * (lensCore * 1.50 + anamorphic * 0.60) * (0.45 + 0.75 * pwr)
            + bCol * lensHalo * (0.30 + 0.44 * pwr);
    }
    col += beamsAdd;

    // Gentle concert vignette + studio tonemap + triangular-PDF anti-banding dither
    float2 vc = uv - 0.5;
    col *= 1.0 - 0.24 * dot(vc, vc);
    col = alTonemap(col * 1.06);
    float n1 = alHash(pos + float2(0.73, 2.91));
    float n2 = alHash(pos + float2(5.17, 1.43));
    col += (n1 + n2 - 1.0) * (1.2 / 255.0);
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 1: PulseTunnel ("脉冲隧道")
/// Sleek 3D octagonal portal tunnel where depth z directly indexes AudioLink delay rows 0..3,
/// ChronoTime twists and undulates the corridor spine, Bass launches glowing neon portal rings,
/// High-Mids energize longitudinal corner rails, and Treble sparks crisp intersection nodes.
const HLSL_PS_AUDIOLINK_TUNNEL: &str = r#"
float2 rot2(float2 p, float a) {
    float c = cos(a);
    float s = sin(a);
    return float2(p.x * c - p.y * s, p.x * s + p.y * c);
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 p = (pos - 0.5 * size) * uViewport.w;

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch2 = AudioLinkChrono(2u);
    float4 ch3 = AudioLinkChrono(3u);
    float4 meta = AudioLinkBusMeta();
    float active = saturate(meta.w);

    float3 col0 = AudioLinkTheme(0u);
    float3 col1 = AudioLinkTheme(1u);
    float3 col2 = AudioLinkTheme(2u);
    float3 col3 = AudioLinkTheme(3u);

    // Subtle organic corridor camera sway + ChronoTime twist
    float baseTwist = ch1.x * 0.24 + sin(ch0.y * 0.28) * 0.16;
    float2 camShift = float2(
        sin(ch1.x * 0.36) * 0.042,
        cos(ch2.x * 0.31) * 0.032
    ) * (0.25 + 0.75 * active);

    float2 q0 = p - camShift;
    float rEst = max(length(q0), 0.022);
    float zEst = 0.72 / rEst;

    // Gentle spine undulation down -Z driven by Low-Mid + ChronoTime
    float bendScale = saturate((zEst - 0.8) * 0.12) * (0.35 + 0.65 * ch1.z);
    float2 bend = float2(
        sin(zEst * 0.22 - ch1.x * 0.45),
        cos(zEst * 0.19 - ch2.x * 0.38)
    ) * 0.055 * bendScale;

    float2 q = rot2(q0 + bend, baseTwist + zEst * 0.035 * (0.35 + 0.65 * ch1.z));

    // Exact 8-sided octagonal corridor wall projection
    float sector = AL_PI * 0.25;
    float ang = atan2(q.y, q.x);
    float angPos = ang + AL_PI + sector * 0.5;
    float sectorIdx = floor(angPos / sector);
    float aLoc = (angPos - sectorIdx * sector) - sector * 0.5;
    float rOct = length(q) * cos(aLoc) / cos(sector * 0.5);

    // Perspective depth along corridor (-Z)
    float z = 0.68 / max(rOct, 0.015);
    float fog = exp(-z * 0.22);
    float nearFade = smoothstep(0.022, 0.085, rOct);
    // Smoothly attenuate ultra-dense distant ribs so vanishing point stays clean without moire
    float ribFade = smoothstep(8.2, 2.8, z);

    // Direct AudioLink delay sampling: depth z indexes 128-frame delay rows 0..3
    float delayTex = frac(z * 0.14) * 120.0;
    float delay01 = delayTex / 127.0;
    float4 b0 = AudioLinkBand(0u, delay01);
    float4 b1 = AudioLinkBand(1u, delay01);
    float4 b2 = AudioLinkBand(2u, delay01);
    float4 b3 = AudioLinkBand(3u, delay01);
    float4 cc = AudioLinkCCStrip(frac(delay01 * 0.85 + sectorIdx * 0.125));

    // Base deep obsidian architectural corridor walls with subtle facet shading
    float facetShade = 0.55 + 0.45 * cos(aLoc * 4.0);
    float panelGroove = smoothstep(0.02, 0.07, abs(frac(z * 1.45 - ch0.x * 0.42) - 0.5));
    float3 wallBase = float3(0.010, 0.014, 0.028) * facetShade * (0.72 + 0.28 * panelGroove);

    // Traveling continuous AudioLink bass & low-mid derivative wave wash along corridor walls
    float bassWave = pow(max(b0.b, 1e-4), 1.45) + b0.r * 0.65 + b0.g * 0.35;
    float lowMidWave = pow(max(b1.b, 1e-4), 1.40) + b1.r * 0.45;
    float3 wallGlow = col0 * bassWave * 0.24 + col1 * lowMidWave * 0.18 + cc.rgb * cc.a * 0.06;

    // 1. Bass Luminous Octagonal Portal Rings advancing down the corridor
    float ringFreq = 1.40;
    float ringPhase = z * ringFreq - ch0.x * 0.48;
    float ringCell = abs(frac(ringPhase) - 0.5);
    float ringWidth = (0.013 + 0.016 * b0.r + 0.010 * b0.g) * (1.0 + z * 0.10);
    float ringCore = (1.0 - smoothstep(ringWidth * 0.35, ringWidth * 1.45, ringCell)) * ribFade;
    float ringHalo = exp(-ringCell * (15.0 - 5.2 * b0.b)) * (0.14 + 1.25 * b0.r + 0.68 * b0.g) * (0.35 + 0.65 * ribFade);
    float3 ringColor = lerp(col0, lerp(col3, float3(1.0, 0.94, 0.90), 0.32), saturate(ringCore * 0.38 + b0.g * 0.42));
    float3 rings = ringColor * (ringCore * (0.34 + 1.75 * b0.r + 0.85 * b0.g) + ringHalo * 0.62);

    // 2. Low-Mid Offset Harmonic Sub-Rings (half-phase sleek neon ribs)
    float subCell = abs(frac(ringPhase + 0.5) - 0.5);
    float subW = 0.010 * (1.0 + z * 0.12);
    float subLine = (1.0 - smoothstep(subW * 0.6, subW * 2.4, subCell)) * ribFade;
    float subHalo = exp(-subCell * 19.0) * (0.08 + 0.78 * b1.b + 0.35 * b1.r) * (0.35 + 0.65 * ribFade);
    float3 subRings = col1 * (subLine * (0.18 + 1.25 * b1.r + 0.40 * b1.g) + subHalo * 0.45);

    // 3. High-Mid Longitudinal Side-Rails at the 8 octagonal vertices
    float cornerAngDist = abs(abs(aLoc) - sector * 0.5);
    float railMetric = cornerAngDist * max(rOct, 0.045);
    float railAA = max(0.0022, uViewport.w * 1.6);
    float railCore = 1.0 - smoothstep(railAA * 0.55, railAA * 2.5, railMetric);
    float railHalo = exp(-railMetric * 56.0) * (0.12 + 1.15 * b2.b + 0.45 * b2.r);
    float3 rails = lerp(col2, col1, 0.22) * (railCore * (0.30 + 1.45 * b2.r + 0.55 * b2.g) + railHalo * 0.50);

    // Subtle secondary mid-facet guide rails
    float midFacetMetric = abs(aLoc) * max(rOct, 0.045);
    float midRail = (1.0 - smoothstep(railAA * 0.5, railAA * 2.2, midFacetMetric)) * (0.05 + 0.36 * b1.r) * ribFade;
    rails += col1 * midRail * 0.38;

    // 4. Treble Sparkling Node Highlights at Ring x Corner-Rail Intersections
    float nodeZ = ringCell / max(ringFreq * 0.11, 0.04);
    float nodeA = railMetric * 24.0;
    float nodeD = sqrt(nodeZ * nodeZ + nodeA * nodeA);
    float nodeCore = exp(-nodeD * 4.8);
    float nodeCross = exp(-(abs(nodeZ) * 7.8 + abs(nodeA) * 2.4)) + exp(-(abs(nodeZ) * 2.4 + abs(nodeA) * 7.8));
    float trebleSpark = (0.12 + 1.45 * b3.r + 0.72 * b3.b + 0.65 * b3.g) * ribFade;
    float3 nodes = lerp(col3, float3(1.0, 0.97, 0.92), 0.38) * (nodeCore * 1.25 + nodeCross * 0.38) * trebleSpark;

    // Compose illuminated corridor with clean atmospheric distance fog
    float3 tunnelCol = (wallBase + wallGlow + rings + subRings + rails + nodes) * fog * nearFade;

    // 5. Elegant Vanishing-Point Portal Core (modulated by live DFT + Beat bloom)
    float rCenter = length(q0);
    float dftU = abs(ang) / AL_PI;
    float4 dft = AudioLinkDFT(dftU);
    float portalRingR = 0.056 + 0.016 * ch0.z + 0.020 * dft.g;
    float portalEdge = abs(rCenter - portalRingR);
    float portalRim = exp(-portalEdge * 105.0) * (0.42 + 1.10 * dft.g + 0.55 * ch0.w);
    float portalInnerDark = smoothstep(0.015, portalRingR * 0.92, rCenter);
    float portalMist = exp(-rCenter * 10.5) * (0.20 + 0.55 * ch0.z + 0.28 * ch1.z);
    float3 coreGlow = lerp(col1, col0, 0.45 + 0.35 * sin(ch0.x * 0.6)) * portalMist
        + lerp(col1, col3, 0.52) * portalRim;

    // Deep cosmic-obsidian void backdrop behind the aperture
    float3 voidBg = float3(0.008, 0.010, 0.020) + col2 * 0.016 * exp(-rCenter * 3.5);
    float3 col = voidBg + tunnelCol + coreGlow * (0.35 + 0.65 * portalInnerDark);

    // Subtle radial edge vignette + anti-banding dither
    float2 vc = pos / size - 0.5;
    col *= 1.0 - 0.30 * dot(vc, vc);
    col = alTonemap(col * 1.06);
    col += (alHash(pos * 1.37 + float2(1.1, 4.7)) - 0.5) * 0.004;
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 2: ChronoTerrain ("声链地形")
/// 3D raymarched perspective AudioLink ridge terrain (lower 58%) where each depth row samples
/// delayed 4-band & DFT history with glowing wireframe elevation ridges, paired with a dark
/// atmospheric sky, radiant segmented ColorChord sun with DFT corona, and horizon waveform.
const HLSL_PS_AUDIOLINK_TERRAIN: &str = r#"
float terrainHeight(float wx, float wz, float4 ch0, out float bandMix, out float crestEnergy) {
    float delay01 = saturate((wz - 1.2) / 14.5) * (115.0 / 127.0);
    float4 b0 = AudioLinkBand(0u, delay01);
    float4 b1 = AudioLinkBand(1u, delay01);
    float4 b2 = AudioLinkBand(2u, delay01);
    float4 b3 = AudioLinkBand(3u, delay01);

    float ax = abs(wx);
    float dftU = saturate(ax / 7.2);
    float4 dft = AudioLinkDFT(dftU);

    // Sleek central canyon lane leading straight toward the sun, dramatic flanking mountain ridges
    float valley = smoothstep(0.65, 2.35, ax);
    float farRoll = smoothstep(0.0, 1.8, wz - 0.8);

    // Smooth harmonic spatial profile so ridges read as sculpted 3D mountain waves
    float waveA = 0.5 + 0.5 * cos(ax * 1.35 - 0.7);
    float waveB = 0.5 + 0.5 * sin(ax * 2.45 + wz * 0.42 - ch0.x * 0.65);
    float waveC = 0.5 + 0.5 * cos(ax * 0.65 - wz * 0.28 + 1.1);

    // Blend the 4 AudioLink derivative flux bands across lateral ridges + central bass pulse ripples
    float bassPulse = (0.68 * b0.r + 0.32 * b0.b) * (1.0 - valley * 0.35);
    float midRidge = ((0.65 * b1.r + 0.35 * b1.b) * 0.55 + (0.65 * b2.r + 0.35 * b2.b) * 0.45) * waveA;
    float treblePeak = (0.70 * b3.r + 0.30 * b3.b) * waveB * 0.62;
    float dftSculpt = dft.g * (0.45 + 0.55 * waveC);

    // Keep subtle sculptural silhouette even on quiet passages
    float baseSculpt = valley * (0.28 + 0.42 * waveA + 0.22 * waveC);
    float audioLift = valley * (1.05 * (0.65 * b0.r + 0.35 * b0.b) + 1.35 * midRidge + 0.62 * dftSculpt + 0.68 * treblePeak)
        + (1.0 - valley) * (0.18 * bassPulse * (0.5 + 0.5 * sin(wz * 1.6 - ch0.x * 2.2)));

    bandMix = saturate(ax / 6.2);
    crestEnergy = saturate(b0.r * 0.55 + b0.g * 0.25 + midRidge * 0.75 + dft.g * 0.35 + b3.r * 0.42);
    return (baseSculpt + audioLift) * farRoll;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;

    float horizonY = 0.42;
    float2 p = float2((uv.x - 0.5) * uViewport.z, horizonY - uv.y);

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch2 = AudioLinkChrono(2u);
    float4 ch3 = AudioLinkChrono(3u);

    float3 col0 = AudioLinkTheme(0u);
    float3 col1 = AudioLinkTheme(1u);
    float3 col2 = AudioLinkTheme(2u);
    float3 col3 = AudioLinkTheme(3u);

    // ------------------------------------------------------------------------
    // 1. Atmospheric Dark Studio Sky + Radiant Segmented ColorChord Sun
    // ------------------------------------------------------------------------
    float skyT = saturate(p.y / max(horizonY, 0.01));
    float3 skyCol = lerp(float3(0.025, 0.022, 0.052), float3(0.008, 0.010, 0.022), pow(max(skyT, 1e-4), 0.65));

    // Horizon atmospheric bloom energized by Bass & Low-Mids
    float horBand = exp(-abs(p.y) * 14.0);
    float3 horizonTint = lerp(col2, col0, 0.48) * (0.28 + 0.48 * ch0.z) + col1 * (0.14 + 0.22 * ch1.z);
    skyCol += horizonTint * horBand * exp(-abs(p.x) * 1.15);

    // Crisp subtle starfield in upper sky
    if (p.y > 0.03) {
        float2 starCell = floor(pos * 0.16);
        float sh = alHash(starCell);
        if (sh > 0.992) {
            float2 sf = frac(pos * 0.16) - 0.5;
            float sd = length(sf);
            float tw = 0.55 + 0.45 * sin(ch3.x * 2.4 + sh * 120.0);
            float star = (1.0 - smoothstep(0.05, 0.24, sd)) * tw * smoothstep(0.03, 0.18, p.y);
            skyCol += lerp(float3(0.85, 0.92, 1.0), col3, 0.35) * star * (0.55 + 0.55 * ch3.z);
        }
    }

    // Radiant segmented AudioLink Sun above the horizon
    float2 sunCenter = float2(0.0, 0.155);
    float2 sp = p - sunCenter;
    float sunDist = length(sp);
    float sunRadius = 0.195 + 0.014 * ch0.z + 0.010 * ch0.w;

    // Outer DFT spectral corona halo radiating around the sun
    float sunAng = atan2(sp.y, sp.x);
    float coronaDftU = abs(sunAng) / AL_PI;
    float4 coronaDft = AudioLinkDFT(coronaDftU);
    float4 coronaCC = AudioLinkCCStrip(frac(coronaDftU * 0.75 + ch2.x * 0.04));
    float coronaReach = sunRadius + 0.025 + 0.095 * coronaDft.g + 0.035 * coronaDft.b;
    float coronaAura = exp(-max(sunDist - sunRadius, 0.0) * (10.5 - 3.5 * coronaDft.g))
        * smoothstep(coronaReach + 0.14, sunRadius * 0.92, sunDist);
    float3 coronaCol = lerp(col0, lerp(col3, coronaCC.rgb, 0.45), 0.5);
    skyCol += coronaCol * coronaAura * (0.34 + 0.62 * coronaDft.g + 0.35 * ch0.w);

    // Crisp DFT corona ring ticks just outside the sun rim
    float rimRing = exp(-abs(sunDist - (sunRadius + 0.014 + 0.038 * coronaDft.g)) * 135.0);
    skyCol += lerp(col3, float3(1.0, 0.96, 0.90), 0.45) * rimRing * (0.28 + 0.95 * coronaDft.r) * step(-0.01, p.y);

    // Sun disc with classic AudioLink horizontal scan-slices
    float sunAA = max(uViewport.w * 1.8, 0.002);
    float sunMask = (1.0 - smoothstep(sunRadius - sunAA, sunRadius + sunAA, sunDist)) * smoothstep(-0.004, 0.008, p.y);
    if (sunMask > 0.001) {
        float sunV = saturate((sp.y + sunRadius) / (2.0 * sunRadius));
        float4 sunCC = AudioLinkCCStrip(saturate(1.0 - sunV * 0.85));
        float3 sunGrad = lerp(col2, col0, smoothstep(0.05, 0.52, sunV));
        sunGrad = lerp(sunGrad, col3, smoothstep(0.45, 0.96, sunV));
        sunGrad = lerp(sunGrad, sunCC.rgb * 1.15, 0.22 * sunCC.a);

        // Clean horizontal retro-studio scan cuts across lower 58% of sun
        float cutRegion = smoothstep(0.62, 0.10, sunV);
        float stripePos = frac(sunV * 13.0 - ch0.x * 0.15);
        float cutWidth = (0.08 + 0.36 * cutRegion) * (1.0 - 0.18 * ch0.z);
        float sliceMask = smoothstep(cutWidth - 0.03, cutWidth + 0.03, stripePos);
        float finalSun = sunMask * lerp(1.0, sliceMask, step(0.02, cutRegion));
        skyCol = lerp(skyCol, sunGrad * (1.22 + 0.25 * ch0.z), finalSun);
    }

    // Horizon Stereo Waveform Trace (ALPASS_WAVEFORM) composited into the horizon plane
    // so foreground 3D mountain ridges cleanly occlude it for real parallax depth
    float4 wf = AudioLinkWave(uv.x);
    float wfScale = 0.044 * smoothstep(0.0, 0.10, uv.x) * smoothstep(1.0, 0.90, uv.x);
    float wfDistL = abs(p.y - 0.015 - wf.x * wfScale);
    float wfDistR = abs(p.y - 0.015 - wf.y * wfScale);
    float wfAA = max(uViewport.w * 2.2, 0.0025);
    float traceL = (1.0 - smoothstep(wfAA * 0.4, wfAA * 2.1, wfDistL)) + exp(-wfDistL * 110.0) * 0.35;
    float traceR = (1.0 - smoothstep(wfAA * 0.4, wfAA * 2.1, wfDistR)) + exp(-wfDistR * 110.0) * 0.35;
    float wfVis = 0.30 + 0.70 * saturate(ch0.z + ch1.z + ch2.z);
    skyCol += col1 * traceL * 0.65 * wfVis + col0 * traceR * 0.50 * wfVis;

    // ------------------------------------------------------------------------
    // 2. 3D Perspective Heightfield Raymarch for AudioLink Ridge Terrain
    // ------------------------------------------------------------------------
    float3 ro = float3(0.0, 1.55, 0.0);
    float3 rd = normalize(float3(p.x, p.y - 0.055, 1.28));

    bool hit = false;
    float hitLo = 1.20;
    float hitHi = 1.20;
    float hitT = 0.0;
    float hitH = 0.0;
    float hitBandMix = 0.0;
    float hitCrest = 0.0;

    if (rd.y < 0.24) {
        bool lowPower = uFrame.w > 0.5;
        int maxSteps = lowPower ? 26 : 38;
        float stepBase = lowPower ? 0.14 : 0.11;
        float stepScale = lowPower ? 0.056 : 0.044;
        float t = 1.20;
        float prevT = t;

        [loop]
        for (int stepIdx = 0; stepIdx < 38; stepIdx++) {
            if (stepIdx >= maxSteps || t > 17.5) {
                break;
            }
            float3 rp = ro + rd * t;
            float bm = 0.0;
            float ce = 0.0;
            float h = terrainHeight(rp.x, rp.z, ch0, bm, ce);
            if (rp.y - h <= 0.0) {
                hitLo = prevT;
                hitHi = t;
                hitH = h;
                hitBandMix = bm;
                hitCrest = ce;
                hit = true;
                break;
            }
            prevT = t;
            t += stepBase + stepScale * t;
        }

        // Binary search refinement hoisted outside raymarch [loop]: avoids D3DCompiler_43
        // error X3531 and slashes temp register count from 57 to ~20.
        if (hit) {
            float lo = hitLo;
            float hi = hitHi;
            [loop]
            for (int r = 0; r < 4; r++) {
                float midT = 0.5 * (lo + hi);
                float3 mp = ro + rd * midT;
                float mbm = 0.0;
                float mce = 0.0;
                float mh = terrainHeight(mp.x, mp.z, ch0, mbm, mce);
                if (mp.y - mh <= 0.0) {
                    hi = midT;
                    hitH = mh;
                    hitBandMix = mbm;
                    hitCrest = mce;
                } else {
                    lo = midT;
                }
            }
            hitT = hi;
        }
    }

    float3 col = skyCol;

    if (hit) {
        float3 hp = ro + rd * hitT;
        float wz = hp.z;
        float wx = hp.x;

        // Analytic heightfield normal via finite difference for metallic dark-slope lighting
        float eps = 0.08;
        float bmX = 0.0;
        float ceX = 0.0;
        float bmZ = 0.0;
        float ceZ = 0.0;
        float hx = terrainHeight(wx + eps, wz, ch0, bmX, ceX);
        float hz = terrainHeight(wx, wz + eps, ch0, bmZ, ceZ);
        float3 nrm = normalize(float3(hitH - hx, eps, hitH - hz));

        float3 sunDir = normalize(float3(0.0, 0.32, 1.0));
        float ndl = saturate(dot(nrm, sunDir));
        float ndv = saturate(dot(nrm, -rd));
        float fresnel = pow(max(1.0 - ndv, 1e-4), 3.0);
        float grazingBoost = lerp(1.85, 1.0, smoothstep(0.08, 0.45, ndv));

        // Deep obsidian reflective terrain body
        float3 bodyCol = float3(0.010, 0.013, 0.028)
            + lerp(col2, col0, 0.45) * ndl * 0.15
            + lerp(col1, col3, 0.35) * fresnel * (0.14 + 0.26 * hitCrest);

        // Crisp anti-aliased 3D perspective wireframe grid aligned to AudioLink delay rows
        float gridX = abs(frac(wx * 1.15 + 0.5) - 0.5);
        float gridZ = abs(frac(wz * 1.05 - ch0.x * 0.72 + 0.5) - 0.5);
        float aaX = clamp((0.015 + wz * 0.0055) * grazingBoost, 0.015, 0.16);
        float aaZ = clamp((0.017 + wz * 0.0068) * grazingBoost, 0.017, 0.18);

        float lineX = 1.0 - smoothstep(aaX * 0.40, aaX * 1.90, gridX);
        float lineZ = 1.0 - smoothstep(aaZ * 0.40, aaZ * 1.90, gridZ);
        float gridMask = max(lineX * 0.85, lineZ);

        // Soft glowing grid halo
        float glowX = exp(-gridX * 19.0) * 0.28;
        float glowZ = exp(-gridZ * 17.0) * 0.42;

        // Color transition: electric cyan valley -> neon violet slopes -> crimson/amber peaks
        float3 gridCol = lerp(col1, col2, smoothstep(0.10, 0.55, hitBandMix));
        gridCol = lerp(gridCol, col0, smoothstep(0.35, 1.10, hitH));
        gridCol = lerp(gridCol, col3, smoothstep(1.05, 1.85, hitH) * (0.45 + 0.55 * hitCrest));

        // Central bass highway accent rails
        float laneRail = exp(-abs(abs(wx) - 0.92) * 15.0);
        float3 laneGlow = lerp(col1, col3, 0.30) * laneRail * (0.28 + 0.88 * ch0.z);

        // Elevation crest rim highlight
        float crestGlow = smoothstep(0.60, 1.70, hitH) * (0.16 + 0.52 * hitCrest);

        float3 terrCol = bodyCol
            + gridCol * (gridMask * (0.78 + 1.18 * hitCrest) + (glowX + glowZ) * (0.34 + 0.52 * hitCrest))
            + laneGlow
            + lerp(col0, col3, 0.55) * crestGlow * 0.42;

        // Smooth perspective horizon fog blending distant terrain seamlessly into radiant haze
        float fog = exp(-max(wz - 2.2, 0.0) * 0.155);
        float3 fogCol = lerp(float3(0.018, 0.015, 0.038), horizonTint * 0.62, exp(-abs(p.x) * 1.15));
        col = lerp(fogCol, terrCol, fog);
    }

    // Subtle edge vignette + dither
    float2 vc = uv - 0.5;
    col *= 1.0 - 0.24 * dot(vc, vc);
    col = alTonemap(col * 1.08);
    col += (alHash(pos * 1.29 + float2(2.3, 7.1)) - 0.5) * 0.004;
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 3: ColorChordMatrix ("色弦矩阵")
/// Geometric hexagonal AudioLink LED tile wall driven by radial 128-frame delay rings,
/// 4-band interference, and ColorChord harmonic strip, plus a crisp bottom-right inset
/// Live `_AudioTexture` Bus Monitor HUD reading all bus rows directly from GPU SRV `t0`.
const HLSL_PS_AUDIOLINK_MATRIX: &str = r#"
// Exact integer-quantized flat-top hexagonal lattice (zero fp32 cell-ID seam flicker).
float4 hexCoords(float2 uv) {
    float2 r = float2(1.0, 1.7320508);
    float2 h = r * 0.5;
    float2 ca = floor(uv / r);
    float2 cb = floor((uv - h) / r);
    float2 a = uv - (ca + 0.5) * r;
    float2 b = (uv - h) - (cb + 0.5) * r;
    if (dot(a, a) < dot(b, b)) {
        return float4(a.x, a.y, (ca.x + 0.5) * r.x, (ca.y + 0.5) * r.y);
    }
    return float4(b.x, b.y, (cb.x + 1.0) * r.x, (cb.y + 1.0) * r.y);
}

float hexEdgeDist(float2 p) {
    float2 a = abs(p);
    return max(dot(a, normalize(float2(1.0, 1.7320508))), a.x);
}

float sdRoundedBox(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float2 p = (pos - 0.5 * size) * uViewport.w;

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch2 = AudioLinkChrono(2u);
    float4 ch3 = AudioLinkChrono(3u);

    float3 col0 = AudioLinkTheme(0u);
    float3 col1 = AudioLinkTheme(1u);
    float3 col2 = AudioLinkTheme(2u);
    float3 col3 = AudioLinkTheme(3u);

    // ------------------------------------------------------------------------
    // 1. Geometric Hexagonal AudioLink LED Tile Field
    // ------------------------------------------------------------------------
    float hexScale = 12.2;
    float4 hc = hexCoords(p * hexScale);
    float2 localP = hc.xy;
    float2 cellCenter = hc.zw / hexScale;

    float dist = length(cellCenter);
    float ang = atan2(cellCenter.y, cellCenter.x);
    // Symmetric periodic angle in [0..1] eliminates any +/-PI branch-cut discontinuity
    float angSym = abs(ang) / AL_PI;

    // Radial delay-line lookup: concentric waves march outward directly from _AudioTexture
    float delay01 = saturate(dist * 1.15) * (115.0 / 127.0);
    float4 b0 = AudioLinkBand(0u, delay01);
    float4 b1 = AudioLinkBand(1u, saturate(delay01 + 0.06));
    float4 b2 = AudioLinkBand(2u, delay01);
    float4 b3 = AudioLinkBand(3u, saturate(delay01 * 0.72));

    // Harmonic ColorChord strip lookup + Theme harmonization
    float ccU = frac(dist * 0.65 + angSym * 0.45 + ch2.x * 0.025);
    float4 cc = AudioLinkCCStrip(ccU);
    float4 dftCell = AudioLinkDFT(saturate(dist * 1.08));

    // Crisp radial AudioLink wavefront rings + 6-fold harmonic sectors on dark obsidian ground
    float ringWave = pow(max(0.5 + 0.5 * cos(dist * 24.0 - ch0.x * 2.2), 1e-4), 2.2);
    float sectorWave = pow(max(0.5 + 0.5 * cos(ang * 6.0 + ch1.x * 0.80 - dist * 5.0), 1e-4), 1.8);
    float shimmer = pow(max(0.5 + 0.5 * sin(dot(hc.zw, float2(1.73, 2.41)) + ch3.x * 2.3), 1e-4), 2.6);

    float bassPulse = (0.72 * b0.r + 0.28 * b0.b) * (0.28 + 0.72 * ringWave) + b0.g * 0.55;
    float lowMidPulse = (0.68 * b1.r + 0.32 * b1.b) * (0.22 + 0.78 * sectorWave);
    float highMidPulse = (0.68 * b2.r + 0.32 * b2.b) * (0.30 + 0.70 * dftCell.g);
    float trebleSpark = (0.68 * b3.r + 0.32 * b3.g) * shimmer;

    float rawEnergy = bassPulse * 0.68 + lowMidPulse * 0.46 + highMidPulse * 0.38 + trebleSpark * 0.44;
    // High-contrast studio power curve so quiet valleys remain dark machined obsidian
    float tileEnergy = pow(saturate(rawEnergy), 1.45);
    float rimEnergy = saturate(highMidPulse * 0.90 + bassPulse * 0.80 + trebleSpark * 0.95);

    // Vivid saturated ColorChord + AudioLink Theme palette per hex module
    float3 themeBlend = lerp(col0, col1, saturate(sectorWave * 0.80 + lowMidPulse * 0.40));
    themeBlend = lerp(themeBlend, col2, smoothstep(0.18, 0.72, dist) * 0.58);
    themeBlend = lerp(themeBlend, col3, saturate(trebleSpark * 0.85));
    // Boost ColorChord saturation cleanly without desaturating toward gray
    float ccMax = max(cc.r, max(cc.g, cc.b));
    float3 ccVivid = (ccMax > 0.05) ? pow(saturate(cc.rgb / ccMax), 1.35) : themeBlend;
    float3 tileHue = pow(saturate(lerp(themeBlend, ccVivid, saturate(cc.a * 0.62))), 1.12);

    // Precision hex tile bezel, recessed obsidian glass, crisp neon rim, and glowing LED diffuser
    float hd = hexEdgeDist(localP);
    float pxHex = hexScale * uViewport.w;
    float groutMask = 1.0 - smoothstep(0.452 - pxHex * 1.4, 0.466 + pxHex * 1.0, hd);
    float innerRim = (1.0 - smoothstep(0.010, 0.034 + pxHex * 1.4, abs(hd - 0.410))) * groutMask;
    float bevelSheen = smoothstep(0.18, -0.35, localP.y) * innerRim;
    float coreDiffuser = exp(-dot(localP, localP) * (8.5 - 3.6 * tileEnergy)) * groutMask;
    float centerDiode = exp(-dot(localP, localP) * 42.0) * groutMask;

    // Deep obsidian grout + architectural dark-glass tile base
    float3 col = float3(0.006, 0.008, 0.016);
    float3 tileBase = float3(0.016, 0.021, 0.038) * (0.68 + 0.32 * (1.0 - hd * 1.65))
        + float3(0.035, 0.048, 0.075) * bevelSheen * 0.45;

    float3 tileLit = tileBase
        + tileHue * coreDiffuser * (0.08 + 1.55 * tileEnergy)
        + lerp(tileHue, col3, 0.16) * innerRim * (0.10 + 1.12 * rimEnergy)
        + lerp(tileHue, float3(1.0, 0.96, 0.92), 0.20) * centerDiode * (0.04 + 1.05 * pow(tileEnergy, 1.45));

    // Central bass emitter focal halo
    float centerGlow = exp(-dist * 5.8) * (0.14 + 0.48 * ch0.z + 0.40 * ch0.w);
    col = lerp(col, tileLit, groutMask);
    col += lerp(col0, col3, 0.28) * centerGlow * 0.45;

    // Gentle vignette before HUD so HUD stays crisp and legible
    float2 vc = uv - 0.5;
    col *= 1.0 - 0.30 * dot(vc, vc);
    col = alTonemap(col * 1.10);

    // ------------------------------------------------------------------------
    // 2. Bottom-Right Live _AudioTexture Bus Monitor HUD (~24% W x 21% H)
    // ------------------------------------------------------------------------
    float2 hudMin = float2(0.735, 0.755);
    float2 hudMax = float2(0.975, 0.965);
    float2 hudCenterPx = 0.5 * (hudMin + hudMax) * size;
    float2 hudHalfPx = 0.5 * (hudMax - hudMin) * size;
    float hudRadiusPx = max(6.0, size.y * 0.015);
    float hudSd = sdRoundedBox(pos - hudCenterPx, hudHalfPx, hudRadiusPx);

    // Soft outer drop shadow around the HUD glass panel
    float shadow = exp(-max(hudSd, 0.0) * 0.14) * 0.62;
    col *= 1.0 - shadow * step(0.0, hudSd);

    if (hudSd < 2.0) {
        float panelMask = 1.0 - smoothstep(-1.0, 1.0, hudSd);
        float borderMask = 1.0 - smoothstep(0.2, 1.6, abs(hudSd + 0.6));

        // Dark studio obsidian glass backdrop
        float3 hudBg = lerp(col * 0.18, float3(0.018, 0.023, 0.040), 0.92);

        // Inner padded content coordinates huv in [0..1]^2
        float2 pad = float2(0.010, 0.014);
        float2 innerMin = hudMin + pad;
        float2 innerMax = hudMax - pad;
        float2 huv = (uv - innerMin) / max(innerMax - innerMin, float2(1e-4, 1e-4));

        if (huv.x >= 0.0 && huv.x <= 1.0 && huv.y >= 0.0 && huv.y <= 1.0) {
            // Subtle vertical time-grid ticks + crisp horizontal section hairlines
            float gridTick = 1.0 - smoothstep(0.0, 0.010, abs(frac(huv.x * 4.0) - 0.5));
            hudBg += float3(0.03, 0.04, 0.06) * gridTick * 0.45;
            float div1 = 1.0 - smoothstep(0.0, 0.008, abs(huv.y - 0.515));
            float div2 = 1.0 - smoothstep(0.0, 0.008, abs(huv.y - 0.745));
            float div3 = 1.0 - smoothstep(0.0, 0.008, abs(huv.y - 0.915));
            hudBg += float3(0.16, 0.20, 0.28) * max(div1, max(div2, div3)) * 0.55;

            // (A) Top 50%: 4 AudioLink Derivative-Flux Delay Strips (Rows 0..3: Bass, LowMid, HighMid, Treble)
            if (huv.y < 0.50) {
                float bandF = (huv.y / 0.50) * 4.0;
                uint bandIdx = min((uint)floor(bandF), 3u);
                float localY = frac(bandF);
                float laneMask = smoothstep(0.04, 0.10, localY) * smoothstep(0.96, 0.90, localY);

                // Map interior of lane cleanly to [0.0 (floor) .. 1.0 (ceiling)]
                float barY = saturate((0.92 - localY) / 0.82);

                // Subtle reference gridlines at 0.5 and 1.0 + clean dark baseline at 0.0
                float gridMid = (1.0 - smoothstep(0.0, 0.055, abs(barY - 0.5))) * laneMask;
                float gridTop = (1.0 - smoothstep(0.0, 0.055, abs(barY - 1.0))) * laneMask;
                float gridBase = (1.0 - smoothstep(0.0, 0.055, barY)) * laneMask;
                float dashMask = 0.55 + 0.45 * step(0.45, frac(huv.x * 24.0));

                float4 bd = AudioLinkBand(bandIdx, huv.x);
                float3 bCol = AudioLinkTheme(bandIdx);
                float pulse = saturate(bd.r);
                float edge = saturate(bd.g);

                // Clean dark valleys (0.0) with crisp rhythmic flux peaks & bright leading edges
                float hasPulse = smoothstep(0.008, 0.035, pulse);
                float fill = smoothstep(barY - 0.05, barY + 0.02, pulse) * hasPulse * laneMask;
                float vertGrad = 0.42 + 0.58 * saturate(barY / max(pulse, 0.08));
                float crestLine = (1.0 - smoothstep(0.0, 0.085, abs(barY - pulse))) * hasPulse * laneMask;
                float edgeHit = edge * fill * 0.55;

                hudBg += float3(0.11, 0.14, 0.22) * (gridMid * 0.42 * dashMask + gridTop * 0.34 + gridBase * 0.30)
                    + bCol * (fill * vertGrad * 0.86)
                    + lerp(bCol, float3(1.0, 0.98, 0.95), 0.62) * (crestLine * 0.92 + edgeHit);
            }
            // (B) Middle 20%: Live 128-bin DFT Spectrum (Row 4, ALPASS_DFT)
            else if (huv.y >= 0.53 && huv.y < 0.73) {
                float localY = (huv.y - 0.53) / 0.20;
                float barY = 1.0 - localY;
                float4 dft = AudioLinkDFT(huv.x);
                float4 stripC = AudioLinkCCStrip(huv.x);
                float3 specCol = lerp(lerp(col1, col0, huv.x), stripC.rgb * 1.20, saturate(stripC.a * 0.65));

                float fill = smoothstep(barY - 0.05, barY + 0.02, saturate(dft.g));
                float peak = 1.0 - smoothstep(0.0, 0.09, abs(barY - saturate(dft.b)));
                hudBg += float3(0.012, 0.016, 0.028)
                    + specCol * fill * 0.90
                    + lerp(col3, float3(1.0, 1.0, 1.0), 0.45) * peak * 0.85;
            }
            // (C) Lower 15%: Live Stereo Waveform Oscilloscope (Row 5, ALPASS_WAVEFORM)
            else if (huv.y >= 0.76 && huv.y < 0.90) {
                float localY = ((huv.y - 0.76) / 0.14) * 2.0 - 1.0;
                float4 wf = AudioLinkWave(huv.x);
                float zeroLine = 1.0 - smoothstep(0.0, 0.08, abs(localY));
                float traceL = 1.0 - smoothstep(0.02, 0.16, abs(localY - wf.x * 0.85));
                float traceR = 1.0 - smoothstep(0.02, 0.16, abs(localY - wf.y * 0.85));
                hudBg += float3(0.08, 0.10, 0.16) * zeroLine * 0.45
                    + col1 * traceL * 0.95
                    + col0 * traceR * 0.85;
            }
            // (D) Bottom 7%: 4 Theme Color Swatch Blocks + Live ColorChord Strip (Rows 7 & 8)
            else if (huv.y >= 0.93) {
                if (huv.x < 0.42) {
                    float swF = (huv.x / 0.42) * 4.0;
                    uint swIdx = min((uint)floor(swF), 3u);
                    float gap = smoothstep(0.06, 0.14, frac(swF)) * smoothstep(0.94, 0.86, frac(swF));
                    hudBg = lerp(hudBg, AudioLinkTheme(swIdx), gap);
                } else if (huv.x > 0.46) {
                    float ccPos = (huv.x - 0.46) / 0.54;
                    float4 ccHud = AudioLinkCCStrip(ccPos);
                    float cMax = max(ccHud.r, max(ccHud.g, ccHud.b));
                    float3 cCol = (cMax > 0.05) ? (ccHud.rgb / cMax) : ccHud.rgb;
                    hudBg = lerp(hudBg, cCol * (0.45 + 0.55 * ccHud.a), 0.95);
                }
            }
        }

        // Crisp translucent studio bezel border on HUD
        float3 borderCol = lerp(float3(0.55, 0.65, 0.80), col1, 0.35);
        hudBg = lerp(hudBg, borderCol, borderMask * 0.55);
        col = lerp(col, saturate(hudBg), panelMask);
    }

    col += (alHash(pos * 1.41 + float2(3.7, 1.9)) - 0.5) * 0.004;
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 4: MinimalLines ("纯线波纹")
/// Architectural rigid horizontal light-conduit bars on deep matte obsidian (#06070B):
/// 8 dead-straight 30px-tall horizontal rails (`y = yCenter`, zero wave deformation) with
/// matte dark body (#10131C), crisp 1px bevels (#1D2232), and precision end caps (`4%..96%` W).
/// Completely calm dark rails at rest; AudioLink derivative flux sends bright luminous segments
/// gliding left-to-right through each rigid 30px conduit with restrained edge light spill.
const HLSL_PS_MINIMAL_LINES: &str = r#"
float4 minimalBarCubic(uint band, float xTex) {
    float x = clamp(xTex, 0.0, 127.0);
    uint y = min(band, 3u);
    uint x0 = (uint)floor(x);
    uint x1 = min(x0 + 1u, 127u);
    float f = frac(x);
    float s = f * f * (3.0 - 2.0 * f);
    return lerp(AudioLinkData(uint2(x0, y)), AudioLinkData(uint2(x1, y)), s);
}

// Unit-spaced C1-smooth Gaussian filter (step = 1.0 texel <= Nyquist) eliminates
// picket-fence comb ripples so each transient renders as one sleek luminous light segment.
float4 minimalBarSmooth(uint band, float xTex) {
    float4 acc = minimalBarCubic(band, xTex) * 0.26;
    acc += (minimalBarCubic(band, xTex - 1.0) + minimalBarCubic(band, xTex + 1.0)) * 0.21;
    acc += (minimalBarCubic(band, xTex - 2.0) + minimalBarCubic(band, xTex + 2.0)) * 0.12;
    acc += (minimalBarCubic(band, xTex - 3.0) + minimalBarCubic(band, xTex + 3.0)) * 0.04;
    return acc;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float W = size.x;
    float H = size.y;

    float3 theme[4];
    theme[0] = AudioLinkTheme(0u);
    theme[1] = AudioLinkTheme(1u);
    theme[2] = AudioLinkTheme(2u);
    theme[3] = AudioLinkTheme(3u);

    // Deep matte obsidian canvas (#06070B) with subtle studio poise
    float3 col = float3(0.024, 0.027, 0.043);
    float2 vc = uv - 0.5;
    col *= 1.0 - 0.14 * dot(vc, vc);

    // Exact 30.0px rigid bar height at 720p+ (scales proportionally below 720p so 8 bars never collide)
    float scaleY = min(H / 720.0, 1.0);
    float halfH = 15.0 * scaleY;
    float pitch = H * 0.105;

    float xLeft = floor(0.04 * W + 0.5);
    float xRight = floor(0.96 * W + 0.5);
    float barW = max(xRight - xLeft, 1.0);
    float xCenter = 0.5 * (xLeft + xRight);
    float rCap = clamp(halfH * 0.18, 1.0, 2.5);
    float2 boxHalf = float2(0.5 * barW, halfH);

    float spillScale = max(14.0 * scaleY, 2.0);
    float spillCutoff = halfH + spillScale * 3.8;

    int centerIdx = clamp((int)floor((pos.y - 0.5 * H) / max(pitch, 1.0) + 3.5 + 0.5), 0, 7);
    int idxStart = max(0, centerIdx - 1);
    int idxEnd = min(7, centerIdx + 1);

    [loop]
    for (int idx = idxStart; idx <= idxEnd; idx++) {
        // Strictly straight horizontal bar centered at yCenter (ZERO vertical displacement or deformation)
        float yCenter = floor(0.5 * H + ((float)idx - 3.5) * pitch + 0.5);
        float dy = abs(pos.y - yCenter);

        if (dy < spillCutoff) {
            float2 rel = float2(pos.x - xCenter, pos.y - yCenter);
            float2 qBox = abs(rel) - (boxHalf - float2(rCap, rCap));
            float sdBar = length(max(qBox, 0.0)) + min(max(qBox.x, qBox.y), 0.0) - rCap;
            float barMask = 1.0 - smoothstep(-0.55, 0.55, sdBar);

            uint band = (uint)idx & 3u;
            float phaseOff = (float)(idx >> 2) * 10.0;
            float u = saturate((pos.x - xLeft) / barW);
            float delayTex = clamp(u * 116.0 + phaseOff, 0.0, 127.0);

            float4 bd = minimalBarSmooth(band, delayTex);
            float pulse = saturate(bd.r * 1.15);
            float edge = saturate(
                minimalBarCubic(band, delayTex).g * 0.50
                    + (minimalBarCubic(band, delayTex - 0.85).g
                        + minimalBarCubic(band, delayTex + 0.85).g)
                        * 0.25
            );
            float glowSeg = smoothstep(0.06, 0.72, pulse);

            float3 themeCol = theme[band];

            // Resting architectural conduit: matte #10131C body + crisp 1px #1D2232 top/bottom bevel & end caps
            float normDy = saturate(dy / max(halfH, 1.0));
            float groove = 0.88 + 0.14 * (normDy * normDy);
            float3 railBody = float3(0.063, 0.075, 0.110) * groove;
            float bevelMask = 1.0 - smoothstep(0.0, 1.15, abs(sdBar + 0.75));
            float topCatch = (rel.y < 0.0) ? 1.14 : 0.88;
            float capEdge = 1.0 - smoothstep(1.5, 4.5, min(pos.x - xLeft, xRight - pos.x));
            float3 railCol = lerp(
                railBody,
                float3(0.114, 0.133, 0.196) * topCatch,
                saturate(bevelMask + capEdge * 0.35)
            );

            // Traveling luminous light segment gliding strictly inside the rigid 30px bar
            float coreProfile = pow(max(1.0 - normDy, 1e-4), 0.55);
            float3 segTint = lerp(themeCol, float3(0.96, 0.98, 1.00), 0.55 * coreProfile);
            float3 leadEdge = lerp(themeCol, float3(1.00, 0.99, 0.98), 0.72)
                * (edge * 0.25 * (0.35 + 0.65 * coreProfile));
            float3 litAdd = segTint * (0.50 + 1.05 * coreProfile) * glowSeg
                + leadEdge * smoothstep(0.03, 0.22, pulse)
                + lerp(themeCol, float3(0.96, 0.98, 1.00), 0.35) * bevelMask * glowSeg * 0.55;

            col = lerp(col, railCol + litAdd, barMask);

            // Restrained soft ambient light spill right outside the lit segment without deforming bar edges
            float outDist = max(sdBar, 0.0);
            float spill = exp(-outDist / spillScale) * (1.0 - barMask) * glowSeg * 0.22;
            col += themeCol * spill;
        }
    }

    col = alTonemap(col);
    float n1 = alHash(pos + float2(0.51, 2.13));
    float n2 = alHash(pos + float2(6.37, 4.19));
    col += (n1 + n2 - 1.0) * (1.0 / 255.0);
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 5: ContourLines ("等高线谱")
/// Architectural topographic contour elevation print on deep matte slate-black (#08090E).
/// C1-smooth 2D scalar heightfield sculpted by 4 gently drifting Gaussian topographic basins
/// whose elevations lift smoothly via spatially filtered delayed derivative pulses + slow
/// Chronotensity drift, rendered as razor-sharp `fwidth` major (1.2px) and minor (0.7px) isolines.
const HLSL_PS_CONTOUR_LINES: &str = r#"
float4 audioLinkCubic(uint band, float xTex) {
    float x = clamp(xTex, 0.0, 127.0);
    uint y = min(band, 3u);
    uint x0 = (uint)floor(x);
    uint x1 = min(x0 + 1u, 127u);
    float f = frac(x);
    float s = f * f * (3.0 - 2.0 * f);
    return lerp(AudioLinkData(uint2(x0, y)), AudioLinkData(uint2(x1, y)), s);
}

float4 sampleSmoothContourBand(uint band, float delay01) {
    // 7-tap Hermite-interpolated Gaussian kernel along delay yields C1-smooth cartographic curves
    float x = saturate(delay01) * 127.0;
    float4 acc = audioLinkCubic(band, x) * 0.24;
    acc += (audioLinkCubic(band, x - 3.5) + audioLinkCubic(band, x + 3.5)) * 0.19;
    acc += (audioLinkCubic(band, x - 7.5) + audioLinkCubic(band, x + 7.5)) * 0.12;
    acc += (audioLinkCubic(band, x - 12.0) + audioLinkCubic(band, x + 12.0)) * 0.07;
    return acc;
}

float evalContourHeight(
    float2 p,
    float4 ch0, float4 ch1, float4 ch2, float4 ch3,
    float3 t0, float3 t1, float3 t2, float3 t3,
    out float fluxRidge,
    out float3 ridgeTint
) {
    // 4 gently drifting topographic summits driven by slow Chronotensity orbits
    float2 c0 = float2(-0.36, -0.05) + float2(cos(ch0.x * 0.11) * 0.07, sin(ch0.x * 0.09) * 0.05);
    float2 c1 = float2( 0.05, -0.17) + float2(sin(ch1.x * 0.10) * 0.08, cos(ch1.x * 0.12) * 0.05);
    float2 c2 = float2( 0.37,  0.07) + float2(cos(ch2.x * 0.09 + 1.2) * 0.07, sin(ch2.x * 0.11) * 0.06);
    float2 c3 = float2(-0.08,  0.21) + float2(sin(ch3.x * 0.13 + 2.1) * 0.07, cos(ch3.x * 0.10) * 0.05);

    float r0 = length(p - c0);
    float r1 = length(p - c1);
    float r2 = length(p - c2);
    float r3 = length(p - c3);

    // Gentle spatial delay gradient across each basin (smooth rolling hills, zero shockwave cliffs)
    float4 b0 = sampleSmoothContourBand(0u, saturate(r0 * 0.42) * (92.0 / 127.0));
    float4 b1 = sampleSmoothContourBand(1u, saturate(r1 * 0.42) * (92.0 / 127.0));
    float4 b2 = sampleSmoothContourBand(2u, saturate(r2 * 0.42) * (92.0 / 127.0));
    float4 b3 = sampleSmoothContourBand(3u, saturate(r3 * 0.42) * (92.0 / 127.0));

    // Smooth cartographic base landform (gentle architectural relief even at rest)
    float g0 = exp(-r0 * r0 * 4.2);
    float g1 = exp(-r1 * r1 * 5.0);
    float g2 = exp(-r2 * r2 * 4.5);
    float g3 = exp(-r3 * r3 * 5.4);

    // Subtle harmonic topographic terrain folds so isolines bend organically like Swiss maps
    float fold = 0.085 * sin(p.x * 2.5 + p.y * 1.6 + ch0.y * 0.08) * cos(p.y * 2.3 - p.x * 1.4)
        + 0.045 * cos(p.x * 4.2 - p.y * 3.1);

    float baseH = g0 * 0.44 + g1 * 0.38 + g2 * 0.40 + g3 * 0.34 + fold;

    // Smooth derivative flux elevation lift per topographic basin
    float lift0 = g0 * (0.62 * b0.r + 0.46 * b0.b) + exp(-r0 * r0 * 1.6) * (0.20 * b0.b);
    float lift1 = g1 * (0.58 * b1.r + 0.42 * b1.b) + exp(-r1 * r1 * 1.8) * (0.18 * b1.b);
    float lift2 = g2 * (0.56 * b2.r + 0.40 * b2.b) + exp(-r2 * r2 * 1.8) * (0.18 * b2.b);
    float lift3 = g3 * (0.52 * b3.r + 0.38 * b3.b) + exp(-r3 * r3 * 2.0) * (0.16 * b3.b);

    float totalLift = lift0 + lift1 + lift2 + lift3;
    fluxRidge = saturate(totalLift * 1.35);
    float wSum = totalLift + 1e-4;
    ridgeTint = (t0 * lift0 + t1 * lift1 + t2 * lift2 + t3 * lift3) / wSum;

    return baseH + totalLift;
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float2 p = (pos - 0.5 * size) * uViewport.w;

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch2 = AudioLinkChrono(2u);
    float4 ch3 = AudioLinkChrono(3u);

    float3 t0 = AudioLinkTheme(0u);
    float3 t1 = AudioLinkTheme(1u);
    float3 t2 = AudioLinkTheme(2u);
    float3 t3 = AudioLinkTheme(3u);

    float fluxRidge = 0.0;
    float3 ridgeTint = float3(0.85, 0.72, 0.55);
    float h = evalContourHeight(p, ch0, ch1, ch2, ch3, t0, t1, t2, t3, fluxRidge, ridgeTint);

    // Spacious Swiss cartographic contour intervals computed cleanly in uniform flow via fwidth
    const float LEVELS = 12.0;
    float scMin = h * LEVELS;
    float fwMin = max(fwidth(scMin), 1e-4);
    float dMin = abs(frac(scMin + 0.5) - 0.5) / fwMin;
    float aaMin = saturate(1.25 - fwMin * 1.35);
    float minorLine = (1.0 - smoothstep(0.22, 0.92, dMin)) * aaMin;

    // Major index contours every 4th elevation tier (1.2px crisp matte ivory)
    float scMaj = h * (LEVELS * 0.25);
    float fwMaj = max(fwidth(scMaj), 1e-4);
    float dMaj = abs(frac(scMaj + 0.5) - 0.5) / fwMaj;
    float aaMaj = saturate(1.30 - fwMaj * 1.20);
    float majorLine = (1.0 - smoothstep(0.55, 1.45, dMaj)) * aaMaj;

    // Matte slate-black archival print ground (#08090E) + subtle hypsometric elevation wash
    float3 bg = float3(0.031, 0.035, 0.055);
    float3 elevTint = float3(0.024, 0.028, 0.044) * saturate(h * 0.65);

    // Restrained matte ivory / warm stone & muted slate-blue palette
    float3 warmAccent = lerp(float3(0.90, 0.75, 0.56), ridgeTint, 0.36);
    float3 minorCol = lerp(float3(0.32, 0.39, 0.49), lerp(float3(0.74, 0.76, 0.78), warmAccent, 0.34), fluxRidge);
    float3 majorCol = lerp(float3(0.76, 0.74, 0.69), lerp(float3(0.97, 0.94, 0.88), warmAccent, 0.38), fluxRidge);

    // Subtle warm contour glow strictly along elevated flux ridges
    float ridgeGlow = exp(-dMaj * 0.42) * fluxRidge * 0.32 * aaMaj;

    // Clean architectural print margin frame fade
    float frameFade = smoothstep(0.028, 0.060, uv.x) * smoothstep(0.972, 0.940, uv.x)
        * smoothstep(0.042, 0.075, uv.y) * smoothstep(0.958, 0.925, uv.y);

    float3 col = bg + elevTint * frameFade
        + minorCol * minorLine * (0.46 + 0.46 * fluxRidge) * frameFade
        + majorCol * majorLine * (0.76 + 0.56 * fluxRidge) * frameFade
        + warmAccent * ridgeGlow * frameFade;

    // Crisp 1px cartographic border inset
    float borderX = min(uv.x, 1.0 - uv.x);
    float borderY = min(uv.y, 1.0 - uv.y);
    float bDistPx = min(abs(borderX - 0.032) * size.x, abs(borderY - 0.048) * size.y);
    float inBox = step(0.031, borderX) * step(0.047, borderY);
    float borderLine = (1.0 - smoothstep(0.35, 1.25, bDistPx)) * inBox;
    col += float3(0.15, 0.18, 0.24) * borderLine * 0.42;

    float2 vc = uv - 0.5;
    col *= 1.0 - 0.22 * dot(vc, vc);
    col = alTonemap(col);
    float n1 = alHash(pos + float2(1.13, 3.41));
    float n2 = alHash(pos + float2(5.29, 0.83));
    col += (n1 + n2 - 1.0) * (1.2 / 255.0);
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 6: ConcentricRings ("同心圆脉冲")
/// Pure minimal geometric concentric circles on deep ink-black (#06070B), spaced cleanly from
/// radius 0.04 to 0.95 (aspect-corrected). Each ring samples `_AudioTexture` at
/// `delay = ring_radius * 116.0` across interleaved harmonic frequency tracks so every kick,
/// snare, or hi-hat launches a crisp 1px luminous ring expanding outward across the viewport.
const HLSL_PS_CONCENTRIC_RINGS: &str = r#"
float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;
    float2 p = (pos - 0.5 * size) * uViewport.w;

    float r = length(p);
    float ang = atan2(p.y, p.x);
    float px = max(uViewport.w, 1e-4);

    float4 ch0 = AudioLinkChrono(0u);
    float3 t0 = AudioLinkTheme(0u);
    float3 t1 = AudioLinkTheme(1u);
    float3 t2 = AudioLinkTheme(2u);
    float3 t3 = AudioLinkTheme(3u);

    // Deep ink-black ground (#06070B)
    float3 col = float3(0.024, 0.027, 0.043);
    col += float3(0.012, 0.015, 0.024) * exp(-r * 3.8);

    // Whisper-faint cardinal axis hairlines framing the geometric center
    float axisDist = min(abs(p.x), abs(p.y)) / px;
    float axisLine = (1.0 - smoothstep(0.4, 1.25, axisDist))
        * smoothstep(0.032, 0.055, r) * smoothstep(0.96, 0.72, r);
    col += float3(0.032, 0.038, 0.054) * axisLine;

    // 28 cleanly spaced concentric geometric rings from r = 0.04 to r = 0.95
    const float R_MIN = 0.04;
    const float R_MAX = 0.95;
    const float RING_MAX_IDX = 27.0;
    const float DR = (R_MAX - R_MIN) / RING_MAX_IDX;

    float ringCoord = (r - R_MIN) / DR;
    float baseIdx = floor(ringCoord + 0.5);

    [unroll]
    for (int k = -1; k <= 1; k++) {
        float n = baseIdx + (float)k;
        if (n >= 0.0 && n <= RING_MAX_IDX) {
            float rN = R_MIN + n * DR;
            float delay01 = saturate((rN * 116.0) / 127.0);

            float4 b0 = AudioLinkBand(0u, delay01);
            float4 b1 = AudioLinkBand(1u, delay01);
            float4 b2 = AudioLinkBand(2u, delay01);
            float4 b3 = AudioLinkBand(3u, delay01);

            // Interleave Bass, LowMid, HighMid, Treble across concentric harmonic tracks
            // plus smooth radial-sector harmonic resonance so pulses travel cleanly outward
            uint track = (uint)n & 3u;
            float4 bTrack = (track == 0u) ? b0 : ((track == 1u) ? b1 : ((track == 2u) ? b2 : b3));
            float3 trackTheme = (track == 0u) ? t0 : ((track == 1u) ? t1 : ((track == 2u) ? t2 : t3));

            float sectorMod = 0.82 + 0.18 * cos(ang * 2.0 - (float)track * (AL_PI * 0.5));
            float allPeak = max(max(b0.r, b1.r), max(b2.r, b3.r));
            float allSoft = max(max(b0.b, b1.b), max(b2.b, b3.b));

            float pulse = saturate(max(bTrack.r, allPeak * 0.46) * sectorMod);
            float edge = saturate(bTrack.g);
            float soft = saturate(max(bTrack.b, allSoft * 0.40));

            // Crisp 1px stroke at rest with subtle luminous expansion on transient peaks
            float d = abs(r - rN);
            float strokeHalf = px * (0.48 + 1.15 * pulse + 0.55 * edge);
            float ringCore = 1.0 - smoothstep(strokeHalf * 0.35, strokeHalf + px * 0.95, d);
            float ringHalo = exp(-d / max(px * (2.2 + 8.5 * pulse), 1e-4))
                * (0.025 + 0.32 * pulse + 0.16 * soft);

            // Outer viewport edge fade so wide rings taper with poise
            float outerFade = smoothstep(1.02, 0.78, rN);

            // Palette: graphite-platinum at rest -> crisp cool-white + restrained theme accent
            float3 restRing = float3(0.16, 0.19, 0.26);
            float3 platinum = float3(0.94, 0.96, 1.00);
            float3 peakCol = lerp(platinum, lerp(trackTheme, platinum, 0.52), 0.34 + 0.24 * edge);
            float3 ringCol = lerp(restRing, peakCol, saturate(pulse * 1.15 + edge * 0.45));
            float coreGain = 0.42 + 1.05 * pulse + 0.45 * edge;

            col += (ringCol * ringCore * coreGain + lerp(platinum, trackTheme, 0.45) * ringHalo * 0.55) * outerFade;
        }
    }

    // Minimal geometric origin dot pulsing gently on delay = 0 transients
    float coreR = 0.0085 + 0.0045 * ch0.z;
    float coreDot = 1.0 - smoothstep(coreR - px, coreR + px, r);
    float coreAura = exp(-r * 34.0) * (0.16 + 0.58 * ch0.z + 0.32 * ch0.w);
    col += lerp(float3(0.92, 0.95, 1.0), t0, 0.25) * (coreDot * (0.68 + 0.65 * ch0.z) + coreAura * 0.48);

    float2 vc = uv - 0.5;
    col *= 1.0 - 0.26 * dot(vc, vc);
    col = alTonemap(col);
    float n1 = alHash(pos + float2(2.17, 5.43));
    float n2 = alHash(pos + float2(8.31, 1.09));
    col += (n1 + n2 - 1.0) * (1.2 / 255.0);
    return float4(saturate(col), 1.0);
}
"#;

/// Demo 7: AmbientLights ("氛围灯影")
/// Calm architectural indirect wall-wash / cove ambient lighting on velvety matte charcoal plaster.
/// Multi-zone indirect light fields (Bass warm bottom-left wash, LowMid cool top-right wash,
/// HighMid soft center-horizon recessed cove breath, Treble delicate upper-edge ceiling shimmer)
/// breathe strictly in response to broadly smoothed derivative flux with exact triangular dither
/// (+-1.5/255) eliminating 8-bit gradient banding and zero sharp shockwave seams.
const HLSL_PS_AMBIENT_LIGHTS: &str = r#"
float3 muteArchitecturalTone(float3 c, float satKeep, float3 warmBias, float warmAmt) {
    float luma = dot(c, float3(0.2126, 0.7152, 0.0722));
    float3 muted = lerp(float3(luma, luma, luma), c, satKeep);
    return lerp(muted, warmBias, warmAmt);
}

// Broad architectural diffuser integral over recent delay history: smooth breathing glow,
// zero sharp shockwave seams across plaster gradients.
float sampleAmbientBreath(uint band, float subtleDelay01) {
    float d = saturate(subtleDelay01) * 0.16;
    float4 s0 = AudioLinkBandSmoothFast(band, d);
    float4 s1 = AudioLinkBandSmoothFast(band, saturate(d + 0.08));
    float4 s2 = AudioLinkBandSmoothFast(band, saturate(d + 0.18));
    float avgB = s0.b * 0.48 + s1.b * 0.34 + s2.b * 0.18;
    float avgR = s0.r * 0.54 + s1.r * 0.30 + s2.r * 0.16;
    float crest = max(s0.b, max(s1.b, s0.r * 0.85));
    return saturate((0.58 * avgB + 0.42 * avgR) * 1.15 + crest * 0.32);
}

float4 main(PSIn i) : SV_Target {
    float2 size = max(uViewport.xy, float2(1.0, 1.0));
    float2 pos = i.pos.xy;
    float2 uv = pos / size;

    float4 ch0 = AudioLinkChrono(0u);
    float4 ch1 = AudioLinkChrono(1u);
    float4 ch3 = AudioLinkChrono(3u);

    // Harmonized muted gallery tones derived from AudioLinkTheme(0..3)
    float3 wash0 = muteArchitecturalTone(AudioLinkTheme(0u), 0.62, float3(0.96, 0.74, 0.58), 0.24);
    float3 wash1 = muteArchitecturalTone(AudioLinkTheme(1u), 0.58, float3(0.58, 0.78, 0.96), 0.24);
    float3 wash2 = muteArchitecturalTone(AudioLinkTheme(2u), 0.54, float3(0.88, 0.82, 0.94), 0.28);
    float3 wash3 = muteArchitecturalTone(AudioLinkTheme(3u), 0.50, float3(0.97, 0.92, 0.85), 0.36);

    // Deep velvety matte architectural plaster base (#06070B)
    float3 col = float3(0.020, 0.022, 0.030);
    float plasterShade = 0.94 + 0.06 * sin(uv.x * 2.8 + uv.y * 1.3) * cos(uv.y * 2.4 - uv.x * 0.8);
    col *= plasterShade;

    // Zone 0: Bass — Warm bottom-left architectural cove wall wash
    float2 c0 = float2(-0.08 + 0.03 * sin(ch0.y * 0.16), 1.08 + 0.02 * cos(ch0.y * 0.12));
    float d0 = length((uv - c0) * float2(uViewport.z * 0.65, 1.0));
    float f0 = sampleAmbientBreath(0u, saturate(d0 * 0.35));
    float fall0 = exp(-d0 * d0 * (1.52 - 0.34 * f0));
    col += wash0 * fall0 * (0.12 + 0.76 * f0);

    // Zone 1: LowMid — Cool top-right architectural cove wall wash
    float2 c1 = float2(1.08 + 0.03 * cos(ch1.y * 0.14), -0.08 + 0.02 * sin(ch1.y * 0.13));
    float d1 = length((uv - c1) * float2(uViewport.z * 0.65, 1.0));
    float f1 = sampleAmbientBreath(1u, saturate(d1 * 0.35));
    float fall1 = exp(-d1 * d1 * (1.62 - 0.34 * f1));
    col += wash1 * fall1 * (0.11 + 0.70 * f1);

    // Zone 2: HighMid — Soft center-horizon architectural recessed cove light shelf
    float dx2 = abs(uv.x - 0.50);
    float dy2 = uv.y - 0.53;
    float f2 = sampleAmbientBreath(2u, saturate(dx2 * 0.55));
    float shelfHoriz = exp(-dx2 * dx2 * (2.2 - 0.45 * f2));
    // Asymmetric velvety upward wall bounce + gentle shorter downward spill
    float upSpill = exp(-max(-dy2, 0.0) * (5.0 - 1.3 * f2)) * smoothstep(0.030, -0.008, dy2);
    float dnSpill = exp(-max(dy2, 0.0) * (10.8 - 2.4 * f2)) * smoothstep(-0.014, 0.016, dy2);
    float coveSlit = exp(-abs(dy2) * 115.0) * shelfHoriz * (0.28 + 0.92 * f2);
    col += wash2 * (upSpill * 0.44 + dnSpill * 0.22) * shelfHoriz * (0.14 + 0.74 * f2);
    col += lerp(wash2, float3(0.99, 0.97, 0.95), 0.65) * coveSlit * 0.92;

    // Zone 3: Treble — Delicate upper ceiling-edge gallery shimmer grazing smoothly downward
    float f3 = sampleAmbientBreath(3u, saturate(dx2 * 0.50));
    float shimmerWave = 0.84 + 0.16 * sin(uv.x * 5.2 - ch3.y * 0.26);
    float topGraze = exp(-uv.y * (6.0 - 1.4 * f3)) * exp(-dx2 * dx2 * 0.85) * shimmerWave;
    col += wash3 * topGraze * (0.08 + 0.56 * f3);

    // Gentle velvety vignette preserving architectural composure
    float2 vc = uv - 0.5;
    col *= 1.0 - 0.22 * dot(vc, vc);
    col = alTonemap(col);

    // Exact triangular-PDF film dither (+-1.5 / 255.0) for zero 8-bit gradient banding
    float n1 = alHash(pos + float2(0.37, 1.71));
    float n2 = alHash(pos + float2(7.13, 3.59));
    col += (n1 + n2 - 1.0) * (1.5 / 255.0);
    return float4(saturate(col), 1.0);
}
"#;

// ============================================================================
// Shader Registry & Background Prewarm Export
// ============================================================================

const GPU_SHADER_COUNT: usize = 8;

struct GpuPixelShaderSpec {
    cache_key: &'static str,
    body: &'static str,
    name_nul: &'static [u8],
}

const GPU_PS_SPECS: [GpuPixelShaderSpec; GPU_SHADER_COUNT] = [
    GpuPixelShaderSpec {
        cache_key: "audiolink_curved_stage",
        body: HLSL_PS_AUDIOLINK_CURVED_STAGE,
        name_nul: b"audiolink_curved_stage.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_tunnel",
        body: HLSL_PS_AUDIOLINK_TUNNEL,
        name_nul: b"audiolink_tunnel.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_terrain",
        body: HLSL_PS_AUDIOLINK_TERRAIN,
        name_nul: b"audiolink_terrain.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_matrix",
        body: HLSL_PS_AUDIOLINK_MATRIX,
        name_nul: b"audiolink_matrix.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_minimal_lines",
        body: HLSL_PS_MINIMAL_LINES,
        name_nul: b"audiolink_minimal_lines.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_contour_lines",
        body: HLSL_PS_CONTOUR_LINES,
        name_nul: b"audiolink_contour_lines.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_concentric_rings",
        body: HLSL_PS_CONCENTRIC_RINGS,
        name_nul: b"audiolink_concentric_rings.hlsl\0",
    },
    GpuPixelShaderSpec {
        cache_key: "audiolink_ambient_lights",
        body: HLSL_PS_AMBIENT_LIGHTS,
        name_nul: b"audiolink_ambient_lights.hlsl\0",
    },
];

static PS_SOURCE_CACHE: [OnceLock<String>; GPU_SHADER_COUNT] = [
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
];

#[inline]
fn ps_full_source(slot: usize) -> Option<&'static str> {
    let spec = GPU_PS_SPECS.get(slot)?;
    let cell = PS_SOURCE_CACHE.get(slot)?;
    Some(
        cell.get_or_init(|| format!("{HLSL_AUDIOLINK_COMMON}\n{}", spec.body))
            .as_str(),
    )
}

/// Returns all AudioLink HLSL shader prewarm jobs (1 fullscreen vertex shader + 8 GPU pixel
/// shaders) for the universal SM 4.0 baseline profile.
pub fn prewarm_jobs() -> Vec<PrewarmShaderJob> {
    prewarm_jobs_for_profile(ShaderProfile::Sm40)
}

/// Returns all AudioLink HLSL shader prewarm jobs compiled for `profile` (`Sm40` or `Sm50`).
pub fn prewarm_jobs_for_profile(profile: ShaderProfile) -> Vec<PrewarmShaderJob> {
    let mut jobs = Vec::with_capacity(1 + GPU_PS_SPECS.len());
    jobs.push((
        "audiolink_vs",
        HLSL_VS_FULLSCREEN.to_string(),
        b"audiolink_vs.hlsl\0" as &'static [u8],
        profile.vs_target_nul(),
    ));
    for spec in &GPU_PS_SPECS {
        jobs.push((
            spec.cache_key,
            format!("{HLSL_AUDIOLINK_COMMON}\n{}", spec.body),
            spec.name_nul,
            profile.ps_target_nul(),
        ));
    }
    jobs
}

// ============================================================================
// Constant Buffer (strictly 16-byte aligned, 20 x float4 = 320 bytes)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioLinkFrameCB {
    viewport: [f32; 4],
    frame: [f32; 4],
    spot_orig: [[f32; 4]; 6],
    spot_target: [[f32; 4]; 6],
    spot_col_pow: [[f32; 4]; 6],
}

// ============================================================================
// Reusable DXGI/D2D Render Surface & IEEE-754 f16 Texture Bus Fallback
// ============================================================================

/// Converts finite `f32` to IEEE-754 binary16 (`DXGI_FORMAT_R16G16B16A16_FLOAT`) for legacy GPUs
/// that lack `DXGI_FORMAT_R32G32B32A32_FLOAT` `SHADER_LOAD` support.
#[inline]
fn f32_to_f16(val: f32) -> u16 {
    let clamped = if val.is_finite() {
        val.clamp(-65504.0, 65504.0)
    } else {
        0.0
    };
    let bits = clamped.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 0 {
        return sign;
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7BFF; // max finite f16
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (14 - half_exp);
        return sign | (m as u16);
    }
    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioTexFormat {
    Rgba32F,
    Rgba16F,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioTexUsage {
    DynamicMap,
    DefaultUpdateSubresource,
}

fn create_audio_bus_texture(
    device: &ID3D11Device,
) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView, AudioTexFormat, AudioTexUsage), String> {
    let required_support =
        (D3D11_FORMAT_SUPPORT_TEXTURE2D.0 | D3D11_FORMAT_SUPPORT_SHADER_LOAD.0) as u32;
    let candidates: [(DXGI_FORMAT, AudioTexFormat); 2] = [
        (DXGI_FORMAT_R32G32B32A32_FLOAT, AudioTexFormat::Rgba32F),
        (DXGI_FORMAT_R16G16B16A16_FLOAT, AudioTexFormat::Rgba16F),
    ];

    let mut last_err = String::from("no supported AudioLink texture format");
    for (dxgi_fmt, kind) in candidates {
        let supported = unsafe { device.CheckFormatSupport(dxgi_fmt) }
            .map(|flags| (flags & required_support) == required_support)
            .unwrap_or(false);
        if !supported {
            crate::logger::warn(
                "viz_audiolink_gpu",
                &format!(
                    "_AudioTexture format {:?} lacks TEXTURE2D|SHADER_LOAD support; trying fallback",
                    dxgi_fmt
                ),
            );
            continue;
        }

        for usage_kind in [AudioTexUsage::DynamicMap, AudioTexUsage::DefaultUpdateSubresource] {
            let (usage, cpu_flags) = match usage_kind {
                AudioTexUsage::DynamicMap => (D3D11_USAGE_DYNAMIC, D3D11_CPU_ACCESS_WRITE.0 as u32),
                AudioTexUsage::DefaultUpdateSubresource => (D3D11_USAGE_DEFAULT, 0),
            };
            let desc = D3D11_TEXTURE2D_DESC {
                Width: AUDIOLINK_WIDTH as u32,
                Height: AUDIOLINK_HEIGHT as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: dxgi_fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: usage,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: cpu_flags,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            let tex_res = unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) };
            match tex_res {
                Ok(()) => {
                    let Some(tex) = tex_opt else {
                        last_err = "_AudioTexture null".to_string();
                        continue;
                    };
                    let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
                    match unsafe { device.CreateShaderResourceView(&tex, None, Some(&mut srv_opt)) }
                    {
                        Ok(()) => {
                            if let Some(srv) = srv_opt {
                                if kind != AudioTexFormat::Rgba32F
                                    || usage_kind != AudioTexUsage::DynamicMap
                                {
                                    crate::logger::info(
                                        "viz_audiolink_gpu",
                                        &format!(
                                            "_AudioTexture using fallback format={kind:?}, usage={usage_kind:?}"
                                        ),
                                    );
                                }
                                return Ok((tex, srv, kind, usage_kind));
                            }
                            last_err = "_AudioTexture SRV null".to_string();
                        }
                        Err(e) => {
                            last_err = format!(
                                "CreateShaderResourceView _AudioTexture ({kind:?}, {usage_kind:?}) hr=0x{:08X}: {e}",
                                e.code().0 as u32
                            );
                            crate::logger::warn("viz_audiolink_gpu", &last_err);
                        }
                    }
                }
                Err(e) => {
                    last_err = format!(
                        "CreateTexture2D _AudioTexture ({kind:?}, {usage_kind:?}) hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    );
                    crate::logger::warn("viz_audiolink_gpu", &last_err);
                }
            }
        }
    }
    Err(last_err)
}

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
                        "CreateTexture2D audiolink surface ({w}x{h}, {format:?}) hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let tex = tex_opt.ok_or_else(|| "audiolink surface texture null".to_string())?;

            let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                .map_err(|e| {
                    format!(
                        "CreateRenderTargetView audiolink surface hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let rtv = rtv_opt.ok_or_else(|| "audiolink surface rtv null".to_string())?;

            let surface: IDXGISurface = tex.cast().map_err(|e| {
                format!(
                    "audiolink surface IDXGISurface cast hr=0x{:08X}: {e}",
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
                        "CreateBitmapFromDxgiSurface audiolink hr=0x{:08X}: {e}",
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

fn resolve_target_size(width_px: u32, height_px: u32) -> (u32, u32) {
    let w = width_px.max(1) as f32;
    let h = height_px.max(1) as f32;
    let scale = (1920.0_f32 / w).min(1080.0_f32 / h).min(1.0);
    let tw = ((w * scale).round() as u32).clamp(64, 1920);
    let th = ((h * scale).round() as u32).clamp(64, 1080);
    (tw, th)
}

// ============================================================================
// Custom `.amviz` HLSL Plugin Pipeline (b0/b1/t0/t1/t2/s0 + Ping-Pong Feedback)
// ============================================================================

const HLSL_PS_CUSTOM_FEEDBACK_BLIT: &str = r#"
Texture2D<float4> _Src : register(t0);
SamplerState _Samp : register(s0);

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 main(PSIn i) : SV_Target {
    float4 c = _Src.Sample(_Samp, i.uv);
    return float4(saturate(c.rgb), 1.0);
}
"#;

/// 16-byte aligned per-frame constant buffer bound at `register(b0)` for `.amviz` pixel shaders.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CustomVizFrameCB {
    /// `(width_px, height_px, aspect, 1.0 / height_px)`
    pub viewport: [f32; 4],
    /// `(time_sec, delta_sec, frame_index, low_power)`
    pub time: [f32; 4],
    /// `(bass, low_mid, high_mid, treble)` from [`AudioLinkBus`]
    pub audio: [f32; 4],
    /// `(bpm, beat_phase, kiai_intensity, rms)`
    pub rhythm: [f32; 4],
    /// `(accent_r, accent_g, accent_b, is_light)`
    pub theme: [f32; 4],
}
const _: () = assert!(std::mem::size_of::<CustomVizFrameCB>() == 80);

/// 16-byte aligned 64-byte constant buffer bound at `register(b1)` holding 16 `user_params`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CustomVizParamsCB {
    pub params: [[f32; 4]; 4],
}
const _: () = assert!(std::mem::size_of::<CustomVizParamsCB>() == 64);

impl CustomVizParamsCB {
    pub fn from_array(values: &[f32; MAX_VIZ_USER_PARAMS]) -> Self {
        let mut params = [[0.0f32; 4]; 4];
        for (i, &v) in values.iter().enumerate() {
            params[i / 4][i % 4] = clean_f32(v, 0.0);
        }
        Self { params }
    }
}

/// Persistent status snapshot for the active `.amviz` custom shader slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CustomVizRenderState {
    #[default]
    Idle,
    Compiling,
    Ready,
    Quarantined(String),
    Error(String),
}

/// Non-blocking draw outcome returned by [`AudioLinkGpu::render_custom_shader`].
pub enum CustomVizRenderOutcome<'a> {
    Ready(&'a ID2D1Bitmap1),
    Compiling,
    Quarantined(String),
    Error(String),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CustomShaderKey {
    plugin_id: String,
    source_hash: u64,
    entry_point: String,
}

struct FeedbackTarget {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

struct FeedbackPingPong {
    targets: [FeedbackTarget; 2],
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    write_idx: usize,
    needs_clear: bool,
}

fn pick_feedback_surface_format(device: &ID3D11Device) -> Result<DXGI_FORMAT, String> {
    let required = (D3D11_FORMAT_SUPPORT_TEXTURE2D.0
        | D3D11_FORMAT_SUPPORT_RENDER_TARGET.0
        | D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0) as u32;
    if let Ok(flags) = unsafe { device.CheckFormatSupport(DXGI_FORMAT_R16G16B16A16_FLOAT) } {
        if (flags & required) == required {
            return Ok(DXGI_FORMAT_R16G16B16A16_FLOAT);
        }
    }
    pick_render_surface_format(device)
}

fn resolve_custom_feedback_size(width_px: u32, height_px: u32) -> (u32, u32) {
    let w = width_px.max(1) as f32;
    let h = height_px.max(1) as f32;
    let scale = ((MAX_VIZ_FEEDBACK_W as f32) / w)
        .min((MAX_VIZ_FEEDBACK_H as f32) / h)
        .min(1.0);
    let fw = ((w * scale).round() as u32).clamp(64, MAX_VIZ_FEEDBACK_W);
    let fh = ((h * scale).round() as u32).clamp(64, MAX_VIZ_FEEDBACK_H);
    (fw, fh)
}

impl FeedbackPingPong {
    fn create(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, String> {
        let format = pick_feedback_surface_format(device)?;
        let make_target = |slot: usize| -> Result<FeedbackTarget, String> {
            unsafe {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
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
                            "CreateTexture2D feedback[{slot}] ({width}x{height}, {format:?}) hr=0x{:08X}: {e}",
                            e.code().0 as u32
                        )
                    })?;
                let tex = tex_opt.ok_or_else(|| format!("feedback[{slot}] texture null"))?;
                let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
                device
                    .CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))
                    .map_err(|e| {
                        format!(
                            "CreateRenderTargetView feedback[{slot}] hr=0x{:08X}: {e}",
                            e.code().0 as u32
                        )
                    })?;
                let rtv = rtv_opt.ok_or_else(|| format!("feedback[{slot}] rtv null"))?;
                let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
                device
                    .CreateShaderResourceView(&tex, None, Some(&mut srv_opt))
                    .map_err(|e| {
                        format!(
                            "CreateShaderResourceView feedback[{slot}] hr=0x{:08X}: {e}",
                            e.code().0 as u32
                        )
                    })?;
                let srv = srv_opt.ok_or_else(|| format!("feedback[{slot}] srv null"))?;
                Ok(FeedbackTarget { _tex: tex, rtv, srv })
            }
        };
        let t0 = make_target(0)?;
        let t1 = make_target(1)?;
        Ok(Self {
            targets: [t0, t1],
            width,
            height,
            format,
            write_idx: 0,
            needs_clear: true,
        })
    }
}

struct CustomVizPipeline {
    cb_frame: ID3D11Buffer,
    cb_params: ID3D11Buffer,
    sampler_linear_clamp: ID3D11SamplerState,
    _fallback_black_tex: ID3D11Texture2D,
    fallback_black_srv: ID3D11ShaderResourceView,
    ps_blit: Option<ID3D11PixelShader>,
    feedback: Option<FeedbackPingPong>,
    active_key: Option<CustomShaderKey>,
    active_ps: Option<ID3D11PixelShader>,
    active_plugin_id: Option<String>,
    active_profile: ShaderProfile,
    has_rendered_good_frame: bool,
    state: CustomVizRenderState,
    frame_index: u64,
    guard_dir: Option<PathBuf>,
    guard: Option<VizGuardLock>,
}

impl CustomVizPipeline {
    fn create(device: &ID3D11Device, profile: ShaderProfile) -> Result<Self, String> {
        unsafe {
            let make_cb = |byte_width: usize, label: &str| -> Result<ID3D11Buffer, String> {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: ((byte_width as u32) + 15) & !15,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                    StructureByteStride: 0,
                };
                let mut opt: Option<ID3D11Buffer> = None;
                device.CreateBuffer(&desc, None, Some(&mut opt)).map_err(|e| {
                    format!("CreateBuffer {label} hr=0x{:08X}: {e}", e.code().0 as u32)
                })?;
                opt.ok_or_else(|| format!("{label} null"))
            };
            let cb_frame = make_cb(std::mem::size_of::<CustomVizFrameCB>(), "cb_custom_frame")?;
            let cb_params = make_cb(std::mem::size_of::<CustomVizParamsCB>(), "cb_custom_params")?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0, 0.0, 0.0, 1.0],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut samp_opt: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut samp_opt))
                .map_err(|e| {
                    format!(
                        "CreateSamplerState linear_clamp hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let sampler_linear_clamp =
                samp_opt.ok_or_else(|| "sampler_linear_clamp null".to_string())?;

            let black_pixel: [u8; 4] = [0, 0, 0, 255];
            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: 1,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init_data = D3D11_SUBRESOURCE_DATA {
                pSysMem: black_pixel.as_ptr() as *const std::ffi::c_void,
                SysMemPitch: 4,
                SysMemSlicePitch: 4,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&tex_desc, Some(&init_data), Some(&mut tex_opt))
                .map_err(|e| {
                    format!(
                        "CreateTexture2D fallback_black hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let fallback_black_tex =
                tex_opt.ok_or_else(|| "fallback_black_tex null".to_string())?;
            let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&fallback_black_tex, None, Some(&mut srv_opt))
                .map_err(|e| {
                    format!(
                        "CreateShaderResourceView fallback_black hr=0x{:08X}: {e}",
                        e.code().0 as u32
                    )
                })?;
            let fallback_black_srv =
                srv_opt.ok_or_else(|| "fallback_black_srv null".to_string())?;

            Ok(Self {
                cb_frame,
                cb_params,
                sampler_linear_clamp,
                _fallback_black_tex: fallback_black_tex,
                fallback_black_srv,
                ps_blit: None,
                feedback: None,
                active_key: None,
                active_ps: None,
                active_plugin_id: None,
                active_profile: profile,
                has_rendered_good_frame: false,
                state: CustomVizRenderState::Idle,
                frame_index: 0,
                guard_dir: None,
                guard: None,
            })
        }
    }

    fn ensure_blit_ps(
        &mut self,
        device: &ID3D11Device,
        profile: ShaderProfile,
    ) -> Result<ID3D11PixelShader, String> {
        if let Some(ref ps) = self.ps_blit {
            return Ok(ps.clone());
        }
        let mut active = profile;
        loop {
            let key = active.scoped_cache_key("amviz_feedback_blit");
            match get_or_compile_hlsl(
                &key,
                HLSL_PS_CUSTOM_FEEDBACK_BLIT,
                b"amviz_feedback_blit.hlsl\0",
                active.ps_target_nul(),
            ) {
                Ok(bc) => {
                    let mut ps_opt: Option<ID3D11PixelShader> = None;
                    if unsafe { device.CreatePixelShader(&bc, None, Some(&mut ps_opt)) }.is_ok() {
                        if let Some(ps) = ps_opt {
                            self.ps_blit = Some(ps.clone());
                            return Ok(ps);
                        }
                    }
                }
                Err(err) => {
                    if active.fallback_profile().is_none() {
                        return Err(format!("feedback blit PS compile failed: {err}"));
                    }
                }
            }
            if let Some(fb) = active.fallback_profile() {
                active = fb;
            } else {
                return Err("feedback blit CreatePixelShader failed".to_string());
            }
        }
    }

    fn ensure_guard_mut(&mut self, guard_dir: Option<&Path>) -> Option<&mut VizGuardLock> {
        let dir = guard_dir?;
        if self.guard_dir.as_deref() != Some(dir) || self.guard.is_none() {
            let mut g = VizGuardLock::new(dir);
            let _ = g.check_and_quarantine_stale();
            self.guard_dir = Some(dir.to_path_buf());
            self.guard = Some(g);
        }
        self.guard.as_mut()
    }
}

fn custom_shader_cache_base_key(plugin_id: &str) -> String {
    format!("amviz_{plugin_id}")
}

fn custom_shader_source_name_nul(plugin_id: &str) -> Vec<u8> {
    format!("{plugin_id}.hlsl\0").into_bytes()
}

fn custom_shader_entry_nul(entry_point: &str) -> Vec<u8> {
    format!("{entry_point}\0").into_bytes()
}

// ============================================================================
// AudioLinkGpu Engine
// ============================================================================

/// Native Direct3D 11 HLSL renderer driving all 8 AudioLink GPU demos from the live
/// `128 x 16` `_AudioTexture` SRV (`RGBA32F` with `RGBA16F` fallback) with feature-level shader
/// profile selection (`4_0` on FL `< 11_0`, `5_0` on `11_0+` with automatic `4_0` fallback),
/// lazy per-demo DXBC caching, and isolated D3D11/Direct2D state protection.
pub struct AudioLinkGpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    isolation: D3D11ContextIsolation,
    profile: ShaderProfile,

    vs_quad: ID3D11VertexShader,
    ps_slots: [Option<ID3D11PixelShader>; GPU_SHADER_COUNT],
    ps_failed: [bool; GPU_SHADER_COUNT],
    device_lost: bool,

    cb_frame: ID3D11Buffer,
    audio_tex: ID3D11Texture2D,
    audio_srv: ID3D11ShaderResourceView,
    audio_tex_format: AudioTexFormat,
    audio_tex_usage: AudioTexUsage,
    f16_scratch: Vec<u16>,
    blend_replace: ID3D11BlendState,
    raster_scissor: ID3D11RasterizerState,

    surface: Option<RenderSurface>,
    custom: Option<CustomVizPipeline>,
}

/// Non-blocking draw outcome returned by [`AudioLinkGpu::render_nonblocking`].
#[derive(Clone, Debug)]
pub enum AudioLinkGpuRenderStatus {
    Ready(ID2D1Bitmap1),
    Compiling,
    Failed,
}

impl AudioLinkGpu {
    /// Non-blocking lookup/enqueue for the tiny AudioLink fullscreen vertex shader (`Sm40` default).
    pub fn try_get_vs_bytecode_nonblocking() -> ShaderCacheStatus {
        Self::try_get_vs_bytecode_nonblocking_for_profile(ShaderProfile::Sm40)
    }

    /// Non-blocking lookup/enqueue for the AudioLink fullscreen vertex shader for `profile`.
    pub fn try_get_vs_bytecode_nonblocking_for_profile(
        profile: ShaderProfile,
    ) -> ShaderCacheStatus {
        let key = profile.scoped_cache_key("audiolink_vs");
        try_get_or_compile_hlsl_async(
            &key,
            HLSL_VS_FULLSCREEN,
            b"audiolink_vs.hlsl\0",
            profile.vs_target_nul(),
        )
    }

    /// Pre-enqueues background compilation of the pixel shader for `demo` without blocking (`Sm40`).
    pub fn enqueue_ps_compile_nonblocking(demo: AudioLinkDemo) {
        Self::enqueue_ps_compile_nonblocking_for_profile(demo, ShaderProfile::Sm40);
    }

    /// Pre-enqueues background compilation of the pixel shader for `demo` and `profile`.
    pub fn enqueue_ps_compile_nonblocking_for_profile(
        demo: AudioLinkDemo,
        profile: ShaderProfile,
    ) {
        let Some(slot) = demo.gpu_slot() else {
            return;
        };
        let Some(spec) = GPU_PS_SPECS.get(slot) else {
            return;
        };
        let Some(full) = ps_full_source(slot) else {
            return;
        };
        let key = profile.scoped_cache_key(spec.cache_key);
        let _ = try_get_or_compile_hlsl_async(&key, full, spec.name_nul, profile.ps_target_nul());
    }

    /// Compiles/loads only the tiny fullscreen VS via [`crate::viz_shader_cache::get_or_compile_hlsl`],
    /// choosing `Sm40` on FL `< 11_0` and `Sm50` on FL `11_0+` with automatic `Sm40` fallback.
    pub fn new(device: &ID3D11Device, dc: &ID2D1DeviceContext) -> Result<Self, String> {
        let fl = unsafe { device.GetFeatureLevel() };
        if !ShaderProfile::supports_sm4(fl) {
            return Err(format!(
                "D3D11 feature level 0x{:X} is below 10_0; AudioLink HLSL requires SM 4.0+",
                fl.0
            ));
        }
        let primary = ShaderProfile::for_feature_level(fl);
        let key = primary.scoped_cache_key("audiolink_vs");
        match get_or_compile_hlsl(
            &key,
            HLSL_VS_FULLSCREEN,
            b"audiolink_vs.hlsl\0",
            primary.vs_target_nul(),
        ) {
            Ok(vs_bc) => match Self::new_with_vs_bytecode_and_profile(device, dc, &vs_bc, primary) {
                Ok(gpu) => Ok(gpu),
                Err(primary_err) => {
                    if let Some(fb) = primary.fallback_profile() {
                        crate::logger::warn(
                            "viz_audiolink_gpu",
                            &format!(
                                "AudioLinkGpu init with {primary:?} failed ({primary_err}); retrying with {fb:?}"
                            ),
                        );
                        let fb_key = fb.scoped_cache_key("audiolink_vs");
                        let fb_bc = get_or_compile_hlsl(
                            &fb_key,
                            HLSL_VS_FULLSCREEN,
                            b"audiolink_vs.hlsl\0",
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
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!(
                            "VS compile with {primary:?} failed ({primary_err}); retrying with {fb:?}"
                        ),
                    );
                    let fb_key = fb.scoped_cache_key("audiolink_vs");
                    let fb_bc = get_or_compile_hlsl(
                        &fb_key,
                        HLSL_VS_FULLSCREEN,
                        b"audiolink_vs.hlsl\0",
                        fb.vs_target_nul(),
                    )?;
                    Self::new_with_vs_bytecode_and_profile(device, dc, &fb_bc, fb)
                } else {
                    Err(primary_err)
                }
            }
        }
    }

    /// Creates [`AudioLinkGpu`] from pre-resolved VS DXBC bytecode (`Sm40` profile).
    pub fn new_with_vs_bytecode(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        vs_bc: &[u8],
    ) -> Result<Self, String> {
        Self::new_with_vs_bytecode_and_profile(device, dc, vs_bc, ShaderProfile::Sm40)
    }

    /// Creates [`AudioLinkGpu`] from pre-resolved VS DXBC bytecode for `profile` (zero `D3DCompile`
    /// on the UI thread).
    pub fn new_with_vs_bytecode_and_profile(
        device: &ID3D11Device,
        _dc: &ID2D1DeviceContext,
        vs_bc: &[u8],
        profile: ShaderProfile,
    ) -> Result<Self, String> {
        check_device_removed(device, "viz_audiolink_gpu")?;
        let fl = unsafe { device.GetFeatureLevel() };
        if !ShaderProfile::supports_sm4(fl) {
            return Err(format!(
                "D3D11 feature level 0x{:X} is below 10_0; AudioLink HLSL requires SM 4.0+",
                fl.0
            ));
        }

        unsafe {
            let ctx = device
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext hr=0x{:08X}: {e}", e.code().0 as u32))?;
            let isolation = D3D11ContextIsolation::new(device, &ctx, "viz_audiolink_gpu");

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
                ByteWidth: ((std::mem::size_of::<AudioLinkFrameCB>() as u32) + 15) & !15,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb_opt: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cb_opt))
                .map_err(|e| format!("CreateBuffer cb_frame hr=0x{:08X}: {e}", e.code().0 as u32))?;
            let cb_frame = cb_opt.ok_or_else(|| "cb_frame null".to_string())?;

            let (audio_tex, audio_srv, audio_tex_format, audio_tex_usage) =
                create_audio_bus_texture(device)?;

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

            let f16_scratch = if audio_tex_format == AudioTexFormat::Rgba16F {
                vec![0u16; AUDIOLINK_TEXEL_COUNT * 4]
            } else {
                Vec::new()
            };

            Ok(Self {
                device: device.clone(),
                ctx,
                isolation,
                profile,
                vs_quad,
                ps_slots: std::array::from_fn(|_| None),
                ps_failed: [false; GPU_SHADER_COUNT],
                device_lost: false,
                cb_frame,
                audio_tex,
                audio_srv,
                audio_tex_format,
                audio_tex_usage,
                f16_scratch,
                blend_replace,
                raster_scissor,
                surface: None,
                custom: None,
            })
        }
    }

    #[inline]
    pub fn active_profile(&self) -> ShaderProfile {
        self.profile
    }

    #[inline]
    pub fn is_device_lost(&self) -> bool {
        self.device_lost
    }

    #[inline]
    pub fn shader_profile(&self) -> ShaderProfile {
        self.profile
    }

    #[inline]
    pub fn is_demo_failed(&self, demo: AudioLinkDemo) -> bool {
        demo.gpu_slot()
            .and_then(|s| self.ps_failed.get(s).copied())
            .unwrap_or(false)
    }

    #[cfg(test)]
    pub fn force_slot_failed_for_test(&mut self, demo: AudioLinkDemo) {
        if let Some(slot) = demo.gpu_slot() {
            if let Some(flag) = self.ps_failed.get_mut(slot) {
                *flag = true;
            }
            if let Some(ps) = self.ps_slots.get_mut(slot) {
                *ps = None;
            }
        }
    }

    #[cfg(test)]
    pub fn force_device_lost_for_test(&mut self) {
        self.device_lost = true;
        self.surface = None;
    }

    #[cfg(test)]
    pub(crate) fn enable_manual_isolation_for_test(&mut self) {
        self.isolation = D3D11ContextIsolation::new_manual_fallback_for_test(&self.device, &self.ctx);
    }

    #[inline]
    pub fn device_ptr_matches(&self, device: &ID3D11Device) -> bool {
        self.device.as_raw() == device.as_raw()
    }

    #[inline]
    pub fn has_custom_resources(&self) -> bool {
        self.custom.is_some()
    }

    /// Releases all lazily allocated `.amviz` custom shader resources (constant buffers, sampler,
    /// 1x1 fallback SRV, ping-pong feedback surfaces, and compiled custom pixel shader).
    pub fn release_custom_resources(&mut self) {
        self.custom = None;
    }

    /// Returns the most recently rendered good `.amviz` bitmap (for dimly displaying behind a
    /// corner compile error overlay during live hot-reload edits).
    pub fn last_custom_bitmap(&self) -> Option<&ID2D1Bitmap1> {
        if self
            .custom
            .as_ref()
            .is_some_and(|c| c.has_rendered_good_frame)
        {
            self.surface.as_ref().map(|s| &s.d2d_bmp)
        } else {
            None
        }
    }

    pub fn custom_render_state(&self) -> CustomVizRenderState {
        self.custom
            .as_ref()
            .map(|c| c.state.clone())
            .unwrap_or_default()
    }

    /// Returns the active [`ShaderProfile`] used to compile the currently loaded `.amviz` shader.
    pub fn custom_active_profile(&self) -> Option<ShaderProfile> {
        self.custom
            .as_ref()
            .filter(|c| c.active_ps.is_some())
            .map(|c| c.active_profile)
    }

    /// Returns `(width, height, format)` of the active `.amviz` ping-pong feedback surfaces, if allocated.
    #[cfg(test)]
    pub(crate) fn custom_feedback_info(&self) -> Option<(u32, u32, DXGI_FORMAT)> {
        self.custom
            .as_ref()
            .and_then(|c| c.feedback.as_ref())
            .map(|f| (f.width, f.height, f.format))
    }

    /// Clears persisted GPU TDR quarantine entries for `plugin_id` (e.g. when the user clicks Reset).
    pub fn clear_custom_quarantine(&mut self, plugin_id: &str, guard_dir: Option<&Path>) -> bool {
        let cleared = if let Some(ref mut c) = self.custom {
            let ok = c
                .ensure_guard_mut(guard_dir)
                .and_then(|g| g.clear_quarantine_for(plugin_id).ok())
                .unwrap_or(false);
            if matches!(c.state, CustomVizRenderState::Quarantined(_))
                && c.active_plugin_id.as_deref() == Some(plugin_id)
            {
                c.state = CustomVizRenderState::Idle;
                c.active_key = None;
            }
            ok
        } else if let Some(dir) = guard_dir {
            let mut g = VizGuardLock::new(dir);
            g.clear_quarantine_for(plugin_id).unwrap_or(false)
        } else {
            false
        };
        cleared
    }

    /// Synchronous compilation helper for `.amviz` HLSL shaders (intended for tests or explicit
    /// prewarming). Populates the shared content-hashed RAM/disk DXBC cache.
    pub fn compile_custom_shader_sync(
        plugin_id: &str,
        entry_point: &str,
        hlsl_source: &str,
        profile: ShaderProfile,
    ) -> Result<Vec<u8>, String> {
        if !is_valid_hlsl_identifier(entry_point) {
            return Err(format!("invalid HLSL entry_point '{entry_point}'"));
        }
        let base_key = custom_shader_cache_base_key(plugin_id);
        let scoped_key = profile.scoped_cache_key(&base_key);
        let name_nul = custom_shader_source_name_nul(plugin_id);
        let entry_nul = custom_shader_entry_nul(entry_point);
        get_or_compile_hlsl_with_entry(
            &scoped_key,
            hlsl_source,
            &name_nul,
            &entry_nul,
            profile.ps_target_nul(),
        )
    }

    fn record_device_lost_if_removed(&mut self) -> bool {
        if check_device_removed(&self.device, "viz_audiolink_gpu").is_err() {
            self.device_lost = true;
            self.surface = None;
            self.custom = None;
            return true;
        }
        false
    }

    fn ensure_pixel_shader(&mut self, slot: usize) -> Option<ID3D11PixelShader> {
        if self.device_lost || slot >= GPU_SHADER_COUNT || self.ps_failed[slot] {
            return None;
        }
        if let Some(ref ps) = self.ps_slots[slot] {
            return Some(ps.clone());
        }
        let spec = GPU_PS_SPECS.get(slot)?;
        let full = ps_full_source(slot)?;
        let mut active_profile = self.profile;

        loop {
            let scoped_key = active_profile.scoped_cache_key(spec.cache_key);
            match get_or_compile_hlsl(
                &scoped_key,
                full,
                spec.name_nul,
                active_profile.ps_target_nul(),
            ) {
                Ok(bc) => {
                    if let Some(ps) = self.create_ps_from_bc(slot, &scoped_key, &bc) {
                        self.profile = active_profile;
                        return Some(ps);
                    }
                    if self.record_device_lost_if_removed() {
                        return None;
                    }
                }
                Err(err) => {
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!("lazy compile '{scoped_key}' failed: {err}"),
                    );
                }
            }

            if let Some(fb) = active_profile.fallback_profile() {
                crate::logger::warn(
                    "viz_audiolink_gpu",
                    &format!(
                        "downgrading AudioLink pixel shader '{}' from {active_profile:?} to {fb:?}",
                        spec.cache_key
                    ),
                );
                active_profile = fb;
            } else {
                self.ps_failed[slot] = true;
                return None;
            }
        }
    }

    fn create_ps_from_bc(
        &mut self,
        slot: usize,
        cache_key: &str,
        bc: &[u8],
    ) -> Option<ID3D11PixelShader> {
        let mut ps_opt: Option<ID3D11PixelShader> = None;
        let create_res = unsafe { self.device.CreatePixelShader(bc, None, Some(&mut ps_opt)) };
        if let Err(err) = create_res {
            crate::logger::warn(
                "viz_audiolink_gpu",
                &format!(
                    "CreatePixelShader '{cache_key}' failed (hr=0x{:08X}: {err})",
                    err.code().0 as u32
                ),
            );
            return None;
        }
        let ps = ps_opt?;
        if let Some(entry) = self.ps_slots.get_mut(slot) {
            *entry = Some(ps.clone());
        }
        Some(ps)
    }

    fn ensure_pixel_shader_nonblocking(
        &mut self,
        slot: usize,
    ) -> Result<Option<ID3D11PixelShader>, ()> {
        if self.device_lost || slot >= GPU_SHADER_COUNT || self.ps_failed[slot] {
            return Err(());
        }
        if let Some(ref ps) = self.ps_slots[slot] {
            return Ok(Some(ps.clone()));
        }
        let Some(spec) = GPU_PS_SPECS.get(slot) else {
            return Err(());
        };
        let Some(full) = ps_full_source(slot) else {
            return Err(());
        };

        let profile = self.profile;
        let scoped_key = profile.scoped_cache_key(spec.cache_key);
        match try_get_or_compile_hlsl_async(&scoped_key, full, spec.name_nul, profile.ps_target_nul())
        {
            ShaderCacheStatus::Ready(bc) => match self.create_ps_from_bc(slot, &scoped_key, &bc) {
                Some(ps) => Ok(Some(ps)),
                None => {
                    if self.record_device_lost_if_removed() {
                        return Err(());
                    }
                    if let Some(fb) = profile.fallback_profile() {
                        crate::logger::warn(
                            "viz_audiolink_gpu",
                            &format!(
                                "CreatePixelShader '{scoped_key}' failed under {profile:?}; downgrading to {fb:?}"
                            ),
                        );
                        self.profile = fb;
                        let fb_key = fb.scoped_cache_key(spec.cache_key);
                        match try_get_or_compile_hlsl_async(
                            &fb_key,
                            full,
                            spec.name_nul,
                            fb.ps_target_nul(),
                        ) {
                            ShaderCacheStatus::Ready(fb_bc) => {
                                match self.create_ps_from_bc(slot, &fb_key, &fb_bc) {
                                    Some(ps) => Ok(Some(ps)),
                                    None => {
                                        self.ps_failed[slot] = true;
                                        Err(())
                                    }
                                }
                            }
                            ShaderCacheStatus::Compiling => Ok(None),
                            ShaderCacheStatus::Failed(err) => {
                                crate::logger::warn(
                                    "viz_audiolink_gpu",
                                    &format!("fallback async compile '{fb_key}' failed: {err}"),
                                );
                                self.ps_failed[slot] = true;
                                Err(())
                            }
                        }
                    } else {
                        self.ps_failed[slot] = true;
                        Err(())
                    }
                }
            },
            ShaderCacheStatus::Compiling => Ok(None),
            ShaderCacheStatus::Failed(err) => {
                crate::logger::warn(
                    "viz_audiolink_gpu",
                    &format!("async compile '{scoped_key}' failed: {err}"),
                );
                if let Some(fb) = profile.fallback_profile() {
                    self.profile = fb;
                    let fb_key = fb.scoped_cache_key(spec.cache_key);
                    match try_get_or_compile_hlsl_async(
                        &fb_key,
                        full,
                        spec.name_nul,
                        fb.ps_target_nul(),
                    ) {
                        ShaderCacheStatus::Ready(fb_bc) => {
                            match self.create_ps_from_bc(slot, &fb_key, &fb_bc) {
                                Some(ps) => Ok(Some(ps)),
                                None => {
                                    self.ps_failed[slot] = true;
                                    Err(())
                                }
                            }
                        }
                        ShaderCacheStatus::Compiling => Ok(None),
                        ShaderCacheStatus::Failed(fb_err) => {
                            crate::logger::warn(
                                "viz_audiolink_gpu",
                                &format!("fallback async compile '{fb_key}' failed: {fb_err}"),
                            );
                            self.ps_failed[slot] = true;
                            Err(())
                        }
                    }
                } else {
                    self.ps_failed[slot] = true;
                    Err(())
                }
            }
        }
    }

    /// Releases the cached DXGI/D2D render surface on resize or memory trim.
    pub fn release_surfaces(&mut self) {
        self.surface = None;
        if let Some(ref mut c) = self.custom {
            c.feedback = None;
            c.has_rendered_good_frame = false;
        }
    }

    unsafe fn write_dynamic_cb<T: Copy>(&self, buf: &ID3D11Buffer, data: &T, label: &str) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(err) = self
            .ctx
            .Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
        {
            crate::logger::warn(
                "viz_audiolink_gpu",
                &format!("Map {label} failed (hr=0x{:08X}: {err})", err.code().0 as u32),
            );
            return false;
        }
        if mapped.pData.is_null() {
            self.ctx.Unmap(buf, 0);
            return false;
        }
        std::ptr::copy_nonoverlapping(data as *const T, mapped.pData as *mut T, 1);
        self.ctx.Unmap(buf, 0);
        true
    }

    unsafe fn write_cb(&self, data: &AudioLinkFrameCB) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(err) = self.ctx.Map(
            &self.cb_frame,
            0,
            D3D11_MAP_WRITE_DISCARD,
            0,
            Some(&mut mapped),
        ) {
            crate::logger::warn(
                "viz_audiolink_gpu",
                &format!("Map cb_frame failed (hr=0x{:08X}: {err})", err.code().0 as u32),
            );
            return false;
        }
        if mapped.pData.is_null() {
            self.ctx.Unmap(&self.cb_frame, 0);
            return false;
        }
        std::ptr::copy_nonoverlapping(
            data as *const AudioLinkFrameCB,
            mapped.pData as *mut AudioLinkFrameCB,
            1,
        );
        self.ctx.Unmap(&self.cb_frame, 0);
        true
    }

    fn prepare_f16_scratch(&mut self, bus: &AudioLinkBus) {
        if self.audio_tex_format != AudioTexFormat::Rgba16F {
            return;
        }
        let texels = bus.texels_rgba32f();
        if texels.len() < AUDIOLINK_TEXEL_COUNT {
            return;
        }
        if self.f16_scratch.len() != AUDIOLINK_TEXEL_COUNT * 4 {
            self.f16_scratch.resize(AUDIOLINK_TEXEL_COUNT * 4, 0);
        }
        for (i, t) in texels[..AUDIOLINK_TEXEL_COUNT].iter().enumerate() {
            let base = i * 4;
            self.f16_scratch[base] = f32_to_f16(t[0]);
            self.f16_scratch[base + 1] = f32_to_f16(t[1]);
            self.f16_scratch[base + 2] = f32_to_f16(t[2]);
            self.f16_scratch[base + 3] = f32_to_f16(t[3]);
        }
    }

    unsafe fn upload_audio_texture(&self, bus: &AudioLinkBus) -> bool {
        let texels = bus.texels_rgba32f();
        if texels.len() < AUDIOLINK_TEXEL_COUNT {
            return false;
        }

        match (self.audio_tex_format, self.audio_tex_usage) {
            (AudioTexFormat::Rgba32F, AudioTexUsage::DynamicMap) => {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if let Err(err) = self.ctx.Map(
                    &self.audio_tex,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                ) {
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!(
                            "Map _AudioTexture (RGBA32F) failed (hr=0x{:08X}: {err})",
                            err.code().0 as u32
                        ),
                    );
                    return false;
                }
                if mapped.pData.is_null() {
                    self.ctx.Unmap(&self.audio_tex, 0);
                    return false;
                }
                let row_bytes = AUDIOLINK_WIDTH * std::mem::size_of::<[f32; 4]>();
                let dst_base = mapped.pData as *mut u8;
                let row_pitch = (mapped.RowPitch as usize).max(row_bytes);
                for y in 0..AUDIOLINK_HEIGHT {
                    let src = texels[y * AUDIOLINK_WIDTH..].as_ptr() as *const u8;
                    let dst = dst_base.add(y * row_pitch);
                    std::ptr::copy_nonoverlapping(src, dst, row_bytes);
                }
                self.ctx.Unmap(&self.audio_tex, 0);
                true
            }
            (AudioTexFormat::Rgba32F, AudioTexUsage::DefaultUpdateSubresource) => {
                let row_bytes = (AUDIOLINK_WIDTH * std::mem::size_of::<[f32; 4]>()) as u32;
                self.ctx.UpdateSubresource(
                    &self.audio_tex,
                    0,
                    None,
                    texels.as_ptr() as *const std::ffi::c_void,
                    row_bytes,
                    row_bytes * (AUDIOLINK_HEIGHT as u32),
                );
                true
            }
            (AudioTexFormat::Rgba16F, AudioTexUsage::DynamicMap) => {
                if self.f16_scratch.len() < AUDIOLINK_TEXEL_COUNT * 4 {
                    return false;
                }
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if let Err(err) = self.ctx.Map(
                    &self.audio_tex,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                ) {
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!(
                            "Map _AudioTexture (RGBA16F) failed (hr=0x{:08X}: {err})",
                            err.code().0 as u32
                        ),
                    );
                    return false;
                }
                if mapped.pData.is_null() {
                    self.ctx.Unmap(&self.audio_tex, 0);
                    return false;
                }
                let row_bytes = AUDIOLINK_WIDTH * 4 * std::mem::size_of::<u16>();
                let dst_base = mapped.pData as *mut u8;
                let row_pitch = (mapped.RowPitch as usize).max(row_bytes);
                for y in 0..AUDIOLINK_HEIGHT {
                    let src = self.f16_scratch[y * AUDIOLINK_WIDTH * 4..].as_ptr() as *const u8;
                    let dst = dst_base.add(y * row_pitch);
                    std::ptr::copy_nonoverlapping(src, dst, row_bytes);
                }
                self.ctx.Unmap(&self.audio_tex, 0);
                true
            }
            (AudioTexFormat::Rgba16F, AudioTexUsage::DefaultUpdateSubresource) => {
                if self.f16_scratch.len() < AUDIOLINK_TEXEL_COUNT * 4 {
                    return false;
                }
                let row_bytes = (AUDIOLINK_WIDTH * 4 * std::mem::size_of::<u16>()) as u32;
                self.ctx.UpdateSubresource(
                    &self.audio_tex,
                    0,
                    None,
                    self.f16_scratch.as_ptr() as *const std::ffi::c_void,
                    row_bytes,
                    row_bytes * (AUDIOLINK_HEIGHT as u32),
                );
                true
            }
        }
    }

    /// Uploads `bus` to `_AudioTexture`, renders one frame of a GPU shader `demo` using
    /// `bus.curved_stage_bg()`, and returns the shared DXGI/D2D bitmap for immediate `DrawBitmap`
    /// composition. Returns `None` cleanly for non-GPU demos.
    pub fn render(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        demo: AudioLinkDemo,
        bus: &AudioLinkBus,
        time_sec: f32,
    ) -> Option<&ID2D1Bitmap1> {
        self.render_with_stage_bg(
            dc,
            width_px,
            height_px,
            demo,
            bus,
            time_sec,
            bus.curved_stage_bg(),
        )
    }

    /// Non-blocking variant of [`AudioLinkGpu::render`]: returns [`AudioLinkGpuRenderStatus::Compiling`]
    /// immediately on cold shader cache miss while a priority background thread compiles the HLSL to
    /// DXBC and writes it to `%LOCALAPPDATA%\AM-Light\shader_cache`.
    pub fn render_nonblocking(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        demo: AudioLinkDemo,
        bus: &AudioLinkBus,
        time_sec: f32,
    ) -> AudioLinkGpuRenderStatus {
        self.render_nonblocking_with_quality(dc, width_px, height_px, demo, bus, time_sec, false)
    }

    /// Non-blocking render with explicit `low_power` GPU TDR-guard hint (`Eco` / legacy FL10 / WARP).
    #[allow(clippy::too_many_arguments)]
    pub fn render_nonblocking_with_quality(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        demo: AudioLinkDemo,
        bus: &AudioLinkBus,
        time_sec: f32,
        low_power: bool,
    ) -> AudioLinkGpuRenderStatus {
        if self.device_lost || width_px == 0 || height_px == 0 {
            return AudioLinkGpuRenderStatus::Failed;
        }
        let Some(slot) = demo.gpu_slot() else {
            return AudioLinkGpuRenderStatus::Failed;
        };
        let ps = match self.ensure_pixel_shader_nonblocking(slot) {
            Ok(Some(ps)) => ps,
            Ok(None) => return AudioLinkGpuRenderStatus::Compiling,
            Err(()) => return AudioLinkGpuRenderStatus::Failed,
        };
        match self.render_with_ps(
            dc,
            width_px,
            height_px,
            slot,
            &ps,
            bus,
            time_sec,
            bus.curved_stage_bg(),
            low_power,
        ) {
            Some(bmp) => AudioLinkGpuRenderStatus::Ready(bmp.clone()),
            None => AudioLinkGpuRenderStatus::Failed,
        }
    }

    /// Uploads `bus` to `_AudioTexture`, lazily compiles the requested GPU shader on first use,
    /// renders one frame (packing `stage_bg` into `uFrame.z` for [`AudioLinkDemo::CurvedStage`]),
    /// and returns the shared DXGI/D2D bitmap.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_stage_bg(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        demo: AudioLinkDemo,
        bus: &AudioLinkBus,
        time_sec: f32,
        stage_bg: CurvedStageBg,
    ) -> Option<&ID2D1Bitmap1> {
        if self.device_lost || width_px == 0 || height_px == 0 {
            return None;
        }
        let slot = demo.gpu_slot()?;
        let ps = self.ensure_pixel_shader(slot)?;
        self.render_with_ps(dc, width_px, height_px, slot, &ps, bus, time_sec, stage_bg, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_with_ps(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        slot: usize,
        ps: &ID3D11PixelShader,
        bus: &AudioLinkBus,
        time_sec: f32,
        stage_bg: CurvedStageBg,
        low_power: bool,
    ) -> Option<&ID2D1Bitmap1> {
        if self.device_lost || self.record_device_lost_if_removed() {
            return None;
        }
        let demo_id = slot as f32;

        let (tw, th) = resolve_target_size(width_px, height_px);
        let need_alloc = match &self.surface {
            Some(s) => s.width != tw || s.height != th,
            None => true,
        };
        if need_alloc {
            match RenderSurface::create(&self.device, dc, tw, th) {
                Ok(created) => self.surface = Some(created),
                Err(err) => {
                    crate::logger::warn("viz_audiolink_gpu", &format!("RenderSurface::create failed: {err}"));
                    self.record_device_lost_if_removed();
                    return None;
                }
            }
        }
        let rtv = self.surface.as_ref()?.rtv.clone();

        let (spot_orig, spot_target, spot_col_pow) = if slot == 0 {
            bus.compute_curved_stage_spotlights()
        } else {
            ([[0.0; 4]; 6], [[0.0; 4]; 6], [[0.0; 4]; 6])
        };

        let cb = AudioLinkFrameCB {
            viewport: [
                tw as f32,
                th as f32,
                (tw as f32) / (th as f32),
                1.0 / (th as f32),
            ],
            frame: [
                clean_f32(time_sec, 0.0),
                demo_id,
                (stage_bg as u8) as f32,
                if low_power { 1.0 } else { 0.0 },
            ],
            spot_orig,
            spot_target,
            spot_col_pow,
        };

        self.prepare_f16_scratch(bus);
        let draw_ok = unsafe {
            let _guard = self.isolation.enter(&self.ctx);
            if !self.write_cb(&cb) || !self.upload_audio_texture(bus) {
                false
            } else {
                self.ctx
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.IASetInputLayout(None);
                self.ctx.VSSetShader(&self.vs_quad, None);
                self.ctx.PSSetShader(ps, None);
                self.ctx.RSSetState(&self.raster_scissor);
                self.ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);

                let cbs = [Some(self.cb_frame.clone())];
                self.ctx.PSSetConstantBuffers(0, Some(&cbs));
                let srvs = [Some(self.audio_srv.clone())];
                self.ctx.PSSetShaderResources(0, Some(&srvs));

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

    fn resolve_custom_ps_nonblocking(
        &mut self,
        desc: &VizPluginDescriptor,
        hlsl_source: &str,
        source_hash: u64,
    ) -> Result<Option<ID3D11PixelShader>, String> {
        if !is_valid_hlsl_identifier(&desc.entry_point) {
            let err = format!("无效的 HLSL 入口函数名: '{}'", desc.entry_point);
            if let Some(ref mut c) = self.custom {
                c.state = CustomVizRenderState::Error(err.clone());
                c.active_key = Some(CustomShaderKey {
                    plugin_id: desc.id.clone(),
                    source_hash,
                    entry_point: desc.entry_point.clone(),
                });
                c.active_ps = None;
            }
            return Err(err);
        }

        let key = CustomShaderKey {
            plugin_id: desc.id.clone(),
            source_hash,
            entry_point: desc.entry_point.clone(),
        };
        if let Some(ref c) = self.custom {
            if c.active_key.as_ref() == Some(&key) {
                if let Some(ref ps) = c.active_ps {
                    return Ok(Some(ps.clone()));
                }
                if let CustomVizRenderState::Error(ref err) = c.state {
                    return Err(err.clone());
                }
            }
        }

        let primary = self.profile;
        let base_key = custom_shader_cache_base_key(&desc.id);
        let name_nul = custom_shader_source_name_nul(&desc.id);
        let entry_nul = custom_shader_entry_nul(&desc.entry_point);
        let scoped_primary = primary.scoped_cache_key(&base_key);

        let try_create = |device: &ID3D11Device, label: &str, bc: &[u8]| -> Result<ID3D11PixelShader, String> {
            let mut ps_opt: Option<ID3D11PixelShader> = None;
            unsafe { device.CreatePixelShader(bc, None, Some(&mut ps_opt)) }.map_err(|e| {
                format!(
                    "CreatePixelShader '{label}' failed (hr=0x{:08X}: {e})",
                    e.code().0 as u32
                )
            })?;
            ps_opt.ok_or_else(|| format!("CreatePixelShader '{label}' returned null"))
        };

        let primary_err = match try_get_or_compile_hlsl_async_with_err(
            &scoped_primary,
            hlsl_source,
            &name_nul,
            &entry_nul,
            primary.ps_target_nul(),
        ) {
            ShaderCacheStatus::Ready(bc) => match try_create(&self.device, &scoped_primary, &bc) {
                Ok(ps) => {
                    if let Some(ref mut c) = self.custom {
                        c.active_key = Some(key);
                        c.active_ps = Some(ps.clone());
                        c.active_profile = primary;
                        c.state = CustomVizRenderState::Ready;
                    }
                    return Ok(Some(ps));
                }
                Err(err) => err,
            },
            ShaderCacheStatus::Compiling => {
                if let Some(ref mut c) = self.custom {
                    c.active_key = Some(key);
                    c.active_ps = None;
                    c.state = CustomVizRenderState::Compiling;
                }
                return Ok(None);
            }
            ShaderCacheStatus::Failed(err) => err,
        };

        if let Some(fb) = primary.fallback_profile() {
            let scoped_fb = fb.scoped_cache_key(&base_key);
            match try_get_or_compile_hlsl_async_with_err(
                &scoped_fb,
                hlsl_source,
                &name_nul,
                &entry_nul,
                fb.ps_target_nul(),
            ) {
                ShaderCacheStatus::Ready(fb_bc) => {
                    match try_create(&self.device, &scoped_fb, &fb_bc) {
                        Ok(ps) => {
                            crate::logger::info(
                                "viz_audiolink_gpu",
                                &format!(
                                    "custom shader '{}' fell back from {primary:?} to {fb:?}",
                                    desc.id
                                ),
                            );
                            if let Some(ref mut c) = self.custom {
                                c.active_key = Some(key);
                                c.active_ps = Some(ps.clone());
                                c.active_profile = fb;
                                c.state = CustomVizRenderState::Ready;
                            }
                            return Ok(Some(ps));
                        }
                        Err(fb_create_err) => {
                            let combined =
                                format!("{}\n[SM4.0] {fb_create_err}", primary_err.trim());
                            if let Some(ref mut c) = self.custom {
                                c.active_key = Some(key);
                                c.active_ps = None;
                                c.state = CustomVizRenderState::Error(combined.clone());
                            }
                            return Err(combined);
                        }
                    }
                }
                ShaderCacheStatus::Compiling => {
                    if let Some(ref mut c) = self.custom {
                        c.active_key = Some(key);
                        c.active_ps = None;
                        c.state = CustomVizRenderState::Compiling;
                    }
                    return Ok(None);
                }
                ShaderCacheStatus::Failed(_) => {}
            }
        }

        let trimmed = primary_err.trim().to_string();
        if let Some(ref mut c) = self.custom {
            c.active_key = Some(key);
            c.active_ps = None;
            c.state = CustomVizRenderState::Error(trimmed.clone());
        }
        Err(trimmed)
    }

    /// Renders a custom `.amviz` HLSL pixel shader with lazy GPU resources, async `Sm50` -> `Sm40`
    /// compilation, `b0`/`b1`/`t0`/`t1`/`t2`/`s0` bindings, optional `1280x720` `RGBA16F`
    /// ping-pong feedback, and persistent 3-frame `viz_guard.lock` GPU TDR circuit breaking.
    #[allow(clippy::too_many_arguments)]
    pub fn render_custom_shader(
        &mut self,
        dc: &ID2D1DeviceContext,
        width_px: u32,
        height_px: u32,
        desc: &VizPluginDescriptor,
        hlsl_source: &str,
        bus: &AudioLinkBus,
        time_sec: f32,
        delta_sec: f32,
        bpm: f32,
        beat_phase: f32,
        kiai: f32,
        user_params: &[f32; MAX_VIZ_USER_PARAMS],
        cover_srv: Option<&ID3D11ShaderResourceView>,
        guard_dir: Option<&Path>,
        low_power: bool,
    ) -> CustomVizRenderOutcome<'_> {
        if self.device_lost
            || width_px == 0
            || height_px == 0
            || self.record_device_lost_if_removed()
        {
            return CustomVizRenderOutcome::Unavailable;
        }

        if self.custom.is_none() {
            match CustomVizPipeline::create(&self.device, self.profile) {
                Ok(pipe) => self.custom = Some(pipe),
                Err(err) => {
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!("CustomVizPipeline::create failed: {err}"),
                    );
                    self.record_device_lost_if_removed();
                    return CustomVizRenderOutcome::Unavailable;
                }
            }
        }

        let source_hash = compute_viz_source_hash(hlsl_source, &desc.entry_point);

        // Reset temporal feedback and last-good flag when switching to a different plugin ID.
        if let Some(ref mut c) = self.custom {
            if c.active_plugin_id.as_deref() != Some(&desc.id) {
                c.active_plugin_id = Some(desc.id.clone());
                c.active_key = None;
                c.active_ps = None;
                c.has_rendered_good_frame = false;
                c.frame_index = 0;
                c.state = CustomVizRenderState::Idle;
                if let Some(ref mut fb) = c.feedback {
                    fb.needs_clear = true;
                    fb.write_idx = 0;
                }
            }
            if let Some(g) = c.ensure_guard_mut(guard_dir) {
                if let Some(reason) = g.quarantine_reason(&desc.id, source_hash) {
                    let msg = reason.to_string();
                    c.state = CustomVizRenderState::Quarantined(msg.clone());
                    return CustomVizRenderOutcome::Quarantined(msg);
                }
            }
        }

        let ps = match self.resolve_custom_ps_nonblocking(desc, hlsl_source, source_hash) {
            Ok(Some(ps)) => ps,
            Ok(None) => return CustomVizRenderOutcome::Compiling,
            Err(err) => return CustomVizRenderOutcome::Error(err),
        };

        let (tw, th) = resolve_target_size(width_px, height_px);
        let need_surface = match &self.surface {
            Some(s) => s.width != tw || s.height != th,
            None => true,
        };
        if need_surface {
            match RenderSurface::create(&self.device, dc, tw, th) {
                Ok(created) => self.surface = Some(created),
                Err(err) => {
                    crate::logger::warn(
                        "viz_audiolink_gpu",
                        &format!("RenderSurface::create (custom) failed: {err}"),
                    );
                    self.record_device_lost_if_removed();
                    return CustomVizRenderOutcome::Unavailable;
                }
            }
        }
        let Some(out_rtv) = self.surface.as_ref().map(|s| s.rtv.clone()) else {
            return CustomVizRenderOutcome::Unavailable;
        };

        // Manage ping-pong feedback surfaces lazily (release when `uses_feedback == false`).
        let (draw_w, draw_h, blit_ps_opt, fb_read_srv, fb_write_rtv, fb_write_srv, fb_clear_rtvs) = {
            let Some(ref mut c) = self.custom else {
                return CustomVizRenderOutcome::Unavailable;
            };
            if desc.uses_feedback {
                let (fw, fh) = resolve_custom_feedback_size(tw, th);
                let need_fb = match &c.feedback {
                    Some(fb) => fb.width != fw || fb.height != fh,
                    None => true,
                };
                if need_fb {
                    match FeedbackPingPong::create(&self.device, fw, fh) {
                        Ok(fb) => {
                            crate::logger::info(
                                "viz_audiolink_gpu",
                                &format!(
                                    "allocated .amviz ping-pong feedback {fw}x{fh} ({:?})",
                                    fb.format
                                ),
                            );
                            c.feedback = Some(fb);
                        }
                        Err(err) => {
                            let msg = format!("feedback surface alloc failed: {err}");
                            c.state = CustomVizRenderState::Error(msg.clone());
                            return CustomVizRenderOutcome::Error(msg);
                        }
                    }
                }
                let blit_ps = match c.ensure_blit_ps(&self.device, self.profile) {
                    Ok(bp) => bp,
                    Err(err) => {
                        c.state = CustomVizRenderState::Error(err.clone());
                        return CustomVizRenderOutcome::Error(err);
                    }
                };
                let fb = c.feedback.as_ref().expect("feedback allocated");
                let write_idx = fb.write_idx;
                let read_idx = 1 - write_idx;
                let clear_pair = if fb.needs_clear {
                    Some((fb.targets[0].rtv.clone(), fb.targets[1].rtv.clone()))
                } else {
                    None
                };
                (
                    fw,
                    fh,
                    Some(blit_ps),
                    fb.targets[read_idx].srv.clone(),
                    Some(fb.targets[write_idx].rtv.clone()),
                    Some(fb.targets[write_idx].srv.clone()),
                    clear_pair,
                )
            } else {
                c.feedback = None;
                (
                    tw,
                    th,
                    None,
                    c.fallback_black_srv.clone(),
                    None,
                    None,
                    None,
                )
            }
        };

        let (cb_frame_buf, cb_params_buf, sampler, fallback_srv, frame_idx) = {
            let Some(ref mut c) = self.custom else {
                return CustomVizRenderOutcome::Unavailable;
            };
            if let Some(g) = c.ensure_guard_mut(guard_dir) {
                match g.arm_before_draw(&desc.id, source_hash) {
                    Ok(true) => {}
                    Ok(false) => {
                        let msg = g
                            .quarantine_reason(&desc.id, source_hash)
                            .unwrap_or("已触发 GPU 熔断隔离")
                            .to_string();
                        c.state = CustomVizRenderState::Quarantined(msg.clone());
                        return CustomVizRenderOutcome::Quarantined(msg);
                    }
                    Err(err) => {
                        crate::logger::warn(
                            "viz_audiolink_gpu",
                            &format!("viz_guard.lock arm warning: {err}"),
                        );
                    }
                }
            }
            (
                c.cb_frame.clone(),
                c.cb_params.clone(),
                c.sampler_linear_clamp.clone(),
                c.fallback_black_srv.clone(),
                c.frame_index,
            )
        };

        let bands = bus.current_bands();
        let bass = clean_f32(bands[0], 0.0).clamp(0.0, 1.0);
        let low_mid = clean_f32(bands[1], 0.0).clamp(0.0, 1.0);
        let high_mid = clean_f32(bands[2], 0.0).clamp(0.0, 1.0);
        let treble = clean_f32(bands[3], 0.0).clamp(0.0, 1.0);
        let rms = ((bass * bass + low_mid * low_mid + high_mid * high_mid + treble * treble) * 0.25)
            .sqrt()
            .clamp(0.0, 1.0);
        let accent = crate::theme::Theme::accent();
        let is_light = if crate::theme::Theme::is_light() {
            1.0
        } else {
            0.0
        };

        let frame_cb = CustomVizFrameCB {
            viewport: [
                draw_w as f32,
                draw_h as f32,
                (draw_w as f32) / (draw_h as f32),
                1.0 / (draw_h as f32),
            ],
            time: [
                clean_f32(time_sec, 0.0),
                clean_f32(delta_sec, 1.0 / 60.0).clamp(0.0, 0.25),
                (frame_idx % 16_777_216) as f32,
                if low_power { 1.0 } else { 0.0 },
            ],
            audio: [bass, low_mid, high_mid, treble],
            rhythm: [
                clean_f32(bpm, 0.0).clamp(0.0, 400.0),
                clean_f32(beat_phase, 0.0).fract().abs(),
                clean_f32(kiai, 0.0).clamp(0.0, 1.0),
                rms,
            ],
            theme: [
                accent.r.clamp(0.0, 1.0),
                accent.g.clamp(0.0, 1.0),
                accent.b.clamp(0.0, 1.0),
                is_light,
            ],
        };
        let params_cb = CustomVizParamsCB::from_array(user_params);
        let t1_srv = if desc.uses_cover {
            cover_srv.cloned().unwrap_or_else(|| fallback_srv.clone())
        } else {
            fallback_srv
        };

        self.prepare_f16_scratch(bus);
        let draw_ok = unsafe {
            let _guard = self.isolation.enter(&self.ctx);
            if !self.write_dynamic_cb(&cb_frame_buf, &frame_cb, "cb_custom_frame")
                || !self.write_dynamic_cb(&cb_params_buf, &params_cb, "cb_custom_params")
                || !self.upload_audio_texture(bus)
            {
                false
            } else {
                // Unbind prior PS SRVs and RTV first to prevent any simultaneous SRV+RTV hazard.
                let null_srvs: [Option<ID3D11ShaderResourceView>; 3] = [None, None, None];
                let null_rtv: [Option<ID3D11RenderTargetView>; 1] = [None];
                self.ctx.PSSetShaderResources(0, Some(&null_srvs));
                self.ctx.OMSetRenderTargets(Some(&null_rtv), None);

                if let Some((r0, r1)) = fb_clear_rtvs {
                    let black = [0.0f32, 0.0, 0.0, 1.0];
                    self.ctx.ClearRenderTargetView(&r0, &black);
                    self.ctx.ClearRenderTargetView(&r1, &black);
                }

                self.ctx
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.IASetInputLayout(None);
                self.ctx.VSSetShader(&self.vs_quad, None);
                self.ctx.PSSetShader(&ps, None);
                self.ctx.RSSetState(&self.raster_scissor);
                self.ctx
                    .OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);

                let cbs = [Some(cb_frame_buf), Some(cb_params_buf)];
                self.ctx.PSSetConstantBuffers(0, Some(&cbs));
                let srvs = [
                    Some(self.audio_srv.clone()),
                    Some(t1_srv),
                    Some(fb_read_srv),
                ];
                self.ctx.PSSetShaderResources(0, Some(&srvs));
                let samps = [Some(sampler.clone())];
                self.ctx.PSSetSamplers(0, Some(&samps));

                let pass1_rtv = fb_write_rtv.unwrap_or_else(|| out_rtv.clone());
                let rtvs1 = [Some(pass1_rtv)];
                self.ctx.OMSetRenderTargets(Some(&rtvs1), None);
                let vp1 = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: draw_w as f32,
                    Height: draw_h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                let sc1 = RECT {
                    left: 0,
                    top: 0,
                    right: draw_w as i32,
                    bottom: draw_h as i32,
                };
                self.ctx.RSSetViewports(Some(&[vp1]));
                self.ctx.RSSetScissorRects(Some(&[sc1]));
                self.ctx.Draw(3, 0);

                // Unbind RTV and t0..t2 before optional blit pass (and before exiting isolation).
                self.ctx.OMSetRenderTargets(Some(&null_rtv), None);
                self.ctx.PSSetShaderResources(0, Some(&null_srvs));

                if let (Some(blit_ps), Some(written_srv)) = (blit_ps_opt, fb_write_srv) {
                    self.ctx.PSSetShader(&blit_ps, None);
                    let blit_srvs = [Some(written_srv)];
                    self.ctx.PSSetShaderResources(0, Some(&blit_srvs));
                    let rtvs2 = [Some(out_rtv)];
                    self.ctx.OMSetRenderTargets(Some(&rtvs2), None);
                    let vp2 = D3D11_VIEWPORT {
                        TopLeftX: 0.0,
                        TopLeftY: 0.0,
                        Width: tw as f32,
                        Height: th as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    let sc2 = RECT {
                        left: 0,
                        top: 0,
                        right: tw as i32,
                        bottom: th as i32,
                    };
                    self.ctx.RSSetViewports(Some(&[vp2]));
                    self.ctx.RSSetScissorRects(Some(&[sc2]));
                    self.ctx.Draw(3, 0);
                    self.ctx.OMSetRenderTargets(Some(&null_rtv), None);
                    let null_one: [Option<ID3D11ShaderResourceView>; 1] = [None];
                    self.ctx.PSSetShaderResources(0, Some(&null_one));
                }
                true
            }
        };

        let device_removed = check_device_removed(&self.device, "viz_audiolink_gpu").is_err();
        if !draw_ok || device_removed {
            if device_removed {
                if let Some(ref mut c) = self.custom {
                    if let Some(g) = c.ensure_guard_mut(guard_dir) {
                        let _ = g.quarantine_now(
                            &desc.id,
                            source_hash,
                            "渲染过程中检测到 D3D11 设备丢失（DXGI_ERROR_DEVICE_REMOVED），已自动隔离。",
                        );
                    }
                }
                self.device_lost = true;
                self.surface = None;
                self.custom = None;
            }
            return CustomVizRenderOutcome::Unavailable;
        }

        if let Some(ref mut c) = self.custom {
            if let Some(ref mut fb) = c.feedback {
                fb.needs_clear = false;
                fb.write_idx = 1 - fb.write_idx;
            }
            c.has_rendered_good_frame = true;
            c.frame_index = c.frame_index.wrapping_add(1);
            c.state = CustomVizRenderState::Ready;
            if let Some(g) = c.ensure_guard_mut(guard_dir) {
                g.record_stable_frame(&desc.id, source_hash);
            }
        }

        match self.surface.as_ref() {
            Some(s) => CustomVizRenderOutcome::Ready(&s.d2d_bmp),
            None => CustomVizRenderOutcome::Unavailable,
        }
    }
}

// ============================================================================
// Unit & GPU Integration Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d2d_renderer::D2DRenderer;
    use crate::theme::RectF;
    use crate::viz_shader_cache::compile_hlsl_with_warnings;
    use std::f32::consts::TAU;
    use std::time::Instant;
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
            let cls = w!("AMLightAudioLinkGpuTestHost");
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
                PCWSTR(w!("AM Light AudioLinkGpu Test").as_ptr()),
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
            .expect("CreateWindowExW for AudioLinkGpu test")
        }
    }

    fn synth_music_frame(frame_idx: usize) -> ([f32; 64], [f32; 64], Vec<f32>, Vec<f32>, f32, f32) {
        let t = (frame_idx as f32) / 60.0;
        let bpm = 128.0f32;
        let beat_pos = t * (bpm / 60.0);
        let beat_phase = beat_pos.fract();
        let beat_pulse = (-beat_phase * 12.0).exp();

        let mut spec_l = [0.0f32; 64];
        let mut spec_r = [0.0f32; 64];

        // Bass (bins 0..17): sustained warm pad floor + crisp quarter-note kick transients
        let kick = if beat_phase < 0.28 {
            (-beat_phase * 15.0).exp()
        } else {
            0.0
        };
        for i in 0..17 {
            let shape = (1.0 - ((i as f32) - 5.0).abs() / 15.0).max(0.35);
            let v = (0.34 + kick * 0.58) * shape;
            spec_l[i] = v.clamp(0.0, 1.0);
            spec_r[i] = (v * 0.97).clamp(0.0, 1.0);
        }

        // Low-Mid (bins 17..32): steady harmonic bed + syncopated chord stabs
        let stab_phase = (beat_pos * 0.75 + 0.35).fract();
        let stab = if stab_phase < 0.25 {
            (-stab_phase * 13.0).exp()
        } else {
            0.0
        };
        let chord_peak = 22.0 + 3.5 * (t * 0.85).sin();
        for i in 17..32 {
            let d = ((i as f32) - chord_peak) / 5.2;
            let bed = 0.26 * (-d * d).exp() + 0.14;
            let v = bed + stab * 0.48 * (0.45 + 0.55 * (-d * d).exp());
            spec_l[i] = (v * (0.93 + 0.07 * (t * 1.7).cos())).clamp(0.0, 1.0);
            spec_r[i] = (v * (0.93 - 0.07 * (t * 1.7).cos())).clamp(0.0, 1.0);
        }

        // High-Mid (bins 32..48): subtle sustained synth + crisp offbeat snare & vocal/arp accents
        let snare_phase = (beat_pos + 0.5).fract();
        let snare = if snare_phase < 0.22 {
            (-snare_phase * 15.0).exp()
        } else {
            0.0
        };
        let arp_bin = 34.0 + ((frame_idx / 24) % 10) as f32;
        let arp_phase = (beat_pos * 0.5 + 0.15).fract();
        let arp_env = if arp_phase < 0.14 {
            (-arp_phase * 16.0).exp() * 0.42
        } else {
            0.0
        };
        for i in 32..48 {
            let d = ((i as f32) - arp_bin) / 3.0;
            let v = 0.18 + (-d * d).exp() * arp_env + snare * 0.52;
            spec_l[i] = v.clamp(0.0, 1.0);
            spec_r[i] = (v * 0.90 + snare * 0.08).clamp(0.0, 1.0);
        }

        // Treble (bins 48..64): realistic low-level air floor + crisp 8th-note hi-hat ticks
        // (deliberately lower raw amplitude to verify adaptive flux auto-ranging)
        let hat_phase = (beat_pos * 2.0 + 0.25).fract();
        let hat = if hat_phase < 0.18 {
            (-hat_phase * 18.0).exp()
        } else {
            0.0
        };
        for i in 48..64 {
            let v = 0.055 + 0.21 * hat * (0.72 + 0.28 * ((i as f32) * 0.65 + t * 8.0).sin());
            spec_l[i] = (v * 0.94).clamp(0.0, 1.0);
            spec_r[i] = (v * 1.04).clamp(0.0, 1.0);
        }

        // Rich triggered stereo waveform (192 samples)
        let mut wave_l = Vec::with_capacity(192);
        let mut wave_r = Vec::with_capacity(192);
        for s in 0..192 {
            let ph = (s as f32) / 192.0 * TAU;
            let fundamental = (ph * 2.0 + t * 6.0).sin() * (0.36 + 0.42 * kick);
            let harmonic = (ph * 5.0 - t * 11.0).sin() * (0.18 + 0.18 * stab);
            let sparkle = (ph * 13.0 + t * 19.0).sin() * (0.04 + 0.14 * hat);
            wave_l.push((fundamental + harmonic + sparkle).clamp(-1.0, 1.0));
            wave_r.push(
                (fundamental * 0.95 + (ph * 5.0 - t * 11.0 + 0.65).sin() * (0.20 + 0.16 * stab)
                    - sparkle)
                    .clamp(-1.0, 1.0),
            );
        }

        (spec_l, spec_r, wave_l, wave_r, beat_pulse, beat_phase)
    }

    #[test]
    fn audiolink_bus_outputs_only_on_fluctuations_not_steady_tones() {
        let accent = Color::rgb(250, 45, 72);
        let zero_wave = [0.0f32; 192];

        // 1. Feeding 90 frames of constant loud unvarying spectrum must settle all 4 bands to < 0.04
        let mut bus = AudioLinkBus::new();
        let steady_loud = [0.74f32; 64];
        for frame in 0..90 {
            bus.step(
                1.0 / 60.0,
                true,
                &steady_loud,
                &steady_loud,
                &zero_wave,
                &zero_wave,
                0.0,
                (frame as f32) * 0.03,
                120.0,
                accent,
            );
        }
        for b in 0..4 {
            let settled = bus.band_delay(b, 0);
            assert!(
                settled < 0.04,
                "Band {b} must settle near 0.0 on 90 frames of steady tone, got {settled}"
            );
            assert!(
                bus.band_edge(b) < 0.01,
                "Band {b} leading edge must be 0.0 on steady tone, got {}",
                bus.band_edge(b)
            );
        }

        // 2. Now settle on a realistic musical floor (including low-amplitude treble) then inject a burst
        let mut bus2 = AudioLinkBus::new();
        let mut floor_spec = [0.0f32; 64];
        for i in 0..17 {
            floor_spec[i] = 0.35;
        }
        for i in 17..32 {
            floor_spec[i] = 0.32;
        }
        for i in 32..48 {
            floor_spec[i] = 0.25;
        }
        for i in 48..64 {
            floor_spec[i] = 0.05;
        }
        for frame in 0..90 {
            bus2.step(
                1.0 / 60.0,
                true,
                &floor_spec,
                &floor_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                (frame as f32) * 0.03,
                120.0,
                accent,
            );
        }
        for b in 0..4 {
            let settled = bus2.band_delay(b, 0);
            assert!(
                settled < 0.04,
                "Band {b} must settle to < 0.04 on steady floor before burst, got {settled}"
            );
        }

        // Inject a crisp transient step/burst across all 4 bands (including subtle treble tick)
        let mut burst_spec = floor_spec;
        for i in 0..17 {
            burst_spec[i] = 0.88;
        }
        for i in 17..32 {
            burst_spec[i] = 0.82;
        }
        for i in 32..48 {
            burst_spec[i] = 0.76;
        }
        for i in 48..64 {
            burst_spec[i] = 0.24;
        }
        bus2.step(
            1.0 / 60.0,
            true,
            &burst_spec,
            &burst_spec,
            &zero_wave,
            &zero_wave,
            0.0,
            0.0,
            120.0,
            accent,
        );
        for b in 0..4 {
            let spike = bus2.band_delay(b, 0);
            let edge = bus2.band_edge(b);
            assert!(
                spike > 0.55,
                "Band {b} must spike > 0.55 on transient burst, got {spike}"
            );
            assert!(
                edge > 0.35,
                "Band {b} leading edge must spike on upward transient, got {edge}"
            );
        }

        // Step 12 frames back at steady floor and verify the burst propagates cleanly down delay line
        for tick in 1..=12 {
            bus2.step(
                1.0 / 60.0,
                true,
                &floor_spec,
                &floor_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                (tick as f32) * 0.03,
                120.0,
                accent,
            );
        }
        for b in 0..4 {
            let delayed = bus2.band_delay(b, 12);
            assert!(
                delayed > 0.55,
                "Band {b} transient spike must propagate to delay=12, got {delayed}"
            );
        }

        // After 60 more steady frames, the head must cleanly return to < 0.04
        for _ in 0..60 {
            bus2.step(
                1.0 / 60.0,
                true,
                &floor_spec,
                &floor_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                0.0,
                120.0,
                accent,
            );
        }
        for b in 0..4 {
            assert!(
                bus2.band_delay(b, 0) < 0.04,
                "Band {b} must decay back below 0.04 once steady again, got {}",
                bus2.band_delay(b, 0)
            );
        }
    }

    #[test]
    fn audiolink_bus_delay_line_propagates_and_chrono_advances() {
        assert_eq!(AudioLinkDemo::ALL.len(), 13);
        for i in 0..AudioLinkDemo::ALL.len() {
            let cur = AudioLinkDemo::ALL[i];
            let next = AudioLinkDemo::ALL[(i + 1) % AudioLinkDemo::ALL.len()];
            let prev =
                AudioLinkDemo::ALL[(i + AudioLinkDemo::ALL.len() - 1) % AudioLinkDemo::ALL.len()];
            assert_eq!(cur.next(), next);
            assert_eq!(cur.prev(), prev);
        }
        assert_eq!(AudioLinkDemo::CurvedStage.label(), "曲面舞台");
        assert_eq!(AudioLinkDemo::PulseTunnel.label(), "脉冲隧道");
        assert_eq!(AudioLinkDemo::ChronoTerrain.label(), "声链地形");
        assert_eq!(AudioLinkDemo::ColorChordMatrix.label(), "色弦矩阵");
        assert_eq!(AudioLinkDemo::MinimalLines.label(), "纯线波纹");
        assert_eq!(AudioLinkDemo::ContourLines.label(), "等高线谱");
        assert_eq!(AudioLinkDemo::ConcentricRings.label(), "同心圆脉冲");
        assert_eq!(AudioLinkDemo::AmbientLights.label(), "氛围灯影");
        assert_eq!(AudioLinkDemo::StageLights.label(), "绘光舞台");
        assert_eq!(AudioLinkDemo::ClockworkOrbit.label(), "时计星轨");
        assert_eq!(AudioLinkDemo::ReactorCore.label(), "反应堆芯");
        assert_eq!(AudioLinkDemo::SilkBackdrop.label(), "丝绸波纹");
        assert_eq!(AudioLinkDemo::WmpAlchemy.label(), "XP 炼金");

        assert_eq!(
            AudioLinkDemo::ALL
                .iter()
                .filter(|d| d.is_gpu_shader())
                .count(),
            8
        );
        assert_eq!(
            AudioLinkDemo::ALL
                .iter()
                .filter(|d| !d.is_gpu_shader())
                .count(),
            5
        );
        assert!(AudioLinkDemo::CurvedStage.is_gpu_shader());
        assert!(!AudioLinkDemo::StageLights.is_gpu_shader());
        assert!(!AudioLinkDemo::ClockworkOrbit.is_gpu_shader());
        assert!(!AudioLinkDemo::ReactorCore.is_gpu_shader());
        assert!(!AudioLinkDemo::SilkBackdrop.is_gpu_shader());
        assert!(!AudioLinkDemo::WmpAlchemy.is_gpu_shader());

        // Verify CurvedStageBg enum cycling, labels, and discriminants
        assert_eq!(CurvedStageBg::ALL.len(), 4);
        assert_eq!(CurvedStageBg::default(), CurvedStageBg::ColorChordWave);
        for i in 0..CurvedStageBg::ALL.len() {
            let cur = CurvedStageBg::ALL[i];
            let next = CurvedStageBg::ALL[(i + 1) % CurvedStageBg::ALL.len()];
            assert_eq!(cur as u8, i as u8);
            assert_eq!(cur.next(), next);
        }
        assert_eq!(CurvedStageBg::ColorChordWave.label(), "大屏 · 色弦波浪");
        assert_eq!(CurvedStageBg::SpectrumGrid.label(), "大屏 · 频谱柱阵");
        assert_eq!(CurvedStageBg::PulseMatrix.label(), "大屏 · 脉冲矩阵");
        assert_eq!(CurvedStageBg::ContourNebula.label(), "大屏 · 星云等高");

        // Verify prewarm_jobs exposes 1 fullscreen VS + 8 GPU PS = 9 unique shader jobs
        let jobs = prewarm_jobs();
        assert_eq!(jobs.len(), 9);
        assert_eq!(jobs[0].0, "audiolink_vs");
        assert_eq!(jobs[0].3, b"vs_4_0\0");
        let mut keys = std::collections::HashSet::new();
        for (idx, (key, src, name, target)) in jobs.iter().enumerate() {
            assert!(keys.insert(*key), "duplicate prewarm cache_key '{key}'");
            assert!(!src.is_empty());
            assert_eq!(name.last(), Some(&0));
            if idx == 0 {
                assert_eq!(*target, b"vs_4_0\0");
            } else {
                assert_eq!(*target, b"ps_4_0\0");
            }
        }

        assert_eq!(std::mem::size_of::<AudioLinkFrameCB>() % 16, 0);

        let accent = Color::rgb(250, 45, 72);
        let zero_spec = [0.0f32; 64];
        let zero_wave = [0.0f32; 192];

        // 1. Feed a single-tick bass impulse and verify clean delay propagation x = 0 -> x = 1..10
        let mut bus = AudioLinkBus::new();
        assert_eq!(bus.texels_rgba32f().len(), AUDIOLINK_TEXEL_COUNT);

        let mut bass_impulse = [0.0f32; 64];
        for v in &mut bass_impulse[0..17] {
            *v = 0.92;
        }
        bus.step(
            1.0 / 60.0,
            true,
            &bass_impulse,
            &bass_impulse,
            &zero_wave,
            &zero_wave,
            0.9,
            0.0,
            128.0,
            accent,
        );
        let head0 = bus.band_delay(0, 0);
        assert!(
            head0 > 0.70,
            "Bass impulse must land at x=0 instantly, got {head0}"
        );
        assert!(
            bus.band_delay(0, 1) < 1e-4,
            "x=1 must still be empty right after the first impulse tick"
        );

        for tick in 1..=10 {
            bus.step(
                1.0 / 60.0,
                true,
                &zero_spec,
                &zero_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                (tick as f32) * 0.05,
                128.0,
                accent,
            );
            let shifted = bus.band_delay(0, tick);
            assert!(
                shifted > 0.70,
                "Bass impulse must propagate cleanly to x={tick}, got {shifted}"
            );
        }

        // Verify fixed 60 Hz cadence across 120 Hz frame ticks (20 ticks @ 1/120s == 10 shifts)
        let mut bus_120 = AudioLinkBus::new();
        bus_120.step(
            1.0 / 60.0,
            true,
            &bass_impulse,
            &bass_impulse,
            &zero_wave,
            &zero_wave,
            0.0,
            0.0,
            128.0,
            accent,
        );
        for _ in 0..20 {
            bus_120.step(
                1.0 / 120.0,
                true,
                &zero_spec,
                &zero_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                0.0,
                128.0,
                accent,
            );
        }
        assert!(
            bus_120.band_delay(0, 10) > 0.70,
            "120 Hz stepping must keep exact 60 Hz delay-line travel speed (expected impulse at x=10, got {})",
            bus_120.band_delay(0, 10)
        );

        // 2. Chronotensity clocks must advance monotonically and surge faster on fluctuating music
        let mut silent_bus = AudioLinkBus::new();
        let mut rhythmic_bus = AudioLinkBus::new();
        let mut prev_rhythmic = [0.0f32; 4];
        let mut prev_silent = [0.0f32; 4];

        for frame_idx in 0..90 {
            let (spec_l, spec_r, wave_l, wave_r, beat_pulse, beat_phase) =
                synth_music_frame(frame_idx);
            silent_bus.step(
                1.0 / 60.0,
                false,
                &zero_spec,
                &zero_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                0.0,
                120.0,
                accent,
            );
            rhythmic_bus.step(
                1.0 / 60.0,
                true,
                &spec_l,
                &spec_r,
                &wave_l,
                &wave_r,
                beat_pulse,
                beat_phase,
                128.0,
                accent,
            );
            let s_phases = silent_bus.chrono_phases();
            let r_phases = rhythmic_bus.chrono_phases();
            for b in 0..4 {
                assert!(
                    s_phases[b] > prev_silent[b],
                    "Silent Chronotensity band {b} must still advance monotonically"
                );
                assert!(
                    r_phases[b] > prev_rhythmic[b],
                    "Rhythmic Chronotensity band {b} must advance monotonically"
                );
                prev_silent[b] = s_phases[b];
                prev_rhythmic[b] = r_phases[b];
            }
        }
        for b in 0..4 {
            assert!(
                prev_rhythmic[b] > prev_silent[b] * 4.0,
                "Fluctuating Chronotensity band {b} ({}) must surge much faster than silence ({})",
                prev_rhythmic[b],
                prev_silent[b]
            );
        }

        // Verify theme_colors getter returns valid RGB triples
        let themes = rhythmic_bus.theme_colors();
        for rgb in themes {
            for c in rgb {
                assert!(c.is_finite() && (0.0..=1.0).contains(&c));
            }
        }

        // 3. Silence must cleanly decay all 4 bands back to exact 0.0
        for _ in 0..90 {
            rhythmic_bus.step(
                1.0 / 60.0,
                false,
                &zero_spec,
                &zero_spec,
                &zero_wave,
                &zero_wave,
                0.0,
                0.0,
                120.0,
                accent,
            );
        }
        assert_eq!(
            rhythmic_bus.current_bands(),
            [0.0, 0.0, 0.0, 0.0],
            "All 4 bands must cleanly decay to 0.0 after silence"
        );
        for t in rhythmic_bus.texels_rgba32f() {
            for ch in t {
                assert!(ch.is_finite(), "All AudioLink bus texels must stay finite");
            }
        }
    }

    #[test]
    fn all_audiolink_hlsl_shaders_compile_zero_warnings() {
        for profile in [ShaderProfile::Sm40, ShaderProfile::Sm50] {
            let jobs = prewarm_jobs_for_profile(profile);
            assert_eq!(jobs.len(), 9, "expected 1 VS + 8 GPU PS shaders for {profile:?}");

            for (idx, (label, src, name, target)) in jobs.iter().enumerate() {
                if idx == 0 {
                    assert_eq!(*target, profile.vs_target_nul());
                } else {
                    assert_eq!(*target, profile.ps_target_nul());
                }
                let (bc, warnings) = compile_hlsl_with_warnings(src, name, target)
                    .unwrap_or_else(|e| panic!("{label} ({profile:?}) compile failed: {e}"));
                assert!(
                    bc.len() > 64,
                    "{label} ({profile:?}) produced unexpectedly small bytecode"
                );
                assert!(
                    warnings.trim().is_empty(),
                    "{label} ({profile:?}) emitted HLSL compiler warnings:\n{warnings}"
                );
            }
        }

        // Verify DXBC cache keys & filenames are strictly distinct between Sm40 and Sm50.
        let jobs_40 = prewarm_jobs_for_profile(ShaderProfile::Sm40);
        let jobs_50 = prewarm_jobs_for_profile(ShaderProfile::Sm50);
        for ((k40, s40, _, t40), (k50, s50, _, t50)) in jobs_40.iter().zip(jobs_50.iter()) {
            assert_eq!(k40, k50);
            let sk40 = ShaderProfile::Sm40.scoped_cache_key(k40);
            let sk50 = ShaderProfile::Sm50.scoped_cache_key(k50);
            assert_ne!(sk40, sk50);
            let f40 = crate::viz_shader_cache::shader_cache_file_name(&sk40, t40, s40);
            let f50 = crate::viz_shader_cache::shader_cache_file_name(&sk50, t50, s50);
            assert_ne!(f40, f50, "Sm40 and Sm50 DXBC cache filenames must never collide for {k40}");
        }
    }

    #[test]
    fn audiolink_warp_feature_levels_and_manual_state_isolation_render_cleanly() {
        use crate::d2d_renderer::VisualRenderTier;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct2D::{
            D2D1CreateFactory, ID2D1Factory1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
            D2D1_FACTORY_TYPE_SINGLE_THREADED,
        };
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
            D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_9_3,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
        };
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;

        // 1. Verify IEEE-754 f32 -> f16 fallback conversion preserves key AudioLink bus values safely.
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f32_to_f16(-1.0), 0xBC00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(f32::NAN), 0x0000);
        assert_eq!(f32_to_f16(f32::INFINITY), 0x0000);
        assert_eq!(f32_to_f16(100_000.0), 0x7BFF);
        assert_eq!(f32_to_f16(-100_000.0), 0xFBFF);

        // 2. Verify resolution scaling caps for VisualRenderTier, FL < 11_0, and WARP.
        assert_eq!(
            D2DRenderer::resolve_audiolink_target_px(
                1920.0,
                1080.0,
                1.5,
                VisualRenderTier::Lossless,
                D3D_FEATURE_LEVEL_11_0,
                false,
            ),
            (1280, 720)
        );
        assert_eq!(
            D2DRenderer::resolve_audiolink_target_px(
                1920.0,
                1080.0,
                1.0,
                VisualRenderTier::Balanced,
                D3D_FEATURE_LEVEL_11_0,
                false,
            ),
            (1024, 576)
        );
        assert_eq!(
            D2DRenderer::resolve_audiolink_target_px(
                1920.0,
                1080.0,
                1.0,
                VisualRenderTier::Eco,
                D3D_FEATURE_LEVEL_11_0,
                false,
            ),
            (853, 480)
        );
        assert_eq!(
            D2DRenderer::resolve_audiolink_target_px(
                1920.0,
                1080.0,
                1.0,
                VisualRenderTier::Lossless,
                D3D_FEATURE_LEVEL_10_0,
                false,
            ),
            (853, 480)
        );
        assert_eq!(
            D2DRenderer::resolve_audiolink_target_px(
                1920.0,
                1080.0,
                1.0,
                VisualRenderTier::Lossless,
                D3D_FEATURE_LEVEL_11_0,
                true,
            ),
            (640, 360)
        );

        // Helper to spin up a standalone D3D11 WARP device pinned to a single feature level.
        let make_warp_pair = |fl: D3D_FEATURE_LEVEL| -> (ID3D11Device, ID2D1DeviceContext) {
            unsafe {
                let mut dev_opt: Option<ID3D11Device> = None;
                let levels = [fl];
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev_opt),
                    None,
                    None,
                )
                .unwrap_or_else(|e| panic!("D3D11CreateDevice WARP {fl:?} failed: {e}"));
                let dev = dev_opt.expect("WARP device non-null");
                assert_eq!(dev.GetFeatureLevel(), fl);
                let d2d_factory: ID2D1Factory1 =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                        .expect("D2D1CreateFactory for WARP test");
                let dxgi_dev: IDXGIDevice = dev.cast().expect("IDXGIDevice cast");
                let d2d_dev = d2d_factory.CreateDevice(&dxgi_dev).expect("CreateDevice");
                let dc = d2d_dev
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .expect("CreateDeviceContext");
                (dev, dc)
            }
        };

        let mut bus = AudioLinkBus::new();
        let accent = Color::rgb(250, 45, 72);
        for frame_idx in 0..48 {
            let (sl, sr, wl, wr, bp, bph) = synth_music_frame(frame_idx);
            bus.step(1.0 / 60.0, true, &sl, &sr, &wl, &wr, bp, bph, 128.0, accent);
        }

        // 3. Feature Level 9_3 must fail cleanly with Err (zero panics).
        {
            let (dev93, dc93) = make_warp_pair(D3D_FEATURE_LEVEL_9_3);
            let err = AudioLinkGpu::new(&dev93, &dc93)
                .err()
                .expect("FL 9_3 must return Err rather than creating SM 4.0/5.0 shaders");
            assert!(
                err.contains("below 10_0"),
                "unexpected FL 9_3 error message: {err}"
            );
        }

        // 4. Real WARP FL 10_0, 10_1 (Sm40) and 11_0 (Sm50) create & draw AudioLink shaders cleanly!
        for (fl, expected_profile) in [
            (D3D_FEATURE_LEVEL_10_0, ShaderProfile::Sm40),
            (D3D_FEATURE_LEVEL_10_1, ShaderProfile::Sm40),
            (D3D_FEATURE_LEVEL_11_0, ShaderProfile::Sm50),
        ] {
            let (dev, dc) = make_warp_pair(fl);
            let mut gpu = AudioLinkGpu::new(&dev, &dc)
                .unwrap_or_else(|e| panic!("AudioLinkGpu::new on WARP {fl:?} failed: {e}"));
            assert_eq!(
                gpu.shader_profile(),
                expected_profile,
                "WARP {fl:?} must select {expected_profile:?}"
            );
            // Compile and draw CurvedStage on every feature level (plus all 8 GPU demos on 10_0 & 11_0).
            let demos_to_check: &[AudioLinkDemo] = if fl == D3D_FEATURE_LEVEL_10_1 {
                &[AudioLinkDemo::CurvedStage, AudioLinkDemo::MinimalLines]
            } else {
                &[
                    AudioLinkDemo::CurvedStage,
                    AudioLinkDemo::PulseTunnel,
                    AudioLinkDemo::ChronoTerrain,
                    AudioLinkDemo::ColorChordMatrix,
                    AudioLinkDemo::MinimalLines,
                    AudioLinkDemo::ContourLines,
                    AudioLinkDemo::ConcentricRings,
                    AudioLinkDemo::AmbientLights,
                ]
            };
            for &demo in demos_to_check {
                let bmp = gpu.render(&dc, 320, 180, demo, &bus, 0.8);
                assert!(
                    bmp.is_some(),
                    "WARP {fl:?} ({expected_profile:?}) failed to render {demo:?}"
                );
                assert!(!gpu.is_device_lost());
            }
        }

        // 5. Verify legacy WDDM 1.1 manual D3D11 state save/restore isolation renders cleanly
        // inside a real Direct2D BeginDraw/EndDraw cycle with zero D2D EndDraw errors!
        let width = 480u32;
        let height = 270u32;
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new for isolation test");
        let d3d = renderer.d3d_device().expect("D3D11 device");
        let mut gpu = AudioLinkGpu::new(&d3d, renderer.d2d_dc()).expect("AudioLinkGpu::new");
        gpu.enable_manual_isolation_for_test();
        assert!(!gpu.isolation.uses_context_state_swap());

        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp = gpu
            .render(
                renderer.d2d_dc(),
                width,
                height,
                AudioLinkDemo::CurvedStage,
                &bus,
                0.8,
            )
            .expect("CurvedStage under manual D3D11 state isolation must succeed")
            .clone();
        renderer.draw_d2d_bitmap(
            &bmp,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "manual D3D11 state save/restore must leave Direct2D context spotless"
        );
        let (_, _, bgra) = renderer.readback_backbuffer_bgra().expect("readback");
        let lit_px = bgra
            .chunks_exact(4)
            .filter(|px| px[0] > 30 || px[1] > 30 || px[2] > 30)
            .count();
        assert!(
            lit_px > (width * height) as usize / 12,
            "CurvedStage under manual isolation rendered too dark (lit_px={lit_px})"
        );

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn renders_all_eight_audiolink_gpu_demos_and_saves_previews() {
        let dump_dir = std::env::var("AM_LIGHT_AUDIOLINK_PREVIEW_DIR").ok();
        let (width, height): (u32, u32) = if dump_dir.is_some() {
            (1280, 720)
        } else {
            (480, 270)
        };
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new offscreen host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");
        let mut gpu = AudioLinkGpu::new(&d3d, renderer.d2d_dc())
            .expect("AudioLinkGpu::new must initialize VS and _AudioTexture lazily");
        assert_eq!(
            gpu.ps_slots.iter().filter(|s| s.is_some()).count(),
            0,
            "AudioLinkGpu::new() must compile ZERO pixel shaders eagerly"
        );

        // Step AudioLinkBus 136 frames with realistic rhythmic music (steady floors + sharp beats)
        // so all 128 delay slots show crisp rhythmic peaks separated by dark valleys on every band.
        let accent = Color::rgb(250, 45, 72);
        let mut bus = AudioLinkBus::new();
        for frame_idx in 0..136 {
            let (spec_l, spec_r, wave_l, wave_r, beat_pulse, beat_phase) =
                synth_music_frame(frame_idx);
            bus.step(
                1.0 / 60.0,
                true,
                &spec_l,
                &spec_r,
                &wave_l,
                &wave_r,
                beat_pulse,
                beat_phase,
                128.0,
                accent,
            );
        }

        // Verify all 4 bands exhibit sharp derivative peaks AND clean dark valleys across 128 slots
        for b in 0..4 {
            let mut min_v = f32::MAX;
            let mut max_v = 0.0f32;
            for d in 0..AUDIOLINK_WIDTH {
                let v = bus.band_delay(b, d);
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
            assert!(
                min_v < 0.04 && max_v > 0.65,
                "Band {b} delay history must show both dark valleys (<0.04) and crisp peaks (>0.65), got min={min_v:.3}, max={max_v:.3}"
            );
        }

        // Non-GPU demos must cleanly return None without compiling any PS or touching D2D/D3D state
        for non_gpu in [
            AudioLinkDemo::StageLights,
            AudioLinkDemo::ClockworkOrbit,
            AudioLinkDemo::ReactorCore,
            AudioLinkDemo::SilkBackdrop,
            AudioLinkDemo::WmpAlchemy,
        ] {
            assert!(
                gpu.render(
                    renderer.d2d_dc(),
                    width,
                    height,
                    non_gpu,
                    &bus,
                    136.0 / 60.0
                )
                .is_none(),
                "Non-GPU variant {non_gpu:?} must return None from AudioLinkGpu::render"
            );
        }
        assert_eq!(
            gpu.ps_slots.iter().filter(|s| s.is_some()).count(),
            0,
            "Non-GPU demos must not trigger lazy PS compilation"
        );

        let gpu_demos: Vec<AudioLinkDemo> = AudioLinkDemo::ALL
            .into_iter()
            .filter(|d| d.is_gpu_shader())
            .collect();
        assert_eq!(gpu_demos.len(), 8);

        let mut frames: Vec<(AudioLinkDemo, Vec<u8>)> = Vec::with_capacity(8);

        for (idx, demo) in gpu_demos.into_iter().enumerate() {
            renderer.begin_draw(Color::rgb(0, 0, 0));
            let bmp = gpu
                .render(renderer.d2d_dc(), width, height, demo, &bus, 136.0 / 60.0)
                .expect("AudioLinkGpu::render must return a valid D2D bitmap")
                .clone();
            assert_eq!(
                gpu.ps_slots.iter().filter(|s| s.is_some()).count(),
                idx + 1,
                "Rendering {demo:?} must lazily compile only its own PS slot"
            );
            renderer.draw_d2d_bitmap(
                &bmp,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(
                renderer.total_d2d_end_draw_errors(),
                0,
                "D2D EndDraw must have zero errors after rendering {demo:?}"
            );

            if let Some(ref dir) = dump_dir {
                let _ = std::fs::create_dir_all(dir);
                let fname = match demo {
                    AudioLinkDemo::CurvedStage => "audiolink_curved_stage.png",
                    AudioLinkDemo::PulseTunnel => "audiolink_pulse_tunnel.png",
                    AudioLinkDemo::ChronoTerrain => "audiolink_chrono_terrain.png",
                    AudioLinkDemo::ColorChordMatrix => "audiolink_colorchord_matrix.png",
                    AudioLinkDemo::MinimalLines => "audiolink_minimal_lines.png",
                    AudioLinkDemo::ContourLines => "audiolink_contour_lines.png",
                    AudioLinkDemo::ConcentricRings => "audiolink_concentric_rings.png",
                    AudioLinkDemo::AmbientLights => "audiolink_ambient_lights.png",
                    AudioLinkDemo::StageLights
                    | AudioLinkDemo::ClockworkOrbit
                    | AudioLinkDemo::ReactorCore
                    | AudioLinkDemo::SilkBackdrop
                    | AudioLinkDemo::WmpAlchemy => unreachable!(),
                };
                renderer
                    .save_backbuffer_to_png(&std::path::Path::new(dir).join(fname))
                    .expect("save_backbuffer_to_png must succeed");
            }

            let (rw, rh, bgra) = renderer
                .readback_backbuffer_bgra()
                .expect("readback_backbuffer_bgra must succeed");
            assert_eq!((rw, rh), (width, height));

            let mut sum_luma = 0.0f64;
            let mut min_luma = 255u8;
            let mut max_luma = 0u8;
            let mut bright_px = 0usize;
            for px in bgra.chunks_exact(4) {
                let b = px[0] as u32;
                let g = px[1] as u32;
                let r = px[2] as u32;
                let luma = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
                sum_luma += luma as f64;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                if luma >= 40 {
                    bright_px += 1;
                }
            }
            let total_px = (width * height) as usize;
            let mean_luma = sum_luma / (total_px as f64);
            // Minimalist 1px line demos are intentionally restrained dark studio compositions
            let (min_mean, min_bright_div) = match demo {
                AudioLinkDemo::MinimalLines
                | AudioLinkDemo::ContourLines
                | AudioLinkDemo::ConcentricRings => (8.0, 55),
                _ => (12.0, 15),
            };
            assert!(
                mean_luma > min_mean && bright_px > total_px / min_bright_div,
                "{demo:?} rendered too dark or empty (mean_luma={mean_luma:.1}, bright_px={bright_px}/{total_px})"
            );
            assert!(
                max_luma.saturating_sub(min_luma) >= 80,
                "{demo:?} lacked dynamic range (min={min_luma}, max={max_luma})"
            );

            frames.push((demo, bgra));
        }

        // Verify all 8 GPU demos render visually distinct frames from each other
        let total_px = (width * height) as usize;
        for i in 0..frames.len() {
            for j in (i + 1)..frames.len() {
                let (da, ref fa) = frames[i];
                let (db, ref fb) = frames[j];
                let diff_px = fa
                    .chunks_exact(4)
                    .zip(fb.chunks_exact(4))
                    .filter(|(a, b)| {
                        (a[0] as i32 - b[0] as i32).abs()
                            + (a[1] as i32 - b[1] as i32).abs()
                            + (a[2] as i32 - b[2] as i32).abs()
                            > 20
                    })
                    .count();
                // Two sparse hairline demos on obsidian background differ along their distinct strokes
                let min_diff = if matches!(
                    da,
                    AudioLinkDemo::MinimalLines
                        | AudioLinkDemo::ContourLines
                        | AudioLinkDemo::ConcentricRings
                ) && matches!(
                    db,
                    AudioLinkDemo::MinimalLines
                        | AudioLinkDemo::ContourLines
                        | AudioLinkDemo::ConcentricRings
                ) {
                    total_px / 18
                } else {
                    total_px / 6
                };
                assert!(
                    diff_px > min_diff,
                    "{da:?} and {db:?} must render distinct scenes, got {diff_px}/{total_px} differing pixels"
                );
            }
        }

        // Verify live GPU _AudioTexture responsiveness (active bus vs silent bus produces visible diff)
        let silent_bus = AudioLinkBus::new();
        for &(demo_idx, min_changed_div) in
            &[(0usize, 8usize), (1usize, 8usize), (4usize, 35usize), (7usize, 8usize)]
        {
            let demo = frames[demo_idx].0;
            renderer.begin_draw(Color::rgb(0, 0, 0));
            let bmp_silent = gpu
                .render(
                    renderer.d2d_dc(),
                    width,
                    height,
                    demo,
                    &silent_bus,
                    136.0 / 60.0,
                )
                .expect("render silent bus must succeed")
                .clone();
            renderer.draw_d2d_bitmap(
                &bmp_silent,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            let (_, _, silent_bgra) = renderer.readback_backbuffer_bgra().unwrap();
            let audio_diff_px = frames[demo_idx]
                .1
                .chunks_exact(4)
                .zip(silent_bgra.chunks_exact(4))
                .filter(|(a, b)| {
                    (a[0] as i32 - b[0] as i32).abs()
                        + (a[1] as i32 - b[1] as i32).abs()
                        + (a[2] as i32 - b[2] as i32).abs()
                        > 18
                })
                .count();
            assert!(
                audio_diff_px > total_px / min_changed_div,
                "Active AudioLink bus must visibly drive {demo:?} (changed={audio_diff_px}/{total_px})"
            );
        }

        // Exercise release_surfaces + lazy re-allocation seamlessly
        gpu.release_surfaces();
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp_re = gpu
            .render(
                renderer.d2d_dc(),
                width,
                height,
                AudioLinkDemo::AmbientLights,
                &bus,
                137.0 / 60.0,
            )
            .expect("render after release_surfaces must lazily recreate surface")
            .clone();
        renderer.draw_d2d_bitmap(
            &bmp_re,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn curved_stage_renders_all_four_backgrounds_and_measures_lazy_cache_timings() {
        let width: u32 = 1280;
        let height: u32 = 720;
        let dump_dir = std::env::var("AM_LIGHT_CURVED_STAGE_PREVIEW_DIR")
            .ok()
            .or_else(|| std::env::var("AM_LIGHT_AUDIOLINK_PREVIEW_DIR").ok());
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new 1280x720 host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");

        // Build realistic rhythmic AudioLink bus state (136 frames @ 60 Hz, 128 BPM)
        let accent = Color::rgb(250, 45, 72);
        let mut bus = AudioLinkBus::new();
        for frame_idx in 0..136 {
            let (spec_l, spec_r, wave_l, wave_r, beat_pulse, beat_phase) =
                synth_music_frame(frame_idx);
            bus.step(
                1.0 / 60.0,
                true,
                &spec_l,
                &spec_r,
                &wave_l,
                &wave_r,
                beat_pulse,
                beat_phase,
                128.0,
                accent,
            );
        }

        // 1. Measure initial AudioLinkGpu::new() (lazy: 0 PS compiled) + first CurvedStage render
        let t_new_cold = Instant::now();
        let mut gpu = AudioLinkGpu::new(&d3d, renderer.d2d_dc())
            .expect("AudioLinkGpu::new must succeed");
        let new_cold_ms = t_new_cold.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(gpu.ps_slots.iter().filter(|s| s.is_some()).count(), 0);

        renderer.begin_draw(Color::rgb(0, 0, 0));
        let t_render_cold = Instant::now();
        let bmp0 = gpu
            .render_with_stage_bg(
                renderer.d2d_dc(),
                width,
                height,
                AudioLinkDemo::CurvedStage,
                &bus,
                136.0 / 60.0,
                CurvedStageBg::ColorChordWave,
            )
            .expect("cold CurvedStage render must succeed")
            .clone();
        let render_cold_ms = t_render_cold.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(gpu.ps_slots.iter().filter(|s| s.is_some()).count(), 1);
        renderer.draw_d2d_bitmap(
            &bmp0,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        // 2. Measure warm cached AudioLinkGpu::new() + cached first CurvedStage render across 5 runs
        const WARM_RUNS: usize = 5;
        let mut warm_new_ms = [0.0f64; WARM_RUNS];
        let mut warm_first_render_ms = [0.0f64; WARM_RUNS];
        for run in 0..WARM_RUNS {
            let tn = Instant::now();
            let mut gpu_warm = AudioLinkGpu::new(&d3d, renderer.d2d_dc())
                .expect("warm cached AudioLinkGpu::new must succeed");
            warm_new_ms[run] = tn.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(gpu_warm.ps_slots.iter().filter(|s| s.is_some()).count(), 0);

            renderer.begin_draw(Color::rgb(0, 0, 0));
            let tr = Instant::now();
            let bmp_w = gpu_warm
                .render_with_stage_bg(
                    renderer.d2d_dc(),
                    width,
                    height,
                    AudioLinkDemo::CurvedStage,
                    &bus,
                    136.0 / 60.0,
                    CurvedStageBg::ColorChordWave,
                )
                .expect("warm cached CurvedStage render must succeed")
                .clone();
            warm_first_render_ms[run] = tr.elapsed().as_secs_f64() * 1000.0;
            renderer.draw_d2d_bitmap(
                &bmp_w,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        }
        warm_new_ms.sort_by(|a, b| a.total_cmp(b));
        warm_first_render_ms.sort_by(|a, b| a.total_cmp(b));

        println!(
            "[viz_audiolink_gpu] lazy+cache timings: initial_new={new_cold_ms:.3} ms, first_curved_stage_render={render_cold_ms:.3} ms | warm 5-run median (min..max): new={:.3} ms ({:.3}..{:.3} ms), cached_first_render={:.3} ms ({:.3}..{:.3} ms)",
            warm_new_ms[WARM_RUNS / 2],
            warm_new_ms[0],
            warm_new_ms[WARM_RUNS - 1],
            warm_first_render_ms[WARM_RUNS / 2],
            warm_first_render_ms[0],
            warm_first_render_ms[WARM_RUNS - 1],
        );

        // 3. Render all 4 CurvedStageBg modes at 1280x720, dump PNGs if requested, and assert distinctiveness
        let bg_files: [(CurvedStageBg, &str); 4] = [
            (CurvedStageBg::ColorChordWave, "curved_stage_bg0_wave.png"),
            (CurvedStageBg::SpectrumGrid, "curved_stage_bg1_spectrum.png"),
            (CurvedStageBg::PulseMatrix, "curved_stage_bg2_matrix.png"),
            (CurvedStageBg::ContourNebula, "curved_stage_bg3_contour.png"),
        ];

        let mut bg_frames: Vec<(CurvedStageBg, Vec<u8>)> = Vec::with_capacity(4);
        for (bg, fname) in bg_files {
            renderer.begin_draw(Color::rgb(0, 0, 0));
            let bmp = gpu
                .render_with_stage_bg(
                    renderer.d2d_dc(),
                    width,
                    height,
                    AudioLinkDemo::CurvedStage,
                    &bus,
                    136.0 / 60.0,
                    bg,
                )
                .expect("CurvedStage render_with_stage_bg must succeed")
                .clone();
            renderer.draw_d2d_bitmap(
                &bmp,
                RectF::new(0.0, 0.0, width as f32, height as f32),
                0.0,
                1.0,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(
                renderer.total_d2d_end_draw_errors(),
                0,
                "D2D EndDraw must have zero errors for CurvedStage {bg:?}"
            );

            if let Some(ref dir) = dump_dir {
                let _ = std::fs::create_dir_all(dir);
                renderer
                    .save_backbuffer_to_png(&std::path::Path::new(dir).join(fname))
                    .expect("save CurvedStage PNG must succeed");
            }

            let (rw, rh, bgra) = renderer
                .readback_backbuffer_bgra()
                .expect("readback CurvedStage backbuffer must succeed");
            assert_eq!((rw, rh), (width, height));

            let mut sum_luma = 0.0f64;
            let mut min_luma = 255u8;
            let mut max_luma = 0u8;
            let mut bright_px = 0usize;
            for px in bgra.chunks_exact(4) {
                let b = px[0] as u32;
                let g = px[1] as u32;
                let r = px[2] as u32;
                let luma = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
                sum_luma += luma as f64;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                if luma >= 40 {
                    bright_px += 1;
                }
            }
            let total_px = (width * height) as usize;
            let mean_luma = sum_luma / (total_px as f64);
            assert!(
                mean_luma > 12.0 && bright_px > total_px / 15,
                "CurvedStage {bg:?} rendered too dark (mean_luma={mean_luma:.1}, bright_px={bright_px}/{total_px})"
            );
            assert!(
                max_luma.saturating_sub(min_luma) >= 120,
                "CurvedStage {bg:?} lacked dynamic range (min={min_luma}, max={max_luma})"
            );

            bg_frames.push((bg, bgra));
        }

        // Verify every pair of the 4 CurvedStageBg visual programs renders clearly distinct pixels
        let total_px = (width * height) as usize;
        for i in 0..bg_frames.len() {
            for j in (i + 1)..bg_frames.len() {
                let (ba, ref fa) = bg_frames[i];
                let (bb, ref fb) = bg_frames[j];
                let diff_px = fa
                    .chunks_exact(4)
                    .zip(fb.chunks_exact(4))
                    .filter(|(a, b)| {
                        (a[0] as i32 - b[0] as i32).abs()
                            + (a[1] as i32 - b[1] as i32).abs()
                            + (a[2] as i32 - b[2] as i32).abs()
                            > 18
                    })
                    .count();
                assert!(
                    diff_px > total_px / 12,
                    "CurvedStage {ba:?} and {bb:?} must be visually distinct across the curved LED wall & reflection (diff={diff_px}/{total_px})"
                );
            }
        }

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn minimal_lines_renders_exact_30px_rigid_bars_with_traveling_luminous_segments() {
        let width: u32 = 1280;
        let height: u32 = 720;
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new 1280x720 host");
        let d3d = renderer.d3d_device().expect("D3D11 device must be available");
        let mut gpu = AudioLinkGpu::new(&d3d, renderer.d2d_dc())
            .expect("AudioLinkGpu::new must succeed for 1280x720 MinimalLines test");

        let pixel_luma = |bgra: &[u8], x: u32, y: u32| -> u8 {
            let idx = ((y * width + x) * 4) as usize;
            let b = bgra[idx] as u32;
            let g = bgra[idx + 1] as u32;
            let r = bgra[idx + 2] as u32;
            ((r * 299 + g * 587 + b * 114) / 1000) as u8
        };

        // 1. Render resting state (silent bus) and measure exact 30px bar geometry across X
        let silent_bus = AudioLinkBus::new();
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp_rest = gpu
            .render(
                renderer.d2d_dc(),
                width,
                height,
                AudioLinkDemo::MinimalLines,
                &silent_bus,
                0.0,
            )
            .expect("MinimalLines resting render must succeed")
            .clone();
        renderer.draw_d2d_bitmap(
            &bmp_rest,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Ok(dir) = std::env::var("AM_LIGHT_AUDIOLINK_PREVIEW_DIR") {
            let _ = std::fs::create_dir_all(&dir);
            renderer
                .save_backbuffer_to_png(
                    &std::path::Path::new(&dir).join("audiolink_minimal_lines_rest_1280x720.png"),
                )
                .expect("save resting MinimalLines PNG must succeed");
        }
        let (rw, rh, rest_bgra) = renderer.readback_backbuffer_bgra().unwrap();
        assert_eq!((rw, rh), (width, height));

        // Measure contiguous bar spans along multiple columns inside [4%..96%] width
        let sample_cols: [u32; 5] = [200, 420, 640, 860, 1080];
        let mut ref_spans: Vec<(u32, u32)> = Vec::new();
        for &col_x in &sample_cols {
            let mut spans: Vec<(u32, u32)> = Vec::new();
            let mut in_bar = false;
            let mut start_y = 0u32;
            for y in 0..height {
                let lit = pixel_luma(&rest_bgra, col_x, y) >= 13;
                if lit && !in_bar {
                    in_bar = true;
                    start_y = y;
                } else if !lit && in_bar {
                    in_bar = false;
                    spans.push((start_y, y - 1));
                }
            }
            if in_bar {
                spans.push((start_y, height - 1));
            }
            assert_eq!(
                spans.len(),
                8,
                "Expected exactly 8 horizontal rails at x={col_x}, found {spans:?}"
            );
            for (bar_idx, &(y0, y1)) in spans.iter().enumerate() {
                let thickness = y1 - y0 + 1;
                assert_eq!(
                    thickness, 30,
                    "Bar {bar_idx} at x={col_x} must be exact 30px tall, got {thickness}px ({y0}..={y1})"
                );
            }
            if ref_spans.is_empty() {
                ref_spans = spans;
            } else {
                assert_eq!(
                    spans, ref_spans,
                    "Bars must be 100% rigid straight horizontal lines with zero bend across x={col_x}"
                );
            }
        }

        // 2. Render active rhythmic transient pulses and verify traveling glowing segments + ZERO deformation
        let accent = Color::rgb(250, 45, 72);
        let mut bus = AudioLinkBus::new();
        for frame_idx in 0..136 {
            let (spec_l, spec_r, wave_l, wave_r, beat_pulse, beat_phase) =
                synth_music_frame(frame_idx);
            bus.step(
                1.0 / 60.0,
                true,
                &spec_l,
                &spec_r,
                &wave_l,
                &wave_r,
                beat_pulse,
                beat_phase,
                128.0,
                accent,
            );
        }
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let bmp_act = gpu
            .render(
                renderer.d2d_dc(),
                width,
                height,
                AudioLinkDemo::MinimalLines,
                &bus,
                136.0 / 60.0,
            )
            .expect("MinimalLines active render must succeed")
            .clone();
        renderer.draw_d2d_bitmap(
            &bmp_act,
            RectF::new(0.0, 0.0, width as f32, height as f32),
            0.0,
            1.0,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let (_, _, active_bgra) = renderer.readback_backbuffer_bgra().unwrap();

        // For every bar: verify (a) bright traveling segments exist AND dark unlit rail sections remain,
        // and (b) bright bar core remains strictly bounded within the exact resting 30px [y0..=y1] span!
        for (bar_idx, &(y0, y1)) in ref_spans.iter().enumerate() {
            let y_mid = (y0 + y1) / 2;
            let mut max_center_luma = 0u8;
            let mut min_center_luma = 255u8;
            let mut brightest_x = 640u32;
            for x in 80..(width - 80) {
                let l = pixel_luma(&active_bgra, x, y_mid);
                if l > max_center_luma {
                    max_center_luma = l;
                    brightest_x = x;
                }
                min_center_luma = min_center_luma.min(l);
            }
            assert!(
                max_center_luma >= 140,
                "Bar {bar_idx} must display bright luminous pulse segments (max_luma={max_center_luma})"
            );
            assert!(
                min_center_luma <= 45,
                "Bar {bar_idx} must retain calm dark unlit rail sections between pulses (min_luma={min_center_luma})"
            );

            // At the brightest glowing segment column, verify sharp 30px top/bottom drop-off:
            // pixels inside [y0..=y1] are bright, while 2px outside [y0 - 2] and [y1 + 2] drop sharply.
            let inside_top = pixel_luma(&active_bgra, brightest_x, y0 + 1);
            let inside_bot = pixel_luma(&active_bgra, brightest_x, y1 - 1);
            let outside_top = pixel_luma(&active_bgra, brightest_x, y0.saturating_sub(2));
            let outside_bot = pixel_luma(&active_bgra, brightest_x, (y1 + 2).min(height - 1));
            assert!(
                inside_top > outside_top.saturating_add(45)
                    && inside_bot > outside_bot.saturating_add(45),
                "Bar {bar_idx} at brightest x={brightest_x} must preserve razor-sharp undeformed 30px edges \
                 (in_top={inside_top}, out_top={outside_top}, in_bot={inside_bot}, out_bot={outside_bot})"
            );
        }

        // Verify dark negative space midway between adjacent bars stays dark even during active pulses
        for pair in ref_spans.windows(2) {
            let gap_y = (pair[0].1 + pair[1].0) / 2;
            let mut max_gap_luma = 0u8;
            for x in (80..(width - 80)).step_by(8) {
                max_gap_luma = max_gap_luma.max(pixel_luma(&active_bgra, x, gap_y));
            }
            assert!(
                max_gap_luma < 45,
                "Dark negative space at y={gap_y} between bars must remain clean (max_gap_luma={max_gap_luma})"
            );
        }

        drop(gpu);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn custom_amviz_shader_pipeline_feedback_tdr_guard_and_proof_shots() {
        use crate::audio_viz::LiveVisualizerSnapshot;
        use crate::paths::ScopedTestDataDir;
        use crate::plugins::viz_plugin::{discover_viz_plugins, VizPluginDescriptor, VizUserParamSpec};
        use crate::visualizers::{VisualizerState, VizStyle};
        use crate::viz_support::{AudioPrefs, VizTrackMeta};
        use std::time::Duration;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct2D::{
            D2D1CreateFactory, ID2D1Factory1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
            D2D1_FACTORY_TYPE_SINGLE_THREADED,
        };
        use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0};
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
        };
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;

        const VALID_AMVIZ_HLSL: &str = r#"
cbuffer CustomVizFrameCB : register(b0) {
    float4 uViewport; // w, h, aspect, 1/h
    float4 uTime;     // time_sec, delta_sec, frame_index, low_power
    float4 uAudio;    // bass, low_mid, high_mid, treble
    float4 uRhythm;   // bpm, beat_phase, kiai_intensity, rms
    float4 uTheme;    // accent_r, accent_g, accent_b, is_light
};

cbuffer CustomVizParamsCB : register(b1) {
    float4 uParams[4]; // [0]=hue_shift, [1]=ring_intensity, [2]=trail_decay, [3]=ring_count
};

Texture2D<float4> _AudioTexture : register(t0);
Texture2D<float4> _CoverTex     : register(t1);
Texture2D<float4> _FeedbackTex  : register(t2);
SamplerState _LinearClamp       : register(s0);

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float3 cos_palette(float t, float shift) {
    float3 a = float3(0.46, 0.44, 0.56);
    float3 b = float3(0.50, 0.48, 0.44);
    float3 c = float3(1.0, 1.0, 1.0);
    float3 d = float3(0.02, 0.28, 0.62) + float3(shift * 0.48, shift * 0.14, -shift * 0.36);
    return saturate(a + b * cos(6.2831853 * (c * t + d)));
}

float4 PSMain(PSIn i) : SV_Target {
    float2 uv = i.uv;
    float aspect = max(uViewport.z, 0.25);
    float2 p = (uv - 0.5) * float2(aspect, 1.0);
    float r = length(p);
    float ang = atan2(p.y, p.x);

    float hue_shift = uParams[0].x;
    float ring_intensity = max(uParams[0].y, 0.2);
    float trail_decay = clamp(uParams[0].z, 0.0, 0.90);
    float ring_count = clamp(uParams[0].w, 2.0, 18.0);
    float spin = uParams[1].x;

    // Sample 128-bin DFT row (y = 4) and 4-band delay rows (y = 0..3) from _AudioTexture (t0)
    float bin_f = abs(ang) / 3.14159265 * 116.0;
    int bin_i = clamp((int)bin_f, 0, 127);
    float dft = _AudioTexture.Load(int3(bin_i, 4, 0)).g;

    int delay_i = clamp((int)(saturate(r * 1.15) * 110.0), 0, 127);
    float bass_d = _AudioTexture.Load(int3(delay_i, 0, 0)).r;
    float mid_d  = _AudioTexture.Load(int3(delay_i, 1, 0)).r;
    float high_d = _AudioTexture.Load(int3(delay_i, 3, 0)).r;

    float beat_kick = exp(-uRhythm.y * 5.5) * (0.45 + 0.55 * uAudio.x);
    float t = uTime.x * (0.35 + spin * 0.85);

    // Concentric resonant rings modulated by AudioLink delay + user_params
    float wave_r = r + dft * 0.065 + 0.025 * sin(ang * 4.0 + t * 1.4);
    float ring_phase = frac(wave_r * ring_count - t * 0.9);
    float ring = exp(-pow((ring_phase - 0.5) * 9.5, 2.0));
    float env = exp(-r * 1.85) * (0.55 + 1.15 * bass_d + 0.85 * mid_d + beat_kick);

    // Core halo + radial spectrum crown
    float core = exp(-r * 4.8) * (0.9 + 0.9 * uRhythm.w + beat_kick);
    float crown_r = 0.22 + dft * 0.14 + uAudio.x * 0.04;
    float crown = exp(-pow((r - crown_r) * 34.0, 2.0)) * (0.65 + 1.25 * dft);
    float petal = 0.5 + 0.5 * cos(ang * 6.0 - t * 1.7 + r * 5.0);
    float sheen = exp(-r * 1.35) * petal * (0.20 + 0.65 * high_d + 0.35 * uAudio.z);

    // Horizontal ambient nebula wash so the entire 1280x720 frame reads richly
    float3 bg_a = cos_palette(0.08 + uv.x * 0.25 + r * 0.3, hue_shift) * 0.22;
    float3 bg_b = float3(0.03, 0.04, 0.08);
    float3 col = lerp(bg_b, bg_a, saturate(0.85 - r * 0.55));

    float3 ring_col = cos_palette(r * 1.15 + 0.18 * sin(t + ang), hue_shift);
    float3 crown_col = cos_palette(0.55 + dft * 0.35, hue_shift);
    col += ring_col * ring * env * ring_intensity * 1.05;
    col += crown_col * crown * (0.85 + 0.6 * uAudio.y);
    col += cos_palette(0.32 + r * 0.6, hue_shift) * core * 0.95;
    col += cos_palette(0.76 + petal * 0.2, hue_shift) * sheen * 0.55;

    // Gentle optional cover tint contribution (t1 is safely 1x1 black when absent)
    float3 cover = _CoverTex.Sample(_LinearClamp, uv).rgb;
    col += cover * 0.08;

    // Subtle zoomed ping-pong feedback trail from t2
    float2 fb_uv = (uv - 0.5) * 0.986 + 0.5;
    float3 prev = _FeedbackTex.Sample(_LinearClamp, fb_uv).rgb;
    float3 mixed = lerp(col, max(col, prev * 0.96), trail_decay);

    // Subtle vignette
    float vig = saturate(1.15 - r * 0.52);
    return float4(saturate(mixed * vig), 1.0);
}
"#;

        const BROKEN_AMVIZ_HLSL: &str = r#"
float4 PSMain(float4 pos : SV_Position, float2 uv : TEXCOORD0) : SV_Target {
    float3 c = float3(uv.x, uv.y, ;
    return float4(c, 1.0);
}
"#;

        let sandbox = ScopedTestDataDir::temp_unique("amviz_gpu_proof");
        let plugins_dir = sandbox.root().join("plugins");
        let plugin_dir = plugins_dir.join("com.example.prism-rings");
        let guard_dir = sandbox.root().join("guard_direct");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let shader_path = plugin_dir.join("prism.hlsl");
        std::fs::write(&shader_path, VALID_AMVIZ_HLSL).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.prism-rings",
                "name": "棱镜声环",
                "version": "1.0.0",
                "author": "AM-Light",
                "description": "AudioLink .amviz shader with RGBA16F feedback",
                "kind": "visualizer",
                "capabilities": ["visualizer"],
                "entry": "prism.hlsl",
                "visualizer": {
                    "entry_point": "PSMain",
                    "uses_feedback": true,
                    "uses_cover": true,
                    "user_params": [
                        { "id": "hue_shift", "label": "色相偏移", "min": 0.0, "max": 1.0, "default": 0.0, "step": 0.01 },
                        { "id": "ring_intensity", "label": "光环强度", "min": 0.2, "max": 2.0, "default": 1.15, "step": 0.05 },
                        { "id": "trail_decay", "label": "余晖拖尾", "min": 0.0, "max": 0.88, "default": 0.62, "step": 0.02 },
                        { "id": "ring_count", "label": "环带密度", "min": 3.0, "max": 16.0, "default": 8.0, "step": 1.0 },
                        { "id": "spin", "label": "旋转速率", "min": 0.0, "max": 2.0, "default": 0.8, "step": 0.05 }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        let desc = VizPluginDescriptor {
            id: "com.example.prism-rings".to_string(),
            name: "棱镜声环".to_string(),
            version: "1.0.0".to_string(),
            author: "AM-Light".to_string(),
            description: String::new(),
            dir: plugin_dir.clone(),
            shader_path: shader_path.clone(),
            entry_point: "PSMain".to_string(),
            uses_feedback: true,
            uses_cover: true,
            user_params: vec![
                VizUserParamSpec::sanitized(0, "hue_shift".into(), "色相偏移".into(), 0.0, 1.0, 0.0, 0.01),
                VizUserParamSpec::sanitized(1, "ring_intensity".into(), "光环强度".into(), 0.2, 2.0, 1.15, 0.05),
                VizUserParamSpec::sanitized(2, "trail_decay".into(), "余晖拖尾".into(), 0.0, 0.88, 0.62, 0.02),
                VizUserParamSpec::sanitized(3, "ring_count".into(), "环带密度".into(), 3.0, 16.0, 8.0, 1.0),
                VizUserParamSpec::sanitized(4, "spin".into(), "旋转速率".into(), 0.0, 2.0, 0.8, 0.05),
            ],
        };

        // 1. Verify Sm40 sync compile path succeeds directly.
        let sm40_bc = AudioLinkGpu::compile_custom_shader_sync(
            &desc.id,
            &desc.entry_point,
            VALID_AMVIZ_HLSL,
            ShaderProfile::Sm40,
        )
        .expect("Sm40 ps_4_0 compilation of custom .amviz shader must succeed");
        assert!(sm40_bc.len() > 64);

        // 2. Build energetic AudioLinkBus state.
        let mut bus = AudioLinkBus::new();
        let accent = Color::rgb(64, 188, 255);
        for frame_idx in 0..96 {
            let (sl, sr, wl, wr, bp, bph) = synth_music_frame(frame_idx);
            bus.step(1.0 / 60.0, true, &sl, &sr, &wl, &wr, bp, bph, 128.0, accent);
        }

        // 3. Verify Sm40 execution on a real WARP FL 10_0 device.
        unsafe {
            let mut dev10_opt: Option<ID3D11Device> = None;
            let levels = [D3D_FEATURE_LEVEL_10_0];
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev10_opt),
                None,
                None,
            )
            .expect("WARP FL 10_0 device");
            let dev10 = dev10_opt.unwrap();
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let dxgi: IDXGIDevice = dev10.cast().unwrap();
            let d2d_dev = factory.CreateDevice(&dxgi).unwrap();
            let dc10 = d2d_dev
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .unwrap();
            let mut gpu10 = AudioLinkGpu::new(&dev10, &dc10).expect("AudioLinkGpu FL 10_0");
            assert!(!gpu10.has_custom_resources(), "custom resources must be lazy");
            let params10 = [0.0, 1.2, 0.5, 8.0, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            let outcome10 = gpu10.render_custom_shader(
                &dc10,
                320,
                180,
                &desc,
                VALID_AMVIZ_HLSL,
                &bus,
                1.0,
                1.0 / 60.0,
                128.0,
                0.08,
                0.7,
                &params10,
                None,
                None,
                true,
            );
            assert!(
                matches!(outcome10, CustomVizRenderOutcome::Ready(_)),
                "FL 10_0 WARP device must render precompiled Sm40 .amviz shader cleanly"
            );
            assert_eq!(gpu10.custom_active_profile(), Some(ShaderProfile::Sm40));
            gpu10.release_custom_resources();
            assert!(!gpu10.has_custom_resources());
        }

        // 4. Direct D3D11 + D2D offscreen test: async compile, b1 diff, t2 feedback, 3-frame TDR guard, syntax error.
        let width = 1280u32;
        let height = 720u32;
        let hwnd = create_hidden_test_window(width as i32, height as i32);
        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new 1280x720");
        let d3d = renderer.d3d_device().expect("D3D11 device");
        let mut gpu = AudioLinkGpu::new(&d3d, renderer.d2d_dc()).expect("AudioLinkGpu::new");
        assert!(!gpu.has_custom_resources());

        let render_wait_ready = |gpu: &mut AudioLinkGpu,
                                     renderer: &mut D2DRenderer,
                                     d: &VizPluginDescriptor,
                                     src: &str,
                                     params: &[f32; 16],
                                     t: f32,
                                     gdir: &Path|
         -> Vec<u8> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                renderer.begin_draw(Color::rgb(0, 0, 0));
                let dc = renderer.d2d_dc().clone();
                let bmp_opt = match gpu.render_custom_shader(
                    &dc,
                    width,
                    height,
                    d,
                    src,
                    &bus,
                    t,
                    1.0 / 60.0,
                    128.0,
                    0.05,
                    0.8,
                    params,
                    None,
                    Some(gdir),
                    false,
                ) {
                    CustomVizRenderOutcome::Ready(bmp) => Some(bmp.clone()),
                    CustomVizRenderOutcome::Compiling => {
                        renderer.end_draw_and_present(false);
                        assert!(Instant::now() < deadline, "timed out waiting for async .amviz compile");
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    CustomVizRenderOutcome::Error(e) => panic!("unexpected compile error: {e}"),
                    CustomVizRenderOutcome::Quarantined(q) => panic!("unexpected quarantine: {q}"),
                    CustomVizRenderOutcome::Unavailable => panic!("unexpected Unavailable"),
                };
                if let Some(bmp) = bmp_opt {
                    renderer.draw_d2d_bitmap(
                        &bmp,
                        RectF::new(0.0, 0.0, width as f32, height as f32),
                        0.0,
                        1.0,
                    );
                }
                renderer.end_draw_and_present(false);
                assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
                let (_, _, bgra) = renderer.readback_backbuffer_bgra().expect("readback");
                return bgra;
            }
        };

        let lock_file = guard_dir.join("viz_guard.lock");
        let params_a = [0.0, 1.15, 0.62, 8.0, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let params_b = [1.0, 1.75, 0.62, 12.0, 1.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

        // Frame 1: lock exists.
        let frame1 = render_wait_ready(&mut gpu, &mut renderer, &desc, VALID_AMVIZ_HLSL, &params_a, 1.2, &guard_dir);
        assert!(lock_file.is_file(), "viz_guard.lock must remain after 1 stable rendered frame");
        let (fb_w, fb_h, _) = gpu.custom_feedback_info().expect("feedback allocated");
        assert!(fb_w <= 1280 && fb_h <= 720, "feedback capped to 1280x720");

        // Frame 2 (same params): lock still exists; feedback trails modify pixels vs frame 1.
        let frame2 = render_wait_ready(&mut gpu, &mut renderer, &desc, VALID_AMVIZ_HLSL, &params_a, 1.25, &guard_dir);
        assert!(lock_file.is_file(), "viz_guard.lock must remain after 2 stable rendered frames");

        // Frame 3 (params_b, user_params[0] = 1.0): lock removed on 3rd stable frame!
        let frame3 = render_wait_ready(&mut gpu, &mut renderer, &desc, VALID_AMVIZ_HLSL, &params_b, 1.25, &guard_dir);
        assert!(!lock_file.exists(), "viz_guard.lock must be removed after 3 stable rendered frames");

        let count_lit = |buf: &[u8]| -> usize {
            buf.chunks_exact(4)
                .filter(|px| px[0] > 28 || px[1] > 28 || px[2] > 28)
                .count()
        };
        let total_px = (width * height) as usize;
        assert!(count_lit(&frame1) > total_px / 6, "frame A must be vibrantly non-black");
        assert!(count_lit(&frame3) > total_px / 6, "frame B must be vibrantly non-black");

        let diff_px = frame2
            .chunks_exact(4)
            .zip(frame3.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 36
            })
            .count();
        assert!(
            diff_px > total_px / 8,
            "changing user_params[0] from 0.0 to 1.0 must visibly change rendered pixels (diff_px={diff_px})"
        );

        // Syntax-error HLSL must return real D3DCompile error message and never panic.
        let err_deadline = Instant::now() + Duration::from_secs(10);
        let compile_err = loop {
            let dc = renderer.d2d_dc().clone();
            match gpu.render_custom_shader(
                &dc,
                width,
                height,
                &desc,
                BROKEN_AMVIZ_HLSL,
                &bus,
                1.3,
                1.0 / 60.0,
                128.0,
                0.1,
                0.2,
                &params_a,
                None,
                Some(&guard_dir),
                false,
            ) {
                CustomVizRenderOutcome::Error(msg) => break msg,
                CustomVizRenderOutcome::Compiling => {
                    assert!(Instant::now() < err_deadline, "timed out waiting for compile error");
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => panic!("expected compile Error for broken HLSL"),
            }
        };
        let err_lower = compile_err.to_ascii_lowercase();
        assert!(
            err_lower.contains("x3000") || err_lower.contains("syntax"),
            "expected real D3DCompile syntax error, got: {compile_err}"
        );
        gpu.release_custom_resources();
        assert!(!gpu.has_custom_resources());
        drop(gpu);

        // 5. Full VisualizerState UI flow + 3 real 1280x720 proof screenshots.
        let proof_dir: Option<PathBuf> = std::env::var_os("AM_LIGHT_P3_PROOF_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let coord = PathBuf::from(
                    r"C:\Users\h2358\.gemini\antigravity\brain\bae21918-c6af-49a1-a22c-dedf9fee6749",
                );
                coord.is_dir().then(|| coord.join("proof_shots").join("phase3"))
            });
        if let Some(ref pd) = proof_dir {
            std::fs::create_dir_all(pd).unwrap();
        }

        let mut viz = VisualizerState::default();
        viz.set_custom_viz_plugins_dir(Some(plugins_dir.clone()));
        viz.set_custom_viz_guard_dir(Some(sandbox.root().join("guard_ui")));
        assert_eq!(discover_viz_plugins(&plugins_dir).len(), 1);
        assert!(viz.select_custom_viz_plugin("com.example.prism-rings"));
        assert_eq!(viz.style, VizStyle::AudioLink);
        assert_eq!(viz.active_custom_viz_plugin_id(), Some("com.example.prism-rings"));

        let area = RectF::new(0.0, 0.0, width as f32, height as f32);
        viz.set_immersive_viewport(area, 1.0);
        let prefs = AudioPrefs::default();
        let track = VizTrackMeta {
            active: true,
            title: "Prism Resonance".to_string(),
            artist: "AM-Light Studio".to_string(),
            status: "Playing".to_string(),
            ..Default::default()
        };
        let mut snap = LiveVisualizerSnapshot {
            active_signal: true,
            estimated_bpm: 128.0,
            sample_rate: 48_000,
            bit_depth: 24,
            channels: 2,
            nyquist_hz: 24_000.0,
            ..Default::default()
        };
        let feed_snap = |snap: &mut LiveVisualizerSnapshot, viz: &mut VisualizerState, start: usize, count: usize| {
            for k in start..(start + count) {
                let (sl, sr, wl, wr, bp, bph) = synth_music_frame(k);
                snap.spectrum_64 = sl;
                snap.spectrum_l_64 = sl;
                snap.spectrum_r_64 = sr;
                snap.wave_l = wl;
                snap.wave_r = wr;
                snap.bass_energy = sl[0..12].iter().copied().sum::<f32>() / 12.0;
                snap.mid_energy = sl[16..38].iter().copied().sum::<f32>() / 22.0;
                snap.high_energy = sl[44..64].iter().copied().sum::<f32>() / 20.0;
                snap.beat_pulse = bp;
                snap.beat_phase = bph;
                snap.chorus_active = k > 60;
                snap.chorus_intensity = if k > 60 { 0.85 } else { 0.2 };
                snap.audio_seq += 1;
                viz.step_active(snap, 1.0 / 60.0, false);
            }
        };
        let draw_viz_frame = |renderer: &mut D2DRenderer, viz: &mut VisualizerState, snap: &LiveVisualizerSnapshot| {
            renderer.begin_draw(Color::rgb(0, 0, 0));
            viz.draw(
                renderer,
                area,
                snap,
                &track,
                None,
                None,
                &prefs,
                &[],
                None,
                60.0,
                true,
                "60",
                false,
                (1120.0, 224.0),
                false,
                false,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        };

        // Ensure shader A is active and finish compiling + settle reveal & feedback trails.
        feed_snap(&mut snap, &mut viz, 0, 64);
        viz.set_custom_viz_param("com.example.prism-rings", 0, 0.0);
        viz.set_custom_viz_param("com.example.prism-rings", 1, 1.25);
        viz.set_custom_viz_param("com.example.prism-rings", 2, 0.62);
        viz.set_custom_viz_param("com.example.prism-rings", 3, 8.0);
        viz.set_custom_viz_param("com.example.prism-rings", 4, 0.85);
        let ui_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            draw_viz_frame(&mut renderer, &mut viz, &snap);
            if !viz.is_shader_compiling() {
                break;
            }
            assert!(Instant::now() < ui_deadline, "timed out waiting for UI .amviz compile");
            std::thread::sleep(Duration::from_millis(12));
        }
        assert!(viz.has_active_custom_viz_watcher(), "hot-reload watcher must be active");
        for step_i in 0..18 {
            feed_snap(&mut snap, &mut viz, 64 + step_i, 1);
            draw_viz_frame(&mut renderer, &mut viz, &snap);
        }
        let (_, _, shot_a_bgra) = renderer.readback_backbuffer_bgra().expect("readback shot A");
        if let Some(ref pd) = proof_dir {
            renderer
                .save_backbuffer_to_png(&pd.join("p3_amviz_shader_a_1280x720.png"))
                .expect("save shot A");
        }

        // Shader B: shift hue to 0.92, boost ring intensity & density, advance chorus audio.
        viz.set_custom_viz_param("com.example.prism-rings", 0, 0.92);
        viz.set_custom_viz_param("com.example.prism-rings", 1, 1.85);
        viz.set_custom_viz_param("com.example.prism-rings", 2, 0.72);
        viz.set_custom_viz_param("com.example.prism-rings", 3, 13.0);
        viz.set_custom_viz_param("com.example.prism-rings", 4, 1.45);
        for step_i in 0..18 {
            feed_snap(&mut snap, &mut viz, 82 + step_i, 1);
            draw_viz_frame(&mut renderer, &mut viz, &snap);
        }
        let (_, _, shot_b_bgra) = renderer.readback_backbuffer_bgra().expect("readback shot B");
        let ui_diff = shot_a_bgra
            .chunks_exact(4)
            .zip(shot_b_bgra.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 32
            })
            .count();
        assert!(ui_diff > total_px / 10, "UI shot A vs B must visibly differ (ui_diff={ui_diff})");
        if let Some(ref pd) = proof_dir {
            renderer
                .save_backbuffer_to_png(&pd.join("p3_amviz_shader_b_1280x720.png"))
                .expect("save shot B");
        }

        // Hot-reload broken HLSL -> live watcher detects edit and shows corner error overlay!
        std::fs::write(&shader_path, BROKEN_AMVIZ_HLSL).unwrap();
        let hr_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < hr_deadline {
            draw_viz_frame(&mut renderer, &mut viz, &snap);
            if viz.custom_viz_last_error().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let overlay_err = viz
            .custom_viz_last_error()
            .expect("live hot-reload must surface corner compile error overlay")
            .to_ascii_lowercase();
        assert!(overlay_err.contains("x3000") || overlay_err.contains("syntax"));
        draw_viz_frame(&mut renderer, &mut viz, &snap);
        if let Some(ref pd) = proof_dir {
            renderer
                .save_backbuffer_to_png(&pd.join("p3_amviz_error_overlay_1280x720.png"))
                .expect("save error overlay shot");
        }

        // Leaving custom shader stops watcher and releases GPU resources.
        viz.clear_custom_viz_plugin();
        assert!(!viz.has_active_custom_viz_watcher());
        assert!(!viz.has_allocated_custom_viz_gpu());

        #[cfg(feature = "full-app")]
        {
            use crate::plugins::{safe_mode_policy, set_safe_mode_policy, SafeModePolicy, SafeModeReason};
            let prev = safe_mode_policy();
            set_safe_mode_policy(SafeModePolicy::active_with(SafeModeReason::CliFlag));
            viz.refresh_custom_viz_plugins();
            assert!(viz.custom_viz_plugins().is_empty(), "Safe Mode must hide .amviz plugins");
            assert!(!viz.select_custom_viz_plugin("com.example.prism-rings"));
            set_safe_mode_policy(prev);
        }

        drop(viz);
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
