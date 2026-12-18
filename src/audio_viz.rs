use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub bit_depth: u16,
    pub channels: u16,
    pub format_tag: String,
    #[serde(default)]
    pub spatial_audio_active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveAudioApp {
    pub pid: u32,
    pub exe_name: String,
    pub peak_db: f32,
    pub io_kbps: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HlsStreamVariant {
    pub group_id: String,
    pub codec: String,
    pub codec_label: String,
    pub tier_label: String,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u16>,
    pub channels: String,
    pub avg_bitrate_kbps: u32,
    pub peak_bitrate_kbps: u32,
    pub is_lossless: bool,
    pub is_hires: bool,
    pub is_atmos: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamAudioSpecs {
    pub codec: String,
    pub codec_label: String,
    pub tier_label: String,
    pub sample_rate_hz: u32,
    pub bit_depth: Option<u16>,
    pub channels: String,
    pub bitrate_kbps: u32,
    pub peak_bitrate_kbps: u32,
    pub uncompressed_pcm_kbps: Option<u32>,
    pub compression_ratio_pct: Option<f32>,
    #[serde(default)]
    pub atmos_fallback_reason: Option<String>,
    #[serde(default)]
    pub hires_catalog_trait: bool,
    pub available_variants: Vec<HlsStreamVariant>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioVizFrame {
    pub active_signal: bool,
    pub waveform: Vec<f32>,
    pub spectrum: Vec<f32>,
    pub peak_db_l: f32,
    pub peak_db_r: f32,
    pub rms_db: f32,
    pub crest_db: f32,
    #[serde(default)]
    pub phase_correlation: f32,
    #[serde(default)]
    pub stereo_width_pct: f32,
    pub device_id: String,
    pub device_name: String,
    pub device_sample_rate: u32,
    pub device_bit_depth: u16,
    pub device_channels: u16,
}

impl Default for AudioVizFrame {
    fn default() -> Self {
        Self {
            active_signal: false,
            waveform: vec![0.0; 96],
            spectrum: vec![0.0; 32],
            peak_db_l: -90.0,
            peak_db_r: -90.0,
            rms_db: -90.0,
            crest_db: 0.0,
            phase_correlation: 1.0,
            stereo_width_pct: 0.0,
            device_id: String::new(),
            device_name: String::new(),
            device_sample_rate: 48_000,
            device_bit_depth: 32,
            device_channels: 2,
        }
    }
}

/// High-refresh (>=60Hz up to VSync) merged audio + forensic + soundstage + BPM frame
#[derive(Clone, Debug)]
pub struct LiveVisualizerSnapshot {
    pub active_signal: bool,
    pub paused: bool,
    pub device_id: String,
    pub device_name: String,
    pub sample_rate: u32,
    pub bit_depth: u16,
    pub channels: u16,
    pub nyquist_hz: f32,

    /// Monotonic audio batch sequence counter (incremented per ingested PCM batch; prevents duplicate UI injection)
    pub audio_seq: u64,
    /// Current Visualization AGC makeup/attenuation linear gain
    pub agc_gain: f32,

    /// 32-band musical spectrum (0.0..1.0) + peak hold
    pub spectrum_32: [f32; 32],
    pub peaks_32: [f32; 32],
    /// 64-band log spectrum (0.0..1.0) + slow-falling XP-style peak hold
    pub spectrum_64: [f32; 64],
    pub peaks_64: [f32; 64],
    /// Dedicated Left/Right 64-band log spectra (0.0..1.0) + peak holds
    pub spectrum_l_64: [f32; 64],
    pub spectrum_r_64: [f32; 64],
    pub peaks_l_64: [f32; 64],
    pub peaks_r_64: [f32; 64],
    /// 120-band radial spectrum (0.0..1.0) for osu! circular visualizer
    pub radial_120: [f32; 120],

    /// 192-point stereo waveforms (-1.0..1.0)
    pub wave_l: Vec<f32>,
    pub wave_r: Vec<f32>,
    /// 256-point stereo (L, R) pairs for Lissajous / Goniometer Soundstage (声场图)
    pub soundstage_lr: Vec<[f32; 2]>,
    /// 5-band frequency-split stereo points `[l, r, band_idx]` (0=Bass .. 4=Treble) for 5-color Soundstage
    pub soundstage_band_pts: Vec<[f32; 3]>,

    /// 256 linear-frequency FFT bins (-110..0 dBFS) for Spek waterfall & brickwall curve (0..nyquist)
    pub inst_spectrum_db: Vec<f32>,
    pub peak_envelope_db: Vec<f32>,
    /// Dedicated high-resolution 256 linear-frequency bins over `0..min(nyquist, 24 kHz)` for crisp adaptive 24k view
    pub inst_spectrum_low24_db: Vec<f32>,
    pub peak_envelope_low24_db: Vec<f32>,

    /// Forensic audio quality inspection results
    pub tier_code: String,
    pub verdict_title: String,
    pub estimated_bitrate: String,
    pub confidence_pct: u8,
    pub forensic_notes: String,
    pub cutoff_hz: f32,
    pub inst_cutoff_hz: f32,
    pub brickwall_drop_db: f32,
    pub has_brickwall_cut: bool,
    pub mdct_hole_pct: f32,
    pub detected_bit_grid: String,
    pub clip_count: u64,
    pub analyzed_frames: u64,
    pub auto_reset_silence: bool,
    pub active_apps: Vec<ActiveAudioApp>,

    /// Loudness, dynamics, stereo phase, and real-time beat/BPM telemetry
    pub peak_db_l: f32,
    pub peak_db_r: f32,
    pub rms_db: f32,
    pub lufs_momentary: f32,
    pub stereo_balance: f32,
    pub dynamic_range_db: f32,
    pub phase_correlation: f32,
    pub stereo_width_pct: f32,
    pub bass_energy: f32,
    pub mid_energy: f32,
    pub high_energy: f32,
    pub beat_pulse: f32,
    pub beat_phase: f32,
    pub beat_triggered: bool,
    pub estimated_bpm: f32,
    pub chorus_active: bool,
    pub chorus_intensity: f32,
}

impl Default for LiveVisualizerSnapshot {
    fn default() -> Self {
        Self {
            active_signal: false,
            paused: false,
            device_id: String::new(),
            device_name: "默认输出设备".to_string(),
            sample_rate: 48_000,
            bit_depth: 24,
            channels: 2,
            nyquist_hz: 24_000.0,
            audio_seq: 0,
            agc_gain: 1.0,
            spectrum_32: [0.0; 32],
            peaks_32: [0.0; 32],
            spectrum_64: [0.0; 64],
            peaks_64: [0.0; 64],
            spectrum_l_64: [0.0; 64],
            spectrum_r_64: [0.0; 64],
            peaks_l_64: [0.0; 64],
            peaks_r_64: [0.0; 64],
            radial_120: [0.0; 120],
            wave_l: vec![0.0; 192],
            wave_r: vec![0.0; 192],
            soundstage_lr: vec![[0.0, 0.0]; 256],
            soundstage_band_pts: Vec::new(),
            inst_spectrum_db: vec![-110.0; 256],
            peak_envelope_db: vec![-110.0; 256],
            inst_spectrum_low24_db: vec![-110.0; 256],
            peak_envelope_low24_db: vec![-110.0; 256],
            tier_code: "waiting".to_string(),
            verdict_title: "等待音频".to_string(),
            estimated_bitrate: "-".to_string(),
            confidence_pct: 0,
            forensic_notes: "开始播放后将实时采样输出信号，分析有效频谱上限、MDCT 子带连续度与量化位深特征。".to_string(),
            cutoff_hz: 0.0,
            inst_cutoff_hz: 0.0,
            brickwall_drop_db: 0.0,
            has_brickwall_cut: false,
            mdct_hole_pct: 0.0,
            detected_bit_grid: "-".to_string(),
            clip_count: 0,
            analyzed_frames: 0,
            auto_reset_silence: true,
            active_apps: Vec::new(),
            peak_db_l: -96.0,
            peak_db_r: -96.0,
            rms_db: -96.0,
            lufs_momentary: -70.0,
            stereo_balance: 0.0,
            dynamic_range_db: 0.0,
            phase_correlation: 1.0,
            stereo_width_pct: 0.0,
            bass_energy: 0.0,
            mid_energy: 0.0,
            high_energy: 0.0,
            beat_pulse: 0.0,
            beat_phase: 0.0,
            beat_triggered: false,
            estimated_bpm: 120.0,
            chorus_active: false,
            chorus_intensity: 0.0,
        }
    }
}

pub const SPECTRUM_FREQS: [f32; 32] = [
    31.0, 39.0, 50.0, 63.0, 79.0, 100.0, 126.0, 158.0, 200.0, 251.0, 316.0, 398.0, 501.0, 631.0,
    794.0, 1000.0, 1259.0, 1585.0, 1995.0, 2512.0, 3162.0, 3981.0, 5012.0, 6310.0, 7943.0, 10000.0,
    11800.0, 13500.0, 15200.0, 17000.0, 18500.0, 20000.0,
];

/// Radix-2 Cooley-Tukey in-place complex FFT (`n` must be a power of two).
pub fn fft_radix2_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -2.0 * PI / (len as f32);
        let (wlen_sin, wlen_cos) = ang.sin_cos();
        let mut i = 0usize;
        while i < n {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;

                let next_wr = wr * wlen_cos - wi * wlen_sin;
                wi = wr * wlen_sin + wi * wlen_cos;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// 4-term Blackman-Harris window (-92 dB sidelobe suppression)
pub fn build_blackman_harris_window(n: usize) -> Vec<f32> {
    if n <= 1 {
        return vec![1.0; n];
    }
    let denom = (n - 1) as f32;
    (0..n)
        .map(|i| {
            let x = (i as f32) / denom;
            0.35875 - 0.48829 * (2.0 * PI * x).cos() + 0.14128 * (4.0 * PI * x).cos()
                - 0.01168 * (6.0 * PI * x).cos()
        })
        .collect()
}

pub fn compute_fft_dbfs(samples: &[f32], window: &[f32], re: &mut [f32], im: &mut [f32]) -> Vec<f32> {
    let n = window.len();
    if n < 2 || !n.is_power_of_two() || samples.len() < n || re.len() < n || im.len() < n {
        return vec![-110.0; (n / 2).max(1)];
    }
    let mut mean = 0.0f32;
    for &s in &samples[..n] {
        if s.is_finite() {
            mean += s;
        }
    }
    mean /= n as f32;
    for i in 0..n {
        let s = if samples[i].is_finite() {
            samples[i] - mean
        } else {
            0.0
        };
        re[i] = s * window[i];
        im[i] = 0.0;
    }
    fft_radix2_in_place(&mut re[..n], &mut im[..n]);

    let half = n / 2;
    let norm = 1.0 / (0.179_375 * (n as f32));
    let mut out = Vec::with_capacity(half);
    for k in 0..half {
        let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * norm;
        let db = 20.0 * mag.max(3.162e-6).log10();
        out.push(db.clamp(-110.0, 0.0));
    }
    out
}

pub fn estimate_cutoff_from_bins(bins_db: &[f32], nyquist_hz: f32) -> (f32, f32, bool) {
    let n = bins_db.len();
    if n < 32 || nyquist_hz <= 1000.0 {
        return (0.0, 0.0, false);
    }
    let hz_per_bin = nyquist_hz / (n as f32);
    let r0 = ((5500.0 / hz_per_bin) as usize).min(n - 4);
    let r1 = ((10_500.0 / hz_per_bin) as usize).clamp(r0 + 1, n);

    // Sub-band peak envelope across 5.5–10.5 kHz so both broadband mixes and sparse harmonic
    // instruments yield an accurate upper-mid reference level (while silence stays -110 dB).
    let span = r1 - r0;
    let sub_cnt = 8usize.min(span).max(1);
    let mut env_sum = 0.0f32;
    let mut ref_peak = -110.0f32;
    for s in 0..sub_cnt {
        let s0 = r0 + (s * span) / sub_cnt;
        let s1 = (r0 + ((s + 1) * span) / sub_cnt).clamp(s0 + 1, r1);
        let sub_max = bins_db[s0..s1].iter().copied().fold(-110.0f32, f32::max);
        env_sum += sub_max;
        ref_peak = ref_peak.max(sub_max);
    }
    let ref_avg = env_sum / (sub_cnt as f32);

    if ref_avg < -94.0 {
        return (0.0, 0.0, false);
    }

    let active_thresh = (ref_avg - 38.0).clamp(-98.0, -50.0);
    let min_bin = ((4000.0 / hz_per_bin) as usize).min(n - 3);
    let mut cutoff_bin = min_bin;
    for b in (min_bin..(n - 1)).rev() {
        let neigh = bins_db[b.saturating_sub(1)].max(bins_db[(b + 1).min(n - 1)]);
        let local_support = 0.65 * bins_db[b] + 0.35 * neigh;
        if bins_db[b] >= active_thresh && local_support >= active_thresh - 14.0 {
            cutoff_bin = b;
            break;
        }
    }

    let cutoff_hz = ((cutoff_bin + 1) as f32) * hz_per_bin;
    let below_span = ((1050.0 / hz_per_bin).ceil() as usize).max(2);
    let below_0 = cutoff_bin.saturating_sub(below_span);
    let below_1 = (cutoff_bin + 1).min(n);
    let pre_span = ((1350.0 / hz_per_bin).ceil() as usize).max(3);
    let pre_0 = below_0.saturating_sub(pre_span);
    let pre_1 = below_0;
    let above_0 = (cutoff_bin + 2).min(n);
    // Span ~1.4 kHz above cutoff so sparse high-pitched acoustic harmonics (e.g. C6–E6 piano notes
    // spaced 1.0–1.3 kHz apart) are included in the upper window rather than mistaking an inter-harmonic
    // valley for a codec lowpass stopband, while genuine 128k–320k lowpass stopbands stay flat at floor.
    let above_1 = (cutoff_bin + 2 + ((1400.0 / hz_per_bin).ceil() as usize).max(3)).min(n);

    let mut below_peak = ref_avg;
    let below_lvl = if below_1 > below_0 {
        let slice = &bins_db[below_0..below_1];
        let mean = slice.iter().sum::<f32>() / (slice.len() as f32);
        let peak = slice.iter().copied().fold(-110.0f32, f32::max);
        below_peak = peak;
        0.55 * peak + 0.45 * mean
    } else {
        ref_avg
    };
    let pre_lvl = if pre_1 > pre_0 {
        let slice = &bins_db[pre_0..pre_1];
        let mean = slice.iter().sum::<f32>() / (slice.len() as f32);
        let peak = slice.iter().copied().fold(-110.0f32, f32::max);
        0.55 * peak + 0.45 * mean
    } else {
        below_lvl
    };
    let above_lvl = if above_1 > above_0 {
        let slice = &bins_db[above_0..above_1];
        let mean = slice.iter().sum::<f32>() / (slice.len() as f32);
        let peak = slice.iter().copied().fold(-110.0f32, f32::max);
        0.55 * peak + 0.45 * mean
    } else {
        below_lvl
    };

    let pre_drop = (pre_lvl - below_lvl).max(0.0);
    let drop_db = (below_lvl - above_lvl).max(0.0);
    // True codec lowpass brickwall requires:
    // 1. Sharp >=14.5 dB stopband cliff below Nyquist with a clear filter knee (`drop_db >= pre_drop * 1.55 + 8.5`)
    //    so real-world pink-tilted (-6 dB/oct) 128k–320k music is caught accurately while steady natural acoustic
    //    slopes do not false-trigger.
    // 2. Passband corner clearance: either standard level (`below_peak >= -64.0`, `below_lvl >= -69.5`) so faint
    //    `-72..-76 dBFS` acoustic/piano overtones decaying into a `-95 dBFS` 16-bit dither floor (`~21 dB` drop)
    //    never false-trigger, OR digitally attenuated stream (`above_lvl <= -102.0` & `drop_db >= 28.5` where
    //    both passband and stopband were scaled down together by a volume slider).
    // 3. Cutoff in codec lowpass range (`>= 13.2 kHz` for 96–320 kbps codecs, or `10.8..13.2 kHz` only when
    //    a hard `>= 18 dB` lowpass shelf is present).
    let corner_ref = ref_avg.max(ref_peak);
    let standard_corner_ok = below_peak >= (corner_ref - 34.0).clamp(-90.0, -64.0)
        && below_lvl >= (corner_ref - 38.0).clamp(-94.0, -69.5);
    let attenuated_corner_ok = below_peak >= (ref_avg - 18.0).max(-88.0)
        && below_lvl >= (ref_avg - 24.0).max(-92.0)
        && above_lvl <= -102.0
        && drop_db >= 28.5;
    let has_brickwall = drop_db >= 14.5
        && drop_db >= pre_drop * 1.55 + 8.5
        && cutoff_hz >= 10_800.0
        && cutoff_hz < (nyquist_hz - 420.0)
        && (standard_corner_ok || attenuated_corner_ok)
        && (cutoff_hz >= 13_200.0
            || (drop_db >= 18.0 && (below_lvl >= -60.0 || attenuated_corner_ok)));

    (
        (cutoff_hz * 10.0).round() / 10.0,
        (drop_db * 10.0).round() / 10.0,
        has_brickwall,
    )
}

pub fn measure_mdct_subband_holes(raw_fft_db: &[f32], nyquist_hz: f32) -> f32 {
    let n = raw_fft_db.len();
    if n < 512 || nyquist_hz < 20_000.0 {
        return 0.0;
    }
    let hz_per_bin = nyquist_hz / (n as f32);
    let start_bin = ((13_000.0 / hz_per_bin) as usize).min(n - 32);
    let end_bin = ((19_000.0 / hz_per_bin) as usize).clamp(start_bin + 24, n);
    let span = end_bin - start_bin;
    let num_bands = 24usize;
    let step = (span / num_bands).max(1);

    let mut band_avg = [0.0f32; 24];
    for m in 0..num_bands {
        let b0 = start_bin + m * step;
        let b1 = (b0 + step).min(end_bin);
        let s: f32 = raw_fft_db[b0..b1].iter().sum();
        band_avg[m] = s / ((b1 - b0).max(1) as f32);
    }

    let mut holes = 0usize;
    let mut evaluated = 0usize;
    for m in 1..(num_bands - 1) {
        let neigh_max = band_avg[m - 1].max(band_avg[m + 1]);
        if neigh_max > -76.0 {
            evaluated += 1;
            if (neigh_max - band_avg[m]) > 18.5 {
                holes += 1;
            }
        }
    }

    if evaluated == 0 {
        0.0
    } else {
        ((holes as f32) / (evaluated as f32) * 100.0).clamp(0.0, 100.0)
    }
}

pub struct ForensicAccumulator {
    pub sample_rate: u32,
    fft_size: usize,
    window: Vec<f32>,
    fft_re: Vec<f32>,
    fft_im: Vec<f32>,
    pub peak_env_db: Vec<f32>,
    pub smooth_inst_db: Vec<f32>,
    pub peak_env_low24_db: Vec<f32>,
    pub smooth_inst_low24_db: Vec<f32>,
    pub analyzed_frames: u64,
    pub mdct_hole_ema: f32,
    pub mdct_frames: u64,
    pub clip_count: u64,
    grid16_hits: u64,
    grid24_hits: u64,
    grid_total: u64,
}

impl ForensicAccumulator {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let fft_size = if sr > 50_000 { 8192 } else { 4096 };
        let window = build_blackman_harris_window(fft_size);
        Self {
            sample_rate: sr,
            fft_size,
            window,
            fft_re: vec![0.0; fft_size],
            fft_im: vec![0.0; fft_size],
            peak_env_db: vec![-110.0; 256],
            smooth_inst_db: vec![-110.0; 256],
            peak_env_low24_db: vec![-110.0; 256],
            smooth_inst_low24_db: vec![-110.0; 256],
            analyzed_frames: 0,
            mdct_hole_ema: 0.0,
            mdct_frames: 0,
            clip_count: 0,
            grid16_hits: 0,
            grid24_hits: 0,
            grid_total: 0,
        }
    }

    pub fn fft_len(&self) -> usize {
        self.fft_size
    }

    pub fn reset(&mut self) {
        self.peak_env_db.fill(-110.0);
        self.smooth_inst_db.fill(-110.0);
        self.peak_env_low24_db.fill(-110.0);
        self.smooth_inst_low24_db.fill(-110.0);
        self.analyzed_frames = 0;
        self.mdct_hole_ema = 0.0;
        self.mdct_frames = 0;
        self.clip_count = 0;
        self.grid16_hits = 0;
        self.grid24_hits = 0;
        self.grid_total = 0;
    }

    pub fn observe_pcm_samples(&mut self, samples_lr: &[[f32; 2]]) {
        for &[l, r] in samples_lr.iter().step_by(3) {
            if l.abs() >= 0.9995 || r.abs() >= 0.9995 {
                self.clip_count += 1;
            }
            let x = l.abs();
            if x > 0.002 && x < 0.98 {
                self.grid_total += 1;
                let s16 = x * 32_768.0;
                if (s16 - s16.round()).abs() < 1.2e-3 {
                    self.grid16_hits += 1;
                }
                let s24 = x * 8_388_608.0;
                if (s24 - s24.round()).abs() < 2.5e-2 {
                    self.grid24_hits += 1;
                }
            }
        }
    }

    pub fn integer_grid_tier(&self) -> Option<u8> {
        if self.grid_total < 200 {
            return None;
        }
        let r16 = (self.grid16_hits as f64) / (self.grid_total as f64);
        let r24 = (self.grid24_hits as f64) / (self.grid_total as f64);
        if r16 > 0.96 {
            Some(16)
        } else if r24 > 0.92 {
            Some(24)
        } else {
            None
        }
    }

    pub fn detected_bit_grid_label(&self) -> String {
        if self.grid_total < 200 {
            return "采样中".to_string();
        }
        match self.integer_grid_tier() {
            Some(16) => "16-bit PCM".to_string(),
            Some(24) => "24-bit PCM".to_string(),
            _ => "24/32-bit Float".to_string(),
        }
    }

    pub fn process_fft_window(&mut self, mono_window: &[f32]) -> (Vec<f32>, f32) {
        let raw_bins = compute_fft_dbfs(
            mono_window,
            &self.window,
            &mut self.fft_re,
            &mut self.fft_im,
        );
        let half = raw_bins.len();
        let bins_per_bucket = (half / 256).max(1);
        let mut disp = vec![-110.0f32; 256];
        for b in 0..256 {
            let start = b * bins_per_bucket;
            let end = ((b + 1) * bins_per_bucket).min(half);
            let mut mx = -110.0f32;
            for &v in &raw_bins[start..end] {
                if v > mx {
                    mx = v;
                }
            }
            disp[b] = mx;
            if mx > self.smooth_inst_db[b] {
                self.smooth_inst_db[b] = self.smooth_inst_db[b] * 0.32 + mx * 0.68;
            } else {
                self.smooth_inst_db[b] = self.smooth_inst_db[b] * 0.74 + mx * 0.26;
            }
        }

        let nyquist = (self.sample_rate as f32) * 0.5;
        let low_cap_hz = nyquist.min(24_000.0);
        let low_half = (((low_cap_hz / nyquist.max(1.0)) * (half as f32)).round() as usize)
            .clamp(32.min(half), half);
        let mut disp_low24 = vec![-110.0f32; 256];
        for b in 0..256 {
            let s_f = (b as f32 / 256.0) * (low_half as f32);
            let e_f = ((b + 1) as f32 / 256.0) * (low_half as f32);
            let start = (s_f.floor() as usize).min(low_half.saturating_sub(1));
            let end = (e_f.ceil() as usize).clamp(start + 1, low_half);
            let mut mx = -110.0f32;
            for &v in &raw_bins[start..end] {
                if v > mx {
                    mx = v;
                }
            }
            disp_low24[b] = mx;
            if mx > self.smooth_inst_low24_db[b] {
                self.smooth_inst_low24_db[b] = self.smooth_inst_low24_db[b] * 0.32 + mx * 0.68;
            } else {
                self.smooth_inst_low24_db[b] = self.smooth_inst_low24_db[b] * 0.74 + mx * 0.26;
            }
        }

        let hz_per_disp = nyquist / 256.0;

        let mid_b0 = ((600.0 / hz_per_disp) as usize).min(255);
        let mid_b1 = ((6500.0 / hz_per_disp) as usize).clamp(mid_b0 + 1, 256);
        let mid_max = disp[mid_b0..mid_b1].iter().copied().fold(-110.0f32, f32::max);

        let presence_b0 = ((4500.0 / hz_per_disp) as usize).min(255);
        let presence_b1 = ((11_500.0 / hz_per_disp) as usize).clamp(presence_b0 + 1, 256);
        let presence_max = disp[presence_b0..presence_b1]
            .iter()
            .copied()
            .fold(-110.0f32, f32::max);

        let inst_cutoff = estimate_cutoff_from_bins(&disp, nyquist).0;

        if mid_max > -86.0 && presence_max > (mid_max - 36.0).max(-98.0) {
            self.analyzed_frames += 1;
            for b in 0..256 {
                let decayed = (self.peak_env_db[b] - 0.012).max(-110.0);
                self.peak_env_db[b] = decayed.max(disp[b]);
                let decayed_low = (self.peak_env_low24_db[b] - 0.012).max(-110.0);
                self.peak_env_low24_db[b] = decayed_low.max(disp_low24[b]);
            }

            let hf_b0 = ((10_000.0 / hz_per_disp) as usize).min(255);
            let hf_b1 = ((16_000.0 / hz_per_disp) as usize).clamp(hf_b0 + 1, 256);
            let hf_max = disp[hf_b0..hf_b1].iter().copied().fold(-110.0f32, f32::max);

            if hf_max > (mid_max - 40.0).max(-96.0) && nyquist >= 20_000.0 {
                let hole_ratio = measure_mdct_subband_holes(&raw_bins, nyquist);
                self.mdct_frames += 1;
                if self.mdct_frames == 1 {
                    self.mdct_hole_ema = hole_ratio;
                } else {
                    self.mdct_hole_ema = self.mdct_hole_ema * 0.90 + hole_ratio * 0.10;
                }
            }
        }

        (self.smooth_inst_db.clone(), inst_cutoff)
    }

    pub fn evaluate_verdict(&self) -> (String, String, String, u8, String, f32, f32, bool) {
        let nyquist = (self.sample_rate as f32) * 0.5;
        if self.analyzed_frames < 4 {
            return (
                "analyzing".to_string(),
                "分析中...".to_string(),
                "--".to_string(),
                ((self.analyzed_frames * 15) as u8).min(45),
                "等待音频瞬态包络".to_string(),
                0.0,
                0.0,
                false,
            );
        }

        let (cutoff_hz, cliff_drop_db, has_brickwall) =
            estimate_cutoff_from_bins(&self.peak_env_db, nyquist);
        let conf = (38.0 + (self.analyzed_frames as f32).sqrt() * 8.5)
            .round()
            .clamp(42.0, 98.0) as u8;
        let holes = self.mdct_hole_ema;

        if nyquist > 26_000.0 && cutoff_hz >= 25_200.0 && holes < 26.0 {
            let notes = format!("有效频宽 {:.1} kHz · 空洞 {:.1}%", cutoff_hz / 1000.0, holes);
            return (
                "hires_lossless".to_string(),
                "高解析度无损".to_string(),
                "~2,200–4,800+ kbps".to_string(),
                conf,
                notes,
                cutoff_hz,
                cliff_drop_db,
                has_brickwall,
            );
        }

        let cd_lossless_floor = if nyquist <= 22_100.0 {
            21_350.0
        } else {
            21_750.0
        };

        if cutoff_hz >= cd_lossless_floor && holes < 28.0 {
            if cutoff_hz >= 23_150.0 {
                let extra = if self.sample_rate <= 48_000 {
                    " · 48k 上限"
                } else {
                    ""
                };
                let notes = format!(
                    "有效频宽 {:.1} kHz · 空洞 {:.1}%{}",
                    cutoff_hz / 1000.0,
                    holes,
                    extra
                );
                return (
                    "lossless_48k".to_string(),
                    "无损音频".to_string(),
                    "~1,150–2,300 kbps".to_string(),
                    conf,
                    notes,
                    cutoff_hz,
                    cliff_drop_db,
                    has_brickwall,
                );
            } else {
                let notes = format!("有效频宽 {:.1} kHz · 空洞 {:.1}%", cutoff_hz / 1000.0, holes);
                return (
                    "lossless_cd".to_string(),
                    "CD 无损".to_string(),
                    "~800–1,411 kbps".to_string(),
                    conf,
                    notes,
                    cutoff_hz,
                    cliff_drop_db,
                    has_brickwall,
                );
            }
        }

        // Guard against false-positive lossy verdicts on soft piano / vocal / acoustic intros:
        // When there is NO steep codec lowpass brickwall (`!has_brickwall` & `holes < 18%`), or when
        // an exact integer lossless PCM grid is confirmed on a sub-10.8 kHz tonal passage, do NOT
        // misclassify natural instrument harmonic rolloff as low-bitrate lossy compression!
        let int_grid = self.integer_grid_tier();
        let is_gentle_acoustic_rolloff = (!has_brickwall && holes < 18.0)
            || (cutoff_hz < 10_800.0 && int_grid.is_some() && holes < 12.0);

        if is_gentle_acoustic_rolloff {
            // Near 20 kHz (19.65..21.75 kHz), only treat as AAC-256k/MP3-320k shelf if a clear >=11.5 dB
            // shelf exists without an exact integer PCM lossless grid.
            let likely_20k_lossy_shelf =
                cutoff_hz >= 19_650.0 && cliff_drop_db >= 11.5 && int_grid.is_none();
            if !likely_20k_lossy_shelf {
                if let Some(bits) = int_grid {
                    let est_br = if bits >= 24 {
                        "~1,100–2,300 kbps".to_string()
                    } else {
                        "~700–1,411 kbps".to_string()
                    };
                    let notes = format!("{bits}-bit PCM · 声学自然滚降");
                    return (
                        "lossless_acoustic".to_string(),
                        "无损 PCM".to_string(),
                        est_br,
                        conf.clamp(56, 82),
                        notes,
                        cutoff_hz,
                        cliff_drop_db,
                        false,
                    );
                } else {
                    let notes = format!("自然滚降 {:.1} kHz · 待宽频瞬态", cutoff_hz / 1000.0);
                    return (
                        "narrowband_analyzing".to_string(),
                        "声学段落".to_string(),
                        "分析中".to_string(),
                        conf.min(58),
                        notes,
                        cutoff_hz,
                        cliff_drop_db,
                        false,
                    );
                }
            }
        }

        if cutoff_hz >= 19_650.0 {
            let notes = format!("高频截断 {:.1} kHz · 落差 {:.1} dB", cutoff_hz / 1000.0, cliff_drop_db);
            return (
                "lossy_high".to_string(),
                "高码率有损".to_string(),
                "~256–320 kbps".to_string(),
                conf,
                notes,
                cutoff_hz,
                cliff_drop_db,
                has_brickwall,
            );
        }

        if cutoff_hz >= 18_300.0 {
            let notes = format!("高频截断 {:.1} kHz · 落差 {:.1} dB", cutoff_hz / 1000.0, cliff_drop_db);
            return (
                "lossy_mid".to_string(),
                "中等有损".to_string(),
                "~192–256 kbps".to_string(),
                conf,
                notes,
                cutoff_hz,
                cliff_drop_db,
                has_brickwall,
            );
        }

        if cutoff_hz >= 16_600.0 {
            let notes = format!("砖墙截断 {:.1} kHz · 落差 {:.1} dB", cutoff_hz / 1000.0, cliff_drop_db);
            return (
                "lossy_mid".to_string(),
                "标准有损".to_string(),
                "~128–192 kbps".to_string(),
                conf,
                notes,
                cutoff_hz,
                cliff_drop_db,
                has_brickwall,
            );
        }

        let notes = format!("砖墙截断 {:.1} kHz · 落差 {:.1} dB", cutoff_hz / 1000.0, cliff_drop_db);
        (
            "lossy_low".to_string(),
            "低码率有损".to_string(),
            "≤128 kbps".to_string(),
            conf,
            notes,
            cutoff_hz,
            cliff_drop_db,
            has_brickwall,
        )
    }
}

fn extract_m3u8_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let quoted_pat = format!("{key}=\"");
    if let Some(pos) = line.find(&quoted_pat) {
        let rest = &line[pos + quoted_pat.len()..];
        let end = rest.find('"')?;
        return Some(&rest[..end]);
    }
    let bare_pat = format!("{key}=");
    if let Some(pos) = line.find(&bare_pat) {
        let rest = &line[pos + bare_pat.len()..];
        let end = rest.find(',').unwrap_or(rest.len());
        return Some(rest[..end].trim());
    }
    None
}

pub fn parse_enhanced_hls_variants(
    m3u8: &str,
    lossless_enabled: bool,
    streaming_quality: i64,
    atmos_setting: i64,
) -> Option<StreamAudioSpecs> {
    parse_enhanced_hls_variants_with_endpoint(
        m3u8,
        lossless_enabled,
        streaming_quality,
        atmos_setting,
        true,
    )
}

fn json_u32_flexible(v: &Value) -> Option<u32> {
    v.as_u64()
        .map(|n| n as u32)
        .or_else(|| v.as_f64().filter(|f| *f > 0.0).map(|f| f.round() as u32))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
}

fn parse_sr_bd_from_group_id(group_id: &str) -> (Option<u32>, Option<u16>) {
    let mut sr: Option<u32> = None;
    let mut bd: Option<u16> = None;
    for part in group_id.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(n) = part.parse::<u32>() {
            if matches!(n, 44_100 | 48_000 | 88_200 | 96_000 | 176_400 | 192_000 | 384_000) {
                sr = Some(sr.map_or(n, |cur| cur.max(n)));
            } else if matches!(n, 16 | 24 | 32) && sr.is_some() {
                bd = Some(n as u16);
            }
        }
    }
    (sr, bd)
}

pub fn enrich_stream_specs_with_live_and_traits(
    specs: Option<StreamAudioSpecs>,
    live_sr: Option<u32>,
    live_bd: Option<u16>,
    live_fmt: Option<&str>,
    has_hires_trait: bool,
    lossless_enabled: bool,
    streaming_quality: i64,
    atmos_setting: i64,
) -> Option<StreamAudioSpecs> {
    let mut sp = match specs {
        Some(s) => s,
        None => {
            let sr = live_sr.filter(|&v| v > 0)?;
            let is_aac = live_fmt.is_some_and(|f| f.eq_ignore_ascii_case("aac"));
            let bd = if is_aac { None } else { Some(live_bd.unwrap_or(24)) };
            let pcm = bd.map(|b| (sr * (b as u32) * 2) / 1000);
            let tier_label = if is_aac {
                "高质量 AAC".to_string()
            } else if sr > 48_000 {
                "Hi-Res 无损".to_string()
            } else {
                "无损 Lossless".to_string()
            };
            StreamAudioSpecs {
                codec: if is_aac { "MP4A.40.2" } else { "ALAC" }.to_string(),
                codec_label: if is_aac {
                    "AAC-LC".to_string()
                } else {
                    "ALAC (Apple Lossless)".to_string()
                },
                tier_label,
                sample_rate_hz: sr,
                bit_depth: bd,
                channels: "2.0 立体声".to_string(),
                bitrate_kbps: if is_aac { 256 } else { pcm.map(|p| (p * 58) / 100).unwrap_or(1411) },
                peak_bitrate_kbps: if is_aac { 275 } else { pcm.map(|p| (p * 64) / 100).unwrap_or(1600) },
                uncompressed_pcm_kbps: pcm,
                compression_ratio_pct: None,
                atmos_fallback_reason: None,
                hires_catalog_trait: has_hires_trait,
                available_variants: Vec::new(),
            }
        }
    };

    if let Some(sr) = live_sr.filter(|&v| v > 0) {
        let is_aac = live_fmt.is_some_and(|f| f.eq_ignore_ascii_case("aac"));
        if sr != sp.sample_rate_hz || (!is_aac && sr > 48_000) {
            sp.sample_rate_hz = sr;
            if let Some(bd) = live_bd.filter(|&b| b >= 16) {
                sp.bit_depth = Some(bd);
            }
            if !is_aac && sp.codec.eq_ignore_ascii_case("ALAC") {
                sp.tier_label = if sr > 48_000 {
                    "Hi-Res 无损".to_string()
                } else {
                    "无损 Lossless".to_string()
                };
                if let Some(bd) = sp.bit_depth {
                    let pcm = (sr * (bd as u32) * 2) / 1000;
                    sp.uncompressed_pcm_kbps = Some(pcm);
                    if sp.bitrate_kbps > 0 && pcm > 0 {
                        if sr > 48_000 && sp.bitrate_kbps < 2200 {
                            sp.bitrate_kbps = (pcm * 58) / 100;
                            sp.peak_bitrate_kbps = (pcm * 64) / 100;
                        }
                        sp.compression_ratio_pct =
                            Some(((sp.bitrate_kbps as f32 / pcm as f32) * 1000.0).round() / 10.0);
                    }
                }
            }
        }
    }

    if has_hires_trait {
        sp.hires_catalog_trait = true;
        if lossless_enabled
            && streaming_quality >= 20
            && atmos_setting != 20
            && sp.codec.eq_ignore_ascii_case("ALAC")
        {
            sp.tier_label = "Hi-Res 无损".to_string();
            if sp.bit_depth.is_none() {
                sp.bit_depth = Some(24);
            }
        }
    }

    Some(sp)
}

pub fn parse_enhanced_hls_variants_with_endpoint(
    m3u8: &str,
    lossless_enabled: bool,
    streaming_quality: i64,
    atmos_setting: i64,
    endpoint_spatial_ready: bool,
) -> Option<StreamAudioSpecs> {
    let mut asset_meta: HashMap<String, Value> = HashMap::new();
    let mut asset_meta_by_gid: HashMap<String, Value> = HashMap::new();
    for line in m3u8.lines() {
        if line.contains("com.apple.hls.audioAssetMetadata") {
            if let Some(b64) = extract_m3u8_attr(line, "VALUE") {
                if let Ok(decoded) = general_purpose::STANDARD.decode(b64) {
                    if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&decoded) {
                        for (k, v) in map {
                            if let Some(gid) = v.get("GROUP-ID").and_then(Value::as_str) {
                                let new_sr = v.get("SAMPLE-RATE").and_then(json_u32_flexible).unwrap_or(0);
                                let prev_sr = asset_meta_by_gid
                                    .get(gid)
                                    .and_then(|e| e.get("SAMPLE-RATE"))
                                    .and_then(json_u32_flexible)
                                    .unwrap_or(0);
                                if new_sr >= prev_sr {
                                    asset_meta_by_gid.insert(gid.to_string(), v.clone());
                                }
                            }
                            asset_meta.insert(k, v);
                        }
                    }
                }
            }
        }
    }

    let mut media_groups: HashMap<String, (Option<u32>, Option<u16>, String)> = HashMap::new();
    for line in m3u8.lines() {
        if line.starts_with("#EXT-X-MEDIA:") {
            if let Some(gid) = extract_m3u8_attr(line, "GROUP-ID") {
                let (gid_sr, gid_bd) = parse_sr_bd_from_group_id(gid);
                let sr = extract_m3u8_attr(line, "SAMPLE-RATE")
                    .and_then(|s| s.parse::<u32>().ok())
                    .or(gid_sr);
                let bd = extract_m3u8_attr(line, "BIT-DEPTH")
                    .and_then(|s| s.parse::<u16>().ok())
                    .or(gid_bd);
                let ch = extract_m3u8_attr(line, "CHANNELS")
                    .unwrap_or("2")
                    .to_string();
                let replace = match media_groups.get(gid) {
                    Some((prev_sr, _, _)) => sr.unwrap_or(0) >= prev_sr.unwrap_or(0),
                    None => true,
                };
                if replace {
                    media_groups.insert(gid.to_string(), (sr, bd, ch));
                }
            }
        }
    }

    let mut variants: Vec<HlsStreamVariant> = Vec::new();
    for line in m3u8.lines() {
        if !line.starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let group_id = extract_m3u8_attr(line, "AUDIO")
            .unwrap_or_default()
            .to_string();
        if group_id.ends_with("-binaural") || group_id.ends_with("-downmix") {
            continue;
        }

        let peak_bps = extract_m3u8_attr(line, "BANDWIDTH")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let avg_bps = extract_m3u8_attr(line, "AVERAGE-BANDWIDTH")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(peak_bps);
        let codecs_raw = extract_m3u8_attr(line, "CODECS").unwrap_or("mp4a.40.2");
        let variant_id = extract_m3u8_attr(line, "STABLE-VARIANT-ID").unwrap_or("");

        let (mut sr, mut bd, mut ch) = media_groups
            .get(&group_id)
            .cloned()
            .unwrap_or((None, None, "2".to_string()));
        if sr.is_none() {
            sr = extract_m3u8_attr(line, "SAMPLE-RATE").and_then(|s| s.parse::<u32>().ok());
        }
        if bd.is_none() {
            bd = extract_m3u8_attr(line, "BIT-DEPTH").and_then(|s| s.parse::<u16>().ok());
        }

        if let Some(meta_entry) = asset_meta
            .get(variant_id)
            .or_else(|| asset_meta_by_gid.get(&group_id))
        {
            if let Some(msr) = meta_entry.get("SAMPLE-RATE").and_then(json_u32_flexible) {
                sr = Some(sr.map_or(msr, |cur| cur.max(msr)));
            }
            if bd.is_none() {
                bd = meta_entry
                    .get("BIT-DEPTH")
                    .and_then(json_u32_flexible)
                    .map(|n| n as u16);
            }
            if let Some(c_str) = meta_entry.get("CHANNEL-COUNT").and_then(Value::as_str) {
                if ch == "2" && c_str != "2" {
                    ch = c_str.to_string();
                }
            }
        }
        let (gid_sr, gid_bd) = parse_sr_bd_from_group_id(&group_id);
        if let Some(gsr) = gid_sr {
            sr = Some(sr.map_or(gsr, |cur| cur.max(gsr)));
        }
        if bd.is_none() {
            bd = gid_bd;
        }

        let is_alac = codecs_raw.eq_ignore_ascii_case("alac");
        let is_atmos = codecs_raw.contains("ec-3")
            || codecs_raw.contains("ac-4")
            || group_id.contains("atmos");

        let (codec_label, tier_label, default_sr) = if is_alac {
            let sr_val = sr.unwrap_or(44_100);
            if sr_val > 48_000 {
                (
                    "ALAC (Apple Lossless)".to_string(),
                    "Hi-Res 无损".to_string(),
                    sr_val,
                )
            } else {
                (
                    "ALAC (Apple Lossless)".to_string(),
                    "无损 Lossless".to_string(),
                    sr_val,
                )
            }
        } else if is_atmos {
            (
                "Dolby Atmos (E-AC-3 JOC)".to_string(),
                "杜比全景声".to_string(),
                sr.unwrap_or(48_000),
            )
        } else if codecs_raw.contains("40.5") {
            (
                "HE-AAC".to_string(),
                "高效省流 AAC".to_string(),
                sr.unwrap_or(44_100),
            )
        } else {
            (
                "AAC-LC".to_string(),
                "高质量 AAC".to_string(),
                sr.unwrap_or(44_100),
            )
        };

        let is_hires = is_alac && default_sr > 48_000;
        let channels_pretty = if is_atmos || ch.contains("JOC") || ch == "16" {
            "16ch JOC 空间音频".to_string()
        } else if ch == "2" {
            "2.0 立体声".to_string()
        } else {
            format!("{ch} 声道")
        };

        variants.push(HlsStreamVariant {
            group_id,
            codec: codecs_raw.to_uppercase(),
            codec_label,
            tier_label,
            sample_rate_hz: Some(default_sr),
            bit_depth: bd,
            channels: channels_pretty,
            avg_bitrate_kbps: ((avg_bps + 500) / 1000) as u32,
            peak_bitrate_kbps: ((peak_bps + 500) / 1000) as u32,
            is_lossless: is_alac,
            is_hires,
            is_atmos,
        });
    }

    if variants.is_empty() {
        return None;
    }

    variants.sort_by(|a, b| {
        let rank_a = (
            a.is_hires as u8,
            a.is_lossless as u8,
            a.is_atmos as u8,
            a.avg_bitrate_kbps,
        );
        let rank_b = (
            b.is_hires as u8,
            b.is_lossless as u8,
            b.is_atmos as u8,
            b.avg_bitrate_kbps,
        );
        rank_b.cmp(&rank_a)
    });

    let has_atmos_variant = variants.iter().any(|v| v.is_atmos);
    let wants_atmos = atmos_setting == 20;
    let atmos_fallback_reason = if wants_atmos && has_atmos_variant && !endpoint_spatial_ready {
        Some(
            "当前输出设备未开启系统「空间音效」，播放服务已自动回退至立体声无损/母带解码。"
                .to_string(),
        )
    } else {
        None
    };

    let chosen = if wants_atmos && endpoint_spatial_ready && has_atmos_variant {
        variants
            .iter()
            .filter(|v| v.is_atmos)
            .max_by_key(|v| v.avg_bitrate_kbps)
            .unwrap()
    } else if lossless_enabled && streaming_quality >= 20 && variants.iter().any(|v| v.is_lossless) {
        variants
            .iter()
            .filter(|v| v.is_lossless)
            .max_by_key(|v| (v.sample_rate_hz.unwrap_or(0), v.avg_bitrate_kbps))
            .unwrap()
    } else if lossless_enabled && streaming_quality >= 15 && variants.iter().any(|v| v.is_lossless) {
        variants
            .iter()
            .filter(|v| v.is_lossless && v.sample_rate_hz.unwrap_or(0) <= 48_000)
            .max_by_key(|v| v.avg_bitrate_kbps)
            .or_else(|| variants.iter().filter(|v| v.is_lossless).last())
            .unwrap()
    } else {
        variants
            .iter()
            .filter(|v| !v.is_lossless && !v.is_atmos)
            .max_by_key(|v| v.avg_bitrate_kbps)
            .unwrap_or(&variants[0])
    };

    let sr = chosen.sample_rate_hz.unwrap_or(44_100);
    let uncompressed_pcm_kbps = chosen.bit_depth.map(|bd| (sr * (bd as u32) * 2) / 1000);
    let compression_ratio_pct = uncompressed_pcm_kbps.and_then(|pcm| {
        if pcm > 0 && chosen.avg_bitrate_kbps > 0 {
            Some(((chosen.avg_bitrate_kbps as f32 / pcm as f32) * 1000.0).round() / 10.0)
        } else {
            None
        }
    });

    Some(StreamAudioSpecs {
        codec: chosen.codec.clone(),
        codec_label: chosen.codec_label.clone(),
        tier_label: chosen.tier_label.clone(),
        sample_rate_hz: sr,
        bit_depth: chosen.bit_depth,
        channels: chosen.channels.clone(),
        bitrate_kbps: chosen.avg_bitrate_kbps,
        peak_bitrate_kbps: chosen.peak_bitrate_kbps,
        uncompressed_pcm_kbps,
        compression_ratio_pct,
        atmos_fallback_reason,
        hires_catalog_trait: false,
        available_variants: variants,
    })
}

/// Splits stereo `(L, R)` samples into 5 frequency bands (Low -> High) using cascaded 1-pole
/// Linkwitz crossover filters at `160 Hz / 500 Hz / 2000 Hz / 6000 Hz`, returning `[l, r, band_idx]`
/// (`0 = Bass`, `1 = Low-Mid`, `2 = Mid`, `3 = High-Mid`, `4 = Treble`) for true per-band Soundstage!
pub fn split_stereo_5band_soundstage(stereo_lr: &[[f32; 2]], sample_rate: u32) -> Vec<[f32; 3]> {
    let n = stereo_lr.len();
    if n < 8 {
        return Vec::new();
    }
    let sr = (sample_rate.max(8_000)) as f32;
    let alpha = |fc: f32| -> f32 {
        let clamped = fc.min(sr * 0.42);
        1.0 - (-2.0 * PI * clamped / sr).exp()
    };
    let a0 = alpha(160.0);
    let a1 = alpha(500.0);
    let a2 = alpha(2000.0);
    let a3 = alpha(6000.0);

    let mut lp0 = [0.0f32; 2];
    let mut lp1 = [0.0f32; 2];
    let mut lp2 = [0.0f32; 2];
    let mut lp3 = [0.0f32; 2];

    // Gentle perceptual tilt so upper-mid/treble stereo details remain crisp alongside bass
    const BAND_TILT: [f32; 5] = [0.88, 1.04, 1.18, 1.42, 1.78];

    // Warm up filter state on leading samples so DC/transient settling doesn't skew points
    let warmup = (n / 5).min(40);
    let stride = if n >= 200 { 4 } else if n >= 96 { 2 } else { 1 };
    let mut out = Vec::with_capacity(((n - warmup) / stride + 1) * 5);

    for (idx, &[l, r]) in stereo_lr.iter().enumerate() {
        lp0[0] += a0 * (l - lp0[0]);
        lp0[1] += a0 * (r - lp0[1]);
        lp1[0] += a1 * (l - lp1[0]);
        lp1[1] += a1 * (r - lp1[1]);
        lp2[0] += a2 * (l - lp2[0]);
        lp2[1] += a2 * (r - lp2[1]);
        lp3[0] += a3 * (l - lp3[0]);
        lp3[1] += a3 * (r - lp3[1]);

        if idx < warmup || ((idx - warmup) % stride != 0) {
            continue;
        }
        let bands: [[f32; 2]; 5] = [
            [lp0[0], lp0[1]],
            [lp1[0] - lp0[0], lp1[1] - lp0[1]],
            [lp2[0] - lp1[0], lp2[1] - lp1[1]],
            [lp3[0] - lp2[0], lp3[1] - lp2[1]],
            [l - lp3[0], r - lp3[1]],
        ];
        for (b, &[bl, br]) in bands.iter().enumerate() {
            let g = BAND_TILT[b];
            let sl = (bl * g).clamp(-1.5, 1.5);
            let sr_s = (br * g).clamp(-1.5, 1.5);
            if sl.abs() + sr_s.abs() > 1.5e-4 {
                out.push([sl, sr_s, b as f32]);
            }
        }
    }
    out
}

pub fn compute_spectrum_32(samples: &[f32], sample_rate: f32) -> [f32; 32] {
    let mut out = [0.0f32; 32];
    let n = samples.len();
    if n < 64 || sample_rate <= 0.0 {
        return out;
    }

    let mut windowed = vec![0.0f32; n];
    let denom = (n - 1) as f32;
    for (i, &s) in samples.iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * PI * (i as f32) / denom).cos());
        windowed[i] = s * w;
    }

    let n_f = n as f32;
    for (band_idx, &freq) in SPECTRUM_FREQS.iter().enumerate() {
        if freq >= sample_rate * 0.49 {
            out[band_idx] = 0.0;
            continue;
        }
        let omega = 2.0 * PI * freq / sample_rate;
        let coeff = 2.0 * omega.cos();
        let mut s_prev = 0.0f32;
        let mut s_prev2 = 0.0f32;
        for &x in &windowed {
            let s = x + coeff * s_prev - s_prev2;
            s_prev2 = s_prev;
            s_prev = s;
        }
        let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0);
        let mag = (power.sqrt() * 2.0) / n_f;
        let tilt = 1.0 + (band_idx as f32) * 0.055;
        let db = 20.0 * ((mag * tilt).max(1e-5)).log10();
        let norm = ((db + 58.0) / 52.0).clamp(0.0, 1.0);
        out[band_idx] = norm;
    }
    out
}

/// Fixed canonical visualization DSP sample rate (`48 kHz`).
/// All visualization outputs (spectra, oscilloscope, soundstage, bass/mid/high energy, beat/BPM)
/// derive from this single sample-rate-invariant, DC-free, AGC-normalized stream.
pub const CANONICAL_VIZ_SR: u32 = 48_000;
/// Power-of-two canonical stereo ring length (`8192` samples ≈ 170.7 ms @ 48 kHz).
pub const CANONICAL_RING_LEN: usize = 8192;
const CANONICAL_RING_MASK: usize = CANONICAL_RING_LEN - 1;
const SCOPE_WINDOW_SAMPLES: usize = 960; // Fixed 20.0 ms timebase @ 48 kHz
const SCOPE_SEARCH_SAMPLES: usize = 768; // 16.0 ms Schmitt trigger search window @ 48 kHz
const SCOPE_TOTAL_SAMPLES: usize = SCOPE_WINDOW_SAMPLES + SCOPE_SEARCH_SAMPLES;
const SOUNDSTAGE_XOVER_RING_LEN: usize = 256;
const SOUNDSTAGE_XOVER_RING_MASK: usize = SOUNDSTAGE_XOVER_RING_LEN - 1;

#[inline]
fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.88 {
        x
    } else {
        x.signum() * (0.88 + 0.12 * ((a - 0.88) / 0.12).tanh())
    }
}

#[derive(Clone, Copy, Debug)]
struct StereoBiquad64 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: [f64; 2],
    z2: [f64; 2],
}

impl StereoBiquad64 {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; 2],
            z2: [0.0; 2],
        }
    }

    fn from_coeffs(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: [0.0; 2],
            z2: [0.0; 2],
        }
    }

    fn butterworth_lowpass(sample_rate: u32, fc_hz: f64) -> Self {
        let sr = (sample_rate.max(8_000)) as f64;
        let fc = fc_hz.clamp(20.0, sr * 0.45);
        let w0 = std::f64::consts::TAU * (fc / sr);
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 * std::f64::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 - cos_w0) * 0.5) / a0;
        let b1 = (1.0 - cos_w0) / a0;
        let b2 = b0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha) / a0;
        Self::from_coeffs(b0, b1, b2, a1, a2)
    }

    #[inline]
    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }

    #[inline]
    fn process_stereo(&mut self, lr: [f32; 2]) -> [f32; 2] {
        let mut out = [0.0f32; 2];
        for ch in 0..2 {
            let x = if lr[ch].is_finite() { lr[ch] as f64 } else { 0.0 };
            let y = self.b0 * x + self.z1[ch];
            let next_z1 = self.b1 * x - self.a1 * y + self.z2[ch];
            let next_z2 = self.b2 * x - self.a2 * y;
            if y.is_finite() && next_z1.is_finite() && next_z2.is_finite() {
                self.z1[ch] = next_z1;
                self.z2[ch] = next_z2;
                out[ch] = y as f32;
            } else {
                self.z1[ch] = 0.0;
                self.z2[ch] = 0.0;
                out[ch] = 0.0;
            }
        }
        out
    }
}

/// Volume-independent Visualization AGC with hysteresis silence gate & dual-time-constant RMS tracking.
#[derive(Clone, Debug)]
struct VizAgc {
    gate_e_ema: f32,
    gate_open: bool,
    hold_remaining: u32,
    fast_rms_sq: f32,
    slow_rms_sq: f32,
    gain: f32,
}

impl VizAgc {
    const TARGET_RMS: f32 = 0.22;
    const GATE_OPEN_RMS: f32 = 1.2e-4;
    const GATE_OPEN_PEAK: f32 = 2.8e-4;
    const GATE_KEEP_RMS: f32 = 5.0e-5;
    const GATE_HOLD_SAMPLES: u32 = 8_640; // 180 ms @ 48 kHz
    const MIN_GAIN: f32 = 0.25;
    const MAX_GAIN: f32 = 1200.0;

    // Exact exponential smoothing alphas at CANONICAL_VIZ_SR (48 kHz): 1 - exp(-1 / (tau * 48000))
    const ALPHA_GATE: f32 = 0.000_832_986; // tau = 0.025 s
    const ALPHA_FAST_ATK: f32 = 0.000_416_580; // tau = 0.050 s
    const ALPHA_FAST_REL: f32 = 0.000_074_402; // tau = 0.280 s
    const ALPHA_SLOW_ATK: f32 = 0.000_083_330; // tau = 0.250 s
    const ALPHA_SLOW_REL: f32 = 0.000_011_574; // tau = 1.800 s
    const ALPHA_SLOW_STEP_DROP: f32 = 0.000_059_522; // tau = 0.350 s when volume drops >12 dB while live
    const ALPHA_GAIN_DOWN: f32 = 0.000_694_203; // tau = 0.030 s
    const ALPHA_GAIN_UP: f32 = 0.000_148_798; // tau = 0.140 s

    fn new() -> Self {
        Self {
            gate_e_ema: 0.0,
            gate_open: false,
            hold_remaining: 0,
            fast_rms_sq: 0.0,
            slow_rms_sq: 0.0,
            gain: 1.0,
        }
    }

    fn reset(&mut self) {
        self.gate_e_ema = 0.0;
        self.gate_open = false;
        self.hold_remaining = 0;
        self.fast_rms_sq = 0.0;
        self.slow_rms_sq = 0.0;
        self.gain = 1.0;
    }

    #[inline]
    fn process_sample(&mut self, lr: [f32; 2]) -> [f32; 2] {
        let l = if lr[0].is_finite() { lr[0] } else { 0.0 };
        let r = if lr[1].is_finite() { lr[1] } else { 0.0 };
        let e = 0.5 * (l * l + r * r);
        self.gate_e_ema += (e - self.gate_e_ema) * Self::ALPHA_GATE;
        let rms = self.gate_e_ema.max(0.0).sqrt();
        let peak = l.abs().max(r.abs());

        if !self.gate_open {
            if rms > Self::GATE_OPEN_RMS || peak > Self::GATE_OPEN_PEAK {
                self.gate_open = true;
                self.hold_remaining = Self::GATE_HOLD_SAMPLES;
            } else {
                return [0.0, 0.0];
            }
        } else if rms > Self::GATE_KEEP_RMS || peak > Self::GATE_OPEN_PEAK {
            self.hold_remaining = Self::GATE_HOLD_SAMPLES;
        } else if self.hold_remaining > 0 {
            self.hold_remaining -= 1;
        } else {
            self.gate_open = false;
            return [0.0, 0.0];
        }

        let k_fast = if e > self.fast_rms_sq {
            Self::ALPHA_FAST_ATK
        } else {
            Self::ALPHA_FAST_REL
        };
        self.fast_rms_sq += (e - self.fast_rms_sq) * k_fast;

        let k_slow = if e > self.slow_rms_sq {
            Self::ALPHA_SLOW_ATK
        } else if self.slow_rms_sq > self.fast_rms_sq * 16.0 && rms > Self::GATE_OPEN_RMS {
            Self::ALPHA_SLOW_STEP_DROP
        } else {
            Self::ALPHA_SLOW_REL
        };
        self.slow_rms_sq += (e - self.slow_rms_sq) * k_slow;

        let fast_rms = self.fast_rms_sq.max(0.0).sqrt();
        let slow_rms = self.slow_rms_sq.max(0.0).sqrt();
        let ref_rms = (0.55 * slow_rms + 0.45 * fast_rms)
            .max(rms * 0.5)
            .max(Self::GATE_OPEN_RMS);
        let desired_gain = (Self::TARGET_RMS / ref_rms).clamp(Self::MIN_GAIN, Self::MAX_GAIN);
        let k_gain = if desired_gain < self.gain {
            Self::ALPHA_GAIN_DOWN
        } else {
            Self::ALPHA_GAIN_UP
        };
        self.gain += (desired_gain - self.gain) * k_gain;

        [soft_limit(l * self.gain), soft_limit(r * self.gain)]
    }
}

/// Extracts a 192-point stereo oscilloscope trace over a fixed 20.0 ms (`960` samples @ 48 kHz)
/// window aligned to the cleanest rising-edge zero-crossing with Schmitt hysteresis.
pub fn extract_triggered_scope_192(window: &[[f32; 2]]) -> (Vec<f32>, Vec<f32>) {
    let mut wl = vec![0.0f32; 192];
    let mut wr = vec![0.0f32; 192];
    if window.len() < SCOPE_WINDOW_SAMPLES {
        return (wl, wr);
    }

    let search_len = (window.len() - SCOPE_WINDOW_SAMPLES).min(SCOPE_SEARCH_SAMPLES);
    let mut start_idx = window.len() - SCOPE_WINDOW_SAMPLES;

    if search_len >= 4 {
        // 1-pole LPF @ fc ≈ 800 Hz (48 kHz) removes high-frequency hash for stable trigger lock
        let alpha = 1.0 - (-2.0 * PI * 800.0 / (CANONICAL_VIZ_SR as f32)).exp();
        let mut lp = 0.5 * (window[0][0] + window[0][1]);
        let mut armed = lp < -0.04;
        let center = (search_len as f32) * 0.5;
        let mut best_score = 0.0f32;
        let mut best_idx: Option<usize> = None;

        for (i, &[l, r]) in window.iter().enumerate().take(search_len).skip(1) {
            let prev = lp;
            let mono = 0.5 * (l + r);
            lp += alpha * (mono - lp);
            if lp < -0.04 {
                armed = true;
            }
            if armed && prev < 0.0 && lp >= 0.0 {
                let slope = (lp - prev).max(0.0);
                let dist = ((i as f32) - center).abs() / center.max(1.0);
                let score = slope * (1.0 - 0.45 * dist);
                if score > best_score {
                    best_score = score;
                    best_idx = Some(i);
                }
                armed = false;
            }
        }
        if let Some(idx) = best_idx {
            start_idx = idx;
        }
    }

    let max_offset = SCOPE_WINDOW_SAMPLES - 1;
    let step = (max_offset as f32) / 191.0;
    for i in 0..192 {
        let pos = (i as f32) * step;
        let idx0 = (pos.floor() as usize).min(max_offset - 1);
        let frac = pos - (idx0 as f32);
        let s0 = window[start_idx + idx0];
        let s1 = window[start_idx + idx0 + 1];
        wl[i] = (s0[0] + (s1[0] - s0[0]) * frac).clamp(-1.0, 1.0);
        wr[i] = (s0[1] + (s1[1] - s0[1]) * frac).clamp(-1.0, 1.0);
    }
    (wl, wr)
}

/// Single owner of canonical `48 kHz` visualization DSP:
/// - Stage A: Sample-rate-invariant 10 Hz DC blocker
/// - Stage B: Anti-aliased resampler (`20.5 kHz` 2nd-order Butterworth LPF when `input_sr > 48 kHz` + fractional linear interpolation)
/// - Stage C: Hysteresis silence gate + dual-time-constant volume-independent AGC + soft-knee peak limiter
/// - Stage D: Continuous `48 kHz` 5-band crossover state (`160 / 500 / 2000 / 6000 Hz`)
/// - Stage E: Pre-AGC ITU-R BS.1770 K-weighted momentary loudness (LUFS) & stereo balance
pub struct CanonicalVizStream {
    input_sr: u32,
    // Stage A: 10 Hz per-channel DC blocker
    dc_r: f32,
    dc_prev_x: [f32; 2],
    dc_prev_y: [f32; 2],
    // Stage B: Anti-aliased resampler -> 48 kHz
    aa_filter: StereoBiquad64,
    resamp_step: f64,
    resamp_phase: f64,
    resamp_prev: [f32; 2],
    resamp_has_prev: bool,
    // Stage C: Silence-gated volume-independent AGC
    agc: VizAgc,
    // Stage D: Continuous 48 kHz 5-band crossover + rolling stereo band buffer
    xover_a: [f32; 4],
    xover_lp: [[f32; 2]; 4],
    xover_ring: Vec<[[f32; 2]; 5]>,
    xover_write: usize,
    // Stage E: Raw (pre-AGC) 48 kHz K-weighted LUFS + stereo balance
    k_shelf: StereoBiquad64,
    k_hp: StereoBiquad64,
    lufs_power_ema: f64,
    bal_l2_ema: f32,
    bal_r2_ema: f32,
    // Canonical 48 kHz AGC-normalized stereo ring buffer
    ring: Vec<[f32; 2]>,
    write_pos: usize,
    audio_seq: u64,
}

impl Default for CanonicalVizStream {
    fn default() -> Self {
        Self::new()
    }
}

impl CanonicalVizStream {
    const ALPHA_LUFS_400MS: f64 = 1.0 - 0.999_947_918_023_525_3; // 1 - exp(-1 / (0.4 * 48000))
    const ALPHA_BAL_80MS: f32 = 0.000_260_383; // 1 - exp(-1 / (0.08 * 48000))
    const BAND_TILT: [f32; 5] = [0.88, 1.04, 1.18, 1.42, 1.78];

    pub fn new() -> Self {
        let sr_f = CANONICAL_VIZ_SR as f32;
        let alpha = |fc: f32| -> f32 { 1.0 - (-2.0 * PI * fc / sr_f).exp() };
        // ITU-R BS.1770-4 exact 48 kHz K-weighting biquad stages
        let k_shelf = StereoBiquad64::from_coeffs(
            1.535_124_859_586_97,
            -2.691_696_189_406_38,
            1.198_392_810_852_85,
            -1.690_659_293_182_41,
            0.732_480_774_215_85,
        );
        let k_hp = StereoBiquad64::from_coeffs(
            1.0,
            -2.0,
            1.0,
            -1.990_047_454_833_98,
            0.990_072_250_366_21,
        );
        let mut s = Self {
            input_sr: CANONICAL_VIZ_SR,
            dc_r: (-2.0 * PI * 10.0 / sr_f).exp(),
            dc_prev_x: [0.0; 2],
            dc_prev_y: [0.0; 2],
            aa_filter: StereoBiquad64::identity(),
            resamp_step: 1.0,
            resamp_phase: 0.0,
            resamp_prev: [0.0; 2],
            resamp_has_prev: false,
            agc: VizAgc::new(),
            xover_a: [alpha(160.0), alpha(500.0), alpha(2000.0), alpha(6000.0)],
            xover_lp: [[0.0; 2]; 4],
            xover_ring: vec![[[0.0; 2]; 5]; SOUNDSTAGE_XOVER_RING_LEN],
            xover_write: 0,
            k_shelf,
            k_hp,
            lufs_power_ema: 0.0,
            bal_l2_ema: 0.0,
            bal_r2_ema: 0.0,
            ring: vec![[0.0, 0.0]; CANONICAL_RING_LEN],
            write_pos: 0,
            audio_seq: 0,
        };
        s.configure_input_sr(CANONICAL_VIZ_SR);
        s
    }

    fn configure_input_sr(&mut self, input_sr: u32) {
        let sr = input_sr.max(8_000);
        self.input_sr = sr;
        self.dc_r = (-2.0 * PI * 10.0 / (sr as f32)).exp();
        self.dc_prev_x = [0.0; 2];
        self.dc_prev_y = [0.0; 2];
        self.resamp_step = (sr as f64) / (CANONICAL_VIZ_SR as f64);
        self.resamp_phase = 0.0;
        self.resamp_prev = [0.0; 2];
        self.resamp_has_prev = false;
        self.aa_filter = if sr > CANONICAL_VIZ_SR {
            StereoBiquad64::butterworth_lowpass(sr, 20_500.0)
        } else {
            StereoBiquad64::identity()
        };
    }

    pub fn reset(&mut self) {
        self.dc_prev_x = [0.0; 2];
        self.dc_prev_y = [0.0; 2];
        self.aa_filter.reset();
        self.resamp_phase = 0.0;
        self.resamp_prev = [0.0; 2];
        self.resamp_has_prev = false;
        self.agc.reset();
        self.xover_lp = [[0.0; 2]; 4];
        self.xover_ring.fill([[0.0; 2]; 5]);
        self.xover_write = 0;
        self.k_shelf.reset();
        self.k_hp.reset();
        self.lufs_power_ema = 0.0;
        self.bal_l2_ema = 0.0;
        self.bal_r2_ema = 0.0;
        self.ring.fill([0.0, 0.0]);
        self.write_pos = 0;
    }

    #[inline]
    fn process_dc_blocker(&mut self, lr: [f32; 2]) -> [f32; 2] {
        let mut out = [0.0f32; 2];
        for ch in 0..2 {
            let x = if lr[ch].is_finite() { lr[ch] } else { 0.0 };
            let y = x - self.dc_prev_x[ch] + self.dc_r * self.dc_prev_y[ch];
            if y.is_finite() {
                self.dc_prev_x[ch] = x;
                self.dc_prev_y[ch] = y;
                out[ch] = y;
            } else {
                self.dc_prev_x[ch] = 0.0;
                self.dc_prev_y[ch] = 0.0;
                out[ch] = 0.0;
            }
        }
        out
    }

    #[inline]
    fn push_canonical_raw_sample(
        &mut self,
        raw_lr: [f32; 2],
        canonical_out: Option<&mut Vec<[f32; 2]>>,
        pre_agc_out: Option<&mut Vec<[f32; 2]>>,
        run_full_stages: bool,
    ) {
        let rl = if raw_lr[0].is_finite() { raw_lr[0] } else { 0.0 };
        let rr = if raw_lr[1].is_finite() { raw_lr[1] } else { 0.0 };

        if let Some(pre) = pre_agc_out {
            pre.push([rl, rr]);
        }

        // Stage E: Pre-AGC ITU-R BS.1770 K-weighted momentary loudness & stereo balance
        // Skipped in lightweight MiniBars5 mode (only consumed in FullVisualizer).
        if run_full_stages {
            let k_stage1 = self.k_shelf.process_stereo([rl, rr]);
            let k_out = self.k_hp.process_stereo(k_stage1);
            let p_k =
                (k_out[0] as f64) * (k_out[0] as f64) + (k_out[1] as f64) * (k_out[1] as f64);
            self.lufs_power_ema += (p_k - self.lufs_power_ema) * Self::ALPHA_LUFS_400MS;
            self.bal_l2_ema += (rl * rl - self.bal_l2_ema) * Self::ALPHA_BAL_80MS;
            self.bal_r2_ema += (rr * rr - self.bal_r2_ema) * Self::ALPHA_BAL_80MS;
        }

        // Stage C: Hysteresis silence gate + dual-time-constant RMS AGC + soft-knee peak protection
        let norm_lr = self.agc.process_sample([rl, rr]);
        self.ring[self.write_pos] = norm_lr;
        self.write_pos = (self.write_pos + 1) & CANONICAL_RING_MASK;

        // Stage D: Continuous 48 kHz 5-band crossover state on AGC-normalized canonical stream
        // Skipped in lightweight MiniBars5 mode (only consumed in AudioInspector / SoundfieldLab).
        if run_full_stages {
            for c in 0..4 {
                let a = self.xover_a[c];
                self.xover_lp[c][0] += a * (norm_lr[0] - self.xover_lp[c][0]);
                self.xover_lp[c][1] += a * (norm_lr[1] - self.xover_lp[c][1]);
            }
            let bands: [[f32; 2]; 5] = [
                self.xover_lp[0],
                [
                    self.xover_lp[1][0] - self.xover_lp[0][0],
                    self.xover_lp[1][1] - self.xover_lp[0][1],
                ],
                [
                    self.xover_lp[2][0] - self.xover_lp[1][0],
                    self.xover_lp[2][1] - self.xover_lp[1][1],
                ],
                [
                    self.xover_lp[3][0] - self.xover_lp[2][0],
                    self.xover_lp[3][1] - self.xover_lp[2][1],
                ],
                [
                    norm_lr[0] - self.xover_lp[3][0],
                    norm_lr[1] - self.xover_lp[3][1],
                ],
            ];
            self.xover_ring[self.xover_write] = bands;
            self.xover_write = (self.xover_write + 1) & SOUNDSTAGE_XOVER_RING_MASK;
        }

        if let Some(out) = canonical_out {
            out.push(norm_lr);
        }
    }

    /// Ingests a raw stereo PCM batch at arbitrary `input_sr`, runs Stages A..E into the
    /// canonical `48 kHz` ring, and optionally appends the emitted canonical AGC-normalized
    /// samples to `canonical_out` (for downstream `TempoTracker`).
    pub fn push_batch(
        &mut self,
        input_sr: u32,
        pcm_lr: &[[f32; 2]],
        canonical_out: Option<&mut Vec<[f32; 2]>>,
    ) -> usize {
        self.push_batch_with_mode(input_sr, pcm_lr, canonical_out, None, true)
    }

    /// Mode-aware batch ingestion: skips Stage D (5-band crossover) and Stage E (K-weighted LUFS /
    /// balance) when `run_full_stages == false` (`MiniBars5`), and optionally taps the already
    /// anti-aliased pre-AGC `48 kHz` stereo stream into `pre_agc_out` so neural BPM/Kiai engines
    /// avoid redundant `384 kHz` downsampling.
    pub fn push_batch_with_mode(
        &mut self,
        input_sr: u32,
        pcm_lr: &[[f32; 2]],
        mut canonical_out: Option<&mut Vec<[f32; 2]>>,
        mut pre_agc_out: Option<&mut Vec<[f32; 2]>>,
        run_full_stages: bool,
    ) -> usize {
        if let Some(ref mut out) = canonical_out {
            out.clear();
        }
        if let Some(ref mut pre) = pre_agc_out {
            pre.clear();
        }
        if pcm_lr.is_empty() {
            return 0;
        }
        let sr = input_sr.max(8_000);
        if sr != self.input_sr {
            self.configure_input_sr(sr);
        }

        let mut produced = 0usize;
        if sr == CANONICAL_VIZ_SR {
            // Fast 1:1 zero-resampling passthrough
            for &raw in pcm_lr {
                let dc_free = self.process_dc_blocker(raw);
                self.push_canonical_raw_sample(
                    dc_free,
                    canonical_out.as_deref_mut(),
                    pre_agc_out.as_deref_mut(),
                    run_full_stages,
                );
                produced += 1;
            }
        } else {
            let need_aa = sr > CANONICAL_VIZ_SR;
            let step = self.resamp_step;
            for &raw in pcm_lr {
                let dc_free = self.process_dc_blocker(raw);
                let filtered = if need_aa {
                    self.aa_filter.process_stereo(dc_free)
                } else {
                    dc_free
                };
                if !self.resamp_has_prev {
                    self.resamp_prev = filtered;
                    self.resamp_has_prev = true;
                    self.resamp_phase = 0.0;
                    continue;
                }
                while self.resamp_phase < 1.0 {
                    let t = self.resamp_phase as f32;
                    let interp = [
                        self.resamp_prev[0] + (filtered[0] - self.resamp_prev[0]) * t,
                        self.resamp_prev[1] + (filtered[1] - self.resamp_prev[1]) * t,
                    ];
                    self.push_canonical_raw_sample(
                        interp,
                        canonical_out.as_deref_mut(),
                        pre_agc_out.as_deref_mut(),
                        run_full_stages,
                    );
                    produced += 1;
                    self.resamp_phase += step;
                }
                self.resamp_phase -= 1.0;
                self.resamp_prev = filtered;
            }
        }

        self.audio_seq = self.audio_seq.wrapping_add(1).max(1);
        produced
    }

    /// Feeds canonical `48 kHz` digital silence (used during WASAPI packet starvation so the
    /// silence gate and crossover state decay smoothly without false waveform freezes).
    pub fn push_silence_samples(&mut self, count_48k: usize) {
        self.push_silence_samples_with_mode(count_48k, true);
    }

    pub fn push_silence_samples_with_mode(&mut self, count_48k: usize, run_full_stages: bool) {
        if count_48k == 0 {
            return;
        }
        let was_active = self.agc.gate_open;
        for _ in 0..count_48k {
            self.push_canonical_raw_sample([0.0, 0.0], None, None, run_full_stages);
        }
        if was_active || self.agc.gate_open {
            self.audio_seq = self.audio_seq.wrapping_add(1).max(1);
        }
    }

    #[inline]
    pub fn active_signal(&self) -> bool {
        self.agc.gate_open
    }

    #[inline]
    pub fn audio_seq(&self) -> u64 {
        self.audio_seq
    }

    #[inline]
    pub fn agc_gain(&self) -> f32 {
        self.agc.gain
    }

    #[inline]
    pub fn lufs_momentary(&self) -> f32 {
        if !self.agc.gate_open || !self.lufs_power_ema.is_finite() || self.lufs_power_ema <= 1e-10 {
            return -70.0;
        }
        (-0.691 + 10.0 * self.lufs_power_ema.log10()).clamp(-70.0, 0.0) as f32
    }

    #[inline]
    pub fn stereo_balance(&self) -> f32 {
        if !self.agc.gate_open {
            return 0.0;
        }
        let rms_l = self.bal_l2_ema.max(0.0).sqrt();
        let rms_r = self.bal_r2_ema.max(0.0).sqrt();
        ((rms_r - rms_l) / (rms_r + rms_l + 1e-6)).clamp(-1.0, 1.0)
    }

    /// Copies the latest `dst.len()` canonical 48 kHz AGC-normalized stereo samples in chronological order.
    pub fn copy_latest_stereo(&self, dst: &mut [[f32; 2]]) {
        let count = dst.len().min(CANONICAL_RING_LEN);
        if count == 0 {
            return;
        }
        let start = (self.write_pos + CANONICAL_RING_LEN - count) & CANONICAL_RING_MASK;
        for (i, slot) in dst.iter_mut().take(count).enumerate() {
            *slot = self.ring[(start + i) & CANONICAL_RING_MASK];
        }
    }

    /// Extracts a Schmitt-triggered 192-point stereo oscilloscope trace (fixed 20.0 ms @ 48 kHz).
    pub fn extract_triggered_scope_192(&self) -> (Vec<f32>, Vec<f32>) {
        let mut window = [[0.0f32; 2]; SCOPE_TOTAL_SAMPLES];
        self.copy_latest_stereo(&mut window);
        extract_triggered_scope_192(&window)
    }

    /// Extracts the latest 256 contiguous canonical 48 kHz stereo pairs for Soundstage / Lissajous.
    pub fn extract_soundstage_lr_256(&self) -> Vec<[f32; 2]> {
        let mut out = vec![[0.0f32; 2]; 256];
        self.copy_latest_stereo(&mut out);
        for lr in &mut out {
            lr[0] = lr[0].clamp(-1.0, 1.0);
            lr[1] = lr[1].clamp(-1.0, 1.0);
        }
        out
    }

    /// Extracts 5-band frequency-split stereo soundstage points `[l, r, band_idx]` from the
    /// continuous `48 kHz` crossover ring (zero warmup transient, exact 48 kHz cutoffs).
    pub fn extract_soundstage_5band_pts(&self) -> Vec<[f32; 3]> {
        let mut out = Vec::with_capacity((SOUNDSTAGE_XOVER_RING_LEN / 4) * 5);
        for step in (0..SOUNDSTAGE_XOVER_RING_LEN).step_by(4) {
            let idx = (self.xover_write + step) & SOUNDSTAGE_XOVER_RING_MASK;
            let bands = self.xover_ring[idx];
            for (b, &[bl, br]) in bands.iter().enumerate() {
                let g = Self::BAND_TILT[b];
                let sl = (bl * g).clamp(-1.5, 1.5);
                let sr = (br * g).clamp(-1.5, 1.5);
                if sl.abs() + sr.abs() > 1.5e-4 {
                    out.push([sl, sr, b as f32]);
                }
            }
        }
        out
    }
}

/// Shared high-speed ring buffer written by WASAPI loopback or synthetic generator and sampled by UI
const RING_LEN: usize = 16_384;
const RING_MASK: usize = RING_LEN - 1;

struct SharedRingState {
    /// Raw device-rate stereo PCM ring (strictly for `ForensicAccumulator` cutoff/bit-grid analysis)
    stereo: Vec<[f32; 2]>,
    write_pos: usize,
    /// Canonical `48 kHz` DC-free AGC-normalized visualization DSP pipeline
    canonical: CanonicalVizStream,
    active_signal: bool,
    device_id: String,
    device_name: String,
    sample_rate: u32,
    bit_depth: u16,
    channels: u16,
    peak_db_l: f32,
    peak_db_r: f32,
    rms_db: f32,
    dynamic_range_db: f32,
    phase_correlation: f32,
    stereo_width_pct: f32,
}

impl Default for SharedRingState {
    fn default() -> Self {
        Self {
            stereo: vec![[0.0, 0.0]; RING_LEN],
            write_pos: 0,
            canonical: CanonicalVizStream::new(),
            active_signal: false,
            device_id: String::new(),
            device_name: "默认输出设备".to_string(),
            sample_rate: 48_000,
            bit_depth: 24,
            channels: 2,
            peak_db_l: -96.0,
            peak_db_r: -96.0,
            rms_db: -96.0,
            dynamic_range_db: 0.0,
            phase_correlation: 1.0,
            stereo_width_pct: 0.0,
        }
    }
}

#[derive(Clone)]
struct SharedForensicSummary {
    inst_spectrum_db: Vec<f32>,
    peak_envelope_db: Vec<f32>,
    inst_spectrum_low24_db: Vec<f32>,
    peak_envelope_low24_db: Vec<f32>,
    tier_code: String,
    verdict_title: String,
    estimated_bitrate: String,
    confidence_pct: u8,
    forensic_notes: String,
    cutoff_hz: f32,
    inst_cutoff_hz: f32,
    brickwall_drop_db: f32,
    has_brickwall_cut: bool,
    mdct_hole_pct: f32,
    detected_bit_grid: String,
    clip_count: u64,
    analyzed_frames: u64,
    active_apps: Vec<ActiveAudioApp>,
}

impl Default for SharedForensicSummary {
    fn default() -> Self {
        let def = LiveVisualizerSnapshot::default();
        Self {
            inst_spectrum_db: def.inst_spectrum_db,
            peak_envelope_db: def.peak_envelope_db,
            inst_spectrum_low24_db: def.inst_spectrum_low24_db,
            peak_envelope_low24_db: def.peak_envelope_low24_db,
            tier_code: def.tier_code,
            verdict_title: def.verdict_title,
            estimated_bitrate: def.estimated_bitrate,
            confidence_pct: def.confidence_pct,
            forensic_notes: def.forensic_notes,
            cutoff_hz: 0.0,
            inst_cutoff_hz: 0.0,
            brickwall_drop_db: 0.0,
            has_brickwall_cut: false,
            mdct_hole_pct: 0.0,
            detected_bit_grid: def.detected_bit_grid,
            clip_count: 0,
            analyzed_frames: 0,
            active_apps: Vec::new(),
        }
    }
}

/// Studio-grade real-time Tempo & Beat Phase Tracker (`v0.2.6` SuperFlux + Hybrid Tempogram):
/// 1. Continuous boxcar anti-aliased decimator (exact `100.0 Hz` hop rate across `44.1..384 kHz`!)
/// 2. 2048-pt Hann STFT (`~23.4 Hz` resolution) + volume-independent RMS AGC
/// 3. 36-Band Log-Spaced Böck SuperFlux Onset Envelope (vibrato suppression + balanced Kick/Snare weighting)
/// 4. 8.2s Rolling Window Hybrid Unbiased Autocorrelation Comb × Complex Fourier Tempogram (`60..196 BPM`)
/// 5. Decayed Bayesian Tempo Belief Histogram + Direct Onset-Grid Hit-Fraction Octave Disambiguation
/// 6. Fourier-Phase-Guided PLL Beat Oscillator (`0.0..1.0`) for crisp osu!-style emblem bounce!
pub struct TempoTracker {
    sample_rate: u32,
    decim: usize,
    decim_acc: f32,
    decim_cnt: usize,
    hop_eff_samples: usize,
    hop_hz: f32,
    pcm_ring: [f32; 2048],
    pcm_write: usize,
    eff_samples_since_hop: usize,
    hann_2048: Vec<f32>,
    fft_re: Vec<f32>,
    fft_im: Vec<f32>,
    band_bounds: [(usize, usize, f32, bool); Self::NUM_BANDS],
    prev_log: [[f32; Self::NUM_BANDS]; 4],
    agc_rms: f32,
    flux_window: VecDeque<f32>,
    local_onset_peak: f32,
    onset_hist: VecDeque<f32>,
    tempo_belief: [f32; Self::NUM_CANDS],
    hops_since_eval: usize,
    eval_count: u32,
    candidate_streak_bpm: f32,
    candidate_streak_cnt: u8,
    fourier_phase_anchor: f32,
    has_fourier_phase: bool,
    pub locked_bpm: f32,
    pub confidence: f32,
    pub beat_phase: f32,
    pub beat_seq: u64,
    flux_ema: f32,
    refractory_hops: usize,
    acf_fft_re: Vec<f32>,
    acf_fft_im: Vec<f32>,
    raw_scratch: Vec<f32>,
    raw_taper_scratch: Vec<f32>,
    x_scratch: Vec<f32>,
    prefix_sq_scratch: Vec<f32>,
    acf_scratch: Vec<f32>,
}

impl TempoTracker {
    const HIST_CAP: usize = 820; // 8.2 seconds @ exact 100 Hz
    const NUM_BANDS: usize = 36;
    const MIN_BPM: f32 = 60.0;
    const BPM_STEP: f32 = 0.5;
    const NUM_CANDS: usize = 273; // 60.0 ..= 196.0 BPM @ 0.5 BPM step

    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.clamp(8_000, 384_000);
        let decim = ((sr as f32 / 48_000.0).round() as usize).clamp(1, 8);
        let eff_sr = (sr as f32) / (decim as f32);
        let hop_eff_samples = ((eff_sr / 100.0).round() as usize).clamp(128, 1024);
        let hop_hz = eff_sr / (hop_eff_samples as f32);

        let mut hann = vec![0.0f32; 2048];
        for (i, w) in hann.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * (i as f32) / 2047.0).cos());
        }

        // Build 36 log-spaced perceptual bands (36 Hz .. 11.5 kHz) with balanced Kick + Snare weights
        let bin_hz = eff_sr / 2048.0;
        let f_min = 36.0f32;
        let f_max = 11_500.0f32.min(eff_sr * 0.45);
        let ratio = (f_max / f_min).powf(1.0 / (Self::NUM_BANDS as f32));
        let mut band_bounds = [(1usize, 2usize, 1.0f32, false); Self::NUM_BANDS];
        for b in 0..Self::NUM_BANDS {
            let f0 = f_min * ratio.powi(b as i32);
            let f1 = f0 * ratio;
            let fc = (f0 * f1).sqrt();
            let k0 = ((f0 / bin_hz).floor() as usize).clamp(1, 1022);
            let k1 = ((f1 / bin_hz).ceil() as usize).clamp(k0 + 1, 1023);
            let (weight, is_perc) = if fc < 130.0 {
                (1.45, true) // Sub-kick & kick fundamental
            } else if fc < 235.0 {
                (1.22, true) // Kick punch / low snare thump
            } else if fc < 1850.0 {
                (0.56, false) // Vocals / pads / melody (kept gentle so singing & vibrato never distort beat!)
            } else if fc < 6200.0 {
                (1.25, true) // Snare crack & percussive attack (balances kick on 1&3 vs snare on 2&4!)
            } else {
                (0.52, false) // Hi-hat shimmer (restrained so 16th hats don't pull double-time!)
            };
            band_bounds[b] = (k0, k1, weight, is_perc);
        }

        Self {
            sample_rate: sr,
            decim,
            decim_acc: 0.0,
            decim_cnt: 0,
            hop_eff_samples,
            hop_hz,
            pcm_ring: [0.0; 2048],
            pcm_write: 0,
            eff_samples_since_hop: 0,
            hann_2048: hann,
            fft_re: vec![0.0; 2048],
            fft_im: vec![0.0; 2048],
            band_bounds,
            prev_log: [[0.0; Self::NUM_BANDS]; 4],
            agc_rms: 0.08,
            flux_window: VecDeque::with_capacity(40),
            local_onset_peak: 0.12,
            onset_hist: VecDeque::with_capacity(Self::HIST_CAP + 4),
            tempo_belief: [0.0; Self::NUM_CANDS],
            hops_since_eval: 0,
            eval_count: 0,
            candidate_streak_bpm: 120.0,
            candidate_streak_cnt: 0,
            fourier_phase_anchor: 0.0,
            has_fourier_phase: false,
            locked_bpm: 120.0,
            confidence: 0.0,
            beat_phase: 0.0,
            beat_seq: 0,
            flux_ema: 0.0,
            refractory_hops: 0,
            acf_fft_re: Vec::with_capacity(2048),
            acf_fft_im: Vec::with_capacity(2048),
            raw_scratch: Vec::with_capacity(Self::HIST_CAP + 4),
            raw_taper_scratch: Vec::with_capacity(Self::HIST_CAP + 4),
            x_scratch: Vec::with_capacity(Self::HIST_CAP + 4),
            prefix_sq_scratch: Vec::with_capacity(Self::HIST_CAP + 8),
            acf_scratch: Vec::with_capacity(600),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.clamp(8_000, 384_000);
        if self.sample_rate != sr {
            *self = Self::new(sr);
        }
    }

    pub fn reset(&mut self) {
        self.decim_acc = 0.0;
        self.decim_cnt = 0;
        self.pcm_ring = [0.0; 2048];
        self.pcm_write = 0;
        self.eff_samples_since_hop = 0;
        self.prev_log = [[0.0; Self::NUM_BANDS]; 4];
        self.agc_rms = 0.08;
        self.flux_window.clear();
        self.local_onset_peak = 0.12;
        self.onset_hist.clear();
        self.tempo_belief = [0.0; Self::NUM_CANDS];
        self.hops_since_eval = 0;
        self.eval_count = 0;
        self.candidate_streak_cnt = 0;
        self.has_fourier_phase = false;
        self.confidence = 0.0;
        self.beat_phase = 0.0;
        self.flux_ema = 0.0;
        self.refractory_hops = 0;
    }

    #[inline]
    pub fn recent_flux(&self) -> f32 {
        self.flux_ema
    }

    pub fn observe_stereo_pcm(&mut self, samples_lr: &[[f32; 2]]) {
        let inv_decim = 1.0 / (self.decim as f32);
        for &[l, r] in samples_lr {
            self.decim_acc += 0.5 * (l + r);
            self.decim_cnt += 1;
            if self.decim_cnt >= self.decim {
                let s = self.decim_acc * inv_decim;
                self.decim_acc = 0.0;
                self.decim_cnt = 0;
                self.pcm_ring[self.pcm_write] = s;
                self.pcm_write = (self.pcm_write + 1) & 2047;
                self.eff_samples_since_hop += 1;
                if self.eff_samples_since_hop >= self.hop_eff_samples {
                    self.eff_samples_since_hop = 0;
                    self.process_hop();
                }
            }
        }
    }

    fn process_hop(&mut self) {
        let mut sum_sq = 0.0f32;
        for i in 0..2048 {
            let s = self.pcm_ring[(self.pcm_write + i) & 2047];
            sum_sq += s * s;
            self.fft_re[i] = s;
        }
        let frame_rms = (sum_sq / 2048.0).sqrt();

        let (onset, raw_flux) = if frame_rms < 1.6e-4 {
            self.prev_log.rotate_right(1);
            self.prev_log[0] = [0.0; Self::NUM_BANDS];
            (0.0, 0.0)
        } else {
            // Volume-independent online RMS AGC so -34 dBFS quiet tracks and -4 dBFS EDM match identically!
            let rms_rate = if frame_rms > self.agc_rms { 0.04 } else { 0.012 };
            self.agc_rms = (self.agc_rms + (frame_rms - self.agc_rms) * rms_rate).max(0.002);
            let agc_gain = (0.16 / self.agc_rms).clamp(0.25, 45.0);

            for i in 0..2048 {
                self.fft_re[i] *= agc_gain * self.hann_2048[i];
                self.fft_im[i] = 0.0;
            }
            fft_radix2_in_place(&mut self.fft_re, &mut self.fft_im);

            let norm = 2.0 / 1024.0;
            let mut cur_log = [0.0f32; Self::NUM_BANDS];
            let mut perc_flux = 0.0f32;
            let mut perc_w = 0.0f32;
            let mut full_flux = 0.0f32;
            let mut full_w = 0.0f32;

            for b in 0..Self::NUM_BANDS {
                let (k0, k1, w, is_perc) = self.band_bounds[b];
                let mut e2 = 0.0f32;
                for k in k0..k1 {
                    let re = self.fft_re[k];
                    let im = self.fft_im[k];
                    e2 += re * re + im * im;
                }
                let rms_mag = (e2 / ((k1 - k0) as f32)).sqrt() * norm;
                let lg = (1.0 + 90.0 * rms_mag).ln();
                cur_log[b] = lg;

                // Böck & Widmer 2013 SuperFlux vibrato suppression:
                // compare against 3-band spectral neighborhood max over prior 4 hops (40 ms window)
                let nb_lo = b.saturating_sub(1);
                let nb_hi = (b + 1).min(Self::NUM_BANDS - 1);
                let mut prev_max = 0.0f32;
                for lag_f in 0..4 {
                    for nb in nb_lo..=nb_hi {
                        prev_max = prev_max.max(self.prev_log[lag_f][nb]);
                    }
                }
                let diff = (lg - prev_max).max(0.0);
                full_flux += w * diff;
                full_w += w;
                if is_perc {
                    perc_flux += w * diff;
                    perc_w += w;
                }
            }
            self.prev_log.rotate_right(1);
            self.prev_log[0] = cur_log;

            let raw_flux = 0.66 * (perc_flux / perc_w.max(1e-4))
                + 0.34 * (full_flux / full_w.max(1e-4));

            // Causal local moving-average subtraction (~360 ms window)
            if self.flux_window.len() >= 36 {
                self.flux_window.pop_front();
            }
            self.flux_window.push_back(raw_flux);
            let win_mean = self.flux_window.iter().copied().sum::<f32>()
                / (self.flux_window.len().max(1) as f32);
            ((raw_flux - win_mean * 1.04).max(0.0), raw_flux)
        };

        self.local_onset_peak = (self.local_onset_peak * 0.988).max(onset).max(0.06);
        if self.onset_hist.len() >= Self::HIST_CAP {
            self.onset_hist.pop_front();
        }
        self.onset_hist.push_back(onset);

        // Advance beat-phase PLL oscillator smoothly & monotonically toward musical beats
        let hop_dt = 1.0 / self.hop_hz.max(20.0);
        let hop_flux = (onset + 0.35 * raw_flux).clamp(0.0, 1.5);
        let flux_alpha = 1.0 - (-hop_dt / 0.15).exp();
        self.flux_ema += (hop_flux - self.flux_ema) * flux_alpha;

        let base_hop = hop_dt * (self.locked_bpm / 60.0);
        let mut phase_corr = 0.0f32;
        self.refractory_hops = self.refractory_hops.saturating_sub(1);

        let beat_hops = (self.hop_hz * 60.0 / self.locked_bpm.max(55.0)).round() as usize;
        let min_refrac = ((beat_hops as f32) * 0.56).round().clamp(16.0, 48.0) as usize;
        let strong_hit = onset > self.local_onset_peak * 0.44 && onset > 0.04;
        if strong_hit {
            let frac = self.beat_phase.rem_euclid(1.0);
            let err = if frac > 0.5 { frac - 1.0 } else { frac };
            if err.abs() < 0.24 {
                phase_corr -= err * 0.18;
            }
        }
        if self.has_fourier_phase {
            // Gentle lock toward the global Fourier beat phase so off-beats never drift the PLL
            let mut ferr = self.beat_phase.rem_euclid(1.0) - self.fourier_phase_anchor;
            if ferr > 0.5 {
                ferr -= 1.0;
            } else if ferr < -0.5 {
                ferr += 1.0;
            }
            phase_corr -= ferr * 0.06;
            self.fourier_phase_anchor =
                (self.fourier_phase_anchor + base_hop).rem_euclid(1.0);
        }

        let hop_step = (base_hop + phase_corr).clamp(base_hop * 0.55, base_hop * 1.55);
        self.beat_phase += hop_step;

        let wrapped = self.beat_phase >= 1.0;
        if wrapped {
            self.beat_phase = self.beat_phase.rem_euclid(1.0);
        }

        let near_downbeat = self.beat_phase < 0.12 || self.beat_phase > 0.90;
        if self.refractory_hops == 0
            && ((wrapped && self.local_onset_peak > 0.065) || (strong_hit && near_downbeat))
        {
            self.beat_seq = self.beat_seq.wrapping_add(1);
            self.refractory_hops = min_refrac;
        }

        self.hops_since_eval += 1;
        if self.hops_since_eval >= 24 && self.onset_hist.len() >= 180 {
            self.hops_since_eval = 0;
            self.evaluate_hybrid_tempogram();
        }
    }

    fn evaluate_hybrid_tempogram(&mut self) {
        let m = self.onset_hist.len();
        if m < 180 {
            return;
        }
        let mut raw = std::mem::take(&mut self.raw_scratch);
        let mut raw_taper = std::mem::take(&mut self.raw_taper_scratch);
        let mut x = std::mem::take(&mut self.x_scratch);
        let mut acf = std::mem::take(&mut self.acf_scratch);
        self.evaluate_hybrid_tempogram_with_scratch(&mut raw, &mut raw_taper, &mut x, &mut acf);
        self.raw_scratch = raw;
        self.raw_taper_scratch = raw_taper;
        self.x_scratch = x;
        self.acf_scratch = acf;
    }

    fn evaluate_hybrid_tempogram_with_scratch(
        &mut self,
        raw: &mut Vec<f32>,
        raw_taper: &mut Vec<f32>,
        x: &mut Vec<f32>,
        acf: &mut Vec<f32>,
    ) {
        let m = self.onset_hist.len();
        if m < 180 {
            return;
        }

        // Recency-tapered onset signal: recent bars count more while preserving full 8.2s stability
        raw.clear();
        raw.resize(m, 0.0);
        raw_taper.clear();
        raw_taper.resize(m, 0.0);
        let mut raw_sum = 0.0f32;
        let mut w_mean_num = 0.0f32;
        let mut w_den = 0.0f32;
        let inv_m = 1.0 / (m as f32);
        for (i, &v) in self.onset_hist.iter().enumerate() {
            let w = 0.58 + 0.42 * ((i as f32) * inv_m);
            raw[i] = v;
            raw_taper[i] = v * w;
            raw_sum += v * w;
            w_mean_num += v * w;
            w_den += w;
        }
        if raw_sum < 1.2 {
            return;
        }

        let mean = w_mean_num / w_den.max(1e-6);
        x.clear();
        x.resize(m, 0.0);
        let mut energy_0 = 0.0f32;
        for i in 0..m {
            let w = 0.58 + 0.42 * ((i as f32) * inv_m);
            let v = (raw[i] - mean) * w;
            x[i] = v;
            energy_0 += v * v;
        }
        if energy_0 < 1e-5 {
            return;
        }

        // 1. Exact O(M log M) FFT Wiener-Khinchin unbiased normalized autocorrelation with >= m/3 overlap guard
        let max_lag = ((m * 2) / 3).min(((self.hop_hz * 60.0 / 14.5).ceil() as usize).max(120));
        let min_lag = ((self.hop_hz * 60.0 / 220.0).floor() as usize).clamp(12, max_lag - 4);
        compute_unbiased_autocorr_fft_into(
            x,
            min_lag,
            max_lag,
            &mut self.acf_fft_re,
            &mut self.acf_fft_im,
            &mut self.prefix_sq_scratch,
            acf,
        );

        let sample_acf = |lag_f: f32| -> f32 {
            let l0 = lag_f.floor() as isize;
            if l0 < 10 || (l0 as usize + 1) >= acf.len() {
                return 0.0;
            }
            let frac = lag_f - (l0 as f32);
            acf[l0 as usize] * (1.0 - frac) + acf[l0 as usize + 1] * frac
        };

        // 2. Hybrid ACF Comb × Complex Fourier Tempogram over 60.0 ..= 196.0 BPM
        let mut inst_hybrid = [0.0f32; Self::NUM_CANDS];
        let mut fourier_phases = [0.0f32; Self::NUM_CANDS];
        let inv_raw_sum = 1.0 / raw_sum.max(1e-5);
        let mut peak_inst = 0.0f32;
        let mut sum_inst = 0.0f32;

        for idx in 0..Self::NUM_CANDS {
            let bpm = Self::MIN_BPM + (idx as f32) * Self::BPM_STEP;
            let tau = self.hop_hz * 60.0 / bpm;

            // 4-Harmonic ACF Comb
            let mut comb_sum = 0.0f32;
            let mut w_sum = 0.0f32;
            for &(mult, hw) in &[(1.0f32, 1.00f32), (2.0, 0.72), (3.0, 0.44), (4.0, 0.30)] {
                let lt = tau * mult;
                if (lt as usize + 2) < acf.len() {
                    comb_sum += hw * sample_acf(lt).max(-0.20);
                    w_sum += hw;
                }
            }
            if w_sum <= 0.0 {
                continue;
            }
            let comb_score = (comb_sum / w_sum).max(0.0);

            // Fast recurrence Complex Fourier Tempogram (fundamental + 2nd harmonic)
            let omega = 2.0 * PI / tau;
            let (s1, c1) = omega.sin_cos();
            let (s2, c2) = (2.0 * omega).sin_cos();
            let mut cos_n1 = 1.0f32;
            let mut sin_n1 = 0.0f32;
            let mut cos_n2 = 1.0f32;
            let mut sin_n2 = 0.0f32;
            let mut re1 = 0.0f32;
            let mut im1 = 0.0f32;
            let mut re2 = 0.0f32;
            let mut im2 = 0.0f32;
            for &v in raw_taper.iter() {
                re1 += v * cos_n1;
                im1 -= v * sin_n1;
                re2 += v * cos_n2;
                im2 -= v * sin_n2;
                let nc1 = cos_n1 * c1 - sin_n1 * s1;
                sin_n1 = sin_n1 * c1 + cos_n1 * s1;
                cos_n1 = nc1;
                let nc2 = cos_n2 * c2 - sin_n2 * s2;
                sin_n2 = sin_n2 * c2 + cos_n2 * s2;
                cos_n2 = nc2;
            }
            let mag1 = (re1 * re1 + im1 * im1).sqrt() * inv_raw_sum;
            let mag2 = (re2 * re2 + im2 * im2).sqrt() * inv_raw_sum;
            let ft_score = (0.74 * mag1 + 0.26 * mag2).clamp(0.0, 1.0);

            // Current phase at tail sample (m - 1) in [0.0, 1.0)
            let phi0 = (-im1).atan2(re1); // peak onset occurs when omega * t == phi0
            let tail_phase = ((((m as f32) * omega - phi0) / (2.0 * PI))).rem_euclid(1.0);
            fourier_phases[idx] = tail_phase;

            let h_score = comb_score * (0.35 + 0.65 * ft_score);
            inst_hybrid[idx] = h_score;
            if h_score > peak_inst {
                peak_inst = h_score;
            }
            sum_inst += h_score;
        }

        if peak_inst < 0.045 {
            return;
        }

        // 3. Accumulate decayed Bayesian Tempo Belief distribution (prevents brief drum fills or vocal intros from jerking BPM)
        self.eval_count = self.eval_count.saturating_add(1);
        let mean_inst = sum_inst / (Self::NUM_CANDS as f32);
        let snr = ((peak_inst / (mean_inst + 1e-5)) - 1.25).clamp(0.0, 4.5) / 4.5;
        let decay = if m < 320 { 0.72 } else { 0.85 };
        let gain = 0.25 + 0.75 * snr;
        let mut max_belief = 0.0f32;
        for i in 0..Self::NUM_CANDS {
            self.tempo_belief[i] = self.tempo_belief[i] * decay + inst_hybrid[i] * gain;
            if self.tempo_belief[i] > max_belief {
                max_belief = self.tempo_belief[i];
            }
        }
        if max_belief < 1e-4 {
            return;
        }

        // 4. Score belief distribution with gentle Ellis perceptual tactus prior centered around 120 BPM
        let mut weighted = [0.0f32; Self::NUM_CANDS];
        let mut best_i = 0usize;
        let mut best_val = 0.0f32;
        for i in 0..Self::NUM_CANDS {
            let bpm = Self::MIN_BPM + (i as f32) * Self::BPM_STEP;
            let lr = (bpm / 120.0).ln() / 0.42;
            let prior = (-0.5 * lr * lr).exp();
            let wv = self.tempo_belief[i] * (0.62 + 0.38 * prior);
            weighted[i] = wv;
            if wv > best_val {
                best_val = wv;
                best_i = i;
            }
        }

        // Parabolic peak interpolation for sub-0.1 BPM accuracy
        let mut refined_bpm = Self::MIN_BPM + (best_i as f32) * Self::BPM_STEP;
        if best_i > 0 && best_i + 1 < Self::NUM_CANDS {
            let y0 = weighted[best_i - 1];
            let y1 = weighted[best_i];
            let y2 = weighted[best_i + 1];
            let denom = y0 - 2.0 * y1 + y2;
            if denom.abs() > 1e-6 {
                let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
                refined_bpm += delta * Self::BPM_STEP;
            }
        }

        let belief_at = |b: f32| -> f32 {
            let f_idx = (b - Self::MIN_BPM) / Self::BPM_STEP;
            if f_idx < 0.0 || f_idx >= (Self::NUM_CANDS - 1) as f32 {
                return 0.0;
            }
            let i0 = f_idx.floor() as usize;
            let fr = f_idx - (i0 as f32);
            self.tempo_belief[i0] * (1.0 - fr) + self.tempo_belief[i0 + 1] * fr
        };

        // Direct Onset-Grid Hit-Fraction Evaluator: measures what fraction of predicted beats
        // at candidate BPM actually coincide with real percussive onsets (within ±30 ms)!
        let grid_hit_fraction = |b: f32| -> f32 {
            let f_idx = ((b - Self::MIN_BPM) / Self::BPM_STEP).round() as isize;
            if f_idx < 0 || (f_idx as usize) >= Self::NUM_CANDS {
                return 0.0;
            }
            let tau = self.hop_hz * 60.0 / b;
            let tail_ph = fourier_phases[f_idx as usize];
            let start = m.saturating_sub(500);
            let mut peak_local = 0.0f32;
            for &v in &raw[start..m] {
                if v > peak_local {
                    peak_local = v;
                }
            }
            let hit_thresh = (peak_local * 0.16).max(0.03);
            let mut ticks = 0usize;
            let mut hits = 0usize;
            let mut pos = (m as f32) - tail_ph * tau;
            while pos >= (start as f32) {
                let ci = pos.round() as isize;
                let lo = (ci - 3).max(start as isize) as usize;
                let hi = (ci + 3).min((m - 1) as isize) as usize;
                let mut mx = 0.0f32;
                for &v in &raw[lo..=hi] {
                    if v > mx {
                        mx = v;
                    }
                }
                ticks += 1;
                if mx >= hit_thresh {
                    hits += 1;
                }
                pos -= tau;
            }
            if ticks == 0 {
                0.0
            } else {
                (hits as f32) / (ticks as f32)
            }
        };

        // 5. Octave / Half-Time / 3:2 Polyrhythm Disambiguation using Belief + Onset-Grid Verification
        let cur_b = belief_at(refined_bpm).max(1e-5);
        let cur_hit = grid_hit_fraction(refined_bpm);

        if refined_bpm < 94.0 && refined_bpm * 2.0 <= 188.0 {
            let dbl = refined_bpm * 2.0;
            let dbl_b = belief_at(dbl);
            let dbl_acf = sample_acf(self.hop_hz * 60.0 / dbl);
            let dbl_hit = grid_hit_fraction(dbl);
            // Promote half-time lock to true tactus if 2x BPM has strong beat hits on nearly every beat
            if (dbl_b >= cur_b * 0.62 && dbl_hit >= 0.72 && dbl_hit >= cur_hit * 0.80)
                || (dbl_acf >= 0.45 && dbl_hit >= 0.82)
            {
                refined_bpm = dbl;
            }
        } else if refined_bpm > 158.0 && refined_bpm * 0.5 >= 72.0 {
            let hlf = refined_bpm * 0.5;
            let hlf_b = belief_at(hlf);
            let hlf_hit = grid_hit_fraction(hlf);
            // Fold down false double-time lock if half the fast ticks are empty or half-time strongly dominates
            if (hlf_b >= cur_b * 0.82 && cur_hit < 0.74 && hlf_hit >= cur_hit + 0.12)
                || hlf_b >= cur_b * 1.15
            {
                refined_bpm = hlf;
            }
        }

        // Guard against 3:2 / 2:3 triplet harmonic slips
        for &mult in &[0.666_667f32, 1.5f32] {
            let alt = refined_bpm * mult;
            if (72.0..=178.0).contains(&alt) {
                let alt_b = belief_at(alt);
                let alt_hit = grid_hit_fraction(alt);
                if alt_b > belief_at(refined_bpm) * 1.18 && alt_hit >= cur_hit + 0.10 {
                    refined_bpm = alt;
                    break;
                }
            }
        }

        // Fine 0.1 BPM Fourier+ACF peak refinement within ±1.4 BPM around winning tempo
        let mut fine_best_bpm = refined_bpm;
        let mut fine_best_score = -1.0f32;
        let mut fine_best_phase = fourier_phases[(((refined_bpm - Self::MIN_BPM) / Self::BPM_STEP)
            .round() as usize)
            .min(Self::NUM_CANDS - 1)];
        for step in -14i32..=14 {
            let b = (refined_bpm + (step as f32) * 0.1).clamp(Self::MIN_BPM, 196.0);
            let tau = self.hop_hz * 60.0 / b;
            let omega = 2.0 * PI / tau;
            let (s1, c1) = omega.sin_cos();
            let (s2, c2) = (2.0 * omega).sin_cos();
            let mut cos_n1 = 1.0f32;
            let mut sin_n1 = 0.0f32;
            let mut cos_n2 = 1.0f32;
            let mut sin_n2 = 0.0f32;
            let mut re1 = 0.0f32;
            let mut im1 = 0.0f32;
            let mut re2 = 0.0f32;
            let mut im2 = 0.0f32;
            for &v in raw_taper.iter() {
                re1 += v * cos_n1;
                im1 -= v * sin_n1;
                re2 += v * cos_n2;
                im2 -= v * sin_n2;
                let nc1 = cos_n1 * c1 - sin_n1 * s1;
                sin_n1 = sin_n1 * c1 + cos_n1 * s1;
                cos_n1 = nc1;
                let nc2 = cos_n2 * c2 - sin_n2 * s2;
                sin_n2 = sin_n2 * c2 + cos_n2 * s2;
                cos_n2 = nc2;
            }
            let mag1 = (re1 * re1 + im1 * im1).sqrt() * inv_raw_sum;
            let mag2 = (re2 * re2 + im2 * im2).sqrt() * inv_raw_sum;
            let ft = (0.74 * mag1 + 0.26 * mag2).clamp(0.0, 1.0);
            let mut cs = 0.0f32;
            let mut ws = 0.0f32;
            for &(mult, hw) in &[(1.0f32, 1.00f32), (2.0, 0.72), (3.0, 0.44), (4.0, 0.30)] {
                let lt = tau * mult;
                if (lt as usize + 2) < acf.len() {
                    cs += hw * sample_acf(lt).max(-0.20);
                    ws += hw;
                }
            }
            let sc = if ws > 0.0 { (cs / ws).max(0.0) } else { 0.0 } * (0.35 + 0.65 * ft);
            if sc > fine_best_score {
                fine_best_score = sc;
                fine_best_bpm = b;
                let phi0 = (-im1).atan2(re1);
                fine_best_phase = ((((m as f32) * omega - phi0) / (2.0 * PI))).rem_euclid(1.0);
            }
        }
        if fine_best_score > 0.04 {
            refined_bpm = fine_best_bpm;
        }

        // Update Fourier beat phase anchor for the final winning BPM
        self.fourier_phase_anchor = fine_best_phase;
        self.has_fourier_phase = snr > 0.18;

        // 6. Stable Tempo Lock with Warmup Protection (never hard-locks on brief song intro!)
        let conf_sample = (snr * 0.75 + (peak_inst * 1.6).min(0.45)).clamp(0.15, 1.0);
        let diff = (refined_bpm - self.locked_bpm).abs();
        if m < 240 || self.confidence < 0.22 {
            // Warmup phase (< 2.4s): converge briskly while keeping confidence modest
            if self.eval_count <= 2 || self.confidence < 0.22 {
                self.locked_bpm = refined_bpm;
            } else {
                self.locked_bpm = self.locked_bpm * 0.55 + refined_bpm * 0.45;
            }
            self.confidence = (conf_sample * 0.65).clamp(0.18, 0.48);
            self.candidate_streak_cnt = 0;
        } else if diff <= 2.6 {
            self.locked_bpm = self.locked_bpm * 0.78 + refined_bpm * 0.22;
            self.confidence = (self.confidence * 0.78 + conf_sample * 0.28).clamp(0.28, 1.0);
            self.candidate_streak_cnt = 0;
        } else {
            if (refined_bpm - self.candidate_streak_bpm).abs() <= 2.4 {
                self.candidate_streak_cnt = self.candidate_streak_cnt.saturating_add(1);
            } else {
                self.candidate_streak_bpm = refined_bpm;
                self.candidate_streak_cnt = 1;
            }
            if self.candidate_streak_cnt >= 2 {
                self.locked_bpm = refined_bpm;
                self.confidence = (conf_sample * 0.85).clamp(0.30, 1.0);
                self.candidate_streak_cnt = 0;
            }
        }
    }
}

fn compute_unbiased_autocorr_fft_into(
    x: &[f32],
    min_lag: usize,
    max_lag: usize,
    fft_re: &mut Vec<f32>,
    fft_im: &mut Vec<f32>,
    prefix_sq: &mut Vec<f32>,
    acf: &mut Vec<f32>,
) {
    let m = x.len();
    acf.clear();
    acf.resize(max_lag + 2, 0.0);
    if m < 48 || max_lag < 10 {
        return;
    }
    let fft_len = (m * 2).next_power_of_two().max(64);
    fft_re.clear();
    fft_re.resize(fft_len, 0.0);
    fft_im.clear();
    fft_im.resize(fft_len, 0.0);
    fft_re[..m].copy_from_slice(x);

    prefix_sq.clear();
    prefix_sq.reserve(m + 1);
    prefix_sq.push(0.0);
    let mut run_sq = 0.0f32;
    for &v in x {
        run_sq += v * v;
        prefix_sq.push(run_sq);
    }

    // Wiener-Khinchin theorem: exact linear autocorrelation via zero-padded power spectrum IFFT
    fft_radix2_in_place(fft_re, fft_im);
    for k in 0..fft_len {
        let r = fft_re[k];
        let im = fft_im[k];
        fft_re[k] = r * r + im * im;
        fft_im[k] = 0.0;
    }
    fft_radix2_in_place(fft_re, fft_im);

    let inv_n = 1.0 / (fft_len as f32);
    let total_sq = prefix_sq[m];
    let start_lag = (min_lag / 2).max(10);
    let min_cnt = (m / 3).max(48);
    for lag in start_lag..=max_lag {
        let cnt = m.saturating_sub(lag);
        if cnt < min_cnt {
            break;
        }
        let acc = fft_re[lag] * inv_n;
        let e_a = prefix_sq[cnt];
        let e_b = (total_sq - prefix_sq[lag]).max(0.0);
        let denom = (e_a * e_b).sqrt();
        acf[lag] = if denom > 1e-6 {
            (acc / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
}

/// Public `O(M log M)` FFT-accelerated unbiased normalized autocorrelation matching direct `O(M^2)` lag correlation.
pub fn compute_unbiased_autocorr_fft(x: &[f32], min_lag: usize, max_lag: usize) -> Vec<f32> {
    let mut fft_re = Vec::new();
    let mut fft_im = Vec::new();
    let mut prefix_sq = Vec::new();
    let mut acf = Vec::new();
    compute_unbiased_autocorr_fft_into(
        x,
        min_lag,
        max_lag,
        &mut fft_re,
        &mut fft_im,
        &mut prefix_sq,
        &mut acf,
    );
    acf
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ChorusPhase {
    Verse { enter_hold_sec: f32 },
    Chorus { exit_hold_sec: f32 },
}

#[inline]
fn chorus_ema_alpha(dt_sec: f32, tau_sec: f32) -> f32 {
    if tau_sec <= 1e-6 || dt_sec <= 0.0 {
        return 0.0;
    }
    (1.0 - (-dt_sec / tau_sec).exp()).clamp(0.0, 1.0)
}

/// Heuristic Chorus (副歌 / Kiai Time) detector baseline.
///
/// Runs alongside the embedded neural [`crate::chorus_detector::ChorusEngine`] so
/// users can switch between `KiaiDetectorMode::Neural` and `KiaiDetectorMode::Heuristic`
/// instantaneously with zero warmup, and also serves as the public baseline for
/// `E:\am-light-kiai\extractor`.
///
/// Combines pre-AGC relative loudness lift (`short_db - long_db`, which cancels
/// any constant system volume offset), spectral fullness & upper-mid density,
/// stereo width expansion, and rhythmic SuperFlux onset density with enter/exit
/// hysteresis. Allocation-free and safe to invoke on every audio block.
#[derive(Clone, Copy, Debug)]
pub struct ChorusDetector {
    initialized: bool,
    active_elapsed_sec: f32,
    short_db: f32,
    long_db: f32,
    short_spec: f32,
    long_spec: f32,
    short_width: f32,
    long_width: f32,
    short_flux: f32,
    long_flux: f32,
    score_ema: f32,
    phase: ChorusPhase,
    intensity: f32,
}

impl Default for ChorusDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl ChorusDetector {
    const WARMUP_SEC: f32 = 2.5;
    const WARMUP_LONG_TAU: f32 = 0.65;
    const ENTER_SCORE: f32 = 0.48;
    const ENTER_HOLD_SEC: f32 = 0.70;
    const EXIT_SCORE: f32 = 0.30;
    const EXIT_HOLD_SEC: f32 = 1.50;

    pub fn new() -> Self {
        Self {
            initialized: false,
            active_elapsed_sec: 0.0,
            short_db: -60.0,
            long_db: -60.0,
            short_spec: 0.0,
            long_spec: 0.0,
            short_width: 0.0,
            long_width: 0.0,
            short_flux: 0.0,
            long_flux: 0.0,
            score_ema: 0.0,
            phase: ChorusPhase::Verse {
                enter_hold_sec: 0.0,
            },
            intensity: 0.0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        matches!(self.phase, ChorusPhase::Chorus { .. })
    }

    #[inline]
    pub fn intensity(&self) -> f32 {
        self.intensity
    }

    #[inline]
    pub fn score_ema(&self) -> f32 {
        self.score_ema
    }

    pub fn observe(
        &mut self,
        dt_sec: f32,
        raw_rms_db: f32,
        stereo_width_pct: f32,
        spec_64: &[f32; 64],
        flux_energy: f32,
    ) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        let dt = dt_sec.clamp(1.0e-4, 2.0);
        let db = if raw_rms_db.is_finite() {
            raw_rms_db.clamp(-75.0, 0.0)
        } else {
            -75.0
        };
        let width = if stereo_width_pct.is_finite() {
            stereo_width_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let flux = if flux_energy.is_finite() {
            flux_energy.clamp(0.0, 2.0)
        } else {
            0.0
        };

        let mut active_bins = 0u32;
        for &v in spec_64.iter() {
            if v.is_finite() && v > 0.26 {
                active_bins += 1;
            }
        }
        let fullness = (active_bins as f32) / 64.0;
        let mut upper_sum = 0.0f32;
        for &v in &spec_64[24..56] {
            if v.is_finite() {
                upper_sum += v.clamp(0.0, 1.0);
            }
        }
        let upper_rich = upper_sum / 32.0;
        let spec_metric = (0.55 * fullness + 0.45 * upper_rich).clamp(0.0, 1.0);

        if !self.initialized {
            self.initialized = true;
            self.active_elapsed_sec = dt;
            self.short_db = db;
            self.long_db = db;
            self.short_spec = spec_metric;
            self.long_spec = spec_metric;
            self.short_width = width;
            self.long_width = width;
            self.short_flux = flux;
            self.long_flux = flux;
            self.score_ema = 0.0;
            return;
        }

        self.active_elapsed_sec += dt;
        let warming_up = self.active_elapsed_sec < Self::WARMUP_SEC;

        // 1. Relative Loudness Lift (pre-AGC short_db - long_db cancels constant volume offsets)
        let a_short_db = chorus_ema_alpha(dt, 1.2);
        self.short_db += (db - self.short_db) * a_short_db;
        let tau_long_db = if warming_up {
            Self::WARMUP_LONG_TAU
        } else if db >= self.long_db {
            24.0
        } else {
            18.0
        };
        let a_long_db = chorus_ema_alpha(dt, tau_long_db);
        self.long_db += (db - self.long_db) * a_long_db;
        let db_lift = (self.short_db - self.long_db).clamp(-6.0, 12.0);
        let c_loud = ((db_lift - 1.1) / 3.2).clamp(0.0, 1.0);

        // 2. Spectral Fullness & Upper-Mid Density
        let a_short_spec = chorus_ema_alpha(dt, 1.2);
        let a_long_spec = chorus_ema_alpha(dt, if warming_up { Self::WARMUP_LONG_TAU } else { 24.0 });
        self.short_spec += (spec_metric - self.short_spec) * a_short_spec;
        self.long_spec += (spec_metric - self.long_spec) * a_long_spec;
        let spec_lift = (self.short_spec - self.long_spec).clamp(-0.5, 0.5);
        let c_spec =
            ((spec_lift / 0.14) * 0.65 + ((self.short_spec - 0.52) / 0.28) * 0.35).clamp(0.0, 1.0);

        // 3. Stereo Width Expansion
        let a_short_width = chorus_ema_alpha(dt, 1.4);
        let a_long_width =
            chorus_ema_alpha(dt, if warming_up { Self::WARMUP_LONG_TAU } else { 24.0 });
        self.short_width += (width - self.short_width) * a_short_width;
        self.long_width += (width - self.long_width) * a_long_width;
        let c_width = (((self.short_width - self.long_width) - 4.0) / 18.0).clamp(0.0, 1.0);

        // 4. Rhythmic Flux / High-Energy Density
        let a_short_flux = chorus_ema_alpha(dt, 1.2);
        let a_long_flux = chorus_ema_alpha(dt, if warming_up { Self::WARMUP_LONG_TAU } else { 24.0 });
        self.short_flux += (flux - self.short_flux) * a_short_flux;
        self.long_flux += (flux - self.long_flux) * a_long_flux;
        let c_flux = ((self.short_flux - self.long_flux) / 0.12).clamp(0.0, 1.0);

        // Composite score & hysteresis state machine
        let score = (0.44 * c_loud + 0.28 * c_spec + 0.14 * c_width + 0.14 * c_flux).clamp(0.0, 1.0);
        let a_score = chorus_ema_alpha(dt, 0.45);
        self.score_ema += (score - self.score_ema) * a_score;

        match &mut self.phase {
            ChorusPhase::Verse { enter_hold_sec } => {
                if !warming_up && self.score_ema >= Self::ENTER_SCORE {
                    *enter_hold_sec += dt;
                    if *enter_hold_sec >= Self::ENTER_HOLD_SEC {
                        self.phase = ChorusPhase::Chorus { exit_hold_sec: 0.0 };
                    }
                } else {
                    *enter_hold_sec = (*enter_hold_sec - dt * 2.0).max(0.0);
                }
            }
            ChorusPhase::Chorus { exit_hold_sec } => {
                if self.score_ema < Self::EXIT_SCORE {
                    *exit_hold_sec += dt;
                    if *exit_hold_sec >= Self::EXIT_HOLD_SEC {
                        self.phase = ChorusPhase::Verse {
                            enter_hold_sec: 0.0,
                        };
                    }
                } else {
                    *exit_hold_sec = 0.0;
                }
            }
        }

        match self.phase {
            ChorusPhase::Chorus { .. } => {
                let target = (0.65 + 0.35 * self.score_ema).clamp(0.65, 1.0);
                let a_int = chorus_ema_alpha(dt, 0.45);
                self.intensity += (target - self.intensity) * a_int;
            }
            ChorusPhase::Verse { .. } => {
                let a_int = chorus_ema_alpha(dt, 0.65);
                self.intensity += (0.0 - self.intensity) * a_int;
                if self.intensity < 1e-4 {
                    self.intensity = 0.0;
                }
            }
        }
        self.intensity = self.intensity.clamp(0.0, 1.0);
    }
}

#[derive(Clone, Copy)]
struct SharedTempoSnapshot {
    neural_bpm: f32,
    neural_beat_phase: f32,
    neural_beat_seq: u64,
    heuristic_bpm: f32,
    heuristic_beat_phase: f32,
    heuristic_beat_seq: u64,
}

impl Default for SharedTempoSnapshot {
    fn default() -> Self {
        Self {
            neural_bpm: 120.0,
            neural_beat_phase: 0.0,
            neural_beat_seq: 0,
            heuristic_bpm: 120.0,
            heuristic_beat_phase: 0.0,
            heuristic_beat_seq: 0,
        }
    }
}

impl SharedTempoSnapshot {
    #[inline]
    fn active_for(self, mode: BpmDetectorMode) -> (f32, f32, u64) {
        match mode {
            BpmDetectorMode::Neural => {
                (self.neural_bpm, self.neural_beat_phase, self.neural_beat_seq)
            }
            BpmDetectorMode::Heuristic => (
                self.heuristic_bpm,
                self.heuristic_beat_phase,
                self.heuristic_beat_seq,
            ),
        }
    }
}

static SHARED_TEMPO: Lazy<RwLock<SharedTempoSnapshot>> =
    Lazy::new(|| RwLock::new(SharedTempoSnapshot::default()));

fn clear_shared_tempo() {
    let mut ts = rw_write_recover(&SHARED_TEMPO, "SHARED_TEMPO");
    *ts = SharedTempoSnapshot::default();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum BpmDetectorMode {
    #[default]
    Neural = 0,
    Heuristic = 1,
}

impl BpmDetectorMode {
    #[inline]
    pub fn toggle(self) -> Self {
        match self {
            Self::Neural => Self::Heuristic,
            Self::Heuristic => Self::Neural,
        }
    }

    #[inline]
    pub fn label(self) -> &'static str {
        match self {
            Self::Neural => "神经模型",
            Self::Heuristic => "启发式",
        }
    }

    #[inline]
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Heuristic,
            _ => Self::Neural,
        }
    }
}

static BPM_DETECTOR_MODE: AtomicU8 = AtomicU8::new(BpmDetectorMode::Neural as u8);

pub fn set_bpm_detector_mode(mode: BpmDetectorMode) {
    BPM_DETECTOR_MODE.store(mode as u8, Ordering::Release);
}

pub fn get_bpm_detector_mode() -> BpmDetectorMode {
    BpmDetectorMode::from_u8(BPM_DETECTOR_MODE.load(Ordering::Acquire))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum KiaiDetectorMode {
    #[default]
    Neural = 0,
    Heuristic = 1,
}

impl KiaiDetectorMode {
    #[inline]
    pub fn toggle(self) -> Self {
        match self {
            Self::Neural => Self::Heuristic,
            Self::Heuristic => Self::Neural,
        }
    }

    #[inline]
    pub fn label(self) -> &'static str {
        match self {
            Self::Neural => "神经模型",
            Self::Heuristic => "启发式",
        }
    }

    #[inline]
    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Neural => "副歌 · 神经模型",
            Self::Heuristic => "副歌 · 启发式",
        }
    }

    #[inline]
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Heuristic,
            _ => Self::Neural,
        }
    }
}

pub use crate::chorus_detector::ChorusSensitivity;

static KIAI_DETECTOR_MODE: AtomicU8 = AtomicU8::new(KiaiDetectorMode::Neural as u8);
static KIAI_SENSITIVITY: AtomicU8 = AtomicU8::new(ChorusSensitivity::Aggressive as u8);

pub fn set_kiai_detector_mode(mode: KiaiDetectorMode) {
    KIAI_DETECTOR_MODE.store(mode as u8, Ordering::Release);
}

pub fn get_kiai_detector_mode() -> KiaiDetectorMode {
    KiaiDetectorMode::from_u8(KIAI_DETECTOR_MODE.load(Ordering::Acquire))
}

pub fn set_kiai_sensitivity(s: ChorusSensitivity) {
    KIAI_SENSITIVITY.store(s as u8, Ordering::Release);
}

pub fn get_kiai_sensitivity() -> ChorusSensitivity {
    ChorusSensitivity::from_u8(KIAI_SENSITIVITY.load(Ordering::Acquire))
}

#[derive(Clone, Copy, Default)]
struct SharedChorusSnapshot {
    neural_aggressive_active: bool,
    neural_aggressive_intensity: f32,
    neural_conservative_active: bool,
    neural_conservative_intensity: f32,
    heuristic_active: bool,
    heuristic_intensity: f32,
}

static SHARED_CHORUS: Lazy<RwLock<SharedChorusSnapshot>> =
    Lazy::new(|| RwLock::new(SharedChorusSnapshot::default()));

fn clear_shared_chorus() {
    let mut cs = rw_write_recover(&SHARED_CHORUS, "SHARED_CHORUS");
    *cs = SharedChorusSnapshot::default();
}

/// Precomputed 48 kHz canonical stereo + mono spectrum bands (0.0..1.0).
#[derive(Clone, Copy, Debug)]
pub struct CanonicalSpectrumBands {
    pub raw_32: [f32; 32],
    pub raw_64: [f32; 64],
    pub raw_l_64: [f32; 64],
    pub raw_r_64: [f32; 64],
    pub raw_120: [f32; 120],
}

impl Default for CanonicalSpectrumBands {
    fn default() -> Self {
        Self {
            raw_32: [0.0; 32],
            raw_64: [0.0; 64],
            raw_l_64: [0.0; 64],
            raw_r_64: [0.0; 64],
            raw_120: [0.0; 120],
        }
    }
}

#[inline]
fn integrate_band_rms(power: &[f32], k_lo: f32, k_hi: f32) -> f32 {
    let n = power.len();
    if n < 3 {
        return 0.0;
    }
    let max_k = (n - 1) as f32;
    let a = k_lo.clamp(1.0, (max_k - 0.1).max(1.0));
    let b = k_hi.clamp(a + 0.1, max_k);
    let span = (b - a).max(1e-4);
    let start_seg = (a.floor() as usize).min(n - 2);
    let end_seg = (b.floor() as usize).min(n - 2);
    let mut area = 0.0f32;
    for seg in start_seg..=end_seg {
        let seg_lo = (seg as f32).max(a);
        let seg_hi = ((seg + 1) as f32).min(b);
        if seg_hi <= seg_lo {
            continue;
        }
        let t0 = seg_lo - (seg as f32);
        let t1 = seg_hi - (seg as f32);
        let p0 = power[seg] + (power[seg + 1] - power[seg]) * t0;
        let p1 = power[seg] + (power[seg + 1] - power[seg]) * t1;
        area += 0.5 * (p0 + p1) * (seg_hi - seg_lo);
    }
    (area / span).max(0.0).sqrt()
}

#[inline]
fn band_amp_to_unit(amp: f32, tilt: f32) -> f32 {
    let db = 20.0 * (amp * tilt).max(1e-5).log10();
    ((db + 52.0) / 46.0).clamp(0.0, 1.0)
}

/// Shared 4096-pt / 2048-pt canonical `48 kHz` stereo + mono FFT spectrum analyzer owned by the
/// DSP thread (~60 Hz in FullVisualizer / ~30 Hz in MiniBars5) with fractional-bin Hz integration.
pub struct SharedSpectrumAnalyzer {
    hann_4096: Vec<f32>,
    hann_2048: Vec<f32>,
    hann_512: [f32; 512],
    fft_re: Vec<f32>,
    fft_im: Vec<f32>,
    power_l: Vec<f32>,
    power_r: Vec<f32>,
    power_mono: Vec<f32>,
    band_hz_32: [(f32, f32); 32],
    band_hz_64: [(f32, f32); 64],
    band_hz_120: [(f32, f32); 120],
}

impl Default for SharedSpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedSpectrumAnalyzer {
    pub fn new() -> Self {
        let build_hann = |n: usize| -> Vec<f32> {
            let denom = (n - 1) as f32;
            (0..n)
                .map(|i| 0.5 * (1.0 - (2.0 * PI * (i as f32) / denom).cos()))
                .collect()
        };
        let mut win512 = [0.0f32; 512];
        for (i, w) in win512.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * (i as f32) / 511.0).cos());
        }

        let mut band_hz_32 = [(20.0f32, 40.0f32); 32];
        for i in 0..32 {
            let f_lo = if i == 0 {
                SPECTRUM_FREQS[0] * 0.88
            } else {
                (SPECTRUM_FREQS[i - 1] * SPECTRUM_FREQS[i]).sqrt()
            };
            let f_hi = if i + 1 == 32 {
                SPECTRUM_FREQS[31] * 1.12
            } else {
                (SPECTRUM_FREQS[i] * SPECTRUM_FREQS[i + 1]).sqrt()
            };
            band_hz_32[i] = (f_lo, f_hi);
        }

        let mut band_hz_64 = [(28.0f32, 32.0f32); 64];
        for i in 0..64 {
            let u0 = (i as f32) / 64.0;
            let u1 = ((i + 1) as f32) / 64.0;
            let f0 = 28.0 * (18_500.0f32 / 28.0).powf(u0);
            let f1 = 28.0 * (18_500.0f32 / 28.0).powf(u1);
            band_hz_64[i] = (f0, f1);
        }

        let mut band_hz_120 = [(32.0f32, 34.0f32); 120];
        for i in 0..120 {
            let u0 = (i as f32) / 120.0;
            let u1 = ((i + 1) as f32) / 120.0;
            let f0 = 32.0 * (18_500.0f32 / 32.0).powf(u0);
            let f1 = 32.0 * (18_500.0f32 / 32.0).powf(u1);
            band_hz_120[i] = (f0, f1);
        }

        Self {
            hann_4096: build_hann(4096),
            hann_2048: build_hann(2048),
            hann_512: win512,
            fft_re: vec![0.0; 4096],
            fft_im: vec![0.0; 4096],
            power_l: vec![0.0; 2048],
            power_r: vec![0.0; 2048],
            power_mono: vec![0.0; 2048],
            band_hz_32,
            band_hz_64,
            band_hz_120,
        }
    }

    fn run_channel_power_fft(&mut self, n: usize, dst_is_r: bool) {
        fft_radix2_in_place(&mut self.fft_re[..n], &mut self.fft_im[..n]);
        let half = n / 2;
        let norm = 4.0 / (n as f32);
        let norm_sq = norm * norm;
        let dst = if dst_is_r {
            &mut self.power_r[..half]
        } else {
            &mut self.power_l[..half]
        };
        dst[0] = 0.0;
        for k in 1..half {
            let re = self.fft_re[k];
            let im = self.fft_im[k];
            dst[k] = (re * re + im * im) * norm_sq;
        }
    }

    fn integrate_32(&self, power: &[f32], bin_hz: f32, nyq: f32) -> [f32; 32] {
        let mut out = [0.0f32; 32];
        for (i, &(f_lo, f_hi)) in self.band_hz_32.iter().enumerate() {
            if f_lo < nyq * 0.98 {
                let k_lo = (f_lo / bin_hz).max(1.0);
                let k_hi = (f_hi.min(nyq * 0.99) / bin_hz).max(k_lo + 0.1);
                let amp = integrate_band_rms(power, k_lo, k_hi);
                out[i] = band_amp_to_unit(amp, 1.0 + (i as f32) * 0.055);
            }
        }
        out
    }

    fn integrate_64(&self, power: &[f32], bin_hz: f32, nyq: f32) -> [f32; 64] {
        let mut out = [0.0f32; 64];
        for (i, &(f_lo, f_hi)) in self.band_hz_64.iter().enumerate() {
            if f_lo < nyq * 0.98 {
                let k_lo = (f_lo / bin_hz).max(1.0);
                let k_hi = (f_hi.min(nyq * 0.99) / bin_hz).max(k_lo + 0.1);
                let amp = integrate_band_rms(power, k_lo, k_hi);
                out[i] = band_amp_to_unit(amp, 1.0 + (i as f32) * 0.032);
            }
        }
        out
    }

    fn integrate_120(&self, power: &[f32], bin_hz: f32, nyq: f32) -> [f32; 120] {
        let mut out = [0.0f32; 120];
        for (i, &(f_lo, f_hi)) in self.band_hz_120.iter().enumerate() {
            if f_lo < nyq * 0.98 {
                let k_lo = (f_lo / bin_hz).max(1.0);
                let k_hi = (f_hi.min(nyq * 0.99) / bin_hz).max(k_lo + 0.1);
                let amp = integrate_band_rms(power, k_lo, k_hi);
                out[i] = band_amp_to_unit(amp, 1.0 + (i as f32) * 0.020);
            }
        }
        out
    }

    /// Single-pass complex-packed `L + i*R` FFT separating both real stereo channels via conjugate
    /// symmetry (`L[k] = 0.5*(Z[k] + conj(Z[N-k]))`, `R[k] = -0.5i*(Z[k] - conj(Z[N-k]))`),
    /// cutting stereo FFT cost strictly in half with bit-exact power spectra.
    fn run_packed_stereo_power_fft(&mut self, n: usize) {
        fft_radix2_in_place(&mut self.fft_re[..n], &mut self.fft_im[..n]);
        let half = n / 2;
        let norm = 4.0 / (n as f32);
        let q_norm_sq = 0.25 * norm * norm;
        self.power_l[0] = 0.0;
        self.power_r[0] = 0.0;
        self.power_mono[0] = 0.0;
        for k in 1..half {
            let mirror = n - k;
            let z_re = self.fft_re[k];
            let z_im = self.fft_im[k];
            let m_re = self.fft_re[mirror];
            let m_im = self.fft_im[mirror];
            let l_re = z_re + m_re;
            let l_im = z_im - m_im;
            let r_re = z_im + m_im;
            let r_im = m_re - z_re;
            let pl = (l_re * l_re + l_im * l_im) * q_norm_sq;
            let pr = (r_re * r_re + r_im * r_im) * q_norm_sq;
            self.power_l[k] = pl;
            self.power_r[k] = pr;
            self.power_mono[k] = 0.5 * (pl + pr);
        }
    }

    /// Computes 4096-pt Hann L & R FFTs on the canonical `48 kHz` AGC-normalized stereo stream
    /// (`bin_hz = 11.71875 Hz/bin`) using a single packed `L + i*R` complex FFT, power-averaged
    /// mono `0.5 * (|L|^2 + |R|^2)`, and fractional-bin Hz-calibrated energy integration.
    pub fn compute_canonical_stereo_4096(
        &mut self,
        stereo_4096: &[[f32; 2]],
    ) -> CanonicalSpectrumBands {
        if stereo_4096.len() < 4096 {
            return CanonicalSpectrumBands::default();
        }
        for i in 0..4096 {
            let w = self.hann_4096[i];
            self.fft_re[i] = stereo_4096[i][0] * w;
            self.fft_im[i] = stereo_4096[i][1] * w;
        }
        self.run_packed_stereo_power_fft(4096);

        let nyq = (CANONICAL_VIZ_SR as f32) * 0.5;
        let bin_hz = (CANONICAL_VIZ_SR as f32) / 4096.0;
        CanonicalSpectrumBands {
            raw_32: self.integrate_32(&self.power_mono[..2048], bin_hz, nyq),
            raw_64: self.integrate_64(&self.power_mono[..2048], bin_hz, nyq),
            raw_l_64: self.integrate_64(&self.power_l[..2048], bin_hz, nyq),
            raw_r_64: self.integrate_64(&self.power_r[..2048], bin_hz, nyq),
            raw_120: self.integrate_120(&self.power_mono[..2048], bin_hz, nyq),
        }
    }

    /// Lightweight 2048-pt canonical `48 kHz` stereo power-averaged 32-band analyzer for `MiniBars5` (~30 Hz).
    pub fn compute_canonical_32_fast(&mut self, stereo_2048: &[[f32; 2]]) -> [f32; 32] {
        if stereo_2048.len() < 2048 {
            return [0.0; 32];
        }
        for i in 0..2048 {
            let w = self.hann_2048[i];
            self.fft_re[i] = stereo_2048[i][0] * w;
            self.fft_im[i] = stereo_2048[i][1] * w;
        }
        self.run_packed_stereo_power_fft(2048);
        let nyq = (CANONICAL_VIZ_SR as f32) * 0.5;
        let bin_hz = (CANONICAL_VIZ_SR as f32) / 2048.0;
        self.integrate_32(&self.power_mono[..1024], bin_hz, nyq)
    }

    /// Backward-compatible mono spectrum band computation (uses 4096-pt if `mono.len() >= 4096`, else 2048-pt).
    pub fn compute_raw_bands(
        &mut self,
        mono: &[f32],
        sr: u32,
    ) -> ([f32; 32], [f32; 64], [f32; 120]) {
        let (n, win): (usize, &[f32]) = if mono.len() >= 4096 {
            (4096, &self.hann_4096)
        } else if mono.len() >= 2048 {
            (2048, &self.hann_2048)
        } else {
            return ([0.0; 32], [0.0; 64], [0.0; 120]);
        };
        for i in 0..n {
            self.fft_re[i] = mono[i] * win[i];
            self.fft_im[i] = 0.0;
        }
        self.run_channel_power_fft(n, false);
        let half = n / 2;
        let sr_f = sr.max(8_000) as f32;
        let nyq = sr_f * 0.5;
        let bin_hz = sr_f / (n as f32);
        (
            self.integrate_32(&self.power_l[..half], bin_hz, nyq),
            self.integrate_64(&self.power_l[..half], bin_hz, nyq),
            self.integrate_120(&self.power_l[..half], bin_hz, nyq),
        )
    }

    /// Backward-compatible fast 32-band mono spectrum computation (2048-pt if available, else 512-pt).
    pub fn compute_raw_32_fast(&mut self, mono: &[f32], sr: u32) -> [f32; 32] {
        let (n, win): (usize, &[f32]) = if mono.len() >= 2048 {
            (2048, &self.hann_2048)
        } else if mono.len() >= 512 {
            (512, &self.hann_512)
        } else {
            return [0.0; 32];
        };
        for i in 0..n {
            self.fft_re[i] = mono[i] * win[i];
            self.fft_im[i] = 0.0;
        }
        self.run_channel_power_fft(n, false);
        let half = n / 2;
        let sr_f = sr.max(8_000) as f32;
        let nyq = sr_f * 0.5;
        let bin_hz = sr_f / (n as f32);
        self.integrate_32(&self.power_l[..half], bin_hz, nyq)
    }
}

#[derive(Clone, Copy)]
struct SharedSpectrumState {
    seq: u64,
    raw_32: [f32; 32],
    raw_64: [f32; 64],
    raw_l_64: [f32; 64],
    raw_r_64: [f32; 64],
    raw_120: [f32; 120],
}

impl Default for SharedSpectrumState {
    fn default() -> Self {
        Self {
            seq: 0,
            raw_32: [0.0; 32],
            raw_64: [0.0; 64],
            raw_l_64: [0.0; 64],
            raw_r_64: [0.0; 64],
            raw_120: [0.0; 120],
        }
    }
}

struct RenderTimeSmoother {
    fallback_analyzer: SharedSpectrumAnalyzer,
    stereo_4096: Vec<[f32; 2]>,
    spec_32: [f32; 32],
    peaks_32: [f32; 32],
    spec_64: [f32; 64],
    peaks_64: [f32; 64],
    spec_l_64: [f32; 64],
    peaks_l_64: [f32; 64],
    spec_r_64: [f32; 64],
    peaks_r_64: [f32; 64],
    radial_120: [f32; 120],
    beat_pulse: f32,
    last_seen_beat_seq: u64,
    last_bpm_mode: BpmDetectorMode,
    estimated_bpm: f32,
    beat_phase: f32,
    beat_clock_synced: bool,
    chorus_active: bool,
    chorus_intensity: f32,
    last_soundstage_seq: u64,
    cached_soundstage_pts: Vec<[f32; 3]>,
    frozen_snapshot: Option<LiveVisualizerSnapshot>,
}

impl RenderTimeSmoother {
    fn reset_visuals(&mut self) {
        self.spec_32 = [0.0; 32];
        self.peaks_32 = [0.0; 32];
        self.spec_64 = [0.0; 64];
        self.peaks_64 = [0.0; 64];
        self.spec_l_64 = [0.0; 64];
        self.peaks_l_64 = [0.0; 64];
        self.spec_r_64 = [0.0; 64];
        self.peaks_r_64 = [0.0; 64];
        self.radial_120 = [0.0; 120];
        self.beat_pulse = 0.0;
        self.last_seen_beat_seq = 0;
        self.last_bpm_mode = get_bpm_detector_mode();
        self.estimated_bpm = 120.0;
        self.beat_phase = 0.0;
        self.beat_clock_synced = false;
        self.chorus_active = false;
        self.chorus_intensity = 0.0;
        self.last_soundstage_seq = 0;
        self.cached_soundstage_pts.clear();
        self.frozen_snapshot = None;
    }
}

impl Default for RenderTimeSmoother {
    fn default() -> Self {
        Self {
            fallback_analyzer: SharedSpectrumAnalyzer::new(),
            stereo_4096: vec![[0.0, 0.0]; 4096],
            spec_32: [0.0; 32],
            peaks_32: [0.0; 32],
            spec_64: [0.0; 64],
            peaks_64: [0.0; 64],
            spec_l_64: [0.0; 64],
            peaks_l_64: [0.0; 64],
            spec_r_64: [0.0; 64],
            peaks_r_64: [0.0; 64],
            radial_120: [0.0; 120],
            beat_pulse: 0.0,
            last_seen_beat_seq: 0,
            last_bpm_mode: BpmDetectorMode::Neural,
            estimated_bpm: 120.0,
            beat_phase: 0.0,
            beat_clock_synced: false,
            chorus_active: false,
            chorus_intensity: 0.0,
            last_soundstage_seq: 0,
            cached_soundstage_pts: Vec::new(),
            frozen_snapshot: None,
        }
    }
}

static RING_STATE: Lazy<RwLock<SharedRingState>> =
    Lazy::new(|| RwLock::new(SharedRingState::default()));
static SHARED_SPECTRUM: Lazy<RwLock<SharedSpectrumState>> =
    Lazy::new(|| RwLock::new(SharedSpectrumState::default()));
static FORENSIC_SUMMARY: Lazy<RwLock<SharedForensicSummary>> =
    Lazy::new(|| RwLock::new(SharedForensicSummary::default()));
static RENDER_SMOOTHER: Lazy<Mutex<RenderTimeSmoother>> =
    Lazy::new(|| Mutex::new(RenderTimeSmoother::default()));
static LATEST_VIZ: Lazy<RwLock<AudioVizFrame>> =
    Lazy::new(|| RwLock::new(AudioVizFrame::default()));

static VIZ_SUB_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static COMPANION_VIZ_LEASE_ACTIVE: AtomicBool = AtomicBool::new(false);
static INSPECTOR_STYLE_ACTIVE: AtomicBool = AtomicBool::new(true);
static SOUNDFIELD_STYLE_ACTIVE: AtomicBool = AtomicBool::new(false);
static OSU_CIRCLE_STYLE_ACTIVE: AtomicBool = AtomicBool::new(false);
static INSPECTOR_RESET: AtomicBool = AtomicBool::new(false);

/// Gates heavy `AudioInspector`-only DSP (`split_stereo_5band_soundstage` + 4096/8192-pt forensic FFT)
/// strictly to when the Audio Quality Inspector tab is visible.
pub fn set_active_viz_style_inspector(active: bool) {
    INSPECTOR_STYLE_ACTIVE.store(active, Ordering::Release);
}

#[inline]
pub fn is_active_viz_style_inspector() -> bool {
    INSPECTOR_STYLE_ACTIVE.load(Ordering::Acquire)
}

/// Gates stereo + 5-band soundstage point extraction for the Soundfield Lab style without
/// enabling `ForensicAccumulator` STFT or WASAPI session polling.
pub fn set_active_viz_style_soundfield(active: bool) {
    SOUNDFIELD_STYLE_ACTIVE.store(active, Ordering::Release);
}

#[inline]
pub fn is_active_viz_style_soundfield() -> bool {
    SOUNDFIELD_STYLE_ACTIVE.load(Ordering::Acquire)
}

/// Gates neural/heuristic Kiai (chorus) detection strictly to when `OsuCircle` is active.
pub fn set_active_viz_style_osu_circle(active: bool) {
    OSU_CIRCLE_STYLE_ACTIVE.store(active, Ordering::Release);
}

#[inline]
pub fn is_active_viz_style_osu_circle() -> bool {
    OSU_CIRCLE_STYLE_ACTIVE.load(Ordering::Acquire)
}

/// 3-tier WASAPI loopback subscription level:
/// - `Off (0)`: Zero capture, Condvar deep sleep (0.00% CPU).
/// - `MiniBars5 (1)`: Lightweight ring-buffer capture only (~16ms cadence) for sidebar/row 5-bar EQ;
///   skips 4096/8192-pt `ForensicAccumulator`, `TempoTracker`, and audio session enumeration (90x-135x lighter!).
/// - `FullVisualizer (2)`: Full forensic FFT, BPM/beat PLL, and per-app session inspection for the Visualizer page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum VizSubMode {
    Off = 0,
    MiniBars5 = 1,
    FullVisualizer = 2,
}

impl VizSubMode {
    #[inline]
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::MiniBars5,
            2 => Self::FullVisualizer,
            _ => Self::Off,
        }
    }
}
static TEMPO_RESET: AtomicBool = AtomicBool::new(false);
static INSPECTOR_PAUSED: AtomicBool = AtomicBool::new(false);
static AUTO_RESET_SILENCE: AtomicBool = AtomicBool::new(true);
static FORCE_REBIND_CAPTURE: AtomicBool = AtomicBool::new(false);
static SYNTHETIC_MODE_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
static SYNTHETIC_MODE_MANUAL: AtomicBool = AtomicBool::new(false);
static SYNTHETIC_MODE_LEASES: AtomicUsize = AtomicUsize::new(0);
static SYNTHETIC_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);

fn sync_synthetic_mode_locked() {
    let next = SYNTHETIC_MODE_MANUAL.load(Ordering::Acquire)
        || SYNTHETIC_MODE_LEASES.load(Ordering::Acquire) > 0;
    let prev = SYNTHETIC_MODE_ACTIVE.swap(next, Ordering::AcqRel);
    if prev != next {
        if !next {
            FORCE_REBIND_CAPTURE.store(true, Ordering::Release);
        }
        notify_worker_wake();
    }
}

/// Enables or disables synthetic audio mode. When active, the WASAPI loopback worker pauses
/// writing to shared visualization/forensic buffers so standalone studio generators or tests
/// can drive `push_synthetic_audio_batch` without racing live hardware loopback.
pub fn set_synthetic_mode_active(active: bool) {
    let _guard = mutex_recover(&SYNTHETIC_MODE_LOCK, "SYNTHETIC_MODE_LOCK");
    SYNTHETIC_MODE_MANUAL.store(active, Ordering::Release);
    sync_synthetic_mode_locked();
}

/// RAII lease keeping synthetic audio mode active across overlapping exclusive-mode track
/// workers so an exiting worker can never disable a newly started track's visualizer feed.
pub struct SyntheticModeLease {
    _priv: (),
}

pub fn acquire_synthetic_mode_lease() -> SyntheticModeLease {
    let _guard = mutex_recover(&SYNTHETIC_MODE_LOCK, "SYNTHETIC_MODE_LOCK");
    SYNTHETIC_MODE_LEASES.fetch_add(1, Ordering::AcqRel);
    sync_synthetic_mode_locked();
    SyntheticModeLease { _priv: () }
}

impl Drop for SyntheticModeLease {
    fn drop(&mut self) {
        let _guard = mutex_recover(&SYNTHETIC_MODE_LOCK, "SYNTHETIC_MODE_LOCK");
        let prev = SYNTHETIC_MODE_LEASES.load(Ordering::Acquire);
        if prev > 0 {
            SYNTHETIC_MODE_LEASES.store(prev - 1, Ordering::Release);
        }
        sync_synthetic_mode_locked();
    }
}

#[inline]
pub fn is_synthetic_mode_active() -> bool {
    SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire)
}


fn clear_forensic_summary() {
    let mut fs = rw_write_recover(&FORENSIC_SUMMARY, "FORENSIC_SUMMARY");
    *fs = SharedForensicSummary::default();
}
static CAPTURE_TARGET_OVERRIDE: Lazy<RwLock<Option<String>>> = Lazy::new(|| RwLock::new(None));
static PREFERRED_OUTPUT_DEVICE_ID: Lazy<RwLock<Option<String>>> = Lazy::new(|| RwLock::new(None));
static OUTPUT_DEVICE_EPOCH: AtomicU64 = AtomicU64::new(1);
static SPATIAL_READY_CACHE: AtomicBool = AtomicBool::new(false);
static WAKE_COND: Lazy<(Mutex<bool>, Condvar)> = Lazy::new(|| (Mutex::new(false), Condvar::new()));
static WAKE_COND_POISON_LOGGED: AtomicBool = AtomicBool::new(false);
static VIZ_LOCK_POISON_LOGGED: AtomicBool = AtomicBool::new(false);
static WAKE_HWND: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn log_viz_poison_once(lock_name: &str) {
    if !VIZ_LOCK_POISON_LOGGED.swap(true, Ordering::AcqRel) {
        crate::logger::error(
            "audio_viz",
            &format!("{lock_name} poisoned; recovering to preserve visualizer & routing liveness"),
        );
    }
}

#[inline]
fn rw_read_recover<'a, T>(lock: &'a RwLock<T>, name: &str) -> std::sync::RwLockReadGuard<'a, T> {
    lock.read().unwrap_or_else(|e| {
        log_viz_poison_once(name);
        e.into_inner()
    })
}

#[inline]
fn rw_write_recover<'a, T>(lock: &'a RwLock<T>, name: &str) -> std::sync::RwLockWriteGuard<'a, T> {
    lock.write().unwrap_or_else(|e| {
        log_viz_poison_once(name);
        e.into_inner()
    })
}

#[inline]
fn mutex_recover<'a, T>(lock: &'a Mutex<T>, name: &str) -> std::sync::MutexGuard<'a, T> {
    lock.lock().unwrap_or_else(|e| {
        log_viz_poison_once(name);
        e.into_inner()
    })
}

/// Sentinel output device ID representing "Follow Windows system default audio output device".
pub const FOLLOW_SYSTEM_DEFAULT_DEVICE_ID: &str = "__system_default__";

pub const WM_APP_AUDIO_WAKE: u32 = 0x8000 + 41;

/// Returns `true` when `device_id` represents "Follow System Default" output mode
/// (`""` or `FOLLOW_SYSTEM_DEFAULT_DEVICE_ID`).
pub fn is_follow_system_default_device_id(device_id: &str) -> bool {
    let trimmed = device_id.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID)
}

/// Sets the preferred audio output device ID for AM-Light.
/// - `None` (or `Some("")` / `Some(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID)`): follow Windows OS default dynamically.
/// - `Some(id)`: pin preferred output to a specific WASAPI endpoint ID.
/// Bumps `output_device_epoch()` and signals the loopback visualizer to rebind when changed.
pub fn set_preferred_output_device_id(device_id: Option<String>) {
    let normalized = device_id.and_then(|s| {
        let t = s.trim();
        if is_follow_system_default_device_id(t) {
            None
        } else {
            Some(t.to_string())
        }
    });
    let changed = {
        let mut g = rw_write_recover(&PREFERRED_OUTPUT_DEVICE_ID, "PREFERRED_OUTPUT_DEVICE_ID");
        if *g != normalized {
            *g = normalized;
            true
        } else {
            false
        }
    };
    if changed {
        OUTPUT_DEVICE_EPOCH.fetch_add(1, Ordering::AcqRel);
        INSPECTOR_RESET.store(true, Ordering::Release);
        FORCE_REBIND_CAPTURE.store(true, Ordering::Release);
        notify_worker_wake();
    }
}

/// Returns the currently pinned output device ID, or `None` when in "Follow System Default" mode.
pub fn get_preferred_output_device_id() -> Option<String> {
    rw_read_recover(&PREFERRED_OUTPUT_DEVICE_ID, "PREFERRED_OUTPUT_DEVICE_ID").clone()
}

/// Returns `true` when AM-Light is currently in "Follow System Default" output mode.
pub fn is_following_system_default_output() -> bool {
    get_preferred_output_device_id().is_none()
}

/// Monotonically increasing counter bumped whenever preferred output device, PolicyConfig default
/// routing, or observed Windows OS default audio device changes.
pub fn output_device_epoch() -> u64 {
    OUTPUT_DEVICE_EPOCH.load(Ordering::Acquire)
}

/// Switches AM-Light into "Follow System Default" mode without overriding Windows's OS default
/// audio endpoint. Clears any preferred output pin and capture override, forces WASAPI loopback
/// and native render rebind to the current Windows OS default endpoint, and returns the fresh device list.
pub fn apply_follow_system_default_output() -> Result<Vec<AudioOutputDevice>, String> {
    {
        let mut g = rw_write_recover(&PREFERRED_OUTPUT_DEVICE_ID, "PREFERRED_OUTPUT_DEVICE_ID");
        *g = None;
    }
    {
        let mut g = rw_write_recover(&CAPTURE_TARGET_OVERRIDE, "CAPTURE_TARGET_OVERRIDE");
        *g = None;
    }
    OUTPUT_DEVICE_EPOCH.fetch_add(1, Ordering::AcqRel);
    INSPECTOR_RESET.store(true, Ordering::Release);
    FORCE_REBIND_CAPTURE.store(true, Ordering::Release);
    notify_worker_wake();
    list_output_devices()
}

#[cfg(target_os = "windows")]
fn effective_capture_target_id() -> Option<String> {
    let ovr = rw_read_recover(&CAPTURE_TARGET_OVERRIDE, "CAPTURE_TARGET_OVERRIDE").clone();
    ovr.or_else(get_preferred_output_device_id)
}

pub fn register_wake_hwnd(hwnd_val: usize) {
    WAKE_HWND.store(hwnd_val, Ordering::Release);
}

fn lock_wake_cond() -> std::sync::MutexGuard<'static, bool> {
    WAKE_COND.0.lock().unwrap_or_else(|e| {
        if !WAKE_COND_POISON_LOGGED.swap(true, Ordering::AcqRel) {
            crate::logger::error(
                "audio_viz",
                "WAKE_COND mutex poisoned; recovering to avoid busy spin or missed wakeup",
            );
        }
        e.into_inner()
    })
}

fn notify_worker_wake() {
    let (_, cvar) = &*WAKE_COND;
    let mut g = lock_wake_cond();
    *g = true;
    cvar.notify_all();
}

pub fn set_viz_target_override(device_id: Option<String>) {
    {
        let mut g = rw_write_recover(&CAPTURE_TARGET_OVERRIDE, "CAPTURE_TARGET_OVERRIDE");
        *g = device_id.filter(|s| !s.trim().is_empty());
    }
    INSPECTOR_RESET.store(true, Ordering::Release);
    FORCE_REBIND_CAPTURE.store(true, Ordering::Release);
    notify_worker_wake();
}

pub fn trigger_inspector_reset() {
    INSPECTOR_RESET.store(true, Ordering::Release);
    TEMPO_RESET.store(true, Ordering::Release);
    clear_forensic_summary();
    clear_shared_tempo();
    clear_shared_chorus();
    notify_worker_wake();
}

/// Resets the real-time BPM & beat phase tracker independently of the forensic envelope
/// whenever the active track changes so previous songs never bleed into a new song's BPM!
pub fn trigger_tempo_reset() {
    TEMPO_RESET.store(true, Ordering::Release);
    clear_shared_tempo();
    clear_shared_chorus();
    notify_worker_wake();
}

pub fn set_inspector_paused(paused: bool) {
    if paused && !INSPECTOR_PAUSED.load(Ordering::Acquire) {
        let snap = sample_live_visualizer(1.0 / 60.0);
        let mut sm = mutex_recover(&RENDER_SMOOTHER, "RENDER_SMOOTHER");
        sm.frozen_snapshot = Some(snap);
    }
    INSPECTOR_PAUSED.store(paused, Ordering::Release);
    if !paused {
        {
            let mut sm = mutex_recover(&RENDER_SMOOTHER, "RENDER_SMOOTHER");
            sm.frozen_snapshot = None;
        }
        notify_worker_wake();
    }
}

pub fn is_inspector_paused() -> bool {
    INSPECTOR_PAUSED.load(Ordering::Acquire)
}

pub fn set_auto_reset_silence(enabled: bool) {
    AUTO_RESET_SILENCE.store(enabled, Ordering::Release);
}

pub fn is_auto_reset_silence() -> bool {
    AUTO_RESET_SILENCE.load(Ordering::Acquire)
}

pub fn set_viz_sub_mode(mode: VizSubMode) {
    let prev = VIZ_SUB_MODE.swap(mode as u8, Ordering::AcqRel);
    if mode != VizSubMode::Off {
        ensure_loopback_worker();
        if prev == VizSubMode::Off as u8 || (prev != mode as u8) {
            notify_worker_wake();
        }
    }
}

#[inline]
pub fn viz_sub_mode() -> VizSubMode {
    let base = VizSubMode::from_u8(VIZ_SUB_MODE.load(Ordering::Acquire));
    if COMPANION_VIZ_LEASE_ACTIVE.load(Ordering::Acquire) {
        VizSubMode::FullVisualizer
    } else {
        base
    }
}

/// Acquires or releases the on-demand companion gateway visualization lease.
///
/// Starting a lease activates `audio_viz` at full visualizer cadence even when the user's
/// Visualizer page is closed; releasing it NEVER stops `audio_viz` while the user's own
/// `VIZ_SUB_MODE` subscription remains active.
pub fn set_companion_viz_lease(active: bool) {
    let prev = COMPANION_VIZ_LEASE_ACTIVE.swap(active, Ordering::AcqRel);
    if prev != active {
        if active && !crate::paths::is_test_sandbox() {
            ensure_loopback_worker();
        }
        if active || VIZ_SUB_MODE.load(Ordering::Acquire) == VizSubMode::Off as u8 {
            notify_worker_wake();
        }
    }
}

#[inline]
pub fn is_companion_viz_lease_active() -> bool {
    COMPANION_VIZ_LEASE_ACTIVE.load(Ordering::Acquire)
}

/// Compact, strictly non-blocking, zero-allocation telemetry snapshot for the companion gateway.
///
/// Returns `(spectrum_32, waveform_14, rms_db, peak_l, peak_r, bpm, beat_phase, kiai)` where
/// `rms_db` is in dBFS and `peak_l`/`peak_r` are linear peak levels in `0.0..=1.0`.
/// Never spawns the WASAPI loopback worker and never blocks on contended DSP locks.
pub fn latest_viz_telemetry_snapshot() -> ([f32; 32], [f32; 14], f32, f32, f32, f32, f32, f32) {
    let spectrum_32 = SHARED_SPECTRUM
        .try_read()
        .map(|sp| sp.raw_32)
        .unwrap_or([0.0; 32]);

    let mut waveform_14 = [0.0f32; 14];
    let mut rms_db = -96.0f32;
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut active_signal = false;
    if let Ok(rs) = RING_STATE.try_read() {
        active_signal = rs.active_signal;
        if rs.rms_db.is_finite() {
            rms_db = rs.rms_db.clamp(-120.0, 6.0);
        }
        let db_to_lin = |db: f32| -> f32 {
            if db.is_finite() && db > -95.0 {
                10.0f32.powf(db / 20.0).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        peak_l = db_to_lin(rs.peak_db_l);
        peak_r = db_to_lin(rs.peak_db_r);
        if active_signal {
            let mut window = [[0.0f32; 2]; 224];
            rs.canonical.copy_latest_stereo(&mut window);
            for (i, slot) in waveform_14.iter_mut().enumerate() {
                let s = window[i * 16];
                let mono = 0.5 * (s[0] + s[1]);
                *slot = if mono.is_finite() {
                    mono.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }

    let (bpm, beat_phase) = SHARED_TEMPO
        .try_read()
        .map(|ts| {
            let (b, p, _seq) = ts.active_for(get_bpm_detector_mode());
            (
                if b.is_finite() { b.clamp(30.0, 300.0) } else { 120.0 },
                if p.is_finite() { p.rem_euclid(1.0) } else { 0.0 },
            )
        })
        .unwrap_or((120.0, 0.0));

    let kiai = if active_signal {
        SHARED_CHORUS
            .try_read()
            .map(|cs| {
                let (active, intensity) = match get_kiai_detector_mode() {
                    KiaiDetectorMode::Neural => match get_kiai_sensitivity() {
                        ChorusSensitivity::Aggressive => (
                            cs.neural_aggressive_active,
                            cs.neural_aggressive_intensity,
                        ),
                        ChorusSensitivity::Conservative => (
                            cs.neural_conservative_active,
                            cs.neural_conservative_intensity,
                        ),
                    },
                    KiaiDetectorMode::Heuristic => (cs.heuristic_active, cs.heuristic_intensity),
                };
                if active && intensity.is_finite() {
                    intensity.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };

    (spectrum_32, waveform_14, rms_db, peak_l, peak_r, bpm, beat_phase, kiai)
}

pub fn set_viz_subscribed(enabled: bool) {
    set_viz_sub_mode(if enabled {
        VizSubMode::FullVisualizer
    } else {
        VizSubMode::Off
    });
}

pub fn is_viz_subscribed() -> bool {
    viz_sub_mode() != VizSubMode::Off
}

static AMP_AGENT_SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
static AMP_AWAITING_ONSET: AtomicBool = AtomicBool::new(false);
static AMP_ONSET_EPOCH: AtomicU64 = AtomicU64::new(0);
static AMP_ONSET_DETECTED_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Resets stale `AMPLibraryAgent.exe` session activity and arms a 25ms `IAudioMeterInformation`
/// onset watch on the default render endpoint for the newly starting track.
pub fn reset_amp_agent_audio_onset() -> u64 {
    let ep = AMP_ONSET_EPOCH.fetch_add(1, Ordering::AcqRel) + 1;
    AMP_AGENT_SESSION_ACTIVE.store(false, Ordering::Release);
    AMP_AWAITING_ONSET.store(true, Ordering::Release);
    ensure_loopback_worker();
    notify_worker_wake();
    ep
}

pub fn clear_amp_agent_audio_onset_watch() {
    AMP_AWAITING_ONSET.store(false, Ordering::Release);
}

#[inline]
pub fn has_amp_agent_audio_onset_since(min_epoch: u64) -> bool {
    min_epoch > 0
        && AMP_ONSET_DETECTED_EPOCH.load(Ordering::Acquire) >= min_epoch
        && AMP_AGENT_SESSION_ACTIVE.load(Ordering::Acquire)
}

pub fn is_audio_currently_active() -> bool {
    rw_read_recover(&RING_STATE, "RING_STATE").active_signal
}

/// Returns `true` specifically when `AMPLibraryAgent.exe` is actively emitting non-silent WASAPI audio.
pub fn is_amp_agent_audio_active() -> bool {
    if !AMP_AGENT_SESSION_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    if is_viz_subscribed() {
        is_audio_currently_active()
    } else {
        true
    }
}

pub fn get_latest_viz_frame() -> AudioVizFrame {
    ensure_loopback_worker();
    rw_read_recover(&LATEST_VIZ, "LATEST_VIZ").clone()
}

/// Ultra-lightweight zero-FFT UI rhythm sampler (<0.005ms CPU) for non-Visualizer pages
/// (drives sidebar `可视化` rhythm icon, track-row equalizer bars, and Lyrics bass breathing).
/// Reads precomputed spectrum bins produced on the loopback DSP thread (~30–60 Hz) and smooths per frame!
pub fn sample_rhythm_levels_fast(dt_sec: f32) -> (bool, f32, f32, f32, f32, [f32; 32]) {
    ensure_loopback_worker();
    let dt = dt_sec.clamp(1.0 / 360.0, 0.08);
    let mut sm = mutex_recover(&RENDER_SMOOTHER, "RENDER_SMOOTHER");

    let (active_signal, shared_spec) = {
        let ring = rw_read_recover(&RING_STATE, "RING_STATE");
        let sp = *rw_read_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
        if ring.active_signal && sp.seq == 0 {
            ring.canonical.copy_latest_stereo(&mut sm.stereo_4096[..2048]);
        }
        (ring.active_signal, sp)
    };

    let attack = 1.0 - (-28.0 * dt).exp();
    let release = 1.0 - (-9.5 * dt).exp();

    if active_signal {
        let raw32 = if shared_spec.seq > 0 {
            shared_spec.raw_32
        } else {
            let RenderTimeSmoother {
                ref mut fallback_analyzer,
                ref stereo_4096,
                ..
            } = *sm;
            fallback_analyzer.compute_canonical_32_fast(&stereo_4096[..2048])
        };
        for i in 0..32 {
            let raw = raw32[i];
            let k = if raw > sm.spec_32[i] { attack } else { release };
            sm.spec_32[i] += (raw - sm.spec_32[i]) * k;
        }
        if let Ok(ts) = SHARED_TEMPO.read() {
            let mode = get_bpm_detector_mode();
            let (_, _, active_seq) = ts.active_for(mode);
            if mode != sm.last_bpm_mode {
                sm.last_bpm_mode = mode;
                sm.last_seen_beat_seq = active_seq;
                sm.beat_clock_synced = false;
                sm.beat_pulse *= (-8.5 * dt).exp();
            } else if active_seq == 0 {
                sm.last_seen_beat_seq = 0;
                sm.beat_pulse *= (-8.5 * dt).exp();
            } else if active_seq != sm.last_seen_beat_seq {
                sm.last_seen_beat_seq = active_seq;
                sm.beat_pulse = 1.0;
            } else {
                sm.beat_pulse *= (-8.5 * dt).exp();
            }
        } else {
            sm.beat_pulse *= (-8.5 * dt).exp();
        }
    } else {
        let decay = (-9.0 * dt).exp();
        for v in &mut sm.spec_32 {
            *v *= decay;
        }
        sm.beat_pulse *= decay;
    }

    let bass = sm.spec_32[0..7].iter().sum::<f32>() / 7.0;
    let mid = sm.spec_32[8..20].iter().sum::<f32>() / 12.0;
    let high = sm.spec_32[20..32].iter().sum::<f32>() / 12.0;
    (active_signal, bass, mid, high, sm.beat_pulse, sm.spec_32)
}

/// Zero-clone Arc wrapper around `sample_live_visualizer` for UI render paths.
pub fn sample_live_visualizer_arc(dt_sec: f32) -> Arc<LiveVisualizerSnapshot> {
    Arc::new(sample_live_visualizer(dt_sec))
}

/// Samples the canonical 48 kHz AGC-normalized visualizer pipeline & ring buffer at render frame tick (60Hz .. VSync).
/// The shared 4096-pt stereo+mono FFT runs at fixed ~60 Hz on the DSP thread (zero UI-thread FFT!),
/// and Soundstage / forensic clones are strictly gated to `AudioInspector` mode.
pub fn sample_live_visualizer(dt_sec: f32) -> LiveVisualizerSnapshot {
    ensure_loopback_worker();
    let dt = dt_sec.clamp(1.0 / 360.0, 0.08);
    let paused = INSPECTOR_PAUSED.load(Ordering::Acquire);
    let inspector_active = INSPECTOR_STYLE_ACTIVE.load(Ordering::Acquire);
    let soundfield_active = SOUNDFIELD_STYLE_ACTIVE.load(Ordering::Acquire);

    let mut sm = mutex_recover(&RENDER_SMOOTHER, "RENDER_SMOOTHER");

    if paused {
        if let Some(ref frozen) = sm.frozen_snapshot {
            let mut copy = frozen.clone();
            copy.paused = true;
            return copy;
        }
    }

    let shared_spec = *rw_read_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
    let need_fallback_fft = shared_spec.seq == 0;

    let (
        active_signal,
        audio_seq,
        agc_gain,
        lufs_momentary,
        stereo_balance,
        dev_id,
        dev_name,
        sr,
        bd,
        ch,
        pk_l,
        pk_r,
        rms_db,
        dr_db,
        corr,
        width_pct,
        wave_l,
        wave_r,
        stage_lr,
        soundstage_band_pts,
    ) = {
        let ring = rw_read_recover(&RING_STATE, "RING_STATE");
        let active_signal = ring.active_signal;
        let audio_seq = ring.canonical.audio_seq();
        let agc_gain = ring.canonical.agc_gain();
        let lufs_momentary = ring.canonical.lufs_momentary();
        let stereo_balance = ring.canonical.stereo_balance();

        if active_signal && need_fallback_fft {
            ring.canonical.copy_latest_stereo(&mut sm.stereo_4096);
        }

        let (wl, wr) = if active_signal {
            ring.canonical.extract_triggered_scope_192()
        } else {
            (vec![0.0f32; 192], vec![0.0f32; 192])
        };

        let (st_lr, band_pts) = if inspector_active || soundfield_active {
            if active_signal {
                let lr = ring.canonical.extract_soundstage_lr_256();
                if sm.last_soundstage_seq != audio_seq || sm.cached_soundstage_pts.is_empty() {
                    sm.cached_soundstage_pts = ring.canonical.extract_soundstage_5band_pts();
                    sm.last_soundstage_seq = audio_seq;
                }
                (lr, sm.cached_soundstage_pts.clone())
            } else {
                (vec![[0.0f32; 2]; 256], Vec::new())
            }
        } else {
            (Vec::new(), Vec::new())
        };

        (
            active_signal,
            audio_seq,
            agc_gain,
            lufs_momentary,
            stereo_balance,
            ring.device_id.clone(),
            ring.device_name.clone(),
            ring.sample_rate.max(8_000),
            ring.bit_depth,
            ring.channels,
            ring.peak_db_l,
            ring.peak_db_r,
            ring.rms_db,
            ring.dynamic_range_db,
            ring.phase_correlation,
            ring.stereo_width_pct,
            wl,
            wr,
            st_lr,
            band_pts,
        )
    };

    // Frame-rate independent exponential smoothing constants
    let attack = 1.0 - (-28.0 * dt).exp();
    let release = 1.0 - (-9.5 * dt).exp();
    let peak_fall = 0.52 * dt;
    let mut beat_triggered = false;

    if active_signal {
        let bands = if !need_fallback_fft {
            CanonicalSpectrumBands {
                raw_32: shared_spec.raw_32,
                raw_64: shared_spec.raw_64,
                raw_l_64: shared_spec.raw_l_64,
                raw_r_64: shared_spec.raw_r_64,
                raw_120: shared_spec.raw_120,
            }
        } else {
            let RenderTimeSmoother {
                ref mut fallback_analyzer,
                ref stereo_4096,
                ..
            } = *sm;
            fallback_analyzer.compute_canonical_stereo_4096(stereo_4096)
        };

        for i in 0..32 {
            let raw = bands.raw_32[i];
            let k = if raw > sm.spec_32[i] { attack } else { release };
            sm.spec_32[i] += (raw - sm.spec_32[i]) * k;
            if sm.spec_32[i] >= sm.peaks_32[i] {
                sm.peaks_32[i] = sm.spec_32[i];
            } else {
                sm.peaks_32[i] = (sm.peaks_32[i] - peak_fall).max(0.0);
            }
        }

        for i in 0..64 {
            let raw = bands.raw_64[i];
            let k = if raw > sm.spec_64[i] { attack } else { release };
            sm.spec_64[i] += (raw - sm.spec_64[i]) * k;
            if sm.spec_64[i] >= sm.peaks_64[i] {
                sm.peaks_64[i] = sm.spec_64[i];
            } else {
                sm.peaks_64[i] = (sm.peaks_64[i] - peak_fall * 0.82).max(0.0);
            }

            let raw_l = bands.raw_l_64[i];
            let kl = if raw_l > sm.spec_l_64[i] { attack } else { release };
            sm.spec_l_64[i] += (raw_l - sm.spec_l_64[i]) * kl;
            if sm.spec_l_64[i] >= sm.peaks_l_64[i] {
                sm.peaks_l_64[i] = sm.spec_l_64[i];
            } else {
                sm.peaks_l_64[i] = (sm.peaks_l_64[i] - peak_fall * 0.82).max(0.0);
            }

            let raw_r = bands.raw_r_64[i];
            let kr = if raw_r > sm.spec_r_64[i] { attack } else { release };
            sm.spec_r_64[i] += (raw_r - sm.spec_r_64[i]) * kr;
            if sm.spec_r_64[i] >= sm.peaks_r_64[i] {
                sm.peaks_r_64[i] = sm.spec_r_64[i];
            } else {
                sm.peaks_r_64[i] = (sm.peaks_r_64[i] - peak_fall * 0.82).max(0.0);
            }
        }

        for i in 0..120 {
            let raw = bands.raw_120[i];
            let k = if raw > sm.radial_120[i] {
                (attack * 1.15).min(1.0)
            } else {
                release
            };
            sm.radial_120[i] += (raw - sm.radial_120[i]) * k;
        }

        // Read active BPM/beat engine state (default: causal neural AMB1; optional Heuristic TempoTracker)
        // and run a smooth, strictly monotonic render-rate BPM clock with gentle PLL correction toward SHARED_TEMPO.
        if let Ok(ts) = SHARED_TEMPO.read() {
            let mode = get_bpm_detector_mode();
            let (active_bpm, active_phase, active_seq) = ts.active_for(mode);
            let mode_switched = mode != sm.last_bpm_mode;
            if mode_switched {
                sm.last_bpm_mode = mode;
                sm.last_seen_beat_seq = active_seq;
                sm.beat_clock_synced = false;
            }
            if active_bpm.is_finite() {
                sm.estimated_bpm = active_bpm.clamp(50.0, 220.0);
            }
            let bpm = sm.estimated_bpm.clamp(50.0, 220.0);
            let base_step = dt * (bpm / 60.0);
            let target_phase = if active_phase.is_finite() {
                active_phase.rem_euclid(1.0)
            } else {
                sm.beat_phase
            };
            if !sm.beat_clock_synced {
                sm.beat_phase = target_phase;
                sm.beat_clock_synced = true;
            } else {
                let mut phase_err = target_phase - sm.beat_phase;
                if phase_err > 0.5 {
                    phase_err -= 1.0;
                } else if phase_err < -0.5 {
                    phase_err += 1.0;
                }
                let pll_pull = phase_err * (1.0 - (-3.5 * dt).exp());
                let phase_step = (base_step + pll_pull).clamp(base_step * 0.65, base_step * 1.45);
                sm.beat_phase = (sm.beat_phase + phase_step).rem_euclid(1.0);
            }
            if mode_switched || active_seq == 0 {
                sm.last_seen_beat_seq = active_seq;
                sm.beat_pulse *= (-8.5 * dt).exp();
            } else if active_seq != sm.last_seen_beat_seq {
                sm.last_seen_beat_seq = active_seq;
                beat_triggered = true;
                sm.beat_pulse = 1.0;
            } else {
                sm.beat_pulse *= (-8.5 * dt).exp();
            }
        } else {
            let bpm = sm.estimated_bpm.clamp(50.0, 220.0);
            sm.beat_phase = (sm.beat_phase + dt * (bpm / 60.0)).rem_euclid(1.0);
            sm.beat_pulse *= (-8.5 * dt).exp();
        }

        if let Ok(cs) = SHARED_CHORUS.read() {
            let (active, intensity) = match get_kiai_detector_mode() {
                KiaiDetectorMode::Neural => match get_kiai_sensitivity() {
                    ChorusSensitivity::Aggressive => (
                        cs.neural_aggressive_active,
                        cs.neural_aggressive_intensity,
                    ),
                    ChorusSensitivity::Conservative => (
                        cs.neural_conservative_active,
                        cs.neural_conservative_intensity,
                    ),
                },
                KiaiDetectorMode::Heuristic => (cs.heuristic_active, cs.heuristic_intensity),
            };
            sm.chorus_active = active;
            sm.chorus_intensity = if intensity.is_finite() {
                intensity.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
    } else {
        let decay = (-9.0 * dt).exp();
        for v in &mut sm.spec_32 {
            *v *= decay;
        }
        for v in &mut sm.peaks_32 {
            *v = (*v - peak_fall).max(0.0);
        }
        for v in &mut sm.spec_64 {
            *v *= decay;
        }
        for v in &mut sm.peaks_64 {
            *v = (*v - peak_fall).max(0.0);
        }
        for v in &mut sm.spec_l_64 {
            *v *= decay;
        }
        for v in &mut sm.peaks_l_64 {
            *v = (*v - peak_fall).max(0.0);
        }
        for v in &mut sm.spec_r_64 {
            *v *= decay;
        }
        for v in &mut sm.peaks_r_64 {
            *v = (*v - peak_fall).max(0.0);
        }
        for v in &mut sm.radial_120 {
            *v *= decay;
        }
        sm.beat_pulse *= decay;
        sm.beat_clock_synced = false;
        sm.chorus_active = false;
        sm.chorus_intensity *= (-4.5 * dt).exp();
        if sm.chorus_intensity < 1e-4 {
            sm.chorus_intensity = 0.0;
        }
        sm.last_soundstage_seq = 0;
        sm.cached_soundstage_pts.clear();
    }

    let bass_energy = sm.spec_32[0..7].iter().sum::<f32>() / 7.0;
    let mid_energy = sm.spec_32[8..20].iter().sum::<f32>() / 12.0;
    let high_energy = sm.spec_32[20..32].iter().sum::<f32>() / 12.0;

    let forensic = if inspector_active {
        rw_read_recover(&FORENSIC_SUMMARY, "FORENSIC_SUMMARY").clone()
    } else {
        SharedForensicSummary {
            inst_spectrum_db: Vec::new(),
            peak_envelope_db: Vec::new(),
            inst_spectrum_low24_db: Vec::new(),
            peak_envelope_low24_db: Vec::new(),
            tier_code: String::new(),
            verdict_title: String::new(),
            estimated_bitrate: String::new(),
            confidence_pct: 0,
            forensic_notes: String::new(),
            cutoff_hz: 0.0,
            inst_cutoff_hz: 0.0,
            brickwall_drop_db: 0.0,
            has_brickwall_cut: false,
            mdct_hole_pct: 0.0,
            detected_bit_grid: String::new(),
            clip_count: 0,
            analyzed_frames: 0,
            active_apps: Vec::new(),
        }
    };

    let snap = LiveVisualizerSnapshot {
        active_signal,
        paused,
        device_id: dev_id,
        device_name: dev_name,
        sample_rate: sr,
        bit_depth: bd,
        channels: ch,
        nyquist_hz: (sr as f32) * 0.5,
        audio_seq,
        agc_gain,
        spectrum_32: sm.spec_32,
        peaks_32: sm.peaks_32,
        spectrum_64: sm.spec_64,
        peaks_64: sm.peaks_64,
        spectrum_l_64: sm.spec_l_64,
        spectrum_r_64: sm.spec_r_64,
        peaks_l_64: sm.peaks_l_64,
        peaks_r_64: sm.peaks_r_64,
        radial_120: sm.radial_120,
        wave_l,
        wave_r,
        soundstage_lr: stage_lr,
        soundstage_band_pts,
        inst_spectrum_db: forensic.inst_spectrum_db,
        peak_envelope_db: forensic.peak_envelope_db,
        inst_spectrum_low24_db: forensic.inst_spectrum_low24_db,
        peak_envelope_low24_db: forensic.peak_envelope_low24_db,
        tier_code: forensic.tier_code,
        verdict_title: forensic.verdict_title,
        estimated_bitrate: forensic.estimated_bitrate,
        confidence_pct: forensic.confidence_pct,
        forensic_notes: forensic.forensic_notes,
        cutoff_hz: forensic.cutoff_hz,
        inst_cutoff_hz: forensic.inst_cutoff_hz,
        brickwall_drop_db: forensic.brickwall_drop_db,
        has_brickwall_cut: forensic.has_brickwall_cut,
        mdct_hole_pct: forensic.mdct_hole_pct,
        detected_bit_grid: forensic.detected_bit_grid,
        clip_count: forensic.clip_count,
        analyzed_frames: forensic.analyzed_frames,
        auto_reset_silence: AUTO_RESET_SILENCE.load(Ordering::Acquire),
        active_apps: forensic.active_apps,
        peak_db_l: pk_l,
        peak_db_r: pk_r,
        rms_db,
        lufs_momentary,
        stereo_balance,
        dynamic_range_db: dr_db,
        phase_correlation: corr,
        stereo_width_pct: width_pct,
        bass_energy,
        mid_energy,
        high_energy,
        beat_pulse: sm.beat_pulse,
        beat_phase: sm.beat_phase,
        beat_triggered,
        estimated_bpm: sm.estimated_bpm,
        chorus_active: sm.chorus_active,
        chorus_intensity: sm.chorus_intensity,
    };

    if paused {
        let mut copy = snap.clone();
        copy.paused = true;
        sm.frozen_snapshot = Some(snap);
        return copy;
    }
    snap
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::mem::zeroed;
    use std::ptr::{null, null_mut};

    type HRESULT = i32;
    type ULONG = u32;
    type HANDLE = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xBCDE_0395,
        data2: 0xE52F,
        data3: 0x467C,
        data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };
    const IID_IMMDEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xA956_64D2,
        data2: 0x9614,
        data3: 0x4F35,
        data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };
    const IID_IAUDIO_CLIENT: GUID = GUID {
        data1: 0x1CB9_AD4C,
        data2: 0xDBFA,
        data3: 0x4C32,
        data4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
    };
    const IID_IAUDIO_CAPTURE_CLIENT: GUID = GUID {
        data1: 0xC8AD_BD64,
        data2: 0xE71E,
        data3: 0x48A0,
        data4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
    };
    const IID_ISPATIAL_AUDIO_CLIENT: GUID = GUID {
        data1: 0xBBF8_E066,
        data2: 0xAAAA,
        data3: 0x49BE,
        data4: [0x9A, 0x4D, 0xFD, 0x2A, 0x85, 0x8E, 0xA2, 0x7F],
    };
    const IID_IAUDIO_SESSION_MANAGER2: GUID = GUID {
        data1: 0x77AA_99A0,
        data2: 0x1BD6,
        data3: 0x484F,
        data4: [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F],
    };
    const IID_IAUDIO_SESSION_CONTROL2: GUID = GUID {
        data1: 0xBFB7_FF88,
        data2: 0x7239,
        data3: 0x4FC9,
        data4: [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D],
    };
    const IID_IAUDIO_METER_INFORMATION: GUID = GUID {
        data1: 0xC022_16F6,
        data2: 0x8C67,
        data3: 0x4B5B,
        data4: [0x9D, 0x00, 0xD0, 0x08, 0xE7, 0x3E, 0x00, 0x64],
    };
    const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID {
        data1: 0x870A_F99C,
        data2: 0x171D,
        data3: 0x4F9E,
        data4: [0xAF, 0x0D, 0xE6, 0x3D, 0xF4, 0x0C, 0x2B, 0xC9],
    };
    const IID_IPOLICY_CONFIG: GUID = GUID {
        data1: 0xF867_9F50,
        data2: 0x850A,
        data3: 0x41CF,
        data4: [0x9C, 0x72, 0x43, 0x0F, 0x29, 0x02, 0x90, 0xC8],
    };
    const IID_IPOLICY_CONFIG_VISTA: GUID = GUID {
        data1: 0x568B_9108,
        data2: 0x44BF,
        data3: 0x40B4,
        data4: [0x90, 0x06, 0x86, 0xAF, 0xE5, 0xB5, 0xA6, 0x20],
    };
    const SUBTYPE_IEEE_FLOAT: GUID = GUID {
        data1: 0x0000_0003,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
    };

    #[repr(C)]
    struct PROPERTYKEY {
        fmtid: GUID,
        pid: u32,
    }

    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID {
            data1: 0xA45C_254E,
            data2: 0xDF1C,
            data3: 0x4EFD,
            data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, E0],
        },
        pid: 14,
    };

    const E0: u8 = 0xE0;

    #[repr(C)]
    struct PROPVARIANT {
        vt: u16,
        w_reserved1: u16,
        w_reserved2: u16,
        w_reserved3: u16,
        data1: usize,
        data2: usize,
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WAVEFORMATEX {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WAVEFORMATEXTENSIBLE {
        format: WAVEFORMATEX,
        w_valid_bits_per_sample: u16,
        dw_channel_mask: u32,
        sub_format: GUID,
    }

    #[repr(C)]
    struct IO_COUNTERS {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> HRESULT;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const GUID,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> HRESULT;
        fn CoTaskMemFree(pv: *mut c_void);
        fn PropVariantClear(pvar: *mut PROPVARIANT) -> HRESULT;
    }

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> HANDLE;
        fn CloseHandle(h_object: HANDLE) -> i32;
        fn QueryFullProcessImageNameW(
            h_process: HANDLE,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn GetProcessIoCounters(h_process: HANDLE, lp_io_counters: *mut IO_COUNTERS) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    unsafe fn pwstr_to_string(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }

    unsafe fn release_com(unk: *mut c_void) {
        if !unk.is_null() {
            let vtbl = *(unk as *const *const *const c_void);
            let rel: unsafe extern "system" fn(*mut c_void) -> ULONG =
                std::mem::transmute(*(vtbl.add(2)));
            let _ = rel(unk);
        }
    }

    unsafe fn read_device_id(dev: *mut c_void) -> String {
        let vtbl = *(dev as *const *const *const c_void);
        let get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT =
            std::mem::transmute(*(vtbl.add(5)));
        let mut raw_id: *mut u16 = null_mut();
        if get_id(dev, &mut raw_id) >= 0 && !raw_id.is_null() {
            let s = pwstr_to_string(raw_id);
            CoTaskMemFree(raw_id as *mut c_void);
            s
        } else {
            String::new()
        }
    }

    unsafe fn read_device_friendly_name(dev: *mut c_void) -> String {
        let vtbl = *(dev as *const *const *const c_void);
        let open_props: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*(vtbl.add(4)));
        let mut store: *mut c_void = null_mut();
        if open_props(dev, 0, &mut store) < 0 || store.is_null() {
            return "音频输出设备".to_string();
        }
        let s_vtbl = *(store as *const *const *const c_void);
        let get_val: unsafe extern "system" fn(
            *mut c_void,
            *const PROPERTYKEY,
            *mut PROPVARIANT,
        ) -> HRESULT = std::mem::transmute(*(s_vtbl.add(5)));
        let mut pv: PROPVARIANT = zeroed();
        let mut name = "音频输出设备".to_string();
        if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 && pv.vt == 31 && pv.data1 != 0
        {
            name = pwstr_to_string(pv.data1 as *const u16);
        }
        let _ = PropVariantClear(&mut pv);
        release_com(store);
        name
    }

    unsafe fn read_device_mix_format(dev: *mut c_void) -> (u32, u16, u16, bool) {
        let vtbl = *(dev as *const *const *const c_void);
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(vtbl.add(3)));
        let mut client: *mut c_void = null_mut();
        if activate(dev, &IID_IAUDIO_CLIENT, 0x17, null_mut(), &mut client) < 0 || client.is_null()
        {
            return (48_000, 24, 2, true);
        }
        let c_vtbl = *(client as *const *const *const c_void);
        let get_mix: unsafe extern "system" fn(*mut c_void, *mut *mut WAVEFORMATEX) -> HRESULT =
            std::mem::transmute(*(c_vtbl.add(8)));
        let mut fmt_ptr: *mut WAVEFORMATEX = null_mut();
        let mut out = (48_000u32, 32u16, 2u16, true);
        if get_mix(client, &mut fmt_ptr) >= 0 && !fmt_ptr.is_null() {
            let wf = std::ptr::read_unaligned(fmt_ptr);
            let mut bits = wf.w_bits_per_sample;
            let mut is_float = wf.w_format_tag == 3;
            if wf.w_format_tag == 0xFFFE && wf.cb_size >= 22 {
                let ext = std::ptr::read_unaligned(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
                if ext.w_valid_bits_per_sample > 0 {
                    bits = ext.w_valid_bits_per_sample;
                }
                let sub = ext.sub_format;
                is_float = sub == SUBTYPE_IEEE_FLOAT;
            }
            out = (wf.n_samples_per_sec, bits, wf.n_channels, is_float);
            CoTaskMemFree(fmt_ptr as *mut c_void);
        }
        release_com(client);
        out
    }

    unsafe fn read_device_spatial_support(dev: *mut c_void, mix_channels: u16) -> bool {
        if mix_channels > 2 {
            return true;
        }
        let vtbl = *(dev as *const *const *const c_void);
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(vtbl.add(3)));
        let mut sa_client: *mut c_void = null_mut();
        if activate(dev, &IID_ISPATIAL_AUDIO_CLIENT, 0x17, null_mut(), &mut sa_client) < 0
            || sa_client.is_null()
        {
            return false;
        }
        let sa_vtbl = *(sa_client as *const *const *const c_void);
        let get_max_dyn: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(*(sa_vtbl.add(5)));
        let mut max_dyn: u32 = 0;
        let ok = get_max_dyn(sa_client, &mut max_dyn) >= 0 && max_dyn > 0;
        release_com(sa_client);
        ok
    }

    /// Probes the default Windows render endpoint for spatial audio (Dolby Atmos / multi-channel)
    /// support via COM/WASAPI. Must ONLY be invoked off-lock on a background worker thread.
    pub fn probe_default_endpoint_spatial_ready_com() -> bool {
        unsafe {
            let _com_guard = ComGuard(CoInitializeEx(null_mut(), 0) >= 0);
            let _ = crate::viz_support::init_process_com_security();
            let mut enumerator: *mut c_void = null_mut();
            if CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                null_mut(),
                0x17,
                &IID_IMMDEVICE_ENUMERATOR,
                &mut enumerator,
            ) < 0
                || enumerator.is_null()
            {
                return false;
            }
            let e_vtbl = *(enumerator as *const *const *const c_void);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(4)));
            let mut def_dev: *mut c_void = null_mut();
            let mut ready = false;
            if get_default(enumerator, 0, 1, &mut def_dev) >= 0 && !def_dev.is_null() {
                let (_, _, ch, _) = read_device_mix_format(def_dev);
                ready = read_device_spatial_support(def_dev, ch);
                release_com(def_dev);
            }
            release_com(enumerator);
            ready
        }
    }

    /// Refreshes the lock-free `SPATIAL_READY_CACHE` via COM off-lock and returns the latest value.
    pub fn refresh_default_endpoint_spatial_ready_cache() -> bool {
        let ready = probe_default_endpoint_spatial_ready_com();
        SPATIAL_READY_CACHE.store(ready, Ordering::Release);
        ready
    }

    /// Lock-free, zero-COM read of cached default-endpoint spatial readiness so callers holding
    /// `am_agent::SHARED.write()` or running on the UI thread NEVER perform out-of-proc COM RPC.
    #[inline]
    pub fn is_default_endpoint_spatial_ready() -> bool {
        SPATIAL_READY_CACHE.load(Ordering::Acquire)
    }

    unsafe fn read_system_default_device_id_on_enumerator(
        enumerator: *mut c_void,
    ) -> Option<String> {
        let e_vtbl = *(enumerator as *const *const *const c_void);
        let get_default: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(4)));
        let mut def_dev: *mut c_void = null_mut();
        if get_default(enumerator, 0, 1, &mut def_dev) < 0 || def_dev.is_null() {
            def_dev = null_mut();
            if get_default(enumerator, 0, 0, &mut def_dev) < 0 || def_dev.is_null() {
                return None;
            }
        }
        let id = read_device_id(def_dev);
        release_com(def_dev);
        if id.is_empty() {
            None
        } else {
            Some(id)
        }
    }

    unsafe fn get_system_default_audio_device_id() -> Option<String> {
        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            null_mut(),
            0x17,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        ) < 0
            || enumerator.is_null()
        {
            return None;
        }
        let id = read_system_default_device_id_on_enumerator(enumerator);
        release_com(enumerator);
        id
    }

    /// Returns the current Windows OS default audio render device ID/name and format (if any).
    pub fn get_system_default_audio_device() -> Option<AudioOutputDevice> {
        unsafe {
            let _com_guard = ComGuard(CoInitializeEx(null_mut(), 0) >= 0);
            let _ = crate::viz_support::init_process_com_security();
            let mut enumerator: *mut c_void = null_mut();
            if CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                null_mut(),
                0x17,
                &IID_IMMDEVICE_ENUMERATOR,
                &mut enumerator,
            ) < 0
                || enumerator.is_null()
            {
                return None;
            }
            let e_vtbl = *(enumerator as *const *const *const c_void);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(4)));
            let mut def_dev: *mut c_void = null_mut();
            if get_default(enumerator, 0, 1, &mut def_dev) < 0 || def_dev.is_null() {
                def_dev = null_mut();
                if get_default(enumerator, 0, 0, &mut def_dev) < 0 || def_dev.is_null() {
                    release_com(enumerator);
                    return None;
                }
            }
            let id = read_device_id(def_dev);
            let name = read_device_friendly_name(def_dev);
            let (sr, bits, ch, is_float) = read_device_mix_format(def_dev);
            let spatial_audio_active = read_device_spatial_support(def_dev, ch);
            SPATIAL_READY_CACHE.store(spatial_audio_active, Ordering::Release);
            release_com(def_dev);
            release_com(enumerator);
            if id.is_empty() && name.is_empty() {
                return None;
            }
            Some(AudioOutputDevice {
                id,
                name,
                is_default: true,
                sample_rate: sr,
                bit_depth: bits,
                channels: ch,
                format_tag: if is_float {
                    "IEEE Float".to_string()
                } else {
                    "PCM".to_string()
                },
                spatial_audio_active,
            })
        }
    }

    pub fn list_output_devices() -> Result<Vec<AudioOutputDevice>, String> {
        unsafe {
            let _com_guard = ComGuard(CoInitializeEx(null_mut(), 0) >= 0);
            let _ = crate::viz_support::init_process_com_security();
            let mut enumerator: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                null_mut(),
                0x17,
                &IID_IMMDEVICE_ENUMERATOR,
                &mut enumerator,
            );
            if hr < 0 || enumerator.is_null() {
                return Err(format!("初始化音频设备枚举器失败: 0x{:08X}", hr as u32));
            }

            let e_vtbl = *(enumerator as *const *const *const c_void);
            let enum_eps: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(3)));

            let default_id = read_system_default_device_id_on_enumerator(enumerator).unwrap_or_default();

            let mut collection: *mut c_void = null_mut();
            let hr_list = enum_eps(enumerator, 0, 1, &mut collection);
            if hr_list < 0 || collection.is_null() {
                release_com(enumerator);
                return Err(format!("枚举输出设备失败: 0x{:08X}", hr_list as u32));
            }

            let c_vtbl = *(collection as *const *const *const c_void);
            let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(*(c_vtbl.add(3)));
            let get_item: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*(c_vtbl.add(4)));

            let mut count: u32 = 0;
            let _ = get_count(collection, &mut count);

            let mut devices = Vec::with_capacity(count as usize);
            for idx in 0..count {
                let mut dev: *mut c_void = null_mut();
                if get_item(collection, idx, &mut dev) >= 0 && !dev.is_null() {
                    let id = read_device_id(dev);
                    let name = read_device_friendly_name(dev);
                    let (sr, bits, ch, is_float) = read_device_mix_format(dev);
                    let spatial_audio_active = read_device_spatial_support(dev, ch);
                    let is_default = !id.is_empty() && id == default_id;
                    if is_default {
                        SPATIAL_READY_CACHE.store(spatial_audio_active, Ordering::Release);
                    }
                    devices.push(AudioOutputDevice {
                        id,
                        name,
                        is_default,
                        sample_rate: sr,
                        bit_depth: bits,
                        channels: ch,
                        format_tag: if is_float {
                            "IEEE Float".to_string()
                        } else {
                            "PCM".to_string()
                        },
                        spatial_audio_active,
                    });
                    release_com(dev);
                }
            }

            release_com(collection);
            release_com(enumerator);
            Ok(devices)
        }
    }

    pub fn set_output_device(device_id: &str) -> Result<Vec<AudioOutputDevice>, String> {
        let trimmed = device_id.trim();
        if trimmed.eq_ignore_ascii_case(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID) {
            return apply_follow_system_default_output();
        }
        if trimmed.is_empty() {
            return Err("设备 ID 不能为空".to_string());
        }
        unsafe {
            let _com_guard = ComGuard(CoInitializeEx(null_mut(), 0) >= 0);
            let _ = crate::viz_support::init_process_com_security();
            let mut policy: *mut c_void = null_mut();
            let mut hr = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                null_mut(),
                0x17,
                &IID_IPOLICY_CONFIG,
                &mut policy,
            );
            if hr < 0 || policy.is_null() {
                hr = CoCreateInstance(
                    &CLSID_POLICY_CONFIG_CLIENT,
                    null_mut(),
                    0x17,
                    &IID_IPOLICY_CONFIG_VISTA,
                    &mut policy,
                );
            }
            if hr < 0 || policy.is_null() {
                return Err(format!("创建系统音频路由控制器失败: 0x{:08X}", hr as u32));
            }

            let p_vtbl = *(policy as *const *const *const c_void);
            let set_def: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT =
                std::mem::transmute(*(p_vtbl.add(13)));

            let mut wide: Vec<u16> = trimmed.encode_utf16().collect();
            wide.push(0);

            let hr_console = set_def(policy, wide.as_ptr(), 0);
            let hr_media = set_def(policy, wide.as_ptr(), 1);
            release_com(policy);

            if hr_console < 0 && hr_media < 0 {
                return Err(format!("切换音频播放设备失败: 0x{:08X}", hr_media as u32));
            }
        }

        OUTPUT_DEVICE_EPOCH.fetch_add(1, Ordering::AcqRel);
        INSPECTOR_RESET.store(true, Ordering::Release);
        FORCE_REBIND_CAPTURE.store(true, Ordering::Release);
        notify_worker_wake();
        list_output_devices()
    }

    unsafe fn query_process_name_and_io(
        pid: u32,
        io_hist: &mut HashMap<u32, (u64, Instant)>,
    ) -> (String, u32) {
        if pid == 0 {
            return ("系统声音 (System)".to_string(), 0);
        }
        let h = OpenProcess(0x1000, 0, pid);
        if h.is_null() {
            return (format!("PID {pid}"), 0);
        }
        let mut buf = [0u16; 260];
        let mut sz = buf.len() as u32;
        let exe_name = if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz) != 0 && sz > 0
        {
            let full = String::from_utf16_lossy(&buf[..(sz as usize)]);
            full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
        } else {
            format!("PID {pid}")
        };

        let mut io: IO_COUNTERS = zeroed();
        let mut kbps = 0u32;
        if GetProcessIoCounters(h, &mut io) != 0 {
            let total_bytes = io.read_transfer_count.saturating_add(io.other_transfer_count);
            let now = Instant::now();
            if let Some((prev_bytes, prev_at)) = io_hist.insert(pid, (total_bytes, now)) {
                let dt = now.duration_since(prev_at).as_secs_f64();
                if dt > 0.15 && total_bytes >= prev_bytes {
                    let bits_per_sec = ((total_bytes - prev_bytes) as f64 * 8.0) / dt;
                    kbps = ((bits_per_sec / 1000.0).round() as u32).min(99_999);
                }
            }
        }
        let _ = CloseHandle(h);
        (exe_name, kbps)
    }

    unsafe fn query_active_audio_apps_on_device(
        dev_id: &str,
        io_hist: &mut HashMap<u32, (u64, Instant)>,
    ) -> Vec<ActiveAudioApp> {
        let mut out = Vec::new();
        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            null_mut(),
            0x17,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        ) < 0
            || enumerator.is_null()
        {
            return out;
        }
        let e_vtbl = *(enumerator as *const *const *const c_void);
        let get_device: unsafe extern "system" fn(
            *mut c_void,
            *const u16,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(5)));
        let mut wide: Vec<u16> = dev_id.encode_utf16().collect();
        wide.push(0);
        let mut dev: *mut c_void = null_mut();
        if get_device(enumerator, wide.as_ptr(), &mut dev) < 0 || dev.is_null() {
            release_com(enumerator);
            return out;
        }
        release_com(enumerator);

        let d_vtbl = *(dev as *const *const *const c_void);
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(d_vtbl.add(3)));
        let mut mgr2: *mut c_void = null_mut();
        let hr_m = activate(dev, &IID_IAUDIO_SESSION_MANAGER2, 0x17, null_mut(), &mut mgr2);
        release_com(dev);
        if hr_m < 0 || mgr2.is_null() {
            return out;
        }

        let m_vtbl = *(mgr2 as *const *const *const c_void);
        let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*(m_vtbl.add(5)));
        let mut sess_enum: *mut c_void = null_mut();
        if get_enum(mgr2, &mut sess_enum) < 0 || sess_enum.is_null() {
            release_com(mgr2);
            return out;
        }

        let se_vtbl = *(sess_enum as *const *const *const c_void);
        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
            std::mem::transmute(*(se_vtbl.add(3)));
        let get_sess: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*(se_vtbl.add(4)));

        let mut count: i32 = 0;
        let _ = get_count(sess_enum, &mut count);
        let my_pid = GetCurrentProcessId();

        for i in 0..count {
            let mut ctrl: *mut c_void = null_mut();
            if get_sess(sess_enum, i, &mut ctrl) < 0 || ctrl.is_null() {
                continue;
            }
            let c_vtbl = *(ctrl as *const *const *const c_void);
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*c_vtbl);
            let get_state: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
                std::mem::transmute(*(c_vtbl.add(3)));

            let mut state: i32 = 0;
            let _ = get_state(ctrl, &mut state);

            let mut pid: u32 = 0;
            let mut ctrl2: *mut c_void = null_mut();
            if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0 && !ctrl2.is_null() {
                let c2_vtbl = *(ctrl2 as *const *const *const c_void);
                let get_pid: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                    std::mem::transmute(*(c2_vtbl.add(14)));
                let _ = get_pid(ctrl2, &mut pid);
                release_com(ctrl2);
            }

            let mut peak: f32 = 0.0;
            let mut meter: *mut c_void = null_mut();
            if qi(ctrl, &IID_IAUDIO_METER_INFORMATION, &mut meter) >= 0 && !meter.is_null() {
                let mt_vtbl = *(meter as *const *const *const c_void);
                let get_peak: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT =
                    std::mem::transmute(*(mt_vtbl.add(3)));
                let _ = get_peak(meter, &mut peak);
                release_com(meter);
            }
            release_com(ctrl);

            if pid != my_pid && (state == 1 || peak > 0.0005) {
                let peak_db = (20.0 * peak.max(1e-5).log10()).clamp(-96.0, 0.0);
                let (exe_name, io_kbps) = query_process_name_and_io(pid, io_hist);
                if let Some(existing) = out.iter_mut().find(|a: &&mut ActiveAudioApp| a.pid == pid) {
                    if peak_db > existing.peak_db {
                        existing.peak_db = (peak_db * 10.0).round() / 10.0;
                    }
                } else {
                    out.push(ActiveAudioApp {
                        pid,
                        exe_name,
                        peak_db: (peak_db * 10.0).round() / 10.0,
                        io_kbps,
                    });
                }
            }
        }

        release_com(sess_enum);
        release_com(mgr2);
        out.sort_by(|a, b| b.peak_db.partial_cmp(&a.peak_db).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    unsafe fn query_amp_agent_meter_peak_default_endpoint(
        pid_is_amp: &mut HashMap<u32, bool>,
    ) -> f32 {
        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            null_mut(),
            0x17,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        ) < 0
            || enumerator.is_null()
        {
            return 0.0;
        }
        let e_vtbl = *(enumerator as *const *const *const c_void);
        let get_default: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(4)));

        let mut dev: *mut c_void = null_mut();
        if get_default(enumerator, 0, 1, &mut dev) < 0 || dev.is_null() {
            release_com(enumerator);
            return 0.0;
        }
        release_com(enumerator);

        let d_vtbl = *(dev as *const *const *const c_void);
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*(d_vtbl.add(3)));
        let mut mgr2: *mut c_void = null_mut();
        let hr_m = activate(dev, &IID_IAUDIO_SESSION_MANAGER2, 0x17, null_mut(), &mut mgr2);
        release_com(dev);
        if hr_m < 0 || mgr2.is_null() {
            return 0.0;
        }

        let m_vtbl = *(mgr2 as *const *const *const c_void);
        let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*(m_vtbl.add(5)));
        let mut sess_enum: *mut c_void = null_mut();
        if get_enum(mgr2, &mut sess_enum) < 0 || sess_enum.is_null() {
            release_com(mgr2);
            return 0.0;
        }

        let se_vtbl = *(sess_enum as *const *const *const c_void);
        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
            std::mem::transmute(*(se_vtbl.add(3)));
        let get_sess: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*(se_vtbl.add(4)));

        let mut count: i32 = 0;
        let _ = get_count(sess_enum, &mut count);
        if pid_is_amp.len() > 256 {
            pid_is_amp.clear();
        }

        let mut max_peak: f32 = 0.0;
        for i in 0..count {
            let mut ctrl: *mut c_void = null_mut();
            if get_sess(sess_enum, i, &mut ctrl) < 0 || ctrl.is_null() {
                continue;
            }
            let c_vtbl = *(ctrl as *const *const *const c_void);
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*c_vtbl);

            let mut pid: u32 = 0;
            let mut ctrl2: *mut c_void = null_mut();
            if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0 && !ctrl2.is_null() {
                let c2_vtbl = *(ctrl2 as *const *const *const c_void);
                let get_pid: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                    std::mem::transmute(*(c2_vtbl.add(14)));
                let _ = get_pid(ctrl2, &mut pid);
                release_com(ctrl2);
            }

            let is_amp = if pid == 0 {
                false
            } else if let Some(&cached) = pid_is_amp.get(&pid) {
                cached
            } else {
                let h = OpenProcess(0x1000, 0, pid);
                let matched = if h.is_null() {
                    false
                } else {
                    let mut buf = [0u16; 260];
                    let mut sz = buf.len() as u32;
                    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz) != 0 && sz > 0;
                    let _ = CloseHandle(h);
                    if ok {
                        let full = String::from_utf16_lossy(&buf[..(sz as usize)]);
                        full.rsplit(['\\', '/'])
                            .next()
                            .is_some_and(|n| n.eq_ignore_ascii_case("AMPLibraryAgent.exe"))
                    } else {
                        false
                    }
                };
                pid_is_amp.insert(pid, matched);
                matched
            };

            if is_amp {
                let mut peak: f32 = 0.0;
                let mut meter: *mut c_void = null_mut();
                if qi(ctrl, &IID_IAUDIO_METER_INFORMATION, &mut meter) >= 0 && !meter.is_null() {
                    let mt_vtbl = *(meter as *const *const *const c_void);
                    let get_peak: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT =
                        std::mem::transmute(*(mt_vtbl.add(3)));
                    let _ = get_peak(meter, &mut peak);
                    release_com(meter);
                }
                if peak.is_finite() && peak > max_peak {
                    max_peak = peak;
                }
            }
            release_com(ctrl);
        }

        release_com(sess_enum);
        release_com(mgr2);
        max_peak
    }

    struct LoopbackCapture {
        dev_id: String,
        dev_name: String,
        sample_rate: u32,
        bit_depth: u16,
        channels: u16,
        fmt: crate::viz_support::ParsedWasapiWaveFormat,
        audio_client: *mut c_void,
        capture_client: *mut c_void,
    }

    impl LoopbackCapture {
        unsafe fn open_target(override_id: Option<&str>) -> Option<Self> {
            let mut enumerator: *mut c_void = null_mut();
            if CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                null_mut(),
                0x17,
                &IID_IMMDEVICE_ENUMERATOR,
                &mut enumerator,
            ) < 0
                || enumerator.is_null()
            {
                return None;
            }
            let e_vtbl = *(enumerator as *const *const *const c_void);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(4)));
            let get_device: unsafe extern "system" fn(
                *mut c_void,
                *const u16,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(e_vtbl.add(5)));

            let mut dev: *mut c_void = null_mut();
            if let Some(oid) = override_id.filter(|s| !is_follow_system_default_device_id(s)) {
                let mut wide: Vec<u16> = oid.encode_utf16().collect();
                wide.push(0);
                let _ = get_device(enumerator, wide.as_ptr(), &mut dev);
            }
            if dev.is_null() && (get_default(enumerator, 0, 1, &mut dev) < 0 || dev.is_null()) {
                dev = null_mut();
                if get_default(enumerator, 0, 0, &mut dev) < 0 || dev.is_null() {
                    release_com(enumerator);
                    return None;
                }
            }
            release_com(enumerator);

            let dev_id = read_device_id(dev);
            let dev_name = read_device_friendly_name(dev);

            let d_vtbl = *(dev as *const *const *const c_void);
            let activate: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(d_vtbl.add(3)));

            let mut audio_client: *mut c_void = null_mut();
            let hr_act = activate(dev, &IID_IAUDIO_CLIENT, 0x17, null_mut(), &mut audio_client);
            release_com(dev);
            if hr_act < 0 || audio_client.is_null() {
                return None;
            }

            let c_vtbl = *(audio_client as *const *const *const c_void);
            let get_mix: unsafe extern "system" fn(*mut c_void, *mut *mut WAVEFORMATEX) -> HRESULT =
                std::mem::transmute(*(c_vtbl.add(8)));
            let init_fn: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                i64,
                i64,
                *const WAVEFORMATEX,
                *const GUID,
            ) -> HRESULT = std::mem::transmute(*(c_vtbl.add(3)));
            let start_fn: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*(c_vtbl.add(10)));
            let get_service: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*(c_vtbl.add(14)));

            let mut fmt_ptr: *mut WAVEFORMATEX = null_mut();
            if get_mix(audio_client, &mut fmt_ptr) < 0 || fmt_ptr.is_null() {
                release_com(audio_client);
                return None;
            }

            let wf = std::ptr::read_unaligned(fmt_ptr);
            let raw_len = if wf.w_format_tag == 0xFFFE && wf.cb_size >= 22 {
                std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
            } else {
                std::mem::size_of::<WAVEFORMATEX>()
            };
            let raw_fmt = std::slice::from_raw_parts(fmt_ptr as *const u8, raw_len);
            let parsed_fmt = crate::viz_support::parse_wasapi_waveformat_bytes(raw_fmt).unwrap_or(
                crate::viz_support::ParsedWasapiWaveFormat {
                    sample_rate: wf.n_samples_per_sec.max(8_000),
                    channels: wf.n_channels.max(1),
                    bits_per_sample: wf.w_bits_per_sample.max(16),
                    valid_bits_per_sample: wf.w_bits_per_sample.max(16),
                    bytes_per_sample: (wf.w_bits_per_sample as usize / 8).max(2),
                    block_align: (wf.n_channels.max(1) as usize)
                        * (wf.w_bits_per_sample as usize / 8).max(2),
                    channel_mask: 0x3,
                    is_float: wf.w_format_tag == 3,
                },
            );
            let sample_rate = parsed_fmt.sample_rate.max(8_000);
            let channels = parsed_fmt.channels.max(1);
            let valid_bits = parsed_fmt.valid_bits_per_sample;

            // 50ms shared loopback buffer for glitch-free capture across high-SR USB DACs & load spikes
            let hr_init = init_fn(
                audio_client,
                0,
                0x0002_0000,
                500_000,
                0,
                fmt_ptr,
                null(),
            );
            CoTaskMemFree(fmt_ptr as *mut c_void);
            if hr_init < 0 {
                release_com(audio_client);
                return None;
            }

            let mut capture_client: *mut c_void = null_mut();
            if get_service(audio_client, &IID_IAUDIO_CAPTURE_CLIENT, &mut capture_client) < 0
                || capture_client.is_null()
            {
                release_com(audio_client);
                return None;
            }

            if start_fn(audio_client) < 0 {
                release_com(capture_client);
                release_com(audio_client);
                return None;
            }

            Some(Self {
                dev_id,
                dev_name,
                sample_rate,
                bit_depth: valid_bits,
                channels,
                fmt: parsed_fmt,
                audio_client,
                capture_client,
            })
        }

        unsafe fn close(self) {
            if !self.audio_client.is_null() {
                let c_vtbl = *(self.audio_client as *const *const *const c_void);
                let stop_fn: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(*(c_vtbl.add(11)));
                let _ = stop_fn(self.audio_client);
            }
            release_com(self.capture_client);
            release_com(self.audio_client);
        }
    }

    static WORKER_STARTED: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));

    struct LoopbackWorkerExitGuard;
    impl Drop for LoopbackWorkerExitGuard {
        fn drop(&mut self) {
            let mut started = WORKER_STARTED.lock().unwrap_or_else(|e| {
                crate::logger::error(
                    "audio_viz",
                    "WORKER_STARTED mutex poisoned during am-wasapi-viz exit; recovering",
                );
                e.into_inner()
            });
            *started = false;
        }
    }

    pub fn ensure_loopback_worker() {
        if std::env::var_os("AM_LIGHT_TEST_SANDBOX").is_some() {
            return;
        }
        let mut started = WORKER_STARTED.lock().unwrap_or_else(|e| {
            crate::logger::error(
                "audio_viz",
                "WORKER_STARTED mutex poisoned in ensure_loopback_worker; recovering",
            );
            e.into_inner()
        });
        if *started {
            return;
        }

        match std::thread::Builder::new()
            .name("am-wasapi-viz".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _exit_guard = LoopbackWorkerExitGuard;
                unsafe {
                let _com_guard = ComGuard(CoInitializeEx(null_mut(), 0) >= 0);
                let _ = crate::viz_support::init_process_com_security();
                // Populate lock-free spatial readiness cache off-lock at worker startup.
                let mut last_spatial_epoch = OUTPUT_DEVICE_EPOCH.load(Ordering::Acquire);
                let _ = refresh_default_endpoint_spatial_ready_cache();
                let mut cap: Option<LoopbackCapture> = None;
                let mut accum = ForensicAccumulator::new(48_000);
                let mut bpm_neural = crate::bpm_detector::BpmEngine::new_embedded();
                let mut tempo = TempoTracker::new(CANONICAL_VIZ_SR);
                let mut chorus_neural = crate::chorus_detector::ChorusEngine::new_embedded();
                let mut chorus_heuristic = ChorusDetector::new();
                let mut last_spec_64 = [0.0f32; 64];
                let mut spec_analyzer = SharedSpectrumAnalyzer::new();
                let mut spec_buf_4096: Vec<[f32; 2]> = vec![[0.0, 0.0]; 4096];
                let mut canonical_scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
                let mut pre_agc_48k_scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
                let mut fft_win_buf: Vec<f32> = vec![0.0; accum.fft_len()];
                let mut pcm_scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);

                let mut last_packet_at = Instant::now() - Duration::from_secs(10);
                let mut last_raw_packet_at = Instant::now() - Duration::from_secs(10);
                let mut was_silent_long = false;
                let mut was_live_prev = false;
                let mut was_full_viz = false;
                let mut was_osu_active = false;
                let mut prev_bpm_mode = get_bpm_detector_mode();
                let mut prev_kiai_mode = get_kiai_detector_mode();
                let mut last_dev_check = Instant::now();
                let mut last_shared_fft = Instant::now() - Duration::from_secs(1);
                let mut last_forensic_fft = Instant::now() - Duration::from_secs(1);
                let mut last_session_poll = Instant::now() - Duration::from_secs(2);
                let mut cached_apps: Vec<ActiveAudioApp> = Vec::new();
                let mut io_hist: HashMap<u32, (u64, Instant)> = HashMap::new();
                let mut pid_is_amp: HashMap<u32, bool> = HashMap::new();
                let mut onset_watch_epoch_seen: u64 = 0;
                let mut onset_watch_started = Instant::now();
                let mut last_onset_meter_poll = Instant::now() - Duration::from_secs(1);

                loop {
                    let cur_spatial_epoch = OUTPUT_DEVICE_EPOCH.load(Ordering::Acquire);
                    if cur_spatial_epoch != last_spatial_epoch {
                        last_spatial_epoch = cur_spatial_epoch;
                        let _ = refresh_default_endpoint_spatial_ready_cache();
                    }

                    // Pause WASAPI loopback cleanly while synthetic generator / studio mode owns the shared stream
                    if SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire) {
                        if let Some(old) = cap.take() {
                            old.close();
                        }
                        was_live_prev = false;
                        let (_, cvar) = &*WAKE_COND;
                        let mut g = lock_wake_cond();
                        while SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire)
                            && OUTPUT_DEVICE_EPOCH.load(Ordering::Acquire) == last_spatial_epoch
                        {
                            let (next_g, _) = cvar
                                .wait_timeout(g, Duration::from_millis(80))
                                .unwrap_or_else(|e| {
                                    if !WAKE_COND_POISON_LOGGED.swap(true, Ordering::AcqRel) {
                                        crate::logger::error(
                                            "audio_viz",
                                            "WAKE_COND poisoned across synthetic wait_timeout in am-wasapi-viz; recovering",
                                        );
                                    }
                                    e.into_inner()
                                });
                            g = next_g;
                        }
                        *g = false;
                        continue;
                    }

                    let mut awaiting_onset = AMP_AWAITING_ONSET.load(Ordering::Acquire);
                    let sub_mode = viz_sub_mode();
                    let viz_sub = sub_mode != VizSubMode::Off;
                    let full_viz = sub_mode == VizSubMode::FullVisualizer;

                    // Zero-CPU Condvar sleep when UI is NOT subscribed to visualizer AND not awaiting onset
                    if !viz_sub && !awaiting_onset {
                        if let Some(old) = cap.take() {
                            old.close();
                        }
                        if !SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire) {
                            bpm_neural.reset();
                            tempo.reset();
                            chorus_neural.reset();
                            chorus_heuristic.reset();
                            last_spec_64 = [0.0; 64];
                            clear_shared_tempo();
                            clear_shared_chorus();
                            {
                                let mut rs = rw_write_recover(&RING_STATE, "RING_STATE");
                                rs.active_signal = false;
                            }
                            {
                                let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
                                sp.raw_32 = [0.0; 32];
                                sp.raw_64 = [0.0; 64];
                                sp.raw_l_64 = [0.0; 64];
                                sp.raw_r_64 = [0.0; 64];
                                sp.raw_120 = [0.0; 120];
                            }
                        }
                        was_live_prev = false;
                        let (_, cvar) = &*WAKE_COND;
                        let mut g = lock_wake_cond();
                        while !is_viz_subscribed()
                            && !AMP_AWAITING_ONSET.load(Ordering::Acquire)
                            && !SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire)
                            && OUTPUT_DEVICE_EPOCH.load(Ordering::Acquire) == last_spatial_epoch
                        {
                            let (next_g, _) = cvar
                                .wait_timeout(g, Duration::from_secs(5))
                                .unwrap_or_else(|e| {
                                    if !WAKE_COND_POISON_LOGGED.swap(true, Ordering::AcqRel) {
                                        crate::logger::error(
                                            "audio_viz",
                                            "WAKE_COND poisoned across wait_timeout in am-wasapi-viz; recovering",
                                        );
                                    }
                                    e.into_inner()
                                });
                            g = next_g;
                        }
                        *g = false;
                        continue;
                    }

                    if awaiting_onset {
                        let cur_ep = AMP_ONSET_EPOCH.load(Ordering::Acquire);
                        if cur_ep != onset_watch_epoch_seen {
                            onset_watch_epoch_seen = cur_ep;
                            onset_watch_started = Instant::now();
                        }
                        if onset_watch_started.elapsed() > Duration::from_secs(10) {
                            AMP_AWAITING_ONSET.store(false, Ordering::Release);
                            awaiting_onset = false;
                        } else if last_onset_meter_poll.elapsed() >= Duration::from_millis(24) {
                            last_onset_meter_poll = Instant::now();
                            let peak = query_amp_agent_meter_peak_default_endpoint(&mut pid_is_amp);
                            if peak > 1.0e-4 {
                                AMP_AGENT_SESSION_ACTIVE.store(true, Ordering::Release);
                                AMP_ONSET_DETECTED_EPOCH.store(cur_ep, Ordering::Release);
                                AMP_AWAITING_ONSET.store(false, Ordering::Release);
                                awaiting_onset = false;
                                wake_registered_ui_window();
                            } else {
                                AMP_AGENT_SESSION_ACTIVE.store(false, Ordering::Release);
                            }
                        }
                        if !viz_sub {
                            std::thread::sleep(Duration::from_millis(25));
                            continue;
                        }
                    }

                    if INSPECTOR_PAUSED.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(80));
                        continue;
                    }

                    if FORCE_REBIND_CAPTURE.swap(false, Ordering::AcqRel) {
                        if let Some(old) = cap.take() {
                            old.close();
                        }
                    }

                    if last_dev_check.elapsed() > Duration::from_millis(1000) {
                        last_dev_check = Instant::now();
                        let ovr = effective_capture_target_id();
                        if let Some(ref cur) = cap {
                            if let Some(ref oid) = ovr {
                                if &cur.dev_id != oid {
                                    if let Some(old) = cap.take() {
                                        old.close();
                                    }
                                    INSPECTOR_RESET.store(true, Ordering::Release);
                                }
                            } else if let Some(def_id) = get_system_default_audio_device_id() {
                                if def_id != cur.dev_id {
                                    if let Some(old) = cap.take() {
                                        old.close();
                                    }
                                    OUTPUT_DEVICE_EPOCH.fetch_add(1, Ordering::AcqRel);
                                    INSPECTOR_RESET.store(true, Ordering::Release);
                                }
                            }
                        }
                    }

                    if cap.is_none() {
                        let ovr = effective_capture_target_id();
                        cap = LoopbackCapture::open_target(ovr.as_deref());
                        if let Some(ref c) = cap {
                            accum = ForensicAccumulator::new(c.sample_rate);
                            bpm_neural.reset();
                            tempo.reset();
                            chorus_neural.reset();
                            chorus_heuristic.reset();
                            last_spec_64 = [0.0; 64];
                            clear_shared_tempo();
                            clear_shared_chorus();
                            fft_win_buf.resize(accum.fft_len(), 0.0);
                            {
                                let mut rs = rw_write_recover(&RING_STATE, "RING_STATE");
                                rs.stereo.fill([0.0, 0.0]);
                                rs.write_pos = 0;
                                rs.canonical.reset();
                                rs.active_signal = false;
                                rs.device_id = c.dev_id.clone();
                                rs.device_name = c.dev_name.clone();
                                rs.sample_rate = c.sample_rate;
                                rs.bit_depth = c.bit_depth;
                                rs.channels = c.channels;
                                rs.peak_db_l = -96.0;
                                rs.peak_db_r = -96.0;
                                rs.rms_db = -96.0;
                                rs.dynamic_range_db = 0.0;
                            }
                            {
                                let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
                                *sp = SharedSpectrumState::default();
                            }
                            clear_forensic_summary();
                            was_live_prev = false;
                        } else {
                            std::thread::sleep(Duration::from_millis(450));
                            continue;
                        }
                    }

                    if INSPECTOR_RESET.swap(false, Ordering::AcqRel) {
                        accum.reset();
                        bpm_neural.reset();
                        tempo.reset();
                        chorus_neural.reset();
                        chorus_heuristic.reset();
                        last_spec_64 = [0.0; 64];
                        clear_forensic_summary();
                        clear_shared_tempo();
                        clear_shared_chorus();
                    }
                    if TEMPO_RESET.swap(false, Ordering::AcqRel) {
                        bpm_neural.reset();
                        tempo.reset();
                        chorus_neural.reset();
                        chorus_heuristic.reset();
                        last_spec_64 = [0.0; 64];
                        clear_shared_tempo();
                        clear_shared_chorus();
                    }

                    let mut peak_l = 0.0f32;
                    let mut peak_r = 0.0f32;
                    let mut sum_sq = 0.0f32;
                    let mut sum_l2 = 0.0f32;
                    let mut sum_r2 = 0.0f32;
                    let mut sum_lr = 0.0f32;
                    let mut sum_mid2 = 0.0f32;
                    let mut sum_side2 = 0.0f32;
                    let mut total_frames = 0usize;
                    let mut broken = false;
                    pcm_scratch.clear();

                    if let Some(ref c) = cap {
                        let cap_vtbl = *(c.capture_client as *const *const *const c_void);
                        let get_next_size: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                            std::mem::transmute(*(cap_vtbl.add(5)));
                        let get_buf: unsafe extern "system" fn(
                            *mut c_void,
                            *mut *mut u8,
                            *mut u32,
                            *mut u32,
                            *mut u64,
                            *mut u64,
                        ) -> HRESULT = std::mem::transmute(*(cap_vtbl.add(3)));
                        let rel_buf: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                            std::mem::transmute(*(cap_vtbl.add(4)));

                        let mut packet_frames: u32 = 0;
                        if get_next_size(c.capture_client, &mut packet_frames) < 0 {
                            broken = true;
                        } else {
                            const MAX_LOOPBACK_PACKETS_PER_TICK: usize = 64;
                            let mut drained_packets: usize = 0;
                            while packet_frames > 0
                                && drained_packets < MAX_LOOPBACK_PACKETS_PER_TICK
                            {
                                drained_packets += 1;
                                let mut data_ptr: *mut u8 = null_mut();
                                let mut num_frames: u32 = 0;
                                let mut flags: u32 = 0;
                                let mut dev_pos: u64 = 0;
                                let mut qpc_pos: u64 = 0;
                                if get_buf(
                                    c.capture_client,
                                    &mut data_ptr,
                                    &mut num_frames,
                                    &mut flags,
                                    &mut dev_pos,
                                    &mut qpc_pos,
                                ) < 0
                                {
                                    broken = true;
                                    break;
                                }
                                if num_frames == 0 {
                                    let _ = rel_buf(c.capture_client, 0);
                                    break;
                                }

                                let silent = (flags & 0x2) != 0 || data_ptr.is_null();
                                let stride = c.fmt.block_align.max(2);

                                for f in 0..(num_frames as usize) {
                                    let (sl, sr) = if silent {
                                        (0.0f32, 0.0f32)
                                    } else {
                                        let frame_slice = std::slice::from_raw_parts(
                                            data_ptr.add(f * stride),
                                            stride,
                                        );
                                        let [l, r] =
                                            crate::viz_support::decode_wasapi_frame_to_stereo(
                                                frame_slice,
                                                &c.fmt,
                                            );
                                        (l.clamp(-1.5, 1.5), r.clamp(-1.5, 1.5))
                                    };

                                    peak_l = peak_l.max(sl.abs());
                                    peak_r = peak_r.max(sr.abs());
                                    let mono = 0.5 * (sl + sr);
                                    let side = 0.5 * (sl - sr);
                                    sum_sq += 0.5 * (sl * sl + sr * sr);
                                    sum_l2 += sl * sl;
                                    sum_r2 += sr * sr;
                                    sum_lr += sl * sr;
                                    sum_mid2 += mono * mono;
                                    sum_side2 += side * side;
                                    pcm_scratch.push([sl, sr]);
                                }

                                total_frames += num_frames as usize;
                                let _ = rel_buf(c.capture_client, num_frames);
                                if get_next_size(c.capture_client, &mut packet_frames) < 0 {
                                    broken = true;
                                    break;
                                }
                            }
                        }
                    }

                    if broken {
                        if let Some(old) = cap.take() {
                            old.close();
                        }
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }

                    if SYNTHETIC_MODE_ACTIVE.load(Ordering::Acquire) {
                        continue;
                    }

                    let inspector_active =
                        full_viz && INSPECTOR_STYLE_ACTIVE.load(Ordering::Acquire);
                    let mut is_live = false;

                    if let Some(ref c) = cap {
                        // Commit raw stereo samples (for forensic FFT) and run canonical 48 kHz AGC pipeline
                        let mut mono_tail_for_fft = false;
                        let mut shared_fft_kind: u8 = 0; // 0=none, 1=mini2048 (~30Hz), 2=full4096 (~60Hz)
                        let mut block_rms_db = -96.0f32;
                        let mut block_width_pct = 0.0f32;
                        let mut has_block_metrics = false;
                        let bpm_mode = get_bpm_detector_mode();
                        let kiai_mode = get_kiai_detector_mode();
                        let osu_active = full_viz && OSU_CIRCLE_STYLE_ACTIVE.load(Ordering::Acquire);
                        let run_bpm_neural = full_viz && bpm_mode == BpmDetectorMode::Neural;
                        let run_tempo_heuristic = full_viz
                            && (bpm_mode == BpmDetectorMode::Heuristic
                                || (osu_active && kiai_mode == KiaiDetectorMode::Heuristic));
                        let run_chorus_neural = osu_active && kiai_mode == KiaiDetectorMode::Neural;
                        let run_chorus_heuristic =
                            osu_active && kiai_mode == KiaiDetectorMode::Heuristic;
                        if bpm_mode != prev_bpm_mode {
                            if bpm_mode == BpmDetectorMode::Neural {
                                bpm_neural.reset();
                            } else {
                                tempo.reset();
                            }
                            prev_bpm_mode = bpm_mode;
                        }
                        if kiai_mode != prev_kiai_mode || (!osu_active && was_osu_active) {
                            chorus_neural.reset();
                            chorus_heuristic.reset();
                            clear_shared_chorus();
                            prev_kiai_mode = kiai_mode;
                        }
                        was_osu_active = osu_active;
                        let use_pre_agc_48k_tap =
                            (run_bpm_neural || run_chorus_neural) && c.sample_rate > CANONICAL_VIZ_SR;
                        canonical_scratch.clear();
                        pre_agc_48k_scratch.clear();
                        {
                            let mut rs = rw_write_recover(&RING_STATE, "RING_STATE");
                            rs.device_id = c.dev_id.clone();
                            rs.device_name = c.dev_name.clone();
                            rs.sample_rate = c.sample_rate;
                            rs.bit_depth = c.bit_depth;
                            rs.channels = c.channels;

                            if !pcm_scratch.is_empty() {
                                last_raw_packet_at = Instant::now();
                                if inspector_active {
                                    for &lr in &pcm_scratch {
                                        let wp = rs.write_pos;
                                        rs.stereo[wp] = lr;
                                        rs.write_pos = (wp + 1) & RING_MASK;
                                    }
                                }
                                rs.canonical.push_batch_with_mode(
                                    c.sample_rate,
                                    &pcm_scratch,
                                    if run_tempo_heuristic {
                                        Some(&mut canonical_scratch)
                                    } else {
                                        None
                                    },
                                    if use_pre_agc_48k_tap {
                                        Some(&mut pre_agc_48k_scratch)
                                    } else {
                                        None
                                    },
                                    full_viz,
                                );
                            } else if rs.canonical.active_signal()
                                && last_raw_packet_at.elapsed() >= Duration::from_millis(40)
                            {
                                let sil_len = if full_viz { 480 } else { 1584 };
                                rs.canonical.push_silence_samples_with_mode(sil_len, full_viz);
                            }

                            is_live = rs.canonical.active_signal();
                            rs.active_signal = is_live;

                            if is_live {
                                if full_viz && last_shared_fft.elapsed() >= Duration::from_millis(16)
                                {
                                    rs.canonical.copy_latest_stereo(&mut spec_buf_4096);
                                    shared_fft_kind = 2;
                                } else if !full_viz
                                    && last_shared_fft.elapsed() >= Duration::from_millis(32)
                                {
                                    rs.canonical.copy_latest_stereo(&mut spec_buf_4096[..2048]);
                                    shared_fft_kind = 1;
                                }
                            }

                            if full_viz {
                                if is_live && total_frames > 0 {
                                    let rms = (sum_sq / (total_frames as f32)).sqrt();
                                    let dl = (20.0 * peak_l.max(1.58e-5).log10()).clamp(-96.0, 0.0);
                                    let dr = (20.0 * peak_r.max(1.58e-5).log10()).clamp(-96.0, 0.0);
                                    let drms = (20.0 * rms.max(1.58e-5).log10()).clamp(-96.0, 0.0);
                                    let crest = (dl.max(dr) - drms).max(0.0);
                                    let denom = (sum_l2 * sum_r2).sqrt();
                                    let corr = if denom > 1e-9 {
                                        (sum_lr / denom).clamp(-1.0, 1.0)
                                    } else {
                                        1.0
                                    };
                                    let tot_ms = sum_mid2 + sum_side2;
                                    let width = if tot_ms > 1e-9 {
                                        ((sum_side2 / tot_ms).sqrt() * 140.0).clamp(0.0, 100.0)
                                    } else {
                                        0.0
                                    };
                                    rs.peak_db_l = rs.peak_db_l * 0.45 + dl * 0.55;
                                    rs.peak_db_r = rs.peak_db_r * 0.45 + dr * 0.55;
                                    rs.rms_db = rs.rms_db * 0.55 + drms * 0.45;
                                    rs.dynamic_range_db = rs.dynamic_range_db * 0.65 + crest * 0.35;
                                    rs.phase_correlation = rs.phase_correlation * 0.6 + corr * 0.4;
                                    rs.stereo_width_pct = rs.stereo_width_pct * 0.6 + width * 0.4;
                                    block_rms_db = drms;
                                    block_width_pct = width;
                                    has_block_metrics = true;
                                } else if !is_live {
                                    rs.peak_db_l = -96.0;
                                    rs.peak_db_r = -96.0;
                                    rs.rms_db = -96.0;
                                    rs.dynamic_range_db = 0.0;
                                }

                                if inspector_active
                                    && is_live
                                    && last_forensic_fft.elapsed() >= Duration::from_millis(16)
                                {
                                    last_forensic_fft = Instant::now();
                                    let flen = accum.fft_len();
                                    let start = (rs.write_pos + RING_LEN - flen) & RING_MASK;
                                    for i in 0..flen {
                                        let lr = rs.stereo[(start + i) & RING_MASK];
                                        fft_win_buf[i] = 0.5 * (lr[0] + lr[1]);
                                    }
                                    mono_tail_for_fft = true;
                                }
                            }
                        }

                        if is_live {
                            if was_silent_long && AUTO_RESET_SILENCE.load(Ordering::Acquire) {
                                accum.reset();
                                bpm_neural.reset();
                                tempo.reset();
                                chorus_neural.reset();
                                chorus_heuristic.reset();
                                last_spec_64 = [0.0; 64];
                                clear_forensic_summary();
                                clear_shared_tempo();
                                clear_shared_chorus();
                            }
                            was_silent_long = false;
                            last_packet_at = Instant::now();
                            // Run ForensicAccumulator ONLY in AudioInspector mode;
                            // gate neural BpmEngine vs heuristic TempoTracker strictly to active BpmDetectorMode!
                            if full_viz {
                                if inspector_active && !pcm_scratch.is_empty() {
                                    accum.observe_pcm_samples(&pcm_scratch);
                                }
                                let (neural_pcm, neural_sr): (&[[f32; 2]], u32) =
                                    if use_pre_agc_48k_tap {
                                        (&pre_agc_48k_scratch, CANONICAL_VIZ_SR)
                                    } else {
                                        (&pcm_scratch, c.sample_rate)
                                    };
                                let neural_bpm_snap =
                                    if run_bpm_neural && !neural_pcm.is_empty() {
                                        bpm_neural.push_pcm(neural_pcm, neural_sr)
                                    } else {
                                        None
                                    };
                                let heuristic_updated =
                                    run_tempo_heuristic && !canonical_scratch.is_empty();
                                if heuristic_updated {
                                    tempo.observe_stereo_pcm(&canonical_scratch);
                                }
                                if neural_bpm_snap.is_some() || heuristic_updated {
                                    let mut ts = rw_write_recover(&SHARED_TEMPO, "SHARED_TEMPO");
                                    if let Some(nb) = neural_bpm_snap {
                                        ts.neural_bpm = nb.bpm;
                                        ts.neural_beat_phase = nb.beat_phase;
                                        ts.neural_beat_seq = nb.beat_seq;
                                    }
                                    if heuristic_updated {
                                        ts.heuristic_bpm = tempo.locked_bpm;
                                        ts.heuristic_beat_phase = tempo.beat_phase;
                                        ts.heuristic_beat_seq = tempo.beat_seq;
                                    }
                                }
                            }
                        } else if last_packet_at.elapsed() >= Duration::from_millis(2200) {
                            if !was_silent_long && AUTO_RESET_SILENCE.load(Ordering::Acquire) {
                                accum.reset();
                                bpm_neural.reset();
                                tempo.reset();
                                chorus_neural.reset();
                                chorus_heuristic.reset();
                                last_spec_64 = [0.0; 64];
                                clear_forensic_summary();
                                clear_shared_tempo();
                                clear_shared_chorus();
                            }
                            was_silent_long = true;
                        }

                        // Compute shared 4096-pt stereo+mono / 2048-pt canonical FFT on loopback DSP thread (~60 Hz / ~30 Hz)
                        if shared_fft_kind == 2 {
                            last_shared_fft = Instant::now();
                            let bands = spec_analyzer.compute_canonical_stereo_4096(&spec_buf_4096);
                            last_spec_64 = bands.raw_64;
                            let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
                            sp.seq = sp.seq.wrapping_add(1).max(1);
                            sp.raw_32 = bands.raw_32;
                            sp.raw_64 = bands.raw_64;
                            sp.raw_l_64 = bands.raw_l_64;
                            sp.raw_r_64 = bands.raw_r_64;
                            sp.raw_120 = bands.raw_120;
                        } else if shared_fft_kind == 1 {
                            last_shared_fft = Instant::now();
                            let r32 = spec_analyzer
                                .compute_canonical_32_fast(&spec_buf_4096[..2048]);
                            let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
                            sp.seq = sp.seq.wrapping_add(1).max(1);
                            sp.raw_32 = r32;
                        } else if !is_live && was_live_prev {
                            last_spec_64 = [0.0; 64];
                            clear_shared_chorus();
                            let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
                            sp.raw_32 = [0.0; 32];
                            sp.raw_64 = [0.0; 64];
                            sp.raw_l_64 = [0.0; 64];
                            sp.raw_r_64 = [0.0; 64];
                            sp.raw_120 = [0.0; 120];
                        }

                        if osu_active && is_live {
                            let (neural_pcm, neural_sr): (&[[f32; 2]], u32) =
                                if use_pre_agc_48k_tap {
                                    (&pre_agc_48k_scratch, CANONICAL_VIZ_SR)
                                } else {
                                    (&pcm_scratch, c.sample_rate)
                                };
                            let neural_dual = if run_chorus_neural && !neural_pcm.is_empty() {
                                chorus_neural.push_pcm_dual(neural_pcm, neural_sr)
                            } else {
                                None
                            };
                            let updated_heur = run_chorus_heuristic && has_block_metrics;
                            if updated_heur {
                                let block_dt =
                                    (total_frames as f32) / (c.sample_rate.max(8_000) as f32);
                                chorus_heuristic.observe(
                                    block_dt,
                                    block_rms_db,
                                    block_width_pct,
                                    &last_spec_64,
                                    tempo.recent_flux(),
                                );
                            }
                            if neural_dual.is_some() || updated_heur {
                                let mut cs = rw_write_recover(&SHARED_CHORUS, "SHARED_CHORUS");
                                if let Some(dual) = neural_dual {
                                    cs.neural_aggressive_active = dual.aggressive.active;
                                    cs.neural_aggressive_intensity = dual.aggressive.intensity;
                                    cs.neural_conservative_active = dual.conservative.active;
                                    cs.neural_conservative_intensity = dual.conservative.intensity;
                                }
                                if updated_heur {
                                    cs.heuristic_active = chorus_heuristic.is_active();
                                    cs.heuristic_intensity = chorus_heuristic.intensity();
                                }
                            }
                        } else if !full_viz && was_full_viz {
                            bpm_neural.reset();
                            tempo.reset();
                            chorus_neural.reset();
                            chorus_heuristic.reset();
                            last_spec_64 = [0.0; 64];
                            clear_shared_tempo();
                            clear_shared_chorus();
                        }
                        was_full_viz = full_viz;

                        // Wake idle UI window immediately when audio transitions from silence -> active
                        let onset_now = is_live && !was_live_prev;
                        if onset_now {
                            if inspector_active {
                                cached_apps =
                                    query_active_audio_apps_on_device(&c.dev_id, &mut io_hist);
                                last_session_poll = Instant::now();
                                if !AMP_AWAITING_ONSET.load(Ordering::Acquire) {
                                    let amp_on = cached_apps.iter().any(|a| {
                                        a.exe_name.eq_ignore_ascii_case("AMPLibraryAgent.exe")
                                            && a.peak_db > -80.0
                                    });
                                    AMP_AGENT_SESSION_ACTIVE.store(amp_on, Ordering::Release);
                                }
                            }
                            wake_registered_ui_window();
                        } else if !is_live && !AMP_AWAITING_ONSET.load(Ordering::Acquire) {
                            AMP_AGENT_SESSION_ACTIVE.store(false, Ordering::Release);
                        }
                        was_live_prev = is_live;

                        // Update forensic 4096/8192-pt FFT & Spek column ONLY in AudioInspector mode
                        if inspector_active && mono_tail_for_fft {
                            if last_session_poll.elapsed() >= Duration::from_millis(850) {
                                last_session_poll = Instant::now();
                                cached_apps =
                                    query_active_audio_apps_on_device(&c.dev_id, &mut io_hist);
                                if !AMP_AWAITING_ONSET.load(Ordering::Acquire) {
                                    let amp_on = cached_apps.iter().any(|a| {
                                        a.exe_name.eq_ignore_ascii_case("AMPLibraryAgent.exe")
                                            && a.peak_db > -80.0
                                    });
                                    AMP_AGENT_SESSION_ACTIVE.store(amp_on, Ordering::Release);
                                }
                            }
                            let (inst_spec, inst_cut) = accum.process_fft_window(&fft_win_buf);
                            let (
                                tier_code,
                                verdict_title,
                                estimated_bitrate,
                                confidence_pct,
                                forensic_notes,
                                cutoff_hz,
                                brickwall_drop_db,
                                has_brickwall_cut,
                            ) = accum.evaluate_verdict();

                            {
                                let mut fs = rw_write_recover(&FORENSIC_SUMMARY, "FORENSIC_SUMMARY");
                                fs.inst_spectrum_db = inst_spec;
                                fs.peak_envelope_db = accum.peak_env_db.clone();
                                fs.inst_spectrum_low24_db = accum.smooth_inst_low24_db.clone();
                                fs.peak_envelope_low24_db = accum.peak_env_low24_db.clone();
                                fs.tier_code = tier_code;
                                fs.verdict_title = verdict_title;
                                fs.estimated_bitrate = estimated_bitrate;
                                fs.confidence_pct = confidence_pct;
                                fs.forensic_notes = forensic_notes;
                                fs.cutoff_hz = cutoff_hz;
                                fs.inst_cutoff_hz = inst_cut;
                                fs.brickwall_drop_db = brickwall_drop_db;
                                fs.has_brickwall_cut = has_brickwall_cut;
                                fs.mdct_hole_pct =
                                    (accum.mdct_hole_ema * 10.0).round() / 10.0;
                                fs.detected_bit_grid = accum.detected_bit_grid_label();
                                fs.clip_count = accum.clip_count;
                                fs.analyzed_frames = accum.analyzed_frames;
                                fs.active_apps = cached_apps.clone();
                            }

                            // Keep lightweight LATEST_VIZ device metadata fresh WITHOUT burning dead 32x512 Goertzel!
                            {
                                let mut lv = rw_write_recover(&LATEST_VIZ, "LATEST_VIZ");
                                lv.active_signal = is_live;
                                lv.device_id = c.dev_id.clone();
                                lv.device_name = c.dev_name.clone();
                                lv.device_sample_rate = c.sample_rate;
                                lv.device_bit_depth = c.bit_depth;
                                lv.device_channels = c.channels;
                                let rs = rw_read_recover(&RING_STATE, "RING_STATE");
                                lv.peak_db_l = rs.peak_db_l;
                                lv.peak_db_r = rs.peak_db_r;
                                lv.rms_db = rs.rms_db;
                                lv.crest_db = rs.dynamic_range_db;
                                lv.phase_correlation = rs.phase_correlation;
                                lv.stereo_width_pct = rs.stereo_width_pct;
                            }
                        } else if full_viz && !is_live {
                            // During silence on Visualizer page, decay spectrum once and sleep deeply (~60ms) so CPU < 0.1%
                            {
                                let mut fs = rw_write_recover(&FORENSIC_SUMMARY, "FORENSIC_SUMMARY");
                                let mut any_above = false;
                                for v in &mut fs.inst_spectrum_db {
                                    if *v > -109.5 {
                                        *v = (*v - 4.0).max(-110.0);
                                        any_above = true;
                                    }
                                }
                                for v in &mut fs.inst_spectrum_low24_db {
                                    if *v > -109.5 {
                                        *v = (*v - 4.0).max(-110.0);
                                    }
                                }
                                if !any_above {
                                    fs.active_apps.clear();
                                }
                            }
                        }
                    }

                    if is_live {
                        // ~10ms (~100Hz) for FullVisualizer, ~33ms (~30Hz) aligned for lightweight MiniBars5 mode!
                        let live_sleep = if full_viz { 10 } else { 33 };
                        std::thread::sleep(Duration::from_millis(live_sleep));
                    } else if awaiting_onset {
                        // 25ms cadence while awaiting AMPLibraryAgent audio onset
                        std::thread::sleep(Duration::from_millis(25));
                    } else {
                        // Deep sleep during silence (~0.02% CPU) while waking within ~55ms of audio start
                        std::thread::sleep(Duration::from_millis(55));
                    }
                }
                }
            }) {
            Ok(_) => {
                *started = true;
            }
            Err(e) => {
                crate::logger::error(
                    "audio_viz",
                    &format!("启动 am-wasapi-viz 工作线程失败: {e}"),
                );
            }
        }
    }

    pub fn wake_registered_ui_window() {
        let hwnd = WAKE_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(hwnd as *mut c_void, WM_APP_AUDIO_WAKE, 0, 0);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win {
    use super::*;
    pub fn probe_default_endpoint_spatial_ready_com() -> bool {
        true
    }
    pub fn refresh_default_endpoint_spatial_ready_cache() -> bool {
        SPATIAL_READY_CACHE.store(true, Ordering::Release);
        true
    }
    pub fn is_default_endpoint_spatial_ready() -> bool {
        SPATIAL_READY_CACHE.load(Ordering::Acquire)
    }
    pub fn get_system_default_audio_device() -> Option<AudioOutputDevice> {
        None
    }
    pub fn list_output_devices() -> Result<Vec<AudioOutputDevice>, String> {
        Ok(Vec::new())
    }
    pub fn set_output_device(device_id: &str) -> Result<Vec<AudioOutputDevice>, String> {
        if device_id
            .trim()
            .eq_ignore_ascii_case(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID)
        {
            return apply_follow_system_default_output();
        }
        Err("仅支持 Windows 平台".to_string())
    }
    pub fn ensure_loopback_worker() {}
    pub fn wake_registered_ui_window() {}
}

pub use win::{
    ensure_loopback_worker, get_system_default_audio_device, is_default_endpoint_spatial_ready,
    list_output_devices, probe_default_endpoint_spatial_ready_com,
    refresh_default_endpoint_spatial_ready_cache, set_output_device, wake_registered_ui_window,
};

struct SyntheticDspState {
    accum: ForensicAccumulator,
    bpm_neural: crate::bpm_detector::BpmEngine,
    tempo: TempoTracker,
    chorus_neural: crate::chorus_detector::ChorusEngine,
    chorus_heuristic: ChorusDetector,
    silent_sec: f32,
    spec_analyzer: SharedSpectrumAnalyzer,
    canonical_scratch: Vec<[f32; 2]>,
    fft_stereo_4096: Vec<[f32; 2]>,
    forensic_mono_buf: Vec<f32>,
}

impl Default for SyntheticDspState {
    fn default() -> Self {
        let accum = ForensicAccumulator::new(CANONICAL_VIZ_SR);
        let flen = accum.fft_len();
        Self {
            accum,
            bpm_neural: crate::bpm_detector::BpmEngine::new_embedded(),
            tempo: TempoTracker::new(CANONICAL_VIZ_SR),
            chorus_neural: crate::chorus_detector::ChorusEngine::new_embedded(),
            chorus_heuristic: ChorusDetector::new(),
            silent_sec: 0.0,
            spec_analyzer: SharedSpectrumAnalyzer::new(),
            canonical_scratch: Vec::with_capacity(2048),
            fft_stereo_4096: vec![[0.0, 0.0]; 4096],
            forensic_mono_buf: vec![0.0; flen],
        }
    }
}

static SYNTH_DSP: Lazy<Mutex<SyntheticDspState>> =
    Lazy::new(|| Mutex::new(SyntheticDspState::default()));

/// Feeds a synthetic stereo PCM batch through the full canonical visualization, spectrum, tempo,
/// and forensic DSP pipeline (used by `AM-Light-Viz` standalone studio and deterministic tests).
/// Call [`set_synthetic_mode_active(true)`] first when live WASAPI loopback is active.
pub fn push_synthetic_audio_batch(
    device_name: &str,
    sample_rate: u32,
    bit_depth: u16,
    pcm_lr: &[[f32; 2]],
    reset_state: bool,
) {
    let sr = sample_rate.max(8_000);
    let mut synth = mutex_recover(&SYNTH_DSP, "SYNTH_DSP");

    if reset_state || synth.accum.sample_rate != sr {
        synth.accum = ForensicAccumulator::new(sr);
        let new_flen = synth.accum.fft_len();
        synth.forensic_mono_buf.resize(new_flen, 0.0);
        synth.bpm_neural.reset();
        synth.tempo.reset();
        synth.chorus_neural.reset();
        synth.chorus_heuristic.reset();
        synth.silent_sec = 0.0;
        {
            let mut rs = rw_write_recover(&RING_STATE, "RING_STATE");
            rs.stereo.fill([0.0, 0.0]);
            rs.write_pos = 0;
            rs.canonical.reset();
            rs.active_signal = false;
            rs.peak_db_l = -96.0;
            rs.peak_db_r = -96.0;
            rs.rms_db = -96.0;
            rs.dynamic_range_db = 0.0;
            rs.phase_correlation = 1.0;
            rs.stereo_width_pct = 0.0;
        }
        {
            let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
            *sp = SharedSpectrumState::default();
        }
        clear_shared_tempo();
        clear_forensic_summary();
        clear_shared_chorus();
        if reset_state {
            let mut sm = mutex_recover(&RENDER_SMOOTHER, "RENDER_SMOOTHER");
            sm.reset_visuals();
        }
    }

    let mut sum_sq = 0.0f32;
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut sum_l2 = 0.0f32;
    let mut sum_r2 = 0.0f32;
    let mut sum_lr = 0.0f32;
    let mut sum_mid2 = 0.0f32;
    let mut sum_side2 = 0.0f32;
    for &[l, r] in pcm_lr {
        let m = 0.5 * (l + r);
        let s = 0.5 * (l - r);
        sum_sq += 0.5 * (l * l + r * r);
        peak_l = peak_l.max(l.abs());
        peak_r = peak_r.max(r.abs());
        sum_l2 += l * l;
        sum_r2 += r * r;
        sum_lr += l * r;
        sum_mid2 += m * m;
        sum_side2 += s * s;
    }

    let flen = synth.accum.fft_len();
    synth.forensic_mono_buf.resize(flen, 0.0);
    let mut block_rms_db = -96.0f32;
    let mut block_width_pct = 0.0f32;
    let mut has_block_metrics = false;
    let is_live = {
        let mut rs = rw_write_recover(&RING_STATE, "RING_STATE");
        rs.device_id = "synthetic-dac".to_string();
        rs.device_name = device_name.to_string();
        rs.sample_rate = sr;
        rs.bit_depth = bit_depth;
        rs.channels = 2;

        for &lr in pcm_lr {
            let wp = rs.write_pos;
            rs.stereo[wp] = lr;
            rs.write_pos = (wp + 1) & RING_MASK;
        }
        rs.canonical
            .push_batch(sr, pcm_lr, Some(&mut synth.canonical_scratch));

        let live = rs.canonical.active_signal();
        rs.active_signal = live;

        if live && !pcm_lr.is_empty() {
            let n = pcm_lr.len() as f32;
            let rms = (sum_sq / n).sqrt();
            let dl = (20.0 * peak_l.max(1.58e-5).log10()).clamp(-96.0, 0.0);
            let dr = (20.0 * peak_r.max(1.58e-5).log10()).clamp(-96.0, 0.0);
            let drms = (20.0 * rms.max(1.58e-5).log10()).clamp(-96.0, 0.0);
            let crest = (dl.max(dr) - drms).max(0.0);
            let denom = (sum_l2 * sum_r2).sqrt();
            let corr = if denom > 1e-9 {
                (sum_lr / denom).clamp(-1.0, 1.0)
            } else {
                1.0
            };
            let tot_ms = sum_mid2 + sum_side2;
            let width = if tot_ms > 1e-9 {
                ((sum_side2 / tot_ms).sqrt() * 140.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            rs.peak_db_l = dl;
            rs.peak_db_r = dr;
            rs.rms_db = drms;
            rs.dynamic_range_db = crest;
            rs.phase_correlation = corr;
            rs.stereo_width_pct = width;
            block_rms_db = drms;
            block_width_pct = width;
            has_block_metrics = true;

            rs.canonical.copy_latest_stereo(&mut synth.fft_stereo_4096);
            let start = (rs.write_pos + RING_LEN - flen) & RING_MASK;
            for i in 0..flen {
                let lr = rs.stereo[(start + i) & RING_MASK];
                synth.forensic_mono_buf[i] = 0.5 * (lr[0] + lr[1]);
            }
        } else if !live {
            rs.peak_db_l = -96.0;
            rs.peak_db_r = -96.0;
            rs.rms_db = -96.0;
            rs.dynamic_range_db = 0.0;
        }
        live
    };

    if is_live {
        synth.silent_sec = 0.0;
        let SyntheticDspState {
            ref mut accum,
            ref mut bpm_neural,
            ref mut tempo,
            ref mut chorus_neural,
            ref mut chorus_heuristic,
            ref mut spec_analyzer,
            ref canonical_scratch,
            ref fft_stereo_4096,
            ref forensic_mono_buf,
            ..
        } = *synth;

        let bands = spec_analyzer.compute_canonical_stereo_4096(fft_stereo_4096);
        {
            let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
            sp.seq = sp.seq.wrapping_add(1).max(1);
            sp.raw_32 = bands.raw_32;
            sp.raw_64 = bands.raw_64;
            sp.raw_l_64 = bands.raw_l_64;
            sp.raw_r_64 = bands.raw_r_64;
            sp.raw_120 = bands.raw_120;
        }

        let neural_bpm_snap = if !pcm_lr.is_empty() {
            bpm_neural.push_pcm(pcm_lr, sr)
        } else {
            None
        };
        let heuristic_updated = !canonical_scratch.is_empty();
        if heuristic_updated {
            tempo.observe_stereo_pcm(canonical_scratch);
        }
        if neural_bpm_snap.is_some() || heuristic_updated {
            let mut ts = rw_write_recover(&SHARED_TEMPO, "SHARED_TEMPO");
            if let Some(nb) = neural_bpm_snap {
                ts.neural_bpm = nb.bpm;
                ts.neural_beat_phase = nb.beat_phase;
                ts.neural_beat_seq = nb.beat_seq;
            }
            if heuristic_updated {
                ts.heuristic_bpm = tempo.locked_bpm;
                ts.heuristic_beat_phase = tempo.beat_phase;
                ts.heuristic_beat_seq = tempo.beat_seq;
            }
        }

        let neural_dual = if !pcm_lr.is_empty() {
            chorus_neural.push_pcm_dual(pcm_lr, sr)
        } else {
            None
        };
        if has_block_metrics {
            let block_dt = (pcm_lr.len() as f32) / (sr as f32);
            chorus_heuristic.observe(
                block_dt,
                block_rms_db,
                block_width_pct,
                &bands.raw_64,
                tempo.recent_flux(),
            );
        }
        if neural_dual.is_some() || has_block_metrics {
            let mut cs = rw_write_recover(&SHARED_CHORUS, "SHARED_CHORUS");
            if let Some(dual) = neural_dual {
                cs.neural_aggressive_active = dual.aggressive.active;
                cs.neural_aggressive_intensity = dual.aggressive.intensity;
                cs.neural_conservative_active = dual.conservative.active;
                cs.neural_conservative_intensity = dual.conservative.intensity;
            }
            if has_block_metrics {
                cs.heuristic_active = chorus_heuristic.is_active();
                cs.heuristic_intensity = chorus_heuristic.intensity();
            }
        }

        accum.observe_pcm_samples(pcm_lr);
        let (inst_spec, inst_cut) = accum.process_fft_window(forensic_mono_buf);
        let (
            tier_code,
            verdict_title,
            estimated_bitrate,
            confidence_pct,
            forensic_notes,
            cutoff_hz,
            brickwall_drop_db,
            has_brickwall_cut,
        ) = accum.evaluate_verdict();
        {
            let mut fs = rw_write_recover(&FORENSIC_SUMMARY, "FORENSIC_SUMMARY");
            fs.inst_spectrum_db = inst_spec;
            fs.peak_envelope_db = accum.peak_env_db.clone();
            fs.inst_spectrum_low24_db = accum.smooth_inst_low24_db.clone();
            fs.peak_envelope_low24_db = accum.peak_env_low24_db.clone();
            fs.tier_code = tier_code;
            fs.verdict_title = verdict_title;
            fs.estimated_bitrate = estimated_bitrate;
            fs.confidence_pct = confidence_pct;
            fs.forensic_notes = forensic_notes;
            fs.cutoff_hz = cutoff_hz;
            fs.inst_cutoff_hz = inst_cut;
            fs.brickwall_drop_db = brickwall_drop_db;
            fs.has_brickwall_cut = has_brickwall_cut;
            fs.mdct_hole_pct = (accum.mdct_hole_ema * 10.0).round() / 10.0;
            fs.detected_bit_grid = accum.detected_bit_grid_label();
            fs.clip_count = accum.clip_count;
            fs.analyzed_frames = accum.analyzed_frames;
        }
    } else {
        synth.silent_sec += (pcm_lr.len() as f32) / (sr as f32);
        if synth.silent_sec >= 2.2 {
            synth.bpm_neural.reset();
            synth.tempo.reset();
            synth.chorus_neural.reset();
            synth.chorus_heuristic.reset();
            clear_shared_tempo();
        }
        clear_shared_chorus();
        let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
        sp.seq = sp.seq.wrapping_add(1).max(1);
        sp.raw_32 = [0.0; 32];
        sp.raw_64 = [0.0; 64];
        sp.raw_l_64 = [0.0; 64];
        sp.raw_r_64 = [0.0; 64];
        sp.raw_120 = [0.0; 120];
    }
}

#[doc(hidden)]
pub fn feed_synthetic_stereo_for_capture(
    device_name: &str,
    sample_rate: u32,
    bit_depth: u16,
    pcm_lr: &[[f32; 2]],
    accum: &mut ForensicAccumulator,
) {
    let sr = sample_rate.max(8_000);
    let mut sum_sq = 0.0f32;
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut sum_l2 = 0.0f32;
    let mut sum_r2 = 0.0f32;
    let mut sum_lr = 0.0f32;
    let mut sum_mid2 = 0.0f32;
    let mut sum_side2 = 0.0f32;
    for &[l, r] in pcm_lr {
        let m = 0.5 * (l + r);
        let s = 0.5 * (l - r);
        sum_sq += 0.5 * (l * l + r * r);
        peak_l = peak_l.max(l.abs());
        peak_r = peak_r.max(r.abs());
        sum_l2 += l * l;
        sum_r2 += r * r;
        sum_lr += l * r;
        sum_mid2 += m * m;
        sum_side2 += s * s;
    }

    let mut mono_tail = Vec::new();
    let mut synth = mutex_recover(&SYNTH_DSP, "SYNTH_DSP");
    let is_live = if let Ok(mut rs) = RING_STATE.write() {
        rs.device_id = "demo-dac".to_string();
        rs.device_name = device_name.to_string();
        rs.sample_rate = sr;
        rs.bit_depth = bit_depth;
        rs.channels = 2;
        for &lr in pcm_lr {
            let wp = rs.write_pos;
            rs.stereo[wp] = lr;
            rs.write_pos = (wp + 1) & RING_MASK;
        }
        rs.canonical
            .push_batch(sr, pcm_lr, Some(&mut synth.canonical_scratch));
        let live = rs.canonical.active_signal();
        rs.active_signal = live;
        if live {
            rs.canonical.copy_latest_stereo(&mut synth.fft_stereo_4096);
        }

        let n = pcm_lr.len().max(1) as f32;
        let rms = (sum_sq / n).sqrt();
        let dl = (20.0 * peak_l.max(1.58e-5).log10()).clamp(-96.0, 0.0);
        let dr = (20.0 * peak_r.max(1.58e-5).log10()).clamp(-96.0, 0.0);
        let drms = (20.0 * rms.max(1.58e-5).log10()).clamp(-96.0, 0.0);
        let crest = (dl.max(dr) - drms).max(0.0);
        let denom = (sum_l2 * sum_r2).sqrt();
        let corr = if denom > 1e-9 {
            (sum_lr / denom).clamp(-1.0, 1.0)
        } else {
            1.0
        };
        let tot_ms = sum_mid2 + sum_side2;
        let width = if tot_ms > 1e-9 {
            ((sum_side2 / tot_ms).sqrt() * 140.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        rs.peak_db_l = dl;
        rs.peak_db_r = dr;
        rs.rms_db = drms;
        rs.dynamic_range_db = crest;
        rs.phase_correlation = corr;
        rs.stereo_width_pct = width;

        let flen = accum.fft_len();
        mono_tail.resize(flen, 0.0);
        let start = (rs.write_pos + RING_LEN - flen) & RING_MASK;
        for i in 0..flen {
            let lr = rs.stereo[(start + i) & RING_MASK];
            mono_tail[i] = 0.5 * (lr[0] + lr[1]);
        }
        live
    } else {
        false
    };

    if is_live {
        let SyntheticDspState {
            ref mut spec_analyzer,
            ref fft_stereo_4096,
            ..
        } = *synth;
        let bands = spec_analyzer.compute_canonical_stereo_4096(fft_stereo_4096);
        let mut sp = rw_write_recover(&SHARED_SPECTRUM, "SHARED_SPECTRUM");
        sp.seq = sp.seq.wrapping_add(1).max(1);
        sp.raw_32 = bands.raw_32;
        sp.raw_64 = bands.raw_64;
        sp.raw_l_64 = bands.raw_l_64;
        sp.raw_r_64 = bands.raw_r_64;
        sp.raw_120 = bands.raw_120;
    }

    if !mono_tail.is_empty() {
        let (inst_spec, inst_cut) = accum.process_fft_window(&mono_tail);
        let (
            tier_code,
            verdict_title,
            estimated_bitrate,
            confidence_pct,
            forensic_notes,
            cutoff_hz,
            brickwall_drop_db,
            has_brickwall_cut,
        ) = accum.evaluate_verdict();
        if let Ok(mut fs) = FORENSIC_SUMMARY.write() {
            fs.inst_spectrum_db = inst_spec;
            fs.peak_envelope_db = accum.peak_env_db.clone();
            fs.inst_spectrum_low24_db = accum.smooth_inst_low24_db.clone();
            fs.peak_envelope_low24_db = accum.peak_env_low24_db.clone();
            fs.tier_code = tier_code;
            fs.verdict_title = verdict_title;
            fs.estimated_bitrate = estimated_bitrate;
            fs.confidence_pct = confidence_pct;
            fs.forensic_notes = forensic_notes;
            fs.cutoff_hz = cutoff_hz;
            fs.inst_cutoff_hz = inst_cut;
            fs.brickwall_drop_db = brickwall_drop_db;
            fs.has_brickwall_cut = has_brickwall_cut;
            fs.mdct_hole_pct = (accum.mdct_hole_ema * 10.0).round() / 10.0;
            fs.detected_bit_grid = "24-bit 实测".to_string();
            fs.clip_count = 0;
            fs.analyzed_frames = accum.analyzed_frames;
        }
    }
}

#[cfg(test)]
static SYNTH_TEST_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[cfg(test)]
pub(crate) fn lock_viz_globals() -> std::sync::MutexGuard<'static, ()> {
    SYNTH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SynthStyleGuard {
        prev_inspector: bool,
        prev_soundfield: bool,
        prev_bpm_mode: BpmDetectorMode,
        prev_kiai_mode: KiaiDetectorMode,
        prev_kiai_sensitivity: ChorusSensitivity,
    }

    impl SynthStyleGuard {
        fn new() -> Self {
            Self {
                prev_inspector: is_active_viz_style_inspector(),
                prev_soundfield: is_active_viz_style_soundfield(),
                prev_bpm_mode: get_bpm_detector_mode(),
                prev_kiai_mode: get_kiai_detector_mode(),
                prev_kiai_sensitivity: get_kiai_sensitivity(),
            }
        }
    }

    impl Drop for SynthStyleGuard {
        fn drop(&mut self) {
            set_active_viz_style_inspector(self.prev_inspector);
            set_active_viz_style_soundfield(self.prev_soundfield);
            set_bpm_detector_mode(self.prev_bpm_mode);
            set_kiai_detector_mode(self.prev_kiai_mode);
            set_kiai_sensitivity(self.prev_kiai_sensitivity);
            set_synthetic_mode_active(false);
        }
    }

    fn rms_of(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|&v| v * v).sum();
        (sum_sq / (samples.len() as f32)).sqrt()
    }

    fn count_zero_crossings(wave: &[f32]) -> usize {
        wave.windows(2)
            .filter(|w| (w[0] < 0.0 && w[1] >= 0.0) || (w[0] >= 0.0 && w[1] < 0.0))
            .count()
    }

    fn feed_stream_in_chunks(stream: &mut CanonicalVizStream, sr: u32, pcm: &[[f32; 2]]) {
        let chunk = ((sr / 100) as usize).max(64);
        for slice in pcm.chunks(chunk) {
            stream.push_batch(sr, slice, None);
        }
    }

    #[test]
    fn volume_invariance_spectrum_and_scope() {
        let sr = 48_000u32;
        let total = (sr as usize) * 3 / 2; // 1.5 s so AGC fully settles
        let amps = [0.80f32, 0.08f32, 0.015f32];
        let mut results: Vec<(CanonicalSpectrumBands, f32, f32)> = Vec::new();

        for &amp in &amps {
            let pcm: Vec<[f32; 2]> = (0..total)
                .map(|i| {
                    let t = (i as f64) / (sr as f64);
                    let tau = std::f64::consts::TAU;
                    let s = ((tau * 60.0 * t).sin()
                        + (tau * 220.0 * t).sin()
                        + (tau * 2000.0 * t).sin()) as f32
                        * (amp / 3.0);
                    [s, s]
                })
                .collect();

            let mut stream = CanonicalVizStream::new();
            feed_stream_in_chunks(&mut stream, sr, &pcm);
            assert!(
                stream.active_signal(),
                "amp={amp} must open hysteresis silence gate"
            );

            let mut stereo_4096 = vec![[0.0f32; 2]; 4096];
            stream.copy_latest_stereo(&mut stereo_4096);
            let mut analyzer = SharedSpectrumAnalyzer::new();
            let bands = analyzer.compute_canonical_stereo_4096(&stereo_4096);
            let bass_energy = bands.raw_32[0..7].iter().sum::<f32>() / 7.0;
            let (wave_l, _wave_r) = stream.extract_triggered_scope_192();
            let wave_rms = rms_of(&wave_l);
            results.push((bands, bass_energy, wave_rms));

            // Verify pure digital silence transitions gate cleanly to inactive
            let zeros = vec![[0.0f32; 2]; sr as usize]; // 1.0 s of digital silence
            feed_stream_in_chunks(&mut stream, sr, &zeros);
            assert!(
                !stream.active_signal(),
                "1.0 s of digital silence must close gate for amp={amp}"
            );
            assert_eq!(stream.lufs_momentary(), -70.0);
        }

        let (ref base_bands, base_bass, base_rms) = results[0];
        assert!(base_bass > 0.15, "base bass_energy too weak: {base_bass}");
        assert!(base_rms > 0.14, "base wave_l RMS too weak: {base_rms}");

        for (idx, (bands, bass, wrms)) in results.iter().enumerate().skip(1) {
            let max_diff_32 = base_bands
                .raw_32
                .iter()
                .zip(bands.raw_32.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            let max_diff_64 = base_bands
                .raw_64
                .iter()
                .zip(bands.raw_64.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_diff_32 < 0.09,
                "amp={} spectrum_32 max diff {max_diff_32:.4} >= 0.09",
                amps[idx]
            );
            assert!(
                max_diff_64 < 0.09,
                "amp={} spectrum_64 max diff {max_diff_64:.4} >= 0.09",
                amps[idx]
            );
            assert!(
                (base_bass - bass).abs() < 0.09,
                "amp={} bass_energy diff {:.4} >= 0.09 (base={base_bass:.4}, cur={bass:.4})",
                amps[idx],
                (base_bass - bass).abs()
            );
            assert!(
                (base_rms - wrms).abs() < 0.09,
                "amp={} wave_l RMS diff {:.4} >= 0.09 (base={base_rms:.4}, cur={wrms:.4})",
                amps[idx],
                (base_rms - wrms).abs()
            );
        }
    }

    #[test]
    fn cross_soundcard_sample_rate_invariance_low_freq() {
        let rates = [44_100u32, 48_000, 96_000, 192_000];
        let mut snapshots: Vec<([f32; 32], f32, usize)> = Vec::new();

        for &sr in &rates {
            let total = (sr as usize) * 3 / 2; // 1.5 s
            let pcm: Vec<[f32; 2]> = (0..total)
                .map(|i| {
                    let t = (i as f64) / (sr as f64);
                    let tau = std::f64::consts::TAU;
                    let s = ((tau * 55.0 * t).sin()
                        + (tau * 440.0 * t).sin()
                        + (tau * 3000.0 * t).sin()) as f32
                        * 0.18;
                    [s, s]
                })
                .collect();

            let mut stream = CanonicalVizStream::new();
            feed_stream_in_chunks(&mut stream, sr, &pcm);
            assert!(stream.active_signal(), "sr={sr} must be active");

            let mut stereo_4096 = vec![[0.0f32; 2]; 4096];
            stream.copy_latest_stereo(&mut stereo_4096);
            let mut analyzer = SharedSpectrumAnalyzer::new();
            let bands = analyzer.compute_canonical_stereo_4096(&stereo_4096);
            let bass_energy = bands.raw_32[0..7].iter().sum::<f32>() / 7.0;
            let (wave_l, _) = stream.extract_triggered_scope_192();
            let zc = count_zero_crossings(&wave_l);
            snapshots.push((bands.raw_32, bass_energy, zc));
        }

        let (base_32, base_bass, base_zc) = snapshots[1]; // 48 kHz reference
        assert!(base_32[2] > 0.40 || base_32[3] > 0.40, "55 Hz bass band must be visible");
        assert!(base_zc >= 10, "triggered scope must show waveform cycles, got zc={base_zc}");

        for (idx, &(spec_32, bass, zc)) in snapshots.iter().enumerate() {
            for b in 1..5 {
                let d = (base_32[b] - spec_32[b]).abs();
                assert!(
                    d < 0.08,
                    "sr={} band[{b}] diff {d:.4} >= 0.08 (ref={:.4}, cur={:.4})",
                    rates[idx],
                    base_32[b],
                    spec_32[b]
                );
            }
            let bd = (base_bass - bass).abs();
            assert!(
                bd < 0.08,
                "sr={} bass_energy diff {bd:.4} >= 0.08 (ref={base_bass:.4}, cur={bass:.4})",
                rates[idx]
            );
            let zc_diff = base_zc.abs_diff(zc);
            assert!(
                zc_diff <= 6,
                "sr={} triggered 20ms scope zero-crossings diverged: ref={base_zc}, cur={zc}",
                rates[idx]
            );
        }
    }

    #[test]
    fn dc_offset_rejection_prevents_false_bass() {
        let sr = 48_000u32;
        let total = sr as usize; // 1.0 s
        let pcm: Vec<[f32; 2]> = (0..total)
            .map(|i| {
                let t = (i as f64) / (sr as f64);
                let tone = (std::f64::consts::TAU * 1000.0 * t).sin() as f32 * 0.25;
                [0.18 + tone, 0.18 + tone]
            })
            .collect();

        let mut stream = CanonicalVizStream::new();
        feed_stream_in_chunks(&mut stream, sr, &pcm);
        assert!(stream.active_signal());

        let mut stereo_4096 = vec![[0.0f32; 2]; 4096];
        stream.copy_latest_stereo(&mut stereo_4096);
        let mut analyzer = SharedSpectrumAnalyzer::new();
        let bands = analyzer.compute_canonical_stereo_4096(&stereo_4096);

        for b in 0..6 {
            assert!(
                bands.raw_32[b] < 0.08,
                "DC offset leaked into sub-126Hz band[{b}] = {:.4}",
                bands.raw_32[b]
            );
        }
        assert!(
            bands.raw_32[15] > 0.50,
            "1000 Hz band[15] must remain strong, got {:.4}",
            bands.raw_32[15]
        );
    }

    #[test]
    fn soundstage_5band_true_48k_crossover_and_stereo_lr() {
        let sr = 48_000u32;
        let total = sr as usize; // 1.0 s
        let pcm: Vec<[f32; 2]> = (0..total)
            .map(|i| {
                let t = (i as f64) / (sr as f64);
                let tau = std::f64::consts::TAU;
                let l = (tau * 80.0 * t).sin() as f32 * 0.45;
                let r = (tau * 4000.0 * t).sin() as f32 * 0.18;
                [l, r]
            })
            .collect();

        let mut stream = CanonicalVizStream::new();
        feed_stream_in_chunks(&mut stream, sr, &pcm);
        assert!(stream.active_signal());

        let mut stereo_4096 = vec![[0.0f32; 2]; 4096];
        stream.copy_latest_stereo(&mut stereo_4096);
        let mut analyzer = SharedSpectrumAnalyzer::new();
        let bands = analyzer.compute_canonical_stereo_4096(&stereo_4096);

        let l_bass = bands.raw_l_64[6..16].iter().copied().fold(0.0f32, f32::max);
        let l_treble = bands.raw_l_64[42..58].iter().copied().fold(0.0f32, f32::max);
        let r_bass = bands.raw_r_64[0..18].iter().copied().fold(0.0f32, f32::max);
        let r_treble = bands.raw_r_64[44..56].iter().copied().fold(0.0f32, f32::max);

        assert!(l_bass > 0.50, "left 80 Hz bass expected > 0.50, got {l_bass:.4}");
        assert!(l_treble < 0.08, "left treble expected < 0.08, got {l_treble:.4}");
        assert!(r_bass < 0.08, "right bass expected < 0.08, got {r_bass:.4}");
        assert!(r_treble > 0.45, "right 4000 Hz treble expected > 0.45, got {r_treble:.4}");

        // Left is louder than Right -> negative stereo_balance
        let bal_left = stream.stereo_balance();
        assert!(
            bal_left < -0.25,
            "left-weighted stereo expected balance < -0.25, got {bal_left:.4}"
        );

        // Continuous 48 kHz 5-band crossover separates 80 Hz -> band 0 (L) and 4000 Hz -> band 3/4 (R)
        let pts = stream.extract_soundstage_5band_pts();
        assert!(!pts.is_empty());
        let mut band_l_energy = [0.0f32; 5];
        let mut band_r_energy = [0.0f32; 5];
        for &[pl, pr, bf] in &pts {
            let b = (bf.round() as usize).min(4);
            band_l_energy[b] += pl * pl;
            band_r_energy[b] += pr * pr;
        }
        assert!(
            band_l_energy[0] > band_l_energy[3] * 4.0 && band_l_energy[0] > band_l_energy[4] * 4.0,
            "80 Hz left tone must dominate Band 0 bass: {band_l_energy:?}"
        );
        assert!(
            band_r_energy[3] + band_r_energy[4] > band_r_energy[0] * 10.0,
            "4000 Hz right tone must dominate upper bands 3/4: {band_r_energy:?}"
        );

        // Right-weighted stereo -> positive stereo_balance
        let pcm_r: Vec<[f32; 2]> = (0..total)
            .map(|i| {
                let t = (i as f64) / (sr as f64);
                let tau = std::f64::consts::TAU;
                [(tau * 80.0 * t).sin() as f32 * 0.12, (tau * 4000.0 * t).sin() as f32 * 0.45]
            })
            .collect();
        let mut stream_r = CanonicalVizStream::new();
        feed_stream_in_chunks(&mut stream_r, sr, &pcm_r);
        let bal_right = stream_r.stereo_balance();
        assert!(
            bal_right > 0.25,
            "right-weighted stereo expected balance > 0.25, got {bal_right:.4}"
        );
    }

    #[test]
    fn forensic_cutoff_works_at_low_volume() {
        let sr = 48_000.0f32;
        // 15 kHz band-limited signal attenuated by -28 dB (total peak ~0.04) + soundcard DC offset
        let mut sig = vec![0.0f32; 4096];
        for k in 1..=30 {
            let f = (k as f32) * 500.0; // 500 Hz .. 15,000 Hz hard cutoff
            let tone_amp = 0.04 / 15.0; // ~ -28 dB RMS/peak broadband
            for (n, s) in sig.iter_mut().enumerate() {
                *s += tone_amp * (2.0 * PI * f * (n as f32) / sr + (k as f32) * 0.61).sin();
            }
        }
        // Inject +0.12 soundcard DC offset to verify ForensicAccumulator DC removal
        for s in &mut sig {
            *s += 0.12;
        }

        let mut accum = ForensicAccumulator::new(48_000);
        for _ in 0..8 {
            accum.process_fft_window(&sig);
        }
        assert!(
            accum.analyzed_frames >= 4,
            "low-volume (-28 dB) signal must be analyzed, got frames={}",
            accum.analyzed_frames
        );
        let (tier, _, _, _, _, cutoff_hz, drop_db, has_bw) = accum.evaluate_verdict();
        assert!(
            (13_500.0..=17_000.0).contains(&cutoff_hz),
            "expected cutoff_hz in 13.5..17.0 kHz at -28 dB, got {cutoff_hz} (tier={tier}, drop={drop_db}, bw={has_bw})"
        );
        assert!(
            has_bw,
            "expected brickwall detection on 15 kHz low-volume cutoff (cutoff={cutoff_hz}, drop={drop_db})"
        );
    }

    #[test]
    fn synthetic_batch_audio_seq_and_inspector_reset_while_silent() {
        let _guard = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);
        set_active_viz_style_inspector(true);
        set_active_viz_style_soundfield(false);

        let sr = 96_000u32;
        let block_len = 2400usize; // 25 ms @ 96 kHz
        let mut phase = 0usize;
        for b in 0..24 {
            let mut batch = vec![[0.0f32; 2]; block_len];
            for s in batch.iter_mut() {
                let t = (phase as f64) / (sr as f64);
                let tau = std::f64::consts::TAU;
                let mut v = 0.0f32;
                for k in 1..=15 {
                    let f = (k as f64) * 1000.0;
                    v += (tau * f * t + (k as f64) * 0.4).sin() as f32 * 0.015;
                }
                *s = [v, v];
                phase += 1;
            }
            push_synthetic_audio_batch("Synthetic 96k DAC", sr, 24, &batch, b == 0);
        }

        let snap1 = sample_live_visualizer(1.0 / 60.0);
        let snap2 = sample_live_visualizer(1.0 / 60.0);
        assert!(snap1.active_signal);
        assert!(snap1.audio_seq > 0);
        assert_eq!(
            snap1.audio_seq, snap2.audio_seq,
            "audio_seq must remain constant across duplicate UI frames without new audio"
        );
        assert!(!snap1.soundstage_band_pts.is_empty());
        assert!(snap1.analyzed_frames >= 4);
        assert!(snap1.lufs_momentary > -70.0 && snap1.lufs_momentary <= 0.0);

        // Feed digital silence until hysteresis gate closes
        let sil = vec![[0.0f32; 2]; 96_000];
        push_synthetic_audio_batch("Synthetic 96k DAC", sr, 24, &sil, false);
        let snap_sil = sample_live_visualizer(1.0 / 60.0);
        assert!(!snap_sil.active_signal);
        assert_eq!(snap_sil.lufs_momentary, -70.0);

        // Trigger inspector reset while silent -> FORENSIC_SUMMARY must clear immediately
        trigger_inspector_reset();
        let snap_reset = sample_live_visualizer(1.0 / 60.0);
        assert_eq!(snap_reset.tier_code, "waiting");
        assert_eq!(snap_reset.analyzed_frames, 0);
    }

    #[test]
    fn follow_system_default_device_state_and_epoch() {
        assert_eq!(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID, "__system_default__");
        assert!(is_follow_system_default_device_id(""));
        assert!(is_follow_system_default_device_id("  "));
        assert!(is_follow_system_default_device_id(
            FOLLOW_SYSTEM_DEFAULT_DEVICE_ID
        ));
        assert!(is_follow_system_default_device_id("__SYSTEM_DEFAULT__"));
        assert!(!is_follow_system_default_device_id("{0.0.0.00000000}.{abc}"));

        // Start clean
        set_preferred_output_device_id(None);
        assert!(is_following_system_default_output());
        assert_eq!(get_preferred_output_device_id(), None);
        let ep0 = output_device_epoch();

        // Pin specific device
        set_preferred_output_device_id(Some("{0.0.0.00000000}.{test-dac}".to_string()));
        assert!(!is_following_system_default_output());
        assert_eq!(
            get_preferred_output_device_id().as_deref(),
            Some("{0.0.0.00000000}.{test-dac}")
        );
        let ep1 = output_device_epoch();
        assert!(ep1 > ep0, "pinning a device must bump output_device_epoch");

        // Idempotent set does not spuriously bump epoch
        set_preferred_output_device_id(Some("{0.0.0.00000000}.{test-dac}".to_string()));
        assert_eq!(output_device_epoch(), ep1);

        // Sentinel switches back to Follow System Default and bumps epoch
        set_preferred_output_device_id(Some(FOLLOW_SYSTEM_DEFAULT_DEVICE_ID.to_string()));
        assert!(is_following_system_default_output());
        assert_eq!(get_preferred_output_device_id(), None);
        assert!(output_device_epoch() > ep1);
    }

    #[test]
    fn spatial_ready_cache_is_lock_free_and_reflects_atomic_updates() {
        let prev = SPATIAL_READY_CACHE.load(Ordering::Acquire);
        SPATIAL_READY_CACHE.store(false, Ordering::Release);
        assert!(!is_default_endpoint_spatial_ready());
        SPATIAL_READY_CACHE.store(true, Ordering::Release);
        assert!(is_default_endpoint_spatial_ready());
        SPATIAL_READY_CACHE.store(prev, Ordering::Release);
    }

    #[test]
    fn soundfield_style_populates_soundstage_without_inspector_forensics() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();

        set_synthetic_mode_active(true);

        let sr = 48_000u32;
        let block_len = 1200usize;
        let mut phase = 0usize;
        for b in 0..16 {
            let mut batch = vec![[0.0f32; 2]; block_len];
            for s in batch.iter_mut() {
                let t = (phase as f64) / (sr as f64);
                let tau = std::f64::consts::TAU;
                let l = (tau * 180.0 * t).sin() as f32 * 0.12
                    + (tau * 1200.0 * t).sin() as f32 * 0.08;
                let r = (tau * 180.0 * t + 0.5).sin() as f32 * 0.09
                    + (tau * 3400.0 * t).sin() as f32 * 0.11;
                *s = [l, r];
                phase += 1;
            }
            push_synthetic_audio_batch("Synthetic 48k DAC", sr, 24, &batch, b == 0);
        }

        set_active_viz_style_inspector(false);
        set_active_viz_style_soundfield(false);
        assert!(!is_active_viz_style_soundfield());
        let snap_off = sample_live_visualizer(1.0 / 60.0);
        assert!(snap_off.active_signal);
        assert!(snap_off.soundstage_lr.is_empty());
        assert!(snap_off.soundstage_band_pts.is_empty());
        assert_eq!(snap_off.analyzed_frames, 0);

        set_active_viz_style_soundfield(true);
        assert!(is_active_viz_style_soundfield());
        let snap_sf = sample_live_visualizer(1.0 / 60.0);
        assert!(snap_sf.active_signal);
        assert_eq!(snap_sf.soundstage_lr.len(), 256);
        assert!(
            snap_sf
                .soundstage_lr
                .iter()
                .any(|&[l, r]| l.abs() > 1e-4 || r.abs() > 1e-4),
            "soundstage_lr must contain live stereo points when soundfield style is active"
        );
        assert!(!snap_sf.soundstage_band_pts.is_empty());
        assert_eq!(snap_sf.analyzed_frames, 0);
        assert!(snap_sf.inst_spectrum_db.is_empty());
        assert!(snap_sf.active_apps.is_empty());
    }

    /// Generates a deterministic 3-section stereo track (6s Verse -> 5s Chorus -> 5s Verse)
    /// as `(verse_blocks, chorus_blocks, verse_return_blocks)` of length `block_len` at `sr`.
    fn synth_verse_chorus_blocks(
        sr: u32,
        block_len: usize,
    ) -> (Vec<Vec<[f32; 2]>>, Vec<Vec<[f32; 2]>>, Vec<Vec<[f32; 2]>>) {
        let tau = std::f64::consts::TAU;
        let synth_noise = |idx: u64| -> f32 {
            let x = idx
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((x >> 33) as f32 / (u32::MAX as f32 * 0.5)) - 1.0
        };

        let verse_target_rms = 10.0f32.powf(-24.0 / 20.0);
        let chorus_target_rms = 10.0f32.powf(-16.0 / 20.0);

        let make_verse_block = |block_idx: usize| -> Vec<[f32; 2]> {
            let mut buf = vec![[0.0f32; 2]; block_len];
            let mut sum_sq = 0.0f64;
            for (k, slot) in buf.iter_mut().enumerate() {
                let n = block_idx * block_len + k;
                let t = (n as f64) / (sr as f64);
                let base = 0.58 * (tau * 196.0 * t).sin()
                    + 0.34 * (tau * 293.66 * t + 0.3).sin()
                    + 0.22 * (tau * 392.0 * t + 0.7).sin();
                let l = (base + 0.02 * (tau * 294.2 * t).sin()) as f32;
                let r = (base - 0.02 * (tau * 294.2 * t).sin()) as f32;
                *slot = [l, r];
                sum_sq += 0.5 * ((l as f64) * (l as f64) + (r as f64) * (r as f64));
            }
            let rms = ((sum_sq / (block_len as f64)).sqrt() as f32).max(1e-6);
            let gain = verse_target_rms / rms;
            for s in &mut buf {
                s[0] *= gain;
                s[1] *= gain;
            }
            buf
        };

        let make_chorus_block = |block_idx: usize| -> Vec<[f32; 2]> {
            let mut buf = vec![[0.0f32; 2]; block_len];
            let beat_period = 60.0 / 128.0;
            let eighth_period = beat_period * 0.5;
            let mut sum_sq = 0.0f64;
            for (k, slot) in buf.iter_mut().enumerate() {
                let n = block_idx * block_len + k;
                let t = (n as f64) / (sr as f64);
                let beat_pos = t / beat_period;
                let beat_idx = beat_pos.floor() as u64;
                let within_beat = (beat_pos - beat_pos.floor()) * beat_period;
                let eighth_pos = t / eighth_period;
                let within_eighth = (eighth_pos - eighth_pos.floor()) * eighth_period;

                let kick = if beat_idx % 2 == 0 {
                    let env = (-within_beat * 26.0).exp();
                    let freq = 55.0 + 110.0 * (-within_beat * 55.0).exp();
                    (tau * freq * within_beat).sin() * env * 0.85
                } else {
                    0.0
                };
                let snare_env = if beat_idx % 2 == 1 {
                    (-within_beat * 24.0).exp()
                } else {
                    0.0
                };
                let hat_env = (-within_eighth * 42.0).exp();
                let n_l = synth_noise(n as u64 * 2 + 1) as f64;
                let n_r = synth_noise(n as u64 * 2 + 17) as f64;

                let mut bed_l = 0.0f64;
                let mut bed_r = 0.0f64;
                for &(fl, fr, amp) in &[
                    (110.0, 110.8, 0.24),
                    (220.0, 221.4, 0.22),
                    (329.6, 331.8, 0.20),
                    (440.0, 443.1, 0.20),
                    (659.3, 663.5, 0.18),
                    (880.0, 886.2, 0.18),
                    (1318.5, 1327.0, 0.16),
                    (1760.0, 1771.5, 0.15),
                    (2637.0, 2652.0, 0.14),
                    (3520.0, 3541.0, 0.13),
                    (5274.0, 5305.0, 0.11),
                    (7040.0, 7082.0, 0.10),
                ] {
                    bed_l += (tau * fl * t).sin() * amp;
                    bed_r += (tau * fr * t + 1.15).sin() * amp;
                }
                let perc_l = kick + n_l * (0.48 * snare_env + 0.32 * hat_env);
                let perc_r = kick + n_r * (0.48 * snare_env + 0.32 * hat_env);
                let l = (bed_l + perc_l) as f32;
                let r = (bed_r + perc_r) as f32;
                *slot = [l, r];
                sum_sq += 0.5 * ((l as f64) * (l as f64) + (r as f64) * (r as f64));
            }
            let rms = ((sum_sq / (block_len as f64)).sqrt() as f32).max(1e-6);
            let gain = chorus_target_rms / rms;
            for s in &mut buf {
                s[0] *= gain;
                s[1] *= gain;
            }
            buf
        };

        let sec1_blocks = 240usize; // 6.0 s
        let sec2_blocks = 200usize; // 5.0 s
        let sec3_blocks = 200usize; // 5.0 s

        let s1 = (0..sec1_blocks).map(make_verse_block).collect();
        let s2 = (0..sec2_blocks)
            .map(|b| make_chorus_block(sec1_blocks + b))
            .collect();
        let s3 = (0..sec3_blocks)
            .map(|b| make_verse_block(sec1_blocks + sec2_blocks + b))
            .collect();
        (s1, s2, s3)
    }

    #[test]
    fn chorus_detector_distinguishes_verse_and_chorus_invariantly_across_volume() {
        let sr = 48_000u32;
        let block_len = 1_200usize; // 25 ms per block (40 Hz block rate)
        let block_dt = (block_len as f32) / (sr as f32);
        let (sec1, sec2, sec3) = synth_verse_chorus_blocks(sr, block_len);

        let run_legacy_heuristic = |volume_scale: f32| -> ((bool, f32), (bool, f32), (bool, f32)) {
            let mut canonical = CanonicalVizStream::default();
            let mut spec_analyzer = SharedSpectrumAnalyzer::new();
            let mut tempo = TempoTracker::new(CANONICAL_VIZ_SR);
            let mut chorus = ChorusDetector::new();
            let mut canonical_scratch = Vec::with_capacity(2048);
            let mut fft_stereo_4096 = vec![[0.0f32; 2]; 4096];
            let mut scaled = vec![[0.0f32; 2]; block_len];

            let mut feed = |raw: &[[f32; 2]]| -> (bool, f32) {
                let mut sum_sq = 0.0f32;
                let mut sum_mid2 = 0.0f32;
                let mut sum_side2 = 0.0f32;
                for (dst, &[l, r]) in scaled.iter_mut().zip(raw.iter()) {
                    let sl = l * volume_scale;
                    let sr_s = r * volume_scale;
                    *dst = [sl, sr_s];
                    let m = 0.5 * (sl + sr_s);
                    let s = 0.5 * (sl - sr_s);
                    sum_sq += 0.5 * (sl * sl + sr_s * sr_s);
                    sum_mid2 += m * m;
                    sum_side2 += s * s;
                }
                canonical.push_batch(sr, &scaled, Some(&mut canonical_scratch));
                assert!(canonical.active_signal());
                canonical.copy_latest_stereo(&mut fft_stereo_4096);
                let bands = spec_analyzer.compute_canonical_stereo_4096(&fft_stereo_4096);
                if !canonical_scratch.is_empty() {
                    tempo.observe_stereo_pcm(&canonical_scratch);
                }
                let rms = (sum_sq / (scaled.len() as f32)).sqrt();
                let drms = (20.0 * rms.max(1.58e-5).log10()).clamp(-96.0, 0.0);
                let tot_ms = sum_mid2 + sum_side2;
                let width = if tot_ms > 1e-9 {
                    ((sum_side2 / tot_ms).sqrt() * 140.0).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                chorus.observe(block_dt, drms, width, &bands.raw_64, tempo.recent_flux());
                (chorus.is_active(), chorus.intensity())
            };

            let mut out_s1 = (false, 0.0);
            for block in &sec1 {
                out_s1 = feed(block);
            }
            let mut out_s2 = (false, 0.0);
            for block in &sec2 {
                out_s2 = feed(block);
            }
            let mut out_s3 = (false, 0.0);
            for block in &sec3 {
                out_s3 = feed(block);
            }
            (out_s1, out_s2, out_s3)
        };

        let (v1_full, ch_full, v2_full) = run_legacy_heuristic(1.0);
        let (v1_quiet, ch_quiet, v2_quiet) = run_legacy_heuristic(0.10);

        for (label, s1, s2, s3) in [
            ("100% volume (0 dB)", v1_full, ch_full, v2_full),
            ("10% volume (-20 dB)", v1_quiet, ch_quiet, v2_quiet),
        ] {
            assert!(
                !s1.0 && s1.1 < 0.15,
                "{label}: end of Section 1 (Verse) expected active=false, intensity<0.15, got active={}, intensity={:.4}",
                s1.0,
                s1.1
            );
            assert!(
                s2.0 && s2.1 > 0.65,
                "{label}: end of Section 2 (Chorus) expected active=true, intensity>0.65, got active={}, intensity={:.4}",
                s2.0,
                s2.1
            );
            assert!(
                !s3.0 && s3.1 < 0.20,
                "{label}: end of Section 3 (Verse return) expected active=false, intensity<0.20, got active={}, intensity={:.4}",
                s3.0,
                s3.1
            );
        }

        assert!(
            (ch_full.1 - ch_quiet.1).abs() < 0.08,
            "legacy ChorusDetector intensity must be volume-invariant: full={:.4}, quiet={:.4}",
            ch_full.1,
            ch_quiet.1
        );
    }

    #[test]
    fn neural_chorus_synthetic_pipeline_volume_invariance_separation_and_silence_decay() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);

        let sr = 48_000u32;
        let block_len = 1_200usize; // 25 ms per block (40 Hz block rate)
        let block_dt = (block_len as f32) / (sr as f32);
        let (sec1, sec2, sec3) = synth_verse_chorus_blocks(sr, block_len);

        // 1. Live embedded neural ChorusEngine: volume invariance (100% vs 10%), section separation, and reset determinism.
        let run_neural_direct = |volume_scale: f32| -> (Vec<f32>, Vec<f32>, Vec<f32>, bool, bool) {
            let mut eng = crate::chorus_detector::ChorusEngine::new_embedded();
            let mut scaled = vec![[0.0f32; 2]; block_len];
            let mut p_s1 = Vec::new();
            let mut p_s2 = Vec::new();
            let mut p_s3 = Vec::new();
            let mut s1_active_end = false;
            let mut s3_active_end = false;

            for (sec_idx, section) in [&sec1, &sec2, &sec3].into_iter().enumerate() {
                for raw in section {
                    for (dst, &[l, r]) in scaled.iter_mut().zip(raw.iter()) {
                        *dst = [l * volume_scale, r * volume_scale];
                    }
                    if let Some(out) = eng.push_pcm(&scaled, sr) {
                        assert!(out.probability.is_finite() && (0.0..=1.0).contains(&out.probability));
                        assert!(out.intensity.is_finite() && (0.0..=1.0).contains(&out.intensity));
                        match sec_idx {
                            0 => {
                                p_s1.push(out.probability);
                                s1_active_end = out.active;
                            }
                            1 => p_s2.push(out.probability),
                            _ => {
                                p_s3.push(out.probability);
                                s3_active_end = out.active;
                            }
                        }
                    }
                }
            }
            (p_s1, p_s2, p_s3, s1_active_end, s3_active_end)
        };

        let (p1_full, p2_full, p3_full, s1_act_full, s3_act_full) = run_neural_direct(1.0);
        let (p1_quiet, p2_quiet, p3_quiet, s1_act_quiet, s3_act_quiet) = run_neural_direct(0.10);

        assert!(!s1_act_full && !s3_act_full && !s1_act_quiet && !s3_act_quiet);
        assert_eq!(p1_full.len(), p1_quiet.len());
        assert_eq!(p2_full.len(), p2_quiet.len());
        assert_eq!(p3_full.len(), p3_quiet.len());
        for (a, b) in p1_full
            .iter()
            .chain(p2_full.iter())
            .chain(p3_full.iter())
            .zip(p1_quiet.iter().chain(p2_quiet.iter()).chain(p3_quiet.iter()))
        {
            assert!(
                (a - b).abs() < 1e-3,
                "embedded neural chorus probability must be volume-invariant across 0 dB vs -20 dB: full={a}, quiet={b}"
            );
        }

        let s1_max = p1_full.iter().copied().fold(0.0f32, f32::max);
        let s2_max = p2_full.iter().copied().fold(0.0f32, f32::max);
        let s1_last = *p1_full.last().expect("s1 hops");
        let s2_last = *p2_full.last().expect("s2 hops");
        let s3_last = *p3_full.last().expect("s3 hops");
        assert!(
            s2_max > s1_max * 4.0 && s2_last > s1_last * 5.0 && s2_last > s3_last * 5.0,
            "neural chorus probability must separate louder wide chorus from verse: s1=(max={s1_max:.4}, last={s1_last:.4}), s2=(max={s2_max:.4}, last={s2_last:.4}), s3=(last={s3_last:.4})"
        );

        // 2. End-to-end push_synthetic_audio_batch -> SHARED_CHORUS -> sample_live_visualizer volume invariance and reset isolation.
        let run_synth_pipeline = |volume_scale: f32| -> (
            LiveVisualizerSnapshot,
            LiveVisualizerSnapshot,
            LiveVisualizerSnapshot,
        ) {
            let mut scaled = vec![[0.0f32; 2]; block_len];
            let mut feed = |raw: &[[f32; 2]], reset: bool| -> LiveVisualizerSnapshot {
                for (dst, &[l, r]) in scaled.iter_mut().zip(raw.iter()) {
                    *dst = [l * volume_scale, r * volume_scale];
                }
                push_synthetic_audio_batch("Synthetic Neural Chorus DAC", sr, 24, &scaled, reset);
                sample_live_visualizer(block_dt)
            };

            let mut snap_s1 = LiveVisualizerSnapshot::default();
            for (i, raw) in sec1.iter().enumerate() {
                snap_s1 = feed(raw, i == 0);
            }
            let mut snap_s2 = LiveVisualizerSnapshot::default();
            for raw in &sec2 {
                snap_s2 = feed(raw, false);
            }
            let mut snap_s3 = LiveVisualizerSnapshot::default();
            for raw in &sec3 {
                snap_s3 = feed(raw, false);
            }
            (snap_s1, snap_s2, snap_s3)
        };

        let (sv1_a, sch_a, sv2_a) = run_synth_pipeline(1.0);
        let (sv1_q, sch_q, sv2_q) = run_synth_pipeline(0.10);
        let (sv1_b, sch_b, sv2_b) = run_synth_pipeline(1.0);

        for (a, b) in [(&sv1_a, &sv1_q), (&sch_a, &sch_q), (&sv2_a, &sv2_q)] {
            assert!(a.active_signal && b.active_signal);
            assert_eq!(a.chorus_active, b.chorus_active);
            assert!((a.chorus_intensity - b.chorus_intensity).abs() < 1e-3);
        }
        for (a, b) in [(&sv1_a, &sv1_b), (&sch_a, &sch_b), (&sv2_a, &sv2_b)] {
            assert_eq!(a.chorus_active, b.chorus_active);
            assert_eq!(a.chorus_intensity.to_bits(), b.chorus_intensity.to_bits());
        }

        // 3. Silence decay and SHARED_CHORUS clearing: active chorus propagates during live audio,
        //    clears active immediately on silence, and smoothly decays intensity to 0.0.
        {
            let mut cs = rw_write_recover(&SHARED_CHORUS, "SHARED_CHORUS");
            cs.neural_aggressive_active = true;
            cs.neural_aggressive_intensity = 0.85;
            cs.neural_conservative_active = true;
            cs.neural_conservative_intensity = 0.85;
            cs.heuristic_active = true;
            cs.heuristic_intensity = 0.85;
        }
        let snap_seeded = sample_live_visualizer(1.0 / 60.0);
        assert!(snap_seeded.active_signal);
        assert!(snap_seeded.chorus_active);
        assert!(snap_seeded.chorus_intensity >= 0.80);

        let sil = vec![[0.0f32; 2]; (sr as usize) * 3];
        push_synthetic_audio_batch("Synthetic Neural Chorus DAC", sr, 24, &sil, false);
        let snap_sil = sample_live_visualizer(1.0 / 60.0);
        assert!(!snap_sil.active_signal);
        assert!(!snap_sil.chorus_active);
        assert!(snap_sil.chorus_intensity < snap_seeded.chorus_intensity);

        let mut snap_decayed = snap_sil;
        for _ in 0..120 {
            snap_decayed = sample_live_visualizer(1.0 / 60.0);
        }
        assert!(!snap_decayed.chorus_active);
        assert!(snap_decayed.chorus_intensity < 0.01);
    }

    #[test]
    fn kiai_detector_mode_switches_instantly_between_neural_and_heuristic() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);

        assert_eq!(KiaiDetectorMode::default(), KiaiDetectorMode::Neural);
        assert_eq!(get_kiai_detector_mode(), KiaiDetectorMode::Neural);
        assert_eq!(KiaiDetectorMode::Neural.toggle(), KiaiDetectorMode::Heuristic);
        assert_eq!(KiaiDetectorMode::Heuristic.toggle(), KiaiDetectorMode::Neural);
        assert_eq!(KiaiDetectorMode::Neural.label(), "神经模型");
        assert_eq!(KiaiDetectorMode::Heuristic.label(), "启发式");
        assert_eq!(KiaiDetectorMode::Neural.badge_label(), "副歌 · 神经模型");
        assert_eq!(KiaiDetectorMode::Heuristic.badge_label(), "副歌 · 启发式");
        assert_eq!(KiaiDetectorMode::from_u8(0), KiaiDetectorMode::Neural);
        assert_eq!(KiaiDetectorMode::from_u8(1), KiaiDetectorMode::Heuristic);
        assert_eq!(KiaiDetectorMode::from_u8(99), KiaiDetectorMode::Neural);

        let sr = 48_000u32;
        let block_len = 1_200usize;
        let block_dt = (block_len as f32) / (sr as f32);
        let (sec1, sec2, sec3) = synth_verse_chorus_blocks(sr, block_len);

        // Warm both detectors in parallel while Neural mode is selected.
        for (i, raw) in sec1.iter().enumerate() {
            push_synthetic_audio_batch("Dual Kiai DAC", sr, 24, raw, i == 0);
            let _ = sample_live_visualizer(block_dt);
        }
        let mut snap_neural_chorus = LiveVisualizerSnapshot::default();
        for raw in &sec2 {
            push_synthetic_audio_batch("Dual Kiai DAC", sr, 24, raw, false);
            snap_neural_chorus = sample_live_visualizer(block_dt);
        }

        // Switch to Heuristic mid-song with ZERO re-feed and sample immediately.
        set_kiai_detector_mode(KiaiDetectorMode::Heuristic);
        let snap_heur_chorus = sample_live_visualizer(block_dt);
        assert!(
            snap_heur_chorus.chorus_active && snap_heur_chorus.chorus_intensity > 0.65,
            "switching to Heuristic must immediately expose warm chorus state without re-feed: active={}, intensity={:.4}",
            snap_heur_chorus.chorus_active,
            snap_heur_chorus.chorus_intensity
        );

        // Switch back to Neural with ZERO re-feed and confirm instant reflection of neural state.
        set_kiai_detector_mode(KiaiDetectorMode::Neural);
        let snap_neural_again = sample_live_visualizer(block_dt);
        assert_eq!(snap_neural_again.chorus_active, snap_neural_chorus.chorus_active);
        assert!(
            (snap_neural_again.chorus_intensity - snap_neural_chorus.chorus_intensity).abs() < 1e-6,
            "switching back to Neural must reflect neural output immediately: before={:.4}, after={:.4}",
            snap_neural_chorus.chorus_intensity,
            snap_neural_again.chorus_intensity
        );

        // Continue Section 3 (Verse return) while Neural is selected, then toggle to Heuristic
        // with zero re-feed to confirm Heuristic also exited chorus in parallel.
        for raw in &sec3 {
            push_synthetic_audio_batch("Dual Kiai DAC", sr, 24, raw, false);
            let _ = sample_live_visualizer(block_dt);
        }
        set_kiai_detector_mode(KiaiDetectorMode::Heuristic);
        let snap_heur_verse_return = sample_live_visualizer(block_dt);
        assert!(
            !snap_heur_verse_return.chorus_active && snap_heur_verse_return.chorus_intensity < 0.20,
            "Heuristic must exit chorus in parallel during Verse return: active={}, intensity={:.4}",
            snap_heur_verse_return.chorus_active,
            snap_heur_verse_return.chorus_intensity
        );
    }

    #[test]
    fn kiai_sensitivity_switches_instantly_without_warmup() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);
        set_kiai_detector_mode(KiaiDetectorMode::Neural);

        assert_eq!(ChorusSensitivity::default(), ChorusSensitivity::Aggressive);
        assert_eq!(get_kiai_sensitivity(), ChorusSensitivity::Aggressive);
        assert_eq!(
            ChorusSensitivity::Aggressive.toggle(),
            ChorusSensitivity::Conservative
        );
        assert_eq!(
            ChorusSensitivity::Conservative.toggle(),
            ChorusSensitivity::Aggressive
        );
        assert_eq!(ChorusSensitivity::from_u8(0), ChorusSensitivity::Aggressive);
        assert_eq!(ChorusSensitivity::from_u8(1), ChorusSensitivity::Conservative);
        assert_eq!(ChorusSensitivity::from_u8(99), ChorusSensitivity::Aggressive);

        let sr = 48_000u32;
        let block_len = 1_200usize;
        let block_dt = (block_len as f32) / (sr as f32);
        let tone: Vec<[f32; 2]> = (0..block_len)
            .map(|i| {
                let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (sr as f32)).sin() * 0.25;
                [s, s]
            })
            .collect();
        push_synthetic_audio_batch("Dual Sensitivity DAC", sr, 24, &tone, true);
        let _ = sample_live_visualizer(block_dt);

        {
            let mut cs = rw_write_recover(&SHARED_CHORUS, "SHARED_CHORUS");
            cs.neural_aggressive_active = true;
            cs.neural_aggressive_intensity = 0.88;
            cs.neural_conservative_active = false;
            cs.neural_conservative_intensity = 0.14;
            cs.heuristic_active = false;
            cs.heuristic_intensity = 0.05;
        }

        let snap_agg = sample_live_visualizer(block_dt);
        assert!(snap_agg.active_signal);
        assert!(snap_agg.chorus_active);
        assert!((snap_agg.chorus_intensity - 0.88).abs() < 1e-6);

        set_kiai_sensitivity(ChorusSensitivity::Conservative);
        let snap_cons = sample_live_visualizer(block_dt);
        assert!(!snap_cons.chorus_active);
        assert!((snap_cons.chorus_intensity - 0.14).abs() < 1e-6);

        set_kiai_sensitivity(ChorusSensitivity::Aggressive);
        let snap_agg_again = sample_live_visualizer(block_dt);
        assert!(snap_agg_again.chorus_active);
        assert!((snap_agg_again.chorus_intensity - 0.88).abs() < 1e-6);

        set_kiai_detector_mode(KiaiDetectorMode::Heuristic);
        let snap_heur = sample_live_visualizer(block_dt);
        assert!(!snap_heur.chorus_active);
        assert!((snap_heur.chorus_intensity - 0.05).abs() < 1e-6);
    }

    #[test]
    fn bpm_beat_phase_advances_monotonically_without_jumps() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);

        let sr = 48_000u32;
        let block_len = 1_200usize; // 25 ms audio packets (40 Hz)
        let render_dt = 1.0 / 120.0; // 120 Hz UI frames (3 UI frames per audio packet)
        let beat_period = 60.0 / 128.0;
        let tau = std::f64::consts::TAU;

        let mut prev_phase: Option<f32> = None;
        let mut total_advance = 0.0f32;
        let mut sample_count = 0usize;
        let mut last_bpm = 120.0f32;

        // Warm up 120 audio packets (3.0 s) while sampling 3x per audio packet (360 render frames)
        for b in 0..120usize {
            let mut batch = vec![[0.0f32; 2]; block_len];
            for (k, slot) in batch.iter_mut().enumerate() {
                let n = b * block_len + k;
                let t = (n as f64) / (sr as f64);
                let beat_pos = t / beat_period;
                let within_beat = (beat_pos - beat_pos.floor()) * beat_period;
                let env = (-within_beat * 28.0).exp();
                let freq = 58.0 + 100.0 * (-within_beat * 55.0).exp();
                let v = ((tau * freq * within_beat).sin() * env * 0.35
                    + (tau * 220.0 * t).sin() * 0.04) as f32;
                *slot = [v, v];
            }
            push_synthetic_audio_batch("Synthetic BPM DAC", sr, 24, &batch, b == 0);

            for _ in 0..3 {
                let snap = sample_live_visualizer(render_dt);
                assert!(snap.active_signal);
                assert!(snap.beat_phase.is_finite() && (0.0..1.0).contains(&snap.beat_phase));
                if b >= 40 {
                    if let Some(prev) = prev_phase {
                        let step = (snap.beat_phase - prev).rem_euclid(1.0);
                        let expected_step = render_dt * (snap.estimated_bpm / 60.0);
                        assert!(
                            step > expected_step * 0.50 && step < expected_step * 1.60,
                            "beat_phase step must stay smooth & strictly monotonic forward: prev={prev:.4}, cur={:.4}, step={step:.4}, expected={expected_step:.4}",
                            snap.beat_phase
                        );
                        total_advance += step;
                        sample_count += 1;
                    }
                    prev_phase = Some(snap.beat_phase);
                    last_bpm = snap.estimated_bpm;
                }
            }
        }

        let elapsed = (sample_count as f32) * render_dt;
        let expected_beats = elapsed * (last_bpm / 60.0);
        assert!(
            (total_advance - expected_beats).abs() < 0.45,
            "unwrapped beat_phase advance ({total_advance:.3}) must track BPM clock ({expected_beats:.3} beats @ {last_bpm:.1} BPM)"
        );
    }

    #[test]
    fn bpm_detector_mode_defaults_to_neural_switches_instantly_and_is_volume_invariant() {
        let _lock = lock_viz_globals();
        let _restore = SynthStyleGuard::new();
        set_synthetic_mode_active(true);

        assert_eq!(BpmDetectorMode::default(), BpmDetectorMode::Neural);
        assert_eq!(get_bpm_detector_mode(), BpmDetectorMode::Neural);
        assert_eq!(BpmDetectorMode::Neural.toggle(), BpmDetectorMode::Heuristic);
        assert_eq!(BpmDetectorMode::Heuristic.toggle(), BpmDetectorMode::Neural);
        assert_eq!(BpmDetectorMode::Neural.label(), "神经模型");
        assert_eq!(BpmDetectorMode::Heuristic.label(), "启发式");
        assert_eq!(BpmDetectorMode::from_u8(0), BpmDetectorMode::Neural);
        assert_eq!(BpmDetectorMode::from_u8(1), BpmDetectorMode::Heuristic);
        assert_eq!(BpmDetectorMode::from_u8(99), BpmDetectorMode::Neural);

        let sr = 48_000u32;
        let block_len = 960usize; // 20 ms (exact 50 Hz)
        let block_dt = (block_len as f32) / (sr as f32);
        let target_bpm = 136.0f64;
        let beat_period = 60.0 / target_bpm;
        let eighth_period = beat_period * 0.5;
        let tau = std::f64::consts::TAU;

        let synth_run = |gain: f32| -> (LiveVisualizerSnapshot, u32) {
            let mut lcg: u64 = 0x517C_C1B7_2722_0A95;
            let mut batch = vec![[0.0f32; 2]; block_len];
            let mut triggers = 0u32;
            let mut last = LiveVisualizerSnapshot::default();
            // 9.0 s = 450 blocks
            for b in 0..450usize {
                for (k, slot) in batch.iter_mut().enumerate() {
                    let n = b * block_len + k;
                    let t = (n as f64) / (sr as f64);
                    let beat_pos = t / beat_period;
                    let beat_idx = beat_pos.floor() as u64;
                    let within_beat = (beat_pos - beat_pos.floor()) * beat_period;
                    let eighth_pos = t / eighth_period;
                    let within_eighth = (eighth_pos - eighth_pos.floor()) * eighth_period;

                    lcg = lcg
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let noise = (((lcg >> 33) as f64) / ((1u64 << 31) as f64)) * 2.0 - 1.0;

                    let kick_env = (-within_beat * 22.0).exp();
                    let kick_phase = tau
                        * (54.0 * within_beat
                            + (110.0 / 50.0) * (1.0 - (-within_beat * 50.0).exp()));
                    let kick = kick_phase.sin() * kick_env * 0.62;
                    let snare = if beat_idx % 2 == 1 {
                        let s_env = (-within_beat * 26.0).exp();
                        let body = (tau * 195.0 * within_beat).sin()
                            * (-within_beat * 34.0).exp()
                            * 0.24;
                        body + noise * s_env * 0.34
                    } else {
                        0.0
                    };
                    let hat = noise * (-within_eighth * 68.0).exp() * 0.12;
                    let bass = (tau * 110.0 * t).sin() * 0.14
                        + (tau * 220.0 * t).sin() * 0.08
                        + (tau * 440.0 * t).sin() * 0.05;
                    let v = ((kick + snare + hat + bass + 0.002 * noise) as f32) * gain;
                    *slot = [v, v];
                }
                push_synthetic_audio_batch("Synthetic Neural BPM DAC", sr, 24, &batch, b == 0);
                last = sample_live_visualizer(block_dt);
                if last.beat_triggered {
                    triggers += 1;
                }
            }
            (last, triggers)
        };

        // 1. Default Neural mode locks onto 136 BPM accurately and is +20 dB volume-invariant.
        let (snap_loud, triggers_loud) = synth_run(0.70);
        let (snap_quiet, triggers_quiet) = synth_run(0.07);
        assert!(snap_loud.active_signal && snap_quiet.active_signal);
        assert!(
            (snap_loud.estimated_bpm - target_bpm as f32).abs() <= 2.0,
            "Default Neural mode must lock onto {target_bpm} BPM, got {:.2}",
            snap_loud.estimated_bpm
        );
        assert!(
            triggers_loud >= 6,
            "Default Neural mode must fire beat triggers (got {triggers_loud})"
        );
        assert!(
            (snap_loud.estimated_bpm - snap_quiet.estimated_bpm).abs() < 1e-3,
            "Pre-AGC neural BPM must be +20 dB volume-invariant: loud={:.4}, quiet={:.4}",
            snap_loud.estimated_bpm,
            snap_quiet.estimated_bpm
        );
        assert_eq!(
            triggers_loud, triggers_quiet,
            "Pre-AGC neural beat trigger count must match across +20 dB gain shift"
        );

        // 2. Instant zero-warmup switching between Neural and Heuristic via SHARED_TEMPO.
        {
            let mut ts = rw_write_recover(&SHARED_TEMPO, "SHARED_TEMPO");
            ts.neural_bpm = 174.5;
            ts.neural_beat_phase = 0.20;
            ts.neural_beat_seq = 100;
            ts.heuristic_bpm = 92.5;
            ts.heuristic_beat_phase = 0.65;
            ts.heuristic_beat_seq = 50;
        }
        let snap_neural = sample_live_visualizer(block_dt);
        assert!((snap_neural.estimated_bpm - 174.5).abs() < 1e-3);

        set_bpm_detector_mode(BpmDetectorMode::Heuristic);
        let snap_heur = sample_live_visualizer(block_dt);
        assert!(
            (snap_heur.estimated_bpm - 92.5).abs() < 1e-3,
            "Switching to Heuristic must immediately reflect warm TempoTracker BPM, got {:.2}",
            snap_heur.estimated_bpm
        );
        assert!(
            !snap_heur.beat_triggered,
            "Switching BPM mode must not emit a spurious beat_triggered edge"
        );

        set_bpm_detector_mode(BpmDetectorMode::Neural);
        let snap_neural_back = sample_live_visualizer(block_dt);
        assert!((snap_neural_back.estimated_bpm - 174.5).abs() < 1e-3);
        assert!(!snap_neural_back.beat_triggered);

        // 3. trigger_tempo_reset clears SHARED_TEMPO cleanly without firing a false beat pulse.
        trigger_tempo_reset();
        let snap_after_reset = sample_live_visualizer(block_dt);
        assert!((snap_after_reset.estimated_bpm - 120.0).abs() < 1e-3);
        assert!(!snap_after_reset.beat_triggered);
    }
}
