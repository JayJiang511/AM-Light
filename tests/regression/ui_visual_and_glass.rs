#![allow(unused_imports)]
use crate::common::{read_module_sources_concat, strip_inline_test_module, walk_rs_files_recursive};
use am_light_lib::am_agent::{format_audio_traits_badge, parse_track_from_am_json};
use am_light_lib::am_api::{convert_to_musics_uri, extract_best_dev_token, normalize_user_token};
use am_light_lib::app_ui::{AppSettings, AppUi, FpsCap};
use am_light_lib::audio_viz::{build_blackman_harris_window, compute_fft_dbfs, compute_spectrum_32, estimate_cutoff_from_bins, parse_enhanced_hls_variants, parse_enhanced_hls_variants_with_endpoint, ForensicAccumulator};
use am_light_lib::binaural_dsp::{BinauralConfig, BinauralEngine};
use am_light_lib::bplist::{decode_bplist_hex, empty_dict_hex, encode_bplist_hex, PlistValue};
use am_light_lib::downloads::{decode_file_url_to_path, parse_movpkg_boot_xml};
use am_light_lib::lyrics::{parse_lrc_lyrics, parse_timestamp_str, parse_ttml_lyrics, parse_yrc_lyrics, LyricsAnimator, Spring1D};
use am_light_lib::theme::Theme;
use am_light_lib::visualizers::VizStyle;
use base64::{engine::general_purpose, Engine as _};
use serde_json::json;
use std::f32::consts::PI;

