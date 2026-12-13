//! Standalone desktop Visualizer Studio (`AM-Light-Viz.exe`).
//!
//! Reuses AM-Light's native Direct2D / DirectComposition renderer, GPU Liquid Glass,
//! `VisualizerState`, and `audio_viz` DSP pipeline without touching `AM-Light.exe`'s
//! single-instance mutex or `%APPDATA%\AMLight\settings_v2.json`.

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("AM-Light-Viz is only supported on Windows.");
}

#[cfg(target_os = "windows")]
mod studio {
    use am_light_lib::audio_viz::{
        self, AudioOutputDevice, LiveVisualizerSnapshot, StreamAudioSpecs, VizSubMode,
        WM_APP_AUDIO_WAKE,
    };
    use am_light_lib::d2d_renderer::{
        D2DRenderer, GlassBtnVariant, SfIcon, TextAlign, BACKDROP_DIRTY_ALL,
    };
    use am_light_lib::theme::{RectF, Theme};
    use am_light_lib::viz_audiolink_gpu::{AudioLinkDemo, CurvedStageBg};
    use am_light_lib::viz_support::{AudioPrefs, VizTrackMeta};
    use am_light_lib::visualizers::{VisualizerState, VizHitAction, VizStyle};

    use std::cell::RefCell;
    use std::f64::consts::TAU;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, ValidateRect,
        MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
        VK_ESCAPE, VK_LEFT, VK_NUMPAD1, VK_NUMPAD4, VK_OEM_4, VK_OEM_6, VK_RIGHT, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, IsIconic, IsZoomed, KillTimer,
        LoadCursorW, LoadIconW, PeekMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
        SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWL_EXSTYLE,
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IDC_HAND, IDI_APPLICATION, MINMAXINFO, MSG,
        NCCALCSIZE_PARAMS, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
        WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
        WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCALCSIZE,
        WM_NCHITTEST, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_PAINT, WM_QUIT, WM_SETCURSOR, WM_SIZE,
        WM_SIZING, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
    };

    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
    const SIZEMOVE_TIMER_ID: usize = 0xB107;

    const DEFAULT_WIN_W_DIP: f32 = 1280.0;
    const DEFAULT_WIN_H_DIP: f32 = 800.0;
    const MIN_WIN_W_DIP: f32 = 760.0;
    const MIN_WIN_H_DIP: f32 = 520.0;
    const TOP_DRAG_H_DIP: f32 = 54.0;
    const WIN_CTRL_SIZE_DIP: f32 = 28.0;
    const DOCK_H_DIP: f32 = 54.0;
    const DOCK_RADIUS_DIP: f32 = 27.0;

    // ------------------------------------------------------------------------
    // CLI Mode & Domain Enums
    // ------------------------------------------------------------------------

    #[derive(Clone, Debug)]
    enum CliMode {
        Interactive,
        CaptureAll(PathBuf),
        CaptureCompare(PathBuf),
    }

    fn parse_cli_args() -> Result<CliMode, String> {
        let mut args = std::env::args().skip(1);
        match args.next().as_deref() {
            None => Ok(CliMode::Interactive),
            Some("--capture-all") => {
                let dir = args
                    .next()
                    .ok_or_else(|| "missing <out_dir> after --capture-all".to_string())?;
                Ok(CliMode::CaptureAll(PathBuf::from(dir)))
            }
            Some("--capture-compare") => {
                let dir = args
                    .next()
                    .ok_or_else(|| "missing <out_dir> after --capture-compare".to_string())?;
                Ok(CliMode::CaptureCompare(PathBuf::from(dir)))
            }
            Some(flag) => Err(format!(
                "unknown argument '{flag}'. Usage: AM-Light-Viz [--capture-all <dir> | --capture-compare <dir>]"
            )),
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum AudioSourceMode {
        LiveWasapi,
        SynthMusic,
        SynthChorus,
        SynthCalib,
        SynthLossy16k,
        SynthSilence,
    }

    impl AudioSourceMode {
        fn next(self) -> Self {
            match self {
                Self::LiveWasapi => Self::SynthMusic,
                Self::SynthMusic => Self::SynthChorus,
                Self::SynthChorus => Self::SynthCalib,
                Self::SynthCalib => Self::SynthLossy16k,
                Self::SynthLossy16k => Self::SynthSilence,
                Self::SynthSilence => Self::LiveWasapi,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::LiveWasapi => "实时声卡",
                Self::SynthMusic => "模拟乐曲",
                Self::SynthChorus => "副歌演进",
                Self::SynthCalib => "标定信号",
                Self::SynthLossy16k => "16kHz 砖墙",
                Self::SynthSilence => "静音测试",
            }
        }

        fn is_synthetic(self) -> bool {
            self != Self::LiveWasapi
        }

        fn device_name(self, sr: u32) -> String {
            let sr_k = if sr % 1000 == 0 {
                format!("{} kHz", sr / 1000)
            } else {
                format!("{:.1} kHz", sr as f32 / 1000.0)
            };
            format!("Studio {} · {}", self.label(), sr_k)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SimVolume {
        Pct100,
        Pct20,
        Pct5,
        Pct2,
    }

    impl SimVolume {
        fn next(self) -> Self {
            match self {
                Self::Pct100 => Self::Pct20,
                Self::Pct20 => Self::Pct5,
                Self::Pct5 => Self::Pct2,
                Self::Pct2 => Self::Pct100,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Pct100 => "100%",
                Self::Pct20 => "20%",
                Self::Pct5 => "5%",
                Self::Pct2 => "2%",
            }
        }

        fn amplitude(self) -> f32 {
            match self {
                Self::Pct100 => 0.80,
                Self::Pct20 => 0.12,
                Self::Pct5 => 0.03,
                Self::Pct2 => 0.012,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SimSampleRate {
        Hz44100,
        Hz48000,
        Hz96000,
        Hz192000,
    }

    impl SimSampleRate {
        fn next(self) -> Self {
            match self {
                Self::Hz44100 => Self::Hz48000,
                Self::Hz48000 => Self::Hz96000,
                Self::Hz96000 => Self::Hz192000,
                Self::Hz192000 => Self::Hz44100,
            }
        }

        fn hz(self) -> u32 {
            match self {
                Self::Hz44100 => 44_100,
                Self::Hz48000 => 48_000,
                Self::Hz96000 => 96_000,
                Self::Hz192000 => 192_000,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Hz44100 => "44.1k",
                Self::Hz48000 => "48k",
                Self::Hz96000 => "96k",
                Self::Hz192000 => "192k",
            }
        }
    }

    #[allow(dead_code)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PanOverride {
        Stereo,
        SoundfieldShowcase,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ChorusPhaseOverride {
        AutoLoop,
        ForceVerse,
        ForceChorus,
    }

    #[inline]
    fn synth_noise(seed: u64) -> f32 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        let u = ((x >> 40) as f32) / ((1u64 << 24) as f32);
        u * 2.0 - 1.0
    }

    #[derive(Clone, Debug)]
    enum StudioAction {
        WindowMinimize,
        WindowToggleMaximize,
        WindowClose,
        CycleSource,
        CycleSimVolume,
        CycleSimSampleRate,
        PrevStyle,
        NextStyle,
    }

    // ------------------------------------------------------------------------
    // Deterministic Multi-Mode Synthetic PCM Generator
    // ------------------------------------------------------------------------

    struct SynthGenerator {
        sample_index: u64,
        last_sr: u32,
        pan: PanOverride,
        chorus_override: ChorusPhaseOverride,
    }

    impl SynthGenerator {
        fn new() -> Self {
            Self {
                sample_index: 0,
                last_sr: 48_000,
                pan: PanOverride::Stereo,
                chorus_override: ChorusPhaseOverride::AutoLoop,
            }
        }

        fn reset(&mut self) {
            self.sample_index = 0;
            self.pan = PanOverride::Stereo;
            self.chorus_override = ChorusPhaseOverride::AutoLoop;
        }

        fn fill_batch(
            &mut self,
            mode: AudioSourceMode,
            sr: u32,
            amp: f32,
            frame_count: usize,
            out: &mut Vec<[f32; 2]>,
        ) {
            if sr != self.last_sr {
                let prev_t = (self.sample_index as f64) / (self.last_sr.max(8_000) as f64);
                self.sample_index = (prev_t * (sr.max(8_000) as f64)).round() as u64;
                self.last_sr = sr.max(8_000);
            }
            out.clear();
            out.reserve(frame_count);

            if mode == AudioSourceMode::SynthSilence || amp <= 0.0 {
                self.sample_index = self.sample_index.saturating_add(frame_count as u64);
                out.resize(frame_count, [0.0, 0.0]);
                return;
            }

            let sr_f = sr.max(8_000) as f64;
            let nyq = sr_f * 0.5;

            match mode {
                AudioSourceMode::SynthMusic | AudioSourceMode::LiveWasapi
                    if self.pan == PanOverride::SoundfieldShowcase =>
                {
                    // Rich 5-band stereo showcase for SoundfieldLab QA:
                    // Band 0 (<160Hz): centered punchy kick + bass (high correlation, narrow width)
                    // Band 1 (160..500Hz): warm low-mid synth strongly panned Left
                    // Band 2 (500..2kHz): wide sweeping stereo mid chord/lead across L <-> R
                    // Band 3 (2k..6kHz): bright high-mid arpeggio strongly panned Right
                    // Band 4 (>6kHz): wide airy treble sparkle with ~125-deg phase spread (populates 360-deg lower quadrants)
                    const BEAT_PERIOD: f64 = 60.0 / 124.0;
                    for _ in 0..frame_count {
                        let t = (self.sample_index as f64) / sr_f;
                        self.sample_index = self.sample_index.wrapping_add(1);

                        let beat_idx = (t / BEAT_PERIOD).floor() as u64;
                        let beat_t = t - (beat_idx as f64) * BEAT_PERIOD;
                        let eighth_t = t % (BEAT_PERIOD * 0.5);
                        let sixteenth_t = t % (BEAT_PERIOD * 0.25);

                        // Band 0: Bass (<160 Hz) near center with punchy crest
                        let kick_env = (-beat_t * 16.0).exp();
                        let kick_phase =
                            TAU * (58.0 * beat_t + (64.0 / 30.0) * (1.0 - (-beat_t * 30.0).exp()));
                        let kick = kick_phase.sin() * 0.36 * kick_env;
                        let bass_freq = match (beat_idx / 4) % 4 {
                            0 => 92.5,
                            1 => 82.41,
                            2 => 103.83,
                            _ => 77.78,
                        };
                        let bass = (TAU * bass_freq * t).sin()
                            * 0.24
                            * (0.50 + 0.50 * (-eighth_t * 7.0).exp());
                        let b0_pan = 0.05 * (TAU * 0.35 * t).sin();
                        let b0_l = (kick + bass) * ((1.0 - b0_pan) * 0.5).sqrt();
                        let b0_r = (kick + bass) * ((1.0 + b0_pan) * 0.5).sqrt();

                        // Band 1: Low-Mid (160..500 Hz) strongly panned Left with breathing modulation
                        let b1_pan = (-0.88 + 0.10 * (TAU * 0.44 * t).sin()).clamp(-0.96, -0.72);
                        let b1_env = 0.58 + 0.42 * (-beat_t * 4.8).exp();
                        let b1_sig = ((TAU * 270.0 * t).sin() * 0.34
                            + (TAU * 395.0 * t + 0.7).sin() * 0.26)
                            * b1_env;
                        let b1_l = b1_sig * ((1.0 - b1_pan) * 0.5).sqrt();
                        let b1_r = b1_sig * ((1.0 + b1_pan) * 0.5).sqrt();

                        // Band 2: Mid (500..2000 Hz) wide stereo with sweeping L <-> R azimuth & phase spread
                        let b2_pan = (0.88 * (TAU * 0.62 * t).sin()).clamp(-0.94, 0.94);
                        let b2_env = 0.52 + 0.48 * (-eighth_t * 5.5).exp();
                        let b2_sl = ((TAU * 880.0 * t).sin() * 0.32
                            + (TAU * 1380.0 * t + 0.4).sin() * 0.24)
                            * b2_env;
                        let b2_sr = ((TAU * 880.0 * t + 1.05).sin() * 0.32
                            + (TAU * 1380.0 * t + 1.48).sin() * 0.24)
                            * b2_env;
                        let b2_l = b2_sl * ((1.0 - b2_pan) * 0.5).sqrt();
                        let b2_r = b2_sr * ((1.0 + b2_pan) * 0.5).sqrt();

                        // Band 3: High-Mid (2000..6000 Hz) strongly panned Right with lively arp envelope
                        let b3_pan = (0.90 + 0.08 * (TAU * 0.51 * t).cos()).clamp(0.76, 0.97);
                        let arp_env = 0.45 + 0.55 * (-sixteenth_t * 14.0).exp();
                        let arp_f = match beat_idx % 4 {
                            0 => 2860.0,
                            1 => 3580.0,
                            2 => 3180.0,
                            _ => 4240.0,
                        };
                        let b3_sig = ((TAU * arp_f * t).sin() * 0.28
                            + (TAU * (arp_f * 1.32).min(nyq * 0.92) * t + 0.9).sin() * 0.20)
                            * arp_env;
                        let b3_l = b3_sig * ((1.0 - b3_pan) * 0.5).sqrt();
                        let b3_r = b3_sig * ((1.0 + b3_pan) * 0.5).sqrt();

                        // Band 4: Treble (>6000 Hz) wide shimmer with ~125-deg phase spread for 360-deg lower quadrants
                        let b4_env = 0.48 + 0.52 * (-sixteenth_t * 22.0).exp();
                        let ph_shift = 2.18 + 0.42 * (TAU * 0.77 * t).sin();
                        let mut b4_l = 0.0;
                        let mut b4_r = 0.0;
                        for &(f, w) in &[(8_200.0, 0.16), (11_600.0, 0.14), (15_200.0, 0.11)] {
                            if f < nyq * 0.95 {
                                b4_l += (TAU * f * t).sin() * w * b4_env;
                                b4_r += (TAU * f * t + ph_shift).sin() * w * b4_env;
                            }
                        }

                        // Mild dynamic crest modulation so pinpoint clouds expand cleanly into -6 dB .. 0 dB zone
                        let crest_gate = 0.62 + 0.58 * (-beat_t * 5.2).exp();
                        let sig_l = (b0_l + b1_l + b2_l + b3_l + b4_l) * 0.58 * crest_gate;
                        let sig_r = (b0_r + b1_r + b2_r + b3_r + b4_r) * 0.58 * crest_gate;
                        let (fl, fr) = self.apply_pan_and_amp(sig_l as f32, sig_r as f32, amp);
                        out.push([fl, fr]);
                    }
                }
                AudioSourceMode::SynthMusic | AudioSourceMode::LiveWasapi => {
                    // 124 BPM gated/plucked 4-band stereo groove with crisp transient peaks and
                    // dark valleys between hits across Bass, Low-Mid, High-Mid, and Treble, plus
                    // broadband ultrasonic harmonics up to 38.4 kHz for 96/192 kHz Hi-Res checks.
                    const BEAT_PERIOD: f64 = 60.0 / 124.0;
                    const EIGHTH_PERIOD: f64 = BEAT_PERIOD * 0.5;
                    const SIXTEENTH_PERIOD: f64 = BEAT_PERIOD * 0.25;
                    const LOWMID_TONES: [(f64, f64, f64); 3] = [
                        (246.94, 0.34, -0.42),
                        (369.99, 0.28, 0.36),
                        (554.37, 0.24, -0.55),
                    ];
                    const HIGHMID_TONES: [(f64, f64, f64); 5] = [
                        (880.0, 0.26, -0.62),
                        (1318.5, 0.23, 0.58),
                        (1975.5, 0.20, -0.74),
                        (2637.0, 0.17, 0.70),
                        (3136.0, 0.15, -0.52),
                    ];
                    const TREBLE_TONES: [(f64, f64, f64); 5] = [
                        (4_850.0, 0.24, -0.68),
                        (6_720.0, 0.22, 0.72),
                        (9_400.0, 0.20, -0.58),
                        (12_850.0, 0.17, 0.65),
                        (16_150.0, 0.14, -0.62),
                    ];
                    let max_hf = if nyq > 26_000.0 {
                        (nyq * 0.80).min(38_400.0)
                    } else {
                        nyq * 0.96
                    };
                    let hf_step = 950.0f64;
                    let hf_count = (((max_hf - 7_200.0).max(0.0)) / hf_step).floor() as usize;

                    for _ in 0..frame_count {
                        let t = (self.sample_index as f64) / sr_f;
                        self.sample_index = self.sample_index.wrapping_add(1);

                        let beat_idx = (t / BEAT_PERIOD).floor() as u64;
                        let beat_t = t - (beat_idx as f64) * BEAT_PERIOD;
                        let eighth_idx = (t / EIGHTH_PERIOD).floor() as u64;
                        let eighth_t = t - (eighth_idx as f64) * EIGHTH_PERIOD;
                        let step16_idx = (t / SIXTEENTH_PERIOD).floor() as u64;
                        let step16_t = t - (step16_idx as f64) * SIXTEENTH_PERIOD;
                        let bar_step = step16_idx % 16;

                        let phrase = 0.82 + 0.18 * (TAU * 0.29 * t).sin();
                        let pan_lfo = 0.36 * (TAU * 0.43 * t).sin();
                        let chord_shift = if (beat_idx / 4) % 2 == 0 { 1.0 } else { 1.122_462 };

                        // Band 0 (20..160 Hz): punchy kick on beats + gated off-beat sub-bass stab
                        let kick_atk = (beat_t / 0.0025).min(1.0);
                        let kick_env = kick_atk * (-beat_t * 23.0).exp();
                        let kick_phase =
                            TAU * (54.0 * beat_t + (86.0 / 38.0) * (1.0 - (-beat_t * 38.0).exp()));
                        let kick = (kick_phase.sin() * 0.82 + (kick_phase * 2.0).sin() * 0.16)
                            * kick_env;

                        let sub_stab = if matches!(bar_step, 2 | 10) {
                            (step16_t / 0.003).min(1.0) * (-step16_t * 17.0).exp()
                        } else {
                            0.0
                        };
                        let bass_freq = match (beat_idx / 4) % 4 {
                            0 => 108.0,
                            1 => 96.0,
                            2 => 128.0,
                            _ => 86.0,
                        };
                        let bass = (TAU * bass_freq * t).sin() * 0.44 * (0.05 + 0.95 * sub_stab);

                        // Band 1 (160..700 Hz): snare body on beats 2 & 4 + gated low-mid chord stabs
                        let snare_env = if beat_idx % 2 == 1 {
                            (beat_t / 0.002).min(1.0) * (-beat_t * 25.0).exp()
                        } else {
                            0.0
                        };
                        let lowmid_hit = if matches!(bar_step, 0 | 6 | 8) {
                            (step16_t / 0.003).min(1.0) * (-step16_t * 16.0).exp()
                        } else {
                            0.0
                        };
                        let lowmid_env = (0.07 + 0.93 * lowmid_hit.max(snare_env * 0.92)).min(1.0);

                        // Band 2 (700..3500 Hz): syncopated stereo plucks + snare crack
                        let pluck_hit = if matches!(bar_step, 0 | 2 | 5 | 8 | 11 | 14) {
                            (step16_t / 0.0025).min(1.0) * (-step16_t * 21.0).exp()
                        } else {
                            0.0
                        };
                        let highmid_env = (0.06 + 0.94 * pluck_hit.max(snare_env * 0.85)).min(1.0);

                        // Band 3 (3.5..18.5 kHz): sharp off-beat hi-hat & accent bursts with dark valleys
                        let hat_hit = if eighth_idx % 2 == 1 {
                            (eighth_t / 0.0018).min(1.0) * (-eighth_t * 34.0).exp()
                        } else if matches!(bar_step, 7 | 15) {
                            (step16_t / 0.0018).min(1.0) * (-step16_t * 38.0).exp() * 0.78
                        } else {
                            0.0
                        };
                        let treble_env = (0.05 + 0.95 * hat_hit.max(snare_env * 0.72)).min(1.0);

                        let mut sig_l = (kick + bass) * 0.68
                            + (TAU * 215.0 * t).sin() * 0.30 * snare_env
                            + (TAU * 1_850.0 * t + 0.4).sin() * 0.18 * snare_env;
                        let mut sig_r = (kick + bass) * 0.68
                            + (TAU * 215.0 * t + 0.18).sin() * 0.30 * snare_env
                            + (TAU * 1_850.0 * t + 1.1).sin() * 0.18 * snare_env;

                        for &(base_f, w, base_pan) in &LOWMID_TONES {
                            let f = base_f * chord_shift;
                            if f < nyq * 0.96 {
                                let p = (base_pan + pan_lfo).clamp(-0.92, 0.92);
                                let gl = ((1.0 - p) * 0.5).sqrt();
                                let gr = ((1.0 + p) * 0.5).sqrt();
                                let s = (TAU * f * t + base_f * 0.011).sin() * w * lowmid_env;
                                sig_l += s * gl;
                                sig_r += s * gr;
                            }
                        }

                        for &(base_f, w, base_pan) in &HIGHMID_TONES {
                            let f = base_f * chord_shift;
                            if f < nyq * 0.96 {
                                let p = (base_pan - pan_lfo * 0.85).clamp(-0.92, 0.92);
                                let gl = ((1.0 - p) * 0.5).sqrt();
                                let gr = ((1.0 + p) * 0.5).sqrt();
                                let s = (TAU * f * t + base_f * 0.017).sin() * w * highmid_env;
                                sig_l += s * gl;
                                sig_r += s * gr;
                            }
                        }

                        for &(base_f, w, base_pan) in &TREBLE_TONES {
                            if base_f < nyq * 0.96 {
                                let p = (base_pan + pan_lfo * 0.65).clamp(-0.92, 0.92);
                                let gl = ((1.0 - p) * 0.5).sqrt();
                                let gr = ((1.0 + p) * 0.5).sqrt();
                                let sl = (TAU * base_f * t + base_f * 0.009).sin() * w * treble_env;
                                let sr_s = (TAU * base_f * t + base_f * 0.009 + 0.72).sin()
                                    * w
                                    * treble_env;
                                sig_l += sl * gl;
                                sig_r += sr_s * gr;
                            }
                        }

                        // Broadband upper-spectrum air & ultrasonic studio harmonics (continuous across bins)
                        let hf_scale = 0.044 * (0.08 + 0.92 * hat_hit + 0.50 * snare_env);
                        for k in 0..=hf_count {
                            let f = 7_200.0 + (k as f64) * hf_step;
                            if f >= max_hf {
                                break;
                            }
                            let tilt = (7_200.0 / f).powf(0.45);
                            let ph = (k as f64) * 1.17;
                            let sl = (TAU * f * t + ph).sin() * hf_scale * tilt;
                            let sr_s = (TAU * f * t + ph + 0.55).sin() * hf_scale * tilt;
                            sig_l += sl;
                            sig_r += sr_s;
                        }

                        let (fl, fr) = self.apply_pan_and_amp(
                            (sig_l * phrase * 0.54) as f32,
                            (sig_r * phrase * 0.54) as f32,
                            amp,
                        );
                        out.push([fl, fr]);
                    }
                }
                AudioSourceMode::SynthChorus => {
                    // Dynamic Verse -> Chorus musical loop for live ChorusDetector / osu!lazer Kiai:
                    // 4s sparse warm mono-ish Verse at -24 dBFS followed by 6s dense wide-stereo
                    // 128 BPM multi-harmonic Chorus at -16 dBFS (or forced phase for deterministic QA).
                    const VERSE_RMS: f64 = 0.063_095_73; // -24 dBFS
                    const CHORUS_RMS: f64 = 0.158_489_32; // -16 dBFS
                    const LOOP_PERIOD: f64 = 10.0;
                    const VERSE_SEC: f64 = 4.0;
                    const XFADE_SEC: f64 = 0.04;
                    const BEAT_PERIOD: f64 = 60.0 / 128.0;
                    const EIGHTH_PERIOD: f64 = BEAT_PERIOD * 0.5;
                    const CHORUS_BED: [(f64, f64, f64); 12] = [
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
                    ];

                    for _ in 0..frame_count {
                        let n = self.sample_index;
                        let t = (n as f64) / sr_f;
                        self.sample_index = self.sample_index.wrapping_add(1);

                        let chorus_mix = match self.chorus_override {
                            ChorusPhaseOverride::ForceVerse => 0.0,
                            ChorusPhaseOverride::ForceChorus => 1.0,
                            ChorusPhaseOverride::AutoLoop => {
                                let lt = t % LOOP_PERIOD;
                                if lt < VERSE_SEC - XFADE_SEC {
                                    0.0
                                } else if lt < VERSE_SEC {
                                    (lt - (VERSE_SEC - XFADE_SEC)) / XFADE_SEC
                                } else if lt < LOOP_PERIOD - XFADE_SEC {
                                    1.0
                                } else {
                                    1.0 - (lt - (LOOP_PERIOD - XFADE_SEC)) / XFADE_SEC
                                }
                            }
                        };

                        // Sparse warm mono-ish Verse (-24 dBFS, analytic RMS ~= 0.5002)
                        let (vl, vr) = if chorus_mix < 1.0 {
                            let base = 0.58 * (TAU * 196.0 * t).sin()
                                + 0.34 * (TAU * 293.66 * t + 0.3).sin()
                                + 0.22 * (TAU * 392.0 * t + 0.7).sin();
                            let shimmer = 0.02 * (TAU * 294.2 * t).sin();
                            let g = VERSE_RMS / 0.500_2;
                            ((base + shimmer) * g, (base - shimmer) * g)
                        } else {
                            (0.0, 0.0)
                        };

                        // Dense wide-stereo 128 BPM rhythmic Chorus (-16 dBFS, analytic RMS ~= 0.485)
                        let (cl, cr) = if chorus_mix > 0.0 {
                            let beat_pos = t / BEAT_PERIOD;
                            let beat_idx = beat_pos.floor() as u64;
                            let within_beat = (beat_pos - beat_pos.floor()) * BEAT_PERIOD;
                            let eighth_pos = t / EIGHTH_PERIOD;
                            let within_eighth = (eighth_pos - eighth_pos.floor()) * EIGHTH_PERIOD;

                            let kick_env = (-within_beat * 25.0).exp();
                            let kick_phase = TAU
                                * (55.0 * within_beat
                                    + (110.0 / 55.0) * (1.0 - (-within_beat * 55.0).exp()));
                            let kick = kick_phase.sin() * kick_env * 0.85;

                            let snare_env = if beat_idx % 2 == 1 {
                                (-within_beat * 24.0).exp()
                            } else {
                                0.0
                            };
                            let hat_env = (-within_eighth * 42.0).exp();
                            let n_l = synth_noise(n.wrapping_mul(2).wrapping_add(1)) as f64;
                            let n_r = synth_noise(n.wrapping_mul(2).wrapping_add(17)) as f64;

                            let mut bed_l = 0.0f64;
                            let mut bed_r = 0.0f64;
                            for &(fl_hz, fr_hz, w) in &CHORUS_BED {
                                if fr_hz < nyq * 0.96 {
                                    bed_l += (TAU * fl_hz * t).sin() * w;
                                    bed_r += (TAU * fr_hz * t + 1.15).sin() * w;
                                }
                            }
                            let perc_l = kick + n_l * (0.48 * snare_env + 0.32 * hat_env);
                            let perc_r = kick + n_r * (0.48 * snare_env + 0.32 * hat_env);
                            let g = CHORUS_RMS / 0.485;
                            ((bed_l + perc_l) * g, (bed_r + perc_r) * g)
                        } else {
                            (0.0, 0.0)
                        };

                        let l = vl * (1.0 - chorus_mix) + cl * chorus_mix;
                        let r = vr * (1.0 - chorus_mix) + cr * chorus_mix;
                        let (fl, fr) = self.apply_pan_and_amp(l as f32, r as f32, amp);
                        out.push([fl, fr]);
                    }
                }
                AudioSourceMode::SynthCalib => {
                    // Steady 55 Hz + 440 Hz + 3000 Hz stereo calibration signal for crisp scope & low-freq check
                    for _ in 0..frame_count {
                        let t = (self.sample_index as f64) / sr_f;
                        self.sample_index = self.sample_index.wrapping_add(1);

                        let s55_l = (TAU * 55.0 * t).sin() * 0.42;
                        let s440_l = (TAU * 440.0 * t).sin() * 0.36;
                        let s3k_l = (TAU * 3_000.0 * t).sin() * 0.18;

                        let s55_r = (TAU * 55.0 * t + 0.35).sin() * 0.40;
                        let s440_r = (TAU * 440.0 * t + 0.85).sin() * 0.36;
                        let s3k_r = (TAU * 3_000.0 * t + 1.15).sin() * 0.18;

                        let (fl, fr) = self.apply_pan_and_amp(
                            (s55_l + s440_l + s3k_l) as f32,
                            (s55_r + s440_r + s3k_r) as f32,
                            amp,
                        );
                        out.push([fl, fr]);
                    }
                }
                AudioSourceMode::SynthLossy16k => {
                    // Dense harmonic broadband signal strictly band-limited <= 15.6 kHz (0 energy above 16 kHz)
                    // Exercises AudioInspector brickwall cutoff & lossy verdict even at low volume (5%).
                    const BEAT_PERIOD: f64 = 60.0 / 120.0;
                    const CUTOFF_MAX_HZ: f64 = 15_600.0;
                    const STEP_HZ: f64 = 320.0;
                    let num_tones = ((CUTOFF_MAX_HZ - 160.0) / STEP_HZ) as usize + 1;
                    let norm = 1.0 / ((num_tones as f64) * 0.5).sqrt();

                    for _ in 0..frame_count {
                        let t = (self.sample_index as f64) / sr_f;
                        self.sample_index = self.sample_index.wrapping_add(1);

                        let beat_t = t % BEAT_PERIOD;
                        let pulse = 0.80 + 0.20 * (-beat_t * 14.0).exp();
                        let kick = (TAU * 58.0 * t).sin() * 0.35 * (-beat_t * 16.0).exp();

                        let mut acc_l = kick;
                        let mut acc_r = kick;
                        for k in 0..num_tones {
                            let f = 160.0 + (k as f64) * STEP_HZ;
                            if f > CUTOFF_MAX_HZ || f >= nyq * 0.96 {
                                break;
                            }
                            let ph = (k as f64) * 1.618_033_9;
                            // Mild natural bass emphasis while keeping 5.5..15.6 kHz strong & even
                            let w = if f < 1_000.0 { 1.15 } else { 0.95 };
                            acc_l += (TAU * f * t + ph).sin() * w * norm;
                            acc_r += (TAU * f * t + ph + 0.42).sin() * w * norm;
                        }

                        let (fl, fr) = self.apply_pan_and_amp(
                            (acc_l * pulse * 0.72) as f32,
                            (acc_r * pulse * 0.72) as f32,
                            amp,
                        );
                        out.push([fl, fr]);
                    }
                }
                AudioSourceMode::SynthSilence => {
                    self.sample_index = self.sample_index.saturating_add(frame_count as u64);
                    out.resize(frame_count, [0.0, 0.0]);
                }
            }
        }

        #[inline]
        fn apply_pan_and_amp(&self, l: f32, r: f32, amp: f32) -> (f32, f32) {
            ((l * amp).clamp(-0.98, 0.98), (r * amp).clamp(-0.98, 0.98))
        }
    }

    // ------------------------------------------------------------------------
    // Studio Application Core (Shared by Interactive Window & Offscreen Capture)
    // ------------------------------------------------------------------------

    struct StudioApp {
        viz: VisualizerState,
        snap: LiveVisualizerSnapshot,
        source: AudioSourceMode,
        sim_volume: SimVolume,
        sim_sr: SimSampleRate,
        synth: SynthGenerator,
        synth_buf: Vec<[f32; 2]>,
        synth_reset_pending: bool,
        audio_prefs: AudioPrefs,
        devices: Vec<AudioOutputDevice>,
        active_device_idx: usize,
        mouse_pos: (f32, f32),
        mouse_down: bool,
        last_mouse_move_at: Instant,
        immersive_hud_alpha: f32,
        force_hud_alpha: Option<f32>,
        is_maximized: bool,
        hit_regions: Vec<(RectF, StudioAction)>,
        fps_ema: f32,
        custom_expected_specs: Option<StreamAudioSpecs>,
    }

    impl StudioApp {
        fn new(initial_source: AudioSourceMode) -> Self {
            let devices = audio_viz::list_output_devices().unwrap_or_default();
            let active_device_idx = devices.iter().position(|d| d.is_default).unwrap_or(0);
            Self {
                viz: VisualizerState::default(),
                snap: LiveVisualizerSnapshot::default(),
                source: initial_source,
                sim_volume: SimVolume::Pct100,
                sim_sr: SimSampleRate::Hz48000,
                synth: SynthGenerator::new(),
                synth_buf: Vec::with_capacity(4096),
                synth_reset_pending: true,
                audio_prefs: AudioPrefs::default(),
                devices,
                active_device_idx,
                mouse_pos: (-1000.0, -1000.0),
                mouse_down: false,
                last_mouse_move_at: Instant::now(),
                immersive_hud_alpha: 1.0,
                force_hud_alpha: None,
                is_maximized: false,
                hit_regions: Vec::with_capacity(16),
                fps_ema: 60.0,
                custom_expected_specs: None,
            }
        }

        fn apply_source_mode(&mut self, mode: AudioSourceMode, renderer: &mut D2DRenderer) {
            self.source = mode;
            audio_viz::set_synthetic_mode_active(mode.is_synthetic());
            if mode.is_synthetic() {
                self.synth_reset_pending = true;
            } else {
                audio_viz::set_viz_sub_mode(VizSubMode::FullVisualizer);
                audio_viz::trigger_inspector_reset();
            }
            self.viz.apply_local_action(&VizHitAction::InspectorReset);
            renderer.waterfall_bmp = None;
        }

        fn step_audio_and_viz(&mut self, dt_sec: f32, amp_override: Option<f32>) {
            let dt = dt_sec.clamp(0.001, 0.05);
            let inst_fps = (1.0 / dt).clamp(10.0, 240.0);
            self.fps_ema = self.fps_ema * 0.90 + inst_fps * 0.10;

            // Keep audio_viz DSP gating synchronized BEFORE sampling snapshots so
            // AudioInspector and SoundfieldLab populate soundstage points on frame 0.
            audio_viz::set_active_viz_style_inspector(self.viz.style == VizStyle::AudioInspector);
            audio_viz::set_active_viz_style_soundfield(self.viz.style == VizStyle::SoundfieldLab);

            if self.source.is_synthetic() {
                let sr = self.sim_sr.hz();
                let frames = (((sr as f32) * dt).round() as usize).clamp(256, 8192);
                let amp = amp_override.unwrap_or_else(|| self.sim_volume.amplitude());
                self.synth
                    .fill_batch(self.source, sr, amp, frames, &mut self.synth_buf);
                let dev_name = self.source.device_name(sr);
                let reset = self.synth_reset_pending;
                self.synth_reset_pending = false;
                audio_viz::push_synthetic_audio_batch(&dev_name, sr, 24, &self.synth_buf, reset);
            }

            self.snap = audio_viz::sample_live_visualizer(dt);
            self.viz.step_active(&self.snap, dt, false);
        }

        fn build_track_meta(&self) -> VizTrackMeta {
            match self.source {
                AudioSourceMode::LiveWasapi => VizTrackMeta {
                    active: self.snap.active_signal,
                    status: if self.snap.active_signal {
                        "Playing".to_string()
                    } else {
                        "Idle".to_string()
                    },
                    title: "实时系统音频".to_string(),
                    artist: self.snap.device_name.clone(),
                    position_sec: self.viz.time_sec as f64,
                    duration_sec: 240.0,
                },
                AudioSourceMode::SynthSilence => VizTrackMeta {
                    active: true,
                    status: "Paused".to_string(),
                    title: "静音测试信号".to_string(),
                    artist: "AM Light Visualizer Studio".to_string(),
                    position_sec: self.viz.time_sec as f64,
                    duration_sec: 240.0,
                },
                _ => VizTrackMeta {
                    active: true,
                    status: "Playing".to_string(),
                    title: format!("Studio · {}", self.source.label()),
                    artist: format!(
                        "{} · 音量 {}",
                        self.sim_sr.label(),
                        self.sim_volume.label()
                    ),
                    position_sec: self.viz.time_sec as f64,
                    duration_sec: 240.0,
                },
            }
        }

        fn render_frame(
            &mut self,
            r: &mut D2DRenderer,
            dt_sec: f32,
            corner_radius: f32,
            is_maximized: bool,
            sync_interval: u32,
        ) {
            self.is_maximized = is_maximized;
            r.step_glass_animations(dt_sec);
            r.begin_draw(Theme::BG_PRIMARY);

            let win_w = r.logical_width().max(320.0);
            let win_h = r.logical_height().max(240.0);
            let full_area = RectF::new(0.0, 0.0, win_w, win_h);

            // 1. Immersive HUD Auto-Fade (non-instrument visualizers fade to pure full-window when idle)
            let hud_a = if !self.viz.style.is_instrument() {
                if let Some(forced) = self.force_hud_alpha {
                    self.immersive_hud_alpha = forced.clamp(0.0, 1.0);
                } else {
                    let idle_sec = self.last_mouse_move_at.elapsed().as_secs_f32();
                    let near_top = self.mouse_pos.1 >= 0.0 && self.mouse_pos.1 < 146.0;
                    let near_bot =
                        self.mouse_pos.1 > win_h - 104.0 && self.mouse_pos.1 <= win_h;
                    let target = if idle_sec < 2.8 || near_top || near_bot || self.mouse_down {
                        1.0
                    } else {
                        0.0
                    };
                    let tau = if target > self.immersive_hud_alpha {
                        0.14
                    } else {
                        0.42
                    };
                    let k = (1.0 - (-dt_sec.clamp(0.001, 0.05) / tau).exp()).clamp(0.01, 1.0);
                    self.immersive_hud_alpha += (target - self.immersive_hud_alpha) * k;
                    if self.immersive_hud_alpha < 0.004 && target <= 0.0 {
                        self.immersive_hud_alpha = 0.0;
                    } else if self.immersive_hud_alpha > 0.996 && target >= 1.0 {
                        self.immersive_hud_alpha = 1.0;
                    }
                }
                self.viz
                    .set_immersive_viewport(full_area, self.immersive_hud_alpha);
                self.immersive_hud_alpha
            } else {
                self.immersive_hud_alpha = 1.0;
                1.0
            };

            // 2. Main Visualizer Stage
            let track = self.build_track_meta();
            let fps_cap_label = if sync_interval > 0 { "VSync" } else { "Studio" };
            let exp_specs = self.custom_expected_specs.as_ref();
            self.viz.draw(
                r,
                full_area,
                &self.snap,
                &track,
                exp_specs,
                None,
                &self.audio_prefs,
                &self.devices,
                None,
                self.fps_ema,
                true,
                fps_cap_label,
                false,
                self.mouse_pos,
                self.mouse_down,
                false,
            );

            self.hit_regions.clear();

            // 3. Studio Chrome (top-left brand, top-right window controls, bottom Liquid Glass dock)
            // Skipped completely when idle in immersive mode (hud_a <= 0.02) for 100% pure full-window canvas.
            if hud_a > 0.02 {
                let has_br_hud = self.viz.style == VizStyle::AudioLink
                    && self.viz.audiolink_demo() == AudioLinkDemo::ColorChordMatrix;
                let dock_w = (win_w - 44.0).clamp(620.0, 680.0).min(win_w - 20.0);
                let dock_x = if has_br_hud {
                    let hud_left = win_w * 0.735 - 16.0;
                    ((win_w - dock_w) * 0.5).min(hud_left - dock_w).max(18.0)
                } else {
                    (win_w - dock_w) * 0.5
                };
                let dock_y = (win_h - 16.0 - DOCK_H_DIP).max(win_h - 82.0);
                let dock_rect = RectF::new(dock_x, dock_y, dock_w, DOCK_H_DIP);

                let cls_r = RectF::new(
                    win_w - 18.0 - WIN_CTRL_SIZE_DIP,
                    Theme::TOP_BAR_Y,
                    WIN_CTRL_SIZE_DIP,
                    WIN_CTRL_SIZE_DIP,
                );
                let max_r = RectF::new(
                    cls_r.x - 8.0 - WIN_CTRL_SIZE_DIP,
                    Theme::TOP_BAR_Y,
                    WIN_CTRL_SIZE_DIP,
                    WIN_CTRL_SIZE_DIP,
                );
                let min_r = RectF::new(
                    max_r.x - 8.0 - WIN_CTRL_SIZE_DIP,
                    Theme::TOP_BAR_Y,
                    WIN_CTRL_SIZE_DIP,
                    WIN_CTRL_SIZE_DIP,
                );

                // Snapshot Liquid Glass backdrop strips BEFORE pushing any opacity layer
                r.set_glass_snapshot_x_rois(
                    [(min_r.x - 8.0, cls_r.right() + 8.0), (0.0, 0.0)],
                    1,
                    Some((dock_rect.x - 8.0, dock_rect.right() + 8.0)),
                );
                r.begin_glass_backdrop_snapshot_strips_ex(
                    false,
                    52.0,
                    86.0,
                    None,
                    BACKDROP_DIRTY_ALL,
                );

                let pushed_chrome = if hud_a < 0.99 {
                    r.push_opacity_layer(full_area, hud_a)
                } else {
                    false
                };

                // Top-left non-interactive Studio title (drag-friendly caption area)
                let brand_y = Theme::TOP_BAR_Y;
                r.draw_icon(
                    SfIcon::Visualizer,
                    RectF::new(22.0, brand_y + 6.0, 16.0, 16.0),
                    Theme::accent(),
                );
                r.draw_text(
                    "AM Light Visualizer Studio",
                    RectF::new(44.0, brand_y, 260.0, WIN_CTRL_SIZE_DIP),
                    13.0,
                    600,
                    Theme::TEXT_SECONDARY,
                    TextAlign::Left,
                    true,
                    false,
                );

                // Top-right 3 circular Liquid Glass window buttons (28x28, r=14)
                let win_btns = [
                    (min_r, SfIcon::WinMinimize, false, StudioAction::WindowMinimize),
                    (
                        max_r,
                        if self.is_maximized {
                            SfIcon::WinRestore
                        } else {
                            SfIcon::WinMaximize
                        },
                        false,
                        StudioAction::WindowToggleMaximize,
                    ),
                    (cls_r, SfIcon::WinClose, true, StudioAction::WindowClose),
                ];
                for (wr, icon, is_close, act) in win_btns {
                    let hov = wr.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.draw_liquid_glass_floating_button(
                        wr,
                        WIN_CTRL_SIZE_DIP * 0.5,
                        if is_close && hov {
                            GlassBtnVariant::Tinted(Theme::accent())
                        } else {
                            GlassBtnVariant::Regular
                        },
                        hov,
                        self.mouse_down,
                        self.mouse_pos,
                        false,
                    );
                    r.draw_icon(
                        icon,
                        wr.inset(7.5, 7.5),
                        if hov {
                            Theme::TEXT_PRIMARY
                        } else {
                            Theme::TEXT_SECONDARY
                        },
                    );
                    self.hit_regions.push((wr, act));
                }

                // Bottom Liquid Glass Studio Dock Capsule
                self.draw_studio_dock(r, dock_rect);

                if pushed_chrome {
                    r.pop_layer();
                }

                r.end_glass_backdrop_snapshot();
            }

            // 5. End draw & present
            if corner_radius <= 0.01 && is_maximized {
                r.end_draw_and_present(sync_interval > 0);
            } else {
                r.end_window_draw_and_present(corner_radius, is_maximized, sync_interval);
            }
        }

        fn draw_studio_dock(&mut self, r: &mut D2DRenderer, dock: RectF) {
            r.draw_liquid_glass(
                dock,
                DOCK_RADIUS_DIP,
                18.0,
                Theme::GLASS_REGULAR_FILL,
                Theme::GLASS_RIM_LIGHT,
                false,
            );

            let btn_h = 34.0;
            let btn_y = dock.y + (dock.h - btn_h) * 0.5;
            let btn_r = btn_h * 0.5;
            let mut x = dock.x + 12.0;

            // Prev Style (<)
            let prev_r = RectF::new(x, btn_y, 32.0, btn_h);
            let prev_hov = prev_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                prev_r,
                btn_r,
                GlassBtnVariant::Regular,
                prev_hov,
                self.mouse_down,
                self.mouse_pos,
                false,
            );
            r.draw_icon(
                SfIcon::ChevronLeft,
                prev_r.inset(9.5, 10.5),
                if prev_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
            );
            self.hit_regions.push((prev_r, StudioAction::PrevStyle));
            x += 38.0;

            // Next Style (>)
            let next_r = RectF::new(x, btn_y, 32.0, btn_h);
            let next_hov = next_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                next_r,
                btn_r,
                GlassBtnVariant::Regular,
                next_hov,
                self.mouse_down,
                self.mouse_pos,
                false,
            );
            r.draw_icon(
                SfIcon::ChevronRight,
                next_r.inset(9.5, 10.5),
                if next_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_SECONDARY
                },
            );
            self.hit_regions.push((next_r, StudioAction::NextStyle));
            x += 44.0;

            // Source Pill
            let src_w = 132.0;
            let src_r = RectF::new(x, btn_y, src_w, btn_h);
            let src_hov = src_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let src_variant = if self.source == AudioSourceMode::LiveWasapi {
                GlassBtnVariant::Tinted(Theme::SIGNAL_GREEN)
            } else if self.source == AudioSourceMode::SynthSilence {
                GlassBtnVariant::Subtle
            } else {
                GlassBtnVariant::Tinted(Theme::accent())
            };
            r.draw_liquid_glass_button(
                src_r,
                btn_r,
                src_variant,
                src_hov,
                self.mouse_down,
                self.mouse_pos,
                false,
            );
            r.draw_text(
                &format!("声源 · {}", self.source.label()),
                src_r,
                11.8,
                600,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push((src_r, StudioAction::CycleSource));
            x += src_w + 8.0;

            let synth_active = self.source.is_synthetic();

            // Simulated Volume Pill
            let vol_w = 96.0;
            let vol_r = RectF::new(x, btn_y, vol_w, btn_h);
            let vol_hov = vol_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                vol_r,
                btn_r,
                if synth_active {
                    GlassBtnVariant::Regular
                } else {
                    GlassBtnVariant::Subtle
                },
                vol_hov,
                self.mouse_down,
                self.mouse_pos,
                false,
            );
            r.draw_mono_text(
                &format!("音量 {}", self.sim_volume.label()),
                vol_r,
                11.5,
                if synth_active { 600 } else { 400 },
                if synth_active || vol_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_MUTED
                },
                TextAlign::Center,
                true,
            );
            self.hit_regions.push((vol_r, StudioAction::CycleSimVolume));
            x += vol_w + 8.0;

            // Simulated Sample-Rate Pill
            let sr_w = 104.0;
            let sr_r = RectF::new(x, btn_y, sr_w, btn_h);
            let sr_hov = sr_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                sr_r,
                btn_r,
                if synth_active {
                    GlassBtnVariant::Regular
                } else {
                    GlassBtnVariant::Subtle
                },
                sr_hov,
                self.mouse_down,
                self.mouse_pos,
                false,
            );
            r.draw_mono_text(
                &format!("采样 {}", self.sim_sr.label()),
                sr_r,
                11.5,
                if synth_active { 600 } else { 400 },
                if synth_active || sr_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Theme::TEXT_MUTED
                },
                TextAlign::Center,
                true,
            );
            self.hit_regions
                .push((sr_r, StudioAction::CycleSimSampleRate));
            x += sr_w + 12.0;

            // Subtle Live Telemetry Status Text on Right
            let status_w = (dock.right() - 16.0 - x).max(80.0);
            let status_txt = if synth_active {
                format!(
                    "AGC {:.1}x · {} · {:.0} BPM",
                    self.snap.agc_gain,
                    self.sim_sr.label(),
                    self.snap.estimated_bpm
                )
            } else {
                let dev_short: String = self.snap.device_name.chars().take(20).collect();
                let sr_k = (self.snap.sample_rate as f32) / 1000.0;
                if (sr_k - sr_k.round()).abs() < 0.05 {
                    format!("AGC {:.1}x · {} · {:.0}k", self.snap.agc_gain, dev_short, sr_k)
                } else {
                    format!("AGC {:.1}x · {} · {:.1}k", self.snap.agc_gain, dev_short, sr_k)
                }
            };
            r.draw_mono_text(
                &status_txt,
                RectF::new(x, btn_y, status_w, btn_h),
                11.2,
                500,
                Theme::TEXT_SECONDARY,
                TextAlign::Right,
                true,
            );
        }

        fn is_interactive_at(&self, lx: f32, ly: f32) -> bool {
            self.hit_regions.iter().any(|(rc, _)| rc.contains(lx, ly))
                || self.viz.hit_zones.iter().any(|hz| hz.rect.contains(lx, ly))
        }

        fn select_style_offset(&mut self, delta: isize) {
            let cur_idx = VizStyle::ALL
                .iter()
                .position(|&s| s == self.viz.style)
                .unwrap_or(0) as isize;
            let n = VizStyle::ALL.len() as isize;
            let next_idx = (cur_idx + delta).rem_euclid(n) as usize;
            self.viz.style = VizStyle::ALL[next_idx];
        }

        fn cycle_active_sub_preset(&mut self) {
            let act = match self.viz.style {
                VizStyle::AudioInspector | VizStyle::SoundfieldLab => {
                    Some(VizHitAction::ToggleSoundstageColorMode)
                }
                VizStyle::AudioLink => match self.viz.audiolink_demo() {
                    AudioLinkDemo::CurvedStage => Some(VizHitAction::CycleCurvedStageBg),
                    AudioLinkDemo::ReactorCore => Some(VizHitAction::ToggleReactorSubStyle),
                    AudioLinkDemo::SilkBackdrop => Some(VizHitAction::CycleCloudyBackdropPreset),
                    AudioLinkDemo::WmpAlchemy => Some(VizHitAction::CycleWmpAlchemyPreset),
                    _ => Some(VizHitAction::CycleAudioLinkDemo),
                },
                VizStyle::OsuCircle => Some(VizHitAction::ToggleKiaiDetectorMode),
            };
            if let Some(a) = act {
                self.viz.apply_local_action(&a);
            }
        }

        fn handle_click(&mut self, hwnd: HWND, lx: f32, ly: f32, renderer: &mut D2DRenderer) {
            if let Some((_, act)) = self
                .hit_regions
                .iter()
                .rev()
                .find(|(rc, _)| rc.contains(lx, ly))
                .cloned()
            {
                match act {
                    StudioAction::WindowMinimize => unsafe {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    },
                    StudioAction::WindowToggleMaximize => unsafe {
                        if IsZoomed(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                        } else {
                            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                        }
                    },
                    StudioAction::WindowClose => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    StudioAction::CycleSource => {
                        let next = self.source.next();
                        self.apply_source_mode(next, renderer);
                    }
                    StudioAction::CycleSimVolume => {
                        if !self.source.is_synthetic() {
                            self.apply_source_mode(AudioSourceMode::SynthMusic, renderer);
                        }
                        self.sim_volume = self.sim_volume.next();
                    }
                    StudioAction::CycleSimSampleRate => {
                        if !self.source.is_synthetic() {
                            self.apply_source_mode(AudioSourceMode::SynthMusic, renderer);
                        }
                        self.sim_sr = self.sim_sr.next();
                        self.synth_reset_pending = true;
                        self.viz.apply_local_action(&VizHitAction::InspectorReset);
                        renderer.waterfall_bmp = None;
                    }
                    StudioAction::PrevStyle => self.select_style_offset(-1),
                    StudioAction::NextStyle => self.select_style_offset(1),
                }
                return;
            }

            if let Some(hz) = self
                .viz
                .hit_zones
                .iter()
                .rev()
                .find(|z| z.rect.contains(lx, ly))
                .cloned()
            {
                self.apply_viz_action(hz.action, renderer);
            }
        }

        fn apply_viz_action(&mut self, action: VizHitAction, renderer: &mut D2DRenderer) {
            match action {
                VizHitAction::InspectorReset => {
                    self.viz.apply_local_action(&VizHitAction::InspectorReset);
                    audio_viz::trigger_inspector_reset();
                    renderer.waterfall_bmp = None;
                    if self.source.is_synthetic() {
                        self.synth_reset_pending = true;
                    }
                }
                VizHitAction::InspectorTogglePause => {
                    audio_viz::set_inspector_paused(!audio_viz::is_inspector_paused());
                }
                VizHitAction::InspectorToggleAutoReset => {
                    audio_viz::set_auto_reset_silence(!audio_viz::is_auto_reset_silence());
                }
                VizHitAction::SwitchQualityTier(q, lossless, atmos) => {
                    self.audio_prefs.streaming_audio_quality = q;
                    self.audio_prefs.lossless_enabled = lossless;
                    self.audio_prefs.dolby_atmos_setting = atmos;
                }
                VizHitAction::CycleOutputDevice => {
                    if self.devices.len() > 1 {
                        self.active_device_idx = (self.active_device_idx + 1) % self.devices.len();
                        let dev_id = self.devices[self.active_device_idx].id.clone();
                        if let Ok(updated) = audio_viz::set_output_device(&dev_id) {
                            self.devices = updated;
                            if let Some(idx) = self.devices.iter().position(|d| d.id == dev_id) {
                                self.active_device_idx = idx;
                            }
                        }
                    }
                }
                VizHitAction::CycleAudioLinkDemo | VizHitAction::SelectAudioLinkDemo(_) => {
                    self.viz.apply_local_action(&action);
                }
                VizHitAction::ToggleKiaiDetectorMode => {
                    self.viz.apply_local_action(&action);
                }
                other => {
                    self.viz.apply_local_action(&other);
                }
            }
        }

        fn handle_keydown(&mut self, hwnd: HWND, vk: u16, renderer: &mut D2DRenderer) -> bool {
            if (0x31..=0x34).contains(&vk) {
                let idx = (vk - 0x31) as usize;
                if let Some(&st) = VizStyle::ALL.get(idx) {
                    self.viz.style = st;
                }
                return true;
            }
            if vk >= VK_NUMPAD1.0 && vk <= VK_NUMPAD4.0 {
                let idx = (vk - VK_NUMPAD1.0) as usize;
                if let Some(&st) = VizStyle::ALL.get(idx) {
                    self.viz.style = st;
                }
                return true;
            }
            if vk == VK_OEM_4.0 && self.viz.style == VizStyle::AudioLink {
                let prev = self.viz.audiolink_demo().prev();
                self.viz.set_audiolink_demo(prev);
                return true;
            }
            if vk == VK_OEM_6.0 && self.viz.style == VizStyle::AudioLink {
                let next = self.viz.audiolink_demo().next();
                self.viz.set_audiolink_demo(next);
                return true;
            }
            match vk {
                v if v == VK_LEFT.0 => {
                    self.select_style_offset(-1);
                    true
                }
                v if v == VK_RIGHT.0 => {
                    self.select_style_offset(1);
                    true
                }
                v if v == VK_SPACE.0 => {
                    self.cycle_active_sub_preset();
                    true
                }
                0x54 if self.viz.style == VizStyle::OsuCircle => {
                    // 'T': toggle OsuCircle background triangle AudioLink reactivity
                    self.viz
                        .apply_local_action(&VizHitAction::ToggleOsuTriAudioLink);
                    true
                }
                0x53 => {
                    // 'S': cycle audio source
                    let next = self.source.next();
                    self.apply_source_mode(next, renderer);
                    true
                }
                0x56 => {
                    // 'V': cycle simulated volume
                    if !self.source.is_synthetic() {
                        self.apply_source_mode(AudioSourceMode::SynthMusic, renderer);
                    }
                    self.sim_volume = self.sim_volume.next();
                    true
                }
                0x52 => {
                    // 'R': cycle simulated sample rate
                    if !self.source.is_synthetic() {
                        self.apply_source_mode(AudioSourceMode::SynthMusic, renderer);
                    }
                    self.sim_sr = self.sim_sr.next();
                    self.synth_reset_pending = true;
                    self.viz.apply_local_action(&VizHitAction::InspectorReset);
                    renderer.waterfall_bmp = None;
                    true
                }
                v if v == VK_ESCAPE.0 => {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    true
                }
                _ => false,
            }
        }
    }

    // ------------------------------------------------------------------------
    // Interactive Desktop Window (`AMLightVizStudioWindowClass`)
    // ------------------------------------------------------------------------

    struct StudioWindowContext {
        renderer: D2DRenderer,
        app: StudioApp,
        in_sizemove: bool,
        last_render: Instant,
    }

    thread_local! {
        static STUDIO_CTX: RefCell<Option<StudioWindowContext>> = const { RefCell::new(None) };
    }

    fn dpi_scale_for_hwnd(hwnd: HWND) -> f32 {
        unsafe {
            let dpi = GetDpiForWindow(hwnd);
            if dpi > 0 {
                (dpi as f32) / 96.0
            } else {
                1.0
            }
        }
    }

    unsafe fn sync_studio_geometry(hwnd: HWND, ctx: &mut StudioWindowContext) -> bool {
        if IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let w_px = (rc.right - rc.left).max(0) as u32;
        let h_px = (rc.bottom - rc.top).max(0) as u32;
        if w_px == 0 || h_px == 0 {
            return false;
        }
        let scale = dpi_scale_for_hwnd(hwnd);
        let maximized = IsZoomed(hwnd).as_bool();
        let changed = w_px != ctx.renderer.width_px
            || h_px != ctx.renderer.height_px
            || (scale - ctx.renderer.dpi_scale).abs() > 0.005
            || maximized != ctx.app.is_maximized;
        if changed {
            ctx.app.is_maximized = maximized;
            ctx.renderer.resize(w_px, h_px, scale);
        }
        changed
    }

    unsafe extern "system" fn studio_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => LRESULT(1),

            WM_NCCALCSIZE => {
                if wparam.0 != 0 {
                    if IsZoomed(hwnd).as_bool() {
                        let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                        let mut mi = MONITORINFO {
                            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                            params.rgrc[0] = mi.rcWork;
                        }
                    }
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            WM_GETMINMAXINFO => {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                let scale = dpi_scale_for_hwnd(hwnd);
                mmi.ptMinTrackSize.x = (MIN_WIN_W_DIP * scale).round() as i32;
                mmi.ptMinTrackSize.y = (MIN_WIN_H_DIP * scale).round() as i32;
                let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    mmi.ptMaxPosition.x = mi.rcWork.left - mi.rcMonitor.left;
                    mmi.ptMaxPosition.y = mi.rcWork.top - mi.rcMonitor.top;
                    mmi.ptMaxSize.x = (mi.rcWork.right - mi.rcWork.left).max(mmi.ptMinTrackSize.x);
                    mmi.ptMaxSize.y = (mi.rcWork.bottom - mi.rcWork.top).max(mmi.ptMinTrackSize.y);
                }
                LRESULT(0)
            }

            WM_NCHITTEST => {
                let sx = (lparam.0 as i16) as i32;
                let sy = ((lparam.0 >> 16) as i16) as i32;
                let mut pt = POINT { x: sx, y: sy };
                let _ = ScreenToClient(hwnd, &mut pt);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w_px = (rc.right - rc.left).max(1);
                let h_px = (rc.bottom - rc.top).max(1);
                if pt.x < 0 || pt.y < 0 || pt.x >= w_px || pt.y >= h_px {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }

                let scale = dpi_scale_for_hwnd(hwnd);
                let lx = (pt.x as f32) / scale;
                let ly = (pt.y as f32) / scale;
                let win_w = (w_px as f32) / scale;
                let win_h = (h_px as f32) / scale;

                if !IsZoomed(hwnd).as_bool() {
                    let edge = 8.0f32;
                    let corner = 14.0f32;
                    let on_l = lx < edge;
                    let on_r = lx >= win_w - edge;
                    let on_t = ly < edge;
                    let on_b = ly >= win_h - edge;

                    if (on_t && lx < corner) || (on_l && ly < corner) {
                        return LRESULT(HTTOPLEFT as isize);
                    }
                    if (on_t && lx >= win_w - corner) || (on_r && ly < corner) {
                        return LRESULT(HTTOPRIGHT as isize);
                    }
                    if (on_b && lx < corner) || (on_l && ly >= win_h - corner) {
                        return LRESULT(HTBOTTOMLEFT as isize);
                    }
                    if (on_b && lx >= win_w - corner) || (on_r && ly >= win_h - corner) {
                        return LRESULT(HTBOTTOMRIGHT as isize);
                    }
                    if on_l {
                        return LRESULT(HTLEFT as isize);
                    }
                    if on_r {
                        return LRESULT(HTRIGHT as isize);
                    }
                    if on_t {
                        return LRESULT(HTTOP as isize);
                    }
                    if on_b {
                        return LRESULT(HTBOTTOM as isize);
                    }
                }

                let interactive = STUDIO_CTX.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|b| b.as_ref().map(|c| c.app.is_interactive_at(lx, ly)))
                        .unwrap_or(false)
                });
                if interactive {
                    return LRESULT(HTCLIENT as isize);
                }
                if ly < TOP_DRAG_H_DIP {
                    return LRESULT(HTCAPTION as isize);
                }
                LRESULT(HTCLIENT as isize)
            }

            WM_NCMOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let sx = (lparam.0 as i16) as i32;
                let sy = ((lparam.0 >> 16) as i16) as i32;
                let mut pt = POINT { x: sx, y: sy };
                let _ = ScreenToClient(hwnd, &mut pt);
                let scale = dpi_scale_for_hwnd(hwnd);
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            let nx = (pt.x as f32) / scale;
                            let ny = (pt.y as f32) / scale;
                            if (nx - ctx.app.mouse_pos.0).abs() > 0.5
                                || (ny - ctx.app.mouse_pos.1).abs() > 0.5
                            {
                                ctx.app.last_mouse_move_at = Instant::now();
                            }
                            ctx.app.mouse_pos = (nx, ny);
                        }
                    }
                });
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let px = (lparam.0 as i16) as f32;
                let py = ((lparam.0 >> 16) as i16) as f32;
                let scale = dpi_scale_for_hwnd(hwnd);
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            let nx = px / scale;
                            let ny = py / scale;
                            if (nx - ctx.app.mouse_pos.0).abs() > 0.5
                                || (ny - ctx.app.mouse_pos.1).abs() > 0.5
                            {
                                ctx.app.last_mouse_move_at = Instant::now();
                            }
                            ctx.app.mouse_pos = (nx, ny);
                        }
                    }
                });
                LRESULT(0)
            }

            WM_MOUSELEAVE_MSG | WM_NCMOUSELEAVE => {
                let mut pt = POINT::default();
                let mut rc = RECT::default();
                let still_inside = GetCursorPos(&mut pt).is_ok()
                    && ScreenToClient(hwnd, &mut pt).as_bool()
                    && GetClientRect(hwnd, &mut rc).is_ok()
                    && pt.x >= rc.left
                    && pt.x < rc.right
                    && pt.y >= rc.top
                    && pt.y < rc.bottom;
                if !still_inside {
                    STUDIO_CTX.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(ctx) = b.as_mut() {
                                ctx.app.mouse_pos = (-1000.0, -1000.0);
                            }
                        }
                    });
                }
                LRESULT(0)
            }

            WM_SETCURSOR => {
                let hit = (lparam.0 & 0xFFFF) as u32;
                if hit == HTCLIENT {
                    let over_btn = STUDIO_CTX.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| {
                                b.as_ref()
                                    .map(|c| c.app.is_interactive_at(c.app.mouse_pos.0, c.app.mouse_pos.1))
                            })
                            .unwrap_or(false)
                    });
                    let cur_id = if over_btn { IDC_HAND } else { IDC_ARROW };
                    if let Ok(cur) = LoadCursorW(None, cur_id) {
                        let _ = SetCursor(Some(cur));
                        return LRESULT(1);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            WM_LBUTTONDOWN => {
                let _ = SetCapture(hwnd);
                let px = (lparam.0 as i16) as f32;
                let py = ((lparam.0 >> 16) as i16) as f32;
                let scale = dpi_scale_for_hwnd(hwnd);
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            ctx.app.mouse_pos = (px / scale, py / scale);
                            ctx.app.mouse_down = true;
                            ctx.app.last_mouse_move_at = Instant::now();
                        }
                    }
                });
                LRESULT(0)
            }

            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let px = (lparam.0 as i16) as f32;
                let py = ((lparam.0 >> 16) as i16) as f32;
                let scale = dpi_scale_for_hwnd(hwnd);
                let lx = px / scale;
                let ly = py / scale;
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            ctx.app.mouse_pos = (lx, ly);
                            ctx.app.mouse_down = false;
                            ctx.app.last_mouse_move_at = Instant::now();
                            ctx.app.handle_click(hwnd, lx, ly, &mut ctx.renderer);
                        }
                    }
                });
                LRESULT(0)
            }

            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let handled = STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            let ok = ctx.app.handle_keydown(hwnd, vk, &mut ctx.renderer);
                            if ok {
                                ctx.app.last_mouse_move_at = Instant::now();
                            }
                            return ok;
                        }
                    }
                    false
                });
                if handled {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }

            WM_ENTERSIZEMOVE => {
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            ctx.in_sizemove = true;
                            ctx.last_render = Instant::now();
                        }
                    }
                });
                let _ = SetTimer(Some(hwnd), SIZEMOVE_TIMER_ID, 15, None);
                LRESULT(0)
            }

            WM_EXITSIZEMOVE => {
                let _ = KillTimer(Some(hwnd), SIZEMOVE_TIMER_ID);
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            ctx.in_sizemove = false;
                            let _ = sync_studio_geometry(hwnd, ctx);
                        }
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }

            WM_SIZING => {
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(1)
            }

            WM_TIMER => {
                if wparam.0 == SIZEMOVE_TIMER_ID && !IsIconic(hwnd).as_bool() {
                    STUDIO_CTX.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(ctx) = b.as_mut() {
                                if ctx.in_sizemove {
                                    let _ = sync_studio_geometry(hwnd, ctx);
                                    let dt = ctx.last_render.elapsed().as_secs_f32().clamp(0.002, 0.05);
                                    ctx.last_render = Instant::now();
                                    ctx.app.step_audio_and_viz(dt, None);
                                    let maxed = IsZoomed(hwnd).as_bool();
                                    ctx.app.render_frame(&mut ctx.renderer, dt, 16.0, maxed, 0);
                                }
                            }
                        }
                    });
                }
                LRESULT(0)
            }

            WM_SIZE => {
                if !IsIconic(hwnd).as_bool() {
                    STUDIO_CTX.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(ctx) = b.as_mut() {
                                let _ = sync_studio_geometry(hwnd, ctx);
                                let dt = ctx.last_render.elapsed().as_secs_f32().clamp(0.002, 0.033);
                                ctx.last_render = Instant::now();
                                ctx.app.step_audio_and_viz(dt, None);
                                let maxed = IsZoomed(hwnd).as_bool();
                                ctx.app.render_frame(&mut ctx.renderer, dt, 16.0, maxed, 0);
                            }
                        }
                    });
                }
                LRESULT(0)
            }

            WM_DPICHANGED => {
                if IsZoomed(hwnd).as_bool() {
                    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            mi.rcWork.left,
                            mi.rcWork.top,
                            mi.rcWork.right - mi.rcWork.left,
                            mi.rcWork.bottom - mi.rcWork.top,
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                        );
                    }
                } else {
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            let _ = sync_studio_geometry(hwnd, ctx);
                        }
                    }
                });
                LRESULT(0)
            }

            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }

            WM_APP_AUDIO_WAKE => LRESULT(0),

            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), SIZEMOVE_TIMER_ID);
                audio_viz::set_synthetic_mode_active(false);
                audio_viz::set_viz_sub_mode(VizSubMode::Off);
                PostQuitMessage(0);
                LRESULT(0)
            }

            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn run_interactive_studio() -> Result<(), String> {
        unsafe {
            let hinstance = GetModuleHandleW(None).unwrap_or_default();
            let class_name = w!("AMLightVizStudioWindowClass");
            let icon = LoadIconW(Some(hinstance.into()), PCWSTR(1 as *const u16))
                .ok()
                .filter(|h| !h.is_invalid())
                .or_else(|| LoadIconW(None, IDI_APPLICATION).ok().filter(|h| !h.is_invalid()))
                .unwrap_or_default();
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(studio_wnd_proc),
                hInstance: hinstance.into(),
                hIcon: icon,
                hIconSm: icon,
                hCursor: cursor,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let screen_w = GetSystemMetrics(SM_CXSCREEN).max(800);
            let screen_h = GetSystemMetrics(SM_CYSCREEN).max(600);
            let sys_dpi = GetDpiForSystem();
            let sys_scale = if sys_dpi > 0 {
                (sys_dpi as f32 / 96.0).max(1.0)
            } else {
                1.0
            };
            let init_w = ((DEFAULT_WIN_W_DIP * sys_scale).round() as i32).min(screen_w - 24);
            let init_h = ((DEFAULT_WIN_H_DIP * sys_scale).round() as i32).min(screen_h - 40);
            let pos_x = ((screen_w - init_w) / 2).max(12);
            let pos_y = ((screen_h - init_h) / 2).max(12);

            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                class_name,
                w!("AM Light Visualizer Studio"),
                WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE,
                pos_x,
                pos_y,
                init_w,
                init_h,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

            let dark_on: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_on as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let corner_pref = DWMWCP_DONOTROUND.0 as u32;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_pref as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let border_none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border_none as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );

            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w_px = (rc.right - rc.left).max(64) as u32;
            let h_px = (rc.bottom - rc.top).max(64) as u32;
            let scale = dpi_scale_for_hwnd(hwnd);

            let renderer = D2DRenderer::new(hwnd, w_px, h_px, scale)
                .map_err(|e| format!("D2DRenderer::new failed: {e}"))?;

            if !renderer.premultiplied_swapchain {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongPtrW(
                    hwnd,
                    GWL_EXSTYLE,
                    ex & !(WS_EX_NOREDIRECTIONBITMAP.0 as isize),
                );
            }
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );

            audio_viz::register_wake_hwnd(hwnd.0 as usize);
            audio_viz::set_synthetic_mode_active(false);
            audio_viz::set_viz_sub_mode(VizSubMode::FullVisualizer);

            let app = StudioApp::new(AudioSourceMode::LiveWasapi);
            STUDIO_CTX.with(|cell| {
                *cell.borrow_mut() = Some(StudioWindowContext {
                    renderer,
                    app,
                    in_sizemove: false,
                    last_render: Instant::now(),
                });
            });

            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = InvalidateRect(Some(hwnd), None, false);

            let hr_timer: Option<HANDLE> = CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok();

            let mut last_frame = Instant::now();
            let mut msg = MSG::default();
            let mut running = true;

            while running {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        running = false;
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if !running {
                    break;
                }

                if IsIconic(hwnd).as_bool() {
                    std::thread::sleep(Duration::from_millis(24));
                    continue;
                }

                let frame_start = Instant::now();
                let dt = last_frame.elapsed().as_secs_f32().clamp(0.001, 0.05);
                last_frame = frame_start;

                STUDIO_CTX.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(ctx) = b.as_mut() {
                            let _ = sync_studio_geometry(hwnd, ctx);
                            ctx.app.step_audio_and_viz(dt, None);
                            let maxed = IsZoomed(hwnd).as_bool();
                            ctx.app.render_frame(&mut ctx.renderer, dt, 16.0, maxed, 1);
                            ctx.last_render = frame_start;
                        }
                    }
                });

                // Guard occluded / DWM-unthrottled Present(1, 0) returns
                let elapsed_ns = frame_start.elapsed().as_nanos() as u64;
                const MIN_FRAME_NS: u64 = 16_000_000;
                if elapsed_ns + 1_500_000 < MIN_FRAME_NS {
                    let wait_ns = MIN_FRAME_NS - elapsed_ns;
                    if let Some(th) = hr_timer {
                        let due_100ns = -((wait_ns / 100) as i64);
                        if SetWaitableTimer(th, &due_100ns, 0, None, None, false).is_ok() {
                            let _ = WaitForSingleObject(th, 40);
                        }
                    } else {
                        std::thread::sleep(Duration::from_nanos(wait_ns));
                    }
                }
            }

            STUDIO_CTX.with(|cell| {
                *cell.borrow_mut() = None;
            });
            Ok(())
        }
    }

    // ------------------------------------------------------------------------
    // Offscreen Visual QA Capture & Numeric Parity Verification
    // ------------------------------------------------------------------------

    unsafe extern "system" fn offscreen_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn create_offscreen_hwnd(width: i32, height: i32) -> Result<HWND, String> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = w!("AMLightVizStudioOffscreenClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(offscreen_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                Default::default(),
                cls,
                w!("AM Light Visualizer Offscreen Host"),
                WS_POPUP,
                -32000,
                -32000,
                width,
                height,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("offscreen CreateWindowExW failed: {e}"))
        }
    }

    fn make_alac_specs(sr_hz: u32, hires: bool, bitrate_kbps: u32) -> StreamAudioSpecs {
        StreamAudioSpecs {
            codec: "ALAC".to_string(),
            codec_label: "ALAC".to_string(),
            tier_label: if hires {
                "高解析度无损".to_string()
            } else {
                "无损".to_string()
            },
            sample_rate_hz: sr_hz,
            bit_depth: Some(24),
            channels: "2ch".to_string(),
            bitrate_kbps,
            peak_bitrate_kbps: bitrate_kbps + 320,
            uncompressed_pcm_kbps: Some((sr_hz * 24 * 2) / 1000),
            compression_ratio_pct: Some(58.0),
            atmos_fallback_reason: None,
            hires_catalog_trait: hires,
            available_variants: Vec::new(),
        }
    }

    fn step_and_render_capture(
        app: &mut StudioApp,
        renderer: &mut D2DRenderer,
        frames: usize,
        dt: f32,
        amp_override: Option<f32>,
        out_path: &Path,
        render_every_frame: bool,
    ) -> Result<(), String> {
        for i in 0..frames {
            app.step_audio_and_viz(dt, amp_override);
            if render_every_frame || i + 1 == frames {
                app.render_frame(renderer, dt, 0.0, false, 0);
            }
        }
        renderer.save_backbuffer_to_png(out_path)?;
        let meta = std::fs::metadata(out_path)
            .map_err(|e| format!("failed to stat {}: {e}", out_path.display()))?;
        if meta.len() < 1024 {
            return Err(format!(
                "captured PNG {} unexpectedly tiny ({} bytes)",
                out_path.display(),
                meta.len()
            ));
        }
        Ok(())
    }

    struct ParityMetrics {
        spec32_mean: f32,
        spec64_mean: f32,
        wave_rms: f32,
        soundstage_lit_px: usize,
        agc_gain: f32,
        rms_db: f32,
    }

    fn measure_live_pipeline_parity(
        sr: SimSampleRate,
        vol: SimVolume,
        amp_override: Option<f32>,
    ) -> ParityMetrics {
        let mut app = StudioApp::new(AudioSourceMode::SynthMusic);
        app.viz.style = VizStyle::AudioInspector;
        app.sim_sr = sr;
        app.sim_volume = vol;
        app.synth.reset();
        app.synth_reset_pending = true;
        audio_viz::set_synthetic_mode_active(true);

        // Settle 48 frames (0.80s) through the real canonical AGC + FFT + Soundstage pipeline
        let dt = 1.0 / 60.0;
        for _ in 0..48 {
            app.step_audio_and_viz(dt, amp_override);
        }

        let spec32_mean = app.snap.spectrum_32.iter().sum::<f32>() / 32.0;
        let spec64_mean = app.snap.spectrum_64.iter().sum::<f32>() / 64.0;
        let wave_rms = if app.snap.wave_l.is_empty() {
            0.0
        } else {
            (app.snap.wave_l.iter().map(|&v| v * v).sum::<f32>() / (app.snap.wave_l.len() as f32))
                .sqrt()
        };
        let (lit_px, _, _) = app.viz.soundstage_stats();

        ParityMetrics {
            spec32_mean,
            spec64_mean,
            wave_rms,
            soundstage_lit_px: lit_px,
            agc_gain: app.snap.agc_gain,
            rms_db: app.snap.rms_db,
        }
    }

    fn print_numeric_parity_report() {
        let m_100 = measure_live_pipeline_parity(SimSampleRate::Hz48000, SimVolume::Pct100, None);
        let m_5 = measure_live_pipeline_parity(SimSampleRate::Hz48000, SimVolume::Pct5, Some(0.025));
        let m_192 = measure_live_pipeline_parity(SimSampleRate::Hz192000, SimVolume::Pct100, None);

        let pct_diff = |a: f32, b: f32| -> f32 {
            let denom = a.abs().max(b.abs()).max(1e-5);
            ((a - b).abs() / denom) * 100.0
        };

        println!(
            "PARITY_VOL_100_VS_5: 100pct(spec32={:.3}, spec64={:.3}, wave_rms={:.3}, lit_px={}, agc={:.2}x, rms={:.1}dB) | 5pct(spec32={:.3}, spec64={:.3}, wave_rms={:.3}, lit_px={}, agc={:.2}x, rms={:.1}dB) | delta(spec32={:.1}%, spec64={:.1}%, wave_rms={:.1}%)",
            m_100.spec32_mean,
            m_100.spec64_mean,
            m_100.wave_rms,
            m_100.soundstage_lit_px,
            m_100.agc_gain,
            m_100.rms_db,
            m_5.spec32_mean,
            m_5.spec64_mean,
            m_5.wave_rms,
            m_5.soundstage_lit_px,
            m_5.agc_gain,
            m_5.rms_db,
            pct_diff(m_100.spec32_mean, m_5.spec32_mean),
            pct_diff(m_100.spec64_mean, m_5.spec64_mean),
            pct_diff(m_100.wave_rms, m_5.wave_rms),
        );
        println!(
            "PARITY_SR_48K_VS_192K: 48k(spec32={:.3}, spec64={:.3}, wave_rms={:.3}, lit_px={}, agc={:.2}x) | 192k(spec32={:.3}, spec64={:.3}, wave_rms={:.3}, lit_px={}, agc={:.2}x) | delta(spec32={:.1}%, spec64={:.1}%, wave_rms={:.1}%)",
            m_100.spec32_mean,
            m_100.spec64_mean,
            m_100.wave_rms,
            m_100.soundstage_lit_px,
            m_100.agc_gain,
            m_192.spec32_mean,
            m_192.spec64_mean,
            m_192.wave_rms,
            m_192.soundstage_lit_px,
            m_192.agc_gain,
            pct_diff(m_100.spec32_mean, m_192.spec32_mean),
            pct_diff(m_100.spec64_mean, m_192.spec64_mean),
            pct_diff(m_100.wave_rms, m_192.wave_rms),
        );
    }

    fn run_capture_all(out_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(out_dir)
            .map_err(|e| format!("create_dir_all({}): {e}", out_dir.display()))?;

        let width = DEFAULT_WIN_W_DIP as u32;
        let height = DEFAULT_WIN_H_DIP as u32;
        let hwnd = create_offscreen_hwnd(width as i32, height as i32)?;
        let mut renderer = D2DRenderer::new(hwnd, width, height, 1.0)
            .map_err(|e| format!("offscreen D2DRenderer::new failed: {e}"))?;

        audio_viz::set_synthetic_mode_active(true);
        audio_viz::set_inspector_paused(false);
        audio_viz::set_auto_reset_silence(false);

        let dt = 1.0 / 60.0;
        let mut app = StudioApp::new(AudioSourceMode::SynthMusic);
        app.fps_ema = 60.0;
        app.force_hud_alpha = Some(1.0);

        // 01. AudioInspector 4-tab top bar (1280x800, Hi-Res 96 kHz 100% vol)
        app.viz.style = VizStyle::AudioInspector;
        app.viz.soundstage_multicolor = false;
        app.source = AudioSourceMode::SynthMusic;
        app.sim_sr = SimSampleRate::Hz96000;
        app.sim_volume = SimVolume::Pct100;
        app.synth.reset();
        app.synth_reset_pending = true;
        app.custom_expected_specs = Some(make_alac_specs(96_000, true, 2890));
        app.viz.apply_local_action(&VizHitAction::InspectorReset);
        renderer.waterfall_bmp = None;
        step_and_render_capture(
            &mut app,
            &mut renderer,
            120,
            dt,
            Some(0.75),
            &out_dir.join("01_audio_inspector_4tabs.png"),
            true,
        )?;
        let scene01_tabs = app
            .viz
            .hit_zones
            .iter()
            .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
            .count();
        if scene01_tabs != 4 {
            return Err(format!(
                "Scene 01 expected 4 style tabs, got {scene01_tabs}"
            ));
        }
        println!(
            "SCENE_01_INSPECTOR_4TABS: tabs={} tier={} cutoff={:.1}kHz adaptive_max={:.0}kHz agc={:.2}x",
            scene01_tabs,
            app.snap.tier_code,
            app.snap.cutoff_hz / 1000.0,
            app.viz.adaptive_display_max_hz() / 1000.0,
            app.snap.agc_gain
        );

        // Switch to rhythmic pulsed 48 kHz SynthMusic @ 100% volume for AudioLink CurvedStage & ReactorCore
        app.viz.style = VizStyle::AudioLink;
        app.force_hud_alpha = Some(1.0);
        app.source = AudioSourceMode::SynthMusic;
        app.sim_sr = SimSampleRate::Hz48000;
        app.sim_volume = SimVolume::Pct100;
        app.custom_expected_specs = None;
        app.synth.reset();
        app.synth.pan = PanOverride::Stereo;
        app.synth_reset_pending = true;

        // 02. AudioLink CurvedStage Mode 0 (ColorChordWave) + visible HUD
        app.viz.set_audiolink_demo(AudioLinkDemo::CurvedStage);
        app.viz.set_curved_stage_bg(CurvedStageBg::ColorChordWave);
        for _ in 0..132 {
            app.step_audio_and_viz(dt, None);
        }
        // Land on an active AudioLink pulse peak for crisp LED wall + spotlight contrast
        for _ in 0..36 {
            app.step_audio_and_viz(dt, None);
            let b = app.viz.audiolink_bus().current_bands();
            if b[0] >= 0.45 && (b[1] + b[2]) >= 0.65 {
                break;
            }
        }
        step_and_render_capture(
            &mut app,
            &mut renderer,
            1,
            dt,
            None,
            &out_dir.join("02_audiolink_curved_stage_bg0.png"),
            false,
        )?;
        println!(
            "SCENE_02_CURVED_STAGE_BG0: demo={} bg={} bands={:?}",
            app.viz.audiolink_demo().label(),
            app.viz.curved_stage_bg().label(),
            app.viz.audiolink_bus().current_bands()
        );

        // 03. AudioLink CurvedStage Mode 1 (SpectrumGrid) + visible HUD
        app.viz.set_curved_stage_bg(CurvedStageBg::SpectrumGrid);
        for _ in 0..24 {
            app.step_audio_and_viz(dt, None);
        }
        for _ in 0..36 {
            app.step_audio_and_viz(dt, None);
            let b = app.viz.audiolink_bus().current_bands();
            if b[0] >= 0.45 && (b[1] + b[2]) >= 0.60 {
                break;
            }
        }
        step_and_render_capture(
            &mut app,
            &mut renderer,
            1,
            dt,
            None,
            &out_dir.join("03_audiolink_curved_stage_bg1.png"),
            false,
        )?;
        println!(
            "SCENE_03_CURVED_STAGE_BG1: demo={} bg={} bands={:?}",
            app.viz.audiolink_demo().label(),
            app.viz.curved_stage_bg().label(),
            app.viz.audiolink_bus().current_bands()
        );

        // 04. AudioLink CurvedStage Mode 2 (PulseMatrix) + visible HUD
        app.viz.set_curved_stage_bg(CurvedStageBg::PulseMatrix);
        for _ in 0..24 {
            app.step_audio_and_viz(dt, None);
        }
        for _ in 0..36 {
            app.step_audio_and_viz(dt, None);
            let b = app.viz.audiolink_bus().current_bands();
            if b[0] >= 0.45 && (b[1] + b[2]) >= 0.60 {
                break;
            }
        }
        step_and_render_capture(
            &mut app,
            &mut renderer,
            1,
            dt,
            None,
            &out_dir.join("04_audiolink_curved_stage_bg2.png"),
            false,
        )?;
        println!(
            "SCENE_04_CURVED_STAGE_BG2: demo={} bg={} bands={:?}",
            app.viz.audiolink_demo().label(),
            app.viz.curved_stage_bg().label(),
            app.viz.audiolink_bus().current_bands()
        );

        // 05. AudioLink CurvedStage Mode 3 (ContourNebula) + visible HUD
        app.viz.set_curved_stage_bg(CurvedStageBg::ContourNebula);
        for _ in 0..24 {
            app.step_audio_and_viz(dt, None);
        }
        for _ in 0..36 {
            app.step_audio_and_viz(dt, None);
            let b = app.viz.audiolink_bus().current_bands();
            if b[0] >= 0.45 && (b[1] + b[2]) >= 0.60 {
                break;
            }
        }
        step_and_render_capture(
            &mut app,
            &mut renderer,
            1,
            dt,
            None,
            &out_dir.join("05_audiolink_curved_stage_bg3.png"),
            false,
        )?;
        println!(
            "SCENE_05_CURVED_STAGE_BG3: demo={} bg={} bands={:?}",
            app.viz.audiolink_demo().label(),
            app.viz.curved_stage_bg().label(),
            app.viz.audiolink_bus().current_bands()
        );

        // 06. AudioLink ReactorCore + visible HUD
        app.viz.set_audiolink_demo(AudioLinkDemo::ReactorCore);
        step_and_render_capture(
            &mut app,
            &mut renderer,
            64,
            dt,
            None,
            &out_dir.join("06_audiolink_reactor_core.png"),
            false,
        )?;
        println!(
            "SCENE_06_AUDIOLINK_REACTOR: demo={} active_pillars={}",
            app.viz.audiolink_demo().label(),
            app.viz.matrix_render_active_count()
        );

        // 07 & 08. OsuCircle with osu_tri_audiolink = true vs false during active 4-band AudioLink pulses
        audio_viz::set_kiai_detector_mode(audio_viz::KiaiDetectorMode::Neural);
        app.viz.style = VizStyle::OsuCircle;
        app.viz.set_osu_tri_audiolink(true);
        app.force_hud_alpha = Some(1.0);
        app.source = AudioSourceMode::SynthMusic;
        app.sim_sr = SimSampleRate::Hz48000;
        app.sim_volume = SimVolume::Pct100;
        app.synth.reset();
        app.synth.pan = PanOverride::Stereo;
        app.synth_reset_pending = true;
        for _ in 0..120 {
            app.step_audio_and_viz(dt, None);
        }
        for _ in 0..48 {
            app.step_audio_and_viz(dt, None);
            let b = app.viz.audiolink_bus().current_bands();
            let active_bands = b.iter().filter(|&&v| v >= 0.35).count();
            if active_bands >= 3 && (b[0] + b[1] + b[2] + b[3]) >= 1.55 {
                break;
            }
        }
        let tri_on_bands = app.viz.audiolink_bus().current_bands();
        app.render_frame(&mut renderer, dt, 0.0, false, 0);
        renderer.save_backbuffer_to_png(&out_dir.join("07_osu_tri_audiolink_on.png"))?;
        println!(
            "SCENE_07_OSU_TRI_ON: tri_al={} bands={:?}",
            app.viz.osu_tri_audiolink(),
            tri_on_bands
        );

        app.viz.set_osu_tri_audiolink(false);
        app.render_frame(&mut renderer, dt, 0.0, false, 0);
        renderer.save_backbuffer_to_png(&out_dir.join("08_osu_tri_audiolink_off.png"))?;
        println!(
            "SCENE_08_OSU_TRI_OFF: tri_al={} bands={:?}",
            app.viz.osu_tri_audiolink(),
            app.viz.audiolink_bus().current_bands()
        );

        // 09. OsuCircle — REAL Verse -> Chorus entry + simultaneous 3-band AudioLink drop surge (~0.35s into burst)
        audio_viz::set_kiai_detector_mode(audio_viz::KiaiDetectorMode::Heuristic);
        app.viz.style = VizStyle::OsuCircle;
        app.viz.set_osu_tri_audiolink(true);
        app.force_hud_alpha = Some(1.0);
        app.viz.apply_local_action(&VizHitAction::InspectorReset);
        app.source = AudioSourceMode::SynthChorus;
        app.sim_sr = SimSampleRate::Hz48000;
        app.sim_volume = SimVolume::Pct100;
        app.synth.reset();
        app.synth.chorus_override = ChorusPhaseOverride::ForceVerse;
        app.synth_reset_pending = true;
        for _ in 0..270 {
            app.step_audio_and_viz(dt, Some(1.0));
        }
        let verse_chorus_active = app.snap.chorus_active;
        let bursts_before = app.viz.osu_stage_burst_count();

        // Transition into Chorus; wait for REAL Chorus entry + 3-band AudioLink drop surge to trigger burst
        app.synth.chorus_override = ChorusPhaseOverride::ForceChorus;
        let mut chorus_entered_frame: Option<usize> = None;
        let mut burst_fired_frame: Option<usize> = None;
        let mut peak_bands_in_chorus = [0.0f32; 4];
        for f in 0..360 {
            app.step_audio_and_viz(dt, Some(1.0));
            let b = app.viz.audiolink_bus().current_bands();
            for k in 0..4 {
                peak_bands_in_chorus[k] = peak_bands_in_chorus[k].max(b[k]);
            }
            if app.snap.chorus_active && chorus_entered_frame.is_none() {
                chorus_entered_frame = Some(f);
            }
            if app.viz.osu_stage_burst_count() > bursts_before {
                burst_fired_frame = Some(f);
                break;
            }
        }
        // Advance ~0.35s (21 frames at 60 fps) so corner fountain jets soar prominently across the stage
        for _ in 0..21 {
            app.step_audio_and_viz(dt, Some(1.0));
        }
        app.render_frame(&mut renderer, dt, 0.0, false, 0);
        let burst_count = app.viz.osu_stage_burst_count();
        let active_burst_particles = app.viz.osu_active_stage_burst_particles();
        println!(
            "SCENE_09_OSU_BURST: verse_active={} chorus_frame={:?} burst_frame={:?} burst_count={} active_particles={} kiai_blend={:.3} peak_bands={:?}",
            verse_chorus_active,
            chorus_entered_frame,
            burst_fired_frame,
            burst_count,
            active_burst_particles,
            app.viz.osu_kiai_blend(),
            peak_bands_in_chorus
        );
        if burst_count < 1 || active_burst_particles < 40 {
            return Err(format!(
                "Scene 09 expected genuine stage burst (burst_count >= 1, active_particles >= 40), got burst_count={burst_count}, active_particles={active_burst_particles}, chorus_frame={chorus_entered_frame:?}, peak_bands={peak_bands_in_chorus:?}"
            ));
        }
        renderer.save_backbuffer_to_png(&out_dir.join("09_osu_chorus_entry_burst.png"))?;
        audio_viz::set_kiai_detector_mode(audio_viz::KiaiDetectorMode::Neural);

        let mut d2d_errors = renderer.total_d2d_end_draw_errors();
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }

        // 10. Narrow 860x640 — 4-tab single-row top bar + 13-mode 7+6 AudioLink bar + CurvedStage top-right pill
        let narrow_w = 860u32;
        let narrow_h = 640u32;
        let hwnd_narrow = create_offscreen_hwnd(narrow_w as i32, narrow_h as i32)?;
        let mut renderer_narrow = D2DRenderer::new(hwnd_narrow, narrow_w, narrow_h, 1.0)
            .map_err(|e| format!("narrow offscreen D2DRenderer::new failed: {e}"))?;
        app.viz.style = VizStyle::AudioLink;
        app.viz.set_audiolink_demo(AudioLinkDemo::CurvedStage);
        app.viz.set_curved_stage_bg(CurvedStageBg::ColorChordWave);
        app.source = AudioSourceMode::SynthMusic;
        app.sim_sr = SimSampleRate::Hz48000;
        app.sim_volume = SimVolume::Pct100;
        app.synth.reset();
        app.synth.pan = PanOverride::Stereo;
        app.synth_reset_pending = true;
        app.force_hud_alpha = Some(1.0);
        step_and_render_capture(
            &mut app,
            &mut renderer_narrow,
            48,
            dt,
            None,
            &out_dir.join("10_narrow_13modes_860x640.png"),
            false,
        )?;
        let narrow_style_pills = app
            .viz
            .hit_zones
            .iter()
            .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
            .count();
        let narrow_demo_pills = app
            .viz
            .hit_zones
            .iter()
            .filter(|hz| matches!(hz.action, VizHitAction::SelectAudioLinkDemo(_)))
            .count();
        if narrow_style_pills != 4 || narrow_demo_pills != 13 {
            return Err(format!(
                "Scene 10 narrow AudioLink expected 4 style pills and 13 demo pills, got {narrow_style_pills} and {narrow_demo_pills}"
            ));
        }
        println!(
            "SCENE_10_NARROW_13MODES: style_pills={} demo_pills={}",
            narrow_style_pills, narrow_demo_pills
        );

        // 11. Narrow 860x640 — OsuCircle with 4-tab top bar + all top-right Osu HUD pills (clean state)
        audio_viz::set_kiai_detector_mode(audio_viz::KiaiDetectorMode::Neural);
        app.viz.style = VizStyle::OsuCircle;
        app.viz.set_osu_tri_audiolink(true);
        app.viz.apply_local_action(&VizHitAction::InspectorReset);
        app.synth_reset_pending = true;
        app.force_hud_alpha = Some(1.0);
        step_and_render_capture(
            &mut app,
            &mut renderer_narrow,
            48,
            dt,
            None,
            &out_dir.join("11_osu_narrow_860x640.png"),
            false,
        )?;
        let osu_narrow_style_pills = app
            .viz
            .hit_zones
            .iter()
            .filter(|hz| matches!(hz.action, VizHitAction::SelectStyle(_)))
            .count();
        let osu_hud_pills = app
            .viz
            .hit_zones
            .iter()
            .filter(|hz| {
                matches!(
                    hz.action,
                    VizHitAction::ToggleKiaiDetectorMode
                        | VizHitAction::ToggleKiaiSensitivity
                        | VizHitAction::ToggleOsuTriAudioLink
                )
            })
            .count();
        if osu_narrow_style_pills != 4 || osu_hud_pills != 3 {
            return Err(format!(
                "Scene 11 narrow OsuCircle expected 4 style pills and 3 Osu HUD pills, got {osu_narrow_style_pills} and {osu_hud_pills}"
            ));
        }
        println!(
            "SCENE_11_OSU_NARROW: style_pills={} osu_hud_pills={}",
            osu_narrow_style_pills, osu_hud_pills
        );

        d2d_errors += renderer_narrow.total_d2d_end_draw_errors();
        drop(renderer_narrow);
        unsafe {
            let _ = DestroyWindow(hwnd_narrow);
        }

        // Run & print live-pipeline numeric parity across 100% vs 5% volume and 48 kHz vs 192 kHz
        print_numeric_parity_report();
        audio_viz::set_kiai_detector_mode(audio_viz::KiaiDetectorMode::Neural);
        audio_viz::set_synthetic_mode_active(false);

        if d2d_errors != 0 {
            return Err(format!("non-zero D2D EndDraw errors: {d2d_errors}"));
        }
        println!("CAPTURE_ALL_OK count=11 d2d_errors={d2d_errors}");
        Ok(())
    }

    fn run_capture_compare(out_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(out_dir)
            .map_err(|e| format!("create_dir_all({}): {e}", out_dir.display()))?;

        let width = DEFAULT_WIN_W_DIP as u32;
        let height = DEFAULT_WIN_H_DIP as u32;
        let hwnd = create_offscreen_hwnd(width as i32, height as i32)?;
        let mut renderer = D2DRenderer::new(hwnd, width, height, 1.0)
            .map_err(|e| format!("offscreen D2DRenderer::new failed: {e}"))?;

        audio_viz::set_synthetic_mode_active(true);
        audio_viz::set_inspector_paused(false);
        audio_viz::set_auto_reset_silence(false);

        let dt = 1.0 / 60.0;
        let cases: [(&str, SimSampleRate, SimVolume, Option<f32>); 4] = [
            ("compare_vol_100pct.png", SimSampleRate::Hz48000, SimVolume::Pct100, None),
            ("compare_vol_5pct.png", SimSampleRate::Hz48000, SimVolume::Pct5, Some(0.025)),
            ("compare_sr_48k.png", SimSampleRate::Hz48000, SimVolume::Pct100, None),
            ("compare_sr_192k.png", SimSampleRate::Hz192000, SimVolume::Pct100, None),
        ];

        let mut app = StudioApp::new(AudioSourceMode::SynthMusic);
        for (fname, sr, vol, amp_ov) in cases {
            app.viz.style = VizStyle::AudioInspector;
            app.source = AudioSourceMode::SynthMusic;
            app.sim_sr = sr;
            app.sim_volume = vol;
            app.synth.reset();
            app.synth_reset_pending = true;
            app.viz.apply_local_action(&VizHitAction::InspectorReset);
            renderer.waterfall_bmp = None;
            step_and_render_capture(
                &mut app,
                &mut renderer,
                48,
                dt,
                amp_ov,
                &out_dir.join(fname),
                true,
            )?;
        }

        let d2d_errors = renderer.total_d2d_end_draw_errors();
        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }

        print_numeric_parity_report();
        audio_viz::set_synthetic_mode_active(false);

        if d2d_errors != 0 {
            return Err(format!("non-zero D2D EndDraw errors: {d2d_errors}"));
        }
        println!("CAPTURE_COMPARE_OK count=4 d2d_errors={d2d_errors}");
        Ok(())
    }

    pub fn entry() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        let res = match parse_cli_args() {
            Ok(CliMode::Interactive) => run_interactive_studio(),
            Ok(CliMode::CaptureAll(dir)) => run_capture_all(&dir),
            Ok(CliMode::CaptureCompare(dir)) => run_capture_compare(&dir),
            Err(e) => Err(e),
        };

        unsafe {
            CoUninitialize();
        }

        if let Err(err) = res {
            eprintln!("AM-Light-Viz error: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "windows")]
fn main() {
    studio::entry();
}
