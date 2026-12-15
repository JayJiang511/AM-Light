#![cfg(target_os = "windows")]

use crate::audio_viz::{AudioOutputDevice, LiveVisualizerSnapshot, StreamAudioSpecs};
use crate::d2d_renderer::{D2DRenderer, GlassBtnVariant, GpuShaderDrawOutcome, TextAlign};
use crate::plugins::viz_plugin::{
    discover_viz_plugins, VizHotReloadWatcher, VizPluginDescriptor, MAX_VIZ_USER_PARAMS,
};
use crate::theme::{Color, RectF, Theme};
use crate::viz_audiolink_gpu::{
    AudioLinkBus, AudioLinkDemo, AudioLinkGpu, CurvedStageBg, CustomVizRenderOutcome,
};
use crate::viz_shader_cache::{ShaderCacheStatus, ShaderProfile};
use crate::viz_shaders_gpu::{
    palette_from_accent, CloudyBackdropPreset, OsuLazerParams, VizBackdropParams,
};
use crate::viz_support::{AudioPrefs, VizTrackMeta};
use crate::viz_wmp::{WmpAlchemyEngine, WmpAlchemyPreset};
use std::collections::HashMap;
use std::f32::consts::{FRAC_1_SQRT_2, PI, TAU};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;

const SLOT_SOUNDSTAGE: usize = 0;
const SLOT_WMP_ALCHEMY: usize = 2;
const SLOT_SF_LISSAJOUS: usize = 4;
const SLOT_SF_PAN_WATERFALL: usize = 5;

const SOUNDSTAGE_SURF_W: usize = 640;
const SOUNDSTAGE_SURF_H: usize = 384;

const SF_LISSAJOUS_W: usize = 360;
const SF_LISSAJOUS_H: usize = 360;

const SF_PAN_WF_W: usize = 160;
const SF_PAN_WF_H: usize = 112;

/// Maps stereo `(L, R)` samples into an upper-semicircle vector goniometer coordinate `(nx, ny)`
/// with `ny >= 0.0` and `nx^2 + ny^2 <= 1.0`, folding negative mid across the origin while
/// preserving stereo panning polarity (`nx < 0` Left, `nx > 0` Right).
#[inline]
pub fn map_lr_to_semicircle(l: f32, r: f32, gain: f32) -> (f32, f32) {
    let mut s = (r - l) * FRAC_1_SQRT_2 * gain;
    let mut m = (l + r) * FRAC_1_SQRT_2 * gain;
    if m < 0.0 {
        m = -m;
        s = -s;
    }
    let rad = (s * s + m * m).sqrt();
    if rad <= 1e-6 {
        return (0.0, 0.0);
    }
    let comp = rad.tanh().min(0.96);
    let scale = comp / rad;
    (s * scale, (m * scale).max(0.0))
}

/// Maps stereo `(L, R)` samples into an unfolded 360-degree M/S Lissajous coordinate `(sx, sy)`
/// with `sx^2 + sy^2 <= 0.95^2`, preserving negative mid in the lower quadrants so out-of-phase
/// energy is directly readable without semicircle folding.
#[inline]
pub fn map_lr_to_full_lissajous(l: f32, r: f32, gain: f32) -> (f32, f32) {
    let sx = (r - l) * FRAC_1_SQRT_2 * gain;
    let sy = (l + r) * FRAC_1_SQRT_2 * gain;
    let rad = (sx * sx + sy * sy).sqrt();
    if rad <= 1e-6 {
        return (0.0, 0.0);
    }
    let comp = rad.tanh().min(0.95);
    let scale = comp / rad;
    (sx * scale, sy * scale)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum VizStyle {
    AudioInspector,
    SoundfieldLab,
    OsuCircle,
    AudioLink,
}

impl VizStyle {
    pub const ALL: [VizStyle; 4] = [
        VizStyle::AudioInspector,
        VizStyle::SoundfieldLab,
        VizStyle::OsuCircle,
        VizStyle::AudioLink,
    ];

    pub const fn is_instrument(self) -> bool {
        matches!(self, VizStyle::AudioInspector | VizStyle::SoundfieldLab)
    }

    pub fn label(self) -> &'static str {
        match self {
            VizStyle::AudioInspector => "音质鉴真",
            VizStyle::SoundfieldLab => "全景声场",
            VizStyle::OsuCircle => "律动圆环",
            VizStyle::AudioLink => "AudioLink",
        }
    }
}

impl<'de> serde::Deserialize<'de> for VizStyle {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "AudioInspector" | "CloudyAnalysis" | "WmpBarsWaves" | "WinXpRetro" => {
                VizStyle::AudioInspector
            }
            "SoundfieldLab" => VizStyle::SoundfieldLab,
            "OsuCircle" => VizStyle::OsuCircle,
            "AudioLink"
            | "ChernobylRods"
            | "FoliaPendolo"
            | "FoliaLumiere"
            | "WmpAlchemy"
            | "CloudyBackdrop"
            | "SilkAurora" => VizStyle::AudioLink,
            _ => VizStyle::AudioInspector,
        })
    }
}

#[derive(Clone, Debug)]
pub enum VizHitAction {
    SelectStyle(VizStyle),
    InspectorReset,
    InspectorTogglePause,
    InspectorToggleAutoReset,
    SwitchQualityTier(i64, bool, i64), // (streaming_quality, lossless_enabled, atmos_setting)
    CycleOutputDevice,
    CycleWmpAlchemyPreset,
    CycleCloudyBackdropPreset,
    CycleAudioLinkDemo,
    SelectAudioLinkDemo(AudioLinkDemo),
    CycleCurvedStageBg,
    ToggleReactorSubStyle,
    ToggleSoundstageColorMode,
    ToggleKiaiDetectorMode,
    ToggleKiaiSensitivity,
    ToggleOsuTriAudioLink,
}

#[derive(Clone, Debug)]
pub struct VizHitZone {
    pub rect: RectF,
    pub action: VizHitAction,
    /// True for full-stage backdrop click zones (e.g. AudioLink click-to-cycle) that must not
    /// claim `WM_NCHITTEST` `HTCLIENT` or show `IDC_HAND` across the top window drag bar.
    pub is_stage_backdrop: bool,
}

impl VizHitZone {
    #[inline]
    pub fn control(rect: RectF, action: VizHitAction) -> Self {
        Self {
            rect,
            action,
            is_stage_backdrop: false,
        }
    }

    #[inline]
    pub fn stage_backdrop(rect: RectF, action: VizHitAction) -> Self {
        Self {
            rect,
            action,
            is_stage_backdrop: true,
        }
    }
}

#[derive(Clone, Copy)]
struct StageSpark {
    active: bool,
    nx: f32,
    ny: f32,
    vx: f32,
    vy: f32,
    age: f32,
    life: f32,
    size: f32,
    color_idx: u8,
}

impl StageSpark {
    const INACTIVE: Self = Self {
        active: false,
        nx: 0.0,
        ny: 0.0,
        vx: 0.0,
        vy: 0.0,
        age: 0.0,
        life: 1.0,
        size: 1.5,
        color_idx: 4,
    };
}

const OSU_STAGE_BURST_POOL: usize = 120;

const OSU_BURST_PALETTE: [Color; 5] = [
    Color::rgb(255, 102, 170), // osu! pink #FF66AA
    Color::rgb(74, 232, 255),  // cyan #4AE8FF
    Color::rgb(255, 213, 90),  // gold #FFD55A
    Color::rgb(181, 123, 255), // violet #B57BFF
    Color::rgb(255, 255, 255), // pure white
];

#[derive(Clone, Copy)]
struct OsuStageBurstParticle {
    active: bool,
    nx: f32,
    ny: f32,
    vx: f32,
    vy: f32,
    rot: f32,
    vrot: f32,
    age: f32,
    life: f32,
    size: f32,
    shape: u8, // 0 = equilateral triangle, 1 = 4-pt star/diamond, 2 = velocity-aligned spark streak
    filled: bool,
    color_idx: u8,
}

impl OsuStageBurstParticle {
    const INACTIVE: Self = Self {
        active: false,
        nx: 0.0,
        ny: 0.0,
        vx: 0.0,
        vy: 0.0,
        rot: 0.0,
        vrot: 0.0,
        age: 0.0,
        life: 1.0,
        size: 8.0,
        shape: 0,
        filled: false,
        color_idx: 0,
    };
}

/// Spawns one-shot background HLSL -> DXBC prewarm for all visualizer shaders
/// (`VizShadersGpu` + `AudioLinkGpu`). Guarded by a process-wide atomic and skipped
/// automatically in `AM_LIGHT_TEST_SANDBOX=1`.
pub fn prewarm_all_viz_shaders_async() {
    let mut jobs = crate::viz_shaders_gpu::prewarm_jobs();
    jobs.extend(crate::viz_audiolink_gpu::prewarm_jobs());
    crate::viz_shader_cache::spawn_background_prewarm(jobs);
}

#[derive(Clone, Copy)]
struct ClockworkGear {
    tier: u8,
    band: usize,
    delay_tap: usize,
    orbit_angle: f32,
    orbit_dist: f32,
    radius_frac: f32,
    teeth: usize,
    spokes: usize,
    mesh_dir: f32,
    angle: f32,
    omega: f32,
    base_idle_omega: f32,
    min_omega: f32,
    max_omega: f32,
    torque_gain: f32,
    drag: f32,
    emerge_thresh: f32,
    visibility: f32,
    hold_timer: f32,
    engage_offset: f32,
}

fn default_clockwork_gears() -> [ClockworkGear; 12] {
    [
        // Tier 0: Central Bass escapement wheel (always engaged)
        ClockworkGear {
            tier: 0,
            band: 0,
            delay_tap: 0,
            orbit_angle: 0.0,
            orbit_dist: 0.0,
            radius_frac: 0.86,
            teeth: 36,
            spokes: 6,
            mesh_dir: 1.0,
            angle: 0.0,
            omega: 0.16,
            base_idle_omega: 0.16,
            min_omega: 0.08,
            max_omega: 2.8,
            torque_gain: 5.4,
            drag: 2.4,
            emerge_thresh: 0.0,
            visibility: 0.90,
            hold_timer: 0.0,
            engage_offset: 1.0,
        },
        // Tier 1: 3 LowMid planetary drive gears
        ClockworkGear {
            tier: 1,
            band: 1,
            delay_tap: 2,
            orbit_angle: -1.12,
            orbit_dist: 0.62,
            radius_frac: 0.30,
            teeth: 20,
            spokes: 5,
            mesh_dir: -1.0,
            angle: 0.2,
            omega: 0.24,
            base_idle_omega: 0.24,
            min_omega: 0.12,
            max_omega: 4.4,
            torque_gain: 7.2,
            drag: 2.2,
            emerge_thresh: 0.14,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 1,
            band: 1,
            delay_tap: 5,
            orbit_angle: 0.98,
            orbit_dist: 0.64,
            radius_frac: 0.33,
            teeth: 22,
            spokes: 5,
            mesh_dir: -1.0,
            angle: 1.4,
            omega: 0.24,
            base_idle_omega: 0.24,
            min_omega: 0.12,
            max_omega: 4.2,
            torque_gain: 7.0,
            drag: 2.2,
            emerge_thresh: 0.14,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 1,
            band: 1,
            delay_tap: 8,
            orbit_angle: 3.12,
            orbit_dist: 0.60,
            radius_frac: 0.28,
            teeth: 18,
            spokes: 5,
            mesh_dir: -1.0,
            angle: 2.6,
            omega: 0.24,
            base_idle_omega: 0.24,
            min_omega: 0.12,
            max_omega: 4.6,
            torque_gain: 7.4,
            drag: 2.2,
            emerge_thresh: 0.15,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        // Tier 2: 4 HighMid interlocking satellite pinions
        ClockworkGear {
            tier: 2,
            band: 2,
            delay_tap: 4,
            orbit_angle: -0.22,
            orbit_dist: 0.84,
            radius_frac: 0.22,
            teeth: 16,
            spokes: 4,
            mesh_dir: 1.0,
            angle: 0.5,
            omega: 0.34,
            base_idle_omega: 0.34,
            min_omega: 0.16,
            max_omega: 6.4,
            torque_gain: 9.8,
            drag: 2.5,
            emerge_thresh: 0.18,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 2,
            band: 2,
            delay_tap: 9,
            orbit_angle: 1.65,
            orbit_dist: 0.86,
            radius_frac: 0.20,
            teeth: 14,
            spokes: 4,
            mesh_dir: 1.0,
            angle: 1.8,
            omega: 0.34,
            base_idle_omega: 0.34,
            min_omega: 0.16,
            max_omega: 6.6,
            torque_gain: 10.2,
            drag: 2.5,
            emerge_thresh: 0.19,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 2,
            band: 2,
            delay_tap: 14,
            orbit_angle: 2.42,
            orbit_dist: 0.83,
            radius_frac: 0.23,
            teeth: 16,
            spokes: 4,
            mesh_dir: 1.0,
            angle: 3.1,
            omega: 0.34,
            base_idle_omega: 0.34,
            min_omega: 0.16,
            max_omega: 6.2,
            torque_gain: 9.6,
            drag: 2.5,
            emerge_thresh: 0.20,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 2,
            band: 2,
            delay_tap: 19,
            orbit_angle: 4.18,
            orbit_dist: 0.85,
            radius_frac: 0.21,
            teeth: 15,
            spokes: 4,
            mesh_dir: 1.0,
            angle: 4.4,
            omega: 0.34,
            base_idle_omega: 0.34,
            min_omega: 0.16,
            max_omega: 6.4,
            torque_gain: 10.0,
            drag: 2.5,
            emerge_thresh: 0.20,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        // Tier 3: 4 Treble outer micro-escapements
        ClockworkGear {
            tier: 3,
            band: 3,
            delay_tap: 6,
            orbit_angle: -2.28,
            orbit_dist: 1.06,
            radius_frac: 0.14,
            teeth: 12,
            spokes: 3,
            mesh_dir: -1.0,
            angle: 0.7,
            omega: 0.48,
            base_idle_omega: 0.48,
            min_omega: 0.22,
            max_omega: 9.2,
            torque_gain: 13.5,
            drag: 2.8,
            emerge_thresh: 0.22,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 3,
            band: 3,
            delay_tap: 12,
            orbit_angle: -0.68,
            orbit_dist: 1.08,
            radius_frac: 0.15,
            teeth: 12,
            spokes: 3,
            mesh_dir: -1.0,
            angle: 2.1,
            omega: 0.48,
            base_idle_omega: 0.48,
            min_omega: 0.22,
            max_omega: 9.0,
            torque_gain: 13.2,
            drag: 2.8,
            emerge_thresh: 0.24,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 3,
            band: 3,
            delay_tap: 18,
            orbit_angle: 0.48,
            orbit_dist: 1.05,
            radius_frac: 0.13,
            teeth: 10,
            spokes: 3,
            mesh_dir: -1.0,
            angle: 3.6,
            omega: 0.48,
            base_idle_omega: 0.48,
            min_omega: 0.22,
            max_omega: 9.6,
            torque_gain: 14.0,
            drag: 2.8,
            emerge_thresh: 0.25,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
        ClockworkGear {
            tier: 3,
            band: 3,
            delay_tap: 24,
            orbit_angle: 2.85,
            orbit_dist: 1.07,
            radius_frac: 0.14,
            teeth: 11,
            spokes: 3,
            mesh_dir: -1.0,
            angle: 5.0,
            omega: 0.48,
            base_idle_omega: 0.48,
            min_omega: 0.22,
            max_omega: 9.4,
            torque_gain: 13.8,
            drag: 2.8,
            emerge_thresh: 0.25,
            visibility: 0.12,
            hold_timer: 0.0,
            engage_offset: 0.0,
        },
    ]
}

#[derive(Clone, Copy)]
struct ReactorRod {
    gx: i32,
    gy: i32,
    dist_norm: f32,
    angle: f32,
    rod_kind: u8, // 0 = fuel, 1 = red manual rod, 2 = yellow short rod, 3 = blue emergency AZ-5 rod
    z: f32,
    vz: f32,
}

#[derive(Clone, Copy)]
struct MatrixPillar {
    gx: i32,
    gy: i32,
    dist_norm: f32,
    angle: f32,
    seed: f32,
    z: f32,
    vz: f32,
}

struct LumiereMote {
    nx: f32,
    ny: f32,
    vx: f32,
    vy: f32,
    size: f32,
    phase: f32,
}

struct LumiereCube {
    nx: f32,
    ny: f32,
    depth: f32, // 0.35 (far) .. 1.0 (near)
    size: f32,
    rx: f32,
    ry: f32,
    rz: f32,
    vrx: f32,
    vry: f32,
    vrz: f32,
    bob_phase: f32,
    zone: usize,
}

#[inline]
fn normalize_hue_rgb(rgb: [f32; 3]) -> [f32; 3] {
    let max_c = rgb[0].max(rgb[1]).max(rgb[2]).max(1e-5);
    [rgb[0] / max_c, rgb[1] / max_c, rgb[2] / max_c]
}

/// Non-additive peak-hold phosphor pixel splat: overlapping dots NEVER sum above `1.0`.
/// Returns `(became_newly_lit, resulting_cell_luminance)`.
#[inline]
fn splat_non_additive_cell(cell: &mut [f32; 3], hue_rgb: [f32; 3], dot_lum: f32) -> (bool, f32) {
    let old_lum = cell[0].max(cell[1]).max(cell[2]);
    let was_lit = old_lum > 0.005;
    if dot_lum > old_lum {
        cell[0] = hue_rgb[0] * dot_lum;
        cell[1] = hue_rgb[1] * dot_lum;
        cell[2] = hue_rgb[2] * dot_lum;
    } else if dot_lum >= old_lum * 0.85 && old_lum > 1e-5 {
        let inv_old = 1.0 / old_lum;
        let blend = 0.35;
        let nr = cell[0] * inv_old * (1.0 - blend) + hue_rgb[0] * blend;
        let ng = cell[1] * inv_old * (1.0 - blend) + hue_rgb[1] * blend;
        let nb = cell[2] * inv_old * (1.0 - blend) + hue_rgb[2] * blend;
        let nmax = nr.max(ng).max(nb).max(1e-5);
        let keep = old_lum / nmax;
        cell[0] = nr * keep;
        cell[1] = ng * keep;
        cell[2] = nb * keep;
    }
    let new_lum = cell[0].max(cell[1]).max(cell[2]);
    (!was_lit && new_lum > 0.005, new_lum)
}

fn pack_non_additive_bgra(accum_rgb: &[[f32; 3]], bgra_out: &mut [u8]) {
    for (px, out) in accum_rgb.iter().zip(bgra_out.chunks_exact_mut(4)) {
        let lum = px[0].max(px[1]).max(px[2]);
        if lum <= 1e-4 {
            out[0] = 0;
            out[1] = 0;
            out[2] = 0;
            out[3] = 0;
            continue;
        }
        let clamped_lum = lum.clamp(0.0, 1.0);
        let a = clamped_lum.powf(0.72).clamp(0.0, 0.96);
        let inv = 1.0 / lum;
        let core_lift = (clamped_lum * 0.14).clamp(0.0, 0.14);
        let nr = (px[0] * inv * (1.0 - core_lift) + core_lift).clamp(0.0, 1.0);
        let ng = (px[1] * inv * (1.0 - core_lift) + core_lift).clamp(0.0, 1.0);
        let nb = (px[2] * inv * (1.0 - core_lift) + core_lift).clamp(0.0, 1.0);
        out[0] = (nb * a * 255.0 + 0.5).min(255.0) as u8;
        out[1] = (ng * a * 255.0 + 0.5).min(255.0) as u8;
        out[2] = (nr * a * 255.0 + 0.5).min(255.0) as u8;
        out[3] = (a * 255.0 + 0.5).min(255.0) as u8;
    }
}

/// True fixed-coordinate CRT phosphor surface for the Audio Inspector Vectorscope (`声场图`).
/// Decays exponentially on EVERY render frame (playing, quiet, or stopped) and injects fresh
/// stereo samples ONLY when a new audio batch (`audio_seq`) arrives.
struct SoundstagePhosphorSurface {
    w: usize,
    h: usize,
    accum_rgb: Vec<[f32; 3]>,
    bgra_out: Vec<u8>,
    max_energy: f32,
    last_audio_seq: u64,
    lit_pixels: usize,
    band_inject_counts: [usize; 5],
}

impl SoundstagePhosphorSurface {
    fn new() -> Self {
        let count = SOUNDSTAGE_SURF_W * SOUNDSTAGE_SURF_H;
        Self {
            w: SOUNDSTAGE_SURF_W,
            h: SOUNDSTAGE_SURF_H,
            accum_rgb: vec![[0.0; 3]; count],
            bgra_out: vec![0u8; count * 4],
            max_energy: 0.0,
            last_audio_seq: 0,
            lit_pixels: 0,
            band_inject_counts: [0; 5],
        }
    }

    fn clear(&mut self) {
        self.accum_rgb.fill([0.0; 3]);
        self.bgra_out.fill(0);
        self.max_energy = 0.0;
        self.last_audio_seq = 0;
        self.lit_pixels = 0;
        self.band_inject_counts = [0; 5];
    }

    fn decay(&mut self, dt: f32) -> bool {
        let had_energy = self.max_energy > 0.0;
        if !had_energy {
            return false;
        }
        let k = (-7.8 * dt).exp();
        let mut max_e = 0.0f32;
        let mut lit = 0usize;
        for px in &mut self.accum_rgb {
            if px[0] == 0.0 && px[1] == 0.0 && px[2] == 0.0 {
                continue;
            }
            px[0] *= k;
            px[1] *= k;
            px[2] *= k;
            let e = px[0].max(px[1]).max(px[2]);
            if e < 1e-4 {
                *px = [0.0, 0.0, 0.0];
            } else {
                if e > max_e {
                    max_e = e;
                }
                if e > 0.005 {
                    lit += 1;
                }
            }
        }
        self.max_energy = max_e;
        self.lit_pixels = lit;
        if max_e == 0.0 {
            self.band_inject_counts = [0; 5];
        }
        true
    }

    fn splat_points(&mut self, band_pts: &[[f32; 3]], gain: f32, multicolor: bool) {
        const MONO_RGB: [f32; 3] = [96.0 / 255.0, 196.0 / 255.0, 1.0];

        let w = self.w;
        let h = self.h;
        let max_x = (w - 2) as f32;
        let max_y = (h - 2) as f32;
        let span_x = (w - 3) as f32;
        let span_y = (h - 4) as f32;
        let mut band_seen = [0usize; 5];

        for &[l, r, bf] in band_pts {
            if !l.is_finite() || !r.is_finite() {
                continue;
            }
            let (sx, sy) = map_lr_to_semicircle(l, r, gain);
            if sx.abs() + sy.abs() < 0.008 {
                continue;
            }
            let band = if bf.is_finite() {
                (bf.round() as usize).min(4)
            } else {
                0
            };
            // Subsample uniformly per band (skip every 5th point -> ~20% fewer dots without starving band 4)
            let seen = band_seen[band];
            band_seen[band] = seen + 1;
            if seen % 5 == 4 {
                continue;
            }
            self.band_inject_counts[band] = self.band_inject_counts[band].saturating_add(1);

            let rgb = if multicolor {
                let c = SOUNDSTAGE_BAND_COLORS[band];
                [c.r, c.g, c.b]
            } else {
                MONO_RGB
            };
            let hue_rgb = normalize_hue_rgb(rgb);

            let u = (sx + 1.0) * 0.5;
            let v = 1.0 - sy.clamp(0.0, 1.0);
            let fx = (1.0 + u * span_x).clamp(1.0, max_x);
            let fy = (1.0 + v * span_y).clamp(1.0, max_y);
            let x0 = (fx.floor() as usize).min(w - 2);
            let y0 = (fy.floor() as usize).min(h - 2);
            let tx = (fx - (x0 as f32)).clamp(0.0, 1.0);
            let ty = (fy - (y0 as f32)).clamp(0.0, 1.0);

            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;
            let peak_w = w00.max(w10).max(w01).max(w11).max(0.25);
            let sub_gain = (0.85 / peak_w).max(1.45);
            let taps = [
                (x0, y0, (w00 * sub_gain).clamp(0.0, 1.0)),
                (x0 + 1, y0, (w10 * sub_gain).clamp(0.0, 1.0)),
                (x0, y0 + 1, (w01 * sub_gain).clamp(0.0, 1.0)),
                (x0 + 1, y0 + 1, (w11 * sub_gain).clamp(0.0, 1.0)),
            ];
            for (px_x, px_y, dot_lum) in taps {
                if dot_lum <= 1e-4 {
                    continue;
                }
                let idx = px_y * w + px_x;
                let (newly_lit, e) = splat_non_additive_cell(&mut self.accum_rgb[idx], hue_rgb, dot_lum);
                if e > self.max_energy {
                    self.max_energy = e;
                }
                if newly_lit {
                    self.lit_pixels += 1;
                }
            }
        }
    }

    fn pack_bgra(&mut self) {
        pack_non_additive_bgra(&self.accum_rgb, &mut self.bgra_out);
    }

    /// Samples maximum phosphor luminance inside normalized semicircle region `sx in [x0, x1]`.
    #[cfg(test)]
    fn region_max_energy(&self, sx_lo: f32, sx_hi: f32) -> f32 {
        let span_x = (self.w - 3) as f32;
        let x0 = (1.0 + ((sx_lo + 1.0) * 0.5).clamp(0.0, 1.0) * span_x).floor() as usize;
        let x1 = ((1.0 + ((sx_hi + 1.0) * 0.5).clamp(0.0, 1.0) * span_x).ceil() as usize)
            .min(self.w - 1);
        let mut best = 0.0f32;
        for y in 0..self.h {
            let row = y * self.w;
            for x in x0..=x1 {
                let p = self.accum_rgb[row + x];
                let e = p[0].max(p[1]).max(p[2]);
                if e > best {
                    best = e;
                }
            }
        }
        best
    }

    fn snapshot_lit_coords(&self) -> Vec<(f32, f32, f32)> {
        let mut out = Vec::new();
        let span_x = (self.w - 3) as f32;
        let span_y = (self.h - 4) as f32;
        for x in 0..self.w {
            let sx = (((x as f32) - 1.0) / span_x) * 2.0 - 1.0;
            for y in 0..self.h {
                let p = self.accum_rgb[y * self.w + x];
                let e = p[0].max(p[1]).max(p[2]);
                if e > 0.005 {
                    let sy = 1.0 - (((y as f32) - 1.0) / span_y);
                    out.push((sx, sy.clamp(0.0, 1.0), e));
                }
            }
        }
        out
    }
}

/// Full-circle 360-degree unfolded M/S Lissajous pinpoint phosphor surface for `SoundfieldLab`.
struct LissajousPhosphorSurface {
    w: usize,
    h: usize,
    accum_rgb: Vec<[f32; 3]>,
    bgra_out: Vec<u8>,
    max_energy: f32,
    last_audio_seq: u64,
    lit_pixels: usize,
}

impl LissajousPhosphorSurface {
    fn new() -> Self {
        let count = SF_LISSAJOUS_W * SF_LISSAJOUS_H;
        Self {
            w: SF_LISSAJOUS_W,
            h: SF_LISSAJOUS_H,
            accum_rgb: vec![[0.0; 3]; count],
            bgra_out: vec![0u8; count * 4],
            max_energy: 0.0,
            last_audio_seq: 0,
            lit_pixels: 0,
        }
    }

    fn clear(&mut self) {
        self.accum_rgb.fill([0.0; 3]);
        self.bgra_out.fill(0);
        self.max_energy = 0.0;
        self.last_audio_seq = 0;
        self.lit_pixels = 0;
    }

    fn decay(&mut self, dt: f32) -> bool {
        if self.max_energy <= 0.0 {
            return false;
        }
        let k = (-7.8 * dt).exp();
        let mut max_e = 0.0f32;
        let mut lit = 0usize;
        for px in &mut self.accum_rgb {
            if px[0] == 0.0 && px[1] == 0.0 && px[2] == 0.0 {
                continue;
            }
            px[0] *= k;
            px[1] *= k;
            px[2] *= k;
            let e = px[0].max(px[1]).max(px[2]);
            if e < 1e-4 {
                *px = [0.0, 0.0, 0.0];
            } else {
                if e > max_e {
                    max_e = e;
                }
                if e > 0.005 {
                    lit += 1;
                }
            }
        }
        self.max_energy = max_e;
        self.lit_pixels = lit;
        true
    }

    fn splat_points(&mut self, band_pts: &[[f32; 3]], gain: f32, multicolor: bool) {
        const MONO_RGB: [f32; 3] = [96.0 / 255.0, 196.0 / 255.0, 1.0];

        let w = self.w;
        let h = self.h;
        let max_x = (w - 2) as f32;
        let max_y = (h - 2) as f32;
        let span_x = (w - 3) as f32;
        let span_y = (h - 3) as f32;
        let mut band_seen = [0usize; 5];

        for &[l, r, bf] in band_pts {
            if !l.is_finite() || !r.is_finite() {
                continue;
            }
            let (sx, sy) = map_lr_to_full_lissajous(l, r, gain);
            if sx.abs() + sy.abs() < 0.008 {
                continue;
            }
            let band = if bf.is_finite() {
                (bf.round() as usize).min(4)
            } else {
                0
            };
            let seen = band_seen[band];
            band_seen[band] = seen + 1;
            if seen % 5 == 4 {
                continue;
            }
            let rgb = if multicolor {
                let c = SOUNDSTAGE_BAND_COLORS[band];
                [c.r, c.g, c.b]
            } else {
                MONO_RGB
            };
            let hue_rgb = normalize_hue_rgb(rgb);

            let u = (sx + 1.0) * 0.5;
            let v = (1.0 - sy) * 0.5;
            let fx = (1.0 + u * span_x).clamp(1.0, max_x);
            let fy = (1.0 + v * span_y).clamp(1.0, max_y);
            let x0 = (fx.floor() as usize).min(w - 2);
            let y0 = (fy.floor() as usize).min(h - 2);
            let tx = (fx - (x0 as f32)).clamp(0.0, 1.0);
            let ty = (fy - (y0 as f32)).clamp(0.0, 1.0);

            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;
            let peak_w = w00.max(w10).max(w01).max(w11).max(0.25);
            let sub_gain = (0.85 / peak_w).max(1.45);
            let taps = [
                (x0, y0, (w00 * sub_gain).clamp(0.0, 1.0)),
                (x0 + 1, y0, (w10 * sub_gain).clamp(0.0, 1.0)),
                (x0, y0 + 1, (w01 * sub_gain).clamp(0.0, 1.0)),
                (x0 + 1, y0 + 1, (w11 * sub_gain).clamp(0.0, 1.0)),
            ];
            for (px_x, px_y, dot_lum) in taps {
                if dot_lum <= 1e-4 {
                    continue;
                }
                let idx = px_y * w + px_x;
                let (newly_lit, e) = splat_non_additive_cell(&mut self.accum_rgb[idx], hue_rgb, dot_lum);
                if e > self.max_energy {
                    self.max_energy = e;
                }
                if newly_lit {
                    self.lit_pixels += 1;
                }
            }
        }
    }

    fn pack_bgra(&mut self) {
        pack_non_additive_bgra(&self.accum_rgb, &mut self.bgra_out);
    }

    #[cfg(test)]
    fn lower_half_max_energy(&self) -> f32 {
        let mut best = 0.0f32;
        for y in (self.h / 2 + 4)..self.h {
            let row = y * self.w;
            for x in 0..self.w {
                let p = self.accum_rgb[row + x];
                let e = p[0].max(p[1]).max(p[2]);
                if e > best {
                    best = e;
                }
            }
        }
        best
    }
}

/// Scrolling 160x112 stereo azimuth pan history waterfall (`声像瀑布`) with zero per-frame allocations.
struct PanWaterfallSurface {
    w: usize,
    h: usize,
    bgra_out: Vec<u8>,
    row_rgb: Vec<[f32; 3]>,
    last_audio_seq: u64,
    idle_acc: f32,
    has_content: bool,
}

impl PanWaterfallSurface {
    fn new() -> Self {
        Self {
            w: SF_PAN_WF_W,
            h: SF_PAN_WF_H,
            bgra_out: vec![0u8; SF_PAN_WF_W * SF_PAN_WF_H * 4],
            row_rgb: vec![[0.0; 3]; SF_PAN_WF_W],
            last_audio_seq: 0,
            idle_acc: 0.0,
            has_content: false,
        }
    }

    fn clear(&mut self) {
        self.bgra_out.fill(0);
        self.row_rgb.fill([0.0; 3]);
        self.last_audio_seq = 0;
        self.idle_acc = 0.0;
        self.has_content = false;
    }

    fn shift_down_one_row(&mut self) {
        let row_bytes = self.w * 4;
        self.bgra_out
            .copy_within(0..((self.h - 1) * row_bytes), row_bytes);
        self.bgra_out[0..row_bytes].fill(0);
    }

    fn push_points(&mut self, band_pts: &[[f32; 3]], gain: f32, multicolor: bool) {
        const MONO_RGB: [f32; 3] = [96.0 / 255.0, 196.0 / 255.0, 1.0];
        self.shift_down_one_row();
        self.row_rgb.fill([0.0; 3]);

        let max_bin = (self.w - 2) as f32;
        for &[l, r, bf] in band_pts {
            if !l.is_finite() || !r.is_finite() {
                continue;
            }
            let (sx, sy) = map_lr_to_semicircle(l, r, gain);
            let mag = (sx * sx + sy * sy).sqrt();
            if mag < 0.008 {
                continue;
            }
            let band = if bf.is_finite() {
                (bf.round() as usize).min(4)
            } else {
                0
            };
            let rgb = if multicolor {
                let c = SOUNDSTAGE_BAND_COLORS[band];
                [c.r, c.g, c.b]
            } else {
                MONO_RGB
            };
            let pan = (sx.atan2(sy.max(1e-5)) / (PI * 0.42)).clamp(-1.0, 1.0);
            let fbin = ((pan + 1.0) * 0.5 * max_bin).clamp(0.0, max_bin);
            let b0 = fbin.floor() as usize;
            let frac = fbin - (b0 as f32);
            let w0 = mag * 0.34 * (1.0 - frac);
            let w1 = mag * 0.34 * frac;
            for ch in 0..3 {
                self.row_rgb[b0][ch] = (self.row_rgb[b0][ch] + rgb[ch] * w0).min(4.0);
                self.row_rgb[b0 + 1][ch] = (self.row_rgb[b0 + 1][ch] + rgb[ch] * w1).min(4.0);
            }
        }

        let mut any_lit = false;
        for (x, px) in self.row_rgb.iter().enumerate() {
            let lum = px[0].max(px[1]).max(px[2]);
            let dst = x * 4;
            if lum <= 1e-4 {
                self.bgra_out[dst] = 0;
                self.bgra_out[dst + 1] = 0;
                self.bgra_out[dst + 2] = 0;
                self.bgra_out[dst + 3] = 0;
                continue;
            }
            any_lit = true;
            let a = (1.0 - (-lum * 1.35).exp()).clamp(0.0, 0.95);
            let inv = 1.0 / lum;
            let lift = (1.0 - (-lum * 0.28).exp()).clamp(0.0, 0.28);
            let nr = (px[0] * inv * (1.0 - lift) + lift).clamp(0.0, 1.0);
            let ng = (px[1] * inv * (1.0 - lift) + lift).clamp(0.0, 1.0);
            let nb = (px[2] * inv * (1.0 - lift) + lift).clamp(0.0, 1.0);
            self.bgra_out[dst] = (nb * a * 255.0 + 0.5).min(255.0) as u8;
            self.bgra_out[dst + 1] = (ng * a * 255.0 + 0.5).min(255.0) as u8;
            self.bgra_out[dst + 2] = (nr * a * 255.0 + 0.5).min(255.0) as u8;
            self.bgra_out[dst + 3] = (a * 255.0 + 0.5).min(255.0) as u8;
        }
        if any_lit {
            self.has_content = true;
        }
        self.idle_acc = 0.0;
    }

    fn step_idle(&mut self, dt: f32) {
        if !self.has_content {
            return;
        }
        self.idle_acc += dt;
        while self.idle_acc >= (1.0 / 30.0) {
            self.idle_acc -= 1.0 / 30.0;
            self.shift_down_one_row();
            if self.bgra_out.iter().skip(3).step_by(4).all(|&a| a == 0) {
                self.has_content = false;
                self.idle_acc = 0.0;
                break;
            }
        }
    }

    fn non_zero_alpha_count(&self) -> usize {
        self.bgra_out.iter().skip(3).step_by(4).filter(|&&a| a > 0).count()
    }
}

/// Dedicated state for `VizStyle::SoundfieldLab` (`全景声场`) multi-instrument studio.
struct SoundfieldLabState {
    lissajous: LissajousPhosphorSurface,
    pan_wf: PanWaterfallSurface,
    rose_pan: [f32; 32],
    rose_mag: [f32; 32],
    rose_centroid_pan: f32,
    raw_band_corr: [f32; 5],
    raw_band_width: [f32; 5],
    raw_band_balance: [f32; 5],
    raw_band_energy: [f32; 5],
    band_corr: [f32; 5],
    band_width: [f32; 5],
    band_balance: [f32; 5],
    band_energy: [f32; 5],
    last_metrics_seq: u64,
}

impl SoundfieldLabState {
    fn new() -> Self {
        Self {
            lissajous: LissajousPhosphorSurface::new(),
            pan_wf: PanWaterfallSurface::new(),
            rose_pan: [0.0; 32],
            rose_mag: [0.0; 32],
            rose_centroid_pan: 0.0,
            raw_band_corr: [0.0; 5],
            raw_band_width: [0.0; 5],
            raw_band_balance: [0.0; 5],
            raw_band_energy: [0.0; 5],
            band_corr: [0.0; 5],
            band_width: [0.0; 5],
            band_balance: [0.0; 5],
            band_energy: [0.0; 5],
            last_metrics_seq: 0,
        }
    }

    fn clear(&mut self) {
        self.lissajous.clear();
        self.pan_wf.clear();
        self.rose_pan.fill(0.0);
        self.rose_mag.fill(0.0);
        self.rose_centroid_pan = 0.0;
        self.raw_band_corr.fill(0.0);
        self.raw_band_width.fill(0.0);
        self.raw_band_balance.fill(0.0);
        self.raw_band_energy.fill(0.0);
        self.band_corr.fill(0.0);
        self.band_width.fill(0.0);
        self.band_balance.fill(0.0);
        self.band_energy.fill(0.0);
        self.last_metrics_seq = 0;
    }

    fn has_settling(&self) -> bool {
        self.lissajous.max_energy > 0.005
            || self.rose_mag.iter().any(|&v| v > 0.008)
            || self.band_energy.iter().any(|&v| v > 0.008)
            || self.band_width.iter().any(|&v| v > 0.5)
    }

    fn ingest_band_metrics(&mut self, band_pts: &[[f32; 3]]) {
        let mut sum_lr = [0.0f32; 5];
        let mut sum_l2 = [0.0f32; 5];
        let mut sum_r2 = [0.0f32; 5];
        let mut sum_m2 = [0.0f32; 5];
        let mut sum_s2 = [0.0f32; 5];
        let mut counts = [0u32; 5];

        for &[l, r, bf] in band_pts {
            if !l.is_finite() || !r.is_finite() {
                continue;
            }
            let b = if bf.is_finite() {
                (bf.round() as usize).min(4)
            } else {
                0
            };
            sum_lr[b] += l * r;
            sum_l2[b] += l * l;
            sum_r2[b] += r * r;
            let m = l + r;
            let s = r - l;
            sum_m2[b] += m * m;
            sum_s2[b] += s * s;
            counts[b] += 1;
        }

        for b in 0..5 {
            if counts[b] > 0 && (sum_l2[b] + sum_r2[b]) > 1e-8 {
                let denom = (sum_l2[b] * sum_r2[b]).sqrt();
                self.raw_band_corr[b] = if denom > 1e-8 {
                    (sum_lr[b] / denom).clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                self.raw_band_width[b] =
                    ((sum_s2[b] / (sum_m2[b] + sum_s2[b] + 1e-8)).sqrt() * 140.0).clamp(0.0, 100.0);
                let inv_n = 1.0 / (counts[b] as f32);
                let rms_l = (sum_l2[b] * inv_n).sqrt();
                let rms_r = (sum_r2[b] * inv_n).sqrt();
                self.raw_band_balance[b] =
                    ((rms_r - rms_l) / (rms_l + rms_r + 1e-6)).clamp(-1.0, 1.0);
                self.raw_band_energy[b] = ((rms_l + rms_r) * 1.4).clamp(0.0, 1.0);
            } else {
                self.raw_band_energy[b] = 0.0;
                self.raw_band_width[b] = 0.0;
                self.raw_band_balance[b] = 0.0;
                self.raw_band_corr[b] = 0.0;
            }
        }
    }

    fn smooth_band_metrics(&mut self, dt: f32, active: bool) {
        let k = (1.0 - (-8.5 * dt).exp()).clamp(0.04, 1.0);
        let rel = (1.0 - (-4.5 * dt).exp()).clamp(0.02, 1.0);
        for b in 0..5 {
            let (tc, tw, tb, te) = if active {
                (
                    self.raw_band_corr[b],
                    self.raw_band_width[b],
                    self.raw_band_balance[b],
                    self.raw_band_energy[b],
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            let fk = if active { k } else { rel };
            self.band_corr[b] += (tc - self.band_corr[b]) * fk;
            self.band_width[b] += (tw - self.band_width[b]) * fk;
            self.band_balance[b] += (tb - self.band_balance[b]) * fk;
            self.band_energy[b] += (te - self.band_energy[b]) * fk;
            if !active {
                if self.band_corr[b].abs() < 1e-3 {
                    self.band_corr[b] = 0.0;
                }
                if self.band_width[b] < 0.05 {
                    self.band_width[b] = 0.0;
                }
                if self.band_balance[b].abs() < 1e-3 {
                    self.band_balance[b] = 0.0;
                }
                if self.band_energy[b] < 1e-3 {
                    self.band_energy[b] = 0.0;
                }
            }
        }
    }
}

/// Default monochrome Soundstage phosphor color (luminous studio sky-cyan)
pub const SOUNDSTAGE_MONO_BLUE: Color = Color::rgb(96, 196, 255);

/// 5 frequency-band Soundstage palette from Bass (Low) to Treble (High)
pub const SOUNDSTAGE_BAND_COLORS: [Color; 5] = [
    Color::rgb(255, 88, 66),   // 0: Sub / Bass (20–160 Hz) — Warm Red-Orange
    Color::rgb(255, 190, 56),  // 1: Low-Mid (160–500 Hz) — Amber Gold
    Color::rgb(52, 214, 118),  // 2: Mid (500–2000 Hz) — Emerald Green
    Color::rgb(50, 184, 242),  // 3: High-Mid (2–6 kHz) — Cyan Blue
    Color::rgb(196, 108, 255), // 4: Treble (6 kHz+) — Violet Magenta
];

pub const SOUNDSTAGE_BAND_LABELS: [&str; 5] = ["低", "中低", "中", "中高", "高"];

#[inline]
fn soundstage_band_label_localized(band: usize, lang: crate::i18n::ResolvedLang) -> &'static str {
    let idx = band.min(4);
    match lang {
        crate::i18n::ResolvedLang::ZhCn | crate::i18n::ResolvedLang::ZhTw => {
            SOUNDSTAGE_BAND_LABELS[idx]
        }
        crate::i18n::ResolvedLang::En => ["Sub", "Low", "Mid", "High", "Air"][idx],
        crate::i18n::ResolvedLang::Ja => ["低域", "中低", "中域", "中高", "高域"][idx],
        crate::i18n::ResolvedLang::Ko => ["저음", "중저", "중음", "중고", "고음"][idx],
    }
}

#[inline]
pub fn soundstage_band_color(band: u8) -> Color {
    SOUNDSTAGE_BAND_COLORS[(band as usize).min(4)]
}

/// Computes the adaptive spectrogram & FFT display frequency ceiling:
/// - Defaults to `min(24 kHz, nyquist)` so standard 44.1/48 kHz music fills the full chart cleanly.
/// - Automatically expands to `48 kHz` or `96 kHz` (clamped to `nyquist`) when real ultrasonic
///   signal energy (`> -78 dBFS` across adjacent bins) is detected above `24.5 kHz` / `48.5 kHz`.
/// - Resets cleanly back to `24 kHz` when `analyzed_frames < 2` (track switch / Reset).
pub fn compute_adaptive_display_max_hz(
    cur_max_hz: f32,
    nyquist_hz: f32,
    inst_db: &[f32],
    peak_db: &[f32],
    cutoff_hz: f32,
    analyzed_frames: u64,
) -> f32 {
    let nyq = nyquist_hz.max(8_000.0);
    let base = nyq.min(24_000.0);
    if nyq <= 24_800.0 {
        return nyq;
    }
    if analyzed_frames < 2 {
        return base;
    }

    let mut target = cur_max_hz.clamp(base, nyq);
    let has_band_energy = |bins: &[f32], lo_hz: f32, hi_hz: f32, thresh_db: f32| -> bool {
        let n = bins.len();
        if n < 32 || lo_hz >= nyq {
            return false;
        }
        let b0 = (((lo_hz / nyq) * (n as f32)).floor() as usize).clamp(1, n - 1);
        let b1 = (((hi_hz.min(nyq) / nyq) * (n as f32)).ceil() as usize).clamp(b0 + 1, n);
        let mut hits = 0usize;
        for b in b0..b1 {
            if bins[b] >= thresh_db {
                hits += 1;
                if hits >= 2 {
                    return true;
                }
            }
        }
        false
    };

    let ultra_48 = cutoff_hz > 48_500.0
        || has_band_energy(peak_db, 48_500.0, nyq, -78.0)
        || has_band_energy(inst_db, 48_500.0, nyq, -74.0);
    let ultra_24 = cutoff_hz > 24_500.0
        || has_band_energy(peak_db, 24_500.0, 48_500.0, -78.0)
        || has_band_energy(inst_db, 24_500.0, 48_500.0, -74.0);

    if ultra_48 {
        target = target.max(nyq.min(96_000.0));
    } else if ultra_24 {
        target = target.max(nyq.min(48_000.0));
    }
    target.clamp(base, nyq)
}

pub struct VisualizerState {
    pub style: VizStyle,
    /// `0` = Default 3D Luminescent Cuboid Matrix Core,
    /// `1` = Classic RBMK-1000 Cherenkov Control Rods (click reactor viewport to toggle!)
    pub reactor_sub_style: u8,
    pub time_sec: f32,
    pub last_dt_sec: f32,
    ambient_phase: f32,
    silk_phase: f32,
    ambient_blend: f32,
    inertia_bass: f32,
    inertia_mid: f32,
    inertia_high: f32,
    inertia_beat_pulse: f32,
    inertia_groove: f32,
    inertia_bpm_norm: f32,
    inertia_spec_64: [f32; 64],
    inertia_radial_120: [f32; 120],
    inertia_spec_32: [f32; 32],
    last_reduce_motion: bool,

    // Style 0 & 1: Audio Quality Inspector + Dedicated Soundfield Lab
    soundstage_surface: SoundstagePhosphorSurface,
    soundfield_lab: SoundfieldLabState,
    /// `false` (default) = clean studio blue monochrome dots; `true` = 5 frequency-band colors.
    pub soundstage_multicolor: bool,
    soundstage_gain: f32,
    soundstage_rms_ema: f32,
    adaptive_max_hz: f32,
    smooth_lvl_l: f32,
    smooth_lvl_r: f32,
    wave_fade: f32,
    last_wave_l: Vec<f32>,
    last_wave_r: Vec<f32>,
    soundstage_arcs_cache: (u32, u32, u32, [Vec<(f32, f32)>; 3]),

    // Style 2: Authentic osu!lazer (GPU shader + strict BPM-clock bounce + Chorus/Kiai states)
    osu_bars: [f32; 200],
    osu_index_offset: usize,
    osu_update_acc: f32,
    osu_rot: f32,
    emblem_scale: f32,
    osu_tri_scroll_bg: f32,
    osu_tri_scroll_disc: f32,
    osu_tri_vel: f32,
    osu_amp_scale: f32,
    osu_hover_scale: f32,
    osu_hover_vel: f32,
    osu_drag_offset: [f32; 2],
    osu_drag_vel: [f32; 2],
    osu_dragging: bool,
    osu_ripple_age: f32,
    osu_impact_age: f32,
    osu_flash_alpha: f32,
    osu_vis_alpha: f32,
    osu_beat_count: u64,
    osu_prev_beat_phase: f32,
    osu_prev_audible: bool,
    osu_kiai_blend: f32,
    osu_bpm_beat_pulse: f32,
    /// Toggle AudioLink derivative reactivity on OsuCircle full-stage rising hollow triangles.
    pub osu_tri_audiolink: bool,
    osu_last_accent: Color,
    osu_stage_bursts: Vec<OsuStageBurstParticle>,
    osu_stage_burst_cursor: usize,
    osu_stage_burst_rng: u32,
    osu_prev_chorus_active: bool,
    osu_chorus_entry_window_sec: f32,
    osu_chorus_burst_fired: bool,
    osu_al_3band_surge_mem_sec: f32,
    osu_stage_burst_count: u64,

    // Style 3: Native D3D11 HLSL AudioLink GPU Bus + 13 Selectable Modes (strictly lazy-allocated!)
    audiolink_bus: Option<Box<AudioLinkBus>>,
    audiolink_demo: AudioLinkDemo,
    curved_stage_bg: CurvedStageBg,
    /// Session-sticky guard: once CurvedStage 3D fails on an older GPU/driver, fall back cleanly
    /// to 2D AudioLink / Direct2D without retrying or crashing on re-entry.
    curved_stage_3d_unavailable: bool,
    audiolink_time: f32,
    audiolink_last_accent: Color,

    // Non-blocking GPU shader compile & smooth reveal state (zero UI freeze on cold DXBC compile)
    shader_loading_key: Option<u8>,
    shader_loading_started: Option<Instant>,
    shader_reveal_key: Option<u8>,
    shader_reveal_alpha: f32,
    shader_compiling_active: bool,

    // AudioLink Demo 10 (ReactorCore): 3D Matrix Core + RBMK-1000 Control Rods (lazy-built)
    rods: Vec<ReactorRod>,
    matrix_pillars: Vec<MatrixPillar>,
    reactor_agc: f32,
    broadband_ema: f32,
    bass_ema: f32,
    mid_ema: f32,
    high_ema: f32,
    shockwave_radius: f32,
    shockwave_strength: f32,
    matrix_kick_cd: f32,
    flux_cooldown_sec: f32,
    onset_counter: u32,
    elena_ring_cache: (u32, u32, u32, u32, Vec<(f32, f32)>),
    pub last_matrix_drawn_count: usize,

    // AudioLink Demo 12: Classic Windows XP WMP 9/10 Alchemy (5.51 MB — strictly lazy-allocated!)
    wmp_alchemy: Option<WmpAlchemyEngine>,
    wmp_alchemy_preset: WmpAlchemyPreset,

    // AudioLink Demo 11: Cloudy Living Backdrop (GPU HLSL Silk / Pool / Latent)
    cloudy_preset: CloudyBackdropPreset,
    cloudy_mesh_time: f32,
    pool_drops: [[f32; 4]; 8],
    pool_drop_cursor: usize,
    pool_leaves: [[f32; 4]; 6],
    silk_pointer: [f32; 4],
    silk_pull: [f32; 2],
    last_hover_norm: (f32, f32),
    drop_cooldown: f32,

    // AudioLink Demo 8 & 9: Horological ClockworkOrbit & Concert StageLights
    clockwork_gears: [ClockworkGear; 12],
    pendolo_swing_phase: f32,
    pendolo_wave_r: f32,
    pendolo_wave_alpha: f32,
    pendolo_stars: Vec<(f32, f32, f32, f32)>,
    lumiere_motes: Vec<LumiereMote>,
    lumiere_cubes: Vec<LumiereCube>,
    stage_sparks: Vec<StageSpark>,
    stage_spark_cursor: usize,
    stage_spark_cd: f32,
    stage_spark_rng: u32,
    stage_spark_total_emitted: u64,

    // Immersive full-window viewport & floating HUD opacity (for all non-instrument styles)
    immersive_full_rect: Option<RectF>,
    immersive_hud_opacity: f32,

    /// Reusable polyline scratch buffers to eliminate per-frame heap allocations
    scratch_pts_a: Vec<(f32, f32)>,
    scratch_pts_b: Vec<(f32, f32)>,
    pub hit_zones: Vec<VizHitZone>,

    // Phase 3 `.amviz` custom HLSL shader plugins (strictly lazy-allocated)
    custom_viz_plugins_dir_override: Option<PathBuf>,
    custom_viz_guard_dir_override: Option<PathBuf>,
    custom_viz_plugins: Vec<VizPluginDescriptor>,
    custom_viz_scanned: bool,
    custom_viz_last_scan: Option<Instant>,
    active_custom_viz_id: Option<String>,
    custom_viz_source_cache: Option<(String, String, u64)>,
    custom_viz_param_values: HashMap<String, [f32; MAX_VIZ_USER_PARAMS]>,
    custom_viz_gpu: Option<AudioLinkGpu>,
    custom_viz_gpu_failed: bool,
    custom_viz_watcher: Option<VizHotReloadWatcher>,
    custom_viz_cover_srv: Option<ID3D11ShaderResourceView>,
    custom_viz_banner: Option<(String, CustomVizBanner)>,
    custom_viz_drawer_expanded: bool,
    custom_viz_controls: Vec<(RectF, CustomVizControl)>,
    custom_viz_dragging_param: Option<(usize, RectF)>,
    custom_viz_prev_mouse_down: bool,
    custom_viz_last_hover: (f32, f32),
    custom_viz_consume_next_click: bool,
}

#[derive(Clone, Debug)]
enum CustomVizControl {
    SelectPlugin(String),
    ParamSlider { param_idx: usize, track_rect: RectF },
    ResetParams,
    ResetQuarantine(String),
    ToggleDrawer,
    PanelBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CustomVizBanner {
    Error(String),
    Quarantined(String),
}

#[inline]
fn is_custom_viz_safe_mode_bypassed() -> bool {
    #[cfg(feature = "full-app")]
    {
        crate::plugins::safe_mode_policy().bypass_custom_shaders
    }
    #[cfg(not(feature = "full-app"))]
    {
        false
    }
}

fn build_reactor_rods() -> Vec<ReactorRod> {
    let mut rods = Vec::with_capacity(185);
    for gy in -7i32..=7 {
        for gx in -7i32..=7 {
            let r2 = (gx * gx + gy * gy) as f32;
            if r2 <= 53.5 {
                let dist_norm = (r2.sqrt() / 7.32).clamp(0.0, 1.0);
                let angle = (gy as f32).atan2(gx as f32);
                let rod_kind = if (gx + gy * 2).rem_euclid(7) == 0 {
                    1
                } else if (gx * 3 - gy).rem_euclid(11) == 0 {
                    2
                } else if gx == 0 && gy == 0 || (gx.abs() == 3 && gy.abs() == 3) {
                    3
                } else {
                    0
                };
                rods.push(ReactorRod {
                    gx,
                    gy,
                    dist_norm,
                    angle,
                    rod_kind,
                    z: 0.0,
                    vz: 0.0,
                });
            }
        }
    }
    rods.sort_by_key(|r| r.gx + r.gy);
    rods
}

fn build_matrix_pillars() -> Vec<MatrixPillar> {
    let mut matrix_pillars = Vec::with_capacity(37 * 37);
    for gy in -18i32..=18 {
        for gx in -18i32..=18 {
            let r = ((gx * gx + gy * gy) as f32).sqrt();
            let dist_norm = (r / 18.8).clamp(0.0, 1.38);
            let angle = (gy as f32).atan2(gx as f32);
            let hash = ((gx * 73856093) ^ (gy * 19349663)).unsigned_abs();
            let seed = ((hash % 1000) as f32) / 1000.0;
            matrix_pillars.push(MatrixPillar {
                gx,
                gy,
                dist_norm,
                angle,
                seed,
                z: 0.0,
                vz: 0.0,
            });
        }
    }
    matrix_pillars.sort_by_key(|p| p.gx + p.gy);
    matrix_pillars
}

fn build_pendolo_stars() -> Vec<(f32, f32, f32, f32)> {
    let mut pendolo_stars = Vec::with_capacity(64);
    for i in 0..64 {
        let f = i as f32;
        let nx = ((f * 0.754_877).fract()).clamp(0.02, 0.98);
        let ny = ((f * 0.569_840 + 0.13).fract()).clamp(0.03, 0.97);
        let sz = 0.9 + ((i * 5 % 7) as f32) * 0.30;
        let ph = (f * 2.399_963) % TAU;
        pendolo_stars.push((nx, ny, sz, ph));
    }
    pendolo_stars
}

fn build_lumiere_motes() -> Vec<LumiereMote> {
    let mut lumiere_motes = Vec::with_capacity(36);
    for i in 0..36 {
        let f = i as f32;
        lumiere_motes.push(LumiereMote {
            nx: (f * 0.618_034).fract(),
            ny: (f * 0.381_966 + 0.11).fract(),
            vx: (((i * 7 % 11) as f32) - 5.0) * 0.0042,
            vy: -0.012 - ((i * 3 % 7) as f32) * 0.0032,
            size: 1.0 + ((i * 5 % 5) as f32) * 0.40,
            phase: f * 1.91,
        });
    }
    lumiere_motes
}

fn build_lumiere_cubes() -> Vec<LumiereCube> {
    let mut lumiere_cubes = Vec::with_capacity(6);
    const CUBE_LAYOUT: [(f32, f32, f32, f32); 6] = [
        (0.16, 0.38, 0.78, 26.0),
        (0.31, 0.52, 0.62, 22.0),
        (0.45, 0.34, 0.58, 21.0),
        (0.58, 0.54, 0.60, 22.0),
        (0.73, 0.36, 0.68, 24.0),
        (0.85, 0.49, 0.80, 27.0),
    ];
    for (idx, &(nx, ny, depth, size)) in CUBE_LAYOUT.iter().enumerate() {
        let fi = idx as f32;
        lumiere_cubes.push(LumiereCube {
            nx,
            ny,
            depth,
            size,
            rx: fi * 0.71,
            ry: fi * 1.13,
            rz: fi * 0.47,
            vrx: 0.24 + ((idx * 3 % 5) as f32) * 0.06,
            vry: 0.32 + ((idx * 7 % 5) as f32) * 0.07,
            vrz: 0.14 + ((idx * 2 % 4) as f32) * 0.04,
            bob_phase: fi * 1.45,
            zone: idx % 4,
        });
    }
    lumiere_cubes
}

static EMPTY_AUDIOLINK_BUS: OnceLock<AudioLinkBus> = OnceLock::new();

impl Default for VisualizerState {
    fn default() -> Self {
        // Strictly zero-overhead construction: do NOT spawn background HLSL shader prewarm or
        // allocate 5.5+ MB WmpAlchemyEngine / AudioLinkBus / Reactor buffers at app startup.
        Self {
            style: VizStyle::AudioInspector,
            reactor_sub_style: 0,
            time_sec: 0.0,
            last_dt_sec: 1.0 / 60.0,
            ambient_phase: 0.0,
            silk_phase: 0.0,
            ambient_blend: 0.0,
            inertia_bass: 0.0,
            inertia_mid: 0.0,
            inertia_high: 0.0,
            inertia_beat_pulse: 0.0,
            inertia_groove: 0.0,
            inertia_bpm_norm: 0.0,
            inertia_spec_64: [0.0; 64],
            inertia_radial_120: [0.0; 120],
            inertia_spec_32: [0.0; 32],
            last_reduce_motion: false,
            soundstage_surface: SoundstagePhosphorSurface::new(),
            soundfield_lab: SoundfieldLabState::new(),
            soundstage_multicolor: false,
            soundstage_gain: 1.28,
            soundstage_rms_ema: 0.18,
            adaptive_max_hz: 24_000.0,
            smooth_lvl_l: 0.0,
            smooth_lvl_r: 0.0,
            wave_fade: 0.0,
            last_wave_l: Vec::new(),
            last_wave_r: Vec::new(),
            soundstage_arcs_cache: (0, 0, 0, [Vec::new(), Vec::new(), Vec::new()]),
            osu_bars: [0.0; 200],
            osu_index_offset: 0,
            osu_update_acc: 0.0,
            osu_rot: 0.0,
            emblem_scale: 1.0,
            osu_tri_scroll_bg: 0.0,
            osu_tri_scroll_disc: 0.0,
            osu_tri_vel: 0.50,
            osu_amp_scale: 1.0,
            osu_hover_scale: 1.0,
            osu_hover_vel: 0.0,
            osu_drag_offset: [0.0, 0.0],
            osu_drag_vel: [0.0, 0.0],
            osu_dragging: false,
            osu_ripple_age: 10.0,
            osu_impact_age: 10.0,
            osu_flash_alpha: 0.0,
            osu_vis_alpha: 0.50,
            osu_beat_count: 0,
            osu_prev_beat_phase: 0.0,
            osu_prev_audible: false,
            osu_kiai_blend: 0.0,
            osu_bpm_beat_pulse: 0.0,
            osu_tri_audiolink: true,
            osu_last_accent: Color::rgb(255, 102, 171),
            osu_stage_bursts: vec![OsuStageBurstParticle::INACTIVE; OSU_STAGE_BURST_POOL],
            osu_stage_burst_cursor: 0,
            osu_stage_burst_rng: 0x050B_0571,
            osu_prev_chorus_active: false,
            osu_chorus_entry_window_sec: 0.0,
            osu_chorus_burst_fired: false,
            osu_al_3band_surge_mem_sec: 0.0,
            osu_stage_burst_count: 0,
            audiolink_bus: None,
            audiolink_demo: AudioLinkDemo::CurvedStage,
            curved_stage_bg: CurvedStageBg::ColorChordWave,
            curved_stage_3d_unavailable: false,
            audiolink_time: 0.0,
            audiolink_last_accent: Color::rgb(255, 62, 118),
            shader_loading_key: None,
            shader_loading_started: None,
            shader_reveal_key: None,
            shader_reveal_alpha: 1.0,
            shader_compiling_active: false,
            rods: Vec::new(),
            matrix_pillars: Vec::new(),
            reactor_agc: 0.24,
            broadband_ema: 0.0,
            bass_ema: 0.0,
            mid_ema: 0.0,
            high_ema: 0.0,
            shockwave_radius: 2.0,
            shockwave_strength: 0.0,
            matrix_kick_cd: 0.0,
            flux_cooldown_sec: 0.0,
            onset_counter: 0,
            elena_ring_cache: (0, 0, 0, 0, Vec::new()),
            last_matrix_drawn_count: 0,
            wmp_alchemy: None,
            wmp_alchemy_preset: WmpAlchemyPreset::Random,
            cloudy_preset: CloudyBackdropPreset::Silk,
            cloudy_mesh_time: 0.0,
            pool_drops: [[0.0; 4]; 8],
            pool_drop_cursor: 0,
            pool_leaves: [
                [0.18, 0.24, 0.62, 0.048],
                [0.82, 0.58, 2.85, 0.056],
                [0.44, 0.84, 5.15, 0.064],
                [0.68, 0.19, 4.05, 0.050],
                [0.29, 0.66, 1.48, 0.044],
                [0.74, 0.82, 3.62, 0.052],
            ],
            silk_pointer: [0.0; 4],
            silk_pull: [0.0; 2],
            last_hover_norm: (0.0, 0.0),
            drop_cooldown: 0.0,
            clockwork_gears: default_clockwork_gears(),
            pendolo_swing_phase: 0.0,
            pendolo_wave_r: 2.0,
            pendolo_wave_alpha: 0.0,
            pendolo_stars: Vec::new(),
            lumiere_motes: Vec::new(),
            lumiere_cubes: Vec::new(),
            stage_sparks: Vec::new(),
            stage_spark_cursor: 0,
            stage_spark_cd: 0.0,
            stage_spark_rng: 0x5EED_CAFE,
            stage_spark_total_emitted: 0,
            immersive_full_rect: None,
            immersive_hud_opacity: 1.0,
            scratch_pts_a: Vec::with_capacity(256),
            scratch_pts_b: Vec::with_capacity(256),
            hit_zones: Vec::with_capacity(24),
            custom_viz_plugins_dir_override: None,
            custom_viz_guard_dir_override: None,
            custom_viz_plugins: Vec::new(),
            custom_viz_scanned: false,
            custom_viz_last_scan: None,
            active_custom_viz_id: None,
            custom_viz_source_cache: None,
            custom_viz_param_values: HashMap::new(),
            custom_viz_gpu: None,
            custom_viz_gpu_failed: false,
            custom_viz_watcher: None,
            custom_viz_cover_srv: None,
            custom_viz_banner: None,
            custom_viz_drawer_expanded: true,
            custom_viz_controls: Vec::new(),
            custom_viz_dragging_param: None,
            custom_viz_prev_mouse_down: false,
            custom_viz_last_hover: (-1.0, -1.0),
            custom_viz_consume_next_click: false,
        }
    }
}

pub const INSPECTOR_HEADER_FONT_SIZE: f32 = 11.0;

pub fn inspector_detected_header_avail_w(det_card_w: f32) -> f32 {
    (det_card_w - 146.0 - 14.0 - 6.0).max(56.0)
}

pub fn format_inspector_detected_header(
    active_signal: bool,
    confidence_pct: u8,
    avail_width_dip: f32,
) -> String {
    if !active_signal {
        return "静音待命".to_string();
    }
    if avail_width_dip >= 120.0 {
        format!("实测 · 置信度 {confidence_pct}%")
    } else {
        format!("实测 · {confidence_pct}%")
    }
}

/// Formats the restrained 3-line Apple-style copy for the "应有音质" card:
/// Line 1: `Playing` / `Paused` / `Idle`
/// Line 2: `高解析度无损` / `无损` / `杜比全景声` / `高质量 AAC`
/// Line 3: `24-bit / 192 kHz · ALAC  @5440 kbps`
pub fn format_expected_quality_lines(
    playback_status: &str,
    expected_specs: Option<&StreamAudioSpecs>,
    expected_badge: Option<&str>,
    prefs: &AudioPrefs,
    snap: &LiveVisualizerSnapshot,
) -> (String, String, String) {
    let status_line = match playback_status {
        "Playing" => "Playing",
        "Paused" => "Paused",
        _ => {
            if snap.active_signal {
                "Playing"
            } else {
                "Idle"
            }
        }
    }
    .to_string();

    if let Some(sp) = expected_specs {
        let is_alac = sp.codec.eq_ignore_ascii_case("ALAC");
        let is_atmos = sp.codec.contains("EC-3")
            || sp.codec.contains("AC-4")
            || sp.tier_label.contains("全景声");
        let is_hires_eff = is_alac
            && (sp.sample_rate_hz > 48_000
                || (sp.hires_catalog_trait
                    && prefs.lossless_enabled
                    && prefs.streaming_audio_quality >= 20));

        let tier_line = if is_atmos {
            "杜比全景声"
        } else if is_hires_eff {
            "高解析度无损"
        } else if is_alac {
            "无损"
        } else if sp.codec.contains("40.5") {
            "高效 AAC"
        } else {
            "高质量 AAC"
        }
        .to_string();

        let codec_short = if is_alac {
            "ALAC"
        } else if is_atmos {
            "Atmos"
        } else if sp.codec.contains("40.5") {
            "HE-AAC"
        } else {
            "AAC"
        };

        let eff_sr_hz = if sp.hires_catalog_trait
            && sp.sample_rate_hz <= 48_000
            && prefs.lossless_enabled
            && prefs.streaming_audio_quality >= 20
            && is_alac
            && snap.cutoff_hz > 25_000.0
            && snap.sample_rate > 48_000
        {
            snap.sample_rate.min(192_000)
        } else {
            sp.sample_rate_hz
        };

        let sr_khz = (eff_sr_hz as f32) / 1000.0;
        let sr_str = if sp.hires_catalog_trait
            && eff_sr_hz <= 48_000
            && prefs.lossless_enabled
            && prefs.streaming_audio_quality >= 20
            && is_alac
        {
            "96–192 kHz".to_string()
        } else if (sr_khz - sr_khz.round()).abs() < 0.05 {
            format!("{:.0} kHz", sr_khz)
        } else {
            format!("{:.1} kHz", sr_khz)
        };

        let bd_prefix = sp
            .bit_depth
            .map(|b| format!("{b}-bit / "))
            .unwrap_or_default();

        let eff_kbps = if eff_sr_hz > sp.sample_rate_hz && is_alac {
            let bd = sp.bit_depth.unwrap_or(24) as u32;
            ((eff_sr_hz * bd * 2) / 1000) * 58 / 100
        } else {
            sp.bitrate_kbps
        };

        let spec_line = if eff_kbps > 0 {
            format!("{bd_prefix}{sr_str} · {codec_short}  @{eff_kbps} kbps")
        } else {
            format!("{bd_prefix}{sr_str} · {codec_short}")
        };

        (status_line, tier_line, spec_line)
    } else {
        let (tier_line, fallback_spec) = if prefs.dolby_atmos_setting == 20 {
            ("杜比全景声", "48 kHz · Atmos")
        } else if !prefs.lossless_enabled {
            ("高质量 AAC", "44.1 kHz · AAC  @256 kbps")
        } else if prefs.streaming_audio_quality >= 20 {
            ("高解析度无损", "24-bit / 192 kHz · ALAC")
        } else {
            ("无损", "24-bit / 48 kHz · ALAC")
        };
        let spec_line = expected_badge
            .filter(|b| !b.trim().is_empty())
            .map(|b| format!("{b} · {fallback_spec}"))
            .unwrap_or_else(|| fallback_spec.to_string());
        (status_line, tier_line.to_string(), spec_line)
    }
}

impl VisualizerState {
    /// Applies local UI state mutations for a [`VizHitAction`]. Shared by both `AppUi` and
    /// standalone `AM-Light-Viz` so preset cycling and reset clearing stay 100% consistent.
    pub fn apply_local_action(&mut self, action: &VizHitAction) -> bool {
        match *action {
            VizHitAction::SelectStyle(st) => {
                if self.style != st {
                    self.style = st;
                    self.shader_loading_key = None;
                    self.shader_loading_started = None;
                    self.shader_compiling_active = false;
                    if st != VizStyle::AudioLink {
                        self.release_audiolink_resources();
                    }
                }
                true
            }
            VizHitAction::CycleWmpAlchemyPreset => {
                self.wmp_alchemy_preset = self.wmp_alchemy_preset.next();
                if let Some(ref mut eng) = self.wmp_alchemy {
                    eng.set_preset(self.wmp_alchemy_preset);
                }
                true
            }
            VizHitAction::CycleCloudyBackdropPreset => {
                self.cloudy_preset = self.cloudy_preset.next();
                true
            }
            VizHitAction::CycleAudioLinkDemo => {
                if self.try_handle_custom_viz_action_click() {
                    return true;
                }
                self.active_custom_viz_id = None;
                self.audiolink_demo = self.audiolink_demo.next();
                self.release_inactive_audiolink_demo_resources();
                true
            }
            VizHitAction::SelectAudioLinkDemo(demo) => {
                if self.try_handle_custom_viz_action_click() {
                    return true;
                }
                self.active_custom_viz_id = None;
                self.audiolink_demo = demo;
                self.release_inactive_audiolink_demo_resources();
                true
            }
            VizHitAction::CycleCurvedStageBg => {
                if self.try_handle_custom_viz_action_click() {
                    return true;
                }
                let next = self.curved_stage_bg.next();
                self.set_curved_stage_bg(next);
                true
            }
            VizHitAction::ToggleReactorSubStyle => {
                if self.try_handle_custom_viz_action_click() {
                    return true;
                }
                self.reactor_sub_style = (self.reactor_sub_style + 1) % 2;
                true
            }
            VizHitAction::ToggleSoundstageColorMode => {
                self.soundstage_multicolor = !self.soundstage_multicolor;
                true
            }
            VizHitAction::ToggleKiaiDetectorMode => {
                let next = crate::audio_viz::get_kiai_detector_mode().toggle();
                crate::audio_viz::set_kiai_detector_mode(next);
                true
            }
            VizHitAction::ToggleKiaiSensitivity => {
                let next = crate::audio_viz::get_kiai_sensitivity().toggle();
                crate::audio_viz::set_kiai_sensitivity(next);
                true
            }
            VizHitAction::ToggleOsuTriAudioLink => {
                self.osu_tri_audiolink = !self.osu_tri_audiolink;
                true
            }
            VizHitAction::InspectorReset => {
                self.soundstage_surface.clear();
                self.soundfield_lab.clear();
                self.clear_osu_stage_bursts();
                self.adaptive_max_hz = 24_000.0;
                true
            }
            _ => false,
        }
    }

    pub fn wmp_alchemy_preset(&self) -> WmpAlchemyPreset {
        self.wmp_alchemy_preset
    }

    pub fn cloudy_backdrop_preset(&self) -> CloudyBackdropPreset {
        self.cloudy_preset
    }

    pub fn audiolink_demo(&self) -> AudioLinkDemo {
        self.audiolink_demo
    }

    pub fn set_audiolink_demo(&mut self, demo: AudioLinkDemo) {
        self.active_custom_viz_id = None;
        self.audiolink_demo = demo;
        self.release_inactive_audiolink_demo_resources();
    }

    #[inline]
    pub fn curved_stage_bg(&self) -> CurvedStageBg {
        self.curved_stage_bg
    }

    #[inline]
    pub fn set_curved_stage_bg(&mut self, bg: CurvedStageBg) {
        self.curved_stage_bg = bg;
        self.ensure_audiolink_bus_mut().set_curved_stage_bg(bg);
    }

    #[inline]
    pub fn audiolink_bus(&self) -> &AudioLinkBus {
        self.audiolink_bus
            .as_deref()
            .unwrap_or_else(|| EMPTY_AUDIOLINK_BUS.get_or_init(AudioLinkBus::new))
    }

    #[inline]
    fn ensure_audiolink_bus_mut(&mut self) -> &mut AudioLinkBus {
        let bg = self.curved_stage_bg;
        self.audiolink_bus.get_or_insert_with(|| {
            let mut bus = Box::new(AudioLinkBus::new());
            bus.set_curved_stage_bg(bg);
            bus
        })
    }

    #[inline]
    fn ensure_wmp_alchemy_mut(&mut self) -> &mut WmpAlchemyEngine {
        let preset = self.wmp_alchemy_preset;
        self.wmp_alchemy
            .get_or_insert_with(|| WmpAlchemyEngine::new(preset))
    }

    #[inline]
    fn ensure_reactor_rods(&mut self) {
        if self.rods.is_empty() {
            self.rods = build_reactor_rods();
        }
    }

    #[inline]
    fn ensure_matrix_pillars(&mut self) {
        if self.matrix_pillars.is_empty() {
            self.matrix_pillars = build_matrix_pillars();
        }
    }

    #[inline]
    fn ensure_pendolo_stars(&mut self) {
        if self.pendolo_stars.is_empty() {
            self.pendolo_stars = build_pendolo_stars();
        }
    }

    #[inline]
    fn ensure_stage_lights_state(&mut self) {
        if self.lumiere_motes.is_empty() {
            self.lumiere_motes = build_lumiere_motes();
        }
        if self.lumiere_cubes.is_empty() {
            self.lumiere_cubes = build_lumiere_cubes();
        }
        if self.stage_sparks.is_empty() {
            self.stage_sparks = vec![StageSpark::INACTIVE; 160];
        }
    }

    /// Drops inactive AudioLink sub-demo CPU buffers immediately on demo switch (e.g. frees the
    /// 5.51 MB `WmpAlchemyEngine` as soon as the user leaves WMP Alchemy).
    pub fn release_inactive_audiolink_demo_resources(&mut self) {
        let custom_active = self.active_custom_viz_id.is_some();
        if custom_active || self.audiolink_demo != AudioLinkDemo::WmpAlchemy {
            self.wmp_alchemy = None;
        }
        if custom_active || self.audiolink_demo != AudioLinkDemo::ReactorCore {
            self.rods = Vec::new();
            self.matrix_pillars = Vec::new();
            self.elena_ring_cache = (0, 0, 0, 0, Vec::new());
        }
        if custom_active || self.audiolink_demo != AudioLinkDemo::StageLights {
            self.lumiere_motes = Vec::new();
            self.lumiere_cubes = Vec::new();
            self.stage_sparks = Vec::new();
        }
        if custom_active || self.audiolink_demo != AudioLinkDemo::ClockworkOrbit {
            self.pendolo_stars = Vec::new();
        }
        if !custom_active {
            self.drop_custom_viz_runtime_resources();
        }
    }

    fn drop_custom_viz_runtime_resources(&mut self) {
        if let Some(ref mut gpu) = self.custom_viz_gpu {
            gpu.release_custom_resources();
        }
        self.custom_viz_gpu = None;
        self.custom_viz_watcher = None;
        self.custom_viz_source_cache = None;
        self.custom_viz_banner = None;
        self.custom_viz_dragging_param = None;
    }

    /// Releases all AudioLink-owned CPU allocations when leaving AudioLink mode.
    /// Keeps `audiolink_bus` only while `OsuCircle` actively reads its 4-band bus.
    pub fn release_audiolink_resources(&mut self) {
        self.drop_custom_viz_runtime_resources();
        self.custom_viz_controls.clear();
        self.wmp_alchemy = None;
        self.rods = Vec::new();
        self.matrix_pillars = Vec::new();
        self.elena_ring_cache = (0, 0, 0, 0, Vec::new());
        self.pendolo_stars = Vec::new();
        self.lumiere_motes = Vec::new();
        self.lumiere_cubes = Vec::new();
        self.stage_sparks = Vec::new();
        if self.style != VizStyle::OsuCircle {
            self.audiolink_bus = None;
        }
        self.shader_loading_key = None;
        self.shader_loading_started = None;
        self.shader_reveal_key = None;
        self.shader_reveal_alpha = 1.0;
        self.shader_compiling_active = false;
    }

    /// Releases all AudioLink & Visualizer CPU state on leaving `PageRoute::Visualizer`,
    /// opening Lyrics overlay, entering Minimal Mode, or minimizing the window.
    pub fn release_all_resources(&mut self) {
        self.drop_custom_viz_runtime_resources();
        self.custom_viz_controls.clear();
        self.wmp_alchemy = None;
        self.audiolink_bus = None;
        self.rods = Vec::new();
        self.matrix_pillars = Vec::new();
        self.elena_ring_cache = (0, 0, 0, 0, Vec::new());
        self.pendolo_stars = Vec::new();
        self.lumiere_motes = Vec::new();
        self.lumiere_cubes = Vec::new();
        self.stage_sparks = Vec::new();
        self.shader_loading_key = None;
        self.shader_loading_started = None;
        self.shader_reveal_key = None;
        self.shader_reveal_alpha = 1.0;
        self.shader_compiling_active = false;
        self.hit_zones.clear();
        crate::audio_viz::set_active_viz_style_inspector(false);
        crate::audio_viz::set_active_viz_style_soundfield(false);
        crate::audio_viz::set_active_viz_style_osu_circle(false);
    }

    /// Returns `true` if any AudioLink CPU engine or buffer is currently allocated in RAM.
    #[inline]
    pub fn has_allocated_audiolink_state(&self) -> bool {
        self.wmp_alchemy.is_some()
            || self.audiolink_bus.is_some()
            || !self.rods.is_empty()
            || !self.matrix_pillars.is_empty()
            || !self.pendolo_stars.is_empty()
            || !self.lumiere_motes.is_empty()
            || !self.lumiere_cubes.is_empty()
            || !self.stage_sparks.is_empty()
            || self.custom_viz_gpu.is_some()
            || self.custom_viz_watcher.is_some()
    }

    /// Returns `true` if the 5.51 MB WMP Alchemy CPU buffer is currently allocated.
    #[inline]
    pub fn has_allocated_wmp_alchemy(&self) -> bool {
        self.wmp_alchemy.is_some()
    }

    /// Returns `true` while an asynchronous GPU shader compile is in flight for the visible style.
    #[inline]
    pub fn is_shader_compiling(&self) -> bool {
        self.shader_compiling_active
    }

    /// Returns `true` while a freshly compiled GPU visualizer is smoothly fading in.
    #[inline]
    pub fn has_shader_reveal_motion(&self) -> bool {
        self.shader_reveal_alpha < 0.998
    }

    #[inline]
    pub fn osu_tri_audiolink(&self) -> bool {
        self.osu_tri_audiolink
    }

    #[inline]
    pub fn set_osu_tri_audiolink(&mut self, enabled: bool) {
        self.osu_tri_audiolink = enabled;
    }

    #[inline]
    pub fn osu_stage_burst_count(&self) -> u64 {
        self.osu_stage_burst_count
    }

    #[inline]
    pub fn osu_active_stage_burst_particles(&self) -> usize {
        self.osu_stage_bursts.iter().filter(|p| p.active).count()
    }

    fn clear_osu_stage_bursts(&mut self) {
        for p in &mut self.osu_stage_bursts {
            p.active = false;
        }
        self.osu_prev_chorus_active = false;
        self.osu_chorus_entry_window_sec = 0.0;
        self.osu_chorus_burst_fired = false;
        self.osu_al_3band_surge_mem_sec = 0.0;
    }

    fn spawn_osu_stage_burst(&mut self) {
        let pool_len = self.osu_stage_bursts.len().max(1);
        let mut next_u01 = || -> f32 {
            let mut x = self.osu_stage_burst_rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.osu_stage_burst_rng = if x == 0 { 0x9E37_79B9 } else { x };
            (self.osu_stage_burst_rng as f32) / (u32::MAX as f32)
        };

        // 72 particles split evenly across bottom-left and bottom-right corner fountain cannons
        const BURST_PER_SIDE: usize = 36;
        for side in 0..2usize {
            let is_left = side == 0;
            for k in 0..BURST_PER_SIDE {
                let r1 = next_u01();
                let r2 = next_u01();
                let r3 = next_u01();
                let r4 = next_u01();

                let nx = if is_left {
                    0.04 + r1 * 0.10
                } else {
                    0.86 + r1 * 0.10
                };
                let speed_x = 0.18 + r2 * 0.44;
                let vx = if is_left { speed_x } else { -speed_x };
                let vy = -(0.78 + r3 * 0.62);
                let shape = match k % 5 {
                    0 | 1 => 0, // equilateral triangle (hollow / filled)
                    2 | 3 => 1, // 4-pt star / diamond with white core
                    _ => 2,     // velocity-aligned glowing spark streak
                };
                let filled = (k % 2) == 0;
                let color_idx = if shape == 2 && r4 > 0.65 {
                    4
                } else {
                    ((k + side * 2) % OSU_BURST_PALETTE.len()) as u8
                };

                let slot = self.osu_stage_burst_cursor % pool_len;
                self.osu_stage_burst_cursor = (slot + 1) % pool_len;
                self.osu_stage_bursts[slot] = OsuStageBurstParticle {
                    active: true,
                    nx,
                    ny: 1.02,
                    vx,
                    vy,
                    rot: r4 * TAU,
                    vrot: (r2 - 0.5) * 7.6,
                    age: 0.0,
                    life: 1.05 + r3 * 0.72,
                    size: 5.5 + r4 * 7.5,
                    shape,
                    filled,
                    color_idx,
                };
            }
        }
    }

    pub fn set_immersive_viewport(&mut self, full_window: RectF, hud_opacity: f32) {
        self.immersive_full_rect = Some(full_window);
        self.immersive_hud_opacity = if hud_opacity.is_finite() {
            hud_opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    #[inline]
    pub fn soundstage_centroid_pan(&self) -> f32 {
        self.soundfield_lab.rose_centroid_pan
    }

    #[inline]
    pub fn osu_disc_radius_norm(&self) -> f32 {
        (0.315 * self.emblem_scale * self.osu_amp_scale * self.osu_hover_scale).clamp(0.20, 0.42)
    }

    #[inline]
    pub fn osu_kiai_blend(&self) -> f32 {
        self.osu_kiai_blend
    }

    #[inline]
    pub fn audiolink_stage_spark_stats(&self) -> (usize, u64) {
        let active = self.stage_sparks.iter().filter(|s| s.active).count();
        (active, self.stage_spark_total_emitted)
    }

    #[inline]
    pub fn audiolink_clockwork_stats(&self) -> (f32, f32) {
        let mean_omega = self.clockwork_gears.iter().map(|g| g.omega).sum::<f32>()
            / (self.clockwork_gears.len() as f32);
        let outer_count = self.clockwork_gears.iter().filter(|g| g.tier > 0).count().max(1) as f32;
        let mean_outer_vis = self
            .clockwork_gears
            .iter()
            .filter(|g| g.tier > 0)
            .map(|g| g.visibility)
            .sum::<f32>()
            / outer_count;
        (mean_omega, mean_outer_vis)
    }

    /// Exposes `(band_corr, band_width_pct, band_balance)` for Soundfield Lab verification.
    pub fn soundfield_band_metrics(&self) -> ([f32; 5], [f32; 5], [f32; 5]) {
        (
            self.soundfield_lab.band_corr,
            self.soundfield_lab.band_width,
            self.soundfield_lab.band_balance,
        )
    }

    /// Exposes `(max_energy, lit_pixels)` of the 360-degree Lissajous pinpoint surface.
    pub fn soundfield_lissajous_stats(&self) -> (f32, usize) {
        (
            self.soundfield_lab.lissajous.max_energy,
            self.soundfield_lab.lissajous.lit_pixels,
        )
    }

    /// Returns count of lit pixels currently inside the 160x112 stereo azimuth pan waterfall.
    pub fn soundfield_pan_waterfall_non_zero(&self) -> usize {
        self.soundfield_lab.pan_wf.non_zero_alpha_count()
    }

    /// Returns `(mean_lift_px, max_lift_px)` across all 3D Luminescent Matrix Core pillars.
    pub fn matrix_pillar_stats(&self) -> (f32, f32) {
        if self.matrix_pillars.is_empty() {
            return (0.0, 0.0);
        }
        let mut sum = 0.0f32;
        let mut max_z = 0.0f32;
        for p in &self.matrix_pillars {
            sum += p.z;
            if p.z > max_z {
                max_z = p.z;
            }
        }
        (sum / (self.matrix_pillars.len() as f32), max_z)
    }

    /// Returns total count of 3D Matrix Core cuboids (`37x37 = 1,369`).
    pub fn matrix_pillar_count(&self) -> usize {
        if self.matrix_pillars.is_empty() {
            37 * 37
        } else {
            self.matrix_pillars.len()
        }
    }

    /// Returns the number of active 3D Matrix Core cuboids selected for rendering (`<= 361`).
    pub fn matrix_render_active_count(&self) -> usize {
        self.matrix_pillars
            .iter()
            .filter(|p| (p.gx & 1) == 0 && (p.gy & 1) == 0 && !(p.dist_norm > 1.12 && p.z < 0.8))
            .count()
    }

    /// Returns `(lit_pixel_count_capped, smooth_lvl_l, smooth_lvl_r)` for Soundstage verification.
    pub fn soundstage_stats(&self) -> (usize, f32, f32) {
        (
            self.soundstage_surface.lit_pixels.min(420),
            self.smooth_lvl_l,
            self.smooth_lvl_r,
        )
    }

    /// Exposes `(sx, sy, energy)` of lit phosphor pixels in fixed coordinate order.
    pub fn phosphor_dots_snapshot(&self) -> Vec<(f32, f32, f32)> {
        self.soundstage_surface.snapshot_lit_coords()
    }

    pub fn soundstage_max_energy(&self) -> f32 {
        self.soundstage_surface.max_energy
    }

    pub fn adaptive_display_max_hz(&self) -> f32 {
        self.adaptive_max_hz
    }

    pub fn soundstage_gain_value(&self) -> f32 {
        self.soundstage_gain
    }

    pub fn soundstage_band_counts(&self) -> [usize; 5] {
        self.soundstage_surface.band_inject_counts
    }

    /// Returns `(mean_lift_px, max_lift_px, std_dev_lift_px)` across all RBMK reactor rods.
    pub fn rod_lift_stats(&self) -> (f32, f32, f32) {
        if self.rods.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let n = self.rods.len() as f32;
        let mut sum = 0.0f32;
        let mut max_z = 0.0f32;
        for r in &self.rods {
            sum += r.z;
            if r.z > max_z {
                max_z = r.z;
            }
        }
        let mean = sum / n;
        let var = self
            .rods
            .iter()
            .map(|r| {
                let d = r.z - mean;
                d * d
            })
            .sum::<f32>()
            / n;
        (mean, max_z, var.sqrt())
    }

    /// Continuous slow ambient phase in radians (`[0, 2π * 1024)`), advancing smoothly
    /// during silence unless `snap.paused` or `reduce_motion` is active.
    #[inline]
    pub fn ambient_phase(&self) -> f32 {
        self.ambient_phase
    }

    /// Continuous integrated forward-advancing phase for Cloudy Living Backdrop & motion ribbons.
    #[inline]
    pub fn silk_phase(&self) -> f32 {
        self.silk_phase
    }

    /// Smooth idle-to-ambient crossfade weight (`0.0..=1.0`).
    #[inline]
    pub fn ambient_blend(&self) -> f32 {
        self.ambient_blend
    }

    /// Exponentially decaying audio inertia energies `(bass, mid, high, beat_pulse)`.
    #[inline]
    pub fn inertia_energies(&self) -> (f32, f32, f32, f32) {
        (
            self.inertia_bass,
            self.inertia_mid,
            self.inertia_high,
            self.inertia_beat_pulse,
        )
    }

    /// Exposes `(osu_rot_rad, emblem_scale, tri_scroll_bg_fract)` for continuity checks.
    #[inline]
    pub fn osu_motion_snapshot(&self) -> (f32, f32, f32) {
        (self.osu_rot, self.emblem_scale, self.osu_tri_scroll_bg.fract())
    }

    /// Evaluates a subtle, organic, low-amplitude harmonic breathing floor at `u` in `0.0..=1.0`.
    /// Returns `0.0` cleanly whenever `reduce_motion` is active.
    #[inline]
    pub fn eval_ambient_ripple(&self, u: f32) -> f32 {
        if self.last_reduce_motion || self.ambient_blend <= 1e-5 {
            return 0.0;
        }
        let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 };
        let p = self.ambient_phase;
        let w1 = (u * 4.0 * PI - p * 1.25).sin() * 0.5 + 0.5;
        let w2 = (u * 7.0 * PI + p * 0.78).cos() * 0.5 + 0.5;
        self.ambient_blend * (0.022 + 0.036 * w1 + 0.018 * w2)
    }

    /// Returns `true` when the active visualizer style should continue scheduling smooth ambient
    /// frames even with zero audio and zero mouse movement (respecting `reduce_motion`).
    #[inline]
    pub fn wants_ambient_frame(&self, reduce_motion: bool) -> bool {
        !reduce_motion
    }

    pub fn has_settling_motion(&self) -> bool {
        match self.style {
            VizStyle::AudioInspector => {
                self.soundstage_surface.max_energy > 0.005
                    || self.smooth_lvl_l > 0.006
                    || self.smooth_lvl_r > 0.006
                    || self.wave_fade > 0.01
                    || self.inertia_spec_32.iter().any(|&v| v > 0.008)
            }
            VizStyle::SoundfieldLab => {
                self.soundstage_surface.max_energy > 0.005
                    || self.smooth_lvl_l > 0.006
                    || self.smooth_lvl_r > 0.006
                    || self.soundfield_lab.has_settling()
            }
            VizStyle::OsuCircle => {
                let ambient_rest = if self.last_reduce_motion {
                    1.0
                } else {
                    1.0 + 0.014 * (self.ambient_phase * 0.92).sin() * self.ambient_blend
                };
                self.osu_ripple_age < 0.52
                    || self.osu_impact_age < 0.46
                    || self.osu_flash_alpha > 0.01
                    || self.osu_kiai_blend > 0.01
                    || self.osu_bpm_beat_pulse > 0.01
                    || (self.osu_vis_alpha - 0.50).abs() > 0.012
                    || (self.emblem_scale - ambient_rest).abs() > 0.006
                    || self.inertia_bass > 0.006
                    || self.inertia_beat_pulse > 0.006
                    || self.osu_bars.iter().any(|&v| v > 0.008)
                    || self.osu_stage_bursts.iter().any(|p| p.active)
            }
            VizStyle::AudioLink => {
                if self.active_custom_viz_id.is_some() {
                    self.custom_viz_watcher
                        .as_ref()
                        .is_some_and(|w| w.has_pending_dirty())
                        || self.shader_compiling_active
                        || self.inertia_bass > 0.006
                        || self.inertia_mid > 0.006
                        || self.inertia_high > 0.006
                } else if self.audiolink_demo == AudioLinkDemo::ReactorCore {
                    if self.reactor_sub_style == 0 {
                        self.matrix_pillars
                            .iter()
                            .any(|p| p.z > 0.05 || p.vz.abs() > 0.25)
                    } else {
                        self.rods.iter().any(|r| r.z > 0.05 || r.vz.abs() > 0.25)
                    }
                } else {
                    self.inertia_bass > 0.006
                        || self.inertia_mid > 0.006
                        || self.inertia_high > 0.006
                        || self.inertia_beat_pulse > 0.006
                        || self.pendolo_wave_alpha > 0.01
                        || self.stage_sparks.iter().any(|s| s.active)
                        || (self.audiolink_demo == AudioLinkDemo::WmpAlchemy
                            && self.inertia_spec_64.iter().any(|&v| v > 0.008))
                }
            }
        }
    }

    /// Steps ALL visualizer subsystems (used by unit tests verifying multiple styles on a single `VisualizerState`).
    pub fn step(&mut self, snap: &LiveVisualizerSnapshot, dt_sec: f32, reduce_motion: bool) {
        self.step_impl(snap, dt_sec, reduce_motion, true);
    }

    /// Production hot-path stepper: steps ONLY the active `self.style` (and active Reactor sub-style).
    pub fn step_active(&mut self, snap: &LiveVisualizerSnapshot, dt_sec: f32, reduce_motion: bool) {
        crate::audio_viz::set_active_viz_style_inspector(self.style == VizStyle::AudioInspector);
        crate::audio_viz::set_active_viz_style_soundfield(self.style == VizStyle::SoundfieldLab);
        crate::audio_viz::set_active_viz_style_osu_circle(self.style == VizStyle::OsuCircle);
        self.step_impl(snap, dt_sec, reduce_motion, false);
    }

    fn step_impl(
        &mut self,
        snap: &LiveVisualizerSnapshot,
        dt_sec: f32,
        reduce_motion: bool,
        step_all_styles: bool,
    ) {
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.001, 0.05)
        } else {
            1.0 / 60.0
        };
        self.last_dt_sec = dt;
        self.last_reduce_motion = reduce_motion;
        if self.shader_reveal_alpha < 1.0 {
            if reduce_motion {
                self.shader_reveal_alpha = 1.0;
            } else {
                self.shader_reveal_alpha = (self.shader_reveal_alpha + dt / 0.22).min(1.0);
            }
        }
        if snap.paused {
            return;
        }
        self.time_sec = (self.time_sec + dt) % 10_000.0;
        if !reduce_motion {
            self.ambient_phase = (self.ambient_phase + dt * 0.85) % (TAU * 1024.0);
        }

        #[inline]
        fn clean_unit(v: f32) -> f32 {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
        #[inline]
        fn clean_wave(v: f32) -> f32 {
            if v.is_finite() {
                v.clamp(-1.5, 1.5)
            } else {
                0.0
            }
        }

        // Volume-independent audibility gate: trust `CanonicalVizStream`'s -78.4 / -86 dBFS hysteresis gate!
        let is_audible = snap.active_signal;

        let spec_peak = snap.spectrum_64[4..58]
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0f32, f32::max);

        // Smooth exponential inertia envelopes (~1.8–2.2s release instead of instant drop on silence)
        let atk_k = (1.0 - (-18.0 * dt).exp()).clamp(0.05, 1.0);
        let rel_k = (1.0 - (-1.18 * dt).exp()).clamp(0.004, 1.0);
        let smooth_follow = |cur: &mut f32, target: f32| {
            let k = if target > *cur { atk_k } else { rel_k };
            *cur += (target - *cur) * k;
            if target == 0.0 && *cur < 1e-5 {
                *cur = 0.0;
            }
        };

        let in_bass = if is_audible {
            clean_unit(snap.bass_energy)
        } else {
            0.0
        };
        let in_mid = if is_audible {
            clean_unit(snap.mid_energy)
        } else {
            0.0
        };
        let in_high = if is_audible {
            clean_unit(snap.high_energy)
        } else {
            0.0
        };
        let in_beat = if is_audible {
            clean_unit(snap.beat_pulse)
        } else {
            0.0
        };
        let in_bpm_norm = if is_audible && snap.estimated_bpm.is_finite() {
            ((snap.estimated_bpm - 70.0) / 110.0).clamp(0.0, 1.2)
        } else {
            0.0
        };
        smooth_follow(&mut self.inertia_bass, in_bass);
        smooth_follow(&mut self.inertia_mid, in_mid);
        smooth_follow(&mut self.inertia_high, in_high);
        smooth_follow(&mut self.inertia_beat_pulse, in_beat);
        smooth_follow(&mut self.inertia_bpm_norm, in_bpm_norm);

        if !reduce_motion {
            let flow = (self.inertia_bass + self.inertia_mid).clamp(0.0, 1.0);
            self.silk_phase = (self.silk_phase + dt * (1.05 + 1.15 * flow)) % (TAU * 1024.0);
        }

        // Crossfade subtle ambient breathing floor in over ~1.8s of silence, out smoothly on audio
        if reduce_motion {
            self.ambient_blend *= (-4.5 * dt).exp();
            if self.ambient_blend < 1e-4 {
                self.ambient_blend = 0.0;
            }
        } else if is_audible {
            self.ambient_blend *= (-3.2 * dt).exp();
            if self.ambient_blend < 1e-4 {
                self.ambient_blend = 0.0;
            }
        } else {
            let k_amb = (1.0 - (-0.95 * dt).exp()).clamp(0.004, 1.0);
            self.ambient_blend =
                (self.ambient_blend + (1.0 - self.ambient_blend) * k_amb).clamp(0.0, 1.0);
        }

        let run_inspector = step_all_styles || self.style == VizStyle::AudioInspector;
        let run_soundfield = step_all_styles || self.style == VizStyle::SoundfieldLab;
        let run_soundstage = run_inspector || run_soundfield;
        let run_osu = step_all_styles || self.style == VizStyle::OsuCircle;
        let run_audiolink_bus =
            step_all_styles || self.style == VizStyle::AudioLink || self.style == VizStyle::OsuCircle;
        let has_custom_viz = self.style == VizStyle::AudioLink
            && self.active_custom_viz_id.is_some()
            && !is_custom_viz_safe_mode_bypassed();
        let run_stage_lights = step_all_styles
            || (self.style == VizStyle::AudioLink
                && !has_custom_viz
                && self.audiolink_demo == AudioLinkDemo::StageLights);
        let run_clockwork = step_all_styles
            || (self.style == VizStyle::AudioLink
                && !has_custom_viz
                && self.audiolink_demo == AudioLinkDemo::ClockworkOrbit);
        let run_reactor = step_all_styles
            || (self.style == VizStyle::AudioLink
                && !has_custom_viz
                && self.audiolink_demo == AudioLinkDemo::ReactorCore);
        let run_matrix = step_all_styles || (run_reactor && self.reactor_sub_style == 0);
        let run_rods = step_all_styles || (run_reactor && self.reactor_sub_style != 0);
        let run_wmp_alchemy = step_all_styles
            || (self.style == VizStyle::AudioLink
                && !has_custom_viz
                && self.audiolink_demo == AudioLinkDemo::WmpAlchemy);
        let run_cloudy_backdrop = step_all_styles
            || (self.style == VizStyle::AudioLink
                && !has_custom_viz
                && self.audiolink_demo == AudioLinkDemo::SilkBackdrop);

        if run_inspector {
            for i in 0..32 {
                let target = if is_audible {
                    clean_unit(snap.spectrum_32[i])
                } else {
                    0.0
                };
                smooth_follow(&mut self.inertia_spec_32[i], target);
            }
        }
        if run_osu {
            for i in 0..120 {
                let target = if is_audible {
                    clean_unit(snap.radial_120[i])
                } else {
                    0.0
                };
                smooth_follow(&mut self.inertia_radial_120[i], target);
            }
        }
        if run_reactor || run_wmp_alchemy || run_cloudy_backdrop {
            for i in 0..64 {
                let target = if is_audible {
                    clean_unit(snap.spectrum_64[i])
                } else {
                    0.0
                };
                smooth_follow(&mut self.inertia_spec_64[i], target);
            }
        }

        // ---- Style 0: Audio Quality Inspector (FFT/Waterfall/Scope) ----
        if run_inspector {
            self.adaptive_max_hz = compute_adaptive_display_max_hz(
                self.adaptive_max_hz,
                snap.nyquist_hz,
                &snap.inst_spectrum_db,
                &snap.peak_envelope_db,
                snap.cutoff_hz,
                snap.analyzed_frames,
            );

            // Oscilloscope direct-snapshot fade envelope (zero temporal EMA blur during playback!)
            if is_audible && snap.wave_l.len() >= 16 && snap.wave_r.len() >= 16 {
                self.wave_fade = 1.0;
                self.last_wave_l.clear();
                self.last_wave_l
                    .extend(snap.wave_l.iter().map(|&v| clean_wave(v)));
                self.last_wave_r.clear();
                self.last_wave_r
                    .extend(snap.wave_r.iter().map(|&v| clean_wave(v)));
            } else if self.wave_fade > 0.0 {
                self.wave_fade *= (-2.6 * dt).exp();
                if self.wave_fade < 0.008 {
                    self.wave_fade = 0.0;
                }
            }
        }

        // ---- Shared Soundstage Pinpoint Surface (AudioInspector + SoundfieldLab) ----
        if run_soundstage {
            // Continuous pinpoint phosphor decay EVERY frame (playing, quiet, or stopped)
            let decayed = self.soundstage_surface.decay(dt);
            let mut injected = false;
            let liss_decayed = if run_soundfield {
                self.soundfield_lab.lissajous.decay(dt)
            } else {
                false
            };
            let mut liss_injected = false;

            if is_audible {
                // Volume-independent L/R level bars derived from AGC-normalized canonical energy
                let spec_l_rms = (snap
                    .spectrum_l_64
                    .iter()
                    .map(|&v| {
                        let c = clean_unit(v);
                        c * c
                    })
                    .sum::<f32>()
                    / 64.0)
                    .sqrt();
                let spec_r_rms = (snap
                    .spectrum_r_64
                    .iter()
                    .map(|&v| {
                        let c = clean_unit(v);
                        c * c
                    })
                    .sum::<f32>()
                    / 64.0)
                    .sqrt();
                let wave_l_rms = if !snap.wave_l.is_empty() {
                    (snap
                        .wave_l
                        .iter()
                        .map(|&v| {
                            let c = clean_wave(v);
                            c * c
                        })
                        .sum::<f32>()
                        / (snap.wave_l.len() as f32))
                        .sqrt()
                } else {
                    0.0
                };
                let wave_r_rms = if !snap.wave_r.is_empty() {
                    (snap
                        .wave_r
                        .iter()
                        .map(|&v| {
                            let c = clean_wave(v);
                            c * c
                        })
                        .sum::<f32>()
                        / (snap.wave_r.len() as f32))
                        .sqrt()
                } else {
                    0.0
                };

                let (tgt_l, tgt_r) = if spec_l_rms > 1e-4 || spec_r_rms > 1e-4 {
                    let sl = (spec_l_rms * 1.55).clamp(0.0, 1.0);
                    let sr = (spec_r_rms * 1.55).clamp(0.0, 1.0);
                    let wl = (wave_l_rms * 1.45).clamp(0.0, 1.0);
                    let wr = (wave_r_rms * 1.45).clamp(0.0, 1.0);
                    (
                        (sl * 0.65 + wl * 0.35).clamp(0.0, 1.0),
                        (sr * 0.65 + wr * 0.35).clamp(0.0, 1.0),
                    )
                } else if wave_l_rms > 1e-4 || wave_r_rms > 1e-4 {
                    (
                        (wave_l_rms * 1.55).clamp(0.0, 1.0),
                        (wave_r_rms * 1.55).clamp(0.0, 1.0),
                    )
                } else if !snap.soundstage_lr.is_empty() {
                    let mut sum_l2 = 0.0f32;
                    let mut sum_r2 = 0.0f32;
                    for &[l, rr] in &snap.soundstage_lr {
                        let cl = clean_wave(l);
                        let cr = clean_wave(rr);
                        sum_l2 += cl * cl;
                        sum_r2 += cr * cr;
                    }
                    let inv = 1.0 / (snap.soundstage_lr.len() as f32);
                    let rl = (sum_l2 * inv).sqrt();
                    let rr = (sum_r2 * inv).sqrt();
                    ((rl * 2.2).clamp(0.0, 1.0), (rr * 2.2).clamp(0.0, 1.0))
                } else {
                    (0.0, 0.0)
                };
                let k_bar = (1.0 - (-18.0 * dt).exp()).clamp(0.05, 1.0);
                self.smooth_lvl_l += (tgt_l - self.smooth_lvl_l) * k_bar;
                self.smooth_lvl_r += (tgt_r - self.smooth_lvl_r) * k_bar;

                // Track soundstage AGC telemetry (canonical agc_gain when audio_seq > 0, fallback RMS AGC for synthetic raw snapshots)
                if snap.audio_seq > 0 {
                    if snap.agc_gain.is_finite() && snap.agc_gain > 0.0 {
                        self.soundstage_gain = snap.agc_gain;
                    }
                } else if !snap.soundstage_lr.is_empty() {
                    let mut sum2 = 0.0f32;
                    for &[l, rr] in &snap.soundstage_lr {
                        let cl = clean_wave(l);
                        let cr = clean_wave(rr);
                        sum2 += 0.5 * (cl * cl + cr * cr);
                    }
                    let rms_avg = (sum2 / (snap.soundstage_lr.len() as f32)).sqrt();
                    let rms_k = if rms_avg > self.soundstage_rms_ema {
                        (1.0 - (-10.0 * dt).exp()).clamp(0.04, 1.0)
                    } else {
                        (1.0 - (-2.6 * dt).exp()).clamp(0.02, 1.0)
                    };
                    self.soundstage_rms_ema +=
                        (rms_avg.max(0.0025) - self.soundstage_rms_ema) * rms_k;
                    let target_gain =
                        (0.42 / self.soundstage_rms_ema.max(0.0035)).clamp(0.65, 24.0);
                    let gain_rate = if target_gain < self.soundstage_gain {
                        (9.0 * dt).min(1.0)
                    } else {
                        (3.0 * dt).min(1.0)
                    };
                    self.soundstage_gain += (target_gain - self.soundstage_gain) * gain_rate;
                }

                let has_pts =
                    !snap.soundstage_band_pts.is_empty() || !snap.soundstage_lr.is_empty();
                let need_semi = if snap.audio_seq > 0 {
                    snap.audio_seq != self.soundstage_surface.last_audio_seq
                } else {
                    has_pts
                };
                let need_liss = run_soundfield
                    && if snap.audio_seq > 0 {
                        snap.audio_seq != self.soundfield_lab.lissajous.last_audio_seq
                    } else {
                        has_pts
                    };
                let need_wf = run_soundfield
                    && if snap.audio_seq > 0 {
                        snap.audio_seq != self.soundfield_lab.pan_wf.last_audio_seq
                    } else {
                        has_pts
                    };
                let need_metrics = run_soundfield
                    && if snap.audio_seq > 0 {
                        snap.audio_seq != self.soundfield_lab.last_metrics_seq
                    } else {
                        has_pts
                    };

                if need_semi || need_liss || need_wf || need_metrics {
                    let from_band_pts = !snap.soundstage_band_pts.is_empty();
                    let fallback_bands;
                    let band_pts: &[[f32; 3]] = if from_band_pts {
                        &snap.soundstage_band_pts
                    } else if !snap.soundstage_lr.is_empty() {
                        fallback_bands = crate::audio_viz::split_stereo_5band_soundstage(
                            &snap.soundstage_lr,
                            snap.sample_rate.max(8_000),
                        );
                        &fallback_bands
                    } else {
                        &[]
                    };
                    let semi_gain = if snap.audio_seq > 0 {
                        if from_band_pts { 3.1 } else { 2.4 }
                    } else {
                        self.soundstage_gain
                    };
                    let liss_gain = if snap.audio_seq > 0 {
                        if from_band_pts { 2.9 } else { 2.2 }
                    } else {
                        self.soundstage_gain
                    };

                    if need_semi {
                        if snap.audio_seq > 0 {
                            self.soundstage_surface.last_audio_seq = snap.audio_seq;
                        }
                        if !band_pts.is_empty() {
                            self.soundstage_surface.splat_points(
                                band_pts,
                                semi_gain,
                                self.soundstage_multicolor,
                            );
                            injected = true;
                        }
                    }
                    if need_liss {
                        if snap.audio_seq > 0 {
                            self.soundfield_lab.lissajous.last_audio_seq = snap.audio_seq;
                        }
                        if !band_pts.is_empty() {
                            self.soundfield_lab.lissajous.splat_points(
                                band_pts,
                                liss_gain,
                                self.soundstage_multicolor,
                            );
                            liss_injected = true;
                        }
                    }
                    if need_wf {
                        if snap.audio_seq > 0 {
                            self.soundfield_lab.pan_wf.last_audio_seq = snap.audio_seq;
                        }
                        if !band_pts.is_empty() {
                            self.soundfield_lab.pan_wf.push_points(
                                band_pts,
                                semi_gain,
                                self.soundstage_multicolor,
                            );
                        }
                    }
                    if need_metrics {
                        if snap.audio_seq > 0 {
                            self.soundfield_lab.last_metrics_seq = snap.audio_seq;
                        }
                        if !band_pts.is_empty() {
                            self.soundfield_lab.ingest_band_metrics(band_pts);
                        }
                    }
                }
            } else {
                let decay = (-2.35 * dt).exp();
                self.smooth_lvl_l *= decay;
                self.smooth_lvl_r *= decay;
                if self.smooth_lvl_l < 0.003 {
                    self.smooth_lvl_l = 0.0;
                }
                if self.smooth_lvl_r < 0.003 {
                    self.smooth_lvl_r = 0.0;
                }
                if run_soundfield {
                    self.soundfield_lab.pan_wf.step_idle(dt);
                }
            }

            if decayed || injected {
                self.soundstage_surface.pack_bgra();
            }

            // 32-Band Polar Stereo Frequency Rose + stereo centroid needle (shared by AudioInspector & SoundfieldLab!)
            let has_lr = snap.spectrum_l_64.iter().any(|&v| v.is_finite() && v > 1e-5)
                || snap.spectrum_r_64.iter().any(|&v| v.is_finite() && v > 1e-5);
            let spec_l = if has_lr {
                &snap.spectrum_l_64
            } else {
                &snap.spectrum_64
            };
            let spec_r = if has_lr {
                &snap.spectrum_r_64
            } else {
                &snap.spectrum_64
            };
            let rose_atk = (1.0 - (-20.0 * dt).exp()).clamp(0.05, 1.0);
            let rose_rel = (1.0 - (-5.8 * dt).exp()).clamp(0.02, 1.0);
            let pan_k = (1.0 - (-12.0 * dt).exp()).clamp(0.04, 1.0);
            let mut cent_num = 0.0f32;
            let mut cent_den = 0.0f32;
            for k in 0..32 {
                let b0 = k * 2;
                let b1 = b0 + 1;
                let (mag_t, pan_t) = if is_audible {
                    let le = 0.5 * (clean_unit(spec_l[b0]) + clean_unit(spec_l[b1]));
                    let re = 0.5 * (clean_unit(spec_r[b0]) + clean_unit(spec_r[b1]));
                    let m = (0.5 * (le + re)).clamp(0.0, 1.0);
                    let p = if le + re > 1e-4 {
                        ((re - le) / (le + re + 1e-4)).clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    (m, p)
                } else {
                    (0.0, 0.0)
                };
                let mk = if mag_t > self.soundfield_lab.rose_mag[k] {
                    rose_atk
                } else {
                    rose_rel
                };
                self.soundfield_lab.rose_mag[k] += (mag_t - self.soundfield_lab.rose_mag[k]) * mk;
                if !is_audible && self.soundfield_lab.rose_mag[k] < 1e-4 {
                    self.soundfield_lab.rose_mag[k] = 0.0;
                }
                self.soundfield_lab.rose_pan[k] +=
                    (pan_t - self.soundfield_lab.rose_pan[k]) * pan_k;
                if !is_audible && self.soundfield_lab.rose_pan[k].abs() < 1e-4 {
                    self.soundfield_lab.rose_pan[k] = 0.0;
                }
                let w = self.soundfield_lab.rose_mag[k];
                cent_num += self.soundfield_lab.rose_pan[k] * w;
                cent_den += w;
            }
            let cent_t = if cent_den > 1e-4 {
                (cent_num / cent_den).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            self.soundfield_lab.rose_centroid_pan +=
                (cent_t - self.soundfield_lab.rose_centroid_pan) * pan_k;
            if !is_audible && self.soundfield_lab.rose_centroid_pan.abs() < 1e-4 {
                self.soundfield_lab.rose_centroid_pan = 0.0;
            }

            if run_soundfield {
                if liss_decayed || liss_injected {
                    self.soundfield_lab.lissajous.pack_bgra();
                }
                self.soundfield_lab.smooth_band_metrics(dt, is_audible);
            }
        }

        // ---- Shared AudioLink 128x16 GPU Bus (feeds AudioLink 13 modes + OsuCircle triangles/bursts) ----
        if run_audiolink_bus {
            let cur_bg = self.curved_stage_bg;
            let last_accent = self.audiolink_last_accent;
            let inertia_beat = self.inertia_beat_pulse;
            let amb = self.ambient_blend;
            let ph = self.ambient_phase;
            if !reduce_motion {
                self.audiolink_time = (self.audiolink_time + dt) % 10_000.0;
            }
            let bus = self.ensure_audiolink_bus_mut();
            bus.set_curved_stage_bg(cur_bg);
            if is_audible {
                let has_lr = snap.spectrum_l_64.iter().any(|&v| v.is_finite() && v > 1e-5)
                    || snap.spectrum_r_64.iter().any(|&v| v.is_finite() && v > 1e-5);
                let spec_l = if has_lr {
                    &snap.spectrum_l_64
                } else {
                    &snap.spectrum_64
                };
                let spec_r = if has_lr {
                    &snap.spectrum_r_64
                } else {
                    &snap.spectrum_64
                };
                bus.step(
                    dt,
                    true,
                    spec_l,
                    spec_r,
                    &snap.wave_l,
                    &snap.wave_r,
                    inertia_beat,
                    snap.beat_phase,
                    snap.estimated_bpm,
                    last_accent,
                );
            } else if !reduce_motion && amb > 0.02 {
                // Gentle low-amplitude ambient breathing harmonics during silence so demos stay alive
                let mut amb_l = [0.0f32; 64];
                let mut amb_r = [0.0f32; 64];
                for i in 0..64 {
                    let u = (i as f32) / 63.0;
                    let w1 = (u * 5.0 * PI - ph * 1.15).sin() * 0.5 + 0.5;
                    let w2 = (u * 9.0 * PI + ph * 0.72).cos() * 0.5 + 0.5;
                    let env = (1.0 - u * 0.55).max(0.25);
                    amb_l[i] = (amb * env * (0.04 + 0.11 * w1 + 0.05 * w2)).clamp(0.0, 0.26);
                    let w1r = (u * 5.0 * PI - ph * 1.15 + 0.55).sin() * 0.5 + 0.5;
                    amb_r[i] = (amb * env * (0.04 + 0.11 * w1r + 0.05 * w2)).clamp(0.0, 0.26);
                }
                let mut wave_amb_l = [0.0f32; 128];
                let mut wave_amb_r = [0.0f32; 128];
                for i in 0..128 {
                    let t = (i as f32) / 127.0;
                    let win = (t * PI).sin();
                    wave_amb_l[i] = (t * 4.0 * PI - ph * 1.35).sin() * 0.14 * amb * win;
                    wave_amb_r[i] = (t * 4.0 * PI - ph * 1.35 + 0.60).sin() * 0.13 * amb * win;
                }
                let idle_pulse = (0.5 + 0.5 * (ph * 0.85).sin()) * 0.16 * amb;
                let idle_phase = (ph / TAU).fract();
                bus.step(
                    dt,
                    true,
                    &amb_l,
                    &amb_r,
                    &wave_amb_l,
                    &wave_amb_r,
                    idle_pulse,
                    idle_phase,
                    92.0,
                    last_accent,
                );
            } else {
                let zero_spec = [0.0f32; 64];
                bus.step(
                    dt,
                    false,
                    &zero_spec,
                    &zero_spec,
                    &[],
                    &[],
                    0.0,
                    0.0,
                    120.0,
                    last_accent,
                );
            }
        }

        // ---- Style 2: Authentic osu!lazer (Strict BPM-Clock Bounce + Chorus/Kiai + 200x5 Sunburst) ----
        if run_osu {
            let decay = dt * 2.4;
            for b in &mut self.osu_bars {
                *b = (*b - decay * (*b + 0.03)).max(0.0);
            }
            self.osu_update_acc += dt;
            let kiai_mult = 0.50 + 0.50 * self.osu_kiai_blend;
            let log_span = (18_500.0_f32 / 32.0).ln();
            while self.osu_update_acc >= 0.05 {
                self.osu_update_acc -= 0.05;
                if is_audible {
                    for i in 0..200 {
                        let src_i = (i + self.osu_index_offset) % 200;
                        let f_hz = 35.0 + (src_i as f32 / 199.0) * 14_000.0;
                        let u_log = ((f_hz / 32.0).ln() / log_span).clamp(0.0, 1.0);
                        let pos = u_log * 119.0;
                        let idx0 = (pos.floor() as usize).min(119);
                        let idx1 = (idx0 + 1).min(119);
                        let frac = pos - (idx0 as f32);
                        let raw_db_unit = clean_unit(snap.radial_120[idx0]) * (1.0 - frac)
                            + clean_unit(snap.radial_120[idx1]) * frac;
                        let lin = (raw_db_unit * 1.04).clamp(0.0, 1.0).powf(2.60);
                        let target = (lin * kiai_mult).clamp(0.0, 1.0);
                        if target > self.osu_bars[i] {
                            self.osu_bars[i] = target;
                        }
                    }
                    self.osu_index_offset = (self.osu_index_offset + 5) % 200;
                }
            }

            let phase = if snap.beat_phase.is_finite() {
                snap.beat_phase.rem_euclid(1.0)
            } else {
                0.0
            };

            if reduce_motion {
                self.emblem_scale = 1.0;
                self.inertia_groove = 0.0;
                self.osu_amp_scale = 1.0;
                self.osu_tri_vel = 0.50;
                self.osu_ripple_age = 10.0;
                self.osu_impact_age = 10.0;
                self.osu_flash_alpha = 0.0;
                self.osu_vis_alpha = 0.50;
                self.osu_kiai_blend = 0.0;
                self.osu_bpm_beat_pulse = 0.0;
                self.osu_hover_scale = 1.0;
                self.osu_hover_vel = 0.0;
                self.osu_drag_offset = [0.0, 0.0];
                self.osu_drag_vel = [0.0, 0.0];
                self.osu_dragging = false;
                self.clear_osu_stage_bursts();
            } else {
                // Single-owner asymmetric visual smoothing for Chorus / Kiai intensity
                let kiai_target = if is_audible && snap.chorus_intensity.is_finite() {
                    snap.chorus_intensity.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (tau_attack, tau_release) = match (
                    crate::audio_viz::get_kiai_detector_mode(),
                    crate::audio_viz::get_kiai_sensitivity(),
                ) {
                    (
                        crate::audio_viz::KiaiDetectorMode::Neural,
                        crate::audio_viz::ChorusSensitivity::Aggressive,
                    ) => (0.05f32, 0.14f32),
                    (
                        crate::audio_viz::KiaiDetectorMode::Neural,
                        crate::audio_viz::ChorusSensitivity::Conservative,
                    ) => (0.09f32, 0.20f32),
                    (crate::audio_viz::KiaiDetectorMode::Heuristic, _) => (0.14f32, 0.22f32),
                };
                let tau = if kiai_target >= self.osu_kiai_blend {
                    tau_attack
                } else {
                    tau_release
                };
                let kiai_k = (1.0 - (-dt / tau).exp()).clamp(0.02, 1.0);
                self.osu_kiai_blend += (kiai_target - self.osu_kiai_blend) * kiai_k;
                if !is_audible && self.osu_kiai_blend < 1e-4 {
                    self.osu_kiai_blend = 0.0;
                }
                let in_chorus = snap.chorus_active || self.osu_kiai_blend > 0.45;

                // Rotation driven strictly by BPM & Chorus (zero raw audio bass coupling)
                self.osu_rot = (self.osu_rot
                    + dt * (0.11 + self.inertia_bpm_norm * 0.14 + self.osu_kiai_blend * 0.16))
                    % TAU;

                // Strict BPM beat-wrap trigger (never raw audio onset `snap.beat_triggered`)
                if is_audible {
                    let beat_wrapped =
                        self.osu_prev_audible && self.osu_prev_beat_phase > 0.75 && phase < 0.25;
                    if beat_wrapped {
                        self.osu_beat_count = self.osu_beat_count.wrapping_add(1);
                        self.osu_ripple_age = 0.0;
                        let impact_div = if in_chorus { 2 } else { 4 };
                        if self.osu_beat_count % impact_div == 0 {
                            self.osu_impact_age = 0.0;
                        }
                        let flash_hit = if in_chorus { 0.30 } else { 0.18 };
                        self.osu_flash_alpha = self.osu_flash_alpha.max(flash_hit);
                        let vel_kick = if in_chorus { 0.72 } else { 0.30 };
                        self.osu_tri_vel = (self.osu_tri_vel + vel_kick).min(2.35);
                    }

                    // Strict deterministic BPM-phase disc scale (ZERO bass / amplitude coupling!)
                    let p = phase.clamp(0.0, 1.0);
                    let bpm_scale = 1.0
                        + if p < 0.07 {
                            -0.036 * (p / 0.07)
                        } else {
                            let u = ((p - 0.07) / 0.93).clamp(0.0, 1.0);
                            let amp = if snap.chorus_active { 0.056 } else { 0.038 };
                            amp * (1.0 - u).powi(4) - 0.036 * (1.0 - (u * 5.5).min(1.0))
                        };
                    let scale_k = (1.0 - (-dt / 0.016).exp()).clamp(0.08, 1.0);
                    self.emblem_scale =
                        (self.emblem_scale + (bpm_scale - self.emblem_scale) * scale_k)
                            .clamp(0.92, 1.14);
                    self.osu_bpm_beat_pulse = (1.0 - p).powf(3.2);
                } else {
                    let ambient_breath =
                        0.014 * (self.ambient_phase * 0.92).sin() * self.ambient_blend;
                    let target_scale = 1.0 + ambient_breath;
                    let scale_k = (1.0 - (-dt / 0.045).exp()).clamp(0.05, 1.0);
                    self.emblem_scale =
                        (self.emblem_scale + (target_scale - self.emblem_scale) * scale_k)
                            .clamp(0.92, 1.14);
                    self.osu_bpm_beat_pulse *= (-6.0 * dt).exp();
                    if self.osu_bpm_beat_pulse < 1e-4 {
                        self.osu_bpm_beat_pulse = 0.0;
                    }
                }

                // Strictly decoupled from raw audio bass/amplitude
                self.osu_amp_scale = 1.0;

                // TrianglesV2 velocity accelerates during Chorus (0.55 Verse -> up to 2.35 Chorus)
                // plus optional AudioLink bass/low-mid derivative scroll boost when enabled
                let vel_target = if is_audible {
                    0.55 + 1.80 * self.osu_kiai_blend
                } else {
                    0.50
                };
                self.osu_tri_vel +=
                    (vel_target - self.osu_tri_vel) * (1.0 - (-3.4 * dt).exp());
                let al_tri_boost = if self.osu_tri_audiolink && is_audible {
                    let b = self.audiolink_bus().current_bands();
                    (b[0] * 0.65 + b[1] * 0.35).clamp(0.0, 1.0) * 0.85
                } else {
                    0.0
                };
                self.osu_tri_scroll_bg = (self.osu_tri_scroll_bg
                    + (self.osu_tri_vel + al_tri_boost) * dt * 0.42)
                    % 4096.0;
                self.osu_tri_scroll_disc =
                    (self.osu_tri_scroll_disc + self.osu_tri_vel * dt * 0.58) % 4096.0;

                // Expanding ghost ripple, crisp white impact ring, additive flash, sunburst alpha
                self.osu_ripple_age = (self.osu_ripple_age + dt).min(10.0);
                self.osu_impact_age = (self.osu_impact_age + dt).min(10.0);
                self.osu_flash_alpha *= (-7.5 * dt).exp();
                if self.osu_flash_alpha < 1e-4 {
                    self.osu_flash_alpha = 0.0;
                }
                let vis_target = if is_audible {
                    0.50 + 0.35 * self.osu_kiai_blend
                } else {
                    0.50
                };
                self.osu_vis_alpha +=
                    (vis_target - self.osu_vis_alpha) * (1.0 - (-4.8 * dt).exp());
                if !is_audible && (self.osu_vis_alpha - 0.50).abs() < 1e-4 {
                    self.osu_vis_alpha = 0.50;
                }

                // Osu-style corner stage burst particles + strict dual-gate Chorus + 3-band AudioLink trigger
                if !is_audible && snap.auto_reset_silence {
                    self.clear_osu_stage_bursts();
                } else {
                    let drag = (-0.68 * dt).exp();
                    for p in &mut self.osu_stage_bursts {
                        if !p.active {
                            continue;
                        }
                        p.age += dt;
                        if p.age >= p.life
                            || (p.age > 0.15 && p.ny > 1.08)
                            || p.nx < -0.08
                            || p.nx > 1.08
                        {
                            p.active = false;
                            continue;
                        }
                        p.vy += 1.15 * dt;
                        p.vx *= drag;
                        p.vy *= drag;
                        p.nx += p.vx * dt;
                        p.ny += p.vy * dt;
                        p.rot = (p.rot + p.vrot * dt).rem_euclid(TAU);
                    }

                    let al_b = self.audiolink_bus().current_bands();
                    let al_low = al_b[0];
                    let al_mid = al_b[1].max(al_b[2]);
                    let al_high = al_b[3];
                    let al_3band_surge =
                        is_audible && al_low >= 0.48 && al_mid >= 0.44 && al_high >= 0.38;
                    if al_3band_surge {
                        self.osu_al_3band_surge_mem_sec = 0.55;
                    } else {
                        self.osu_al_3band_surge_mem_sec =
                            (self.osu_al_3band_surge_mem_sec - dt).max(0.0);
                    }

                    let chorus_active = is_audible && snap.chorus_active;
                    if !self.osu_prev_chorus_active && chorus_active {
                        self.osu_chorus_entry_window_sec = 1.60;
                        self.osu_chorus_burst_fired = false;
                    } else if !chorus_active {
                        self.osu_chorus_entry_window_sec = 0.0;
                        self.osu_chorus_burst_fired = false;
                    }

                    if chorus_active
                        && !self.osu_chorus_burst_fired
                        && self.osu_chorus_entry_window_sec > 0.0
                        && (al_3band_surge || self.osu_al_3band_surge_mem_sec > 0.0)
                        && !reduce_motion
                    {
                        self.osu_chorus_burst_fired = true;
                        self.osu_stage_burst_count = self.osu_stage_burst_count.saturating_add(1);
                        self.spawn_osu_stage_burst();
                    }

                    if chorus_active && self.osu_chorus_entry_window_sec > 0.0 {
                        self.osu_chorus_entry_window_sec =
                            (self.osu_chorus_entry_window_sec - dt).max(0.0);
                    }
                    self.osu_prev_chorus_active = chorus_active;
                }
            }
            self.osu_prev_beat_phase = phase;
            self.osu_prev_audible = is_audible;
        }

        // ---- AudioLink Demo 8: Concert StageLights (derivative-flux spark fountain jets + Folia cubes) ----
        if run_stage_lights {
                self.ensure_stage_lights_state();
                let bass_edge = self.audiolink_bus().band_edge(0);
                let treble_edge = self.audiolink_bus().band_edge(3);
                let bass_flux = self.audiolink_bus().band_delay(0, 0);
                let mid_flux = self
                    .audiolink_bus()
                    .band_delay(1, 0)
                    .max(self.audiolink_bus().band_delay(2, 0));
                let high_flux = self.audiolink_bus().band_delay(3, 0);

                self.stage_spark_cd = (self.stage_spark_cd - dt).max(0.0);
                if reduce_motion {
                    for sp in &mut self.stage_sparks {
                        sp.active = false;
                    }
                } else {
                    // Projectile integration (gravity + air drag) for existing sparks
                    let drag = (-1.6 * dt).exp();
                    for sp in &mut self.stage_sparks {
                        if !sp.active {
                            continue;
                        }
                        sp.age += dt;
                        if sp.age >= sp.life || sp.ny > 1.06 {
                            sp.active = false;
                            continue;
                        }
                        sp.vy += 1.38 * dt;
                        sp.vx *= drag;
                        sp.vy *= drag;
                        sp.nx += sp.vx * dt;
                        sp.ny += sp.vy * dt;
                    }

                    // Erupt spark fountain bursts on sharp Bass/Treble derivative spikes
                    if is_audible && (bass_edge > 0.38 || treble_edge > 0.38) && self.stage_spark_cd <= 0.0
                    {
                        const NOZZLE_X: [f32; 4] = [0.18, 0.38, 0.62, 0.82];
                        let edge_peak = bass_edge.max(treble_edge).clamp(0.38, 1.0);
                        let burst_count = (10 + (edge_peak * 10.0) as usize).min(20);
                        let pool_len = self.stage_sparks.len().max(1);
                        let mut next_u01 = || -> f32 {
                            let mut x = self.stage_spark_rng;
                            x ^= x << 13;
                            x ^= x >> 17;
                            x ^= x << 5;
                            self.stage_spark_rng = if x == 0 { 0x9E37_79B9 } else { x };
                            (self.stage_spark_rng as f32) / (u32::MAX as f32)
                        };
                        for k in 0..burst_count {
                            let nozzle_idx = if treble_edge > bass_edge && (k % 3 != 0) {
                                if k % 2 == 0 { 0 } else { 3 }
                            } else {
                                k % 4
                            };
                            let r1 = next_u01();
                            let r2 = next_u01();
                            let r3 = next_u01();
                            let slot = self.stage_spark_cursor % pool_len;
                            self.stage_spark_cursor = (slot + 1) % pool_len;
                            let color_idx = if r3 < 0.58 {
                                4 // hot gold-white pyro core
                            } else if bass_edge >= treble_edge {
                                (k % 2) as u8
                            } else {
                                (2 + (k % 2)) as u8
                            };
                            self.stage_sparks[slot] = StageSpark {
                                active: true,
                                nx: NOZZLE_X[nozzle_idx] + (r1 - 0.5) * 0.018,
                                ny: 0.785,
                                vx: (r1 - 0.5) * 0.28,
                                vy: -(0.52 + r2 * 0.44) * (0.76 + 0.44 * edge_peak),
                                age: 0.0,
                                life: 0.52 + r3 * 0.62,
                                size: 1.2 + r2 * 1.4,
                                color_idx,
                            };
                            self.stage_spark_total_emitted =
                                self.stage_spark_total_emitted.saturating_add(1);
                        }
                        self.stage_spark_cd = 0.075;
                    }

                    let speed_mul = 0.40 + mid_flux * 1.45 + bass_flux * 0.90;
                    for cube in &mut self.lumiere_cubes {
                        cube.rx = (cube.rx + cube.vrx * speed_mul * dt) % TAU;
                        cube.ry = (cube.ry + cube.vry * speed_mul * dt) % TAU;
                        cube.rz = (cube.rz + cube.vrz * speed_mul * dt) % TAU;
                    }
                    let drift = 0.55 + high_flux * 1.65;
                    for mote in &mut self.lumiere_motes {
                        mote.nx = (mote.nx
                            + (mote.vx + (self.time_sec * 0.7 + mote.phase).sin() * 0.005) * dt)
                            .rem_euclid(1.0);
                        mote.ny += mote.vy * drift * dt;
                        if mote.ny < -0.04 {
                            mote.ny = 1.04;
                        }
                    }
                }
        }

        // ---- AudioLink Demo 9: Horological ClockworkOrbit (derivative-flux torque, inertia & tiered emergence) ----
        if run_clockwork {
                self.ensure_pendolo_stars();
                if !reduce_motion {
                    let bpm_hz = (if snap.estimated_bpm.is_finite() {
                        snap.estimated_bpm.clamp(60.0, 220.0)
                    } else {
                        120.0
                    }) / 60.0;
                    self.pendolo_swing_phase =
                        (self.pendolo_swing_phase + dt * bpm_hz * PI) % TAU;

                    let bass_edge = self.audiolink_bus().band_edge(0);
                    if is_audible && bass_edge > 0.42 && self.pendolo_wave_alpha < 0.25 {
                        self.pendolo_wave_r = 0.04;
                        self.pendolo_wave_alpha = (0.55 + 0.35 * bass_edge).min(0.90);
                    }
                    if self.pendolo_wave_alpha > 0.0 {
                        self.pendolo_wave_r += dt * 0.96;
                        self.pendolo_wave_alpha = (self.pendolo_wave_alpha - dt * 0.68).max(0.0);
                    }
                } else {
                    self.pendolo_wave_alpha = 0.0;
                }

                let bus = self
                    .audiolink_bus
                    .as_deref()
                    .unwrap_or_else(|| EMPTY_AUDIOLINK_BUS.get_or_init(AudioLinkBus::new));
                for gear in &mut self.clockwork_gears {
                    let flux = bus.band_delay(gear.band, gear.delay_tap);
                    let edge = bus.band_edge(gear.band);
                    let drive = if is_audible { flux + edge * 1.4 } else { 0.0 };
                    let alpha =
                        gear.torque_gain * drive - gear.drag * (gear.omega - gear.base_idle_omega);
                    gear.omega = (gear.omega + alpha * dt).clamp(gear.min_omega, gear.max_omega);
                    if !reduce_motion {
                        gear.angle = (gear.angle + gear.omega * gear.mesh_dir * dt).rem_euclid(TAU);
                    }

                    if gear.tier == 0 {
                        gear.visibility = (0.88 + 0.12 * flux).clamp(0.85, 1.0);
                        gear.engage_offset = 1.0;
                    } else {
                        if is_audible
                            && (flux > gear.emerge_thresh || edge > gear.emerge_thresh * 0.9)
                        {
                            gear.hold_timer = 1.85 + ((3 - gear.tier) as f32) * 0.35;
                        } else {
                            gear.hold_timer = (gear.hold_timer - dt).max(0.0);
                        }
                        let target_vis = if gear.hold_timer > 0.0 { 1.0 } else { 0.12 };
                        let target_eng = if gear.hold_timer > 0.0 { 1.0 } else { 0.0 };
                        let tau = if target_vis > gear.visibility {
                            0.16
                        } else {
                            0.55
                        };
                        let kv = (1.0 - (-dt / tau).exp()).clamp(0.02, 1.0);
                        gear.visibility += (target_vis - gear.visibility) * kv;
                        gear.engage_offset += (target_eng - gear.engage_offset) * kv;
                    }
                }
        }

        // ---- AudioLink Demo 10: Reactor Core (Volume-Independent + AudioLink Derivative Ripples!) ----
        if run_reactor {
            if run_matrix {
                self.ensure_matrix_pillars();
            }
            if run_rods {
                self.ensure_reactor_rods();
            }
            if reduce_motion {
                if run_matrix {
                    for p in &mut self.matrix_pillars {
                        p.vz = 0.0;
                        p.z = if is_audible {
                            let dome = (-2.6 * p.dist_norm * p.dist_norm).exp();
                            let b = ((p.dist_norm * 46.0) as usize).min(60);
                            ((clean_unit(snap.spectrum_64[b]) * 0.85 + in_bass * dome) * 52.0)
                                .clamp(0.0, 56.0)
                        } else {
                            0.0
                        };
                    }
                }
                if run_rods {
                    for rod in &mut self.rods {
                        rod.vz = 0.0;
                        rod.z = if is_audible {
                            let b = (11 + ((rod.dist_norm * 32.0) as usize)).min(58);
                            (clean_unit(snap.spectrum_64[b]) * 34.0).clamp(0.0, 38.0)
                        } else {
                            0.0
                        };
                    }
                }
            } else if is_audible {
                let target_agc = spec_peak.clamp(0.14, 0.88);
                let agc_rate = if target_agc > self.reactor_agc {
                    (8.5 * dt).min(1.0)
                } else {
                    (1.4 * dt).min(1.0)
                };
                self.reactor_agc += (target_agc - self.reactor_agc) * agc_rate;

                // Volume-independent scale derived strictly from AGC-normalized canonical energy
                let loud_scale = (0.64 + 0.38 * spec_peak).clamp(0.62, 1.02);
                let agc_inv = (1.0 / self.reactor_agc.max(0.14)).clamp(0.95, 3.8);

                let bass_flux = (in_bass - self.bass_ema).max(0.0);
                let mid_flux = (in_mid - self.mid_ema).max(0.0);
                let high_flux = (in_high - self.high_ema).max(0.0);
                let band_ema_k = (1.0 - (-5.2 * dt).exp()).clamp(0.01, 1.0);
                self.bass_ema += (in_bass - self.bass_ema) * band_ema_k;
                self.mid_ema += (in_mid - self.mid_ema) * band_ema_k;
                self.high_ema += (in_high - self.high_ema) * band_ema_k;

                let broadband_now = in_bass * 0.90 + in_mid * 1.15 + in_high * 0.78;
                let bb_rise = (broadband_now - self.broadband_ema).max(0.0);
                self.broadband_ema += (broadband_now - self.broadband_ema) * band_ema_k;
                self.flux_cooldown_sec = (self.flux_cooldown_sec - dt).max(0.0);
                self.matrix_kick_cd = (self.matrix_kick_cd - dt).max(0.0);

                let flux_onset = (bb_rise > 0.058 || bass_flux > 0.068 || mid_flux > 0.072)
                    && self.flux_cooldown_sec <= 0.0;
                let transient_hit = snap.beat_triggered || flux_onset;
                if transient_hit {
                    self.onset_counter = self.onset_counter.wrapping_add(1);
                    if !snap.beat_triggered {
                        self.flux_cooldown_sec = 0.125;
                    }
                }

                let al_bus = self
                    .audiolink_bus
                    .as_deref()
                    .unwrap_or_else(|| EMPTY_AUDIOLINK_BUS.get_or_init(AudioLinkBus::new));
                let al_bands = al_bus.current_bands();

                if run_rods {
                    let onset_group = (self.onset_counter as usize) % 3;
                    let wave_phase = self.time_sec * 6.8;
                    for (idx, rod) in self.rods.iter_mut().enumerate() {
                        let azim_slot = (((rod.angle + PI) / TAU) * 14.0).floor() as usize % 14;
                        let musical_b =
                            (10 + ((rod.dist_norm * 30.0) as usize) + azim_slot).min(58);
                        let upper_b = (musical_b + 5).min(62);
                        let raw_band = clean_unit(snap.spectrum_64[musical_b])
                            .max(clean_unit(snap.spectrum_64[upper_b]) * 0.88)
                            .max(in_mid * 0.72 + in_high * 0.42 * rod.dist_norm);
                        let bass_punch =
                            (1.0 - rod.dist_norm * 0.70).max(0.0) * in_bass * 0.88;
                        let flux_boost = bass_flux * 0.85 + mid_flux * 0.92 + high_flux * 0.70;
                        let norm_exc = ((raw_band + bass_punch + flux_boost) * agc_inv)
                            .clamp(0.0, 1.25)
                            * loud_scale;

                        let al_delay = (rod.dist_norm * 18.0).round() as usize;
                        let al_band = if rod.dist_norm < 0.35 {
                            0
                        } else if rod.dist_norm < 0.65 {
                            1
                        } else if rod.dist_norm < 0.85 {
                            2
                        } else {
                            3
                        };
                        let al_ripple = al_bus.band_delay(al_band, al_delay) * 0.22
                            + al_bands[al_band] * 0.10;

                        let radial_wave =
                            (rod.dist_norm * 7.2 - wave_phase + rod.angle * 2.0).sin() * 0.5 + 0.5;
                        let phase_i = (idx as f32) * 2.399_963;
                        let chatter_freq = 10.6 + ((idx % 5) as f32) * 1.40;
                        let chatter_osc =
                            (self.time_sec * chatter_freq + phase_i).sin() * 0.5 + 0.5;
                        let kind_gain = if rod.rod_kind != 0 { 1.24 } else { 0.98 };
                        let core_surge = (1.0 - rod.dist_norm * 0.62).max(0.0)
                            * in_beat
                            * 0.48
                            * loud_scale;

                        let drive = norm_exc
                            * (0.40 + 0.34 * radial_wave + 0.38 * chatter_osc)
                            * kind_gain
                            + core_surge
                            + al_ripple * loud_scale * 0.32;
                        let raw_z = drive * 38.0;
                        let u_z = (raw_z / 54.0).max(0.0);
                        let target_z = (54.0 * (u_z / (1.0 + 0.45 * u_z))).clamp(0.0, 56.0);

                        if snap.beat_triggered && rod.dist_norm < 0.68 {
                            rod.vz += (1.0 - rod.dist_norm * 0.72) * 130.0 * loud_scale;
                        } else if transient_hit && (idx % 3 == onset_group) {
                            let flux_kick =
                                (bb_rise * agc_inv * 115.0).clamp(24.0, 98.0) * loud_scale;
                            rod.vz += flux_kick * kind_gain;
                        }

                        let gravity = if rod.z > target_z { -102.0 } else { 0.0 };
                        let accel = (target_z - rod.z) * 160.0 - rod.vz * 13.8 + gravity;
                        rod.vz += accel * dt;
                        rod.z = (rod.z + rod.vz * dt).min(58.0);
                        if rod.z < 0.0 {
                            rod.z = 0.0;
                            if rod.vz < -12.0 {
                                rod.vz = -rod.vz * 0.24;
                            } else {
                                rod.vz = 0.0;
                            }
                        }
                    }
                }

                if run_matrix {
                    let al_bass_edge = al_bus.band_edge(0);
                    if (snap.beat_triggered
                        || bass_flux > 0.078
                        || mid_flux > 0.088
                        || al_bass_edge > 0.55)
                        && self.matrix_kick_cd <= 0.0
                    {
                        self.shockwave_radius = 0.04;
                        self.shockwave_strength = (0.42
                            + in_bass * 0.45
                            + bass_flux * 1.8
                            + mid_flux * 1.4
                            + al_bass_edge * 0.35)
                            .clamp(0.32, 0.98);
                        self.matrix_kick_cd = 0.135;
                    } else {
                        self.shockwave_radius += (2.15 + in_bass * 0.95) * dt;
                        self.shockwave_strength *= (-3.4 * dt).exp();
                    }

                    let radial_phase = self.time_sec * 4.8;
                    for p in &mut self.matrix_pillars {
                        let d = p.dist_norm;
                        let core_dome = (-2.65 * d * d).exp();
                        let mid_ring = (-((d - 0.52) * 3.1).powi(2)).exp();
                        let outer_skirt =
                            ((d - 0.55) * 1.4).clamp(0.0, 1.0) * (1.38 - d).clamp(0.0, 1.0);

                        let azim = (((p.angle + PI) / TAU) * 20.0).floor() as usize % 20;
                        let spec_bin = ((d * 38.0) as usize + azim).min(61);
                        let hi_bin = (36 + ((p.seed * 24.0) as usize)).min(62);
                        let band_e = (clean_unit(snap.spectrum_64[spec_bin]) * agc_inv).clamp(0.0, 1.25);
                        let hi_e = (clean_unit(snap.spectrum_64[hi_bin]) * agc_inv).clamp(0.0, 1.15);

                        let al_delay = (d * 22.0).round() as usize;
                        let al_band = if d < 0.36 {
                            0
                        } else if d < 0.72 {
                            1
                        } else if d < 1.02 {
                            2
                        } else {
                            3
                        };
                        let al_wave = al_bus.band_delay(al_band, al_delay) * 0.65
                            + al_bands[al_band] * 0.35;

                        let ripple = (d * 10.5 - radial_phase + p.seed * 4.2 + p.angle * 2.0).sin()
                            * 0.5
                            + 0.5;
                        let micro =
                            (self.time_sec * (5.6 + p.seed * 4.8) + p.seed * 23.0).sin() * 0.5
                                + 0.5;

                        let sw_dist = d - self.shockwave_radius;
                        let shockwave_lift =
                            (-sw_dist * sw_dist * 38.0).exp() * self.shockwave_strength * 18.0;

                        let core_drive = core_dome
                            * (0.20 + in_bass * 1.05 + in_mid * 0.76 + in_beat * 0.62 + bass_flux * 1.6)
                            * (0.62 + 0.36 * micro + 0.30 * p.seed);
                        let mid_drive = (mid_ring * 0.80 + (1.0 - (d * 0.65).min(0.92)) * 0.48)
                            * (band_e * 0.92 + mid_flux * 1.5)
                            * (0.34 + 0.42 * ripple + 0.24 * micro);
                        let high_drive = outer_skirt
                            * (hi_e * 0.78 + in_high * 0.98 + high_flux * 2.0)
                            * (0.35 + 0.58 * micro);

                        let raw_z = (core_drive * 40.0
                            + mid_drive * 26.0
                            + high_drive * 19.0
                            + shockwave_lift
                            + al_wave * 9.5)
                            * loud_scale;
                        let u_z = (raw_z / 76.0).max(0.0);
                        let target_z = (76.0 * (u_z / (1.0 + 0.45 * u_z))).clamp(0.0, 80.0);

                        if snap.beat_triggered && d < 0.65 {
                            p.vz += core_dome * (92.0 + p.seed * 52.0) * loud_scale;
                        } else if flux_onset && p.seed > 0.58 {
                            p.vz += (mid_flux + high_flux)
                                * 125.0
                                * (0.4 + 0.6 * p.seed)
                                * loud_scale;
                        }

                        let accel = (target_z - p.z) * 175.0 - p.vz * 13.8;
                        p.vz += accel * dt;
                        p.z = (p.z + p.vz * dt).clamp(0.0, 88.0);
                    }
                }
            } else {
                let ema_decay = (-1.6 * dt).exp();
                self.broadband_ema *= ema_decay;
                self.bass_ema *= ema_decay;
                self.mid_ema *= ema_decay;
                self.high_ema *= ema_decay;
                if self.broadband_ema < 1e-5 {
                    self.broadband_ema = 0.0;
                }
                if self.bass_ema < 1e-5 {
                    self.bass_ema = 0.0;
                }
                if self.mid_ema < 1e-5 {
                    self.mid_ema = 0.0;
                }
                if self.high_ema < 1e-5 {
                    self.high_ema = 0.0;
                }
                self.shockwave_radius += 1.45 * dt;
                self.shockwave_strength *= (-2.6 * dt).exp();
                if self.shockwave_strength < 1e-4 {
                    self.shockwave_strength = 0.0;
                }
                self.matrix_kick_cd = (self.matrix_kick_cd - dt).max(0.0);
                self.flux_cooldown_sec = (self.flux_cooldown_sec - dt).max(0.0);
                if run_rods {
                    for rod in &mut self.rods {
                        if rod.z > 0.0 || rod.vz != 0.0 {
                            let accel = -rod.z * 155.0 - rod.vz * 16.5 - 105.0;
                            rod.vz += accel * dt;
                            rod.z += rod.vz * dt;
                            if rod.z <= 0.02 && rod.vz.abs() < 6.0 {
                                rod.z = 0.0;
                                rod.vz = 0.0;
                            } else if rod.z < 0.0 {
                                rod.z = 0.0;
                                rod.vz = -rod.vz * 0.16;
                            }
                        }
                    }
                }
                if run_matrix {
                    for p in &mut self.matrix_pillars {
                        if p.z > 0.0 || p.vz != 0.0 {
                            let accel = -p.z * 165.0 - p.vz * 22.0 - 95.0;
                            p.vz += accel * dt;
                            p.z += p.vz * dt;
                            if p.z <= 0.02 && p.vz.abs() < 6.0 {
                                p.z = 0.0;
                                p.vz = 0.0;
                            } else if p.z < 0.0 {
                                p.z = 0.0;
                                p.vz = -p.vz * 0.12;
                            }
                        }
                    }
                }
            }
        }

        // ---- AudioLink Demo 12: Authentic Windows XP WMP 9/10 Alchemy ----
        if run_wmp_alchemy {
            let al_bands = self.audiolink_bus().current_bands();
            let flux_peak = al_bands[0].max(al_bands[1]).max(al_bands[3]);
            let alchemy_bass =
                (self.inertia_bass * 0.45 + al_bands[0] * 0.65 + flux_peak * 0.15).clamp(0.0, 1.0);
            let alchemy_beat = is_audible
                && (snap.beat_triggered
                    || self.audiolink_bus().band_edge(0) > 0.42
                    || self.audiolink_bus().band_edge(3) > 0.52);
            self.ensure_wmp_alchemy_mut().step(
                dt,
                is_audible,
                &snap.spectrum_64,
                &snap.wave_l,
                &snap.wave_r,
                alchemy_bass,
                alchemy_beat,
            );
        }

        // ---- AudioLink Demo 11: Cloudy Living Backdrop (Silk / Pool / Latent GPU Shader) ----
        if run_cloudy_backdrop {
            self.drop_cooldown = (self.drop_cooldown - dt).max(0.0);
            if !reduce_motion {
                let al_bands = self.audiolink_bus().current_bands();
                let silk_bass = (self.inertia_bass * 0.42 + al_bands[0] * 0.68).clamp(0.0, 1.0);
                let silk_beat = (self.inertia_beat_pulse * 0.40
                    + al_bands[0].max(al_bands[1]).max(al_bands[3]) * 0.72)
                    .clamp(0.0, 1.0);
                let mesh_speed = 0.65 + silk_bass * 1.15 + silk_beat * 0.95;
                self.cloudy_mesh_time = (self.cloudy_mesh_time + dt * mesh_speed) % 10_000.0;

                // Drift Pool leaves smoothly across the water surface
                for (idx, lf) in self.pool_leaves.iter_mut().enumerate() {
                    let vx = 0.011 + (idx as f32) * 0.0022;
                    let vy = 0.005 * ((self.time_sec * 0.35 + (idx as f32) * 1.7).sin());
                    lf[0] += vx * dt;
                    lf[1] += vy * dt;
                    lf[2] = (lf[2] + (0.06 + (idx as f32) * 0.012) * dt) % TAU;
                    if lf[0] > 1.08 {
                        lf[0] = -0.08;
                    }
                    if lf[1] > 1.06 {
                        lf[1] = -0.06;
                    } else if lf[1] < -0.06 {
                        lf[1] = 1.06;
                    }
                }

                // Spawn beat ripples in Summer Pool
                let audio_drop = is_audible
                    && (snap.beat_triggered
                        || self.audiolink_bus().band_edge(0) > 0.42
                        || silk_bass > 0.62)
                    && self.drop_cooldown <= 0.0;
                let ambient_drop = !is_audible
                    && self.cloudy_preset == CloudyBackdropPreset::Pool
                    && self.drop_cooldown <= 0.0
                    && self.ambient_blend > 0.2;
                if audio_drop || ambient_drop {
                    let c = self.pool_drop_cursor as f32 + (self.time_sec * 1.37);
                    let dx = 0.14 + ((c * 0.618_034).fract()) * 0.72;
                    let dy = 0.14 + ((c * 0.381_966 + 0.29).fract()) * 0.72;
                    let strength = if is_audible {
                        (0.68 + silk_bass * 0.42).clamp(0.55, 1.0)
                    } else {
                        0.45
                    };
                    self.pool_drops[self.pool_drop_cursor] = [dx, dy, self.time_sec, strength];
                    self.pool_drop_cursor = (self.pool_drop_cursor + 1) % 8;
                    self.drop_cooldown = if is_audible { 0.28 } else { 2.4 };
                }

                // Smoothly decay pointer stir for Silk
                let ptr_decay = (-3.2 * dt).exp();
                self.silk_pointer[2] *= ptr_decay;
                if self.silk_pointer[2] < 1e-4 {
                    self.silk_pointer[2] = 0.0;
                }
                self.silk_pull[0] *= ptr_decay;
                self.silk_pull[1] *= ptr_decay;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        snap: &LiveVisualizerSnapshot,
        track: &VizTrackMeta,
        expected_specs: Option<&StreamAudioSpecs>,
        expected_badge: Option<&str>,
        prefs: &AudioPrefs,
        devices: &[AudioOutputDevice],
        artwork_key: Option<&str>,
        measured_fps: f32,
        is_animating: bool,
        fps_cap_label: &str,
        show_spatial_pill: bool,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        self.hit_zones.clear();
        self.shader_compiling_active = false;
        crate::audio_viz::set_active_viz_style_inspector(self.style == VizStyle::AudioInspector);
        crate::audio_viz::set_active_viz_style_soundfield(self.style == VizStyle::SoundfieldLab);
        crate::audio_viz::set_active_viz_style_osu_circle(self.style == VizStyle::OsuCircle);

        let pad = 22.0;
        let immersive = !self.style.is_instrument();

        if immersive {
            let full_canvas = self.immersive_full_rect.unwrap_or(area);
            let hud_alpha = self.immersive_hud_opacity.clamp(0.0, 1.0);

            // 1. Draw the active non-instrument visualizer FIRST edge-to-edge across the ENTIRE window
            match self.style {
                VizStyle::OsuCircle => {
                    self.draw_osu_circle_style(
                        r,
                        full_canvas,
                        snap,
                        artwork_key,
                        hovered_pt,
                        mouse_down,
                    );
                }
                VizStyle::AudioLink => {
                    self.process_custom_viz_pointer(hovered_pt, mouse_down);
                    self.draw_audiolink_style(r, full_canvas, snap, track, artwork_key, hovered_pt);
                }
                VizStyle::AudioInspector | VizStyle::SoundfieldLab => {}
            }

            // 2. Float translucent Liquid Glass switcher bar + style HUD cleanly ON TOP of the canvas
            if hud_alpha > 0.02 {
                let hud_hit_start = self.hit_zones.len();
                let pushed_hud = if hud_alpha < 0.99 {
                    r.push_opacity_layer(full_canvas, hud_alpha)
                } else {
                    false
                };
                let top_y = area.y + 52.0;
                let extra_shift = self.draw_style_switcher_bar(
                    r,
                    area,
                    top_y,
                    pad,
                    0.0,
                    0.0,
                    hovered_pt,
                    mouse_down,
                    reduce_transparency,
                );
                let hud_sub_y = top_y + 42.0 + extra_shift;
                let bottom_safe_y = area.bottom() - 96.0;

                match self.style {
                    VizStyle::OsuCircle => {
                        self.draw_osu_hud(
                            r,
                            area,
                            snap,
                            hud_sub_y,
                            bottom_safe_y,
                            hovered_pt,
                            mouse_down,
                            reduce_transparency,
                        );
                    }
                    VizStyle::AudioLink => {
                        self.draw_audiolink_hud(
                            r,
                            area,
                            snap,
                            track,
                            hud_sub_y,
                            bottom_safe_y,
                            hovered_pt,
                            mouse_down,
                            reduce_transparency,
                        );
                    }
                    VizStyle::AudioInspector | VizStyle::SoundfieldLab => {}
                }

                // Gate HUD hit regions when faded out / nearly invisible so hidden pills cannot be clicked.
                if hud_alpha <= 0.20 {
                    self.hit_zones.truncate(hud_hit_start);
                    self.custom_viz_controls.clear();
                }

                if pushed_hud {
                    r.pop_layer();
                }
            }
            if self.style == VizStyle::AudioLink && self.active_custom_viz_id.is_some() {
                let bottom_safe_y = area.bottom() - 96.0;
                if hud_alpha <= 0.02 {
                    self.custom_viz_controls.clear();
                }
                self.draw_custom_viz_error_overlay(
                    r,
                    area,
                    pad,
                    bottom_safe_y,
                    hovered_pt,
                    mouse_down,
                    reduce_transparency,
                );
            }
            return;
        }

        // Instrument dashboard layout (AudioInspector, SoundfieldLab)
        let top_y = area.y + 56.0;

        // Left title "可视化"
        r.draw_text(
            "可视化",
            RectF::new(area.x + pad, top_y, 92.0, 34.0),
            24.0,
            700,
            Theme::TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );

        // Right FPS telemetry badge
        let fps_txt = if !is_animating {
            format!("静默待机 · {}", fps_cap_label)
        } else if measured_fps > 1.0 {
            format!("{:.0} Hz · {}", measured_fps, fps_cap_label)
        } else {
            format!("60+ Hz · {}", fps_cap_label)
        };
        let fps_w = if area.w >= 1200.0 { 154.0 } else { 118.0 };
        r.draw_mono_text(
            &fps_txt,
            RectF::new(area.right() - pad - fps_w, top_y, fps_w, 34.0),
            11.2,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Right,
            true,
        );

        let extra_body_shift = self.draw_style_switcher_bar(
            r,
            area,
            top_y,
            pad,
            96.0,
            fps_w,
            hovered_pt,
            mouse_down,
            reduce_transparency,
        );

        let body_y = top_y + 44.0 + extra_body_shift;
        let body = RectF::new(
            area.x + pad,
            body_y,
            (area.w - pad * 2.0).max(200.0),
            (area.bottom() - body_y - 86.0).max(220.0),
        );

        match self.style {
            VizStyle::AudioInspector => {
                self.draw_audio_inspector_style(
                    r,
                    body,
                    snap,
                    track,
                    expected_specs,
                    expected_badge,
                    prefs,
                    devices,
                    show_spatial_pill,
                    hovered_pt,
                    mouse_down,
                    reduce_transparency,
                );
            }
            VizStyle::SoundfieldLab => {
                self.draw_soundfield_lab_style(
                    r,
                    body,
                    snap,
                    hovered_pt,
                    mouse_down,
                    reduce_transparency,
                );
            }
            VizStyle::OsuCircle | VizStyle::AudioLink => {}
        }
    }

    /// Clean single-row 4-style Liquid Glass Switcher Bar (zero clipping across desktop & narrow viewports).
    #[allow(clippy::too_many_arguments)]
    fn draw_style_switcher_bar(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        top_y: f32,
        pad: f32,
        left_reserve: f32,
        right_reserve: f32,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) -> f32 {
        let max_avail =
            (area.w - pad * 2.0 - left_reserve - right_reserve - 16.0).max(260.0);
        let seg_w = (area.w - 180.0).clamp(320.0, 440.0).min(max_avail);
        let min_x = area.x + pad + left_reserve;
        let max_x = (area.right() - pad - right_reserve - 8.0 - seg_w).max(min_x);
        let seg_x = (area.center_x() - seg_w * 0.5).clamp(min_x, max_x);
        let seg_rect = RectF::new(seg_x, top_y, seg_w, 34.0);
        r.draw_liquid_glass_button(
            seg_rect,
            17.0,
            GlassBtnVariant::Subtle,
            false,
            false,
            hovered_pt,
            reduce_transparency,
        );
        let pill_w = (seg_w - 8.0) / (VizStyle::ALL.len() as f32);
        let font_sz = if pill_w < 78.0 { 10.6 } else { 11.4 };
        for (idx, &st) in VizStyle::ALL.iter().enumerate() {
            let ir = RectF::new(
                seg_rect.x + 4.0 + (idx as f32) * pill_w,
                seg_rect.y + 3.0,
                pill_w,
                28.0,
            );
            self.draw_style_pill(r, ir, st, font_sz, hovered_pt, mouse_down, reduce_transparency);
        }
        0.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_style_pill(
        &mut self,
        r: &mut D2DRenderer,
        ir: RectF,
        st: VizStyle,
        font_size: f32,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let is_sel = self.style == st;
        let is_hov = ir.contains(hovered_pt.0, hovered_pt.1);
        let rad = ir.h * 0.5;
        if is_sel {
            r.draw_liquid_glass_button(
                ir,
                rad,
                GlassBtnVariant::Tinted(Theme::accent()),
                is_hov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
        } else if is_hov {
            r.draw_liquid_glass_button(
                ir,
                rad,
                GlassBtnVariant::Regular,
                true,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
        }
        r.draw_text(
            st.label(),
            ir,
            font_size,
            if is_sel { 600 } else { 400 },
            if is_sel || is_hov {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_zones
            .push(VizHitZone::control(ir, VizHitAction::SelectStyle(st)));
    }

    // ========================================================================
    // Style 0: Merged Audio Quality Inspector + Soundstage (ONLY style showing quality details!)
    // ========================================================================
    #[allow(clippy::too_many_arguments)]
    fn draw_audio_inspector_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        snap: &LiveVisualizerSnapshot,
        track: &VizTrackMeta,
        expected_specs: Option<&StreamAudioSpecs>,
        expected_badge: Option<&str>,
        prefs: &AudioPrefs,
        devices: &[AudioOutputDevice],
        show_spatial_pill: bool,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let gap = 12.0;
        let top_cards_h = 124.0f32.min(body.h * 0.29).max(106.0);
        let half_w = (body.w - gap) * 0.5;

        // --- Card A: Expected Stream Audio Quality (restrained 3-line hierarchy) ---
        let exp_card = RectF::new(body.x, body.y, half_w, top_cards_h);
        r.fill_rounded_rect(exp_card, 12.0, Theme::BG_ELEVATED);
        r.stroke_rounded_rect(exp_card, 12.0, Theme::SEPARATOR, 1.0);

        let pb_status = if track.active {
            track.status.as_str()
        } else {
            ""
        };
        let (exp_status, exp_tier, exp_spec) = format_expected_quality_lines(
            pb_status,
            expected_specs,
            expected_badge,
            prefs,
            snap,
        );

        let status_col = if exp_status == "Playing" {
            Theme::SIGNAL_GREEN
        } else {
            Theme::TEXT_MUTED
        };
        r.draw_text(
            &exp_status,
            RectF::new(exp_card.x + 14.0, exp_card.y + 10.0, exp_card.w - 28.0, 16.0),
            11.5,
            600,
            status_col,
            TextAlign::Left,
            true,
            false,
        );
        let exp_is_hires = exp_tier == "高解析度无损" && exp_card.w >= 260.0;
        let exp_tier_w = if exp_is_hires {
            (exp_card.w - 116.0).max(80.0)
        } else {
            exp_card.w - 28.0
        };
        r.draw_text(
            &exp_tier,
            RectF::new(exp_card.x + 14.0, exp_card.y + 30.0, exp_tier_w, 26.0),
            17.5,
            700,
            Theme::TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );
        if exp_is_hires {
            r.draw_hires_badge(
                RectF::new(exp_card.right() - 84.0, exp_card.y + 34.0, 70.0, 18.0),
                false,
                Theme::TEXT_PRIMARY.with_alpha(0.84),
            );
        }
        r.draw_mono_text(
            &exp_spec,
            RectF::new(exp_card.x + 14.0, exp_card.y + 59.0, exp_card.w - 28.0, 18.0),
            12.2,
            500,
            Theme::SIGNAL_CYAN,
            TextAlign::Left,
            true,
        );

        // Quick Tier Pills at bottom of Expected Card (spatial/Atmos hidden by default unless enabled)
        let tiers: &[(&str, i64, bool, i64)] = if show_spatial_pill || prefs.dolby_atmos_setting == 20 {
            &[
                ("Hi-Res", 20i64, true, 30i64),
                ("无损", 15, true, 30),
                ("AAC", 10, false, 30),
                ("全景声", 20, true, 20),
            ]
        } else {
            &[
                ("Hi-Res", 20i64, true, 30i64),
                ("无损", 15, true, 30),
                ("AAC", 10, false, 30),
            ]
        };
        let mut pill_x = exp_card.x + 14.0;
        let pill_y = exp_card.bottom() - 28.0;
        for &(lbl, q, loss, atm) in tiers {
            let active = if atm == 20 {
                prefs.dolby_atmos_setting == 20
            } else if !loss {
                !prefs.lossless_enabled && prefs.dolby_atmos_setting != 20
            } else {
                prefs.lossless_enabled
                    && prefs.dolby_atmos_setting != 20
                    && prefs.streaming_audio_quality == q
            };
            let pr = RectF::new(pill_x, pill_y, 52.0, 21.0);
            let is_hov = pr.contains(hovered_pt.0, hovered_pt.1);
            r.draw_liquid_glass_button(
                pr,
                10.5,
                if active {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else {
                    GlassBtnVariant::Subtle
                },
                is_hov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
            r.draw_text(
                lbl,
                pr,
                11.0,
                if active { 600 } else { 400 },
                if active || is_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_zones.push(VizHitZone::control(
                pr,
                VizHitAction::SwitchQualityTier(q, loss, atm),
            ));
            pill_x += 57.0;
        }

        if devices.len() > 1 {
            let dev_btn = RectF::new(exp_card.right() - 80.0, pill_y, 66.0, 21.0);
            if dev_btn.x > pill_x + 4.0 {
                let dev_hov = dev_btn.contains(hovered_pt.0, hovered_pt.1);
                r.draw_liquid_glass_button(
                    dev_btn,
                    10.5,
                    GlassBtnVariant::Subtle,
                    dev_hov,
                    mouse_down,
                    hovered_pt,
                    reduce_transparency,
                );
                r.draw_text(
                    "切换设备",
                    dev_btn,
                    10.8,
                    500,
                    if dev_hov {
                        Theme::TEXT_PRIMARY
                    } else {
                        Theme::TEXT_SECONDARY
                    },
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_zones.push(VizHitZone::control(
                    dev_btn,
                    VizHitAction::CycleOutputDevice,
                ));
            }
        }

        // --- Card B: Actual Detected System Audio Quality (Maximally Restrained, ZERO Color Transitions) ---
        let det_card = RectF::new(exp_card.right() + gap, body.y, half_w, top_cards_h);
        r.fill_rounded_rect(det_card, 12.0, Theme::BG_ELEVATED);
        r.stroke_rounded_rect(det_card, 12.0, Theme::SEPARATOR, 1.0);

        let rst_btn = RectF::new(det_card.right() - 48.0, det_card.y + 8.0, 36.0, 21.0);
        let frz_btn = RectF::new(rst_btn.x - 42.0, det_card.y + 8.0, 38.0, 21.0);
        let auto_btn = RectF::new(frz_btn.x - 56.0, det_card.y + 8.0, 52.0, 21.0);

        let hdr_avail_w = inspector_detected_header_avail_w(det_card.w);
        let status_hdr =
            format_inspector_detected_header(snap.active_signal, snap.confidence_pct, hdr_avail_w);
        r.draw_text(
            &status_hdr,
            RectF::new(det_card.x + 14.0, det_card.y + 10.0, hdr_avail_w, 16.0),
            INSPECTOR_HEADER_FONT_SIZE,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Left,
            true,
            false,
        );
        for (br, lbl, is_active_toggle, act) in [
            (
                auto_btn,
                if snap.auto_reset_silence {
                    "自动清零"
                } else {
                    "保持"
                },
                snap.auto_reset_silence,
                VizHitAction::InspectorToggleAutoReset,
            ),
            (
                frz_btn,
                if snap.paused { "恢复" } else { "冻结" },
                snap.paused,
                VizHitAction::InspectorTogglePause,
            ),
            (rst_btn, "重测", false, VizHitAction::InspectorReset),
        ] {
            let bhov = br.contains(hovered_pt.0, hovered_pt.1);
            r.draw_liquid_glass_button(
                br,
                10.5,
                GlassBtnVariant::Subtle,
                bhov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
            if is_active_toggle {
                r.stroke_rounded_rect(br, 10.5, Color::rgba(255, 255, 255, 0.22), 1.0);
            }
            r.draw_text(
                lbl,
                br,
                10.6,
                500,
                if is_active_toggle || bhov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_zones.push(VizHitZone::control(br, act));
        }

        let det_is_hires = det_card.w >= 260.0
            && (snap.tier_code == "hires_lossless"
                || snap.verdict_title.contains("Hi-Res")
                || snap.verdict_title.contains("高解析"));
        let det_title_w = if det_is_hires {
            (det_card.w - 116.0).max(80.0)
        } else {
            det_card.w - 28.0
        };
        r.draw_text(
            &snap.verdict_title,
            RectF::new(det_card.x + 14.0, det_card.y + 30.0, det_title_w, 26.0),
            16.5,
            600,
            Theme::TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );
        if det_is_hires {
            r.draw_hires_badge(
                RectF::new(det_card.right() - 84.0, det_card.y + 34.0, 70.0, 18.0),
                false,
                Theme::TEXT_PRIMARY.with_alpha(0.84),
            );
        }

        let cut_str = if snap.cutoff_hz > 1000.0 {
            format!("{:.1} kHz", snap.cutoff_hz / 1000.0)
        } else {
            "--".to_string()
        };
        let det_spec = if snap.active_signal || snap.paused {
            format!(
                "{cut_str} · {} · {}",
                snap.detected_bit_grid, snap.estimated_bitrate
            )
        } else {
            format!(
                "{:.1} kHz / {}-bit",
                snap.sample_rate as f32 / 1000.0,
                snap.bit_depth
            )
        };
        r.draw_mono_text(
            &det_spec,
            RectF::new(det_card.x + 14.0, det_card.y + 59.0, det_card.w - 28.0, 18.0),
            11.8,
            500,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
        );

        let det_foot = if snap.active_signal || snap.paused {
            format!(
                "落差 {:.1} dB · 空洞 {:.1}% · {:.1} dBFS",
                snap.brickwall_drop_db, snap.mdct_hole_pct, snap.rms_db
            )
        } else {
            snap.device_name.clone()
        };
        r.draw_mono_text(
            &det_foot,
            RectF::new(
                det_card.x + 14.0,
                det_card.bottom() - 26.0,
                det_card.w - 28.0,
                16.0,
            ),
            10.8,
            400,
            Theme::TEXT_MUTED,
            TextAlign::Left,
            true,
        );

        // --- 2x2 High-Refresh Instrument Grid ---
        let grid_y = body.y + top_cards_h + gap;
        let grid_h = (body.bottom() - grid_y).max(160.0);
        let cell_h = (grid_h - gap) * 0.5;

        let p_tl = RectF::new(body.x, grid_y, half_w, cell_h);
        let p_tr = RectF::new(body.x + half_w + gap, grid_y, half_w, cell_h);
        let p_bl = RectF::new(body.x, grid_y + cell_h + gap, half_w, cell_h);
        let p_br = RectF::new(body.x + half_w + gap, grid_y + cell_h + gap, half_w, cell_h);

        self.draw_waterfall_panel(r, p_tl, snap);
        self.draw_fft_cutoff_panel(r, p_tr, snap);
        self.draw_soundstage_panel(r, p_bl, snap);
        self.draw_musical_scope_panel(r, p_br, snap);
    }

    fn draw_waterfall_panel(
        &self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        let nyq_hz = snap.nyquist_hz.max(8_000.0);
        let disp_max_hz = self.adaptive_max_hz.clamp(8_000.0, nyq_hz);
        let disp_khz = disp_max_hz / 1000.0;
        r.draw_text(
            &format!("声谱瀑布 · 0–{disp_khz:.0} kHz"),
            RectF::new(panel.x + 12.0, panel.y + 6.0, panel.w - 24.0, 18.0),
            11.5,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );

        let plot = RectF::new(
            panel.x + 40.0,
            panel.y + 30.0,
            (panel.w - 50.0).max(40.0),
            (panel.h - 38.0).max(40.0),
        );
        r.update_and_draw_waterfall(
            plot,
            &snap.inst_spectrum_db,
            Some(&snap.inst_spectrum_low24_db),
            nyq_hz,
            disp_max_hz,
            !snap.paused && snap.active_signal,
            self.last_dt_sec,
        );

        let step_k = if disp_khz > 52.0 {
            16.0
        } else if disp_khz > 28.0 {
            8.0
        } else {
            4.0
        };
        let mut khz = 0.0f32;
        while khz <= disp_khz + 0.05 {
            let y = plot.y + plot.h * (1.0 - (khz / disp_khz).clamp(0.0, 1.0));
            r.draw_line(
                plot.x,
                y,
                plot.right(),
                y,
                Color::rgba(255, 255, 255, 0.08),
                1.0,
            );
            r.draw_mono_text(
                &format!("{khz:.0}k"),
                RectF::new(panel.x + 2.0, y - 7.0, 34.0, 14.0),
                10.0,
                400,
                Theme::TEXT_MUTED,
                TextAlign::Right,
                true,
            );
            khz += step_k;
        }

        if snap.cutoff_hz > 4000.0 && snap.analyzed_frames >= 4 {
            let ratio = (snap.cutoff_hz / disp_max_hz.max(1.0)).clamp(0.0, 1.0);
            let cy = plot.y + plot.h * (1.0 - ratio);
            let is_lossy_cut = snap.tier_code.starts_with("lossy");
            let line_col = if is_lossy_cut {
                Theme::accent()
            } else {
                Theme::SIGNAL_CYAN
            };
            r.draw_line(plot.x, cy, plot.right(), cy, line_col, 1.5);
            let tag_rect = RectF::new(plot.x + 6.0, (cy - 18.0).max(plot.y + 2.0), 74.0, 16.0);
            r.fill_rounded_rect(tag_rect, 4.0, Color::rgba(8, 10, 16, 0.84));
            let tag_lbl = format!("{:.1} kHz", snap.cutoff_hz / 1000.0);
            r.draw_mono_text(
                &tag_lbl,
                tag_rect,
                10.0,
                600,
                line_col,
                TextAlign::Center,
                true,
            );
        }
    }

    fn draw_fft_cutoff_panel(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        let nyq = snap.nyquist_hz.max(8_000.0);
        let disp_max = self.adaptive_max_hz.clamp(8_000.0, nyq);
        let disp_khz = disp_max / 1000.0;
        r.draw_text(
            &format!("FFT 频谱 · 0–{disp_khz:.0} kHz"),
            RectF::new(panel.x + 12.0, panel.y + 6.0, panel.w - 24.0, 18.0),
            11.5,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );

        let plot = RectF::new(
            panel.x + 38.0,
            panel.y + 30.0,
            (panel.w - 48.0).max(40.0),
            (panel.h - 46.0).max(40.0),
        );
        let min_db = -108.0f32;
        let max_db = 0.0f32;

        for &db in &[0.0f32, -24.0, -48.0, -72.0, -96.0] {
            let y = plot.y + plot.h * ((max_db - db) / (max_db - min_db));
            r.draw_line(
                plot.x,
                y,
                plot.right(),
                y,
                Color::rgba(255, 255, 255, 0.065),
                1.0,
            );
            r.draw_mono_text(
                &format!("{db:.0}"),
                RectF::new(panel.x + 2.0, y - 7.0, 32.0, 14.0),
                9.8,
                400,
                Theme::TEXT_MUTED,
                TextAlign::Right,
                true,
            );
        }

        for &(hz, col) in &[
            (16_000.0f32, Color::rgba(250, 45, 72, 0.25)),
            (20_000.0f32, Color::rgba(191, 90, 242, 0.28)),
            (22_050.0f32, Color::rgba(48, 209, 88, 0.28)),
            (24_000.0f32, Color::rgba(50, 173, 230, 0.26)),
            (48_000.0f32, Color::rgba(255, 190, 56, 0.26)),
        ] {
            if hz < disp_max - 200.0 {
                let x = plot.x + plot.w * (hz / disp_max);
                r.draw_line(x, plot.y, x, plot.bottom(), col, 1.0);
            }
        }

        let step_k = if disp_khz > 52.0 {
            16.0
        } else if disp_khz > 28.0 {
            8.0
        } else {
            4.0
        };
        let mut k = 0.0f32;
        while k <= disp_khz + 0.05 {
            let x = plot.x + plot.w * (k / disp_khz).clamp(0.0, 1.0);
            r.draw_mono_text(
                &format!("{k:.0}k"),
                RectF::new(x - 16.0, plot.bottom() + 2.0, 32.0, 14.0),
                9.8,
                400,
                Theme::TEXT_MUTED,
                TextAlign::Center,
                true,
            );
            k += step_k;
        }

        let use_low24 = disp_max <= 24_050.0 && snap.peak_envelope_low24_db.len() >= 64;
        let low_cap_hz = nyq.min(24_000.0);
        let fill_curve = |pts: &mut Vec<(f32, f32)>, bins: &[f32], src_max_hz: f32| {
            let n_src = bins.len();
            pts.clear();
            const CURVE_SAMPLES: usize = 128;
            for i in 0..CURVE_SAMPLES {
                let u = (i as f32) / ((CURVE_SAMPLES - 1) as f32);
                let freq = u * disp_max;
                let pos = ((freq / src_max_hz.max(1.0)) * ((n_src - 1) as f32))
                    .clamp(0.0, (n_src - 1) as f32);
                let i0 = pos.floor() as usize;
                let i1 = (i0 + 1).min(n_src - 1);
                let frac = pos - (i0 as f32);
                let db = (bins[i0] + (bins[i1] - bins[i0]) * frac).clamp(min_db, max_db);
                let x = plot.x + u * plot.w;
                let y = plot.y + plot.h * ((max_db - db) / (max_db - min_db));
                pts.push((x, y));
            }
        };

        let env_bins = if use_low24 {
            (&snap.peak_envelope_low24_db, low_cap_hz)
        } else {
            (&snap.peak_envelope_db, nyq)
        };
        if env_bins.0.len() >= 64 {
            fill_curve(&mut self.scratch_pts_a, env_bins.0, env_bins.1);
            r.draw_polyline(
                &self.scratch_pts_a,
                Theme::SIGNAL_CYAN.with_alpha(0.92),
                1.6,
                false,
            );
        }

        let inst_bins = if use_low24 && snap.inst_spectrum_low24_db.len() >= 64 {
            (&snap.inst_spectrum_low24_db, low_cap_hz)
        } else {
            (&snap.inst_spectrum_db, nyq)
        };
        if inst_bins.0.len() >= 64 {
            fill_curve(&mut self.scratch_pts_a, inst_bins.0, inst_bins.1);
            r.draw_polyline(
                &self.scratch_pts_a,
                Theme::accent().with_alpha(0.84),
                1.25,
                false,
            );
        }

        if snap.cutoff_hz > 4000.0 && snap.analyzed_frames >= 4 {
            let cx = plot.x + (snap.cutoff_hz / disp_max).clamp(0.0, 1.0) * plot.w;
            r.draw_line(cx, plot.y, cx, plot.bottom(), Theme::SIGNAL_AMBER, 1.6);
        }
    }

    /// Panel 3 (BL): Stereo Soundstage / Goniometer (`声场图`) backed by a continuous-decay CRT
    /// phosphor surface (`SoundstagePhosphorSurface`). Click panel to toggle monochrome <-> 5-band!
    fn draw_soundstage_panel(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        self.hit_zones.push(VizHitZone::control(
            panel,
            VizHitAction::ToggleSoundstageColorMode,
        ));

        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "声场图",
            RectF::new(panel.x + 12.0, panel.y + 6.0, 64.0, 18.0),
            11.5,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );
        let stage_hdr_metrics = if snap.active_signal || snap.paused {
            format!(
                "{:.0}% · {:+.2}",
                snap.stereo_width_pct, snap.phase_correlation
            )
        } else {
            "-- · --".to_string()
        };
        r.draw_mono_text(
            &stage_hdr_metrics,
            RectF::new(panel.right() - 120.0, panel.y + 6.0, 108.0, 18.0),
            10.5,
            500,
            if snap.active_signal {
                Theme::SIGNAL_CYAN
            } else {
                Theme::TEXT_MUTED
            },
            TextAlign::Right,
            true,
        );

        let stage_rect = RectF::new(
            panel.x + 12.0,
            panel.y + 26.0,
            panel.w - 24.0,
            (panel.h - 46.0).max(40.0),
        );
        let cx = stage_rect.center_x();
        let rad = (stage_rect.w * 0.44).min(stage_rect.h - 22.0).max(28.0);
        let cy = (stage_rect.bottom() - 10.0).max(stage_rect.y + rad + 12.0);

        // Cached upper-semicircle concentric reference arcs (0.33, 0.66, 1.0)
        let arc_key = (cx.to_bits(), cy.to_bits(), rad.to_bits());
        if self.soundstage_arcs_cache.0 != arc_key.0
            || self.soundstage_arcs_cache.1 != arc_key.1
            || self.soundstage_arcs_cache.2 != arc_key.2
            || self.soundstage_arcs_cache.3[0].is_empty()
        {
            const FRACS: [f32; 3] = [1.0, 0.66, 0.33];
            for (idx, &frac) in FRACS.iter().enumerate() {
                let rr = rad * frac;
                let dst = &mut self.soundstage_arcs_cache.3[idx];
                dst.clear();
                dst.reserve(37);
                for k in 0..=36 {
                    let ang = (k as f32 / 36.0) * PI;
                    dst.push((cx + rr * ang.cos(), cy - rr * ang.sin()));
                }
            }
            self.soundstage_arcs_cache.0 = arc_key.0;
            self.soundstage_arcs_cache.1 = arc_key.1;
            self.soundstage_arcs_cache.2 = arc_key.2;
        }
        for (idx, a) in [(0usize, 0.13f32), (1, 0.08), (2, 0.05)] {
            r.draw_polyline(
                &self.soundstage_arcs_cache.3[idx],
                Color::rgba(255, 255, 255, a),
                1.0,
                false,
            );
        }
        r.draw_line(cx - rad, cy, cx + rad, cy, Color::rgba(255, 255, 255, 0.12), 1.0);
        r.draw_line(cx, cy, cx, cy - rad, Color::rgba(255, 255, 255, 0.12), 1.0);
        let diag = rad * FRAC_1_SQRT_2;
        r.draw_line(cx, cy, cx - diag, cy - diag, Color::rgba(50, 173, 230, 0.22), 1.0);
        r.draw_line(cx, cy, cx + diag, cy - diag, Color::rgba(250, 45, 72, 0.22), 1.0);

        r.draw_mono_text(
            "M",
            RectF::new(cx - 10.0, cy - rad - 13.0, 20.0, 12.0),
            9.5,
            600,
            Theme::TEXT_MUTED,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "L",
            RectF::new(cx - diag - 15.0, cy - diag - 11.0, 15.0, 12.0),
            9.5,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(cx + diag + 1.0, cy - diag - 11.0, 15.0, 12.0),
            9.5,
            600,
            Theme::accent(),
            TextAlign::Center,
            true,
        );

        // Compact color mode indicator in top-left of Soundstage panel
        let mut lx = panel.x + 12.0;
        let ly = panel.y + 26.0;
        if self.soundstage_multicolor {
            let lang = crate::i18n::active_resolved_language();
            for b in 0..5 {
                let col = SOUNDSTAGE_BAND_COLORS[b];
                r.fill_circle(lx + 4.0, ly + 6.0, 3.0, col);
                let lbl = soundstage_band_label_localized(b, lang);
                let lw = if lbl.chars().count() > 1 { 24.0 } else { 15.0 };
                r.draw_text(
                    lbl,
                    RectF::new(lx + 9.0, ly, lw, 12.0),
                    9.2,
                    500,
                    Theme::TEXT_MUTED,
                    TextAlign::Left,
                    true,
                    false,
                );
                lx += lw + 12.0;
            }
        } else {
            r.fill_circle(lx + 4.0, ly + 6.0, 3.0, SOUNDSTAGE_MONO_BLUE);
            r.draw_text(
                "单色",
                RectF::new(lx + 10.0, ly, 34.0, 12.0),
                9.2,
                500,
                Theme::TEXT_MUTED,
                TextAlign::Left,
                true,
                false,
            );
        }

        // Subtle white radial stereo-centroid needle drawn BELOW the blue phosphor dots,
        // spanning exact outer radius `rad` with zero endpoint dots
        let cent_ang =
            -PI * 0.5 + self.soundfield_lab.rose_centroid_pan.clamp(-1.0, 1.0) * 78.0_f32.to_radians();
        let (csa, cca) = cent_ang.sin_cos();
        let tip_x = cx + rad * cca;
        let tip_y = cy + rad * csa;
        if snap.active_signal || snap.paused {
            r.draw_line(
                cx,
                cy,
                tip_x,
                tip_y,
                Color::rgba(255, 255, 255, 0.34),
                1.2,
            );
        } else {
            r.draw_line(
                cx,
                cy,
                cx,
                cy - rad,
                Color::rgba(255, 255, 255, 0.14),
                1.0,
            );
        }

        // Composite the continuous-decay premultiplied BGRA phosphor surface cleanly over the semicircle!
        if self.soundstage_surface.max_energy > 0.0005 {
            let semi_rect = RectF::new(cx - rad, cy - rad, rad * 2.0, rad + 2.0);
            r.draw_bgra_surface(
                SLOT_SOUNDSTAGE,
                self.soundstage_surface.w as u32,
                self.soundstage_surface.h as u32,
                &self.soundstage_surface.bgra_out,
                semi_rect,
                0.0,
                true,
                1.0,
            );
        } else if !self.last_reduce_motion && self.ambient_blend > 0.01 {
            let breath = 0.5 + 0.5 * (self.ambient_phase * 0.95).sin();
            let glow_r = (rad * (0.14 + 0.08 * breath)).max(10.0);
            r.fill_radial_glow(
                cx,
                cy - 2.0,
                glow_r,
                glow_r * 0.72,
                SOUNDSTAGE_MONO_BLUE.with_alpha((0.10 + 0.08 * breath) * self.ambient_blend),
                SOUNDSTAGE_MONO_BLUE.with_alpha(0.0),
            );
            r.fill_circle(
                cx,
                cy - 2.0,
                1.8 + 0.55 * breath * self.ambient_blend,
                SOUNDSTAGE_MONO_BLUE.with_alpha(0.56 + 0.24 * breath * self.ambient_blend),
            );
        } else {
            r.fill_circle(cx, cy - 2.0, 1.8, SOUNDSTAGE_MONO_BLUE.with_alpha(0.58));
        }

        // Bottom Symmetric Left (`L`) & Right (`R`) AGC-Normalized Channel Level Bars
        let bar_y = panel.bottom() - 16.0;
        let total_bar = RectF::new(panel.x + 26.0, bar_y, (panel.w - 52.0).max(40.0), 6.0);
        let gap_mid = 6.0;
        let half_bar_w = ((total_bar.w - gap_mid) * 0.5).max(12.0);
        let left_track = RectF::new(total_bar.x, bar_y, half_bar_w, 6.0);
        let right_track = RectF::new(total_bar.x + half_bar_w + gap_mid, bar_y, half_bar_w, 6.0);

        r.fill_rounded_rect(left_track, 3.0, Color::rgba(255, 255, 255, 0.08));
        r.fill_rounded_rect(right_track, 3.0, Color::rgba(255, 255, 255, 0.08));
        r.fill_circle(total_bar.center_x(), bar_y + 3.0, 1.6, Theme::TEXT_MUTED);

        let (lvl_l, lvl_r) = (self.smooth_lvl_l, self.smooth_lvl_r);
        if lvl_l > 0.01 {
            let fw_l = (lvl_l * half_bar_w).clamp(3.0, half_bar_w);
            r.fill_rounded_rect(
                RectF::new(left_track.right() - fw_l, bar_y, fw_l, 6.0),
                3.0,
                Theme::SIGNAL_CYAN,
            );
        }
        if lvl_r > 0.01 {
            let fw_r = (lvl_r * half_bar_w).clamp(3.0, half_bar_w);
            r.fill_rounded_rect(
                RectF::new(right_track.x, bar_y, fw_r, 6.0),
                3.0,
                Theme::accent(),
            );
        }

        r.draw_mono_text(
            "L",
            RectF::new(panel.x + 6.0, bar_y - 4.0, 18.0, 14.0),
            9.5,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Left,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(panel.right() - 24.0, bar_y - 4.0, 18.0, 14.0),
            9.5,
            600,
            Theme::accent(),
            TextAlign::Right,
            true,
        );
    }

    /// Panel 4 (BR): Schmitt-Triggered Direct Stereo Oscilloscope (top 40%) + 32-Band Spectrum (bottom 60%)
    fn draw_musical_scope_panel(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "频谱与示波",
            RectF::new(panel.x + 12.0, panel.y + 6.0, panel.w - 150.0, 18.0),
            11.5,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );
        r.draw_mono_text(
            &format!(
                "Peak {:.1} · DR {:.1} dB",
                snap.peak_db_l.max(snap.peak_db_r),
                snap.dynamic_range_db
            ),
            RectF::new(panel.right() - 148.0, panel.y + 6.0, 136.0, 18.0),
            10.5,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Right,
            true,
        );

        let inner = RectF::new(
            panel.x + 12.0,
            panel.y + 26.0,
            (panel.w - 24.0).max(40.0),
            (panel.h - 36.0).max(40.0),
        );
        let wave_h = inner.h * 0.40;
        let spec_y = inner.y + wave_h + 6.0;
        let spec_h = (inner.bottom() - spec_y).max(24.0);

        // Top 40%: Direct Schmitt-triggered 20ms AGC-normalized stereo oscilloscope
        let mid_y = inner.y + wave_h * 0.5;
        r.draw_line(
            inner.x,
            mid_y,
            inner.right(),
            mid_y,
            Color::rgba(255, 255, 255, 0.07),
            1.0,
        );
        {
            const DRAW_PTS: usize = 96;
            self.scratch_pts_a.clear();
            self.scratch_pts_b.clear();
            let denom = (DRAW_PTS - 1) as f32;
            let show_idle_trace = !self.last_reduce_motion && self.ambient_blend > 0.01;
            let phase = self.ambient_phase;

            let (src_l, src_r, src_gain): (&[f32], &[f32], f32) =
                if snap.active_signal && snap.wave_l.len() >= 16 && snap.wave_r.len() >= 16 {
                    (&snap.wave_l, &snap.wave_r, 1.0)
                } else if self.wave_fade > 0.008
                    && self.last_wave_l.len() >= 16
                    && self.last_wave_r.len() >= 16
                {
                    (&self.last_wave_l, &self.last_wave_r, self.wave_fade)
                } else {
                    (&[], &[], 0.0)
                };

            for i in 0..DRAW_PTS {
                let u = (i as f32) / denom;
                let x = inner.x + u * inner.w;
                let idle_env = (u * PI).sin().max(0.0);
                let idle_l = if show_idle_trace {
                    (u * 4.0 * PI - phase * 1.15).sin() * 0.055 * idle_env * self.ambient_blend
                } else {
                    0.0
                };
                let idle_r = if show_idle_trace {
                    (u * 4.0 * PI - phase * 1.15 + 0.65).sin()
                        * 0.044
                        * idle_env
                        * self.ambient_blend
                } else {
                    0.0
                };

                let (sl, sr) = if !src_l.is_empty() && !src_r.is_empty() {
                    let nl = src_l.len();
                    let nr = src_r.len();
                    let pos_l = u * ((nl - 1) as f32);
                    let il0 = (pos_l.floor() as usize).min(nl - 1);
                    let il1 = (il0 + 1).min(nl - 1);
                    let fl = pos_l - (il0 as f32);
                    let vl = src_l[il0] * (1.0 - fl) + src_l[il1] * fl;

                    let pos_r = u * ((nr - 1) as f32);
                    let ir0 = (pos_r.floor() as usize).min(nr - 1);
                    let ir1 = (ir0 + 1).min(nr - 1);
                    let fr = pos_r - (ir0 as f32);
                    let vr = src_r[ir0] * (1.0 - fr) + src_r[ir1] * fr;
                    (
                        if vl.is_finite() { vl * src_gain } else { 0.0 },
                        if vr.is_finite() { vr * src_gain } else { 0.0 },
                    )
                } else {
                    (0.0, 0.0)
                };

                let wl = (sl + idle_l).clamp(-1.0, 1.0);
                let wr = (sr + idle_r).clamp(-1.0, 1.0);
                self.scratch_pts_a.push((x, mid_y - wl * wave_h * 0.44));
                self.scratch_pts_b.push((x, mid_y - wr * wave_h * 0.44));
            }
            r.draw_polyline(
                &self.scratch_pts_b,
                Theme::SIGNAL_CYAN.with_alpha(0.68),
                1.3,
                false,
            );
            r.draw_polyline(
                &self.scratch_pts_a,
                Theme::accent().with_alpha(0.90),
                1.6,
                false,
            );
        }

        // Bottom 60%: 32-band musical spectrum + aligned peak-hold caps
        let step = inner.w / 32.0;
        let bw = (step * 0.68).max(2.5);
        let base_y = spec_y + spec_h;
        for i in 0..32 {
            let v = self.inertia_spec_32[i].clamp(0.0, 1.0);
            let bh = (v * spec_h).max(2.0);
            let bx = inner.x + (i as f32) * step + (step - bw) * 0.5;
            let bar_col = Theme::SIGNAL_CYAN.lerp(Theme::accent(), (i as f32) / 31.0);
            r.fill_rounded_rect(RectF::new(bx, base_y - bh, bw, bh), 2.0, bar_col);

            let pk = snap.peaks_32[i].clamp(0.0, 1.0).max(v);
            if pk > 0.03 {
                r.fill_rect(
                    RectF::new(bx, (base_y - pk * spec_h - 2.0).max(spec_y), bw, 2.0),
                    Color::rgba(255, 255, 255, 0.80),
                );
            }
        }
    }

    // ========================================================================
    // Style 2: Authentic osu!lazer (律动圆环 — Larger Disc + Strict BPM Bounce + Chorus/Kiai, Zero Particles)
    // ========================================================================
    fn draw_osu_circle_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        _snap: &LiveVisualizerSnapshot,
        artwork_key: Option<&str>,
        hovered_pt: (f32, f32),
        mouse_down: bool,
    ) {
        let stage = body;
        let min_dim = stage.w.min(stage.h).max(1.0);
        let base_cx = stage.center_x();
        let base_cy = stage.center_y() - stage.h * 0.008;
        let base_disc_r = min_dim * 0.315;

        // Smooth interactive elastic hover (1.0 -> 1.06, mouse_down -> 0.95) & +-24 DIP rubber-band drag
        let dt = self.last_dt_sec.clamp(0.001, 0.05);
        if self.last_reduce_motion {
            self.osu_hover_scale = 1.0;
            self.osu_hover_vel = 0.0;
            self.osu_drag_offset = [0.0, 0.0];
            self.osu_drag_vel = [0.0, 0.0];
            self.osu_dragging = false;
        } else {
            let cur_cx = base_cx + self.osu_drag_offset[0];
            let cur_cy = base_cy + self.osu_drag_offset[1];
            let dx_c = hovered_pt.0 - cur_cx;
            let dy_c = hovered_pt.1 - cur_cy;
            let in_disc = stage.contains(hovered_pt.0, hovered_pt.1)
                && (dx_c * dx_c + dy_c * dy_c).sqrt() <= base_disc_r * 1.12;

            if !mouse_down {
                self.osu_dragging = false;
            } else if in_disc {
                self.osu_dragging = true;
            }

            let hover_target = if self.osu_dragging {
                0.95
            } else if in_disc {
                1.06
            } else {
                1.0
            };
            let h_force =
                -220.0 * (self.osu_hover_scale - hover_target) - 18.0 * self.osu_hover_vel;
            self.osu_hover_vel += h_force * dt;
            self.osu_hover_scale = (self.osu_hover_scale + self.osu_hover_vel * dt).clamp(0.90, 1.12);
            if (self.osu_hover_scale - hover_target).abs() < 1e-4 && self.osu_hover_vel.abs() < 1e-3
            {
                self.osu_hover_scale = hover_target;
                self.osu_hover_vel = 0.0;
            }

            if self.osu_dragging {
                let pull_x = ((hovered_pt.0 - base_cx) * 0.28).clamp(-24.0, 24.0);
                let pull_y = ((hovered_pt.1 - base_cy) * 0.28).clamp(-24.0, 24.0);
                let dk = (1.0 - (-18.0 * dt).exp()).clamp(0.05, 1.0);
                self.osu_drag_offset[0] =
                    (self.osu_drag_offset[0] + (pull_x - self.osu_drag_offset[0]) * dk)
                        .clamp(-24.0, 24.0);
                self.osu_drag_offset[1] =
                    (self.osu_drag_offset[1] + (pull_y - self.osu_drag_offset[1]) * dk)
                        .clamp(-24.0, 24.0);
                self.osu_drag_vel = [0.0, 0.0];
            } else if self.osu_drag_offset[0].abs() > 0.04
                || self.osu_drag_offset[1].abs() > 0.04
                || self.osu_drag_vel[0].abs() > 0.1
                || self.osu_drag_vel[1].abs() > 0.1
            {
                for ax in 0..2 {
                    let f = -210.0 * self.osu_drag_offset[ax] - 16.0 * self.osu_drag_vel[ax];
                    self.osu_drag_vel[ax] += f * dt;
                    self.osu_drag_offset[ax] =
                        (self.osu_drag_offset[ax] + self.osu_drag_vel[ax] * dt).clamp(-24.0, 24.0);
                }
            } else {
                self.osu_drag_offset = [0.0, 0.0];
                self.osu_drag_vel = [0.0, 0.0];
            }
        }

        let center_uv = [
            ((base_cx + self.osu_drag_offset[0] - stage.x) / stage.w.max(1.0)).clamp(0.25, 0.75),
            ((base_cy + self.osu_drag_offset[1] - stage.y) / stage.h.max(1.0)).clamp(0.25, 0.75),
        ];
        let disc_radius_norm = self.osu_disc_radius_norm();

        let (ripple_scale, ripple_alpha) = if self.osu_ripple_age < 0.52 {
            let u = (self.osu_ripple_age / 0.52).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - u).powi(5);
            (1.0 + 0.12 * ease, 0.28 * (1.0 - ease))
        } else {
            (1.0, 0.0)
        };
        let (impact_scale, impact_alpha) = if self.osu_impact_age < 0.46 {
            let u = (self.osu_impact_age / 0.46).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - u).powi(5);
            (0.94 + 0.30 * ease, 0.88 * (1.0 - ease))
        } else {
            (0.94, 0.0)
        };

        let mut bars_200 = [0.0f32; 200];
        for (i, dst) in bars_200.iter_mut().enumerate() {
            let amb = self.eval_ambient_ripple((i as f32) / 200.0) * 0.65;
            *dst = self.osu_bars[i].max(amb).clamp(0.0, 1.0);
        }

        let art_key = artwork_key.filter(|k| !k.is_empty());
        let has_artwork = art_key.is_some_and(|k| r.has_artwork(k, false));
        let accent_rgb = art_key
            .and_then(|k| r.get_artwork_palette(k))
            .map(|p| [p[0].r, p[0].g, p[0].b])
            .unwrap_or([1.0, 0.4, 0.67]);
        self.osu_last_accent = Color {
            r: accent_rgb[0],
            g: accent_rgb[1],
            b: accent_rgb[2],
            a: 1.0,
        };

        let params = OsuLazerParams {
            time_sec: if self.last_reduce_motion {
                0.0
            } else {
                self.time_sec
            },
            tri_scroll_bg: self.osu_tri_scroll_bg,
            tri_scroll_disc: self.osu_tri_scroll_disc,
            rot_rad: 0.0,
            center_uv,
            disc_radius_norm,
            vis_alpha: (0.50 + 0.35 * self.osu_kiai_blend).clamp(0.50, 0.85),
            kiai_blend: self.osu_kiai_blend,
            bass: self.inertia_bass,
            beat_pulse: self.osu_bpm_beat_pulse,
            ripple_scale,
            ripple_alpha,
            impact_scale,
            impact_alpha,
            flash_alpha: self.osu_flash_alpha,
            has_artwork,
            accent_rgb,
            tri_audiolink_enabled: self.osu_tri_audiolink,
            audiolink_bands: if self.osu_tri_audiolink {
                self.audiolink_bus().current_bands()
            } else {
                [0.0; 4]
            },
            bars_200,
        };

        let cx = stage.x + center_uv[0] * stage.w;
        let cy = stage.y + center_uv[1] * stage.h;
        let disc_r = (disc_radius_norm * min_dim).max(16.0);
        let ring_w = (disc_r * 0.072).max(4.0);

        let shader_key = 100u8;
        let reveal_a = self.current_shader_reveal_alpha(shader_key);
        r.fill_rect(stage, Color::rgb(10, 11, 18));
        let outcome = r.draw_osu_lazer_stage_nonblocking(stage, 0.0, &params, reveal_a);
        self.record_shader_outcome(shader_key, outcome);
        r.push_clip(stage);
        if outcome != GpuShaderDrawOutcome::Ready {
            r.fill_linear_gradient_rect(
                stage,
                0.0,
                stage.x,
                stage.y,
                stage.right(),
                stage.bottom(),
                Color::rgb(10, 11, 18),
                self.osu_last_accent.lerp(Color::rgb(10, 11, 18), 0.80),
            );
            r.fill_circle(cx, cy, disc_r, Color::rgb(235, 88, 158));
            r.stroke_circle(cx, cy, disc_r - ring_w * 0.5, Color::rgb(255, 255, 255), ring_w);
            if outcome == GpuShaderDrawOutcome::Compiling {
                self.draw_shader_loading_pill(r, stage, self.osu_last_accent, false);
            }
        }

        if has_artwork {
            let inner_r = (disc_r * 0.964).max(8.0);
            let disc_rect = RectF::new(cx - inner_r, cy - inner_r, inner_r * 2.0, inner_r * 2.0);
            let clipped = r.push_rounded_clip(disc_rect, inner_r);
            if let Some(k) = art_key {
                let _ = r.draw_rounded_artwork(k, true, disc_rect, inner_r, 1.0);
            }
            if self.osu_flash_alpha > 0.004 {
                r.fill_circle(
                    cx,
                    cy,
                    inner_r,
                    Color::rgba(255, 255, 255, self.osu_flash_alpha * 0.65),
                );
            }
            if clipped {
                r.pop_layer();
            }
            // Crisp pure-white outer rim overlay seamlessly framing circular cover art
            r.stroke_circle(
                cx,
                cy,
                disc_r - ring_w * 0.5,
                Color::rgb(255, 255, 255),
                ring_w,
            );
        } else {
            let em_sz = (disc_r * 0.44).clamp(26.0, 92.0);
            r.draw_text(
                "AM",
                RectF::new(
                    cx - disc_r * 0.75 + 2.0,
                    cy - em_sz * 0.60 + 2.5,
                    disc_r * 1.5,
                    em_sz * 1.25,
                ),
                em_sz,
                800,
                Color::rgba(116, 18, 66, 0.36),
                TextAlign::Center,
                true,
                false,
            );
            r.draw_text(
                "AM",
                RectF::new(cx - disc_r * 0.75, cy - em_sz * 0.60, disc_r * 1.5, em_sz * 1.25),
                em_sz,
                800,
                Color::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
        }

        // Celebratory corner fountain burst particles (triangles, 4-pt stars, glowing spark streaks)
        self.draw_osu_stage_bursts(r, stage);

        r.pop_clip();
    }

    fn draw_osu_stage_bursts(&self, r: &mut D2DRenderer, stage: RectF) {
        for p in &self.osu_stage_bursts {
            if !p.active {
                continue;
            }
            let u = (p.age / p.life.max(0.05)).clamp(0.0, 1.0);
            let fade_in = (u / 0.08).clamp(0.0, 1.0);
            let fade_out = if u < 0.62 {
                1.0
            } else {
                (1.0 - (u - 0.62) / 0.38).clamp(0.0, 1.0)
            };
            let alpha = (fade_in * fade_out * fade_out).clamp(0.0, 1.0);
            if alpha <= 0.015 {
                continue;
            }

            let px = stage.x + p.nx * stage.w;
            let py = stage.y + p.ny * stage.h;
            let sz = p.size * (0.86 + 0.24 * (1.0 - u));
            let col = OSU_BURST_PALETTE[(p.color_idx as usize) % OSU_BURST_PALETTE.len()];

            match p.shape {
                0 => {
                    // Glowing hollow or filled equilateral triangle
                    let mut tri = [(0.0f32, 0.0f32); 3];
                    for i in 0..3 {
                        let a = p.rot + (i as f32) * (TAU / 3.0);
                        let (sa, ca) = a.sin_cos();
                        tri[i] = (px + sz * ca, py + sz * sa);
                    }
                    r.fill_radial_glow(
                        px,
                        py,
                        sz * 1.85,
                        sz * 1.85,
                        col.with_alpha(alpha * 0.24),
                        Color::rgba(0, 0, 0, 0.0),
                    );
                    if p.filled {
                        r.fill_polygon(&tri, col.with_alpha(alpha * 0.84));
                        r.draw_polyline(
                            &tri,
                            Color::rgba(255, 255, 255, alpha * 0.68),
                            1.05,
                            true,
                        );
                    } else {
                        r.draw_polyline(&tri, col.with_alpha(alpha * 0.32), 4.0, true);
                        r.draw_polyline(&tri, col.with_alpha(alpha * 0.94), 1.8, true);
                        r.draw_polyline(
                            &tri,
                            Color::rgba(255, 255, 255, alpha * 0.60),
                            0.85,
                            true,
                        );
                    }
                }
                1 => {
                    // 4-point star / diamond with crisp glowing white core
                    let mut star = [(0.0f32, 0.0f32); 8];
                    let r_out = sz * 1.18;
                    let r_in = sz * 0.34;
                    for i in 0..8 {
                        let rad = if (i & 1) == 0 { r_out } else { r_in };
                        let a = p.rot + (i as f32) * (TAU / 8.0);
                        let (sa, ca) = a.sin_cos();
                        star[i] = (px + rad * ca, py + rad * sa);
                    }
                    r.fill_radial_glow(
                        px,
                        py,
                        r_out * 1.75,
                        r_out * 1.75,
                        col.with_alpha(alpha * 0.30),
                        Color::rgba(0, 0, 0, 0.0),
                    );
                    r.fill_polygon(&star, col.with_alpha(alpha * 0.92));
                    r.fill_circle(
                        px,
                        py,
                        (sz * 0.28).max(1.6),
                        Color::rgba(255, 255, 255, alpha * 0.96),
                    );
                }
                _ => {
                    // Velocity-aligned glowing spark streak
                    let vx_px = p.vx * stage.w;
                    let vy_px = p.vy * stage.h;
                    let spd = vx_px.hypot(vy_px).max(1.0);
                    let dx = vx_px / spd;
                    let dy = vy_px / spd;
                    let len = (sz * 2.1 + spd * 0.022).clamp(11.0, 38.0);
                    let x0 = px - dx * len;
                    let y0 = py - dy * len;
                    r.draw_line(x0, y0, px, py, col.with_alpha(alpha * 0.30), 4.6);
                    r.draw_line(x0, y0, px, py, col.with_alpha(alpha * 0.88), 2.1);
                    r.draw_line(
                        px - dx * len * 0.45,
                        py - dy * len * 0.45,
                        px,
                        py,
                        Color::rgba(255, 255, 255, alpha * 0.95),
                        1.1,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_osu_hud(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        snap: &LiveVisualizerSnapshot,
        hud_sub_y: f32,
        bottom_safe_y: f32,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let pad = 22.0;
        let mode = crate::audio_viz::get_kiai_detector_mode();
        let mode_pill_w = 136.0;
        let mode_pill = RectF::new(area.right() - pad - mode_pill_w, hud_sub_y, mode_pill_w, 26.0);
        let hov = mode_pill.contains(hovered_pt.0, hovered_pt.1);
        r.draw_liquid_glass_button(
            mode_pill,
            13.0,
            GlassBtnVariant::Subtle,
            hov,
            mouse_down,
            hovered_pt,
            reduce_transparency,
        );
        let dot_col = match mode {
            crate::audio_viz::KiaiDetectorMode::Neural => Color::rgb(255, 102, 171),
            crate::audio_viz::KiaiDetectorMode::Heuristic => Theme::SIGNAL_CYAN,
        };
        r.fill_circle(mode_pill.x + 14.0, mode_pill.center_y(), 3.0, dot_col);
        let label_rect = RectF::new(
            mode_pill.x + 22.0,
            mode_pill.y,
            mode_pill.w - 28.0,
            mode_pill.h,
        );
        r.draw_text(
            mode.badge_label(),
            label_rect,
            11.2,
            500,
            if hov {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_zones.push(VizHitZone::control(
            mode_pill,
            VizHitAction::ToggleKiaiDetectorMode,
        ));

        let left_anchor = if mode == crate::audio_viz::KiaiDetectorMode::Neural {
            let sens = crate::audio_viz::get_kiai_sensitivity();
            let sens_pill_w = 104.0;
            let sens_pill = RectF::new(
                mode_pill.x - 8.0 - sens_pill_w,
                hud_sub_y,
                sens_pill_w,
                26.0,
            );
            let sens_hov = sens_pill.contains(hovered_pt.0, hovered_pt.1);
            r.draw_liquid_glass_button(
                sens_pill,
                13.0,
                GlassBtnVariant::Subtle,
                sens_hov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
            let sens_dot_col = match sens {
                crate::audio_viz::ChorusSensitivity::Aggressive => Color::rgb(255, 148, 77),
                crate::audio_viz::ChorusSensitivity::Conservative => Color::rgb(112, 198, 255),
            };
            r.fill_circle(sens_pill.x + 14.0, sens_pill.center_y(), 3.0, sens_dot_col);
            let sens_label_rect = RectF::new(
                sens_pill.x + 22.0,
                sens_pill.y,
                sens_pill.w - 28.0,
                sens_pill.h,
            );
            r.draw_text(
                sens.badge_label(),
                sens_label_rect,
                11.2,
                500,
                if sens_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_zones.push(VizHitZone::control(
                sens_pill,
                VizHitAction::ToggleKiaiSensitivity,
            ));
            sens_pill.x
        } else {
            mode_pill.x
        };

        // Liquid Glass toggle pill for OsuCircle background triangle AudioLink reactivity.
        // On narrow viewports with all 3 Neural pills visible, stack cleanly right-aligned on row 2
        // so the top-right cluster never overlaps the upper rim of the centered OsuCircle disc.
        let tri_pill_w = 126.0;
        let stack_tri_second_row =
            mode == crate::audio_viz::KiaiDetectorMode::Neural && area.w < 1040.0;
        let tri_pill = if stack_tri_second_row {
            RectF::new(
                area.right() - pad - tri_pill_w,
                hud_sub_y + 32.0,
                tri_pill_w,
                26.0,
            )
        } else {
            RectF::new(left_anchor - 8.0 - tri_pill_w, hud_sub_y, tri_pill_w, 26.0)
        };
        let tri_hov = tri_pill.contains(hovered_pt.0, hovered_pt.1);
        let tri_variant = if self.osu_tri_audiolink {
            GlassBtnVariant::Tinted(self.osu_last_accent)
        } else {
            GlassBtnVariant::Regular
        };
        r.draw_liquid_glass_button(
            tri_pill,
            13.0,
            tri_variant,
            tri_hov,
            mouse_down,
            hovered_pt,
            reduce_transparency,
        );
        let tri_dot_col = if self.osu_tri_audiolink {
            Color::rgb(255, 255, 255)
        } else {
            Theme::TEXT_MUTED
        };
        r.fill_circle(tri_pill.x + 14.0, tri_pill.center_y(), 3.0, tri_dot_col);
        let tri_label_rect = RectF::new(
            tri_pill.x + 22.0,
            tri_pill.y,
            tri_pill.w - 28.0,
            tri_pill.h,
        );
        r.draw_text(
            if self.osu_tri_audiolink {
                "三角 · 声链开"
            } else {
                "三角 · 声链关"
            },
            tri_label_rect,
            11.0,
            if self.osu_tri_audiolink { 600 } else { 500 },
            if self.osu_tri_audiolink || tri_hov {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_zones.push(VizHitZone::control(
            tri_pill,
            VizHitAction::ToggleOsuTriAudioLink,
        ));

        let show_kiai = snap.chorus_active || self.osu_kiai_blend > 0.45;
        let pill_w = if show_kiai { 128.0 } else { 92.0 };
        let pill_y = (bottom_safe_y - 28.0).max(area.y + 104.0);
        let bpm_pill = RectF::new(area.center_x() - pill_w * 0.5, pill_y, pill_w, 24.0);
        let beat_flash = if snap.active_signal {
            self.osu_bpm_beat_pulse
        } else if !self.last_reduce_motion {
            (0.15 + 0.25 * (0.5 + 0.5 * (self.ambient_phase * 0.92).sin())) * self.ambient_blend
        } else {
            0.0
        };
        let pill_bg = if show_kiai {
            Color::rgba(36, 12, 26, 0.80)
        } else {
            Color::rgba(14, 15, 24, 0.74)
        };
        let border_col = if show_kiai {
            Color::rgba(255, 118, 178, 0.34 + 0.42 * beat_flash)
        } else {
            Color::rgba(255, 255, 255, 0.14 + 0.36 * beat_flash)
        };
        r.fill_rounded_rect(bpm_pill, 12.0, pill_bg);
        r.stroke_rounded_rect(bpm_pill, 12.0, border_col, 1.0);

        if show_kiai {
            let bpm_rect = RectF::new(bpm_pill.x + 10.0, bpm_pill.y, 65.0, bpm_pill.h);
            r.draw_mono_text(
                &format!("{:.0} BPM", snap.estimated_bpm.round()),
                bpm_rect,
                10.8,
                600,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
            );
            let kiai_badge = RectF::new(bpm_pill.x + 79.0, bpm_pill.y + 3.0, 46.0, 18.0);
            r.fill_rounded_rect(kiai_badge, 9.0, Color::rgba(255, 92, 162, 0.26));
            r.stroke_rounded_rect(kiai_badge, 9.0, Color::rgba(255, 140, 194, 0.46), 0.9);
            r.draw_text(
                "KIAI",
                kiai_badge,
                10.0,
                700,
                Color::rgb(255, 198, 224),
                TextAlign::Center,
                true,
                false,
            );
        } else {
            r.draw_mono_text(
                &format!("{:.0} BPM", snap.estimated_bpm.round()),
                bpm_pill,
                10.8,
                600,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
            );
        }
    }

    // ========================================================================
    // Style 1: Dedicated Soundfield Studio (全景声场 — 5 Soundfield-Only Instruments)
    // ========================================================================
    #[allow(clippy::too_many_arguments)]
    fn draw_soundfield_lab_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        snap: &LiveVisualizerSnapshot,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let gap = 12.0;
        let left_w = ((body.w - gap) * 0.52).clamp(240.0, (body.w - gap - 240.0).max(240.0));
        let right_x = body.x + left_w + gap;
        let right_w = (body.right() - right_x).max(220.0);

        let hero_rect = RectF::new(body.x, body.y, left_w, body.h);
        let cell_w = ((right_w - gap) * 0.5).max(100.0);
        let cell_h = ((body.h - gap) * 0.5).max(100.0);

        let r_tl = RectF::new(right_x, body.y, cell_w, cell_h);
        let r_tr = RectF::new(right_x + cell_w + gap, body.y, cell_w, cell_h);
        let r_bl = RectF::new(right_x, body.y + cell_h + gap, cell_w, cell_h);
        let r_br = RectF::new(right_x + cell_w + gap, body.y + cell_h + gap, cell_w, cell_h);

        self.draw_sf_hero_semicircle(
            r,
            hero_rect,
            snap,
            hovered_pt,
            mouse_down,
            reduce_transparency,
        );
        self.draw_sf_lissajous_360(r, r_tl, snap);
        self.draw_sf_frequency_rose(r, r_tr, snap);
        self.draw_sf_pan_waterfall(r, r_bl, snap);
        self.draw_sf_band_matrix(r, r_br, snap);
    }

    /// Soundfield Lab Instrument 1 (Left Hero ~52%): `主半圆声场` (640x384 pinpoint upper-semicircle vectorscope)
    #[allow(clippy::too_many_arguments)]
    fn draw_sf_hero_semicircle(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        self.hit_zones.push(VizHitZone::control(
            panel,
            VizHitAction::ToggleSoundstageColorMode,
        ));

        r.fill_rounded_rect(panel, 14.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 14.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "主半圆声场",
            RectF::new(panel.x + 14.0, panel.y + 10.0, 120.0, 20.0),
            12.8,
            600,
            Theme::TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );

        let readout = if snap.active_signal || snap.paused {
            format!(
                "声宽 {:.0}% · 相位 {:+.2}",
                snap.stereo_width_pct, snap.phase_correlation
            )
        } else {
            "声宽 -- · 相位 --".to_string()
        };
        r.draw_mono_text(
            &readout,
            RectF::new(panel.right() - 184.0, panel.y + 10.0, 170.0, 20.0),
            11.0,
            500,
            if snap.active_signal {
                Theme::SIGNAL_CYAN
            } else {
                Theme::TEXT_MUTED
            },
            TextAlign::Right,
            true,
        );

        // Top-left clickable monochrome / 5-band color toggle pill
        let toggle_pill = RectF::new(panel.x + 14.0, panel.y + 34.0, 74.0, 22.0);
        let thov = toggle_pill.contains(hovered_pt.0, hovered_pt.1);
        r.draw_liquid_glass_button(
            toggle_pill,
            11.0,
            if self.soundstage_multicolor {
                GlassBtnVariant::Tinted(Theme::SIGNAL_CYAN)
            } else {
                GlassBtnVariant::Subtle
            },
            thov,
            mouse_down,
            hovered_pt,
            reduce_transparency,
        );
        r.draw_text(
            if self.soundstage_multicolor {
                "五频段"
            } else {
                "单色"
            },
            toggle_pill,
            10.6,
            500,
            if self.soundstage_multicolor || thov {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_zones.push(VizHitZone::control(
            toggle_pill,
            VizHitAction::ToggleSoundstageColorMode,
        ));

        // 5-band legend dots beside toggle pill when multicolor is active
        if self.soundstage_multicolor {
            let lang = crate::i18n::active_resolved_language();
            let mut lx = toggle_pill.right() + 10.0;
            let ly = toggle_pill.y + 5.0;
            for b in 0..5 {
                let lbl = soundstage_band_label_localized(b, lang);
                let lw = if lbl.chars().count() > 1 { 24.0 } else { 15.0 };
                if lx + lw + 12.0 > panel.right() - 12.0 {
                    break;
                }
                r.fill_circle(lx + 4.0, ly + 6.0, 3.0, SOUNDSTAGE_BAND_COLORS[b]);
                r.draw_text(
                    lbl,
                    RectF::new(lx + 9.0, ly, lw, 12.0),
                    9.4,
                    500,
                    Theme::TEXT_MUTED,
                    TextAlign::Left,
                    true,
                    false,
                );
                lx += lw + 12.0;
            }
        }

        let stage_rect = RectF::new(
            panel.x + 14.0,
            panel.y + 62.0,
            (panel.w - 28.0).max(80.0),
            (panel.h - 94.0).max(80.0),
        );
        let cx = stage_rect.center_x();
        let rad = (stage_rect.w * 0.465).min(stage_rect.h - 40.0).max(40.0);
        let cy_min = stage_rect.y + rad + 22.0;
        let cy_max = (stage_rect.bottom() - 14.0).max(cy_min);
        let cy = (stage_rect.center_y() + rad * 0.46).clamp(cy_min, cy_max);

        let arc_key = (cx.to_bits(), cy.to_bits(), rad.to_bits());
        if self.soundstage_arcs_cache.0 != arc_key.0
            || self.soundstage_arcs_cache.1 != arc_key.1
            || self.soundstage_arcs_cache.2 != arc_key.2
            || self.soundstage_arcs_cache.3[0].is_empty()
        {
            const FRACS: [f32; 3] = [1.0, 0.66, 0.33];
            for (idx, &frac) in FRACS.iter().enumerate() {
                let rr = rad * frac;
                let dst = &mut self.soundstage_arcs_cache.3[idx];
                dst.clear();
                dst.reserve(49);
                for k in 0..=48 {
                    let ang = (k as f32 / 48.0) * PI;
                    dst.push((cx + rr * ang.cos(), cy - rr * ang.sin()));
                }
            }
            self.soundstage_arcs_cache.0 = arc_key.0;
            self.soundstage_arcs_cache.1 = arc_key.1;
            self.soundstage_arcs_cache.2 = arc_key.2;
        }
        for (idx, a, db_lbl, frac) in [
            (0usize, 0.16f32, "0 dB", 1.0f32),
            (1, 0.10, "-6 dB", 0.66),
            (2, 0.07, "-12 dB", 0.33),
        ] {
            r.draw_polyline(
                &self.soundstage_arcs_cache.3[idx],
                Color::rgba(255, 255, 255, a),
                1.0,
                false,
            );
            let rr = rad * frac;
            r.draw_mono_text(
                db_lbl,
                RectF::new(cx + 4.0, cy - rr + 2.0, 42.0, 12.0),
                8.8,
                500,
                Color::rgba(255, 255, 255, 0.30),
                TextAlign::Left,
                true,
            );
        }

        r.draw_line(
            cx - rad,
            cy,
            cx + rad,
            cy,
            Color::rgba(255, 255, 255, 0.14),
            1.0,
        );
        r.draw_line(
            cx,
            cy,
            cx,
            cy - rad,
            Color::rgba(255, 255, 255, 0.14),
            1.0,
        );
        let diag = rad * FRAC_1_SQRT_2;
        r.draw_line(
            cx,
            cy,
            cx - diag,
            cy - diag,
            Color::rgba(50, 173, 230, 0.26),
            1.0,
        );
        r.draw_line(
            cx,
            cy,
            cx + diag,
            cy - diag,
            Color::rgba(250, 45, 72, 0.26),
            1.0,
        );
        r.draw_mono_text(
            "M",
            RectF::new(cx - 10.0, cy - rad - 15.0, 20.0, 13.0),
            10.2,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "L",
            RectF::new(cx - diag - 17.0, cy - diag - 12.0, 16.0, 13.0),
            10.2,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(cx + diag + 2.0, cy - diag - 12.0, 16.0, 13.0),
            10.2,
            600,
            Theme::accent(),
            TextAlign::Center,
            true,
        );

        if self.soundstage_surface.max_energy > 0.0005 {
            let semi_rect = RectF::new(cx - rad, cy - rad, rad * 2.0, rad + 2.0);
            r.draw_bgra_surface(
                SLOT_SOUNDSTAGE,
                self.soundstage_surface.w as u32,
                self.soundstage_surface.h as u32,
                &self.soundstage_surface.bgra_out,
                semi_rect,
                0.0,
                true,
                1.0,
            );
        } else if !self.last_reduce_motion && self.ambient_blend > 0.01 {
            let breath = 0.5 + 0.5 * (self.ambient_phase * 0.95).sin();
            let glow_r = (rad * (0.14 + 0.08 * breath)).max(12.0);
            r.fill_radial_glow(
                cx,
                cy - 2.0,
                glow_r,
                glow_r * 0.72,
                SOUNDSTAGE_MONO_BLUE.with_alpha((0.10 + 0.08 * breath) * self.ambient_blend),
                SOUNDSTAGE_MONO_BLUE.with_alpha(0.0),
            );
            r.fill_circle(
                cx,
                cy - 2.0,
                2.0 + 0.55 * breath * self.ambient_blend,
                SOUNDSTAGE_MONO_BLUE.with_alpha(0.56 + 0.24 * breath * self.ambient_blend),
            );
        } else {
            r.fill_circle(cx, cy - 2.0, 2.0, SOUNDSTAGE_MONO_BLUE.with_alpha(0.58));
        }

        // Bottom Symmetric L / R Level Balance Bar
        let bar_y = panel.bottom() - 18.0;
        let total_bar = RectF::new(panel.x + 28.0, bar_y, (panel.w - 56.0).max(40.0), 6.0);
        let gap_mid = 6.0;
        let half_bar_w = ((total_bar.w - gap_mid) * 0.5).max(12.0);
        let left_track = RectF::new(total_bar.x, bar_y, half_bar_w, 6.0);
        let right_track = RectF::new(total_bar.x + half_bar_w + gap_mid, bar_y, half_bar_w, 6.0);

        r.fill_rounded_rect(left_track, 3.0, Color::rgba(255, 255, 255, 0.08));
        r.fill_rounded_rect(right_track, 3.0, Color::rgba(255, 255, 255, 0.08));
        r.fill_circle(total_bar.center_x(), bar_y + 3.0, 1.6, Theme::TEXT_MUTED);

        if self.smooth_lvl_l > 0.01 {
            let fw_l = (self.smooth_lvl_l * half_bar_w).clamp(3.0, half_bar_w);
            r.fill_rounded_rect(
                RectF::new(left_track.right() - fw_l, bar_y, fw_l, 6.0),
                3.0,
                Theme::SIGNAL_CYAN,
            );
        }
        if self.smooth_lvl_r > 0.01 {
            let fw_r = (self.smooth_lvl_r * half_bar_w).clamp(3.0, half_bar_w);
            r.fill_rounded_rect(
                RectF::new(right_track.x, bar_y, fw_r, 6.0),
                3.0,
                Theme::accent(),
            );
        }
        r.draw_mono_text(
            "L",
            RectF::new(panel.x + 8.0, bar_y - 4.0, 18.0, 14.0),
            9.6,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Left,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(panel.right() - 26.0, bar_y - 4.0, 18.0, 14.0),
            9.6,
            600,
            Theme::accent(),
            TextAlign::Right,
            true,
        );
    }

    /// Soundfield Lab Instrument 2 (Right Top-Left): `360° 李萨如` (Full-Circle Unfolded X-Y Scope)
    fn draw_sf_lissajous_360(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "360° 李萨如",
            RectF::new(panel.x + 12.0, panel.y + 7.0, panel.w - 72.0, 18.0),
            11.4,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );
        r.draw_mono_text(
            if snap.active_signal { "M / S" } else { "IDLE" },
            RectF::new(panel.right() - 56.0, panel.y + 7.0, 44.0, 18.0),
            9.6,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Right,
            true,
        );

        let inner = RectF::new(
            panel.x + 10.0,
            panel.y + 28.0,
            (panel.w - 20.0).max(40.0),
            (panel.h - 38.0).max(40.0),
        );
        let cx = inner.center_x();
        let cy = inner.center_y();
        let rad = (inner.w.min(inner.h) * 0.5 - 12.0).max(24.0);

        // Full 360-degree circular graticule (+M, -M, -S, +S, L, R)
        r.stroke_circle(cx, cy, rad, Color::rgba(255, 255, 255, 0.14), 1.0);
        r.stroke_circle(cx, cy, rad * 0.66, Color::rgba(255, 255, 255, 0.08), 1.0);
        r.stroke_circle(cx, cy, rad * 0.33, Color::rgba(255, 255, 255, 0.05), 1.0);

        r.draw_line(cx - rad, cy, cx + rad, cy, Color::rgba(255, 255, 255, 0.11), 1.0);
        r.draw_line(cx, cy - rad, cx, cy + rad, Color::rgba(255, 255, 255, 0.11), 1.0);
        let diag = rad * FRAC_1_SQRT_2;
        r.draw_line(
            cx - diag,
            cy - diag,
            cx + diag,
            cy + diag,
            Color::rgba(50, 173, 230, 0.18),
            1.0,
        );
        r.draw_line(
            cx + diag,
            cy - diag,
            cx - diag,
            cy + diag,
            Color::rgba(250, 45, 72, 0.18),
            1.0,
        );

        r.draw_mono_text(
            "+M",
            RectF::new(cx - 12.0, cy - rad - 12.0, 24.0, 11.0),
            8.8,
            600,
            Theme::TEXT_MUTED,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "-M",
            RectF::new(cx - 12.0, cy + rad + 1.0, 24.0, 11.0),
            8.8,
            600,
            Color::rgba(240, 96, 108, 0.65),
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "-S",
            RectF::new(cx - rad - 18.0, cy - 5.5, 16.0, 11.0),
            8.6,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Right,
            true,
        );
        r.draw_mono_text(
            "+S",
            RectF::new(cx + rad + 2.0, cy - 5.5, 16.0, 11.0),
            8.6,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Left,
            true,
        );
        r.draw_mono_text(
            "L",
            RectF::new(cx - diag - 13.0, cy - diag - 10.0, 12.0, 11.0),
            8.8,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(cx + diag + 1.0, cy - diag - 10.0, 12.0, 11.0),
            8.8,
            600,
            Theme::accent(),
            TextAlign::Center,
            true,
        );

        if self.soundfield_lab.lissajous.max_energy > 0.0005 {
            let sq = RectF::new(cx - rad, cy - rad, rad * 2.0, rad * 2.0);
            r.draw_bgra_surface(
                SLOT_SF_LISSAJOUS,
                self.soundfield_lab.lissajous.w as u32,
                self.soundfield_lab.lissajous.h as u32,
                &self.soundfield_lab.lissajous.bgra_out,
                sq,
                0.0,
                true,
                1.0,
            );
        } else {
            let breath = if !self.last_reduce_motion && self.ambient_blend > 0.01 {
                0.5 + 0.5 * (self.ambient_phase * 0.95).sin()
            } else {
                0.0
            };
            r.fill_circle(
                cx,
                cy,
                1.8 + 0.45 * breath * self.ambient_blend,
                SOUNDSTAGE_MONO_BLUE.with_alpha(0.50 + 0.25 * breath * self.ambient_blend),
            );
        }
    }

    /// Soundfield Lab Instrument 3 (Right Top-Right): `频段玫瑰图` (32-Band Polar Stereo Frequency Rose)
    fn draw_sf_frequency_rose(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "频段玫瑰图",
            RectF::new(panel.x + 12.0, panel.y + 7.0, panel.w - 80.0, 18.0),
            11.4,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );
        let cent_str = if snap.active_signal {
            let p = self.soundfield_lab.rose_centroid_pan;
            if p.abs() < 0.04 {
                "C".to_string()
            } else if p < 0.0 {
                format!("L{:.0}", (-p * 100.0).round())
            } else {
                format!("R{:.0}", (p * 100.0).round())
            }
        } else {
            "--".to_string()
        };
        r.draw_mono_text(
            &cent_str,
            RectF::new(panel.right() - 56.0, panel.y + 7.0, 44.0, 18.0),
            9.8,
            600,
            if snap.active_signal {
                Theme::SIGNAL_CYAN
            } else {
                Theme::TEXT_MUTED
            },
            TextAlign::Right,
            true,
        );

        let inner = RectF::new(
            panel.x + 10.0,
            panel.y + 28.0,
            (panel.w - 20.0).max(40.0),
            (panel.h - 38.0).max(40.0),
        );
        let cx = inner.center_x();
        let rad = (inner.w * 0.455).min(inner.h - 26.0).max(28.0);
        let cy_min = inner.y + rad + 16.0;
        let cy_max = (inner.bottom() - 8.0).max(cy_min);
        let cy = (inner.center_y() + rad * 0.44).clamp(cy_min, cy_max);

        // Polar compass reference arcs (upper semicircle 0..PI) + radial azimuth spokes
        for (frac, a) in [(1.0f32, 0.14f32), (0.66, 0.09), (0.33, 0.06)] {
            let rr = rad * frac;
            self.scratch_pts_a.clear();
            for s in 0..=36 {
                let ang = (s as f32 / 36.0) * PI;
                self.scratch_pts_a.push((cx + rr * ang.cos(), cy - rr * ang.sin()));
            }
            r.draw_polyline(&self.scratch_pts_a, Color::rgba(255, 255, 255, a), 1.0, false);
        }
        r.draw_line(cx - rad, cy, cx + rad, cy, Color::rgba(255, 255, 255, 0.12), 1.0);
        for &deg in &[-60.0f32, -30.0, 0.0, 30.0, 60.0] {
            let ang = -PI * 0.5 + deg.to_radians();
            let (sa, ca) = ang.sin_cos();
            r.draw_line(
                cx,
                cy,
                cx + rad * ca,
                cy + rad * sa,
                Color::rgba(255, 255, 255, if deg == 0.0 { 0.12 } else { 0.06 }),
                1.0,
            );
        }

        r.draw_mono_text(
            "M",
            RectF::new(cx - 10.0, cy - rad - 13.0, 20.0, 11.0),
            9.0,
            600,
            Theme::TEXT_MUTED,
            TextAlign::Center,
            true,
        );
        let l_ang = -PI * 0.5 - 78.0_f32.to_radians();
        let r_ang = -PI * 0.5 + 78.0_f32.to_radians();
        r.draw_mono_text(
            "L",
            RectF::new(cx + (rad + 8.0) * l_ang.cos() - 7.0, cy + (rad + 8.0) * l_ang.sin() - 6.0, 14.0, 11.0),
            9.0,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(cx + (rad + 8.0) * r_ang.cos() - 7.0, cy + (rad + 8.0) * r_ang.sin() - 6.0, 14.0, 11.0),
            9.0,
            600,
            Theme::accent(),
            TextAlign::Center,
            true,
        );

        // 32 log-spaced frequency petals plotted by stereo pan (-78°..+78° around top M)
        let max_azim = 78.0_f32.to_radians();
        for k in 0..32usize {
            let band = match k {
                0..=5 => 0,
                6..=11 => 1,
                12..=18 => 2,
                19..=25 => 3,
                _ => 4,
            };
            let amb = self.eval_ambient_ripple((k as f32) / 31.0) * 1.4;
            let mag = self.soundfield_lab.rose_mag[k].max(amb).clamp(0.0, 1.0);
            if mag < 0.015 {
                continue;
            }
            let pan = if self.soundfield_lab.rose_mag[k] > 0.015 {
                self.soundfield_lab.rose_pan[k]
            } else {
                // Gentle symmetrical fan spread during silent ambient breathing
                (((k as f32) / 31.0) * 2.0 - 1.0) * 0.55
            };
            let theta = -PI * 0.5 + pan.clamp(-1.0, 1.0) * max_azim;
            let shaped_mag = (mag * 1.18).clamp(0.0, 1.0).powf(0.75);
            let len = rad * (0.16 + 0.80 * shaped_mag);
            let half_w = (4.8 - (band as f32) * 0.55).to_radians();
            let col = SOUNDSTAGE_BAND_COLORS[band];

            let (st, ct) = theta.sin_cos();
            let (sl, cl) = (theta - half_w).sin_cos();
            let (sr, cr) = (theta + half_w).sin_cos();
            let mid_r = len * 0.68;
            let petal = [
                (cx, cy),
                (cx + mid_r * cl, cy + mid_r * sl),
                (cx + len * ct, cy + len * st),
                (cx + mid_r * cr, cy + mid_r * sr),
            ];
            r.fill_polygon(&petal, col.with_alpha((0.18 + 0.34 * mag).clamp(0.12, 0.55)));
            r.draw_line(
                cx,
                cy,
                cx + len * ct,
                cy + len * st,
                col.with_alpha((0.36 + 0.52 * mag).clamp(0.25, 0.88)),
                1.2,
            );
            r.fill_circle(
                cx + len * ct,
                cy + len * st,
                1.5 + 1.2 * mag,
                col.lerp(Color::rgb(255, 255, 255), 0.32).with_alpha(0.86),
            );
        }

        // Subtle energy-weighted stereo centroid needle
        let cent_ang = -PI * 0.5 + self.soundfield_lab.rose_centroid_pan.clamp(-1.0, 1.0) * max_azim;
        let (csa, cca) = cent_ang.sin_cos();
        r.draw_line(
            cx,
            cy,
            cx + rad * 0.96 * cca,
            cy + rad * 0.96 * csa,
            Color::rgba(255, 255, 255, if snap.active_signal { 0.78 } else { 0.28 }),
            1.6,
        );
        r.fill_circle(cx, cy, 3.0, Color::rgba(255, 255, 255, 0.82));
    }

    /// Soundfield Lab Instrument 4 (Right Bottom-Left): `声像瀑布` (160x112 Scrolling Azimuth Pan Waterfall)
    fn draw_sf_pan_waterfall(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "声像瀑布",
            RectF::new(panel.x + 12.0, panel.y + 7.0, panel.w - 86.0, 18.0),
            11.4,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );
        r.draw_mono_text(
            if snap.active_signal { "LIVE ▼" } else { "L · C · R" },
            RectF::new(panel.right() - 68.0, panel.y + 7.0, 56.0, 18.0),
            9.4,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Right,
            true,
        );

        let plot = RectF::new(
            panel.x + 12.0,
            panel.y + 28.0,
            (panel.w - 24.0).max(40.0),
            (panel.h - 50.0).max(36.0),
        );
        r.fill_rounded_rect(plot, 8.0, Color::rgb(5, 6, 10));

        if self.soundfield_lab.pan_wf.has_content {
            r.draw_bgra_surface(
                SLOT_SF_PAN_WATERFALL,
                self.soundfield_lab.pan_wf.w as u32,
                self.soundfield_lab.pan_wf.h as u32,
                &self.soundfield_lab.pan_wf.bgra_out,
                plot,
                8.0,
                true,
                1.0,
            );
        }

        // Subtle vertical L / C / R guide lines & horizontal time ticks
        let lx = plot.x + plot.w * 0.20;
        let cx = plot.center_x();
        let rx = plot.x + plot.w * 0.80;
        r.draw_line(lx, plot.y, lx, plot.bottom(), Color::rgba(50, 173, 230, 0.22), 1.0);
        r.draw_line(cx, plot.y, cx, plot.bottom(), Color::rgba(255, 255, 255, 0.16), 1.0);
        r.draw_line(rx, plot.y, rx, plot.bottom(), Color::rgba(250, 45, 72, 0.22), 1.0);
        for k in 1..=3 {
            let gy = plot.y + plot.h * (k as f32 * 0.25);
            r.draw_line(plot.x, gy, plot.right(), gy, Color::rgba(255, 255, 255, 0.05), 1.0);
        }
        r.stroke_rounded_rect(plot, 8.0, Color::rgba(255, 255, 255, 0.08), 1.0);

        let lbl_y = plot.bottom() + 4.0;
        r.draw_mono_text(
            "L",
            RectF::new(lx - 10.0, lbl_y, 20.0, 12.0),
            9.2,
            600,
            Theme::SIGNAL_CYAN,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "C",
            RectF::new(cx - 10.0, lbl_y, 20.0, 12.0),
            9.2,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "R",
            RectF::new(rx - 10.0, lbl_y, 20.0, 12.0),
            9.2,
            600,
            Theme::accent(),
            TextAlign::Center,
            true,
        );
    }

    /// Soundfield Lab Instrument 5 (Right Bottom-Right): `分频相位与声宽` (5-Band Phase Correlation & Width Matrix)
    fn draw_sf_band_matrix(
        &mut self,
        r: &mut D2DRenderer,
        panel: RectF,
        snap: &LiveVisualizerSnapshot,
    ) {
        const BAND_NAMES: [&str; 5] = ["低频", "中低", "中频", "中高", "高频"];

        r.fill_rounded_rect(panel, 12.0, Color::rgb(8, 9, 14));
        r.stroke_rounded_rect(panel, 12.0, Theme::SEPARATOR, 1.0);

        r.draw_text(
            "分频相位与声宽",
            RectF::new(panel.x + 12.0, panel.y + 7.0, panel.w - 24.0, 18.0),
            11.4,
            600,
            Theme::TEXT_SECONDARY,
            TextAlign::Left,
            true,
            false,
        );

        let inner = RectF::new(
            panel.x + 12.0,
            panel.y + 30.0,
            (panel.w - 24.0).max(80.0),
            (panel.h - 40.0).max(80.0),
        );

        // Column header hints: Phase Correlation (-1..+1) | Width (%)
        let lbl_w = 44.0;
        let num_corr_w = 38.0;
        let num_wid_w = 34.0;
        let col_gap = 8.0;
        let bars_avail = (inner.w - lbl_w - num_corr_w - num_wid_w - col_gap * 3.0).max(40.0);
        let corr_bar_w = (bars_avail * 0.56).max(22.0);
        let wid_bar_w = (bars_avail - corr_bar_w).max(18.0);

        let corr_x = inner.x + lbl_w + col_gap;
        let corr_num_x = corr_x + corr_bar_w + 4.0;
        let wid_x = corr_num_x + num_corr_w + col_gap;
        let wid_num_x = wid_x + wid_bar_w + 4.0;

        let corr_hdr = if corr_bar_w < 54.0 {
            "相位"
        } else {
            "-1 0 +1"
        };
        r.draw_mono_text(
            corr_hdr,
            RectF::new(corr_x - 8.0, inner.y, corr_bar_w + 16.0, 12.0),
            8.4,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Center,
            true,
        );
        r.draw_mono_text(
            "声宽",
            RectF::new(wid_x, inner.y, wid_bar_w + num_wid_w, 12.0),
            8.4,
            500,
            Theme::TEXT_MUTED,
            TextAlign::Left,
            true,
        );

        let rows_top = inner.y + 15.0;
        let rows_h = (inner.bottom() - rows_top).max(60.0);
        let row_pitch = rows_h / 5.0;

        for b in 0..5usize {
            let ry = rows_top + (b as f32) * row_pitch;
            let mid_y = ry + row_pitch * 0.5;
            let band_col = SOUNDSTAGE_BAND_COLORS[b];
            let corr = self.soundfield_lab.band_corr[b].clamp(-1.0, 1.0);
            let width = self.soundfield_lab.band_width[b].clamp(0.0, 100.0);
            let active_band =
                (snap.active_signal || snap.paused) && self.soundfield_lab.band_energy[b] > 0.01;

            // Band color dot + label
            r.fill_circle(inner.x + 4.0, mid_y, 3.2, band_col);
            r.draw_text(
                BAND_NAMES[b],
                RectF::new(inner.x + 11.0, mid_y - 7.0, lbl_w - 11.0, 14.0),
                10.2,
                500,
                Theme::TEXT_SECONDARY,
                TextAlign::Left,
                true,
                false,
            );

            // Bipolar phase correlation bar (-1..0..+1)
            let c_track = RectF::new(corr_x, mid_y - 3.5, corr_bar_w, 7.0);
            r.fill_rounded_rect(c_track, 3.5, Color::rgba(255, 255, 255, 0.07));
            let c_mid = c_track.center_x();
            r.fill_rect(
                RectF::new(c_mid - 0.5, c_track.y - 1.5, 1.0, c_track.h + 3.0),
                Color::rgba(255, 255, 255, 0.28),
            );
            if active_band && corr.abs() > 0.01 {
                let half = c_track.w * 0.5;
                if corr >= 0.0 {
                    let fw = (corr * half).clamp(2.0, half);
                    let col = Theme::SIGNAL_CYAN.lerp(Theme::SIGNAL_GREEN, corr);
                    r.fill_rounded_rect(RectF::new(c_mid, c_track.y, fw, c_track.h), 3.0, col);
                } else {
                    let fw = (-corr * half).clamp(2.0, half);
                    let col = Color::rgb(236, 86, 98);
                    r.fill_rounded_rect(
                        RectF::new(c_mid - fw, c_track.y, fw, c_track.h),
                        3.0,
                        col,
                    );
                }
            }
            let corr_txt = if active_band {
                format!("{corr:+.2}")
            } else {
                "--".to_string()
            };
            r.draw_mono_text(
                &corr_txt,
                RectF::new(corr_num_x, mid_y - 6.5, num_corr_w, 13.0),
                9.2,
                500,
                if active_band && corr < -0.05 {
                    Color::rgb(244, 108, 118)
                } else if active_band {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_MUTED
                },
                TextAlign::Right,
                true,
            );

            // Stereo width bar (0..100%)
            let w_track = RectF::new(wid_x, mid_y - 3.5, wid_bar_w, 7.0);
            r.fill_rounded_rect(w_track, 3.5, Color::rgba(255, 255, 255, 0.07));
            if active_band && width > 1.0 {
                let fw = ((width / 100.0) * w_track.w).clamp(2.0, w_track.w);
                r.fill_rounded_rect(
                    RectF::new(w_track.x, w_track.y, fw, w_track.h),
                    3.0,
                    band_col.with_alpha(0.86),
                );
            }
            let wid_txt = if active_band {
                format!("{width:.0}%")
            } else {
                "--".to_string()
            };
            r.draw_mono_text(
                &wid_txt,
                RectF::new(wid_num_x, mid_y - 6.5, num_wid_w, 13.0),
                9.2,
                500,
                if active_band {
                    Theme::TEXT_SECONDARY
                } else {
                    Theme::TEXT_MUTED
                },
                TextAlign::Right,
                true,
            );
        }
    }

    #[inline]
    fn current_shader_reveal_alpha(&self, key: u8) -> f32 {
        if self.last_reduce_motion || self.shader_reveal_key != Some(key) {
            return 1.0;
        }
        let t = self.shader_reveal_alpha.clamp(0.0, 1.0);
        // Smooth ease_out_cubic reveal (`1 - (1 - t)^3`) over 220 ms
        1.0 - (1.0 - t).powi(3)
    }

    fn record_shader_outcome(&mut self, key: u8, outcome: GpuShaderDrawOutcome) {
        match outcome {
            GpuShaderDrawOutcome::Compiling => {
                self.shader_compiling_active = true;
                if self.shader_loading_key != Some(key) {
                    self.shader_loading_key = Some(key);
                    self.shader_loading_started = Some(Instant::now());
                }
            }
            GpuShaderDrawOutcome::Ready => {
                if self.shader_loading_key == Some(key) {
                    self.shader_loading_key = None;
                    self.shader_loading_started = None;
                    self.shader_reveal_key = Some(key);
                    self.shader_reveal_alpha = if self.last_reduce_motion { 1.0 } else { 0.0 };
                }
            }
            GpuShaderDrawOutcome::Failed => {
                if self.shader_loading_key == Some(key) {
                    self.shader_loading_key = None;
                    self.shader_loading_started = None;
                }
            }
        }
    }

    /// Restrained Apple-HIG loading pill displayed ONLY after a 120 ms grace window while cold
    /// HLSL -> DXBC shader compilation completes asynchronously on the background thread.
    /// Warm disk DXBC cache hits (~0.2 ms) never flash this overlay.
    fn draw_shader_loading_pill(
        &self,
        r: &mut D2DRenderer,
        stage: RectF,
        accent: Color,
        reduce_transparency: bool,
    ) {
        let elapsed_sec = self
            .shader_loading_started
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(0.0);
        if elapsed_sec < 0.12 {
            return;
        }
        let fade = if self.last_reduce_motion {
            1.0
        } else {
            let u = ((elapsed_sec - 0.12) / 0.18).clamp(0.0, 1.0);
            u * u * (3.0 - 2.0 * u)
        };
        if fade <= 0.01 {
            return;
        }
        let pill_w = 196.0f32.min((stage.w - 32.0).max(120.0));
        let pill_h = 34.0f32;
        let pill = RectF::new(
            stage.center_x() - pill_w * 0.5,
            stage.center_y() - pill_h * 0.5,
            pill_w,
            pill_h,
        );
        let bg_a = if reduce_transparency { 0.86 } else { 0.62 } * fade;
        r.fill_rounded_rect(pill, pill_h * 0.5, Color::rgba(18, 20, 30, bg_a));
        r.stroke_rounded_rect(
            pill,
            pill_h * 0.5,
            Color::rgba(255, 255, 255, 0.14 * fade),
            1.0,
        );

        let spin_cx = pill.x + 21.0;
        let spin_cy = pill.center_y();
        let spin_r = 6.0;
        if self.last_reduce_motion {
            r.fill_circle(
                spin_cx,
                spin_cy,
                3.2,
                accent.lerp(Color::rgb(255, 255, 255), 0.35).with_alpha(0.85 * fade),
            );
        } else {
            r.stroke_circle(
                spin_cx,
                spin_cy,
                spin_r,
                Color::rgba(255, 255, 255, 0.16 * fade),
                1.6,
            );
            let a0 = self.time_sec * 4.4;
            let segs = 12usize;
            let mut pts = [(0.0f32, 0.0f32); 13];
            for (i, pt) in pts.iter_mut().enumerate() {
                let a = a0 + (i as f32 / segs as f32) * (PI * 1.15);
                *pt = (spin_cx + spin_r * a.cos(), spin_cy + spin_r * a.sin());
            }
            r.draw_polyline(
                &pts,
                accent.lerp(Color::rgb(255, 255, 255), 0.45).with_alpha(0.90 * fade),
                1.8,
                false,
            );
        }

        let txt_rect = RectF::new(pill.x + 36.0, pill.y, pill.w - 48.0, pill.h);
        r.draw_text(
            "正在准备可视化…",
            txt_rect,
            12.2,
            500,
            Color::rgba(242, 244, 248, 0.88 * fade),
            TextAlign::Left,
            true,
            false,
        );
    }

    // ========================================================================
    // Style 3: Native D3D11 HLSL AudioLink GPU Bus + 13 Selectable Modes
    // (8 HLSL Shaders + StageLights + ClockworkOrbit + ReactorCore + SilkBackdrop + WmpAlchemy)
    // ========================================================================
    fn draw_audiolink_style(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        snap: &LiveVisualizerSnapshot,
        track: &VizTrackMeta,
        artwork_key: Option<&str>,
        hovered_pt: (f32, f32),
    ) {
        let cur_bg = self.curved_stage_bg;
        self.ensure_audiolink_bus_mut().set_curved_stage_bg(cur_bg);
        self.sync_custom_viz_discovery_and_hot_reload();

        let accent = artwork_key
            .filter(|k| !k.is_empty())
            .and_then(|k| r.get_artwork_palette(k))
            .map(|p| p[0])
            .unwrap_or(Color::rgb(255, 62, 118));
        self.audiolink_last_accent = accent;

        if self.active_custom_viz_id.is_some() && !is_custom_viz_safe_mode_bypassed() {
            if self.draw_custom_viz_plugin_stage(r, stage, snap, accent) {
                return;
            }
        }

        let stage_click_action = match self.audiolink_demo {
            AudioLinkDemo::CurvedStage => VizHitAction::CycleCurvedStageBg,
            AudioLinkDemo::ReactorCore => VizHitAction::ToggleReactorSubStyle,
            _ => VizHitAction::CycleAudioLinkDemo,
        };
        // Reserve top 58 DIP drag strip so the stage backdrop click zone never steals WM_NCHITTEST
        // caption dragging, window buttons, or top-bar navigation controls.
        const TOP_BAR_GUARD_H: f32 = 58.0;
        let stage_hit = RectF::new(
            stage.x,
            (stage.y + TOP_BAR_GUARD_H).min(stage.bottom()),
            stage.w,
            (stage.h - TOP_BAR_GUARD_H).max(0.0),
        );
        self.hit_zones
            .push(VizHitZone::stage_backdrop(stage_hit, stage_click_action));

        if self.audiolink_demo.is_gpu_shader() {
            let requested_demo = self.audiolink_demo;
            let requested_key = requested_demo.gpu_slot().unwrap_or(0) as u8;
            let reveal_a = self.current_shader_reveal_alpha(requested_key);
            // Calm accented dark gradient underneath so cold compile or 220ms reveal never flashes harsh black
            r.fill_linear_gradient_rect(
                stage,
                0.0,
                stage.x,
                stage.y,
                stage.right(),
                stage.bottom(),
                Color::rgb(10, 12, 20),
                accent.lerp(Color::rgb(6, 8, 14), 0.78),
            );
            let t_sec = if self.last_reduce_motion {
                0.0
            } else {
                self.audiolink_time
            };

            let mut active_key = requested_key;
            let mut outcome = if requested_demo == AudioLinkDemo::CurvedStage
                && (self.curved_stage_3d_unavailable || r.is_audiolink_curved_stage_unavailable())
            {
                if !self.curved_stage_3d_unavailable {
                    crate::logger::warn(
                        "viz_audiolink",
                        "CurvedStage 3D unavailable on this GPU/driver; using 2D AudioLink fallback for this session",
                    );
                    self.curved_stage_3d_unavailable = true;
                }
                GpuShaderDrawOutcome::Failed
            } else {
                let bus_ref = self.audiolink_bus();
                r.draw_audiolink_demo_nonblocking(
                    stage,
                    0.0,
                    requested_demo,
                    bus_ref,
                    t_sec,
                    reveal_a,
                )
            };

            // Tier-1 graceful degradation: if 3D CurvedStage fails on a legacy GPU/driver,
            // latch it unavailable for this session and fall back to lightweight 2D GPU AudioLink
            // (`MinimalLines`) before dropping to pure Direct2D.
            if requested_demo == AudioLinkDemo::CurvedStage
                && outcome == GpuShaderDrawOutcome::Failed
            {
                if !self.curved_stage_3d_unavailable {
                    crate::logger::warn(
                        "viz_audiolink",
                        "CurvedStage 3D draw failed; marking 3D stage unavailable for this session and falling back to 2D AudioLink",
                    );
                    self.curved_stage_3d_unavailable = true;
                }
                let fb_demo = AudioLinkDemo::MinimalLines;
                let fb_key = fb_demo.gpu_slot().unwrap_or(4) as u8;
                let fb_reveal = self.current_shader_reveal_alpha(fb_key);
                let bus_ref = self.audiolink_bus();
                outcome = r.draw_audiolink_demo_nonblocking(
                    stage,
                    0.0,
                    fb_demo,
                    bus_ref,
                    t_sec,
                    fb_reveal,
                );
                active_key = fb_key;
            }

            self.record_shader_outcome(active_key, outcome);
            match outcome {
                GpuShaderDrawOutcome::Ready => {}
                GpuShaderDrawOutcome::Compiling => {
                    if !self.last_reduce_motion {
                        let pulse = 0.5 + 0.5 * (self.time_sec * 1.4).sin();
                        r.fill_radial_glow(
                            stage.center_x(),
                            stage.center_y(),
                            stage.w * 0.38,
                            stage.h * 0.34,
                            accent.with_alpha(0.08 + 0.06 * pulse),
                            Color::rgba(0, 0, 0, 0.0),
                        );
                    }
                    self.draw_shader_loading_pill(r, stage, accent, false);
                }
                GpuShaderDrawOutcome::Failed => {
                    // Tier-2 graceful degradation: pure Direct2D AudioLink (zero D3D11 shaders).
                    self.draw_audiolink_d2d_fallback(r, stage, accent);
                }
            }
        } else {
            match self.audiolink_demo {
                AudioLinkDemo::StageLights => {
                    self.draw_audiolink_stage_lights(r, stage, artwork_key);
                }
                AudioLinkDemo::ClockworkOrbit => {
                    self.draw_audiolink_clockwork_orbit(r, stage, snap, track, artwork_key);
                }
                AudioLinkDemo::ReactorCore => {
                    self.draw_reactor_core_style(r, stage, snap, artwork_key);
                }
                AudioLinkDemo::SilkBackdrop => {
                    self.draw_cloudy_backdrop_style(r, stage, artwork_key, hovered_pt);
                }
                AudioLinkDemo::WmpAlchemy => {
                    self.draw_wmp_alchemy_style(r, stage);
                }
                _ => {}
            }
        }
    }

    /// Pure Direct2D AudioLink fallback used when D3D11 HLSL shaders are unavailable (e.g. legacy
    /// Feature Level `< 10_0`, missing `d3dcompiler_*.dll`, or `DXGI_ERROR_DEVICE_REMOVED`).
    /// Driven directly by [`AudioLinkBus`] 4-band delay history + 128-bin DFT with zero D3D11 calls.
    fn draw_audiolink_d2d_fallback(&self, r: &mut D2DRenderer, stage: RectF, accent: Color) {
        if !stage.w.is_finite() || !stage.h.is_finite() || stage.w < 4.0 || stage.h < 4.0 {
            return;
        }
        r.push_clip(stage);
        r.fill_linear_gradient_rect(
            stage,
            0.0,
            stage.x,
            stage.y,
            stage.x,
            stage.bottom(),
            Color::rgb(7, 9, 16),
            Color::rgb(12, 15, 26),
        );

        let bus = self.audiolink_bus();
        let bands = bus.current_bands();
        let theme_raw = bus.theme_colors();
        let theme_cols = [
            Color {
                r: theme_raw[0][0].clamp(0.0, 1.0),
                g: theme_raw[0][1].clamp(0.0, 1.0),
                b: theme_raw[0][2].clamp(0.0, 1.0),
                a: 1.0,
            }
            .lerp(accent, 0.18),
            Color {
                r: theme_raw[1][0].clamp(0.0, 1.0),
                g: theme_raw[1][1].clamp(0.0, 1.0),
                b: theme_raw[1][2].clamp(0.0, 1.0),
                a: 1.0,
            },
            Color {
                r: theme_raw[2][0].clamp(0.0, 1.0),
                g: theme_raw[2][1].clamp(0.0, 1.0),
                b: theme_raw[2][2].clamp(0.0, 1.0),
                a: 1.0,
            },
            Color {
                r: theme_raw[3][0].clamp(0.0, 1.0),
                g: theme_raw[3][1].clamp(0.0, 1.0),
                b: theme_raw[3][2].clamp(0.0, 1.0),
                a: 1.0,
            },
        ];

        // Ambient radial wash driven by Bass + LowMid flux
        let bass = if bands[0].is_finite() {
            bands[0].clamp(0.0, 1.0)
        } else {
            0.0
        };
        let low_mid = if bands[1].is_finite() {
            bands[1].clamp(0.0, 1.0)
        } else {
            0.0
        };
        r.fill_radial_glow(
            stage.x + stage.w * 0.34,
            stage.y + stage.h * 0.42,
            stage.w * 0.42,
            stage.h * 0.36,
            theme_cols[0].with_alpha(0.09 + 0.16 * bass),
            Color::rgba(0, 0, 0, 0.0),
        );
        r.fill_radial_glow(
            stage.x + stage.w * 0.68,
            stage.y + stage.h * 0.46,
            stage.w * 0.38,
            stage.h * 0.34,
            theme_cols[1].with_alpha(0.07 + 0.14 * low_mid),
            Color::rgba(0, 0, 0, 0.0),
        );

        let pad_x = (stage.w * 0.06).clamp(20.0, 72.0);
        let content_w = (stage.w - pad_x * 2.0).max(40.0);
        let left_x = stage.x + pad_x;

        // Upper zone (24%..58% H): 4 horizontal AudioLink delay-history light conduits
        let ribbons_top = stage.y + stage.h * 0.24;
        let ribbons_h = (stage.h * 0.32).max(60.0);
        let lane_pitch = ribbons_h / 4.0;
        let rail_h = (lane_pitch * 0.48).clamp(10.0, 26.0);
        let segs: usize = 32;
        let seg_gap = 3.0f32;
        let seg_w = ((content_w - seg_gap * ((segs - 1) as f32)) / (segs as f32)).max(2.0);

        for band in 0..4usize {
            let cy = ribbons_top + (band as f32 + 0.5) * lane_pitch;
            let rail_rect = RectF::new(left_x, cy - rail_h * 0.5, content_w, rail_h);
            r.fill_rounded_rect(rail_rect, 4.0, Color::rgba(18, 22, 34, 0.88));
            let col = theme_cols[band];
            for s in 0..segs {
                let delay_tap = (s * 120) / (segs - 1);
                let pulse = bus.band_delay(band, delay_tap);
                let energy = if pulse.is_finite() {
                    pulse.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if energy <= 0.025 {
                    continue;
                }
                let sx = left_x + (s as f32) * (seg_w + seg_gap);
                let lit_h = rail_h * (0.36 + 0.64 * energy);
                let seg_rect = RectF::new(sx, cy - lit_h * 0.5, seg_w, lit_h);
                r.fill_rounded_rect(seg_rect, 3.0, col.with_alpha(0.24 + 0.72 * energy));
                if energy > 0.35 {
                    let core_h = (lit_h * 0.42).max(2.0);
                    r.fill_rounded_rect(
                        RectF::new(sx + 1.0, cy - core_h * 0.5, (seg_w - 2.0).max(1.0), core_h),
                        1.5,
                        Color::rgba(255, 250, 246, (0.20 + 0.65 * energy).min(0.92)),
                    );
                }
            }
        }

        // Horizon deck line + lower zone (64%..88% H): 32 studio DFT spectrum columns
        let deck_y = stage.y + stage.h * 0.84;
        r.draw_line(
            left_x,
            deck_y,
            left_x + content_w,
            deck_y,
            Color::rgba(185, 208, 245, 0.20),
            1.2,
        );

        let texels = bus.texels_rgba32f();
        let dft_row_offset = 4usize * 128usize;
        let bar_count: usize = 32;
        let bar_gap = 4.0f32;
        let bar_w = ((content_w - bar_gap * ((bar_count - 1) as f32)) / (bar_count as f32)).max(2.0);
        let max_bar_h = (stage.h * 0.22).max(24.0);
        let refl_h_scale = 0.24f32;

        for b in 0..bar_count {
            let mut sum = 0.0f32;
            let mut peak = 0.0f32;
            for k in 0..4usize {
                let idx = dft_row_offset + b * 4 + k;
                if let Some(t) = texels.get(idx) {
                    let v = if t[1].is_finite() {
                        t[1].clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let p = if t[2].is_finite() {
                        t[2].clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    sum += v;
                    peak = peak.max(p);
                }
            }
            let mag = (sum * 0.25).clamp(0.0, 1.0);
            let bx = left_x + (b as f32) * (bar_w + bar_gap);
            let h_px = (4.0 + mag * max_bar_h).min(max_bar_h);
            let band_idx = (b * 4 / bar_count).min(3);
            let bar_col = theme_cols[band_idx];

            r.fill_rounded_rect(
                RectF::new(bx, deck_y - h_px, bar_w, h_px),
                2.5,
                bar_col.with_alpha(0.32 + 0.64 * mag),
            );
            // Subtle floor reflection under horizon deck
            let refl_h = (h_px * refl_h_scale).max(2.0);
            r.fill_rounded_rect(
                RectF::new(bx, deck_y + 2.0, bar_w, refl_h),
                2.0,
                bar_col.with_alpha(0.08 + 0.16 * mag),
            );
            if peak > 0.06 {
                let cap_y = deck_y - (4.0 + peak * max_bar_h).min(max_bar_h);
                r.fill_rounded_rect(
                    RectF::new(bx, cap_y - 2.0, bar_w, 2.5),
                    1.0,
                    Color::rgba(255, 255, 255, 0.35 + 0.55 * peak),
                );
            }
        }

        r.pop_clip();
    }

    #[cfg(test)]
    pub fn is_curved_stage_3d_unavailable(&self) -> bool {
        self.curved_stage_3d_unavailable
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_audiolink_hud(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        snap: &LiveVisualizerSnapshot,
        track: &VizTrackMeta,
        hud_sub_y: f32,
        bottom_safe_y: f32,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let accent = self.audiolink_last_accent;
        let pad = 22.0;

        // Floating 13-mode AudioLink Liquid Glass selector strip (1 row >= 1120px, balanced 7+6 below 1120px)
        let draw_demo_pill = |this: &mut Self,
                              r: &mut D2DRenderer,
                              ir: RectF,
                              demo: AudioLinkDemo,
                              fs: f32| {
            let is_sel = this.active_custom_viz_id.is_none() && this.audiolink_demo == demo;
            let is_hov = ir.contains(hovered_pt.0, hovered_pt.1);
            let rad = ir.h * 0.5;
            if is_sel {
                r.draw_liquid_glass_button(
                    ir,
                    rad,
                    GlassBtnVariant::Tinted(accent),
                    is_hov,
                    mouse_down,
                    hovered_pt,
                    reduce_transparency,
                );
            } else if is_hov {
                r.draw_liquid_glass_button(
                    ir,
                    rad,
                    GlassBtnVariant::Regular,
                    true,
                    mouse_down,
                    hovered_pt,
                    reduce_transparency,
                );
            }
            r.draw_text(
                demo.label(),
                ir,
                fs,
                if is_sel { 600 } else { 400 },
                if is_sel || is_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
                TextAlign::Center,
                true,
                false,
            );
            this.hit_zones.push(VizHitZone::control(
                ir,
                VizHitAction::SelectAudioLinkDemo(demo),
            ));
        };

        let mode_bar_bottom = if area.w >= 1120.0 {
            let seg_w = (area.w - 44.0).clamp(1040.0, 1180.0).min(area.w - 28.0);
            let bar_x = area.center_x() - seg_w * 0.5;
            let bar_rect = RectF::new(bar_x, hud_sub_y, seg_w, 28.0);
            r.draw_liquid_glass_button(
                bar_rect,
                14.0,
                GlassBtnVariant::Regular,
                false,
                false,
                hovered_pt,
                reduce_transparency,
            );
            let pill_w = (seg_w - 8.0) / (AudioLinkDemo::ALL.len() as f32);
            let font_sz = if pill_w < 84.0 { 10.0 } else { 10.8 };
            for (idx, &demo) in AudioLinkDemo::ALL.iter().enumerate() {
                let ir = RectF::new(
                    bar_rect.x + 4.0 + (idx as f32) * pill_w,
                    bar_rect.y + 2.5,
                    pill_w,
                    23.0,
                );
                draw_demo_pill(self, r, ir, demo, font_sz);
            }
            bar_rect.bottom()
        } else {
            let row_h = 26.0;
            let row_gap = 4.0;
            let row1_w = (area.w - pad * 2.0).clamp(440.0, 668.0).min(area.w - 24.0);
            let row1 = RectF::new(area.center_x() - row1_w * 0.5, hud_sub_y, row1_w, row_h);
            r.draw_liquid_glass_button(
                row1,
                13.0,
                GlassBtnVariant::Regular,
                false,
                false,
                hovered_pt,
                reduce_transparency,
            );
            let pw1 = (row1_w - 8.0) / 7.0;
            let fs1 = if pw1 < 80.0 { 10.0 } else { 10.6 };
            for idx in 0..7 {
                let ir =
                    RectF::new(row1.x + 4.0 + (idx as f32) * pw1, row1.y + 2.5, pw1, row_h - 5.0);
                draw_demo_pill(self, r, ir, AudioLinkDemo::ALL[idx], fs1);
            }

            let row2_w = (row1_w * (6.0 / 7.0)).clamp(380.0, row1_w);
            let row2 = RectF::new(
                area.center_x() - row2_w * 0.5,
                hud_sub_y + row_h + row_gap,
                row2_w,
                row_h,
            );
            r.draw_liquid_glass_button(
                row2,
                13.0,
                GlassBtnVariant::Regular,
                false,
                false,
                hovered_pt,
                reduce_transparency,
            );
            let pw2 = (row2_w - 8.0) / 6.0;
            let fs2 = if pw2 < 80.0 { 10.0 } else { 10.6 };
            for idx in 0..6 {
                let ir =
                    RectF::new(row2.x + 4.0 + (idx as f32) * pw2, row2.y + 2.5, pw2, row_h - 5.0);
                draw_demo_pill(self, r, ir, AudioLinkDemo::ALL[7 + idx], fs2);
            }
            row2.bottom()
        };

        self.custom_viz_controls.clear();
        let mode_bar_bottom = self.draw_custom_viz_selector_row(
            r,
            area,
            pad,
            mode_bar_bottom,
            accent,
            hovered_pt,
            mouse_down,
            reduce_transparency,
        );

        if self.active_custom_viz_id.is_some() && !is_custom_viz_safe_mode_bypassed() {
            self.draw_custom_viz_params_drawer(
                r,
                area,
                pad,
                mode_bar_bottom,
                bottom_safe_y,
                accent,
                hovered_pt,
                mouse_down,
                reduce_transparency,
            );
            return;
        }

        // Clickable top-right sub-mode pill below the AudioLink bar for CurvedStage / ReactorCore / SilkBackdrop / WmpAlchemy
        let sub_preset_pill: Option<(&'static str, VizHitAction, f32)> = match self.audiolink_demo {
            AudioLinkDemo::CurvedStage
                if !self.curved_stage_3d_unavailable
                    && !r.is_audiolink_curved_stage_unavailable() =>
            {
                Some((
                    self.curved_stage_bg.label(),
                    VizHitAction::CycleCurvedStageBg,
                    148.0,
                ))
            }
            AudioLinkDemo::ReactorCore => Some((
                if self.reactor_sub_style == 0 {
                    "矩阵堆芯"
                } else {
                    "控制棒阵"
                },
                VizHitAction::ToggleReactorSubStyle,
                112.0,
            )),
            AudioLinkDemo::SilkBackdrop => Some((
                self.cloudy_preset.label(),
                VizHitAction::CycleCloudyBackdropPreset,
                112.0,
            )),
            AudioLinkDemo::WmpAlchemy => Some((
                self.wmp_alchemy_preset.label(),
                VizHitAction::CycleWmpAlchemyPreset,
                112.0,
            )),
            _ => None,
        };
        if let Some((preset_label, action, pill_w)) = sub_preset_pill {
            let pill_h = 26.0;
            let pill = RectF::new(
                area.right() - pad - pill_w,
                mode_bar_bottom + 8.0,
                pill_w,
                pill_h,
            );
            let hov = pill.contains(hovered_pt.0, hovered_pt.1);
            r.draw_liquid_glass_button(
                pill,
                pill_h * 0.5,
                GlassBtnVariant::Regular,
                hov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
            r.draw_text(
                preset_label,
                pill,
                11.2,
                500,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_zones.push(VizHitZone::control(pill, action));
        }

        if self.active_custom_viz_id.is_none() && self.audiolink_demo == AudioLinkDemo::ReactorCore {
            let (caption, cap_col) = if self.reactor_sub_style == 0 {
                (
                    "立体发光堆芯 · 点击画面切换控制棒视图",
                    Color::rgba(210, 198, 240, 0.52),
                )
            } else {
                (
                    "控制棒视图 · 点击画面切换立体发光堆芯",
                    Color::rgba(120, 210, 255, 0.52),
                )
            };
            r.draw_text(
                caption,
                RectF::new(area.x + pad, bottom_safe_y - 22.0, 280.0, 18.0),
                11.0,
                500,
                cap_col,
                TextAlign::Left,
                true,
                false,
            );
        }

        if self.active_custom_viz_id.is_none() && self.audiolink_demo == AudioLinkDemo::ClockworkOrbit {
            let silver = Color::rgb(206, 222, 244);
            let title_str = if track.title.is_empty() {
                "CLOCKWORK ORBIT · AUDIOLINK"
            } else {
                &track.title
            };
            r.draw_mono_text(
                &format!("{:.0} BPM", snap.estimated_bpm.round()),
                RectF::new(area.right() - 122.0, bottom_safe_y - 38.0, 100.0, 16.0),
                11.2,
                600,
                silver.with_alpha(0.78),
                TextAlign::Right,
                true,
            );
            r.draw_text(
                title_str,
                RectF::new(area.right() - 262.0, bottom_safe_y - 20.0, 240.0, 16.0),
                10.8,
                400,
                silver.with_alpha(0.48),
                TextAlign::Right,
                true,
                false,
            );
        }
    }

    // ========================================================================
    // Phase 3: `.amviz` Custom HLSL Shader Plugins (Selector, Sliders, Overlay)
    // ========================================================================

    fn resolved_custom_viz_plugins_dir(&self) -> PathBuf {
        self.custom_viz_plugins_dir_override
            .clone()
            .unwrap_or_else(crate::paths::plugins_dir)
    }

    fn resolved_custom_viz_guard_dir(&self) -> PathBuf {
        self.custom_viz_guard_dir_override
            .clone()
            .unwrap_or_else(crate::paths::plugin_configs_dir)
    }

    /// Overrides the directory scanned and watched for `.amviz` plugins (useful for tests/sandboxes).
    pub fn set_custom_viz_plugins_dir(&mut self, dir: Option<PathBuf>) {
        self.custom_viz_plugins_dir_override = dir;
        self.custom_viz_scanned = false;
        self.custom_viz_last_scan = None;
        self.custom_viz_watcher = None;
    }

    /// Overrides the directory used for `viz_guard.lock` and `viz_quarantine.json`.
    pub fn set_custom_viz_guard_dir(&mut self, dir: Option<PathBuf>) {
        self.custom_viz_guard_dir_override = dir;
    }

    /// Supplies an optional album/motion cover texture SRV bound to `register(t1)` when `uses_cover` is true.
    pub fn set_custom_viz_cover_srv(&mut self, srv: Option<ID3D11ShaderResourceView>) {
        self.custom_viz_cover_srv = srv;
    }

    #[inline]
    pub fn custom_viz_plugins(&self) -> &[VizPluginDescriptor] {
        &self.custom_viz_plugins
    }

    #[inline]
    pub fn active_custom_viz_plugin_id(&self) -> Option<&str> {
        self.active_custom_viz_id.as_deref()
    }

    #[inline]
    pub fn has_active_custom_viz_watcher(&self) -> bool {
        self.custom_viz_watcher.is_some()
    }

    #[inline]
    pub fn has_allocated_custom_viz_gpu(&self) -> bool {
        self.custom_viz_gpu.is_some()
    }

    /// Returns the last compile-error or GPU-quarantine message shown in the corner overlay.
    pub fn custom_viz_last_error(&self) -> Option<&str> {
        self.custom_viz_banner.as_ref().map(|(_, b)| match b {
            CustomVizBanner::Error(s) | CustomVizBanner::Quarantined(s) => s.as_str(),
        })
    }

    /// Returns the current 16-float `user_params` array for `plugin_id` (defaults if untouched).
    pub fn custom_viz_params(&self, plugin_id: &str) -> [f32; MAX_VIZ_USER_PARAMS] {
        if let Some(vals) = self.custom_viz_param_values.get(plugin_id) {
            return *vals;
        }
        self.custom_viz_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .map(VizPluginDescriptor::default_param_values)
            .unwrap_or([0.0; MAX_VIZ_USER_PARAMS])
    }

    /// Updates a single `user_params[index]` slot for `plugin_id`, clamped/quantized to its spec.
    pub fn set_custom_viz_param(&mut self, plugin_id: &str, index: usize, value: f32) -> bool {
        if index >= MAX_VIZ_USER_PARAMS {
            return false;
        }
        let Some(desc) = self
            .custom_viz_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
        else {
            return false;
        };
        let entry = self
            .custom_viz_param_values
            .entry(plugin_id.to_string())
            .or_insert_with(|| desc.default_param_values());
        let next = if let Some(spec) = desc.user_params.get(index) {
            spec.clamp_and_quantize(value)
        } else if value.is_finite() {
            value
        } else {
            0.0
        };
        entry[index] = next;
        true
    }

    /// Restores all `user_params` for `plugin_id` back to their manifest defaults.
    pub fn reset_custom_viz_params(&mut self, plugin_id: &str) {
        if let Some(desc) = self.custom_viz_plugins.iter().find(|p| p.id == plugin_id) {
            self.custom_viz_param_values
                .insert(plugin_id.to_string(), desc.default_param_values());
        }
    }

    /// Rescans discovered `.amviz` shader plugins (cleared immediately when Safe Mode bypasses shaders).
    pub fn refresh_custom_viz_plugins(&mut self) {
        self.custom_viz_scanned = true;
        self.custom_viz_last_scan = Some(Instant::now());
        if is_custom_viz_safe_mode_bypassed() {
            self.custom_viz_plugins.clear();
            self.clear_custom_viz_plugin();
            return;
        }
        let dir = self.resolved_custom_viz_plugins_dir();
        let list = discover_viz_plugins(&dir);
        if let Some(ref active_id) = self.active_custom_viz_id {
            if !list.iter().any(|p| p.id == *active_id) {
                self.active_custom_viz_id = None;
                self.drop_custom_viz_runtime_resources();
            }
        }
        for desc in &list {
            let vals = self
                .custom_viz_param_values
                .entry(desc.id.clone())
                .or_insert_with(|| desc.default_param_values());
            for (i, spec) in desc.user_params.iter().take(MAX_VIZ_USER_PARAMS).enumerate() {
                vals[i] = spec.clamp_and_quantize(vals[i]);
            }
        }
        self.custom_viz_plugins = list;
    }

    /// Selects an installed `.amviz` plugin by `plugin_id` (returns `false` in Safe Mode or if missing).
    pub fn select_custom_viz_plugin(&mut self, plugin_id: &str) -> bool {
        if is_custom_viz_safe_mode_bypassed() {
            return false;
        }
        if !self.custom_viz_scanned {
            self.refresh_custom_viz_plugins();
        }
        let Some(desc) = self
            .custom_viz_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
        else {
            return false;
        };
        self.style = VizStyle::AudioLink;
        self.active_custom_viz_id = Some(desc.id.clone());
        self.custom_viz_source_cache = None;
        self.custom_viz_banner = None;
        self.custom_viz_dragging_param = None;
        self.custom_viz_param_values
            .entry(desc.id.clone())
            .or_insert_with(|| desc.default_param_values());
        self.release_inactive_audiolink_demo_resources();
        true
    }

    /// Deactivates the active `.amviz` plugin and releases its GPU resources and hot-reload watcher.
    pub fn clear_custom_viz_plugin(&mut self) {
        self.active_custom_viz_id = None;
        self.drop_custom_viz_runtime_resources();
    }

    /// Forces the active `.amviz` shader source to be re-read from disk on the next frame.
    pub fn reload_active_custom_viz_source(&mut self) {
        self.custom_viz_source_cache = None;
        self.custom_viz_banner = None;
    }

    /// Clears persisted GPU TDR quarantine for `plugin_id` and requests recompilation.
    pub fn reset_custom_viz_quarantine(&mut self, plugin_id: &str) -> bool {
        let guard_dir = self.resolved_custom_viz_guard_dir();
        let cleared = if let Some(ref mut gpu) = self.custom_viz_gpu {
            gpu.clear_custom_quarantine(plugin_id, Some(&guard_dir))
        } else {
            let mut g = crate::plugins::viz_plugin::VizGuardLock::new(&guard_dir);
            g.clear_quarantine_for(plugin_id).unwrap_or(false)
        };
        if self.active_custom_viz_id.as_deref() == Some(plugin_id) {
            self.custom_viz_banner = None;
            self.custom_viz_source_cache = None;
        }
        cleared
    }

    fn sync_custom_viz_discovery_and_hot_reload(&mut self) {
        if is_custom_viz_safe_mode_bypassed() {
            if !self.custom_viz_plugins.is_empty() || self.active_custom_viz_id.is_some() {
                self.custom_viz_plugins.clear();
                self.clear_custom_viz_plugin();
            }
            self.custom_viz_scanned = true;
            return;
        }
        let needs_periodic_scan = self
            .custom_viz_last_scan
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3));
        if !self.custom_viz_scanned || (self.active_custom_viz_id.is_none() && needs_periodic_scan)
        {
            self.refresh_custom_viz_plugins();
        }
        if self.active_custom_viz_id.is_some() {
            let dir = self.resolved_custom_viz_plugins_dir();
            let need_watcher = match &self.custom_viz_watcher {
                Some(w) => w.watched_dir() != dir.as_path(),
                None => true,
            };
            if need_watcher && dir.is_dir() {
                match VizHotReloadWatcher::watch(&dir) {
                    Ok(w) => self.custom_viz_watcher = Some(w),
                    Err(err) => {
                        crate::logger::warn(
                            "viz_plugin",
                            &format!("failed to start .amviz hot-reload watcher: {err}"),
                        );
                    }
                }
            }
            if let Some(ref watcher) = self.custom_viz_watcher {
                let dirty = watcher.take_ready_dirty_plugins();
                if !dirty.is_empty() {
                    let active_touched = self
                        .active_custom_viz_id
                        .as_deref()
                        .is_some_and(|aid| dirty.iter().any(|d| d == aid));
                    self.refresh_custom_viz_plugins();
                    if active_touched {
                        self.custom_viz_source_cache = None;
                        self.custom_viz_banner = None;
                    }
                }
            }
        } else if self.custom_viz_watcher.is_some() {
            self.custom_viz_watcher = None;
        }
    }

    fn process_custom_viz_pointer(&mut self, hovered_pt: (f32, f32), mouse_down: bool) {
        self.custom_viz_last_hover = hovered_pt;
        let pressed_edge = mouse_down && !self.custom_viz_prev_mouse_down;
        self.custom_viz_prev_mouse_down = mouse_down;

        if !mouse_down {
            self.custom_viz_dragging_param = None;
            return;
        }

        if let Some((param_idx, track_rect)) = self.custom_viz_dragging_param {
            self.apply_custom_viz_slider_x(param_idx, track_rect, hovered_pt.0);
            self.custom_viz_consume_next_click = true;
            return;
        }

        if pressed_edge {
            let hit = self
                .custom_viz_controls
                .iter()
                .rev()
                .find(|(rect, _)| rect.contains(hovered_pt.0, hovered_pt.1))
                .map(|(_, ctrl)| ctrl.clone());
            if let Some(ctrl) = hit {
                self.custom_viz_consume_next_click = true;
                self.execute_custom_viz_control(&ctrl, hovered_pt.0, true);
            } else {
                self.custom_viz_consume_next_click = false;
            }
        }
    }

    fn try_handle_custom_viz_action_click(&mut self) -> bool {
        if self.custom_viz_consume_next_click {
            self.custom_viz_consume_next_click = false;
            return true;
        }
        let (hx, hy) = self.custom_viz_last_hover;
        let hit = self
            .custom_viz_controls
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(hx, hy))
            .map(|(_, ctrl)| ctrl.clone());
        if let Some(ctrl) = hit {
            self.execute_custom_viz_control(&ctrl, hx, false);
            return true;
        }
        false
    }

    fn execute_custom_viz_control(
        &mut self,
        ctrl: &CustomVizControl,
        pointer_x: f32,
        allow_drag_capture: bool,
    ) {
        match ctrl {
            CustomVizControl::SelectPlugin(id) => {
                let _ = self.select_custom_viz_plugin(id);
            }
            CustomVizControl::ParamSlider {
                param_idx,
                track_rect,
            } => {
                self.apply_custom_viz_slider_x(*param_idx, *track_rect, pointer_x);
                if allow_drag_capture {
                    self.custom_viz_dragging_param = Some((*param_idx, *track_rect));
                }
            }
            CustomVizControl::ResetParams => {
                if let Some(id) = self.active_custom_viz_id.clone() {
                    self.reset_custom_viz_params(&id);
                }
            }
            CustomVizControl::ResetQuarantine(id) => {
                let _ = self.reset_custom_viz_quarantine(id);
            }
            CustomVizControl::ToggleDrawer => {
                self.custom_viz_drawer_expanded = !self.custom_viz_drawer_expanded;
            }
            CustomVizControl::PanelBody => {}
        }
    }

    fn apply_custom_viz_slider_x(&mut self, param_idx: usize, track_rect: RectF, pointer_x: f32) {
        let Some(active_id) = self.active_custom_viz_id.clone() else {
            return;
        };
        let Some(spec) = self
            .custom_viz_plugins
            .iter()
            .find(|p| p.id == active_id)
            .and_then(|d| d.user_params.get(param_idx))
            .cloned()
        else {
            return;
        };
        let t = if track_rect.w > 1.0 {
            ((pointer_x - track_rect.x) / track_rect.w).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let next = spec.from_normalized(t);
        self.set_custom_viz_param(&active_id, param_idx, next);
    }

    fn draw_custom_viz_plugin_stage(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        snap: &LiveVisualizerSnapshot,
        accent: Color,
    ) -> bool {
        let Some(active_id) = self.active_custom_viz_id.clone() else {
            return false;
        };
        let Some(desc) = self
            .custom_viz_plugins
            .iter()
            .find(|p| p.id == active_id)
            .cloned()
        else {
            self.clear_custom_viz_plugin();
            return false;
        };

        // Calm dark gradient base so compiling / error overlay never flashes harsh black.
        r.fill_linear_gradient_rect(
            stage,
            0.0,
            stage.x,
            stage.y,
            stage.right(),
            stage.bottom(),
            Color::rgb(9, 11, 18),
            accent.lerp(Color::rgb(6, 8, 14), 0.80),
        );

        let need_read = self
            .custom_viz_source_cache
            .as_ref()
            .is_none_or(|(pid, _, _)| pid != &desc.id);
        if need_read {
            match desc.read_shader_source() {
                Ok((src, hash)) => {
                    self.custom_viz_source_cache = Some((desc.id.clone(), src, hash));
                }
                Err(err) => {
                    self.custom_viz_banner =
                        Some((desc.name.clone(), CustomVizBanner::Error(err)));
                    self.record_shader_outcome(250, GpuShaderDrawOutcome::Failed);
                    return true;
                }
            }
        }
        let Some((_, ref hlsl_source, _)) = self.custom_viz_source_cache else {
            return true;
        };
        let hlsl_source = hlsl_source.clone();

        let Some(d3d) = r.d3d_device() else {
            self.draw_audiolink_d2d_fallback(r, stage, accent);
            return true;
        };
        if self
            .custom_viz_gpu
            .as_ref()
            .is_some_and(|g| g.is_device_lost() || !g.device_ptr_matches(&d3d))
        {
            self.custom_viz_gpu = None;
            self.custom_viz_gpu_failed = false;
        }
        if self.custom_viz_gpu.is_none() && !self.custom_viz_gpu_failed {
            let fl = unsafe { d3d.GetFeatureLevel() };
            if !ShaderProfile::supports_sm4(fl) {
                self.custom_viz_gpu_failed = true;
                self.draw_audiolink_d2d_fallback(r, stage, accent);
                return true;
            }
            let profile = ShaderProfile::for_feature_level(fl);
            match AudioLinkGpu::try_get_vs_bytecode_nonblocking_for_profile(profile) {
                ShaderCacheStatus::Ready(vs_bc) => {
                    match AudioLinkGpu::new_with_vs_bytecode_and_profile(
                        &d3d,
                        r.d2d_dc(),
                        &vs_bc,
                        profile,
                    ) {
                        Ok(gpu) => self.custom_viz_gpu = Some(gpu),
                        Err(err) => {
                            if let Some(fb) = profile.fallback_profile() {
                                if let ShaderCacheStatus::Ready(fb_bc) =
                                    AudioLinkGpu::try_get_vs_bytecode_nonblocking_for_profile(fb)
                                {
                                    if let Ok(gpu) = AudioLinkGpu::new_with_vs_bytecode_and_profile(
                                        &d3d,
                                        r.d2d_dc(),
                                        &fb_bc,
                                        fb,
                                    ) {
                                        self.custom_viz_gpu = Some(gpu);
                                    } else {
                                        self.custom_viz_gpu_failed = true;
                                    }
                                } else {
                                    self.record_shader_outcome(
                                        250,
                                        GpuShaderDrawOutcome::Compiling,
                                    );
                                    self.draw_shader_loading_pill(r, stage, accent, false);
                                    return true;
                                }
                            } else {
                                crate::logger::warn(
                                    "viz_plugin",
                                    &format!("custom AudioLinkGpu init failed: {err}"),
                                );
                                self.custom_viz_gpu_failed = true;
                            }
                        }
                    }
                }
                ShaderCacheStatus::Compiling => {
                    self.record_shader_outcome(250, GpuShaderDrawOutcome::Compiling);
                    self.draw_shader_loading_pill(r, stage, accent, false);
                    return true;
                }
                ShaderCacheStatus::Failed(err) => {
                    self.custom_viz_banner =
                        Some((desc.name.clone(), CustomVizBanner::Error(err)));
                    self.custom_viz_gpu_failed = true;
                    return true;
                }
            }
        }
        if self.custom_viz_gpu.is_none() {
            self.draw_audiolink_d2d_fallback(r, stage, accent);
            return true;
        }

        let dpi = if r.dpi_scale.is_finite() {
            r.dpi_scale.max(1.0)
        } else {
            1.0
        };
        let w_px = (stage.w * dpi).round().clamp(64.0, 1280.0) as u32;
        let h_px = (stage.h * dpi).round().clamp(64.0, 720.0) as u32;
        let t_sec = if self.last_reduce_motion {
            0.0
        } else {
            self.audiolink_time
        };
        let dt = self.last_dt_sec.clamp(0.001, 0.1);
        let kiai = if snap.chorus_active {
            snap.chorus_intensity.clamp(0.0, 1.0).max(0.5)
        } else {
            snap.chorus_intensity.clamp(0.0, 1.0)
        };
        let params = self.custom_viz_params(&desc.id);
        let guard_dir = self.resolved_custom_viz_guard_dir();
        let cover_srv = self.custom_viz_cover_srv.clone();
        let reveal_a = self.current_shader_reveal_alpha(250);
        let bus = self
            .audiolink_bus
            .as_deref()
            .unwrap_or_else(|| EMPTY_AUDIOLINK_BUS.get_or_init(AudioLinkBus::new));
        let dc = r.d2d_dc().clone();

        enum DrawResult {
            Ready(windows::Win32::Graphics::Direct2D::ID2D1Bitmap1),
            Compiling(Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>),
            Error(String, Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>),
            Quarantined(String),
            Unavailable,
        }

        let res = {
            let gpu = self.custom_viz_gpu.as_mut().expect("custom gpu initialized");
            match gpu.render_custom_shader(
                &dc,
                w_px,
                h_px,
                &desc,
                &hlsl_source,
                bus,
                t_sec,
                dt,
                snap.estimated_bpm,
                snap.beat_phase,
                kiai,
                &params,
                cover_srv.as_ref(),
                Some(&guard_dir),
                false,
            ) {
                CustomVizRenderOutcome::Ready(bmp) => DrawResult::Ready(bmp.clone()),
                CustomVizRenderOutcome::Compiling => {
                    DrawResult::Compiling(gpu.last_custom_bitmap().cloned())
                }
                CustomVizRenderOutcome::Error(msg) => {
                    DrawResult::Error(msg, gpu.last_custom_bitmap().cloned())
                }
                CustomVizRenderOutcome::Quarantined(msg) => DrawResult::Quarantined(msg),
                CustomVizRenderOutcome::Unavailable => DrawResult::Unavailable,
            }
        };

        match res {
            DrawResult::Ready(bmp) => {
                self.custom_viz_banner = None;
                self.record_shader_outcome(250, GpuShaderDrawOutcome::Ready);
                r.draw_d2d_bitmap(&bmp, stage, 0.0, reveal_a);
            }
            DrawResult::Compiling(prev_bmp) => {
                self.record_shader_outcome(250, GpuShaderDrawOutcome::Compiling);
                if let Some(bmp) = prev_bmp {
                    r.draw_d2d_bitmap(&bmp, stage, 0.0, 0.58);
                }
                self.draw_shader_loading_pill(r, stage, accent, false);
            }
            DrawResult::Error(msg, prev_bmp) => {
                self.custom_viz_banner =
                    Some((desc.name.clone(), CustomVizBanner::Error(msg)));
                self.record_shader_outcome(250, GpuShaderDrawOutcome::Failed);
                if let Some(bmp) = prev_bmp {
                    r.draw_d2d_bitmap(&bmp, stage, 0.0, 0.38);
                }
            }
            DrawResult::Quarantined(msg) => {
                self.custom_viz_banner =
                    Some((desc.name.clone(), CustomVizBanner::Quarantined(msg)));
                self.record_shader_outcome(250, GpuShaderDrawOutcome::Failed);
            }
            DrawResult::Unavailable => {
                self.custom_viz_gpu = None;
                self.record_shader_outcome(250, GpuShaderDrawOutcome::Failed);
                self.draw_audiolink_d2d_fallback(r, stage, accent);
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_custom_viz_selector_row(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        pad: f32,
        mode_bar_bottom: f32,
        accent: Color,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) -> f32 {
        if is_custom_viz_safe_mode_bypassed() || self.custom_viz_plugins.is_empty() {
            return mode_bar_bottom;
        }
        let max_row_w = (area.w - pad * 2.0).max(160.0);
        let plugins: Vec<(String, String)> = self
            .custom_viz_plugins
            .iter()
            .take(8)
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let count = plugins.len().max(1);
        let badge_w = 54.0;
        let ideal_pill_w = 128.0;
        let row_w = (badge_w + (count as f32) * ideal_pill_w + 10.0).min(max_row_w);
        let row_h = 26.0;
        let row = RectF::new(
            area.center_x() - row_w * 0.5,
            mode_bar_bottom + 6.0,
            row_w,
            row_h,
        );
        r.draw_liquid_glass_button(
            row,
            row_h * 0.5,
            GlassBtnVariant::Subtle,
            false,
            false,
            hovered_pt,
            reduce_transparency,
        );
        r.draw_text(
            "着色器",
            RectF::new(row.x + 8.0, row.y, badge_w - 8.0, row_h),
            10.2,
            600,
            Color::rgba(220, 226, 238, 0.68),
            TextAlign::Center,
            true,
            false,
        );
        let pill_w = ((row_w - badge_w - 8.0) / (count as f32)).max(64.0);
        let fs = if pill_w < 86.0 { 10.0 } else { 10.8 };
        for (idx, (pid, pname)) in plugins.into_iter().enumerate() {
            let ir = RectF::new(
                row.x + badge_w + 2.0 + (idx as f32) * pill_w,
                row.y + 2.5,
                pill_w,
                row_h - 5.0,
            );
            let is_sel = self.active_custom_viz_id.as_deref() == Some(pid.as_str());
            let is_hov = ir.contains(hovered_pt.0, hovered_pt.1);
            if is_sel {
                r.draw_liquid_glass_button(
                    ir,
                    ir.h * 0.5,
                    GlassBtnVariant::Tinted(accent),
                    is_hov,
                    mouse_down,
                    hovered_pt,
                    reduce_transparency,
                );
            } else if is_hov {
                r.draw_liquid_glass_button(
                    ir,
                    ir.h * 0.5,
                    GlassBtnVariant::Regular,
                    true,
                    mouse_down,
                    hovered_pt,
                    reduce_transparency,
                );
            }
            r.draw_text(
                &pname,
                ir,
                fs,
                if is_sel { 600 } else { 400 },
                if is_sel || is_hov {
                    Color::rgba(248, 250, 255, 0.96)
                } else {
                    Color::rgba(226, 232, 244, 0.78)
                },
                TextAlign::Center,
                true,
                false,
            );
            self.custom_viz_controls
                .push((ir, CustomVizControl::SelectPlugin(pid)));
            self.hit_zones
                .push(VizHitZone::control(ir, VizHitAction::CycleAudioLinkDemo));
        }
        row.bottom()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_custom_viz_params_drawer(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        pad: f32,
        mode_bar_bottom: f32,
        bottom_safe_y: f32,
        accent: Color,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let Some(active_id) = self.active_custom_viz_id.clone() else {
            return;
        };
        let Some(desc) = self
            .custom_viz_plugins
            .iter()
            .find(|p| p.id == active_id)
            .cloned()
        else {
            return;
        };
        let param_count = desc.user_params.len().min(MAX_VIZ_USER_PARAMS);
        if param_count == 0 {
            return;
        }
        let top_y = mode_bar_bottom + 10.0;
        let max_h = (bottom_safe_y - top_y - 10.0).max(80.0);

        if !self.custom_viz_drawer_expanded {
            let pill_w = 104.0;
            let pill_h = 28.0;
            let pill = RectF::new(area.right() - pad - pill_w, top_y, pill_w, pill_h);
            let hov = pill.contains(hovered_pt.0, hovered_pt.1);
            r.draw_liquid_glass_button(
                pill,
                pill_h * 0.5,
                GlassBtnVariant::Regular,
                hov,
                mouse_down,
                hovered_pt,
                reduce_transparency,
            );
            r.draw_text(
                &format!("参数 · {param_count}"),
                pill,
                11.0,
                500,
                Color::rgba(246, 248, 252, 0.94),
                TextAlign::Center,
                true,
                false,
            );
            self.custom_viz_controls
                .push((pill, CustomVizControl::ToggleDrawer));
            self.hit_zones
                .push(VizHitZone::control(pill, VizHitAction::CycleAudioLinkDemo));
            return;
        }

        let drawer_w = 252.0f32.min((area.w - pad * 2.0).max(180.0));
        let header_h = 34.0;
        let inner_pad = 12.0;
        let row_h = if param_count <= 8 { 36.0 } else { 28.0 };
        let desired_h = header_h + (param_count as f32) * row_h + inner_pad;
        let drawer_h = desired_h.min(max_h);
        let drawer = RectF::new(area.right() - pad - drawer_w, top_y, drawer_w, drawer_h);

        let bg_a = if reduce_transparency { 0.90 } else { 0.72 };
        r.fill_rounded_rect(drawer, 14.0, Color::rgba(12, 14, 22, bg_a));
        r.stroke_rounded_rect(drawer, 14.0, Color::rgba(255, 255, 255, 0.16), 1.0);
        self.custom_viz_controls
            .push((drawer, CustomVizControl::PanelBody));
        self.hit_zones
            .push(VizHitZone::control(drawer, VizHitAction::CycleAudioLinkDemo));

        // Header: plugin title + Reset + Collapse
        let toggle_rect = RectF::new(drawer.right() - inner_pad - 36.0, drawer.y + 7.0, 36.0, 20.0);
        let reset_rect = RectF::new(toggle_rect.x - 42.0, drawer.y + 7.0, 36.0, 20.0);
        let title_rect = RectF::new(
            drawer.x + inner_pad,
            drawer.y + 4.0,
            (reset_rect.x - drawer.x - inner_pad - 6.0).max(40.0),
            26.0,
        );
        r.draw_text(
            &desc.name,
            title_rect,
            11.8,
            600,
            Color::rgba(246, 248, 252, 0.95),
            TextAlign::Left,
            true,
            false,
        );

        let reset_hov = reset_rect.contains(hovered_pt.0, hovered_pt.1);
        r.fill_rounded_rect(
            reset_rect,
            10.0,
            Color::rgba(255, 255, 255, if reset_hov { 0.20 } else { 0.10 }),
        );
        r.draw_text(
            "重置",
            reset_rect,
            10.0,
            500,
            Color::rgba(240, 244, 252, 0.88),
            TextAlign::Center,
            true,
            false,
        );
        self.custom_viz_controls
            .push((reset_rect, CustomVizControl::ResetParams));

        let tog_hov = toggle_rect.contains(hovered_pt.0, hovered_pt.1);
        r.fill_rounded_rect(
            toggle_rect,
            10.0,
            Color::rgba(255, 255, 255, if tog_hov { 0.20 } else { 0.10 }),
        );
        r.draw_text(
            "收起",
            toggle_rect,
            10.0,
            500,
            Color::rgba(240, 244, 252, 0.88),
            TextAlign::Center,
            true,
            false,
        );
        self.custom_viz_controls
            .push((toggle_rect, CustomVizControl::ToggleDrawer));

        r.draw_line(
            drawer.x + inner_pad,
            drawer.y + header_h - 1.0,
            drawer.right() - inner_pad,
            drawer.y + header_h - 1.0,
            Color::rgba(255, 255, 255, 0.10),
            1.0,
        );

        let vals = self.custom_viz_params(&desc.id);
        let track_x = drawer.x + inner_pad;
        let track_w = (drawer_w - inner_pad * 2.0).max(60.0);
        let visible_rows = (((drawer_h - header_h - 4.0) / row_h).floor() as usize)
            .min(param_count);

        r.push_clip(RectF::new(
            drawer.x,
            drawer.y + header_h,
            drawer.w,
            (drawer.h - header_h - 2.0).max(0.0),
        ));
        for idx in 0..visible_rows {
            let spec = &desc.user_params[idx];
            let val = vals[idx];
            let t = spec.normalized(val);
            let ry = drawer.y + header_h + 2.0 + (idx as f32) * row_h;

            let label_h = if param_count <= 8 { 16.0 } else { 13.0 };
            let val_w = 54.0;
            r.draw_text(
                &spec.label,
                RectF::new(track_x, ry, (track_w - val_w - 4.0).max(30.0), label_h),
                if param_count <= 8 { 10.8 } else { 10.0 },
                500,
                Color::rgba(232, 236, 244, 0.86),
                TextAlign::Left,
                true,
                false,
            );
            let formatted = spec.format_value(val);
            r.draw_mono_text(
                &formatted,
                RectF::new(track_x + track_w - val_w, ry, val_w, label_h),
                if param_count <= 8 { 10.6 } else { 9.8 },
                500,
                Color::rgba(246, 248, 252, 0.94),
                TextAlign::Right,
                true,
            );

            let track_y = ry + label_h + if param_count <= 8 { 7.0 } else { 5.0 };
            let track_h = 4.0;
            let track_rect = RectF::new(track_x, track_y, track_w, track_h);
            let hit_rect = RectF::new(track_x - 4.0, track_y - 8.0, track_w + 8.0, 20.0);
            let is_drag = self
                .custom_viz_dragging_param
                .is_some_and(|(di, _)| di == idx);
            let is_hov = is_drag || hit_rect.contains(hovered_pt.0, hovered_pt.1);

            r.fill_rounded_rect(track_rect, 2.0, Color::rgba(255, 255, 255, 0.18));
            let fill_w = (track_w * t).max(0.0);
            if fill_w > 0.5 {
                r.fill_rounded_rect(
                    RectF::new(track_x, track_y, fill_w, track_h),
                    2.0,
                    accent.with_alpha(if is_hov { 0.98 } else { 0.86 }),
                );
            }
            let knob_r = if is_drag {
                6.8
            } else if is_hov {
                6.2
            } else {
                5.4
            };
            let knob_cx = track_x + fill_w;
            let knob_cy = track_y + track_h * 0.5;
            let knob_rect = RectF::new(
                knob_cx - knob_r,
                knob_cy - knob_r,
                knob_r * 2.0,
                knob_r * 2.0,
            );
            r.fill_rounded_rect(knob_rect, knob_r, Color::rgba(250, 251, 255, 0.98));
            r.stroke_rounded_rect(knob_rect, knob_r, accent.with_alpha(0.55), 1.0);

            self.custom_viz_controls.push((
                hit_rect,
                CustomVizControl::ParamSlider {
                    param_idx: idx,
                    track_rect,
                },
            ));
        }
        r.pop_clip();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_custom_viz_error_overlay(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        pad: f32,
        bottom_safe_y: f32,
        hovered_pt: (f32, f32),
        _mouse_down: bool,
        reduce_transparency: bool,
    ) {
        let Some((plugin_name, banner)) = self.custom_viz_banner.clone() else {
            return;
        };
        let (title, msg, dot_col, border_col, is_quarantine) = match banner {
            CustomVizBanner::Error(m) => (
                "着色器编译错误",
                m,
                Color::rgb(255, 96, 96),
                Color::rgba(255, 108, 108, 0.58),
                false,
            ),
            CustomVizBanner::Quarantined(m) => (
                "已触发 GPU 熔断隔离",
                m,
                Color::rgb(255, 184, 76),
                Color::rgba(255, 184, 76, 0.62),
                true,
            ),
        };

        let card_w = (area.w - 310.0)
            .clamp(320.0, 480.0)
            .min((area.w - pad * 2.0).max(200.0));
        let card_h = 148.0f32.min((bottom_safe_y - area.y - 120.0).max(92.0));
        let card = RectF::new(area.x + pad, bottom_safe_y - card_h - 8.0, card_w, card_h);

        let bg_a = if reduce_transparency { 0.94 } else { 0.84 };
        r.fill_rounded_rect(card, 12.0, Color::rgba(20, 14, 18, bg_a));
        r.stroke_rounded_rect(card, 12.0, border_col, 1.0);
        self.custom_viz_controls
            .push((card, CustomVizControl::PanelBody));
        self.hit_zones
            .push(VizHitZone::control(card, VizHitAction::CycleAudioLinkDemo));

        let dot = RectF::new(card.x + 14.0, card.y + 15.0, 8.0, 8.0);
        r.fill_rounded_rect(dot, 4.0, dot_col);

        let mut right_edge = card.right() - 14.0;
        if is_quarantine {
            if let Some(pid) = self.active_custom_viz_id.clone() {
                let btn = RectF::new(right_edge - 64.0, card.y + 9.0, 64.0, 20.0);
                let hov = btn.contains(hovered_pt.0, hovered_pt.1);
                r.fill_rounded_rect(
                    btn,
                    10.0,
                    Color::rgba(255, 184, 76, if hov { 0.34 } else { 0.22 }),
                );
                r.draw_text(
                    "重置隔离",
                    btn,
                    10.0,
                    600,
                    Color::rgba(255, 240, 212, 0.96),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.custom_viz_controls
                    .push((btn, CustomVizControl::ResetQuarantine(pid)));
                right_edge = btn.x - 8.0;
            }
        }

        let name_w = 132.0f32.min((right_edge - card.x - 160.0).max(0.0));
        if name_w > 32.0 {
            r.draw_text(
                &plugin_name,
                RectF::new(right_edge - name_w, card.y + 8.0, name_w, 22.0),
                10.6,
                500,
                Color::rgba(232, 222, 226, 0.72),
                TextAlign::Right,
                true,
                false,
            );
            right_edge -= name_w + 8.0;
        }
        r.draw_text(
            title,
            RectF::new(
                card.x + 28.0,
                card.y + 8.0,
                (right_edge - (card.x + 28.0)).max(60.0),
                22.0,
            ),
            12.0,
            600,
            Color::rgba(252, 240, 242, 0.96),
            TextAlign::Left,
            true,
            false,
        );

        r.draw_line(
            card.x + 14.0,
            card.y + 36.0,
            card.right() - 14.0,
            card.y + 36.0,
            Color::rgba(255, 255, 255, 0.10),
            1.0,
        );

        let body = RectF::new(
            card.x + 14.0,
            card.y + 42.0,
            (card.w - 28.0).max(80.0),
            (card.h - 52.0).max(32.0),
        );
        let display_msg: String = if msg.chars().count() > 600 {
            let mut s: String = msg.chars().take(600).collect();
            s.push('…');
            s
        } else {
            msg
        };
        r.push_clip(body);
        r.draw_text(
            &display_msg,
            body,
            10.6,
            400,
            Color::rgba(246, 224, 226, 0.92),
            TextAlign::Left,
            false,
            true,
        );
        r.pop_clip();
    }

    /// AudioLink Demo 8 (`绘光舞台`): Full-venue concert lighting rig driven by `AudioLinkBus`
    /// derivative flux — overhead & side trusses, 24 segmented LED linear light bars, 8 moving-head
    /// volumetric searchlights, 4 architectural stage wash floods, 6 restrained Folia cubes, and
    /// 4 stage-floor pyro spark fountain jets.
    fn draw_audiolink_stage_lights(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        artwork_key: Option<&str>,
    ) {
        r.fill_linear_gradient_rect(
            stage,
            0.0,
            stage.x,
            stage.y,
            stage.x,
            stage.bottom(),
            Color::rgb(5, 7, 13),
            Color::rgb(10, 13, 24),
        );
        r.push_clip(stage);

        self.ensure_stage_lights_state();
        let theme_raw = self.audiolink_bus().theme_colors();
        let mut theme_cols = [
            Color { r: theme_raw[0][0], g: theme_raw[0][1], b: theme_raw[0][2], a: 1.0 },
            Color { r: theme_raw[1][0], g: theme_raw[1][1], b: theme_raw[1][2], a: 1.0 },
            Color { r: theme_raw[2][0], g: theme_raw[2][1], b: theme_raw[2][2], a: 1.0 },
            Color { r: theme_raw[3][0], g: theme_raw[3][1], b: theme_raw[3][2], a: 1.0 },
        ];
        if let Some(pal) = artwork_key
            .filter(|k| !k.is_empty())
            .and_then(|k| r.get_artwork_palette(k))
        {
            for i in 0..4 {
                theme_cols[i] = theme_cols[i].lerp(pal[i % pal.len()], 0.25);
            }
        }

        let chrono = self.audiolink_bus().chrono_phases();
        let floor_y = stage.y + stage.h * 0.78;
        let truss_y = stage.y + stage.h * 0.11;
        let truss_h = (stage.h * 0.022).clamp(10.0, 18.0);
        let side_w = (stage.w * 0.018).clamp(12.0, 22.0);
        let side_pad = (stage.w * 0.022).clamp(14.0, 30.0);

        // 1. Architectural Stage Wash / Fill Lights (补光灯) bathing the rear cyclorama & floor
        for w_idx in 0..4usize {
            let wf = w_idx as f32;
            let band = if w_idx % 2 == 0 { 1 } else { 2 };
            let tail = self.audiolink_bus().band_delay(band, 6 + w_idx * 5);
            let wx = stage.x + stage.w * (0.14 + wf * 0.24);
            let wy = stage.y + stage.h * (0.44 + (w_idx % 2) as f32 * 0.12);
            let col = theme_cols[w_idx];
            r.fill_radial_glow(
                wx,
                wy,
                stage.w * 0.30,
                stage.h * 0.36,
                col.with_alpha(0.055 + 0.13 * tail),
                Color::rgba(0, 0, 0, 0.0),
            );
        }

        // Dark glossy reflective stage floor plane (bottom ~22%)
        r.fill_linear_gradient_rect(
            RectF::new(stage.x, floor_y, stage.w, stage.bottom() - floor_y),
            0.0,
            stage.x,
            floor_y,
            stage.x,
            stage.bottom(),
            Color::rgb(17, 21, 34),
            Color::rgb(5, 6, 11),
        );
        r.draw_line(
            stage.x,
            floor_y,
            stage.right(),
            floor_y,
            Color::rgba(200, 220, 255, 0.18),
            1.2,
        );
        // Subtle perspective deck lines across glossy stage floor
        for g in 1..=3 {
            let u = (g as f32) / 4.0;
            let gy = floor_y + (stage.bottom() - floor_y) * (u * u);
            r.draw_line(
                stage.x,
                gy,
                stage.right(),
                gy,
                Color::rgba(190, 212, 255, 0.05),
                1.0,
            );
        }

        // 2. Overhead Aluminum Lighting Truss & Left/Right Vertical Truss Towers
        let truss_col = Color::rgba(155, 170, 198, 0.22);
        let truss_bar = Color::rgba(30, 36, 52, 0.72);
        let top_x0 = stage.x + side_pad;
        let top_x1 = stage.right() - side_pad;
        r.fill_rect(RectF::new(top_x0, truss_y, top_x1 - top_x0, truss_h), truss_bar);
        r.draw_line(top_x0, truss_y, top_x1, truss_y, truss_col, 1.4);
        r.draw_line(top_x0, truss_y + truss_h, top_x1, truss_y + truss_h, truss_col, 1.4);
        let bays = 20usize;
        let bay_w = (top_x1 - top_x0) / (bays as f32);
        for b in 0..bays {
            let bx0 = top_x0 + (b as f32) * bay_w;
            let bx1 = bx0 + bay_w;
            r.draw_line(bx0, truss_y, bx0, truss_y + truss_h, truss_col, 0.9);
            if b % 2 == 0 {
                r.draw_line(bx0, truss_y, bx1, truss_y + truss_h, truss_col, 0.85);
            } else {
                r.draw_line(bx0, truss_y + truss_h, bx1, truss_y, truss_col, 0.85);
            }
        }
        // Left & right side truss towers
        for &sx in &[side_pad, stage.w - side_pad - side_w] {
            let tx = stage.x + sx;
            let ty0 = truss_y + truss_h;
            let ty1 = floor_y;
            r.fill_rect(RectF::new(tx, ty0, side_w, ty1 - ty0), truss_bar);
            r.draw_line(tx, ty0, tx, ty1, truss_col, 1.2);
            r.draw_line(tx + side_w, ty0, tx + side_w, ty1, truss_col, 1.2);
            let vbays = 10usize;
            let vh = (ty1 - ty0) / (vbays as f32);
            for vb in 0..vbays {
                let y0 = ty0 + (vb as f32) * vh;
                let y1 = y0 + vh;
                if vb % 2 == 0 {
                    r.draw_line(tx, y0, tx + side_w, y1, truss_col, 0.8);
                } else {
                    r.draw_line(tx + side_w, y0, tx, y1, truss_col, 0.8);
                }
            }
        }

        // 3. Segmented LED Linear Light Bars (线条灯): 16 overhead + 4 left + 4 right = 24 LED tubes
        let led_count_top = 16usize;
        let led_span = (top_x1 - top_x0 - 24.0).max(80.0);
        let led_step = led_span / (led_count_top as f32);
        let led_y = truss_y + truss_h + 6.0;
        for k in 0..led_count_top {
            let dist_from_center = ((k as f32) - (led_count_top as f32 - 1.0) * 0.5).abs();
            let delay_tap = (dist_from_center * 5.0).round() as usize;
            let band = k % 4;
            let flux = self.audiolink_bus().band_delay(band, delay_tap);
            let edge = self.audiolink_bus().band_edge(band);
            let energy = (flux * 0.85 + edge * 0.45).clamp(0.0, 1.0);
            let col = theme_cols[band];
            let lx0 = top_x0 + 12.0 + (k as f32) * led_step + 4.0;
            let lx1 = lx0 + (led_step - 8.0).max(8.0);
            // Dark housing bar + luminous colored bloom + crisp white-hot core
            r.draw_line(lx0, led_y, lx1, led_y, Color::rgba(255, 255, 255, 0.08), 3.0);
            if energy > 0.02 {
                r.draw_line(lx0, led_y, lx1, led_y, col.with_alpha(0.18 + 0.36 * energy), 8.0);
                r.draw_line(lx0, led_y, lx1, led_y, col.with_alpha(0.35 + 0.60 * energy), 3.0);
                r.draw_line(
                    lx0 + 1.0,
                    led_y,
                    lx1 - 1.0,
                    led_y,
                    Color::rgba(255, 255, 255, (0.28 + 0.68 * energy).min(0.96)),
                    1.2,
                );
            }
        }
        // Vertical side truss LED tubes (4 per side, cascading from floor upward on derivative delay!)
        let side_led_span = (floor_y - (truss_y + truss_h) - 24.0).max(40.0);
        let side_led_step = side_led_span / 4.0;
        for side_idx in 0..2usize {
            let lx = if side_idx == 0 {
                stage.x + side_pad + side_w + 5.0
            } else {
                stage.right() - side_pad - side_w - 5.0
            };
            for k in 0..4usize {
                let band = (k + side_idx * 2) % 4;
                let flux = self.audiolink_bus().band_delay(band, (3 - k) * 7);
                let energy = flux.clamp(0.0, 1.0);
                let col = theme_cols[band];
                let ly0 = truss_y + truss_h + 12.0 + (k as f32) * side_led_step + 5.0;
                let ly1 = ly0 + (side_led_step - 10.0).max(12.0);
                r.draw_line(lx, ly0, lx, ly1, Color::rgba(255, 255, 255, 0.07), 2.8);
                if energy > 0.02 {
                    r.draw_line(lx, ly0, lx, ly1, col.with_alpha(0.16 + 0.34 * energy), 7.5);
                    r.draw_line(lx, ly0, lx, ly1, col.with_alpha(0.35 + 0.60 * energy), 2.8);
                    r.draw_line(
                        lx,
                        ly0 + 1.0,
                        lx,
                        ly1 - 1.0,
                        Color::rgba(255, 255, 255, (0.25 + 0.70 * energy).min(0.95)),
                        1.1,
                    );
                }
            }
        }

        // 4. Eight Volumetric Moving-Head Searchlights (探照灯: 6 overhead + 2 floor uplights)
        let mut beam_floor_x = [0.0f32; 6];
        for k in 0..6usize {
            let kf = k as f32;
            let band = match k {
                2 | 3 => 0,     // Inner pair: Bass
                1 | 4 => 1,     // Mid pair: LowMid
                _ => 2 + (k / 5), // Outer criss-cross: HighMid / Treble
            };
            let delay_tap = (k % 3) * 4;
            let flux = self.audiolink_bus().band_delay(band, delay_tap);
            let edge = self.audiolink_bus().band_edge(band);
            let energy = (flux * 0.78 + edge * 0.55).clamp(0.0, 1.0);
            let col = theme_cols[band];

            let anchor_x = top_x0 + (top_x1 - top_x0) * (0.10 + kf * 0.16);
            let anchor_y = truss_y + truss_h + 4.0;
            let pan_phase = if self.last_reduce_motion {
                0.0
            } else {
                chrono[band] * (0.48 + (k % 3) as f32 * 0.14) + kf * 1.18
            };
            let sweep_amp = stage.w * (0.12 + 0.05 * ((k % 2) as f32));
            let target_x = (anchor_x + pan_phase.sin() * sweep_amp)
                .clamp(stage.x + 28.0, stage.right() - 28.0);
            beam_floor_x[k] = target_x;

            let spread_outer = (stage.w * (0.044 + 0.048 * energy)).clamp(26.0, 128.0);
            let spread_inner = spread_outer * 0.36;
            let hit_y = floor_y + stage.h * 0.055;

            let outer_cone = [
                (anchor_x - 6.0, anchor_y),
                (anchor_x + 6.0, anchor_y),
                (target_x + spread_outer, hit_y),
                (target_x - spread_outer, hit_y),
            ];
            r.fill_polygon(&outer_cone, col.with_alpha(0.032 + 0.105 * energy));

            let inner_shaft = [
                (anchor_x - 2.6, anchor_y),
                (anchor_x + 2.6, anchor_y),
                (target_x + spread_inner, hit_y - 6.0),
                (target_x - spread_inner, hit_y - 6.0),
            ];
            r.fill_polygon(
                &inner_shaft,
                col.lerp(Color::rgb(255, 255, 255), 0.34)
                    .with_alpha(0.055 + 0.18 * energy),
            );

            // Moving-head fixture lens flare + crisp lamp core
            r.fill_radial_glow(
                anchor_x,
                anchor_y,
                16.0 + 22.0 * energy,
                12.0 + 14.0 * energy,
                col.lerp(Color::rgb(255, 255, 255), 0.62)
                    .with_alpha(0.28 + 0.56 * energy),
                Color::rgba(0, 0, 0, 0.0),
            );
            r.fill_circle(
                anchor_x,
                anchor_y,
                2.8 + 1.6 * energy,
                Color::rgba(255, 255, 255, 0.52 + 0.44 * energy),
            );

            // Floor spotlight ellipse & glossy reflection streak
            r.fill_radial_glow(
                target_x,
                floor_y + 8.0,
                spread_outer * 0.92,
                14.0 + 14.0 * energy,
                col.with_alpha(0.10 + 0.24 * energy),
                Color::rgba(0, 0, 0, 0.0),
            );
            r.fill_radial_glow(
                target_x,
                floor_y + (stage.bottom() - floor_y) * 0.45,
                spread_inner * 0.95,
                (stage.bottom() - floor_y) * 0.42,
                col.with_alpha(0.04 + 0.10 * energy),
                Color::rgba(0, 0, 0, 0.0),
            );
        }

        // 2 diagonal floor uplight searchlights aiming upward from stage edges
        for u_idx in 0..2usize {
            let band = if u_idx == 0 { 2 } else { 3 };
            let energy = (self.audiolink_bus().band_delay(band, 2) * 0.8
                + self.audiolink_bus().band_edge(band) * 0.5)
                .clamp(0.0, 1.0);
            let col = theme_cols[band];
            let fx = stage.x + stage.w * if u_idx == 0 { 0.12 } else { 0.88 };
            let dir = if u_idx == 0 { 1.0f32 } else { -1.0f32 };
            let sway = if self.last_reduce_motion {
                0.0
            } else {
                (chrono[band] * 0.55 + u_idx as f32 * 2.1).sin() * stage.w * 0.14
            };
            let top_tx = (fx + dir * stage.w * 0.26 + sway).clamp(stage.x + 20.0, stage.right() - 20.0);
            let spread = (stage.w * (0.04 + 0.04 * energy)).clamp(24.0, 96.0);
            let cone = [
                (fx - 5.0, floor_y),
                (fx + 5.0, floor_y),
                (top_tx + spread, truss_y),
                (top_tx - spread, truss_y),
            ];
            r.fill_polygon(&cone, col.with_alpha(0.028 + 0.095 * energy));
            r.fill_radial_glow(
                fx,
                floor_y,
                16.0 + 18.0 * energy,
                10.0 + 8.0 * energy,
                col.lerp(Color::rgb(255, 255, 255), 0.55)
                    .with_alpha(0.24 + 0.52 * energy),
                Color::rgba(0, 0, 0, 0.0),
            );
        }

        // 5. Six restrained floating Folia cubes catching the searchlight color washes
        const CUBE_VERTS: [[f32; 3]; 8] = [
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
        ];
        const CUBE_EDGES: [(usize, usize); 12] = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        for cube in &self.lumiere_cubes {
            let energy = self.audiolink_bus().band_delay(cube.zone % 4, 4);
            let bob = if self.last_reduce_motion {
                0.0
            } else {
                (self.ambient_phase * 0.75 + cube.bob_phase).sin() * 7.0 * cube.depth
            };
            let ccx = stage.x + cube.nx * stage.w;
            let ccy = stage.y + cube.ny * stage.h + bob;
            let scale = cube.size * (0.88 + 0.22 * energy) * (stage.h / 580.0).clamp(0.68, 1.4);
            let (sx, cx_r) = cube.rx.sin_cos();
            let (sy, cy_r) = cube.ry.sin_cos();
            let (sz, cz_r) = cube.rz.sin_cos();
            let mut proj_v = [(0.0f32, 0.0f32, 0.0f32); 8];
            let mut front_idx = 0usize;
            for (vi, &p) in CUBE_VERTS.iter().enumerate() {
                let y1 = p[1] * cx_r - p[2] * sx;
                let z1 = p[1] * sx + p[2] * cx_r;
                let x2 = p[0] * cy_r + z1 * sy;
                let z2 = -p[0] * sy + z1 * cy_r;
                let x3 = x2 * cz_r - y1 * sz;
                let y3 = x2 * sz + y1 * cz_r;
                let persp = 3.2 / (3.8 - z2 * 0.55);
                proj_v[vi] = (ccx + x3 * scale * persp, ccy + y3 * scale * persp, z2);
                if proj_v[vi].2 > proj_v[front_idx].2 {
                    front_idx = vi;
                }
            }
            let cube_col = theme_cols[cube.zone % 4].lerp(Color::rgb(236, 244, 255), 0.62);
            r.fill_radial_glow(
                proj_v[front_idx].0,
                proj_v[front_idx].1,
                scale * 0.85,
                scale * 0.85,
                cube_col.with_alpha((0.18 + 0.26 * energy) * cube.depth),
                Color::rgba(0, 0, 0, 0.0),
            );
            let edge_col = cube_col.with_alpha((0.14 + 0.22 * energy) * cube.depth);
            for &(a, b) in &CUBE_EDGES {
                r.draw_line(proj_v[a].0, proj_v[a].1, proj_v[b].0, proj_v[b].1, edge_col, 0.95);
            }
            for &(vx, vy, vz) in &proj_v {
                let da = ((vz + 1.5) / 3.0).clamp(0.25, 1.0);
                r.fill_circle(
                    vx,
                    vy,
                    1.3,
                    Color::rgba(245, 250, 255, (da * (0.42 + 0.45 * energy) * cube.depth).min(0.92)),
                );
            }
        }

        // 6. Four Floor Pyro Nozzles & Stage Spark Fountain Jets (粒子效果喷射)
        const NOZZLE_X: [f32; 4] = [0.18, 0.38, 0.62, 0.82];
        let spark_flare = self
            .audiolink_bus()
            .band_edge(0)
            .max(self.audiolink_bus().band_edge(3));
        for &nx in &NOZZLE_X {
            let px = stage.x + nx * stage.w;
            r.fill_rounded_rect(
                RectF::new(px - 10.0, floor_y - 3.0, 20.0, 6.0),
                2.5,
                Color::rgba(56, 64, 86, 0.92),
            );
            if spark_flare > 0.22 {
                r.fill_radial_glow(
                    px,
                    floor_y - 4.0,
                    24.0 + 26.0 * spark_flare,
                    14.0 + 16.0 * spark_flare,
                    Color::rgba(255, 224, 152, 0.24 + 0.40 * spark_flare),
                    Color::rgba(0, 0, 0, 0.0),
                );
            }
        }

        for sp in &self.stage_sparks {
            if !sp.active {
                continue;
            }
            let t = (sp.age / sp.life.max(0.05)).clamp(0.0, 1.0);
            let fade = (1.0 - t).powf(1.45);
            let px = stage.x + sp.nx * stage.w;
            let py = stage.y + sp.ny * stage.h;
            let streak_scale = 0.028;
            let tail_x = px - sp.vx * stage.w * streak_scale;
            let tail_y = py - sp.vy * stage.h * streak_scale;
            let base_col = if sp.color_idx < 4 {
                theme_cols[sp.color_idx as usize]
            } else {
                Color::rgb(255, 206, 118)
            };
            let spark_col = Color::rgb(255, 250, 232).lerp(base_col, (t * 1.25).min(1.0));
            r.draw_line(
                tail_x,
                tail_y,
                px,
                py,
                spark_col.with_alpha((0.88 * fade).clamp(0.0, 0.94)),
                (sp.size * (1.15 - 0.45 * t)).max(0.9),
            );
            r.fill_circle(
                px,
                py,
                (sp.size * 0.72).max(0.85),
                Color::rgba(255, 252, 240, (0.95 * fade).clamp(0.0, 0.96)),
            );
            // Subtle glossy stage floor reflection when sparks arc above floor
            if py < floor_y {
                let refl_y = floor_y + (floor_y - py) * 0.34;
                if refl_y < stage.bottom() {
                    r.fill_circle(
                        px,
                        refl_y,
                        (sp.size * 0.65).max(0.8),
                        spark_col.with_alpha((0.20 * fade).clamp(0.0, 0.25)),
                    );
                }
            }
        }

        // 7. Subtle drifting haze motes catching the searchlights
        for mote in &self.lumiere_motes {
            let mx = stage.x + mote.nx * stage.w;
            let my = stage.y + mote.ny * stage.h;
            let mut beam_boost = 0.0f32;
            for (k, &fx) in beam_floor_x.iter().enumerate() {
                let d = ((mx - fx).abs() / (stage.w * 0.11)).clamp(0.0, 1.0);
                beam_boost = beam_boost.max((1.0 - d) * (0.35 + 0.65 * self.audiolink_bus().band_delay(k % 4, 2)));
            }
            let alpha = (0.10 + beam_boost * 0.52).clamp(0.08, 0.70);
            r.fill_circle(mx, my, mote.size, Color::rgba(236, 244, 255, alpha));
        }

        r.pop_clip();
    }

    /// AudioLink Demo 9 (`时计星轨`): Horological 12-gear orbital timepiece driven by `AudioLinkBus`
    /// derivative flux with realistic mechanical emergence, radial slide-in engagement, angular
    /// acceleration, and weighted flywheel rotational inertia.
    fn draw_audiolink_clockwork_orbit(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        _snap: &LiveVisualizerSnapshot,
        _track: &VizTrackMeta,
        artwork_key: Option<&str>,
    ) {
        r.fill_linear_gradient_rect(
            stage,
            0.0,
            stage.x,
            stage.y,
            stage.right(),
            stage.bottom(),
            Color::rgb(8, 11, 20),
            Color::rgb(17, 24, 42),
        );
        r.push_clip(stage);

        self.ensure_pendolo_stars();
        let theme_raw = self.audiolink_bus().theme_colors();
        let theme_cols = [
            Color { r: theme_raw[0][0], g: theme_raw[0][1], b: theme_raw[0][2], a: 1.0 },
            Color { r: theme_raw[1][0], g: theme_raw[1][1], b: theme_raw[1][2], a: 1.0 },
            Color { r: theme_raw[2][0], g: theme_raw[2][1], b: theme_raw[2][2], a: 1.0 },
            Color { r: theme_raw[3][0], g: theme_raw[3][1], b: theme_raw[3][2], a: 1.0 },
        ];
        let accent = artwork_key
            .filter(|k| !k.is_empty())
            .and_then(|k| r.get_artwork_palette(k))
            .map(|p| p[0])
            .unwrap_or(theme_cols[0]);
        let silver = Color::rgb(206, 222, 244);
        let brass = Color::rgb(230, 198, 138);

        let cx = stage.center_x();
        let cy = stage.center_y();
        let dial_r = (stage.w.min(stage.h) * 0.36).clamp(96.0, 268.0);
        let bass_flux = self.audiolink_bus().band_delay(0, 0);

        // Celestial AudioLink bloom behind horology dial
        r.fill_radial_glow(
            cx,
            cy,
            dial_r * 1.95,
            dial_r * 1.95,
            accent.with_alpha(0.11 + bass_flux * 0.18),
            Color::rgba(8, 11, 20, 0.0),
        );

        // 64 subtle twinkling astronomical stars
        for &(nx, ny, sz, ph) in &self.pendolo_stars {
            let sx = stage.x + nx * stage.w;
            let sy = stage.y + ny * stage.h;
            let tw = if self.last_reduce_motion {
                0.55
            } else {
                0.28 + 0.72 * (0.5 + 0.5 * (self.ambient_phase * 1.35 + ph).sin())
            };
            r.fill_circle(sx, sy, sz, Color::rgba(232, 240, 255, tw * 0.62));
        }

        // Expanding radial bass-edge pulse wave
        let wave_px = self.pendolo_wave_r * dial_r * 1.45;
        if self.pendolo_wave_alpha > 0.01 {
            r.stroke_circle(
                cx,
                cy,
                wave_px,
                silver.lerp(accent, 0.50).with_alpha(self.pendolo_wave_alpha * 0.45),
                1.6,
            );
        }

        // Precision oscillating escapement pendulum arm behind the dial
        let pend_ang = if self.last_reduce_motion {
            0.0
        } else {
            self.pendolo_swing_phase.sin() * (0.20 + 0.14 * bass_flux)
        };
        let pend_len = dial_r * 1.24;
        let bob_x = cx + pend_len * pend_ang.sin();
        let bob_y = cy + pend_len * pend_ang.cos();
        r.draw_line(cx, cy, bob_x, bob_y, silver.with_alpha(0.24), 1.4);
        r.fill_circle(bob_x, bob_y, (dial_r * 0.048).clamp(5.0, 12.0), brass.with_alpha(0.55));
        r.stroke_circle(
            bob_x,
            bob_y,
            (dial_r * 0.048).clamp(5.0, 12.0),
            Color::rgba(255, 245, 224, 0.65),
            1.1,
        );

        // Outer 60-tick chronometer orbital dial ring
        let outer_r = dial_r * 1.12;
        r.stroke_circle(cx, cy, outer_r, silver.with_alpha(0.22), 1.0);
        r.stroke_circle(cx, cy, outer_r + 12.0, silver.with_alpha(0.10), 1.0);
        let wave_hit = if self.pendolo_wave_alpha > 0.02 {
            (1.0 - ((wave_px - outer_r).abs() / (dial_r * 0.18)).clamp(0.0, 1.0))
                * self.pendolo_wave_alpha
        } else {
            0.0
        };
        for i in 0..60 {
            let ang = -PI * 0.5 + (i as f32 / 60.0) * TAU;
            let (sa, ca) = ang.sin_cos();
            let is_cardinal = i % 15 == 0;
            let is_major = i % 5 == 0;
            let tick_len = if is_cardinal {
                12.0
            } else if is_major {
                8.0
            } else {
                4.2
            };
            let base_a = if is_cardinal {
                0.62
            } else if is_major {
                0.40
            } else {
                0.20
            };
            let col = silver
                .lerp(Color::rgb(255, 255, 255), wave_hit * 0.7)
                .with_alpha((base_a + wave_hit * 0.40).clamp(0.0, 1.0));
            r.draw_line(
                cx + (outer_r - tick_len) * ca,
                cy + (outer_r - tick_len) * sa,
                cx + outer_r * ca,
                cy + outer_r * sa,
                col,
                if is_cardinal { 1.6 } else { 1.0 },
            );
        }

        // Radial mechanical engagement guide rails for outer planetary/satellite/treble gears
        for gear in &self.clockwork_gears {
            if gear.tier == 0 {
                continue;
            }
            let (sa, ca) = gear.orbit_angle.sin_cos();
            let r_in = dial_r * (gear.orbit_dist - 0.08).max(0.28);
            let r_out = dial_r * (gear.orbit_dist + 0.18);
            let rail_a = 0.06 + 0.16 * gear.visibility;
            r.draw_line(
                cx + r_in * ca,
                cy + r_in * sa,
                cx + r_out * ca,
                cy + r_out * sa,
                silver.with_alpha(rail_a),
                0.9,
            );
        }

        // Draw all 12 tiered AudioLink-driven ClockworkGears (center -> outer planetary/micro tiers)
        let gears_copy = self.clockwork_gears;
        for gear in &gears_copy {
            let speed_norm = ((gear.omega - gear.base_idle_omega)
                / (gear.max_omega - gear.base_idle_omega).max(0.1))
            .clamp(0.0, 1.0);
            let radial_dist = if gear.tier == 0 {
                0.0
            } else {
                dial_r * (gear.orbit_dist + (1.0 - gear.engage_offset) * 0.14)
            };
            let gx = cx + radial_dist * gear.orbit_angle.cos();
            let gy = cy + radial_dist * gear.orbit_angle.sin();
            let pr = dial_r * gear.radius_frac;

            let tier_tint = match gear.tier {
                0 => silver.lerp(brass, 0.28 + 0.35 * speed_norm),
                1 => brass.lerp(theme_cols[1], 0.30 * gear.engage_offset),
                2 => silver.lerp(theme_cols[2], 0.36 * gear.engage_offset),
                _ => silver.lerp(theme_cols[3], 0.48 * gear.engage_offset),
            };
            let vis = gear.visibility.clamp(0.08, 1.0);
            let alpha = if gear.tier == 0 {
                0.42 + 0.36 * speed_norm
            } else {
                0.10 + 0.68 * vis * (0.65 + 0.35 * speed_norm)
            };
            let stroke_w = match gear.tier {
                0 => 1.5,
                1 => 1.25,
                2 => 1.1,
                _ => 0.95,
            };
            draw_clockwork_gear(
                r,
                &mut self.scratch_pts_a,
                gx,
                gy,
                pr,
                gear.teeth,
                gear.angle,
                gear.spokes,
                tier_tint.with_alpha(alpha.clamp(0.08, 0.92)),
                stroke_w,
            );

            // Luminous axle ruby/accent jewel blooming as the gear engages & accelerates
            if gear.tier > 0 && vis > 0.25 {
                let jewel_col = theme_cols[gear.band].lerp(Color::rgb(255, 255, 255), 0.35);
                r.fill_radial_glow(
                    gx,
                    gy,
                    pr * (0.28 + 0.24 * speed_norm),
                    pr * (0.28 + 0.24 * speed_norm),
                    jewel_col.with_alpha(0.18 * vis * (0.4 + 0.6 * speed_norm)),
                    Color::rgba(0, 0, 0, 0.0),
                );
            }
        }

        // Delicate concentric AudioLink 4-band derivative flux telemetry arcs
        let main_ang = self.clockwork_gears[0].angle;
        for b in 0..4usize {
            let ar = dial_r * (0.48 + (b as f32) * 0.055);
            let flux = self.audiolink_bus().band_delay(b, b * 3);
            let col = theme_cols[b].with_alpha(0.32 + 0.56 * flux);
            let sweep = (0.28 + flux * 1.65) * PI;
            let start = main_ang * (1.25 - (b as f32) * 0.38) + (b as f32) * 1.55;
            self.scratch_pts_a.clear();
            for s in 0..=36 {
                let a = start + (s as f32 / 36.0) * sweep;
                self.scratch_pts_a.push((cx + ar * a.cos(), cy + ar * a.sin()));
            }
            r.draw_polyline(&self.scratch_pts_a, col, (2.1 - (b as f32) * 0.28).max(1.1), false);
        }

        // Center inner sun pinion + circular cover art / brushed astrolabe core
        let core_r = dial_r * 0.31;
        draw_clockwork_gear(
            r,
            &mut self.scratch_pts_a,
            cx,
            cy,
            core_r * 1.14,
            16,
            -main_ang * 1.75,
            0,
            silver.with_alpha(0.56),
            1.3,
        );
        let core_rect = RectF::new(cx - core_r, cy - core_r, core_r * 2.0, core_r * 2.0);
        let drew_art = artwork_key
            .filter(|k| !k.is_empty())
            .map(|k| r.draw_rounded_artwork(k, true, core_rect, core_r, 0.94))
            .unwrap_or(false);
        if !drew_art {
            r.fill_radial_glow(
                cx,
                cy,
                core_r,
                core_r,
                Color::rgb(28, 38, 62),
                Color::rgb(12, 16, 28),
            );
            r.stroke_circle(cx, cy, core_r * 0.65, silver.with_alpha(0.28), 1.0);
            r.draw_line(
                cx - core_r * 0.72,
                cy,
                cx + core_r * 0.72,
                cy,
                silver.with_alpha(0.20),
                1.0,
            );
            r.draw_line(
                cx,
                cy - core_r * 0.72,
                cx,
                cy + core_r * 0.72,
                silver.with_alpha(0.20),
                1.0,
            );
            r.fill_circle(cx, cy, 4.0, brass.with_alpha(0.86));
        }
        r.stroke_circle(cx, cy, core_r, silver.with_alpha(0.68), 1.5);

        r.pop_clip();
    }

    // ========================================================================
    // AudioLink Demo 10: Reactor Core (3D Matrix Core + RBMK-1000 Control Rods)
    // ========================================================================
    fn draw_reactor_core_style(
        &mut self,
        r: &mut D2DRenderer,
        stage: RectF,
        snap: &LiveVisualizerSnapshot,
        _artwork_key: Option<&str>,
    ) {
        if self.reactor_sub_style == 0 {
            self.draw_reactor_matrix_core_style(r, stage, snap);
        } else {
            self.draw_chernobyl_rods_style(r, stage, snap);
        }
    }

    fn draw_reactor_matrix_core_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        _snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_linear_gradient_rect(
            body,
            0.0,
            body.x,
            body.y,
            body.x,
            body.bottom(),
            Color::rgb(35, 39, 61),
            Color::rgb(13, 11, 23),
        );
        r.push_clip(body);

        let cx = body.center_x() - body.w * 0.02;
        let cy = body.y + body.h * 0.63;
        let span_w = (body.w * 0.90).clamp(340.0, 1280.0);
        let base_tile_w = (span_w / 34.2).clamp(8.6, 31.0);
        let base_tile_h = base_tile_w * 0.47;

        self.ensure_matrix_pillars();
        let mean_z = self.matrix_pillars.iter().map(|p| p.z).sum::<f32>()
            / (self.matrix_pillars.len().max(1) as f32);
        let ambient_core_pulse = if !self.last_reduce_motion {
            0.09 * (0.5 + 0.5 * (self.ambient_phase * 0.82).sin()) * self.ambient_blend
        } else {
            0.0
        };
        let core_glow_energy =
            ((mean_z / 11.5) + self.inertia_bass * 0.52 + ambient_core_pulse).clamp(0.16, 1.0);

        r.fill_radial_glow(
            cx,
            cy - base_tile_h * 1.6,
            span_w * 0.46,
            span_w * 0.23,
            Color::rgba(154, 56, 244, 0.30 * core_glow_energy),
            Color::rgba(18, 12, 30, 0.0),
        );

        let mut drawn_cuboids = 0usize;
        for p in &self.matrix_pillars {
            if (p.gx & 1) != 0 || (p.gy & 1) != 0 {
                continue;
            }
            let d = p.dist_norm;
            if d > 1.12 && p.z < 0.8 {
                continue;
            }
            let fx = p.gx as f32;
            let fy = p.gy as f32;
            let depth_row = (fx + fy) / 36.0;
            let persp = 1.0 + depth_row * 0.17;

            let step_x = base_tile_w * 0.50 * persp;
            let step_y = base_tile_h * 0.50 * (0.94 + depth_row * 0.11);
            let iso_x = cx + (fx - fy) * step_x;
            let iso_y_base = cy + (fx + fy) * step_y;

            if iso_x < body.x - 48.0
                || iso_x > body.right() + 48.0
                || iso_y_base > body.bottom() + 48.0
                || iso_y_base < body.y - 28.0
            {
                continue;
            }

            let rest_dome = (-2.9 * d * d).exp() * (2.6 + p.seed * 2.4);
            let ambient_lift = if !self.last_reduce_motion {
                let dome = (-1.95 * d * d).exp();
                let wave =
                    (d * 5.2 - self.ambient_phase * 1.15 + p.angle + p.seed * 3.1).sin() * 0.5
                        + 0.5;
                let tail = self.inertia_bass * 11.0 * dome * (0.65 + 0.35 * wave);
                let breath = self.ambient_blend * dome * (1.2 + 2.9 * wave);
                tail + breath
            } else {
                0.0
            };
            let h = (p.z * persp + rest_dome + ambient_lift).clamp(0.5, 92.0);
            let h_norm = (h / 54.0).clamp(0.0, 1.0);
            let core_prox = (1.0 - (d / 0.88).clamp(0.0, 1.0)).powf(1.55);

            let heat =
                (h_norm * 0.66 + core_prox * (0.26 + core_glow_energy * 0.30)).clamp(0.0, 1.0);
            let top_col = matrix_core_heat_color(heat);
            let left_col = Color {
                r: (top_col.r * 0.88 + 0.04 * heat).min(1.0),
                g: (top_col.g * 0.84 + 0.02 * heat).min(1.0),
                b: (top_col.b * 0.90).min(1.0),
                a: 1.0,
            };
            let right_col = Color {
                r: top_col.r * 0.56,
                g: top_col.g * 0.50,
                b: (top_col.b * 0.66 + 0.03).min(1.0),
                a: 1.0,
            };
            let bevel_col = if heat > 0.10 {
                top_col
                    .lerp(Color::rgb(255, 245, 252), 0.36)
                    .with_alpha((0.20 + heat * 0.54).min(0.84))
            } else {
                Color::rgba(92, 64, 148, 0.18)
            };

            let half_tw = step_x * 1.76;
            let half_th = step_y * 1.76;
            r.draw_iso_matrix_cuboid(
                iso_x,
                iso_y_base,
                h,
                half_tw,
                half_th,
                left_col,
                right_col,
                top_col,
                bevel_col,
            );
            drawn_cuboids += 1;
        }
        self.last_matrix_drawn_count = drawn_cuboids;

        r.fill_radial_glow(
            cx,
            cy - 18.0 - mean_z * 0.7,
            span_w * 0.22,
            span_w * 0.12,
            Color::rgba(255, 195, 148, 0.16 * core_glow_energy),
            Color::rgba(218, 78, 240, 0.0),
        );

        r.pop_clip();
    }

    // ========================================================================
    // Style 4B: Chernobyl RBMK-1000 Biological Shield Control Rods
    // ========================================================================
    fn draw_chernobyl_rods_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        _snap: &LiveVisualizerSnapshot,
    ) {
        r.fill_rect(body, Color::rgb(7, 10, 16));
        r.push_clip(body);

        let cx = body.center_x();
        let cy = body.center_y() + body.h * 0.04;

        self.ensure_reactor_rods();
        let total_lift: f32 =
            self.rods.iter().map(|rd| rd.z).sum::<f32>() / (self.rods.len().max(1) as f32);
        let idle_cherenkov = if !self.last_reduce_motion {
            0.05 + 0.065 * (0.5 + 0.5 * (self.ambient_phase * 0.88).sin()) * self.ambient_blend
        } else {
            0.05
        };
        let cherenkov_intensity = if total_lift > 0.05 || self.inertia_bass > 0.01 {
            (total_lift / 22.0 + self.inertia_bass * 0.35).clamp(idle_cherenkov, 1.0)
        } else {
            idle_cherenkov
        };
        let core_rx = (body.w.min(body.h * 1.65) * 0.42).clamp(150.0, 380.0);
        let core_ry = core_rx * 0.53;

        r.fill_radial_glow(
            cx,
            cy,
            core_rx * 1.18,
            core_ry * 1.25,
            Color::rgba(0, 174, 255, 0.24 * cherenkov_intensity),
            Color::rgba(0, 60, 140, 0.0),
        );

        let ring_key = (cx.to_bits(), cy.to_bits(), core_rx.to_bits(), core_ry.to_bits());
        if self.elena_ring_cache.0 != ring_key.0
            || self.elena_ring_cache.1 != ring_key.1
            || self.elena_ring_cache.2 != ring_key.2
            || self.elena_ring_cache.3 != ring_key.3
            || self.elena_ring_cache.4.is_empty()
        {
            self.elena_ring_cache.4.clear();
            self.elena_ring_cache.4.reserve(49);
            for i in 0..=48 {
                let a = (i as f32 / 48.0) * TAU;
                self.elena_ring_cache
                    .4
                    .push((cx + core_rx * 1.06 * a.cos(), cy + core_ry * 1.06 * a.sin()));
            }
            self.elena_ring_cache.0 = ring_key.0;
            self.elena_ring_cache.1 = ring_key.1;
            self.elena_ring_cache.2 = ring_key.2;
            self.elena_ring_cache.3 = ring_key.3;
        }
        r.draw_polyline(
            &self.elena_ring_cache.4,
            Color::rgba(80, 110, 145, 0.35),
            2.0,
            true,
        );

        let tile_w = (core_rx / 9.2).clamp(16.0, 38.0);
        let tile_h = tile_w * 0.52;
        let half_tw = tile_w * 0.46;
        let half_th = tile_h * 0.46;

        for rod in &self.rods {
            let fx = rod.gx as f32;
            let fy = rod.gy as f32;
            let iso_x = cx + (fx - fy) * (tile_w * 0.52);
            let iso_y_base = cy + (fx + fy) * (tile_h * 0.52);
            if iso_x < body.x - 42.0
                || iso_x > body.right() + 42.0
                || iso_y_base > body.bottom() + 42.0
                || iso_y_base < body.y - 42.0
            {
                continue;
            }
            let lift = rod.z;
            let wall_h = (lift + 5.5).min(52.0);
            let glow_a = if lift > 1.2 {
                ((lift / 28.0).clamp(0.08, 0.92)) * 0.85
            } else {
                0.0
            };

            let blue_tint = (lift / 34.0).clamp(0.0, 0.72);
            let left_col =
                Color::rgb(34, 39, 48).lerp(Color::rgb(18, 128, 215), blue_tint * 0.75);
            let right_col =
                Color::rgb(24, 28, 36).lerp(Color::rgb(10, 96, 185), blue_tint * 0.65);

            let cap_base = match rod.rod_kind {
                1 => Color::rgb(176, 56, 58),
                2 => Color::rgb(182, 148, 48),
                3 => Color::rgb(46, 118, 196),
                _ => Color::rgb(64, 71, 82),
            };
            let cap_lit = cap_base.lerp(Color::rgb(175, 235, 255), blue_tint * 0.35);
            let rim_col = Color::rgba(205, 230, 255, 0.18 + blue_tint * 0.35);

            r.draw_iso_reactor_rod(
                iso_x,
                iso_y_base,
                lift,
                half_tw,
                half_th,
                wall_h,
                glow_a,
                left_col,
                right_col,
                cap_lit,
                rim_col,
            );
        }

        r.pop_clip();
    }

    // ========================================================================
    // AudioLink Demo 12: Authentic Windows XP WMP 9/10 "Alchemy" (XP 炼金)
    // ========================================================================
    fn draw_wmp_alchemy_style(&mut self, r: &mut D2DRenderer, stage: RectF) {
        r.fill_rect(stage, Color::rgb(0, 0, 0));
        let (w, h, buf) = self.ensure_wmp_alchemy_mut().surface_bgra();
        r.draw_bgra_surface(SLOT_WMP_ALCHEMY, w, h, buf, stage, 0.0, true, 1.0);
    }

    // ========================================================================
    // AudioLink Demo 11: Cloudy Living Backdrop (丝绸波纹 — Full-Bleed D3D11 HLSL Silk / Pool / Latent)
    // ========================================================================
    fn draw_cloudy_backdrop_style(
        &mut self,
        r: &mut D2DRenderer,
        body: RectF,
        artwork_key: Option<&str>,
        hovered_pt: (f32, f32),
    ) {
        // Feed pointer hover motion smoothly into Silk shader stir field
        if body.contains(hovered_pt.0, hovered_pt.1) && !self.last_reduce_motion && body.h > 1.0 {
            let nx = (hovered_pt.0 - body.center_x()) / body.h;
            let ny = (body.center_y() - hovered_pt.1) / body.h;
            let dx = nx - self.last_hover_norm.0;
            let dy = ny - self.last_hover_norm.1;
            let speed = dx.hypot(dy);
            if speed > 0.0005 && speed < 0.8 {
                self.silk_pointer[0] = nx;
                self.silk_pointer[1] = ny;
                self.silk_pointer[2] = (self.silk_pointer[2] + speed * 5.2).clamp(0.0, 1.15);
                self.silk_pull[0] = (self.silk_pull[0] * 0.55 + dx * 6.0).clamp(-1.4, 1.4);
                self.silk_pull[1] = (self.silk_pull[1] * 0.55 + dy * 6.0).clamp(-1.4, 1.4);
            }
            self.last_hover_norm = (nx, ny);
        }

        let accent = artwork_key
            .filter(|k| !k.is_empty())
            .and_then(|k| r.get_artwork_palette(k))
            .map(|p| p[0])
            .unwrap_or(Theme::accent());

        let al_bands = self.audiolink_bus().current_bands();
        let al_mid = (al_bands[1] * 0.55 + al_bands[2] * 0.45).clamp(0.0, 1.0);
        let bass = (self.inertia_bass * 0.42 + al_bands[0] * 0.68).clamp(0.0, 1.0);
        let mid = (self.inertia_mid * 0.42 + al_mid * 0.68).clamp(0.0, 1.0);
        let high = (self.inertia_high * 0.42 + al_bands[3] * 0.68).clamp(0.0, 1.0);
        let beat_pulse = (self.inertia_beat_pulse * 0.40
            + al_bands[0].max(al_bands[1]).max(al_bands[3]) * 0.72)
            .clamp(0.0, 1.0);

        let params = VizBackdropParams {
            preset: self.cloudy_preset,
            time_sec: if self.last_reduce_motion {
                0.0
            } else {
                self.time_sec
            },
            mesh_time_sec: if self.last_reduce_motion {
                0.0
            } else {
                self.cloudy_mesh_time
            },
            bass,
            mid,
            high,
            beat_pulse,
            dpi_scale: r.dpi_scale.max(1.0),
            pointer: self.silk_pointer,
            pointer_pull: self.silk_pull,
            palette: palette_from_accent(accent, self.cloudy_preset),
            drops: self.pool_drops,
            leaves: self.pool_leaves,
        };

        let shader_key = match self.cloudy_preset {
            CloudyBackdropPreset::Silk => 50u8,
            CloudyBackdropPreset::Pool => 51u8,
            CloudyBackdropPreset::Latent => 52u8,
        };
        let reveal_a = self.current_shader_reveal_alpha(shader_key);
        r.fill_linear_gradient_rect(
            body,
            0.0,
            body.x,
            body.y,
            body.right(),
            body.bottom(),
            Color::rgb(16, 18, 30),
            accent.lerp(Color::rgb(10, 12, 20), 0.72),
        );
        let outcome = r.draw_cloudy_backdrop_nonblocking(body, 0.0, &params, reveal_a);
        self.record_shader_outcome(shader_key, outcome);
        if outcome != GpuShaderDrawOutcome::Ready {
            r.fill_radial_glow(
                body.center_x(),
                body.center_y(),
                body.w * 0.45,
                body.h * 0.45,
                accent.with_alpha(0.24 + bass * 0.16),
                Color::rgba(0, 0, 0, 0.0),
            );
            if outcome == GpuShaderDrawOutcome::Compiling {
                self.draw_shader_loading_pill(r, body, accent, false);
            }
        }
    }
}

/// Draws a precision involute-style toothed horology gear using closed Direct2D polylines,
/// radial spokes, inner hub ring, and axle jewel.
#[allow(clippy::too_many_arguments)]
fn draw_clockwork_gear(
    r: &mut D2DRenderer,
    pts: &mut Vec<(f32, f32)>,
    cx: f32,
    cy: f32,
    pitch_r: f32,
    teeth: usize,
    angle: f32,
    spokes: usize,
    color: Color,
    stroke_w: f32,
) {
    let n = teeth.max(8);
    let tooth_h = (pitch_r * 0.095).clamp(3.2, 11.0);
    let r_root = pitch_r - tooth_h * 0.45;
    let r_tip = pitch_r + tooth_h * 0.55;
    let step = TAU / (n as f32);

    pts.clear();
    pts.reserve(n * 4);
    for i in 0..n {
        let a0 = angle + (i as f32) * step;
        let a1 = a0 + step * 0.18;
        let a2 = a0 + step * 0.48;
        let a3 = a0 + step * 0.66;
        pts.push((cx + r_root * a0.cos(), cy + r_root * a0.sin()));
        pts.push((cx + r_tip * a1.cos(), cy + r_tip * a1.sin()));
        pts.push((cx + r_tip * a2.cos(), cy + r_tip * a2.sin()));
        pts.push((cx + r_root * a3.cos(), cy + r_root * a3.sin()));
    }
    r.draw_polyline(pts, color, stroke_w, true);

    let rim_inner = r_root * 0.84;
    let hub_r = (pitch_r * 0.22).clamp(4.0, 24.0);
    r.stroke_circle(cx, cy, rim_inner, color.with_alpha(color.a * 0.72), stroke_w * 0.85);
    if spokes > 0 && rim_inner > hub_r + 4.0 {
        r.stroke_circle(cx, cy, hub_r, color.with_alpha(color.a * 0.85), stroke_w * 0.85);
        for s in 0..spokes {
            let a = angle + (s as f32 / spokes as f32) * TAU;
            let (sa, ca) = a.sin_cos();
            r.draw_line(
                cx + hub_r * ca,
                cy + hub_r * sa,
                cx + rim_inner * ca,
                cy + rim_inner * sa,
                color.with_alpha(color.a * 0.68),
                stroke_w * 0.85,
            );
        }
        r.fill_circle(cx, cy, (hub_r * 0.28).clamp(1.8, 3.6), color);
    }
}

/// Multi-stop luminescent color ramp for the 3D Matrix Core:
/// Dark Slate -> Deep Violet -> Electric Amethyst -> Neon Orchid -> Sakura Pink -> Peach-Coral -> Molten Gold
fn matrix_core_heat_color(t: f32) -> Color {
    const STOPS: &[(f32, Color)] = &[
        (0.00, Color::rgb(26, 23, 43)),
        (0.16, Color::rgb(58, 30, 104)),
        (0.36, Color::rgb(120, 46, 222)),
        (0.56, Color::rgb(208, 74, 246)),
        (0.75, Color::rgb(255, 138, 198)),
        (0.90, Color::rgb(255, 186, 132)),
        (1.00, Color::rgb(255, 228, 142)),
    ];
    let x = t.clamp(0.0, 1.0);
    for i in 0..(STOPS.len() - 1) {
        let (p0, c0) = STOPS[i];
        let (p1, c1) = STOPS[i + 1];
        if x >= p0 && x <= p1 {
            let u = (x - p0) / (p1 - p0).max(1e-5);
            return c0.lerp(c1, u);
        }
    }
    STOPS[STOPS.len() - 1].1
}

#[cfg(test)]
mod tests {
    use super::*;

    struct VizStyleFlagsGuard;

    impl Drop for VizStyleFlagsGuard {
        fn drop(&mut self) {
            crate::audio_viz::set_active_viz_style_inspector(true);
            crate::audio_viz::set_active_viz_style_soundfield(false);
            crate::audio_viz::set_kiai_detector_mode(crate::audio_viz::KiaiDetectorMode::Neural);
            crate::audio_viz::set_kiai_sensitivity(crate::audio_viz::ChorusSensitivity::Aggressive);
        }
    }

    #[test]
    fn viz_style_serde_backward_compatibility() {
        // Legacy serialized names migrate cleanly to the 4 canonical tabs
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"WinXpRetro\"").expect("legacy WinXpRetro"),
            VizStyle::AudioInspector
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"WmpBarsWaves\"").expect("legacy WmpBarsWaves"),
            VizStyle::AudioInspector
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"CloudyAnalysis\"").expect("legacy CloudyAnalysis"),
            VizStyle::AudioInspector
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"ChernobylRods\"").expect("legacy ChernobylRods"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"WmpAlchemy\"").expect("legacy WmpAlchemy"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"CloudyBackdrop\"").expect("legacy CloudyBackdrop"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"SilkAurora\"").expect("legacy SilkAurora"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"SoundfieldLab\"").expect("SoundfieldLab"),
            VizStyle::SoundfieldLab
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"OsuCircle\"").expect("OsuCircle"),
            VizStyle::OsuCircle
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"AudioLink\"").expect("AudioLink"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"FoliaPendolo\"").expect("legacy FoliaPendolo"),
            VizStyle::AudioLink
        );
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"FoliaLumiere\"").expect("legacy FoliaLumiere"),
            VizStyle::AudioLink
        );
        // Any unknown future or corrupt style name falls back gracefully without failing settings load
        assert_eq!(
            serde_json::from_str::<VizStyle>("\"NonExistentFutureStyle\"").expect("unknown fallback"),
            VizStyle::AudioInspector
        );

        // All 4 canonical variants round-trip cleanly and have distinct labels
        assert_eq!(VizStyle::ALL.len(), 4);
        assert_eq!(VizStyle::AudioLink.label(), "AudioLink");
        assert_eq!(AudioLinkDemo::ALL.len(), 13);
        let mut seen_labels = std::collections::HashSet::new();
        let mut instrument_count = 0usize;
        let mut immersive_count = 0usize;
        for &st in &VizStyle::ALL {
            let json = serde_json::to_string(&st).expect("serialize VizStyle");
            let parsed: VizStyle = serde_json::from_str(&json).expect("deserialize VizStyle");
            assert_eq!(parsed, st);
            assert!(!st.label().is_empty());
            assert!(
                seen_labels.insert(st.label()),
                "duplicate VizStyle label: {}",
                st.label()
            );
            if st.is_instrument() {
                instrument_count += 1;
            } else {
                immersive_count += 1;
            }
        }
        assert_eq!(instrument_count, 2);
        assert_eq!(immersive_count, 2);
        assert!(VizStyle::AudioInspector.is_instrument());
        assert!(VizStyle::SoundfieldLab.is_instrument());
        assert!(!VizStyle::OsuCircle.is_instrument());
        assert!(!VizStyle::AudioLink.is_instrument());
    }

    #[test]
    fn soundstage_non_additive_bright_pinpoint_and_20pct_reduction() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        // 1. SoundstagePhosphorSurface: 1 dot vs 50 identical overlapping dots yield identical luminance <= 1.01
        let mut one_semi = SoundstagePhosphorSurface::new();
        one_semi.splat_points(&[[0.72, 0.24, 1.0]], 1.4, true);
        let e1 = one_semi.max_energy;

        let mut fifty_semi = SoundstagePhosphorSurface::new();
        fifty_semi.splat_points(&vec![[0.72, 0.24, 1.0]; 50], 1.4, true);
        let e50 = fifty_semi.max_energy;

        assert!(
            e1 >= 0.70 && e1 <= 1.01,
            "single isolated pinpoint dot must render bright and bounded: e1={e1}"
        );
        assert!(
            e50 <= 1.01 && (e50 - e1).abs() < 1e-4,
            "50 overlapping identical dots must NOT stack brightness above 1 dot: e1={e1}, e50={e50}"
        );
        assert_eq!(
            fifty_semi.band_inject_counts[1], 40,
            "20% fewer points must be injected (50 -> 40), got {}",
            fifty_semi.band_inject_counts[1]
        );

        // Balanced 20% thinning across all 5 bands (zero band starvation)
        let mut five_band = SoundstagePhosphorSurface::new();
        let interleaved: Vec<[f32; 3]> = (0..100)
            .map(|i| [0.55, 0.35, (i % 5) as f32])
            .collect();
        five_band.splat_points(&interleaved, 1.4, true);
        assert_eq!(
            five_band.band_inject_counts,
            [16, 16, 16, 16, 16],
            "each of the 5 bands must receive uniform 20% reduction (20 -> 16)"
        );

        // 2. LissajousPhosphorSurface: identical non-additive peak-hold guarantee
        let mut one_liss = LissajousPhosphorSurface::new();
        one_liss.splat_points(&[[-0.68, -0.32, 3.0]], 1.4, true);
        let le1 = one_liss.max_energy;

        let mut fifty_liss = LissajousPhosphorSurface::new();
        fifty_liss.splat_points(&vec![[-0.68, -0.32, 3.0]; 50], 1.4, true);
        let le50 = fifty_liss.max_energy;

        assert!(
            le1 >= 0.70 && le1 <= 1.01,
            "single Lissajous pinpoint dot must render bright and bounded: le1={le1}"
        );
        assert!(
            le50 <= 1.01 && (le50 - le1).abs() < 1e-4,
            "50 overlapping Lissajous dots must NOT stack brightness: le1={le1}, le50={le50}"
        );

        // 3. AudioInspector updates the Frequency Rose stereo centroid pan needle
        let mut viz = VisualizerState::default();
        viz.style = VizStyle::AudioInspector;
        let mut right_panned = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            ..LiveVisualizerSnapshot::default()
        };
        right_panned.spectrum_l_64.fill(0.15);
        right_panned.spectrum_r_64.fill(0.85);
        for f in 1..=25 {
            right_panned.audio_seq = f;
            viz.step_active(&right_panned, 1.0 / 60.0, false);
        }
        assert!(
            viz.soundstage_centroid_pan() > 0.45,
            "AudioInspector must drive white centroid needle right on right-panned spectrum: {}",
            viz.soundstage_centroid_pan()
        );
    }

    #[test]
    fn osu_circle_bounce_locked_strictly_to_bpm_not_bass() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz_low_bass = VisualizerState::default();
        let mut viz_high_bass = VisualizerState::default();
        viz_low_bass.style = VizStyle::OsuCircle;
        viz_high_bass.style = VizStyle::OsuCircle;

        let dt = 1.0 / 60.0;
        let bpm = 128.0f32;
        let phase_step = (bpm / 60.0) * dt;
        let mut phase = 0.0f32;
        let mut min_r = f32::INFINITY;
        let mut max_r = 0.0f32;

        // Verse: compare bass_energy=0.05 (beat_triggered=false) vs bass_energy=0.95 (beat_triggered=true)
        for frame in 0..90 {
            let mut snap_lo = LiveVisualizerSnapshot {
                active_signal: true,
                audio_seq: (frame + 1) as u64,
                bass_energy: 0.05,
                mid_energy: 0.10,
                high_energy: 0.08,
                beat_pulse: 0.05,
                beat_phase: phase,
                beat_triggered: false,
                estimated_bpm: bpm,
                chorus_active: false,
                chorus_intensity: 0.0,
                ..LiveVisualizerSnapshot::default()
            };
            snap_lo.radial_120.fill(0.2);

            let mut snap_hi = LiveVisualizerSnapshot {
                active_signal: true,
                audio_seq: (frame + 1) as u64,
                bass_energy: 0.95,
                mid_energy: 0.85,
                high_energy: 0.80,
                beat_pulse: 0.98,
                beat_phase: phase,
                beat_triggered: true,
                estimated_bpm: bpm,
                chorus_active: false,
                chorus_intensity: 0.0,
                ..LiveVisualizerSnapshot::default()
            };
            snap_hi.radial_120.fill(0.95);

            viz_low_bass.step_active(&snap_lo, dt, false);
            viz_high_bass.step_active(&snap_hi, dt, false);

            let r_lo = viz_low_bass.osu_disc_radius_norm();
            let r_hi = viz_high_bass.osu_disc_radius_norm();
            assert!(
                (r_lo - r_hi).abs() < 1e-6,
                "frame {frame}: disc radius must be strictly locked to BPM, NOT bass: lo={r_lo}, hi={r_hi}"
            );
            min_r = min_r.min(r_lo);
            max_r = max_r.max(r_lo);
            phase = (phase + phase_step).rem_euclid(1.0);
        }

        assert!(
            min_r > 0.28 && max_r > 0.318 && (max_r - min_r) > 0.012,
            "enlarged 0.315 disc must visibly bounce across BPM cycle: min={min_r}, max={max_r}"
        );
        let verse_kiai = viz_low_bass.osu_kiai_blend();
        let verse_vis = viz_low_bass.osu_vis_alpha;
        let verse_vel = viz_low_bass.osu_tri_vel;

        // Chorus / Kiai transition must boost kiai_blend, sunburst alpha, and TrianglesV2 velocity
        for frame in 0..60 {
            let snap_kiai = LiveVisualizerSnapshot {
                active_signal: true,
                audio_seq: (100 + frame) as u64,
                bass_energy: 0.40,
                beat_phase: phase,
                estimated_bpm: bpm,
                chorus_active: true,
                chorus_intensity: 0.90,
                ..LiveVisualizerSnapshot::default()
            };
            viz_low_bass.step_active(&snap_kiai, dt, false);
            phase = (phase + phase_step).rem_euclid(1.0);
        }
        assert!(
            viz_low_bass.osu_kiai_blend() > 0.78 && viz_low_bass.osu_kiai_blend() > verse_kiai + 0.70,
            "Chorus must lift kiai_blend smoothly: verse={verse_kiai}, chorus={}",
            viz_low_bass.osu_kiai_blend()
        );
        assert!(
            viz_low_bass.osu_vis_alpha > verse_vis + 0.20,
            "Chorus must boost sunburst vis_alpha: verse={verse_vis}, chorus={}",
            viz_low_bass.osu_vis_alpha
        );
        assert!(
            viz_low_bass.osu_tri_vel > verse_vel + 0.80,
            "Chorus must accelerate rising TrianglesV2 velocity: verse={verse_vel}, chorus={}",
            viz_low_bass.osu_tri_vel
        );
    }

    #[test]
    fn osu_kiai_asymmetric_visual_smoothing_tracks_sensitivity_presets() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let dt = 1.0 / 60.0;

        let measure_attack_release = |mode: crate::audio_viz::KiaiDetectorMode,
                                      sens: crate::audio_viz::ChorusSensitivity|
         -> (f32, f32) {
            crate::audio_viz::set_kiai_detector_mode(mode);
            crate::audio_viz::set_kiai_sensitivity(sens);

            let mut viz = VisualizerState::default();
            viz.style = VizStyle::OsuCircle;
            let high = LiveVisualizerSnapshot {
                active_signal: true,
                audio_seq: 1,
                estimated_bpm: 128.0,
                chorus_active: true,
                chorus_intensity: 1.0,
                ..LiveVisualizerSnapshot::default()
            };
            let low = LiveVisualizerSnapshot {
                active_signal: true,
                audio_seq: 2,
                estimated_bpm: 128.0,
                chorus_active: false,
                chorus_intensity: 0.0,
                ..LiveVisualizerSnapshot::default()
            };

            // Measure 3-frame attack from 0.0 toward 1.0.
            for _ in 0..3 {
                viz.step_active(&high, dt, false);
            }
            let attack_3f = viz.osu_kiai_blend();

            // Saturate near 1.0, then measure 3-frame release drop toward 0.0.
            for _ in 0..180 {
                viz.step_active(&high, dt, false);
            }
            let peak = viz.osu_kiai_blend();
            for _ in 0..3 {
                viz.step_active(&low, dt, false);
            }
            let release_drop_3f = peak - viz.osu_kiai_blend();
            (attack_3f, release_drop_3f)
        };

        let (agg_att, agg_rel) = measure_attack_release(
            crate::audio_viz::KiaiDetectorMode::Neural,
            crate::audio_viz::ChorusSensitivity::Aggressive,
        );
        let (cons_att, cons_rel) = measure_attack_release(
            crate::audio_viz::KiaiDetectorMode::Neural,
            crate::audio_viz::ChorusSensitivity::Conservative,
        );
        let (heur_att, heur_rel) = measure_attack_release(
            crate::audio_viz::KiaiDetectorMode::Heuristic,
            crate::audio_viz::ChorusSensitivity::Aggressive,
        );

        assert!(agg_att > agg_rel, "Aggressive attack ({agg_att:.4}) must exceed release ({agg_rel:.4})");
        assert!(cons_att > cons_rel, "Conservative attack ({cons_att:.4}) must exceed release ({cons_rel:.4})");
        assert!(heur_att > heur_rel, "Heuristic attack ({heur_att:.4}) must exceed release ({heur_rel:.4})");
        assert!(
            agg_att > cons_att && cons_att > heur_att,
            "attack speed must order Aggressive ({agg_att:.4}) > Conservative ({cons_att:.4}) > Heuristic ({heur_att:.4})"
        );
        assert!(
            agg_rel > cons_rel && cons_rel > heur_rel,
            "release speed must order Aggressive ({agg_rel:.4}) > Conservative ({cons_rel:.4}) > Heuristic ({heur_rel:.4})"
        );
    }

    #[test]
    fn audiolink_stage_lights_and_clockwork_gears_respond_to_flux() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let dt = 1.0 / 60.0;

        // 1. StageLights emits pyro spark fountain bursts on sharp Bass/Treble derivative spikes
        let mut viz_stage = VisualizerState::default();
        viz_stage.style = VizStyle::AudioLink;
        viz_stage.set_audiolink_demo(AudioLinkDemo::StageLights);

        let mut calm = LiveVisualizerSnapshot {
            active_signal: true,
            estimated_bpm: 120.0,
            ..LiveVisualizerSnapshot::default()
        };
        calm.spectrum_64.fill(0.05);
        calm.spectrum_l_64.fill(0.05);
        calm.spectrum_r_64.fill(0.05);
        for f in 0..40 {
            calm.audio_seq = f + 1;
            viz_stage.step_active(&calm, dt, false);
        }
        let (_, emitted_before) = viz_stage.audiolink_stage_spark_stats();

        // Sharp transient bass + treble derivative spike
        let mut spike = calm.clone();
        for i in 0..17 {
            spike.spectrum_64[i] = 0.96;
            spike.spectrum_l_64[i] = 0.96;
            spike.spectrum_r_64[i] = 0.96;
        }
        for i in 48..64 {
            spike.spectrum_64[i] = 0.94;
            spike.spectrum_l_64[i] = 0.94;
            spike.spectrum_r_64[i] = 0.94;
        }
        for f in 0..8 {
            spike.audio_seq = 50 + f;
            viz_stage.step_active(&spike, dt, false);
        }
        let (active_after, emitted_after) = viz_stage.audiolink_stage_spark_stats();
        assert!(
            active_after >= 10 && emitted_after > emitted_before,
            "StageLights must erupt spark jets on derivative spikes: active={active_after}, emitted_before={emitted_before}, emitted_after={emitted_after}"
        );

        // 2. ClockworkOrbit accelerates gears and emerges outer planetary/micro gears on derivative flux
        let mut viz_clock = VisualizerState::default();
        viz_clock.style = VizStyle::AudioLink;
        viz_clock.set_audiolink_demo(AudioLinkDemo::ClockworkOrbit);

        // Settle on steady calm DC audio past the outer-gear hold window (~4.3s) so outer gears disengage
        for f in 0..260 {
            calm.audio_seq = f + 1;
            viz_clock.step_active(&calm, dt, false);
        }
        let (omega_calm, vis_calm) = viz_clock.audiolink_clockwork_stats();
        assert!(
            vis_calm < 0.30,
            "steady DC audio must let outer gears gracefully retract after hold_timer expires: vis_calm={vis_calm}"
        );

        // Alternating multi-band transient pulses drive derivative flux across all 4 bands
        let mut full_burst = calm.clone();
        full_burst.spectrum_64.fill(0.95);
        full_burst.spectrum_l_64.fill(0.95);
        full_burst.spectrum_r_64.fill(0.95);
        for f in 0..45 {
            let cur = if (f % 6) < 3 { &full_burst } else { &calm };
            viz_clock.step_active(cur, dt, false);
        }
        let (omega_burst, vis_burst) = viz_clock.audiolink_clockwork_stats();
        assert!(
            omega_burst > omega_calm + 0.50,
            "ClockworkOrbit gears must visibly accelerate on derivative flux: calm={omega_calm}, burst={omega_burst}"
        );
        assert!(
            vis_burst > vis_calm + 0.35,
            "ClockworkOrbit outer gears must emerge into mesh on derivative flux: calm={vis_calm}, burst={vis_burst}"
        );
    }

    #[test]
    fn soundstage_phosphor_fades_continuously_while_playing_and_stopping() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        viz.style = VizStyle::AudioInspector;
        assert_eq!(viz.soundstage_surface.w, 640);
        assert_eq!(viz.soundstage_surface.h, 384);
        let dt = 1.0 / 60.0;

        // Verify sub-pixel 2x2 bilinear pinpoint splatting (a single sample lights at most 4 pixels, zero 3x3 halo)
        let mut single_pt = SoundstagePhosphorSurface::new();
        single_pt.splat_points(&[[0.75, 0.25, 2.0]], 1.28, true);
        assert!(
            (1..=4).contains(&single_pt.lit_pixels),
            "single pinpoint splat must illuminate 1..=4 bilinear pixels, got {}",
            single_pt.lit_pixels
        );

        // Frame 1: audio_seq = 1, strongly panned LEFT ([0.85, 0.0, 0.0]) -> sx < 0
        let mut snap_left = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            agc_gain: 1.5,
            soundstage_band_pts: vec![[0.85, 0.0, 0.0]; 32],
            ..LiveVisualizerSnapshot::default()
        };
        snap_left.spectrum_l_64.fill(0.5);
        viz.step_active(&snap_left, dt, false);
        let left_e1 = viz.soundstage_surface.region_max_energy(-1.0, -0.15);
        let right_e1 = viz.soundstage_surface.region_max_energy(0.15, 1.0);
        assert!(left_e1 > 0.25, "left pan must ignite left phosphor region: {left_e1}");
        assert!(right_e1 < 1e-4, "right region must be dark on pure left signal: {right_e1}");

        // Frame 2: SAME audio_seq = 1 (high-refresh UI frame without new audio batch)
        // Must NOT re-inject duplicates; left region must decay smoothly with (-7.8 * dt).exp()!
        viz.step_active(&snap_left, dt, false);
        let left_e2 = viz.soundstage_surface.region_max_energy(-1.0, -0.15);
        let expected_ratio = (-7.8 * dt).exp();
        assert!(
            left_e2 < left_e1 && (left_e2 / left_e1 - expected_ratio).abs() < 0.015,
            "duplicate audio_seq frame must smoothly decay at exp(-7.8*dt): e1={left_e1}, e2={left_e2}"
        );

        // Frame 3: NEW audio_seq = 2, strongly panned RIGHT ([0.0, 0.85, 3.0]) -> sx > 0
        // Old left coordinate continues fading smoothly WHILE new right coordinate glows!
        let mut snap_right = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 2,
            agc_gain: 1.5,
            soundstage_band_pts: vec![[0.0, 0.85, 3.0]; 32],
            ..LiveVisualizerSnapshot::default()
        };
        snap_right.spectrum_r_64.fill(0.5);
        viz.step_active(&snap_right, dt, false);
        let left_e3 = viz.soundstage_surface.region_max_energy(-1.0, -0.15);
        let right_e3 = viz.soundstage_surface.region_max_energy(0.15, 1.0);
        assert!(
            left_e3 < left_e2 && left_e3 > 0.05,
            "old left phosphor must keep fading during active playback of new right audio: e2={left_e2}, e3={left_e3}"
        );
        assert!(
            right_e3 > 0.25,
            "new right pan must ignite right phosphor region: {right_e3}"
        );

        // Silence frames: max_energy decays monotonically to exact 0.0 (faster ~89ms half-life)
        let silent = LiveVisualizerSnapshot::default();
        let mut prev_max = viz.soundstage_max_energy();
        for _ in 0..160 {
            viz.step_active(&silent, dt, false);
            let cur = viz.soundstage_max_energy();
            assert!(
                cur <= prev_max + 1e-6,
                "phosphor energy must decay monotonically on silence: prev={prev_max}, cur={cur}"
            );
            prev_max = cur;
        }
        assert_eq!(
            viz.soundstage_max_energy(),
            0.0,
            "phosphor surface must converge cleanly to 0.0 after silence"
        );
    }

    #[test]
    fn soundfield_lab_instruments_compute_band_metrics_360_lissajous_and_pan_waterfall() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        viz.style = VizStyle::SoundfieldLab;
        let dt = 1.0 / 60.0;

        // Build deterministic multi-band stereo test points:
        // Band 0: pure mono in-phase (+1.0 correlation, ~0% width)
        // Band 1: negative mid (-L, -R) -> must illuminate lower half of unfolded 360-degree Lissajous!
        // Band 2: pure right channel (+1.0 balance)
        // Band 4: pure antiphase (+L, -R) -> (-1.0 correlation, 100% width)
        let mut pts = Vec::new();
        for _ in 0..24 {
            pts.push([0.62, 0.62, 0.0]);
            pts.push([-0.58, -0.52, 1.0]);
            pts.push([0.0, 0.65, 2.0]);
            pts.push([0.55, 0.25, 3.0]);
            pts.push([0.62, -0.62, 4.0]);
        }

        let mut snap = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            agc_gain: 1.4,
            soundstage_band_pts: pts,
            ..LiveVisualizerSnapshot::default()
        };
        for i in 0..64 {
            snap.spectrum_l_64[i] = 0.35;
            snap.spectrum_r_64[i] = 0.65;
        }

        for f in 1..=25 {
            snap.audio_seq = f;
            viz.step_active(&snap, dt, false);
        }

        let (corr, width, bal) = viz.soundfield_band_metrics();
        assert!(
            corr[0] > 0.85 && width[0] < 10.0,
            "Band 0 in-phase mono expected corr>0.85 width<10%, got corr={} width={}",
            corr[0],
            width[0]
        );
        assert!(
            corr[4] < -0.85 && width[4] > 85.0,
            "Band 4 antiphase expected corr<-0.85 width>85%, got corr={} width={}",
            corr[4],
            width[4]
        );
        assert!(
            bal[2] > 0.80,
            "Band 2 pure right expected balance>0.80, got {}",
            bal[2]
        );

        let (liss_e, liss_lit) = viz.soundfield_lissajous_stats();
        let lower_e = viz.soundfield_lab.lissajous.lower_half_max_energy();
        assert!(
            liss_e > 0.25 && liss_lit > 4 && lower_e > 0.20,
            "360-degree Lissajous must illuminate lower quadrants on negative-mid audio: e={liss_e}, lit={liss_lit}, lower={lower_e}"
        );

        let wf_lit = viz.soundfield_pan_waterfall_non_zero();
        assert!(
            wf_lit > 20,
            "Pan waterfall must record azimuth history pixels: wf_lit={wf_lit}"
        );

        // Continuous fade to exact 0.0 on silence for 360-degree Lissajous
        let silent = LiveVisualizerSnapshot::default();
        let mut prev = liss_e;
        for _ in 0..160 {
            viz.step_active(&silent, dt, false);
            let (cur, _) = viz.soundfield_lissajous_stats();
            assert!(cur <= prev + 1e-6);
            prev = cur;
        }
        assert_eq!(viz.soundfield_lissajous_stats().0, 0.0);

        // Verify AudioLink 13-demo cycling & direct selection actions (default CurvedStage)
        assert_eq!(AudioLinkDemo::ALL.len(), 13);
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::CurvedStage);
        for &expected in &AudioLinkDemo::ALL[1..] {
            assert!(viz.apply_local_action(&VizHitAction::CycleAudioLinkDemo));
            assert_eq!(viz.audiolink_demo(), expected);
        }
        assert!(viz.apply_local_action(&VizHitAction::CycleAudioLinkDemo));
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::CurvedStage);
        assert!(viz.apply_local_action(&VizHitAction::SelectAudioLinkDemo(
            AudioLinkDemo::ReactorCore
        )));
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::ReactorCore);
        assert!(viz.apply_local_action(&VizHitAction::SelectAudioLinkDemo(
            AudioLinkDemo::SilkBackdrop
        )));
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::SilkBackdrop);
        assert!(viz.apply_local_action(&VizHitAction::SelectAudioLinkDemo(
            AudioLinkDemo::WmpAlchemy
        )));
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::WmpAlchemy);
    }

    #[test]
    fn curved_stage_bg_cycles_all_four_modes_and_syncs_audiolink_bus() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        assert_eq!(viz.audiolink_demo(), AudioLinkDemo::CurvedStage);
        assert_eq!(viz.curved_stage_bg(), CurvedStageBg::ColorChordWave);
        assert_eq!(viz.audiolink_bus().curved_stage_bg(), CurvedStageBg::ColorChordWave);

        for &expected in &CurvedStageBg::ALL[1..] {
            assert!(viz.apply_local_action(&VizHitAction::CycleCurvedStageBg));
            assert_eq!(viz.curved_stage_bg(), expected);
            assert_eq!(viz.audiolink_bus().curved_stage_bg(), expected);
        }
        assert!(viz.apply_local_action(&VizHitAction::CycleCurvedStageBg));
        assert_eq!(viz.curved_stage_bg(), CurvedStageBg::ColorChordWave);
        assert_eq!(viz.audiolink_bus().curved_stage_bg(), CurvedStageBg::ColorChordWave);

        viz.set_curved_stage_bg(CurvedStageBg::ContourNebula);
        assert_eq!(viz.curved_stage_bg(), CurvedStageBg::ContourNebula);
        assert_eq!(viz.audiolink_bus().curved_stage_bg(), CurvedStageBg::ContourNebula);
    }

    #[test]
    fn osu_tri_audiolink_toggle_flips_state_and_modulates_scroll() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        assert!(viz.osu_tri_audiolink());
        assert!(viz.apply_local_action(&VizHitAction::ToggleOsuTriAudioLink));
        assert!(!viz.osu_tri_audiolink());
        assert!(viz.apply_local_action(&VizHitAction::ToggleOsuTriAudioLink));
        assert!(viz.osu_tri_audiolink());
        viz.set_osu_tri_audiolink(false);
        assert!(!viz.osu_tri_audiolink());

        // Compare scroll advance on transient bass+low-mid AudioLink pulse: ON > OFF
        let mut viz_on = VisualizerState::default();
        let mut viz_off = VisualizerState::default();
        viz_on.style = VizStyle::OsuCircle;
        viz_off.style = VizStyle::OsuCircle;
        viz_on.set_osu_tri_audiolink(true);
        viz_off.set_osu_tri_audiolink(false);

        let dt = 1.0 / 60.0;
        let mut quiet = LiveVisualizerSnapshot {
            active_signal: true,
            estimated_bpm: 120.0,
            ..LiveVisualizerSnapshot::default()
        };
        quiet.spectrum_64.fill(0.05);
        quiet.spectrum_l_64.fill(0.05);
        quiet.spectrum_r_64.fill(0.05);
        for f in 0..45 {
            quiet.audio_seq = f + 1;
            viz_on.step_active(&quiet, dt, false);
            viz_off.step_active(&quiet, dt, false);
        }
        let scroll_on_before = viz_on.osu_tri_scroll_bg;
        let scroll_off_before = viz_off.osu_tri_scroll_bg;

        let mut pulse = quiet.clone();
        for i in 0..32 {
            pulse.spectrum_64[i] = 0.94;
            pulse.spectrum_l_64[i] = 0.94;
            pulse.spectrum_r_64[i] = 0.94;
        }
        for f in 0..10 {
            pulse.audio_seq = 100 + f;
            viz_on.step_active(&pulse, dt, false);
            viz_off.step_active(&pulse, dt, false);
        }
        let adv_on = viz_on.osu_tri_scroll_bg - scroll_on_before;
        let adv_off = viz_off.osu_tri_scroll_bg - scroll_off_before;
        assert!(
            adv_on > adv_off + 0.015,
            "AudioLink triangle scroll boost ON ({adv_on:.4}) must exceed OFF ({adv_off:.4})"
        );
    }

    #[test]
    fn osu_stage_burst_strict_dual_gate_truth_table() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        viz.style = VizStyle::OsuCircle;
        let dt = 1.0 / 60.0;
        let mut seq = 1u64;

        let make_snap = |chorus: bool, low: f32, mid: f32, high: f32| -> LiveVisualizerSnapshot {
            let mut s = LiveVisualizerSnapshot {
                active_signal: true,
                estimated_bpm: 128.0,
                chorus_active: chorus,
                chorus_intensity: if chorus { 0.92 } else { 0.05 },
                ..LiveVisualizerSnapshot::default()
            };
            for i in 0..17 {
                s.spectrum_64[i] = low;
                s.spectrum_l_64[i] = low;
                s.spectrum_r_64[i] = low;
            }
            for i in 17..48 {
                s.spectrum_64[i] = mid;
                s.spectrum_l_64[i] = mid;
                s.spectrum_r_64[i] = mid;
            }
            for i in 48..64 {
                s.spectrum_64[i] = high;
                s.spectrum_l_64[i] = high;
                s.spectrum_r_64[i] = high;
            }
            s
        };

        let mut step_frames = |viz: &mut VisualizerState,
                               frames: usize,
                               chorus: bool,
                               low: f32,
                               mid: f32,
                               high: f32| {
            let mut s = make_snap(chorus, low, mid, high);
            for _ in 0..frames {
                s.audio_seq = seq;
                seq += 1;
                viz.step_active(&s, dt, false);
            }
        };

        // Settle AudioLinkBus on quiet verse floor so flux baseline is 0
        step_frames(&mut viz, 50, false, 0.05, 0.05, 0.05);
        assert_eq!(viz.osu_stage_burst_count(), 0);

        // 1. Verse + 3-band AudioLink surge => MUST NOT fire (0)
        step_frames(&mut viz, 4, false, 0.92, 0.88, 0.55);
        let b1 = viz.audiolink_bus().current_bands();
        assert!(
            b1[0] >= 0.48 && b1[1].max(b1[2]) >= 0.44 && b1[3] >= 0.38,
            "sanity: verse surge must drive all 3 bands past thresholds, got {b1:?}"
        );
        assert_eq!(
            viz.osu_stage_burst_count(),
            0,
            "Verse + 3-band surge must NOT fire stage burst"
        );
        assert_eq!(viz.osu_active_stage_burst_particles(), 0);

        // Decay 3-band surge memory (> 0.55s) on steady verse floor
        step_frames(&mut viz, 55, false, 0.05, 0.05, 0.05);

        // 2. Chorus entry + 1-2 band surge (bass + mid surge, treble stays flat) => MUST NOT fire (0)
        step_frames(&mut viz, 4, true, 0.92, 0.88, 0.05);
        let b2 = viz.audiolink_bus().current_bands();
        assert!(
            b2[0] >= 0.48 && b2[1].max(b2[2]) >= 0.44 && b2[3] < 0.38,
            "sanity: 2-band surge must leave treble below threshold, got {b2:?}"
        );
        assert_eq!(
            viz.osu_stage_burst_count(),
            0,
            "Chorus entry + only 2-band surge must NOT fire stage burst"
        );
        // Let the 1.60s chorus entry window expire, then inject a late 3-band surge: still 0!
        step_frames(&mut viz, 110, true, 0.05, 0.05, 0.05);
        step_frames(&mut viz, 4, true, 0.92, 0.88, 0.55);
        assert_eq!(
            viz.osu_stage_burst_count(),
            0,
            "3-band surge after 1.60s chorus entry window expired must NOT fire"
        );

        // Exit chorus to calm verse and decay surge memory
        step_frames(&mut viz, 55, false, 0.05, 0.05, 0.05);

        // 3. Chorus entry + 3-band surge => fires 1 burst with > 40 active corner particles
        step_frames(&mut viz, 3, true, 0.92, 0.88, 0.55);
        assert_eq!(
            viz.osu_stage_burst_count(),
            1,
            "Chorus entry + 3-band surge must fire exactly 1 stage burst"
        );
        assert!(
            viz.osu_active_stage_burst_particles() > 40,
            "Stage burst must spawn > 40 active particles, got {}",
            viz.osu_active_stage_burst_particles()
        );
        // Verify particles originate from bottom-left / bottom-right corner cannons, never center
        for p in viz.osu_stage_bursts.iter().filter(|p| p.active) {
            assert!(
                p.nx < 0.30 || p.nx > 0.70,
                "Burst particles must launch from bottom corners, never center: nx={}",
                p.nx
            );
        }

        // 4. 3 seconds later mid-chorus + fresh 3-band surge => stays 1 (at most ONCE per chorus!)
        step_frames(&mut viz, 180, true, 0.05, 0.05, 0.05);
        step_frames(&mut viz, 4, true, 0.94, 0.90, 0.58);
        assert_eq!(
            viz.osu_stage_burst_count(),
            1,
            "Mid-chorus 3s later + 3-band surge must NOT fire a duplicate burst"
        );

        // 5. Exit chorus + re-enter 2nd chorus + 3-band surge => fires 2nd burst
        step_frames(&mut viz, 55, false, 0.05, 0.05, 0.05);
        step_frames(&mut viz, 3, true, 0.94, 0.90, 0.58);
        assert_eq!(
            viz.osu_stage_burst_count(),
            2,
            "Re-entering 2nd chorus + 3-band surge must fire 2nd burst"
        );
        assert!(
            viz.osu_active_stage_burst_particles() > 40,
            "2nd burst must spawn > 40 active particles, got {}",
            viz.osu_active_stage_burst_particles()
        );

        // Verify reduce_motion immediately clears active burst particles
        let rm_snap = make_snap(true, 0.05, 0.05, 0.05);
        viz.step_active(&rm_snap, dt, true);
        assert_eq!(
            viz.osu_active_stage_burst_particles(),
            0,
            "reduce_motion must immediately clear active stage burst particles"
        );
    }

    #[test]
    fn all_four_styles_and_thirteen_audiolink_demos_render_offscreen_zero_d2d_errors() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
            WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
        };

        unsafe extern "system" fn offscreen_wnd_proc(
            h: HWND,
            m: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }

        let (width, height) = (1280u32, 720u32);
        let hwnd = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightAllNineVizOffscreenTestHost");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(offscreen_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls,
                PCWSTR(w!("AM Light All Nine Viz Offscreen Test").as_ptr()),
                WS_POPUP,
                0,
                0,
                width as i32,
                height as i32,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW offscreen host")
        };

        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new offscreen");
        let mut viz = VisualizerState::default();
        let track = VizTrackMeta {
            active: true,
            status: "Playing".to_string(),
            title: "Starlight Symphony".to_string(),
            artist: "AM Light Ensemble".to_string(),
            position_sec: 42.0,
            duration_sec: 215.0,
        };
        let prefs = AudioPrefs::default();
        let devices: Vec<AudioOutputDevice> = Vec::new();
        let area = RectF::new(0.0, 0.0, width as f32, height as f32);

        let mut snap = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            agc_gain: 1.8,
            rms_db: -15.0,
            peak_db_l: -9.5,
            peak_db_r: -10.2,
            lufs_momentary: -14.2,
            stereo_balance: 0.12,
            dynamic_range_db: 9.4,
            phase_correlation: 0.78,
            stereo_width_pct: 64.0,
            bass_energy: 0.72,
            mid_energy: 0.64,
            high_energy: 0.55,
            beat_pulse: 0.85,
            beat_phase: 0.12,
            beat_triggered: true,
            estimated_bpm: 126.0,
            chorus_active: true,
            chorus_intensity: 0.85,
            cutoff_hz: 22_050.0,
            analyzed_frames: 32,
            confidence_pct: 96,
            tier_code: "lossless_cd".to_string(),
            verdict_title: "真无损 CD 音质".to_string(),
            detected_bit_grid: "24-bit".to_string(),
            estimated_bitrate: "~980 kbps".to_string(),
            ..LiveVisualizerSnapshot::default()
        };
        for i in 0..32 {
            snap.spectrum_32[i] = 0.25 + 0.65 * ((i as f32 * 0.31).sin().abs());
            snap.peaks_32[i] = (snap.spectrum_32[i] + 0.08).min(1.0);
        }
        for i in 0..64 {
            let v = 0.22 + 0.68 * ((i as f32 * 0.21).cos().abs());
            snap.spectrum_64[i] = v;
            snap.spectrum_l_64[i] = v;
            snap.spectrum_r_64[i] = (v * 0.92).clamp(0.0, 1.0);
            snap.peaks_64[i] = (v + 0.06).min(1.0);
            snap.peaks_l_64[i] = (v + 0.06).min(1.0);
            snap.peaks_r_64[i] = (v + 0.05).min(1.0);
        }
        for i in 0..120 {
            snap.radial_120[i] = 0.20 + 0.72 * ((i as f32 * 0.14).sin().abs());
        }
        snap.wave_l = (0..192).map(|i| ((i as f32) * 0.18).sin() * 0.72).collect();
        snap.wave_r = (0..192).map(|i| ((i as f32) * 0.18).cos() * 0.68).collect();
        snap.soundstage_lr = (0..192).map(|i| [snap.wave_l[i], snap.wave_r[i]]).collect();
        snap.soundstage_band_pts = (0..120)
            .map(|i| [snap.wave_l[i], snap.wave_r[i], (i % 5) as f32])
            .collect();

        // Render all 4 styles with single-row switcher & immersive full-window mode (HUD visible)
        viz.set_immersive_viewport(area, 1.0);
        for &st in &VizStyle::ALL {
            viz.style = st;
            snap.audio_seq += 1;
            for _ in 0..4 {
                viz.step_active(&snap, 1.0 / 60.0, false);
            }
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(
                &mut renderer,
                area,
                &snap,
                &track,
                None,
                None,
                &prefs,
                &devices,
                None,
                60.0,
                true,
                "VSync",
                false,
                (640.0, 360.0),
                false,
                false,
            );
            renderer.end_draw_and_present(false);
            let style_pills = viz
                .hit_zones
                .iter()
                .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
                .count();
            assert_eq!(style_pills, 4, "wide switcher must expose all 4 style pills for {st:?}");
            if st == VizStyle::OsuCircle {
                let mode_pill_rect = viz
                    .hit_zones
                    .iter()
                    .find(|hz| matches!(hz.action, VizHitAction::ToggleKiaiDetectorMode))
                    .expect("OsuCircle HUD must expose ToggleKiaiDetectorMode hit zone")
                    .rect;
                let sens_pill_rect = viz
                    .hit_zones
                    .iter()
                    .find(|hz| matches!(hz.action, VizHitAction::ToggleKiaiSensitivity))
                    .expect("OsuCircle HUD must expose ToggleKiaiSensitivity hit zone in Neural mode")
                    .rect;
                let tri_pill_rect = viz
                    .hit_zones
                    .iter()
                    .find(|hz| matches!(hz.action, VizHitAction::ToggleOsuTriAudioLink))
                    .expect("OsuCircle HUD must expose ToggleOsuTriAudioLink hit zone")
                    .rect;
                assert!(mode_pill_rect.w >= 130.0 && mode_pill_rect.h >= 24.0);
                assert!(sens_pill_rect.w >= 100.0 && sens_pill_rect.h >= 24.0);
                assert!(tri_pill_rect.w >= 120.0 && tri_pill_rect.h >= 24.0);
                assert!(
                    (mode_pill_rect.x - sens_pill_rect.right() - 8.0).abs() < 1e-3,
                    "sensitivity pill must sit 8 DIP left of mode pill: sens={sens_pill_rect:?}, mode={mode_pill_rect:?}"
                );
                assert!(
                    (sens_pill_rect.x - tri_pill_rect.right() - 8.0).abs() < 1e-3,
                    "triangle AudioLink pill must sit 8 DIP left of sensitivity pill: tri={tri_pill_rect:?}, sens={sens_pill_rect:?}"
                );
                assert_eq!(
                    crate::audio_viz::get_kiai_detector_mode(),
                    crate::audio_viz::KiaiDetectorMode::Neural
                );
                assert_eq!(
                    crate::audio_viz::get_kiai_sensitivity(),
                    crate::audio_viz::ChorusSensitivity::Aggressive
                );
                assert!(viz.apply_local_action(&VizHitAction::ToggleOsuTriAudioLink));
                assert!(!viz.osu_tri_audiolink());
                assert!(viz.apply_local_action(&VizHitAction::ToggleKiaiSensitivity));
                assert_eq!(
                    crate::audio_viz::get_kiai_sensitivity(),
                    crate::audio_viz::ChorusSensitivity::Conservative
                );
                // Re-render in Conservative sensitivity + AudioLink triangles OFF to verify hover & labels
                renderer.begin_draw(Color::rgb(12, 12, 16));
                viz.draw(
                    &mut renderer,
                    area,
                    &snap,
                    &track,
                    None,
                    None,
                    &prefs,
                    &devices,
                    None,
                    60.0,
                    true,
                    "VSync",
                    false,
                    (tri_pill_rect.center_x(), tri_pill_rect.center_y()),
                    false,
                    false,
                );
                renderer.end_draw_and_present(false);
                assert!(viz.apply_local_action(&VizHitAction::ToggleOsuTriAudioLink));
                assert!(viz.osu_tri_audiolink());
                assert!(viz.apply_local_action(&VizHitAction::ToggleKiaiSensitivity));
                assert_eq!(
                    crate::audio_viz::get_kiai_sensitivity(),
                    crate::audio_viz::ChorusSensitivity::Aggressive
                );

                assert!(viz.apply_local_action(&VizHitAction::ToggleKiaiDetectorMode));
                assert_eq!(
                    crate::audio_viz::get_kiai_detector_mode(),
                    crate::audio_viz::KiaiDetectorMode::Heuristic
                );
                // Re-render in Heuristic mode: sensitivity pill vanishes, tri pill aligns 8 DIP left of mode pill
                renderer.begin_draw(Color::rgb(12, 12, 16));
                viz.draw(
                    &mut renderer,
                    area,
                    &snap,
                    &track,
                    None,
                    None,
                    &prefs,
                    &devices,
                    None,
                    60.0,
                    true,
                    "VSync",
                    false,
                    (mode_pill_rect.center_x(), mode_pill_rect.center_y()),
                    false,
                    false,
                );
                renderer.end_draw_and_present(false);
                assert!(
                    !viz.hit_zones
                        .iter()
                        .any(|hz| matches!(hz.action, VizHitAction::ToggleKiaiSensitivity)),
                    "ToggleKiaiSensitivity hit zone must not exist in Heuristic mode"
                );
                let tri_heur = viz
                    .hit_zones
                    .iter()
                    .find(|hz| matches!(hz.action, VizHitAction::ToggleOsuTriAudioLink))
                    .expect("ToggleOsuTriAudioLink hit zone must exist in Heuristic mode")
                    .rect;
                assert!(
                    (mode_pill_rect.x - tri_heur.right() - 8.0).abs() < 1e-3,
                    "tri pill must sit 8 DIP left of mode pill in Heuristic mode"
                );
                assert!(viz.apply_local_action(&VizHitAction::ToggleKiaiDetectorMode));
                assert_eq!(
                    crate::audio_viz::get_kiai_detector_mode(),
                    crate::audio_viz::KiaiDetectorMode::Neural
                );
            }
            assert_eq!(
                renderer.total_d2d_end_draw_errors(),
                0,
                "style {st:?} produced D2D EndDraw errors"
            );
        }

        // Verify pure borderless immersive rendering with HUD faded out (hud_opacity = 0.0)
        viz.set_immersive_viewport(area, 0.0);
        for &st in &VizStyle::ALL {
            if st.is_instrument() {
                continue;
            }
            viz.style = st;
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(
                &mut renderer,
                area,
                &snap,
                &track,
                None,
                None,
                &prefs,
                &devices,
                None,
                60.0,
                true,
                "VSync",
                false,
                (640.0, 360.0),
                false,
                false,
            );
            renderer.end_draw_and_present(false);
            let style_pills = viz
                .hit_zones
                .iter()
                .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
                .count();
            assert_eq!(
                style_pills, 0,
                "immersive style {st:?} with hud_opacity=0.0 must hide HUD pills"
            );
        }
        viz.set_immersive_viewport(area, 1.0);

        // Render all 13 AudioLink demos (8 GPU HLSL + StageLights + ClockworkOrbit + ReactorCore + SilkBackdrop + WmpAlchemy)
        viz.style = VizStyle::AudioLink;
        for &demo in &AudioLinkDemo::ALL {
            viz.set_audiolink_demo(demo);
            viz.step_active(&snap, 1.0 / 60.0, false);
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(
                &mut renderer,
                area,
                &snap,
                &track,
                None,
                None,
                &prefs,
                &devices,
                None,
                60.0,
                true,
                "VSync",
                false,
                (640.0, 360.0),
                false,
                false,
            );
            renderer.end_draw_and_present(false);
            let demo_pills = viz
                .hit_zones
                .iter()
                .filter(|hz| matches!(hz.action, VizHitAction::SelectAudioLinkDemo(_)))
                .count();
            assert_eq!(
                demo_pills, 13,
                "AudioLink demo {demo:?} must expose all 13 demo selector pills"
            );
            if demo == AudioLinkDemo::CurvedStage {
                let bg_zones = viz
                    .hit_zones
                    .iter()
                    .filter(|hz| matches!(hz.action, VizHitAction::CycleCurvedStageBg))
                    .count();
                assert_eq!(
                    bg_zones, 2,
                    "CurvedStage must expose CycleCurvedStageBg on both stage click and top-right HUD pill"
                );
            } else if demo == AudioLinkDemo::ReactorCore {
                let reactor_zones = viz
                    .hit_zones
                    .iter()
                    .filter(|hz| matches!(hz.action, VizHitAction::ToggleReactorSubStyle))
                    .count();
                assert_eq!(
                    reactor_zones, 2,
                    "ReactorCore must expose ToggleReactorSubStyle on both stage click and top-right HUD pill"
                );
            } else if demo == AudioLinkDemo::SilkBackdrop {
                assert!(
                    viz.hit_zones
                        .iter()
                        .any(|hz| matches!(hz.action, VizHitAction::CycleCloudyBackdropPreset)),
                    "SilkBackdrop must expose clickable sub-preset pill"
                );
            } else if demo == AudioLinkDemo::WmpAlchemy {
                assert!(
                    viz.hit_zones
                        .iter()
                        .any(|hz| matches!(hz.action, VizHitAction::CycleWmpAlchemyPreset)),
                    "WmpAlchemy must expose clickable sub-preset pill"
                );
            }
        }

        // Cycle remaining sub-presets: SoundfieldLab multicolor, CurvedStage 4 BGs, ReactorCore RBMK, WmpAlchemy & SilkBackdrop
        viz.style = VizStyle::SoundfieldLab;
        viz.apply_local_action(&VizHitAction::ToggleSoundstageColorMode);
        snap.audio_seq += 1;
        viz.step_active(&snap, 1.0 / 60.0, false);
        renderer.begin_draw(Color::rgb(12, 12, 16));
        viz.draw(&mut renderer, area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
        renderer.end_draw_and_present(false);

        viz.style = VizStyle::AudioLink;
        viz.set_audiolink_demo(AudioLinkDemo::CurvedStage);
        for _ in 0..CurvedStageBg::ALL.len() {
            viz.apply_local_action(&VizHitAction::CycleCurvedStageBg);
            viz.step_active(&snap, 1.0 / 60.0, false);
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(&mut renderer, area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
            renderer.end_draw_and_present(false);
        }

        viz.set_audiolink_demo(AudioLinkDemo::ReactorCore);
        viz.apply_local_action(&VizHitAction::ToggleReactorSubStyle);
        viz.step_active(&snap, 1.0 / 60.0, false);
        renderer.begin_draw(Color::rgb(12, 12, 16));
        viz.draw(&mut renderer, area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
        renderer.end_draw_and_present(false);

        viz.set_audiolink_demo(AudioLinkDemo::WmpAlchemy);
        for _ in 0..WmpAlchemyPreset::ALL.len() {
            viz.apply_local_action(&VizHitAction::CycleWmpAlchemyPreset);
            viz.step_active(&snap, 1.0 / 30.0, false);
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(&mut renderer, area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
            renderer.end_draw_and_present(false);
        }

        viz.set_audiolink_demo(AudioLinkDemo::SilkBackdrop);
        for _ in 0..CloudyBackdropPreset::ALL.len() {
            viz.apply_local_action(&VizHitAction::CycleCloudyBackdropPreset);
            viz.step_active(&snap, 1.0 / 60.0, false);
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(&mut renderer, area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (512.0, 320.0), false, false);
            renderer.end_draw_and_present(false);
        }

        // Verify narrow (< 1120px) responsive layouts expose all 4 style pills (1 row) & all 13 demo pills (7+6 two rows)
        // plus OsuCircle HUD pills with zero overlap at 860x640
        for narrow_w in [860.0f32, 680.0f32] {
            let narrow_area = RectF::new(0.0, 0.0, narrow_w, 640.0);
            viz.set_immersive_viewport(narrow_area, 0.65);
            viz.style = VizStyle::AudioLink;
            viz.set_audiolink_demo(AudioLinkDemo::CurvedStage);
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(&mut renderer, narrow_area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
            renderer.end_draw_and_present(false);
            let style_pills = viz
                .hit_zones
                .iter()
                .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
                .count();
            let demo_pills = viz
                .hit_zones
                .iter()
                .filter(|hz| matches!(hz.action, VizHitAction::SelectAudioLinkDemo(_)))
                .count();
            assert_eq!(style_pills, 4, "narrow ({narrow_w}px) switcher must expose all 4 style pills");
            assert_eq!(demo_pills, 13, "narrow ({narrow_w}px) AudioLink strip must expose all 13 demo pills");

            viz.style = VizStyle::OsuCircle;
            renderer.begin_draw(Color::rgb(12, 12, 16));
            viz.draw(&mut renderer, narrow_area, &snap, &track, None, None, &prefs, &devices, None, 60.0, true, "VSync", false, (0.0, 0.0), false, false);
            renderer.end_draw_and_present(false);
            let tri_r = viz
                .hit_zones
                .iter()
                .find(|hz| matches!(hz.action, VizHitAction::ToggleOsuTriAudioLink))
                .expect("narrow OsuCircle must expose ToggleOsuTriAudioLink")
                .rect;
            assert!(
                tri_r.x >= 22.0,
                "narrow ({narrow_w}px) OsuCircle tri pill must stay inside viewport without clipping: {tri_r:?}"
            );
        }

        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "all 4 styles, 13 AudioLink demos, and immersive HUD layers must produce 0 D2D EndDraw errors"
        );

        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn silent_ambient_motion_evolves_smoothly_across_180_frames_without_discontinuity() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        let silent = LiveVisualizerSnapshot::default();
        let dt = 1.0 / 60.0;

        let mut prev_amb_phase = viz.ambient_phase();
        let mut prev_silk_phase = viz.silk_phase();
        let mut prev_blend = viz.ambient_blend();
        let mut prev_ripple = viz.eval_ambient_ripple(0.5);
        let (mut prev_rot, mut prev_scale, mut prev_p0) = viz.osu_motion_snapshot();

        let mut min_ripple_after_warmup = f32::INFINITY;
        let mut max_ripple_after_warmup = 0.0f32;
        let mut particle_advances = 0usize;

        for frame in 1..=180 {
            viz.step(&silent, dt, false);

            let amb_phase = viz.ambient_phase();
            let silk_phase = viz.silk_phase();
            let blend = viz.ambient_blend();
            let (rot, scale, p0) = viz.osu_motion_snapshot();
            let (ib, im, ih, ibp) = viz.inertia_energies();

            assert!(amb_phase.is_finite() && silk_phase.is_finite() && blend.is_finite());
            assert!(rot.is_finite() && scale.is_finite() && p0.is_finite());
            assert!(ib.is_finite() && im.is_finite() && ih.is_finite() && ibp.is_finite());

            let d_amb = amb_phase - prev_amb_phase;
            let d_silk = silk_phase - prev_silk_phase;
            assert!(
                d_amb > 0.005 && d_amb < 0.04,
                "frame {frame}: ambient_phase step out of smooth range: {d_amb}"
            );
            assert!(
                d_silk > 0.008 && d_silk < 0.05,
                "frame {frame}: silk_phase step out of smooth range: {d_silk}"
            );

            let d_blend = blend - prev_blend;
            assert!(
                d_blend >= -1e-6 && d_blend <= 0.03,
                "frame {frame}: ambient_blend discontinuity: prev={prev_blend}, cur={blend}"
            );

            for &u in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
                let rv = viz.eval_ambient_ripple(u);
                assert!(rv.is_finite() && (0.0..=0.15).contains(&rv));
            }
            let r_mid = viz.eval_ambient_ripple(0.5);
            assert!(
                (r_mid - prev_ripple).abs() <= 0.01,
                "frame {frame}: ripple step jump: prev={prev_ripple}, cur={r_mid}"
            );
            if frame >= 60 {
                min_ripple_after_warmup = min_ripple_after_warmup.min(r_mid);
                max_ripple_after_warmup = max_ripple_after_warmup.max(r_mid);
            }

            let d_rot = (rot - prev_rot).rem_euclid(TAU);
            assert!(d_rot > 0.0005 && d_rot < 0.02, "frame {frame}: rot jump {d_rot}");
            assert!(
                (scale - prev_scale).abs() < 0.015,
                "frame {frame}: emblem scale jump: prev={prev_scale}, cur={scale}"
            );
            let d_p0 = (p0 - prev_p0).rem_euclid(1.0);
            if d_p0 > 0.0005 {
                particle_advances += 1;
            }

            prev_amb_phase = amb_phase;
            prev_silk_phase = silk_phase;
            prev_blend = blend;
            prev_ripple = r_mid;
            prev_rot = rot;
            prev_scale = scale;
            prev_p0 = p0;
        }

        assert!(
            viz.ambient_blend() > 0.85,
            "ambient_blend should smoothly approach 1.0 after 3s silence: {}",
            viz.ambient_blend()
        );
        assert!(
            max_ripple_after_warmup > 0.03
                && max_ripple_after_warmup > min_ripple_after_warmup + 0.005,
            "ambient ripple must actively breathe over 180 silent frames: min={min_ripple_after_warmup}, max={max_ripple_after_warmup}"
        );
        assert_eq!(
            particle_advances, 180,
            "particles must drift on every single silent frame without stalling"
        );

        for &st in &VizStyle::ALL {
            viz.style = st;
            assert!(
                viz.wants_ambient_frame(false),
                "style {st:?} must report wants_ambient_frame(false) == true"
            );
            assert!(
                !viz.wants_ambient_frame(true),
                "style {st:?} must respect reduce_motion == true"
            );
            assert!(
                !viz.has_settling_motion(),
                "style {st:?} must report has_settling_motion() == false during pure silence"
            );
        }
    }

    #[test]
    fn audio_to_silence_transition_has_smooth_exponential_inertia_no_instant_drop() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        let mut loud = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            rms_db: -14.0,
            peak_db_l: -9.0,
            peak_db_r: -9.0,
            bass_energy: 0.85,
            mid_energy: 0.72,
            high_energy: 0.60,
            beat_pulse: 0.90,
            beat_triggered: true,
            estimated_bpm: 128.0,
            ..LiveVisualizerSnapshot::default()
        };
        loud.spectrum_64.fill(0.75);
        loud.spectrum_l_64.fill(0.75);
        loud.spectrum_r_64.fill(0.75);
        loud.spectrum_32.fill(0.75);
        loud.radial_120.fill(0.75);
        loud.wave_l = (0..128).map(|i| ((i as f32) * 0.25).sin() * 0.7).collect();
        loud.wave_r = (0..128).map(|i| ((i as f32) * 0.25).cos() * 0.7).collect();
        loud.soundstage_lr = (0..128).map(|i| [loud.wave_l[i], loud.wave_r[i]]).collect();

        let dt = 1.0 / 60.0;
        for f in 0..30 {
            loud.audio_seq = (f + 1) as u64;
            viz.step(&loud, dt, false);
        }
        let (bass_before, mid_before, high_before, beat_before) = viz.inertia_energies();
        let (_, lvl_l_before, _) = viz.soundstage_stats();
        assert!(bass_before > 0.75 && mid_before > 0.65 && high_before > 0.50);
        assert!(lvl_l_before > 0.65);

        let silent = LiveVisualizerSnapshot::default();
        let mut prev_silk = viz.silk_phase();
        let mut prev_bass = bass_before;

        viz.step(&silent, dt, false);
        for &st in &VizStyle::ALL {
            viz.style = st;
            assert!(
                viz.has_settling_motion(),
                "style {st:?} must report has_settling_motion() == true immediately after audio stops"
            );
        }
        let (bass_f1, mid_f1, high_f1, beat_f1) = viz.inertia_energies();
        assert!(
            bass_f1 > bass_before * 0.92
                && mid_f1 > mid_before * 0.92
                && high_f1 > high_before * 0.92
                && beat_f1 > beat_before * 0.92,
            "frame 1 of silence must not snap energies down: before=({bass_before},{mid_before},{high_before}), f1=({bass_f1},{mid_f1},{high_f1})"
        );

        for frame in 2..=120 {
            viz.step(&silent, dt, false);
            let (b, _, _, _) = viz.inertia_energies();
            let sp = viz.silk_phase();
            assert!(
                sp > prev_silk,
                "frame {frame}: silk_phase must never jump backward during decay: prev={prev_silk}, cur={sp}"
            );
            assert!(
                b <= prev_bass + 1e-6 && (prev_bass - b) <= 0.04,
                "frame {frame}: bass inertia discontinuity: prev={prev_bass}, cur={b}"
            );
            if frame == 30 {
                assert!(
                    b > bass_before * 0.40 && b < bass_before * 0.75,
                    "at 0.5s bass should be mid-decay: b={b}, before={bass_before}"
                );
            }
            if frame == 90 {
                assert!(
                    b > bass_before * 0.08 && b < bass_before * 0.35,
                    "at 1.5s bass should still have smooth inertia tail: b={b}, before={bass_before}"
                );
                assert!(
                    viz.ambient_blend() > 0.55,
                    "ambient_blend should smoothly crossfade in by 1.5s: {}",
                    viz.ambient_blend()
                );
            }
            prev_silk = sp;
            prev_bass = b;
        }
    }

    #[test]
    fn reduce_motion_and_non_finite_inputs_stay_clean() {
        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;
        let mut viz = VisualizerState::default();
        let silent = LiveVisualizerSnapshot::default();
        for _ in 0..60 {
            viz.step(&silent, 1.0 / 60.0, true);
        }
        assert_eq!(viz.ambient_phase(), 0.0);
        assert_eq!(viz.silk_phase(), 0.0);
        assert_eq!(viz.ambient_blend(), 0.0);
        assert_eq!(viz.eval_ambient_ripple(0.5), 0.0);
        assert!(!viz.wants_ambient_frame(true));

        let mut bad = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            agc_gain: f32::NAN,
            rms_db: f32::NAN,
            peak_db_l: f32::INFINITY,
            peak_db_r: f32::NEG_INFINITY,
            lufs_momentary: f32::NAN,
            stereo_balance: f32::INFINITY,
            bass_energy: f32::NAN,
            mid_energy: f32::INFINITY,
            high_energy: f32::NEG_INFINITY,
            beat_pulse: f32::NAN,
            estimated_bpm: f32::NAN,
            beat_phase: f32::NAN,
            ..LiveVisualizerSnapshot::default()
        };
        bad.spectrum_64[0] = f32::NAN;
        bad.spectrum_l_64[0] = f32::NAN;
        bad.spectrum_r_64[0] = f32::INFINITY;
        bad.spectrum_32[0] = f32::INFINITY;
        bad.radial_120[0] = f32::NEG_INFINITY;
        bad.wave_l = vec![f32::NAN; 32];
        bad.wave_r = vec![f32::INFINITY; 32];
        for _ in 0..10 {
            viz.step(&bad, f32::NAN, false);
        }
        assert!(viz.ambient_phase().is_finite());
        assert!(viz.silk_phase().is_finite());
        assert!(viz.ambient_blend().is_finite());
        let (b, m, h, bp) = viz.inertia_energies();
        assert!(b.is_finite() && m.is_finite() && h.is_finite() && bp.is_finite());
        let (rot, scale, p0) = viz.osu_motion_snapshot();
        assert!(rot.is_finite() && scale.is_finite() && p0.is_finite());
    }

    #[test]
    fn audiolink_curved_stage_3d_failure_and_gpu_failure_fallback_1280x820_proof() {
        use std::time::{Duration, Instant};
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
            WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
        };

        unsafe extern "system" fn wnd_proc(
            h: HWND,
            m: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }

        let _viz_lock = crate::audio_viz::lock_viz_globals();
        let _viz_flags = VizStyleFlagsGuard;

        let width: u32 = 1280;
        let height: u32 = 820;
        let proof_dir = std::env::var("AM_LIGHT_AUDIOLINK_PROOF_DIR").ok();

        let hwnd = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightAudioLinkFallback1280x820Proof");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls,
                PCWSTR(w!("AM Light AudioLink Fallback Proof").as_ptr()),
                WS_POPUP,
                0,
                0,
                width as i32,
                height as i32,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW for 1280x820 AudioLink fallback proof")
        };

        let mut renderer =
            D2DRenderer::new(hwnd, width, height, 1.0).expect("D2DRenderer::new 1280x820");
        let mut viz = VisualizerState::default();
        viz.style = VizStyle::AudioLink;
        viz.set_audiolink_demo(AudioLinkDemo::CurvedStage);

        let track = VizTrackMeta {
            active: true,
            status: "Playing".to_string(),
            title: "Neon Stage Overdrive".to_string(),
            artist: "AM Light Studio".to_string(),
            position_sec: 64.0,
            duration_sec: 210.0,
        };
        let prefs = AudioPrefs::default();
        let devices: Vec<AudioOutputDevice> = Vec::new();
        let area = RectF::new(0.0, 0.0, width as f32, height as f32);
        viz.set_immersive_viewport(area, 1.0);

        // Drive 96 frames of rich rhythmic audio so AudioLinkBus has active peaks & valleys across all 4 bands.
        let mut snap = LiveVisualizerSnapshot {
            active_signal: true,
            audio_seq: 1,
            agc_gain: 1.6,
            rms_db: -14.0,
            peak_db_l: -8.5,
            peak_db_r: -9.0,
            lufs_momentary: -13.5,
            bass_energy: 0.80,
            mid_energy: 0.68,
            high_energy: 0.60,
            beat_pulse: 0.88,
            beat_phase: 0.0,
            beat_triggered: true,
            estimated_bpm: 128.0,
            ..LiveVisualizerSnapshot::default()
        };
        for f in 0..96usize {
            let t = (f as f32) / 60.0;
            let beat_pos = t * (128.0 / 60.0);
            let beat_phase = beat_pos.fract();
            let kick = if beat_phase < 0.28 {
                (-beat_phase * 14.0).exp()
            } else {
                0.0
            };
            let stab_phase = (beat_pos * 0.75 + 0.35).fract();
            let stab = if stab_phase < 0.25 {
                (-stab_phase * 12.0).exp()
            } else {
                0.0
            };
            let hat_phase = (beat_pos * 2.0 + 0.2).fract();
            let hat = if hat_phase < 0.20 {
                (-hat_phase * 16.0).exp()
            } else {
                0.0
            };
            for i in 0..64 {
                let v = if i < 17 {
                    (0.28 + 0.65 * kick).clamp(0.0, 1.0)
                } else if i < 32 {
                    (0.22 + 0.58 * stab).clamp(0.0, 1.0)
                } else if i < 48 {
                    (0.16 + 0.55 * ((beat_pos + 0.5).fract() < 0.25) as u8 as f32).clamp(0.0, 1.0)
                } else {
                    (0.06 + 0.26 * hat).clamp(0.0, 1.0)
                };
                snap.spectrum_64[i] = v;
                snap.spectrum_l_64[i] = v;
                snap.spectrum_r_64[i] = (v * 0.96).clamp(0.0, 1.0);
            }
            snap.wave_l = (0..192)
                .map(|s| ((s as f32) * 0.16 + t * 5.0).sin() * (0.35 + 0.45 * kick))
                .collect();
            snap.wave_r = (0..192)
                .map(|s| ((s as f32) * 0.16 + t * 5.0 + 0.5).cos() * (0.35 + 0.45 * stab))
                .collect();
            snap.audio_seq = (f + 1) as u64;
            snap.beat_phase = beat_phase;
            snap.beat_pulse = kick;
            viz.step_active(&snap, 1.0 / 60.0, false);
        }

        let draw_once = |r: &mut D2DRenderer,
                         v: &mut VisualizerState,
                         s: &LiveVisualizerSnapshot| {
            r.begin_draw(Color::rgb(8, 10, 16));
            v.draw(
                r,
                area,
                s,
                &track,
                None,
                None,
                &prefs,
                &devices,
                None,
                60.0,
                true,
                "VSync",
                false,
                (640.0, 410.0),
                false,
                false,
            );
            r.end_draw_and_present(false);
            assert_eq!(
                r.total_d2d_end_draw_errors(),
                0,
                "Direct2D EndDraw must have zero errors"
            );
        };

        let draw_until_ready = |r: &mut D2DRenderer,
                                v: &mut VisualizerState,
                                s: &LiveVisualizerSnapshot| {
            let deadline = Instant::now() + Duration::from_secs(12);
            loop {
                draw_once(r, v, s);
                if !v.is_shader_compiling() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "background AudioLink shader compile timed out after 12s"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            // Advance reveal alpha to 1.0 so final proof frame is at full opacity.
            for _ in 0..20 {
                v.step_active(s, 1.0 / 60.0, false);
                draw_once(r, v, s);
            }
        };

        let frame_stats = |bgra: &[u8]| -> (f64, usize) {
            let mut sum = 0.0f64;
            let mut bright = 0usize;
            for px in bgra.chunks_exact(4) {
                let luma = (px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114) / 1000;
                sum += luma as f64;
                if luma >= 40 {
                    bright += 1;
                }
            }
            (sum / ((width * height) as f64), bright)
        };

        // (A) Normal 3D CurvedStage at 1280x820
        draw_until_ready(&mut renderer, &mut viz, &snap);
        assert!(!viz.is_curved_stage_3d_unavailable());
        assert!(!renderer.is_audiolink_curved_stage_unavailable());
        let (rw, rh, frame_3d) = renderer.readback_backbuffer_bgra().expect("readback 3D");
        assert_eq!((rw, rh), (width, height));
        let (mean_3d, bright_3d) = frame_stats(&frame_3d);
        assert!(
            mean_3d > 14.0 && bright_3d > ((width * height) as usize) / 14,
            "3D CurvedStage must render vibrantly at 1280x820 (mean={mean_3d:.1}, bright={bright_3d})"
        );
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
            renderer
                .save_backbuffer_to_png(
                    &std::path::Path::new(dir).join("audiolink_curved_stage_3d_1280x820.png"),
                )
                .expect("save 3D CurvedStage proof PNG");
        }

        // (B) Simulated 3D CurvedStage init/draw failure -> Tier-1 graceful fallback to 2D MinimalLines
        renderer.force_audiolink_curved_stage_failed_for_test();
        draw_until_ready(&mut renderer, &mut viz, &snap);
        assert!(
            viz.is_curved_stage_3d_unavailable(),
            "3D CurvedStage failure must latch curved_stage_3d_unavailable for the session"
        );
        let (_, _, frame_fb2d) = renderer.readback_backbuffer_bgra().expect("readback 2D fallback");
        let (mean_2d, bright_2d) = frame_stats(&frame_fb2d);
        assert!(
            mean_2d > 8.0 && bright_2d > ((width * height) as usize) / 45,
            "Tier-1 2D fallback must render visible AudioLink conduits (mean={mean_2d:.1}, bright={bright_2d})"
        );
        let diff_3d_vs_2d = frame_3d
            .chunks_exact(4)
            .zip(frame_fb2d.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 20
            })
            .count();
        assert!(
            diff_3d_vs_2d > ((width * height) as usize) / 6,
            "Tier-1 2D fallback must replace 3D stage cleanly (diff_px={diff_3d_vs_2d})"
        );
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(
                    &std::path::Path::new(dir)
                        .join("audiolink_curved_stage_fallback_2d_1280x820.png"),
                )
                .expect("save 2D fallback proof PNG");
        }

        // Verify session-sticky 3D latch survives resource release & re-entry
        viz.release_audiolink_resources();
        renderer.release_audiolink_gpu_only();
        assert!(viz.is_curved_stage_3d_unavailable());
        assert!(renderer.is_audiolink_curved_stage_unavailable());

        // Re-step rhythmic audio after release so Tier-2 D2D fallback shows active peaks & DFT bars
        for f in 0..64usize {
            let t = (f as f32) / 60.0;
            let beat_pos = t * (128.0 / 60.0);
            let beat_phase = beat_pos.fract();
            let kick = if beat_phase < 0.28 {
                (-beat_phase * 14.0).exp()
            } else {
                0.0
            };
            let stab_phase = (beat_pos * 0.75 + 0.35).fract();
            let stab = if stab_phase < 0.25 {
                (-stab_phase * 12.0).exp()
            } else {
                0.0
            };
            let hat_phase = (beat_pos * 2.0 + 0.2).fract();
            let hat = if hat_phase < 0.20 {
                (-hat_phase * 16.0).exp()
            } else {
                0.0
            };
            for i in 0..64 {
                let v = if i < 17 {
                    (0.28 + 0.65 * kick).clamp(0.0, 1.0)
                } else if i < 32 {
                    (0.22 + 0.58 * stab).clamp(0.0, 1.0)
                } else if i < 48 {
                    (0.16 + 0.55 * ((beat_pos + 0.5).fract() < 0.25) as u8 as f32).clamp(0.0, 1.0)
                } else {
                    (0.06 + 0.26 * hat).clamp(0.0, 1.0)
                };
                snap.spectrum_64[i] = v;
                snap.spectrum_l_64[i] = v;
                snap.spectrum_r_64[i] = (v * 0.96).clamp(0.0, 1.0);
            }
            snap.audio_seq += 1;
            snap.beat_phase = beat_phase;
            snap.beat_pulse = kick;
            viz.step_active(&snap, 1.0 / 60.0, false);
        }

        // (C) Simulated complete D3D11 AudioLinkGpu failure -> Tier-2 pure Direct2D fallback
        renderer.force_audiolink_gpu_failed_for_test();
        draw_once(&mut renderer, &mut viz, &snap);
        let (_, _, frame_d2d) = renderer.readback_backbuffer_bgra().expect("readback D2D fallback");
        let (mean_d2d, bright_d2d) = frame_stats(&frame_d2d);
        assert!(
            mean_d2d > 10.0 && bright_d2d > ((width * height) as usize) / 25,
            "Tier-2 pure Direct2D AudioLink fallback must render active bars & ribbons (mean={mean_d2d:.1}, bright={bright_d2d})"
        );
        let diff_2d_vs_d2d = frame_fb2d
            .chunks_exact(4)
            .zip(frame_d2d.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 20
            })
            .count();
        assert!(
            diff_2d_vs_d2d > ((width * height) as usize) / 12,
            "Tier-2 pure D2D fallback must render distinct audio-reactive visual (diff_px={diff_2d_vs_d2d})"
        );
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(
                    &std::path::Path::new(dir).join("audiolink_gpu_fallback_d2d_1280x820.png"),
                )
                .expect("save D2D fallback proof PNG");
        }

        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