#[test]
#[ignore]
fn generate_readme_screenshots() {
    use am_light_lib::am_api;
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::audio_viz::{
        self, AudioOutputDevice, ForensicAccumulator, StreamAudioSpecs,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::drm_fix::DrmDiagReport;
    use am_light_lib::i18n::{set_active_language, AppLanguage};
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::visualizers::VizStyle;
    use std::path::PathBuf;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn shot_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("screenshots");
    std::fs::create_dir_all(&out_dir).expect("create docs/screenshots");

    // Create an invisible offscreen Win32 HWND sized for crisp 1280x760 @ 1.5x (1920x1140)
    let w_px: u32 = 1920;
    let h_px: u32 = 1140;
    let dpi_scale: f32 = 1.5;

    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightScreenshotHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(shot_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Capture").as_ptr()),
            WS_POPUP,
            0,
            0,
            w_px as i32,
            h_px as i32,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut renderer = D2DRenderer::new(hwnd, w_px, h_px, dpi_scale).expect("D2DRenderer::new");
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");

    // Fetch real public Apple Music editorial shelves (zero user token, 100% public catalog!)
    set_active_language(AppLanguage::ZhCn);
    let shelves = rt
        .block_on(am_api::fetch_home_editorial_shelves("cn", None))
        .unwrap_or_default();
    assert!(!shelves.is_empty(), "public Apple Music shelves must load");

    // Fetch & decode artwork for top visible cards so Home is richly populated with real covers
    let mut art_urls: Vec<(String, bool)> = Vec::new();
    for (si, shelf) in shelves.iter().take(4).enumerate() {
        for item in shelf.items.iter().take(8) {
            if !item.artwork_url.is_empty() {
                art_urls.push((item.artwork_url.clone(), si == 0));
            }
        }
    }
    let fetched_arts: Vec<(String, bool, Vec<u8>)> = rt.block_on(async {
        let mut futs = Vec::new();
        for (u, hero) in art_urls {
            futs.push(async move {
                let bytes = am_api::fetch_artwork_bytes(&u, hero).await.ok()?;
                Some((u, hero, bytes))
            });
        }
        let mut out = Vec::new();
        for f in futs {
            if let Some(v) = f.await {
                out.push(v);
            }
        }
        out
    });
    for (u, hero, bytes) in &fetched_arts {
        let _ = renderer.insert_artwork_bytes(u.clone(), bytes, *hero);
    }

    // Pick a richly illustrated public track from the live shelves for MiniPlayer & Lyrics
    let hero_item = shelves
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|it| {
            !it.artwork_url.is_empty()
                && (renderer.has_artwork(&it.artwork_url, false)
                    || renderer.has_artwork(&it.artwork_url, true))
        })
        .cloned();
    let hero_art_url = hero_item
        .as_ref()
        .map(|it| it.artwork_url.clone())
        .filter(|s| !s.is_empty());
    if let Some(ref u) = hero_art_url {
        if let Some((_, _, bytes)) = fetched_arts.iter().find(|(k, _, _)| k == u) {
            let _ = renderer.insert_artwork_bytes(u.clone(), bytes, true);
        }
    }

    // Build clean privacy-free AppUi (zero personal Apple ID / cookies / tokens / device names)
    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    ui.settings.storefront = "cn".to_string();
    ui.settings.user_token.clear();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.liquid_glass_enabled = false;
    ui.settings.window_corner_radius = 14.0;
    ui.settings.lyrics_immersive_mode = false;
    ui.settings.lyrics_auto_emphasis = true;
    ui.settings.lyrics_frontier_wave = true;
    ui.settings.lyrics_end_hold_glow = true;
    ui.official_account = Default::default();
    ui.drm_diag = DrmDiagReport {
        checked: true,
        healthy: true,
        adi_dir_exists: true,
        adi_file_count: 1,
        unwritable_files: Vec::new(),
        sc_info_unwritable: false,
        hklm_redirections: Vec::new(),
        summary: "DRM 授权状态正常（1 个 ADI 身份文件均可正常读写）".to_string(),
        detail: "若原版 Apple Music 仍遇到点歌秒切、0:00 无声，可点击「一键修复」重置设备身份（自动备份）"
            .to_string(),
    };
    ui.devices = vec![AudioOutputDevice {
        id: "studio-dac".to_string(),
        name: "Studio DAC USB Audio".to_string(),
        is_default: true,
        sample_rate: 96_000,
        bit_depth: 24,
        channels: 2,
        format_tag: "PCM".to_string(),
        spatial_audio_active: false,
    }];
    ui.current_monitor_hz = 144;
    ui.home_shelves = shelves;

    let demo_specs = StreamAudioSpecs {
        codec: "alac".to_string(),
        codec_label: "ALAC".to_string(),
        tier_label: "高解析度无损".to_string(),
        sample_rate_hz: 96_000,
        bit_depth: Some(24),
        channels: "2ch".to_string(),
        bitrate_kbps: 3210,
        peak_bitrate_kbps: 3680,
        uncompressed_pcm_kbps: Some(4608),
        compression_ratio_pct: Some(69.7),
        atmos_fallback_reason: None,
        hires_catalog_trait: true,
        available_variants: Vec::new(),
    };

    let demo_track_title = hero_item
        .as_ref()
        .map(|x| x.title.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Midnight Resonance".to_string());
    let demo_track_artist = hero_item
        .as_ref()
        .map(|x| x.subtitle.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Apple Music".to_string());

    let base_smtc = SmtcState {
        active: true,
        app_id: "AMPLibraryAgent.exe".to_string(),
        title: demo_track_title.clone(),
        artist: demo_track_artist.clone(),
        album: "Spatial & Hi-Res Showcase".to_string(),
        status: "Playing".to_string(),
        position_sec: 74.0,
        duration_sec: 238.0,
        thumbnail_base64: None,
        artwork_url: hero_art_url.clone(),
        backend_mode: "agent".to_string(),
        audio_quality: Some("高解析度无损 · 24-bit / 96kHz".to_string()),
        volume: Some(0.72),
        agent_pid: None,
        adam_id: Some("1000001".to_string()),
        stream_specs: Some(demo_specs.clone()),
        sampled_at: Some(std::time::Instant::now()),
        timeline_updated_univ: 0,
        position_is_calibrated: true,
    };
    ui.on_playback_state_changed(base_smtc.clone());

    // ====================================================================
    // SHOT 1: Home Editorial Showcase (Simplified Chinese + Liquid Glass)
    // ====================================================================
    set_active_language(AppLanguage::ZhCn);
    ui.execute_action(UiAction::Navigate(PageRoute::Home));
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..24 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    renderer.pending_capture_path = Some(out_dir.join("home.png"));
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(out_dir.join("home.png").exists(), "home.png must be written");

    // ====================================================================
    // SHOT 2: Full-Screen LyricsBlossom Aurora + Glowing Synced Word Lyrics
    // ====================================================================
    // Pick a rich colorful cover (prefer shelf 0 item #1 or #0) so aurora mesh blooms vibrantly!
    let lyrics_art_url = ui
        .home_shelves
        .first()
        .and_then(|s| s.items.get(1).or_else(|| s.items.first()))
        .map(|it| it.artwork_url.clone())
        .filter(|u| !u.is_empty())
        .or_else(|| hero_art_url.clone());
    if let Some(ref u) = lyrics_art_url {
        if let Some((_, _, bytes)) = fetched_arts.iter().find(|(k, _, _)| k == u) {
            let _ = renderer.insert_artwork_bytes(u.clone(), bytes, true);
        }
    }
    let sample_ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#,
        r#"<head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">"#,
        r#"<text for="L1">霓虹折射在午夜微凉的雨幕里</text>"#,
        r#"<text for="L2">每一道声波都在玻璃上缓缓绽放</text>"#,
        r#"<text for="L3">听见星海在无损高频间轻声回响</text>"#,
        r#"<text for="L4">让光影与旋律在此刻停留成永恒</text>"#,
        r#"<text for="L5">穿越云端与城市沉默的霓虹灯火</text>"#,
        r#"<text for="L6">闭上双眼感受律动在指尖轻轻起伏</text>"#,
        r#"</translation></translations></iTunesMetadata></metadata></head><body><div>"#,
        r#"<p begin="00:08.000" end="00:13.200" itunes:key="L1"><span begin="00:08.000" end="00:08.900">Neon</span> <span begin="00:08.900" end="00:09.800">lights</span> <span begin="00:09.800" end="00:10.700">dissolve</span> <span begin="00:10.700" end="00:11.600">across</span> <span begin="00:11.600" end="00:13.200">midnight rain</span></p>"#,
        r#"<p begin="00:13.600" end="00:19.200" itunes:key="L2"><span begin="00:13.600" end="00:14.400">Every</span> <span begin="00:14.400" end="00:15.300">wave</span> <span begin="00:15.300" end="00:16.200">unfolds</span> <span begin="00:16.200" end="00:17.200">in</span> <span begin="00:17.200" end="00:19.200" itunes:emphasis="true">liquid glass</span></p>"#,
        r#"<p begin="00:19.600" end="00:26.200" itunes:key="L3"><span begin="00:19.600" end="00:20.400">Hear</span> <span begin="00:20.400" end="00:21.100">the</span> <span begin="00:21.100" end="00:22.400" itunes:emphasis="true">starlight</span> <span begin="00:22.400" end="00:23.800" itunes:emphasis="true">shimmering</span> <span begin="00:23.800" end="00:25.000">through</span> <span begin="00:25.000" end="00:26.200">the air</span></p>"#,
        r#"<p begin="00:26.600" end="00:32.400" itunes:key="L4"><span begin="00:26.600" end="00:27.500">Hold</span> <span begin="00:27.500" end="00:28.400">this</span> <span begin="00:28.400" end="00:29.800" itunes:emphasis="true">melody</span> <span begin="00:29.800" end="00:31.000">inside</span> <span begin="00:31.000" end="00:32.400">the glow</span></p>"#,
        r#"<p begin="00:32.800" end="00:38.500" itunes:key="L5"><span begin="00:32.800" end="00:34.100">Drifting</span> <span begin="00:34.100" end="00:35.500">softly</span> <span begin="00:35.500" end="00:36.900">past</span> <span begin="00:36.900" end="00:38.500">the quiet sky</span></p>"#,
        r#"<p begin="00:38.900" end="00:44.500" itunes:key="L6"><span begin="00:38.900" end="00:40.200">Close</span> <span begin="00:40.200" end="00:41.500">your</span> <span begin="00:41.500" end="00:43.000">eyes</span> <span begin="00:43.000" end="00:44.500">and float</span></p>"#,
        r#"</div></body></tt>"#,
    );
    let parsed_lyr = parse_ttml_lyrics(sample_ttml, "Apple Music TTML").expect("sample ttml");
    let mut lyr_smtc = base_smtc.clone();
    lyr_smtc.title = "Midnight Resonance".to_string();
    lyr_smtc.artist = "Aurora Synth Ensemble".to_string();
    lyr_smtc.album = "Liquid Glass Sessions (Hi-Res Master)".to_string();
    lyr_smtc.artwork_url = lyrics_art_url.clone();
    lyr_smtc.position_sec = 22.40;
    lyr_smtc.duration_sec = 238.0;
    ui.on_playback_state_changed(lyr_smtc);
    ui.current_lyrics_key = "demo:lyrics-showcase".to_string();
    ui.current_lyrics = Some(parsed_lyr);
    ui.lyrics_loading = false;
    ui.lyrics_view.show_translation = true;
    ui.lyrics_view.music_free_blur = false;
    ui.show_lyrics_overlay = true;
    for f in 0..60 {
        ui.smtc.position_sec = 22.35 + (f as f64) * 0.015;
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    renderer.pending_capture_path = Some(out_dir.join("lyrics.png"));
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(out_dir.join("lyrics.png").exists(), "lyrics.png must be written");

    // ====================================================================
    // SHOT 3: WASAPI Audio Visualizer (Audio Inspector + Spectrogram + Soundstage)
    // ====================================================================
    ui.show_lyrics_overlay = false;
    ui.execute_action(UiAction::Navigate(PageRoute::Visualizer));
    ui.viz_state.style = VizStyle::AudioInspector;
    ui.viz_state.soundstage_multicolor = true;
    let mut viz_smtc = base_smtc.clone();
    viz_smtc.title = "Midnight Resonance".to_string();
    viz_smtc.artist = "Aurora Synth Ensemble".to_string();
    viz_smtc.artwork_url = lyrics_art_url.clone();
    viz_smtc.position_sec = 92.4;
    ui.on_playback_state_changed(viz_smtc);
    // Keep the host WASAPI loopback thread parked so real host DAC sample-rate/silence never races our synthetic capture signal!
    audio_viz::set_viz_subscribed(false);

    // Synthesize 460 frames of genuine zero-mean broadband 96 kHz / 24-bit studio stereo audio
    // (smooth 1/f pink musical bed across 20 Hz..38 kHz + stereo chordal harmonics -> 0% MDCT holes,
    // full edge-to-edge waterfall spectrogram, lush 5-band stereo Soundstage fan, & lively oscilloscope!)
    let sr = 96_000u32;
    let mut accum = ForensicAccumulator::new(sr);
    let block_len = 1600usize;
    let mut phase_acc = 0.0f64;
    let pi2 = std::f64::consts::TAU;
    let mut pcm_block = vec![[0.0f32; 2]; block_len];
    let mut rng_l: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rng_r: u64 = 0xD1B5_4A32_D192_ED03;
    let mut pink_l = [0.0f32; 5];
    let mut pink_r = [0.0f32; 5];
    let mut lp_l = 0.0f32;
    let mut lp_r = 0.0f32;

    for frame_i in 0..460 {
        let fi = frame_i as f32;
        let phrase_env = 0.58 + 0.42 * (fi * 0.045).sin().abs();
        let beat_kick = (fi * 0.24).sin().max(0.0).powf(2.6);
        let air_swell = 0.55 + 0.45 * (fi * 0.065 + 0.8).cos().abs();
        let chord_idx = (frame_i / 90) % 4;
        let (f_root, f_third, f_fifth, f_lead) = match chord_idx {
            0 => (130.81, 329.63, 392.00, 1046.50), // Cmaj7
            1 => (110.00, 261.63, 329.63, 880.00),  // Am7
            2 => (87.31, 220.00, 261.63, 1318.51),  // Fmaj7
            _ => (98.00, 246.94, 293.66, 1174.66),  // G6
        };
        for s in 0..block_len {
            let t = phase_acc / (sr as f64);
            // True zero-mean white noise (-1.0 .. +1.0)
            rng_l = rng_l.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            rng_r = rng_r.wrapping_mul(6364136223846793005).wrapping_add(2876543210987654321);
            let wl = (((rng_l >> 32) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;
            let wr = (((rng_r >> 32) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;

            // Paul Kellet pink filter (zero-mean continuous musical spectral bed)
            pink_l[0] = 0.996 * pink_l[0] + wl * 0.028;
            pink_l[1] = 0.982 * pink_l[1] + wl * 0.035;
            pink_l[2] = 0.945 * pink_l[2] + wl * 0.052;
            pink_l[3] = 0.840 * pink_l[3] + wl * 0.092;
            pink_l[4] = 0.500 * pink_l[4] + wl * 0.135;
            let pl = pink_l[0] + pink_l[1] + pink_l[2] + pink_l[3] + pink_l[4] + wl * 0.075 * air_swell;

            pink_r[0] = 0.996 * pink_r[0] + wr * 0.028;
            pink_r[1] = 0.982 * pink_r[1] + wr * 0.035;
            pink_r[2] = 0.945 * pink_r[2] + wr * 0.052;
            pink_r[3] = 0.840 * pink_r[3] + wr * 0.092;
            pink_r[4] = 0.500 * pink_r[4] + wr * 0.135;
            let pr = pink_r[0] + pink_r[1] + pink_r[2] + pink_r[3] + pink_r[4] + wr * 0.075 * air_swell;

            // Rich mid + wide decorrelated stereo sides + warm musical harmonic stack
            let mid_n = 0.5 * (pl + pr);
            let side_n = 0.5 * (pl - pr) * 1.65;
            let bass = (pi2 * (f_root * 0.5) * t).sin() as f32 * (0.16 + 0.18 * beat_kick)
                + (pi2 * f_root * t).sin() as f32 * 0.12;
            let pad_l = (pi2 * f_third * t).sin() as f32 * 0.10
                + (pi2 * f_fifth * 2.0 * t + 0.35).sin() as f32 * 0.07
                + (pi2 * f_lead * t).sin() as f32 * 0.055
                + (pi2 * 4400.0 * t + 0.2).sin() as f32 * 0.032 * air_swell
                + (pi2 * 12400.0 * t).sin() as f32 * 0.022 * air_swell;
            let pad_r = (pi2 * f_fifth * t + 0.9).sin() as f32 * 0.10
                + (pi2 * f_third * 2.0 * t + 1.4).sin() as f32 * 0.07
                + (pi2 * f_lead * 1.5 * t + 0.6).sin() as f32 * 0.055
                + (pi2 * 6200.0 * t + 1.1).sin() as f32 * 0.032 * air_swell
                + (pi2 * 16800.0 * t + 0.5).sin() as f32 * 0.020 * air_swell;

            let raw_l = (mid_n + side_n) * 0.34 * phrase_env + bass + pad_l * phrase_env;
            let raw_r = (mid_n - side_n) * 0.34 * phrase_env + bass + pad_r * phrase_env;
            // Gentle ultrasonic air roll-off around ~38 kHz
            lp_l += (raw_l - lp_l) * 0.72;
            lp_r += (raw_r - lp_r) * 0.72;
            pcm_block[s] = [lp_l.clamp(-0.92, 0.92), lp_r.clamp(-0.92, 0.92)];
            phase_acc += 1.0;
        }
        audio_viz::feed_synthetic_stereo_for_capture(
            "Studio DAC USB Audio",
            sr,
            24,
            &pcm_block,
            &mut accum,
        );
        // Advance 0.045s per frame (~4.14 waterfall cols/frame) so 420px spectrogram fills 100% edge-to-edge!
        let step_dt = if frame_i < 420 { 0.045 } else { 1.0 / 60.0 };
        ui.step_and_render_ex(&mut renderer, step_dt, true);
        audio_viz::set_viz_subscribed(false);
    }
    renderer.pending_capture_path = Some(out_dir.join("visualizer.png"));
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(
        out_dir.join("visualizer.png").exists(),
        "visualizer.png must be written"
    );

    // ====================================================================
    // SHOT 4: Multi-Backend & Multi-Language Settings (English UI Showcase!)
    // ====================================================================
    ui.execute_action(UiAction::SetAppLanguage(AppLanguage::En));
    ui.execute_action(UiAction::Navigate(PageRoute::Settings));
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.banner_text = None;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    renderer.pending_capture_path = Some(out_dir.join("settings-en.png"));
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(
        out_dir.join("settings-en.png").exists(),
        "settings-en.png must be written"
    );

    set_active_language(AppLanguage::Auto);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_v0211_ios26_liquid_glass_inter_font_lyrics_ui_and_page_cache() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{AppSettings, AppUi, ContextMenuTarget, PageRoute, UiAction};
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::lyrics_view::{LyricsHitAction, LyricsViewState};
    use am_light_lib::theme::RectF;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn unit_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    // 1. iOS 26 Liquid Glass default ON + one-time v2 migration flag + page_cache_enabled default ON & toggle
    let def_s = AppSettings::default();
    assert!(def_s.liquid_glass_enabled, "iOS 26 Liquid Glass must default ON");
    assert!(def_s.page_cache_enabled, "page_cache_enabled must default ON");
    assert!(def_s.lyrics_left_enlarged, "lyrics_left_enlarged must default ON");
    assert!(!def_s.lyrics_center_axis, "lyrics_center_axis must default OFF");

    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!("am_light_v0211_migrate_{uniq}"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let old_file = tmp_dir.join("legacy_off.json");
    std::fs::write(
        &old_file,
        r#"{"storefront":"cn","liquid_glass_enabled":false}"#,
    )
    .expect("write legacy off json");
    let upgraded = AppSettings::load_from_paths(&[old_file.clone()]).expect("load legacy");
    assert!(
        upgraded.liquid_glass_enabled && upgraded.liquid_glass_v2_migrated,
        "unmigrated legacy settings with liquid_glass_enabled=false must auto-migrate ON once"
    );

    let user_opted_out = tmp_dir.join("user_opted_out.json");
    std::fs::write(
        &user_opted_out,
        r#"{"storefront":"cn","liquid_glass_enabled":false,"liquid_glass_v2_migrated":true}"#,
    )
    .expect("write opted-out json");
    let respected = AppSettings::load_from_paths(&[user_opted_out]).expect("load opted-out");
    assert!(
        !respected.liquid_glass_enabled && respected.liquid_glass_v2_migrated,
        "once liquid_glass_v2_migrated=true, user toggling Liquid Glass OFF must be respected permanently"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // SDF optical lens displacement map: flat neutral interior (128,128) + curved refractive bezel!
    let disp = D2DRenderer::generate_liquid_glass_sdf_displacement_map(128, 48, 320.0, 64.0, 32.0);
    assert_eq!(disp.len(), 128 * 48 * 4);
    let center_idx = ((24 * 128) + 64) * 4;
    assert_eq!(
        (disp[center_idx + 2], disp[center_idx + 1]),
        (128, 128),
        "interior optical core must stay neutral (128,128) with zero distortion"
    );
    let edge_idx = ((24 * 128) + 2) * 4; // left bezel edge -> bends along horizontal normal
    assert!(
        (disp[edge_idx + 2] as i32 - 128).abs() >= 6,
        "outer glass bezel must encode curved horizontal refraction normal: R={}",
        disp[edge_idx + 2]
    );

    // 2. Bundled OFL Inter font loading & zero-slash tabular digits (NEVER Consolas!)
    assert!(
        D2DRenderer::verify_inter_font_bundle(),
        "bundled InterVariable.ttf must have valid TTF magic header and payload"
    );
    let d2d_src = read_module_sources_concat("d2d_renderer");
    let has_consolas_code = d2d_src.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with("//") && line.contains("\"Consolas\"")
    });
    assert!(
        !has_consolas_code,
        "Consolas must be completely eliminated in favor of Inter + tnum/zero=0"
    );
    assert!(
        d2d_src.contains("DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES")
            && d2d_src.contains("DWRITE_FONT_FEATURE_TAG_SLASHED_ZERO"),
        "DirectWrite mono typography must explicitly configure tnum=1 and zero=0"
    );

    // Spin up a lightweight offscreen D2D renderer to verify live DirectWrite Inter loading AND top-bar hits!
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightV0211UnitHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(unit_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Unit").as_ptr()),
            WS_POPUP,
            0,
            0,
            1280,
            760,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 760, 1.0).expect("D2DRenderer::new");
    assert!(
        renderer.has_bundled_inter_font(),
        "DirectWrite in-memory font loader must load bundled Inter Variable font"
    );
    assert!(
        renderer.active_ui_font_family().contains("Inter"),
        "active UI font must be Inter, got {}",
        renderer.active_ui_font_family()
    );
    assert!(
        renderer.mono_font_family().contains("Inter")
            && !renderer.mono_font_family().contains("Consolas"),
        "mono font must be Inter (never Consolas), got {}",
        renderer.mono_font_family()
    );
    assert!(
        renderer.verify_inter_formats_all_weights(),
        "all UI weights (400/500/600/700) for regular & mono must resolve to bundled Inter"
    );

    // 3. Main window top-right Refresh button completely removed + Settings forces glass_off + page_cache toggle + F5 refresh
    let mut ui = AppUi::new(0);
    assert!(ui.settings.page_cache_enabled);
    ui.execute_action(UiAction::TogglePageCache);
    assert!(!ui.settings.page_cache_enabled);
    ui.execute_action(UiAction::TogglePageCache);
    assert!(ui.settings.page_cache_enabled);
    ui.execute_action(UiAction::ClearPageCache);
    assert!(ui.on_key_down(0x74 /* VK_F5 */));

    // Settings page now runs live dynamic Liquid Glass (while keeping reduce_transparency / liquid_glass_enabled switches authoritative)
    assert!(!ui.glass_off(), "Home page must have Liquid Glass ON by default");
    ui.route = PageRoute::Settings;
    ui.show_lyrics_overlay = false;
    assert!(!ui.glass_off(), "Settings page must keep dynamic Liquid Glass ON by default");
    ui.settings.liquid_glass_enabled = false;
    assert!(ui.glass_off(), "Disabling liquid_glass_enabled must turn glass_off ON in Settings");
    ui.settings.liquid_glass_enabled = true;
    ui.show_lyrics_overlay = true;
    assert!(!ui.glass_off(), "Lyrics overlay opened from Settings must keep Liquid Glass ON");
    ui.show_lyrics_overlay = false;

    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    // Glass hover/press springs must settle cleanly to 0% idle CPU
    renderer.step_glass_animations(1.0);
    assert!(
        !renderer.has_active_glass_motion(),
        "glass springs must settle to idle (has_active_glass_motion == false)"
    );
    let top_refresh_hits = ui
        .hit_regions
        .iter()
        .filter(|h| h.rect.y < 70.0 && matches!(h.action, UiAction::RefreshCurrentView))
        .count();
    assert_eq!(
        top_refresh_hits, 0,
        "Main window top-right floating nav must NOT contain a Refresh button"
    );

    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    // 4. Lyrics view new defaults, toggles, queue wheel scroll, and end-of-playlist scroll-back latch
    let lv_def = LyricsViewState::default();
    assert!(lv_def.left_enlarged, "left_enlarged must default to true");
    assert!(!lv_def.center_axis, "center_axis must default to false");
    assert!(lv_def.show_lyrics, "show_lyrics must default to true");
    assert!(!lv_def.show_queue, "show_queue must default to false");

    // Persisted toggles & keeping NowPlaying context menu open
    ui.handle_lyrics_action(LyricsHitAction::OpenMoreMenu(RectF::new(400.0, 460.0, 32.0, 32.0)));
    assert!(matches!(
        ui.context_menu.as_ref().map(|c| &c.target),
        Some(ContextMenuTarget::NowPlaying)
    ));
    ui.execute_action(UiAction::ToggleLyricsLeftEnlarged);
    assert!(!ui.settings.lyrics_left_enlarged && !ui.lyrics_view.left_enlarged);
    assert!(ui.context_menu.is_some(), "toggling left_enlarged should keep NowPlaying menu open");
    ui.execute_action(UiAction::ToggleLyricsLeftEnlarged);
    assert!(ui.settings.lyrics_left_enlarged && ui.lyrics_view.left_enlarged);

    ui.execute_action(UiAction::ToggleLyricsCenterAxis);
    assert!(ui.settings.lyrics_center_axis && ui.lyrics_view.center_axis);
    ui.execute_action(UiAction::ToggleLyricsCenterAxis);
    assert!(!ui.settings.lyrics_center_axis && !ui.lyrics_view.center_axis);

    // ToggleLyricsVisible / ToggleLyricsQueue mutual interaction + queue wheel scroll
    ui.show_lyrics_overlay = true;
    ui.handle_lyrics_action(LyricsHitAction::ToggleLyricsQueue);
    assert!(ui.lyrics_view.show_queue);
    let mock_queue: Vec<AgentTrackInput> = (0..18)
        .map(|i| AgentTrackInput {
            id: format!("q_{i}"),
            name: format!("Queue Track {i}"),
            artist_name: "Test Artist".to_string(),
            album_name: "Test Album".to_string(),
            duration_sec: 210.0,
            ..Default::default()
        })
        .collect();
    ui.lyrics_view.queue_column_rect = RectF::new(720.0, 40.0, 620.0, 760.0);
    ui.lyrics_view.set_queue_tracks(mock_queue);
    assert!(ui.lyrics_view.queue_max_scroll_y > 100.0);
    ui.mouse_pos = (920.0, 360.0);
    ui.on_wheel(-1.0);
    assert!(
        ui.lyrics_view.queue_scroll_target_y > 20.0
            && ui.lyrics_view.queue_scroll_target_y <= ui.lyrics_view.queue_max_scroll_y,
        "mouse wheel over lyrics queue column must update queue_scroll_target_y: {}",
        ui.lyrics_view.queue_scroll_target_y
    );
    assert!(ui.lyrics_view.has_active_queue_scroll());
    for _ in 0..90 {
        ui.lyrics_view.step_queue_scroll(1.0 / 60.0, false);
    }
    assert!(
        ui.lyrics_view.queue_scroll_y > 20.0
            && ui.lyrics_view.queue_scroll_y <= ui.lyrics_view.queue_max_scroll_y,
        "smooth queue scroll must converge into range: {}",
        ui.lyrics_view.queue_scroll_y
    );
    ui.on_wheel(10.0);
    assert_eq!(ui.lyrics_view.queue_scroll_target_y, 0.0);
    for _ in 0..90 {
        ui.lyrics_view.step_queue_scroll(1.0 / 60.0, false);
    }
    assert_eq!(ui.lyrics_view.queue_scroll_y, 0.0);

    // Turning lyrics visible back ON closes queue cleanly
    ui.lyrics_view.show_lyrics = false;
    ui.handle_lyrics_action(LyricsHitAction::ToggleLyricsVisible);
    assert!(ui.lyrics_view.show_lyrics && !ui.lyrics_view.show_queue);

    // End-of-playlist lyrics scroll-back latch: stopping at end of song MUST NOT reset lyrics to line 0!
    let end_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">Opening line</span></p>
        <p begin="00:06.000" end="00:10.000"><span begin="00:06.000" end="00:10.000">Middle chorus</span></p>
        <p begin="00:14.000" end="00:19.000"><span begin="00:14.000" end="00:19.000">Final farewell line</span></p>
    </div></body></tt>"#;
    let parsed_end = parse_ttml_lyrics(end_ttml, "TTML").expect("parse end ttml");
    let mut lv = LyricsViewState::default();
    // Play up to near the end of the final line (`t = 18.2s`, `is_playing = true`)
    for f in 0..45 {
        lv.step(
            Some(&parsed_end),
            false,
            "id:end_latch_track",
            17.5 + (f as f64) * 0.016,
            true,
            0.2,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
    }
    let end_line_y_before = lv.animator.line_states[2].y_spring.value;
    assert_eq!(lv.animator.primary_active_idx, Some(2));
    assert!(lv.end_latched_playhead.is_none());

    // Playlist ends: backend stops (`is_playing = false`) and snaps `playhead_sec` back to `0.0` on SAME track!
    for _ in 0..30 {
        lv.step(
            Some(&parsed_end),
            false,
            "id:end_latch_track",
            0.0,
            false,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
    }
    assert!(
        lv.end_latched_playhead.is_some(),
        "stopping at song end with playhead reset to 0.0 must engage end_latched_playhead"
    );
    assert!(
        lv.synced_playhead_sec > 15.0,
        "latched synced_playhead_sec must stay at song end instead of 0.0 (got {})",
        lv.synced_playhead_sec
    );
    assert_ne!(
        lv.animator.primary_active_idx,
        Some(0),
        "lyrics must NOT jump back to line 0 when playlist ends!"
    );
    assert!(
        (lv.animator.line_states[2].y_spring.value - end_line_y_before).abs() < 24.0,
        "final lyric line Y position must remain serenely near the end: before={end_line_y_before}, now={}",
        lv.animator.line_states[2].y_spring.value
    );

    // Resuming playback (`is_playing = true`) or calling `clear_end_latch()` clears the latch cleanly
    lv.clear_end_latch();
    assert!(lv.end_latched_playhead.is_none());
    lv.step(
        Some(&parsed_end),
        false,
        "id:end_latch_track",
        1.5,
        true,
        0.2,
        None,
        760.0,
        1.0 / 60.0,
        false,
        true,
    );
    assert_eq!(lv.animator.primary_active_idx, Some(0));
}

#[test]
#[ignore]
fn capture_v0211_qa_screenshots() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_api;
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::audio_viz::StreamAudioSpecs;
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::i18n::{set_active_language, AppLanguage};
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::lyrics_view::LyricsHitAction;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::RectF;
    use std::path::PathBuf;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn qa_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    let out_dir = std::env::var("AM_LIGHT_QA_OUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("am_light_v0211_qa"));
    std::fs::create_dir_all(&out_dir).expect("create QA screenshot dir");

    // Full window size 1400x880 @ 1.0x DPI, Dark theme, rebuilt iOS 26 Liquid Glass ON
    let w_px: u32 = 1400;
    let h_px: u32 = 880;
    let dpi_scale: f32 = 1.0;

    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightQaCaptureHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(qa_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light QA").as_ptr()),
            WS_POPUP,
            0,
            0,
            w_px as i32,
            h_px as i32,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut renderer = D2DRenderer::new(hwnd, w_px, h_px, dpi_scale).expect("D2DRenderer::new");
    println!(
        "[QA FONT] has_bundled_inter_font={}, active_ui_font_family={:?}, mono_font_family={:?}",
        renderer.has_bundled_inter_font(),
        renderer.active_ui_font_family(),
        renderer.mono_font_family()
    );
    assert!(
        renderer.has_bundled_inter_font(),
        "bundled Inter font must load for QA screenshots"
    );
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");

    set_active_language(AppLanguage::ZhCn);
    let shelves = rt
        .block_on(am_api::fetch_home_editorial_shelves("cn", None))
        .unwrap_or_default();

    let mut art_urls: Vec<(String, bool)> = Vec::new();
    for (si, shelf) in shelves.iter().take(4).enumerate() {
        for item in shelf.items.iter().take(10) {
            if !item.artwork_url.is_empty() {
                art_urls.push((item.artwork_url.clone(), si == 0));
            }
        }
    }
    let fetched_arts: Vec<(String, bool, Vec<u8>)> = rt.block_on(async {
        let mut futs = Vec::new();
        for (u, hero) in art_urls {
            futs.push(async move {
                let bytes = am_api::fetch_artwork_bytes(&u, hero).await.ok()?;
                Some((u, hero, bytes))
            });
        }
        let mut out = Vec::new();
        for f in futs {
            if let Some(v) = f.await {
                out.push(v);
            }
        }
        out
    });
    for (u, hero, bytes) in &fetched_arts {
        let _ = renderer.insert_artwork_bytes(u.clone(), bytes, *hero);
    }

    let available_items: Vec<_> = shelves
        .iter()
        .flat_map(|s| s.items.iter())
        .filter(|it| {
            !it.artwork_url.is_empty()
                && (renderer.has_artwork(&it.artwork_url, false)
                    || renderer.has_artwork(&it.artwork_url, true))
        })
        .cloned()
        .collect();

    let hero_item = available_items.first().cloned();
    let lyrics_item = available_items.first().cloned();
    let hero_art_url = hero_item.as_ref().map(|it| it.artwork_url.clone());
    let lyrics_art_url = lyrics_item
        .as_ref()
        .map(|it| it.artwork_url.clone())
        .or_else(|| hero_art_url.clone());
    if let Some(ref u) = lyrics_art_url {
        if let Some((_, _, bytes)) = fetched_arts.iter().find(|(k, _, _)| k == u) {
            let _ = renderer.insert_artwork_bytes(u.clone(), bytes, true);
        }
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    ui.settings.storefront = "cn".to_string();
    ui.settings.user_token.clear();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.window_corner_radius = 14.0;
    ui.settings.lyrics_free_blur = true;
    ui.settings.lyrics_immersive_mode = false;
    ui.settings.lyrics_left_enlarged = true;
    ui.settings.lyrics_center_axis = false;
    ui.settings.lyrics_auto_emphasis = true;
    ui.settings.lyrics_frontier_wave = true;
    ui.settings.lyrics_end_hold_glow = true;
    ui.lyrics_view.music_free_blur = true;
    ui.lyrics_view.left_enlarged = true;
    ui.lyrics_view.center_axis = false;
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.show_translation = true;
    ui.official_account = Default::default();
    ui.home_shelves = shelves;

    let demo_specs = StreamAudioSpecs {
        codec: "alac".to_string(),
        codec_label: "ALAC".to_string(),
        tier_label: "高解析度无损".to_string(),
        sample_rate_hz: 96_000,
        bit_depth: Some(24),
        channels: "2ch".to_string(),
        bitrate_kbps: 3210,
        peak_bitrate_kbps: 3680,
        uncompressed_pcm_kbps: Some(4608),
        compression_ratio_pct: Some(69.7),
        atmos_fallback_reason: None,
        hires_catalog_trait: true,
        available_variants: Vec::new(),
    };

    let base_smtc = SmtcState {
        active: true,
        app_id: "AMPLibraryAgent.exe".to_string(),
        title: "Midnight Resonance".to_string(),
        artist: "Aurora Synth Ensemble".to_string(),
        album: "Liquid Glass Sessions (Hi-Res Master)".to_string(),
        status: "Playing".to_string(),
        position_sec: 60.4,
        duration_sec: 240.0,
        thumbnail_base64: None,
        artwork_url: hero_art_url.clone(),
        backend_mode: "agent".to_string(),
        audio_quality: Some("高解析度无损 · 24-bit / 96kHz".to_string()),
        volume: Some(0.75),
        agent_pid: None,
        adam_id: Some("1000001".to_string()),
        stream_specs: Some(demo_specs),
        sampled_at: Some(std::time::Instant::now()),
        timeline_updated_univ: 0,
        position_is_calibrated: true,
    };
    ui.on_playback_state_changed(base_smtc.clone());

    // ====================================================================
    // QA SHOT 1: Home Page with Rebuilt iOS 26 Liquid Glass ON (1400x880)
    // Scroll slightly so rich colorful covers sit behind the floating MiniPlayer!
    // ====================================================================
    ui.execute_action(UiAction::Navigate(PageRoute::Home));
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;
    for _ in 0..24 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let s1 = out_dir.join("qa_1_home_liquid_glass.png");
    renderer.pending_capture_path = Some(s1.clone());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(s1.exists(), "qa_1_home_liquid_glass.png must be written");

    // Prepare rich bilingual syllable-synced TTML lyrics around t = 60.4s (displays `1:00` and `-3:00` -> tests unslashed `0`!)
    let sample_ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#,
        r#"<head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">"#,
        r#"<text for="L1">霓虹折射在午夜微凉的雨幕里</text>"#,
        r#"<text for="L2">每一道声波都在液态玻璃上缓缓绽放</text>"#,
        r#"<text for="L3">听见星海在无损高频间轻声回响</text>"#,
        r#"<text for="L4">让光影与旋律在此刻停留成永恒</text>"#,
        r#"<text for="L5">穿越云端与城市沉默的霓虹灯火</text>"#,
        r#"<text for="L6">闭上双眼感受律动在指尖轻轻起伏</text>"#,
        r#"</translation></translations></iTunesMetadata></metadata></head><body><div>"#,
        r#"<p begin="00:46.000" end="00:52.200" itunes:key="L1"><span begin="00:46.000" end="00:47.100">Neon</span> <span begin="00:47.100" end="00:48.200">lights</span> <span begin="00:48.200" end="00:49.400">dissolve</span> <span begin="00:49.400" end="00:50.600">across</span> <span begin="00:50.600" end="00:52.200">midnight rain</span></p>"#,
        r#"<p begin="00:52.600" end="00:58.400" itunes:key="L2"><span begin="00:52.600" end="00:53.500">Every</span> <span begin="00:53.500" end="00:54.500">wave</span> <span begin="00:54.500" end="00:55.700">unfolds</span> <span begin="00:55.700" end="00:56.800">in</span> <span begin="00:56.800" end="00:58.400" itunes:emphasis="true">liquid glass</span></p>"#,
        r#"<p begin="00:58.800" end="01:05.600" itunes:key="L3"><span begin="00:58.800" end="00:59.600">Hear</span> <span begin="00:59.600" end="01:00.200">the</span> <span begin="01:00.200" end="01:01.600" itunes:emphasis="true">starlight</span> <span begin="01:01.600" end="01:03.200" itunes:emphasis="true">shimmering</span> <span begin="01:03.200" end="01:04.400">through</span> <span begin="01:04.400" end="01:05.600">the air</span></p>"#,
        r#"<p begin="01:06.000" end="01:12.400" itunes:key="L4"><span begin="01:06.000" end="01:07.100">Hold</span> <span begin="01:07.100" end="01:08.100">this</span> <span begin="01:08.100" end="01:09.600" itunes:emphasis="true">melody</span> <span begin="01:09.600" end="01:11.000">inside</span> <span begin="01:11.000" end="01:12.400">the glow</span></p>"#,
        r#"<p begin="01:12.800" end="01:18.500" itunes:key="L5"><span begin="01:12.800" end="01:14.100">Drifting</span> <span begin="01:14.100" end="01:15.500">softly</span> <span begin="01:15.500" end="01:16.900">past</span> <span begin="01:16.900" end="01:18.500">the quiet sky</span></p>"#,
        r#"<p begin="01:18.900" end="01:24.500" itunes:key="L6"><span begin="01:18.900" end="01:20.200">Close</span> <span begin="01:20.200" end="01:21.500">your</span> <span begin="01:21.500" end="01:23.000">eyes</span> <span begin="01:23.000" end="01:24.500">and float</span></p>"#,
        r#"</div></body></tt>"#,
    );
    let parsed_lyr = parse_ttml_lyrics(sample_ttml, "Apple Music TTML").expect("sample ttml");
    let mut lyr_smtc = base_smtc.clone();
    lyr_smtc.artwork_url = lyrics_art_url.clone();
    lyr_smtc.position_sec = 60.4;
    lyr_smtc.duration_sec = 240.0;
    ui.on_playback_state_changed(lyr_smtc);
    ui.current_lyrics_key = "qa:v0211-lyrics".to_string();
    ui.current_lyrics = Some(parsed_lyr);
    ui.lyrics_loading = false;
    ui.show_lyrics_overlay = true;

    // ====================================================================
    // QA SHOT 2: Full-Screen Lyrics in 流光 Mode with left_enlarged = true
    // ====================================================================
    ui.settings.lyrics_free_blur = true;
    ui.lyrics_view.music_free_blur = true;
    ui.settings.lyrics_left_enlarged = true;
    ui.settings.lyrics_center_axis = false;
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.show_translation = true;
    ui.context_menu = None;
    for f in 0..48 {
        ui.smtc.position_sec = 59.35 + (f as f64) * 0.015;
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    ui.smtc.position_sec = 60.05;
    let s2 = out_dir.join("qa_2_lyrics_aurora_enlarged.png");
    renderer.pending_capture_path = Some(s2.clone());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(s2.exists(), "qa_2_lyrics_aurora_enlarged.png must be written");

    // ====================================================================
    // QA SHOT 3: Full-Screen Lyrics with Left `•••` Context Menu OPEN
    // ====================================================================
    let dots_anchor = ui
        .lyrics_view
        .hit_zones
        .iter()
        .find(|z| matches!(z.action, LyricsHitAction::OpenMoreMenu(_)))
        .map(|z| z.rect)
        .unwrap_or_else(|| RectF::new(500.0, 560.0, 32.0, 32.0));
    ui.handle_lyrics_action(LyricsHitAction::OpenMoreMenu(dots_anchor));
    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let s3 = out_dir.join("qa_3_lyrics_more_menu.png");
    renderer.pending_capture_path = Some(s3.clone());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(s3.exists(), "qa_3_lyrics_more_menu.png must be written");

    // ====================================================================
    // QA SHOT 4: Full-Screen Lyrics with `center_axis = true`
    // ====================================================================
    ui.context_menu = None;
    ui.settings.lyrics_center_axis = true;
    ui.lyrics_view.center_axis = true;
    for _ in 0..24 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let s4 = out_dir.join("qa_4_lyrics_center_axis.png");
    renderer.pending_capture_path = Some(s4.clone());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(s4.exists(), "qa_4_lyrics_center_axis.png must be written");

    // ====================================================================
    // QA SHOT 5: Full-Screen Lyrics with Right-Column `播放列表` Queue Open
    // ====================================================================
    ui.settings.lyrics_center_axis = false;
    ui.lyrics_view.center_axis = false;
    ui.play_next_queue.clear();
    let queue_titles = [
        ("Midnight Resonance", "Aurora Synth Ensemble", 240.0),
        ("Velvet Horizon", "Nocturne Collective", 210.0),
        ("Glass Reflections", "Kyoto Drift", 195.0),
        ("Solstice Rain", "Sora Takahashi", 268.0),
        ("Starlight Boulevard", "Chromatic Echo", 224.0),
        ("Amber Tide", "Pacific Waves", 180.0),
        ("Silent Frequency", "Lumina Studio", 252.0),
        ("Electric Dawn", "Synth Archive", 206.0),
        ("Cloudburst Suite", "Aether Quartet", 300.0),
        ("Neon Harbour", "Midnight Mono", 230.0),
        ("Crystal Reverie", "Opal Lines", 214.0),
        ("Afterglow 09", "Deep Horizon", 245.0),
    ];
    for (idx, &(title, artist, dur)) in queue_titles.iter().enumerate() {
        let art = available_items
            .get(idx % available_items.len().max(1))
            .map(|it| it.artwork_url.clone())
            .or_else(|| lyrics_art_url.clone());
        ui.play_next_queue.push_back(AgentTrackInput {
            id: if idx == 0 {
                "1000001".to_string()
            } else {
                format!("qa_q_{idx}")
            },
            catalog_id: None,
            kind: Some("song".to_string()),
            name: title.to_string(),
            artist_name: artist.to_string(),
            album_name: "Liquid Glass Sessions".to_string(),
            duration_sec: dur,
            artwork_url: art,
            audio_traits: vec!["hi-res-lossless".to_string()],
        });
    }
    ui.handle_lyrics_action(LyricsHitAction::ToggleLyricsQueue);
    for _ in 0..20 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let s5 = out_dir.join("qa_5_lyrics_queue_open.png");
    renderer.pending_capture_path = Some(s5.clone());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(s5.exists(), "qa_5_lyrics_queue_open.png must be written");

    set_active_language(AppLanguage::Auto);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
#[ignore]
fn capture_v0211_round2_hidpi_perf_qa() {
    use am_light_lib::am_api;
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::audio_viz::{AudioOutputDevice, StreamAudioSpecs};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::drm_fix::DrmDiagReport;
    use am_light_lib::i18n::{set_active_language, AppLanguage};
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::lyrics_view::LyricsHitAction;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::RectF;
    use std::path::PathBuf;
    use std::time::Instant;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn qa2_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    let make_host = |cls_name: windows::core::PCWSTR, w_px: u32, h_px: u32| -> HWND {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(qa2_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls_name,
                PCWSTR(w!("AM Light QA2").as_ptr()),
                WS_POPUP,
                0,
                0,
                w_px as i32,
                h_px as i32,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW")
        }
    };

    let out_dir = std::env::var("AM_LIGHT_QA_OUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("am_light_v0211_qa2"));
    std::fs::create_dir_all(&out_dir).expect("create QA2 dir");

    let hwnd_100 = make_host(w!("AMLightQa2Host100"), 1400, 880);
    let hwnd_200 = make_host(w!("AMLightQa2Host200"), 2800, 1760);

    let mut r100 = D2DRenderer::new(hwnd_100, 1400, 880, 1.0).expect("D2DRenderer 100%");
    let mut r200 = D2DRenderer::new(hwnd_200, 2800, 1760, 2.0).expect("D2DRenderer 200%");
    assert!(r100.has_bundled_inter_font() && r100.verify_inter_formats_all_weights());
    assert!(r200.has_bundled_inter_font() && r200.verify_inter_formats_all_weights());

    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    set_active_language(AppLanguage::ZhCn);
    let shelves = rt
        .block_on(am_api::fetch_home_editorial_shelves("cn", None))
        .unwrap_or_default();

    let mut art_urls: Vec<(String, bool)> = Vec::new();
    for (si, shelf) in shelves.iter().take(4).enumerate() {
        for item in shelf.items.iter().take(10) {
            if !item.artwork_url.is_empty() {
                art_urls.push((item.artwork_url.clone(), si == 0));
            }
        }
    }
    let fetched_arts: Vec<(String, bool, Vec<u8>)> = rt.block_on(async {
        let mut futs = Vec::new();
        for (u, hero) in art_urls {
            futs.push(async move {
                let bytes = am_api::fetch_artwork_bytes(&u, hero).await.ok()?;
                Some((u, hero, bytes))
            });
        }
        let mut out = Vec::new();
        for f in futs {
            if let Some(v) = f.await {
                out.push(v);
            }
        }
        out
    });
    for (u, hero, bytes) in &fetched_arts {
        let _ = r100.insert_artwork_bytes(u.clone(), bytes, *hero);
        let _ = r200.insert_artwork_bytes(u.clone(), bytes, *hero);
    }

    let hero_art_url = shelves
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|it| {
            !it.artwork_url.is_empty()
                && (r100.has_artwork(&it.artwork_url, false)
                    || r100.has_artwork(&it.artwork_url, true))
        })
        .map(|it| it.artwork_url.clone());
    if let Some(ref u) = hero_art_url {
        if let Some((_, _, bytes)) = fetched_arts.iter().find(|(k, _, _)| k == u) {
            let _ = r100.insert_artwork_bytes(u.clone(), bytes, true);
            let _ = r200.insert_artwork_bytes(u.clone(), bytes, true);
        }
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    ui.settings.storefront = "cn".to_string();
    ui.settings.user_token.clear();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.window_corner_radius = 14.0;
    ui.settings.lyrics_free_blur = true;
    ui.settings.lyrics_immersive_mode = false;
    ui.settings.lyrics_left_enlarged = true;
    ui.settings.lyrics_center_axis = false;
    ui.lyrics_view.music_free_blur = true;
    ui.lyrics_view.left_enlarged = true;
    ui.lyrics_view.center_axis = false;
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.show_translation = true;
    ui.official_account = Default::default();
    ui.drm_diag = DrmDiagReport {
        checked: true,
        healthy: true,
        adi_dir_exists: true,
        adi_file_count: 1,
        unwritable_files: Vec::new(),
        sc_info_unwritable: false,
        hklm_redirections: Vec::new(),
        summary: "DRM 授权状态正常（1 个 ADI 身份文件均可正常读写）".to_string(),
        detail: "设备授权正常，支持无损与高解析度流媒体播放".to_string(),
    };
    ui.devices = vec![AudioOutputDevice {
        id: "studio-dac".to_string(),
        name: "Studio DAC USB Audio".to_string(),
        is_default: true,
        sample_rate: 96_000,
        bit_depth: 24,
        channels: 2,
        format_tag: "PCM".to_string(),
        spatial_audio_active: false,
    }];
    ui.current_monitor_hz = 144;
    ui.home_shelves = shelves;

    let demo_specs = StreamAudioSpecs {
        codec: "alac".to_string(),
        codec_label: "ALAC".to_string(),
        tier_label: "高解析度无损".to_string(),
        sample_rate_hz: 96_000,
        bit_depth: Some(24),
        channels: "2ch".to_string(),
        bitrate_kbps: 3210,
        peak_bitrate_kbps: 3680,
        uncompressed_pcm_kbps: Some(4608),
        compression_ratio_pct: Some(69.7),
        atmos_fallback_reason: None,
        hires_catalog_trait: true,
        available_variants: Vec::new(),
    };
    let base_smtc = SmtcState {
        active: true,
        app_id: "AMPLibraryAgent.exe".to_string(),
        title: "Midnight Resonance".to_string(),
        artist: "Aurora Synth Ensemble".to_string(),
        album: "Liquid Glass Sessions (Hi-Res Master)".to_string(),
        status: "Playing".to_string(),
        position_sec: 60.05,
        duration_sec: 240.0,
        thumbnail_base64: None,
        artwork_url: hero_art_url.clone(),
        backend_mode: "agent".to_string(),
        audio_quality: Some("高解析度无损 · 24-bit / 96kHz".to_string()),
        volume: Some(0.75),
        agent_pid: None,
        adam_id: Some("1000001".to_string()),
        stream_specs: Some(demo_specs),
        sampled_at: Some(Instant::now()),
        timeline_updated_univ: 0,
        position_is_calibrated: true,
    };
    ui.on_playback_state_changed(base_smtc.clone());

    let bench_30 = |label: &str, ui: &mut AppUi, r: &mut D2DRenderer| {
        // Warmup 6 frames so caches & GPU pipelines stabilize
        for _ in 0..6 {
            ui.step_and_render_ex(r, 1.0 / 60.0, true);
        }
        let mut min_ms = f64::MAX;
        let mut max_ms = 0.0f64;
        let mut sum_ms = 0.0f64;
        for _ in 0..30 {
            let t0 = Instant::now();
            ui.step_and_render_ex(r, 1.0 / 60.0, true);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            min_ms = min_ms.min(ms);
            max_ms = max_ms.max(ms);
            sum_ms += ms;
        }
        let avg_ms = sum_ms / 30.0;
        println!(
            "[PERF] {label}: avg={avg_ms:.2} ms/frame (min={min_ms:.2} ms, max={max_ms:.2} ms, ~{:.0} FPS)",
            1000.0 / avg_ms.max(0.01)
        );
    };

    // ====================================================================
    // SHOT 1: Home @ 100% DPI (1400x880) with Ultra-Clear Vertical-Rim Liquid Glass
    // ====================================================================
    ui.execute_action(UiAction::Navigate(PageRoute::Home));
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;
    bench_30("Home (Liquid Glass ON, 100% DPI 1400x880)", &mut ui, &mut r100);
    let p1 = out_dir.join("qa2_1_home_100dpi.png");
    r100.pending_capture_path = Some(p1.clone());
    ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    assert!(p1.exists(), "qa2_1_home_100dpi.png must be written");

    // ====================================================================
    // SHOT 2: Home @ 200% HiDPI (2800x1760 physical px) — verify ZERO seam/banding!
    // ====================================================================
    bench_30("Home (Liquid Glass ON, 200% HiDPI 2800x1760)", &mut ui, &mut r200);
    let p2 = out_dir.join("qa2_2_home_200hidpi.png");
    r200.pending_capture_path = Some(p2.clone());
    ui.step_and_render_ex(&mut r200, 1.0 / 60.0, true);
    assert!(p2.exists(), "qa2_2_home_200hidpi.png must be written");

    // ====================================================================
    // SHOT 3: iPadOS Grouped Settings Page (Live Dynamic Liquid Glass ON!)
    // ====================================================================
    ui.execute_action(UiAction::Navigate(PageRoute::Settings));
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.banner_text = None;
    assert!(!ui.glass_off(), "Settings must run with live dynamic Liquid Glass ON");
    bench_30("Settings (Live Liquid Glass, 100% DPI 1400x880)", &mut ui, &mut r100);
    bench_30("Settings (Live Liquid Glass, 200% HiDPI 2800x1760)", &mut ui, &mut r200);
    let p3 = out_dir.join("qa2_3_settings_ipados.png");
    r100.pending_capture_path = Some(p3.clone());
    ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    assert!(p3.exists(), "qa2_3_settings_ipados.png must be written");

    // Also capture scrolled middle/lower Settings sections for visual audit
    ui.scroll_y = 560.0;
    ui.scroll_target_y = 560.0;
    for _ in 0..8 {
        ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    }
    let p3b = out_dir.join("qa2_3b_settings_ipados_mid.png");
    r100.pending_capture_path = Some(p3b.clone());
    ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    assert!(p3b.exists());

    // ====================================================================
    // SHOT 4: Lyrics Page in 流光 Mode + Clear Vertical-Rim Liquid Glass `•••` Menu
    // ====================================================================
    let sample_ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#,
        r#"<head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">"#,
        r#"<text for="L1">霓虹折射在午夜微凉的雨幕里</text>"#,
        r#"<text for="L2">每一道声波都在液态玻璃上缓缓绽放</text>"#,
        r#"<text for="L3">听见星海在无损高频间轻声回响</text>"#,
        r#"<text for="L4">让光影与旋律在此刻停留成永恒</text>"#,
        r#"<text for="L5">穿越云端与城市沉默的霓虹灯火</text>"#,
        r#"<text for="L6">闭上双眼感受律动在指尖轻轻起伏</text>"#,
        r#"</translation></translations></iTunesMetadata></metadata></head><body><div>"#,
        r#"<p begin="00:46.000" end="00:52.200" itunes:key="L1"><span begin="00:46.000" end="00:47.100">Neon</span> <span begin="00:47.100" end="00:48.200">lights</span> <span begin="00:48.200" end="00:49.400">dissolve</span> <span begin="00:49.400" end="00:50.600">across</span> <span begin="00:50.600" end="00:52.200">midnight rain</span></p>"#,
        r#"<p begin="00:52.600" end="00:58.400" itunes:key="L2"><span begin="00:52.600" end="00:53.500">Every</span> <span begin="00:53.500" end="00:54.500">wave</span> <span begin="00:54.500" end="00:55.700">unfolds</span> <span begin="00:55.700" end="00:56.800">in</span> <span begin="00:56.800" end="00:58.400" itunes:emphasis="true">liquid glass</span></p>"#,
        r#"<p begin="00:58.800" end="01:05.600" itunes:key="L3"><span begin="00:58.800" end="00:59.600">Hear</span> <span begin="00:59.600" end="01:00.200">the</span> <span begin="01:00.200" end="01:01.600" itunes:emphasis="true">starlight</span> <span begin="01:01.600" end="01:03.200" itunes:emphasis="true">shimmering</span> <span begin="01:03.200" end="01:04.400">through</span> <span begin="01:04.400" end="01:05.600">the air</span></p>"#,
        r#"<p begin="01:06.000" end="01:12.400" itunes:key="L4"><span begin="01:06.000" end="01:07.100">Hold</span> <span begin="01:07.100" end="01:08.100">this</span> <span begin="01:08.100" end="01:09.600" itunes:emphasis="true">melody</span> <span begin="01:09.600" end="01:11.000">inside</span> <span begin="01:11.000" end="01:12.400">the glow</span></p>"#,
        r#"<p begin="01:12.800" end="01:18.500" itunes:key="L5"><span begin="01:12.800" end="01:14.100">Drifting</span> <span begin="01:14.100" end="01:15.500">softly</span> <span begin="01:15.500" end="01:16.900">past</span> <span begin="01:16.900" end="01:18.500">the quiet sky</span></p>"#,
        r#"<p begin="01:18.900" end="01:24.500" itunes:key="L6"><span begin="01:18.900" end="01:20.200">Close</span> <span begin="01:20.200" end="01:21.500">your</span> <span begin="01:21.500" end="01:23.000">eyes</span> <span begin="01:23.000" end="01:24.500">and float</span></p>"#,
        r#"</div></body></tt>"#,
    );
    let parsed_lyr = parse_ttml_lyrics(sample_ttml, "Apple Music TTML").expect("sample ttml");
    ui.current_lyrics_key = "qa2:lyrics".to_string();
    ui.current_lyrics = Some(parsed_lyr);
    ui.lyrics_loading = false;
    ui.show_lyrics_overlay = true;
    ui.context_menu = None;
    for f in 0..30 {
        ui.smtc.position_sec = 59.60 + (f as f64) * 0.015;
        ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    }
    bench_30("Lyrics (流光 Aurora, 100% DPI 1400x880)", &mut ui, &mut r100);

    let dots_anchor = ui
        .lyrics_view
        .hit_zones
        .iter()
        .find(|z| matches!(z.action, LyricsHitAction::OpenMoreMenu(_)))
        .map(|z| z.rect)
        .unwrap_or_else(|| RectF::new(500.0, 560.0, 32.0, 32.0));
    ui.handle_lyrics_action(LyricsHitAction::OpenMoreMenu(dots_anchor));
    // Let popover morph spring settle fully open
    for _ in 0..24 {
        ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    }
    let p4 = out_dir.join("qa2_4_lyrics_menu_glass.png");
    r100.pending_capture_path = Some(p4.clone());
    ui.step_and_render_ex(&mut r100, 1.0 / 60.0, true);
    assert!(p4.exists(), "qa2_4_lyrics_menu_glass.png must be written");

    set_active_language(AppLanguage::Auto);
    unsafe {
        let _ = DestroyWindow(hwnd_100);
        let _ = DestroyWindow(hwnd_200);
    }
}

#[test]
fn test_m1_liquid_glass_pipeline_optimization() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppUi, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::lyrics::parse_lrc_lyrics;
    use am_light_lib::smtc::SmtcState;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn m1_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightM1PerfUnitHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(m1_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light M1 Unit").as_ptr()),
            WS_POPUP,
            0,
            0,
            1400,
            880,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut renderer = D2DRenderer::new(hwnd, 1400, 880, 1.0).expect("D2DRenderer::new 100%");
    let mut ui = AppUi::new(0);
    // Mutate settings directly (never execute_action) so %APPDATA%\AMLight\settings_v2.json is untouched.
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.settings.sidebar_collapsed = false;
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.mouse_pos = (-100.0, -100.0);
    ui.smtc = SmtcState {
        title: "Liquid Glass M1".to_string(),
        artist: "AM Light".to_string(),
        status: "Paused".to_string(),
        position_sec: 42.0,
        duration_sec: 210.0,
        ..Default::default()
    };
    ui.home_shelves = vec![
        EditorialShelf {
            title: "Top Picks".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: (0..4)
                .map(|i| EditorialItem {
                    id: format!("pick_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Featured Pick {i}"),
                    subtitle: "Editorial".to_string(),
                    ..Default::default()
                })
                .collect(),
        },
        EditorialShelf {
            title: "Recently Played".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..12)
                .map(|i| EditorialItem {
                    id: format!("sq_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Album {i}"),
                    subtitle: "Artist".to_string(),
                    ..Default::default()
                })
                .collect(),
        },
    ];

    // 1. 100% DPI (1400x880, 1.0) steady-state Home
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    renderer.step_glass_animations(1.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    renderer.step_glass_animations(1.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_100 = renderer.frame_stats();
    assert_eq!(st_100.glass_push_layers, 0, "100% DPI must use ID2D1ImageBrush (0 PushLayers)");
    assert_eq!(st_100.glass_effect_rebinds, 0, "100% DPI steady-state must have 0 effect rebinds");
    assert_eq!(st_100.glass_shadow_geom_allocs, 0, "100% DPI steady-state must have 0 shadow geom allocs");
    assert!(
        st_100.glass_solid_fastpath_draws >= 6,
        "100% DPI top bar must take solid fastpath (>=6 draws), got {}",
        st_100.glass_solid_fastpath_draws
    );
    assert_eq!(st_100.glass_snapshot_flushes, 0, "100% DPI steady-state must have 0 snapshot flushes");
    assert_eq!(st_100.glass_snapshot_blurs, 0, "100% DPI steady-state must have 0 snapshot blurs");
    assert!(
        st_100.glass_snapshot_cache_hits >= 1,
        "100% DPI steady-state must reuse cached bottom snapshot strip"
    );

    let (rb_w, rb_h, bgra) = renderer.readback_backbuffer_bgra().expect("readback 100%");
    assert_eq!((rb_w, rb_h), (1400, 880));
    let has_non_bg_in_rect = |x0: u32, y0: u32, x1: u32, y1: u32| -> bool {
        for py in y0..y1.min(rb_h) {
            for px in x0..x1.min(rb_w) {
                let i = ((py * rb_w + px) * 4) as usize;
                let (b, g, r) = (bgra[i], bgra[i + 1], bgra[i + 2]);
                if b.abs_diff(19) > 2 || g.abs_diff(16) > 2 || r.abs_diff(16) > 2 {
                    return true;
                }
            }
        }
        false
    };
    assert!(
        has_non_bg_in_rect(1348, 14, 1382, 48),
        "top-right close glass button must render visible non-background pixels"
    );
    assert!(
        has_non_bg_in_rect(452, 804, 1212, 866),
        "bottom MiniPlayer glass pill must render visible non-background pixels"
    );

    // 2. Scrolled Home (scroll_y = 140.0) -> 1 flush + 1 blur on scroll, then 0 on settled frame
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;
    ui.scroll_vel_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_scroll = renderer.frame_stats();
    assert_eq!(st_scroll.glass_push_layers, 0, "scrolled Home must have 0 PushLayers");
    assert_eq!(st_scroll.glass_solid_fastpath_draws, 0, "scrolled Home must disable top-bar solid fastpath");
    assert_eq!(st_scroll.glass_snapshot_flushes, 1, "scrolled frame must issue exactly 1 pre-copy Flush");
    assert_eq!(st_scroll.glass_snapshot_blurs, 1, "scrolled frame must issue exactly 1 blur pass");

    // Warm pool slots for the 6 top-bar controls + MiniPlayer, then verify settled frame hits 0s
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_scroll_settled = renderer.frame_stats();
    assert_eq!(st_scroll_settled.glass_push_layers, 0);
    assert_eq!(st_scroll_settled.glass_effect_rebinds, 0, "settled scrolled Home must have 0 effect rebinds");
    assert_eq!(st_scroll_settled.glass_shadow_geom_allocs, 0);
    assert_eq!(st_scroll_settled.glass_snapshot_flushes, 0, "settled scrolled Home must have 0 flushes");
    assert_eq!(st_scroll_settled.glass_snapshot_blurs, 0, "settled scrolled Home must have 0 blurs");
    assert!(
        st_scroll_settled.glass_snapshot_cache_hits >= 1,
        "settled scrolled Home must reuse cached top & bottom strips"
    );

    // 3. Top-Bar Scrim (tb_guard_a > 0.5 at scroll_y = 0.0)
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.mouse_pos = (700.0, 20.0);
    ui.top_bar_guard_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_scrim = renderer.frame_stats();
    assert_eq!(st_scrim.glass_push_layers, 0);
    assert!(
        st_scrim.glass_solid_fastpath_draws >= 6,
        "scrim top bar at scroll_y=0 must still use solid fastpath (>=6), got {}",
        st_scrim.glass_solid_fastpath_draws
    );
    assert_eq!(st_scrim.glass_snapshot_blurs, 0, "scrim top bar settled frame must have 0 blurs");
    ui.mouse_pos = (-100.0, -100.0);
    ui.top_bar_guard_spring.snap(0.0);

    // 4. !use_batch_snapshot fallback parity (More popover rendered after end_glass_backdrop_snapshot)
    ui.show_more_popover = true;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_fallback = renderer.frame_stats();
    assert_eq!(st_fallback.glass_push_layers, 0, "fallback popover must also use ID2D1ImageBrush (0 PushLayers)");
    assert!(st_fallback.glass_snapshot_flushes >= 1, "fallback popover must perform local capture flush");
    ui.show_more_popover = false;
    // Animated close: popover droplet keeps animating smoothly for several frames, then settles to 0 flushes/blurs!
    for _ in 0..32 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let st_after_fb = renderer.frame_stats();
    assert_eq!(st_after_fb.glass_effect_rebinds, 0, "fallback must not corrupt batch pool slots");
    assert_eq!(st_after_fb.glass_snapshot_flushes, 0);
    assert_eq!(st_after_fb.glass_snapshot_blurs, 0);

    // 5. reduce_transparency = true
    ui.settings.reduce_transparency = true;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_red = renderer.frame_stats();
    assert_eq!(st_red.glass_push_layers, 0);
    assert_eq!(st_red.glass_snapshot_flushes, 0);
    assert_eq!(st_red.glass_snapshot_blurs, 0);
    assert_eq!(st_red.glass_solid_fastpath_draws, 0);
    ui.settings.reduce_transparency = false;

    // 6. 200% HiDPI (2800x1760, 2.0) + resize(2400, 1600, 2.0) invalidation + DPI change (1.0)
    renderer.resize(2800, 1760, 2.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    renderer.step_glass_animations(1.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_200 = renderer.frame_stats();
    assert_eq!(st_200.glass_push_layers, 0, "200% DPI must have 0 PushLayers");
    assert_eq!(st_200.glass_effect_rebinds, 0, "200% DPI steady-state must have 0 effect rebinds");
    assert_eq!(st_200.glass_shadow_geom_allocs, 0, "200% DPI steady-state must have 0 shadow allocs");
    assert!(st_200.glass_solid_fastpath_draws >= 6);
    assert_eq!(st_200.glass_snapshot_flushes, 0);
    assert_eq!(st_200.glass_snapshot_blurs, 0);
    assert!(st_200.glass_snapshot_cache_hits >= 1);

    let (rb_w2, rb_h2, bgra2) = renderer.readback_backbuffer_bgra().expect("readback 200%");
    assert_eq!((rb_w2, rb_h2), (2800, 1760));
    let has_2x_close = (28..96).any(|py| {
        (2696..2764).any(|px| {
            let i = ((py * rb_w2 + px) * 4) as usize;
            bgra2[i].abs_diff(19) > 2 || bgra2[i + 1].abs_diff(16) > 2 || bgra2[i + 2].abs_diff(16) > 2
        })
    });
    assert!(has_2x_close, "200% DPI top-right close button must render visible non-background pixels");

    renderer.resize(2400, 1600, 2.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_resz = renderer.frame_stats();
    assert_eq!(st_resz.glass_push_layers, 0);
    assert_eq!(st_resz.glass_snapshot_flushes, 1, "resize must invalidate snapshot cache");
    assert_eq!(st_resz.glass_snapshot_blurs, 1);
    assert_eq!(st_resz.glass_snapshot_cache_hits, 0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_resz2 = renderer.frame_stats();
    assert_eq!(st_resz2.glass_effect_rebinds, 0);
    assert_eq!(st_resz2.glass_snapshot_flushes, 0);
    assert_eq!(st_resz2.glass_snapshot_blurs, 0);

    renderer.resize(1200, 800, 1.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_dpi_drop = renderer.frame_stats();
    assert_eq!(st_dpi_drop.glass_push_layers, 0);
    assert_eq!(st_dpi_drop.glass_snapshot_flushes, 1);

    // 7. LyricsViewState wrapper parity (`begin_glass_backdrop_snapshot_strips`)
    ui.current_lyrics = parse_lrc_lyrics("[00:01.00]Line One\n[00:05.00]Line Two\n", None, "test");
    ui.current_lyrics_key = "m1_lyrics_test".to_string();
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.mouse_pos = (60.0, 30.0);
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let st_lyr = renderer.frame_stats();
    assert_eq!(st_lyr.glass_push_layers, 0, "LyricsViewState must have 0 PushLayers");
    assert_eq!(st_lyr.glass_snapshot_flushes, 1, "LyricsViewState strip wrapper must issue 1 flush");
    assert_eq!(st_lyr.glass_snapshot_blurs, 1, "LyricsViewState strip wrapper must issue 1 blur");

    // 8. Iteration 2 Regressions:
    //    8a. Single-frame readback_backbuffer_bgra() after Present() returns the exact just-presented frame
    {
        use am_light_lib::theme::{Color, RectF};
        renderer.resize(880, 880, 1.0);
        renderer.begin_draw(Color::rgb(21, 99, 177));
        renderer.fill_rect(RectF::new(100.0, 100.0, 120.0, 120.0), Color::rgb(220, 45, 55));
        renderer.end_window_draw_and_present(0.0, true, 0);
        let (rw, rh, rbuf) = renderer.readback_backbuffer_bgra().expect("single-frame readback");
        assert_eq!((rw, rh), (880, 880));
        let bg_i = ((50 * rw + 50) * 4) as usize;
        let fg_i = ((150 * rw + 150) * 4) as usize;
        assert!(
            rbuf[bg_i].abs_diff(177) <= 2 && rbuf[bg_i + 1].abs_diff(99) <= 2 && rbuf[bg_i + 2].abs_diff(21) <= 2,
            "single-frame readback bg mismatch: {:?}",
            &rbuf[bg_i..bg_i + 4]
        );
        assert!(
            rbuf[fg_i].abs_diff(55) <= 2 && rbuf[fg_i + 1].abs_diff(45) <= 2 && rbuf[fg_i + 2].abs_diff(220) <= 2,
            "single-frame readback fg mismatch: {:?}",
            &rbuf[fg_i..fg_i + 4]
        );
    }

    //    8b. LibSongs playback_loading spinner_phase (0.0 -> 0.5) refreshes snapshot & updates MiniPlayer pixels
    {
        use am_light_lib::am_agent::AgentTrackInput;
        use am_light_lib::app_ui::ContainerDetailData;
        use am_light_lib::downloads::{DownloadedTrackItem, DownloadsOverview};

        ui.show_lyrics_overlay = false;
        ui.lyrics_open_spring.snap(0.0);
        ui.mouse_pos = (-100.0, -100.0);
        ui.top_bar_guard_spring.snap(0.0);
        ui.sidebar_open_spring.snap(1.0);
        ui.settings.sidebar_collapsed = false;
        ui.settings.reduce_motion = false;
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.scroll_vel_y = 0.0;
        renderer.resize(880, 880, 1.0);

        let make_tracks = |prefix: &str| -> Vec<AgentTrackInput> {
            (0..25)
                .map(|i| AgentTrackInput {
                    id: format!("trk_{i}"),
                    catalog_id: Some(format!("{}", 10000 + i)),
                    kind: Some("songs".to_string()),
                    name: format!("{prefix} {i}"),
                    artist_name: format!("Artist {i}"),
                    album_name: "Album".to_string(),
                    duration_sec: 180.0,
                    artwork_url: None,
                    audio_traits: Vec::new(),
                })
                .collect()
        };

        ui.route = PageRoute::LibSongs;
        ui.lib_songs = make_tracks("Song");
        ui.playback_loading = true;
        ui.playback_loading_track_id = Some("10012".to_string());
        ui.spinner_phase = 0.0;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        let (_, _, spin_px_a) = renderer.readback_backbuffer_bgra().expect("spin A");

        ui.spinner_phase = 0.5;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        let st_spin = renderer.frame_stats();
        assert!(
            st_spin.glass_snapshot_blurs >= 1,
            "advancing spinner_phase during playback_loading must refresh snapshot"
        );
        let (rw, rh, spin_px_b) = renderer.readback_backbuffer_bgra().expect("spin B");
        let mini_max_diff = (804..866.min(rh as usize))
            .flat_map(|py| (290..856.min(rw as usize)).map(move |px| (py, px)))
            .map(|(py, px)| {
                let i = (py * rw as usize + px) * 4;
                spin_px_a[i]
                    .abs_diff(spin_px_b[i])
                    .max(spin_px_a[i + 1].abs_diff(spin_px_b[i + 1]))
                    .max(spin_px_a[i + 2].abs_diff(spin_px_b[i + 2]))
            })
            .max()
            .unwrap_or(0);
        assert!(
            mini_max_diff >= 3,
            "spinner_phase change behind MiniPlayer must visually update pixels (max_diff={mini_max_diff})"
        );

        //    8c. Same-.len() content mutations on LibSongs, ContainerDetail, LibDownloads
        ui.playback_loading = false;
        ui.playback_loading_track_id = None;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert_eq!(renderer.frame_stats().glass_snapshot_blurs, 0);

        for i in 10..16 {
            ui.lib_songs[i].name = format!("Mutated Lib Title {i} WWWWW");
        }
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            renderer.frame_stats().glass_snapshot_blurs >= 1,
            "same-.len() LibSongs mutation must trigger snapshot refresh"
        );

        ui.route = PageRoute::ContainerDetail {
            id: "det_1".to_string(),
            kind: "album".to_string(),
            title_hint: "Album".to_string(),
        };
        ui.detail_loading = false;
        ui.detail_data = Some(ContainerDetailData {
            id: "det_1".to_string(),
            kind: "album".to_string(),
            title: "Album Title".to_string(),
            subtitle: "Artist".to_string(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: make_tracks("DetailTrack"),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert_eq!(renderer.frame_stats().glass_snapshot_blurs, 0);
        if let Some(ref mut d) = ui.detail_data {
            for i in 6..15 {
                d.tracks[i].name = format!("Mutated Detail {i} WWWWW");
            }
        }
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            renderer.frame_stats().glass_snapshot_blurs >= 1,
            "same-.len() ContainerDetail tracks mutation must trigger snapshot refresh"
        );

        ui.route = PageRoute::LibDownloads;
        ui.downloads_info = DownloadsOverview {
            media_folder: "C:\\Media".to_string(),
            folder_exists: true,
            total_bytes: 1024 * 1024 * 20,
            complete_count: 20,
            partial_count: 0,
            items: (0..20)
                .map(|i| DownloadedTrackItem {
                    path: format!("C:\\Media\\t_{i}.movpkg"),
                    title: format!("DL {i}"),
                    track_number: Some(i as u32 + 1),
                    artist: "Artist".to_string(),
                    album: "Album".to_string(),
                    format: "ALAC".to_string(),
                    resolution: None,
                    bitrate_kbps: None,
                    size_bytes: 1024 * 1024,
                    complete: true,
                    modified_unix: 100,
                })
                .collect(),
        };
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert_eq!(renderer.frame_stats().glass_snapshot_blurs, 0);
        for i in 10..18 {
            ui.downloads_info.items[i].title = format!("Mutated DL {i} WWWWW");
        }
        ui.downloads_info.total_bytes += 512;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            renderer.frame_stats().glass_snapshot_blurs >= 1,
            "same-.len() LibDownloads mutation must trigger snapshot refresh"
        );

        //    8d. PageRoute::Search live search_query edit triggers snapshot refresh
        ui.route = PageRoute::Search;
        ui.search_filter = 1;
        ui.scroll_y = 25.0;
        ui.scroll_target_y = 25.0;
        ui.search_query = "A".to_string();
        ui.search_completed_query = "A".to_string();
        ui.search_songs = make_tracks("SearchHit");
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert_eq!(renderer.frame_stats().glass_snapshot_blurs, 0);
        ui.search_query = "WWWWWWWWWWWWWWWWWWWWWWWWWWWW".to_string();
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            renderer.frame_stats().glass_snapshot_blurs >= 1,
            "live search_query edit on PageRoute::Search must trigger snapshot refresh"
        );

        //    8e. Home partially-occluded motion card (0 < cy + card_h <= 46.0) & unfocused tracking
        ui.route = PageRoute::Home;
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.settings.motion_artwork_enabled = true;
        ui.is_window_focused = false;
        ui.home_shelves = vec![
            EditorialShelf {
                title: "Top Picks".to_string(),
                subtitle: String::new(),
                kind: EditorialShelfKind::HomeTopPicks,
                items: vec![EditorialItem {
                    id: "peek_1".to_string(),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: "Peek".to_string(),
                    subtitle: "Sub".to_string(),
                    motion_video_url: Some("https://example.invalid/top_peek.m3u8".to_string()),
                    ..Default::default()
                }],
            },
            EditorialShelf {
                title: "Below".to_string(),
                subtitle: String::new(),
                kind: EditorialShelfKind::SquareShelf,
                items: (0..12)
                    .map(|i| EditorialItem {
                        id: format!("below_{i}"),
                        kind: "album".to_string(),
                        play_kind: "album".to_string(),
                        title: format!("Below {i}"),
                        subtitle: "Sub".to_string(),
                        ..Default::default()
                    })
                    .collect(),
            },
        ];
        // At win_w=880, sb=264 -> inner_w = 616-64 = 552, cols=2, card_w=267, card_h=341.76
        // start_y = 62 - scroll_y; header+title = 86; card y = start_y + 86 = 148 - scroll_y
        // card bottom = 148 + 341.76 - scroll_y -> set scroll_y = 460.0 -> cy+card_h ~= 29.8 in (0, 46]!
        ui.scroll_y = 460.0;
        ui.scroll_target_y = 460.0;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            ui.rendered_home_motion_urls()
                .iter()
                .any(|u| u == "https://example.invalid/top_peek.m3u8"),
            "partially-occluded top-bar Home motion card (0 < cy+card_h <= 46) must be tracked even when unfocused"
        );
        ui.is_window_focused = true;
        ui.settings.playback_backend = PlaybackBackend::NetEase;

        //    8f. top_bar_solid_bg grip occlusion at win_w = 880, tb_guard_a = 1.0, in_room = true
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.top_bar_guard_spring.snap(1.0);
        ui.listen_together.in_room = true;
        ui.listen_together.room_id = "room1".to_string();
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert_eq!(
            renderer.frame_stats().glass_solid_fastpath_draws, 0,
            "win_w=880 with tb_guard_a=1.0 and overlapping Listen Together must disable top_bar_solid_bg"
        );
        let (gw, gh, grip_at_0) = renderer.readback_backbuffer_bgra().expect("grip scroll=0");
        ui.scroll_y = 2.5;
        ui.scroll_target_y = 2.5;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        let (_, _, grip_at_25) = renderer.readback_backbuffer_bgra().expect("grip scroll=2.5");
        let grip_max_diff = (24..34.min(gh as usize))
            .flat_map(|py| (564..604.min(gw as usize)).map(move |px| (py, px)))
            .map(|(py, px)| {
                let i = (py * gw as usize + px) * 4;
                grip_at_0[i]
                    .abs_diff(grip_at_25[i])
                    .max(grip_at_0[i + 1].abs_diff(grip_at_25[i + 1]))
                    .max(grip_at_0[i + 2].abs_diff(grip_at_25[i + 2]))
            })
            .max()
            .unwrap_or(0);
        assert!(
            grip_max_diff <= 4,
            "lt_r over grip at win_w=880 must match GPU blur within <= 4 (got {grip_max_diff})"
        );

        // Confirm wide win_w=1400 still uses fastpath when grip does NOT overlap lt_r
        renderer.resize(1400, 880, 1.0);
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.step_and_render_ex(&mut renderer, 0.0, false);
        assert!(
            renderer.frame_stats().glass_solid_fastpath_draws >= 6,
            "win_w=1400 non-overlapping grip must keep top_bar_solid_bg fastpath"
        );
        ui.listen_together.in_room = false;
        ui.top_bar_guard_spring.snap(0.0);
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_r1_home_motion_expanded_slots_prefetch_warm_lru_crossfade_and_sizing() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppUi, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::motion_art::{
        MotionArtManager, MAX_VIEWPORT_SLOTS, MAX_WARM_PAUSED_SLOTS,
    };
    use am_light_lib::smtc::SmtcState;
    use std::time::Duration;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    assert_eq!(MAX_VIEWPORT_SLOTS, 20);
    assert_eq!(MAX_WARM_PAUSED_SLOTS, 28);

    // 1. Direct MotionArtManager R1 checks: 20 active slots, bounded 28-entry warm-paused LRU,
    //    warm-cache hit counter on re-entry, and scroll-active prefetch telemetry.
    {
        let mgr = MotionArtManager::new();
        let batch24: Vec<(String, u32)> = (0..24)
            .map(|i| (format!("https://example.invalid/r1_slot_{i}.m3u8"), 220 + (i as u32) * 10))
            .collect();
        mgr.sync_visible_urls_with_targets(&batch24);
        assert_eq!(
            mgr.active_slot_urls().len(),
            20,
            "expanded active viewport budget must hold MAX_VIEWPORT_SLOTS=20 (>=18)"
        );
        assert_eq!(mgr.telemetry_snapshot().active_slots, 20);

        // Demote first 20 slots -> warm LRU holds 20; activate & demote 16 more -> bounded at 28
        let batch16: Vec<(String, u32)> = (24..40)
            .map(|i| (format!("https://example.invalid/r1_slot_{i}.m3u8"), 300))
            .collect();
        mgr.sync_visible_urls_with_targets(&batch16);
        assert_eq!(mgr.telemetry_snapshot().warm_slots, 20);
        mgr.sync_visible_urls_with_targets(&[]);
        assert_eq!(
            mgr.telemetry_snapshot().warm_slots,
            MAX_WARM_PAUSED_SLOTS,
            "warm-paused LRU must stay strictly bounded at 28 entries"
        );

        // Re-entering a warm-paused URL promotes it and increments warm_cache_hits
        let hits_before = mgr.telemetry_snapshot().warm_cache_hits;
        mgr.sync_visible_urls_with_targets(&[(
            "https://example.invalid/r1_slot_35.m3u8".to_string(),
            300,
        )]);
        let tel_after = mgr.telemetry_snapshot();
        assert!(
            tel_after.warm_cache_hits > hits_before,
            "re-entering a warm-paused slot must bump warm_cache_hits"
        );
        assert_eq!(tel_after.active_slots, 1);

        // Repeated sync_prefetch_urls must queue new URLs once without double-counting
        let pf_list: Vec<(String, u32)> = (100..108)
            .map(|i| (format!("https://example.invalid/r1_pf_{i}.m3u8"), 260))
            .collect();
        mgr.sync_prefetch_urls(&pf_list);
        let q1 = mgr.telemetry_snapshot().prefetch_queued_during_scroll;
        assert_eq!(q1, 8);
        mgr.sync_prefetch_urls(&pf_list);
        assert_eq!(
            mgr.telemetry_snapshot().prefetch_queued_during_scroll,
            q1,
            "duplicate prefetch calls must not double-count or spam worker"
        );
        mgr.set_global_enabled(false);
    }

    // 2. Real D2DRenderer + AppUi Home R1 test: larger showcase sizing, >=18 visible slots,
    //    top-bar overlap inclusion, scroll-active prefetch, and instant cached-MP4 activation!
    unsafe extern "system" fn r1_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightR1UnitHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(r1_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light R1 Unit").as_ptr()),
            WS_POPUP,
            0,
            0,
            1400,
            1000,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW R1")
    };

    let mut renderer = D2DRenderer::new(hwnd, 1400, 1000, 1.0).expect("D2DRenderer::new R1");
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.motion_artwork_enabled = true;
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.sidebar_collapsed = false;
    ui.is_window_focused = true;
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.mouse_pos = (-100.0, -100.0);
    ui.smtc = SmtcState {
        title: "R1 Home Motion".to_string(),
        artist: "AM Light".to_string(),
        status: "Paused".to_string(),
        position_sec: 12.0,
        duration_sec: 200.0,
        ..Default::default()
    };

    let make_item = |id: &str, url: &str, tall: bool| EditorialItem {
        id: id.to_string(),
        kind: "album".to_string(),
        play_kind: "album".to_string(),
        title: format!("Item {id}"),
        subtitle: "Editorial".to_string(),
        motion_video_url: if tall { None } else { Some(url.to_string()) },
        motion_tall_video_url: if tall { Some(url.to_string()) } else { None },
        ..Default::default()
    };

    // 2a. Verify spacious desktop sizing for HomeTopPicks, HeroFlowcase & SquareShelf (1400x1000)
    ui.home_shelves = vec![
        EditorialShelf {
            title: "Top Picks".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: (0..6)
                .map(|i| make_item(&format!("tp_{i}"), &format!("https://example.invalid/tp_{i}.m3u8"), true))
                .collect(),
        },
        EditorialShelf {
            title: "Featured".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HeroFlowcase,
            items: (0..6)
                .map(|i| make_item(&format!("hf_{i}"), &format!("https://example.invalid/hf_{i}.m3u8"), false))
                .collect(),
        },
        EditorialShelf {
            title: "Recently Played".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..12)
                .map(|i| make_item(&format!("sq_{i}"), &format!("https://example.invalid/sq_{i}.m3u8"), false))
                .collect(),
        },
    ];
    std::thread::sleep(Duration::from_millis(95));
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);

    let tp_card = ui
        .rendered_home_motion_cards()
        .iter()
        .find(|(u, _)| u.ends_with("/tp_0.m3u8"))
        .map(|(_, r)| *r)
        .expect("Top Picks card 0 rendered");
    assert!(
        tp_card.w >= 260.0 && tp_card.h >= 245.0 && tp_card.h <= 415.5,
        "Desktop HomeTopPicks must preserve classic Apple Music sizing (<=415 DIP height), got {:?}",
        tp_card
    );

    // Scroll to inspect HeroFlowcase + SquareShelf classic desktop card geometry
    ui.scroll_y = 460.0;
    ui.scroll_target_y = 460.0;
    ui.scroll_vel_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let hf_card = ui
        .rendered_home_motion_cards()
        .iter()
        .find(|(u, _)| u.ends_with("/hf_0.m3u8"))
        .map(|(_, r)| *r)
        .expect("HeroFlowcase card 0 rendered");
    assert!(
        hf_card.w >= 320.0 && hf_card.h >= 180.0 && hf_card.h <= 290.5,
        "Desktop HeroFlowcase must preserve classic sizing (180..=290 DIP height), got {:?}",
        hf_card
    );

    ui.scroll_y = 1040.0;
    ui.scroll_target_y = 1040.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let sq_card = ui
        .rendered_home_motion_cards()
        .iter()
        .find(|(u, _)| u.ends_with("/sq_0.m3u8"))
        .map(|(_, r)| *r)
        .expect("SquareShelf card 0 rendered");
    assert!(
        sq_card.w >= 160.0 && sq_card.w <= 220.0 && (sq_card.w - sq_card.h).abs() < 1.0,
        "Desktop Home SquareShelf motion card must preserve classic 6-col square sizing, got {:?}",
        sq_card
    );

    // Verify narrow viewport does not overflow content area
    renderer.resize(780, 760, 1.0);
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    for (_, cr) in ui.rendered_home_motion_cards() {
        assert!(
            cr.right() <= 780.5 && cr.x >= -0.5,
            "Narrow Home card must not overflow viewport: {:?}",
            cr
        );
    }

    // 2b. Expanded active viewport slots (>= 18, up to 20) + top-bar overlap inclusion + offscreen prefetch
    renderer.resize(1760, 1360, 1.0);
    ui.home_shelves = (0..6)
        .map(|s| EditorialShelf {
            title: format!("Shelf {s}"),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..10)
                .map(|i| {
                    make_item(
                        &format!("m_{s}_{i}"),
                        &format!("https://example.invalid/m_{s}_{i}.m3u8"),
                        false,
                    )
                })
                .collect(),
        })
        .collect();
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.scroll_vel_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    assert!(
        ui.visible_home_motion_urls().len() >= 18
            && ui.visible_home_motion_urls().len() <= MAX_VIEWPORT_SLOTS,
        "Expanded Home viewport must track >=18 (up to 20) active slots, got {}",
        ui.visible_home_motion_urls().len()
    );
    assert_eq!(
        ui.active_motion_slot_urls().len(),
        ui.visible_home_motion_urls().len(),
        "Settled Home must activate all visible viewport motion slots"
    );
    assert!(
        !ui.prefetch_home_motion_targets().is_empty(),
        "Offscreen & horizontal-lookahead cards must populate prefetch_home_motion_targets"
    );
    assert!(
        ui.motion_telemetry().prefetch_queued_during_scroll > 0,
        "Prefetch queue telemetry must increment"
    );

    // Top-bar overlap inclusion: scroll shelf 0 so its card bottom sits strictly in (0, 46] DIP
    // (use a standard 700 DIP tall viewport so 3 rows = 18 cards <= 20-slot cap while keeping 6 shelves scrollable)
    renderer.resize(1760, 700, 1.0);
    let first_card_h = ui
        .rendered_home_motion_cards()
        .first()
        .map(|(_, r)| r.h)
        .unwrap_or(240.0);
    let first_card_y0 = ui
        .rendered_home_motion_cards()
        .first()
        .map(|(_, r)| r.y)
        .unwrap_or(148.0);
    let peek_scroll = (first_card_y0 + first_card_h) - 24.0;
    ui.scroll_y = peek_scroll;
    ui.scroll_target_y = peek_scroll;
    ui.scroll_vel_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    assert!(
        ui.visible_home_motion_urls()
            .iter()
            .any(|u| u.ends_with("/m_0_0.m3u8")),
        "Card peeking strictly underneath floating top bar (0 < bottom <= 46) must stay in active viewport slots"
    );
    renderer.resize(1760, 1360, 1.0);

    // 2c. Instant cached-MP4 activation (0ms settle bypass) + scroll-active prefetch during FAST scroll!
    let cached_url = format!("https://example.invalid/r1_cached_fast_{}.m3u8", std::process::id());
    let uncached_url = format!("https://example.invalid/r1_uncached_fast_{}.m3u8", std::process::id());
    let slot_k = MotionArtManager::slot_key_for_url(&cached_url);
    let hash_hex = slot_k.strip_prefix("u_").expect("u_ prefix");
    let cache_dir = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"),
    )
    .join("AM-Light")
    .join("cache")
    .join("motion_art");
    let _ = std::fs::create_dir_all(&cache_dir);
    let fake_mp4 = cache_dir.join(format!("{hash_hex}.mp4"));
    std::fs::write(&fake_mp4, vec![0xAAu8; 16_384]).expect("write temp cached mp4");
    assert!(
        ui.motion_art_manager().is_url_cached_ready(&cached_url),
        "Existing >8KB cached MP4 must report is_url_cached_ready == true"
    );
    assert!(
        !ui.motion_art_manager().is_url_cached_ready(&uncached_url),
        "Missing MP4 must report is_url_cached_ready == false"
    );

    // Put cached_url and uncached_url on screen + offscreen prefetch card, then fast-scroll!
    let offscreen_pf_url =
        format!("https://example.invalid/r1_scroll_pf_{}.m3u8", std::process::id());
    ui.home_shelves = vec![
        EditorialShelf {
            title: "Fast Scroll".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: vec![
                make_item("fast_cached", &cached_url, true),
                make_item("fast_uncached", &uncached_url, true),
                make_item("fast_extra1", "https://example.invalid/r1_fast_extra1.m3u8", true),
                make_item("fast_extra2", "https://example.invalid/r1_fast_extra2.m3u8", true),
                make_item("fast_lookahead", &offscreen_pf_url, true),
            ],
        },
    ];
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 260.0;
    ui.scroll_vel_y = 820.0; // actively fast-scrolling!
    let pf_before_scroll = ui.motion_telemetry().prefetch_queued_during_scroll;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);

    let fast_active = ui.active_motion_slot_urls();
    assert!(
        fast_active.iter().any(|u| u == &cached_url),
        "Cached MP4 must bypass scroll-settle debounce and activate immediately during fast scroll!"
    );
    assert!(
        !fast_active.iter().any(|u| u == &uncached_url),
        "Uncached network HLS card must wait out brief settle debounce while prefetching"
    );
    assert!(
        ui.motion_telemetry().prefetch_queued_during_scroll > pf_before_scroll,
        "Scroll-active prefetch must keep queueing offscreen/uncached URLs during fast scroll"
    );
    // Verify crossfade alpha starts at 0.0 before a decoded frame arrives (static cover only, zero black flash)
    assert_eq!(ui.motion_crossfade_alpha(&uncached_url), 0.0);

    // Clean up temporary synthetic cache file and stop worker cleanly
    ui.motion_art_manager().set_global_enabled(false);
    drop(ui);
    let _ = std::fs::remove_file(&fake_mp4);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_r4_cadence_alignment_dirty_rect_ring_and_r2_glass_synergy() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppUi, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{
        compute_dirty_rects_union_area_px, dirty_area_exceeds_full_threshold,
        dirty_rects_bounding_box, merge_dirty_rect_ring_union, quantize_and_clamp_dirty_rects,
        D2DRenderer, DirtyFramePlan, DirtyRectPx, BACKDROP_DIRTY_TOP,
        DIRTY_RECT_FULL_FALLBACK_RATIO,
    };
    use am_light_lib::motion_art::cadence_ms_for_active_count;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF};
    use std::time::Duration;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // 1. Pure R4 math: cadence thresholds, DPI quantization/clamping, 3-frame ring union, >55% threshold
    assert_eq!(cadence_ms_for_active_count(0), 33);
    assert_eq!(cadence_ms_for_active_count(4), 33);
    assert_eq!(cadence_ms_for_active_count(5), 42);
    assert_eq!(cadence_ms_for_active_count(20), 42);
    assert!((DIRTY_RECT_FULL_FALLBACK_RATIO - 0.55).abs() < 1e-6);

    let clamped = quantize_and_clamp_dirty_rects(
        &[
            RectF::new(-10.0, -5.0, 50.2, 40.3),
            RectF::new(980.0, 490.0, 100.0, 50.0),
            RectF::new(2000.0, 2000.0, 50.0, 50.0), // completely OOB
            RectF::new(10.0, 10.0, 0.0, 20.0),      // empty
        ],
        1.5,
        1000,
        500,
    );
    assert_eq!(clamped.len(), 1);
    assert_eq!(clamped[0], DirtyRectPx::new(0, 0, 61, 53));

    let d0 = vec![DirtyRectPx::new(10, 10, 110, 110)]; // 10,000 px
    let d1 = vec![DirtyRectPx::new(60, 10, 160, 110)]; // overlaps d0 by 50x100 -> union = 15,000 px
    let d2 = vec![DirtyRectPx::new(300, 200, 400, 300)]; // disjoint 10,000 px
    let ring_union = merge_dirty_rect_ring_union(&d0, &d1, &d2, 1000, 1000);
    assert_eq!(ring_union.len(), 2);
    assert_eq!(compute_dirty_rects_union_area_px(&ring_union), 25_000);
    assert_eq!(
        dirty_rects_bounding_box(&ring_union),
        Some(DirtyRectPx::new(10, 10, 400, 300))
    );
    assert!(
        !dirty_area_exceeds_full_threshold(&[DirtyRectPx::new(0, 0, 550, 1000)], 1000, 1000),
        "exact 55% must NOT trigger full fallback"
    );
    assert!(
        dirty_area_exceeds_full_threshold(&[DirtyRectPx::new(0, 0, 551, 1000)], 1000, 1000),
        ">55% must trigger full fallback"
    );

    // 2. Real D2DRenderer Present1 dirty-rect lifecycle, idle skip, >55% fallback, and R2 #58 cache invalidation
    unsafe extern "system" fn r4_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightR4UnitHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(r4_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light R4 Unit").as_ptr()),
            WS_POPUP,
            0,
            0,
            1400,
            880,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW R4")
    };

    let mut renderer = D2DRenderer::new(hwnd, 1400, 880, 1.0).expect("D2DRenderer::new R4");
    renderer.reset_frame_stats();
    assert_eq!(renderer.full_invalidation_frames_remaining(), 3);

    // First 3 frames initialize all 3 Flip-Model backbuffers via full Present
    let small_plan = DirtyFramePlan::with_rects(vec![RectF::new(100.0, 100.0, 200.0, 200.0)]);
    for _ in 0..3 {
        assert!(renderer.begin_draw_dirty(Color::rgb(16, 16, 19), &small_plan));
        renderer.fill_rect(RectF::new(100.0, 100.0, 200.0, 200.0), Color::rgb(40, 120, 220));
        renderer.end_window_draw_and_present(0.0, true, 0);
    }
    let st_init = renderer.frame_stats();
    assert_eq!(st_init.present_full_frames, 3);
    assert_eq!(st_init.present1_dirty_frames, 0);
    assert_eq!(renderer.full_invalidation_frames_remaining(), 0);

    // Frame 4: small dirty rect -> Present1 dirty presentation!
    assert!(renderer.begin_draw_dirty(Color::rgb(16, 16, 19), &small_plan));
    renderer.fill_rect(RectF::new(100.0, 100.0, 200.0, 200.0), Color::rgb(60, 160, 240));
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.frame_stats().present1_dirty_frames, 1);

    // Frame 5: empty idle plan -> begin_draw_dirty returns false & bumps skipped_idle_frames
    assert!(!renderer.begin_draw_dirty(Color::rgb(16, 16, 19), &DirtyFramePlan::idle()));
    assert_eq!(renderer.frame_stats().skipped_idle_frames, 1);
    assert_eq!(renderer.frame_stats().present1_dirty_frames, 1);

    // Frame 6: >55% dirty rect -> automatic full-frame fallback & resets invalidation ring
    let huge_plan = DirtyFramePlan::with_rects(vec![RectF::new(0.0, 0.0, 1100.0, 700.0)]);
    assert!(renderer.begin_draw_dirty(Color::rgb(16, 16, 19), &huge_plan));
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.frame_stats().present_full_frames, 4);
    assert_eq!(renderer.full_invalidation_frames_remaining(), 2);

    // Verify R2 #58 cache invalidation invariant: BACKDROP_DIRTY_TOP while top_bar_solid_bg=Some
    // must clear glass_cache_valid_top so subsequent top_bar_solid_bg=None + dirty_mask=0 re-blurs!
    renderer.begin_draw(Color::rgb(16, 16, 19));
    renderer.begin_glass_backdrop_snapshot_strips_ex(false, 54.0, 82.0, None, 0b11);
    renderer.end_glass_backdrop_snapshot();
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.frame_stats().glass_snapshot_blurs, 1);

    renderer.begin_draw(Color::rgb(16, 16, 19));
    renderer.begin_glass_backdrop_snapshot_strips_ex(
        false,
        54.0,
        82.0,
        Some(Color::rgb(16, 16, 19)),
        BACKDROP_DIRTY_TOP,
    );
    renderer.end_glass_backdrop_snapshot();
    renderer.end_window_draw_and_present(0.0, true, 0);

    renderer.begin_draw(Color::rgb(16, 16, 19));
    renderer.begin_glass_backdrop_snapshot_strips_ex(false, 54.0, 82.0, None, 0);
    renderer.end_glass_backdrop_snapshot();
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(
        renderer.frame_stats().glass_snapshot_blurs, 1,
        "Clearing glass_cache_valid_top on BACKDROP_DIRTY_TOP during solid fastpath must force re-blur when returning to live glass"
    );

    // 3. Settled Home CadenceStats, non-video redraw suppression, cadence lock, & dirty MiniPlayer present
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicWeb;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.motion_artwork_enabled = true;
    ui.settings.live_eq_icon_spectrum = false;
    ui.settings.sidebar_collapsed = false;
    ui.is_window_focused = true;
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.mouse_pos = (-100.0, -100.0);
    let mk_smtc = |pos: f64| SmtcState {
        active: true,
        title: "Cadence Track".to_string(),
        artist: "AM Light".to_string(),
        status: "Playing".to_string(),
        position_sec: pos,
        duration_sec: 200.0,
        backend_mode: "web-am".to_string(),
        adam_id: Some("100001".to_string()),
        position_is_calibrated: true,
        ..Default::default()
    };
    ui.on_playback_state_changed(mk_smtc(30.0));
    ui.home_shelves = vec![
        EditorialShelf {
            title: "Top Picks".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: (0..3)
                .map(|i| EditorialItem {
                    id: format!("c_tp_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Pick {i}"),
                    subtitle: "Artist".to_string(),
                    motion_tall_video_url: Some(format!("https://example.invalid/cad_tp_{i}.m3u8")),
                    ..Default::default()
                })
                .collect(),
        },
        EditorialShelf {
            title: "Recently Played".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..4)
                .map(|i| EditorialItem {
                    id: format!("c_sq_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Album {i}"),
                    subtitle: "Artist".to_string(),
                    motion_video_url: Some(format!("https://example.invalid/cad_sq_{i}.m3u8")),
                    ..Default::default()
                })
                .collect(),
        },
    ];

    // Prime 4 full frames so 3-buffer ring & settled Home baseline are initialized
    std::thread::sleep(Duration::from_millis(95));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        renderer.step_glass_animations(1.0);
    }
    // >=5 active Home motion slots -> effective_frame_pacing locks cleanly to 42ms / 24Hz!
    assert!(ui.active_motion_slot_urls().len() >= 5);
    assert_eq!(
        ui.effective_frame_pacing(),
        (0, 24, Some(42_000_000)),
        "Settled Home with >=5 active motion covers must lock pacing to 42ms/24Hz video cadence"
    );

    // Re-anchor playhead right before idle-skip measurement so wall-clock elapsed during
    // the 4 prime frames never lands on a MiniPlayer progress pixel bucket boundary!
    ui.on_playback_state_changed(mk_smtc(30.0));
    ui.step_and_render_ex(&mut renderer, 0.0, false);

    // Reset counters & step 10 settled playing frames with ZERO visual changes -> 100% idle-skipped!
    renderer.reset_frame_stats();
    ui.reset_cadence_stats();
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.0, false);
    }
    let st_idle = renderer.frame_stats();
    let cad_idle = ui.cadence_stats();
    assert_eq!(
        st_idle.skipped_idle_frames, 10,
        "All 10 unchanged settled Home playing frames must idle-skip (0 redraw, 0 blur)"
    );
    assert_eq!(cad_idle.home_non_video_playing_redraws, 0);
    assert_eq!(cad_idle.home_full_redraw_count, 0);
    assert_eq!(st_idle.glass_snapshot_blurs, 0);

    // Advance playback position by 1.2s -> MiniPlayer progress pixel & second move -> surgical Present1 dirty frame!
    ui.on_playback_state_changed(mk_smtc(31.2));
    ui.step_and_render_ex(&mut renderer, 0.0, false);
    assert!(!ui.last_dirty_plan().force_full);
    assert!(
        !ui.last_dirty_plan().dirty_rects_dip.is_empty(),
        "MiniPlayer progress pixel change must produce targeted dirty rect"
    );
    assert!(
        renderer.frame_stats().present1_dirty_frames >= 1,
        "Settled Home progress tick must present via Present1 dirty rects"
    );
    assert!(
        ui.cadence_stats().home_dirty_rect_frames >= 1,
        "CadenceStats must record home_dirty_rect_frames"
    );
    assert_eq!(
        renderer.frame_stats().glass_snapshot_blurs, 0,
        "MiniPlayer progress tick must reuse cached backdrop with 0 glass blurs"
    );

    ui.motion_art_manager().set_global_enabled(false);
    drop(ui);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_liquid_glass_rework_hlsl_optics_settings_and_visual_qa() {
    use am_light_lib::app_ui::{AppSettings, AppUi, PageRoute, UiAction};
    use am_light_lib::d2d_renderer::{
        D2DRenderer, GlassBtnVariant, TextAlign, BACKDROP_DIRTY_ALL,
    };
    use am_light_lib::i18n::{translate_ui_text_for, ResolvedLang};
    use am_light_lib::liquid_glass_gpu::{LiquidGlassStyle, LiquidGlassTuning};
    use am_light_lib::lyrics::parse_lrc_lyrics;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF, Theme};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // 1. Settings backward-compat & clamping (never touches %APPDATA%)
    let tmp_dir = std::env::temp_dir().join("amlight_lg_rework_settings_test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let legacy_path = tmp_dir.join("legacy.json");
    std::fs::write(
        &legacy_path,
        r#"{"storefront":"cn","liquid_glass_enabled":true,"liquid_glass_v2_migrated":true}"#,
    )
    .expect("write legacy");
    let loaded = AppSettings::load_from_paths(&[legacy_path]).expect("load legacy");
    assert_eq!(loaded.liquid_glass_style, LiquidGlassStyle::Auto);
    assert!((loaded.liquid_glass_refraction - 1.0).abs() < 1e-4);
    assert!((loaded.liquid_glass_dispersion - 1.0).abs() < 1e-4);

    let clamp_path = tmp_dir.join("clamp.json");
    std::fs::write(
        &clamp_path,
        r#"{"liquid_glass_style":"Clear","liquid_glass_refraction":9.5,"liquid_glass_dispersion":-3.0,"liquid_glass_v2_migrated":true}"#,
    )
    .expect("write clamp");
    let clamped = AppSettings::load_from_paths(&[clamp_path]).expect("load clamp");
    assert_eq!(clamped.liquid_glass_style, LiquidGlassStyle::Clear);
    assert!((clamped.liquid_glass_refraction - 1.8).abs() < 1e-4);
    assert!((clamped.liquid_glass_dispersion - 0.0).abs() < 1e-4);
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 2. All 6 new settings labels translated across all 4 non-SC locales
    for key in [
        "液态玻璃风格",
        "自适应",
        "清澈通透",
        "柔和磨砂",
        "光学折射强度",
        "边缘色散强度",
    ] {
        for lang in [
            ResolvedLang::ZhTw,
            ResolvedLang::En,
            ResolvedLang::Ja,
            ResolvedLang::Ko,
        ] {
            let tr = translate_ui_text_for(key, lang);
            assert!(!tr.is_empty(), "empty translation for {key} ({lang:?})");
            if lang == ResolvedLang::En {
                assert_ne!(tr.as_ref(), key, "missing EN translation for {key}");
            }
        }
    }

    // 3. Spin up offscreen D2D+D3D11 renderer & verify GPU HLSL engine
    unsafe extern "system" fn lg_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightLiquidGlassReworkTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(lg_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Liquid Glass QA").as_ptr()),
            WS_POPUP,
            0,
            0,
            1400,
            880,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut r = D2DRenderer::new(hwnd, 1400, 880, 1.0).expect("D2DRenderer::new");
    assert!(
        r.has_gpu_liquid_glass(),
        "native D3D11 HLSL LiquidGlassGpu engine must initialize cleanly"
    );

    let out_dir = std::env::temp_dir().join("amlight_liquid_glass_qa");
    let _ = std::fs::create_dir_all(&out_dir);

    // Helper: paint rich high-contrast optical test backdrop (vivid album-like blocks + stripes)
    let draw_optical_backdrop = |r: &mut D2DRenderer| {
        r.fill_rect(RectF::new(0.0, 0.0, 1400.0, 880.0), Color::rgb(14, 15, 20));
        // Bold diagonal-feeling color stripes & high-contrast white/cyan/magenta/gold bars
        let palette = [
            Color::rgb(250, 45, 72),
            Color::rgb(255, 196, 36),
            Color::rgb(46, 214, 180),
            Color::rgb(52, 132, 255),
            Color::rgb(196, 86, 255),
            Color::rgb(245, 246, 250),
            Color::rgb(22, 24, 34),
        ];
        for idx in 0..24 {
            let x = (idx as f32) * 60.0;
            r.fill_rect(RectF::new(x, 0.0, 28.0, 880.0), palette[idx % palette.len()]);
        }
        for row in 0..10 {
            let y = (row as f32) * 92.0 + 36.0;
            r.fill_rounded_rect(
                RectF::new(40.0, y, 1320.0, 18.0),
                9.0,
                if row % 2 == 0 {
                    Color::rgba(255, 255, 255, 0.88)
                } else {
                    Color::rgba(10, 12, 18, 0.82)
                },
            );
        }
    };

    // 4. Quantitative optical proof: refraction & dispersion & press-squash measurably affect pixels
    let render_bench_pill = |r: &mut D2DRenderer, tuning: LiquidGlassTuning, pressed: bool| {
        r.set_liquid_glass_tuning(tuning);
        r.set_glass_refraction_blend(1.0);
        r.begin_draw(Color::rgb(14, 15, 20));
        draw_optical_backdrop(r);
        r.begin_glass_backdrop_snapshot_strips_ex(false, 440.0, 440.0, None, BACKDROP_DIRTY_ALL);
        r.draw_liquid_glass(
            RectF::new(220.0, 220.0, 520.0, 84.0),
            42.0,
            16.0,
            Theme::GLASS_REGULAR_FILL,
            Theme::GLASS_RIM_LIGHT,
            false,
        );
        r.draw_liquid_glass_floating_button(
            RectF::new(820.0, 228.0, 68.0, 68.0),
            34.0,
            GlassBtnVariant::Regular,
            pressed,
            pressed,
            (854.0, 262.0),
            false,
        );
        r.step_glass_animations(1.0);
        r.end_glass_backdrop_snapshot();
        r.end_window_draw_and_present(0.0, true, 0);
        r.readback_backbuffer_bgra().expect("readback")
    };

    let (_, _, buf_zero) = render_bench_pill(
        &mut r,
        LiquidGlassTuning {
            style: LiquidGlassStyle::Clear,
            refraction_strength: 0.0,
            dispersion_strength: 0.0,
            user_tint: None,
        },
        false,
    );
    let (w_b, _, buf_refr) = render_bench_pill(
        &mut r,
        LiquidGlassTuning {
            style: LiquidGlassStyle::Clear,
            refraction_strength: 1.4,
            dispersion_strength: 0.0,
            user_tint: None,
        },
        false,
    );
    let (_, _, buf_disp) = render_bench_pill(
        &mut r,
        LiquidGlassTuning {
            style: LiquidGlassStyle::Clear,
            refraction_strength: 1.4,
            dispersion_strength: 1.8,
            user_tint: None,
        },
        false,
    );
    let (_, _, buf_press) = render_bench_pill(
        &mut r,
        LiquidGlassTuning {
            style: LiquidGlassStyle::Clear,
            refraction_strength: 1.4,
            dispersion_strength: 1.2,
            user_tint: None,
        },
        true,
    );

    let diff_region = |a: &[u8], b: &[u8], x0: u32, y0: u32, x1: u32, y1: u32| -> u64 {
        let mut acc = 0u64;
        for py in y0..y1 {
            for px in x0..x1 {
                let i = ((py * w_b + px) * 4) as usize;
                acc += a[i].abs_diff(b[i]) as u64
                    + a[i + 1].abs_diff(b[i + 1]) as u64
                    + a[i + 2].abs_diff(b[i + 2]) as u64;
            }
        }
        acc
    };

    // Bezel edge region of the capsule (x: 222..258, y: 222..302)
    let refr_delta = diff_region(&buf_zero, &buf_refr, 222, 222, 258, 302);
    let disp_delta = diff_region(&buf_refr, &buf_disp, 222, 222, 258, 302);
    let press_delta = diff_region(&buf_disp, &buf_press, 822, 230, 886, 294);
    assert!(
        refr_delta > 15_000,
        "refraction must visibly bend rim backdrop pixels (delta={refr_delta})"
    );
    assert!(
        disp_delta > 2_500,
        "RGB dispersion must visibly separate edge channels (delta={disp_delta})"
    );
    assert!(
        press_delta > 5_000,
        "press squash must visibly deform floating glass button (delta={press_delta})"
    );

    // 5. Render QA Shot 1: Optical showcase bench (Auto / Clear / Frosted + Floating Buttons)
    r.pending_capture_path = Some(out_dir.join("lg_1_optical_bench.png"));
    r.begin_draw(Color::rgb(14, 15, 20));
    draw_optical_backdrop(&mut r);
    r.begin_glass_backdrop_snapshot_strips_ex(false, 880.0, 0.0, None, BACKDROP_DIRTY_ALL);
    for (idx, (label, style, refr, disp)) in [
        ("Auto · Clear Pill (100% / 100%)", LiquidGlassStyle::Auto, 1.0, 1.0),
        ("Clear · High Prism (135% / 160%)", LiquidGlassStyle::Clear, 1.35, 1.60),
        ("Frosted · Soft Veil (100% / 100%)", LiquidGlassStyle::Frosted, 1.0, 1.0),
    ]
    .iter()
    .enumerate()
    {
        let y = 80.0 + (idx as f32) * 145.0;
        r.set_liquid_glass_tuning(LiquidGlassTuning {
            style: *style,
            refraction_strength: *refr,
            dispersion_strength: *disp,
            user_tint: None,
        });
        let pill = RectF::new(110.0, y, 680.0, 74.0);
        r.draw_liquid_glass(pill, 37.0, 18.0, Theme::GLASS_REGULAR_FILL, Theme::GLASS_RIM_LIGHT, false);
        r.draw_text(label, pill.inset(24.0, 0.0), 17.0, 600, Theme::TEXT_PRIMARY, TextAlign::Left, true, false);
        for (b_i, (hov, prs, var)) in [
            (false, false, GlassBtnVariant::Regular),
            (true, false, GlassBtnVariant::Regular),
            (true, true, GlassBtnVariant::Regular),
            (true, false, GlassBtnVariant::Tinted(Theme::ACCENT_RED)),
        ]
        .iter()
        .enumerate()
        {
            let bx = 840.0 + (b_i as f32) * 86.0;
            let br = RectF::new(bx, y + 11.0, 52.0, 52.0);
            r.draw_liquid_glass_floating_button(
                br,
                26.0,
                *var,
                *hov,
                *prs,
                (br.center_x() - 6.0, br.center_y() - 6.0),
                false,
            );
        }
    }
    // Regular text-heavy Popover card in Auto style
    r.set_liquid_glass_tuning(LiquidGlassTuning::default());
    let pop = RectF::new(110.0, 535.0, 540.0, 270.0);
    r.draw_liquid_glass(pop, 20.0, 20.0, Color::rgba(22, 24, 30, 0.56), Theme::GLASS_RIM_LIGHT, false);
    r.draw_text("Auto Regular Popover (Legibility First)", RectF::new(138.0, 560.0, 480.0, 30.0), 18.0, 600, Theme::TEXT_PRIMARY, TextAlign::Left, true, false);
    r.draw_text("Apple HIG Regular variant applies smooth pre-blur & coherent dark veil while preserving curved refractive rims and adaptive contrast hairlines.", RectF::new(138.0, 602.0, 480.0, 120.0), 14.0, 400, Theme::TEXT_SECONDARY, TextAlign::Left, false, true);
    r.end_glass_backdrop_snapshot();
    r.end_window_draw_and_present(14.0, false, 0);

    // 6. Render real AppUi scenes (Home scrolled Auto/Clear/Frosted + Lyrics + Settings Section 4)
    let mut ui = AppUi::new(0);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.route = PageRoute::Home;
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;
    ui.smtc = SmtcState {
        active: true,
        title: "Midnight Reflections".to_string(),
        artist: "Liquid Glass Ensemble".to_string(),
        album: "Refraction Studies (Hi-Res)".to_string(),
        status: "Playing".to_string(),
        position_sec: 74.0,
        duration_sec: 215.0,
        backend_mode: "native".to_string(),
        ..Default::default()
    };
    ui.current_lyrics = parse_lrc_lyrics(
        "[00:68.00]Light bends through curved crystal glass\n[00:72.00]Every edge captures the color below\n[00:78.00]Chromatic dispersion softly glows\n",
        None,
        "lg_qa",
    );
    ui.current_lyrics_key = "lg_qa_track".to_string();

    // Warm Home Auto
    ui.settings.liquid_glass_style = LiquidGlassStyle::Auto;
    ui.settings.liquid_glass_refraction = 1.0;
    ui.settings.liquid_glass_dispersion = 1.0;
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    r.pending_capture_path = Some(out_dir.join("lg_2_home_auto.png"));
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);

    // Home Clear + Queue Popover
    ui.execute_action(UiAction::SetLiquidGlassStyle(LiquidGlassStyle::Clear));
    ui.settings.liquid_glass_refraction = 1.3;
    ui.settings.liquid_glass_dispersion = 1.5;
    ui.show_queue_popover = true;
    ui.step_and_render_ex(&mut r, 0.5, false);
    r.pending_capture_path = Some(out_dir.join("lg_3_home_clear_popover.png"));
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    ui.show_queue_popover = false;

    // Lyrics overlay with aurora mesh + Clear floating glass pills
    ui.execute_action(UiAction::SetLiquidGlassStyle(LiquidGlassStyle::Auto));
    ui.settings.liquid_glass_refraction = 1.0;
    ui.settings.liquid_glass_dispersion = 1.0;
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.mouse_pos = (64.0, 30.0);
    r.pending_capture_path = Some(out_dir.join("lg_4_lyrics_glass.png"));
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);

    // Settings page scrolled to Section 4 (外观与显示) so all Liquid Glass controls are in view
    ui.route = PageRoute::Settings;
    ui.scroll_y = 1120.0;
    ui.scroll_target_y = 1120.0;
    ui.mouse_pos = (-100.0, -100.0);
    r.pending_capture_path = Some(out_dir.join("lg_5_settings_appearance.png"));
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);

    assert_eq!(
        r.total_d2d_end_draw_errors(),
        0,
        "HLSL Liquid Glass rework must produce ZERO Direct2D EndDraw errors"
    );
    for name in [
        "lg_1_optical_bench.png",
        "lg_2_home_auto.png",
        "lg_3_home_clear_popover.png",
        "lg_4_lyrics_glass.png",
        "lg_5_settings_appearance.png",
    ] {
        let p = out_dir.join(name);
        assert!(p.exists(), "expected QA capture {}", p.display());
    }

    drop(r);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_liquid_glass_rework_v2_ruthless_visual_and_pixel_qa() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        compute_popover_morph, AppSettings, AppUi, ContainerDetailData, MediaCardItem,
        PageRoute, UiAction, WhatsNewModalState,
    };
    use am_light_lib::audio_viz::AudioOutputDevice;
    use am_light_lib::custom_bg::{CustomBgConfig, CustomBgMediaKind, CustomBgMode};
    use am_light_lib::d2d_renderer::{
        D2DRenderer, GlassBtnVariant, TextAlign, BACKDROP_DIRTY_ALL,
    };
    use am_light_lib::i18n::{translate_ui_text_for, ResolvedLang};
    use am_light_lib::liquid_glass_gpu::{LiquidGlassStyle, LiquidGlassTuning};
    use am_light_lib::lyrics::parse_lrc_lyrics;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF, Theme};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // Helper: encode uncompressed 24-bit BGR BMP in pure Rust (zero external crates)
    let make_bmp = |w: u32, h: u32, pixel_fn: &dyn Fn(u32, u32) -> (u8, u8, u8)| -> Vec<u8> {
        let row_stride = (w * 3).div_ceil(4) * 4;
        let pix_bytes = row_stride * h;
        let file_size = 54 + pix_bytes;
        let mut out = Vec::with_capacity(file_size as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes()); // bottom-up
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&pix_bytes.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let pad = (row_stride - w * 3) as usize;
        for y_rev in 0..h {
            let y = h - 1 - y_rev;
            for x in 0..w {
                let (r, g, b) = pixel_fn(x, y);
                out.push(b);
                out.push(g);
                out.push(r);
            }
            for _ in 0..pad {
                out.push(0);
            }
        }
        out
    };

    let out_dir = std::env::var_os("AMLIGHT_QA_SHOTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("amlight_lg_v2_qa"));
    let _ = std::fs::create_dir_all(&out_dir);

    let tmp_assets = std::env::temp_dir().join(format!(
        "amlight_lg_v2_assets_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_assets);
    std::fs::create_dir_all(&tmp_assets).expect("create tmp assets dir");

    // Create synthetic vivid bitmap + animated SVG + corrupt SVG assets
    let bmp_bg_path = tmp_assets.join("vivid_studio_wallpaper.bmp");
    let bmp_bg = make_bmp(320, 200, &|x, y| {
        let fx = x as f32 / 320.0;
        let fy = y as f32 / 200.0;
        // High-frequency crisp diagonal studio bars + vivid magenta/cyan/gold gradient
        let stripe = if ((x / 10 + y / 10) % 2) == 0 { 1.0 } else { 0.45 };
        let r = ((35.0 + 210.0 * fx) * stripe).clamp(0.0, 255.0) as u8;
        let g = ((40.0 + 185.0 * (1.0 - fy)) * stripe).clamp(0.0, 255.0) as u8;
        let b = ((95.0 + 150.0 * (1.0 - fx * 0.5)) * stripe).clamp(0.0, 255.0) as u8;
        (r, g, b)
    });
    std::fs::write(&bmp_bg_path, &bmp_bg).expect("write bmp bg");

    let svg_anim_path = tmp_assets.join("aurora_orbs_animated.svg");
    let animated_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 800" width="1200" height="800">
  <defs>
<linearGradient id="bgGrad" x1="0%" y1="0%" x2="100%" y2="100%">
  <stop offset="0%" stop-color="#0D1630"/>
  <stop offset="50%" stop-color="#1E1038"/>
  <stop offset="100%" stop-color="#08242E"/>
</linearGradient>
<radialGradient id="orbA" cx="50%" cy="50%" r="50%">
  <stop offset="0%" stop-color="#FF3B7F" stop-opacity="0.95"/>
  <stop offset="100%" stop-color="#FF3B7F" stop-opacity="0"/>
</radialGradient>
<radialGradient id="orbB" cx="50%" cy="50%" r="50%">
  <stop offset="0%" stop-color="#22E4D0" stop-opacity="0.92"/>
  <stop offset="100%" stop-color="#22E4D0" stop-opacity="0"/>
</radialGradient>
  </defs>
  <rect width="1200" height="800" fill="url(#bgGrad)"/>
  <circle cx="280" cy="340" r="240" fill="url(#orbA)">
<animate attributeName="cx" values="220;960;220" dur="1.0s" repeatCount="indefinite"/>
<animate attributeName="cy" values="240;560;240" dur="1.0s" repeatCount="indefinite"/>
  </circle>
  <g transform="translate(600,400)">
<g>
  <animateTransform attributeName="transform" type="rotate" from="0 0 0" to="360 0 0" dur="1.0s" repeatCount="indefinite"/>
  <rect x="-260" y="-42" width="520" height="84" rx="42" fill="#3B82F6" fill-opacity="0.72"/>
  <circle cx="260" cy="0" r="145" fill="url(#orbB)"/>
</g>
  </g>
</svg>"##;
    std::fs::write(&svg_anim_path, animated_svg).expect("write animated svg");

    let svg_broken_path = tmp_assets.join("malformed_broken.svg");
    std::fs::write(&svg_broken_path, "<svg><rect width=\"nan\" <unclosed").expect("write broken svg");

    // Album A artwork: vivid C-Pop Crimson-Magenta (`#E02E68`)
    let crimson_art = make_bmp(160, 160, &|x, y| {
        let fx = x as f32 / 160.0;
        let fy = y as f32 / 160.0;
        let r = (210.0 + 38.0 * (1.0 - fy)).clamp(0.0, 255.0) as u8;
        let g = (30.0 + 44.0 * fx).clamp(0.0, 255.0) as u8;
        let b = (88.0 + 62.0 * fy).clamp(0.0, 255.0) as u8;
        (r, g, b)
    });
    // Album B artwork: vivid Emerald-Teal (`#12A894`)
    let emerald_art = make_bmp(160, 160, &|x, y| {
        let fx = x as f32 / 160.0;
        let fy = y as f32 / 160.0;
        let r = (14.0 + 26.0 * fx).clamp(0.0, 255.0) as u8;
        let g = (155.0 + 60.0 * (1.0 - fy)).clamp(0.0, 255.0) as u8;
        let b = (135.0 + 70.0 * fx).clamp(0.0, 255.0) as u8;
        (r, g, b)
    });
    // Bright Warm Champagne-Gold cover for Lyrics airy-shadow test (makes dark halos glaringly obvious!)
    let champagne_art = make_bmp(160, 160, &|x, y| {
        let fx = x as f32 / 160.0;
        let fy = y as f32 / 160.0;
        let r = (214.0 + 32.0 * fx).clamp(0.0, 255.0) as u8;
        let g = (182.0 + 40.0 * (1.0 - fy)).clamp(0.0, 255.0) as u8;
        let b = (152.0 + 42.0 * fy).clamp(0.0, 255.0) as u8;
        (r, g, b)
    });

    // --------------------------------------------------------------------
    // PART A: Serde Backward-Compat, Clamping & 5-Language i18n Contract
    // --------------------------------------------------------------------
    let legacy_json = tmp_assets.join("legacy_v029.json");
    std::fs::write(&legacy_json, r#"{"storefront":"cn","liquid_glass_v2_migrated":true}"#)
        .expect("write legacy json");
    let legacy = AppSettings::load_from_paths(&[legacy_json]).expect("load legacy");
    assert_eq!(legacy.custom_bg_mode, CustomBgMode::Default);
    assert!(
        (legacy.custom_bg_dim - AppSettings::default().custom_bg_dim).abs() < 1e-4
            && (0.20..=0.50).contains(&legacy.custom_bg_dim)
    );
    assert!((legacy.custom_bg_blur - 0.0).abs() < 1e-3);

    let clamp_json = tmp_assets.join("clamp_custom_bg.json");
    std::fs::write(
        &clamp_json,
        r#"{"custom_bg_mode":"SolidColor","custom_bg_color":[20,60,120],"custom_bg_dim":4.2,"custom_bg_blur":-9.5,"liquid_glass_v2_migrated":true}"#,
    )
    .expect("write clamp json");
    let clamped = AppSettings::load_from_paths(&[clamp_json]).expect("load clamp");
    assert_eq!(clamped.custom_bg_mode, CustomBgMode::SolidColor);
    assert_eq!(clamped.custom_bg_color, [20, 60, 120]);
    assert!((clamped.custom_bg_dim - 0.85).abs() < 1e-4);
    assert!((clamped.custom_bg_blur - 0.0).abs() < 1e-4);

    for key in [
        "液态玻璃默认开启，在主界面与设置页的侧栏和浮层控件上实时折射背景；支持自定义纯色、图片、矢量 SVG 与动态背景。",
        "应用背景",
        "默认深黑",
        "纯色背景",
        "图片 / 矢量",
        "预设与自定义颜色",
        "背景压暗强度",
        "背景柔和模糊",
        "背景文件",
        "选择文件",
        "位图",
        "动图",
        "矢量 SVG",
        "动态 SVG",
        "视频",
        "支持 PNG / JPG / WebP / GIF / 静态与动态 SVG / MP4",
        "已应用自定义背景文件",
        "已恢复默认背景",
    ] {
        for lang in [
            ResolvedLang::ZhCn,
            ResolvedLang::ZhTw,
            ResolvedLang::En,
            ResolvedLang::Ja,
            ResolvedLang::Ko,
        ] {
            let tr = translate_ui_text_for(key, lang);
            assert!(!tr.is_empty(), "empty translation for {key} ({lang:?})");
            if lang == ResolvedLang::En {
                assert_ne!(tr.as_ref(), key, "missing EN translation for {key}");
                assert!(
                    !tr.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "untranslated CJK leaked into EN for {key}: {tr}"
                );
            }
        }
    }

    // --------------------------------------------------------------------
    // PART B: Popover Morph & Spring Physics Unit Proofs (#7 Spec Match)
    // --------------------------------------------------------------------
    {
        let target = RectF::new(920.0, 420.0, 336.0, 368.0);
        let anchor = RectF::new(1210.0, 800.0, 36.0, 36.0);
        let m08 = compute_popover_morph(target, anchor, 18.0, 0.08, false, false);
        let m25 = compute_popover_morph(target, anchor, 18.0, 0.25, false, false);
        let m55 = compute_popover_morph(target, anchor, 18.0, 0.55, false, false);
        let m_over = compute_popover_morph(target, anchor, 18.0, 1.045, false, false);
        let m100 = compute_popover_morph(target, anchor, 18.0, 1.0, false, false);
        let m_close_mid = compute_popover_morph(target, anchor, 18.0, 0.55, true, false);
        assert!(m08.rect.w < target.w * 0.45 && m08.rect.h < target.h * 0.45, "t=0.08 must start small near anchor");
        assert!(m08.radius > 18.0 || (m08.radius - m08.rect.w.min(m08.rect.h) * 0.5).abs() < 1.5, "t=0.08 must be droplet/pill shaped");
        assert!(m08.blur_boost > 5.0 && m100.blur_boost == 0.0, "blur_boost must ramp down cleanly");
        assert!(m25.rect.w > m08.rect.w && m55.rect.w > m25.rect.w, "popover must expand monotonically before overshoot");
        assert!(m_over.rect.w > target.w * 1.02 && m_over.rect.h > target.h * 1.02, "spring overshoot must NOT be clamped!");
        assert!(m_close_mid.content_alpha < 0.05 && m_close_mid.glass_alpha > 0.95, "close must fade text fast while glass droplet retracts");
        println!(
            "[QA-1-MATH] m08=({:.1}x{:.1},r={:.1},blur={:.1},ga={:.2},ca={:.2}) over=({:.1}x{:.1}) close@0.55=(ga={:.2},ca={:.2})",
            m08.rect.w, m08.rect.h, m08.radius, m08.blur_boost, m08.glass_alpha, m08.content_alpha,
            m_over.rect.w, m_over.rect.h, m_close_mid.glass_alpha, m_close_mid.content_alpha
        );
    }

    // --------------------------------------------------------------------
    // Spin up offscreen D2D+D3D11 1400x880 renderer for GPU + Pixel QA
    // --------------------------------------------------------------------
    unsafe extern "system" fn qa2_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightLiquidGlassV2JudgeHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(qa2_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Liquid Glass V2 Judge QA").as_ptr()),
            WS_POPUP,
            0,
            0,
            1400,
            880,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut r = D2DRenderer::new(hwnd, 1400, 880, 1.0).expect("D2DRenderer::new");
    assert!(r.has_gpu_liquid_glass(), "D3D11 HLSL LiquidGlassGpu must be active");

    // Pixel sampling helpers (BGRA layout)
    let luma_at = |buf: &[u8], w: u32, x: u32, y: u32| -> f32 {
        let i = ((y * w + x) * 4) as usize;
        0.0722 * (buf[i] as f32) + 0.7152 * (buf[i + 1] as f32) + 0.2126 * (buf[i + 2] as f32)
    };
    let avg_rgb = |buf: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32| -> (f32, f32, f32) {
        let mut sr = 0.0f64;
        let mut sg = 0.0f64;
        let mut sb = 0.0f64;
        let mut n = 0u64;
        for py in y0..y1 {
            for px in x0..x1 {
                let i = ((py * w + px) * 4) as usize;
                sb += buf[i] as f64;
                sg += buf[i + 1] as f64;
                sr += buf[i + 2] as f64;
                n += 1;
            }
        }
        let d = n.max(1) as f64;
        ((sr / d) as f32, (sg / d) as f32, (sb / d) as f32)
    };
    let diff_region_stats = |a: &[u8], b: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32| -> (u64, u64) {
        let mut sad = 0u64;
        let mut changed = 0u64;
        for py in y0..y1 {
            for px in x0..x1 {
                let i = ((py * w + px) * 4) as usize;
                let d = a[i].abs_diff(b[i]) as u64
                    + a[i + 1].abs_diff(b[i + 1]) as u64
                    + a[i + 2].abs_diff(b[i + 2]) as u64;
                sad += d;
                if d >= 6 {
                    changed += 1;
                }
            }
        }
        (sad, changed)
    };

    // --------------------------------------------------------------------
    // PART C (Category 5a): Strictly VERTICAL Top & Bottom Specular Highlights
    // --------------------------------------------------------------------
    {
        r.set_liquid_glass_tuning(LiquidGlassTuning::default());
        r.set_glass_refraction_blend(1.0);
        r.pending_capture_path = Some(out_dir.join("qa_5a_vertical_specular_bench.png"));
        r.begin_draw(Color::rgb(16, 17, 22));
        r.fill_rect(RectF::new(0.0, 0.0, 1400.0, 880.0), Color::rgb(16, 17, 22));
        // Uniform subtle grid below so refraction & specular rim stand out cleanly
        r.begin_glass_backdrop_snapshot_strips_ex(false, 880.0, 0.0, None, BACKDROP_DIRTY_ALL);
        let pill = RectF::new(140.0, 120.0, 620.0, 74.0);
        r.draw_liquid_glass(pill, 37.0, 18.0, Theme::GLASS_REGULAR_FILL, Theme::GLASS_RIM_LIGHT, false);
        r.draw_text("Strictly Vertical Top & Bottom Specular Pill", pill.inset(24.0, 0.0), 17.0, 600, Theme::TEXT_PRIMARY, TextAlign::Left, true, false);
        let card = RectF::new(140.0, 260.0, 420.0, 340.0);
        r.draw_liquid_glass(card, 22.0, 20.0, Color::rgba(22, 24, 30, 0.44), Theme::GLASS_RIM_LIGHT, false);
        r.draw_text("Popover Card — Quiet Vertical Sides", RectF::new(168.0, 390.0, 364.0, 28.0), 16.0, 600, Theme::TEXT_PRIMARY, TextAlign::Center, true, false);
        let btn = RectF::new(860.0, 126.0, 62.0, 62.0);
        r.draw_liquid_glass_floating_button(btn, 31.0, GlassBtnVariant::Regular, false, false, (0.0, 0.0), false);
        r.end_glass_backdrop_snapshot();
        r.end_window_draw_and_present(0.0, true, 0);

        let (w_b, _, buf) = r.readback_backbuffer_bgra().expect("readback spec");
        // Measure peak rim luminance along Card's Top, Bottom, Left, Right mid-edges + TL/TR symmetry
        let max_luma_box = |x0: u32, y0: u32, x1: u32, y1: u32| -> f32 {
            let mut m = 0.0f32;
            for py in y0..y1 {
                for px in x0..x1 {
                    m = m.max(luma_at(&buf, w_b, px, py));
                }
            }
            m
        };
        let top_rim = max_luma_box(330, 258, 370, 266);
        let bot_rim = max_luma_box(330, 594, 370, 602);
        let left_rim = max_luma_box(138, 410, 146, 450);
        let right_rim = max_luma_box(554, 410, 562, 450);
        let tl_corner = max_luma_box(144, 260, 168, 284);
        let tr_corner = max_luma_box(532, 260, 556, 284);
        let pill_top = max_luma_box(430, 118, 470, 125);
        let pill_bot = max_luma_box(430, 189, 470, 196);
        let pill_left = max_luma_box(138, 150, 146, 164);
        let pill_right = max_luma_box(754, 150, 762, 164);
        println!(
            "[QA-5A-SPECULAR] card(top={top_rim:.1}, bot={bot_rim:.1}, left={left_rim:.1}, right={right_rim:.1}, TL={tl_corner:.1}, TR={tr_corner:.1}) pill(top={pill_top:.1}, bot={pill_bot:.1}, left={pill_left:.1}, right={pill_right:.1})"
        );
        assert!(
            top_rim > left_rim + 15.0 && top_rim > right_rim + 15.0,
            "Card top rim ({top_rim:.1}) must be strongly brighter than quiet left ({left_rim:.1}) & right ({right_rim:.1}) sides"
        );
        assert!(
            bot_rim > left_rim + 12.0 && bot_rim > right_rim + 12.0,
            "Card bottom rim ({bot_rim:.1}) must be strongly brighter than quiet left ({left_rim:.1}) & right ({right_rim:.1}) sides"
        );
        assert!(
            (tl_corner - tr_corner).abs() < 6.0,
            "Specular highlight must be horizontally symmetric (NOT 45-deg diagonal): TL={tl_corner:.1}, TR={tr_corner:.1}"
        );
        assert!(
            pill_top > pill_left + 12.0 && pill_bot > pill_right + 12.0,
            "Pill top/bottom rims must strongly exceed quiet left/right caps"
        );
    }

    // --------------------------------------------------------------------
    // Prepare Rich Realistic AppUi Fixture (Home albums + Queue + Output Devices + Lyrics)
    // --------------------------------------------------------------------
    let crimson_url = "qa://album/crimson_cpop".to_string();
    let emerald_url = "qa://album/emerald_spin".to_string();
    let champagne_url = "qa://album/champagne_nowplaying".to_string();
    assert!(r.insert_artwork_bytes(crimson_url.clone(), &crimson_art, true));
    assert!(r.insert_artwork_bytes(emerald_url.clone(), &emerald_art, true));
    assert!(r.insert_artwork_bytes(champagne_url.clone(), &champagne_art, true));
    let pal_crimson = r.get_artwork_palette(&crimson_url).expect("crimson palette");
    let pal_emerald = r.get_artwork_palette(&emerald_url).expect("emerald palette");
    println!("[QA-2-PALETTE] crimson={pal_crimson:?} emerald={pal_emerald:?}");

    let make_track = |id: &str, name: &str, artist: &str, album: &str, art: &str| AgentTrackInput {
        id: id.to_string(),
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: album.to_string(),
        duration_sec: 224.0,
        artwork_url: Some(art.to_string()),
        ..Default::default()
    };

    let mut ui = AppUi::new(0);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_style = LiquidGlassStyle::Auto;
    ui.sidebar_open_spring.snap(1.0);
    ui.route = PageRoute::Home;
    ui.smtc = SmtcState {
        active: true,
        title: "Continuous Feedback".to_string(),
        artist: "Lenire".to_string(),
        album: "Refraction Studies (Hi-Res)".to_string(),
        status: "Playing".to_string(),
        position_sec: 74.0,
        duration_sec: 215.0,
        artwork_url: Some(champagne_url.clone()),
        backend_mode: "native".to_string(),
        ..Default::default()
    };
    ui.hybrid_queue = vec![
        make_track("qa1", "网络热播：C-Pop", "Apple Music C-Pop", "C-Pop", &crimson_url),
        make_track("qa2", "Spin Emerald Nights", "Midnight Groove", "Spin Emerald", &emerald_url),
        make_track("qa3", "Continuous Feedback", "Lenire", "Refraction Studies", &champagne_url),
        make_track("qa4", "Liquid Glass Overture", "Spatial Ensemble", "Glass", &crimson_url),
    ];
    ui.hybrid_queue_active = true;
    ui.devices = vec![
        AudioOutputDevice {
            id: "dev_default".to_string(),
            name: "Studio Reference DAC (WASAPI 96kHz)".to_string(),
            is_default: true,
            sample_rate: 96_000,
            bit_depth: 24,
            channels: 2,
            format_tag: "PCM 24-bit".to_string(),
            spatial_audio_active: false,
        },
        AudioOutputDevice {
            id: "dev_hp".to_string(),
            name: "AirPods Max (Spatial Audio)".to_string(),
            is_default: false,
            sample_rate: 48_000,
            bit_depth: 24,
            channels: 2,
            format_tag: "Float32".to_string(),
            spatial_audio_active: true,
        },
    ];
    let qa_cards = vec![
        MediaCardItem {
            id: "alb_crimson".to_string(),
            kind: "albums".to_string(),
            title: "网络热播：C-Pop".to_string(),
            subtitle: "Apple Music C-Pop".to_string(),
            artwork_url: Some(crimson_url.clone()),
            ..Default::default()
        },
        MediaCardItem {
            id: "alb_emerald".to_string(),
            kind: "albums".to_string(),
            title: "Spin Emerald".to_string(),
            subtitle: "Electronic Essentials".to_string(),
            artwork_url: Some(emerald_url.clone()),
            ..Default::default()
        },
        MediaCardItem {
            id: "alb_champagne".to_string(),
            kind: "albums".to_string(),
            title: "Refraction Studies".to_string(),
            subtitle: "Lenire".to_string(),
            artwork_url: Some(champagne_url.clone()),
            ..Default::default()
        },
        MediaCardItem {
            id: "alb_crimson_2".to_string(),
            kind: "albums".to_string(),
            title: "Hot Hits Crimson".to_string(),
            subtitle: "Editorial Picks".to_string(),
            artwork_url: Some(crimson_url.clone()),
            ..Default::default()
        },
        MediaCardItem {
            id: "alb_emerald_2".to_string(),
            kind: "albums".to_string(),
            title: "Happy Teal Waves".to_string(),
            subtitle: "Chillout Mix".to_string(),
            artwork_url: Some(emerald_url.clone()),
            ..Default::default()
        },
    ];
    ui.home_albums = qa_cards.clone();
    ui.home_playlists = qa_cards.clone();
    ui.lib_cards.insert("recent".to_string(), qa_cards);
    ui.current_lyrics = parse_lrc_lyrics(
        "[00:68.00]Light bends through curved crystal glass\n[00:72.00]Every edge captures the color below\n[00:78.00]Chromatic dispersion softly glows\n[00:84.00]Weightless shadows float on warm aurora\n",
        None,
        "qa_v2_lyr",
    );
    ui.current_lyrics_key = "qa_v2_lyr".to_string();

    // Pre-populate cached ContainerDetailData for Album A (Crimson) & Album B (Emerald)
    let detail_crimson = Arc::new(ContainerDetailData {
        id: "alb_crimson".to_string(),
        kind: "albums".to_string(),
        title: "网络热播：C-Pop".to_string(),
        subtitle: "Apple Music C-Pop · 2026".to_string(),
        description: "多姿多彩的旋律与热播新曲，展现根据专辑封面的深邃丝绒色彩背景展开效果。".to_string(),
        artwork_url: Some(crimson_url.clone()),
        motion_video_url: None,
        tracks: ui.hybrid_queue.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    let detail_emerald = Arc::new(ContainerDetailData {
        id: "alb_emerald".to_string(),
        kind: "albums".to_string(),
        title: "Spin Emerald".to_string(),
        subtitle: "Electronic Essentials · 2026".to_string(),
        description: "翡翠碧绿专辑背景验证：色彩由真实封面调色板实时提取，绝非静态硬编码色值。".to_string(),
        artwork_url: Some(emerald_url.clone()),
        motion_video_url: None,
        tracks: ui.hybrid_queue.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    let key_crimson = AppUi::detail_cache_key_for_route(
        ui.settings.playback_backend,
        &PageRoute::ContainerDetail {
            kind: "albums".to_string(),
            id: "alb_crimson".to_string(),
            title_hint: "网络热播：C-Pop".to_string(),
        },
    )
    .unwrap();
    let key_emerald = AppUi::detail_cache_key_for_route(
        ui.settings.playback_backend,
        &PageRoute::ContainerDetail {
            kind: "albums".to_string(),
            id: "alb_emerald".to_string(),
            title_hint: "Spin Emerald".to_string(),
        },
    )
    .unwrap();
    ui.detail_mem_cache.insert(key_crimson, (detail_crimson, Instant::now()));
    ui.detail_mem_cache.insert(key_emerald, (detail_emerald, Instant::now()));

    // Warm Home frame to populate MiniPlayer button anchors!
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);

    // --------------------------------------------------------------------
    // PART D (Category 5b): Left Sidebar Zero-Banding Smoothness Check
    // --------------------------------------------------------------------
    {
        // Give sidebar rich dark-violet/crimson palette glow to stress-test 8-bit banding!
        ui.lyrics_view.smooth_palette = pal_crimson;
        r.pending_capture_path = Some(out_dir.join("qa_5b_sidebar_smoothness.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (w_b, _, buf) = r.readback_backbuffer_bgra().expect("readback sidebar");
        // Scan clean lower-left empty sidebar region (x=28..196, y=655..810 — below playlists & above account footer!)
        let mut max_step = 0u8;
        let mut one_lsb_transitions = 0u64;
        let mut total_steps = 0u64;
        for py in 655..810 {
            for px in 28..195 {
                let i0 = ((py * w_b + px) * 4) as usize;
                let i1 = ((py * w_b + px + 1) * 4) as usize;
                for c in 0..3 {
                    let d = buf[i0 + c].abs_diff(buf[i1 + c]);
                    if d > max_step {
                        max_step = d;
                    }
                    if d == 1 {
                        one_lsb_transitions += 1;
                    }
                    total_steps += 1;
                }
            }
        }
        let dither_ratio = (one_lsb_transitions as f64) / (total_steps.max(1) as f64);
        println!(
            "[QA-5B-SIDEBAR] empty-gradient max_step={max_step} LSB, 1-LSB dither_ratio={:.3}",
            dither_ratio
        );
        assert!(
            max_step <= 4,
            "Left sidebar empty gradient must have ZERO staircase banding cliffs (max_step={max_step})"
        );
        assert!(
            dither_ratio > 0.05,
            "Left sidebar must show active spatial micro-dither breaking up 8-bit bands (ratio={dither_ratio:.4})"
        );
    }

    // --------------------------------------------------------------------
    // PART E (Category 1): Popover (`Queue`/`More`), Context Menu & Modal Fluid Animations
    // --------------------------------------------------------------------
    {
        // Step 1: Queue Popover Open Sequence (real spring stepping from ToggleQueuePopover!)
        ui.execute_action(UiAction::ToggleQueuePopover);
        assert!(ui.show_queue_popover);
        assert!(ui.has_active_ui_motion(), "opening Queue popover must wake UI motion loop");

        let mut max_spring_val = 0.0f32;
        let mut captured_open_08 = false;
        let mut captured_open_25 = false;
        let mut captured_open_55 = false;
        let mut buf_open_08 = Vec::new();
        let mut buf_open_55 = Vec::new();

        for step_i in 0..42 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
            let v = ui.queue_popover_open_spring.value;
            if v > max_spring_val {
                max_spring_val = v;
            }
            if !captured_open_08 && v >= 0.05 {
                r.pending_capture_path = Some(out_dir.join("qa_1a_queue_open_t08.png"));
                ui.step_and_render_ex(&mut r, 0.001, false);
                buf_open_08 = r.readback_backbuffer_bgra().expect("rb").2;
                captured_open_08 = true;
            } else if !captured_open_25 && v >= 0.25 {
                r.pending_capture_path = Some(out_dir.join("qa_1b_queue_open_t25.png"));
                ui.step_and_render_ex(&mut r, 0.001, false);
                captured_open_25 = true;
            } else if !captured_open_55 && v >= 0.55 {
                r.pending_capture_path = Some(out_dir.join("qa_1c_queue_open_t55.png"));
                ui.step_and_render_ex(&mut r, 0.001, false);
                buf_open_55 = r.readback_backbuffer_bgra().expect("rb").2;
                captured_open_55 = true;
            }
            if step_i == 41 {
                r.pending_capture_path = Some(out_dir.join("qa_1d_queue_open_t100.png"));
                ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
            }
        }
        let (w_b, _, buf_open_100) = r.readback_backbuffer_bgra().expect("rb settled");
        assert!(captured_open_08 && captured_open_25 && captured_open_55, "must traverse t=0.08, 0.25, 0.55 during open");
        assert!(
            max_spring_val > 1.02,
            "Queue popover open spring must have lively iPadOS overshoot > 1.02 (got {max_spring_val:.4})"
        );
        let (d_08_55, c_08_55) = diff_region_stats(&buf_open_08, &buf_open_55, w_b, 600, 350, 1280, 820);
        let (d_55_100, c_55_100) = diff_region_stats(&buf_open_55, &buf_open_100, w_b, 600, 350, 1280, 820);
        assert!(c_08_55 > 4000 && c_55_100 > 2000, "multi-frame open must visibly morph across pixels");

        // Step 2: Queue Popover Animated Close (must NOT instantly pop out!)
        ui.execute_action(UiAction::ToggleQueuePopover);
        assert!(!ui.show_queue_popover);
        assert!(ui.has_active_ui_motion(), "closing Queue popover must stay alive for animated suck-back!");
        let mut captured_close_mid = false;
        let mut buf_close_mid = Vec::new();
        for _ in 0..32 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
            let v = ui.queue_popover_open_spring.value;
            if !captured_close_mid && v <= 0.62 && v >= 0.22 {
                r.pending_capture_path = Some(out_dir.join("qa_1e_queue_close_mid.png"));
                ui.step_and_render_ex(&mut r, 0.001, false);
                buf_close_mid = r.readback_backbuffer_bgra().expect("rb close mid").2;
                captured_close_mid = true;
            }
        }
        let (_, _, buf_closed) = r.readback_backbuffer_bgra().expect("rb closed");
        assert!(captured_close_mid, "closing Queue popover must render mid-retract droplet frame!");
        let (d_mid_closed, c_mid_closed) = diff_region_stats(&buf_close_mid, &buf_closed, w_b, 600, 350, 1280, 820);
        assert!(
            c_mid_closed > 2000,
            "mid-close frame must still draw retracting glass droplet (changed={c_mid_closed})"
        );
        assert!(
            ui.queue_popover_open_spring.value <= 0.015,
            "Queue popover close spring must settle cleanly to idle"
        );

        // Step 3: More Popover Open + Close
        ui.execute_action(UiAction::ToggleMorePopover);
        for _ in 0..10 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        assert!(ui.more_popover_open_spring.value > 0.5);
        ui.execute_action(UiAction::ToggleMorePopover);
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert!(ui.more_popover_open_spring.value > 0.3, "More popover must animate closed");
        for _ in 0..30 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }

        // Step 4: Context Menu Open + Mid-Morph + Settled + Animated Close
        ui.execute_action(UiAction::OpenTrackContextMenu {
            track: ui.hybrid_queue[0].clone(),
            anchor: RectF::new(820.0, 220.0, 32.0, 32.0),
        });
        for _ in 0..6 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_1f_context_menu_open_mid.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        for _ in 0..24 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_1g_context_menu_settled.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_cm_open) = r.readback_backbuffer_bgra().expect("rb cm open");
        ui.execute_action(UiAction::CloseContextMenu);
        assert!(ui.context_menu.is_none());
        for _ in 0..4 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        let (_, _, buf_cm_closing) = r.readback_backbuffer_bgra().expect("rb cm closing");
        for _ in 0..28 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        let (_, _, buf_cm_closed) = r.readback_backbuffer_bgra().expect("rb cm closed");
        let (_, c_cm_closing) = diff_region_stats(&buf_cm_closing, &buf_cm_closed, w_b, 560, 180, 1080, 620);
        assert!(c_cm_closing > 1500, "Context Menu must animate close cleanly (changed={c_cm_closing})");
        let (_, _) = (d_08_55, d_55_100);
        let (_, _) = (d_mid_closed, buf_cm_open);

        // Step 5: Floating Modal (WhatsNew) Open + Animated Close
        ui.whats_new_modal = Some(WhatsNewModalState {
            version: "0.3.0".to_string(),
            summary_lines: vec![
                "新增液态玻璃灵动弹窗与专辑背景色彩展开动效".to_string(),
                "支持自定义纯色、位图、矢量与动态 SVG 背景".to_string(),
            ],
        });
        ui.whats_new_modal_open_spring = am_light_lib::lyrics::Spring1D::new(0.0, 1.0, 300.0, 26.0);
        ui.whats_new_modal_open_spring.target = 1.0;
        for _ in 0..28 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_1h_modal_settled.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        ui.execute_action(UiAction::DismissWhatsNewModal);
        for _ in 0..4 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        assert!(ui.whats_new_modal_open_spring.value > 0.15, "Modal must animate close smoothly");
        for _ in 0..32 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        println!(
            "[QA-1-POPUPS] queue_peak={max_spring_val:.4}, open_diff=({c_08_55},{c_55_100}), close_mid_diff={c_mid_closed}, cm_close_diff={c_cm_closing}"
        );
    }

    // --------------------------------------------------------------------
    // PART F (Category 2): Album Click -> Expanding Album-Color Background (Open + Back + 2 Real Albums!)
    // --------------------------------------------------------------------
    {
        ui.route = PageRoute::Home;
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_home_sb) = r.readback_backbuffer_bgra().expect("rb home sb");
        let sb_rgb_before = avg_rgb(&buf_home_sb, 1400, 40, 620, 180, 760);

        // Click Crimson Album Card at (620, 340, 180, 180)
        ui.execute_action(UiAction::OpenContainerFromCard {
            kind: "albums".to_string(),
            id: "alb_crimson".to_string(),
            title_hint: "网络热播：C-Pop".to_string(),
            artwork_url: Some(crimson_url.clone()),
            motion_video_url: None,
            card_rect: RectF::new(620.0, 340.0, 180.0, 180.0),
            card_radius: 14.0,
        });
        assert!(ui.album_bg_expand.is_some());
        // Snap exact keyframes t = 0.10, 0.35, 0.70, 1.0 (while also verifying spring advances naturally!)
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert!(ui.album_bg_expand_spring.value > 0.02, "album_bg_expand_spring must advance on step");

        let mut buf_t10 = Vec::new();
        let mut buf_t100_crimson = Vec::new();
        for (tag, tv) in [
            ("qa_2a_album_crimson_t10.png", 0.10f32),
            ("qa_2b_album_crimson_t35.png", 0.35f32),
            ("qa_2c_album_crimson_t70.png", 0.70f32),
            ("qa_2d_album_crimson_t100.png", 1.00f32),
        ] {
            ui.album_bg_expand_spring.snap(tv);
            r.pending_capture_path = Some(out_dir.join(tag));
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
            if (tv - 0.10).abs() < 0.01 {
                buf_t10 = r.readback_backbuffer_bgra().expect("rb t10").2;
            }
            if (tv - 1.00).abs() < 0.01 {
                buf_t100_crimson = r.readback_backbuffer_bgra().expect("rb t100").2;
            }
        }
        // Check corner far outside origin_rect at t=0.10 vs t=1.00 (x=1180..1360, y=680..800)
        let far_t10 = avg_rgb(&buf_t10, 1400, 1180, 680, 1360, 780);
        let far_t100 = avg_rgb(&buf_t100_crimson, 1400, 1180, 680, 1360, 780);
        let center_t100_crimson = avg_rgb(&buf_t100_crimson, 1400, 960, 120, 1340, 260);
        let sb_rgb_after = avg_rgb(&buf_t100_crimson, 1400, 40, 620, 180, 760);
        // Verify the expanding backdrop sits strictly BELOW Detail hero text (never clipping/obscuring
        // hero title text at (540..780, 80..140) while the partial crimson sheet expands at t=0.10!)
        let top_outside_t10 = avg_rgb(&buf_t10, 1400, 540, 80, 780, 140);
        let top_outside_luma =
            0.2126 * top_outside_t10.0 + 0.7152 * top_outside_t10.1 + 0.0722 * top_outside_t10.2;
        assert!(
            top_outside_luma > 20.0 && far_t10.0 < 20.0,
            "Detail header text must stay unclipped above the bottom-Z expanding backdrop at t=0.10 (top_outside_luma={top_outside_luma:.1}, far_t10={far_t10:?})"
        );

        // NavigateBack -> smooth retracting album-color sheet!
        ui.execute_action(UiAction::NavigateBack);
        assert!(ui.album_bg_expand.as_ref().is_some_and(|ab| ab.is_closing));
        ui.album_bg_expand_spring.snap(0.45);
        r.pending_capture_path = Some(out_dir.join("qa_2e_album_crimson_back_t45.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        for _ in 0..35 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        assert!(ui.album_bg_expand.is_none(), "NavigateBack album retract must clear when settled");

        // Now open Album B (Emerald-Teal) and verify REAL extracted album color shift!
        ui.execute_action(UiAction::OpenContainerFromCard {
            kind: "albums".to_string(),
            id: "alb_emerald".to_string(),
            title_hint: "Spin Emerald".to_string(),
            artwork_url: Some(emerald_url.clone()),
            motion_video_url: None,
            card_rect: RectF::new(840.0, 340.0, 180.0, 180.0),
            card_radius: 14.0,
        });
        ui.album_bg_expand_spring.snap(1.0);
        for _ in 0..18 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_2f_album_emerald_t100.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_t100_emerald) = r.readback_backbuffer_bgra().expect("rb emerald");
        let center_t100_emerald = avg_rgb(&buf_t100_emerald, 1400, 960, 120, 1340, 260);

        println!(
            "[QA-2-ALBUM] far_t10={far_t10:?} far_t100={far_t100:?} crimson_bg={center_t100_crimson:?} emerald_bg={center_t100_emerald:?} sb_before={sb_rgb_before:?} sb_after={sb_rgb_after:?}"
        );
        assert!(
            far_t100.0 > far_t10.0 + 14.0,
            "Expanding crimson backdrop must grow outward from origin_rect to fill far viewport corner"
        );
        assert!(
            center_t100_crimson.0 > center_t100_crimson.1 + 18.0,
            "Crimson album backdrop must derive warm crimson-magenta hue (got {center_t100_crimson:?})"
        );
        assert!(
            center_t100_emerald.1 > center_t100_emerald.0 + 14.0,
            "Emerald album backdrop must derive cool emerald-teal hue (got {center_t100_emerald:?})"
        );
        assert!(
            sb_rgb_after.0 > sb_rgb_before.0 + 6.0,
            "Left sidebar must smoothly pick up album-derived crimson tint (before={sb_rgb_before:?}, after={sb_rgb_after:?})"
        );
        ui.execute_action(UiAction::Navigate(PageRoute::Home));
        ui.album_bg_expand = None;
        ui.album_bg_expand_spring.snap(0.0);
        for _ in 0..18 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
    }

    // --------------------------------------------------------------------
    // PART G (Category 3): Custom Solid Color + Bitmap (Dim & Blur) + Animated SVG + Corrupt SVG
    // --------------------------------------------------------------------
    {
        // (a) Custom Solid Color
        ui.execute_action(UiAction::SetCustomBgMode(CustomBgMode::SolidColor));
        ui.execute_action(UiAction::SetCustomBgColor([28, 74, 142]));
        ui.settings.custom_bg_dim = 0.22;
        r.pending_capture_path = Some(out_dir.join("qa_3a_custom_solid_home.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_solid) = r.readback_backbuffer_bgra().expect("rb solid");
        let solid_rgb = avg_rgb(&buf_solid, 1400, 520, 68, 1300, 140);
        assert!(
            solid_rgb.2 > solid_rgb.0 + 22.0,
            "Custom SolidColor [28,74,142] must paint sapphire-blue backdrop (got {solid_rgb:?})"
        );

        // (b) Custom Static Bitmap + Dim & Blur Controls
        ui.settings.custom_bg_mode = CustomBgMode::CustomMedia;
        ui.settings.custom_bg_path = bmp_bg_path.to_string_lossy().to_string();
        ui.settings.custom_bg_dim = 0.20;
        ui.settings.custom_bg_blur = 0.0;
        r.pending_capture_path = Some(out_dir.join("qa_3b_custom_bmp_sharp.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_bmp_sharp) = r.readback_backbuffer_bgra().expect("rb bmp sharp");
        assert_eq!(r.loaded_custom_bg_media_kind(), CustomBgMediaKind::StaticImage);

        // Measure spatial high-frequency edge energy on sharp vs blurred bitmap (empty top-right canvas band)
        let edge_energy = |buf: &[u8], x0: u32, y0: u32, x1: u32, y1: u32| -> f64 {
            let mut e = 0.0f64;
            let mut n = 0u64;
            for py in y0..y1 {
                for px in x0..x1 {
                    let a = luma_at(buf, 1400, px, py);
                    let b = luma_at(buf, 1400, px + 1, py);
                    e += (a - b).abs() as f64;
                    n += 1;
                }
            }
            e / (n.max(1) as f64)
        };
        let sharp_luma = {
            let c = avg_rgb(&buf_bmp_sharp, 1400, 520, 68, 1300, 140);
            0.2126 * c.0 + 0.7152 * c.1 + 0.0722 * c.2
        };
        let sharp_edge = edge_energy(&buf_bmp_sharp, 520, 68, 1298, 140);

        ui.settings.custom_bg_dim = 0.68;
        ui.settings.custom_bg_blur = 16.0;
        r.pending_capture_path = Some(out_dir.join("qa_3c_custom_bmp_dim_blur.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_bmp_blur) = r.readback_backbuffer_bgra().expect("rb bmp blur");
        let blur_luma = {
            let c = avg_rgb(&buf_bmp_blur, 1400, 520, 68, 1300, 140);
            0.2126 * c.0 + 0.7152 * c.1 + 0.0722 * c.2
        };
        let blur_edge = edge_energy(&buf_bmp_blur, 520, 68, 1298, 140);
        assert!(
            blur_luma < sharp_luma * 0.65,
            "Increasing dimming 0.20->0.68 must darken backdrop (sharp={sharp_luma:.1}, dim={blur_luma:.1})"
        );
        assert!(
            blur_edge < sharp_edge * 0.60,
            "Increasing blur 0->16 DIP must measurably soften high-frequency edges (sharp={sharp_edge:.2}, blur={blur_edge:.2})"
        );

        // (c) Animated Vector SVG (`t = 0.0s` vs `t = 0.5s` pixel diff > 0!)
        let svg_cfg = CustomBgConfig {
            mode: CustomBgMode::CustomMedia,
            color_rgb: [18, 22, 32],
            media_path: svg_anim_path.to_string_lossy().to_string(),
            dim: 0.22,
            blur_dip: 0.0,
            ..Default::default()
        };
        let full_area = RectF::new(0.0, 0.0, 1400.0, 880.0);
        r.pending_capture_path = Some(out_dir.join("qa_3d_animated_svg_t0.png"));
        r.begin_draw(Color::rgb(8, 8, 10));
        assert!(r.draw_custom_background_at_time(full_area, &svg_cfg, 0.0, false));
        r.end_window_draw_and_present(0.0, true, 0);
        let (_, _, buf_svg_t0) = r.readback_backbuffer_bgra().expect("rb svg t0");
        assert_eq!(r.loaded_custom_bg_media_kind(), CustomBgMediaKind::AnimatedSvg);
        assert!(r.has_active_custom_bg_animation(&svg_cfg, false));
        assert!(!r.has_active_custom_bg_animation(&svg_cfg, true), "reduce_motion must pause animated SVG");

        r.pending_capture_path = Some(out_dir.join("qa_3e_animated_svg_t500ms.png"));
        r.begin_draw(Color::rgb(8, 8, 10));
        assert!(r.draw_custom_background_at_time(full_area, &svg_cfg, 0.5, false));
        r.end_window_draw_and_present(0.0, true, 0);
        let (_, _, buf_svg_t5) = r.readback_backbuffer_bgra().expect("rb svg t5");
        let (svg_sad, svg_changed) = diff_region_stats(&buf_svg_t0, &buf_svg_t5, 1400, 100, 100, 1300, 780);
        assert!(
            svg_changed > 20_000 && svg_sad > 500_000,
            "Animated SVG must visibly animate between t=0.0s and t=0.5s (changed={svg_changed}, sad={svg_sad})"
        );

        // Also test malformed SVG degrades safely with zero panic & zero D2D errors
        let broken_cfg = CustomBgConfig {
            mode: CustomBgMode::CustomMedia,
            media_path: svg_broken_path.to_string_lossy().to_string(),
            ..Default::default()
        };
        r.begin_draw(Color::rgb(8, 8, 10));
        let _ = r.draw_custom_background_at_time(full_area, &broken_cfg, 0.0, false);
        r.end_window_draw_and_present(0.0, true, 0);

        println!(
            "[QA-3-CUSTOMBG] solid_rgb={solid_rgb:?}, bmp(luma {sharp_luma:.1}->{blur_luma:.1}, edge {sharp_edge:.2}->{blur_edge:.2}), svg_anim(changed={svg_changed}, sad={svg_sad})"
        );
    }

    // --------------------------------------------------------------------
    // PART H (Category 4): Settings Page Live Dynamic Liquid Glass (Top Bar + MiniPlayer + Output Device Popover + Section 4 Cards!)
    // --------------------------------------------------------------------
    {
        ui.execute_action(UiAction::Navigate(PageRoute::Settings));
        assert!(!ui.glass_off(), "Settings page must have dynamic Liquid Glass ON");
        // Warm page_transition so Settings cards render at 100% settled opacity
        for _ in 0..18 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }

        // 1. Settings with Default obsidian background scrolled to Section 4
        ui.settings.custom_bg_mode = CustomBgMode::Default;
        ui.scroll_y = 1040.0;
        ui.scroll_target_y = 1040.0;
        ui.mouse_pos = (-100.0, -100.0);
        r.pending_capture_path = Some(out_dir.join("qa_4a_settings_obsidian_sec4.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_set_obs) = r.readback_backbuffer_bgra().expect("rb set obs");

        // 2. Settings with Custom SolidColor mode showing ALL Section 4 color swatches + RGB sliders + dimming + bottom controls (zero clipping!)
        ui.settings.custom_bg_mode = CustomBgMode::SolidColor;
        ui.settings.custom_bg_color = [34, 86, 152];
        ui.settings.custom_bg_dim = 0.25;
        ui.scroll_y = 1160.0;
        ui.scroll_target_y = 1160.0;
        r.pending_capture_path = Some(out_dir.join("qa_4b_settings_solid_sec4.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        ui.scroll_y = 1520.0;
        ui.scroll_target_y = 1520.0;
        r.pending_capture_path = Some(out_dir.join("qa_4e_settings_solid_sec4_bottom.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);

        // 3. Settings with vivid Custom Animated SVG background + Output Device Liquid Glass Popover OPEN!
        ui.settings.custom_bg_mode = CustomBgMode::CustomMedia;
        ui.settings.custom_bg_path = svg_anim_path.to_string_lossy().to_string();
        ui.settings.custom_bg_dim = 0.26;
        ui.settings.custom_bg_blur = 4.0;
        ui.scroll_y = 1160.0;
        ui.scroll_target_y = 1160.0;
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_set_vivid) = r.readback_backbuffer_bgra().expect("rb set vivid");

        // Quantitative refraction proof on Settings page: MiniPlayer capsule (y=808..860) MUST measurably refract vivid background!
        let (mini_sad, mini_changed) = diff_region_stats(&buf_set_obs, &buf_set_vivid, 1400, 480, 810, 1140, 862);
        // Also check Top Bar glass area (y=12..46)
        let (top_sad, top_changed) = diff_region_stats(&buf_set_obs, &buf_set_vivid, 1400, 250, 12, 1380, 46);
        assert!(
            mini_changed > 4000 && mini_sad > 50_000,
            "Settings Floating MiniPlayer must visibly refract live Settings backdrop (changed={mini_changed}, sad={mini_sad})"
        );
        assert!(
            top_changed > 800 && top_sad > 10_000,
            "Settings Top Bar Liquid Glass controls must visibly refract live Settings backdrop (changed={top_changed}, sad={top_sad})"
        );

        // Open Output Device Popover on Settings page (scrolled to top where device row sits)
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        ui.execute_action(UiAction::ToggleOutputDevicePopover);
        for _ in 0..28 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_4c_settings_svg_output_popover.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        // Also capture Section 4 in CustomMedia mode (showing File Picker + `动态 SVG` badge + dimming + blur sliders!)
        ui.execute_action(UiAction::CloseOutputDevicePopover);
        for _ in 0..30 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        ui.scroll_y = 1140.0;
        ui.scroll_target_y = 1140.0;
        r.pending_capture_path = Some(out_dir.join("qa_4d_settings_media_sec4.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);

        println!(
            "[QA-4-SETTINGS-GLASS] mini_refract=(changed={mini_changed}, sad={mini_sad}), top_refract=(changed={top_changed}, sad={top_sad})"
        );
    }

    // --------------------------------------------------------------------
    // PART I (Category 5c): Lyrics Page Airy Shadows (Cover + Top/Bottom-Right Glass Controls)
    // --------------------------------------------------------------------
    {
        ui.settings.custom_bg_mode = CustomBgMode::Default;
        ui.route = PageRoute::Home;
        ui.show_lyrics_overlay = true;
        ui.lyrics_open_spring.snap(1.0);
        ui.mouse_pos = (64.0, 30.0); // show top-left/top-right floating glass controls cleanly
        // Warm several frames so aurora palette settles onto warm champagne cover
        for _ in 0..10 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        r.pending_capture_path = Some(out_dir.join("qa_5c_lyrics_airy_shadows.png"));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let (_, _, buf_lyr) = r.readback_backbuffer_bgra().expect("rb lyrics");

        // Also directly measure `draw_soft_cover_shadow` over a bright uniform aurora canvas (`rgb(112, 96, 82)`)
        // so we get an exact detrended shadow profile matching `@video-analyst` #7!
        r.begin_draw(Color::rgb(112, 96, 82));
        r.fill_rect(RectF::new(0.0, 0.0, 1400.0, 880.0), Color::rgb(112, 96, 82));
        let test_cov = RectF::new(200.0, 220.0, 326.0, 326.0);
        r.draw_soft_cover_shadow(test_cov, 16.0, 8.0, 12.0, 0.14);
        r.fill_rounded_rect(test_cov, 16.0, Color::rgb(228, 204, 180));
        r.end_window_draw_and_present(0.0, true, 0);
        let (_, _, buf_sh) = r.readback_backbuffer_bgra().expect("rb cover shadow bench");

        let bg_ref = luma_at(&buf_sh, 1400, 900, 400);
        let above_2 = luma_at(&buf_sh, 1400, 363, 217);
        let below_2 = luma_at(&buf_sh, 1400, 363, 548);
        let below_10 = luma_at(&buf_sh, 1400, 363, 556);
        let below_30 = luma_at(&buf_sh, 1400, 363, 576);
        let top_darken_pct = ((bg_ref - above_2) / bg_ref.max(1.0) * 100.0).max(0.0);
        let bot_darken_pct = ((bg_ref - below_2) / bg_ref.max(1.0) * 100.0).max(0.0);
        let bot30_darken_pct = ((bg_ref - below_30) / bg_ref.max(1.0) * 100.0).max(0.0);
        println!(
            "[QA-5C-SHADOW] bg_luma={bg_ref:.1}, top(-3px)={top_darken_pct:.2}%, bot(+2px)={bot_darken_pct:.2}%, bot(+10px)={:.2}%, bot(+30px)={bot30_darken_pct:.2}%",
            ((bg_ref - below_10) / bg_ref.max(1.0) * 100.0).max(0.0)
        );
        assert!(
            top_darken_pct < 3.5,
            "Lyrics cover top edge must have near-zero dark halo (got {top_darken_pct:.2}%)"
        );
        assert!(
            bot_darken_pct > 2.5 && bot_darken_pct < 24.0,
            "Lyrics cover bottom shadow must be airy & subtle (got {bot_darken_pct:.2}%)"
        );
        assert!(
            bot30_darken_pct < 6.0,
            "Lyrics cover shadow must dissipate smoothly by 30 DIP (got {bot30_darken_pct:.2}%)"
        );
        let _ = buf_lyr;
    }

    // --------------------------------------------------------------------
    // PART J (Category 6): Hard Engineering Quality Gate (Zero D2D Errors + Zero Disk Pollution)
    // --------------------------------------------------------------------
    assert_eq!(
        r.total_d2d_end_draw_errors(),
        0,
        "ZERO Direct2D EndDraw errors allowed across entire V2 Liquid Glass QA suite"
    );

    for shot in [
        "qa_1a_queue_open_t08.png",
        "qa_1b_queue_open_t25.png",
        "qa_1c_queue_open_t55.png",
        "qa_1d_queue_open_t100.png",
        "qa_1e_queue_close_mid.png",
        "qa_1f_context_menu_open_mid.png",
        "qa_1g_context_menu_settled.png",
        "qa_1h_modal_settled.png",
        "qa_2a_album_crimson_t10.png",
        "qa_2b_album_crimson_t35.png",
        "qa_2c_album_crimson_t70.png",
        "qa_2d_album_crimson_t100.png",
        "qa_2e_album_crimson_back_t45.png",
        "qa_2f_album_emerald_t100.png",
        "qa_3a_custom_solid_home.png",
        "qa_3b_custom_bmp_sharp.png",
        "qa_3c_custom_bmp_dim_blur.png",
        "qa_3d_animated_svg_t0.png",
        "qa_3e_animated_svg_t500ms.png",
        "qa_4a_settings_obsidian_sec4.png",
        "qa_4b_settings_solid_sec4.png",
        "qa_4c_settings_svg_output_popover.png",
        "qa_4d_settings_media_sec4.png",
        "qa_4e_settings_solid_sec4_bottom.png",
        "qa_5a_vertical_specular_bench.png",
        "qa_5b_sidebar_smoothness.png",
        "qa_5c_lyrics_airy_shadows.png",
    ] {
        let p = out_dir.join(shot);
        assert!(p.exists(), "expected QA screenshot {}", p.display());
    }

    r.release_custom_bg_resources();
    let _ = std::fs::remove_dir_all(&tmp_assets);
    drop(r);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_continuous_squircle_corners_offscreen_proof() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppUi, PageRoute};
    use am_light_lib::audio_viz::AudioOutputDevice;
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::i18n::{set_active_language, AppLanguage};
    use am_light_lib::lyrics::parse_lrc_lyrics;
    use am_light_lib::smtc::SmtcState;
    use std::path::PathBuf;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn proof_wnd_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    let make_bmp = |w: u32, h: u32, pixel_fn: &dyn Fn(u32, u32) -> (u8, u8, u8)| -> Vec<u8> {
        let row_stride = (w * 3).div_ceil(4) * 4;
        let pix_bytes = row_stride * h;
        let file_size = 54 + pix_bytes;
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
        out.extend_from_slice(&pix_bytes.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let pad = (row_stride - w * 3) as usize;
        for y_rev in 0..h {
            let y = h - 1 - y_rev;
            for x in 0..w {
                let (r, g, b) = pixel_fn(x, y);
                out.push(b);
                out.push(g);
                out.push(r);
            }
            for _ in 0..pad {
                out.push(0);
            }
        }
        out
    };

    let (w_px, h_px) = (1280u32, 820u32);
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightSquircleProofHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proof_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Squircle Proof").as_ptr()),
            WS_POPUP,
            0,
            0,
            w_px as i32,
            h_px as i32,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let mut renderer = D2DRenderer::new(hwnd, w_px, h_px, 1.0).expect("D2DRenderer::new");
    let proof_dir = std::env::var_os("AMLIGHT_SQUIRCLE_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = proof_dir {
        std::fs::create_dir_all(dir).expect("create proof dir");
    }

    // Seed rich high-contrast synthetic album artwork so every continuous corner stands out crisply.
    let art_defs: [(&str, [u8; 3], [u8; 3]); 6] = [
        ("sq://art/crimson", [236, 46, 98], [46, 22, 88]),
        ("sq://art/ocean", [24, 168, 224], [14, 34, 86]),
        ("sq://art/amber", [248, 166, 38], [134, 42, 26]),
        ("sq://art/emerald", [32, 198, 142], [14, 62, 68]),
        ("sq://art/violet", [162, 76, 246], [36, 22, 82]),
        ("sq://art/champagne", [238, 198, 138], [148, 86, 62]),
    ];
    for (idx, (url, c0, c1)) in art_defs.iter().enumerate() {
        let bmp = make_bmp(320, 320, &|x, y| {
            let fx = x as f32 / 320.0;
            let fy = y as f32 / 320.0;
            let t = (fx * 0.55 + fy * 0.45).clamp(0.0, 1.0);
            let ring = (((fx - 0.52).hypot(fy - 0.46) * 5.2 + idx as f32).sin() * 0.5 + 0.5) * 0.24;
            let blend = |a: u8, b: u8| -> u8 {
                ((a as f32 * (1.0 - t) + b as f32 * t) * (1.0 + ring)).clamp(0.0, 255.0) as u8
            };
            (blend(c0[0], c1[0]), blend(c0[1], c1[1]), blend(c0[2], c1[2]))
        });
        assert!(renderer.insert_artwork_bytes((*url).to_string(), &bmp, false));
        assert!(renderer.insert_artwork_bytes((*url).to_string(), &bmp, true));
    }

    set_active_language(AppLanguage::ZhCn);
    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.window_corner_radius = 14.0;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.sidebar_collapsed = false;
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.mouse_pos = (-100.0, -100.0);
    ui.devices = vec![AudioOutputDevice {
        id: "studio-dac".to_string(),
        name: "Studio DAC USB Audio".to_string(),
        is_default: true,
        sample_rate: 96_000,
        bit_depth: 24,
        channels: 2,
        format_tag: "PCM".to_string(),
        spatial_audio_active: false,
    }];
    ui.home_shelves = vec![
        EditorialShelf {
            title: "为你精选".to_string(),
            subtitle: "连续曲率圆角视觉验证".to_string(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: (0..4)
                .map(|i| EditorialItem {
                    id: format!("pick_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("精选专辑 {}", i + 1),
                    subtitle: "Apple Music 精选".to_string(),
                    artwork_url: art_defs[i % art_defs.len()].0.to_string(),
                    ..Default::default()
                })
                .collect(),
        },
        EditorialShelf {
            title: "最近播放".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..8)
                .map(|i| EditorialItem {
                    id: format!("sq_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("高解析度母带 {}", i + 1),
                    subtitle: "Spatial & Lossless".to_string(),
                    artwork_url: art_defs[(i + 2) % art_defs.len()].0.to_string(),
                    ..Default::default()
                })
                .collect(),
        },
    ];
    ui.smtc = SmtcState {
        active: true,
        title: "Midnight Resonance".to_string(),
        artist: "Studio Ensemble".to_string(),
        album: "Continuous Curvature".to_string(),
        status: "Paused".to_string(),
        position_sec: 42.0,
        duration_sec: 218.0,
        artwork_url: Some(art_defs[0].0.to_string()),
        audio_quality: Some("高解析度无损 · 24-bit / 96kHz".to_string()),
        volume: Some(0.75),
        ..Default::default()
    };
    ui.current_lyrics_key = "sq_proof_track".to_string();
    ui.current_lyrics = parse_lrc_lyrics(
        "[00:10.00]Underneath the velvet evening glow\n\
         [00:38.00]Every curve flows seamlessly into light\n\
         [00:46.00]Soft reflections drift across the glass\n\
         [00:54.00]Quiet resonance fills the room tonight\n",
        None,
        "LRC",
    );
    ui.lyrics_loading = false;

    let capture_or_verify = |ui: &mut AppUi, renderer: &mut D2DRenderer, filename: &str| {
        for _ in 0..48 {
            ui.step_and_render_ex(renderer, 1.0 / 60.0, true);
            renderer.step_glass_animations(1.0);
        }
        // Verify steady-state squircle LRU cache hit reuse (0 new builds on settled frame!)
        renderer.reset_squircle_geom_build_count();
        if let Some(ref dir) = proof_dir {
            renderer.pending_capture_path = Some(dir.join(filename));
        }
        ui.step_and_render_ex(renderer, 1.0 / 60.0, true);
        let steady_builds = renderer.squircle_geom_build_count();
        assert_eq!(
            steady_builds, 0,
            "{filename}: steady-state frame must reuse squircle LRU cache (0 builds, got {steady_builds})"
        );
        if let Some(ref dir) = proof_dir {
            let p = dir.join(filename);
            let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()));
            assert!(
                bytes.len() > 20_000 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{filename}: invalid PNG (len={})",
                bytes.len()
            );
        }
    };

    // 1. Home page (outer window frame, album cover cards, sidebar pills, Liquid Glass MiniPlayer)
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    capture_or_verify(&mut ui, &mut renderer, "01_home_continuous_corners_1280x820.png");

    // 2. Settings page (Settings Plan E Bento cards, segmented controls, docked glass bar)
    ui.route = PageRoute::Settings;
    ui.show_lyrics_overlay = false;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    capture_or_verify(&mut ui, &mut renderer, "02_settings_continuous_corners_1280x820.png");

    // 3. Lyrics overlay (Lyrics hero cover, GPU continuous-corner cover shadow, corner glass buttons)
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.mouse_pos = (64.0, 30.0);
    ui.smtc.artwork_url = Some(art_defs[5].0.to_string());
    capture_or_verify(&mut ui, &mut renderer, "03_lyrics_cover_continuous_corners_1280x820.png");

    assert_eq!(
        renderer.total_d2d_end_draw_errors(),
        0,
        "ZERO Direct2D EndDraw errors allowed across all 1280x820 continuous-corner proof captures"
    );
    assert!(
        renderer.squircle_geom_cache_len() > 0 && renderer.squircle_geom_cache_len() <= 256,
        "squircle LRU cache must stay populated and bounded (len={})",
        renderer.squircle_geom_cache_len()
    );

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
